use crate::{Context, Result, dialog, err, notify, scope};
use gtk::{gio, glib, prelude::*};
use std::process::Command;

fn applications(category: Option<&str>) -> Vec<gio::AppInfo> {
    let mut apps: Vec<_> = gio::AppInfo::all()
        .into_iter()
        .filter(|app| app.should_show())
        .filter(|app| {
            category.is_none_or(|category| {
                app.downcast_ref::<gio_unix::DesktopAppInfo>()
                    .and_then(|app| app.categories())
                    .is_some_and(|categories| categories.split(';').any(|item| item == category))
            })
        })
        .collect();
    apps.sort_by_cached_key(|app| app.display_name().to_lowercase());
    apps
}

async fn choose(title: &str, apps: &[gio::AppInfo]) -> Result<()> {
    let Some(index) = dialog::choose_apps(title, apps).await? else {
        return Ok(());
    };
    scope::launch(&apps[index], None).await
}

pub async fn run() -> Result<()> {
    if !dialog::claim()? {
        return Ok(());
    }
    choose("Applications", &applications(None)).await
}

pub(crate) async fn launch_copilot_editor() -> Result<()> {
    if let Some(code) = ["com.microsoft.VSCode.desktop", "code.desktop"]
        .into_iter()
        .find_map(gio_unix::DesktopAppInfo::new)
    {
        return scope::launch(&code, None).await;
    }
    launch_default("editor").await
}

async fn launch_preferred(kind: &str) -> Result<bool> {
    let Some(program) = glib::find_program_in_path(kind) else {
        if kind == "brave"
            && let Some(app) = ["brave-browser.desktop", "com.brave.Browser.desktop"]
                .into_iter()
                .find_map(gio_unix::DesktopAppInfo::new)
        {
            scope::launch(&app, None).await?;
            return Ok(true);
        }
        return Ok(false);
    };
    let child = if kind == "brave" {
        Command::new(&program).spawn().context(program.display())?
    } else {
        let Some(terminal) = glib::find_program_in_path("alacritty") else {
            return Ok(false);
        };
        Command::new(&terminal)
            .arg("-e")
            .arg(&program)
            .spawn()
            .context(terminal.display())?
    };
    scope::adopt_command(child.id(), &program).await;
    Ok(true)
}

pub async fn launch_default(kind: &str) -> Result<()> {
    let (preferred, kind) = match kind {
        "neovim" => (Some("nvim"), "editor"),
        "brave" => (Some("brave"), "browser"),
        "htop" => (Some("htop"), "monitor"),
        _ => (None, kind),
    };
    if let Some(preferred) = preferred
        && launch_preferred(preferred).await?
    {
        return Ok(());
    }
    if kind == "color-picker" {
        return match Command::new("hyprpicker").arg("-a").spawn() {
            Ok(_) => Ok(()),
            Err(error) => {
                let message =
                    format!("Install the optional hyprpicker application to pick colors: {error}");
                let _ = notify::send(
                    0,
                    "Color picker unavailable",
                    &message,
                    None,
                    "applications",
                )
                .await;
                Err(err(message))
            }
        };
    }
    let default = match kind {
        "browser" => gio::AppInfo::default_for_uri_scheme("https")
            .or_else(|| gio::AppInfo::default_for_uri_scheme("http")),
        "editor" => gio::AppInfo::default_for_type("text/plain", false),
        "monitor" | "audio" => None,
        _ => {
            return Err(err(
                "Usage: launch-default browser|editor|monitor|audio|color-picker|neovim|brave|htop",
            ));
        }
    };
    if let Some(app) = default {
        return scope::launch(&app, None).await;
    }
    let (title, category) = match kind {
        "browser" => ("Web browser", "WebBrowser"),
        "editor" => ("Text editor", "TextEditor"),
        "monitor" => ("System monitor", "Monitor"),
        _ => ("Audio controls", "Mixer"),
    };
    let apps = applications(Some(category));
    if apps.len() == 1 {
        scope::launch(&apps[0], None).await?;
    } else if !apps.is_empty() {
        choose(title, &apps).await?;
    } else {
        let message = format!(
            "Install an application for {title} or choose one in the application launcher."
        );
        let _ = notify::send(
            0,
            "No application configured",
            &message,
            None,
            "applications",
        )
        .await;
        return Err(err(message));
    }
    Ok(())
}
