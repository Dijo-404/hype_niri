use crate::{Installer, Result, core::InstallLock, effective_uid, error, executable};
use std::{
    ffi::CString,
    fs::{self, File, FileTimes, Metadata, Permissions},
    io::{self, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink},
    },
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use tempfile::{Builder, NamedTempFile};

pub(crate) const DESKTOP_PROGRAMS: &[&str] = &["hype-notch", "hype-control", "hype-status"];
pub(crate) const BLUEMAN_KEYS: &str = "libhype_blueman_keys.so";
pub(crate) const WATCHER_UNITS: &[&str] = &[
    "systemd/user/hype-sleep-watch.service",
    "systemd/user/hype-clipboard-watch.service",
];
const PAPIRUS_FOLDERS: &str = "umask 022 && exec papirus-folders \"$@\"";
const REPOSITORY: &str = "https://github.com/Dijo-404/hype_niri.git";
const CACHE_LOCK: &str = "hype-install.lock";

pub(crate) const TRAY_ICONS: &[&str] = &[
    "blueman-tray",
    "blueman-disabled",
    "blueman-active",
    "nm-signal-00",
    "nm-signal-25",
    "nm-signal-50",
    "nm-signal-75",
    "nm-signal-100",
    "nm-no-connection",
];
const DESKTOP_DIRS: &[&str] = &[
    "scripts",
    "niri",
    "waybar",
    "alacritty",
    "mako",
    "fastfetch",
    "hypr",
];
const LEGACY_CONTROLS: &[&str] = &[
    "temperature-control",
    "brightness-control",
    "volume-control",
    "mic-control",
    "power-profile",
    "caffeine-control",
    "display-scale",
    "monitor-refresh",
    "opacity-toggle",
    "hotspot",
    "open-drives",
    "copilot-shortcut",
    "copilot-display",
    "prepare-sleep",
    "suspend-now",
    "lock-dim",
    "wallpaper",
    "lock",
    "lock-screen",
    "fullscreen-toggle",
    "menu-toggle",
    "password-prompt",
    "power-menu",
    "power-menu-action",
    "start-tray-applets",
    "start-waybar",
    "stealth-indicator",
];
const XDG_USER_DIRS: &[(&str, &str, &str)] = &[
    ("DESKTOP", "desktop", "Desktop"),
    ("DOWNLOAD", "downloads", "Downloads"),
    ("TEMPLATES", "templates", "Templates"),
    ("PUBLICSHARE", "public", "Public"),
    ("DOCUMENTS", "documents", "Documents"),
    ("MUSIC", "music", "Music"),
    ("PICTURES", "pictures", "Pictures"),
    ("VIDEOS", "videos", "Videos"),
    ("PROJECTS", "projects", "Projects"),
];
const BROWSER_MIME_TYPES: &[&str] = &[
    "text/html",
    "application/xhtml+xml",
    "x-scheme-handler/http",
    "x-scheme-handler/https",
    "x-scheme-handler/about",
    "x-scheme-handler/unknown",
];
const GTK_THEME: &str = "Adwaita-dark";
const ICON_THEME: &str = "Papirus-Dark";
const CURSOR_SIZE: &str = "24";
const FONT: &str = "JetBrains Mono 10";

// Old user units execute this through Bash until their replacement has been reloaded.
const AUTO_POWER_TRANSITION: &[u8] =
    b"#!/usr/bin/env bash\nexec \"${BASH_SOURCE[0]%/*}/hype-control\" auto-power-profile \"$@\"\n";
// A running bar or custom config can retain old command paths after disk configuration changes.
const WAYBAR_COMPATIBILITY: &[&str] = &[
    "brightness-control",
    "caffeine-control",
    "hotspot",
    "menu-toggle",
    "mic-control",
    "power-menu",
    "power-menu-action",
    "power-profile",
    "stealth-indicator",
    "temperature-control",
    "volume-control",
];
const WAYBAR_CONNECTIVITY: &str = "\"modules\": [\"custom/hotspot\", \"tray\"]";
const TOOLCHAINS: &[&str] = &[
    "miniconda3",
    ".local/bin/env",
    ".opencode/bin",
    ".npm-global/bin",
    ".local/opt/node/bin",
    ".bun",
];
const TOOLCHAIN_SETUP: &str = r#"if [ -d "$HOME/miniconda3" ]; then
    __conda_setup="$("$HOME/miniconda3/bin/conda" 'shell.zsh' 'hook' 2> /dev/null)"
    if [ $? -eq 0 ]; then
        eval "$__conda_setup"
    elif [ -f "$HOME/miniconda3/etc/profile.d/conda.sh" ]; then
        . "$HOME/miniconda3/etc/profile.d/conda.sh"
    else
        export PATH="$HOME/miniconda3/bin:$PATH"
    fi
    unset __conda_setup
fi

[[ -f "$HOME/.local/bin/env" ]] && . "$HOME/.local/bin/env"
[[ -d "$HOME/.opencode/bin" ]] && export PATH="$HOME/.opencode/bin:$PATH"
[[ -d "$HOME/.npm-global/bin" ]] && export PATH="$HOME/.npm-global/bin:$PATH"
[[ -d "$HOME/.local/opt/node/bin" ]] && export PATH="$PATH:$HOME/.local/opt/node/bin"

if [[ -d "$HOME/.bun" ]]; then
    export BUN_INSTALL="$HOME/.bun"
    export PATH="$BUN_INSTALL/bin:$PATH"
    [ -s "$HOME/.bun/_bun" ] && source "$HOME/.bun/_bun"
fi
"#;

impl Installer {
    fn managed_directory(&self) -> Result<PathBuf> {
        let directory = self.prepare_user_directory("hype-niri")?;
        let entry = fs::symlink_metadata(&directory)?;
        if !entry.is_dir() || entry.uid() != effective_uid() {
            return Err(error(format!(
                "Expected an owned directory at {}",
                directory.display()
            )));
        }
        Ok(directory)
    }

    pub fn prepare_managed_source(&mut self, refresh: bool) -> Result<InstallLock> {
        let directory = self.managed_directory()?;
        let lock = InstallLock::lock_source(&directory)?;
        let checkout = directory.join("source");
        if let Some(entry) = metadata(&checkout)? {
            if !entry.is_dir() || !metadata(&checkout.join(".git"))?.is_some_and(|git| git.is_dir())
            {
                return Err(error(format!(
                    "Expected a Git checkout at {}",
                    checkout.display()
                )));
            }
            if refresh {
                self.command(
                    "git",
                    &[
                        "-C",
                        path_arg(&checkout)?,
                        "pull",
                        "--ff-only",
                        "--",
                        REPOSITORY,
                        "main",
                    ],
                )?;
            }
        } else {
            let staging = Builder::new().prefix(".source.").tempdir_in(&directory)?;
            let staged = staging.path().join("source");
            self.command(
                "git",
                &[
                    "clone",
                    "--depth",
                    "1",
                    "--branch",
                    "main",
                    "--single-branch",
                    "--progress",
                    "--",
                    REPOSITORY,
                    path_arg(&staged)?,
                ],
            )?;
            fs::rename(staged, &checkout)?;
        }
        self.source = checkout;
        Ok(lock)
    }

