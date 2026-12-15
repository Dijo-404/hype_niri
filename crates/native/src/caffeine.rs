use crate::{
    Result,
    bus::{self, LOGIN, LOGIN_MANAGER, LOGIN_PATH},
    err, notify, runtime, scope,
};
use gtk::{gio, glib, prelude::*};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    os::{
        fd::OwnedFd,
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Holder {
    pid: u32,
    start: u64,
    token: String,
}

fn parse_starttime(stat: &str) -> Option<u64> {
    stat.rsplit_once(") ")?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}
fn valid_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 128
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// logind keeps the inhibitor only while this received descriptor remains open.
pub(crate) async fn inhibit(
    conn: &gio::DBusConnection,
    what: &str,
    who: &str,
    why: &str,
    mode: &str,
) -> Result<OwnedFd> {
    let (reply, fds) = conn
        .call_with_unix_fd_list_future(
            Some(LOGIN),
            LOGIN_PATH,
            LOGIN_MANAGER,
            "Inhibit",
            Some(&(what, who, why, mode).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            5_000,
            None::<&gio::UnixFDList>,
        )
        .await?;
    let handle = reply
        .try_child_value(0)
        .and_then(|v| v.get::<glib::variant::Handle>())
        .ok_or_else(|| err("logind returned an invalid inhibitor handle"))?;
    let fd = fds
        .ok_or_else(|| err("logind returned no inhibitor descriptor"))?
        .get(handle.0)?;
    Ok(fd)
}

fn read_holder(dir: &Path) -> Option<Holder> {
    serde_json::from_slice(&fs::read(dir.join("caffeine_pid")).ok()?).ok()
}
fn legacy_holder(pid: u32, dir: &Path) -> Option<std::path::PathBuf> {
    let proc = Path::new("/proc").join(pid.to_string());
    if fs::metadata(&proc).ok()?.uid() != runtime::uid()
        || !runtime::same_exe(
            &fs::read_link(proc.join("exe")).ok()?,
            &fs::canonicalize("/usr/bin/systemd-inhibit").ok()?,
        )
    {
        return None;
    }
    let command = fs::read(proc.join("cmdline")).ok()?;
    let args: Vec<_> = command
        .strip_suffix(&[0])?
        .split(|&byte| byte == 0)
        .collect();
    let script = runtime::home()
        .ok()?
        .join(".config/scripts/caffeine-control.sh");
    let [
        _,
        b"--what=idle",
        b"--who=Caffeine Mode",
        b"--why=User requested stay awake",
        b"--mode=block",
        b"--",
        b"bash",
        path,
        b"hold",
        readiness,
    ] = args.as_slice()
    else {
        return None;
    };
    if *path != script.as_os_str().as_encoded_bytes() {
        return None;
    }
    let readiness = Path::new(std::ffi::OsStr::from_bytes(readiness));
    (readiness.parent() == Some(dir)
        && readiness
            .file_name()?
            .as_encoded_bytes()
            .starts_with(b"caffeine-ready."))
    .then(|| readiness.to_owned())
}
fn ready_path(dir: &Path, token: &str) -> PathBuf {
    dir.join(format!("caffeine-ready.{token}"))
}

fn legacy_holders(dir: &Path) -> Result<Vec<(u32, PathBuf)>> {
    let mut holders = Vec::new();
    // An earlier build could erase the PID file while the legacy inhibitor remained open.
    for entry in fs::read_dir("/proc")?.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if fs::read_to_string(entry.path().join("comm"))
            .is_ok_and(|name| name.trim_end() == "systemd-inhibit")
            && let Some(readiness) = legacy_holder(pid, dir)
        {
            holders.push((pid, readiness));
        }
    }
    Ok(holders)
}
fn process_start(pid: u32) -> Option<u64> {
    parse_starttime(&fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}
fn holder_binary(exe: &Path) -> PathBuf {
    exe.with_file_name("hype-status")
}
fn running_holder(proc: &Path) -> Option<Holder> {
    let pid = proc.file_name()?.to_str()?.parse().ok()?;
    if fs::metadata(proc).ok()?.uid() != runtime::uid() {
        return None;
    }
    let exe = fs::read_link(proc.join("exe")).ok()?;
    let name = exe.file_name()?.as_bytes();
    if !matches!(
        name.strip_suffix(b" (deleted)").unwrap_or(name),
        b"hype-status" | b"hype-control"
    ) {
        return None;
    }
    let command = fs::read(proc.join("cmdline")).ok()?;
    let args: Vec<_> = command
        .strip_suffix(&[0])?
        .split(|&byte| byte == 0)
        .collect();
    let [_, b"caffeine", b"hold", token] = args.as_slice() else {
        return None;
    };
    let token = std::str::from_utf8(token).ok().filter(|t| valid_token(t))?;
    Some(Holder {
        pid,
        start: parse_starttime(&fs::read_to_string(proc.join("stat")).ok()?)?,
        token: token.into(),
    })
}
fn holder_matches(holder: &Holder) -> bool {
    running_holder(&Path::new("/proc").join(holder.pid.to_string())).as_ref() == Some(holder)
}
fn running_holders() -> Vec<Holder> {
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| running_holder(&entry.path()))
        .collect()
}
fn acquired(dir: &Path, holder: &Holder) -> bool {
    holder_matches(holder)
        && fs::read(ready_path(dir, &holder.token))
            .ok()
            .and_then(|b| serde_json::from_slice::<Holder>(&b).ok())
            .as_ref()
            == Some(holder)
}

// Open the process handle before checking identity, then signal that exact process.
fn signal_holder(holder: &Holder) -> Result<()> {
    if let Some(process) = runtime::Process::open(holder.pid)?
        && holder_matches(holder)
    {
        process.terminate()?;
    }
    Ok(())
}
fn remove(path: impl AsRef<Path>) {
    let _ = fs::remove_file(path);
}

async fn released(timeout: Duration) -> Result<bool> {
    let deadline = Instant::now() + timeout;
    while runtime::lock("caffeine-holder.lock", Duration::ZERO)?.is_none() {
        if Instant::now() >= deadline {
            return Ok(false);
        }
        glib::timeout_future(Duration::from_millis(20)).await;
    }
    Ok(true)
}

async fn stop(dir: &Path) -> Result<()> {
    if !released(Duration::ZERO).await? {
        for holder in running_holders() {
            signal_holder(&holder)?;
        }
        if !released(Duration::from_secs(3)).await? {
            return Err(err("Caffeine holder did not release its inhibitor"));
        }
    }
    if let Some(holder) = read_holder(dir)
        && valid_token(&holder.token)
    {
        remove(ready_path(dir, &holder.token));
    }
    for (pid, readiness) in legacy_holders(dir)? {
        if let Some(process) = runtime::Process::open(pid)?
            && legacy_holder(pid, dir).as_ref() == Some(&readiness)
        {
            process.terminate()?;
            let deadline = Instant::now() + Duration::from_secs(2);
            while !process.exited()? {
                if Instant::now() >= deadline {
                    return Err(err("Legacy Caffeine holder did not release its inhibitor"));
                }
                glib::timeout_future(Duration::from_millis(20)).await;
            }
        }
    }
    remove(dir.join("caffeine_pid"));
    remove(dir.join("caffeine_state"));
    Ok(())
}

async fn start(dir: &Path) -> Result<()> {
    stop(dir).await?;
    let token = format!("{}-{:016x}", std::process::id(), rand::random::<u64>());
    let ready = ready_path(dir, &token);
    let mut child = Command::new(holder_binary(&std::env::current_exe()?))
        .args(["caffeine", "hold", &token])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    scope::adopt_in(child.id(), "caffeine", scope::Slice::Session).await;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if let Some(holder) = read_holder(dir)
            && holder.pid == child.id()
            && holder.token == token
            && acquired(dir, &holder)
        {
            if let Err(error) = runtime::atomic_write(&dir.join("caffeine_state"), token.as_bytes())
            {
                let _ = child.kill();
                let _ = child.wait();
                remove(&ready);
                remove(dir.join("caffeine_pid"));
                return Err(error);
            }
            return Ok(());
        }
        if Instant::now() >= deadline {
            break;
        }
        glib::timeout_future(Duration::from_millis(20)).await;
    }
    // An unreaped child cannot have its PID reused.
    let _ = child.kill();
    let _ = child.wait();
    remove(ready);
    remove(dir.join("caffeine_pid"));
    remove(dir.join("caffeine_state"));
    Err(err("Could not acquire the idle inhibitor"))
}

