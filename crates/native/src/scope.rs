use crate::{Result, bus, runtime};
use gtk::{gio, glib, prelude::*};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    fs,
    path::Path,
    rc::Rc,
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slice {
    App,
    Session,
}

const DEFAULT_TIMEOUT_MS: i32 = 5000;
const SELF_TIMEOUT_MS: i32 = 1000;
const UNIT_EXISTS: &str = "org.freedesktop.systemd1.UnitExists";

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

pub fn track(context: &gio::AppLaunchContext) -> Launches {
    let started = Rc::new(RefCell::new(Vec::new()));
    let handler = context.connect_launched({
        let started = started.clone();
        move |_, app, data| {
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

pub async fn adopt_self(app: &str, slice: Slice) {
    if leaves(&cgroup_of(std::process::id()).unwrap_or_default(), slice) {
        adopt_to(std::process::id(), app, slice, SELF_TIMEOUT_MS).await;
    }
}

fn leaves(cgroup: &str, slice: Slice) -> bool {
    cgroup.ends_with(".scope")
        && (slice == Slice::Session || !cgroup.contains("/app.slice/app-hype-"))
}

pub async fn adopt_command(pid: u32, program: impl AsRef<Path>) {
    let program = program.as_ref();
    let name = program.file_name().unwrap_or(program.as_os_str());
    adopt(pid, &name.to_string_lossy()).await;
}

pub async fn adopt(pid: u32, app: &str) {
    adopt_to(pid, app, Slice::App, DEFAULT_TIMEOUT_MS).await;
}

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
    let origin = origin.to_owned();
    let _ = gio::spawn_blocking(move || move_helpers(pid, &procs, &origin)).await;
}

fn move_helpers(pid: u32, procs: &Path, origin: &str) {
    for helper in descendants(pid, &process_tree()) {
        if cgroup_of(helper).as_deref() == Some(origin) {
            let _ = fs::write(procs, helper.to_string());
        }
    }
}

fn cgroup_of(pid: u32) -> Option<String> {
    fs::read_to_string(format!("/proc/{pid}/cgroup"))
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .map(str::to_owned)
}

fn process_tree() -> Vec<(u32, u32)> {
    runtime::pids()
        .filter_map(|pid| {
            let pid = u32::try_from(pid).ok()?;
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
    use super::{
        Slice, cgroup_of, descendants, leaves, move_helpers, process_tree, runtime, unit_name,
    };
    use std::{
        fs,
        process::Command,
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn helpers_left_in_the_launcher_cgroup_follow_the_app() {
        let mut app = Command::new("sh")
            .args(["-c", "sleep 30 & exec sleep 31"])
            .spawn()
            .unwrap();
        let pid = app.id();
        // sh forks the helper before it execs, so a sleep comm means the helper exists.
        let deadline = Instant::now() + Duration::from_secs(2);
        while fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|comm| comm != "sleep\n")
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(5));
        }
        let procs = tempfile::NamedTempFile::new().unwrap();
        move_helpers(pid, procs.path(), &cgroup_of(pid).unwrap_or_default());
        let helpers = descendants(pid, &process_tree());
        for helper in &helpers {
            if let Ok(Some(process)) = runtime::Process::open(*helper) {
                let _ = process.kill();
            }
        }
        let _ = app.kill();
        let _ = app.wait();
        assert_eq!(helpers.len(), 1);
        assert_eq!(
            fs::read_to_string(procs.path()).unwrap(),
            helpers[0].to_string()
        );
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
        assert_eq!(descendants(5, &[(5, 5), (6, 5)]), vec![6]);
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
            assert!(leaves_unit("session.slice/hype-waybar-9.scope", slice));
            assert!(!leaves_unit("session.slice/niri.service", slice));
            assert!(!leaves("", slice));
        }
        assert!(!leaves_unit(
            "app.slice/app-hype-alacritty-9.scope",
            Slice::App
        ));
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
