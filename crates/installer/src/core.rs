use crate::{
    Installer, NvidiaNotice, Result,
    config::{TRAY_ICONS, path_arg},
    effective_uid, error, terminal_color,
};
use std::os::unix::fs::DirBuilderExt;
use std::{
    fs,
    io::{self, IsTerminal},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

pub const CONFIRM_TIMEOUT: Duration = Duration::from_secs(5);
const MIRROR_MARKER: &str = "# Ranked by Hype Niri\n";

pub type Phase = fn(&mut Installer) -> Result<()>;
pub const PACKAGE_PHASES: &[(&str, Phase)] = &[
    ("Update Arch packages", Installer::update_system_packages),
    ("Update AUR packages", Installer::update_aur_packages),
];
pub const FLOW_PHASES: &[(&str, Phase)] = &[("Update Hype Flow", Installer::update_hype_flow)];
pub const PHASES: &[(&str, Phase)] = &[
    ("Check setup files", Installer::preflight),
    ("Choose extras", Installer::select_optional_groups),
    ("Find fast mirrors", Installer::refresh_mirrors),
    PACKAGE_PHASES[0],
    PACKAGE_PHASES[1],
    ("Install packages", Installer::install_packages),
    ("Set up NVIDIA driver", Installer::setup_nvidia),
    ("Back up your configs", Installer::backup_configs),
    ("Copy desktop configs", Installer::copy_configs),
    ("Set up user folders", Installer::setup_user_dirs),
    ("Set up LazyVim", Installer::setup_lazyvim),
    ("Set up Zsh", Installer::setup_shell),
    ("Apply GTK theme", Installer::setup_gtk),
    ("Set up shortcuts", Installer::setup_desktop_integrations),
    ("Enable system services", Installer::setup_system),
    ("Set lid close action", Installer::setup_logind),
    ("Set up firewall", Installer::setup_firewall),
    ("Set up Cloudflare WARP", Installer::setup_cloudflare),
    ("Set up Stealth routing", Installer::setup_stealth),
    ("Check the install", Installer::validate),
];

pub fn completion_hint(nvidia: Option<&NvidiaNotice>) -> String {
    let reboot = "Reboot when ready, then select niri-session.";
    match nvidia {
        None => reboot.to_owned(),
        Some(notice) if notice.reboot_unsafe => notice.message.clone(),
        Some(notice) => format!("{}\n{reboot}", notice.message),
    }
}

fn heading(title: &str, phase: Option<(usize, usize)>) {
    let (accent, reset) = if terminal_color(io::stdout().is_terminal()) {
        ("\x1b[1;36m", "\x1b[0m")
    } else {
        ("", "")
    };
    if let Some((current, total)) = phase {
        println!("\n{accent}[{current:>2}/{total}]{reset} {title}");
    } else {
        println!("\n{accent}{title}{reset}");
    }
}

pub struct InstallLock {
    _file: fs::File,
}
impl InstallLock {
    pub fn acquire(directory: &Path) -> Result<Self> {
        let meta = fs::symlink_metadata(directory)?;
        if !meta.is_dir() || meta.uid() != effective_uid() {
            return Err(error(
                "Installer runtime directory is not an owned real directory",
            ));
        }
        let path = directory.join("hype-niri-install.lock");
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.uid() != effective_uid() {
            return Err(error("Installer lock is not an owned regular file"));
        }
        Self::lock(
            file,
            &path,
            "Another Hype Niri installation is already running",
        )
    }

    pub(crate) fn lock_source(directory: &Path) -> Result<Self> {
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(directory)?;
        Self::lock(
            file,
            directory,
            "Another Hype Niri operation is using the downloaded checkout",
        )
    }

    fn lock(file: fs::File, path: &Path, busy: &str) -> Result<Self> {
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(fs::TryLockError::WouldBlock) => Err(error(busy)),
            Err(fs::TryLockError::Error(cause)) => {
                Err(error(format!("Could not lock {}: {cause}", path.display())))
            }
        }
    }
}
pub fn runtime_directory() -> Result<PathBuf> {
    let uid = effective_uid();
    let hint = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{uid}")));
    if fs::symlink_metadata(&hint)
        .is_ok_and(|m| m.is_dir() && m.uid() == uid && m.permissions().mode() & 0o200 != 0)
    {
        return Ok(hint);
    }
    let fallback = PathBuf::from(format!("/tmp/hype-niri-{uid}"));
    match fs::DirBuilder::new().mode(0o700).create(&fallback) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    let meta = fs::symlink_metadata(&fallback)?;
    if !meta.is_dir() || meta.uid() != uid {
        return Err(error("Unsafe installer runtime directory"));
    }
    fs::set_permissions(&fallback, fs::Permissions::from_mode(0o700))?;
    Ok(fallback)
}

