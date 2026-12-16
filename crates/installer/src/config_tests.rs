use super::*;
use crate::test_support::{Calls, Fake};
use std::{
    cell::RefCell,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    rc::Rc,
};
use tempfile::TempDir;

#[derive(Default)]
struct Options {
    decline: bool,
    build_fails: bool,
    binary_fails: &'static str,
    invalid_niri: bool,
    clone_fails: bool,
    clone_incomplete: bool,
    pairing_fails: bool,
    chmod_fails: bool,
    gio_fails: bool,
    manager_running: bool,
    configured_dir: Option<PathBuf>,
    tracker_list: String,
    blueman_plugins: String,
    rustc: &'static str,
    login_shell: &'static str,
}

impl Options {
    fn respond(&self, program: &str, args: &[&str]) -> Result<(i32, String)> {
        let success = |stdout: String| Ok((0, stdout));
        let failure = || Ok((1, String::new()));
        match (program, args) {
            ("cargo", ["-vV"]) => success("host: x86_64-unknown-linux-gnu\n".into()),
            ("rustc", ["-vV"]) if !self.rustc.is_empty() => success(self.rustc.into()),
            ("systemctl", ["--user", "show-environment"]) if self.manager_running => {
                success("HOME=/home/example".into())
            }
            ("xdg-user-dir", ["PICTURES"]) if self.configured_dir.is_some() => {
                success(self.configured_dir.as_ref().unwrap().display().to_string())
            }
            (
                "gsettings",
                [
                    "get",
                    "org.freedesktop.Tracker3.Miner.Files",
                    "ignored-directories",
                ],
            ) if !self.tracker_list.is_empty() => success(self.tracker_list.clone()),
            ("gsettings", ["get", "org.blueman.general", "plugin-list"])
                if !self.blueman_plugins.is_empty() =>
            {
                success(self.blueman_plugins.clone())
            }
            ("getent", ["passwd", _]) if !self.login_shell.is_empty() => success(format!(
                "user:x:1000:1000::/home/user:{}\n",
                self.login_shell
            )),
            ("rustc" | "xdg-user-dir" | "getent" | "dconf", _)
            | ("systemctl", ["--user", "show-environment" | "reset-failed", ..])
            | ("gsettings", ["get", ..] | ["set", "org.gnome.desktop.interface", ..])
            | (_, ["display-scale", "--no-reload"]) => failure(),
            ("cargo", _) if self.build_fails => failure(),
            ("niri", ["validate", "-c", path]) if self.invalid_niri => {
                assert!(Path::new(path).with_file_name("outputs.kdl").is_file());
                failure()
            }
            ("cargo", [targets @ .., "--target-dir", target]) => {
                let host = targets
                    .windows(2)
                    .find(|pair| pair[0] == "--target")
                    .unwrap()[1];
                let release = Path::new(target).join(host).join("release");
                fs::create_dir_all(&release)?;
                if targets.contains(&"hype-blueman-keys") {
                    fs::write(release.join(BLUEMAN_KEYS), "built module")?;
                }
                for name in targets
                    .windows(2)
                    .filter_map(|pair| (pair[0] == "--bin").then_some(pair[1]))
                {
                    let binary = release.join(name);
                    fs::write(&binary, b"staged executable")?;
                    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))?;
                }
                success(String::new())
            }
            ("flock", [path, "true"]) => {
                fs::File::open(path)?.lock()?;
                success(String::new())
            }
            ("sudo", ["chmod", ..]) if self.chmod_fails => failure(),
            ("gio", _) if self.gio_fails => failure(),
            ("git", _) if self.clone_fails => failure(),
            ("git", ["init", "--quiet", repo]) => {
                fs::create_dir_all(repo)?;
                success(String::new())
            }
            (
                "git",
                [
                    "clone",
                    "--depth",
                    "1",
                    "https://github.com/LazyVim/starter.git",
                    target,
                ],
            ) => {
                let target = Path::new(target);
                fs::create_dir_all(target.join(".git"))?;
                fs::create_dir_all(target.join("lua/config"))?;
                fs::write(target.join("init.lua"), "require('config.lazy')")?;
                if !self.clone_incomplete {
                    fs::write(
                        target.join("lua/config/lazy.lua"),
                        "return {'LazyVim/LazyVim'}",
                    )?;
                }
                success(String::new())
            }
            ("gsettings", ["set", "org.blueman.general", "notification-daemon", "false"])
                if self.pairing_fails =>
            {
                failure()
            }
            _ if !self.binary_fails.is_empty()
                && Path::new(program)
                    .file_name()
                    .is_some_and(|name| name == self.binary_fails) =>
            {
                failure()
            }
            _ => success(String::new()),
        }
    }
}

fn called(calls: &RefCell<Calls>, program: &str, args: &[&str]) -> bool {
    let call = format!("{program} {}", args.join(" "));
    calls.borrow().log.contains(&call)
}

fn fixture(options: Options) -> (TempDir, Installer, Rc<RefCell<Calls>>) {
    let temp = tempfile::tempdir().unwrap();
    let fake = Rc::new(RefCell::new(Calls {
        decline: options.decline,
        unavailable: vec!["dconf".into(), "gtk-update-icon-cache".into()],
        respond: Some(Box::new(move |_, program, args| {
            Some(options.respond(program, args))
        })),
        ..Calls::default()
    }));
    let installer = Installer {
        source: temp.path().join("checkout"),
        home: temp.path().join("home"),
        root: temp.path().join("root"),
        optional_groups: Some(
            [
                "bluetooth",
                "docker",
                "warp",
                "editor-neovim",
                "browser-brave",
                "theme-extras",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        ),
        ..crate::test_support::installer(Fake {
            calls: Rc::clone(&fake),
            fixture: temp.path().into(),
        })
    };
    for dir in [
        "config/niri",
        "config/waybar",
        "config/alacritty",
        "config/mako",
        "config/fastfetch",
        "config/hypr",
        "wallpapers",
        "system/systemd/user",
        "config/wireplumber/wireplumber.conf.d",
        "config/zsh",
        "config/fontconfig",
        "config/gtk",
        "config/icons",
        "config/waybar/icons/16x16/panel",
    ] {
        fs::create_dir_all(installer.source.join(dir)).unwrap();
    }
    for (file, contents) in [
        ("config/niri/config.kdl", "new Niri configuration"),
        (
            "config/waybar/config.jsonc",
            "{\"modules\": [\"custom/hotspot\", \"tray\"]}",
        ),
        (
            "system/systemd/user/hype-auto-power-profile.service",
            "new service",
        ),
        (
            "config/wireplumber/wireplumber.conf.d/60-hype-niri-audio.conf",
            "new audio configuration",
        ),
        ("config/zsh/.zshrc", "new zshrc"),
        ("config/zsh/.p10k.zsh", "new p10k"),
        ("config/gtk/gtk.css", "dialog {}"),
        ("config/icons/hype-niri-folder.svg", "octopus folder"),
        (
            "config/fontconfig/60-hype-niri-fonts.conf",
            "font configuration",
        ),
    ] {
        fs::write(installer.source.join(file), contents).unwrap();
    }
    for unit in WATCHER_UNITS {
        fs::write(
            installer.source.join("system").join(unit),
            "watcher service",
        )
        .unwrap();
    }
    for icon in TRAY_ICONS {
        fs::write(
            installer
                .source
                .join(format!("config/waybar/icons/16x16/panel/{icon}.svg")),
            icon,
        )
        .unwrap();
    }
    fs::create_dir(&installer.home).unwrap();
    write(
        installer.system("/usr/share/icons/Papirus-Dark/index.theme"),
        "Papirus Dark",
    );
    (temp, installer, fake)
}

fn write(path: PathBuf, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

#[test]
fn declined_backup_stops_before_overwrite() {
    let (_temp, mut installer, _) = fixture(Options {
        decline: true,
        ..Default::default()
    });
    let config = installer.user(".zshrc");
    write(config.clone(), "keep me");
    assert!(installer.backup_configs().is_err());
    assert_eq!(fs::read_to_string(config).unwrap(), "keep me");
}

#[test]
fn backup_preserves_generated_config_mimeapps_and_dangling_links() {
    let (_temp, mut installer, _) = fixture(Options::default());
    write(
        installer.user(".config/gtk-3.0/settings.ini"),
        "old GTK settings",
    );
    let mime = "[Default Applications]\ntext/html=firefox.desktop;\n";
    write(installer.user(".config/mimeapps.list"), mime);
    symlink("missing-zsh-target", installer.user(".zshrc")).unwrap();
    installer.backup_configs().unwrap();
    installer.set_default_browser().unwrap();
    let backup = installer.backup.unwrap();
    assert_eq!(
        fs::read_to_string(backup.join(".config/gtk-3.0/settings.ini")).unwrap(),
        "old GTK settings"
    );
    assert_eq!(
        fs::read_to_string(backup.join(".config/mimeapps.list")).unwrap(),
        mime
    );
    assert_eq!(
        fs::read_link(backup.join(".zshrc")).unwrap(),
        Path::new("missing-zsh-target")
    );
    assert!(
        fs::read_to_string(installer.home.join(".config/mimeapps.list"))
            .unwrap()
            .contains("text/html=brave-browser.desktop;")
    );
}

#[test]
fn new_backup_keeps_the_oldest_and_two_newest_generated_backups() {
    let (_temp, mut installer, _) = fixture(Options::default());
    for name in [
        ".config-backup-100.aaaaaa",
        ".config-backup-200.bbbbbb",
        ".config-backup-300.cccccc",
        ".config-backup-400.dddddd",
        ".config-backup-50.mine",
        ".config-backup-notes",
    ] {
        fs::create_dir(installer.home.join(name)).unwrap();
    }
    write(installer.home.join(".config-backup-10.eeeeee"), "file");
    write(installer.user(".zshrc"), "old zshrc");
    installer.backup_configs().unwrap();
    let mut left: Vec<_> = fs::read_dir(&installer.home)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(".config-backup-")
        })
        .collect();
    left.sort();
    let backup = installer.backup.unwrap();
    assert!(left.contains(&backup));
    for kept in [
        ".config-backup-100.aaaaaa",
        ".config-backup-400.dddddd",
        ".config-backup-50.mine",
        ".config-backup-notes",
        ".config-backup-10.eeeeee",
    ] {
        assert!(left.contains(&installer.home.join(kept)), "{kept}");
    }
    assert_eq!(left.len(), 6);
}

