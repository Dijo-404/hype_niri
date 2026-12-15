//! Wallpaper state and awww 0.12.1 IPC; no CLI image/control subprocesses.
use crate::{Context, Result, err, runtime, scope};
use awww_common::{
    cache,
    compression::Compressor,
    ipc::{
        self, Answer, BgInfo, Coord, ImageRequestBuilder, ImgSend, IpcSocket, Nanos, PixelFormat,
        Position, RequestSend, Transition, TransitionType,
    },
};
use image::{
    AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader,
    codecs::jpeg::JpegEncoder, imageops::FilterType, metadata::Orientation,
};
use rand::Rng;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    io::Cursor,
    num::NonZeroU8,
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::{ffi::OsStrExt, fs::symlink},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, UNIX_EPOCH},
};

const MAX_ANIMATION_FRAMES: usize = 600;
const MAX_ANIMATION_FRAME_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ANIMATION_WORK_BYTES: u64 = 1024 * 1024 * 1024;
const AWWW_RES_OK: u64 = 5;
const AWWW_RES_INFO: u64 = 8;

fn wallpaper_dir() -> PathBuf {
    std::env::var_os("WALLPAPER_DIR").map_or_else(
        || gtk::glib::home_dir().join("pictures/wallpapers"),
        PathBuf::from,
    )
}
fn current_link() -> PathBuf {
    runtime::state_dir().join("niri/current_wallpaper")
}
fn lock_link() -> PathBuf {
    runtime::state_dir().join("niri/lock_wallpaper")
}
fn lock_cache(lock: &Path) -> PathBuf {
    lock.with_file_name("lock_cache")
}
fn collect_images(dir: &Path, images: &mut Vec<PathBuf>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            eprintln!("Skipping wallpaper directory {}: {error}", dir.display());
            return;
        }
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            collect_images(&path, images);
        } else if path.is_file()
            && path.to_str().is_some()
            && path.extension().is_some_and(|s| {
                [b"png".as_slice(), b"jpg", b"jpeg", b"webp"]
                    .iter()
                    .any(|ext| s.as_bytes().eq_ignore_ascii_case(ext))
            })
        {
            images.push(path);
        }
    }
}
fn images(dir: &Path) -> Vec<PathBuf> {
    let mut images = Vec::new();
    if dir.is_dir() {
        collect_images(dir, &mut images);
    }
    images.sort();
    images
}
pub(crate) fn configured() -> bool {
    current_link().is_file() || !images(&wallpaper_dir()).is_empty()
}
fn update_link(
    link: &Path,
    image: &Path,
    accept: impl FnOnce(&Path) -> Result<bool>,
) -> Result<()> {
    let image = image.canonicalize().context(image.display())?;
    if !image.is_file() {
        return Err(err("Wallpaper must be a regular image file"));
    }
    let dir = link
        .parent()
        .ok_or_else(|| err("Wallpaper state has no parent"))?;
    fs::create_dir_all(dir).context(dir.display())?;
    let temporary = tempfile::Builder::new()
        .prefix(".current-wallpaper.")
        .tempdir_in(dir)
        .context(dir.display())?;
    let staged = temporary.path().join("link");
    symlink(&image, &staged).context(staged.display())?;
    if accept(&image)? {
        fs::rename(staged, link).context(link.display())?;
    }
    Ok(())
}
fn ensure(link: &Path, dir: &Path) -> Result<()> {
    if link.is_file() {
        return Ok(());
    }
    let Some(first) = images(dir).into_iter().next() else {
        return Ok(());
    };
    update_link(link, &first, |_| Ok(true))
}
fn decode(path: &Path) -> Result<(DynamicImage, Orientation)> {
    let reader = ImageReader::open(path)
        .and_then(ImageReader::with_guessed_format)
        .context(path.display())?;
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok((image, orientation))
}
fn source_hash(path: &Path) -> Result<String> {
    let metadata = fs::metadata(path).context(path.display())?;
    let modified = metadata
        .modified()
        .context(path.display())?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let mut hash = Sha256::new();
    hash.update(path.as_os_str().as_bytes());
    hash.update([0]);
    hash.update(modified.as_nanos().to_ne_bytes());
    hash.update(metadata.len().to_ne_bytes());
    Ok(format!("{:x}", hash.finalize()))
}
fn thumbnail_name(path: &Path) -> Result<String> {
    Ok(format!("{}.png", source_hash(path)?))
}
fn prune_thumbnails(cache: &Path, images: &[PathBuf]) -> Result<()> {
    let keep: HashSet<_> = images
        .iter()
        .filter_map(|path| thumbnail_name(path).ok())
        .collect();
    let entries = match fs::read_dir(cache) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => Err(error).context(cache.display())?,
    };
    for entry in entries {
        let entry = entry.context(cache.display())?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let cached = name.strip_suffix(".png").is_some_and(|hash| {
            hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        });
        let path = entry.path();
        if cached && !keep.contains(name) && entry.file_type().context(path.display())?.is_file() {
            fs::remove_file(&path).context(path.display())?;
        }
    }
    Ok(())
}
fn thumbnail(path: &Path, cache: &Path) -> Result<PathBuf> {
    let destination = cache.join(thumbnail_name(path)?);
    if destination.metadata().is_ok_and(|m| m.len() > 0) {
        return Ok(destination);
    }
    fs::create_dir_all(cache).context(cache.display())?;
    let image = decode(path)?.0.thumbnail(256, 256);
    let mut encoded = Cursor::new(Vec::new());
    image.write_to(&mut encoded, ImageFormat::Png)?;
    runtime::atomic_write(&destination, encoded.get_ref())?;
    Ok(destination)
}
fn label(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}
fn socket_path() -> PathBuf {
    std::ffi::OsStr::from_bytes(IpcSocket::path("").into_c_string().as_bytes()).into()
}
fn daemon_ready() -> Result<bool> {
    match request_at(&socket_path(), RequestSend::Ping, Duration::from_secs(5))? {
        Answer::Ping(ready) => Ok(ready),
        _ => Err(err("awww returned an invalid readiness response")),
    }
}
pub(crate) fn daemon_answers(timeout: Duration) -> bool {
    request_at(&socket_path(), RequestSend::Ping, timeout).is_ok()
}
async fn ensure_daemon() -> Result<bool> {
    let mut child = match daemon_ready() {
        Ok(true) => return Ok(false),
        Ok(false) => None,
        Err(error)
            if error.downcast_ref::<std::io::Error>().is_some_and(|e| {
                matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                )
            }) =>
        {
            let child = Command::new("awww-daemon")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .context("awww-daemon")?;
            scope::adopt_in(child.id(), "awww-daemon", scope::Slice::Session).await;
            Some(child)
        }
        Err(error) => return Err(error),
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if daemon_ready().unwrap_or(false) {
            return Ok(child.is_some());
        }
        if let Some(child) = child.as_mut()
            && let Some(status) = child.try_wait().context("awww-daemon")?
        {
            return Err(err(format!("awww-daemon exited: {status}")));
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    Err(err("awww-daemon did not become ready"))
}
async fn daemon() -> Result<(bool, Box<[BgInfo]>)> {
    let started = ensure_daemon().await?;
    Ok((started, outputs(Duration::from_secs(5))?))
}
fn outputs(timeout: Duration) -> Result<Box<[BgInfo]>> {
    match request_at(&socket_path(), RequestSend::Query, timeout)? {
        Answer::Info(outputs) => Ok(outputs),
        _ => Err(err("awww returned an invalid output query response")),
    }
}
fn request_at(socket: &Path, request: RequestSend, timeout: Duration) -> Result<Answer> {
    let stream = crate::ipc::connect_timeout(socket, timeout).context(socket.display())?;
    stream
        .set_read_timeout(Some(timeout))
        .context(socket.display())?;
    stream
        .set_write_timeout(Some(timeout))
        .context(socket.display())?;
    let mut answer = libc::pollfd {
        fd: stream.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let socket = IpcSocket::new(OwnedFd::from(stream));
    request.send(&socket).map_err(|e| err(e.to_string()))?;
    // awww's client panics when its read times out, so wait for the answer here.
    let millis = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
    if unsafe { libc::poll(&mut answer, 1, millis) } != 1 {
        return Err(err("awww did not answer in time"));
    }
    let mut header = [0u8; 16];
    let peeked = unsafe {
        libc::recv(
            answer.fd,
            header.as_mut_ptr().cast(),
            header.len(),
            libc::MSG_PEEK | libc::MSG_WAITALL,
        )
    };
    let code = u64::from_ne_bytes(header[..8].try_into()?);
    let len = u64::from_ne_bytes(header[8..].try_into()?);
    // awww panics unless the answer is ResOk to ResInfo, and ResInfo needs shared memory.
    if peeked != header.len() as isize
        || !(AWWW_RES_OK..=AWWW_RES_INFO).contains(&code)
        || (code == AWWW_RES_INFO && len == 0)
    {
        return Err(err("awww closed the connection without a valid answer"));
    }
    Ok(Answer::receive(
        socket.recv().map_err(|e| err(e.to_string()))?,
    ))
}
fn transition(animate: bool) -> Transition {
    // Upstream maps the CLI's `center` to Grow at the center position.
    Transition {
        transition_type: if animate {
            TransitionType::Grow
        } else {
            TransitionType::None
        },
        duration: 0.18,
        step: NonZeroU8::new(90).unwrap(),
        fps: 60,
        angle: 45.,
        pos: Position::new(Coord::Percent(0.5), Coord::Percent(0.5)),
        bezier: (0.333333, 0.666667, 0.666667, 1.),
        wave: (20., 20.),
        invert_y: false,
    }
}
fn check_output_dimensions(dim: (u32, u32)) -> Result<()> {
    if dim.0 == 0 || dim.1 == 0 || u64::from(dim.0) * u64::from(dim.1) > 134_217_728 {
        return Err(err("Invalid or excessive wallpaper output dimensions"));
    }
    Ok(())
}
fn pixels(image: &DynamicImage, dim: (u32, u32), format: PixelFormat) -> Result<Box<[u8]>> {
    check_output_dimensions(dim)?;
    let resized = image.resize_to_fill(dim.0, dim.1, FilterType::Lanczos3);
    let mut bytes = if format.channels() == 3 {
        resized.into_rgb8().into_raw()
    } else {
        resized.into_rgba8().into_raw()
    };
    if format.must_swap_r_and_b_channels() {
        for pixel in bytes.chunks_exact_mut(format.channels() as usize) {
            pixel.swap(0, 2);
        }
    }
    Ok(bytes.into_boxed_slice())
}
fn animation(
    path: &Path,
    dim: (u32, u32),
    format: PixelFormat,
    budget: &mut u64,
) -> Result<Option<ipc::Animation>> {
    let reader = ImageReader::open(path)
        .and_then(ImageReader::with_guessed_format)
        .context(path.display())?;
    let source_format = reader.format();
    let file = reader.into_inner();
    let (source_dim, mut frames) = match source_format {
        Some(ImageFormat::WebP) => {
            let decoder = image::codecs::webp::WebPDecoder::new(file)?;
            if !decoder.has_animation() {
                return Ok(None);
            }
            (decoder.dimensions(), decoder.into_frames())
        }
        Some(ImageFormat::Png) => {
            let decoder =
                image::codecs::png::PngDecoder::with_limits(file, image::Limits::default())?;
            if !decoder.is_apng()? {
                return Ok(None);
            }
            (decoder.dimensions(), decoder.apng()?.into_frames())
        }
        Some(ImageFormat::Gif) => {
            let decoder = image::codecs::gif::GifDecoder::new(file)?;
            (decoder.dimensions(), decoder.into_frames())
        }
        _ => return Ok(None),
    };
    let decoded_bytes = (u64::from(source_dim.0) * u64::from(source_dim.1)).saturating_mul(4);
    let target_pixels = u64::from(dim.0) * u64::from(dim.1);
    if decoded_bytes > MAX_ANIMATION_FRAME_BYTES || target_pixels > MAX_ANIMATION_FRAME_BYTES / 4 {
        return Err(err("Wallpaper animation frames are too large"));
    }
    // Count raw frame work and allow for awww's changed-pixel run markers.
    let frame_cost = decoded_bytes + target_pixels * 5;
    let mut charge_frame = || -> Result<()> {
        *budget = budget
            .checked_sub(frame_cost)
            .ok_or_else(|| err("Wallpaper animation exceeds the request's processing budget"))?;
        Ok(())
    };
    charge_frame()?;
    let Some(first) = frames.next() else {
        return Ok(None);
    };
    let first = first?;
    let delay = |frame: &image::Frame| {
        let (n, d) = frame.delay().numer_denom_ms();
        Nanos::from_nanos((u64::from(n) * 1_000_000) / u64::from(d.max(1)))
    };
    let mut first_duration = delay(&first);
    // awww compresses RGB triplets even when the daemon uses a four-channel framebuffer.
    let animation_format = if format.must_swap_r_and_b_channels() {
        PixelFormat::Rgb
    } else {
        PixelFormat::Bgr
    };
    let render = |frame: image::Frame| {
        pixels(
            &DynamicImage::ImageRgba8(frame.into_buffer()),
            dim,
            animation_format,
        )
    };
    let first = render(first)?;
    let mut previous = None;
    let mut compressor = Compressor::new();
    let mut compressed: Vec<(_, Nanos)> = Vec::new();
    for (index, frame) in frames.enumerate() {
        if index >= MAX_ANIMATION_FRAMES - 1 {
            return Err(err("Wallpaper animation has too many frames"));
        }
        charge_frame()?;
        let frame = frame?;
        let duration = delay(&frame);
        let current = render(frame)?;
        let prior = previous.as_deref().unwrap_or(first.as_ref());
        if let Some(pack) = compressor.compress(prior, &current, format) {
            compressed.push((pack, duration));
        } else if let Some(last) = compressed.last_mut() {
            last.1 += duration;
        } else {
            first_duration += duration;
        }
        previous = Some(current);
    }
    if let Some(previous) = previous {
        if let Some(pack) = compressor.compress(&previous, &first, format) {
            compressed.push((pack, first_duration));
        } else if let Some(last) = compressed.last_mut() {
            last.1 += first_duration;
        }
    }
    if compressed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(ipc::Animation {
            animation: compressed.into_boxed_slice(),
        }))
    }
}

