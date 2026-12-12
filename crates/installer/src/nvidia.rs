use crate::{Installer, NvidiaNotice, Result, error};
use std::{collections::BTreeSet, fs, io::ErrorKind, path::Path};

/// First PCI device ID of Turing, the oldest generation the open modules support.
const OPEN_MIN: u16 = 0x1E00;
/// First PCI device ID of Maxwell, the oldest generation the 580 driver supports.
const LEGACY_MIN: u16 = 0x1340;
const SECURE_BOOT: &str =
    "/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";

#[derive(Debug, Clone, Copy, PartialEq)]
enum Driver {
    Open,
    Legacy580,
    Nouveau,
}

fn driver_for(device: u16) -> Driver {
    match device {
        OPEN_MIN.. => Driver::Open,
        LEGACY_MIN.. => Driver::Legacy580,
        _ => Driver::Nouveau,
    }
}

#[derive(Debug, PartialEq)]
struct Kernel {
    release: String,
    headers: String,
}

#[derive(Debug, PartialEq)]
enum Decision {
    NoGpu,
    /// The reason is shown to the user.
    Skip(String),
    Install {
        driver: Driver,
        kernels: Vec<Kernel>,
    },
}

fn skip(reason: impl Into<String>) -> Result<Decision> {
    Ok(Decision::Skip(reason.into()))
}

fn package_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"@._+-".contains(&byte))
}

impl Installer {
    /// PCI device IDs of NVIDIA display controllers. Their audio and USB
    /// functions use other classes and unrelated ID ranges.
    fn nvidia_gpus(&self) -> Result<Vec<u16>> {
        let devices = match fs::read_dir(self.system("/sys/bus/pci/devices")) {
            Ok(devices) => devices,
            Err(cause) if cause.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(cause) => return Err(cause.into()),
        };
        let mut found = Vec::new();
        for entry in devices {
            let path = entry?.path();
            let read = |name: &str| fs::read_to_string(path.join(name)).unwrap_or_default();
            if read("vendor").trim() == "0x10de" && read("class").starts_with("0x03") {
                let id = read("device");
                found.push(u16::from_str_radix(id.trim().trim_start_matches("0x"), 16)?);
            }
        }
        Ok(found)
    }

    /// Decides what to do without changing the system.
    fn nvidia_decision(&self) -> Result<Decision> {
        let mut drivers = self.nvidia_gpus()?.into_iter().map(driver_for);
        let Some(driver) = drivers.next() else {
            return Ok(Decision::NoGpu);
        };
        if drivers.any(|other| other != driver) {
            return skip("These NVIDIA GPUs need different drivers, so none was installed.");
        }
        if driver == Driver::Nouveau {
            return skip(
                "This GPU is too old for an NVIDIA driver that works with Niri. Keeping the open-source nouveau driver.",
            );
        }
        let installed = "An NVIDIA driver is already installed. Leaving it unchanged.";
        if self.system("/usr/bin/nvidia-uninstall").exists() {
            return skip(installed);
        }
        match self.output("pacman", &["-T", "NVIDIA-MODULE"])?.code {
            0 => return skip(installed),
            127 => {}
            _ => return skip("Could not check for an installed NVIDIA driver."),
        }
        match fs::read(self.system(SECURE_BOOT)) {
            Ok(value) if value.get(4) != Some(&1) => {}
            Err(cause) if cause.kind() == ErrorKind::NotFound => {}
            _ => {
                return skip(
                    "Secure Boot is on or could not be checked. An unsigned NVIDIA driver would not load, so none was installed.",
                );
            }
        }
        let mut kernels = Vec::new();
        for entry in fs::read_dir(self.system("/usr/lib/modules"))? {
            let entry = entry?;
            // Directories without pkgbase are leftovers, not installed kernels.
            let pkgbase = match fs::read_to_string(entry.path().join("pkgbase")) {
                Ok(pkgbase) => pkgbase,
                Err(cause) if cause.kind() == ErrorKind::NotFound => continue,
                Err(cause) => return Err(cause.into()),
            };
            let pkgbase = pkgbase.trim();
            if !package_name(pkgbase) {
                return skip(format!("Unrecognised kernel package name: {pkgbase}"));
            }
            let headers = format!("{pkgbase}-headers");
            if !self.output("pacman", &["-T", &headers])?.success()
                && !self.output("pacman", &["-Si", &headers])?.success()
            {
                return skip(format!(
                    "Kernel headers {headers} are not available, so the NVIDIA driver cannot be built."
                ));
            }
            kernels.push(Kernel {
                release: entry.file_name().to_string_lossy().into_owned(),
                headers,
            });
        }
        if kernels.is_empty() {
            return skip("Could not identify an installed kernel.");
        }
        kernels.sort_by(|a, b| a.release.cmp(&b.release));
        Ok(Decision::Install { driver, kernels })
    }
}