async fn hold(dir: &Path, token: &str) -> Result<()> {
    if !valid_token(token) {
        return Err(err("Invalid caffeine holder token"));
    }
    let Some(single) = runtime::lock("caffeine-holder.lock", Duration::ZERO)? else {
        return Err(err("Caffeine holder already running"));
    };
    let stop = gio::Cancellable::new();
    let mut signals = Vec::new();
    for signum in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        let stop = stop.clone();
        signals.push(glib_unix::unix_signal_add_local(signum, move || {
            stop.cancel();
            glib::ControlFlow::Continue
        }));
    }
    let conn = bus::system().await?;
    let closed = stop.clone();
    let _closed = conn.connect_closed(move |_, _, _| closed.cancel());
    let owner = stop.clone();
    let _owner = conn.subscribe_to_signal(
        Some("org.freedesktop.DBus"),
        Some("org.freedesktop.DBus"),
        Some("NameOwnerChanged"),
        Some("/org/freedesktop/DBus"),
        Some(LOGIN),
        gio::DBusSignalFlags::NONE,
        move |signal| {
            if signal
                .parameters
                .get::<(String, String, String)>()
                .is_some_and(|(_, old, _)| !old.is_empty())
            {
                owner.cancel();
            }
        },
    );
    let fd = inhibit(
        &conn,
        "idle",
        "Caffeine Mode",
        "User requested stay awake",
        "block",
    )
    .await?;
    let holder = Holder {
        pid: std::process::id(),
        start: process_start(std::process::id())
            .ok_or_else(|| err("Could not identify caffeine holder"))?,
        token: token.into(),
    };
    let bytes = serde_json::to_vec(&holder)?;
    runtime::atomic_write(&dir.join("caffeine_pid"), &bytes)?;
    runtime::atomic_write(&ready_path(dir, token), &bytes)?;
    if !conn.is_closed() {
        stop.future().await;
    }
    drop(fd);
    // stop() waits for this lock while holding caffeine.lock, so release it with the inhibitor.
    drop(single);
    remove(ready_path(dir, token));
    for signal in signals {
        signal.remove();
    }
    if let Some(_lock) = runtime::lock("caffeine.lock", Duration::from_secs(2))?
        && read_holder(dir).as_ref() == Some(&holder)
    {
        remove(dir.join("caffeine_pid"));
        if fs::read_to_string(dir.join("caffeine_state"))
            .ok()
            .as_deref()
            == Some(token)
        {
            remove(dir.join("caffeine_state"));
        }
    }
    let _ = runtime::signal_waybar(15);
    Ok(())
}