impl Installer {
    pub fn preflight(&mut self) -> Result<()> {
        if !self.runner.available("pacman") {
            return Err(error("This installer requires Arch Linux (pacman)"));
        }
        for dir in [
            "config/niri",
            "config/waybar",
            "config/alacritty",
            "config/mako",
            "config/fastfetch",
            "config/hypr",
            "crates/native",
            "crates/notch",
            "crates/installer",
        ] {
            if !self.source.join(dir).is_dir() {
                return Err(error(format!("Required source directory missing: {dir}")));
            }
        }
        for file in [
            "Cargo.toml",
            "Cargo.lock",
            "crates/blueman/Cargo.toml",
            "crates/blueman/src/lib.rs",
            "packages/core.txt",
            "packages/extras.txt",
            "config/zsh/.zshrc",
            "config/zsh/.p10k.zsh",
            "config/niri/config.kdl",
            "config/niri/opacity.kdl",
            "config/waybar/config.jsonc",
            "config/waybar/style.css",
            "config/gtk/gtk.css",
            "config/fontconfig/60-hype-niri-fonts.conf",
            "system/systemd/user/hype-auto-power-profile.service",
            "system/systemd/user/hype-sleep-watch.service",
            "system/systemd/user/hype-clipboard-watch.service",
            "config/wireplumber/wireplumber.conf.d/60-hype-niri-audio.conf",
            "system/polkit/49-udisks2.rules",
            "system/polkit/50-network-manager.rules",
            "crates/native/Cargo.toml",
            "crates/notch/Cargo.toml",
            "crates/notch/style.css",
            "crates/installer/Cargo.toml",
        ]
        .into_iter()
        .chain(
            crate::system::OOM_FILES
                .iter()
                .chain(crate::system::MEMORY_FILES)
                .chain(&crate::nvidia::FILES)
                .chain(&[crate::system::LID_POLICY, crate::system::WARP_LOG_FILTER])
                .map(|(source, _)| *source),
        ) {
            fs::File::open(self.source.join(file))
                .map_err(|e| error(format!("Required source file {file}: {e}")))?;
        }
        for icon in TRAY_ICONS {
            let asset = format!("config/waybar/icons/16x16/panel/{icon}.svg");
            fs::File::open(self.source.join(&asset))
                .map_err(|cause| error(format!("Required source asset {asset}: {cause}")))?;
        }
        if !self
            .output(
                "curl",
                &[
                    "--connect-timeout",
                    "5",
                    "--max-time",
                    "15",
                    "-fsS",
                    "-o",
                    "/dev/null",
                    "https://archlinux.org",
                ],
            )
            .is_ok_and(|reply| reply.success())
        {
            self.warn(format_args!(
                "Could not reach archlinux.org. A mirror refresh may fail; package downloads use your mirrors."
            ));
        }
        Ok(())
    }
    pub fn refresh_mirrors(&mut self) -> Result<()> {
        const MIRROR_BACKUP: &str = "/etc/pacman.d/mirrorlist.hype-niri.bak";
        const MIRROR_REFRESH_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
        let destination = self.system("/etc/pacman.d/mirrorlist");
        let fresh = fs::read_to_string(&destination).is_ok_and(|mirrors| {
            mirrors.starts_with(MIRROR_MARKER)
                || mirrors.contains("Arch Linux mirrorlist generated by Reflector")
        }) && fs::metadata(&destination)
            .and_then(|mirrors| mirrors.modified())
            .is_ok_and(|ranked| ranked.elapsed().is_ok_and(|age| age < MIRROR_REFRESH_AGE));
        let keep = if fresh {
            self.confirm("Keep the Arch mirrors ranked in the last 7 days?")?
        } else {
            !self.confirm("Refresh Arch mirrors before installing packages?")?
        };
        if keep {
            return Ok(());
        }
        if destination.exists() && !self.system(MIRROR_BACKUP).exists() {
            self.write_system(MIRROR_BACKUP, &fs::read(&destination)?, 0o644)?;
        }
        let stage = tempfile::NamedTempFile::new()?;
        let mut content = String::new();
        if self.runner.available("reflector")
            && self
                .command(
                    "reflector",
                    &[
                        "--protocol",
                        "https",
                        "--latest",
                        "30",
                        "--sort",
                        "rate",
                        "--save",
                        path_arg(stage.path())?,
                    ],
                )
                .is_ok()
        {
            content = fs::read_to_string(stage.path())?;
            if !content
                .lines()
                .any(|line| line.starts_with("Server = https://"))
            {
                content.clear();
            }
        }
        if content.is_empty() {
            let url = "https://archlinux.org/mirrorlist/?country=all&protocol=https&ip_version=4&use_mirror_status=on";
            let reply = self.output(
                "curl",
                &["--connect-timeout", "10", "--max-time", "60", "-fsSL", url],
            )?;
            if !reply.success()
                || !reply
                    .stdout
                    .lines()
                    .any(|line| line.starts_with("#Server = https://"))
            {
                self.warn(format_args!(
                    "Could not download a new mirrorlist; existing mirrors retained"
                ));
                return Ok(());
            }
            content = reply
                .stdout
                .lines()
                .map(|line| {
                    line.strip_prefix("#Server = https:")
                        .map(|rest| format!("Server = https:{rest}"))
                        .unwrap_or_else(|| line.to_owned())
                })
                .collect::<Vec<_>>()
                .join("\n");
            content.push('\n');
        }
        self.write_system(
            "/etc/pacman.d/mirrorlist",
            format!("{MIRROR_MARKER}{content}").as_bytes(),
            0o644,
        )
    }
    fn update_system_packages(&mut self) -> Result<()> {
        if !self.runner.available("pacman") {
            return Err(error("This installer requires Arch Linux (pacman)"));
        }
        let log = tempfile::Builder::new()
            .prefix("hype-niri-upgrade-")
            .suffix(".log")
            .tempfile()?;
        let result = self
            .runner
            .run_logged(
                "sudo",
                &[
                    &["pacman", "-Sy", "--needed"][..],
                    self.noconfirm(),
                    &["archlinux-keyring"],
                ]
                .concat(),
                log.path(),
            )
            .and_then(|()| {
                self.runner.run_logged(
                    "sudo",
                    &[&["pacman", "-Syu"][..], self.noconfirm()].concat(),
                    log.path(),
                )
            });
        if let Err(failure) = result {
            let (_, path) = log.keep().map_err(|e| e.error)?;
            return Err(error(format!(
                "System upgrade failed: {failure}. Full log: {}",
                path.display()
            )));
        }
        Ok(())
    }
    pub fn run_all(&mut self) -> Result<()> {
        self.run_plain("Installation")
    }

