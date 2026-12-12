use crate::{Result, bus, display, err, helpers, ipc, notify, runtime, scope, wallpaper, watchers};
use gtk::{glib, prelude::*};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    os::unix::{ffi::OsStrExt, fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const DEADLINE: Duration = Duration::from_secs(10);
const SHOWN_WAIT: Duration = Duration::from_millis(1800);
const SPLASH_LIMIT: Duration = Duration::from_secs(15);
const STOP_WAIT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(75);
const POLKIT: &str = "/usr/lib/polkit-gnome/polkit-gnome-authentication-agent-1";

pub(crate) const CHIPS: [(&str, &str); 7] = [
    ("bar", "Bar"),
    ("notch", "Notch"),
    ("wallpaper", "Wallpaper"),
    ("notifications", "Notifications"),
    ("tray", "Tray"),
    ("idle", "Idle"),
    ("watchers", "Watchers"),
];

fn label(name: &str) -> &str {
    CHIPS
        .iter()
        .chain(&[("polkit", "Polkit agent"), ("display", "Display scale")])
        .find(|(component, _)| *component == name)
        .map_or(name, |(_, label)| label)
}

pub(crate) fn progress(name: &str, ready: bool) -> String {
    format!("{name} {}", if ready { "ready" } else { "failed" })
}

pub(crate) fn parse(line: &str) -> Option<(&str, bool)> {
    match line.trim_end().split_once(' ')? {
        (name, "ready") => Some((name, true)),
        (name, "failed") => Some((name, false)),
        _ => None,
    }
}

fn installed(program: &Path) -> bool {
    glib::find_program_in_path(program).is_some()
}

fn plan(
    scripts: &Path,
    applets: &[(&str, &[&str])],
    installed: impl Fn(&Path) -> bool,
) -> Vec<&'static str> {
    [
        ("bar", installed(Path::new("waybar"))),
        ("notch", installed(&scripts.join("hype-notch"))),
        ("wallpaper", installed(Path::new("awww-daemon"))),
        ("notifications", installed(Path::new("mako"))),
        (
            "tray",
            applets.iter().any(|(name, _)| installed(Path::new(name))),
        ),
        ("idle", installed(Path::new("hypridle"))),
        ("watchers", true),
        ("polkit", installed(Path::new(POLKIT))),
        ("display", true),
    ]
    .into_iter()
    .filter_map(|(name, planned)| planned.then_some(name))
    .collect()
}