#[test]
fn failed_directory_publication_leaves_previous_config() {
    let (temp, installer, _) = fixture(Options::default());
    let old = installer.user(".config/niri/config.kdl");
    write(old.clone(), "previous config");
    assert!(replace_directory(&temp.path().join("missing-stage"), old.parent().unwrap()).is_err());
    assert_eq!(fs::read_to_string(old).unwrap(), "previous config");
}

#[test]
fn build_and_binary_validation_failures_leave_configs_untouched() {
    for binary in ["cargo", "hype-notch", "hype-control", "hype-status"] {
        let (_temp, mut installer, _) = fixture(Options {
            build_fails: binary == "cargo",
            binary_fails: binary,
            ..Default::default()
        });
        let old = installer.user(".config/niri/config.kdl");
        write(old.clone(), "previous config");
        assert!(installer.copy_configs().is_err(), "{binary}");
        assert_eq!(fs::read_to_string(old).unwrap(), "previous config");
        assert!(!installer.user(".config/scripts").exists(), "{binary}");
    }
}

#[test]
fn only_the_stealth_build_requests_its_binary_and_uses_the_desktop_cache() {
    let (_temp, mut installer, fake) = fixture(Options::default());
    let release = installer.build_programs().unwrap();
    assert!(!release.join("stealth").exists());
    let stealth = installer.build_stealth().unwrap();
    assert!(stealth.path().join("stealth").exists());
    assert!(!release.join("stealth").exists());
    let calls = fake.borrow();
    let builds: Vec<_> = calls
        .log
        .iter()
        .filter(|call| call.starts_with("cargo build "))
        .collect();
    assert_eq!(builds.len(), 2);
    assert_eq!(builds[0].rsplit(' ').next(), builds[1].rsplit(' ').next());
}

#[test]
fn cargo_jobs_follow_available_memory_within_cpu_limits() {
    let meminfo = |gib: usize| format!("MemTotal: 1 kB\nMemAvailable:   {} kB\n", gib << 20);
    assert_eq!(cargo_jobs(&meminfo(1), 22, None), Some(2));
    assert_eq!(cargo_jobs(&meminfo(9), 22, None), Some(9));
    assert_eq!(cargo_jobs(&meminfo(64), 22, None), None);
    assert_eq!(cargo_jobs("", 8, None), None);
    assert_eq!(cargo_jobs(&meminfo(9), 1, None), None);
    assert_eq!(cargo_jobs(&meminfo(9), 22, Some(12)), Some(9));
    assert_eq!(cargo_jobs(&meminfo(9), 22, Some(4)), None);
}

#[test]
fn toolchain_change_empties_the_cache_but_keeps_the_lease() {
    let target = tempfile::tempdir().unwrap();
    let target = target.path();
    write(target.join("release/old-layout"), "stale");
    write(
        target.join("x86_64-unknown-linux-gnu/release/hype-notch"),
        "old",
    );
    write(target.join(CACHE_LOCK), "");
    prune_stale_toolchain(target, "rustc 1.99.0\nhost: x\n").unwrap();
    let mut left: Vec<_> = fs::read_dir(target)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    left.sort();
    assert_eq!(left, [CACHE_LOCK, "toolchain"]);
    write(
        target.join("x86_64-unknown-linux-gnu/release/hype-notch"),
        "new",
    );
    fs::write(target.join("toolchain"), "rustc 1.99.0\nhost: x\n").unwrap();
    prune_stale_toolchain(target, "rustc 1.99.0\nhost: x").unwrap();
    assert!(target.join("x86_64-unknown-linux-gnu").exists());
    prune_stale_toolchain(target, "rustc 1.100.0\nhost: x\n").unwrap();
    assert!(!target.join("x86_64-unknown-linux-gnu").exists());
    assert!(target.join(CACHE_LOCK).is_file());
}

#[test]
fn shared_cargo_cache_prunes_only_for_a_reported_toolchain_change() {
    for (rustc, pruned) in [
        ("rustc 1.99.0\nhost: x\n", true),
        ("error: no default toolchain\n", false),
    ] {
        let (_temp, installer, _) = fixture(Options {
            rustc,
            ..Default::default()
        });
        let target = installer.user(".cache/hype-niri/cargo-target");
        write(target.join("toolchain"), "rustc 1.98.0\nhost: x\n");
        write(target.join("release/hype-install"), "old");
        installer
            .cargo_cache(".cache/hype-niri/cargo-target")
            .unwrap();
        assert_eq!(!target.join("release").exists(), pruned);
        assert_eq!(
            fs::read_to_string(target.join("toolchain")).unwrap(),
            if pruned {
                rustc
            } else {
                "rustc 1.98.0\nhost: x\n"
            }
        );
    }
}

#[test]
fn hype_flow_builds_into_the_persistent_flow_cache() {
    let (_temp, mut installer, fake) = fixture(Options::default());
    installer.optional_groups = Some(vec!["hype-flow".into()]);
    installer.setup_hype_flow().unwrap();
    let target = installer.user(".cache/hype-niri/flow-target");
    assert!(target.join(CACHE_LOCK).is_file());
    assert!(fake.borrow().log.iter().any(|call| {
        call.starts_with("cargo build ")
            && call.ends_with(&format!(" --target-dir {}", target.display()))
    }));
}

