use crate::{CommandOutput, Installer, Result, config::path_arg, effective_uid, error, executable};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const SYSTEM_REQUIRED: &[&str] = &["NetworkManager.service", "power-profiles-daemon.service"];

const AUDIO_UNITS: &[&str] = &[
    "pipewire.socket",
    "pipewire-pulse.socket",
    "wireplumber.service",
    "gnome-keyring-daemon.socket",
];
const AUTO_POWER: &str = "hype-auto-power-profile.service";
const OOMD: &str = "systemd-oomd.service";
const OLD_OOM_DEST: &str = "/etc/systemd/system/user@.service.d/60-hype-niri-oomd.conf";
pub(crate) const OOM_FILES: &[(&str, &str)] = &[
    (
        "system/systemd/user/app.slice.d/60-hype-niri-oomd.conf",
        "/etc/systemd/user/app.slice.d/60-hype-niri-oomd.conf",
    ),
    (
        "system/systemd/user/niri.service.d/60-hype-niri-oomd.conf",
        "/etc/systemd/user/niri.service.d/60-hype-niri-oomd.conf",
    ),
    (
        "system/systemd/user.conf.d/60-hype-niri-oom.conf",
        "/etc/systemd/user.conf.d/60-hype-niri-oom.conf",
    ),
];
const SYSCTL_SOURCE: &str = "system/sysctl.d/60-hype-niri-memory.conf";
const SYSCTL_DEST: &str = "/etc/sysctl.d/60-hype-niri-memory.conf";
const TMPFILES_SOURCE: &str = "system/tmpfiles.d/60-hype-niri-memory.conf";
const TMPFILES_DEST: &str = "/etc/tmpfiles.d/60-hype-niri-memory.conf";
const ZRAM_GENERATOR: &str = "/usr/lib/systemd/system-generators/zram-generator";
pub(crate) const MEMORY_FILES: &[(&str, &str)] = &[
    (SYSCTL_SOURCE, SYSCTL_DEST),
    (TMPFILES_SOURCE, TMPFILES_DEST),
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
const FSTRIM: &str = "fstrim.timer";
const KERNEL_CMDLINE: &str = "/etc/kernel/cmdline";
const CMDLINE_DIR: &str = "/etc/cmdline.d";
const GRUB_DEFAULTS: &str = "/etc/default/grub";
const GRUB_CONFIG: &str = "/boot/grub/grub.cfg";
const LOADER_ENTRIES: &str = "/boot/loader/entries";
const CRYPTTAB_INITRAMFS: &str = "/etc/crypttab.initramfs";
type TrimEdit = (String, String, String, u32);
pub(crate) const WARP_LOG_FILTER: (&str, &str) = (
    "system/systemd/warp-svc.service.d/60-hype-niri.conf",
    "/etc/systemd/system/warp-svc.service.d/60-hype-niri.conf",
);
pub(crate) const LID_POLICY: (&str, &str) = (
    "system/logind.conf.d/10-hype-niri-lid.conf",
    "/etc/systemd/logind.conf.d/10-hype-niri-lid.conf",
);
const OOM_PROPERTIES: &[(&str, &str)] = &[
    ("MemoryAccounting", "yes"),
    ("ManagedOOMMemoryPressure", "kill"),
    ("ManagedOOMSwap", "kill"),
    ("ManagedOOMMemoryPressureLimit", "1717986918"),
    ("ManagedOOMMemoryPressureDurationUSec", "10s"),
];

const STEALTH_BINARY: &str = "/usr/local/bin/stealth";
const STEALTH_UNIT: &str = "/etc/systemd/system/stealth.service";
const STEALTH_RULES: &str = "/etc/stealth.nft";
const TORRC: &str = "/etc/tor/torrc";
const STEALTH_SERVICES: [&str; 3] = ["stealth.service", "privacy-shield.service", "tor.service"];
const TOR_DROPIN: &str = "/etc/tor/torrc.d/stealth.conf";
const TOR_UNIT_DROPIN: &str = "/etc/systemd/system/tor.service.d/stealth.conf";
const SUDOERS: &str = "/etc/sudoers.d/stealth";
const STEALTH_LOG: &str = "/var/log/stealth.log";
const OLD_UNIT: &str = "/etc/systemd/system/privacy-shield.service";
const OLD_DROPIN: &str = "/etc/tor/torrc.d/privacy-shield.conf";
const OLD_LOG: &str = "/var/log/privacy-shield.log";
const OLD_LOCK: &str = "/run/privacy-shield.lock";
const LEGACY_FILES: &[(&str, &str)] = &[
    ("/usr/local/bin/privacy-shield.sh", "old-script"),
    (OLD_UNIT, "old-unit"),
    ("/etc/privacy-shield.nft", "old-rules"),
    (OLD_DROPIN, "old-tor-dropin"),
    (OLD_LOG, "old-log"),
];
const STEALTH_DIRECTORIES: &[(&str, u32)] = &[
    ("/etc/tor/torrc.d", 0o755),
    ("/etc/systemd/system/tor.service.d", 0o755),
    ("/etc/sudoers.d", 0o750),
];
const STEALTH_FILES: &[(&str, &str)] = &[
    (STEALTH_BINARY, "script"),
    (STEALTH_UNIT, "unit"),
    (STEALTH_RULES, "rules"),
    (TORRC, "torrc"),
    (TOR_DROPIN, "tor-dropin"),
    (TOR_UNIT_DROPIN, "tor-unit-dropin"),
    (SUDOERS, "sudoers"),
    (STEALTH_LOG, "log"),
];
const STEALTH_CONFIG: &[(&str, &str, u32)] = &[
    ("stealth.service", STEALTH_UNIT, 0o644),
    ("stealth.nft", STEALTH_RULES, 0o644),
    ("torrc.conf", TOR_DROPIN, 0o644),
    ("tor-waybar.conf", TOR_UNIT_DROPIN, 0o644),
    ("stealth.sudoers", SUDOERS, 0o440),
];

impl Installer {
    fn succeeded(&self, program: &str, args: &[&str]) -> bool {
        self.output(program, args)
            .is_ok_and(|output| output.success())
    }

    fn checked_output(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
        let output = self.output(program, args)?;
        if output.success() {
            Ok(output)
        } else {
            Err(error(format!(
                "{program} {} failed (exit {}): {}",
                args.join(" "),
                output.code,
                output.stderr.trim()
            )))
        }
    }

    fn unit_present(&self, unit: &str, user: bool) -> bool {
        let mut args = Vec::new();
        if user {
            args.push("--user");
        }
        args.extend(["list-unit-files", unit, "--no-legend"]);
        self.output("systemctl", &args)
            .is_ok_and(|output| output.success() && !output.stdout.trim().is_empty())
    }

    fn enable_unit(&self, unit: &str, user: bool, start: bool) -> Result<()> {
        let scope = if user { "user" } else { "system" };
        if !self.unit_present(unit, user) {
            return Err(error(format!("{scope} service unit unavailable: {unit}")));
        }
        let (program, prefix) = if user {
            ("systemctl", vec!["--user"])
        } else {
            self.as_root("systemctl", &[])
        };
        if start && self.succeeded(program, &[&prefix[..], &["enable", "--now", unit]].concat()) {
            self.note(format_args!("Enabled and started {scope} service: {unit}"));
            return Ok(());
        }
        self.checked_output(program, &[&prefix[..], &["enable", unit]].concat())?;
        if start {
            return Err(error(format!(
                "Enabled {scope} service but could not start: {unit}"
            )));
        }
        self.note(format_args!("Enabled {scope} service: {unit}"));
        Ok(())
    }

    pub fn setup_system(&mut self) -> Result<()> {
        self.note(format_args!("System configuration"));
        self.configure_pacman()?;

        if self.selected("login-manager-ly")
            && self.confirm_explicit("Set up ly as display manager?")?
        {
            self.setup_ly()?;
        }

        let mut rules = fs::read_dir(self.source.join("system/polkit"))
            .map_err(|cause| error(format!("Polkit rules are missing or unreadable: {cause}")))?
            .collect::<io::Result<Vec<_>>>()?;
        rules.retain(|entry| entry.path().extension().is_some_and(|ext| ext == "rules"));
        if rules.is_empty() {
            return Err(error("Polkit rules are missing"));
        }
        rules.sort_by_key(|entry| entry.file_name());
        let rules = rules
            .iter()
            .map(|entry| Ok((entry.file_name(), fs::read(entry.path())?)))
            .collect::<io::Result<Vec<_>>>()?;
        for (name, contents) in rules {
            let path = Path::new("/etc/polkit-1/rules.d").join(&name);
            self.write_system(path_arg(&path)?, &contents, 0o644)?;
        }
        self.note(format_args!("Polkit rules applied"));

        self.setup_oomd()
            .map_err(|cause| error(format!("Could not configure systemd-oomd: {cause}")))?;
        self.setup_memory()?;
        for unit in SYSTEM_REQUIRED {
            self.enable_unit(unit, false, true).map_err(|cause| {
                error(format!(
                    "Required system service could not be configured: {unit}: {cause}"
                ))
            })?;
        }
        if self.selected("bluetooth")
            && let Err(cause) = self.enable_unit("bluetooth.service", false, true)
        {
            self.warn(format_args!("Warning: {cause}"));
        }
        if self.runner.available("paccache")
            && let Err(cause) = self.enable_unit("paccache.timer", false, true)
        {
            self.warn(format_args!("Warning: {cause}"));
        }
        self.setup_trim()?;
        if self.selected("docker") {
            if let Err(cause) = self.configure_docker_socket() {
                self.warn(format_args!(
                    "Warning: could not configure Docker socket activation: {cause}"
                ));
            }
            self.configure_docker_group()?;
        }

        if self.succeeded("systemctl", &["--user", "show-environment"]) {
            for unit in AUDIO_UNITS {
                self.enable_unit(unit, true, true).map_err(|cause| {
                    error(format!(
                        "Required audio service could not be configured: {unit}: {cause}"
                    ))
                })?;
            }
            if let Err(cause) = self.enable_unit("hypridle.service", true, false) {
                self.warn(format_args!(
                    "Warning: {cause}; Niri can launch hypridle directly"
                ));
            }
            self.enable_unit(AUTO_POWER, true, self.graphical_session_active())?;
        } else {
            self.warn(format_args!(
                "Warning: user systemd manager unavailable; audio will use package defaults at login"
            ));
            self.warn(format_args!(
                "Niri startup will launch hypridle with its service or direct fallback"
            ));
        }
        self.note(format_args!("System services configured"));
        Ok(())
    }

    fn configure_pacman(&self) -> Result<()> {
        const CONFIG: &str = "/etc/pacman.conf";
        let path = self.system(CONFIG);
        if !path.is_file() {
            return Ok(());
        }
        let contents = fs::read_to_string(&path)?;
        let mut lines: Vec<_> = contents.lines().collect();
        let options = lines
            .iter()
            .position(|&line| line == "[options]")
            .ok_or_else(|| error("Missing [options] section in /etc/pacman.conf"))?;

        for directive in ["Color", "VerbosePkgLists"] {
            let commented = format!("#{directive}");
            for line in &mut lines {
                if *line == commented {
                    *line = directive;
                }
            }
            if !lines.contains(&directive) {
                lines.insert(options + 1, directive);
            }
        }
        if !lines
            .iter()
            .any(|line| line.starts_with("ParallelDownloads"))
        {
            match lines
                .iter()
                .position(|line| line.starts_with("#ParallelDownloads"))
            {
                Some(commented) => lines[commented] = "ParallelDownloads = 6",
                None => lines.insert(options + 1, "ParallelDownloads = 6"),
            }
        }
        if !lines.contains(&"ILoveCandy") {
            lines.insert(options + 1, "ILoveCandy");
        }
        let rewritten = lines.join("\n") + "\n";
        if rewritten != contents {
            self.write_system(
                CONFIG,
                rewritten.as_bytes(),
                path.metadata()?.permissions().mode() & 0o7777,
            )?;
        }
        self.note(format_args!("Pacman output tuned"));
        Ok(())
    }

    fn setup_ly(&self) -> Result<()> {
        self.privileged("systemctl", &["daemon-reload"])?;
        let units = self.checked_output(
            "systemctl",
            &["list-unit-files", "--type=service", "--no-legend"],
        )?;
        let units: Vec<_> = units
            .stdout
            .lines()
            .filter_map(|line| line.split_whitespace().next())
            .collect();
        let ly = if units.contains(&"ly@.service") {
            "ly@tty2.service"
        } else if units.contains(&"ly.service") {
            "ly.service"
        } else {
            return Err(error(
                "Ly service unit is missing; install ly before switching display managers",
            ));
        };
        self.privileged("systemctl", &["enable", "--force", ly])
            .map_err(|cause| {
                error(format!(
                    "Could not enable {ly}; the current display manager was retained: {cause}"
                ))
            })?;
        for dm in [
            "sddm.service",
            "gdm.service",
            "lightdm.service",
            "greetd.service",
        ] {
            if units.contains(&dm) && self.succeeded("systemctl", &["is-enabled", "--quiet", dm]) {
                self.privileged("systemctl", &["disable", dm]).map_err(|cause| {
                    error(format!("Could not disable {dm}; finish the display manager switch before rebooting: {cause}"))
                })?;
                self.note(format_args!("Disabled {dm}"));
            }
        }
        self.privileged("systemctl", &["disable", "getty@tty2.service"])?;
        self.note(format_args!("Enabled {ly} for the next boot"));
        Ok(())
    }

    pub fn configure_docker_socket(&self) -> Result<()> {
        self.enable_unit("docker.socket", false, true)?;
        if self.succeeded("systemctl", &["is-enabled", "--quiet", "docker.service"]) {
            if self.succeeded("systemctl", &["is-active", "--quiet", "docker.service"]) {
                let containers = self.checked_output(
                    "sudo",
                    &[
                        "docker",
                        "--host",
                        "unix:///run/docker.sock",
                        "ps",
                        "--quiet",
                    ],
                );
                match containers {
                    Ok(output) if output.stdout.trim().is_empty() => {}
                    Ok(_) => {
                        self.warn(format_args!(
                            "Warning: Docker has running containers; existing service retained"
                        ));
                        return Ok(());
                    }
                    Err(_) => {
                        self.warn(format_args!(
                            "Warning: could not inspect Docker containers; existing service retained"
                        ));
                        return Ok(());
                    }
                }
            }
            self.privileged("systemctl", &["disable", "--now", "docker.service"])?;
        }
        self.note(format_args!("Docker starts on demand through its socket"));
        Ok(())
    }

    fn configure_docker_group(&self) -> Result<()> {
        if !self.runner.available("docker") || !self.succeeded("getent", &["group", "docker"]) {
            return Ok(());
        }
        let user = self.checked_output("id", &["-un"])?;
        let user = user.stdout.trim();
        if self.output("id", &["-nG", user]).is_ok_and(|groups| {
            groups.success()
                && groups
                    .stdout
                    .split_whitespace()
                    .any(|group| group == "docker")
        }) {
            self.note(format_args!("User {user} is already in docker group"));
        } else if self.confirm_explicit(&format!(
            "Add {user} to docker group? This requires logging out and back in."
        ))? {
            match self.command("sudo", &["usermod", "-aG", "docker", user]) {
                Ok(()) => self.note(format_args!(
                    "Added {user} to docker group. Log out and back in before running Docker without sudo."
                )),
                Err(cause) => self.warn(format_args!("Warning: could not add {user} to docker group: {cause}")),
            }
        } else {
            self.warn(format_args!(
                "Warning: Docker group setup skipped; use sudo docker or add your user later"
            ));
        }
        Ok(())
    }

    fn graphical_session_active(&self) -> bool {
        self.succeeded(
            "systemctl",
            &["--user", "is-active", "--quiet", "graphical-session.target"],
        )
    }

    pub fn setup_oomd(&mut self) -> Result<()> {
        let version = self.checked_output("systemctl", &["--version"])?;
        if !version
            .stdout
            .split_whitespace()
            .nth(1)
            .and_then(|v| v.parse::<u32>().ok())
            .is_some_and(|v| v >= 257)
        {
            return Err(error("OOM protection requires systemd 257 or newer"));
        }
        let controllers = fs::read_to_string(self.system("/sys/fs/cgroup/cgroup.controllers"));
        if !controllers
            .is_ok_and(|contents| contents.split_whitespace().any(|name| name == "memory"))
            || File::open(self.system("/proc/pressure/memory")).is_err()
        {
            return Err(error(
                "OOM protection requires cgroup v2, the memory controller, and PSI",
            ));
        }
        for (source, destination) in OOM_FILES {
            let contents = fs::read(self.source.join(source))?;
            self.write_system(destination, &contents, 0o644)?;
            let (parent, _) = destination.rsplit_once('/').unwrap_or_default();
            if self
                .system(parent)
                .metadata()
                .is_ok_and(|meta| meta.permissions().mode() & 0o005 != 0o005)
            {
                self.privileged("chmod", &["go+rx", parent])?;
            }
        }
        self.privileged("systemctl", &["enable", "--now", OOMD])?;
        self.reload_user_manager("The app OOM policy");
        self.checked_output("systemctl", &["is-enabled", "--quiet", OOMD])?;
        self.checked_output("systemctl", &["is-active", "--quiet", OOMD])?;
        self.check_oom_policy()?;
        self.remove_system(OLD_OOM_DEST)?;
        self.privileged("systemctl", &["daemon-reload"])?;
        self.note(format_args!(
            "systemd-oomd enabled and running. Monitored groups:"
        ));
        if let Err(cause) = self.command("oomctl", &["--no-pager"]) {
            self.warn(format_args!(
                "Warning: could not list the monitored groups: {cause}"
            ));
        }
        Ok(())
    }

    fn as_root<'a>(&self, program: &'a str, args: &[&'a str]) -> (&'a str, Vec<&'a str>) {
        if self.root == Path::new("/") && effective_uid() == 0 {
            (program, args.to_vec())
        } else {
            ("sudo", [&[program], args].concat())
        }
    }

    fn privileged(&self, program: &str, args: &[&str]) -> Result<()> {
        let (program, args) = self.as_root(program, args);
        self.command(program, &args)
    }

    fn remove_system(&self, absolute: &str) -> Result<()> {
        let path = self.system(absolute);
        if !path_exists(&path)? {
            Ok(())
        } else if self.root != Path::new("/") || effective_uid() == 0 {
            Ok(fs::remove_file(path)?)
        } else {
            self.command("sudo", &["rm", "-f", "--", absolute])
        }
    }

    fn user_systemctl(&self, args: &[&str]) -> Result<CommandOutput> {
        self.checked_output("systemctl", &[&["--user"], args].concat())
    }

    fn reload_user_manager(&self, change: &str) {
        if self.user_systemctl(&["show-environment"]).is_ok()
            && self.user_systemctl(&["daemon-reload"]).is_err()
        {
            self.warn(format_args!(
                "Warning: {change} applies after the next login"
            ));
        }
    }

    fn check_oom_policy(&self) -> Result<bool> {
        if self.user_systemctl(&["show-environment"]).is_err() {
            return Ok(false);
        }
        let mut args = vec!["show", "app.slice"];
        for (name, _) in OOM_PROPERTIES {
            args.extend(["-p", name]);
        }
        let policy = self.user_systemctl(&args)?;
        for (name, value) in OOM_PROPERTIES {
            let setting = format!("{name}={value}");
            if !policy.stdout.lines().any(|line| line == setting) {
                return Err(error(format!(
                    "OOM policy not active on app.slice: expected {setting}. Check other systemd drop-ins."
                )));
            }
        }
        Ok(true)
    }

    pub fn setup_memory(&mut self) -> Result<()> {
        if !self.system(ZRAM_GENERATOR).is_file() {
            self.warn(format_args!(
                "Warning: desktop tuning skipped because zram-generator is not installed. Install the zram-generator package and run the system phase again."
            ));
            return Ok(());
        }
        if !self.confirm_explicit(
            "Apply desktop tuning (zram swap at half of RAM, session memory protection, thrashing protection, smaller disk write bursts, huge pages on request, CPU boost after I/O waits, smaller crash dumps and journal, faster boot)?",
        )? {
            self.note(format_args!("Desktop tuning skipped"));
            return Ok(());
        }
        match self.apply_memory() {
            Ok(()) => self.note(format_args!("Desktop tuning applied")),
            Err(cause) => self.warn(format_args!(
                "Warning: desktop tuning is incomplete: {cause}. Files already installed apply at the next boot."
            )),
        }
        Ok(())
    }

    fn apply_memory(&self) -> Result<()> {
        for (source, destination) in MEMORY_FILES {
            let contents = fs::read(self.source.join(source))?;
            self.write_system(destination, &contents, 0o644)?;
        }
        let sysctl = format!("--load={}", path_arg(&self.system(SYSCTL_DEST))?);
        let tmpfiles = path_arg(&self.system(TMPFILES_DEST))?.to_owned();
        self.privileged("sysctl", &["--quiet", &sysctl])?;
        self.privileged("systemd-tmpfiles", &["--create", &tmpfiles])?;
        self.privileged("systemctl", &["daemon-reload"])?;
        self.privileged("systemctl", &["reload", "systemd-journald.service"])?;
        self.reload_user_manager("Session memory protection");
        let zram_busy = ["/proc/swaps", "/proc/mounts"].iter().any(|file| {
            fs::read_to_string(self.system(file)).is_ok_and(|table| {
                table
                    .lines()
                    .any(|line| line.split_whitespace().next() == Some("/dev/zram0"))
            })
        });
        if zram_busy {
            self.note(format_args!(
                "zram0 is in use; its new size applies after the next reboot"
            ));
        } else {
            self.privileged(
                "systemctl",
                &["restart", "systemd-zram-setup@zram0.service"],
            )?;
            self.privileged("systemctl", &["start", "dev-zram0.swap"])?;
        }
        Ok(())
    }

    pub fn setup_trim(&self) -> Result<()> {
        if self.unit_present(FSTRIM, false)
            && let Err(cause) = self.enable_unit(FSTRIM, false, false)
        {
            self.warn(format_args!("Warning: {cause}"));
        }
        let blocked = self.discard_blocked();
        if blocked.is_empty() {
            return Ok(());
        }
        let (edits, named) = match self.trim_edits() {
            Ok(found) => found,
            Err(cause) => {
                self.warn(format_args!("Warning: TRIM setup skipped: {cause}"));
                return Ok(());
            }
        };
        let (covered, manual): (Vec<_>, Vec<_>) =
            blocked.into_iter().partition(|name| named.contains(name));
        if !manual.is_empty() {
            let commands: Vec<_> = manual
                .iter()
                .map(|name| format!("sudo cryptsetup --allow-discards --persistent refresh {name}"))
                .collect();
            self.warn(format_args!(
                "Warning: encrypted disk {} blocks TRIM, and no boot configuration names it. On LUKS2, run: {}. It asks for the disk passphrase.",
                manual.join(", "),
                commands.join("; ")
            ));
        }
        if covered.is_empty() {
            return Ok(());
        }
        let names = covered.join(", ");
        if edits.iter().all(|(_, old, new, _)| old == new) {
            self.note(format_args!(
                "TRIM is already allowed for {names}; it applies after the next reboot"
            ));
            return Ok(());
        }
        if !self.confirm(&format!(
            "Allow TRIM on encrypted disk {names}? TRIM keeps the SSD fast; someone holding the disk can see which blocks are free, not their contents."
        ))? {
            self.note(format_args!("TRIM setup skipped"));
            return Ok(());
        }
        match self.apply_trim(&edits) {
            Ok(()) => self.note(format_args!(
                "TRIM is allowed for {names}; it applies after the next reboot"
            )),
            Err(cause) => self.warn(format_args!("Warning: TRIM setup is incomplete: {cause}")),
        }
        Ok(())
    }

    fn discard_blocked(&self) -> Vec<String> {
        let read = |path: PathBuf| {
            fs::read_to_string(path)
                .unwrap_or_default()
                .trim()
                .to_owned()
        };
        let supports = |queue: PathBuf| {
            read(queue.join("discard_max_bytes"))
                .parse::<u64>()
                .is_ok_and(|bytes| bytes > 0)
        };
        let Ok(devices) = fs::read_dir(self.system("/sys/block")) else {
            return Vec::new();
        };
        let mut names: Vec<_> = devices
            .flatten()
            .filter(|device| device.file_name().to_string_lossy().starts_with("dm-"))
            .map(|device| device.path())
            .filter(|dm| {
                let uuid = read(dm.join("dm/uuid"));
                uuid.starts_with("CRYPT-")
                    && !["CRYPT-VERITY-", "CRYPT-INTEGRITY-", "CRYPT-SUBDEV-"]
                        .iter()
                        .any(|prefix| uuid.starts_with(prefix))
                    && read(dm.join("queue/discard_max_bytes")) == "0"
                    && fs::read_dir(dm.join("slaves")).is_ok_and(|slaves| {
                        slaves.flatten().any(|slave| {
                            let slave = slave.path();
                            supports(slave.join("queue")) || supports(slave.join("../queue"))
                        })
                    })
            })
            .map(|dm| read(dm.join("dm/name")))
            .collect();
        names.sort();
        names
    }

    fn read_system(&self, absolute: &str) -> Result<Option<(String, u32)>> {
        let path = self.system(absolute);
        let cause = match fs::read_to_string(&path)
            .and_then(|text| Ok((text, path.metadata()?.permissions().mode() & 0o7777)))
        {
            Ok(file) => return Ok(Some(file)),
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(cause) => cause,
        };
        let script = r#"test ! -e "$1" || { stat -c %a -- "$1" && cat -- "$1"; }"#;
        let output = self.sudo_read(absolute, cause, script)?;
        let Some((mode, text)) = output.split_once('\n') else {
            return Ok(None);
        };
        Ok(Some((text.to_owned(), u32::from_str_radix(mode, 8)?)))
    }

    fn list_system(&self, dir: &str) -> Result<Vec<String>> {
        let names = match fs::read_dir(self.system(dir)) {
            Ok(entries) => entries
                .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
                .collect::<io::Result<Vec<_>>>()?,
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(cause) => self
                .sudo_read(dir, cause, r#"test ! -d "$1" || ls -A -- "$1""#)?
                .lines()
                .map(str::to_owned)
                .collect(),
        };
        let mut paths: Vec<_> = names
            .into_iter()
            .filter(|name| name.ends_with(".conf"))
            .map(|name| format!("{dir}/{name}"))
            .collect();
        paths.sort();
        Ok(paths)
    }

    fn sudo_read(&self, absolute: &str, cause: io::Error, script: &str) -> Result<String> {
        if cause.kind() != io::ErrorKind::PermissionDenied
            || self.root != Path::new("/")
            || effective_uid() == 0
        {
            return Err(error(format!("cannot read {absolute}: {cause}")));
        }
        Ok(self
            .checked_output("sudo", &["sh", "-c", script, "sh", absolute])?
            .stdout)
    }

    fn trim_edits(&self) -> Result<(Vec<TrimEdit>, Vec<String>)> {
        let (mut edits, mut names) = (Vec::new(), Vec::new());
        let mut edit =
            |path: &str, line: fn(&str, &mut Vec<String>) -> Option<String>| -> Result<bool> {
                let Some((old, mode)) = self.read_system(path)? else {
                    return Ok(false);
                };
                let mut found = false;
                let new = old
                    .split('\n')
                    .map(|text| {
                        line(text, &mut names).map_or_else(
                            || text.to_owned(),
                            |edited| {
                                found = true;
                                edited
                            },
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                if found {
                    edits.push((path.to_owned(), old, new, mode));
                }
                Ok(found)
            };
        let mut uki = edit(KERNEL_CMDLINE, cmdline_discards)?;
        for path in self.list_system(CMDLINE_DIR)? {
            uki |= edit(&path, cmdline_discards)?;
        }
        if !uki || (!self.boot_loader_interface() && self.read_system(GRUB_CONFIG)?.is_some()) {
            edit(GRUB_DEFAULTS, grub_discards)?;
        }
        for entry in self.list_system(LOADER_ENTRIES)? {
            edit(&entry, entry_discards)?;
        }
        edit(CRYPTTAB_INITRAMFS, crypttab_discards)?;
        Ok((edits, names))
    }

    fn boot_loader_interface(&self) -> bool {
        ["LoaderInfo", "StubInfo"].iter().any(|name| {
            self.system(&format!(
                "/sys/firmware/efi/efivars/{name}-4a67b082-0a4c-41cf-b6c7-440b29bb8c4f"
            ))
            .exists()
        })
    }

    fn apply_trim(&self, edits: &[TrimEdit]) -> Result<()> {
        let changed: Vec<_> = edits.iter().filter(|(_, old, new, _)| old != new).collect();
        let initramfs = changed.iter().any(|(path, ..)| {
            path == KERNEL_CMDLINE || path == CRYPTTAB_INITRAMFS || path.starts_with(CMDLINE_DIR)
        });
        let grub = changed.iter().any(|(path, ..)| path == GRUB_DEFAULTS);
        for (needed, tool) in [(initramfs, "mkinitcpio"), (grub, "grub-mkconfig")] {
            if needed && !self.runner.available(tool) {
                return Err(error(format!(
                    "{tool} is not installed; the boot configuration is unchanged"
                )));
            }
        }
        if grub && self.read_system(GRUB_CONFIG)?.is_none() {
            return Err(error(format!(
                "{GRUB_CONFIG} does not exist; the boot configuration is unchanged"
            )));
        }
        let seconds = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let mut backed_up = 0;
        let mut rebuilt = false;
        let applied = (|| -> Result<()> {
            for (path, old, new, mode) in &changed {
                let backup = format!("{path}.hype-niri-{seconds}.bak");
                self.write_system(&backup, old.as_bytes(), *mode)?;
                backed_up += 1;
                self.write_system(path, new.as_bytes(), *mode)?;
                self.note(format_args!(
                    "Allowed TRIM in {path}; the previous file is {backup}"
                ));
            }
            if initramfs {
                rebuilt = true;
                self.privileged("mkinitcpio", &["-P"])?;
            }
            if grub {
                self.privileged("grub-mkconfig", &["-o", GRUB_CONFIG])?;
            }
            Ok(())
        })();
        let Err(cause) = applied else {
            return Ok(());
        };
        let mut failed = Vec::new();
        for (path, old, _, mode) in &changed[..backed_up] {
            if let Err(restore) = self.write_system(path, old.as_bytes(), *mode) {
                failed.push(format!("{path}.hype-niri-{seconds}.bak ({restore})"));
            }
        }
        if !failed.is_empty() {
            let rebuild = if rebuilt {
                ", then run sudo mkinitcpio -P"
            } else {
                ""
            };
            return Err(error(format!(
                "{cause}. Could not restore every file; copy these backups back by hand{rebuild}: {}",
                failed.join(", ")
            )));
        }
        if rebuilt && let Err(rebuild) = self.privileged("mkinitcpio", &["-P"]) {
            return Err(error(format!(
                "{cause}. The previous files are restored, but the initramfs images allow TRIM until sudo mkinitcpio -P succeeds: {rebuild}"
            )));
        }
        Err(error(format!(
            "{cause}; restored the previous boot configuration"
        )))
    }

    pub fn setup_logind(&mut self) -> Result<()> {
        if !self.confirm("Configure systemd-logind to suspend on lid close (but keep running when an external monitor is connected)?")? {
            self.note(format_args!("Lid switch setup skipped"));
            return Ok(());
        }
        let (source, path) = LID_POLICY;
        self.write_system(path, &fs::read(self.source.join(source))?, 0o644)?;
        self.note(format_args!(
            "Wrote {path}. Lid switch changes will apply after reboot."
        ));
        Ok(())
    }

    pub fn setup_firewall(&mut self) -> Result<()> {
        if !self.selected("firewall") {
            return Ok(());
        }
        if !self.runner.available("ufw") {
            self.note(format_args!("ufw is unavailable; firewall setup skipped"));
            return Ok(());
        }
        if !self.confirm_explicit(
            "Configure ufw (deny incoming and forwarded traffic, allow outgoing, let Wi-Fi hotspot clients use DHCP, DNS and the internet connection)?",
        )? {
            self.note(format_args!(
                "Firewall setup skipped. You can run 'sudo ufw enable' later."
            ));
            return Ok(());
        }
        for args in [
            ["ufw", "default", "deny", "incoming"].as_slice(),
            &["ufw", "default", "allow", "outgoing"],
            &["ufw", "default", "deny", "routed"],
            &["ufw", "allow", "in", "on", "lo"],
            &["ufw", "allow", "out", "on", "lo"],
        ] {
            self.checked_output("sudo", args)?;
        }
        if self.runner.available("nmcli")
            && let Ok(devices) =
                self.checked_output("nmcli", &["-t", "-f", "DEVICE,TYPE", "device", "status"])
        {
            for line in devices.stdout.lines() {
                let Some((device, "wifi")) = line.rsplit_once(':') else {
                    continue;
                };
                let device = device.replace("\\\\", "\\");
                let capability = self.checked_output(
                    "nmcli",
                    &["-g", "WIFI-PROPERTIES.AP", "device", "show", &device],
                );
                if capability.is_ok_and(|output| output.stdout.trim() == "yes") {
                    for (port, protocol, comment) in [
                        ("67", "udp", "Hype hotspot DHCP"),
                        ("53", "udp", "Hype hotspot DNS"),
                        ("53", "tcp", "Hype hotspot DNS"),
                    ] {
                        self.checked_output(
                            "sudo",
                            &[
                                "ufw", "allow", "in", "on", &device, "to", "any", "port", port,
                                "proto", protocol, "comment", comment,
                            ],
                        )?;
                    }
                    self.checked_output(
                        "sudo",
                        &[
                            "ufw",
                            "route",
                            "allow",
                            "in",
                            "on",
                            &device,
                            "from",
                            "10.42.0.0/16",
                            "comment",
                            "Hype hotspot sharing",
                        ],
                    )?;
                }
            }
        }
        self.checked_output("sudo", &["ufw", "logging", "low"])?;
        if let Err(cause) = self.checked_output("sudo", &["ufw", "--force", "enable"]) {
            let stale_kernel = self.checked_output("uname", &["-r"]).is_ok_and(|output| {
                let release = output.stdout.trim();
                !release.is_empty() && !self.system(&format!("/usr/lib/modules/{release}")).is_dir()
            });
            if !stale_kernel {
                return Err(cause);
            }
            self.checked_output(
                "sudo",
                &[
                    "sed",
                    "-i",
                    "s/^ENABLED=.*/ENABLED=yes/",
                    "/etc/ufw/ufw.conf",
                ],
            )?;
            self.privileged("systemctl", &["enable", "ufw.service"])?;
            self.warn(format_args!(
                "The kernel was updated, so ufw cannot start until you reboot. The firewall will turn on at the next boot."
            ));
            return Ok(());
        }
        self.privileged("systemctl", &["enable", "ufw.service"])?;
        self.note(format_args!(
            "ufw enabled with desktop defaults. Current rules:"
        ));
        for line in self
            .checked_output("sudo", &["ufw", "status", "verbose"])?
            .stdout
            .lines()
        {
            self.note(format_args!("    {line}"));
        }
        Ok(())
    }

    pub fn setup_cloudflare(&mut self) -> Result<()> {
        if !self.selected("warp") {
            return Ok(());
        }
        if !self.runner.available("warp-cli") {
            self.note(format_args!(
                "warp-cli is unavailable; install cloudflare-warp-bin to use Cloudflare WARP"
            ));
            return Ok(());
        }
        if !self.confirm_explicit(
            "Set up Cloudflare WARP and accept its terms of service (DNS-over-HTTPS or full VPN)?",
        )? {
            self.note(format_args!("Cloudflare WARP setup skipped"));
            return Ok(());
        }
        if let Err(cause) = self.filter_warp_logs() {
            self.warn(format_args!(
                "Warning: could not filter warp-svc debug logs: {cause}"
            ));
        }

        let (program, args) = self.as_root("systemctl", &["enable", "--now", "warp-svc"]);
        if let Err(cause) = warp_result(self.output(program, &args)) {
            warn_warp(self, "Could not enable and start warp-svc", &cause);
            return Ok(());
        }
        self.note(format_args!("warp-svc enabled and running"));
        let status = ["--accept-tos", "status"];
        for attempt in 1..=10 {
            match warp_result(self.output("warp-cli", &status)) {
                Ok(_) => break,
                Err(cause) if attempt == 10 => {
                    warn_warp(
                        self,
                        "WARP daemon did not become ready for CLI requests",
                        &cause,
                    );
                    return Ok(());
                }
                Err(_) => thread::sleep(Duration::from_secs(1)),
            }
        }
        let registered = self.succeeded("warp-cli", &["--accept-tos", "registration", "show"]);
        if !registered {
            if let Err(cause) =
                warp_result(self.output("warp-cli", &["--accept-tos", "registration", "new"]))
            {
                warn_warp(
                    self,
                    "WARP registration failed; mode and connection were preserved",
                    &cause,
                );
                self.warn(format_args!(
                    "Manually retry with: warp-cli --accept-tos registration new"
                ));
                return Ok(());
            }
            self.note(format_args!("Device registered with Cloudflare"));
        }
        let (doh, keep) = if registered {
            ("", " [default]")
        } else {
            (" [default]", "")
        };
        let selection = self.runner.input(&format!(
            "Choose WARP mode:\n  1) DNS-over-HTTPS only{doh}\n  2) Full WARP VPN (encrypted tunnel)\n  3) Preserve the current mode and connection{keep}\nMode [1/2/3]: "
        ))?;
        let (mode, description) = match (selection.trim(), registered) {
            ("1", _) | ("", false) => ("doh", "DoH"),
            ("2", _) => ("warp", "WARP (VPN)"),
            ("3", _) | ("", true) => {
                self.note(format_args!("WARP mode and connection preserved"));
                return Ok(());
            }
            _ => {
                warn_warp(self, "Invalid WARP mode; existing connection preserved", "");
                return Ok(());
            }
        };
        if let Err(cause) = warp_result(self.output("warp-cli", &["--accept-tos", "mode", mode])) {
            warn_warp(
                self,
                &format!("Failed to set {description} mode; existing connection preserved"),
                &cause,
            );
            return Ok(());
        }
        self.note(format_args!("WARP mode: {description}"));
        if let Err(cause) = warp_result(self.output("warp-cli", &["--accept-tos", "connect"])) {
            warn_warp(
                self,
                "WARP connection failed; check 'warp-cli status' manually",
                &cause,
            );
        } else {
            thread::sleep(Duration::from_secs(1));
            let status = self
                .checked_output("warp-cli", &status)
                .map_or_else(|_| "unknown".into(), |output| output.stdout);
            self.note(format_args!("WARP: {}", status.trim()));
        }
        Ok(())
    }

    fn filter_warp_logs(&self) -> Result<()> {
        let (source, destination) = WARP_LOG_FILTER;
        let contents = fs::read(self.source.join(source))?;
        if fs::read(self.system(destination)).is_ok_and(|current| current == contents) {
            return Ok(());
        }
        self.write_system(destination, &contents, 0o644)?;
        let applied = self
            .privileged("systemctl", &["daemon-reload"])
            .and_then(|()| self.privileged("systemctl", &["try-restart", "warp-svc"]));
        if applied.is_err() {
            let _ = self.remove_system(destination);
        }
        applied
    }
}

fn warp_result(output: Result<CommandOutput>) -> std::result::Result<(), String> {
    let output = output.map_err(|cause| cause.to_string())?;
    if output.success() {
        Ok(())
    } else {
        Err(format!(
            "{}\n{}",
            output.stdout.trim(),
            output.stderr.trim()
        ))
    }
}

fn warn_warp(installer: &Installer, message: &str, diagnostics: &str) {
    installer.warn(format_args!("Warning: {message}"));
    for line in diagnostics.trim().lines().take(20) {
        installer.warn(format_args!("    {line}"));
    }
    installer.warn(format_args!(
        "Cloudflare WARP setup incomplete; continuing installation"
    ));
    installer.warn(format_args!(
        "Inspect WARP logs with: journalctl -u warp-svc"
    ));
}

fn add_option(list: &str, option: &str) -> String {
    if list
        .split([',', '='])
        .any(|item| item == option || item == "discard")
    {
        list.to_owned()
    } else if list.is_empty() {
        option.to_owned()
    } else {
        format!("{list},{option}")
    }
}

fn cmdline_discards(cmdline: &str, names: &mut Vec<String>) -> Option<String> {
    if cmdline.starts_with('#') {
        return None;
    }
    let mut words: Vec<_> = cmdline
        .split(char::is_whitespace)
        .map(str::to_owned)
        .collect();
    let (mut found, mut luks, mut options) = (false, false, false);
    for word in &mut words {
        if let Some(value) = word.strip_prefix("cryptdevice=")
            && let [device, name, rest @ ..] = &value.splitn(3, ':').collect::<Vec<_>>()[..]
        {
            found = true;
            names.push((*name).to_owned());
            let list = add_option(rest.first().copied().unwrap_or(""), "allow-discards");
            *word = format!("cryptdevice={device}:{name}:{list}");
        } else if let Some(value) = word.strip_prefix("rd.luks.options=") {
            options |= !value.split_once('=').is_some_and(|(id, _)| {
                !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
            });
            *word = format!("rd.luks.options={}", add_option(value, "discard"));
        } else {
            luks |= word.starts_with("rd.luks.");
            if let Some((_, name)) = word
                .strip_prefix("rd.luks.name=")
                .and_then(|value| value.split_once('='))
            {
                names.push(name.to_owned());
            } else if let Some(uuid) = word.strip_prefix("rd.luks.uuid=") {
                names.push(format!("luks-{}", uuid.trim_start_matches("luks-")));
            }
        }
    }
    if luks && !options {
        words.push("rd.luks.options=discard".into());
    }
    (found || luks || options).then(|| words.join(" "))
}

fn grub_discards(line: &str, names: &mut Vec<String>) -> Option<String> {
    let (key, value) = line.split_once('=')?;
    if key != "GRUB_CMDLINE_LINUX" && key != "GRUB_CMDLINE_LINUX_DEFAULT" {
        return None;
    }
    let quote = value.strip_prefix(['"', '\'']).map_or("", |_| &value[..1]);
    let inner = value.strip_prefix(quote)?.strip_suffix(quote)?;
    Some(format!(
        "{key}={quote}{}{quote}",
        cmdline_discards(inner, names)?
    ))
}

fn entry_discards(line: &str, names: &mut Vec<String>) -> Option<String> {
    let value = line.strip_prefix("options")?.trim_start();
    if value.len() == line.len() - "options".len() {
        return None;
    }
    Some(format!(
        "{}{}",
        &line[..line.len() - value.len()],
        cmdline_discards(value, names)?
    ))
}

fn crypttab_discards(line: &str, names: &mut Vec<String>) -> Option<String> {
    let fields: Vec<_> = line.split_whitespace().collect();
    match fields[..] {
        [name, ..] if name.starts_with('#') => None,
        [name, device, ref rest @ ..] => {
            names.push(name.to_owned());
            let options = rest.get(1).copied().unwrap_or("");
            let list = add_option(options, "discard");
            Some(if list == options {
                line.to_owned()
            } else {
                let key = rest.first().copied().unwrap_or("none");
                format!("{name} {device} {key} {list}")
            })
        }
        _ => None,
    }
}

impl Installer {
    pub fn validate(&mut self) -> Result<()> {
        self.note(format_args!("Validating installation"));
        let required_commands = [
            "cc",
            "pkg-config",
            "niri",
            "xdg-terminal-exec",
            "waybar",
            "hyprlock",
            "hypridle",
            "mako",
            "gnome-keyring-daemon",
            "nm-applet",
            "nmcli",
            "dnsmasq",
            "loginctl",
        ];
        let critical_files = [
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
            ".config/mako/config",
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
        let mut all_ok = true;
        for program in required_commands {
            if self.runner.available(program) {
                self.note(format_args!("Command available: {program}"));
            } else {
                self.warn(format_args!("Missing command: {program}"));
                all_ok = false;
            }
        }
        let optional_commands = [
            ("editor-neovim", "nvim"),
            ("editor-neovim", "tree-sitter"),
            ("bluetooth", "blueman-applet"),
            ("docker", "docker"),
            ("warp", "warp-cli"),
            ("browser-firefox", "firefox"),
            ("browser-brave", "brave"),
            ("editor-kate", "kate"),
            ("editor-gnome", "gnome-text-editor"),
            ("editor-code", "code"),
            ("chat", "discord"),
            ("notes", "obsidian"),
            ("media", "obs"),
            ("hype-flow", "wl-copy"),
            ("hype-flow", "wtype"),
            ("hype-flow", "bwrap"),
            ("desktop-tools", "pavucontrol"),
            ("desktop-tools", "hyprpicker"),
            ("desktop-tools", "htop"),
            ("firewall", "ufw"),
        ];
        for (group, program) in optional_commands {
            if self.selected(group) && !self.runner.available(program) {
                self.warn(format_args!("Missing selected {group} command: {program}"));
                all_ok = false;
            }
        }
        if self.selected("hype-flow") {
            let flow = self.user(".local/bin/hype-flow");
            if !executable(&flow) || !self.user(".config/niri/hype-flow.kdl").is_file() {
                self.warn(format_args!(
                    "Hype Flow installation or Niri shortcuts are missing"
                ));
                all_ok = false;
            }
        }
        if self.selected("editor-neovim") {
            for file in [".config/nvim/init.lua", ".config/nvim/lua/config/lazy.lua"] {
                if !self.user(file).is_file() {
                    all_ok = false;
                    self.warn(format_args!("Missing {file}"));
                }
            }
        }
        const POLKIT_AGENT: &str = "/usr/lib/polkit-gnome/polkit-gnome-authentication-agent-1";
        if executable(&self.system(POLKIT_AGENT)) {
            self.note(format_args!("Polkit agent executable present"));
        } else {
            self.warn(format_args!("Missing polkit agent: {POLKIT_AGENT}"));
            all_ok = false;
        }

        if self.runner.available("niri") {
            let config = self.user(".config/niri/config.kdl");
            if self
                .command("niri", &["validate", "-c", path_arg(&config)?])
                .is_ok()
            {
                self.note(format_args!("Niri config is valid"));
            } else {
                self.warn(format_args!(
                    "Niri config validation failed; check {}",
                    config.display()
                ));
                all_ok = false;
            }
        }
        for relative in critical_files {
            let file = self.user(relative);
            if file.is_file() {
                self.note(format_args!("Found {relative}"));
            } else {
                self.warn(format_args!("Missing: {}", file.display()));
                all_ok = false;
            }
        }
        for name in crate::config::DESKTOP_PROGRAMS {
            let path = self.user(&format!(".config/scripts/{name}"));
            if executable(&path) && self.command(path_arg(&path)?, &["--check"]).is_ok() {
                self.note(format_args!("{name} runtime available"));
            } else {
                self.warn(format_args!(
                    "{name} runtime check failed; verify the installed binary and GTK dependencies"
                ));
                all_ok = false;
            }
        }

        self.validate_fonts();
        for unit in SYSTEM_REQUIRED.iter().copied().chain(
            [
                ("bluetooth", "bluetooth.service"),
                ("docker", "docker.socket"),
            ]
            .into_iter()
            .filter(|(group, _)| self.selected(group))
            .map(|(_, unit)| unit),
        ) {
            all_ok &= self.validate_unit(unit, false, true, true);
        }
        if self.succeeded("systemctl", &["is-enabled", "--quiet", OOMD])
            && self.succeeded("systemctl", &["is-active", "--quiet", OOMD])
        {
            self.note(format_args!("systemd-oomd enabled and running"));
        } else {
            self.warn(format_args!("systemd-oomd must be enabled and running"));
            all_ok = false;
        }
        if !self.system(OLD_OOM_DEST).exists()
            && OOM_FILES.iter().all(|(source, destination)| {
                matches!(
                    (fs::read(self.source.join(source)), fs::read(self.system(destination))),
                    (Ok(source), Ok(installed)) if source == installed
                )
            })
        {
            self.note(format_args!(
                "App memory pressure protection policy installed"
            ));
        } else {
            self.warn(format_args!(
                "App memory pressure protection policy is missing or outdated"
            ));
            all_ok = false;
        }
        let tuning = MEMORY_FILES
            .iter()
            .map(|(source, destination)| {
                (
                    fs::read(self.source.join(source)).ok(),
                    fs::read(self.system(destination)).ok(),
                )
            })
            .collect::<Vec<_>>();
        if tuning
            .iter()
            .all(|(source, installed)| source.is_some() && source == installed)
        {
            self.note(format_args!("Desktop tuning installed"));
            self.validate_live_tuning();
        } else if tuning.iter().any(|(_, installed)| installed.is_some()) {
            self.warn(format_args!(
                "Desktop tuning is outdated. Run the system phase again."
            ));
        } else {
            self.note(format_args!("Desktop tuning not installed (optional)"));
        }
        match self.check_oom_policy() {
            Ok(true) => self.note(format_args!(
                "App memory pressure and swap monitoring enabled"
            )),
            Ok(false) => self.warn(format_args!(
                "Warning: user manager unreachable; live OOM monitoring will apply at login"
            )),
            Err(cause) => {
                self.warn(format_args!(
                    "App OOM monitoring differs from the required 40% for 10 seconds: {cause}"
                ));
                all_ok = false;
            }
        }
        self.validate_session_oom();
        self.validate_trim();

        if self.succeeded("systemctl", &["--user", "show-environment"]) {
            for unit in AUDIO_UNITS {
                all_ok &= self.validate_unit(unit, true, true, true);
            }
            self.validate_unit("hypridle.service", true, false, false);
            all_ok &= self.validate_unit(AUTO_POWER, true, true, self.graphical_session_active());
        } else {
            self.warn(format_args!(
                "Warning: user systemd manager unavailable; skipping live user-service validation"
            ));
        }
        if all_ok {
            self.note(format_args!("All files in place!"));
            Ok(())
        } else {
            Err(error(
                "Validation failed; installation did not complete cleanly",
            ))
        }
    }

    fn validate_live_tuning(&self) {
        let source = |file| fs::read_to_string(self.source.join(file)).unwrap_or_default();
        let sysctl = source(SYSCTL_SOURCE);
        let sysctl = sysctl
            .lines()
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| line.split_once('='))
            .map(|(key, value)| (format!("/proc/sys/{}", key.trim().replace('.', "/")), value));
        let tmpfiles = source(TMPFILES_SOURCE);
        let tmpfiles = tmpfiles.lines().filter_map(|line| {
            match line.split_whitespace().collect::<Vec<_>>()[..] {
                ["w-", path, _, _, _, _, value] => Some((path.to_owned(), value)),
                _ => None,
            }
        });
        for (path, value) in sysctl.chain(tmpfiles) {
            let value = value.trim();
            let Ok(live) = fs::read_to_string(self.system(&path)) else {
                continue;
            };
            let live = live.trim();
            if live != value && !live.contains(&format!("[{value}]")) {
                self.warn(format_args!(
                    "Warning: {path} is {live}, not {value}. Another config overrides it, or it applies after a reboot."
                ));
            }
        }
    }

    fn validate_session_oom(&self) {
        if self
            .user_systemctl(&["show", "-p", "DefaultOOMPolicy"])
            .is_ok_and(|output| output.stdout.trim() != "DefaultOOMPolicy=continue")
        {
            self.warn(format_args!(
                "Warning: a kernel OOM kill still stops a whole app or the session; log in again to load DefaultOOMPolicy=continue"
            ));
        }
        let uid = effective_uid();
        let procs = self.system(&format!(
            "/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/session.slice/niri.service/cgroup.procs"
        ));
        if let Ok(procs) = fs::read_to_string(procs)
            && let count = procs.lines().count()
            && count > 5
        {
            self.warn(format_args!(
                "Warning: niri.service holds {count} processes, and systemd-oomd never closes them. Find the launcher that skips app scopes."
            ));
        }
    }

    fn validate_trim(&self) {
        if self.unit_present(FSTRIM, false) {
            let state = if self.succeeded("systemctl", &["is-enabled", "--quiet", FSTRIM]) {
                "enabled"
            } else {
                "disabled"
            };
            self.note(format_args!("{FSTRIM} {state}"));
        }
        for name in self.discard_blocked() {
            self.note(format_args!(
                "Encrypted disk {name} blocks TRIM. Reboot if the system phase allowed TRIM; otherwise run the system phase."
            ));
        }
    }

    fn validate_fonts(&self) {
        if !self.runner.available("fc-match") {
            self.warn(format_args!(
                "Warning: fontconfig is unavailable; skipping Waybar font validation"
            ));
            return;
        }
        for (family, package) in [
            ("JetBrains Mono", "ttf-jetbrains-mono"),
            ("Symbols Nerd Font", "ttf-nerd-fonts-symbols"),
            ("JetBrainsMono Nerd Font", "ttf-jetbrains-mono-nerd"),
            ("Roboto", "ttf-roboto"),
            ("Material Design Icons", "ttf-material-design-icons-webfont"),
        ] {
            let matched = self.output("fc-match", &["-f", "%{family}\\n", family]);
            if matched.is_ok_and(|output| {
                output.success()
                    && output
                        .stdout
                        .lines()
                        .next()
                        .is_some_and(|line| line.contains(family))
            }) {
                self.note(format_args!("Font: {family}"));
            } else {
                self.warn(format_args!(
                    "Warning: {family} font is unavailable; install {package}"
                ));
            }
        }
    }

    fn validate_unit(&self, unit: &str, user: bool, required: bool, active: bool) -> bool {
        let scope = if user { "user" } else { "system" };
        let severity = if required { "Required" } else { "Optional" };
        if !self.unit_present(unit, user) {
            self.warn(format_args!(
                "{severity} {scope} service unit unavailable: {unit}"
            ));
            return !required;
        }
        let status = |operation| {
            let mut args = vec![operation, "--quiet", unit];
            if user {
                args.insert(0, "--user");
            }
            self.succeeded("systemctl", &args)
        };
        let enabled = status("is-enabled");
        if enabled {
            self.note(format_args!("{scope} service enabled: {unit}"));
        } else {
            self.warn(format_args!(
                "{severity} {scope} service is disabled: {unit}"
            ));
        }
        let running = !active || status("is-active");
        if active {
            if running {
                self.note(format_args!("{scope} service running: {unit}"));
            } else {
                self.warn(format_args!(
                    "{severity} {scope} service is inactive: {unit}"
                ));
            }
        }
        !required || (enabled && running)
    }

    pub fn setup_stealth(&mut self) -> Result<()> {
        if !self.selected("stealth") {
            return Ok(());
        }
        if let Some(missing) = ["tor", "nft", "pkexec"]
            .into_iter()
            .find(|command| !self.runner.available(command))
        {
            self.note(format_args!(
                "{missing} is unavailable; install the stealth package group to use Stealth"
            ));
            return Ok(());
        }
        if let Some(unit) = STEALTH_SERVICES
            .into_iter()
            .find(|unit| self.succeeded("systemctl", &["is-active", "--quiet", unit]))
        {
            self.warn(format_args!(
                "Warning: Stealth was not updated because {unit} is running; run 'hype-install --phase stealth' after stopping it"
            ));
            return Ok(());
        }
        if !self.confirm("Install Stealth routing? It stays off until stealth-start and supports NetworkManager Wi-Fi or Ethernet.")? {
            self.note(format_args!("Stealth installation skipped"));
            return Ok(());
        }
        let aliases = self.source.join("config/zsh/stealth.zsh");
        let assets = self.source.join("system/stealth");
        if !aliases.is_file()
            || STEALTH_CONFIG
                .iter()
                .any(|(name, _, _)| !assets.join(name).is_file())
        {
            return Err(error(format!(
                "Stealth files are missing from {}",
                self.source.display()
            )));
        }
        let build = self.build_stealth()?;
        let binary = build.path().join("stealth");
        let share = self.user(".local/share");
        fs::create_dir_all(&share)?;
        let temporary = tempfile::Builder::new()
            .prefix(".stealth.")
            .tempdir_in(&share)?;
        let staged = temporary.path().join("payload");
        fs::create_dir(&staged)?;
        let commands = temporary.path().join("commands");
        fs::create_dir(&commands)?;
        fs::copy(aliases, commands.join("stealth.zsh"))?;
        for (name, _, _) in STEALTH_CONFIG {
            fs::copy(assets.join(name), staged.join(name))?;
        }
        let staged_binary = staged.join("stealth");
        fs::copy(binary, &staged_binary)?;
        fs::set_permissions(&staged_binary, fs::Permissions::from_mode(0o755))?;

        let installer = std::env::current_exe()?;
        self.command(
            "sudo",
            &[
                "--",
                path_arg(&installer)?,
                "--install-stealth",
                path_arg(&staged)?,
            ],
        )
        .map_err(|cause| {
            error(format!(
                "Stealth installation failed; previous user commands were retained: {cause}"
            ))
        })?;
        crate::config::replace_directory(&commands, &share.join("stealth"))?;
        let previous = share.join("privacy-shield");
        if path_exists(&previous)? {
            if fs::symlink_metadata(&previous)?.is_dir() {
                fs::remove_dir_all(previous)?;
            } else {
                fs::remove_file(previous)?;
            }
        }
        self.note(format_args!(
            "Stealth commands installed. Open a new terminal to use stealth-start, stealth-status, or stealth-stop."
        ));
        Ok(())
    }

    pub fn install_stealth(&mut self, payload: &Path) -> Result<()> {
        if self.root == Path::new("/") && effective_uid() != 0 {
            return Err(error("Run Stealth installation with sudo"));
        }
        for command in [
            "nft",
            "tor",
            "systemd-analyze",
            "systemctl",
            "visudo",
            "pkexec",
            "cp",
        ] {
            if !self.runner.available(command) {
                return Err(error(format!("Missing command: {command}")));
            }
        }
        let _lock = lock_stealth(
            &self.system("/run/stealth.lock"),
            true,
            "Another Stealth operation is in progress; retry after it finishes.",
        )?;
        let old_lock_path = self.system(OLD_LOCK);
        let old_lock = if path_exists(&old_lock_path)? {
            Some(lock_stealth(
                &old_lock_path,
                false,
                "The previous backend is changing state; retry after it finishes.",
            )?)
        } else {
            None
        };

        let stage = tempfile::tempdir()?;
        let binary = payload.join("stealth");
        let staged_binary = stage.path().join("stealth");
        let mut file = open_regular(&binary).map_err(|cause| {
            error(format!(
                "Missing prebuilt native Stealth binary: {}: {cause}",
                binary.display()
            ))
        })?;
        if file.metadata()?.permissions().mode() & 0o111 == 0 {
            return Err(error(format!(
                "Missing prebuilt native Stealth binary: {}",
                binary.display()
            )));
        }
        let mut magic = [0; 4];
        if file.read_exact(&mut magic).is_err() || &magic != b"\x7fELF" {
            return Err(error(
                "Stealth backend must be a prebuilt native ELF executable.",
            ));
        }
        let mut snapshot = magic.to_vec();
        file.read_to_end(&mut snapshot)?;
        fs::write(&staged_binary, &snapshot)?;
        fs::set_permissions(&staged_binary, fs::Permissions::from_mode(0o700))?;
        if !self
            .output(path_arg(&staged_binary)?, &["version"])
            .is_ok_and(|output| {
                output.success() && output.stdout.trim_end_matches('\n') == "stealth-transparent-v2"
            })
        {
            return Err(error(
                "Native Stealth binary has an unsupported version or cannot run.",
            ));
        }

        let torrc_path = self.system(TORRC);
        if !torrc_path.is_file() {
            return Err(error(format!(
                "Missing Tor configuration: {}",
                torrc_path.display()
            )));
        }

        // Snapshot the unprivileged payload before validating or publishing its contents.
        for (name, _, _) in STEALTH_CONFIG {
            let mut bytes = Vec::new();
            open_regular(&payload.join(name))?.read_to_end(&mut bytes)?;
            fs::write(stage.path().join(name), bytes)?;
        }
        let torrc = fs::read_to_string(&torrc_path)?;
        let base = without_stealth_includes(&torrc);
        let rewritten = format!("{}\n\n%include {TOR_DROPIN}\n", base.trim_end_matches('\n'));
        let same = |path: &str, new: &[u8]| fs::read(self.system(path)).is_ok_and(|old| old == new);
        if torrc == rewritten
            && same(STEALTH_BINARY, &snapshot)
            && STEALTH_CONFIG.iter().all(|(name, path, _)| {
                fs::read(stage.path().join(name)).is_ok_and(|new| same(path, &new))
            })
            && LEGACY_FILES
                .iter()
                .all(|(path, _)| fs::symlink_metadata(self.system(path)).is_err())
        {
            self.note(format_args!("Stealth backend is already up to date"));
            return Ok(());
        }
        self.check_stealth_inactive()?;
        let preview = stage.path().join("torrc.preview");
        let mut preview_contents = base.as_bytes().to_vec();
        preview_contents.extend(fs::read(stage.path().join("torrc.conf"))?);
        fs::write(&preview, preview_contents)?;
        self.command("tor", &["--verify-config", "-f", path_arg(&preview)?])?;
        self.command(
            "nft",
            &[
                "-c",
                "-D",
                "uplink=\"wlan0\"",
                "-f",
                path_arg(&stage.path().join("stealth.nft"))?,
            ],
        )?;
        self.command(
            "visudo",
            &["-cqf", path_arg(&stage.path().join("stealth.sudoers"))?],
        )?;

        let backups = self.system("/var/backups/stealth");
        create_directory(&backups, 0o700)?;
        let backup = tempfile::Builder::new()
            .prefix("install.")
            .tempdir_in(&backups)?
            .keep();
        let torrc_backup = self.backup_stealth_files(&backup)?;

        let mut created = Vec::new();
        for (path, _) in STEALTH_DIRECTORIES {
            let path = self.system(path);
            if !path_exists(&path)? {
                created.push(path);
            }
        }
        let old_unit_enabled = self.system(OLD_UNIT).exists()
            && self.succeeded(
                "systemctl",
                &["is-enabled", "--quiet", "privacy-shield.service"],
            );
        let install = self
            .publish_stealth(stage.path(), &snapshot, &rewritten, old_unit_enabled)
            .and_then(|()| {
                if old_lock.is_some() {
                    fs::remove_file(old_lock_path)?;
                }
                Ok(())
            });
        if let Err(cause) = install {
            let rollback =
                self.restore_stealth_files(&backup, &torrc_backup, &created, old_unit_enabled);
            return Err(error(match rollback {
                Ok(()) => format!(
                    "Stealth installation failed; previous files restored from {}: {cause}",
                    backup.display()
                ),
                Err(rollback) => format!(
                    "Stealth installation failed: {cause}. Rollback incomplete: {rollback}. Recovery backup: {}",
                    backup.display()
                ),
            }));
        }
        let _ = fs::remove_dir(self.system("/run/privacy-shield"));
        self.note(format_args!(
            "Installed Stealth backend. Backup: {}",
            backup.display()
        ));
        self.note(format_args!(
            "Service is inactive. Use stealth-start, stealth-status, and stealth-stop in a new terminal."
        ));
        self.note(format_args!(
            "Stealth requires a NetworkManager Wi-Fi or Ethernet default route and a Tor service account named tor."
        ));
        Ok(())
    }

    fn check_stealth_inactive(&self) -> Result<()> {
        for service in STEALTH_SERVICES {
            if self.succeeded("systemctl", &["is-active", "--quiet", service]) {
                return Err(error(format!("Stop {service} before installing Stealth.")));
            }
        }
        for table in ["stealth", "privacy_shield"] {
            if self.succeeded("nft", &["list", "table", "inet", table]) {
                return Err(error(format!(
                    "The {table} firewall is active; stop it before installing."
                )));
            }
        }
        for path in ["/run/stealth/state", "/run/privacy-shield/state"] {
            let path = self.system(path);
            if path_exists(&path)? {
                return Err(error(format!(
                    "Saved state remains at {}; recover the service before installing.",
                    path.display()
                )));
            }
        }
        Ok(())
    }

    fn backup_stealth_files(&self, backup: &Path) -> Result<PathBuf> {
        for (path, name) in STEALTH_FILES.iter().chain(LEGACY_FILES) {
            let source = self.system(path);
            if path_exists(&source)? {
                self.command(
                    "cp",
                    &[
                        "-a",
                        "--",
                        path_arg(&source)?,
                        path_arg(&backup.join(name))?,
                    ],
                )?;
            } else {
                fs::write(backup.join(format!("{name}.absent")), b"")?;
            }
        }
        let torrc = self.system(TORRC);
        if fs::symlink_metadata(&torrc)?.is_symlink() {
            let target = backup.join("torrc-target");
            self.command("cp", &["-aL", "--", path_arg(&torrc)?, path_arg(&target)?])?;
            Ok(target)
        } else {
            Ok(backup.join("torrc"))
        }
    }

    fn restore_stealth_files(
        &self,
        backup: &Path,
        torrc: &Path,
        created: &[PathBuf],
        old_unit_enabled: bool,
    ) -> Result<()> {
        let mut errors = Vec::new();
        for (path, name) in STEALTH_FILES.iter().chain(LEGACY_FILES) {
            let restore = || -> Result<()> {
                let destination = self.system(path);
                if *path == TORRC {
                    // Tor's administrator-owned file or symlink keeps its identity and permissions.
                    fs::write(destination, fs::read(torrc)?)?;
                } else {
                    remove_file_if_present(&destination)?;
                    if !backup.join(format!("{name}.absent")).exists() {
                        self.command(
                            "cp",
                            &[
                                "-a",
                                "--",
                                path_arg(&backup.join(name))?,
                                path_arg(&destination)?,
                            ],
                        )?;
                    }
                }
                Ok(())
            };
            if let Err(cause) = restore() {
                errors.push(format!("{path}: {cause}"));
            }
        }
        for directory in created {
            match fs::remove_dir(directory) {
                Err(cause)
                    if !matches!(
                        cause.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
                    ) =>
                {
                    errors.push(format!("{}: {cause}", directory.display()));
                }
                _ => {}
            }
        }
        if let Err(cause) = self.command("systemctl", &["daemon-reload"]) {
            errors.push(cause.to_string());
        }
        if old_unit_enabled
            && let Err(cause) = self.command("systemctl", &["enable", "privacy-shield.service"])
        {
            errors.push(cause.to_string());
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(error(errors.join(", ")))
        }
    }

    fn publish_stealth(
        &self,
        stage: &Path,
        binary: &[u8],
        rewritten_torrc: &str,
        old_unit_enabled: bool,
    ) -> Result<()> {
        self.write_system(STEALTH_BINARY, binary, 0o755)?;
        for (path, mode) in STEALTH_DIRECTORIES {
            create_directory(&self.system(path), *mode)?;
        }
        for (name, path, mode) in STEALTH_CONFIG {
            self.write_system(path, &fs::read(stage.join(name))?, *mode)?;
        }
        let sudoers = self.system(SUDOERS);
        let report = self.checked_output("visudo", &["-c"])?;
        if !report.stdout.contains(&format!("{}:", sudoers.display())) {
            self.warn(format_args!(
                "Warning: /etc/sudoers does not include {SUDOERS}; sudo keeps its pty for Stealth."
            ));
        }

        let torrc = self.system(TORRC);
        fs::write(&torrc, rewritten_torrc)?;
        let verify_tor = ["--verify-config", "-f", path_arg(&torrc)?];
        self.command("tor", &verify_tor)?;
        self.command(
            "systemd-analyze",
            &[
                "verify",
                path_arg(&self.system(STEALTH_UNIT))?,
                "tor.service",
            ],
        )?;
        if old_unit_enabled {
            self.command("systemctl", &["disable", "privacy-shield.service"])?;
        }
        self.command("systemctl", &["daemon-reload"])?;

        for (path, _) in LEGACY_FILES {
            if *path != OLD_LOG {
                remove_file_if_present(&self.system(path))?;
            }
        }
        let old_log = self.system(OLD_LOG);
        let log = self.system(STEALTH_LOG);
        if old_log.exists() {
            if log.exists() {
                fs::remove_file(old_log)?;
            } else {
                fs::rename(old_log, &log)?;
            }
        }
        if log.exists() {
            fs::set_permissions(log, fs::Permissions::from_mode(0o600))?;
        }
        self.command("tor", &verify_tor)?;
        self.command("systemctl", &["daemon-reload"])
    }
}

fn path_exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(cause) => Err(cause),
    }
}

fn open_regular(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(format!(
            "Expected a regular file: {}",
            path.display()
        )));
    }
    Ok(file)
}

struct StealthLock(File);
impl Drop for StealthLock {
    fn drop(&mut self) {
        // An unrelated child fork may briefly retain the fd before exec closes it.
        let _ = self.0.unlock();
    }
}

fn lock_stealth(path: &Path, create: bool, conflict: &str) -> Result<StealthLock> {
    let file = OpenOptions::new()
        .read(true)
        .write(create)
        .create(create)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != effective_uid() {
        return Err(error(format!(
            "Unsafe Stealth lock file: {}",
            path.display()
        )));
    }
    file.try_lock()
        .map_err(|cause| error(format!("{conflict} ({cause})")))?;
    Ok(StealthLock(file))
}

fn create_directory(path: &Path, mode: u32) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

fn remove_file_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn without_stealth_includes(torrc: &str) -> String {
    let include = format!("%include {TOR_DROPIN}");
    let old_include = format!("%include {OLD_DROPIN}");
    let mut base = String::new();
    for line in torrc.split_terminator('\n') {
        if line != include && line != old_include {
            base.push_str(line);
            base.push('\n');
        }
    }
    base
}

#[cfg(test)]
mod lock_tests {
    use super::*;
    #[test]
    fn completed_operation_releases_lock_even_if_a_child_inherited_a_descriptor() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("lock");
        let lock = lock_stealth(&path, true, "busy").unwrap();
        let inherited = lock.0.try_clone().unwrap();
        drop(lock);
        assert!(lock_stealth(&path, true, "busy").is_ok());
        drop(inherited);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn oom_limit_matches_the_shipped_drop_in_percentage() {
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let drop_in = fs::read_to_string(repository.join(OOM_FILES[0].0)).unwrap();
        let percent: u64 = drop_in
            .lines()
            .find_map(|line| {
                line.strip_prefix("ManagedOOMMemoryPressureLimit=")?
                    .strip_suffix('%')?
                    .parse()
                    .ok()
            })
            .unwrap();
        let (_, limit) = OOM_PROPERTIES
            .iter()
            .find(|(name, _)| *name == "ManagedOOMMemoryPressureLimit")
            .unwrap();
        assert_eq!(*limit, (percent * (1 << 32) / 100).to_string());
    }
}
