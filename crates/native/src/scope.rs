//! Give each launched app its own systemd scope. Otherwise the app stays in the scope of
//! the short-lived launcher, so systemd-oomd and memory limits would treat unrelated apps
//! as one unit and kill them together. Shell components (Waybar, the notch, the wallpaper
//! daemon) go to session.slice instead, which systemd-oomd never picks from.

use crate::{Result, bus};
use gtk::{gio, glib, prelude::*};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    fs,
    path::Path,
    rc::Rc,
    time::Duration,
};

/// Where an adopted process goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slice {
    /// `app.slice/app-hype-<app>-<pid>.scope`: an app systemd-oomd may close.
    App,
    /// `session.slice/hype-<name>-<pid>.scope`: a shell component the session needs.
    Session,
}

const DEFAULT_TIMEOUT_MS: i32 = 5000;
// A process waiting to exec must not hang on a stalled user manager.
const SELF_TIMEOUT_MS: i32 = 1000;
const UNIT_EXISTS: &str = "org.freedesktop.systemd1.UnitExists";

/// Launches a desktop app and moves every process it starts into its own app scope.
pub async fn launch(
    app: &impl IsA<gio::AppInfo>,
    context: Option<&gio::AppLaunchContext>,
) -> Result<()> {
    let context = context.cloned().unwrap_or_else(gio::AppLaunchContext::new);
    let launches = track(&context);
    let launched = app.launch(&[], Some(&context));
    launches.adopt().await;
    Ok(launched?)
}

/// Records the processes started through `context` until [`Launches::adopt`] runs.
pub fn track(context: &gio::AppLaunchContext) -> Launches {
    let started = Rc::new(RefCell::new(Vec::new()));
    let handler = context.connect_launched({
        let started = started.clone();
        move |_, app, data| {
            // D-Bus activated apps report no PID; the bus already gives them their own unit.
            if let Some(pid) = glib::VariantDict::new(Some(data))
                .lookup::<i32>("pid")
                .ok()
                .flatten()
                .and_then(|pid| u32::try_from(pid).ok())
                .filter(|pid| *pid > 0)
            {
                let id = app.id().map(|id| id.to_string()).unwrap_or_default();
                let id = id.strip_suffix(".desktop").unwrap_or(&id).to_owned();
                started.borrow_mut().push((id, pid));
            }
        }
    });
    Launches {
        context: context.clone(),
        handler: Some(handler),
        started,
    }
}

pub struct Launches {
    context: gio::AppLaunchContext,
    handler: Option<glib::SignalHandlerId>,
    started: Rc<RefCell<Vec<(String, u32)>>>,
}

impl Launches {
    /// Stops recording and moves each recorded process into its own app scope.
    pub async fn adopt(mut self) {
        self.stop();
        for (app, pid) in self.started.take() {
            adopt(pid, &app).await;
        }
    }

    fn stop(&mut self) {
        if let Some(handler) = self.handler.take() {
            self.context.disconnect(handler);
        }
    }
}