    pub fn publish_cli(&self, binary: &Path) -> Result<PathBuf> {
        let launcher = self.user("bin/hype");
        let home = self.home.canonicalize()?;
        let installed = home.join("hype-niri/hype-install");
        let registered = match metadata(&launcher)? {
            None => false,
            Some(entry) if entry.is_symlink() && fs::read_link(&launcher)? == installed => true,
            Some(_) => {
                return Err(error(format!(
                    "Another command already uses {}",
                    launcher.display()
                )));
            }
        };
        self.managed_directory()?;
        self.prepare_user_directory("bin")?;
        copy_regular(binary, &installed, Some(0o755), true)?;
        if !registered {
            symlink(&installed, &launcher)?;
        }
        let legacy = self.user(".local/bin/hype");
        if metadata(&legacy)?.is_some_and(|entry| entry.is_symlink())
            && fs::read_link(&legacy)? == home.join(".local/share/hype-niri/hype-install")
        {
            write_symlink(&installed, &legacy)?;
        }
        Ok(launcher)
    }

    pub fn refresh_cli(&self) -> Result<()> {
        let launcher = self
            .build_rust(
                &["--package", "hype-install", "--bin", "hype-install"],
                &["hype-install"],
                "--help",
            )
            .and_then(|build| self.publish_cli(&build.path().join("hype-install")))
            .map_err(|cause| {
                error(format!(
                    "Desktop files were applied. Could not refresh the installed Hype CLI: {cause}"
                ))
            })?;
        self.note(format_args!("Refreshed {}", launcher.display()));
        Ok(())
    }

    pub fn relaunch_from_source(&mut self, args: &[String]) -> Result<()> {
        use std::os::unix::process::CommandExt;
        let _lock = self.prepare_managed_source(true)?;
        self.note(format_args!(
            "Building the installer from ~/hype-niri/source"
        ));
        let build = self.build_rust(
            &["--package", "hype-install", "--bin", "hype-install"],
            &["hype-install"],
            "--help",
        )?;
        let launcher = self.publish_cli(&build.path().join("hype-install"))?;
        Err(std::process::Command::new(launcher)
            .arg("--source")
            .arg(&self.source)
            .args(args)
            .env("HYPE_NIRI_BOOTSTRAP_SOURCE", "main")
            .exec()
            .into())
    }

    pub fn backup_configs(&mut self) -> Result<()> {
        let targets = [
            ".zshrc",
            ".p10k.zsh",
            ".config/hype-niri",
            ".config/gtk-3.0",
            ".config/gtk-4.0",
            ".config/autostart",
            ".config/fontconfig",
            ".config/systemd/user",
            ".config/wireplumber",
            ".config/mimeapps.list",
            ".local/share/applications/blueman-manager.desktop",
            ".local/share/icons/Papirus-Dark",
            ".local/share/stealth",
            ".local/share/privacy-shield",
        ]
        .into_iter()
        .map(PathBuf::from)
        .chain(
            DESKTOP_DIRS
                .iter()
                .map(|dir| Path::new(".config").join(dir)),
        );
        let mut existing = Vec::new();
        for target in targets {
            if metadata(&self.home.join(&target))?.is_some() {
                existing.push(target);
            }
        }
        if existing.is_empty() {
            self.note(format_args!("No existing configs to back up"));
            return Ok(());
        }
        if !self.confirm("Back up existing configs before replacing them?")? {
            return Err(error("Backup declined. Existing configs were retained."));
        }

        let backup = self.backup_directory()?;
        for target in existing {
            let destination = backup.join(&target);
            fs::create_dir_all(destination.parent().unwrap())?;
            copy_entry(&self.home.join(&target), &destination, false)
                .map_err(|err| error(format!("Could not back up {}: {err}", target.display())))?;
        }
        self.note(format_args!("Backup saved to {}", backup.display()));
        if let Err(cause) = prune_backups(&self.home, &backup, 3) {
            self.warn(format_args!(
                "Warning: could not remove old backups: {cause}"
            ));
        }
        Ok(())
    }

    fn backup_directory(&mut self) -> Result<PathBuf> {
        if let Some(backup) = &self.backup {
            return Ok(backup.clone());
        }

        let seconds = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let backup = Builder::new()
            .prefix(&format!(".config-backup-{seconds}."))
            .tempdir_in(&self.home)?
            .keep();
        self.backup = Some(backup.clone());
        Ok(backup)
    }

    pub fn build_programs(&mut self) -> Result<PathBuf> {
        if let Some(build) = &self.build_dir {
            return Ok(build.path().to_owned());
        }
        self.note(format_args!("Building native Rust desktop programs"));
        let build = self.build_rust(
            &[
                "--package",
                "hype-notch",
                "--bin",
                "hype-notch",
                "--package",
                "hype-desktop",
                "--bin",
                "hype-control",
                "--bin",
                "hype-status",
                "--package",
                "hype-blueman-keys",
                "--lib",
            ],
            &["hype-notch", "hype-control", "hype-status", BLUEMAN_KEYS],
            "--check",
        )?;
        let release = build.path().to_owned();
        self.build_dir = Some(build);
        Ok(release)
    }

    pub(crate) fn build_stealth(&self) -> Result<tempfile::TempDir> {
        self.build_rust(
            &["--package", "hype-desktop", "--bin", "stealth"],
            &["stealth"],
            "version",
        )
    }

    fn build_rust(
        &self,
        targets: &[&str],
        binaries: &[&str],
        check: &str,
    ) -> Result<tempfile::TempDir> {
        let (target, _lease) = self.cargo_cache(".cache/hype-niri/cargo-target")?;
        let host = self.cargo_host()?;
        let manifest = self.source.join("Cargo.toml");
        let jobs = cargo_jobs_arg();
        // An inherited build.target must not redirect the build away from the binaries we publish.
        let mut args = vec!["build", "--release", "--locked", "--target", &host];
        args.extend(jobs.as_deref());
        args.extend_from_slice(targets);
        args.extend([
            "--manifest-path",
            path_arg(&manifest)?,
            "--target-dir",
            path_arg(&target)?,
        ]);
        let needs = if binaries == ["hype-install"] {
            "rust"
        } else {
            "rust, gtk4, gtk4-layer-shell and libpulse"
        };
        self.command("cargo", &args).map_err(|err| {
            error(format!(
                "Could not build {}: {err}. Check {needs}.",
                binaries.join(", ")
            ))
        })?;
        let release = target.join(host).join("release");
        let staged = Builder::new().prefix("hype-niri-binaries.").tempdir()?;
        // Publish from a private snapshot in case another install reuses the cache.
        for name in binaries {
            let binary = release.join(name);
            let mode = if *name == BLUEMAN_KEYS {
                0o644
            } else {
                self.validate_binary(&binary, check)?;
                0o755
            };
            copy_regular(&binary, &staged.path().join(name), Some(mode), false)?;
        }
        Ok(staged)
    }