#[test]
fn shared_cargo_cache_rejects_writable_directories() {
    let (_temp, installer, _) = fixture(Options::default());
    let (target, lease) = installer
        .cargo_cache(".cache/hype-niri/flow-target")
        .unwrap();
    assert!(target.join(CACHE_LOCK).is_file());
    drop(lease);
    fs::set_permissions(&target, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(
        installer
            .cargo_cache(".cache/hype-niri/flow-target")
            .is_err()
    );
}

#[test]
fn failed_niri_stage_keeps_existing_scripts_and_configuration() {
    let (_temp, mut installer, _) = fixture(Options::default());
    fs::remove_dir_all(installer.source.join("config/niri")).unwrap();
    let old = installer.user(".config/niri/config.kdl");
    write(old.clone(), "previous config");
    let legacy = installer.user(".config/scripts/start-waybar.sh");
    write(legacy.clone(), "original launcher");
    assert!(installer.copy_configs().is_err());
    assert_eq!(fs::read_to_string(old).unwrap(), "previous config");
    assert_eq!(fs::read_to_string(legacy).unwrap(), "original launcher");
}

#[test]
fn invalid_staged_config_is_rejected_before_any_publication() {
    let (_temp, mut installer, fake) = fixture(Options {
        invalid_niri: true,
        ..Default::default()
    });
    let old = installer.user(".config/niri/config.kdl");
    let outputs = installer.user(".config/niri/outputs.kdl");
    let launcher = installer.user(".config/scripts/start-waybar.sh");
    write(old.clone(), "previous config");
    write(outputs.clone(), "saved monitor config");
    write(launcher.clone(), "original launcher");
    let message = installer.copy_configs().unwrap_err().to_string();
    assert!(message.contains("Staged Niri configuration is invalid"));
    assert_eq!(fs::read_to_string(old).unwrap(), "previous config");
    assert_eq!(fs::read_to_string(outputs).unwrap(), "saved monitor config");
    assert_eq!(fs::read_to_string(launcher).unwrap(), "original launcher");
    assert!(!installer.user(".config/waybar").exists());
    assert!(
        !fake
            .borrow()
            .log
            .iter()
            .any(|call| call.starts_with("pkill "))
    );
}

#[test]
fn failed_publication_restores_all_earlier_directories() {
    let root = tempfile::tempdir().unwrap();
    let stage = tempfile::tempdir_in(root.path()).unwrap();
    let config = root.path().join("config");
    write(config.join("first/setting"), "old");
    write(stage.path().join("first/setting"), "new");
    write(stage.path().join("extra/setting"), "new directory");
    assert!(publish_config_dirs(stage, &config, &["first", "extra", "missing"]).is_err());
    assert_eq!(
        fs::read_to_string(config.join("first/setting")).unwrap(),
        "old"
    );
    assert!(!config.join("extra").exists());
}

#[test]
fn binaries_are_executable_and_legacy_links_retire_after_publish() {
    let (_temp, mut installer, fake) = fixture(Options::default());
    write(
        installer.user(".config/scripts/fullscreen-toggle.sh"),
        "legacy script",
    );
    symlink("hype-notch", installer.user(".config/scripts/notch.sh")).unwrap();
    write(
        installer.user(".config/scripts/notch.css"),
        "old notch style",
    );
    write(installer.user(".config/scripts/hype-control"), "old binary");
    write(installer.user(".config/scripts/backup.sh"), "user script");
    write(
        installer.user(".config/hypr/hyprland.conf"),
        "Hyprland session",
    );
    write(installer.user(".config/hypr/hypridle.conf"), "old idle");
    write(
        installer.source.join("config/hypr/hypridle.conf"),
        "new idle",
    );
    installer.copy_configs().unwrap();
    let uid = effective_uid().to_string();
    assert!(called(
        &fake,
        "pkill",
        &["-USR2", "-x", "-U", &uid, "waybar"]
    ));
    let scripts = installer.user(".config/scripts");
    assert_ne!(
        scripts
            .join("hype-notch")
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0
    );
    assert!(!scripts.join("notch.sh").is_symlink());
    assert!(!scripts.join("notch.css").exists());
    assert!(!scripts.join("fullscreen-toggle.sh").exists());
    assert_eq!(
        fs::read_to_string(scripts.join("hype-control")).unwrap(),
        "staged executable"
    );
    assert_eq!(
        fs::read_to_string(scripts.join("backup.sh")).unwrap(),
        "user script"
    );
    let hypr = installer.user(".config/hypr");
    assert_eq!(
        fs::read_to_string(hypr.join("hyprland.conf")).unwrap(),
        "Hyprland session"
    );
    assert_eq!(
        fs::read_to_string(hypr.join("hypridle.conf")).unwrap(),
        "new idle"
    );
    for helper in WAYBAR_COMPATIBILITY
        .iter()
        .copied()
        .chain(["prepare-sleep"])
    {
        assert_eq!(
            fs::read_link(scripts.join(format!("{helper}.sh"))).unwrap(),
            Path::new("hype-control")
        );
    }
    // Older installed units invoke this path through Bash, so a symlink to ELF is unusable.
    fs::write(
        scripts.join("hype-control"),
        "#!/bin/sh\nprintf '%s\\n' \"$*\"\n",
    )
    .unwrap();
    let output = std::process::Command::new("bash")
        .arg(scripts.join("auto-power-profile.sh"))
        .arg("probe")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"auto-power-profile probe\n");
    installer.setup_desktop_integrations().unwrap();
    assert!(!scripts.join("auto-power-profile.sh").exists());
    for entry in ["blueman.desktop", "nm-applet.desktop"] {
        assert!(
            fs::read_to_string(installer.user(".config/autostart").join(entry))
                .unwrap()
                .contains("\nHidden=true\n"),
            "{entry}"
        );
    }
    installer.build_programs().unwrap();
    assert_eq!(
        fake.borrow()
            .log
            .iter()
            .filter(|call| call.starts_with("cargo build "))
            .count(),
        1
    );
}

#[test]
fn reinstall_preserves_monitor_settings_and_moves_existing_drive_links() {
    let (temp, mut installer, _) = fixture(Options::default());
    let saved = installer.user(".config/niri/outputs.kdl");
    write(saved.clone(), "output settings");
    let drives = installer.user("Drives");
    fs::create_dir(&drives).unwrap();
    for (name, target) in [
        ("Work", temp.path().to_path_buf()),
        ("Offline", PathBuf::from("/missing/custom-drive")),
        ("Windows-SSD", PathBuf::from("/run/media/user/Windows-SSD")),
    ] {
        symlink(&target, drives.join(name)).unwrap();
    }
    installer.copy_configs().unwrap();
    assert!(
        drives.exists(),
        "the configs phase leaves user folders alone"
    );
    installer.setup_user_dirs().unwrap();
    assert_eq!(fs::read_to_string(saved).unwrap(), "output settings");
    assert_eq!(
        fs::read_to_string(installer.user(".config/niri/config.kdl")).unwrap(),
        "new Niri configuration"
    );
    assert!(!drives.exists());
    assert_eq!(
        fs::read_link(installer.user("drives/Work")).unwrap(),
        temp.path()
    );
    assert_eq!(
        fs::read_link(installer.user("drives/Offline")).unwrap(),
        Path::new("/missing/custom-drive")
    );
    assert_eq!(
        fs::read_link(installer.user("drives/Windows-SSD")).unwrap(),
        Path::new("/run/media/user/Windows-SSD")
    );
}