fn print_status(active: bool) {
    println!(
        "{}",
        if active {
            serde_json::json!({"text":"󰅶", "tooltip":"Caffeine: On", "class":"activated"})
        } else {
            serde_json::json!({"text":"󰾪", "tooltip":"Caffeine: Off", "class":"deactivated"})
        }
    );
}

pub async fn run(_command: &str, args: &[String]) -> Result<()> {
    let action = args.first().map(String::as_str).unwrap_or("status");
    let dir = runtime::dir()?;
    if action == "hold" {
        if args.len() != 2 {
            return Err(err("Usage: caffeine hold TOKEN"));
        }
        return hold(&dir, &args[1]).await;
    }
    if args.len() > 1 || !["status", "stop", "toggle"].contains(&action) {
        return Err(err("Usage: caffeine [status|toggle|stop]"));
    }
    let Some(_lock) = runtime::lock("caffeine.lock", Duration::from_secs(2))? else {
        return Err(err("Caffeine is busy"));
    };
    if action == "stop" {
        stop(&dir).await?;
        let _ = runtime::signal_waybar(15);
        return Ok(());
    }
    let current = read_holder(&dir);
    // Holders only start under caffeine.lock, so a busy holder lock here means a held inhibitor.
    let mut active = !released(Duration::ZERO).await?
        || current.as_ref().is_some_and(|holder| {
            fs::read_to_string(dir.join("caffeine_state"))
                .ok()
                .as_deref()
                == Some(holder.token.as_str())
                && acquired(&dir, holder)
        })
        || legacy_holders(&dir)?
            .iter()
            .any(|(_, ready)| fs::metadata(ready).is_ok_and(|m| m.is_file() && m.len() > 0));
    if action == "toggle" {
        if active {
            stop(&dir).await?;
            active = false;
            let _ = notify::send(
                2002,
                "󰾪  Caffeine Mode Deactivated",
                "Idle lock and display sleep restored",
                None,
                "device",
            )
            .await;
        } else {
            active = start(&dir).await.is_ok();
            let (title, body) = if active {
                (
                    "󰅶  Caffeine Mode Active",
                    "Idle lock and display sleep paused",
                )
            } else {
                (
                    "Caffeine unavailable",
                    "Could not acquire the idle inhibitor",
                )
            };
            let _ = notify::send(2002, title, body, None, "device").await;
        }
        let _ = runtime::signal_waybar(15);
    }
    print_status(active);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn proc_starttime_handles_parentheses_and_spaces_in_process_name() {
        let stat = "123 (a tricky ) process) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 991 0";
        assert_eq!(parse_starttime(stat), Some(991));
        assert_eq!(parse_starttime("123 bad"), None);
        assert_eq!(parse_starttime("123 (bad) S"), None);
    }
    #[test]
    fn holder_tokens_cannot_escape_runtime_directory() {
        assert!(valid_token("1234-456-abc"));
        for token in ["", "../state", "abc/def", "hello\nworld", &"a".repeat(129)] {
            assert!(!valid_token(token), "{token}");
        }
    }
    #[test]
    fn holder_identity_checks_binary_command_token_and_start_time() {
        let proc = tempfile::tempdir().unwrap();
        let holder = |exe: &str, command: &[u8]| {
            let dir = proc.path().join("42");
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir(&dir).unwrap();
            std::os::unix::fs::symlink(exe, dir.join("exe")).unwrap();
            fs::write(dir.join("cmdline"), command).unwrap();
            fs::write(
                dir.join("stat"),
                "42 (hype-status) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 991 0",
            )
            .unwrap();
            running_holder(&dir)
        };
        let expected = Holder {
            pid: 42,
            start: 991,
            token: "tok-1".into(),
        };
        let command = b"/opt/hype-status\0caffeine\0hold\0tok-1\0";
        assert_eq!(holder("/opt/hype-status", command), Some(expected.clone()));
        assert_eq!(
            holder("/elsewhere/hype-control (deleted)", command),
            Some(expected)
        );
        assert_eq!(holder("/usr/bin/bash", command), None);
        for command in [
            b"hype-status\0caffeine\0toggle\0tok-1\0".as_slice(),
            b"hype-status\0caffeine\0hold\0../x\0",
            b"hype-status\0caffeine\0hold\0tok-1\0extra\0",
            b"hype-status\0caffeine\0hold\0tok-1",
        ] {
            assert_eq!(holder("/opt/hype-status", command), None);
        }
    }
    #[test]
    fn running_holder_matches_only_its_recorded_start_time() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("hype-status");
        fs::copy("/usr/bin/yes", &exe).unwrap();
        let mut child = Command::new(&exe)
            .args(["caffeine", "hold", "tok-1"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let holder = Holder {
            pid: child.id(),
            start: process_start(child.id()).unwrap(),
            token: "tok-1".into(),
        };
        // spawn() returns before exec has published the new cmdline.
        let matched = (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(5));
            holder_matches(&holder)
        });
        let reused = holder_matches(&Holder {
            start: holder.start + 1,
            ..holder.clone()
        });
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(matched);
        assert!(!reused);
    }

    fn descriptor_fixture(missing_fd: bool) {
        use std::{
            cell::RefCell,
            io::Read,
            os::{fd::AsRawFd, unix::net::UnixStream},
            rc::Rc,
        };
        let context = glib::MainContext::new();
        context.with_thread_default(|| context.block_on(async {
            let server = gio::DBusServer::new_sync("unix:tmpdir=/tmp", gio::DBusServerFlags::AUTHENTICATION_ALLOW_ANONYMOUS, &gio::dbus_generate_guid(), None, None::<&gio::Cancellable>).unwrap();
            let retained = Rc::new(RefCell::new(Vec::new()));
            let connections = retained.clone();
            let readers = Rc::new(RefCell::new(Vec::<UnixStream>::new()));
            let peers = readers.clone();
            server.connect_new_connection(move |_, connection| {
                connection.set_exit_on_close(false);
                let info = gio::DBusNodeInfo::for_xml("<node><interface name='org.freedesktop.login1.Manager'><method name='Inhibit'><arg type='s' direction='in'/><arg type='s' direction='in'/><arg type='s' direction='in'/><arg type='s' direction='in'/><arg type='h' direction='out'/></method></interface></node>").unwrap();
                let peers = peers.clone();
                connection.register_object(LOGIN_PATH, &info.interfaces()[0]).method_call(move |_, _, _, _, method, args, invocation| {
                    if method != "Inhibit" || args.get::<(String, String, String, String)>() != Some(("idle".into(), "Caffeine Mode".into(), "User requested stay awake".into(), "block".into())) {
                        invocation.return_dbus_error("org.freedesktop.DBus.Error.InvalidArgs", "Expected idle-only block inhibitor");
                        return;
                    }
                    if missing_fd {
                        invocation.return_value(Some(&(glib::variant::Handle(0),).to_variant()));
                    } else {
                        let (read, write) = UnixStream::pair().unwrap();
                        read.set_nonblocking(true).unwrap();
                        peers.borrow_mut().push(read);
                        let fds = gio::UnixFDList::new();
                        let handle = fds.append(&write).unwrap();
                        invocation.return_value_with_unix_fd_list(Some(&(glib::variant::Handle(handle),).to_variant()), Some(&fds));
                    }
                }).build().unwrap();
                connections.borrow_mut().push(connection.clone());
                true
            });
            server.start();
            let connection = gio::DBusConnection::for_address_future(&server.client_address(), gio::DBusConnectionFlags::AUTHENTICATION_CLIENT, None).await.unwrap();
            connection.set_exit_on_close(false);
            let result = inhibit(&connection, "idle", "Caffeine Mode", "User requested stay awake", "block").await;
            if missing_fd {
                assert!(result.is_err(), "Missing inhibitor descriptor was reported acquired");
            } else {
                let fd = result.unwrap();
                assert_ne!(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) } & libc::FD_CLOEXEC, 0);
                let mut byte = [0];
                assert_eq!(readers.borrow_mut()[0].read(&mut byte).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
                drop(fd);
                let reader = &mut readers.borrow_mut()[0];
                reader.set_nonblocking(false).unwrap();
                reader.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
                assert_eq!(reader.read(&mut byte).unwrap(), 0, "Inhibitor descriptor leaked after drop");
            }
            connection.close_future().await.unwrap();
            server.stop();
        })).unwrap();
    }
    #[test]
    fn native_idle_inhibitor_keeps_descriptor_until_explicit_drop() {
        descriptor_fixture(false);
    }
    #[test]
    fn native_inhibitor_rejects_success_reply_without_descriptor() {
        descriptor_fixture(true);
    }
    #[test]
    fn holder_starts_beside_the_replaced_binary() {
        assert_eq!(
            holder_binary(Path::new("/opt/hype-control (deleted)")),
            Path::new("/opt/hype-status")
        );
    }
}