    pub(crate) fn cargo_cache(&self, relative: &str) -> Result<(PathBuf, File)> {
        let target = self.prepare_user_directory(relative)?;
        let metadata = fs::symlink_metadata(&target)?;
        if !metadata.is_dir() || metadata.uid() != effective_uid() || metadata.mode() & 0o022 != 0 {
            return Err(error("Unsafe Cargo build cache directory"));
        }
        let lock = target.join(CACHE_LOCK);
        let lease = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&lock)?;
        if !lease.metadata()?.is_file() {
            return Err(error("Unsafe Cargo build cache lock"));
        }
        loop {
            match lease.try_lock() {
                Err(fs::TryLockError::WouldBlock) => {
                    self.note(format_args!("Waiting for another Hype build to finish"));
                    self.command("flock", &[path_arg(&lock)?, "true"])?;
                }
                result => break result?,
            }
        }
        if let Ok(rustc) = self.output("rustc", &["-vV"])
            && rustc.success()
            && rustc.stdout.starts_with("rustc ")
        {
            prune_stale_toolchain(&target, &rustc.stdout)?;
        }
        Ok((target, lease))
    }

    pub(crate) fn cargo_host(&self) -> Result<String> {
        let cargo = self.output("cargo", &["-vV"])?;
        cargo
            .stdout
            .lines()
            .find_map(|line| line.strip_prefix("host: "))
            .filter(|host| {
                cargo.success()
                    && !host.is_empty()
                    && host
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
            })
            .map(str::to_owned)
            .ok_or_else(|| error("Could not determine Cargo's host target"))
    }

    fn validate_binary(&self, path: &Path, check: &str) -> Result<()> {
        if !executable(path) {
            return Err(error(format!(
                "Built program {} is missing or not executable",
                path.display()
            )));
        }
        self.command(path_arg(path)?, &[check]).map_err(|err| {
            error(format!(
                "Built program {} failed validation: {err}",
                path.display()
            ))
        })
    }

    pub fn copy_configs(&mut self) -> Result<()> {
        let release = self.build_programs()?;
        let config = self.user(".config");
        let staging_parent = if metadata(&config)?.is_some_and(|entry| entry.is_dir()) {
            &config
        } else {
            &self.home
        };
        let stage = Builder::new()
            .prefix(".hype-configs.")
            .tempdir_in(staging_parent)?;
        for dir in DESKTOP_DIRS {
            let staged = stage.path().join(dir);
            fs::create_dir(&staged)?;
            if *dir != "scripts" {
                copy_contents(&self.source.join("config").join(dir), &staged, false)
                    .map_err(|err| error(format!("Could not stage {dir}: {err}")))?;
            }

            match *dir {
                "scripts" => {
                    for binary in DESKTOP_PROGRAMS {
                        copy_regular(
                            &release.join(binary),
                            &staged.join(binary),
                            Some(0o755),
                            true,
                        )?;
                    }
                    copy_regular(
                        &release.join(BLUEMAN_KEYS),
                        &staged.join(BLUEMAN_KEYS),
                        Some(0o644),
                        true,
                    )?;
                    for name in WAYBAR_COMPATIBILITY.iter().chain(&["prepare-sleep"]) {
                        symlink("hype-control", staged.join(format!("{name}.sh")))?;
                    }
                    write_file(
                        &staged.join("auto-power-profile.sh"),
                        AUTO_POWER_TRANSITION,
                        0o755,
                    )?;
                    let retired: Vec<_> = LEGACY_CONTROLS
                        .iter()
                        .chain(&["notch", "niri-outputs", "runtime-dir", "warp-indicator"])
                        .map(|name| format!("{name}.sh"))
                        .chain(
                            [
                                "auto-power-profile.py",
                                "blueman-manager.py",
                                "notch.c",
                                "notch.css",
                            ]
                            .map(String::from),
                        )
                        .collect();
                    keep_user_entries(&config.join(dir), &staged, &retired)?;
                }
                "hypr" => keep_user_entries(&config.join(dir), &staged, &[])?,
                "waybar" => {
                    let path = staged.join("config.jsonc");
                    let contents = fs::read_to_string(&path)?;
                    let mut modules = vec!["\"custom/hotspot\"", "\"tray\""];
                    if self.selected("bluetooth") {
                        modules.push("\"bluetooth\"");
                    }
                    if self.selected("stealth") {
                        modules.push("\"image#stealth\"");
                    }
                    if !contents.contains(WAYBAR_CONNECTIVITY) {
                        return Err(error("Waybar connectivity group template is missing"));
                    }
                    write_file(
                        &path,
                        contents
                            .replace(
                                WAYBAR_CONNECTIVITY,
                                &format!("\"modules\": [{}]", modules.join(", ")),
                            )
                            .as_bytes(),
                        0o644,
                    )?;
                }
                "niri" => {
                    if self.selected("theme-extras") {
                        let path = staged.join("config.kdl");
                        let contents = fs::read_to_string(&path)?;
                        write_file(
                            &path,
                            contents
                                .replace(
                                    "xcursor-theme \"Adwaita\"",
                                    "xcursor-theme \"Bibata-Modern-Ice\"",
                                )
                                .as_bytes(),
                            0o644,
                        )?;
                    }
                    for name in ["outputs.kdl", "opacity.kdl"] {
                        let saved = config.join("niri").join(name);
                        match fs::metadata(&saved) {
                            Ok(metadata) if metadata.is_file() => {
                                copy_regular(&saved, &staged.join(name), None, true).map_err(
                                    |err| error(format!("Could not preserve saved {name}: {err}")),
                                )?;
                            }
                            Ok(_) => {}
                            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                            Err(err) => return Err(err.into()),
                        }
                    }
                    let outputs = staged.join("outputs.kdl");
                    if metadata(&outputs)?.is_none() {
                        write_file(&outputs, b"", 0o644)?;
                    }
                }
                _ => {}
            }
        }
        let niri = stage.path().join("niri/config.kdl");
        self.command("niri", &["validate", "-c", path_arg(&niri)?])
            .map_err(|cause| error(format!("Staged Niri configuration is invalid: {cause}")))?;
        let config = self.prepare_user_directory(".config")?;
        publish_config_dirs(stage, &config, DESKTOP_DIRS)?;
        let uid = effective_uid().to_string();
        let _ = self.command("pkill", &["-USR2", "-x", "-U", &uid, "waybar"]);
        self.configure_blueman_wrapper()?;
        for dir in DESKTOP_DIRS {
            self.note(format_args!("Copied {dir} to ~/.config/{dir}"));
        }
        let control = config.join("scripts/hype-control");
        match self.output(path_arg(&control)?, &["display-scale", "--no-reload"]) {
            Ok(scale) if scale.success() => {}
            Ok(scale) => self.warn(format_args!(
                "Could not set the display scale: {}",
                scale.stderr.trim()
            )),
            Err(cause) => self.warn(format_args!("Could not set the display scale: {cause}")),
        }
        self.save_optional_groups()
    }

    fn adopt_user_media(&self) -> Result<()> {
        if fs::symlink_metadata(self.user("Drives")).is_ok_and(|metadata| metadata.is_dir()) {
            adopt_lowercase_dir(self, &self.user("Drives"), &self.user("drives"))?;
        }
        let pictures = self.prepare_user_directory("pictures")?;
        adopt_lowercase_dir(
            self,
            &pictures.join("Screenshots"),
            &pictures.join("screenshots"),
        )?;
        adopt_lowercase_dir(
            self,
            &pictures.join("Wallpapers"),
            &pictures.join("wallpapers"),
        )?;
        let wallpapers = self.prepare_user_directory("pictures/wallpapers")?;
        let source = self.source.join("wallpapers");
        if source.is_dir() {
            copy_contents(&source, &wallpapers, true)?;
        } else {
            self.warn(format_args!("No wallpapers found in source directory"));
        }

        let pointer = self
            .prepare_user_directory(".local/state/niri")?
            .join("current_wallpaper");
        if !pointer.exists() {
            if let Some(wallpaper) = first_wallpaper(&wallpapers)? {
                write_symlink(&wallpaper, &pointer)?;
            } else {
                self.warn(format_args!(
                    "No wallpaper available to seed current_wallpaper"
                ));
            }
        }
        let lock = pointer.with_file_name("lock_wallpaper");
        if metadata(&lock)?.is_none()
            && let Ok(target) = fs::read_link(&pointer)
        {
            write_symlink(&target, &lock)?;
        }
        Ok(())
    }

    pub fn save_optional_groups(&self) -> Result<()> {
        let Some(groups) = &self.optional_groups else {
            return Ok(());
        };
        let directory = self.prepare_user_directory(".config/hype-niri")?;
        let mut contents = groups.join("\n");
        if !contents.is_empty() {
            contents.push('\n');
        }
        write_file(
            &directory.join("optional-groups"),
            contents.as_bytes(),
            0o600,
        )?;
        Ok(())
    }

    pub fn setup_user_dirs(&mut self) -> Result<()> {
        let can_read = self.runner.available("xdg-user-dir");
        let can_set = self.runner.available("xdg-user-dirs-update");
        if can_set {
            self.prepare_user_directory(".config")?;
        }
        for (name, dir, legacy) in XDG_USER_DIRS {
            let target = self.user(dir);
            if can_read
                && let Ok(output) = self.output("xdg-user-dir", &[name])
                && output.success()
            {
                let configured =
                    Path::new(output.stdout.trim_end_matches('\n').trim_end_matches('/'));
                if configured.parent() == Some(self.home.as_path()) {
                    adopt_lowercase_dir(self, configured, &target)?;
                }
            }

            adopt_lowercase_dir(self, &self.user(legacy), &target)?;
            if can_set {
                self.command("xdg-user-dirs-update", &["--set", name, path_arg(&target)?])?;
            }
        }
        if !can_set {
            self.warn(format_args!(
                "xdg-user-dirs-update not found; created lowercase directories"
            ));
        }
        self.adopt_user_media()
    }

    pub fn setup_lazyvim(&mut self) -> Result<()> {
        if !self.selected("editor-neovim") {
            return Ok(());
        }
        let config = self.user(".config/nvim");
        if fs::read_to_string(config.join("lua/config/lazy.lua"))
            .is_ok_and(|contents| contents.contains("LazyVim/LazyVim"))
        {
            self.note(format_args!("Existing LazyVim configuration retained"));
            return Ok(());
        }

        let parent = self.prepare_user_directory(".config")?;
        let stage = Builder::new().prefix(".nvim.").tempdir_in(parent)?;
        let staged = stage.path().join("nvim");
        self.command(
            "git",
            &[
                "clone",
                "--depth",
                "1",
                "https://github.com/LazyVim/starter.git",
                path_arg(&staged)?,
            ],
        )
        .map_err(|err| error(format!("Could not download LazyVim: {err}")))?;
        if !staged.join("init.lua").is_file() || !staged.join("lua/config/lazy.lua").is_file() {
            return Err(error(
                "LazyVim starter is incomplete. Existing Neovim configuration was retained.",
            ));
        }
        remove_entry(&staged.join(".git"))?;

        if metadata(&config)?.is_some() {
            let backup = self.backup_directory()?.join(".config/nvim");
            fs::create_dir_all(backup.parent().unwrap())?;
            copy_entry(&config, &backup, false)?;
            self.note(format_args!(
                "Backed up Neovim configuration to {}",
                backup.display()
            ));
        }
        replace_directory(&staged, &config)?;
        self.note(format_args!(
            "LazyVim installed. Open nvim to download plugins, then run :LazyHealth."
        ));
        Ok(())
    }

    pub fn setup_shell(&mut self) -> Result<()> {
        let plugin = "fzf-tab/fzf-tab.plugin.zsh";
        if self.selected("shell-extras")
            && !self
                .system(&format!("/usr/share/zsh/plugins/{plugin}"))
                .is_file()
            && !self.user(&format!(".zsh/{plugin}")).is_file()
        {
            self.warn(format_args!(
                "fzf-tab not found. Check the shell-extras group in packages/extras.txt."
            ));
        }

        self.keep_toolchains()?;
        for dotfile in [".zshrc", ".p10k.zsh"] {
            copy_regular(
                &self.source.join("config/zsh").join(dotfile),
                &self.user(dotfile),
                None,
                true,
            )?;
        }
        let uid = effective_uid().to_string();
        let account = self.output("getent", &["passwd", &uid])?;
        let fields: Vec<_> = account.stdout.trim_end().split(':').collect();
        let (true, &[name, .., shell]) = (account.success(), &fields[..]) else {
            return Err(error("Could not read the login shell"));
        };
        let declined = self
            .prepare_user_directory(".config/hype-niri")?
            .join("zsh-declined");
        if Path::new(shell)
            .file_name()
            .is_some_and(|name| name == "zsh")
        {
            self.note(format_args!("Zsh is already the default shell"));
        } else if metadata(&declined)?.is_some() {
            self.note(format_args!(
                "Kept the {shell} login shell. Run chsh -s /usr/bin/zsh to switch."
            ));
        } else if self.confirm_explicit("Change default shell to zsh?")? {
            self.command("sudo", &["chsh", "-s", "/usr/bin/zsh", name])?;
            self.note(format_args!(
                "Default shell changed to zsh. Log out and back in for this to take effect."
            ));
        } else {
            write_file(&declined, b"", 0o600)?;
        }
        Ok(())
    }

    fn keep_toolchains(&self) -> Result<()> {
        let local = self.user(".zshrc.local");
        let installed: Vec<_> = TOOLCHAINS
            .iter()
            .filter(|path| self.user(path).exists())
            .collect();
        if metadata(&local)?.is_some() {
            let kept = fs::read_to_string(&local).unwrap_or_default();
            if installed.iter().any(|path| !kept.contains(**path)) {
                self.warn(format_args!(
                    "~/.zshrc.local does not set up every toolchain in your home. Add these lines to it:\n{TOOLCHAIN_SETUP}"
                ));
            }
            return Ok(());
        }
        let old = fs::read_to_string(self.user(".zshrc")).unwrap_or_default();
        let home = format!("{}/", self.home.display());
        let mentioned = TOOLCHAINS.iter().any(|path| {
            ["$HOME/", "~/", &home]
                .iter()
                .any(|prefix| old.contains(&format!("{prefix}{path}")))
        });
        if mentioned || !installed.is_empty() {
            write_file(&local, TOOLCHAIN_SETUP.as_bytes(), 0o644)?;
            self.note(format_args!(
                "Moved the conda, Bun and Node.js setup from ~/.zshrc to ~/.zshrc.local"
            ));
        }
        Ok(())
    }

    pub fn setup_gtk(&mut self) -> Result<()> {
        let theme_extras = self.selected("theme-extras");
        let cursor = if theme_extras {
            "Bibata-Modern-Ice"
        } else {
            "Adwaita"
        };
        let settings_contents = format!(
            "[Settings]\n\
             gtk-theme-name={GTK_THEME}\n\
             gtk-icon-theme-name={ICON_THEME}\n\
             gtk-cursor-theme-name={cursor}\n\
             gtk-cursor-theme-size={CURSOR_SIZE}\n\
             gtk-font-name={FONT}\n\
             gtk-application-prefer-dark-theme=true\n"
        );
        for dir in [".config/gtk-3.0", ".config/gtk-4.0"] {
            let settings = self.prepare_user_directory(dir)?.join("settings.ini");
            write_file(&settings, settings_contents.as_bytes(), 0o644)?;
        }
        copy_regular(
            &self.source.join("config/gtk/gtk.css"),
            &self.user(".config/gtk-3.0/gtk.css"),
            Some(0o644),
            true,
        )?;
        let fonts = self
            .prepare_user_directory(".config/fontconfig/conf.d")?
            .join("60-hype-niri-fonts.conf");
        copy_regular(
            &self
                .source
                .join("config/fontconfig/60-hype-niri-fonts.conf"),
            &fonts,
            Some(0o644),
            true,
        )?;
        if theme_extras {
            let papirus = self.system("/usr/share/icons/Papirus-Dark");
            if !self.runner.available("papirus-folders") {
                self.warn(format_args!(
                    "papirus-folders not found. Install papirus-folders-catppuccin-git to recolor folders."
                ));
            } else if self
                .command(
                    "sh",
                    &[
                        "-c",
                        PAPIRUS_FOLDERS,
                        "sh",
                        "-C",
                        "grey",
                        "--theme",
                        &papirus.to_string_lossy(),
                    ],
                )
                .is_err()
            {
                self.warn(format_args!(
                    "papirus-folders failed. Folder color was unchanged."
                ));
            }
        }
        let caches: Vec<String> = ["Papirus", "Papirus-Dark", "Papirus-Light"]
            .into_iter()
            .map(|theme| self.system(&format!("/usr/share/icons/{theme}/icon-theme.cache")))
            .filter(|cache| fs::metadata(cache).is_ok_and(|m| m.mode() & 0o004 == 0))
            .map(|cache| cache.to_string_lossy().into_owned())
            .collect();
        if !caches.is_empty()
            && self
                .command(
                    "sudo",
                    &[
                        &["chmod", "0644"][..],
                        &caches.iter().map(String::as_str).collect::<Vec<_>>(),
                    ]
                    .concat(),
                )
                .is_err()
        {
            self.warn(format_args!(
                "Could not make the Papirus icon caches readable. GTK apps will scan every icon until they are."
            ));
        }
        self.setup_tray_icons()?;
        self.setup_folder_icon()?;

        let dconf = self.runner.available("dconf");
        if !dconf && !self.runner.available("gsettings") {
            self.warn(format_args!(
                "Neither dconf nor gsettings found. GTK settings.ini files will still apply."
            ));
            return Ok(());
        }
        for (key, value) in [
            ("color-scheme", "prefer-dark"),
            ("gtk-theme", GTK_THEME),
            ("icon-theme", ICON_THEME),
            ("cursor-theme", cursor),
            ("cursor-size", CURSOR_SIZE),
            ("font-name", FONT),
            ("monospace-font-name", FONT),
            ("document-font-name", FONT),
        ] {
            let output = if dconf {
                let value = if key == "cursor-size" {
                    value.to_owned()
                } else {
                    format!("'{value}'")
                };
                self.output(
                    "dconf",
                    &[
                        "write",
                        &format!("/org/gnome/desktop/interface/{key}"),
                        &value,
                    ],
                )
            } else {
                self.output(
                    "gsettings",
                    &["set", "org.gnome.desktop.interface", key, value],
                )
            };
            if !output.is_ok_and(|output| output.success()) {
                self.warn(format_args!(
                    "Could not apply all desktop theme settings. GTK settings.ini files will still apply."
                ));
                break;
            }
        }
        Ok(())
    }

    pub fn setup_tray_icons(&self) -> Result<()> {
        let theme = self.prepare_user_directory(".local/share/icons/Papirus-Dark")?;
        let index = theme.join("index.theme");
        let upstream = self.system("/usr/share/icons/Papirus-Dark/index.theme");
        if fs::read(&index).ok() != Some(fs::read(&upstream)?) {
            copy_regular(&upstream, &index, None, true)?;
        }
        let base = theme.join("16x16");
        prepare_generated_directory(&base)?;
        let double_scale = theme.join("16x16@2x");
        if metadata(&double_scale)?.is_none() {
            symlink("16x16", &double_scale)?;
        }

        for size_dir in [base, double_scale] {
            if fs::read_link(&size_dir).is_ok_and(|target| target == Path::new("16x16")) {
                continue;
            }
            prepare_generated_directory(&size_dir)?;
            let panel = size_dir.join("panel");
            prepare_generated_directory(&panel)?;
            for icon in TRAY_ICONS {
                let icon = format!("{icon}.svg");
                let source = self
                    .source
                    .join("config/waybar/icons/16x16/panel")
                    .join(&icon);
                copy_regular(&source, &panel.join(&icon), Some(0o644), true)?;
            }
        }
        if self.runner.available("gtk-update-icon-cache")
            && self
                .command("gtk-update-icon-cache", &["-f", "-t", path_arg(&theme)?])
                .is_err()
        {
            self.warn(format_args!("Could not refresh the user icon cache"));
        }
        Ok(())
    }

    fn setup_folder_icon(&self) -> Result<()> {
        let folder = self.user("hype-niri");
        if !fs::symlink_metadata(&folder)
            .is_ok_and(|entry| entry.is_dir() && entry.uid() == effective_uid())
        {
            return Ok(());
        }
        let icon = folder.join(".folder.svg");
        copy_regular(
            &self.source.join("config/icons/hype-niri-folder.svg"),
            &icon,
            Some(0o644),
            true,
        )?;
        if !self.runner.available("gio")
            || self
                .command(
                    "gio",
                    &[
                        "set",
                        path_arg(&folder)?,
                        "metadata::custom-icon",
                        &file_uri(&icon),
                    ],
                )
                .is_err()
        {
            self.warn(format_args!("Could not set the ~/hype-niri folder icon."));
        }
        Ok(())
    }

    pub fn setup_desktop_integrations(&mut self) -> Result<()> {
        let wants =
            self.prepare_user_directory(".config/systemd/user/graphical-session.target.wants")?;
        self.prepare_user_directory(".config/wireplumber/wireplumber.conf.d")?;
        for (repo, file) in [
            ("system", "systemd/user/hype-auto-power-profile.service"),
            (
                "config",
                "wireplumber/wireplumber.conf.d/60-hype-niri-audio.conf",
            ),
        ]
        .into_iter()
        .chain(WATCHER_UNITS.iter().map(|unit| ("system", *unit)))
        {
            copy_regular(
                &self.source.join(repo).join(file),
                &self.user(".config").join(file),
                Some(0o644),
                true,
            )?;
        }
        write_symlink(
            Path::new("../hype-auto-power-profile.service"),
            &wants.join("hype-auto-power-profile.service"),
        )?;
        let autostart = self.prepare_user_directory(".config/autostart")?;
        for entry in ["blueman.desktop", "nm-applet.desktop"] {
            write_file(
                &autostart.join(entry),
                b"[Desktop Entry]\nType=Application\nHidden=true\n",
                0o644,
            )?;
        }
        let indexer = self.user(".config/systemd/user/localsearch-3.service");
        let masked = self
            .prepare_user_directory(".config/hype-niri")?
            .join("localsearch-masked");
        if metadata(&masked)?.is_none() {
            if metadata(&indexer)?.is_none() {
                symlink("/dev/null", &indexer)?;
            }
            write_file(&masked, b"", 0o600)?;
        }
        let user_manager_running = self.user_manager_running();
        if user_manager_running {
            self.command("systemctl", &["--user", "daemon-reload"])?;
        }
        let scripts = self.user(".config/scripts");
        if fs::symlink_metadata(&scripts).is_ok_and(|metadata| metadata.is_dir()) {
            let transition = scripts.join("auto-power-profile.sh");
            if fs::read(&transition).is_ok_and(|bytes| bytes == AUTO_POWER_TRANSITION) {
                remove_file(&transition)?;
            } else {
                remove_legacy_link(&transition)?;
            }
        }
        self.configure_blueman_wrapper()?;
        if self.selected("bluetooth")
            && self
                .command(
                    "gsettings",
                    &["set", "org.blueman.general", "notification-daemon", "false"],
                )
                .is_err()
        {
            self.warn(format_args!(
                "Could not enable Bluetooth pairing dialogs. Run gsettings set org.blueman.general notification-daemon false."
            ));
        }
        let mut plugins = vec!["!ConnectionNotifier"];
        if self.selected("bluetooth") {
            plugins.extend(["!StatusIcon", "!ShowConnected"]);
        }
        if let Err(err) = self.append_gsettings_list("org.blueman.general", "plugin-list", &plugins)
        {
            self.warn(format_args!(
                "Could not move Bluetooth connection alerts to notifications: {err}"
            ));
        }
        if let Err(err) = self.set_default_browser() {
            self.warn(format_args!("Could not set the default browser: {err}"));
        }
        self.remove_stale_audio_service()?;
        if let Err(err) = self.configure_file_indexing() {
            self.warn(format_args!(
                "Could not configure file indexing exclusions: {err}"
            ));
        }
        if user_manager_running {
            self.command("systemctl", &["--user", "daemon-reload"])?;
            if std::env::var_os("NIRI_SOCKET").is_some_and(|path| Path::new(&path).exists())
                && scripts.join("hype-control").is_file()
                && let Err(cause) = self.command(
                    path_arg(&scripts.join("hype-control"))?,
                    &["start-watchers"],
                )
            {
                self.warn(format_args!(
                    "Could not hand off desktop watchers: {cause}. Their services start at the next Niri login."
                ));
            }
        }
        self.setup_hype_flow()?;
        Ok(())
    }

    fn user_manager_running(&self) -> bool {
        self.output("systemctl", &["--user", "show-environment"])
            .is_ok_and(|output| output.success())
    }

    fn remove_stale_audio_service(&self) -> Result<()> {
        let unit = self.user(".config/systemd/user/audio-jack-switch.service");
        if !unit.is_file()
            || !fs::read_to_string(&unit)?
                .lines()
                .any(|line| line == "ExecStart=%h/.config/waybar/scripts/audio-jack-switch.sh")
            || self
                .user(".config/waybar/scripts/audio-jack-switch.sh")
                .exists()
        {
            return Ok(());
        }

        self.prepare_user_directory(".config/systemd/user")?;
        let wants = self.prepare_user_directory(".config/systemd/user/default.target.wants")?;
        if self.user_manager_running() {
            self.command(
                "systemctl",
                &["--user", "disable", "--now", "audio-jack-switch.service"],
            )?;
            let _ = self.output(
                "systemctl",
                &["--user", "reset-failed", "audio-jack-switch.service"],
            );
        } else {
            remove_file(&wants.join("audio-jack-switch.service"))?;
        }
        remove_file(&unit)?;
        self.note(format_args!(
            "Removed obsolete audio jack service. WirePlumber handles routing."
        ));
        Ok(())
    }

    fn configure_blueman_wrapper(&self) -> Result<()> {
        const OLD_WRAPPER: &str = "/.config/scripts/blueman-manager.py";
        let applet_module = format!("Environment=GTK3_MODULES=%h/.config/scripts/{BLUEMAN_KEYS}");
        let entry = self.user(".local/share/applications/blueman-manager.desktop");
        let dropins = [
            (
                ".config/systemd/user/blueman-manager.service.d",
                "[Service]\nExecStart=\nExecStart=%h/.config/scripts/hype-control blueman-manager\n"
                    .to_owned(),
            ),
            (
                ".config/systemd/user/blueman-applet.service.d",
                format!("[Service]\n{applet_module}\n"),
            ),
        ];
        let owns = |path: &Path| {
            fs::symlink_metadata(path).is_ok_and(|entry| entry.is_file())
                && fs::read_to_string(path).is_ok_and(|contents| {
                    contents.lines().any(|line| {
                        line == applet_module
                            || ((line.starts_with("Exec=") || line.starts_with("ExecStart="))
                                && (line.contains(OLD_WRAPPER)
                                    || (line.contains("/.config/scripts/hype-control")
                                        && line.ends_with(" blueman-manager"))))
                    })
                })
        };
        let upstream = self.system("/usr/share/applications/blueman-manager.desktop");
        let launcher = self.user(".config/scripts/hype-control");
        if !upstream.is_file() || !launcher.with_file_name(BLUEMAN_KEYS).is_file() {
            if owns(&entry) {
                self.prepare_user_directory(".local/share/applications")?;
                remove_file(&entry)?;
            }
            for (dir, _) in &dropins {
                if owns(&self.user(dir).join("hype-niri.conf")) {
                    remove_file(&self.prepare_user_directory(dir)?.join("hype-niri.conf"))?;
                }
            }
            return Ok(());
        }
        let managed_entry = owns(&entry);
        if managed_entry || metadata(&entry)?.is_none() {
            self.prepare_user_directory(".local/share/applications")?;
            let launcher = path_arg(&launcher)?;
            if launcher.contains(['\n', '\r']) {
                return Err(error("Blueman wrapper path contains a line break"));
            }
            // Exec quoting is parsed after the desktop entry's string escapes.
            let quoted = launcher.chars().fold(String::new(), |mut result, c| {
                match c {
                    '\\' => result.push_str("\\\\\\\\"),
                    '"' | '`' | '$' => {
                        result.push_str("\\\\");
                        result.push(c);
                    }
                    '%' => result.push_str("%%"),
                    _ => result.push(c),
                }
                result
            });
            let original = fs::read_to_string(if managed_entry { &entry } else { &upstream })?;
            let mut result = String::new();
            for line in original.lines() {
                if line.starts_with("Exec=") {
                    result.push_str(&format!("Exec=\"{quoted}\" blueman-manager\n"));
                } else {
                    result.push_str(line);
                    result.push('\n');
                }
            }
            if result != original || !managed_entry {
                write_file(&entry, result.as_bytes(), 0o644)?;
            }
        }
        for (dir, contents) in &dropins {
            let override_path = self.user(dir).join("hype-niri.conf");
            if owns(&override_path) || metadata(&override_path)?.is_none() {
                self.prepare_user_directory(dir)?;
                if !fs::read_to_string(&override_path).is_ok_and(|current| current == *contents) {
                    write_file(&override_path, contents.as_bytes(), 0o644)?;
                }
            }
        }
        Ok(())
    }

    fn set_default_browser(&self) -> Result<()> {
        let browser = if self.selected("browser-brave") {
            "brave-browser.desktop"
        } else if self.selected("browser-firefox") {
            "firefox.desktop"
        } else {
            return Ok(());
        };
        let config = self.prepare_user_directory(".config")?;
        let destination = config.join("mimeapps.list");
        let previous = if metadata(&destination)?.is_some() {
            fs::read_to_string(&destination)?
        } else {
            String::new()
        };
        let section = "[Default Applications]";
        let mut updated = String::new();
        let mut blanks = String::new();
        let mut in_defaults = false;
        let mut emitted = false;
        for line in previous.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                blanks.push_str(line);
                blanks.push('\n');
                continue;
            }
            if trimmed.starts_with('[') {
                if in_defaults && !emitted {
                    append_browser_defaults(&mut updated, browser);
                    emitted = true;
                }
                in_defaults = trimmed == section;
            } else if in_defaults
                && trimmed
                    .split_once('=')
                    .is_some_and(|(key, _)| BROWSER_MIME_TYPES.contains(&key.trim()))
            {
                continue;
            }
            updated.push_str(&blanks);
            blanks.clear();
            updated.push_str(line);
            updated.push('\n');
        }
        if !emitted {
            if !in_defaults {
                updated.push_str(&blanks);
                blanks.clear();
                updated.push_str(section);
                updated.push('\n');
            }
            append_browser_defaults(&mut updated, browser);
        }
        updated.push_str(&blanks);
        write_file(&destination, updated.as_bytes(), 0o644)?;
        Ok(())
    }

    fn configure_file_indexing(&self) -> Result<()> {
        self.append_gsettings_list(
            "org.freedesktop.Tracker3.Miner.Files",
            "ignored-directories",
            &[
                "node_modules",
                ".venv",
                "venv",
                "miniconda3",
                "__pycache__",
                "target",
                ".mypy_cache",
                ".pytest_cache",
                ".ruff_cache",
            ],
        )
    }

    fn append_gsettings_list(&self, schema: &str, key: &str, wanted: &[&str]) -> Result<()> {
        if !self.runner.available("gsettings") {
            return Ok(());
        }
        let Ok(current) = self.output("gsettings", &["get", schema, key]) else {
            return Ok(());
        };
        if !current.success() {
            return Ok(());
        }
        let current = current
            .stdout
            .trim()
            .strip_prefix("@as ")
            .unwrap_or(current.stdout.trim());
        let entries = current
            .strip_prefix('[')
            .and_then(|list| list.strip_suffix(']'))
            .ok_or_else(|| error(format!("{schema} returned an invalid {key} setting")))?;
        let mut updated = entries.trim_end().to_owned();
        for &entry in wanted {
            if !variant_contains(entries, entry)
                && !entry
                    .strip_prefix('!')
                    .is_some_and(|name| variant_contains(entries, name))
            {
                if !updated.trim_start().is_empty() {
                    updated.push_str(", ");
                }
                updated.push('\'');
                updated.push_str(entry);
                updated.push('\'');
            }
        }
        if updated != entries.trim_end() {
            self.command("gsettings", &["set", schema, key, &format!("[{updated}]")])?;
        }
        Ok(())
    }

    fn prepare_user_directory(&self, relative: &str) -> Result<PathBuf> {
        let generated_config = Path::new(relative).starts_with(".config");
        let generated_theme = self.user(".local/share/icons/Papirus-Dark");
        let mut directory = self.home.clone();
        for component in Path::new(relative).components() {
            directory.push(component);
            if generated_config || directory.starts_with(&generated_theme) {
                prepare_generated_directory(&directory)?;
            } else {
                // User data roots can intentionally point at a separate disk.
                fs::create_dir_all(&directory)?;
            }
        }
        Ok(directory)
    }
}

fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            uri.push(byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

pub(crate) fn cargo_jobs_arg() -> Option<String> {
    cargo_jobs(
        &fs::read_to_string("/proc/meminfo").unwrap_or_default(),
        std::thread::available_parallelism().map_or(2, usize::from),
        std::env::var("CARGO_BUILD_JOBS")
            .ok()
            .and_then(|jobs| jobs.parse().ok()),
    )
    .map(|jobs| format!("--jobs={jobs}"))
}

fn cargo_jobs(meminfo: &str, cpus: usize, configured: Option<usize>) -> Option<usize> {
    meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemAvailable:"))
        .and_then(|value| value.trim().strip_suffix("kB"))
        .and_then(|kib| kib.trim().parse::<usize>().ok())
        .map(|kib| (kib >> 20).max(2))
        .filter(|&cap| cap < cpus.min(configured.unwrap_or(usize::MAX)))
}

fn prune_stale_toolchain(target: &Path, toolchain: &str) -> io::Result<()> {
    let toolchain = toolchain.trim_end();
    let stamp = target.join("toolchain");
    if fs::read_to_string(&stamp).is_ok_and(|saved| saved.trim_end() == toolchain) {
        return Ok(());
    }
    for entry in fs::read_dir(target)? {
        let entry = entry?;
        if entry.file_name() == CACHE_LOCK {
            continue;
        }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    fs::write(stamp, format!("{toolchain}\n"))
}

fn prune_backups(home: &Path, current: &Path, keep: usize) -> io::Result<()> {
    let mut backups = Vec::new();
    for entry in fs::read_dir(home)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some((seconds, suffix)) = name
            .to_str()
            .and_then(|name| name.strip_prefix(".config-backup-"))
            .and_then(|rest| rest.split_once('.'))
        else {
            continue;
        };
        let generated = !seconds.is_empty()
            && seconds.bytes().all(|byte| byte.is_ascii_digit())
            && suffix.len() == 6
            && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric());
        if generated && entry.file_type()?.is_dir() && entry.path() != current {
            backups.push((seconds.parse::<u64>().unwrap_or(0), entry.path()));
        }
    }
    backups.sort();
    // The oldest backup is the pre-Hype snapshot, so it is never pruned.
    for (_, path) in backups.iter().skip(1).rev().skip(keep.saturating_sub(2)) {
        fs::remove_dir_all(path)?;
    }
    Ok(())
}

