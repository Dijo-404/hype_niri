use crate::{Installer, Result, config::path_arg, error};
use std::{os::unix::fs::symlink, path::Path};

const REPOSITORY: &str = "https://github.com/Dijo-404/hype_flow.git";
const REVISION: &str = "7aeec79895f2782160c1452d627a5ec8c933d845";

impl Installer {
    pub(crate) fn setup_hype_flow(&self) -> Result<()> {
        if !self.selected("hype-flow") {
            return Ok(());
        }
        self.install_hype_flow(REVISION)
            .map_err(|cause| error(format!("Hype Flow installation failed: {cause}")))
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
        // Kept on disk: /tmp is tmpfs, and a persistent target makes updates incremental.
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
        self.command(
            "cargo",
            &[
                "build",
                "--release",
                "--locked",
                "--jobs=2",
                "--workspace",
                "--target",
                &host,
                "--manifest-path",
                path_arg(&checkout.join("Cargo.toml"))?,
                "--target-dir",
                path_arg(&target)?,
            ],
        )?;
        // Hype Flow's install script reads the host release from source/target/release.
        symlink(target.join(host), checkout.join("target"))?;
        let prefix = format!("HYPE_FLOW_PREFIX={}", path_arg(&self.user(".local"))?);
        self.command(
            "env",
            &[&prefix, "sh", path_arg(&checkout.join("tools/install.sh"))?],
        )?;
        let flow = self.user(".local/bin/hype-flow");
        let niri_config = format!(
            "NIRI_CONFIG={}",
            path_arg(&self.user(".config/niri/config.kdl"))?
        );
        self.command("env", &[&niri_config, path_arg(&flow)?, "--setup"])?;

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