    pub fn run_phase(&mut self, name: &str) -> Result<()> {
        if matches!(name, "configs" | "gtk" | "shell") {
            self.backup_configs()?;
        }
        match name {
            "packages" => {
                self.install_packages()?;
                self.save_optional_groups()
            }
            "user-dirs" => self.setup_user_dirs(),
            "desktop-integrations" => self.setup_desktop_integrations(),
            "lazyvim" => self.setup_lazyvim(),
            "tray-icons" => self.setup_tray_icons(),
            "docker-socket" => self.configure_docker_socket(),
            "backup" => self.backup_configs(),
            "configs" => self.copy_configs(),
            "gtk" => self.setup_gtk(),
            "shell" => self.setup_shell(),
            "system" => self.setup_system(),
            "logind" => self.setup_logind(),
            "firewall" => self.setup_firewall(),
            "warp" => self.setup_cloudflare(),
            "stealth" => self.setup_stealth(),
            "nvidia" => self.setup_nvidia(),
            "validate" => self.validate(),
            _ => Err(error(format!("Unknown phase: {name}"))),
        }
    }

    pub fn run_plain_update(&mut self) -> Result<()> {
        self.run_plain("Update")
    }

    fn run_plain(&mut self, operation: &str) -> Result<()> {
        heading("Hype Niri · Arch Linux desktop setup", None);
        println!("  Upgrade Arch and AUR packages, then apply the desktop and selected extras.");
        println!("  Install yay from the AUR if it is missing.");
        println!("  Existing desktop configs require a backup before replacement.\n");
        if !self.confirm(&format!("Start {}?", operation.to_lowercase()))? {
            println!("{operation} cancelled");
            return Ok(());
        }
        if let Err(cause) = self.run_plain_phases(PHASES) {
            if let Some(notice) = &self.nvidia {
                eprintln!("{}", notice.message);
            }
            if let Some(backup) = &self.backup {
                eprintln!("Configuration backup: {}", backup.display());
            }
            return Err(cause);
        }
        if let Err(cause) = self.refresh_cli() {
            self.warn(format_args!("{cause}"));
        }
        heading(&format!("{operation} complete"), None);
        if let Some(backup) = &self.backup {
            println!("  Configuration backup: {}", backup.display());
        }
        println!("  {}", completion_hint(self.nvidia.as_ref()));
        println!("  Super+A opens the launcher. Super+T opens a terminal.");
        if self.selected("hype-flow") {
            println!("  Alt+Space starts or finishes dictation with the default shortcut.");
        }
        self.nvidia_outcome()
    }

