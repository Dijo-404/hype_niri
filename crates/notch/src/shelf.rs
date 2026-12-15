use gtk::{gdk, gdk_pixbuf, gio, glib, prelude::*};
use std::{
    cell::{OnceCell, RefCell},
    ffi::OsStr,
    fs, io,
    os::{
        fd::AsRawFd,
        unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
        },
    },
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, SystemTime},
};

const LIFETIME: Duration = Duration::from_secs(10 * 60);
pub(crate) const MAX_ITEMS: usize = 64;
const MAX_COPY: u64 = 64 << 20;
const COPY_RESERVE: u64 = 2 << 30;
const ITEM_PREFIX: &str = "item-";
const MARKER: &str = ".hype-shelf-item";
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const PNG_END: &[u8] = b"\0\0\0\0IEND\xae\x42\x60\x82";

pub(crate) fn is_png(data: &[u8]) -> bool {
    data.starts_with(PNG_SIGNATURE) && data.ends_with(PNG_END)
}

pub(crate) struct CachedFile {
    path: PathBuf,
    source: Option<PathBuf>,
    _directory: ItemDir,
    lock: fs::File,
    pub thumbnail: OnceCell<Option<gdk::Texture>>,
    pub waiting: RefCell<Vec<glib::SendWeakRef<gtk::Image>>>,
}

struct ItemDir(PathBuf);

impl Drop for ItemDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn temporary(name: &str) -> bool {
    name.strip_prefix(".tmp").is_some_and(|suffix| {
        suffix.len() == 6 && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

fn complete(path: &Path, write: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    let partial = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o666))
        .tempfile_in(path.parent().unwrap_or(path))?;
    write(partial.path())?;
    partial.persist(path)?;
    Ok(())
}

fn room_for(len: u64, available: u64) -> bool {
    len <= MAX_COPY || available.saturating_sub(len) >= COPY_RESERVE
}

fn available(file: &fs::File) -> io::Result<u64> {
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::fstatvfs(file.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let stat = unsafe { stat.assume_init() };
    Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
}

fn copy_snapshot(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = fs::File::open(from)?;
    let metadata = source.metadata()?;
    let mut target = fs::OpenOptions::new().write(true).open(to)?;
    if unsafe { libc::ioctl(target.as_raw_fd(), libc::FICLONE, source.as_raw_fd()) } != 0 {
        if !room_for(metadata.len(), available(&target)?) {
            return Err(io::Error::new(
                io::ErrorKind::StorageFull,
                "Not enough free space to store this file",
            ));
        }
        io::copy(&mut source, &mut target)?;
    }
    target.set_permissions(fs::Permissions::from_mode(
        metadata.permissions().mode() & 0o777,
    ))
}

fn open_directory(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

pub(crate) fn prune(root: &Path, now: SystemTime) -> io::Result<Vec<(CachedFile, SystemTime)>> {
    let root_lock = match open_directory(root) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    root_lock.lock()?;
    let mut kept = Vec::new();
    for item in fs::read_dir(root)? {
        match item.and_then(|item| prune_item(item, now)) {
            Ok(Some(file)) => kept.push(file),
            Ok(None) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => eprintln!("Could not restore a notch shelf item: {error}"),
        }
    }
    Ok(kept)
}

fn stored(directory: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    let Ok(marker) = fs::read(directory.join(MARKER)) else {
        let file = fs::read_dir(directory).ok()?.flatten().find(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_file())
                && entry.file_name() != MARKER
                && !temporary(&entry.file_name().to_string_lossy())
        })?;
        return Some((file.path(), None));
    };
    let mut fields = marker.split(|byte| *byte == 0).map(OsStr::from_bytes);
    let name = fields.next()?;
    let path = directory.join(name);
    (Path::new(name).file_name() == Some(name)
        && fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_file()))
    .then(|| (path, fields.next().map(PathBuf::from)))
}

