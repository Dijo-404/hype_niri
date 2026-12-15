use hype_install::{CommandOutput, Installer, Result, Runner, error};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    fs::{self, File},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
};

const OLD_OOM_DEST: &str = "/etc/systemd/system/user@.service.d/60-hype-niri-oomd.conf";
const APP_OOM_DEST: &str = "/etc/systemd/user/app.slice.d/60-hype-niri-oomd.conf";
const NIRI_OOM_DEST: &str = "/etc/systemd/user/niri.service.d/60-hype-niri-oomd.conf";
const OOM_FILES: &[(&str, &str)] = &[
    (
        "system/systemd/user/app.slice.d/60-hype-niri-oomd.conf",
        APP_OOM_DEST,
    ),
    (
        "system/systemd/user/niri.service.d/60-hype-niri-oomd.conf",
        NIRI_OOM_DEST,
    ),
    (
        "system/systemd/user.conf.d/60-hype-niri-oom.conf",
        "/etc/systemd/user.conf.d/60-hype-niri-oom.conf",
    ),
];
const MEMORY_FILES: &[(&str, &str)] = &[
    (
        "system/sysctl.d/60-hype-niri-memory.conf",
        "/etc/sysctl.d/60-hype-niri-memory.conf",
    ),
    (
        "system/tmpfiles.d/60-hype-niri-memory.conf",
        "/etc/tmpfiles.d/60-hype-niri-memory.conf",
    ),
    (
        "system/zram-generator.conf.d/60-hype-niri.conf",
        "/etc/systemd/zram-generator.conf.d/60-hype-niri.conf",
    ),
    (
        "system/systemd/user.slice.d/60-hype-niri-memory.conf",
        "/etc/systemd/system/user.slice.d/60-hype-niri-memory.conf",
    ),
    (
        "system/systemd/user-.slice.d/60-hype-niri-memory.conf",
        "/etc/systemd/system/user-.slice.d/60-hype-niri-memory.conf",
    ),
    (
        "system/systemd/user@.service.d/60-hype-niri-memory.conf",
        "/etc/systemd/system/user@.service.d/60-hype-niri-memory.conf",
    ),
    (
        "system/systemd/user/session.slice.d/60-hype-niri-memory.conf",
        "/etc/systemd/user/session.slice.d/60-hype-niri-memory.conf",
    ),
    (
        "system/coredump.conf.d/60-hype-niri.conf",
        "/etc/systemd/coredump.conf.d/60-hype-niri.conf",
    ),
    (
        "system/journald.conf.d/60-hype-niri.conf",
        "/etc/systemd/journald.conf.d/60-hype-niri.conf",
    ),
    (
        "system/systemd/ldconfig.service.d/60-hype-niri.conf",
        "/etc/systemd/system/ldconfig.service.d/60-hype-niri.conf",
    ),
];
const ZRAM_GENERATOR: &str = "/usr/lib/systemd/system-generators/zram-generator";
const APP_POLICY_QUERY: &str = "systemctl --user show app.slice -p MemoryAccounting -p ManagedOOMMemoryPressure -p ManagedOOMSwap -p ManagedOOMMemoryPressureLimit -p ManagedOOMMemoryPressureDurationUSec";
const OOM_POLICY: &str = "MemoryAccounting=yes\nManagedOOMMemoryPressure=kill\nManagedOOMSwap=kill\nManagedOOMMemoryPressureLimit=1717986918\nManagedOOMMemoryPressureDurationUSec=10s\n";

#[derive(Default)]
struct Calls {
    log: Vec<String>,
    overrides: HashMap<String, VecDeque<(i32, String)>>,
    answer: String,
    unavailable: Vec<String>,
    interrupt: Option<&'static str>,
    decline: bool,
    prompts: Vec<String>,
    messages: Vec<String>,
    hooks: HashMap<String, Box<dyn FnOnce()>>,
}

struct Fake {
    calls: Rc<RefCell<Calls>>,
    fixture: PathBuf,
}

impl Runner for Fake {
    fn output(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
        let call = format!("{program} {}", args.join(" "));
        let hook = self.calls.borrow_mut().hooks.remove(&call);
        if let Some(hook) = hook {
            hook();
        }
        let mut calls = self.calls.borrow_mut();
        calls.log.push(call.clone());
        let key = if program == "tor"
            && args
                .last()
                .is_some_and(|path| path.ends_with("torrc.preview"))
        {
            "tor preview"
        } else if args.contains(&"--install-stealth") {
            "elevated stealth install"
        } else if args == ["version"] {
            "stealth version"
        } else {
            &call
        };
        let (code, stdout) =
            if let Some(response) = calls.overrides.get_mut(key).and_then(VecDeque::pop_front) {
                response
            } else if program == "cp" {
                assert!(
                    args[args.len() - 2..]
                        .iter()
                        .all(|p| Path::new(p).starts_with(&self.fixture))
                );
                (
                    i32::from(!Command::new("cp").args(args).status()?.success()),
                    String::new(),
                )
            } else if args == ["version"] {
                (0, "stealth-transparent-v2\n".into())
            } else if program == "cargo" && args == ["-vV"] {
                (0, "host: x86_64-unknown-linux-gnu\n".into())
            } else if program == "systemctl" && args.contains(&"list-unit-files") {
                (0, format!("{} enabled\n", args[args.len() - 2]))
            } else if program == "systemctl" && args == ["--version"] {
                (0, "systemd 257 (257)\n".into())
            } else if program == "systemctl" && args.contains(&"app.slice") {
                (0, OOM_POLICY.into())
            } else if call.starts_with("systemctl is-active --quiet user@")
                || matches!(
                    call.as_str(),
                    "systemctl --user show-environment"
                        | "systemctl is-active --quiet stealth.service"
                        | "systemctl is-active --quiet privacy-shield.service"
                        | "systemctl is-active --quiet tor.service"
                        | "nft list table inet stealth"
                        | "nft list table inet privacy_shield"
                        | "systemctl is-enabled --quiet docker.service"
                        | "getent group docker"
                )
            {
                (3, String::new())
            } else if call == "visudo -c" {
                (
                    0,
                    format!(
                        "{}: parsed OK\n",
                        self.fixture.join("root/etc/sudoers.d/stealth").display()
                    ),
                )
            } else {
                (0, String::new())
            };
        Ok(CommandOutput {
            code,
            stdout,
            stderr: String::new(),
        })
    }

    fn run(&self, program: &str, args: &[&str]) -> Result<()> {
        if self.output(program, args)?.success() {
            Ok(())
        } else {
            Err(error(format!("{program} {}", args.join(" "))))
        }
    }

    fn confirm(&self, prompt: &str) -> Result<bool> {
        let mut calls = self.calls.borrow_mut();
        calls.prompts.push(prompt.into());
        Ok(!calls.decline)
    }

    fn confirm_explicit(&self, prompt: &str) -> Result<bool> {
        match self.calls.borrow().interrupt {
            Some(topic) if prompt.contains(topic) => Err(error("Installation interrupted")),
            _ => Ok(true),
        }
    }

    fn message(&self, message: std::fmt::Arguments<'_>, _: bool) {
        self.calls.borrow_mut().messages.push(message.to_string());
    }

    fn input(&self, _: &str) -> Result<String> {
        Ok(self.calls.borrow().answer.clone())
    }

    fn available(&self, program: &str) -> bool {
        !self
            .calls
            .borrow()
            .unavailable
            .iter()
            .any(|name| name == program)
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    calls: Rc<RefCell<Calls>>,
    installer: Installer,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let calls = Rc::new(RefCell::new(Calls::default()));
        let installer = Installer {
            source: dir.path().join("source"),
            home: dir.path().join("home with spaces"),
            root: dir.path().join("root"),
            backup: None,
            runner: Box::new(Fake {
                calls: calls.clone(),
                fixture: dir.path().into(),
            }),
            build_dir: None,
            nvidia: None,
            optional_groups: Some(
                [
                    "bluetooth",
                    "docker",
                    "warp",
                    "stealth",
                    "editor-neovim",
                    "browser-brave",
                    "theme-extras",
                    "login-manager-ly",
                    "firewall",
                ]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            ),
        };
        for shipped in [
            "system/logind.conf.d/10-hype-niri-lid.conf",
            "system/systemd/warp-svc.service.d/60-hype-niri.conf",
        ] {
            let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            put(
                &installer.source.join(shipped),
                fs::read(repository.join(shipped)).unwrap(),
            );
        }
        Self {
            _dir: dir,
            calls,
            installer,
        }
    }

    fn override_call(&self, command: &str, responses: &[(i32, &str)]) {
        self.calls.borrow_mut().overrides.insert(
            command.into(),
            responses
                .iter()
                .map(|(code, output)| (*code, (*output).into()))
                .collect(),
        );
    }

    fn on_call(&self, command: &str, hook: impl FnOnce() + 'static) {
        self.calls
            .borrow_mut()
            .hooks
            .insert(command.into(), Box::new(hook));
    }

    fn log(&self) -> Vec<String> {
        self.calls.borrow().log.clone()
    }

    fn messages(&self) -> Vec<String> {
        self.calls.borrow().messages.clone()
    }