#[derive(Clone, Copy)]
enum Target<'a> {
    Name(&'a str),
    Exe(&'a Path),
}

fn same_exe(running: &Path, expected: &Path) -> bool {
    let running = running.as_os_str().as_bytes();
    let expected = expected.as_os_str().as_bytes();
    running == expected || running.strip_suffix(b" (deleted)") == Some(expected)
}

fn same_session(environ: &[u8], display: &[u8]) -> bool {
    environ
        .split(|byte| *byte == 0)
        .find_map(|entry| entry.strip_prefix(b"WAYLAND_DISPLAY="))
        .unwrap_or_default()
        == display
}

fn matches(target: Target, pid: i32) -> bool {
    let proc = PathBuf::from(format!("/proc/{pid}"));
    let found = match target {
        Target::Name(name) => runtime::matches_process(pid, name),
        Target::Exe(exe) => {
            fs::metadata(&proc).is_ok_and(|meta| meta.uid() == runtime::uid())
                && fs::read_link(proc.join("exe")).is_ok_and(|running| same_exe(&running, exe))
        }
    };
    found
        && fs::read(proc.join("environ")).is_ok_and(|environ| {
            same_session(
                &environ,
                env::var_os("WAYLAND_DISPLAY")
                    .unwrap_or_default()
                    .as_bytes(),
            )
        })
}

fn pids(target: Target) -> Vec<i32> {
    fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .filter(|pid| matches(target, *pid))
        .collect()
}

fn open(target: Target) -> Result<Vec<runtime::Process>> {
    let mut processes = Vec::new();
    for pid in pids(target) {
        // Recheck after opening the pidfd so PID reuse cannot signal another process.
        if let Some(process) = runtime::Process::open(pid as u32)?
            && matches(target, pid)
        {
            processes.push(process);
        }
    }
    Ok(processes)
}

fn exited(processes: &[runtime::Process]) -> bool {
    processes
        .iter()
        .all(|process| process.exited().unwrap_or(true))
}

fn stop(target: Target, signal: i32) -> Result<()> {
    let processes = open(target)?;
    for process in &processes {
        process.signal(signal)?;
    }
    let began = Instant::now();
    let mut killed = false;
    while !exited(&processes) {
        if began.elapsed() >= STOP_WAIT * 2 {
            return Err(err("A desktop component did not exit"));
        }
        if began.elapsed() >= STOP_WAIT && !killed {
            killed = true;
            for process in &processes {
                process.kill()?;
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn layers_ready(outputs: &Value, layers: &Value, namespace: &str) -> bool {
    let layers = layers.get("Layers").unwrap_or(layers).as_array();
    outputs
        .get("Outputs")
        .unwrap_or(outputs)
        .as_object()
        .is_some_and(|outputs| {
            outputs
                .iter()
                .filter(|(_, output)| !output["logical"].is_null())
                .all(|(name, _)| {
                    layers.into_iter().flatten().any(|layer| {
                        layer["namespace"] == namespace && layer["output"] == name.as_str()
                    })
                })
        })
}

fn layers_present(namespace: &str) -> Result<bool> {
    Ok(layers_ready(
        &ipc::request(json!("Outputs"))?,
        &ipc::request(json!("Layers"))?,
        namespace,
    ))
}

async fn name_owned(name: &str) -> Result<bool> {
    let reply = bus::call(
        &bus::session().await?,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&(name,).to_variant()),
        1000,
    )
    .await?;
    Ok(reply.get::<(bool,)>().is_some_and(|(owned,)| owned))
}

fn unit_active(unit: &str) -> bool {
    watchers::systemctl(&["is-active", "--quiet", unit]).is_ok_and(|out| out.status.success())
}

fn healthy(child: &mut Child) -> Result<()> {
    match child.try_wait()? {
        Some(status) if !status.success() => Err(err(format!("Exited with {status}"))),
        _ => Ok(()),
    }
}

async fn ready(deadline: Instant, mut check: impl AsyncFnMut() -> Result<bool>) -> Result<bool> {
    loop {
        if check().await? {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        glib::timeout_future(POLL).await;
    }
}

async fn restart(name: &str) -> Result<bool> {
    let deadline = Instant::now() + DEADLINE;
    let exe = env::current_exe()?;
    match name {
        "bar" => {
            let old = open(Target::Name("waybar"))?;
            let mut start = Command::new(&exe)
                .args(["start-waybar", "--restart"])
                .stdin(Stdio::null())
                .spawn()?;
            ready(deadline, async || {
                healthy(&mut start)?;
                Ok(exited(&old) && layers_present("waybar").unwrap_or(false))
            })
            .await
        }
        "notch" => {
            let notch = runtime::home()?.join(".config/scripts/hype-notch");
            stop(Target::Exe(&fs::canonicalize(&notch)?), libc::SIGUSR1)?;
            let mut start = Command::new(&notch).stdin(Stdio::null()).spawn()?;
            ready(deadline, async || {
                healthy(&mut start)?;
                Ok(layers_present("hype-notch").unwrap_or(false))
            })
            .await
        }
        "wallpaper" => {
            stop(Target::Name("awww-daemon"), libc::SIGTERM)?;
            wallpaper::run("wallpaper", &["init".into()]).await?;
            Ok(!pids(Target::Name("awww-daemon")).is_empty() || !wallpaper::configured())
        }
        "notifications" => {
            if pids(Target::Name("mako")).is_empty() {
                let mako = Command::new("mako").stdin(Stdio::null()).spawn()?;
                scope::adopt_in(mako.id(), "mako", scope::Slice::Session).await;
            } else if !Command::new("makoctl")
                .arg("reload")
                .stdin(Stdio::null())
                .status()?
                .success()
            {
                return Ok(false);
            }
            ready(deadline, async || {
                Ok(name_owned("org.freedesktop.Notifications")
                    .await
                    .unwrap_or(false))
            })
            .await
        }
        "tray" => {
            let applets: Vec<_> = helpers::tray_applets()?
                .into_iter()
                .map(|(applet, _)| applet)
                .filter(|applet| installed(Path::new(applet)))
                .collect();
            for applet in &applets {
                stop(Target::Name(applet), libc::SIGTERM)?;
                drop(runtime::lock(
                    &format!("hype-tray-{applet}.lock"),
                    STOP_WAIT,
                )?);
            }
            helpers::start_tray_applets().await?;
            ready(deadline, async || {
                Ok(applets
                    .iter()
                    .all(|applet| !pids(Target::Name(applet)).is_empty()))
            })
            .await
        }
        "idle" => {
            if unit_active("hypridle.service") {
                return Ok(watchers::systemctl(&["restart", "hypridle.service"])?
                    .status
                    .success());
            }
            if !pids(Target::Name("hypridle")).is_empty() {
                return Ok(true);
            }
            let mut start = Command::new(&exe)
                .arg("start-idle")
                .stdin(Stdio::null())
                .spawn()?;
            ready(deadline, async || {
                if unit_active("hypridle.service") || !pids(Target::Name("hypridle")).is_empty() {
                    return Ok(true);
                }
                healthy(&mut start)?;
                Ok(false)
            })
            .await
        }
        "watchers" => watchers::restart().map(|()| true),
        "polkit" => {
            if pids(Target::Exe(Path::new(POLKIT))).is_empty() {
                let agent = Command::new(POLKIT).stdin(Stdio::null()).spawn()?;
                scope::adopt_in(agent.id(), "polkit-agent", scope::Slice::Session).await;
            }
            Ok(true)
        }
        "display" => display::run("display-scale", &[]).await.map(|()| true),
        _ => Err(err(format!("Unknown desktop component: {name}"))),
    }
}

async fn reload() -> Result<()> {
    let Some(_lock) = runtime::lock("hype-reload.lock", Duration::ZERO)? else {
        return Ok(());
    };
    let exe = env::current_exe()?;
    let components = plan(
        &runtime::home()?.join(".config/scripts"),
        &helpers::tray_applets()?,
        installed,
    );
    let began = Instant::now();
    let mut splash = Command::new(&exe)
        .arg("reload-splash")
        .args(&components)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .inspect_err(|error| eprintln!("Could not show the reload splash: {error}"))
        .ok();
    if let Some(child) = splash.as_mut() {
        scope::adopt_in(child.id(), "hype-reload", scope::Slice::Session).await;
        let (shown, wait) = mpsc::channel();
        let stdout = child.stdout.take();
        thread::spawn(move || {
            let mut line = String::new();
            if let Some(stdout) = stdout {
                let _ = BufReader::new(stdout).read_line(&mut line);
            }
            let _ = shown.send(());
        });
        let _ = wait.recv_timeout(SHOWN_WAIT.saturating_sub(began.elapsed()));
    }
    if let Err(error) = ipc::action(json!({"LoadConfigFile": {}})) {
        eprintln!("Could not reload the Niri configuration: {error}");
    }
    let deadline = Instant::now() + DEADLINE;
    let mut running: Vec<_> = components
        .iter()
        .map(|name| {
            let child = Command::new(&exe)
                .args(["reload-desktop", name])
                .stdin(Stdio::null())
                .process_group(0)
                .spawn();
            (*name, child)
        })
        .collect();
    let mut input = splash.as_mut().and_then(|child| child.stdin.take());
    let mut failed = Vec::new();
    while !running.is_empty() {
        let expired = Instant::now() >= deadline;
        running.retain_mut(|(name, child)| {
            let ready = match child {
                Ok(child) => match child.try_wait() {
                    Ok(None) if !expired => return true,
                    Ok(Some(status)) => status.success(),
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        false
                    }
                },
                Err(_) => false,
            };
            if let Some(input) = input.as_mut() {
                let _ = writeln!(input, "{}", progress(name, ready));
            }
            if !ready {
                failed.push(label(name));
            }
            false
        });
        if !running.is_empty() {
            glib::timeout_future(POLL).await;
        }
    }
    drop(input);
    if let Some(mut child) = splash {
        while child.try_wait().is_ok_and(|status| status.is_none()) {
            if began.elapsed() >= SPLASH_LIMIT {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            glib::timeout_future(POLL).await;
        }
    }
    if failed.is_empty() {
        return Ok(());
    }
    let failed = failed.join(", ");
    let _ = notify::send(
        0,
        "Desktop reload incomplete",
        &format!("Could not restart: {failed}"),
        None,
        "reload",
    )
    .await;
    Err(err(format!("Could not restart: {failed}")))
}

pub async fn run(args: &[String]) -> Result<()> {
    match args {
        [] => reload().await,
        [name] if restart(name).await? => Ok(()),
        [name] => Err(err(format!("{} did not become ready", label(name)))),
        _ => Err(err("Usage: hype-control reload-desktop")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_follows_startup_groups_and_installed_programs() {
        let scripts = Path::new("/home/user/.config/scripts");
        let everything = |_: &Path| true;
        let all = [
            "bar",
            "notch",
            "wallpaper",
            "notifications",
            "tray",
            "idle",
            "watchers",
            "polkit",
            "display",
        ];
        assert_eq!(
            plan(scripts, &helpers::enabled_applets(""), everything),
            all
        );
        let only = |names: &'static [&'static str]| {
            move |path: &Path| names.iter().any(|name| path == Path::new(name))
        };
        assert_eq!(
            plan(scripts, &helpers::enabled_applets(""), only(&[])),
            ["watchers", "display"]
        );
        const NOTCH: &str = "/home/user/.config/scripts/hype-notch";
        assert_eq!(
            plan(
                scripts,
                &helpers::enabled_applets(""),
                only(&["waybar", NOTCH, POLKIT])
            ),
            ["bar", "notch", "watchers", "polkit", "display"]
        );
        let bluetooth = helpers::enabled_applets("warp\n bluetooth \n");
        assert_eq!(
            bluetooth.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
            ["nm-applet", "blueman-applet", "warp-taskbar"]
        );
        assert!(plan(scripts, &bluetooth, only(&["blueman-applet"])).contains(&"tray"));
        let default = helpers::enabled_applets("");
        assert_eq!(default, [("nm-applet", &["--indicator"][..])]);
        assert!(
            !plan(scripts, &default, only(&["blueman-applet", "warp-taskbar"])).contains(&"tray")
        );
    }

    #[test]
    fn process_matching_requires_exact_exe_and_session() {
        let notch = Path::new("/home/user/.config/scripts/hype-notch");
        assert!(same_exe(notch, notch));
        assert!(same_exe(
            Path::new("/home/user/.config/scripts/hype-notch (deleted)"),
            notch
        ));
        assert!(!same_exe(Path::new("/usr/bin/hype-notch"), notch));
        assert!(!same_exe(
            Path::new("/home/user/.config/scripts/hype-notch-old"),
            notch
        ));
        let environ = b"HOME=/home/user\0WAYLAND_DISPLAY=wayland-1\0";
        assert!(same_session(environ, b"wayland-1"));
        assert!(!same_session(environ, b"wayland-2"));
        assert!(!same_session(b"HOME=/home/user\0", b"wayland-1"));
        assert!(same_session(b"HOME=/home/user\0", b""));
    }

    #[test]
    fn live_matching_ignores_other_sessions_and_names() {
        let display = env::var_os("WAYLAND_DISPLAY").unwrap_or_default();
        let mut ours = Command::new("sleep")
            .arg("30")
            .env("WAYLAND_DISPLAY", &display)
            .spawn()
            .unwrap();
        let mut other = Command::new("sleep")
            .arg("30")
            .env("WAYLAND_DISPLAY", "hype-test-other")
            .spawn()
            .unwrap();
        // posix_spawn returns before the kernel finishes exec and fills in the environment.
        for pid in [ours.id(), other.id()] {
            let deadline = Instant::now() + Duration::from_secs(2);
            while fs::read(format!("/proc/{pid}/environ")).is_ok_and(|environ| environ.is_empty()) {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(5));
            }
        }
        let sleep = fs::read_link(format!("/proc/{}/exe", ours.id())).unwrap();
        let (ours_pid, other_pid) = (ours.id() as i32, other.id() as i32);
        assert!(matches(Target::Name("sleep"), ours_pid));
        assert!(matches(Target::Exe(&sleep), ours_pid));
        assert!(!matches(Target::Name("sleep"), other_pid));
        assert!(!matches(Target::Exe(&sleep), other_pid));
        assert!(!matches(Target::Name("slee"), ours_pid));
        assert!(!matches(Target::Exe(Path::new("/usr/bin/true")), ours_pid));
        for child in [&mut ours, &mut other] {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        assert!(!matches(Target::Name("sleep"), ours_pid));
    }

    #[test]
    fn layers_must_cover_every_enabled_output() {
        let outputs = json!({"Outputs": {
            "eDP-1": {"name": "eDP-1", "logical": {"x": 0, "y": 0, "scale": 2.0}},
            "DP-1": {"name": "DP-1", "logical": {"x": 1440, "y": 0, "scale": 1.0}},
            "HDMI-A-1": {"name": "HDMI-A-1", "logical": null},
        }});
        let layer = |namespace: &str, output: &str| json!({"namespace": namespace, "output": output, "layer": "Top", "keyboard_interactivity": "None"});
        let both = json!({"Layers": [layer("waybar", "eDP-1"), layer("waybar", "DP-1"), layer("hype-notch", "eDP-1")]});
        assert!(layers_ready(&outputs, &both, "waybar"));
        assert!(!layers_ready(&outputs, &both, "hype-notch"));
        assert!(!layers_ready(
            &outputs,
            &json!({"Layers": [layer("waybar", "eDP-1")]}),
            "waybar"
        ));
        assert!(!layers_ready(&outputs, &json!({"Layers": []}), "waybar"));
        assert!(layers_ready(
            &json!({"Outputs": {}}),
            &json!({"Layers": []}),
            "waybar"
        ));
        assert!(!layers_ready(&json!("Handled"), &both, "waybar"));
    }

    #[test]
    fn progress_lines_round_trip() {
        for (name, ready) in [("bar", true), ("notifications", false)] {
            assert_eq!(parse(&progress(name, ready)), Some((name, ready)));
        }
        assert_eq!(parse("tray ready\n"), Some(("tray", true)));
        assert_eq!(parse("tray"), None);
        assert_eq!(parse("tray done"), None);
        assert_eq!(parse(""), None);
        assert_eq!(label("polkit"), "Polkit agent");
        assert_eq!(label("bar"), "Bar");
    }
}
