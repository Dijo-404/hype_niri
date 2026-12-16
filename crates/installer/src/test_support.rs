use hype_install::{CommandOutput, Installer, Result, Runner, error};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
};

pub(crate) const OOM_POLICY: &str = "MemoryAccounting=yes\nManagedOOMMemoryPressure=kill\nManagedOOMSwap=kill\nManagedOOMMemoryPressureLimit=1717986918\nManagedOOMMemoryPressureDurationUSec=10s\n";

pub(crate) fn installer(runner: impl Runner + 'static) -> Installer {
    Installer {
        source: PathBuf::new(),
        home: PathBuf::new(),
        root: PathBuf::new(),
        backup: None,
        runner: Box::new(runner),
        optional_groups: None,
        build_dir: None,
        nvidia: None,
    }
}

pub(crate) type Respond = Box<dyn Fn(&Calls, &str, &[&str]) -> Option<Result<(i32, String)>>>;

#[derive(Default)]
pub(crate) struct Calls {
    pub(crate) log: Vec<String>,
    pub(crate) overrides: HashMap<String, VecDeque<(i32, String)>>,
    pub(crate) respond: Option<Respond>,
    pub(crate) answer: String,
    pub(crate) answers: VecDeque<String>,
    pub(crate) unavailable: Vec<String>,
    pub(crate) interrupt: Option<&'static str>,
    pub(crate) decline: bool,
    pub(crate) unattended: bool,
    pub(crate) shielded: bool,
    pub(crate) prompts: Vec<String>,
    pub(crate) messages: Vec<(String, bool)>,
    pub(crate) on_message: Option<Box<dyn Fn()>>,
    pub(crate) hooks: HashMap<String, Box<dyn FnOnce()>>,
}

pub(crate) struct Fake {
    pub(crate) calls: Rc<RefCell<Calls>>,
    pub(crate) fixture: PathBuf,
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
            } else if let Some(response) = calls
                .respond
                .as_ref()
                .and_then(|respond| respond(&calls, program, args))
            {
                response?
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
        let mut calls = self.calls.borrow_mut();
        calls.prompts.push(prompt.into());
        match calls.interrupt {
            Some(topic) if prompt.contains(topic) => Err(error("Installation interrupted")),
            _ => Ok(!calls.decline),
        }
    }

    fn message(&self, message: std::fmt::Arguments<'_>, warning: bool) {
        let mut calls = self.calls.borrow_mut();
        if let Some(check) = &calls.on_message {
            check();
        }
        calls.messages.push((message.to_string(), warning));
    }

    fn input(&self, prompt: &str) -> Result<String> {
        let mut calls = self.calls.borrow_mut();
        calls.prompts.push(prompt.into());
        let answer = calls.answers.pop_front();
        Ok(answer.unwrap_or_else(|| calls.answer.clone()))
    }

    fn unattended(&self) -> bool {
        self.calls.borrow().unattended
    }

    fn shield(&self, active: bool) -> Result<()> {
        self.calls.borrow_mut().shielded = active;
        Ok(())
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
