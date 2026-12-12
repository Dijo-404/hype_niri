use gtk::{gdk, gdk_pixbuf, gio, glib, prelude::*};
use std::{
    cell::OnceCell,
    fs, io,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant, SystemTime},
};

pub const LIFETIME: Duration = Duration::from_secs(10 * 60);
const ITEM_PREFIX: &str = "item-";
pub const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

pub struct CachedFile {
    path: PathBuf,
    source: Option<PathBuf>,
    _directory: ItemDir,
    _lock: fs::File,
    pub thumbnail: OnceCell<Option<gdk::Texture>>,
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

fn open_directory(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

pub fn prune(root: &Path, now: SystemTime) -> io::Result<Vec<(CachedFile, Duration)>> {
    let root_lock = match open_directory(root) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    root_lock.lock()?;
    let mut kept = Vec::new();
    for item in fs::read_dir(root)? {
        match prune_item(item?, now) {
            Ok(Some(file)) => kept.push(file),
            Ok(None) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
    }
    Ok(kept)
}

fn prune_item(item: fs::DirEntry, now: SystemTime) -> io::Result<Option<(CachedFile, Duration)>> {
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
                let age = now
                    .duration_since(item.metadata()?.modified()?)
                    .unwrap_or_default();
                let file = fs::read_dir(item.path())?.flatten().find(|entry| {
                    entry.file_type().is_ok_and(|kind| kind.is_file())
                        && !temporary(&entry.file_name().to_string_lossy())
                });
                match file {
                    Some(file) if age < LIFETIME => {
                        return Ok(Some((
                            CachedFile {
                                path: file.path(),
                                source: None,
                                _directory: ItemDir(item.path()),
                                _lock: lock,
                                thumbnail: OnceCell::new(),
                            },
                            LIFETIME - age,
                        )));
                    }
                    _ => fs::remove_dir_all(item.path())?,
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

    pub fn copy(root: &Path, source: PathBuf) -> io::Result<Self> {
        let Some(name) = source.file_name().filter(|_| source.is_file()) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Expected a local file",
            ));
        };
        let (directory, lock) = Self::directory(root)?;
        let path = directory.0.join(name);
        complete(&path, |partial| fs::copy(&source, partial).map(drop))?;
        Ok(Self {
            path,
            source: Some(source),
            _directory: directory,
            _lock: lock,
            thumbnail: OnceCell::new(),
        })
    }

    pub fn screenshot(root: &Path, png: &[u8]) -> io::Result<Self> {
        if !png.starts_with(PNG_SIGNATURE) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Expected a PNG image",
            ));
        }
        let time = glib::DateTime::now_local()
            .and_then(|time| time.format("%H-%M-%S-%f"))
            .map_err(io::Error::other)?;
        let (directory, lock) = Self::directory(root)?;
        let path = directory.0.join(format!("Screenshot {time}.png"));
        complete(&path, |partial| fs::write(partial, png))?;
        Ok(Self {
            path,
            source: None,
            _directory: directory,
            _lock: lock,
            thumbnail: OnceCell::new(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

pub fn cache_dir() -> PathBuf {
    glib::user_cache_dir().join("hype-niri/notch-shelf")
}

pub async fn thumbnail(file: gio::File) -> Option<gdk::MemoryTexture> {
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
pub struct Shelf(Vec<(Rc<CachedFile>, Instant)>);

impl Shelf {
    pub fn add(&mut self, files: Vec<CachedFile>, now: Instant) {
        for file in files {
            let existing = file.source.as_ref().and_then(|source| {
                self.0
                    .iter_mut()
                    .find(|(item, _)| item.source.as_ref() == Some(source))
            });
            let entry = (Rc::new(file), now + LIFETIME);
            if let Some(existing) = existing {
                *existing = entry;
            } else {
                self.0.push(entry);
            }
        }
    }

    pub fn restore(&mut self, file: CachedFile, expires: Instant) {
        self.0.push((Rc::new(file), expires));
    }

    pub fn remove(&mut self, path: &Path) -> bool {
        let before = self.0.len();
        self.0.retain(|(file, _)| file.path() != path);
        self.0.len() != before
    }

    pub fn expire(&mut self, now: Instant) {
        self.0.retain(|(_, expires)| *expires > now);
    }

    pub fn next_expiry(&self) -> Option<Instant> {
        self.0.iter().map(|(_, expires)| *expires).min()
    }

    pub fn files(&self) -> Vec<Rc<CachedFile>> {
        self.0.iter().map(|(file, _)| file.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn screenshots_keep_png_bytes_and_reject_other_data() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("cache");
        let png = b"\x89PNG\r\n\x1a\nimage bytes";
        let file = CachedFile::screenshot(&root, png).unwrap();
        assert_eq!(fs::read(file.path()).unwrap(), png);
        assert!(file.path().extension().is_some_and(|ext| ext == "png"));
        drop(file);
        for data in [&b""[..], b"GIF89a", b"\x89PNG\r\n"] {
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
        let exit = |file: CachedFile| {
            let CachedFile {
                _directory, _lock, ..
            } = file;
            std::mem::forget(_directory);
        };
        let copied = CachedFile::copy(&root, source).unwrap();
        let path = copied.path().to_path_buf();
        exit(copied);
        let minute = Duration::from_secs(60);
        let mut restored = prune(&root, SystemTime::now() + minute).unwrap();
        let (file, left) = restored.pop().unwrap();
        assert!(restored.is_empty());
        assert_eq!(file.path(), path);
        assert_eq!(fs::read(&path).unwrap(), b"kept");
        assert!(left <= LIFETIME - minute && left > LIFETIME - minute * 2);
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
        let start = Instant::now();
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
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    }
}
