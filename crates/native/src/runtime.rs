use crate::{Context, Result, err};
use gtk::glib;
use std::os::unix::process::CommandExt;
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions, TryLockError},
    io::Write,
    ops::Range,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        },
    },
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

pub fn home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| err("HOME is unset"))
}
pub fn config_dir() -> PathBuf {
    xdg_dir(std::env::var_os("XDG_CONFIG_HOME"), ".config")
}
pub fn state_dir() -> PathBuf {
    xdg_dir(std::env::var_os("XDG_STATE_HOME"), ".local/state")
}
pub fn cache_dir() -> PathBuf {
    xdg_dir(std::env::var_os("XDG_CACHE_HOME"), ".cache")
}
fn xdg_dir(value: Option<OsString>, fallback: &str) -> PathBuf {
    value
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| glib::home_dir().join(fallback))
}
pub fn uid() -> u32 {
    unsafe { libc::geteuid() }
}

pub(crate) struct Process {
    fd: OwnedFd,
    pub(crate) pid: u32,
}

impl Process {
    pub(crate) fn open(pid: u32) -> std::io::Result<Option<Self>> {
        if pid == 0 || pid > i32::MAX as u32 {
            return Ok(None);
        }
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        if fd >= 0 {
            return Ok(Some(Self {
                fd: unsafe { OwnedFd::from_raw_fd(fd as i32) },
                pid,
            }));
        }
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(None)
        } else {
            Err(error)
        }
    }

    pub(crate) fn terminate(&self) -> std::io::Result<bool> {
        self.signal(libc::SIGTERM)
    }

    pub(crate) fn kill(&self) -> std::io::Result<bool> {
        self.signal(libc::SIGKILL)
    }

    pub(crate) fn signal(&self, signal: i32) -> std::io::Result<bool> {
        let sent = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                self.fd.as_raw_fd(),
                signal,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        };
        if sent < 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
            return Ok(false);
        }
        Ok(true)
    }

    pub(crate) fn exited(&self) -> std::io::Result<bool> {
        let mut poll = libc::pollfd {
            fd: self.fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut poll, 1, 0) };
        if ready < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(ready > 0)
    }
}
fn owned_dir(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink() && m.uid() == uid())
}
fn private_dir(path: &Path) -> bool {
    owned_dir(path)
        && fs::symlink_metadata(path).is_ok_and(|metadata| metadata.mode() & 0o777 == 0o700)
}
pub fn dir() -> Result<PathBuf> {
    let preferred = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", uid())));
    resolve_dir(
        &preferred,
        &PathBuf::from(format!("/tmp/hype-niri-{}", uid())),
    )
}
fn resolve_dir(preferred: &Path, fallback: &Path) -> Result<PathBuf> {
    if preferred.is_absolute() && private_dir(preferred) {
        return Ok(preferred.into());
    }
    fallback_dir(fallback)
}
fn fallback_dir(path: &Path) -> Result<PathBuf> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        created => created.context(path.display())?,
    }
    if !owned_dir(path) {
        return Err(err("Unsafe runtime directory"));
    }
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .context(path.display())?;
    let metadata = directory.metadata().context(path.display())?;
    if metadata.uid() != uid() {
        return Err(err("Runtime directory owner changed"));
    }
    directory
        .set_permissions(fs::Permissions::from_mode(0o700))
        .context(path.display())?;
    Ok(path.into())
}
pub struct Lock(File);
const LOCK_POLL: Duration = Duration::from_millis(10);
fn lock_file(name: &str) -> Result<File> {
    if Path::new(name).components().count() != 1 {
        return Err(err("Invalid lock name"));
    }
    let path = dir()?.join(name);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
        .context(path.display())?;
    let metadata = file.metadata().context(path.display())?;
    if metadata.uid() != uid() || !metadata.is_file() {
        return Err(err("Unsafe lock file"));
    }
    Ok(file)
}
pub(crate) fn lock_blocking(name: &str) -> Result<Lock> {
    let file = lock_file(name)?;
    file.lock().context(name)?;
    Ok(Lock(file))
}
fn acquired(file: &File) -> std::io::Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(error)) => Err(error),
    }
}
pub fn lock(name: &str, timeout: Duration) -> Result<Option<Lock>> {
    let file = lock_file(name)?;
    let deadline = Instant::now() + timeout;
    while !acquired(&file).context(name)? {
        if Instant::now() >= deadline {
            return Ok(None);
        }
        std::thread::sleep(LOCK_POLL);
    }
    Ok(Some(Lock(file)))
}
pub(crate) async fn lock_async(name: &str, timeout: Duration) -> Result<Option<Lock>> {
    let file = lock_file(name)?;
    Ok(acquired_within(&file, timeout)
        .await
        .context(name)?
        .then_some(Lock(file)))
}
async fn acquired_within(file: &File, timeout: Duration) -> std::io::Result<bool> {
    let deadline = Instant::now() + timeout;
    while !acquired(file)? {
        if Instant::now() >= deadline {
            return Ok(false);
        }
        glib::timeout_future(LOCK_POLL).await;
    }
    Ok(true)
}
impl Lock {
    pub(crate) fn inherit(&self, command: &mut Command) {
        let fd = self.0.as_raw_fd();
        // flock stays held until the last copy of this file descriptor closes.
        // Change CLOEXEC in the child only, leaving all other locks private.
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
}
pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(err(format!(
            "Refusing symlink destination: {}",
            path.display()
        )));
    }
    let parent = path
        .parent()
        .ok_or_else(|| err("Missing parent directory"))?;
    fs::create_dir_all(parent).context(parent.display())?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).context(parent.display())?;
    temp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))
        .context(path.display())?;
    temp.write_all(data).context(path.display())?;
    temp.as_file().sync_all().context(path.display())?;
    temp.persist(path)
        .map_err(|error| error.error)
        .context(path.display())?;
    Ok(())
}
pub(crate) fn matches_process(pid: i32, name: &str) -> bool {
    let Ok(status) = fs::read_to_string(format!("/proc/{pid}/status")) else {
        return false;
    };
    let mut named = false;
    let mut live = false;
    for line in status.lines() {
        if let Some(value) = line.strip_prefix("Name:") {
            named = value.trim() == name;
        } else if let Some(value) = line.strip_prefix("State:") {
            live = !value.trim_start().starts_with(['Z', 'X', 'x']);
            break;
        }
    }
    named && live && status_uid(&status, 1) == Some(uid())
}
pub(crate) fn status_uid(status: &str, index: usize) -> Option<u32> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))?
        .split_whitespace()
        .nth(index)?
        .parse()
        .ok()
}
pub(crate) fn start_time(pid: u32) -> Option<u64> {
    parse_start_time(&fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}
pub(crate) fn parse_start_time(stat: &str) -> Option<u64> {
    stat_field(stat, 19)
}
pub(crate) fn stat_field(stat: &str, index: usize) -> Option<u64> {
    // The command name may contain spaces or parentheses; fields follow the last ')'.
    stat.rsplit_once(") ")?
        .1
        .split_whitespace()
        .nth(index)?
        .parse()
        .ok()
}
pub(crate) fn pids() -> impl Iterator<Item = i32> {
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
}
pub(crate) fn named_processes(name: &str) -> impl Iterator<Item = i32> {
    pids().filter(move |pid| matches_process(*pid, name))
}
pub(crate) fn processes(matches: impl Fn(i32) -> bool) -> Vec<Process> {
    pids()
        .filter(|pid| matches(*pid))
        // Recheck after opening the pidfd so PID reuse cannot signal another process.
        .filter_map(|pid| {
            Process::open(pid as u32)
                .ok()
                .flatten()
                .filter(|_| matches(pid))
        })
        .collect()
}
fn wayland_display(environ: &[u8]) -> &[u8] {
    environ
        .split(|byte| *byte == 0)
        .find_map(|entry| entry.strip_prefix(b"WAYLAND_DISPLAY="))
        .unwrap_or_default()
}
pub(crate) fn same_session(pid: i32) -> bool {
    let display = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_default();
    fs::read(format!("/proc/{pid}/environ"))
        .is_ok_and(|environ| wayland_display(&environ) == display.as_bytes())
}
pub(crate) fn signal_matching(signal: i32, matches: impl Fn(i32) -> bool) -> bool {
    let mut sent = false;
    for process in processes(matches) {
        sent |= process.signal(signal).unwrap_or(false);
    }
    sent
}
pub const WAYBAR_CAFFEINE: i32 = 15;
pub const WAYBAR_POWER_PROFILE: i32 = 16;
pub const WAYBAR_STEALTH: i32 = 18;
pub fn signal_waybar(offset: i32) -> Result<()> {
    signal_matching(libc::SIGRTMIN() + offset, |pid| {
        matches_process(pid, "waybar")
    });
    Ok(())
}
fn real_uid(pid: i32) -> Option<u32> {
    status_uid(&fs::read_to_string(format!("/proc/{pid}/status")).ok()?, 0)
}
pub(crate) fn same_exe(running: &Path, expected: &Path) -> bool {
    let running = running.as_os_str().as_bytes();
    let expected = expected.as_os_str().as_bytes();
    running == expected || running.strip_suffix(b" (deleted)") == Some(expected)
}
const WAYBAR: &str = "/usr/bin/waybar";
const USER_UIDS: Range<u32> = 1000..65534;
fn user_waybar(exe: &Path, uid: u32) -> bool {
    same_exe(exe, Path::new(WAYBAR)) && USER_UIDS.contains(&uid)
}
pub fn signal_user_waybars(offset: i32) {
    signal_matching(libc::SIGRTMIN() + offset, |pid| {
        fs::read_link(format!("/proc/{pid}/exe"))
            .is_ok_and(|exe| real_uid(pid).is_some_and(|uid| user_waybar(&exe, uid)))
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn user_waybar_needs_the_real_binary_and_a_login_uid() {
        assert_eq!(real_uid(std::process::id() as i32), Some(uid()));
        for (exe, uid, expected) in [
            ("/usr/bin/waybar", 1000, true),
            ("/usr/bin/waybar (deleted)", 60000, true),
            ("/usr/bin/waybar", 999, false),
            ("/usr/bin/waybar", 65534, false),
            ("/usr/bin/waybar", 0, false),
            ("/usr/local/bin/waybar", 1000, false),
            ("/usr/bin/waybar-old", 1000, false),
            ("/usr/bin/sleep", 1000, false),
        ] {
            assert_eq!(user_waybar(Path::new(exe), uid), expected, "{exe} {uid}");
        }
    }
    #[test]
    fn session_follows_the_wayland_display_entry() {
        let environ = b"HOME=/home/user\0WAYLAND_DISPLAY=wayland-1\0";
        assert_eq!(wayland_display(environ), b"wayland-1");
        assert_eq!(wayland_display(b"HOME=/home/user\0"), b"");
        assert_eq!(wayland_display(b"XWAYLAND_DISPLAY=wayland-1\0"), b"");
        assert!(same_session(std::process::id() as i32));
    }
    #[test]
    fn start_time_follows_the_last_parenthesis() {
        let fields = "S 1 1 1 0 -1 4194560 0 0 0 0 0 0 0 0 20 0 1 0 991 0";
        assert_eq!(parse_start_time(&format!("123 (a) b) {fields}")), Some(991));
        assert_eq!(parse_start_time("123 bad"), None);
        assert_eq!(parse_start_time("123 (bad) S"), None);
        assert!(start_time(std::process::id()).is_some());
    }
    #[test]
    fn xdg_dirs_ignore_empty_and_relative_values() {
        let home = home().unwrap();
        for value in [None, Some(""), Some("relative/config")] {
            assert_eq!(
                xdg_dir(value.map(OsString::from), ".config"),
                home.join(".config")
            );
        }
        assert_eq!(
            xdg_dir(Some("/custom/config".into()), ".config"),
            Path::new("/custom/config")
        );
        let cache = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute());
        assert_eq!(cache_dir(), cache.unwrap_or_else(|| home.join(".cache")));
    }
    #[test]
    fn locks_are_exclusive_until_released() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("held.lock");
        let first = File::create(&path).unwrap();
        let second = File::open(&path).unwrap();
        assert!(acquired(&first).unwrap());
        assert!(!acquired(&second).unwrap());
        first.unlock().unwrap();
        assert!(acquired(&second).unwrap());
    }
    #[test]
    fn lock_waits_keep_the_main_loop_running() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("held.lock");
        let first = File::create(&path).unwrap();
        let second = File::open(&path).unwrap();
        assert!(acquired(&first).unwrap());
        let ticked = std::rc::Rc::new(std::cell::Cell::new(false));
        let context = glib::MainContext::new();
        let tick = ticked.clone();
        context.spawn_local(async move {
            glib::timeout_future(Duration::from_millis(20)).await;
            tick.set(true);
        });
        let gave_up = context.block_on(acquired_within(&second, Duration::from_millis(200)));
        assert!(!gave_up.unwrap());
        assert!(ticked.get());
        first.unlock().unwrap();
        assert!(
            context
                .block_on(acquired_within(&second, Duration::ZERO))
                .unwrap()
        );
    }
    #[test]
    fn signals_count_only_processes_that_were_still_running() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let process = Process::open(child.id()).unwrap().unwrap();
        assert!(process.kill().unwrap());
        child.wait().unwrap();
        assert!(!process.terminate().unwrap());
    }
    #[test]
    fn processes_drop_a_pid_that_fails_the_recheck() {
        let me = std::process::id() as i32;
        let calls = std::cell::Cell::new(0);
        assert!(
            processes(|pid| pid == me && {
                calls.set(calls.get() + 1);
                calls.get() == 1
            })
            .is_empty()
        );
        assert_eq!(calls.get(), 2);
        let found = processes(|pid| pid == me);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].pid, me as u32);
    }
    #[test]
    fn waybar_signals_match_the_bar_config() {
        let config = include_str!("../../../config/waybar/config.jsonc");
        for (module, signal) in [
            ("custom/caffeine", WAYBAR_CAFFEINE),
            ("custom/power-profile", WAYBAR_POWER_PROFILE),
            ("image#stealth", WAYBAR_STEALTH),
        ] {
            let block = config.split(&format!("\"{module}\": {{")).nth(1).unwrap();
            let block = &block[..block.find("\n  }").unwrap()];
            let value = block.split("\"signal\":").nth(1).unwrap().trim_start();
            let digits: String = value.chars().take_while(char::is_ascii_digit).collect();
            assert_eq!(digits.parse(), Ok(signal), "{module}");
        }
    }
    #[test]
    fn file_errors_name_the_path() {
        let missing = Path::new("/proc/hype-missing/state");
        let error = atomic_write(missing, b"").unwrap_err().to_string();
        assert!(error.starts_with("/proc/hype-missing: "), "{error}");
        let temp = tempfile::tempdir().unwrap();
        let exe = temp.path().join("missing-binary");
        let error = Command::new(&exe)
            .spawn()
            .context(exe.display())
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with(&format!("{}: ", exe.display())),
            "{error}"
        );
    }
    #[test]
    fn fallback_rejects_links_and_repairs_permissions() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("runtime");
        fallback_dir(&target).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o777)).unwrap();
        fallback_dir(&target).unwrap();
        assert_eq!(fs::metadata(&target).unwrap().mode() & 0o777, 0o700);
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(fallback_dir(&link).is_err());
    }
    #[test]
    fn atomic_write_preserves_link_targets() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("state");
        atomic_write(&target, b"first").unwrap();
        atomic_write(&target, b"second").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"second");
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(atomic_write(&link, b"bad").is_err());
        assert_eq!(fs::read(&target).unwrap(), b"second");
    }
    #[test]
    fn preferred_directory_requires_private_permissions_without_chmod() {
        let temp = tempfile::tempdir().unwrap();
        let preferred = temp.path().join("preferred");
        fs::create_dir(&preferred).unwrap();
        let fallback = temp.path().join("fallback");
        for mode in [0o777, 0o770, 0o755, 0o750, 0o500] {
            fs::set_permissions(&preferred, fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(resolve_dir(&preferred, &fallback).unwrap(), fallback);
            assert_eq!(fs::metadata(&preferred).unwrap().mode() & 0o777, mode);
        }
        fs::set_permissions(&preferred, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(resolve_dir(&preferred, &fallback).unwrap(), preferred);
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&preferred, &link).unwrap();
        assert_eq!(resolve_dir(&link, &fallback).unwrap(), fallback);
    }
}