#[test]
fn republish_keeps_live_opacity_or_the_repository_default() {
    let (_temp, mut installer, _) = fixture(Options::default());
    write(
        installer.source.join("config/niri/opacity.kdl"),
        "default opacity",
    );
    let live = installer.user(".config/niri/opacity.kdl");
    installer.copy_configs().unwrap();
    assert_eq!(fs::read_to_string(&live).unwrap(), "default opacity");
    fs::write(&live, "user opacity").unwrap();
    installer.copy_configs().unwrap();
    assert_eq!(fs::read_to_string(&live).unwrap(), "user opacity");
}

#[test]
fn wallpaper_seed_handles_large_directories_and_keeps_existing_files_and_pointer() {
    let (_temp, mut installer, _) = fixture(Options::default());
    let wallpapers = installer.user("pictures/wallpapers");
    let first = wallpapers.join("00000 wallpaper.jpg");
    write(first.clone(), "user wallpaper");
    for index in 1..5000 {
        fs::File::create(wallpapers.join(format!("{index:05} wallpaper.jpg"))).unwrap();
    }
    write(
        installer.source.join("wallpapers/00000 wallpaper.jpg"),
        "repository wallpaper",
    );
    installer.copy_configs().unwrap();
    installer.setup_user_dirs().unwrap();
    let pointer = installer.user(".local/state/niri/current_wallpaper");
    assert_eq!(fs::read_to_string(first.clone()).unwrap(), "user wallpaper");
    assert_eq!(fs::read_link(&pointer).unwrap(), first);
    let lock = installer.user(".local/state/niri/lock_wallpaper");
    assert_eq!(fs::read_link(&lock).unwrap(), first);
    assert!(installer.user(".config/niri/outputs.kdl").exists());
    fs::remove_file(&pointer).unwrap();
    let chosen = wallpapers.join("00001 wallpaper.jpg");
    symlink(&chosen, &pointer).unwrap();
    installer.setup_user_dirs().unwrap();
    assert_eq!(fs::read_link(pointer).unwrap(), chosen);
    assert_eq!(fs::read_link(lock).unwrap(), first);
}

#[test]
fn user_data_symlinks_stay_linked_without_copying_unrelated_collections() {
    let (temp, mut installer, _) = fixture(Options::default());
    for (name, entry) in [
        ("pictures", "photo-collection"),
        (".cache", "unrelated-cache"),
        (".local", "other-application-data"),
    ] {
        let external = temp.path().join(format!("external-{entry}"));
        fs::create_dir(&external).unwrap();
        fs::write(external.join(entry), "keep original data").unwrap();
        symlink(&external, installer.user(name)).unwrap();
    }
    installer.copy_configs().unwrap();
    installer.setup_user_dirs().unwrap();
    for name in ["pictures", ".cache", ".local"] {
        assert!(
            installer.user(name).is_symlink(),
            "{name} was replaced with a recursive copy"
        );
    }
    assert!(installer.user("pictures/wallpapers").is_dir());
    assert!(!installer.user(".cache/cliphist").exists());
}

#[test]
fn configs_phase_backs_up_existing_user_files_first() {
    let (_temp, mut installer, _) = fixture(Options::default());
    write(installer.user(".config/niri/config.kdl"), "user Niri");
    installer.run_phase("configs").unwrap();
    assert_eq!(
        fs::read_to_string(installer.backup.unwrap().join(".config/niri/config.kdl")).unwrap(),
        "user Niri"
    );
}

#[test]
fn top_level_config_symlink_target_remains_untouched() {
    let (temp, mut installer, _) = fixture(Options::default());
    let external = temp.path().join("external-dotfiles");
    write(external.join("niri/config.kdl"), "external Niri");
    write(external.join("sentinel"), "unrelated settings");
    write(external.join("browser/profile"), "large profile");
    let fifo = CString::new(external.join("app.fifo").as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    symlink(&external, installer.user(".config")).unwrap();
    installer.backup_configs().unwrap();
    installer.copy_configs().unwrap();
    assert_eq!(
        fs::read_link(installer.user(".config/browser")).unwrap(),
        external.join("browser")
    );
    assert_eq!(
        fs::read_to_string(external.join("niri/config.kdl")).unwrap(),
        "external Niri"
    );
    assert_eq!(
        fs::read_to_string(external.join("sentinel")).unwrap(),
        "unrelated settings"
    );
    assert!(!installer.user(".config").is_symlink());
    assert_eq!(
        fs::read_to_string(installer.user(".config/sentinel")).unwrap(),
        "unrelated settings"
    );
    assert_eq!(
        fs::read_to_string(installer.backup.unwrap().join(".config/niri/config.kdl")).unwrap(),
        "external Niri"
    );
}

#[test]
fn generated_gtk_theme_detaches_directory_and_safely_replaces_settings_link() {
    let (temp, mut installer, _) = fixture(Options::default());
    let original = temp.path().join("external-theme");
    write(original.join("settings.ini"), "original GTK3 settings");
    let gtk4 = temp.path().join("external-gtk4-settings");
    write(gtk4.clone(), "original GTK4 settings");
    fs::create_dir_all(installer.user(".config/gtk-4.0")).unwrap();
    symlink(&original, installer.user(".config/gtk-3.0")).unwrap();
    symlink(&gtk4, installer.user(".config/gtk-4.0/settings.ini")).unwrap();
    installer.setup_gtk().unwrap();
    assert!(!installer.user(".config/gtk-3.0").is_symlink());
    assert!(
        fs::read_to_string(installer.user(".config/gtk-3.0/settings.ini"))
            .unwrap()
            .contains("Adwaita-dark")
    );
    assert_eq!(
        fs::read_to_string(original.join("settings.ini")).unwrap(),
        "original GTK3 settings"
    );
    assert_eq!(fs::read_to_string(gtk4).unwrap(), "original GTK4 settings");
    assert_eq!(
        fs::read_link(installer.user(".local/share/icons/Papirus-Dark/16x16@2x")).unwrap(),
        Path::new("16x16")
    );
}

#[test]
fn papirus_folders_keeps_icon_caches_readable() {
    let (_temp, mut installer, fake) = fixture(Options::default());
    let icons = installer.system("/usr/share/icons");
    let cache = |theme: &str| icons.join(theme).join("icon-theme.cache");
    for (theme, mode) in [
        ("Papirus", 0o644),
        ("Papirus-Dark", 0o600),
        ("Papirus-Light", 0o640),
    ] {
        write(cache(theme), "cache");
        fs::set_permissions(cache(theme), fs::Permissions::from_mode(mode)).unwrap();
    }
    installer.setup_gtk().unwrap();
    let theme = icons.join("Papirus-Dark");
    assert!(called(
        &fake,
        "sh",
        &[
            "-c",
            PAPIRUS_FOLDERS,
            "sh",
            "-C",
            "grey",
            "--theme",
            theme.to_str().unwrap()
        ]
    ));
    let (dark, light) = (cache("Papirus-Dark"), cache("Papirus-Light"));
    assert!(called(
        &fake,
        "sudo",
        &[
            "chmod",
            "0644",
            dark.to_str().unwrap(),
            light.to_str().unwrap()
        ]
    ));
    for theme in ["Papirus-Dark", "Papirus-Light"] {
        fs::set_permissions(cache(theme), fs::Permissions::from_mode(0o644)).unwrap();
    }
    fake.borrow_mut().log.clear();
    installer.setup_gtk().unwrap();
    assert!(
        !fake
            .borrow()
            .log
            .iter()
            .any(|call| call.starts_with("sudo chmod"))
    );
}

#[test]
fn unreadable_papirus_caches_only_warn_when_sudo_chmod_fails() {
    let (_temp, mut installer, fake) = fixture(Options {
        chmod_fails: true,
        ..Options::default()
    });
    let cache = installer.system("/usr/share/icons/Papirus-Dark/icon-theme.cache");
    write(cache.clone(), "cache");
    fs::set_permissions(&cache, fs::Permissions::from_mode(0o600)).unwrap();
    installer.setup_gtk().unwrap();
    assert!(called(
        &fake,
        "sudo",
        &["chmod", "0644", cache.to_str().unwrap()]
    ));
    assert!(fake.borrow().messages.iter().any(|(message, _)| {
        message.starts_with("Could not make the Papirus icon caches readable")
    }));
}

#[test]
fn papirus_folders_runs_with_a_readable_umask_and_forwards_arguments() {
    let stubs = tempfile::tempdir().unwrap();
    let stub = stubs.path().join("papirus-folders");
    fs::write(&stub, "#!/bin/sh\numask\nprintf '%s\\n' \"$@\"\n").unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        stubs.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = std::process::Command::new("sh")
        .args([
            "-c",
            "umask 077 && exec sh -c \"$0\" sh \"$@\"",
            PAPIRUS_FOLDERS,
            "-C",
            "grey",
            "--theme",
            "/usr/share/icons/Papirus Dark",
        ])
        .env("PATH", path)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "0022\n-C\ngrey\n--theme\n/usr/share/icons/Papirus Dark\n"
    );
}

