use crate::{Context, Result, err, runtime};
use std::{
    ffi::OsStr,
    fs,
    os::linux::net::SocketAddrExt,
    os::unix::{
        fs::MetadataExt,
        net::{SocketAddr, UnixDatagram},
    },
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

const USER_ENV: &[&str] = &[
    "WAYLAND_DISPLAY",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_TYPE",
    "XDG_SESSION_ID",
    "NIRI_SOCKET",
];

pub(crate) fn ready(kind: Watcher) -> Result<()> {
    let Some(address) = std::env::var_os("NOTIFY_SOCKET") else {
        return Ok(());
    };
    let address = if let Some(name) = address.as_encoded_bytes().strip_prefix(b"@") {
        SocketAddr::from_abstract_name(name)
    } else {
        SocketAddr::from_pathname(address)
    };
    address
        .and_then(|address| UnixDatagram::unbound()?.send_to_addr(b"READY=1", &address))
        .context("NOTIFY_SOCKET")?;
    // The service can reach readiness on a later systemd restart as well as the initial start.
    std::thread::spawn(move || {
        if let Err(error) = finish_handoff(kind.unit()) {
            eprintln!(
                "Could not retire the previous {} watcher: {error}",
                kind.unit()
            );
        }
    });
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) enum Watcher {
    Sleep,
    Clipboard,
}

impl Watcher {
    fn unit(self) -> &'static str {
        match self {
            Self::Sleep => SLEEP,
            Self::Clipboard => CLIPBOARD,
        }
    }
}

const SLEEP: &str = "hype-sleep-watch.service";
const CLIPBOARD: &str = "hype-clipboard-watch.service";
const SWAYIDLE_HOOK: &[u8] = br#""$HOME/.config/scripts/prepare-sleep.sh""#;

pub(crate) fn systemctl(args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new("systemctl")
        .arg("--user")
        .args(args)
        .output()
        .context("systemctl")
}

pub(crate) fn unit_active(unit: &str) -> bool {
    systemctl(&["is-active", "--quiet", unit]).is_ok_and(|out| out.status.success())
}