impl Drop for Launches {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Moves this process into its own scope before it execs `app`. A process that a systemd
/// service runs, or an app already in its own hype app scope, stays where it is so the
/// service keeps tracking its main process.
pub async fn adopt_self(app: &str, slice: Slice) {
    if leaves(&cgroup_of(std::process::id()).unwrap_or_default(), slice) {
        adopt_to(std::process::id(), app, slice, SELF_TIMEOUT_MS).await;
    }
}

/// A shell component's session scope is always left, so an app that Waybar starts does not
/// stay in Waybar's scope. A shell component always leaves an app scope, so a bar restarted
/// from a terminal is not charged to that terminal's app.
fn leaves(cgroup: &str, slice: Slice) -> bool {
    cgroup.ends_with(".scope")
        && (slice == Slice::Session || !cgroup.contains("/app.slice/app-hype-"))
}

/// Moves a spawned process into its own app scope, named after the program it runs.
pub async fn adopt_command(pid: u32, program: impl AsRef<Path>) {
    let program = program.as_ref();
    let name = program.file_name().unwrap_or(program.as_os_str());
    adopt(pid, &name.to_string_lossy()).await;
}

/// Moves `pid` into a new app scope. Best effort: without a systemd user manager the
/// process keeps running in the launcher's scope.
pub async fn adopt(pid: u32, app: &str) {
    adopt_to(pid, app, Slice::App, DEFAULT_TIMEOUT_MS).await;
}

/// Moves `pid` into a new scope in `slice`, then moves the helpers it already forked.
pub async fn adopt_in(pid: u32, app: &str, slice: Slice) {
    adopt_to(pid, app, slice, DEFAULT_TIMEOUT_MS).await;
}

async fn adopt_to(pid: u32, app: &str, slice: Slice, timeout_ms: i32) {
    if let Err(error) = start_scope(pid, app, slice, timeout_ms).await {
        eprintln!("Could not give {app} its own scope: {error}");
    }
}

async fn start_scope(pid: u32, app: &str, slice: Slice, timeout_ms: i32) -> Result<()> {
    let origin = cgroup_of(pid);
    let slice_name = match slice {
        Slice::App => "app.slice",
        Slice::Session => "session.slice",
    };
    let properties = vec![
        ("PIDs".to_owned(), vec![pid].to_variant()),
        ("Slice".to_owned(), slice_name.to_variant()),
        ("CollectMode".to_owned(), "inactive-or-failed".to_variant()),
    ];
    let auxiliary: Vec<(String, Vec<(String, glib::Variant)>)> = Vec::new();
    let started = bus::call(
        &bus::session().await?,
        bus::SYSTEMD,
        bus::SYSTEMD_PATH,
        bus::SYSTEMD_MANAGER,
        "StartTransientUnit",
        Some(&(unit_name(app, pid, slice), "fail", properties, auxiliary).to_variant()),
        timeout_ms,
    )
    .await;
    match started {
        Ok(_) => {}
        // Two launch paths adopted the same PID under the same name; the first one won.
        Err(error) if remote_error(&*error).as_deref() == Some(UNIT_EXISTS) => return Ok(()),
        Err(error) => return Err(error),
    }
    if let Some(origin) = origin {
        sweep_helpers(pid, &origin).await;
    }
    Ok(())
}

fn remote_error(error: &(dyn std::error::Error + 'static)) -> Option<String> {
    error
        .downcast_ref::<glib::Error>()
        .and_then(gio::DBusError::remote_error)
        .map(|name| name.to_string())
}

/// Moves the helpers `pid` forked before its move (zygotes, GPU and crash handlers) out of
/// the launcher's cgroup. systemd moves only the listed PID; children forked after the
/// move already start in the new scope.
async fn sweep_helpers(pid: u32, origin: &str) {
    let mut target = None;
    for _ in 0..20 {
        match cgroup_of(pid) {
            Some(cgroup) if cgroup != origin => {
                target = Some(cgroup);
                break;
            }
            Some(_) => glib::timeout_future(Duration::from_millis(10)).await,
            None => return,
        }
    }
    let Some(target) = target else { return };
    let procs = Path::new("/sys/fs/cgroup")
        .join(target.trim_start_matches('/'))
        .join("cgroup.procs");
    for helper in descendants(pid, &process_tree()) {
        // Skip helpers that already moved, for example Chromium's own app scope.
        if cgroup_of(helper).as_deref() == Some(origin) {
            let _ = fs::write(&procs, helper.to_string());
        }
    }
}

/// Returns the cgroup v2 path of `pid`, such as `/user.slice/.../app.slice/x.scope`.
fn cgroup_of(pid: u32) -> Option<String> {
    fs::read_to_string(format!("/proc/{pid}/cgroup"))
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .map(str::to_owned)
}

/// Reads (pid, parent pid) for every visible process.
fn process_tree() -> Vec<(u32, u32)> {
    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| {
            let pid = entry.ok()?.file_name().to_str()?.parse::<u32>().ok()?;
            let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            // The command name may contain spaces or parentheses; fields follow the last ')'.
            let ppid = stat
                .rsplit_once(") ")?
                .1
                .split_whitespace()
                .nth(1)?
                .parse()
                .ok()?;
            Some((pid, ppid))
        })
        .collect()
}

/// Returns every descendant of `root` in `tree`, nearest first.
fn descendants(root: u32, tree: &[(u32, u32)]) -> Vec<u32> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for &(pid, ppid) in tree {
        children.entry(ppid).or_default().push(pid);
    }
    let mut found = Vec::new();
    let mut queue = VecDeque::from([root]);
    while let Some(parent) = queue.pop_front() {
        for &child in children.get(&parent).into_iter().flatten() {
            if child != root && !found.contains(&child) {
                found.push(child);
                queue.push_back(child);
            }
        }
    }
    found
}

