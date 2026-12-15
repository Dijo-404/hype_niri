use crate::{Result, err, runtime};
use gtk::gio;
use std::{ffi::OsStr, fs, path::Path};
pub async fn run(args: &[String]) -> Result<()> {
    let action = match args {
        [] => "status",
        [action] if matches!(action.as_str(), "start" | "stop" | "status") => action.as_str(),
        _ => return Err(err("Usage: hype-control stealth {start|stop|status}")),
    };
    let helper = Path::new("/usr/local/bin/stealth");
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
        &[OsStr::new("pkexec"), helper.as_os_str(), OsStr::new(action)],
        gio::SubprocessFlags::STDIN_INHERIT,
    )?;
    pkexec.wait_future().await?;
    if action != "status" {
        let _ = runtime::signal_waybar(18);
    }
    if pkexec.is_successful() {
        Ok(())
    } else {
        Err(err("Stealth operation did not complete"))
    }
}