    fn prepare_oom(&self) {
        put(
            &self.installer.system("/sys/fs/cgroup/cgroup.controllers"),
            "cpu memory io\n",
        );
        put(
            &self.installer.system("/proc/pressure/memory"),
            "some avg10=0.00\n",
        );
        for (source, _) in OOM_FILES {
            put(&self.installer.source.join(source), format!("# {source}\n"));
        }
    }

    fn prepare_memory(&self) {
        for (source, _) in MEMORY_FILES {
            put(&self.installer.source.join(source), format!("# {source}\n"));
        }
        put(&self.installer.system(ZRAM_GENERATOR), "");
    }

    fn prepare_system(&self) {
        self.prepare_oom();
        self.prepare_memory();
        put(
            &self.installer.source.join("system/polkit/60-hype.rules"),
            "// polkit fixture\n",
        );
        self.override_call(
            "systemctl list-unit-files --type=service --no-legend",
            &[(0, "ly@.service disabled\nsddm.service enabled\n")],
        );
    }

    fn prepare_stealth(&self) -> PathBuf {
        let root = &self.installer.root;
        fs::create_dir_all(root.join("run")).unwrap();
        for (path, content) in [
            ("/usr/local/bin/privacy-shield.sh", "original script"),
            (
                "/etc/systemd/system/privacy-shield.service",
                "original unit",
            ),
            ("/etc/privacy-shield.nft", "original rules"),
            (
                "/etc/tor/torrc.d/privacy-shield.conf",
                "original Tor listener config",
            ),
            (
                "/etc/tor/torrc",
                "User tor\n%include /etc/tor/torrc.d/privacy-shield.conf\n",
            ),
            ("/var/log/privacy-shield.log", "old log"),
        ] {
            put(&self.installer.system(path), content);
        }
        let payload = self.installer.source.join("system/stealth");
        for name in [
            "stealth.service",
            "stealth.nft",
            "stealth.sudoers",
            "torrc.conf",
            "tor-waybar.conf",
        ] {
            let source = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../system/stealth")
                .join(name);
            put(&payload.join(name), fs::read(source).unwrap());
        }
        // Use an ELF header and provide the binary's version through the fake process.
        put(&payload.join("stealth"), b"\x7fELFtest");
        fs::set_permissions(payload.join("stealth"), fs::Permissions::from_mode(0o755)).unwrap();
        payload
    }

    fn assert_legacy_restored(&self) {
        for (path, content) in [
            ("/usr/local/bin/privacy-shield.sh", "original script"),
            (
                "/etc/systemd/system/privacy-shield.service",
                "original unit",
            ),
            ("/etc/privacy-shield.nft", "original rules"),
            (
                "/etc/tor/torrc.d/privacy-shield.conf",
                "original Tor listener config",
            ),
            (
                "/etc/tor/torrc",
                "User tor\n%include /etc/tor/torrc.d/privacy-shield.conf\n",
            ),
            ("/var/log/privacy-shield.log", "old log"),
        ] {
            assert_eq!(
                fs::read_to_string(self.installer.system(path)).unwrap(),
                content
            );
        }
        for path in [
            "/usr/local/bin/stealth",
            "/etc/systemd/system/stealth.service",
            "/etc/stealth.nft",
            "/etc/tor/torrc.d/stealth.conf",
            "/etc/systemd/system/tor.service.d/stealth.conf",
            "/etc/sudoers.d/stealth",
            "/var/log/stealth.log",
        ] {
            assert!(!self.installer.system(path).exists(), "{path} still exists");
        }
    }
}