#[test]
fn user_dirs_adopt_legacy_and_keep_nonempty_conflicts_and_external_paths() {
    let external = tempfile::tempdir().unwrap();
    let (_temp, mut installer, fake) = fixture(Options {
        configured_dir: Some(external.path().to_path_buf()),
        ..Default::default()
    });
    write(installer.user("Pictures/Wallpapers/kept.jpg"), "wallpaper");
    write(installer.user("Videos/clip.mp4"), "clip");
    fs::create_dir(installer.user("videos")).unwrap();
    fs::create_dir(installer.user("Music")).unwrap();
    installer.setup_user_dirs().unwrap();
    assert!(external.path().is_dir());
    assert!(!installer.user("Pictures").exists());
    assert!(!installer.user("Music").exists());
    assert_eq!(
        fs::read_to_string(installer.user("pictures/wallpapers/kept.jpg")).unwrap(),
        "wallpaper"
    );
    assert!(installer.user("Videos/clip.mp4").exists());
    for dir in [
        "desktop",
        "documents",
        "downloads",
        "music",
        "projects",
        "public",
        "templates",
    ] {
        assert!(installer.user(dir).is_dir(), "{dir}");
    }
    for (name, dir) in [("PICTURES", "pictures"), ("DOWNLOAD", "downloads")] {
        assert!(called(
            &fake,
            "xdg-user-dirs-update",
            &["--set", name, installer.user(dir).to_str().unwrap()]
        ));
    }
}

#[test]
fn lazyvim_clones_once_backs_up_old_settings_and_removes_git_metadata() {
    let (_temp, mut installer, fake) = fixture(Options::default());
    let config = installer.user(".config/nvim");
    write(config.join("init.lua"), "old settings");
    installer.setup_lazyvim().unwrap();
    let lazy = config.join("lua/config/lazy.lua");
    assert!(lazy.is_file());
    assert!(!config.join(".git").exists());
    assert_eq!(
        fs::read_to_string(
            installer
                .backup
                .clone()
                .unwrap()
                .join(".config/nvim/init.lua")
        )
        .unwrap(),
        "old settings"
    );
    fs::write(&lazy, "-- customized\nreturn {'LazyVim/LazyVim'}").unwrap();
    installer.setup_lazyvim().unwrap();
    assert!(
        fs::read_to_string(lazy)
            .unwrap()
            .starts_with("-- customized")
    );
    assert_eq!(
        fake.borrow()
            .log
            .iter()
            .filter(|call| call.starts_with("git "))
            .count(),
        1
    );
}

#[test]
fn failed_or_incomplete_lazyvim_clone_keeps_previous_config_and_cleans_stage() {
    for clone_fails in [false, true] {
        let (_temp, mut installer, _) = fixture(Options {
            clone_fails,
            clone_incomplete: !clone_fails,
            ..Default::default()
        });
        let old = installer.user(".config/nvim/init.lua");
        write(old.clone(), "old settings");
        assert!(installer.setup_lazyvim().is_err());
        assert_eq!(fs::read_to_string(old).unwrap(), "old settings");
        assert_eq!(fs::read_dir(installer.user(".config")).unwrap().count(), 1);
    }
}

#[test]
fn default_browser_updates_mime_defaults_idempotently_and_keeps_other_settings() {
    let (_temp, installer, _) = fixture(Options::default());
    let mime = installer.user(".config/mimeapps.list");
    installer.set_default_browser().unwrap();
    assert!(
        fs::read_to_string(&mime)
            .unwrap()
            .starts_with("[Default Applications]\n")
    );
    write(
        mime.clone(),
        "[Default Applications]\nx-scheme-handler/claude-cli=claude-code-url-handler.desktop\ntext/html=firefox.desktop\n\n[Added Associations]\nimage/png=feh.desktop;\n",
    );
    installer.set_default_browser().unwrap();
    let once = fs::read_to_string(&mime).unwrap();
    installer.set_default_browser().unwrap();
    assert_eq!(fs::read_to_string(mime).unwrap(), once);
    let (defaults, added) = once.split_once("[Added Associations]").unwrap();
    assert!(added.contains("image/png=feh.desktop;"));
    assert!(defaults.contains("x-scheme-handler/claude-cli=claude-code-url-handler.desktop"));
    assert!(!defaults.contains("firefox.desktop"));
    for mime in [
        "text/html",
        "x-scheme-handler/http",
        "x-scheme-handler/https",
    ] {
        assert_eq!(
            defaults
                .lines()
                .filter(|line| *line == format!("{mime}=brave-browser.desktop;"))
                .count(),
            1
        );
    }
}

#[test]
fn default_browser_keeps_original_mimeapps_after_read_error() {
    let (_temp, installer, _) = fixture(Options::default());
    let mime = installer.user(".config/mimeapps.list");
    fs::create_dir_all(mime.parent().unwrap()).unwrap();
    let original = b"[Default Applications]\ntext/html=firefox.desktop;\n\xff";
    fs::write(&mime, original).unwrap();
    assert!(installer.set_default_browser().is_err());
    assert_eq!(fs::read(mime).unwrap(), original);
}

#[test]
fn bluetooth_pairing_failure_allows_service_and_audio_config_installation() {
    let (temp, mut installer, fake) = fixture(Options {
        pairing_fails: true,
        ..Default::default()
    });
    let external = temp.path().join("external-systemd");
    write(
        external.join("user/hype-auto-power-profile.service"),
        "old service",
    );
    fs::create_dir(installer.user(".config")).unwrap();
    symlink(&external, installer.user(".config/systemd")).unwrap();
    installer.setup_desktop_integrations().unwrap();
    assert!(called(
        &fake,
        "gsettings",
        &["set", "org.blueman.general", "notification-daemon", "false"]
    ));
    assert_eq!(
        fs::read_to_string(external.join("user/hype-auto-power-profile.service")).unwrap(),
        "old service"
    );
    let wants = installer.user(
        ".config/systemd/user/graphical-session.target.wants/hype-auto-power-profile.service",
    );
    assert_eq!(
        fs::read_link(&wants).unwrap(),
        Path::new("../hype-auto-power-profile.service")
    );
    assert_eq!(fs::read_to_string(wants).unwrap(), "new service");
    assert_eq!(
        fs::read_to_string(
            installer.user(".config/wireplumber/wireplumber.conf.d/60-hype-niri-audio.conf")
        )
        .unwrap(),
        "new audio configuration"
    );
    assert_eq!(
        fs::read_link(installer.user(".config/systemd/user/localsearch-3.service")).unwrap(),
        Path::new("/dev/null")
    );
    assert!(!called(&fake, "systemctl", &["--user", "daemon-reload"]));
}