fn metadata(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

pub(crate) fn path_arg(path: &Path) -> Result<&str> {
    path.to_str().ok_or_else(|| {
        error(format!(
            "Command path is not valid UTF-8: {}",
            path.display()
        ))
    })
}

fn prepare_generated_directory(directory: &Path) -> io::Result<()> {
    if !directory.is_symlink() {
        return fs::create_dir_all(directory);
    }
    let stage = Builder::new()
        .prefix(".hype-config.")
        .tempdir_in(directory.parent().unwrap())?;
    let staged = stage.path().join("directory");
    fs::create_dir(&staged)?;
    match fs::metadata(directory) {
        Ok(metadata) if metadata.is_dir() => {
            let target = fs::canonicalize(directory)?;
            for entry in fs::read_dir(&target)? {
                let name = entry?.file_name();
                symlink(target.join(&name), staged.join(name))?;
            }
        }
        Ok(_) => {
            return Err(io::Error::other(format!(
                "Expected a configuration directory: {}",
                directory.display()
            )));
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    replace_directory(&staged, directory)
}

/// Publish a staged directory in one rename. The caller's temporary directory owns the old entry.
pub(crate) fn replace_directory(staged: &Path, destination: &Path) -> io::Result<()> {
    let swap = if metadata(destination)?.is_some() {
        libc::RENAME_EXCHANGE
    } else {
        libc::RENAME_NOREPLACE
    };
    let original = CString::new(staged.as_os_str().as_bytes())?;
    let replacement = CString::new(destination.as_os_str().as_bytes())?;
    // The C strings stay alive for the duration of the syscall and both paths are resolved from cwd.
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            original.as_ptr(),
            libc::AT_FDCWD,
            replacement.as_ptr(),
            swap,
        )
    };
    if result == -1 {
        return Err(io::Error::other(format!(
            "Could not publish {}: {}",
            destination.display(),
            io::Error::last_os_error()
        )));
    }
    Ok(())
}

fn publish_config_dirs(stage: tempfile::TempDir, config: &Path, dirs: &[&str]) -> Result<()> {
    let mut published = Vec::new();
    for dir in dirs {
        let staged = stage.path().join(dir);
        let installed = config.join(dir);
        if let Err(cause) = replace_directory(&staged, &installed) {
            let failures: Vec<_> = published
                .into_iter()
                .rev()
                .filter_map(|(staged, installed): (PathBuf, PathBuf)| {
                    replace_directory(&installed, &staged).err()
                })
                .collect();
            if !failures.is_empty() {
                let recovery = stage.keep();
                return Err(error(format!(
                    "{cause}. Could not restore {failures:?}. Previous configs retained in {}",
                    recovery.display()
                )));
            }
            return Err(cause.into());
        }
        published.push((staged, installed));
    }
    Ok(())
}

fn keep_user_entries(live: &Path, staged: &Path, retired: &[String]) -> io::Result<()> {
    let entries = match fs::read_dir(live) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if !retired.iter().any(|retired| name == retired.as_str()) {
            copy_entry(&entry.path(), &staged.join(name), true)?;
        }
    }
    Ok(())
}