fn put(path: &Path, data: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn crypt_disk(f: &Fixture, uuid: &str, discard: &str) {
    mapping(f, "dm-0", "root", uuid, discard, "nvme1n1/nvme1n1p2");
}

fn mapping(f: &Fixture, dm: &str, name: &str, uuid: &str, discard: &str, slave: &str) {
    let block = f.installer.system("/sys/block");
    put(&block.join(dm).join("dm/uuid"), format!("{uuid}\n"));
    put(&block.join(dm).join("dm/name"), format!("{name}\n"));
    put(
        &block.join(dm).join("queue/discard_max_bytes"),
        format!("{discard}\n"),
    );
    put(
        &block.join("nvme1n1/queue/discard_max_bytes"),
        "2199023255040\n",
    );
    fs::create_dir_all(block.join(slave)).unwrap();
    fs::create_dir_all(block.join(dm).join("slaves")).unwrap();
    std::os::unix::fs::symlink(
        format!("../../{slave}"),
        block
            .join(dm)
            .join("slaves")
            .join(Path::new(slave).file_name().unwrap()),
    )
    .unwrap();
}

fn backups(f: &Fixture, path: &str) -> Vec<String> {
    let file = f.installer.system(path);
    let name = format!("{}.hype-niri-", file.file_name().unwrap().to_str().unwrap());
    fs::read_dir(file.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_str().unwrap().contains(&name))
        .map(|path| fs::read_to_string(path).unwrap())
        .collect()
}

#[test]
fn rejects_unusable_pacman_config_before_services() {
    let mut f = Fixture::new();
    put(
        &f.installer.system("/etc/pacman.conf"),
        "# No options section\n",
    );
    assert!(
        f.installer
            .setup_system()
            .unwrap_err()
            .to_string()
            .contains("[options]")
    );
    assert!(f.log().is_empty());
}

#[test]
fn pacman_tuning_keeps_a_chosen_parallel_download_count() {
    let mut f = Fixture::new();
    f.prepare_system();
    let pacman = f.installer.system("/etc/pacman.conf");
    put(
        &pacman,
        "[options]\n#ParallelDownloads = 5\nParallelDownloads = 10\n",
    );
    f.installer.setup_system().unwrap();
    let config = fs::read_to_string(&pacman).unwrap();
    let directives: Vec<_> = config
        .lines()
        .filter(|line| line.starts_with("ParallelDownloads"))
        .collect();
    assert_eq!(directives, ["ParallelDownloads = 10"]);
}

#[test]
fn ly_enable_failure_keeps_previous_manager() {
    let mut f = Fixture::new();
    f.prepare_system();
    f.override_call("sudo systemctl enable --force ly@tty2.service", &[(1, "")]);
    assert!(f.installer.setup_system().is_err());
    let log = f.log();
    assert!(log.contains(&"sudo systemctl enable --force ly@tty2.service".into()));
    assert!(
        !log.iter()
            .any(|call| call.starts_with("sudo systemctl disable"))
    );
}

#[test]
fn enables_ly_before_retiring_the_previous_manager_and_getty() {
    let mut f = Fixture::new();
    f.prepare_system();
    put(
        &f.installer.system("/etc/pacman.conf"),
        "[options]\n#Color\n#ParallelDownloads = 5\n",
    );
    f.installer.setup_system().unwrap();
    let log = f.log();
    let position = |call: &str| log.iter().position(|entry| entry == call).unwrap();
    assert!(
        position("sudo systemctl enable --force ly@tty2.service")
            < position("sudo systemctl disable sddm.service")
    );
    assert!(
        position("sudo systemctl disable sddm.service")
            < position("sudo systemctl disable getty@tty2.service")
    );
    assert!(!log.iter().any(|call| call.contains("start ly")));
    let config = fs::read_to_string(f.installer.system("/etc/pacman.conf")).unwrap();
    for setting in [
        "Color",
        "VerbosePkgLists",
        "ParallelDownloads = 6",
        "ILoveCandy",
    ] {
        assert!(config.lines().any(|line| line == setting));
    }
}

#[test]
fn required_service_failure_stops_setup_after_enable_fallback() {
    let mut f = Fixture::new();
    f.prepare_system();
    f.override_call(
        "sudo systemctl enable --now NetworkManager.service",
        &[(1, "")],
    );
    let failure = f.installer.setup_system().unwrap_err().to_string();
    assert!(failure.contains("NetworkManager.service"));
    let log = f.log();
    assert!(log.contains(&"sudo systemctl enable NetworkManager.service".into()));
    assert!(
        !log.iter()
            .any(|call| call == "sudo systemctl enable --now power-profiles-daemon.service")
    );
}

#[test]
fn docker_retains_daemon_when_containers_are_running_or_cannot_be_inspected() {
    for (output, retained) in [
        ((0, ""), false),
        ((0, "container-id\n"), true),
        ((1, ""), true),
    ] {
        let mut f = Fixture::new();
        f.prepare_system();
        f.override_call("systemctl is-enabled --quiet docker.service", &[(0, "")]);
        f.override_call(
            "sudo docker --host unix:///run/docker.sock ps --quiet",
            &[output],
        );
        f.installer.setup_system().unwrap();
        let log = f.log();
        assert!(
            log.iter()
                .any(|call| call.contains("docker --host unix:///run/docker.sock ps --quiet"))
        );
        assert_eq!(
            log.contains(&"sudo systemctl disable --now docker.service".into()),
            !retained
        );
    }
}

#[test]
fn oomd_requires_effective_limit_and_duration_for_active_user_manager() {
    for (incorrect, expected) in [("3221225471", "1717986918"), ("30s", "10s")] {
        let mut f = Fixture::new();
        f.prepare_oom();
        put(&f.installer.system(OLD_OOM_DEST), "");
        f.override_call("systemctl --user show-environment", &[(0, ""), (0, "")]);
        f.override_call(
            APP_POLICY_QUERY,
            &[(0, &OOM_POLICY.replace(expected, incorrect))],
        );
        assert!(
            f.installer
                .setup_oomd()
                .unwrap_err()
                .to_string()
                .contains(expected)
        );
        assert!(f.installer.system(APP_OOM_DEST).is_file());
        assert!(f.installer.system(OLD_OOM_DEST).is_file());
        assert!(!f.log().iter().any(|call| call == "oomctl --no-pager"));
    }
}

#[test]
fn oomd_setup_moves_the_policy_to_app_slice_and_reloads_the_user_manager() {
    let mut f = Fixture::new();
    f.prepare_oom();
    put(
        &f.installer.system(OLD_OOM_DEST),
        "[Service]\nManagedOOMSwap=kill\n",
    );
    f.override_call("systemctl --user show-environment", &[(0, "")]);
    f.override_call("oomctl --no-pager", &[(1, "")]);
    f.installer.setup_oomd().unwrap();
    assert!(
        f.messages()
            .iter()
            .any(|line| line.contains("could not list the monitored groups"))
    );
    for (source, destination) in OOM_FILES {
        assert_eq!(
            fs::read(f.installer.system(destination)).unwrap(),
            fs::read(f.installer.source.join(source)).unwrap()
        );
    }
    assert!(!f.installer.system(OLD_OOM_DEST).exists());
    let log = f.log();
    let position = |call: &str| log.iter().position(|entry| entry == call).unwrap();
    assert!(log.contains(&"systemctl --user daemon-reload".into()));
    assert!(
        position("sudo systemctl enable --now systemd-oomd.service")
            < position("sudo systemctl daemon-reload")
    );
}

#[test]
fn oomd_setup_reopens_drop_in_directories_a_root_run_hid_from_the_user_manager() {
    let mut f = Fixture::new();
    f.prepare_oom();
    for (dir, mode) in [
        ("/etc/systemd/user/app.slice.d", 0o700),
        ("/etc/systemd/user/niri.service.d", 0o755),
        ("/etc/systemd/user.conf.d", 0o755),
    ] {
        let path = f.installer.system(dir);
        fs::create_dir_all(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    }
    f.installer.setup_oomd().unwrap();
    let chmods: Vec<_> = f
        .log()
        .into_iter()
        .filter(|call| call.contains("chmod"))
        .collect();
    assert_eq!(chmods, ["sudo chmod go+rx /etc/systemd/user/app.slice.d"]);
}

#[test]
fn repository_oom_policy_covers_only_apps_and_keeps_units_after_kernel_kills() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |path: &str| fs::read_to_string(root.join(path)).unwrap();
    let app = read(OOM_FILES[0].0);
    for setting in [
        "[Slice]",
        "ManagedOOMSwap=kill",
        "ManagedOOMMemoryPressure=kill",
        "ManagedOOMMemoryPressureLimit=40%",
        "ManagedOOMMemoryPressureDurationSec=10s",
    ] {
        assert!(app.lines().any(|line| line == setting), "{setting}");
    }
    assert!(read(OOM_FILES[2].0).contains("[Manager]\nDefaultOOMPolicy=continue\n"));
    assert!(
        !root
            .join("system/systemd/user@.service.d/60-hype-niri-oomd.conf")
            .exists()
    );
    for (source, _) in &MEMORY_FILES[3..7] {
        assert!(
            read(source).lines().any(|line| line == "MemoryLow=512M"),
            "{source}"
        );
    }
}

#[test]
fn memory_tuning_installs_and_applies_every_file() {
    let mut f = Fixture::new();
    f.prepare_memory();
    f.override_call("systemctl --user show-environment", &[(0, "")]);
    f.installer.setup_memory().unwrap();
    for (source, destination) in MEMORY_FILES {
        assert_eq!(
            fs::read(f.installer.system(destination)).unwrap(),
            fs::read(f.installer.source.join(source)).unwrap()
        );
    }
    let sysctl = f.installer.system(MEMORY_FILES[0].1);
    let tmpfiles = f.installer.system(MEMORY_FILES[1].1);
    let log = f.log();
    let position = |call: &str| log.iter().position(|entry| entry == call).unwrap();
    assert!(log.contains(&format!("sudo sysctl --quiet --load={}", sysctl.display())));
    assert!(log.contains(&format!(
        "sudo systemd-tmpfiles --create {}",
        tmpfiles.display()
    )));
    assert!(
        position("sudo systemctl daemon-reload")
            < position("sudo systemctl restart systemd-zram-setup@zram0.service")
    );
    assert!(
        position("sudo systemctl restart systemd-zram-setup@zram0.service")
            < position("sudo systemctl start dev-zram0.swap")
    );
    assert!(log.contains(&"sudo systemctl reload systemd-journald.service".into()));
    assert!(log.contains(&"systemctl --user daemon-reload".into()));
}

#[test]
fn memory_tuning_never_resets_a_zram_device_in_use() {
    for table in ["/proc/swaps", "/proc/mounts"] {
        let mut f = Fixture::new();
        f.prepare_memory();
        put(
            &f.installer.system(table),
            "/dev/zram0                              partition\t16777212\t0\t100\n",
        );
        f.installer.setup_memory().unwrap();
        assert!(!f.log().iter().any(|call| call.contains("zram")));
        assert!(f.messages().iter().any(|line| line.contains("next reboot")));
    }
}

#[test]
fn memory_tuning_is_skipped_without_zram_generator() {
    let mut f = Fixture::new();
    f.prepare_memory();
    fs::remove_file(f.installer.system(ZRAM_GENERATOR)).unwrap();
    f.installer.setup_memory().unwrap();
    for (_, destination) in MEMORY_FILES {
        assert!(!f.installer.system(destination).exists());
    }
    assert!(f.log().is_empty());
    assert!(
        f.messages()
            .iter()
            .any(|line| line.contains("zram-generator package"))
    );
}

#[test]
fn interrupted_tuning_prompt_stops_the_system_phase_with_its_own_error() {
    let mut f = Fixture::new();
    f.prepare_system();
    f.calls.borrow_mut().interrupt = Some("desktop tuning");
    let failure = f.installer.setup_system().unwrap_err().to_string();
    assert_eq!(failure, "Installation interrupted");
    assert!(!f.log().iter().any(|call| call.contains("NetworkManager")));
    assert!(!f.messages().iter().any(|line| line.contains("incomplete")));
}

#[test]
fn package_cache_timer_is_enabled_only_when_paccache_exists() {
    for available in [true, false] {
        let mut f = Fixture::new();
        f.prepare_system();
        if !available {
            f.calls.borrow_mut().unavailable = vec!["paccache".into()];
        }
        f.installer.setup_system().unwrap();
        assert_eq!(
            f.log()
                .contains(&"sudo systemctl enable --now paccache.timer".into()),
            available
        );
    }
}

#[test]
fn memory_tuning_failure_does_not_stop_system_setup() {
    let mut f = Fixture::new();
    f.prepare_system();
    f.override_call("sudo systemctl reload systemd-journald.service", &[(1, "")]);
    f.installer.setup_system().unwrap();
    assert!(
        f.messages()
            .iter()
            .any(|line| line.contains("desktop tuning is incomplete"))
    );
    assert!(
        f.log()
            .contains(&"sudo systemctl enable --now NetworkManager.service".into())
    );
}

#[test]
fn lid_policy_is_installed_without_restarting_logind() {
    let mut f = Fixture::new();
    f.installer.setup_logind().unwrap();
    let config = fs::read_to_string(
        f.installer
            .system("/etc/systemd/logind.conf.d/10-hype-niri-lid.conf"),
    )
    .unwrap();
    assert!(config.contains("HandleLidSwitchDocked=ignore"));
    assert!(config.contains("HandleLidSwitch=suspend"));
    assert!(config.contains("InhibitDelayMaxSec=15\n"));
    assert!(f.log().is_empty());
}

#[test]
fn firewall_preserves_rules_and_adds_hotspot_ports_only_to_ap_capable_wifi() {
    let mut f = Fixture::new();
    f.override_call(
        "nmcli -t -f DEVICE,TYPE device status",
        &[(0, "wlan0:wifi\nwlan1:wifi\neth0:ethernet\n")],
    );
    f.override_call(
        "nmcli -g WIFI-PROPERTIES.AP device show wlan0",
        &[(0, "yes\n")],
    );
    f.override_call(
        "nmcli -g WIFI-PROPERTIES.AP device show wlan1",
        &[(0, "no\n")],
    );
    f.installer.setup_firewall().unwrap();
    let log = f.log();
    assert!(log.contains(&"sudo ufw --force enable".into()));
    assert!(!log.iter().any(|call| call.contains("reset")
        || call.contains("on eth0")
        || call.contains("on wlan1")));
    for (port, protocol) in [(67, "udp"), (53, "udp"), (53, "tcp")] {
        let rule = format!("sudo ufw allow in on wlan0 to any port {port} proto {protocol}");
        assert!(log.iter().any(|call| call.starts_with(&rule)));
    }
    assert!(log.contains(&"sudo ufw default deny routed".into()));
    assert!(!log.iter().any(|call| call.contains("allow routed")));
    let routes: Vec<_> = log.iter().filter(|call| call.contains(" route ")).collect();
    assert_eq!(
        routes,
        ["sudo ufw route allow in on wlan0 from 10.42.0.0/16 comment Hype hotspot sharing"]
    );
}

#[test]
fn firewall_defers_to_boot_when_running_kernel_modules_were_replaced() {
    let mut f = Fixture::new();
    f.override_call("sudo ufw --force enable", &[(1, "")]);
    f.override_call("uname -r", &[(0, "6.18.1-arch1-1\n")]);
    f.installer.setup_firewall().unwrap();
    let log = f.log();
    assert!(log.contains(&"sudo sed -i s/^ENABLED=.*/ENABLED=yes/ /etc/ufw/ufw.conf".into()));
    assert!(log.contains(&"sudo systemctl enable ufw.service".into()));
    assert!(!log.contains(&"sudo ufw status verbose".into()));

    let f = Fixture::new();
    fs::create_dir_all(f.installer.system("/usr/lib/modules/6.18.1-arch1-1")).unwrap();
    f.override_call("sudo ufw --force enable", &[(1, "")]);
    f.override_call("uname -r", &[(0, "6.18.1-arch1-1\n")]);
    let mut installer = f.installer;
    assert!(installer.setup_firewall().is_err());
}

#[test]
fn warp_fails_open_without_changing_connection_after_registration_or_mode_failure() {
    for (service, register, mode, expected) in [
        (1, 0, 0, [false, false]),
        (0, 1, 0, [true, false]),
        (0, 0, 1, [true, true]),
    ] {
        let mut f = Fixture::new();
        f.override_call(
            "sudo systemctl enable --now warp-svc",
            &[(service, "warp-svc result")],
        );
        f.override_call("warp-cli --accept-tos registration show", &[(1, "")]);
        f.override_call(
            "warp-cli --accept-tos registration new",
            &[(register, "registration result")],
        );
        f.override_call("warp-cli --accept-tos mode doh", &[(mode, "mode result")]);
        f.installer.setup_cloudflare().unwrap();
        let log = f.log();
        assert_eq!(
            log.contains(&"warp-cli --accept-tos registration new".into()),
            expected[0]
        );
        assert_eq!(
            log.contains(&"warp-cli --accept-tos mode doh".into()),
            expected[1]
        );
        assert!(
            !log.iter()
                .any(|call| call == "warp-cli --accept-tos connect"
                    || call == "warp-cli --accept-tos disconnect")
        );
    }
}

#[test]
fn stealth_rejects_busy_current_and_legacy_locks_before_external_calls() {
    for lock in ["/run/stealth.lock", "/run/privacy-shield.lock"] {
        let mut f = Fixture::new();
        let payload = f.prepare_stealth();
        let file = File::create(f.installer.system(lock)).unwrap();
        file.try_lock().unwrap();
        assert!(
            f.installer
                .install_stealth(&payload)
                .unwrap_err()
                .to_string()
                .contains("retry")
        );
        f.assert_legacy_restored();
        assert!(f.log().is_empty());
        assert!(!f.installer.system("/var/backups/stealth").exists());
    }
}

#[test]
fn stealth_rejects_missing_shell_and_incompatible_backends_before_backup() {
    for failure in ["missing", "shell", "version"] {
        let mut f = Fixture::new();
        let payload = f.prepare_stealth();
        let binary = payload.join("stealth");
        match failure {
            "missing" => fs::remove_file(&binary).unwrap(),
            "shell" => put(&binary, "#!/bin/sh\necho stealth-transparent-v2\n"),
            _ => f.override_call("stealth version", &[(0, "incorrect\n")]),
        }
        let result = f
            .installer
            .install_stealth(&payload)
            .unwrap_err()
            .to_string();
        assert!(result.contains(match failure {
            "missing" => "Missing prebuilt",
            "shell" => "native ELF",
            _ => "unsupported version",
        }));
        f.assert_legacy_restored();
        assert!(!f.installer.system("/var/backups/stealth").exists());
    }
}

#[test]
fn stealth_rolls_back_after_live_visudo_or_final_tor_check_fails() {
    for failure in ["visudo", "tor"] {
        let mut f = Fixture::new();
        let payload = f.prepare_stealth();
        if failure == "visudo" {
            f.override_call("visudo -c", &[(1, "")]);
        } else {
            f.override_call(
                &format!(
                    "tor --verify-config -f {}",
                    f.installer.system("/etc/tor/torrc").display()
                ),
                &[(0, ""), (1, "")],
            );
        }
        let result = f
            .installer
            .install_stealth(&payload)
            .unwrap_err()
            .to_string();
        assert!(result.contains("previous files restored"));
        f.assert_legacy_restored();
        assert!(f.installer.system("/var/backups/stealth").is_dir());
        for created in ["/etc/systemd/system/tor.service.d", "/etc/sudoers.d"] {
            assert!(!f.installer.system(created).exists(), "{created}");
        }
        assert!(f.installer.system("/etc/tor/torrc.d").is_dir());
        if failure == "tor" {
            let log = f.log();
            let disable = log
                .iter()
                .position(|c| c == "systemctl disable privacy-shield.service")
                .unwrap();
            let enable = log
                .iter()
                .position(|c| c == "systemctl enable privacy-shield.service")
                .unwrap();
            assert!(disable < enable);
        }
    }
}

#[test]
fn stealth_rollback_keeps_a_dangling_link_where_a_folder_belongs() {
    let mut f = Fixture::new();
    let payload = f.prepare_stealth();
    let sudoers = f.installer.system("/etc/sudoers.d");
    std::os::unix::fs::symlink("missing", &sudoers).unwrap();
    let result = f
        .installer
        .install_stealth(&payload)
        .unwrap_err()
        .to_string();
    assert!(result.contains("previous files restored"), "{result}");
    f.assert_legacy_restored();
    assert_eq!(fs::read_link(&sudoers).unwrap(), Path::new("missing"));
    assert!(
        !f.installer
            .system("/etc/systemd/system/tor.service.d")
            .exists()
    );
}

#[test]
fn stealth_migrates_existing_files_and_reinstalls_without_duplicate_tor_includes() {
    let mut f = Fixture::new();
    let payload = f.prepare_stealth();
    let tor_dropins = f.installer.system("/etc/systemd/system/tor.service.d");
    fs::create_dir_all(&tor_dropins).unwrap();
    fs::set_permissions(&tor_dropins, fs::Permissions::from_mode(0o750)).unwrap();
    for _ in 0..2 {
        f.installer.install_stealth(&payload).unwrap();
        for (path, mode) in [
            ("/usr/local/bin/stealth", 0o755),
            ("/etc/systemd/system/stealth.service", 0o644),
            ("/etc/stealth.nft", 0o644),
            ("/etc/tor/torrc.d/stealth.conf", 0o644),
            ("/etc/systemd/system/tor.service.d/stealth.conf", 0o644),
            ("/etc/sudoers.d/stealth", 0o440),
            ("/var/log/stealth.log", 0o600),
        ] {
            assert_eq!(
                fs::metadata(f.installer.system(path))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                mode
            );
        }
        assert_eq!(
            fs::read(f.installer.system("/usr/local/bin/stealth")).unwrap(),
            fs::read(payload.join("stealth")).unwrap()
        );
        assert_eq!(
            fs::read_to_string(f.installer.system("/var/log/stealth.log")).unwrap(),
            "old log"
        );
        let torrc = fs::read_to_string(f.installer.system("/etc/tor/torrc")).unwrap();
        assert_eq!(
            torrc
                .lines()
                .filter(|line| line.starts_with("%include "))
                .collect::<Vec<_>>(),
            ["%include /etc/tor/torrc.d/stealth.conf"]
        );
        assert!(
            !f.installer
                .system("/usr/local/bin/privacy-shield.sh")
                .exists()
        );
    }
    let verify = format!(
        "systemd-analyze verify {} tor.service",
        f.installer
            .system("/etc/systemd/system/stealth.service")
            .display()
    );
    assert!(f.log().contains(&verify));
    let backups = |f: &Fixture| {
        fs::read_dir(f.installer.system("/var/backups/stealth"))
            .unwrap()
            .count()
    };
    let tor_checks = |f: &Fixture| {
        f.log()
            .iter()
            .filter(|call| *call == "systemctl is-active --quiet tor.service")
            .count()
    };
    assert_eq!((backups(&f), tor_checks(&f)), (1, 1));
    assert_eq!(
        fs::metadata(&tor_dropins).unwrap().permissions().mode() & 0o777,
        0o750
    );
    assert!(
        f.messages()
            .iter()
            .any(|line| line.contains("already up to date"))
    );
    put(&payload.join("stealth.nft"), "# changed rules\n");
    f.installer.install_stealth(&payload).unwrap();
    assert_eq!((backups(&f), tor_checks(&f)), (2, 2));
    assert_eq!(
        fs::read_to_string(f.installer.system("/etc/stealth.nft")).unwrap(),
        "# changed rules\n"
    );
    assert!(
        !f.log()
            .iter()
            .any(|call| call.contains("start stealth.service")
                || call.contains("enable stealth.service"))
    );
}

#[test]
fn validation_checks_required_services_and_live_oom_settings() {
    const CRITICAL: &[&str] = &[
        ".config/niri/config.kdl",
        ".config/niri/opacity.kdl",
        ".config/niri/outputs.kdl",
        ".config/waybar/config.jsonc",
        ".config/waybar/style.css",
        ".config/scripts/hype-notch",
        ".config/scripts/hype-control",
        ".config/scripts/hype-status",
        ".config/scripts/libhype_blueman_keys.so",
        ".config/alacritty/alacritty.toml",
        ".config/nvim/init.lua",
        ".config/nvim/lua/config/lazy.lua",
        ".config/mako/config",
        ".config/fastfetch/config.jsonc",
        ".config/hypr/hyprlock.conf",
        ".config/hypr/hypridle.conf",
        ".config/gtk-3.0/settings.ini",
        ".config/gtk-4.0/settings.ini",
        ".config/fontconfig/conf.d/60-hype-niri-fonts.conf",
        ".config/systemd/user/hype-auto-power-profile.service",
        ".config/systemd/user/hype-sleep-watch.service",
        ".config/systemd/user/hype-clipboard-watch.service",
        ".config/wireplumber/wireplumber.conf.d/60-hype-niri-audio.conf",
        ".zshrc",
        ".p10k.zsh",
    ];
    let mut f = Fixture::new();
    f.prepare_oom();
    for (source, destination) in OOM_FILES {
        fs::create_dir_all(f.installer.system(destination).parent().unwrap()).unwrap();
        fs::copy(
            f.installer.source.join(source),
            f.installer.system(destination),
        )
        .unwrap();
    }
    for path in CRITICAL.iter().map(|path| f.installer.user(path)).chain([f
        .installer
        .system("/usr/lib/polkit-gnome/polkit-gnome-authentication-agent-1")])
    {
        put(&path, "");
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    f.installer.validate().unwrap();
    // A core installation validates without any bundled applications or retired helpers.
    f.installer.optional_groups = Some(Vec::new());
    f.calls.borrow_mut().unavailable = [
        "nvim",
        "obs",
        "tree-sitter",
        "blueman-applet",
        "wofi",
        "wl-paste",
        "cliphist",
        "playerctl",
        "magick",
        "notify-send",
        "powerprofilesctl",
        "pavucontrol",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    for optional in [".config/nvim", ".config/fastfetch"] {
        fs::remove_dir_all(f.installer.user(optional)).unwrap();
    }
    f.installer.validate().unwrap();
    assert!(!f.log().contains(&APP_POLICY_QUERY.into()));
    f.override_call(
        "systemctl list-unit-files NetworkManager.service --no-legend",
        &[(0, "")],
    );
    assert!(f.installer.validate().is_err());
    f.override_call("systemctl --user show-environment", &[(0, ""); 6]);
    f.override_call(
        APP_POLICY_QUERY,
        &[(0, &OOM_POLICY.replace("10s", "30s")), (0, OOM_POLICY)],
    );
    assert!(f.installer.validate().is_err());
    f.installer.validate().unwrap();
    put(&f.installer.system(OLD_OOM_DEST), "");
    assert!(f.installer.validate().is_err());
}

#[test]
fn validation_warns_about_unapplied_tuning_and_processes_leaked_into_niri() {
    let mut f = Fixture::new();
    put(
        &f.installer.source.join(MEMORY_FILES[0].0),
        "# comment = ignored\nvm.swappiness = 180\nvm.page-cluster = 0\n",
    );
    put(
        &f.installer.source.join(MEMORY_FILES[1].0),
        "w- /sys/kernel/mm/transparent_hugepage/enabled - - - - madvise\nw- /sys/devices/system/cpu/intel_pstate/hwp_dynamic_boost - - - - 1\n",
    );
    for (source, destination) in &MEMORY_FILES[2..] {
        put(&f.installer.source.join(source), "");
        put(&f.installer.system(destination), "");
    }
    for (source, destination) in &MEMORY_FILES[..2] {
        put(
            &f.installer.system(destination),
            fs::read(f.installer.source.join(source)).unwrap(),
        );
    }
    put(&f.installer.system("/proc/sys/vm/swappiness"), "60\n");
    put(&f.installer.system("/proc/sys/vm/page-cluster"), "0\n");
    put(
        &f.installer
            .system("/sys/kernel/mm/transparent_hugepage/enabled"),
        "always [madvise] never\n",
    );
    let uid = hype_install::effective_uid();
    put(
        &f.installer.system(&format!(
            "/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/session.slice/niri.service/cgroup.procs"
        )),
        "1\n2\n3\n4\n5\n6\n",
    );
    f.override_call(
        "systemctl --user show -p DefaultOOMPolicy",
        &[
            (0, "DefaultOOMPolicy=stop\n"),
            (0, "DefaultOOMPolicy=continue\n"),
        ],
    );
    let _ = f.installer.validate();
    let warnings = f.messages();
    let warned = |text: &str| warnings.iter().any(|line| line.contains(text));
    assert!(warned("/proc/sys/vm/swappiness is 60, not 180"));
    assert!(!warned("page-cluster"));
    assert!(!warned("transparent_hugepage"));
    assert!(!warned("hwp_dynamic_boost"));
    assert!(warned("niri.service holds 6 processes"));
    assert!(warned("DefaultOOMPolicy=continue"));
    f.calls.borrow_mut().messages.clear();
    let _ = f.installer.validate();
    assert!(
        !f.messages()
            .iter()
            .any(|line| line.contains("DefaultOOMPolicy"))
    );
}

#[test]
fn warp_asks_without_a_default_and_enter_keeps_a_registered_setup() {
    let mut f = Fixture::new();
    f.calls.borrow_mut().interrupt = Some("Cloudflare WARP");
    assert!(f.installer.setup_cloudflare().is_err());
    assert!(f.log().is_empty());

    let mut f = Fixture::new();
    f.installer.setup_cloudflare().unwrap();
    assert!(!f.log().iter().any(|call| call.contains("registration new")
        || call.contains(" mode ")
        || call.ends_with(" connect")));
    assert!(
        f.messages()
            .iter()
            .any(|line| line.contains("mode and connection preserved"))
    );
}

#[test]
fn warp_waits_before_registration_and_respects_skip_connection() {
    let mut f = Fixture::new();
    f.calls.borrow_mut().answer = "3".into();
    f.override_call(
        "warp-cli --accept-tos status",
        &[(1, "not ready"), (0, "ready")],
    );
    f.override_call("warp-cli --accept-tos registration show", &[(1, "")]);
    f.installer.setup_cloudflare().unwrap();
    assert_eq!(
        f.log(),
        [
            "sudo systemctl daemon-reload",
            "sudo systemctl try-restart warp-svc",
            "sudo systemctl enable --now warp-svc",
            "warp-cli --accept-tos status",
            "warp-cli --accept-tos status",
            "warp-cli --accept-tos registration show",
            "warp-cli --accept-tos registration new",
        ]
    );
    let filter = fs::read_to_string(
        f.installer
            .system("/etc/systemd/system/warp-svc.service.d/60-hype-niri.conf"),
    )
    .unwrap();
    assert!(filter.contains("LogFilterPatterns=~DEBUG\n"));
    f.calls.borrow_mut().log.clear();
    f.installer.setup_cloudflare().unwrap();
    assert!(!f.log().iter().any(|call| call.contains("try-restart")));
}

#[test]
fn warp_log_filter_retries_the_restart_after_a_failure() {
    let mut f = Fixture::new();
    f.calls.borrow_mut().answer = "3".into();
    f.override_call("sudo systemctl try-restart warp-svc", &[(1, "")]);
    f.installer.setup_cloudflare().unwrap();
    assert!(
        !f.installer
            .system("/etc/systemd/system/warp-svc.service.d/60-hype-niri.conf")
            .exists()
    );
    assert!(
        f.messages()
            .iter()
            .any(|line| line.contains("could not filter warp-svc debug logs"))
    );
    f.calls.borrow_mut().log.clear();
    f.installer.setup_cloudflare().unwrap();
    assert!(
        f.log()
            .contains(&"sudo systemctl try-restart warp-svc".into())
    );
}

#[test]
fn stealth_bad_preview_keeps_existing_installation_before_any_backup() {
    let mut f = Fixture::new();
    let payload = f.prepare_stealth();
    f.calls.borrow_mut().overrides.insert(
        "tor preview".into(),
        VecDeque::from([(1, "syntax error".into())]),
    );
    assert!(f.installer.install_stealth(&payload).is_err());
    assert!(f.log().iter().any(
        |call| call.starts_with("tor --verify-config -f ") && call.ends_with("/torrc.preview")
    ));
    f.assert_legacy_restored();
    assert!(!f.installer.system("/var/backups/stealth").exists());
}

#[test]
fn stealth_publishes_only_rust_payload_after_elevated_install_succeeds() {
    let mut f = Fixture::new();
    let payload = f.prepare_stealth();
    put(
        &f.installer.source.join("config/zsh/stealth.zsh"),
        "alias stealth-start='hype-control stealth start'\n",
    );
    let binary = f
        .installer
        .user(".cache/hype-niri/cargo-target/x86_64-unknown-linux-gnu/release/stealth");
    put(&binary, fs::read(payload.join("stealth")).unwrap());
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    let destination = f.installer.user(".local/share/stealth");
    let legacy = f.installer.user(".local/share/privacy-shield");
    put(&destination.join("old-user-file"), "old payload");
    put(&legacy.join("legacy-user-file"), "old aliases");
    f.override_call("elevated stealth install", &[(1, ""), (0, "")]);
    let failure = f.installer.setup_stealth().unwrap_err().to_string();
    assert!(failure.contains("previous user commands were retained"));
    assert_eq!(
        fs::read_to_string(destination.join("old-user-file")).unwrap(),
        "old payload"
    );
    assert!(legacy.is_dir());

    f.installer.setup_stealth().unwrap();
    let names = fs::read_dir(destination)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(names, ["stealth.zsh"]);
    assert!(!legacy.exists());
    assert!(!f.log().iter().any(|call| call.contains("pacman")));
}

#[test]
fn stealth_is_left_alone_while_tor_runs() {
    let mut f = Fixture::new();
    f.override_call("systemctl is-active --quiet tor.service", &[(0, "")]);
    f.installer.setup_stealth().unwrap();
    assert!(
        !f.log()
            .iter()
            .any(|call| call.starts_with("cargo") || call.starts_with("sudo"))
    );
    assert!(f.calls.borrow().prompts.is_empty());
    assert!(
        f.messages()
            .iter()
            .any(|line| line.contains("not updated because tor.service is running"))
    );
}

#[test]
fn stealth_without_its_packages_is_skipped_before_building() {
    let mut f = Fixture::new();
    f.calls.borrow_mut().unavailable.push("tor".into());
    f.installer.setup_stealth().unwrap();
    assert!(f.log().is_empty());
    assert!(f.calls.borrow().prompts.is_empty());
    assert!(
        f.messages()
            .iter()
            .any(|line| line.contains("install the stealth package group"))
    );
}

#[test]
fn core_selection_never_configures_installed_optional_services() {
    let mut f = Fixture::new();
    f.prepare_system();
    f.installer.optional_groups = Some(Vec::new());
    f.installer.setup_system().unwrap();
    f.installer.setup_cloudflare().unwrap();
    f.installer.setup_stealth().unwrap();
    f.installer.setup_firewall().unwrap();
    let calls = &f.calls.borrow().log;
    assert!(
        !calls.iter().any(|call| call.contains("bluetooth")
            || call.contains("docker")
            || call.contains("warp")
            || call.contains("tor")
            || call.contains("ufw")
            || call.contains("ly@")),
        "{calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|call| call.contains("NetworkManager.service"))
    );
}

#[test]
fn trim_allows_discards_where_the_boot_configuration_names_the_encrypted_disk() {
    let mkinitcpio = Some("sudo mkinitcpio -P");
    for (path, before, after, rebuild) in [
        (
            "/etc/kernel/cmdline",
            "cryptdevice=UUID=abc:root root=/dev/mapper/root rw\n",
            "cryptdevice=UUID=abc:root:allow-discards root=/dev/mapper/root rw\n",
            mkinitcpio,
        ),
        (
            "/etc/kernel/cmdline",
            "quiet cryptdevice=/dev/nvme1n1p2:root:no-read-workqueue rw",
            "quiet cryptdevice=/dev/nvme1n1p2:root:no-read-workqueue,allow-discards rw",
            mkinitcpio,
        ),
        (
            "/etc/kernel/cmdline",
            "cryptdevice=UUID=abc:root\troot=/dev/mapper/root rw\n",
            "cryptdevice=UUID=abc:root:allow-discards root=/dev/mapper/root rw\n",
            mkinitcpio,
        ),
        (
            "/etc/kernel/cmdline",
            "# old: cryptdevice=UUID=x:root\ncryptdevice=UUID=abc:root rw\n",
            "# old: cryptdevice=UUID=x:root\ncryptdevice=UUID=abc:root:allow-discards rw\n",
            mkinitcpio,
        ),
        (
            "/etc/kernel/cmdline",
            "rd.luks.name=abc=root rd.luks.uuid=def rd.luks.options=abc=timeout=0\n",
            "rd.luks.name=abc=root rd.luks.uuid=def rd.luks.options=abc=timeout=0,discard rd.luks.options=discard\n",
            mkinitcpio,
        ),
        (
            "/etc/kernel/cmdline",
            "rd.luks.name=abc=root rd.luks.options=timeout=0\n",
            "rd.luks.name=abc=root rd.luks.options=timeout=0,discard\n",
            mkinitcpio,
        ),
        (
            "/etc/cmdline.d/root.conf",
            "cryptdevice=UUID=abc:root rw\n",
            "cryptdevice=UUID=abc:root:allow-discards rw\n",
            mkinitcpio,
        ),
        (
            "/etc/default/grub",
            "GRUB_CMDLINE_LINUX_DEFAULT=\"loglevel=3 quiet\"\nGRUB_CMDLINE_LINUX=\"cryptdevice=UUID=abc:root root=/dev/mapper/root\"\n",
            "GRUB_CMDLINE_LINUX_DEFAULT=\"loglevel=3 quiet\"\nGRUB_CMDLINE_LINUX=\"cryptdevice=UUID=abc:root:allow-discards root=/dev/mapper/root\"\n",
            Some("sudo grub-mkconfig -o /boot/grub/grub.cfg"),
        ),
        (
            "/etc/default/grub",
            "GRUB_CMDLINE_LINUX_DEFAULT='quiet cryptdevice=UUID=abc:root'\n",
            "GRUB_CMDLINE_LINUX_DEFAULT='quiet cryptdevice=UUID=abc:root:allow-discards'\n",
            Some("sudo grub-mkconfig -o /boot/grub/grub.cfg"),
        ),
        (
            "/etc/default/grub",
            "GRUB_CMDLINE_LINUX=cryptdevice=UUID=abc:root\n",
            "GRUB_CMDLINE_LINUX=cryptdevice=UUID=abc:root:allow-discards\n",
            Some("sudo grub-mkconfig -o /boot/grub/grub.cfg"),
        ),
        (
            "/boot/loader/entries/arch.conf",
            "title Arch Linux\nlinux /vmlinuz-linux\noptions  cryptdevice=UUID=abc:root root=/dev/mapper/root\n",
            "title Arch Linux\nlinux /vmlinuz-linux\noptions  cryptdevice=UUID=abc:root:allow-discards root=/dev/mapper/root\n",
            None,
        ),
        (
            "/etc/crypttab.initramfs",
            "# <name> <device> <password> <options>\nroot UUID=abc none luks\nswap UUID=def\n",
            "# <name> <device> <password> <options>\nroot UUID=abc none luks,discard\nswap UUID=def none discard\n",
            mkinitcpio,
        ),
    ] {
        let f = Fixture::new();
        crypt_disk(&f, "CRYPT-LUKS2-abc-root", "0");
        put(&f.installer.system(path), before);
        put(&f.installer.system("/boot/grub/grub.cfg"), "");
        f.installer.setup_trim().unwrap();
        assert_eq!(
            fs::read_to_string(f.installer.system(path)).unwrap(),
            after,
            "{path}"
        );
        assert_eq!(backups(&f, path), [before]);
        let log = f.log();
        assert!(log.contains(&"sudo systemctl enable fstrim.timer".into()));
        assert!(!log.iter().any(|call| call.contains("--now fstrim")));
        let rebuilds: Vec<_> = log
            .iter()
            .filter(|call| call.contains("mkinitcpio") || call.contains("grub-mkconfig"))
            .collect();
        assert_eq!(rebuilds, rebuild.iter().collect::<Vec<_>>(), "{path}");
        let prompts = f.calls.borrow().prompts.clone();
        assert!(prompts[0].contains("which blocks are free, not their contents"));
        assert!(f.messages().iter().any(|line| line.contains("next reboot")));

        f.calls.borrow_mut().log.clear();
        f.installer.setup_trim().unwrap();
        assert_eq!(fs::read_to_string(f.installer.system(path)).unwrap(), after);
        assert_eq!(backups(&f, path).len(), 1);
        assert_eq!(f.calls.borrow().prompts.len(), 1);
        assert!(
            !f.log()
                .iter()
                .any(|call| call.contains("mkinitcpio") || call.contains("grub-mkconfig"))
        );
    }
}

#[test]
fn trim_leaves_grub_alone_when_the_kernel_cmdline_carries_the_encryption_options() {
    for cmdline in ["/etc/kernel/cmdline", "/etc/cmdline.d/root.conf"] {
        let f = Fixture::new();
        crypt_disk(&f, "CRYPT-LUKS2-abc-root", "0");
        put(
            &f.installer.system(
                "/sys/firmware/efi/efivars/LoaderInfo-4a67b082-0a4c-41cf-b6c7-440b29bb8c4f",
            ),
            "",
        );
        let grub = "GRUB_CMDLINE_LINUX=\"cryptdevice=UUID=abc:root\"\n";
        put(&f.installer.system("/etc/default/grub"), grub);
        put(&f.installer.system("/boot/grub/grub.cfg"), "");
        put(
            &f.installer.system("/boot/loader/entries/arch.conf"),
            "options cryptdevice=UUID=abc:root\n",
        );
        put(
            &f.installer.system(cmdline),
            "cryptdevice=UUID=abc:root root=/dev/mapper/root\n",
        );
        f.installer.setup_trim().unwrap();
        assert_eq!(
            fs::read_to_string(f.installer.system("/etc/default/grub")).unwrap(),
            grub
        );
        assert!(backups(&f, "/etc/default/grub").is_empty());
        assert_eq!(
            fs::read_to_string(f.installer.system("/boot/loader/entries/arch.conf")).unwrap(),
            "options cryptdevice=UUID=abc:root:allow-discards\n"
        );
        assert!(!f.log().iter().any(|call| call.contains("grub-mkconfig")));
        assert!(f.log().contains(&"sudo mkinitcpio -P".into()));
    }
}

#[test]
fn trim_edits_grub_too_when_grub_boots_beside_a_stale_kernel_cmdline() {
    let f = Fixture::new();
    crypt_disk(&f, "CRYPT-LUKS2-abc-root", "0");
    put(
        &f.installer.system("/etc/kernel/cmdline"),
        "cryptdevice=UUID=abc:root\n",
    );
    put(
        &f.installer.system("/etc/default/grub"),
        "GRUB_CMDLINE_LINUX=\"cryptdevice=UUID=abc:root\"\n",
    );
    put(&f.installer.system("/boot/grub/grub.cfg"), "");
    f.installer.setup_trim().unwrap();
    assert_eq!(
        fs::read_to_string(f.installer.system("/etc/default/grub")).unwrap(),
        "GRUB_CMDLINE_LINUX=\"cryptdevice=UUID=abc:root:allow-discards\"\n"
    );
    let log = f.log();
    assert!(log.contains(&"sudo mkinitcpio -P".into()));
    assert!(log.contains(&"sudo grub-mkconfig -o /boot/grub/grub.cfg".into()));
}

#[test]
fn trim_ignores_stale_grub_defaults_without_a_grub_config() {
    let f = Fixture::new();
    crypt_disk(&f, "CRYPT-LUKS2-abc-root", "0");
    put(
        &f.installer.system("/etc/kernel/cmdline"),
        "cryptdevice=UUID=abc:root\n",
    );
    let grub = "GRUB_CMDLINE_LINUX=\"cryptdevice=UUID=abc:root\"\n";
    put(&f.installer.system("/etc/default/grub"), grub);
    f.installer.setup_trim().unwrap();
    assert_eq!(
        fs::read_to_string(f.installer.system("/etc/kernel/cmdline")).unwrap(),
        "cryptdevice=UUID=abc:root:allow-discards\n"
    );
    assert_eq!(
        fs::read_to_string(f.installer.system("/etc/default/grub")).unwrap(),
        grub
    );
    assert!(f.log().contains(&"sudo mkinitcpio -P".into()));
    assert!(!f.log().iter().any(|call| call.contains("grub-mkconfig")));
    assert!(
        !f.messages()
            .iter()
            .any(|line| line.contains("TRIM setup is incomplete"))
    );
}

#[test]
fn trim_failure_restores_only_files_it_backed_up_and_keeps_the_cause() {
    let f = Fixture::new();
    crypt_disk(&f, "CRYPT-LUKS2-abc-root", "0");
    let cmdline = "cryptdevice=UUID=abc:root\n";
    put(&f.installer.system("/etc/kernel/cmdline"), cmdline);
    put(
        &f.installer.system("/etc/crypttab.initramfs"),
        "root UUID=abc none luks\n",
    );
    let etc = f.installer.system("/etc");
    fs::set_permissions(&etc, fs::Permissions::from_mode(0o555)).unwrap();
    f.installer.setup_trim().unwrap();
    fs::set_permissions(&etc, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        fs::read_to_string(f.installer.system("/etc/kernel/cmdline")).unwrap(),
        cmdline
    );
    assert!(f.messages().iter().any(|line| {
        line.contains("TRIM setup is incomplete")
            && line.contains("Permission denied")
            && line.contains("restored the previous boot configuration")
    }));
    assert!(!f.log().iter().any(|call| call.contains("mkinitcpio")));
}

#[test]
fn trim_failure_names_each_backup_it_could_not_restore() {
    let f = Fixture::new();
    crypt_disk(&f, "CRYPT-LUKS2-abc-root", "0");
    let cmdline = f.installer.system("/etc/kernel/cmdline");
    put(&cmdline, "cryptdevice=UUID=abc:root\n");
    let crypttab = "root UUID=abc none luks\n";
    put(&f.installer.system("/etc/crypttab.initramfs"), crypttab);
    f.override_call("sudo mkinitcpio -P", &[(1, "")]);
    let blocked = cmdline.clone();
    f.on_call("sudo mkinitcpio -P", move || {
        fs::remove_file(&blocked).unwrap();
        put(&blocked.join("busy"), "");
    });
    f.installer.setup_trim().unwrap();
    assert_eq!(
        fs::read_to_string(f.installer.system("/etc/crypttab.initramfs")).unwrap(),
        crypttab
    );
    let messages = f.messages();
    let report = messages
        .iter()
        .find(|line| line.contains("TRIM setup is incomplete"))
        .unwrap();
    assert!(report.contains("sudo mkinitcpio -P. Could not restore every file"));
    assert!(report.contains(
        "copy these backups back by hand, then run sudo mkinitcpio -P: /etc/kernel/cmdline.hype-niri-"
    ));
    assert!(!report.contains("crypttab"), "{report}");
    assert_eq!(backups(&f, "/etc/kernel/cmdline").len(), 1);
}

#[test]
fn trim_failure_after_the_initramfs_rebuild_rebuilds_it_again() {
    for (rebuilds, expected) in [
        (
            &[(0, ""), (0, "")][..],
            "restored the previous boot configuration",
        ),
        (
            &[(0, ""), (1, "")][..],
            "initramfs images allow TRIM until sudo mkinitcpio -P succeeds",
        ),
    ] {
        let f = Fixture::new();
        crypt_disk(&f, "CRYPT-LUKS2-abc-root", "0");
        let cmdline = "cryptdevice=UUID=abc:root\n";
        put(&f.installer.system("/etc/kernel/cmdline"), cmdline);
        let grub = "GRUB_CMDLINE_LINUX=\"cryptdevice=UUID=abc:root\"\n";
        put(&f.installer.system("/etc/default/grub"), grub);
        put(&f.installer.system("/boot/grub/grub.cfg"), "");
        f.override_call("sudo mkinitcpio -P", rebuilds);
        f.override_call("sudo grub-mkconfig -o /boot/grub/grub.cfg", &[(1, "")]);
        f.installer.setup_trim().unwrap();
        for (path, before) in [
            ("/etc/kernel/cmdline", cmdline),
            ("/etc/default/grub", grub),
        ] {
            assert_eq!(
                fs::read_to_string(f.installer.system(path)).unwrap(),
                before
            );
        }
        let log = f.log();
        let rebuilt: Vec<_> = log
            .iter()
            .filter(|call| call.contains("mkinitcpio") || call.contains("grub-mkconfig"))
            .collect();
        assert_eq!(
            rebuilt,
            [
                "sudo mkinitcpio -P",
                "sudo grub-mkconfig -o /boot/grub/grub.cfg",
                "sudo mkinitcpio -P"
            ]
        );
        assert!(f.messages().iter().any(|line| {
            line.contains("TRIM setup is incomplete: sudo grub-mkconfig") && line.contains(expected)
        }));
    }
}

#[test]
fn trim_ignores_commented_kernel_cmdline_lines() {
    let f = Fixture::new();
    crypt_disk(&f, "CRYPT-LUKS2-abc-root", "0");
    let cmdline = "# cryptdevice=UUID=x:root\n";
    put(&f.installer.system("/etc/kernel/cmdline"), cmdline);
    put(
        &f.installer.system("/etc/default/grub"),
        "GRUB_CMDLINE_LINUX=\"cryptdevice=UUID=abc:root\"\n",
    );
    put(&f.installer.system("/boot/grub/grub.cfg"), "");
    f.installer.setup_trim().unwrap();
    assert_eq!(
        fs::read_to_string(f.installer.system("/etc/kernel/cmdline")).unwrap(),
        cmdline
    );
    assert_eq!(
        fs::read_to_string(f.installer.system("/etc/default/grub")).unwrap(),
        "GRUB_CMDLINE_LINUX=\"cryptdevice=UUID=abc:root:allow-discards\"\n"
    );
    assert!(
        f.log()
            .contains(&"sudo grub-mkconfig -o /boot/grub/grub.cfg".into())
    );
}

#[test]
fn trim_names_only_the_disks_the_boot_configuration_covers() {
    let f = Fixture::new();
    mapping(
        &f,
        "dm-0",
        "root",
        "CRYPT-LUKS2-abc-root",
        "0",
        "nvme1n1/nvme1n1p2",
    );
    mapping(
        &f,
        "dm-1",
        "home",
        "CRYPT-LUKS2-ghi-home",
        "0",
        "nvme1n1/nvme1n1p3",
    );
    put(
        &f.installer
            .system("/sys/block/dm-3/queue/discard_max_bytes"),
        "2199023255040\n",
    );
    mapping(
        &f,
        "dm-2",
        "luks-def",
        "CRYPT-LUKS2-def-luks-def",
        "0",
        "dm-3",
    );
    put(
        &f.installer.system("/etc/kernel/cmdline"),
        "rd.luks.name=abc=root rd.luks.uuid=def\n",
    );
    f.installer.setup_trim().unwrap();
    assert_eq!(
        fs::read_to_string(f.installer.system("/etc/kernel/cmdline")).unwrap(),
        "rd.luks.name=abc=root rd.luks.uuid=def rd.luks.options=discard\n"
    );
    let prompts = f.calls.borrow().prompts.clone();
    assert!(prompts[0].starts_with("Allow TRIM on encrypted disk luks-def, root?"));
    let messages = f.messages();
    assert!(messages.iter().any(|line| {
        line.contains("disk home blocks TRIM")
            && line.contains("refresh home")
            && !line.contains("refresh root")
    }));
    assert!(
        messages.contains(
            &"TRIM is allowed for luks-def, root; it applies after the next reboot".into()
        )
    );
}

#[test]
fn trim_treats_the_discard_alias_as_allowed() {
    let f = Fixture::new();
    crypt_disk(&f, "CRYPT-LUKS2-abc-root", "0");
    let cmdline = "cryptdevice=UUID=abc:root:discard\n";
    put(&f.installer.system("/etc/kernel/cmdline"), cmdline);
    f.installer.setup_trim().unwrap();
    assert_eq!(
        fs::read_to_string(f.installer.system("/etc/kernel/cmdline")).unwrap(),
        cmdline
    );
    assert!(f.calls.borrow().prompts.is_empty());
    assert!(
        f.messages()
            .iter()
            .any(|line| line.starts_with("TRIM is already allowed for root"))
    );
}

#[test]
fn trim_fails_closed_when_a_boot_file_is_unreadable() {
    for locked in [false, true] {
        let f = Fixture::new();
        crypt_disk(&f, "CRYPT-LUKS2-abc-root", "0");
        let cmdline = f.installer.system("/etc/kernel/cmdline");
        let contents: &[u8] = if locked {
            b"cryptdevice=UUID=abc:root\n"
        } else {
            b"cryptdevice=UUID=abc:root\xff\n"
        };
        put(&cmdline, contents);
        if locked {
            fs::set_permissions(&cmdline, fs::Permissions::from_mode(0o000)).unwrap();
            if fs::read(&cmdline).is_ok() {
                continue;
            }
        }
        let grub = "GRUB_CMDLINE_LINUX=\"cryptdevice=UUID=abc:root\"\n";
        put(&f.installer.system("/etc/default/grub"), grub);
        put(&f.installer.system("/boot/grub/grub.cfg"), "");
        f.installer.setup_trim().unwrap();
        assert_eq!(
            fs::read_to_string(f.installer.system("/etc/default/grub")).unwrap(),
            grub
        );
        assert!(f.calls.borrow().prompts.is_empty());
        assert!(
            !f.log()
                .iter()
                .any(|call| call.contains("grub-mkconfig") || call.contains("mkinitcpio"))
        );
        assert!(f.messages().iter().any(|line| {
            line.starts_with("Warning: TRIM setup skipped: cannot read /etc/kernel/cmdline")
        }));
    }
}

#[test]
fn trim_without_a_rebuild_target_leaves_the_boot_configuration_unchanged() {
    for (path, before, missing) in [
        (
            "/etc/kernel/cmdline",
            "cryptdevice=UUID=abc:root\n",
            "mkinitcpio",
        ),
        (
            "/etc/default/grub",
            "GRUB_CMDLINE_LINUX=\"cryptdevice=UUID=abc:root\"\n",
            "grub-mkconfig",
        ),
        (
            "/etc/default/grub",
            "GRUB_CMDLINE_LINUX=\"cryptdevice=UUID=abc:root\"\n",
            "/boot/grub/grub.cfg",
        ),
    ] {
        let f = Fixture::new();
        crypt_disk(&f, "CRYPT-LUKS2-abc-root", "0");
        put(&f.installer.system(path), before);
        if missing.starts_with('/') {
            put(&f.installer.system("/boot/grub/.keep"), "");
        } else {
            put(&f.installer.system("/boot/grub/grub.cfg"), "");
            f.calls.borrow_mut().unavailable.push(missing.into());
        }
        f.installer.setup_trim().unwrap();
        assert_eq!(
            fs::read_to_string(f.installer.system(path)).unwrap(),
            before,
            "{missing}"
        );
        assert!(backups(&f, path).is_empty());
        assert!(
            !f.log()
                .iter()
                .any(|call| call.contains("grub-mkconfig") || call.contains("mkinitcpio"))
        );
        assert!(f.messages().iter().any(|line| {
            line.starts_with("Warning: TRIM setup is incomplete")
                && line.contains(missing)
                && line.contains("unchanged")
        }));
    }
}

#[test]
fn trim_changes_nothing_when_no_encrypted_disk_blocks_discards() {
    let cmdline = "cryptdevice=UUID=abc:root root=/dev/mapper/root\n";
    for (uuid, discard, disk) in [
        ("", "", "2199023255040"),
        ("CRYPT-LUKS2-abc-root", "2199023255040", "2199023255040"),
        ("LVM-abc", "0", "2199023255040"),
        ("CRYPT-LUKS2-abc-root", "0", "0"),
        ("CRYPT-VERITY-abc-usr", "0", "2199023255040"),
        ("CRYPT-INTEGRITY-abc-data", "0", "2199023255040"),
        ("CRYPT-SUBDEV-abc-root_dif", "0", "2199023255040"),
    ] {
        let f = Fixture::new();
        if !uuid.is_empty() {
            crypt_disk(&f, uuid, discard);
            put(
                &f.installer
                    .system("/sys/block/nvme1n1/queue/discard_max_bytes"),
                disk,
            );
        }
        put(&f.installer.system("/etc/kernel/cmdline"), cmdline);
        f.installer.setup_trim().unwrap();
        assert_eq!(
            fs::read_to_string(f.installer.system("/etc/kernel/cmdline")).unwrap(),
            cmdline
        );
        assert!(f.calls.borrow().prompts.is_empty());
        assert_eq!(
            f.log(),
            [
                "systemctl list-unit-files fstrim.timer --no-legend",
                "systemctl list-unit-files fstrim.timer --no-legend",
                "sudo systemctl enable fstrim.timer",
            ]
        );
    }
}

#[test]
fn declined_trim_keeps_the_boot_configuration() {
    let f = Fixture::new();
    crypt_disk(&f, "CRYPT-LUKS2-abc-root", "0");
    let cmdline = "cryptdevice=UUID=abc:root root=/dev/mapper/root\n";
    put(&f.installer.system("/etc/kernel/cmdline"), cmdline);
    f.calls.borrow_mut().decline = true;
    f.installer.setup_trim().unwrap();
    assert_eq!(
        fs::read_to_string(f.installer.system("/etc/kernel/cmdline")).unwrap(),
        cmdline
    );
    assert!(backups(&f, "/etc/kernel/cmdline").is_empty());
    assert!(!f.log().iter().any(|call| call.contains("mkinitcpio")));
    assert!(f.messages().iter().any(|line| line == "TRIM setup skipped"));
}

#[test]
fn trim_without_a_known_boot_configuration_prints_the_cryptsetup_command() {
    let f = Fixture::new();
    crypt_disk(&f, "CRYPT-LUKS2-abc-root", "0");
    f.override_call(
        "systemctl list-unit-files fstrim.timer --no-legend",
        &[(0, "")],
    );
    f.installer.setup_trim().unwrap();
    assert!(f.log().iter().all(|call| !call.starts_with("sudo")));
    assert!(f.calls.borrow().prompts.is_empty());
    assert!(f.messages().iter().any(|line| {
        line.contains("sudo cryptsetup --allow-discards --persistent refresh root")
            && line.contains("passphrase")
    }));
}

#[test]
fn trim_rebuild_failure_warns_without_stopping_the_system_phase() {
    let mut f = Fixture::new();
    f.prepare_system();
    crypt_disk(&f, "CRYPT-LUKS2-abc-root", "0");
    put(
        &f.installer.system("/etc/kernel/cmdline"),
        "cryptdevice=UUID=abc:root\n",
    );
    f.override_call("sudo mkinitcpio -P", &[(1, "")]);
    f.installer.setup_system().unwrap();
    assert!(
        f.messages()
            .iter()
            .any(|line| { line.contains("TRIM setup is incomplete") && line.contains("restored") })
    );
    let log = f.log();
    assert!(log.contains(&"sudo systemctl enable --now NetworkManager.service".into()));
    assert_eq!(
        log.iter()
            .filter(|call| *call == "sudo mkinitcpio -P")
            .count(),
        2
    );
    assert_eq!(
        fs::read_to_string(f.installer.system("/etc/kernel/cmdline")).unwrap(),
        "cryptdevice=UUID=abc:root\n"
    );
    f.calls.borrow_mut().log.clear();
    f.installer.setup_trim().unwrap();
    assert!(f.log().contains(&"sudo mkinitcpio -P".into()));
    assert_eq!(
        fs::read_to_string(f.installer.system("/etc/kernel/cmdline")).unwrap(),
        "cryptdevice=UUID=abc:root:allow-discards\n"
    );
}

#[test]
fn validation_reports_trim_state_without_failing() {
    let mut f = Fixture::new();
    crypt_disk(&f, "CRYPT-LUKS2-abc-root", "0");
    f.override_call("systemctl is-enabled --quiet fstrim.timer", &[(1, "")]);
    let _ = f.installer.validate();
    let messages = f.messages();
    assert!(messages.contains(&"fstrim.timer disabled".into()));
    assert!(
        messages
            .iter()
            .any(|line| line.contains("root blocks TRIM"))
    );
}