/// Ignores Ctrl+C, terminal hangup and termination until dropped, so the
/// installer cannot exit between adding the driver and rolling it back.
/// Child commands inherit the ignored signals. The TUI's own handlers return
/// on drop.
struct HoldSignals(Vec<(libc::c_int, libc::sigaction)>);

impl HoldSignals {
    fn new() -> Self {
        let mut saved = Vec::new();
        for signal in [libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGHUP] {
            unsafe {
                let mut ignore: libc::sigaction = std::mem::zeroed();
                ignore.sa_sigaction = libc::SIG_IGN;
                let mut previous: libc::sigaction = std::mem::zeroed();
                if libc::sigaction(signal, &ignore, &mut previous) == 0 {
                    saved.push((signal, previous));
                }
            }
        }
        Self(saved)
    }
}

impl Drop for HoldSignals {
    fn drop(&mut self) {
        for (signal, previous) in &self.0 {
            unsafe { libc::sigaction(*signal, previous, std::ptr::null_mut()) };
        }
    }
}

fn notice(message: impl Into<String>) -> NvidiaNotice {
    NvidiaNotice {
        message: message.into(),
        reboot_unsafe: false,
    }
}

/// Every kernel needs a built and installed module, or it boots without one
/// while the driver packages keep nouveau blacklisted.
fn built_for_all(status: &str, kernels: &[Kernel]) -> bool {
    kernels.iter().all(|kernel| {
        status.lines().any(|line| {
            line.starts_with("nvidia/")
                && line.split(',').nth(1).map(str::trim) == Some(kernel.release.as_str())
                && line
                    .rsplit_once(": ")
                    .is_some_and(|(_, state)| state.starts_with("installed"))
        })
    })
}

impl Installer {
    /// Installs the matching NVIDIA driver. A driver problem is recorded in
    /// `self.nvidia` and never fails the desktop install.
    pub fn setup_nvidia(&mut self) -> Result<()> {
        if !self.selected("hardware-nvidia") {
            return Ok(());
        }
        let outcome = self.nvidia_decision().and_then(|decision| match decision {
            Decision::NoGpu => Ok(None),
            Decision::Skip(reason) => Ok(Some(notice(reason))),
            Decision::Install { driver, kernels } => {
                self.install_nvidia(driver, &kernels).map(Some)
            }
        });
        // Errors that reach here happened before any driver package was added.
        self.nvidia = outcome.unwrap_or_else(|cause| {
            Some(notice(format!("NVIDIA driver setup was skipped: {cause}")))
        });
        if let Some(result) = &self.nvidia {
            self.warn(format_args!("{}", result.message));
        }
        Ok(())
    }

    fn installed_packages(&self) -> Result<BTreeSet<String>> {
        let listed = self.output("pacman", &["-Qq"])?;
        if !listed.success() {
            return Err(error("Could not list installed packages"));
        }
        Ok(listed.stdout.lines().map(str::to_owned).collect())
    }