fn copy_contents(source: &Path, destination: &Path, keep_existing: bool) -> io::Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        copy_entry(
            &entry.path(),
            &destination.join(entry.file_name()),
            keep_existing,
        )?;
    }
    Ok(())
}

fn copy_entry(source: &Path, destination: &Path, keep_existing: bool) -> io::Result<()> {
    let source_metadata = fs::symlink_metadata(source)?;
    if keep_existing && let Some(existing) = metadata(destination)? {
        if existing.is_dir() && source_metadata.is_dir() {
            copy_contents(source, destination, true)?;
        }
        return Ok(());
    }
    if source_metadata.is_symlink() {
        symlink(fs::read_link(source)?, destination)?;
    } else if source_metadata.is_dir() {
        fs::create_dir(destination)?;
        copy_contents(source, destination, keep_existing)?;
        let directory = File::open(destination)?;
        directory.set_permissions(source_metadata.permissions())?;
        directory.set_times(file_times(&source_metadata))?;
    } else if source_metadata.is_file() {
        copy_regular(source, destination, None, false)?;
    } else {
        return Err(io::Error::other(format!(
            "Unsupported configuration entry: {}",
            source.display()
        )));
    }
    Ok(())
}

fn file_times(metadata: &Metadata) -> FileTimes {
    let mut times = FileTimes::new();
    if let Ok(accessed) = metadata.accessed() {
        times = times.set_accessed(accessed);
    }
    if let Ok(modified) = metadata.modified() {
        times = times.set_modified(modified);
    }
    times
}

