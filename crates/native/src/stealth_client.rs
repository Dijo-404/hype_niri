use crate::{Result, err, runtime};
use gtk::gio;
use std::{ffi::OsStr, fs, path::Path};
pub async fn run(args: &[String]) -> Result<()> {
    let action = match args {
        [] => "status",
        [action] if matches!(action.as_str(), "start" | "stop" | "status") => action.as_str(),
        _ => return Err(err("Usage: hype-control stealth {start|stop|status}")),
    };
    let result = elevate(
        OsStr::new("pkexec"),
        Path::new("/usr/local/bin/stealth"),
        action,
    )
    .await;
    if action != "status" {
        let _ = runtime::signal_waybar(runtime::WAYBAR_STEALTH);
    }
    result
}
async fn elevate(pkexec: &OsStr, helper: &Path, action: &str) -> Result<()> {
    if !fs::metadata(helper).is_ok_and(|metadata| metadata.is_file()) {
        return Err(err(
            "Stealth is not installed. Run the optional Stealth installer first",
        ));
    }
    let action = match action {
        "start" => "manage-start",
        "stop" => "manage-stop",
        _ => "status",
    };
    let pkexec = gio::Subprocess::newv(
        &[pkexec, helper.as_os_str(), OsStr::new(action)],
        gio::SubprocessFlags::STDIN_INHERIT,
    )?;
    pkexec.wait_future().await?;
    if pkexec.is_successful() {
        Ok(())
    } else {
        Err(err("Stealth operation did not complete"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn actions_reach_the_root_helper_and_report_its_failure() {
        let _gio = crate::GIO_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = tempfile::tempdir().unwrap();
        let helper = root.path().join("stealth");
        let log = root.path().join("log");
        fs::write(
            &helper,
            format!(
                "echo \"$1\" >> '{}'\n[ \"$1\" != manage-stop ]\n",
                log.display()
            ),
        )
        .unwrap();
        let sh = OsStr::new("sh");
        gtk::glib::MainContext::new().block_on(async {
            elevate(sh, &helper, "start").await.unwrap();
            elevate(sh, &helper, "status").await.unwrap();
            assert_eq!(
                elevate(sh, &helper, "stop").await.unwrap_err().to_string(),
                "Stealth operation did not complete"
            );
            assert!(
                elevate(sh, &root.path().join("missing"), "start")
                    .await
                    .unwrap_err()
                    .to_string()
                    .starts_with("Stealth is not installed")
            );
        });
        assert_eq!(
            fs::read_to_string(log).unwrap(),
            "manage-start\nstatus\nmanage-stop\n"
        );
    }
}
