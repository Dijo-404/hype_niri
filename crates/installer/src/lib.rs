use std::os::unix::process::CommandExt;
use std::{
    fs::File,
    io::{self, IsTerminal, Read, Write},
    os::fd::AsFd,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
pub mod config;
pub mod core;
mod flow;
mod nvidia;
pub mod packages;
pub mod system;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub fn error(message: impl Into<String>) -> Box<dyn std::error::Error> {
    io::Error::other(message.into()).into()
}

fn terminal_color(is_terminal: bool) -> bool {
    is_terminal
        && std::env::var_os("NO_COLOR").is_none()
        && std::env::var_os("TERM").as_deref() != Some("dumb".as_ref())
}
#[derive(Debug, Default, Clone)]
pub struct CommandOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}
impl CommandOutput {
    pub fn success(&self) -> bool {
        self.code == 0
    }
}
pub trait Runner {
    fn output(&self, program: &str, args: &[&str]) -> Result<CommandOutput>;
    fn run(&self, program: &str, args: &[&str]) -> Result<()>;
    fn confirm(&self, prompt: &str) -> Result<bool>;
    fn confirm_explicit(&self, prompt: &str) -> Result<bool> {
        let answer = self.input(&format!("{prompt} [y/N] "))?;
        Ok(matches!(
            answer.trim().to_ascii_lowercase().as_str(),
            "y" | "yes"
        ))
    }
    fn input(&self, prompt: &str) -> Result<String>;
    fn input_or_default(&self, prompt: &str, _default: &str) -> Result<String> {
        self.input(prompt)
    }
    fn available(&self, program: &str) -> bool;
    fn unattended(&self) -> bool {
        false
    }
    fn message(&self, message: std::fmt::Arguments<'_>, warning: bool) {
        if warning {
            eprintln!("{message}");
        } else {
            println!("{message}");
        }
    }
    fn run_logged(&self, program: &str, args: &[&str], _log: &Path) -> Result<()> {
        self.run(program, args)
    }
    /// While active, interrupts and a lost terminal must not stop commands,
    /// so a half-installed driver can still be verified or undone.
    fn shield(&self, _active: bool) -> Result<()> {
        Ok(())
    }
}

static SHIELDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_shielded(active: bool) {
    SHIELDED.store(active, std::sync::atomic::Ordering::Relaxed);
}

pub fn shielded() -> bool {
    SHIELDED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Serializes tests that toggle the shield and turns it off when they end.
#[doc(hidden)]
pub struct ShieldTest {
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl ShieldTest {
    pub fn lock() -> Self {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        Self {
            _lock: LOCK.lock().unwrap_or_else(|poison| poison.into_inner()),
        }
    }
}

impl Drop for ShieldTest {
    fn drop(&mut self) {
        set_shielded(false);
    }
}

/// A shielded command cannot read the terminal, so sudo and yay must not ask.
pub fn no_prompt<'a>(program: &str, args: &[&'a str]) -> Vec<&'a str> {
    let mut args = args.to_vec();
    match program {
        // Only sudo's own options count: `pacman -S` must still get `-n`.
        "sudo"
            if !args
                .iter()
                .take_while(|arg| arg.starts_with('-'))
                .any(|arg| matches!(*arg, "-n" | "-S")) =>
        {
            args.insert(0, "-n")
        }
        "yay" if !args.contains(&"--sudoflags") => {
            let at = 1.min(args.len());
            args.splice(at..at, ["--sudoflags", "-n"]);
        }
        _ => {}
    }
    args
}

/// Starts commands outside the terminal's foreground process group while
/// shielded, so Ctrl+C cannot kill a DKMS build and leave pacman waiting.
pub fn spawn_command(program: &str, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    if shielded() {
        command
            .args(no_prompt(program, args))
            .process_group(0)
            .stdin(Stdio::null());
    } else {
        command.args(args).stdin(Stdio::inherit());
    }
    command
}