    pub fn run_plain_package_update(&mut self) -> Result<()> {
        heading("Update packages only", None);
        println!("  Upgrade Arch and AUR packages. Install yay from the AUR if it is missing.");
        if !self.confirm("Start the system package update?")? {
            println!("Package update cancelled");
            return Ok(());
        }
        self.run_plain_phases(PACKAGE_PHASES)?;
        println!("Package update complete. Restart when ready if system components were upgraded.");
        Ok(())
    }

    fn run_plain_phases(&mut self, phases: &[(&str, Phase)]) -> Result<()> {
        self.run_phases(phases, |index, name| {
            heading(name, Some((index + 1, phases.len())));
            Ok(())
        })
    }

    pub fn run_phases(
        &mut self,
        phases: &[(&str, Phase)],
        mut start: impl FnMut(usize, &str) -> Result<()>,
    ) -> Result<()> {
        for (index, (name, run)) in phases.iter().enumerate() {
            start(index, name)?;
            run(self).map_err(|e| error(format!("Phase '{name}' failed: {e}")))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CommandOutput, Runner};
    use std::{cell::RefCell, rc::Rc};
    struct Fake {
        yes: bool,
        mirrors: bool,
        calls: Rc<RefCell<Vec<String>>>,
    }
    impl Runner for Fake {
        fn output(&self, p: &str, a: &[&str]) -> Result<CommandOutput> {
            self.calls.borrow_mut().push(format!("{p} {}", a.join(" ")));
            let (code, stdout) = if self.mirrors {
                (0, "#Server = https://a/\n")
            } else {
                (1, "invalid mirrors")
            };
            Ok(CommandOutput {
                code,
                stdout: stdout.into(),
                stderr: String::new(),
            })
        }
        fn run(&self, p: &str, a: &[&str]) -> Result<()> {
            self.calls.borrow_mut().push(format!("{p} {}", a.join(" ")));
            Ok(())
        }
        fn confirm(&self, _: &str) -> Result<bool> {
            Ok(self.yes)
        }
        fn input(&self, _: &str) -> Result<String> {
            Ok(String::new())
        }
        fn available(&self, p: &str) -> bool {
            p != "reflector"
        }
    }
    fn fixture(yes: bool) -> (tempfile::TempDir, Installer, Rc<RefCell<Vec<String>>>) {
        let root = tempfile::tempdir().unwrap();
        let calls = Rc::new(RefCell::new(Vec::new()));
        let installer = Installer {
            source: root.path().join("source"),
            home: root.path().join("home"),
            root: root.path().join("system"),
            backup: None,
            build_dir: None,
            nvidia: None,
            optional_groups: None,
            runner: Box::new(Fake {
                yes,
                mirrors: false,
                calls: calls.clone(),
            }),
        };
        (root, installer, calls)
    }
    #[test]
    fn nvidia_phase_follows_package_install() {
        let names: Vec<_> = PHASES.iter().map(|(name, _)| *name).collect();
        let packages = names.iter().position(|n| *n == "Install packages").unwrap();
        assert_eq!(names[packages + 1], "Set up NVIDIA driver");
    }
    #[test]
    fn unsafe_driver_state_never_suggests_reboot() {
        let notice = crate::NvidiaNotice {
            message: "do not reboot: fix".into(),
            reboot_unsafe: true,
        };
        let hint = completion_hint(Some(&notice));
        assert!(hint.contains("do not reboot: fix"));
        assert!(!hint.contains("Reboot, then") && !hint.contains("Reboot when ready"));
    }
    #[test]
    fn safe_outcome_keeps_the_reboot_hint() {
        assert!(completion_hint(None).contains("Reboot when ready, then select niri-session."));
        let notice = crate::NvidiaNotice {
            message: "kept nouveau".into(),
            reboot_unsafe: false,
        };
        let hint = completion_hint(Some(&notice));
        assert!(hint.contains("kept nouveau") && hint.contains("Reboot when ready"));
    }
    #[test]
    fn declined_upgrade_never_syncs_package_databases() {
        let (_root, mut i, calls) = fixture(false);
        i.run_plain_package_update().unwrap();
        assert!(calls.borrow().is_empty());
    }
    #[test]
    fn declined_mirror_refresh_leaves_files_and_commands_alone() {
        let (_root, mut i, calls) = fixture(false);
        i.refresh_mirrors().unwrap();
        assert!(calls.borrow().is_empty());
    }
    #[test]
    fn failed_mirror_download_keeps_the_original_and_continues() {
        let (_root, mut i, _) = fixture(true);
        i.write_system("/etc/pacman.d/mirrorlist", b"original\n", 0o644)
            .unwrap();
        i.refresh_mirrors().unwrap();
        i.write_system("/etc/pacman.d/mirrorlist", b"second\n", 0o644)
            .unwrap();
        i.refresh_mirrors().unwrap();
        assert_eq!(
            fs::read(i.system("/etc/pacman.d/mirrorlist")).unwrap(),
            b"second\n"
        );
        assert_eq!(
            fs::read(i.system("/etc/pacman.d/mirrorlist.hype-niri.bak")).unwrap(),
            b"original\n"
        );
    }
    #[test]
    fn hype_ranked_mirrors_are_marked_and_kept_on_the_next_run() {
        let (_root, mut i, calls) = fixture(true);
        i.runner = Box::new(Fake {
            yes: true,
            mirrors: true,
            calls: calls.clone(),
        });
        i.refresh_mirrors().unwrap();
        let ranked = fs::read_to_string(i.system("/etc/pacman.d/mirrorlist")).unwrap();
        assert!(ranked.starts_with(MIRROR_MARKER) && ranked.contains("\nServer = https://a/\n"));
        calls.borrow_mut().clear();
        i.refresh_mirrors().unwrap();
        assert!(calls.borrow().is_empty());
    }
    #[test]
    fn recently_ranked_mirrors_are_kept_unless_declined() {
        let ranked = format!("{MIRROR_MARKER}Server = https://mirror/\n");
        let (_root, mut i, calls) = fixture(false);
        i.write_system("/etc/pacman.d/mirrorlist", ranked.as_bytes(), 0o644)
            .unwrap();
        i.refresh_mirrors().unwrap();
        assert!(!calls.borrow().is_empty());
        let (_root, mut i, calls) = fixture(true);
        i.write_system(
            "/etc/pacman.d/mirrorlist",
            b"Server = https://other/\n",
            0o644,
        )
        .unwrap();
        i.refresh_mirrors().unwrap();
        assert!(!calls.borrow().is_empty(), "an unranked list is stale");
        calls.borrow_mut().clear();
        i.write_system(
            "/etc/pacman.d/mirrorlist",
            b"# Arch Linux mirrorlist generated by Reflector #\nServer = https://user/\n",
            0o644,
        )
        .unwrap();
        i.refresh_mirrors().unwrap();
        assert!(calls.borrow().is_empty(), "a reflector list is fresh");
        i.write_system("/etc/pacman.d/mirrorlist", ranked.as_bytes(), 0o644)
            .unwrap();
        i.refresh_mirrors().unwrap();
        assert!(calls.borrow().is_empty());
        let week_old = std::time::SystemTime::now() - Duration::from_secs(8 * 24 * 60 * 60);
        fs::File::options()
            .write(true)
            .open(i.system("/etc/pacman.d/mirrorlist"))
            .unwrap()
            .set_modified(week_old)
            .unwrap();
        i.refresh_mirrors().unwrap();
        assert!(!calls.borrow().is_empty());
    }
    #[test]
    fn concurrent_installer_is_rejected_until_holder_exits() {
        let root = tempfile::tempdir().unwrap();
        let first = InstallLock::acquire(root.path()).unwrap();
        assert!(InstallLock::acquire(root.path()).is_err());
        drop(first);
        assert!(InstallLock::acquire(root.path()).is_ok());
    }
    #[test]
    fn symlink_lock_never_truncates_external_file() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("external");
        fs::write(&target, b"keep").unwrap();
        std::os::unix::fs::symlink(&target, root.path().join("hype-niri-install.lock")).unwrap();
        assert!(InstallLock::acquire(root.path()).is_err());
        assert_eq!(fs::read(target).unwrap(), b"keep");
    }
    #[test]
    fn missing_source_stops_before_network_requests() {
        let (_root, mut i, calls) = fixture(true);
        assert!(i.preflight().is_err());
        assert!(calls.borrow().is_empty());
    }