fn start_unit(unit: &str) -> Result<()> {
    let output = systemctl(&["start", unit])?;
    if !output.status.success() {
        return Err(err(format!(
            "Could not start {unit}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

fn old_command(unit: &str, command: &[u8], exe: &Path, scripts: &Path) -> bool {
    let Some((program, args)) = command.strip_suffix(&[0]).and_then(|cmd| {
        let mut parts = cmd.split(|&byte| byte == 0);
        Some((parts.next()?, parts.collect::<Vec<_>>()))
    }) else {
        return false;
    };
    if unit == SLEEP
        && (exe.file_name() == Some(OsStr::new("swayidle"))
            || exe.file_name() == Some(OsStr::new("swayidle (deleted)")))
        && args
            == [
                b"-w".as_slice(),
                b"-C",
                b"/dev/null",
                b"before-sleep",
                SWAYIDLE_HOOK,
            ]
    {
        return true;
    }
    if unit == CLIPBOARD
        && exe
            .file_name()
            .is_some_and(|name| name == "wl-paste" || name == "wl-paste (deleted)")
        && matches!(
            args.as_slice(),
            [
                b"--type",
                b"text" | b"image",
                b"--watch",
                b"cliphist",
                b"store"
            ]
        )
    {
        return true;
    }
    let running = exe.as_os_str().as_encoded_bytes();
    ["hype-control", "hype-status"].into_iter().any(|name| {
        let binary = scripts.join(name);
        let expected = binary.as_os_str().as_encoded_bytes();
        program == expected
            && (running == expected || running.strip_suffix(b" (deleted)") == Some(expected))
    }) && match unit {
        SLEEP => args == [b"prepare-sleep".as_slice(), b"--watch"],
        CLIPBOARD => args == [b"clipboard".as_slice(), b"watch"],
        _ => false,
    }
}

fn retire_previous(unit: &str, current_pid: u32, scripts: &Path) -> Result<()> {
    let stopped = runtime::processes(|pid| {
        let path = Path::new("/proc").join(pid.to_string());
        pid as u32 != current_pid
            && fs::metadata(&path).is_ok_and(|m| m.uid() == runtime::uid())
            && match (
                fs::read(path.join("cmdline")),
                fs::read_link(path.join("exe")),
            ) {
                (Ok(command), Ok(exe)) => old_command(unit, &command, &exe, scripts),
                _ => false,
            }
    });
    for process in &stopped {
        process.terminate()?;
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    for process in stopped {
        while !process.exited()? {
            if Instant::now() >= deadline {
                return Err(err(format!("The previous {unit} watcher did not exit")));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    Ok(())
}

fn finish_handoff(unit: &str) -> Result<()> {
    let scripts = gtk::glib::home_dir().join(".config/scripts");
    retire_previous(unit, std::process::id(), &scripts)?;
    let old_hook = scripts.join("prepare-sleep.sh");
    if unit == SLEEP
        && fs::read_link(&old_hook).is_ok_and(|target| target == Path::new("hype-control"))
        && let Err(error) = fs::remove_file(&old_hook)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err(error).context(old_hook.display()).map_err(Into::into);
    }
    Ok(())
}

pub(crate) fn import_environment() -> Result<()> {
    let present: Vec<_> = USER_ENV
        .iter()
        .filter(|key| std::env::var_os(key).is_some())
        .collect();
    if present.is_empty()
        || !Command::new("dbus-update-activation-environment")
            .arg("--systemd")
            .args(present)
            .status()
            .context("dbus-update-activation-environment")?
            .success()
    {
        return Err(err("Could not import the Niri session environment"));
    }
    Ok(())
}

pub fn start() -> Result<()> {
    import_environment()?;
    start_units()
}

pub(crate) fn start_units() -> Result<()> {
    let sleep = start_unit(SLEEP);
    let clipboard = start_unit(CLIPBOARD);
    sleep.and(clipboard)
}

pub(crate) fn restart() -> Result<()> {
    let mut inactive = false;
    for unit in [SLEEP, CLIPBOARD] {
        if !unit_active(unit) {
            inactive = true;
        } else if !systemctl(&["restart", unit])?.status.success() {
            return Err(err(format!("Could not restart {unit}")));
        }
    }
    if inactive { start() } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handoff_matches_only_hype_watchers() {
        let scripts = Path::new("/home/user/.config/scripts");
        let swayidle = Path::new("/usr/bin/swayidle");
        let command = [
            b"swayidle".as_slice(),
            b"-w",
            b"-C",
            b"/dev/null",
            b"before-sleep",
            SWAYIDLE_HOOK,
            b"",
        ]
        .join(&0);
        assert!(old_command(SLEEP, &command, swayidle, scripts));
        assert!(!old_command(CLIPBOARD, &command, swayidle, scripts));
        assert!(!old_command(
            SLEEP,
            &command,
            Path::new("/usr/bin/sh"),
            scripts
        ));
        for (unit, command) in [
            (
                SLEEP,
                b"/home/user/.config/scripts/hype-control\0prepare-sleep\0--watch\0".as_slice(),
            ),
            (
                CLIPBOARD,
                b"/home/user/.config/scripts/hype-control\0clipboard\0watch\0",
            ),
        ] {
            assert!(old_command(
                unit,
                command,
                &scripts.join("hype-control"),
                scripts
            ));
            assert!(!old_command(
                unit,
                command,
                &scripts.join("hype-control"),
                Path::new("/other")
            ));
            assert!(!old_command(
                unit,
                command,
                &scripts.join("hype-status"),
                scripts
            ));
        }
        let status = b"/home/user/.config/scripts/hype-status\0clipboard\0watch\0";
        let deleted = Path::new("/home/user/.config/scripts/hype-status (deleted)");
        assert!(old_command(CLIPBOARD, status, deleted, scripts));
        assert!(!old_command(SLEEP, status, deleted, scripts));
    }
}