/// Renews the sudo login every minute until dropped.
pub struct KeepAlive {
    stop: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl KeepAlive {
    pub fn start() -> Self {
        use std::sync::mpsc::{RecvTimeoutError, channel};
        let (stop, wait) = channel::<()>();
        let thread = std::thread::spawn(move || {
            while let Err(RecvTimeoutError::Timeout) =
                wait.recv_timeout(std::time::Duration::from_secs(60))
            {
                let _ = Command::new("sudo")
                    .args(["-n", "-v"])
                    .process_group(0)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        });
        Self {
            stop: Some(stop),
            thread: Some(thread),
        }
    }
}

impl Drop for KeepAlive {
    fn drop(&mut self) {
        // Closing the channel wakes the thread at once.
        self.stop.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

static PLAIN_KEEP_ALIVE: std::sync::Mutex<Option<KeepAlive>> = std::sync::Mutex::new(None);
/// Copies a command's output to the terminal and the log. If the terminal
/// goes away, it keeps draining into the log: a closed pipe would kill the
/// command, possibly halfway through a pacman transaction.
fn copy_output(
    mut input: impl Read,
    mut terminal: impl Write,
    log: std::sync::Arc<std::sync::Mutex<File>>,
) -> io::Result<()> {
    let mut buffer = [0u8; 4096];
    let mut shown = true;
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            return Ok(());
        }
        if shown {
            shown = terminal
                .write_all(&buffer[..count])
                .and_then(|()| terminal.flush())
                .is_ok();
        }
        log.lock()
            .map_err(|_| io::Error::other("Log lock failed"))?
            .write_all(&buffer[..count])?;
    }
}

pub struct ProcessRunner;
impl ProcessRunner {
    fn read_input(prompt: &str, default: Option<&str>) -> Result<String> {
        if terminal_color(io::stderr().is_terminal()) {
            eprint!("  \x1b[1;33m>\x1b[0m {prompt}");
        } else {
            eprint!("  > {prompt}");
        }
        if let Some(answer) = default {
            eprint!("({answer} in {}s) ", core::CONFIRM_TIMEOUT.as_secs());
        }
        io::stderr().flush()?;
        if let Some(answer) = default {
            let mut input = libc::pollfd {
                fd: libc::STDIN_FILENO,
                events: libc::POLLIN,
                revents: 0,
            };
            let ready =
                unsafe { libc::poll(&mut input, 1, core::CONFIRM_TIMEOUT.as_millis() as i32) };
            if ready < 0 {
                return Err(io::Error::last_os_error().into());
            }
            if ready == 0 {
                // Discard unfinished input so it cannot answer the next prompt.
                if unsafe { libc::tcflush(input.fd, libc::TCIFLUSH) } != 0 {
                    return Err(io::Error::last_os_error().into());
                }
                eprintln!("{answer}");
                return Ok(answer.to_owned());
            }
        }
        let mut terminal = File::from(io::stdin().as_fd().try_clone_to_owned()?);
        let mut answer = [0; 4096];
        let count = terminal.read(&mut answer)?;
        if count == 0 {
            return Err(error("Terminal input ended; installation stopped"));
        }
        Ok(String::from_utf8_lossy(&answer[..count]).trim().to_owned())
    }
}

impl Runner for ProcessRunner {
    fn run_logged(&self, program: &str, args: &[&str], log: &Path) -> Result<()> {
        use std::{
            fs::OpenOptions,
            sync::{Arc, Mutex},
        };
        let file = Arc::new(Mutex::new(
            OpenOptions::new().create(true).append(true).open(log)?,
        ));
        let mut child = spawn_command(program, args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| error("Missing command stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| error("Missing command stderr"))?;
        let log_out = file.clone();
        let out = std::thread::spawn(move || copy_output(stdout, io::stdout(), log_out));
        let err = std::thread::spawn(move || copy_output(stderr, io::stderr(), file));
        let status = child.wait()?;
        for thread in [out, err] {
            thread
                .join()
                .map_err(|_| error("Command log reader failed"))??;
        }
        if status.success() {
            Ok(())
        } else {
            Err(error(format!("{program} failed ({status})")))
        }
    }
    fn output(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
        let output = spawn_command(program, args).stdin(Stdio::null()).output()?;
        Ok(CommandOutput {
            code: output.status.code().unwrap_or(1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
    fn run(&self, program: &str, args: &[&str]) -> Result<()> {
        if shielded() {
            return self.run_logged(program, args, Path::new("/dev/null"));
        }
        let status = spawn_command(program, args).status()?;
        if status.success() {
            Ok(())
        } else {
            Err(error(format!("{program} failed ({status})")))
        }
    }
    fn confirm(&self, prompt: &str) -> Result<bool> {
        loop {
            let answer = self.input_or_default(&format!("{prompt} [Y/n] "), "Yes")?;
            match answer.trim().to_ascii_lowercase().as_str() {
                "" | "y" | "yes" => return Ok(true),
                "n" | "no" => return Ok(false),
                _ => eprintln!("Please answer y or n."),
            }
        }
    }
    fn input(&self, prompt: &str) -> Result<String> {
        Self::read_input(prompt, None)
    }
    fn input_or_default(&self, prompt: &str, default: &str) -> Result<String> {
        Self::read_input(prompt, Some(default))
    }
    fn available(&self, program: &str) -> bool {
        available(program)
    }
    fn shield(&self, active: bool) -> Result<()> {
        let mut keep_alive = PLAIN_KEEP_ALIVE.lock().unwrap_or_else(|p| p.into_inner());
        if active {
            // Ask for the password now: a shielded sudo cannot prompt.
            self.run("sudo", &["-v"])?;
            *keep_alive = Some(KeepAlive::start());
        } else {
            keep_alive.take();
        }
        set_shielded(active);
        Ok(())
    }
}
pub fn available(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let executable = |p: PathBuf| {
        p.is_file()
            && p.metadata()
                .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        return executable(PathBuf::from(program));
    }
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|p| executable(p.join(program))))
}
/// What happened to the NVIDIA driver, repeated in the final summary.
pub struct NvidiaNotice {
    pub message: String,
    pub reboot_unsafe: bool,
}
pub struct Installer {
    pub source: PathBuf,
    pub home: PathBuf,
    pub root: PathBuf,
    pub backup: Option<PathBuf>,
    pub runner: Box<dyn Runner>,
    /// None means package groups have not been selected yet.
    pub optional_groups: Option<Vec<String>>,
    pub build_dir: Option<tempfile::TempDir>,
    pub nvidia: Option<NvidiaNotice>,
}
impl Installer {
    /// Fails when the NVIDIA rollback failed, so `hype install && reboot`
    /// cannot reboot into a half-installed driver.
    pub fn nvidia_outcome(&self) -> Result<()> {
        match &self.nvidia {
            Some(notice) if notice.reboot_unsafe => Err(error(notice.message.clone())),
            _ => Ok(()),
        }
    }
    pub(crate) fn note(&self, message: std::fmt::Arguments<'_>) {
        self.runner.message(message, false);
    }
    pub(crate) fn warn(&self, message: std::fmt::Arguments<'_>) {
        self.runner.message(message, true);
    }
    pub fn selected(&self, group: &str) -> bool {
        self.optional_groups
            .as_ref()
            .is_some_and(|groups| groups.iter().any(|name| name == group))
    }
    pub fn user(&self, relative: &str) -> PathBuf {
        self.home.join(relative)
    }
    pub fn system(&self, absolute: &str) -> PathBuf {
        self.root.join(absolute.trim_start_matches('/'))
    }
    pub fn confirm(&self, prompt: &str) -> Result<bool> {
        self.runner.confirm(prompt)
    }
    pub fn confirm_explicit(&self, prompt: &str) -> Result<bool> {
        self.runner.confirm_explicit(prompt)
    }
    pub fn command(&self, program: &str, args: &[&str]) -> Result<()> {
        self.runner.run(program, args)
    }
    pub fn output(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
        self.runner.output(program, args)
    }
    pub fn write_system(&self, absolute: &str, contents: &[u8], mode: u32) -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let destination = self.system(absolute);
        if self.root != Path::new("/") || unsafe { libc::geteuid() } == 0 {
            if let Some(parent) = destination.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut staged = tempfile::NamedTempFile::new_in(
                destination
                    .parent()
                    .ok_or_else(|| error("No destination parent"))?,
            )?;
            staged.write_all(contents)?;
            staged
                .as_file()
                .set_permissions(std::fs::Permissions::from_mode(mode))?;
            staged.persist(&destination).map_err(|e| e.error)?;
            return Ok(());
        }
        let mut staged = tempfile::NamedTempFile::new()?;
        staged.write_all(contents)?;
        self.command(
            "sudo",
            &[
                "install",
                "-Dm",
                &format!("{mode:o}"),
                staged
                    .path()
                    .to_str()
                    .ok_or_else(|| error("Invalid staging path"))?,
                destination
                    .to_str()
                    .ok_or_else(|| error("Invalid destination"))?,
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shielded_commands_leave_the_terminal_process_group() {
        let group = |runner: &ProcessRunner| {
            let reply = runner
                .output("sh", &["-c", "cut -d' ' -f5 /proc/$$/stat"])
                .unwrap();
            reply.stdout.trim().parse::<i32>().unwrap()
        };
        let _shield = ShieldTest::lock();
        let own = unsafe { libc::getpgrp() };
        assert_eq!(group(&ProcessRunner), own);
        set_shielded(true);
        let shielded = group(&ProcessRunner);
        set_shielded(false);
        assert_ne!(shielded, own, "Ctrl+C would still reach the command");
        assert_eq!(group(&ProcessRunner), own);
    }
    #[test]
    fn lost_terminal_keeps_draining_command_output_into_the_log() {
        struct Gone;
        impl Write for Gone {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::from_raw_os_error(libc::EIO))
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::Error::from_raw_os_error(libc::EIO))
            }
        }
        let log = tempfile::NamedTempFile::new().unwrap();
        let file = std::sync::Arc::new(std::sync::Mutex::new(log.reopen().unwrap()));
        let output = vec![b'x'; 64 * 1024];
        copy_output(output.as_slice(), Gone, file).unwrap();
        assert_eq!(std::fs::read(log.path()).unwrap(), output);
    }
    #[test]
    fn shielded_run_does_not_write_to_the_terminal_directly() {
        let own = std::fs::metadata("/proc/self/fd/1").unwrap();
        let seen = tempfile::NamedTempFile::new().unwrap();
        let script = format!("stat -L -c %d:%i /proc/$$/fd/1 > {}", seen.path().display());
        let _shield = ShieldTest::lock();
        set_shielded(true);
        let result = ProcessRunner.run("sh", &["-c", &script]);
        set_shielded(false);
        result.unwrap();
        use std::os::unix::fs::MetadataExt;
        let inherited = format!("{}:{}", own.dev(), own.ino());
        let child = std::fs::read_to_string(seen.path()).unwrap();
        assert_ne!(
            child.trim(),
            inherited,
            "a tostop terminal would suspend it"
        );
    }
    #[test]
    fn sudo_reading_the_password_from_stdin_is_not_made_non_interactive() {
        let args = ["-S", "-p", "Password:", "-v"];
        assert_eq!(no_prompt("sudo", &args), args);
    }
    #[test]
    fn unsafe_nvidia_state_fails_the_run() {
        let mut installer = Installer {
            source: PathBuf::new(),
            home: PathBuf::new(),
            root: PathBuf::new(),
            backup: None,
            runner: Box::new(ProcessRunner),
            optional_groups: None,
            build_dir: None,
            nvidia: None,
        };
        assert!(installer.nvidia_outcome().is_ok());
        installer.nvidia = Some(NvidiaNotice {
            message: "kept nouveau".into(),
            reboot_unsafe: false,
        });
        assert!(installer.nvidia_outcome().is_ok());
        installer.nvidia = Some(NvidiaNotice {
            message: "do not reboot".into(),
            reboot_unsafe: true,
        });
        let failure = installer.nvidia_outcome().unwrap_err().to_string();
        assert!(failure.contains("do not reboot"), "{failure}");
    }
    #[test]
    fn shielded_sudo_and_yay_never_prompt() {
        assert_eq!(
            no_prompt("sudo", &["pacman", "-Rns", "x"]),
            ["-n", "pacman", "-Rns", "x"]
        );
        assert_eq!(
            no_prompt("sudo", &["pacman", "-S", "x"]),
            ["-n", "pacman", "-S", "x"]
        );
        assert_eq!(no_prompt("sudo", &["foo", "-n"]), ["-n", "foo", "-n"]);
        assert_eq!(no_prompt("sudo", &["-n", "-v"]), ["-n", "-v"]);
        assert_eq!(
            no_prompt("yay", &["-S", "--aur", "x"]),
            ["-S", "--sudoflags", "-n", "--aur", "x"]
        );
        assert_eq!(no_prompt("dkms", &["status"]), ["status"]);
    }
    #[test]
    fn failed_command_does_not_look_successful() {
        assert!(
            !CommandOutput {
                code: 1,
                ..Default::default()
            }
            .success()
        );
    }
    #[test]
    fn explicit_confirm_accepts_only_yes() {
        struct Answer(&'static str);
        impl Runner for Answer {
            fn output(&self, _: &str, _: &[&str]) -> Result<CommandOutput> {
                unreachable!()
            }
            fn run(&self, _: &str, _: &[&str]) -> Result<()> {
                unreachable!()
            }
            fn confirm(&self, _: &str) -> Result<bool> {
                Ok(true)
            }
            fn input(&self, _: &str) -> Result<String> {
                Ok(self.0.into())
            }
            fn available(&self, _: &str) -> bool {
                false
            }
        }
        for (answer, accepted) in [(" YES ", true), ("y", true), ("", false), ("n", false)] {
            assert_eq!(Answer(answer).confirm_explicit("Go?").unwrap(), accepted);
        }
    }
}