fn copy_regular(
    source: &Path,
    destination: &Path,
    mode: Option<u32>,
    replace: bool,
) -> io::Result<()> {
    let metadata = fs::metadata(source)?;
    if !metadata.is_file() {
        return Err(io::Error::other(format!(
            "Expected a file: {}",
            source.display()
        )));
    }
    let mut incoming = File::open(source)?;
    let mut staged = NamedTempFile::new_in(destination.parent().unwrap())?;
    io::copy(&mut incoming, &mut staged)?;
    let mode = mode
        .map(Permissions::from_mode)
        .unwrap_or_else(|| metadata.permissions());
    staged.as_file().set_permissions(mode)?;
    staged.as_file().set_times(file_times(&metadata))?;
    if replace {
        staged.persist(destination).map_err(|err| err.error)?;
    } else {
        staged
            .persist_noclobber(destination)
            .map_err(|err| err.error)?;
    }
    Ok(())
}

fn write_file(destination: &Path, contents: &[u8], mode: u32) -> io::Result<()> {
    let mut staged = NamedTempFile::new_in(destination.parent().unwrap())?;
    staged.write_all(contents)?;
    staged
        .as_file()
        .set_permissions(Permissions::from_mode(mode))?;
    staged.persist(destination).map_err(|err| err.error)?;
    Ok(())
}