#[test]
fn indexer_unmask_survives_later_installs() {
    let (_temp, mut installer, _) = fixture(Options::default());
    installer.setup_desktop_integrations().unwrap();
    let unit = installer.user(".config/systemd/user/localsearch-3.service");
    assert_eq!(fs::read_link(&unit).unwrap(), Path::new("/dev/null"));
    fs::remove_file(&unit).unwrap();
    installer.setup_desktop_integrations().unwrap();
    assert!(fs::symlink_metadata(unit).is_err());
}

#[test]
fn indexer_mask_keeps_an_existing_user_unit() {
    let (_temp, mut installer, _) = fixture(Options::default());
    let unit = installer.user(".config/systemd/user/localsearch-3.service");
    fs::create_dir_all(unit.parent().unwrap()).unwrap();
    symlink("/usr/lib/systemd/user/localsearch-3.service", &unit).unwrap();
    installer.setup_desktop_integrations().unwrap();
    installer.setup_desktop_integrations().unwrap();
    assert_eq!(
        fs::read_link(unit).unwrap(),
        Path::new("/usr/lib/systemd/user/localsearch-3.service")
    );
}

#[test]
fn blueman_cleanup_removes_old_wrappers_and_keeps_user_overrides() {
    let (_temp, mut installer, fake) = fixture(Options {
        manager_running: true,
        ..Default::default()
    });
    let entry = installer.user(".local/share/applications/blueman-manager.desktop");
    let dropin = installer.user(".config/systemd/user/blueman-manager.service.d");
    write(
        entry.clone(),
        "[Desktop Entry]\nExec=/usr/bin/python3 \"/some/path/.config/scripts/blueman-manager.py\"\n",
    );
    write(
        dropin.join("hype-niri.conf"),
        "[Service]\nExecStart=\nExecStart=/usr/bin/python3 %h/.config/scripts/blueman-manager.py\n",
    );
    let applet = installer.user(".config/systemd/user/blueman-applet.service.d/hype-niri.conf");
    write(
        applet.clone(),
        "[Service]\nEnvironment=GTK3_MODULES=%h/.config/scripts/libhype_blueman_keys.so\n",
    );
    installer.optional_groups = Some(Vec::new());
    installer.setup_desktop_integrations().unwrap();
    assert!(!entry.exists());
    assert!(!dropin.join("hype-niri.conf").exists());
    assert!(!applet.exists());
    assert!(!called(
        &fake,
        "gsettings",
        &["set", "org.blueman.general", "notification-daemon", "false"]
    ));
    assert!(called(&fake, "systemctl", &["--user", "daemon-reload"]));
    let custom = "[Desktop Entry]\nExec=blueman-manager --custom\n";
    write(entry.clone(), custom);
    write(dropin.join("hype-niri.conf"), "installer override");
    write(dropin.join("mine.conf"), "custom override");
    installer.configure_blueman_wrapper().unwrap();
    assert_eq!(fs::read_to_string(entry).unwrap(), custom);
    assert_eq!(fs::read_dir(&dropin).unwrap().count(), 2);
    assert_eq!(
        fs::read_to_string(dropin.join("mine.conf")).unwrap(),
        "custom override"
    );
}

#[test]
fn existing_blueman_gains_native_escape_when_extra_is_skipped() {
    let (_temp, mut installer, _) = fixture(Options::default());
    installer.optional_groups = Some(Vec::new());
    write(
        installer.system("/usr/share/applications/blueman-manager.desktop"),
        "[Desktop Entry]\nName=Bluetooth Manager\nExec=blueman-manager\n",
    );
    write(
        installer.user(".config/scripts").join(BLUEMAN_KEYS),
        "module",
    );
    let user_entry = installer.user(".local/share/applications/blueman-manager.desktop");
    write(
        user_entry.clone(),
        "[Desktop Entry]\nName=My Bluetooth\nExec=/usr/bin/python3 \"/some/path/.config/scripts/blueman-manager.py\"\n",
    );
    installer.setup_desktop_integrations().unwrap();
    let entry =
        fs::read_to_string(installer.user(".local/share/applications/blueman-manager.desktop"))
            .unwrap();
    assert!(entry.contains("Name=My Bluetooth"));
    assert!(entry.contains("/.config/scripts/hype-control\" blueman-manager"));
    assert!(!entry.contains("python3"));
    let dropin = installer.user(".config/systemd/user/blueman-manager.service.d/hype-niri.conf");
    assert!(
        fs::read_to_string(dropin)
            .unwrap()
            .contains("%h/.config/scripts/hype-control blueman-manager")
    );
    let applet = installer.user(".config/systemd/user/blueman-applet.service.d/hype-niri.conf");
    assert_eq!(
        fs::read_to_string(applet).unwrap(),
        format!("[Service]\nEnvironment=GTK3_MODULES=%h/.config/scripts/{BLUEMAN_KEYS}\n")
    );
}

#[test]
fn updater_rebuilds_and_replaces_its_registered_binary() {
    let (_temp, installer, fake) = fixture(Options::default());
    let first = installer.home.join("previous-installer");
    write(first.clone(), "previous executable");
    let launcher = installer.publish_cli(&first).unwrap();
    installer.refresh_cli().unwrap();
    assert_eq!(fs::read_to_string(launcher).unwrap(), "staged executable");
    assert!(fake.borrow().log.iter().any(|call| {
        call.starts_with("cargo build ") && call.contains(" --package hype-install ")
    }));
}

#[test]
fn updater_keeps_the_previous_binary_if_the_new_build_fails() {
    let (_temp, installer, _) = fixture(Options {
        build_fails: true,
        ..Default::default()
    });
    let first = installer.home.join("previous-installer");
    write(first.clone(), "previous executable");
    let launcher = installer.publish_cli(&first).unwrap();
    assert!(installer.refresh_cli().is_err());
    assert_eq!(fs::read_to_string(launcher).unwrap(), "previous executable");
}

#[test]
fn stale_audio_service_removes_legacy_links_without_touching_sources() {
    for manager_running in [false, true] {
        let (temp, installer, fake) = fixture(Options {
            manager_running,
            ..Default::default()
        });
        let external = temp.path().join("external-legacy.service");
        write(
            external.clone(),
            "[Service]\nExecStart=%h/.config/waybar/scripts/audio-jack-switch.sh\n",
        );
        let unit = installer.user(".config/systemd/user/audio-jack-switch.service");
        fs::create_dir_all(unit.parent().unwrap()).unwrap();
        symlink(&external, &unit).unwrap();
        let wants =
            installer.user(".config/systemd/user/default.target.wants/audio-jack-switch.service");
        fs::create_dir_all(wants.parent().unwrap()).unwrap();
        symlink("../audio-jack-switch.service", &wants).unwrap();
        installer.remove_stale_audio_service().unwrap();
        assert!(!unit.is_symlink());
        assert!(external.is_file());
        if manager_running {
            assert!(called(
                &fake,
                "systemctl",
                &["--user", "disable", "--now", "audio-jack-switch.service"]
            ));
        } else {
            assert!(!wants.is_symlink());
        }
    }
}

#[test]
fn audio_cleanup_leaves_working_units_and_other_commands() {
    for (command, script_mode) in [
        (
            "ExecStart=%h/.config/waybar/scripts/audio-jack-switch.sh",
            Some(0o755),
        ),
        (
            "ExecStart=%h/.config/waybar/scripts/audio-jack-switch.sh",
            Some(0o644),
        ),
        (
            "ExecStart=%h/xconfig/waybar/scripts/audio-jack-switchXsh",
            None,
        ),
    ] {
        let (_temp, installer, fake) = fixture(Options {
            manager_running: true,
            ..Default::default()
        });
        let unit = installer.user(".config/systemd/user/audio-jack-switch.service");
        write(unit.clone(), command);
        if let Some(mode) = script_mode {
            let script = installer.user(".config/waybar/scripts/audio-jack-switch.sh");
            write(script.clone(), "existing script");
            fs::set_permissions(script, fs::Permissions::from_mode(mode)).unwrap();
        }
        installer.remove_stale_audio_service().unwrap();
        assert_eq!(fs::read_to_string(unit).unwrap(), command);
        assert!(fake.borrow().log.is_empty());
    }
}