struct OutputGroup {
    dim: (u32, u32),
    format: PixelFormat,
    names: Vec<String>,
}

fn group_outputs(outputs: &[BgInfo]) -> Vec<OutputGroup> {
    let mut groups: Vec<OutputGroup> = Vec::new();
    for output in outputs {
        let dim = output.real_dim();
        let format = output.pixel_format;
        let name = output.name.to_string();
        if let Some(group) = groups
            .iter_mut()
            .find(|g| g.dim == dim && g.format == format)
        {
            group.names.push(name);
        } else {
            groups.push(OutputGroup {
                dim,
                format,
                names: vec![name],
            });
        }
    }
    groups
}

fn build_request(
    path: &Path,
    image: &DynamicImage,
    outputs: &[BgInfo],
    animate: bool,
) -> Result<(awww_common::mmap::Mmap, bool)> {
    let path_string = path
        .to_str()
        .ok_or_else(|| err("awww requires UTF-8 image paths"))?
        .to_owned();
    if outputs.len() > u8::MAX as usize {
        return Err(err("Too many wallpaper outputs"));
    }
    let mut budget = MAX_ANIMATION_WORK_BYTES;
    let groups = group_outputs(outputs);
    let mut prepared = Vec::with_capacity(groups.len());
    for group in groups {
        check_output_dimensions(group.dim)?;
        let animation = animation(path, group.dim, group.format, &mut budget)?;
        prepared.push((group, animation));
    }
    let animated = prepared.iter().any(|(_, animation)| animation.is_some());
    let mut builder = ImageRequestBuilder::new(transition(animate))?;
    for (OutputGroup { dim, format, names }, animation) in prepared {
        builder.push(
            ImgSend {
                path: path_string.clone(),
                dim,
                format,
                img: pixels(image, dim, format)?,
            },
            "",
            "crop",
            None,
            "Lanczos3",
            &names,
            animation,
        );
    }
    Ok((builder.build(), animated))
}
fn lock_size((width, height): (u32, u32), outputs: &[BgInfo]) -> Option<(u32, u32)> {
    let (num, den) = outputs
        .iter()
        .flat_map(|output| {
            let (w, h) = output.real_dim();
            [(w, width), (h, height)]
        })
        .map(|(edge, side)| (u64::from(edge), u64::from(side)))
        .max_by(|a, b| (a.0 * b.1).cmp(&(b.0 * a.1)))?;
    if num >= den {
        return None;
    }
    let scale = |side: u32| (u64::from(side) * num).div_ceil(den) as u32;
    let (w, h) = (scale(width), scale(height));
    (u64::from(w) * u64::from(h) * 4 <= u64::from(width) * u64::from(height) * 3).then_some((w, h))
}
fn cover(image: DynamicImage, outputs: &[BgInfo]) -> DynamicImage {
    match lock_size((image.width(), image.height()), outputs) {
        Some((width, height)) => image.resize_exact(width, height, FilterType::Lanczos3),
        None => image,
    }
}
fn lock_target(
    lock: &Path,
    source: &Path,
    dim: (u32, u32),
    copy: bool,
    outputs: &[BgInfo],
) -> Result<(PathBuf, Option<(u32, u32)>)> {
    match lock_size(dim, outputs).filter(|_| copy) {
        Some((w, h)) => Ok((
            lock_cache(lock).join(format!("{}-{w}x{h}.jpg", source_hash(source)?)),
            Some((w, h)),
        )),
        None => Ok((source.to_owned(), None)),
    }
}
fn points_to(link: &Path, target: &Path) -> bool {
    link.canonicalize()
        .is_ok_and(|link| target.canonicalize().is_ok_and(|target| link == target))
}
fn update_lock(
    lock: &Path,
    source: &Path,
    dim: (u32, u32),
    image: &DynamicImage,
    outputs: &[BgInfo],
    copy: bool,
) -> Result<()> {
    let (target, size) = lock_target(lock, source, dim, copy, outputs)?;
    if points_to(lock, &target) {
        return Ok(());
    }
    if let Some((width, height)) = size {
        let copy = image.resize_exact(width, height, FilterType::Lanczos3);
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, 95).encode_image(&copy.into_rgb8())?;
        runtime::atomic_write(&target, &jpeg)?;
    }
    let previous = fs::read_link(lock).ok();
    update_link(lock, &target, |_| Ok(true))?;
    if let Ok(entries) = fs::read_dir(lock_cache(lock)) {
        for path in entries.flatten().map(|entry| entry.path()) {
            if path != target && previous.as_deref().and_then(Path::file_name) != path.file_name() {
                let _ = fs::remove_file(path);
            }
        }
    }
    Ok(())
}
fn ensure_lock(
    lock: &Path,
    current: &Path,
    outputs: impl FnOnce() -> Option<Box<[BgInfo]>>,
) -> Result<()> {
    let Ok(source) = current.canonicalize() else {
        return Ok(());
    };
    let copy = format!("{}-", source_hash(&source)?);
    let valid = lock.canonicalize().is_ok_and(|target| {
        if target == source {
            return true;
        }
        let Some((width, height)) = target
            .file_name()
            .and_then(|name| name.to_str()?.strip_prefix(&copy)?.strip_suffix(".jpg"))
            .and_then(|size| size.split_once('x'))
            .and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)))
        else {
            return false;
        };
        target.is_file()
            && outputs().is_none_or(|outputs| {
                outputs.iter().all(|output| {
                    let (w, h) = output.real_dim();
                    w <= width && h <= height
                })
            })
    });
    if !valid {
        update_link(lock, &source, |_| Ok(true))?;
    }
    Ok(())
}
pub(crate) fn ensure_links() -> Result<()> {
    let Some(_guard) = runtime::lock("hype-wallpaper.lock", Duration::ZERO)? else {
        return Ok(());
    };
    ensure(&current_link(), &wallpaper_dir())?;
    ensure_lock(&lock_link(), &current_link(), || {
        outputs(Duration::from_millis(200)).ok()
    })
}
fn cached_image(output: &str) -> Option<String> {
    let data = cache::read_cache_file(output).ok()?;
    let entry = cache::get_previous_image_cache(output, "", &data).ok()??;
    Some(entry.img_path.to_owned())
}
fn restored_from_cache(
    source: &Path,
    outputs: &[BgInfo],
    lock: &Path,
    cached: impl Fn(&str) -> Option<String>,
) -> bool {
    let Some(path) = source.to_str().filter(|path| !path.contains('\'')) else {
        return false;
    };
    if !outputs
        .iter()
        .all(|output| cached(&output.name).as_deref() == Some(path))
    {
        return false;
    }
    let Some(mut decoder) = ImageReader::open(source)
        .ok()
        .and_then(|reader| reader.with_guessed_format().ok())
        .and_then(|reader| reader.into_decoder().ok())
    else {
        return false;
    };
    if !matches!(decoder.orientation(), Ok(Orientation::NoTransforms)) {
        return false;
    }
    let copy = !decoder.color_type().has_alpha();
    lock_target(lock, source, decoder.dimensions(), copy, outputs)
        .is_ok_and(|(target, _)| points_to(lock, &target))
}
fn lock_copy_allowed(alpha: bool, orientation: Orientation, animated: bool) -> bool {
    !alpha && !animated && orientation == Orientation::NoTransforms
}
fn apply(path: &Path, outputs: &[BgInfo], animate: bool) -> Result<bool> {
    if outputs.is_empty() {
        return Ok(false);
    }
    let path = path.canonicalize().context(path.display())?;
    let (image, orientation) = decode(&path)?;
    let dim = (image.width(), image.height());
    let image = cover(image, outputs);
    let (request, animated) = build_request(&path, &image, outputs, animate)?;
    if !matches!(
        request_at(
            &socket_path(),
            RequestSend::Img(request),
            Duration::from_secs(5)
        )?,
        Answer::Ok
    ) {
        return Err(err("awww did not accept the wallpaper"));
    }
    let copy = lock_copy_allowed(image.color().has_alpha(), orientation, animated);
    let lock = lock_link();
    if let Err(error) = update_lock(&lock, &path, dim, &image, outputs, copy) {
        eprintln!("Lock screen wallpaper copy failed: {error}");
        let _ = update_link(&lock, &path, |_| Ok(true));
    }
    Ok(true)
}
pub async fn run(args: &[String]) -> Result<()> {
    let action = args.first().map(String::as_str).unwrap_or("");
    // The sleep locker calls `ensure` in-process and must not wait behind a wallpaper change.
    let wait = Duration::from_secs(if action == "ensure" { 0 } else { 2 });
    let Some(guard) = runtime::lock("hype-wallpaper.lock", wait)? else {
        return Ok(());
    };
    let dir = wallpaper_dir();
    let current = current_link();
    match action {
        "ensure" => {
            ensure(&current, &dir)?;
            ensure_lock(&lock_link(), &current, || {
                outputs(Duration::from_millis(200)).ok()
            })?;
        }
        "init" | "sync" => {
            if current.is_file() {
                let (started, outputs) = daemon().await?;
                let restored = action == "init"
                    && started
                    && current.canonicalize().is_ok_and(|source| {
                        restored_from_cache(&source, &outputs, &lock_link(), cached_image)
                    });
                if !restored {
                    apply(&current, &outputs, false)?;
                }
            } else if let Some(first) = images(&dir).into_iter().next() {
                let (_, outputs) = daemon().await?;
                update_link(&current, &first, |path| apply(path, &outputs, false))?;
            }
        }
        "random" => {
            let mut images = images(&dir);
            if images.len() > 1 {
                images.retain(|image| !points_to(&current, image));
            }
            if !images.is_empty() {
                let image = &images[rand::rng().random_range(0..images.len())];
                let (_, outputs) = daemon().await?;
                update_link(&current, image, |path| apply(path, &outputs, true))?;
            }
        }
        "select" => {
            if !crate::dialog::claim()? {
                return Ok(());
            }
            let images = images(&dir);
            if images.is_empty() {
                return Ok(());
            }
            drop(guard);
            let cache = runtime::cache_dir().join("hype-niri/wallpapers");
            let items: Vec<_> = images
                .iter()
                .map(|path| (label(path.strip_prefix(&dir).unwrap_or(path)), path.clone()))
                .collect();
            let thumbnails = cache.clone();
            let picked = crate::dialog::images_lazy("Wallpaper", &items, move |path| {
                thumbnail(path, &thumbnails).ok()
            })
            .await;
            if let Err(error) = prune_thumbnails(&cache, &images) {
                eprintln!("Wallpaper thumbnail cleanup failed: {error}");
            }
            let Some(index) = picked? else {
                return Ok(());
            };
            let image = images
                .get(index)
                .ok_or_else(|| err("Invalid wallpaper selection"))?;
            let _guard = runtime::lock("hype-wallpaper.lock", Duration::from_secs(2))?
                .ok_or_else(|| err("Another wallpaper change is still running"))?;
            if image.is_file() {
                let (_, outputs) = daemon().await?;
                update_link(&current, image, |path| apply(path, &outputs, true))?;
            }
        }
        path => {
            let image = Path::new(path);
            if !image.is_file() {
                return Err(err(
                    "Usage: hype-control wallpaper {ensure|init|sync|random|select|<path>}",
                ));
            }
            let (_, outputs) = daemon().await?;
            update_link(&current, image, |path| apply(path, &outputs, true))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    #[test]
    fn state_symlink_keeps_newlines_and_cleans_staging() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("wallpapers");
        fs::create_dir(&dir).unwrap();
        let image = dir.join("one\ntwo.PNG");
        fs::write(&image, []).unwrap();
        let link = temp.path().join("state/current_wallpaper");
        ensure(&link, &dir).unwrap();
        assert_eq!(link.canonicalize().unwrap(), image);
        assert_eq!(label(&image), format!("{}/one\\ntwo.PNG", dir.display()));
        assert_eq!(fs::read_dir(link.parent().unwrap()).unwrap().count(), 1);
    }
    #[test]
    fn unapplied_wallpaper_preserves_selection() {
        let temp = tempfile::tempdir().unwrap();
        let old = temp.path().join("old.png");
        let new = temp.path().join("new.png");
        let link = temp.path().join("state/current_wallpaper");
        fs::write(&old, []).unwrap();
        fs::write(&new, []).unwrap();
        update_link(&link, &old, |_| Ok(true)).unwrap();
        assert!(update_link(&link, &new, |_| Err(err("Rejected"))).is_err());
        update_link(&link, &new, |_| Ok(false)).unwrap();
        assert_eq!(fs::read_link(&link).unwrap(), old);
        assert_eq!(fs::read_dir(link.parent().unwrap()).unwrap().count(), 1);
        update_link(&link, &new, |image| {
            assert_eq!(image, new);
            assert_eq!(fs::read_link(&link).unwrap(), old);
            Ok(true)
        })
        .unwrap();
        assert_eq!(fs::read_link(&link).unwrap(), new);
    }
    #[test]
    fn discovery_skips_unreadable_and_non_utf8_entries_and_symlink_directories() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        fs::create_dir(dir.join("nested")).unwrap();
        fs::write(dir.join("nested/1.jpg"), []).unwrap();
        fs::write(dir.join("2.webp"), []).unwrap();
        fs::write(dir.join("ignored.txt"), []).unwrap();
        symlink(dir, dir.join("nested/loop")).unwrap();
        symlink(dir.join("2.webp"), dir.join("linked.png")).unwrap();
        fs::write(dir.join(std::ffi::OsStr::from_bytes(b"latin\xff.png")), []).unwrap();
        let locked = dir.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
        let found = images(dir);
        fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        assert_eq!(
            found,
            [
                dir.join("2.webp"),
                dir.join("linked.png"),
                dir.join("nested/1.jpg")
            ]
        );
    }
    #[test]
    fn thumbnail_cache_changes_with_source_and_limits_dimensions() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("photo.png");
        let cache = temp.path().join("cache");
        DynamicImage::new_rgb8(512, 256).save(&path).unwrap();
        let first = thumbnail(&path, &cache).unwrap();
        assert_eq!(image::image_dimensions(&first).unwrap(), (256, 128));
        assert_eq!(thumbnail(&path, &cache).unwrap(), first);
        DynamicImage::new_rgb8(32, 64).save(&path).unwrap();
        let second = thumbnail(&path, &cache).unwrap();
        assert_ne!(second, first);
        fs::write(cache.join("unrelated.png"), b"kept").unwrap();
        prune_thumbnails(&cache, std::slice::from_ref(&path)).unwrap();
        assert!(!first.exists() && second.exists());
        assert!(cache.join("unrelated.png").exists());
    }
    #[test]
    fn pixel_order_matches_daemon_formats() {
        let image =
            DynamicImage::ImageRgb8(image::RgbImage::from_pixel(1, 1, image::Rgb([10, 20, 30])));
        assert_eq!(
            &*pixels(&image, (1, 1), PixelFormat::Rgb).unwrap(),
            &[30, 20, 10]
        );
        assert_eq!(
            &*pixels(&image, (1, 1), PixelFormat::Bgr).unwrap(),
            &[10, 20, 30]
        );
        assert_eq!(
            &*pixels(&image, (1, 1), PixelFormat::Abgr).unwrap(),
            &[10, 20, 30, 255]
        );
    }
    #[test]
    fn outputs_share_matching_physical_size_and_format() {
        let output = |name: &str, dim, scale, pixel_format| BgInfo {
            name: name.into(),
            dim,
            scale_factor: ipc::Scale::Output(std::num::NonZeroI32::new(scale).unwrap()),
            img: ipc::BgImg::Color([0, 0, 0, 255]),
            pixel_format,
        };
        let outputs = [
            output("DP-1", (1920, 1080), 1, PixelFormat::Bgr),
            output("DP-2", (960, 540), 2, PixelFormat::Bgr),
            output("DP-3", (1920, 1080), 1, PixelFormat::Abgr),
        ];
        let groups = group_outputs(&outputs);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].dim, (1920, 1080));
        assert_eq!(groups[0].names, ["DP-1", "DP-2"]);
        assert_eq!(groups[1].names, ["DP-3"]);
    }
    #[test]
    fn upstream_native_wire_roundtrip_has_center_timing_and_pixels() {
        // Socket pairs exercise the actual memfd/SCM_RIGHTS transport without any live daemon.
        let (client, server) = UnixStream::pair().unwrap();
        let client = IpcSocket::new(client.into());
        let server = IpcSocket::new(server.into());
        let mut builder = ImageRequestBuilder::new(transition(true)).unwrap();
        builder.push(
            ImgSend {
                path: "/tmp/name\nwith tab\t.png".into(),
                img: vec![3, 2, 1].into_boxed_slice(),
                dim: (1, 1),
                format: PixelFormat::Bgr,
            },
            "",
            "crop",
            None,
            "Lanczos3",
            &[],
            None,
        );
        RequestSend::Img(builder.build()).send(&client).unwrap();
        let ipc::RequestRecv::Img(request) = ipc::RequestRecv::receive(server.recv().unwrap())
        else {
            panic!("wrong request")
        };
        assert!(matches!(
            request.transition.transition_type,
            TransitionType::Grow
        ));
        assert_eq!(request.transition.duration, 0.18);
        assert_eq!(
            request.transition.bezier,
            (0.333333, 0.666667, 0.666667, 1.)
        );
        assert_eq!(request.imgs[0].dim, (1, 1));
        assert_eq!(request.imgs[0].img.bytes(), &[3, 2, 1]);
        assert_eq!(request.imgs[0].path.str(), "/tmp/name\nwith tab\t.png");
        Answer::Ok.send(&server).unwrap();
        assert!(matches!(
            Answer::receive(client.recv().unwrap()),
            Answer::Ok
        ));
    }
    #[test]
    fn query_fixture_preserves_physical_output_scale() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("awww.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let socket = IpcSocket::new(stream.into());
            assert!(matches!(
                ipc::RequestRecv::receive(socket.recv().unwrap()),
                ipc::RequestRecv::Query
            ));
            Answer::Info(
                vec![BgInfo {
                    name: "DP-1".into(),
                    dim: (1280, 800),
                    scale_factor: ipc::Scale::Fractional(std::num::NonZeroI32::new(180).unwrap()),
                    img: ipc::BgImg::Color([0, 0, 0, 255]),
                    pixel_format: PixelFormat::Bgr,
                }]
                .into_boxed_slice(),
            )
            .send(&socket)
            .unwrap();
        });
        let Answer::Info(outputs) =
            request_at(&path, RequestSend::Query, Duration::from_secs(5)).unwrap()
        else {
            panic!("wrong reply");
        };
        assert_eq!(outputs[0].real_dim(), (1920, 1200));
        server.join().unwrap();
    }
    #[test]
    fn missing_socket_error_names_the_socket() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("awww.sock");
        let Err(error) = request_at(&path, RequestSend::Ping, Duration::from_millis(50)) else {
            panic!("connected to a missing socket");
        };
        assert!(
            error.to_string().contains(&*path.to_string_lossy()),
            "{error}"
        );
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::NotFound
        );
    }
    #[test]
    fn silent_daemon_is_an_error_not_a_panic() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("awww.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let (done, wait) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (_stream, _) = listener.accept().unwrap();
            let _ = wait.recv();
        });
        assert!(request_at(&path, RequestSend::Query, Duration::from_millis(50)).is_err());
        done.send(()).unwrap();
        server.join().unwrap();
    }
    #[test]
    fn closed_or_malformed_answers_are_errors_not_panics() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("awww.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let info_without_memory = [8u64.to_ne_bytes(), [0; 8]].concat();
        let replies = [vec![], vec![5, 0, 0], vec![0; 16], info_without_memory];
        let count = replies.len();
        let server = std::thread::spawn(move || {
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 16];
                std::io::Read::read_exact(&mut stream, &mut request).unwrap();
                std::io::Write::write_all(&mut stream, &reply).unwrap();
            }
        });
        for _ in 0..count {
            let Err(error) = request_at(&path, RequestSend::Query, Duration::from_secs(5)) else {
                panic!("accepted a malformed answer");
            };
            assert!(
                error.to_string().contains("without a valid answer"),
                "{error}"
            );
        }
        server.join().unwrap();
    }
    fn output(name: &str, dim: (u32, u32)) -> BgInfo {
        BgInfo {
            name: name.into(),
            dim,
            scale_factor: ipc::Scale::Output(std::num::NonZeroI32::new(1).unwrap()),
            img: ipc::BgImg::Color([0, 0, 0, 255]),
            pixel_format: PixelFormat::Abgr,
        }
    }
    #[test]
    fn lock_size_keeps_aspect_and_covers_every_output() {
        let outputs = [output("eDP-1", (2880, 1800)), output("DP-3", (2560, 1440))];
        assert_eq!(lock_size((6600, 3600), &outputs), Some((3300, 1800)));
        assert_eq!(lock_size((7680, 4320), &outputs), Some((3200, 1800)));
        assert_eq!(lock_size((5996, 4002), &outputs), Some((2880, 1923)));
        assert_eq!(lock_size((2560, 1440), &outputs), None);
        assert_eq!(lock_size((2900, 1813), &outputs), None);
        assert_eq!(lock_size((6600, 3600), &[]), None);
    }
    #[test]
    fn cover_resamples_large_sources_to_the_lock_size_only() {
        let outputs = [output("eDP-1", (288, 180)), output("DP-3", (256, 144))];
        let large = cover(DynamicImage::new_rgb8(660, 360), &outputs);
        assert_eq!((large.width(), large.height()), (330, 180));
        let small = cover(DynamicImage::new_rgb8(290, 181), &outputs);
        assert_eq!((small.width(), small.height()), (290, 181));
    }
    #[test]
    fn lock_copy_follows_source_and_outputs() {
        let temp = tempfile::tempdir().unwrap();
        let lock = temp.path().join("state/lock_wallpaper");
        let first = temp.path().join("first.png");
        let second = temp.path().join("second.png");
        let image = DynamicImage::new_rgb8(600, 360);
        image.save(&first).unwrap();
        image.save(&second).unwrap();
        let (first, second) = (
            first.canonicalize().unwrap(),
            second.canonicalize().unwrap(),
        );
        let outputs = [output("eDP-1", (288, 180)), output("DP-3", (256, 144))];
        let base = cover(image.clone(), &outputs);
        update_lock(&lock, &first, (600, 360), &base, &outputs, true).unwrap();
        let copy = lock.canonicalize().unwrap();
        assert_eq!(copy.extension().unwrap(), "jpg");
        assert_eq!(image::image_dimensions(&copy).unwrap(), (300, 180));
        let written = fs::metadata(&copy).unwrap().modified().unwrap();
        update_lock(&lock, &first, (600, 360), &image, &outputs, true).unwrap();
        assert_eq!(fs::metadata(&copy).unwrap().modified().unwrap(), written);
        assert!(restored_from_cache(&first, &outputs, &lock, |_| Some(
            first.to_str().unwrap().into()
        )));
        assert!(!restored_from_cache(&first, &outputs, &lock, |name| {
            (name == "eDP-1").then(|| first.to_str().unwrap().into())
        }));
        let wider = [output("DP-3", (576, 360))];
        assert!(!restored_from_cache(&first, &wider, &lock, |_| Some(
            first.to_str().unwrap().into()
        )));
        update_lock(&lock, &second, (600, 360), &image, &outputs, true).unwrap();
        let second_copy = lock.canonicalize().unwrap();
        assert!(copy.exists());
        assert_eq!(fs::read_dir(lock_cache(&lock)).unwrap().count(), 2);
        update_lock(&lock, &second, (600, 360), &image, &outputs, false).unwrap();
        assert_eq!(fs::read_link(&lock).unwrap(), second);
        assert!(!copy.exists() && second_copy.exists());
        update_lock(&lock, &first, (600, 360), &image, &outputs, false).unwrap();
        assert_eq!(fs::read_dir(lock_cache(&lock)).unwrap().count(), 0);
        assert_eq!(fs::read_dir(lock.parent().unwrap()).unwrap().count(), 2);
    }
    #[test]
    fn login_skip_needs_a_source_awww_restores_as_applied() {
        let temp = tempfile::tempdir().unwrap();
        let lock = temp.path().join("state/lock_wallpaper");
        let outputs = [output("DP-1", (300, 180))];
        let skip = |source: &Path| {
            restored_from_cache(source, &outputs, &lock, |_| source.to_str().map(Into::into))
        };
        let save = |name: &str, image: &DynamicImage| {
            let path = temp.path().join(name);
            image.save(&path).unwrap();
            path.canonicalize().unwrap()
        };
        let opaque = DynamicImage::new_rgb8(600, 360);
        let plain = save("plain.png", &opaque);
        update_lock(&lock, &plain, (600, 360), &opaque, &outputs, true).unwrap();
        assert!(skip(&plain));
        let quoted = save("Monet's garden.png", &opaque);
        update_lock(&lock, &quoted, (600, 360), &opaque, &outputs, true).unwrap();
        assert!(!skip(&quoted));
        let translucent = DynamicImage::new_rgba8(600, 360);
        let alpha = save("alpha.png", &translucent);
        update_lock(&lock, &alpha, (600, 360), &translucent, &outputs, false).unwrap();
        assert!(skip(&alpha));
        update_lock(&lock, &alpha, (600, 360), &translucent, &outputs, true).unwrap();
        assert!(!skip(&alpha));
        let rotated = temp.path().join("rotated.jpg");
        let mut encoder = JpegEncoder::new(fs::File::create(&rotated).unwrap());
        image::ImageEncoder::set_exif_metadata(
            &mut encoder,
            b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0".to_vec(),
        )
        .unwrap();
        opaque.write_with_encoder(encoder).unwrap();
        let rotated = rotated.canonicalize().unwrap();
        update_lock(&lock, &rotated, (600, 360), &opaque, &outputs, true).unwrap();
        assert!(!skip(&rotated));
    }
    #[test]
    fn lock_copy_only_for_still_opaque_unrotated_sources() {
        assert!(lock_copy_allowed(false, Orientation::NoTransforms, false));
        assert!(!lock_copy_allowed(true, Orientation::NoTransforms, false));
        assert!(!lock_copy_allowed(false, Orientation::Rotate90, false));
        assert!(!lock_copy_allowed(false, Orientation::NoTransforms, true));
    }
    #[test]
    fn lock_link_always_resolves_to_the_current_wallpaper() {
        let temp = tempfile::tempdir().unwrap();
        let lock = temp.path().join("state/lock_wallpaper");
        let current = temp.path().join("state/current_wallpaper");
        let first = temp.path().join("first.png");
        let second = temp.path().join("second.png");
        let image = DynamicImage::new_rgb8(600, 360);
        image.save(&first).unwrap();
        image.save(&second).unwrap();
        let (first, second) = (
            first.canonicalize().unwrap(),
            second.canonicalize().unwrap(),
        );
        let unknown = || None;
        update_link(&current, &first, |_| Ok(true)).unwrap();
        ensure_lock(&lock, &current, unknown).unwrap();
        assert_eq!(fs::read_link(&lock).unwrap(), first);
        update_lock(
            &lock,
            &first,
            (600, 360),
            &image,
            &[output("DP-1", (300, 180))],
            true,
        )
        .unwrap();
        let copy = fs::read_link(&lock).unwrap();
        ensure_lock(&lock, &current, unknown).unwrap();
        assert_eq!(fs::read_link(&lock).unwrap(), copy);
        ensure_lock(&lock, &current, || {
            Some([output("DP-1", (300, 180))].into())
        })
        .unwrap();
        assert_eq!(fs::read_link(&lock).unwrap(), copy);
        ensure_lock(&lock, &current, || {
            Some([output("DP-2", (576, 360))].into())
        })
        .unwrap();
        assert_eq!(fs::read_link(&lock).unwrap(), first);
        update_link(&current, &second, |_| Ok(true)).unwrap();
        ensure_lock(&lock, &current, unknown).unwrap();
        assert_eq!(fs::read_link(&lock).unwrap(), second);
        fs::remove_file(&second).unwrap();
        update_link(&current, &first, |_| Ok(true)).unwrap();
        ensure_lock(&lock, &current, unknown).unwrap();
        assert_eq!(fs::read_link(&lock).unwrap(), first);
    }
    #[test]
    fn animated_images_encode_loop_deltas() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("animated.gif");
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(fs::File::create(&path).unwrap());
            for color in [[255, 0, 0, 255], [0, 0, 255, 255]] {
                let frame = image::Frame::from_parts(
                    image::RgbaImage::from_pixel(2, 2, image::Rgba(color)),
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(80, 1),
                );
                encoder.encode_frame(frame).unwrap();
            }
        }
        for format in [PixelFormat::Bgr, PixelFormat::Abgr, PixelFormat::Argb] {
            let mut budget = 200;
            let sequence = animation(&path, (4, 4), format, &mut budget)
                .unwrap()
                .unwrap();
            assert_eq!(sequence.animation.len(), 2);
            assert_eq!(sequence.animation[0].1.into_timespec().tv_nsec, 80_000_000);
            let first_frame =
                DynamicImage::ImageRgb8(image::RgbImage::from_pixel(2, 2, image::Rgb([255, 0, 0])));
            let mut buffer = pixels(&first_frame, (4, 4), format).unwrap();
            awww_common::compression::Decompressor::new()
                .decompress(&sequence.animation[0].0, &mut buffer, format)
                .unwrap();
            let blue = if format.must_swap_r_and_b_channels() {
                [255, 0, 0]
            } else {
                [0, 0, 255]
            };
            assert_eq!(&buffer[..3], &blue);
            assert!(animation(&path, (4, 4), format, &mut budget).is_err());
        }
    }
}