/// Builds `app-hype-<app>-<pid>.scope` as the XDG scope convention describes, or
/// `hype-<app>-<pid>.scope` for a session component. Dashes and other characters systemd
/// does not allow in a unit name are escaped as `\xNN`.
fn unit_name(app: &str, pid: u32, slice: Slice) -> String {
    let mut name = String::from(match slice {
        Slice::App => "app-hype-",
        Slice::Session => "hype-",
    });
    for byte in app.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b':') {
            name.push(char::from(byte));
        } else {
            name.push_str(&format!("\\x{byte:02x}"));
        }
    }
    if app.is_empty() {
        name.push_str("app");
    }
    format!("{name}-{pid}.scope")
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_TIMEOUT_MS, Slice, descendants, launch, leaves, start_scope, unit_name};
    use gtk::{gio, glib};
    use std::{
        fs,
        process::Command,
        thread,
        time::{Duration, Instant},
    };

    // Each test thread owns its main context, so live tests can run in parallel.
    fn block_on<F: Future>(future: F) -> F::Output {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| context.block_on(future))
            .unwrap()
    }

    fn wait_for<T>(mut check: impl FnMut() -> Option<T>) -> Option<T> {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(value) = check() {
                return Some(value);
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn cgroup(pid: u32) -> String {
        fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default()
    }

    #[test]
    #[ignore = "needs a running systemd user manager"]
    fn adopted_process_moves_into_its_own_app_scope() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        let started = block_on(start_scope(pid, "sleep", Slice::App, DEFAULT_TIMEOUT_MS));
        let expected = format!("/app.slice/app-hype-sleep-{pid}.scope");
        let moved = wait_for(|| cgroup(pid).trim_end().ends_with(&expected).then_some(()));
        child.kill().unwrap();
        child.wait().unwrap();
        started.unwrap();
        assert!(moved.is_some(), "{}", cgroup(pid));
    }

    #[test]
    #[ignore = "needs a running systemd user manager"]
    fn launched_desktop_app_moves_into_its_own_app_scope() {
        // A unique duration identifies this test's process among any other sleep.
        let duration = format!("30.{}", std::process::id());
        let app = gio::AppInfo::create_from_commandline(
            format!("sleep {duration}"),
            None,
            gio::AppInfoCreateFlags::NONE,
        )
        .unwrap();
        block_on(launch(&app, None)).unwrap();
        // GIO runs the program by its full path, so match the argument only.
        let argument = format!("\0{duration}\0");
        let pid = wait_for(|| {
            fs::read_dir("/proc")
                .ok()?
                .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok())
                .find(|pid| {
                    fs::read(format!("/proc/{pid}/cmdline"))
                        .is_ok_and(|line| line.ends_with(argument.as_bytes()))
                })
        })
        .expect("launched process");
        let moved = wait_for(|| cgroup(pid).contains("/app.slice/app-hype-").then_some(()));
        let found = cgroup(pid);
        unsafe { libc::kill(pid as i32, libc::SIGTERM) };
        assert!(moved.is_some(), "{found}");
    }

    #[test]
    fn descendants_walk_the_whole_tree_and_skip_unrelated_processes() {
        let tree = [
            (1, 0),
            (10, 1),
            (11, 10),
            (12, 10),
            (13, 11),
            (20, 1),
            (21, 20),
        ];
        assert_eq!(descendants(10, &tree), vec![11, 12, 13]);
        assert_eq!(descendants(13, &tree), Vec::<u32>::new());
        // A PID reported as its own parent must not loop.
        assert_eq!(descendants(5, &[(5, 5), (6, 5)]), vec![6]);
    }

    #[test]
    #[ignore = "needs a running systemd user manager"]
    fn helpers_forked_before_the_move_follow_the_app() {
        // The shell forks a background helper before the scope exists, like code or brave.
        let mut child = Command::new("sh")
            .args(["-c", "sleep 30 & exec sleep 31"])
            .spawn()
            .unwrap();
        let pid = child.id();
        let helper = wait_for(|| {
            super::descendants(pid, &super::process_tree())
                .first()
                .copied()
        })
        .expect("background helper");
        block_on(start_scope(pid, "sleep", Slice::App, DEFAULT_TIMEOUT_MS)).unwrap();
        let expected = format!("/app.slice/app-hype-sleep-{pid}.scope");
        let moved = wait_for(|| cgroup(helper).trim_end().ends_with(&expected).then_some(()));
        let found = cgroup(helper);
        unsafe { libc::kill(helper as i32, libc::SIGTERM) };
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(moved.is_some(), "{found}");
    }

    #[test]
    fn self_adoption_leaves_launcher_and_session_scopes_only() {
        let leaves_unit = |unit: &str, slice| {
            leaves(
                &format!("/user.slice/user-1000.slice/user@1000.service/{unit}"),
                slice,
            )
        };
        for slice in [Slice::App, Slice::Session] {
            assert!(leaves_unit(
                r"app.slice/app-niri-hype\x2dcontrol-9.scope",
                slice
            ));
            // An app started from a Waybar click must not stay in Waybar's scope.
            assert!(leaves_unit("session.slice/hype-waybar-9.scope", slice));
            assert!(!leaves_unit("session.slice/niri.service", slice));
            assert!(!leaves("", slice));
        }
        assert!(!leaves_unit(
            "app.slice/app-hype-alacritty-9.scope",
            Slice::App
        ));
        // Waybar restarted from a launcher-started terminal must not stay in its scope.
        assert!(leaves_unit(
            "app.slice/app-hype-code-9.scope",
            Slice::Session
        ));
    }

    #[test]
    fn unit_names_follow_the_xdg_scope_convention() {
        assert_eq!(unit_name("code", 42, Slice::App), "app-hype-code-42.scope");
        assert_eq!(
            unit_name("com.brave.Browser", 7, Slice::App),
            "app-hype-com.brave.Browser-7.scope"
        );
        assert_eq!(
            unit_name("nm-connection-editor", 9, Slice::App),
            r"app-hype-nm\x2dconnection\x2deditor-9.scope"
        );
        assert_eq!(
            unit_name("a b/ü", 1, Slice::App),
            r"app-hype-a\x20b\x2f\xc3\xbc-1.scope"
        );
        assert_eq!(unit_name("", 3, Slice::App), "app-hype-app-3.scope");
        assert_eq!(
            unit_name("waybar", 5, Slice::Session),
            "hype-waybar-5.scope"
        );
    }
}
