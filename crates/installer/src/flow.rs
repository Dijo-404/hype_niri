use crate::{
    Installer, Result,
    config::{cargo_jobs, path_arg},
    error,
};
use std::{os::unix::fs::symlink, path::Path};

const REPOSITORY: &str = "https://github.com/Dijo-404/hype_flow.git";
const REVISION: &str = "7aeec79895f2782160c1452d627a5ec8c933d845";

impl Installer {
    pub(crate) fn setup_hype_flow(&self) -> Result<()> {
        if !self.selected("hype-flow") {
            return Ok(());
        }
        // The desktop refresh replaced config.kdl; updates belong to "Update Hype Flow".
        let installed = if self.user(".local/bin/hype-flow").is_file() {
            self.hype_flow_shortcuts()
        } else {
            self.install_hype_flow(REVISION)
        };
        installed.map_err(|cause| error(format!("Hype Flow installation failed: {cause}")))
    }

    fn hype_flow_shortcuts(&self) -> Result<()> {
        let niri_config = format!(
            "NIRI_CONFIG={}",
            path_arg(&self.user(".config/niri/config.kdl"))?
        );
        let flow = self.user(".local/bin/hype-flow");
        self.command("env", &[&niri_config, path_arg(&flow)?, "--setup"])
    }

    pub(crate) fn update_hype_flow(&mut self) -> Result<()> {
        if !self.user(".local/bin/hype-flow").is_file() {
            return Err(error(
                "Hype Flow is not installed. Choose Install Hype Niri and select Hype Flow dictation.",
            ));
        }
        self.install_hype_flow("main")
            .map_err(|cause| error(format!("Hype Flow update failed: {cause}")))
    }

    fn install_hype_flow(&self, revision: &str) -> Result<()> {
        self.note(format_args!(
            "Building Hype Flow and setting up offline dictation"
        ));
        let staging = tempfile::Builder::new().prefix("hype-flow-").tempdir()?;
        let checkout = staging.path().join("source");
        let (target, _lease) = self.cargo_cache(".cache/hype-niri/flow-target")?;
        let host = self.cargo_host()?;
        let repo = path_arg(&checkout)?;
        self.command("git", &["init", "--quiet", repo])?;
        self.command(
            "git",
            &[
                "-C",
                repo,
                "fetch",
                "--quiet",
                "--depth=1",
                "--",
                REPOSITORY,
                revision,
            ],
        )?;
        self.command("git", &["-C", repo, "checkout", "--detach", "FETCH_HEAD"])?;
        let jobs = cargo_jobs(
            &std::fs::read_to_string("/proc/meminfo").unwrap_or_default(),
            std::thread::available_parallelism().map_or(2, usize::from),
            std::env::var("CARGO_BUILD_JOBS")
                .ok()
                .and_then(|jobs| jobs.parse().ok()),
        )
        .map(|jobs| format!("--jobs={jobs}"));
        let manifest = checkout.join("Cargo.toml");
        let mut args = vec!["build", "--release", "--locked"];
        args.extend(jobs.as_deref());
        args.extend([
            "--workspace",
            "--target",
            &host,
            "--manifest-path",
            path_arg(&manifest)?,
            "--target-dir",
            path_arg(&target)?,
        ]);
        self.command("cargo", &args)?;
        // Hype Flow's install script reads the host release from source/target/release.
        symlink(target.join(host), checkout.join("target"))?;
        let prefix = format!("HYPE_FLOW_PREFIX={}", path_arg(&self.user(".local"))?);
        self.command(
            "env",
            &[&prefix, "sh", path_arg(&checkout.join("tools/install.sh"))?],
        )?;
        self.hype_flow_shortcuts()?;
        let flow = self.user(".local/bin/hype-flow");
        if std::env::var_os("NIRI_SOCKET").is_some_and(|socket| Path::new(&socket).exists())
            && let Err(cause) = self.command(
                "niri",
                &[
                    "msg",
                    "action",
                    "spawn",
                    "--",
                    path_arg(&flow)?,
                    "--background",
                ],
            )
        {
            self.warn(format_args!(
                "Hype Flow will start at the next Niri login. Launch request failed: {cause}"
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CommandOutput, Runner};
    use std::{cell::RefCell, rc::Rc};

    struct Log(Rc<RefCell<Vec<String>>>);
    impl Runner for Log {
        fn output(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
            self.0
                .borrow_mut()
                .push(format!("{program} {}", args.join(" ")));
            Ok(CommandOutput::default())
        }
        fn run(&self, program: &str, args: &[&str]) -> Result<()> {
            self.output(program, args).map(drop)
        }
        fn confirm(&self, _: &str) -> Result<bool> {
            unreachable!()
        }
        fn input(&self, _: &str) -> Result<String> {
            unreachable!()
        }
        fn available(&self, _: &str) -> bool {
            true
        }
    }

    #[test]
    fn installed_hype_flow_only_restores_its_niri_shortcuts() {
        let home = tempfile::tempdir().unwrap();
        let flow = home.path().join(".local/bin/hype-flow");
        std::fs::create_dir_all(flow.parent().unwrap()).unwrap();
        std::fs::write(&flow, "").unwrap();
        let calls = Rc::default();
        let installer = Installer {
            source: home.path().into(),
            home: home.path().into(),
            root: home.path().into(),
            backup: None,
            runner: Box::new(Log(Rc::clone(&calls))),
            optional_groups: Some(vec!["hype-flow".into()]),
            build_dir: None,
            nvidia: None,
        };
        installer.setup_hype_flow().unwrap();
        let config = home.path().join(".config/niri/config.kdl");
        assert_eq!(
            *calls.borrow(),
            [format!(
                "env NIRI_CONFIG={} {} --setup",
                config.display(),
                flow.display()
            )]
        );
    }
}