    fn install_nvidia(&self, driver: Driver, kernels: &[Kernel]) -> Result<NvidiaNotice> {
        let mut headers = Vec::new();
        for kernel in kernels {
            // Headers outside the repos were already found installed.
            if self.output("pacman", &["-Si", &kernel.headers])?.success() {
                headers.push(kernel.headers.as_str());
            }
        }
        if !headers.is_empty() {
            let mut args = vec!["pacman", "-S", "--needed", "--noconfirm"];
            args.extend(headers);
            self.command("sudo", &args)?;
        }
        let before = self.installed_packages()?;
        let log = tempfile::Builder::new()
            .prefix("hype-niri-nvidia-")
            .suffix(".log")
            .tempfile()?
            .keep()
            .map_err(|cause| cause.error)?
            .1;
        let packages: &[&str] = match driver {
            Driver::Legacy580 => &["nvidia-580xx-dkms", "nvidia-580xx-utils"],
            _ => &["nvidia-open-dkms", "nvidia-utils", "libva-nvidia-driver"],
        };
        self.note(format_args!(
            "Installing the NVIDIA driver. Ctrl+C is ignored until it is installed or undone."
        ));
        self.runner.shield(true)?;
        let hold = HoldSignals::new();
        let installed = self.install_driver(driver, packages, &log).and_then(|()| {
            let status = self.output("dkms", &["status"])?;
            if status.success() && built_for_all(&status.stdout, kernels) {
                Ok(())
            } else {
                Err(error("DKMS did not build the module for every kernel"))
            }
        });
        let result = match installed {
            Ok(()) => notice(format!("Installed {}.", packages.join(", "))),
            Err(cause) => self.roll_back_nvidia(&before, packages, &cause.to_string(), &log),
        };
        drop(hold);
        let _ = self.runner.shield(false);
        Ok(result)
    }

    fn install_driver(&self, driver: Driver, packages: &[&str], log: &Path) -> Result<()> {
        if driver == Driver::Legacy580 {
            let aur: Vec<_> = packages.iter().map(|name| format!("aur/{name}")).collect();
            let mut args = vec!["-S", "--aur", "--needed"];
            // Shielded commands cannot read the terminal, so yay must not ask.
            args.extend(crate::packages::AUR_ANSWERS);
            args.extend(aur.iter().map(String::as_str));
            self.runner.run_logged("yay", &args, log)
        } else {
            let mut args = vec!["pacman", "-S", "--needed", "--noconfirm"];
            args.extend(packages);
            self.runner.run_logged("sudo", &args, log)
        }
    }