    #[test]
    fn missing_tray_asset_stops_before_network_or_package_mutation() {
        let (_root, mut installer, calls) = fixture(true);
        fs::create_dir_all(&installer.source).unwrap();
        let repo = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
        for (from, to, skip) in [
            (repo.to_path_buf(), "", "config"),
            (repo.join("config"), "config", "waybar"),
        ] {
            let to = installer.source.join(to);
            fs::create_dir_all(&to).unwrap();
            for entry in fs::read_dir(from).unwrap() {
                let entry = entry.unwrap();
                let name = entry.file_name();
                if name == skip || name == "target" || name == ".git" {
                    continue;
                }
                std::os::unix::fs::symlink(entry.path(), to.join(name)).unwrap();
            }
        }
        let panel = installer.source.join("config/waybar/icons/16x16/panel");
        fs::create_dir_all(&panel).unwrap();
        for name in ["config.jsonc", "style.css"] {
            fs::copy(
                repo.join("config/waybar").join(name),
                installer.source.join("config/waybar").join(name),
            )
            .unwrap();
        }
        for name in TRAY_ICONS.iter().filter(|name| **name != "nm-signal-100") {
            fs::write(panel.join(format!("{name}.svg")), b"fixture").unwrap();
        }
        let failure = installer.preflight().unwrap_err().to_string();
        assert!(failure.contains("nm-signal-100.svg"), "{failure}");
        assert!(calls.borrow().is_empty());
        fs::write(panel.join("nm-signal-100.svg"), b"fixture").unwrap();
        installer.preflight().unwrap();
        assert!(calls.borrow()[0].starts_with("curl "));
    }
    #[test]
    fn failed_phase_stops_before_package_or_reboot_commands() {
        let (_root, mut i, calls) = fixture(true);
        assert!(
            i.run_all()
                .unwrap_err()
                .to_string()
                .contains("Check setup files")
        );
        assert!(calls.borrow().is_empty());
    }
}