#[test]
fn blueman_connection_alerts_move_to_notifications_without_overriding_user_choice() {
    for (bluetooth, current, expected) in [
        (false, "@as []", Some("['!ConnectionNotifier']")),
        (false, "['Foo']", Some("['Foo', '!ConnectionNotifier']")),
        (false, "['!ConnectionNotifier']", None),
        (false, "['ConnectionNotifier']", None),
        (
            true,
            "@as []",
            Some("['!ConnectionNotifier', '!StatusIcon', '!ShowConnected']"),
        ),
        (
            true,
            "['StatusIcon', 'ShowConnected']",
            Some("['StatusIcon', 'ShowConnected', '!ConnectionNotifier']"),
        ),
    ] {
        let (_temp, mut installer, fake) = fixture(Options {
            blueman_plugins: current.into(),
            ..Default::default()
        });
        installer.optional_groups = Some(if bluetooth {
            vec!["bluetooth".into()]
        } else {
            Vec::new()
        });
        installer.setup_desktop_integrations().unwrap();
        let set = |value: &str| {
            called(
                &fake,
                "gsettings",
                &["set", "org.blueman.general", "plugin-list", value],
            )
        };
        if let Some(value) = expected {
            assert!(set(value));
        } else {
            assert!(!fake.borrow().log.iter().any(|call| {
                let words: Vec<_> = call.split(' ').collect();
                words.get(3) == Some(&"plugin-list") && words.get(1) == Some(&"set")
            }));
        }
    }
}

#[test]
fn tracker_indexing_preserves_user_exclusions_and_appends_only_missing_entries() {
    let wanted = "'node_modules', '.venv', 'venv', 'miniconda3', '__pycache__', 'target', '.mypy_cache', '.pytest_cache', '.ruff_cache'";
    let all = format!("['po', {wanted}]");
    let from_empty = format!("[{wanted}]");
    let from_partial = format!("['po', 'venv', {}]", wanted.replacen("'venv', ", "", 1));
    for (current, expected) in [
        ("@as []", Some(from_empty.as_str())),
        ("['po', 'venv']", Some(from_partial.as_str())),
        (all.as_str(), None),
        ("", None),
    ] {
        let (_temp, installer, fake) = fixture(Options {
            tracker_list: current.into(),
            ..Default::default()
        });
        installer.configure_file_indexing().unwrap();
        let calls = fake.borrow();
        let writes: Vec<_> = calls
            .log
            .iter()
            .filter(|call| call.split(' ').nth(1) == Some("set"))
            .collect();
        if let Some(value) = expected {
            assert_eq!(writes.len(), 1);
            assert_eq!(
                *writes[0],
                format!(
                    "gsettings set org.freedesktop.Tracker3.Miner.Files ignored-directories {value}"
                )
            );
        } else {
            assert!(writes.is_empty());
        }
    }
}

#[test]
fn core_selection_skips_optional_app_setup_and_persists_empty_tray_policy() {
    let (_temp, mut installer, fake) = fixture(Options::default());
    installer.optional_groups = Some(Vec::new());
    installer.setup_lazyvim().unwrap();
    installer.setup_desktop_integrations().unwrap();
    assert!(!installer.user(".config/nvim").exists());
    assert!(!installer.user(".config/mimeapps.list").exists());
    assert!(!called(
        &fake,
        "gsettings",
        &["set", "org.blueman.general", "notification-daemon", "false"]
    ));
    installer.copy_configs().unwrap();
    assert_eq!(
        fs::read(installer.user(".config/hype-niri/optional-groups")).unwrap(),
        b""
    );
    let waybar = fs::read_to_string(installer.user(".config/waybar/config.jsonc")).unwrap();
    assert!(!waybar.contains("warp") && !waybar.contains("stealth"));
    assert_eq!(
        installer
            .user(".config/hype-niri/optional-groups")
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    installer.setup_gtk().unwrap();
    assert!(
        fs::read_to_string(installer.user(".config/gtk-4.0/settings.ini"))
            .unwrap()
            .contains("gtk-cursor-theme-name=Adwaita\n")
    );
    assert_eq!(
        fs::read_to_string(installer.user(".config/gtk-3.0/gtk.css")).unwrap(),
        "dialog {}"
    );
}

#[test]
fn selected_firefox_sets_firefox_defaults_and_persists_selected_groups() {
    let (_temp, mut installer, _) = fixture(Options::default());
    installer.optional_groups = Some(vec!["browser-firefox".into(), "bluetooth".into()]);
    installer.set_default_browser().unwrap();
    let defaults = fs::read_to_string(installer.user(".config/mimeapps.list")).unwrap();
    assert!(defaults.contains("text/html=firefox.desktop;"));
    assert!(!defaults.contains("brave"));
    installer.copy_configs().unwrap();
    assert_eq!(
        fs::read_to_string(installer.user(".config/hype-niri/optional-groups")).unwrap(),
        "browser-firefox\nbluetooth\n"
    );
}

#[test]
fn selected_indicators_are_added_to_the_staged_waybar_group() {
    let (_temp, mut installer, _) = fixture(Options::default());
    installer.optional_groups = Some(vec!["warp".into(), "stealth".into(), "bluetooth".into()]);
    installer.copy_configs().unwrap();
    assert!(
        fs::read_to_string(installer.user(".config/waybar/config.jsonc"))
            .unwrap()
            .contains(
                "\"modules\": [\"custom/hotspot\", \"tray\", \"bluetooth\", \"image#stealth\"]"
            )
    );
}

#[test]
fn repository_waybar_template_has_the_connectivity_group_the_installer_rewrites() {
    assert!(include_str!("../../../config/waybar/config.jsonc").contains(WAYBAR_CONNECTIVITY));
}

#[test]
fn package_phase_selection_can_be_saved_for_later_manual_phases() {
    let (_temp, mut installer, _fake) = fixture(Options::default());
    installer.optional_groups = Some(vec!["bluetooth".into(), "editor-neovim".into()]);
    installer.save_optional_groups().unwrap();
    let path = installer.user(".config/hype-niri/optional-groups");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "bluetooth\neditor-neovim\n"
    );
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    installer.optional_groups = Some(Vec::new());
    installer.save_optional_groups().unwrap();
    assert!(fs::read_to_string(path).unwrap().is_empty());
}

#[test]
fn optional_cursor_theme_is_applied_only_when_selected() {
    let (_temp, mut installer, _) = fixture(Options::default());
    fs::write(
        installer.source.join("config/niri/config.kdl"),
        "cursor {\n    xcursor-theme \"Adwaita\"\n}\n",
    )
    .unwrap();
    installer.optional_groups = Some(vec!["theme-extras".into()]);
    installer.copy_configs().unwrap();
    assert!(
        fs::read_to_string(installer.user(".config/niri/config.kdl"))
            .unwrap()
            .contains("xcursor-theme \"Bibata-Modern-Ice\"")
    );
    installer.optional_groups = Some(Vec::new());
    installer.copy_configs().unwrap();
    assert!(
        fs::read_to_string(installer.user(".config/niri/config.kdl"))
            .unwrap()
            .contains("xcursor-theme \"Adwaita\"")
    );
}

