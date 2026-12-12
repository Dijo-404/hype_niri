use crate::{Installer, NvidiaNotice, Result, error};
use std::{
    collections::BTreeSet,
    fs,
    io::ErrorKind,
    os::unix::fs::DirBuilderExt,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

/// First PCI device ID of Turing, the oldest generation the open modules support.
const OPEN_MIN: u16 = 0x1E00;
/// First PCI device ID of Ampere, whose laptop GPUs power off when idle by default.
const AMPERE_MIN: u16 = 0x2200;
/// First PCI device ID of Maxwell, the oldest generation the 580 driver supports.
const LEGACY_MIN: u16 = 0x1340;
const SECURE_BOOT: &str =
    "/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";
/// Stops niri holding about 1 GiB of VRAM: https://niri-wm.github.io/niri/Nvidia.html
const PROFILE: (&str, &str) = (
    "system/nvidia/50-limit-free-buffer-pool-in-wayland-compositors.json",
    "/etc/nvidia/nvidia-application-profiles-rc.d/50-limit-free-buffer-pool-in-wayland-compositors.json",
);
/// Lets a hybrid laptop's Turing GPU power off when idle, which NVIDIA leaves off.
const POWER: [(&str, &str); 2] = [
    (
        "system/nvidia/nvidia-pm.conf",
        "/etc/modprobe.d/nvidia-pm.conf",
    ),
    (
        "system/nvidia/80-nvidia-pm.rules",
        "/etc/udev/rules.d/80-nvidia-pm.rules",
    ),
];
/// Shipped files as (source, destination).
pub(crate) const FILES: [(&str, &str); 3] = [PROFILE, POWER[0], POWER[1]];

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
    /// A working driver is already installed.
    Present,
    /// The reason is shown to the user.
    Skip(String),
    /// The installed driver would boot without graphics. The reason says how to fix it.
    Unsafe(String),
    Install {
        driver: Driver,
        kernels: Vec<Kernel>,
        /// Another GPU drives the display, so this one should power off when idle.
        hybrid: bool,
        turing: bool,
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
    /// PCI device IDs of NVIDIA display controllers, and whether another
    /// vendor's GPU drives the boot display. Audio and USB functions use other
    /// classes and unrelated ID ranges.
    fn nvidia_gpus(&self) -> Result<(Vec<u16>, bool)> {
        let devices = match fs::read_dir(self.system("/sys/bus/pci/devices")) {
            Ok(devices) => devices,
            Err(cause) if cause.kind() == ErrorKind::NotFound => return Ok((Vec::new(), false)),
            Err(cause) => return Err(cause.into()),
        };
        let mut found = Vec::new();
        let mut hybrid = false;
        for entry in devices {
            let path = entry?.path();
            let read = |name: &str| fs::read_to_string(path.join(name)).unwrap_or_default();
            if !read("class").starts_with("0x03") {
                continue;
            }
            if read("vendor").trim() != "0x10de" {
                hybrid |= read("boot_vga").trim() == "1";
                continue;
            }
            let id = read("device");
            let id = id.trim();
            found.push(
                u16::from_str_radix(id.trim_start_matches("0x"), 16).map_err(|_| {
                    error(format!(
                        "Unreadable PCI device ID {id:?} in {}",
                        path.display()
                    ))
                })?,
            );
        }
        Ok((found, hybrid))
    }

    /// Installed kernels by release, with the package that installed each.
    /// A kernel installed without pacman has none.
    fn kernels(&self) -> Result<Vec<(String, Option<String>)>> {
        let context =
            |path: &Path, cause: std::io::Error| error(format!("{}: {cause}", path.display()));
        let modules = self.system("/usr/lib/modules");
        let mut found = Vec::new();
        for entry in fs::read_dir(&modules).map_err(|cause| context(&modules, cause))? {
            let entry = entry?;
            let release = entry.file_name().to_string_lossy().into_owned();
            let pkgbase = entry.path().join("pkgbase");
            match fs::read_to_string(&pkgbase) {
                Ok(name) => found.push((release, Some(name.trim().to_owned()))),
                // Removed kernels leave depmod and DKMS files behind, but never kernel/.
                Err(cause) if cause.kind() == ErrorKind::NotFound => {
                    if entry.path().join("kernel").is_dir() {
                        found.push((release, None));
                    }
                }
                Err(cause) => return Err(context(&pkgbase, cause)),
            }
        }
        found.sort();
        Ok(found)
    }

    /// Decides what to do without changing the system.
    fn nvidia_decision(&self) -> Result<Decision> {
        let (gpus, hybrid) = self.nvidia_gpus()?;
        let mut drivers = gpus.iter().map(|&id| driver_for(id));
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
        if self.system("/usr/bin/nvidia-uninstall").exists() {
            return Ok(Decision::Present);
        }
        match self.output("pacman", &["-T", "NVIDIA-MODULE"])?.code {
            0 => return self.installed_driver(driver),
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
        for (release, pkgbase) in self.kernels()? {
            let Some(pkgbase) = pkgbase else {
                return skip(format!(
                    "Kernel {release} was not installed by pacman, so the NVIDIA driver cannot be checked for it."
                ));
            };
            if !package_name(&pkgbase) {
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
            kernels.push(Kernel { release, headers });
        }
        if kernels.is_empty() {
            return skip("Could not identify an installed kernel.");
        }
        let turing = gpus.iter().any(|id| (OPEN_MIN..AMPERE_MIN).contains(id));
        Ok(Decision::Install {
            driver,
            kernels,
            hybrid,
            turing,
        })
    }

    /// Checks a driver that is already installed: it can be the open driver
    /// on an older GPU, or a DKMS build an earlier run did not finish.
    fn installed_driver(&self, driver: Driver) -> Result<Decision> {
        let first_installed = |names: &[&str]| -> Result<String> {
            let found = self.output("pacman", &[&["-Qq"][..], names].concat())?;
            Ok(found.stdout.lines().next().unwrap_or_default().to_owned())
        };
        if driver == Driver::Legacy580 {
            let open = first_installed(&["nvidia-open", "nvidia-open-dkms", "nvidia-open-lts"])?;
            if !open.is_empty() {
                return Ok(Decision::Unsafe(format!(
                    "The installed {open} driver does not support this Maxwell, Pascal or Volta GPU, and nouveau is blacklisted, so do not reboot. First run: yay -S nvidia-580xx-dkms nvidia-580xx-utils (answer yes to removing the conflicting packages); sudo mkinitcpio -P"
                )));
            }
        }
        let dkms = first_installed(&["nvidia-open-dkms", "nvidia-580xx-dkms", "nvidia-dkms"])?;
        if !dkms.is_empty() {
            let status = self.output("dkms", &["status"])?;
            let kernels = self.kernels()?;
            let releases = kernels
                .iter()
                .filter(|(_, pkgbase)| pkgbase.is_some())
                .map(|(release, _)| release.as_str());
            if !built_for_all(&status.stdout, releases) {
                return Ok(Decision::Unsafe(format!(
                    "The {dkms} module is not built for every kernel, so do not reboot. First run: sudo pacman -S {dkms}; sudo mkinitcpio -P"
                )));
            }
        }
        Ok(Decision::Present)
    }
}

const HELD: [libc::c_int; 5] = [
    libc::SIGINT,
    libc::SIGQUIT,
    libc::SIGTERM,
    libc::SIGHUP,
    libc::SIGTSTP,
];
/// Held signals that arrived, one bit per signal number.
static ARRIVED: AtomicU64 = AtomicU64::new(0);

extern "C" fn defer(signal: libc::c_int) {
    ARRIVED.fetch_or(1 << signal, Ordering::Relaxed);
}

/// Defers Ctrl+C, Ctrl+Z, terminal hangup and termination until dropped, so
/// the installer cannot stop between adding the driver and rolling it back.
/// Dropping restores the previous handlers; `release_signals` then delivers
/// what arrived.
struct HoldSignals(Vec<(libc::c_int, libc::sigaction)>);

impl HoldSignals {
    fn new(handler: extern "C" fn(libc::c_int)) -> Self {
        let mut saved = Vec::new();
        for signal in HELD {
            unsafe {
                let mut held: libc::sigaction = std::mem::zeroed();
                held.sa_sigaction = handler as libc::sighandler_t;
                held.sa_flags = libc::SA_RESTART;
                let mut previous: libc::sigaction = std::mem::zeroed();
                if libc::sigaction(signal, &held, &mut previous) == 0 {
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

/// Sends the signals that arrived while held to the restored handlers: the
/// TUI stops at its next step and plain mode exits or suspends.
fn release_signals() {
    let arrived = ARRIVED.swap(0, Ordering::Relaxed);
    for signal in HELD {
        if arrived & 1 << signal != 0 {
            unsafe { libc::raise(signal) };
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
fn built_for_all<'a>(status: &str, mut releases: impl Iterator<Item = &'a str>) -> bool {
    releases.all(|release| {
        status.lines().any(|line| {
            line.starts_with("nvidia/")
                && line.split(',').nth(1).map(str::trim) == Some(release)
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
        // Each notice comes with whether it is a warning.
        let outcome = self.nvidia_decision().and_then(|decision| match decision {
            Decision::NoGpu => Ok(None),
            Decision::Present => {
                self.install_profile()?;
                self.note(format_args!(
                    "An NVIDIA driver is already installed. Leaving it unchanged."
                ));
                Ok(None)
            }
            Decision::Skip(reason) => Ok(Some((notice(reason), true))),
            Decision::Unsafe(message) => Ok(Some((
                NvidiaNotice {
                    message,
                    reboot_unsafe: true,
                },
                true,
            ))),
            Decision::Install {
                driver,
                kernels,
                hybrid,
                turing,
            } => {
                self.install_profile()?;
                self.install_nvidia(driver, &kernels, hybrid, turing)
                    .map(Some)
            }
        });
        // Errors that reach here happened before any driver package was added.
        let outcome = outcome.unwrap_or_else(|cause| {
            let skipped = notice(format!("NVIDIA driver setup was skipped: {cause}"));
            Some((skipped, true))
        });
        if let Some((result, warning)) = &outcome {
            self.runner
                .message(format_args!("{}", result.message), *warning);
        }
        self.nvidia = outcome.map(|(result, _)| result);
        release_signals();
        Ok(())
    }

    /// Inert without the NVIDIA driver, so it is never removed.
    fn install_profile(&self) -> Result<()> {
        let (source, destination) = PROFILE;
        self.write_system(destination, &fs::read(self.source.join(source))?, 0o644)
    }

    fn installed_packages(&self) -> Result<BTreeSet<String>> {
        let listed = self.output("pacman", &["-Qq"])?;
        if !listed.success() {
            return Err(error("Could not list installed packages"));
        }
        Ok(listed.stdout.lines().map(str::to_owned).collect())
    }

    /// Returns the notice and whether it is a warning.
    fn install_nvidia(
        &self,
        driver: Driver,
        kernels: &[Kernel],
        hybrid: bool,
        turing: bool,
    ) -> Result<(NvidiaNotice, bool)> {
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
        // Kept after a reboot, unlike /tmp.
        let logs = self.user(".local/state/hype-niri");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&logs)?;
        let log = tempfile::Builder::new()
            .prefix("hype-niri-nvidia-")
            .suffix(".log")
            .tempfile_in(&logs)?
            .keep()
            .map_err(|cause| cause.error)?
            .1;
        let packages: &[&str] = match driver {
            Driver::Legacy580 => &["nvidia-580xx-dkms", "nvidia-580xx-utils"],
            _ => &["nvidia-open-dkms", "nvidia-utils", "libva-nvidia-driver"],
        };
        self.note(format_args!(
            "Installing the NVIDIA driver and rebuilding the initramfs. Ctrl+C and Ctrl+Z wait until it is installed or undone."
        ));
        self.runner.shield(true)?;
        let hold = HoldSignals::new(defer);
        let mut written = Vec::new();
        let installed = self.install_driver(driver, packages, &log).and_then(|()| {
            let status = self.output("dkms", &["status"])?;
            let releases = kernels.iter().map(|kernel| kernel.release.as_str());
            if !status.success() || !built_for_all(&status.stdout, releases) {
                return Err(error("DKMS did not build the module for every kernel"));
            }
            if hybrid && turing {
                for (source, destination) in POWER {
                    // A file the user made stays theirs, even on rollback.
                    if !self.system(destination).exists() {
                        let contents = fs::read(self.source.join(source))?;
                        self.write_system(destination, &contents, 0o644)?;
                        written.push(destination);
                    }
                }
            }
            // Pacman ignores a failed initramfs hook, and the old image keeps nouveau.
            if self.runner.available("mkinitcpio") {
                self.runner
                    .run_logged("sudo", &["mkinitcpio", "-P"], &log)?;
            }
            Ok(())
        });
        let result = match installed {
            Ok(()) => {
                let mut message = format!("Installed {}.", packages.join(", "));
                let battery = hybrid && driver == Driver::Legacy580;
                if battery {
                    message += &format!(
                        "\nThis GPU cannot power off when idle with the NVIDIA driver (that needs Turing or newer), so battery life will be shorter. To go back to nouveau: sudo pacman -Rns {}; sudo mkinitcpio -P",
                        packages.join(" ")
                    );
                }
                (notice(message), battery)
            }
            Err(cause) => {
                let cause = cause.to_string();
                let failed = self.roll_back_nvidia(&before, packages, &written, &cause, &log);
                (failed, true)
            }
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

    /// Removes exactly the packages and files this run added. Runs to
    /// completion even after the user interrupts, since stopping here can
    /// break the next boot.
    fn roll_back_nvidia(
        &self,
        before: &BTreeSet<String>,
        packages: &[&str],
        written: &[&str],
        cause: &str,
        log: &Path,
    ) -> NvidiaNotice {
        let failed = format!("NVIDIA driver installation failed: {cause}");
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
            let added: Vec<_> = after.difference(before).map(String::as_str).collect();
            let files: Vec<_> = written
                .iter()
                .map(|path| self.system(path).display().to_string())
                .collect();
            let mut steps = Vec::new();
            if !added.is_empty() {
                // Without -s, so orphans that were there before stay.
                steps.push([&["pacman", "-Rn", "--noconfirm"][..], &added].concat());
            }
            if !files.is_empty() {
                let mut remove = vec!["rm", "-f", "--"];
                remove.extend(files.iter().map(String::as_str));
                steps.push(remove);
            }
            if steps.is_empty() {
                return Ok(());
            }
            // An initramfs built meanwhile may still blacklist nouveau.
            if self.runner.available("mkinitcpio") {
                steps.push(vec!["mkinitcpio", "-P"]);
            }
            for (done, step) in steps.iter().enumerate() {
                let left: Vec<_> = steps[done..]
                    .iter()
                    .map(|step| format!("sudo {}", step.join(" ")))
                    .collect();
                recovery = left.join("; ");
                self.runner.run_logged("sudo", step, log)?;
            }
            Ok(())
        });
        // On its own last line, so copying it picks up nothing else.
        let log = format!("Log: {}", log.display());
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
        /// Each message and whether it was a warning.
        messages: Vec<(String, bool)>,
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
                assert_eq!(
                    handler(signal),
                    defer as extern "C" fn(libc::c_int) as libc::sighandler_t,
                    "signal {signal} must be held during {call}"
                );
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
        fn message(&self, message: std::fmt::Arguments<'_>, warning: bool) {
            let caught = CAUGHT.load(Ordering::Relaxed);
            assert_eq!(caught, 0, "held signals must wait for the notice");
            let message = message.to_string();
            self.0.borrow_mut().messages.push((message, warning));
        }
        fn shield(&self, active: bool) -> Result<()> {
            self.0.borrow_mut().cleaning = active;
            Ok(())
        }
    }

    /// Held signals that reached the handlers active before setup.
    static CAUGHT: AtomicU64 = AtomicU64::new(0);
    extern "C" fn catch(signal: libc::c_int) {
        CAUGHT.fetch_or(1 << signal, Ordering::Relaxed);
    }
    fn handler(signal: libc::c_int) -> libc::sighandler_t {
        let mut current: libc::sigaction = unsafe { std::mem::zeroed() };
        unsafe { libc::sigaction(signal, std::ptr::null(), &mut current) };
        current.sa_sigaction
    }

    // Signal dispositions are process-wide, so fixtures run one at a time.
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    struct Fixture {
        /// Dropped first, while the lock is still held.
        _catch: HoldSignals,
        _serial: std::sync::MutexGuard<'static, ()>,
        _dir: tempfile::TempDir,
        installer: Installer,
        state: Rc<RefCell<State>>,
    }
    impl Fixture {
        fn empty() -> Self {
            let serial = SERIAL.lock().unwrap_or_else(|poison| poison.into_inner());
            ARRIVED.store(0, Ordering::Relaxed);
            CAUGHT.store(0, Ordering::Relaxed);
            let dir = tempfile::tempdir().unwrap();
            let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            for (source, _) in FILES {
                let copy = dir.path().join("source").join(source);
                std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
                std::fs::copy(repo.join(source), copy).unwrap();
            }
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
                _catch: HoldSignals::new(catch),
                _serial: serial,
                _dir: dir,
                installer,
                state,
            }
        }
        /// One NVIDIA display controller with the given device ID and one stock kernel.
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
        /// An Intel GPU, driving the boot display when `boot_vga` is "1".
        fn igpu(&self, boot_vga: &str) {
            self.gpu("00:02.0", "0x8086", "0x030000", "0x9a49");
            self.file(
                "/sys/bus/pci/devices/00:02.0/boot_vga",
                format!("{boot_vga}\n").as_bytes(),
            );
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
        fn installed(&self, absolute: &str) -> Option<Vec<u8>> {
            std::fs::read(self.installer.system(absolute)).ok()
        }
        fn shipped(&self, source: &str) -> Vec<u8> {
            std::fs::read(self.installer.source.join(source)).unwrap()
        }
    }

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
    fn hybrid_means_another_gpu_drives_the_boot_display() {
        for (boot_vga, device, hybrid, turing) in [
            ("1", "0x1f95", true, true),
            ("0", "0x1f95", false, true),
            ("1", "0x2520", true, false),
            ("1", "0x1c8d", true, false),
        ] {
            let f = Fixture::card(device);
            f.igpu(boot_vga);
            match f.decision() {
                Decision::Install {
                    hybrid: found,
                    turing: generation,
                    ..
                } => assert_eq!((found, generation), (hybrid, turing), "{device} {boot_vga}"),
                other => panic!("expected install, got {other:?}"),
            }
        }
    }
    #[test]
    fn installed_driver_is_noted_once() {
        let mut f = Fixture::card("0x28e0");
        for _ in 0..2 {
            f.reply("pacman -T NVIDIA-MODULE", 0, "");
        }
        assert_eq!(f.decision(), Decision::Present);
        f.setup();
        assert!(f.installer.nvidia.is_none());
        let messages = &f.state.borrow().messages;
        assert_eq!(messages.len(), 1);
        assert!(messages[0].0.contains("already installed"));
        assert!(!messages[0].1, "an installed driver is not a warning");
        assert!(!f.mutated());
        assert_eq!(f.installed(PROFILE.1), Some(f.shipped(PROFILE.0)));
    }
    #[test]
    fn open_driver_on_an_older_gpu_forbids_reboot() {
        let mut f = Fixture::card("0x1b80");
        f.reply("pacman -T NVIDIA-MODULE", 0, "");
        let open = "pacman -Qq nvidia-open nvidia-open-dkms nvidia-open-lts";
        f.reply(open, 1, "nvidia-open-dkms\n");
        f.setup();
        let notice = f.notice();
        assert!(notice.reboot_unsafe);
        assert!(
            notice.message.contains("nvidia-open-dkms")
                && notice
                    .message
                    .contains("yay -S nvidia-580xx-dkms nvidia-580xx-utils"),
            "{}",
            notice.message
        );
        assert!(!f.mutated());
    }
    #[test]
    fn unfinished_dkms_build_forbids_reboot() {
        let dkms = "pacman -Qq nvidia-open-dkms nvidia-580xx-dkms nvidia-dkms";
        for (package, state, unsafe_reboot) in [
            ("nvidia-open-dkms\n", "built", true),
            ("nvidia-open-dkms\n", "added", true),
            ("nvidia-open-dkms\n", "installed", false),
            ("", "added", false),
        ] {
            let mut f = Fixture::card("0x28e0");
            f.file("/usr/lib/modules/6.0-stale/modules.dep", b"");
            f.reply("pacman -T NVIDIA-MODULE", 0, "");
            f.reply(dkms, if package.is_empty() { 1 } else { 0 }, package);
            let status = format!("nvidia/620.73.04, 7.0-arch, x86_64: {state}\n");
            f.reply("dkms status", 0, &status);
            f.setup();
            let unsafe_found = f.installer.nvidia.as_ref().is_some_and(|n| n.reboot_unsafe);
            assert_eq!(unsafe_found, unsafe_reboot, "{package:?} {state}");
            if unsafe_reboot {
                assert!(
                    f.notice()
                        .message
                        .contains("sudo pacman -S nvidia-open-dkms")
                );
            }
            assert!(!f.mutated());
        }
    }
    #[test]
    fn unknown_module_query_skips() {
        let f = Fixture::card("0x28e0");
        f.reply("pacman -T NVIDIA-MODULE", 1, "");
        f.skips("Could not check");
    }
    #[test]
    fn run_file_driver_is_kept() {
        let f = Fixture::card("0x28e0");
        f.file("/usr/bin/nvidia-uninstall", b"");
        assert_eq!(f.decision(), Decision::Present);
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
    fn kernel_without_pacman_skips() {
        let f = Fixture::card("0x28e0");
        f.file("/usr/lib/modules/7.3.0-custom/kernel/x.ko", b"");
        f.skips("7.3.0-custom");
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
    const REMOVE: &str = "sudo pacman -Rn --noconfirm";
    const INITRAMFS: &str = "sudo mkinitcpio -P";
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
    const ONE: &str = "nvidia/620.73.04, 7.0-arch, x86_64: installed\n";

    /// A Turing laptop GPU next to the Intel GPU that drives the display.
    fn hybrid_turing() -> Fixture {
        let f = Fixture::card("0x1f95");
        f.igpu("1");
        f.reply("dkms status", 0, ONE);
        f.reply("pacman -Qq", 0, "base\n");
        f.reply("pacman -Qq", 0, AFTER);
        f
    }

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
        fn warned(&self) -> bool {
            let state = self.state.borrow();
            state.messages.last().expect("a message").1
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
        assert!(f.position("dkms status") < f.position(INITRAMFS));
        assert!(f.calls(REMOVE).is_empty());
        assert!(!f.notice().reboot_unsafe);
        assert!(!f.warned(), "success is not a warning");
        assert_eq!(f.installed(PROFILE.1), Some(f.shipped(PROFILE.0)));
        assert!(POWER.iter().all(|(_, file)| f.installed(file).is_none()));
    }
    #[test]
    fn failed_initramfs_rebuild_rolls_back() {
        let mut f = machine(BOTH, "base\n", AFTER);
        f.reply(INITRAMFS, 1, "");
        f.setup();
        assert!(f.position(INITRAMFS) < f.position(REMOVE));
        assert_eq!(f.calls(INITRAMFS).len(), 2);
        assert!(
            f.notice().message.contains("undone"),
            "{}",
            f.notice().message
        );
        assert!(!f.notice().reboot_unsafe);
    }
    #[test]
    fn hybrid_turing_powers_off_when_idle() {
        let mut f = hybrid_turing();
        f.file(POWER[1].1, b"mine");
        f.setup();
        assert!(!f.notice().reboot_unsafe);
        assert_eq!(f.installed(POWER[0].1), Some(f.shipped(POWER[0].0)));
        assert_eq!(f.installed(POWER[1].1).unwrap(), b"mine");
    }
    #[test]
    fn rollback_removes_only_power_files_it_wrote() {
        let mut f = hybrid_turing();
        f.file(POWER[1].1, b"mine");
        f.reply(INITRAMFS, 1, "");
        f.setup();
        let written = f.installer.system(POWER[0].1);
        assert_eq!(
            f.calls("sudo rm"),
            [format!("sudo rm -f -- {}", written.display())]
        );
        assert!(f.position(REMOVE) < f.position("sudo rm"));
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
        assert!(!f.notice().message.contains("battery"));
    }
    #[test]
    fn hybrid_legacy_warns_about_battery() {
        let mut f = Fixture::card("0x1c8d");
        f.igpu("1");
        f.reply("dkms status", 0, ONE);
        f.setup();
        let message = &f.notice().message;
        assert!(!f.notice().reboot_unsafe);
        assert!(message.contains("battery"), "{message}");
        assert!(
            message.contains("sudo pacman -Rns nvidia-580xx-dkms nvidia-580xx-utils"),
            "{message}"
        );
        assert!(f.warned());
        assert!(POWER.iter().all(|(_, file)| f.installed(file).is_none()));
    }
    #[test]
    fn failed_aur_build_removes_its_repo_dependencies() {
        let mut f = Fixture::card("0x1b80");
        f.reply("pacman -Qq", 0, "base\negl-wayland\n");
        f.reply("pacman -Qq", 0, "base\ndkms\negl-gbm\negl-wayland\n");
        f.fail("yay");
        f.setup();
        assert_eq!(f.calls(REMOVE), [format!("{REMOVE} dkms egl-gbm")]);
        assert!(f.calls("sudo pacman -Rns").is_empty());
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
        for second in ["built", "added", ""] {
            let mut status = ONE.to_owned();
            if !second.is_empty() {
                status += &format!("nvidia/620.73.04, 7.0-hardened, x86_64: {second}\n");
            }
            let mut f = machine(&status, "base\n", AFTER);
            f.setup();
            assert!(f.position(REMOVE) < f.position(INITRAMFS), "{second}");
            assert!(!f.notice().reboot_unsafe);
            assert!(f.warned());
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
    fn rollback_removes_exactly_what_was_added() {
        let mut f = machine(BOTH, "base\nnvidia-utils\n", AFTER);
        f.fail(DRIVER);
        f.setup();
        assert_eq!(
            f.calls(REMOVE),
            [format!(
                "{REMOVE} dkms libva-nvidia-driver nvidia-open-dkms"
            )]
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
                "initramfs" => f.fail(INITRAMFS),
                _ => {}
            }
            f.setup();
            let notice = f.notice();
            assert!(notice.reboot_unsafe, "{broken}");
            for part in ["do not reboot", INITRAMFS, "hype-niri-nvidia-"] {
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
        assert_eq!(f.calls(INITRAMFS).len(), 1);
        assert!(!f.notice().reboot_unsafe);
        assert!(!f.state.borrow().cleaning);
    }
    #[test]
    fn initramfs_failure_does_not_ask_to_remove_removed_packages() {
        let mut f = machine(BOTH, "base\n", AFTER);
        f.fail(DRIVER);
        f.fail(INITRAMFS);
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
        assert!(!message.contains("pacman -R"), "{message}");
    }
    #[test]
    fn removal_failure_recovery_lists_the_added_packages() {
        let mut f = machine(BOTH, "base\n", AFTER);
        f.fail(DRIVER);
        f.fail(REMOVE);
        f.setup();
        let message = &f.notice().message;
        assert!(
            message.contains(&format!(
                "First run: {REMOVE} dkms libva-nvidia-driver nvidia-open-dkms nvidia-utils; sudo mkinitcpio -P"
            )),
            "{message}"
        );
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
    #[test]
    fn held_signals_arrive_after_rollback_and_notice() {
        for signal in HELD {
            let mut f = machine(BOTH, "base\n", AFTER);
            let before = handler(signal);
            f.state.borrow_mut().signal_on = Some((DRIVER.into(), signal));
            f.fail(DRIVER);
            f.setup();
            assert_eq!(f.calls(REMOVE).len(), 1, "{signal}");
            assert_eq!(f.calls(INITRAMFS).len(), 1, "{signal}");
            assert_eq!(handler(signal), before, "{signal} must be restored");
            let caught = CAUGHT.load(Ordering::Relaxed);
            assert_eq!(
                caught,
                1 << signal,
                "{signal} must be delivered after setup"
            );
        }
    }
    #[test]
    fn ctrl_c_during_rollback_does_not_stop_it() {
        let mut f = machine(BOTH, "base\n", AFTER);
        f.fail(DRIVER);
        f.state.borrow_mut().signal_on = Some((REMOVE.into(), libc::SIGINT));
        f.setup();
        assert_eq!(f.calls(INITRAMFS).len(), 1);
        assert!(!f.notice().reboot_unsafe);
        assert_eq!(CAUGHT.load(Ordering::Relaxed), 1 << libc::SIGINT);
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
            let path = Path::new(path);
            let logs = f.installer.user(".local/state/hype-niri");
            assert!(path.starts_with(&logs), "{message}");
            assert!(path.extension().is_some_and(|e| e == "log"), "{message}");
            assert!(path.is_file(), "{message}");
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
        assert!(!message.contains("pacman -R"), "{message}");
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
        assert!(f.warned());
        assert!(!f.mutated());
    }
    #[test]
    fn detection_error_is_a_notice() {
        let mut f = Fixture::card("not-an-id");
        f.setup();
        let message = &f.notice().message;
        assert!(!f.notice().reboot_unsafe);
        assert!(
            message.contains("\"not-an-id\"") && message.contains("01:00.0"),
            "{message}"
        );
        assert!(!f.mutated());
    }
    #[test]
    fn no_gpu_is_silent() {
        let mut f = Fixture::empty();
        f.setup();
        assert!(f.installer.nvidia.is_none());
        assert!(f.state.borrow().messages.is_empty());
    }
}