    /// Removes only the NVIDIA packages this run added. Runs to completion even
    /// after the user interrupts, since stopping here can break the next boot.
    fn roll_back_nvidia(
        &self,
        before: &BTreeSet<String>,
        packages: &[&str],
        cause: &str,
        log: &Path,
    ) -> NvidiaNotice {
        let failed = format!("NVIDIA driver installation failed: {cause}");
        // On its own last line, so copying it picks up nothing else.
        let log = format!("Log: {}", log.display());
        // If the added set stays unknown, suggest only what is installed and new.
        let candidates: Vec<_> = packages
            .iter()
            .copied()
            .filter(|name| !before.contains(*name))
            .collect();
        let mut recovery = if candidates.is_empty() {
            "sudo mkinitcpio -P".to_owned()
        } else {
            format!(
                "sudo pacman -Rns $(pacman -Qq {}); sudo mkinitcpio -P",
                candidates.join(" ")
            )
        };
        let removed = self.installed_packages().and_then(|after| {
            let added: Vec<_> = after
                .difference(before)
                .map(String::as_str)
                .filter(|name| name.starts_with("nvidia") || name.starts_with("libva-nvidia"))
                .collect();
            if added.is_empty() {
                return Ok(());
            }
            recovery = format!("sudo pacman -Rns {}; sudo mkinitcpio -P", added.join(" "));
            let mut args = vec!["pacman", "-Rns", "--noconfirm"];
            args.extend(added);
            self.command("sudo", &args)?;
            recovery = "sudo mkinitcpio -P".to_owned();
            // An initramfs built meanwhile may still blacklist nouveau.
            if self.runner.available("mkinitcpio") {
                self.command("sudo", &["mkinitcpio", "-P"])?;
            }
            Ok(())
        });
        match removed {
            Ok(()) => notice(format!(
                "{failed}. The changes were undone and the previous graphics driver is kept.\n{log}"
            )),
            Err(removal) => NvidiaNotice {
                message: format!(
                    "{failed}. Undoing it also failed ({removal}), so do not reboot. First run: {recovery}\n{log}"
                ),
                reboot_unsafe: true,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CommandOutput, Runner};
    use std::{
        cell::RefCell,
        collections::{HashMap, VecDeque},
        rc::Rc,
    };

    #[derive(Default)]
    struct State {
        calls: Vec<String>,
        replies: HashMap<String, VecDeque<(i32, String)>>,
        failures: Vec<String>,
        interrupt_on: Option<String>,
        /// A real signal sent to this process when a call starts with the prefix.
        signal_on: Option<(String, libc::c_int)>,
        interrupted: bool,
        cleaning: bool,
    }
    struct Fake(Rc<RefCell<State>>);
    impl Runner for Fake {
        fn output(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
            let call = format!("{program} {}", args.join(" "));
            let mut state = self.0.borrow_mut();
            let signal = state
                .signal_on
                .take_if(|(prefix, _)| call.starts_with(prefix.as_str()));
            if let Some((_, signal)) = signal {
                unsafe { libc::raise(signal) };
            }
            if state
                .interrupt_on
                .as_ref()
                .is_some_and(|p| call.starts_with(p))
            {
                state.interrupt_on = None;
                state.interrupted = true;
                state.calls.push(call);
                return Err(crate::error("Installation interrupted"));
            }
            if state.interrupted && !state.cleaning {
                return Err(crate::error("Installation interrupted"));
            }
            state.calls.push(call.clone());
            let (code, stdout) = state
                .replies
                .get_mut(&call)
                .and_then(VecDeque::pop_front)
                .unwrap_or_else(|| {
                    let missing = call == "pacman -T NVIDIA-MODULE";
                    (if missing { 127 } else { 0 }, String::new())
                });
            Ok(CommandOutput {
                code,
                stdout,
                stderr: String::new(),
            })
        }
        fn run(&self, program: &str, args: &[&str]) -> Result<()> {
            let call = format!("{program} {}", args.join(" "));
            let failed = self.0.borrow().failures.iter().any(|f| call.starts_with(f));
            if self.output(program, args)?.success() && !failed {
                Ok(())
            } else {
                Err(crate::error(format!("{program} failed")))
            }
        }
        fn confirm(&self, _: &str) -> Result<bool> {
            panic!("NVIDIA setup must not prompt")
        }
        fn input(&self, _: &str) -> Result<String> {
            panic!("NVIDIA setup must not prompt")
        }
        fn available(&self, _: &str) -> bool {
            true
        }
        fn message(&self, _: std::fmt::Arguments<'_>, _: bool) {}
        fn shield(&self, active: bool) -> Result<()> {
            self.0.borrow_mut().cleaning = active;
            Ok(())
        }
    }

    // Signal dispositions are process-wide, so fixtures run one at a time.
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    struct Fixture {
        _serial: std::sync::MutexGuard<'static, ()>,
        _dir: tempfile::TempDir,
        installer: Installer,
        state: Rc<RefCell<State>>,
    }
    impl Fixture {
        fn empty() -> Self {
            let serial = SERIAL.lock().unwrap_or_else(|poison| poison.into_inner());
            let dir = tempfile::tempdir().unwrap();
            let state = Rc::new(RefCell::new(State::default()));
            let installer = Installer {
                source: dir.path().join("source"),
                home: dir.path().join("home"),
                root: dir.path().join("system"),
                backup: None,
                build_dir: None,
                nvidia: None,
                optional_groups: Some(vec!["hardware-nvidia".into()]),
                runner: Box::new(Fake(state.clone())),
            };
            Self {
                _serial: serial,
                _dir: dir,
                installer,
                state,
            }
        }
        /// An RTX 4060 with one stock kernel.
        fn card(device: &str) -> Self {
            let fixture = Self::empty();
            fixture.gpu("01:00.0", "0x10de", "0x030000", device);
            fixture.kernel("7.0-arch", "linux");
            fixture
        }
        fn file(&self, path: &str, contents: &[u8]) {
            let path = self.installer.system(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
        fn gpu(&self, slot: &str, vendor: &str, class: &str, device: &str) {
            for (name, value) in [("vendor", vendor), ("class", class), ("device", device)] {
                self.file(
                    &format!("/sys/bus/pci/devices/{slot}/{name}"),
                    format!("{value}\n").as_bytes(),
                );
            }
        }
        fn kernel(&self, release: &str, pkgbase: &str) {
            self.file(
                &format!("/usr/lib/modules/{release}/pkgbase"),
                format!("{pkgbase}\n").as_bytes(),
            );
        }
        fn reply(&self, call: &str, code: i32, stdout: &str) {
            self.state
                .borrow_mut()
                .replies
                .entry(call.into())
                .or_default()
                .push_back((code, stdout.into()));
        }
        fn mutated(&self) -> bool {
            self.state
                .borrow()
                .calls
                .iter()
                .any(|call| call.starts_with("sudo") || call.starts_with("yay"))
        }
        fn decision(&self) -> Decision {
            self.installer.nvidia_decision().unwrap()
        }
        fn installs(&self, expected: Driver) {
            match self.decision() {
                Decision::Install { driver, .. } => assert_eq!(driver, expected),
                other => panic!("expected install, got {other:?}"),
            }
        }
        fn skips(&self, reason: &str) {
            match self.decision() {
                Decision::Skip(message) => {
                    assert!(message.contains(reason), "{message}")
                }
                other => panic!("expected skip, got {other:?}"),
            }
            assert!(!self.mutated());
        }
    }

    const SECURE_BOOT: &str =
        "/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";

    #[test]
    fn id_boundaries_pick_the_driver() {
        for (id, driver) in [
            (0x128b, Driver::Nouveau),
            (0x133f, Driver::Nouveau),
            (0x1340, Driver::Legacy580),
            (0x1380, Driver::Legacy580),
            (0x1b80, Driver::Legacy580),
            (0x1d81, Driver::Legacy580),
            (0x1dff, Driver::Legacy580),
            (0x1e00, Driver::Open),
            (0x1f82, Driver::Open),
            (0x28e0, Driver::Open),
        ] {
            assert_eq!(driver_for(id), driver, "{id:#06x}");
        }
    }
    #[test]
    fn no_nvidia_gpu() {
        let f = Fixture::empty();
        f.gpu("65:00.0", "0x1002", "0x030000", "0x1900");
        assert_eq!(f.decision(), Decision::NoGpu);
    }
    #[test]
    fn missing_sysfs_is_no_gpu() {
        assert_eq!(Fixture::empty().decision(), Decision::NoGpu);
    }
    #[test]
    fn audio_function_ignored() {
        let f = Fixture::card("0x28e0");
        f.gpu("01:00.1", "0x10de", "0x040300", "0x1000");
        f.installs(Driver::Open);
    }
    #[test]
    fn three_d_controller_counts() {
        let f = Fixture::empty();
        f.gpu("01:00.0", "0x10de", "0x030200", "0x28e0");
        f.kernel("7.0-arch", "linux");
        f.installs(Driver::Open);
    }
    #[test]
    fn identical_class_cards_install() {
        let f = Fixture::card("0x28e0");
        f.gpu("02:00.0", "0x10de", "0x030000", "0x1f82");
        f.installs(Driver::Open);
    }
    #[test]
    fn mixed_generations_skip() {
        let f = Fixture::card("0x28e0");
        f.gpu("02:00.0", "0x10de", "0x030000", "0x1b80");
        f.skips("different drivers");
    }
    #[test]
    fn kepler_keeps_nouveau() {
        Fixture::card("0x128b").skips("nouveau");
    }
    #[test]
    fn module_provider_skips() {
        let f = Fixture::card("0x28e0");
        f.reply("pacman -T NVIDIA-MODULE", 0, "");
        f.skips("already installed");
    }
    #[test]
    fn unknown_module_query_skips() {
        let f = Fixture::card("0x28e0");
        f.reply("pacman -T NVIDIA-MODULE", 1, "");
        f.skips("Could not check");
    }
    #[test]
    fn run_file_driver_skips() {
        let f = Fixture::card("0x28e0");
        f.file("/usr/bin/nvidia-uninstall", b"");
        f.skips("already installed");
    }
    #[test]
    fn secure_boot_skips() {
        let f = Fixture::card("0x28e0");
        f.file(SECURE_BOOT, &[6, 0, 0, 0, 1]);
        f.skips("Secure Boot");
    }
    #[test]
    fn secure_boot_off_installs() {
        let f = Fixture::card("0x28e0");
        f.file(SECURE_BOOT, &[6, 0, 0, 0, 0]);
        f.installs(Driver::Open);
    }
    #[test]
    fn unticked_group_changes_nothing() {
        let mut f = Fixture::card("0x28e0");
        f.installer.optional_groups = Some(Vec::new());
        f.installer.setup_nvidia().unwrap();
        assert!(f.state.borrow().calls.is_empty());
        assert!(f.installer.nvidia.is_none());
    }
    #[test]
    fn missing_headers_skip() {
        let f = Fixture::card("0x28e0");
        f.kernel("7.0-custom", "linux-custom");
        f.reply("pacman -T linux-custom-headers", 127, "");
        f.reply("pacman -Si linux-custom-headers", 1, "");
        f.skips("linux-custom-headers");
    }
    #[test]
    fn no_known_kernel_skips() {
        let f = Fixture::empty();
        f.gpu("01:00.0", "0x10de", "0x030000", "0x28e0");
        f.file("/usr/lib/modules/6.0-stale/modules.dep", b"");
        f.skips("kernel");
    }
    #[test]
    fn all_kernels_listed() {
        let f = Fixture::card("0x28e0");
        f.kernel("7.0-hardened", "linux-hardened");
        f.file("/usr/lib/modules/6.0-stale/modules.dep", b"");
        let Decision::Install { kernels, .. } = f.decision() else {
            panic!("expected install");
        };
        let found: Vec<_> = kernels
            .iter()
            .map(|k| (k.release.as_str(), k.headers.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                ("7.0-arch", "linux-headers"),
                ("7.0-hardened", "linux-hardened-headers")
            ]
        );
    }

    const DRIVER: &str = "sudo pacman -S --needed --noconfirm nvidia-open-dkms";
    const REMOVE: &str = "sudo pacman -Rns";
    const BOTH: &str = "nvidia/620.73.04, 7.0-arch, x86_64: installed\n\
                        nvidia/620.73.04, 7.0-hardened, x86_64: installed\n";

    /// Two kernels; `pacman -Qq` answers `before` and then `after`.
    fn machine(dkms: &str, before: &str, after: &str) -> Fixture {
        let f = Fixture::card("0x28e0");
        f.kernel("7.0-hardened", "linux-hardened");
        f.reply("dkms status", 0, dkms);
        f.reply("pacman -Qq", 0, before);
        f.reply("pacman -Qq", 0, after);
        f
    }
    const AFTER: &str = "dkms\nlibva-nvidia-driver\nnvidia-open-dkms\nnvidia-utils\n";

    impl Fixture {
        fn setup(&mut self) {
            self.installer.setup_nvidia().unwrap();
        }
        fn fail(&self, prefix: &str) {
            self.state.borrow_mut().failures.push(prefix.into());
        }
        fn calls(&self, prefix: &str) -> Vec<String> {
            let state = self.state.borrow();
            let found = state.calls.iter().filter(|c| c.starts_with(prefix));
            found.cloned().collect()
        }
        fn position(&self, prefix: &str) -> usize {
            let state = self.state.borrow();
            let found = state.calls.iter().position(|c| c.starts_with(prefix));
            found.unwrap_or_else(|| panic!("no call {prefix}: {:?}", state.calls))
        }
        fn notice(&self) -> &crate::NvidiaNotice {
            self.installer.nvidia.as_ref().expect("a notice")
        }
    }

    #[test]
    fn open_install_succeeds() {
        let mut f = machine(BOTH, "base\n", AFTER);
        f.setup();
        let headers = "sudo pacman -S --needed --noconfirm linux-headers linux-hardened-headers";
        assert!(f.position(headers) < f.position(DRIVER));
        assert_eq!(
            f.calls(DRIVER),
            [format!("{DRIVER} nvidia-utils libva-nvidia-driver")]
        );
        assert!(f.calls(REMOVE).is_empty());
        assert!(!f.notice().reboot_unsafe);
    }
    #[test]
    fn legacy_uses_aur() {
        let mut f = Fixture::card("0x1b80");
        f.reply(
            "dkms status",
            0,
            "nvidia/580.1, 7.0-arch, x86_64: installed\n",
        );
        f.setup();
        let calls = f.calls("yay -S --aur --needed");
        assert_eq!(calls.len(), 1);
        assert!(calls[0].ends_with("aur/nvidia-580xx-dkms aur/nvidia-580xx-utils"));
        assert!(f.calls(REMOVE).is_empty());
    }
    #[test]
    fn repo_less_installed_headers_are_not_reinstalled() {
        let mut f = Fixture::card("0x28e0");
        f.reply("pacman -Si linux-headers", 1, "");
        f.reply("dkms status", 0, BOTH);
        f.setup();
        assert!(
            f.calls("sudo pacman -S --needed --noconfirm linux-headers")
                .is_empty()
        );
        assert_eq!(f.calls(DRIVER).len(), 1);
    }
    #[test]
    fn dkms_suffix_is_installed() {
        let status = BOTH.replace(": installed\n", ": installed (Original modules exist)\n");
        let mut f = machine(&status, "base\n", AFTER);
        f.setup();
        assert!(f.calls(REMOVE).is_empty());
    }
    #[test]
    fn dkms_not_installed_rolls_back() {
        let first = "nvidia/620.73.04, 7.0-arch, x86_64: installed\n";
        for second in ["built", "added", ""] {
            let mut status = first.to_owned();
            if !second.is_empty() {
                status += &format!("nvidia/620.73.04, 7.0-hardened, x86_64: {second}\n");
            }
            let mut f = machine(&status, "base\n", AFTER);
            f.setup();
            assert!(
                f.position(REMOVE) < f.position("sudo mkinitcpio -P"),
                "{second}"
            );
            assert!(!f.notice().reboot_unsafe);
        }
    }
    #[test]
    fn other_module_does_not_count() {
        let status = BOTH.replace("nvidia/", "v4l2loopback/");
        let mut f = machine(&status, "base\n", AFTER);
        f.setup();
        assert_eq!(f.calls(REMOVE).len(), 1);
    }
    #[test]
    fn headers_failure_touches_no_driver() {
        let mut f = machine(BOTH, "base\n", AFTER);
        f.fail("sudo pacman -S --needed --noconfirm linux-headers");
        f.setup();
        assert!(f.calls(DRIVER).is_empty());
        assert!(f.calls(REMOVE).is_empty());
        assert!(!f.notice().reboot_unsafe);
    }
    #[test]
    fn rollback_keeps_preexisting_utils() {
        let mut f = machine(BOTH, "base\nnvidia-utils\n", AFTER);
        f.fail(DRIVER);
        f.setup();
        assert_eq!(
            f.calls(REMOVE),
            ["sudo pacman -Rns --noconfirm libva-nvidia-driver nvidia-open-dkms"]
        );
    }
    #[test]
    fn nothing_added_means_no_removal() {
        let mut f = machine(BOTH, "base\n", "base\n");
        f.fail(DRIVER);
        f.setup();
        assert!(f.calls(REMOVE).is_empty());
        assert!(!f.notice().reboot_unsafe);
    }
    #[test]
    fn failed_rollback_forbids_reboot() {
        for broken in ["removal", "initramfs", "query"] {
            let mut f = Fixture::card("0x28e0");
            f.reply("pacman -Qq", 0, "base\n");
            let after = if broken == "query" { 1 } else { 0 };
            f.reply("pacman -Qq", after, AFTER);
            f.fail(DRIVER);
            match broken {
                "removal" => f.fail(REMOVE),
                "initramfs" => f.fail("sudo mkinitcpio -P"),
                _ => {}
            }
            f.setup();
            let notice = f.notice();
            assert!(notice.reboot_unsafe, "{broken}");
            for part in ["do not reboot", "sudo mkinitcpio -P", "hype-niri-nvidia-"] {
                assert!(
                    notice.message.contains(part),
                    "{broken}: {}",
                    notice.message
                );
            }
        }
    }
    #[test]
    fn interrupted_driver_install_still_rolls_back() {
        let mut f = machine(BOTH, "base\n", AFTER);
        f.state.borrow_mut().interrupt_on = Some(DRIVER.into());
        f.setup();
        assert_eq!(f.calls(REMOVE).len(), 1);
        assert_eq!(f.calls("sudo mkinitcpio -P").len(), 1);
        assert!(!f.notice().reboot_unsafe);
        assert!(!f.state.borrow().cleaning);
    }
    #[test]
    fn initramfs_failure_does_not_ask_to_remove_removed_packages() {
        let mut f = machine(BOTH, "base\n", AFTER);
        f.fail(DRIVER);
        f.fail("sudo mkinitcpio -P");
        f.setup();
        let message = &f.notice().message;
        assert!(f.notice().reboot_unsafe);
        assert!(message.contains("do not reboot"), "{message}");
        assert!(
            message
                .lines()
                .next()
                .unwrap()
                .ends_with("First run: sudo mkinitcpio -P"),
            "{message}"
        );
        assert!(!message.contains("pacman -Rns"), "{message}");
    }
    #[test]
    fn unknown_state_recovery_spares_preexisting_and_missing_packages() {
        let mut f = Fixture::card("0x28e0");
        f.reply("pacman -Qq", 0, "base\nnvidia-utils\n");
        f.reply("pacman -Qq", 1, "");
        f.fail(DRIVER);
        f.setup();
        let message = &f.notice().message;
        assert!(
            message.contains(
                "sudo pacman -Rns $(pacman -Qq nvidia-open-dkms libva-nvidia-driver); sudo mkinitcpio -P"
            ),
            "{message}"
        );
    }
    fn ignored(signal: libc::c_int) -> bool {
        let mut current: libc::sigaction = unsafe { std::mem::zeroed() };
        unsafe { libc::sigaction(signal, std::ptr::null(), &mut current) };
        current.sa_sigaction == libc::SIG_IGN
    }
    #[test]
    fn plain_ctrl_c_during_driver_install_still_rolls_back() {
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            let mut f = machine(BOTH, "base\n", AFTER);
            f.state.borrow_mut().signal_on = Some((DRIVER.into(), signal));
            f.fail(DRIVER);
            f.setup();
            assert_eq!(f.calls(REMOVE).len(), 1, "{signal}");
            assert_eq!(f.calls("sudo mkinitcpio -P").len(), 1, "{signal}");
            assert!(!ignored(signal), "{signal} must be restored after setup");
        }
    }
    #[test]
    fn ctrl_c_during_rollback_does_not_stop_it() {
        let mut f = machine(BOTH, "base\n", AFTER);
        f.fail(DRIVER);
        f.state.borrow_mut().signal_on = Some((REMOVE.into(), libc::SIGINT));
        f.setup();
        assert_eq!(f.calls("sudo mkinitcpio -P").len(), 1);
        assert!(!f.notice().reboot_unsafe);
    }
    #[test]
    fn log_path_is_the_whole_last_line() {
        for removal_fails in [false, true] {
            let mut f = machine(BOTH, "base\n", AFTER);
            f.fail(DRIVER);
            if removal_fails {
                f.fail(REMOVE);
            }
            f.setup();
            let message = &f.notice().message;
            let last = message.lines().last().unwrap();
            let path = last
                .strip_prefix("Log: ")
                .unwrap_or_else(|| panic!("{message}"));
            assert!(path.ends_with(".log"), "{message}");
            assert!(std::path::Path::new(path).is_file(), "{message}");
            assert!(
                !message.lines().any(|l| l != last && l.contains("Log:")),
                "{message}"
            );
        }
    }
    #[test]
    fn recovery_never_suggests_removing_every_package() {
        let mut f = Fixture::card("0x28e0");
        let all = "base\nlibva-nvidia-driver\nnvidia-open-dkms\nnvidia-utils\n";
        f.reply("pacman -Qq", 0, all);
        f.reply("pacman -Qq", 1, "");
        f.fail(DRIVER);
        f.setup();
        let message = &f.notice().message;
        assert!(!message.contains("$(pacman -Qq )"), "{message}");
        assert!(!message.contains("pacman -Rns"), "{message}");
        assert!(
            message.contains("First run: sudo mkinitcpio -P"),
            "{message}"
        );
    }
    #[test]
    fn skip_records_notice() {
        let mut f = Fixture::card("0x128b");
        f.setup();
        assert!(f.notice().message.contains("nouveau"));
        assert!(!f.mutated());
    }
    #[test]
    fn detection_error_is_a_notice() {
        let mut f = Fixture::card("not-an-id");
        f.setup();
        assert!(!f.notice().reboot_unsafe);
        assert!(!f.mutated());
    }
    #[test]
    fn no_gpu_is_silent() {
        let mut f = Fixture::empty();
        f.setup();
        assert!(f.installer.nvidia.is_none());
    }
}