#[test]
fn user_icon_theme_index_follows_the_installed_papirus() {
    let (_temp, installer, _) = fixture(Options::default());
    let index = installer.user(".local/share/icons/Papirus-Dark/index.theme");
    installer.setup_tray_icons().unwrap();
    assert_eq!(fs::read_to_string(&index).unwrap(), "Papirus Dark");
    write(
        installer.system("/usr/share/icons/Papirus-Dark/index.theme"),
        "Papirus Dark with new directories",
    );
    installer.setup_tray_icons().unwrap();
    assert_eq!(
        fs::read_to_string(index).unwrap(),
        "Papirus Dark with new directories"
    );
}

#[test]
fn login_shell_comes_from_passwd_and_a_decline_is_remembered() {
    for (shell, decline, changed) in [
        ("/usr/bin/zsh", false, false),
        ("/bin/bash", false, true),
        ("/bin/bash", true, false),
    ] {
        let (_temp, mut installer, fake) = fixture(Options {
            login_shell: shell,
            decline,
            ..Default::default()
        });
        installer.setup_shell().unwrap();
        let chsh = ["chsh", "-s", "/usr/bin/zsh", "user"];
        assert_eq!(called(&fake, "sudo", &chsh), changed, "{shell} {decline}");
        let asked = fake
            .borrow()
            .prompts
            .iter()
            .any(|prompt| prompt == "Change default shell to zsh?");
        assert_eq!(asked, shell != "/usr/bin/zsh", "{shell} {decline}");
        let marker = installer.user(".config/hype-niri/zsh-declined");
        assert_eq!(marker.exists(), decline, "{shell} {decline}");
    }
    let (_temp, mut installer, fake) = fixture(Options {
        login_shell: "/bin/bash",
        ..Default::default()
    });
    write(installer.user(".config/hype-niri/zsh-declined"), "");
    installer.setup_shell().unwrap();
    assert!(
        !fake
            .borrow()
            .log
            .iter()
            .any(|call| call.starts_with("sudo "))
    );
}

#[test]
fn toolchain_setup_moves_to_zshrc_local_once() {
    let shell = || Options {
        login_shell: "/usr/bin/zsh",
        ..Default::default()
    };
    let (_temp, mut installer, _fake) = fixture(shell());
    write(installer.user(".zshrc"), "plain zshrc");
    installer.setup_shell().unwrap();
    assert!(!installer.user(".zshrc.local").exists());

    for marker in [
        "export PATH=\"$HOME/.bun/bin:$PATH\"",
        "source ~/.bun/_bun",
        "home/",
    ] {
        let (_temp, mut installer, _fake) = fixture(shell());
        let old = marker.replace(
            "home/",
            &format!("{}/miniconda3/bin/conda", installer.home.display()),
        );
        write(installer.user(".zshrc"), &old);
        installer.setup_shell().unwrap();
        let local = installer.user(".zshrc.local");
        assert_eq!(
            fs::read_to_string(&local).unwrap(),
            TOOLCHAIN_SETUP,
            "{old}"
        );
        assert_eq!(
            fs::metadata(&local).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    let (_temp, mut installer, _fake) = fixture(shell());
    fs::create_dir_all(installer.user(".bun")).unwrap();
    installer.setup_shell().unwrap();
    assert_eq!(
        fs::read_to_string(installer.user(".zshrc.local")).unwrap(),
        TOOLCHAIN_SETUP
    );

    let (_temp, mut installer, fake) = fixture(shell());
    fs::create_dir_all(installer.user(".bun")).unwrap();
    write(installer.user(".zshrc.local"), "alias ll='ls -l'\n");
    installer.setup_shell().unwrap();
    assert_eq!(
        fs::read_to_string(installer.user(".zshrc.local")).unwrap(),
        "alias ll='ls -l'\n"
    );
    assert!(fake.borrow().messages.iter().any(|(message, _)| {
        message.starts_with("~/.zshrc.local does not set up") && message.ends_with(TOOLCHAIN_SETUP)
    }));
    fake.borrow_mut().messages.clear();
    write(installer.user(".zshrc.local"), TOOLCHAIN_SETUP);
    installer.setup_shell().unwrap();
    assert!(
        fake.borrow()
            .messages
            .iter()
            .all(|(message, _)| !message.contains(".zshrc.local"))
    );
}

#[test]
fn busy_cargo_cache_waits_through_the_runner() {
    let (_temp, installer, fake) = fixture(Options::default());
    let (target, lease) = installer
        .cargo_cache(".cache/hype-niri/cargo-target")
        .unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        drop(lease);
    });
    installer
        .cargo_cache(".cache/hype-niri/cargo-target")
        .unwrap();
    release.join().unwrap();
    let lock = target.join(CACHE_LOCK);
    assert!(called(&fake, "flock", &[lock.to_str().unwrap(), "true"]));
}

#[test]
fn failed_display_scale_is_reported() {
    let (_temp, mut installer, fake) = fixture(Options::default());
    installer.copy_configs().unwrap();
    assert!(
        fake.borrow()
            .messages
            .iter()
            .any(|(message, _)| message.starts_with("Could not set the display scale"))
    );
}

#[test]
fn file_uri_percent_encodes_the_path() {
    assert_eq!(
        file_uri(Path::new("/home/u/hype-niri/.folder.svg")),
        "file:///home/u/hype-niri/.folder.svg"
    );
    assert_eq!(
        file_uri(Path::new("/home/a b/x%y/é")),
        "file:///home/a%20b/x%25y/%C3%A9"
    );
}

#[test]
fn hype_niri_folder_gets_the_octopus_icon() {
    let (_temp, mut installer, fake) = fixture(Options::default());
    let folder = installer.user("hype-niri");
    fs::create_dir(&folder).unwrap();
    let icon = folder.join(".folder.svg");
    let uri = file_uri(&icon);
    for _ in 0..2 {
        fake.borrow_mut().log.clear();
        installer.setup_gtk().unwrap();
        assert_eq!(fs::read_to_string(&icon).unwrap(), "octopus folder");
        assert_eq!(
            fs::metadata(&icon).unwrap().permissions().mode() & 0o777,
            0o644
        );
        assert!(called(
            &fake,
            "gio",
            &[
                "set",
                folder.to_str().unwrap(),
                "metadata::custom-icon",
                &uri
            ]
        ));
    }
}

#[test]
fn missing_hype_niri_folder_gets_no_icon() {
    let (_temp, mut installer, fake) = fixture(Options::default());
    installer.setup_gtk().unwrap();
    assert!(!installer.user("hype-niri").exists());
    assert!(
        !fake
            .borrow()
            .log
            .iter()
            .any(|call| call.starts_with("gio "))
    );
}

#[test]
fn symlinked_hype_niri_folder_is_left_alone() {
    let (temp, mut installer, fake) = fixture(Options::default());
    let elsewhere = temp.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    symlink(&elsewhere, installer.user("hype-niri")).unwrap();
    installer.setup_gtk().unwrap();
    assert!(!elsewhere.join(".folder.svg").exists());
    assert!(
        !fake
            .borrow()
            .log
            .iter()
            .any(|call| call.starts_with("gio "))
    );
}

#[test]
fn folder_icon_failure_only_warns() {
    let warned = |fake: &Rc<RefCell<Calls>>| {
        fake.borrow().messages.iter().any(|(message, warning)| {
            *warning && message == "Could not set the ~/hype-niri folder icon."
        })
    };
    let (_temp, mut installer, fake) = fixture(Options {
        gio_fails: true,
        ..Options::default()
    });
    fs::create_dir(installer.user("hype-niri")).unwrap();
    installer.setup_gtk().unwrap();
    assert!(warned(&fake));

    let (_temp, mut installer, fake) = fixture(Options::default());
    fs::create_dir(installer.user("hype-niri")).unwrap();
    fake.borrow_mut().unavailable.push("gio".into());
    installer.setup_gtk().unwrap();
    assert!(warned(&fake));
    assert!(
        !fake
            .borrow()
            .log
            .iter()
            .any(|call| call.starts_with("gio "))
    );
}