fn prune_item(item: fs::DirEntry, now: SystemTime) -> io::Result<Option<(CachedFile, SystemTime)>> {
    if !item.file_type()?.is_dir() {
        return Ok(None);
    }
    let name = item.file_name();
    let Some(name) = name.to_str() else {
        return Ok(None);
    };
    if temporary(name)
        && now
            .duration_since(item.metadata()?.modified()?)
            .is_ok_and(|age| age >= LIFETIME)
    {
        // Earlier versions left unmarked directories and used the same ten-minute lifetime.
        fs::remove_dir_all(item.path())?;
    } else if name.starts_with(ITEM_PREFIX) {
        let lock = open_directory(&item.path())?;
        match lock.try_lock() {
            Ok(()) => {
                let expires = item.metadata()?.modified()? + LIFETIME;
                match stored(&item.path()).filter(|_| expires > now) {
                    Some((path, source)) => {
                        return Ok(Some((
                            CachedFile {
                                path,
                                source,
                                _directory: ItemDir(item.path()),
                                lock,
                                thumbnail: OnceCell::new(),
                                waiting: RefCell::default(),
                            },
                            expires,
                        )));
                    }
                    None => fs::remove_dir_all(item.path())?,
                }
            }
            Err(std::fs::TryLockError::WouldBlock) => (),
            Err(std::fs::TryLockError::Error(error)) => return Err(error),
        }
    }
    Ok(None)
}

impl CachedFile {
    fn directory(root: &Path) -> io::Result<(ItemDir, fs::File)> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(root)?;
        let root_lock = open_directory(root)?;
        root_lock.lock()?;
        let item = ItemDir(
            tempfile::Builder::new()
                .prefix(ITEM_PREFIX)
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir_in(root)?
                .keep(),
        );
        let lock = open_directory(&item.0)?;
        lock.lock()?;
        Ok((item, lock))
    }

    fn store(
        root: &Path,
        name: &OsStr,
        source: Option<PathBuf>,
        write: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<Self> {
        let (directory, lock) = Self::directory(root)?;
        let path = directory.0.join(name);
        complete(&path, write)?;
        let mut marker = name.as_bytes().to_vec();
        if let Some(source) = &source {
            marker.push(0);
            marker.extend_from_slice(source.as_os_str().as_bytes());
        }
        complete(&directory.0.join(MARKER), |partial| {
            fs::write(partial, marker)
        })?;
        Ok(Self {
            path,
            source,
            _directory: directory,
            lock,
            thumbnail: OnceCell::new(),
            waiting: RefCell::default(),
        })
    }

    pub(crate) fn copy(root: &Path, source: PathBuf) -> io::Result<Self> {
        let Some(name) = source
            .file_name()
            .filter(|name| *name != MARKER && source.is_file())
        else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Expected a local file",
            ));
        };
        let name = name.to_owned();
        let from = source.clone();
        Self::store(root, &name, Some(source), |partial| {
            copy_snapshot(&from, partial)
        })
    }

    pub(crate) fn screenshot(root: &Path, png: &[u8]) -> io::Result<Self> {
        if !is_png(png) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Expected a PNG image",
            ));
        }
        let time = glib::DateTime::now_local()
            .and_then(|time| time.format("%H-%M-%S-%f"))
            .map_err(io::Error::other)?;
        Self::store(
            root,
            OsStr::new(&format!("Screenshot {time}.png")),
            None,
            |partial| fs::write(partial, png),
        )
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

pub(crate) fn cache_dir() -> PathBuf {
    glib::user_cache_dir().join("hype-niri/notch-shelf")
}

pub(crate) async fn thumbnail(file: gio::File) -> Option<gdk::MemoryTexture> {
    let stream = file.read_future(glib::Priority::DEFAULT).await.ok()?;
    let pixels = gdk_pixbuf::Pixbuf::from_stream_at_scale_future(&stream, 52, 38, true)
        .await
        .ok()?;
    let format = if pixels.has_alpha() {
        gdk::MemoryFormat::R8g8b8a8
    } else {
        gdk::MemoryFormat::R8g8b8
    };
    Some(gdk::MemoryTexture::new(
        pixels.width(),
        pixels.height(),
        format,
        &pixels.read_pixel_bytes(),
        pixels.rowstride() as usize,
    ))
}

#[derive(Default)]
pub(crate) struct Shelf(Vec<(Rc<CachedFile>, SystemTime)>);

impl Shelf {
    pub(crate) fn add(&mut self, files: Vec<CachedFile>, now: SystemTime) -> bool {
        let mut stored = true;
        for file in files {
            let existing = file.source.as_ref().and_then(|source| {
                self.0
                    .iter_mut()
                    .find(|(item, _)| item.source.as_ref() == Some(source))
            });
            let entry = (Rc::new(file), now + LIFETIME);
            if let Some(existing) = existing {
                *existing = entry;
            } else if self.0.len() < MAX_ITEMS {
                self.0.push(entry);
            } else {
                stored = false;
            }
        }
        stored
    }