fn write_symlink(target: &Path, destination: &Path) -> io::Result<()> {
    let stage = Builder::new()
        .prefix(".hype-link.")
        .tempdir_in(destination.parent().unwrap())?;
    let staged = stage.path().join("link");
    symlink(target, &staged)?;
    fs::rename(staged, destination)
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn remove_legacy_link(path: &Path) -> io::Result<()> {
    if let Some(metadata) = metadata(path)?
        && metadata.is_symlink()
    {
        remove_file(path)?;
    }
    Ok(())
}

fn remove_entry(path: &Path) -> io::Result<()> {
    if let Some(metadata) = metadata(path)? {
        if metadata.is_dir() {
            fs::remove_dir_all(path)?;
        } else {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

fn adopt_lowercase_dir(installer: &Installer, legacy: &Path, target: &Path) -> io::Result<()> {
    if legacy != target && metadata(legacy)?.is_some_and(|metadata| metadata.is_dir()) {
        if metadata(target)?.is_none() {
            fs::rename(legacy, target)?;
            installer.note(format_args!(
                "Renamed {} to {}",
                legacy.display(),
                target.display()
            ));
        } else if fs::remove_dir(legacy).is_err() {
            installer.warn(format_args!(
                "Kept {} beside {}. Merge its contents manually.",
                legacy.display(),
                target.display()
            ));
        }
    }
    fs::create_dir_all(target)
}

fn first_wallpaper(directory: &Path) -> io::Result<Option<PathBuf>> {
    let mut first: Option<PathBuf> = None;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        let candidate = if kind.is_dir() {
            first_wallpaper(&path)?
        } else if kind.is_file()
            && path.extension().is_some_and(|extension| {
                [b"png".as_slice(), b"jpg", b"jpeg", b"webp"]
                    .iter()
                    .any(|accepted| extension.as_bytes().eq_ignore_ascii_case(accepted))
            })
        {
            Some(path)
        } else {
            None
        };
        if let Some(candidate) = candidate
            && first.as_ref().is_none_or(|current| {
                candidate.as_os_str().as_bytes() < current.as_os_str().as_bytes()
            })
        {
            first = Some(candidate);
        }
    }
    Ok(first)
}

fn append_browser_defaults(destination: &mut String, browser: &str) {
    for mime in BROWSER_MIME_TYPES {
        destination.push_str(mime);
        destination.push('=');
        destination.push_str(browser);
        destination.push_str(";\n");
    }
}

fn variant_contains(list: &str, wanted: &str) -> bool {
    let mut opening = None;
    let mut escaped = false;
    for (index, c) in list.char_indices() {
        if let Some((start, quote)) = opening {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == quote {
                if &list[start..index] == wanted {
                    return true;
                }
                opening = None;
            }
        } else if matches!(c, '\'' | '"') {
            opening = Some((index + 1, c));
        }
    }
    false
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;