    pub(crate) fn restore(&mut self, file: CachedFile, expires: SystemTime) {
        self.0.push((Rc::new(file), expires));
    }

    pub(crate) fn remove(&mut self, path: &Path) -> bool {
        let before = self.0.len();
        self.0.retain(|(file, _)| file.path() != path);
        self.0.len() != before
    }

    pub(crate) fn expire(&mut self, now: SystemTime) {
        self.0.retain(|(_, expires)| *expires > now);
    }

    pub(crate) fn next_expiry(&self) -> Option<SystemTime> {
        self.0.iter().map(|(_, expires)| *expires).min()
    }

    pub(crate) fn files(&self) -> Vec<Rc<CachedFile>> {
        self.0.iter().map(|(file, _)| file.clone()).collect()
    }

    pub(crate) fn keep(self) {
        for (file, _) in &self.0 {
            let _ = file.lock.unlock();
        }
        std::mem::forget(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage bytes\0\0\0\0IEND\xae\x42\x60\x82";

    fn exit(file: CachedFile) {
        let CachedFile { _directory, .. } = file;
        std::mem::forget(_directory);
    }

    #[test]
    fn pruning_keeps_live_copies_and_clears_unlocked_caches() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("cache");
        let source = fixture.path().join("original");
        fs::write(&source, "keep").unwrap();
        let live = CachedFile::copy(&root, source).unwrap();
        let orphan = root.join("item-dead");
        let legacy = root.join(".tmpabc123");
        let unrelated = root.join("personal");
        for path in [&orphan, &legacy, &unrelated] {
            fs::create_dir(path).unwrap();
        }
        prune(&root, SystemTime::now() + LIFETIME).unwrap();
        assert!(live.path().is_file());
        assert!(!orphan.exists());
        assert!(!legacy.exists());
        assert!(unrelated.is_dir());
    }

    #[test]
    fn screenshots_keep_complete_png_bytes_and_reject_other_data() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("cache");
        let file = CachedFile::screenshot(&root, PNG).unwrap();
        assert_eq!(fs::read(file.path()).unwrap(), PNG);
        assert!(file.path().extension().is_some_and(|ext| ext == "png"));
        drop(file);
        for data in [&b""[..], b"GIF89a", b"\x89PNG\r\n", &PNG[..PNG.len() - 1]] {
            let error = CachedFile::screenshot(&root, data).err().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    }

    #[test]
    fn restart_restores_unexpired_copies_and_removes_expired_ones() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("cache");
        let source = fixture.path().join("shot.png");
        fs::write(&source, "kept").unwrap();
        let copied_at = SystemTime::now();
        let copied = CachedFile::copy(&root, source.clone()).unwrap();
        let path = copied.path().to_path_buf();
        exit(copied);
        let minute = Duration::from_secs(60);
        let mut restored = prune(&root, SystemTime::now() + minute).unwrap();
        let (file, expires) = restored.pop().unwrap();
        assert!(restored.is_empty());
        assert_eq!(file.path(), path);
        assert_eq!(file.source.as_deref(), Some(source.as_path()));
        assert_eq!(fs::read(&path).unwrap(), b"kept");
        assert!(expires + Duration::from_secs(1) >= copied_at + LIFETIME);
        assert!(expires <= SystemTime::now() + LIFETIME);
        assert!(prune(&root, SystemTime::now()).unwrap().is_empty());
        assert!(path.is_file());
        exit(file);
        assert!(
            prune(&root, SystemTime::now() + LIFETIME)
                .unwrap()
                .is_empty()
        );
        assert!(!path.exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    }

    #[test]
    fn restart_restores_the_recorded_file_and_its_source() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("cache");
        let source = fixture.path().join(".tmpab12CD");
        fs::write(&source, "data").unwrap();
        let copied = CachedFile::copy(&root, source.clone()).unwrap();
        let path = copied.path().to_path_buf();
        let directory = path.parent().unwrap().to_path_buf();
        for lock in [".~lock..tmpab12CD#", ".tmpab12CD.swp", "a-first"] {
            fs::write(directory.join(lock), "editor").unwrap();
        }
        exit(copied);
        let marker = root.join("item-marker");
        fs::create_dir(&marker).unwrap();
        fs::write(marker.join(MARKER), "missing").unwrap();
        fs::set_permissions(marker.join(MARKER), fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = root.join("item-unreadable");
        fs::DirBuilder::new()
            .mode(0o000)
            .create(&unreadable)
            .unwrap();
        let restored = prune(&root, SystemTime::now()).unwrap();
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o700)).unwrap();
        let [(file, expires)] = <[_; 1]>::try_from(restored).ok().unwrap();
        assert_eq!(file.path(), path);
        assert!(!marker.exists());
        let mut shelf = Shelf::default();
        shelf.restore(file, expires);
        shelf.add(
            vec![CachedFile::copy(&root, source).unwrap()],
            SystemTime::now(),
        );
        assert_eq!(shelf.files().len(), 1);
        assert!(!directory.exists());
    }

    #[test]
    fn restart_removes_copies_that_did_not_finish() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("cache");
        let (directory, lock) = CachedFile::directory(&root).unwrap();
        complete(&directory.0.join("large.bin"), |_| {
            Err(io::ErrorKind::Interrupted.into())
        })
        .unwrap_err();
        assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 0);
        tempfile::Builder::new()
            .tempfile_in(&directory.0)
            .unwrap()
            .keep()
            .unwrap();
        std::mem::forget(directory);
        drop(lock);
        assert!(prune(&root, SystemTime::now()).unwrap().is_empty());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    }

    #[test]
    fn shelf_caches_copies_and_removes_only_expired_cache_files() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("cache");
        let sources: Vec<_> = (1..=5)
            .map(|index| fixture.path().join(format!("shot {index}.png")))
            .collect();
        for (index, source) in sources.iter().enumerate() {
            fs::write(source, [index as u8]).unwrap();
        }
        let mut shelf = Shelf::default();
        let start = SystemTime::now();
        let minute = Duration::from_secs(60);
        let copy = |source: &PathBuf| CachedFile::copy(&root, source.clone()).unwrap();
        shelf.add(sources.iter().map(copy).collect(), start);
        let first_path = shelf.files()[0].path().to_path_buf();
        fs::write(&sources[0], [100]).unwrap();
        assert_eq!(fs::read(&first_path).unwrap(), [0]);
        shelf.add(vec![copy(&sources[0])], start + minute);
        assert!(!first_path.exists());
        assert_eq!(shelf.files().len(), 5);
        assert_eq!(shelf.next_expiry(), Some(start + LIFETIME));
        shelf.expire(start + LIFETIME);
        assert_eq!(shelf.files().len(), 1);
        let last_path = shelf.files()[0].path().to_path_buf();
        assert_eq!(fs::read(&last_path).unwrap(), [100]);
        assert_eq!(shelf.next_expiry(), Some(start + LIFETIME + minute));
        shelf.expire(start + LIFETIME + minute);
        assert!(shelf.files().is_empty());
        assert!(!last_path.exists());
        assert!(sources.iter().all(|source| source.is_file()));
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        shelf.add(sources.iter().map(copy).collect(), start);
        let kept: Vec<_> = shelf
            .files()
            .iter()
            .map(|file| file.path().to_path_buf())
            .collect();
        shelf.keep();
        let mut restored: Vec<_> = prune(&root, start)
            .unwrap()
            .into_iter()
            .map(|(file, expires)| (file.path().to_path_buf(), expires))
            .collect();
        restored.sort();
        let mut kept: Vec<_> = kept
            .into_iter()
            .map(|path| (path, start + LIFETIME))
            .collect();
        kept.sort();
        assert_eq!(restored.len(), 5);
        for ((restored, expires), (kept, wanted)) in restored.iter().zip(&kept) {
            assert_eq!(restored, kept);
            assert!(expires.duration_since(*wanted).unwrap_or_default() < Duration::from_secs(2));
            assert!(wanted.duration_since(*expires).unwrap_or_default() < Duration::from_secs(2));
        }
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    }

    fn large(directory: &Path) -> PathBuf {
        let path = directory.join("large.iso");
        let file = fs::File::create(&path).unwrap();
        file.set_len(MAX_COPY + 1).unwrap();
        file.set_permissions(fs::Permissions::from_mode(0o640))
            .unwrap();
        path
    }

    #[test]
    fn large_files_on_the_same_filesystem_survive_deleting_the_original() {
        let exe = std::env::current_exe().unwrap();
        for fixture in [
            tempfile::tempdir().unwrap(),
            tempfile::tempdir_in(exe.parent().unwrap()).unwrap(),
        ] {
            let root = fixture.path().join("cache");
            let source = large(fixture.path());
            let alias = fixture.path().join("alias.iso");
            std::os::unix::fs::symlink("large.iso", &alias).unwrap();
            let files = [source.clone(), alias].map(|path| CachedFile::copy(&root, path).unwrap());
            fs::remove_file(&source).unwrap();
            for file in &files {
                let metadata = fs::symlink_metadata(file.path()).unwrap();
                assert!(metadata.is_file());
                assert_eq!(metadata.len(), MAX_COPY + 1);
                assert_eq!(metadata.permissions().mode() & 0o777, 0o640);
            }
            drop(files);
            assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        }
    }

    #[test]
    fn large_files_from_another_filesystem_are_private_copies() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("cache");
        let other = tempfile::tempdir_in("/dev/shm").unwrap();
        let small = other.path().join("small.txt");
        fs::write(&small, "copied").unwrap();
        fs::set_permissions(&small, fs::Permissions::from_mode(0o640)).unwrap();
        let large = large(other.path());
        let copied = CachedFile::copy(&root, small.clone()).unwrap();
        let snapshot = CachedFile::copy(&root, large.clone()).unwrap();
        for file in [&copied, &snapshot] {
            let metadata = fs::symlink_metadata(file.path()).unwrap();
            assert!(metadata.is_file());
            assert_eq!(metadata.permissions().mode() & 0o777, 0o640);
        }
        fs::remove_file(&large).unwrap();
        fs::write(&large, "replaced").unwrap();
        assert_eq!(fs::metadata(snapshot.path()).unwrap().len(), MAX_COPY + 1);
        let path = snapshot.path().to_path_buf();
        exit(snapshot);
        let restored = prune(&root, SystemTime::now()).unwrap();
        let [(snapshot, _)] = <[_; 1]>::try_from(restored).ok().unwrap();
        assert_eq!(snapshot.path(), path);
        assert_eq!(snapshot.source.as_deref(), Some(large.as_path()));
        drop(snapshot);
        assert!(!path.exists());
        drop(copied);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    }

    #[test]
    fn large_copies_keep_a_free_space_reserve() {
        assert!(room_for(MAX_COPY, 0));
        assert!(room_for(MAX_COPY + 1, MAX_COPY + 1 + COPY_RESERVE));
        assert!(!room_for(MAX_COPY + 1, MAX_COPY + COPY_RESERVE));
        assert!(!room_for(u64::MAX, u64::MAX));
    }

    #[test]
    fn restore_ignores_items_whose_file_became_a_link() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("cache");
        let source = fixture.path().join("note.txt");
        fs::write(&source, "note").unwrap();
        let file = CachedFile::copy(&root, source.clone()).unwrap();
        let path = file.path().to_path_buf();
        exit(file);
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&source, &path).unwrap();
        assert!(prune(&root, SystemTime::now()).unwrap().is_empty());
        assert!(source.is_file());
    }

    #[test]
    fn full_shelf_refuses_new_files_but_refreshes_known_ones() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("cache");
        let copy = |index: usize| {
            let source = fixture.path().join(index.to_string());
            fs::write(&source, "item").unwrap();
            CachedFile::copy(&root, source).unwrap()
        };
        let mut shelf = Shelf::default();
        let start = SystemTime::now();
        assert!(shelf.add((0..MAX_ITEMS).map(copy).collect(), start));
        assert!(!shelf.add(vec![copy(MAX_ITEMS)], start));
        assert_eq!(shelf.files().len(), MAX_ITEMS);
        assert_eq!(fs::read_dir(&root).unwrap().count(), MAX_ITEMS);
        let later = start + Duration::from_secs(60);
        assert!(shelf.add(vec![copy(0)], later));
        assert_eq!(shelf.files().len(), MAX_ITEMS);
        assert_eq!(shelf.next_expiry(), Some(start + LIFETIME));
        shelf.expire(start + LIFETIME);
        assert_eq!(shelf.files().len(), 1);
    }
}
