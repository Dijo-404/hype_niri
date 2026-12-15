mod controller;
mod model;
mod morph;
mod services;
mod shelf;
mod surface;
mod ui;

use gtk::{gio, glib, prelude::*};
use std::{cell::RefCell, ffi::OsString, rc::Rc};

fn load_style() -> Result<(), String> {
    let provider: gtk::CssProvider = glib::Object::new();
    let errors = Rc::new(RefCell::new(Vec::new()));
    let found = errors.clone();
    provider.connect_parsing_error(move |_, _, error| {
        found.borrow_mut().push(error.to_string());
    });
    provider.load_from_string(include_str!("../style.css"));
    if !errors.borrow().is_empty() {
        return Err(errors.borrow().join("\n"));
    }
    if gtk::is_initialized_main_thread()
        && let Some(display) = gtk::gdk::Display::default()
    {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    Ok(())
}
fn arguments(args: impl Iterator<Item = OsString>) -> Option<Vec<String>> {
    let args: Vec<String> = args
        .map(|arg| arg.into_string().ok())
        .collect::<Option<_>>()?;
    (args.len() <= 2
        && args
            .get(1)
            .is_none_or(|arg| ["--check", "--toggle", "--quit"].contains(&arg.as_str())))
    .then_some(args)
}
fn main() -> glib::ExitCode {
    // Not MALLOC_ARENA_MAX or GLIBC_TUNABLES: apps launched from the notch would inherit them.
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
        libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024);
    }
    let Some(args) = arguments(std::env::args_os()) else {
        eprintln!("Usage: hype-notch [--toggle|--quit|--check]");
        return glib::ExitCode::from(2);
    };
    if args.get(1).is_some_and(|arg| arg == "--check") {
        return match load_style() {
            Ok(()) => {
                println!("GTK4 and layer-shell libraries loaded; embedded style OK");
                glib::ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("Notch style: {error}");
                glib::ExitCode::FAILURE
            }
        };
    }
    let app = gtk::Application::new(
        Some("dev.hype_niri.Notch"),
        gio::ApplicationFlags::HANDLES_COMMAND_LINE,
    );
    // Exit here: GApplication would still emit command-line.
    app.connect_startup(|_| {
        if !gtk4_layer_shell::is_supported() {
            eprintln!("Niri Notch requires a Wayland session with layer-shell support.");
            std::process::exit(1);
        }
        if let Err(error) = load_style() {
            eprintln!("Notch style: {error}");
            std::process::exit(1);
        }
        glib::spawn_future_local(hype_desktop::scope::adopt_self(
            "notch",
            hype_desktop::scope::Slice::Session,
        ));
    });
    let state: Rc<RefCell<Option<Rc<controller::Controller>>>> = Rc::new(RefCell::new(None));
    let active = state.clone();
    app.connect_activate(move |app| {
        if active.borrow().is_none() {
            *active.borrow_mut() = Some(controller::Controller::new(app));
        }
    });
    let commands = state.clone();
    app.connect_command_line(move |app, command| {
        let args = command.arguments();
        match args.get(1).and_then(|s| s.to_str()) {
            Some("--quit") => {
                app.quit();
                glib::ExitCode::SUCCESS
            }
            None | Some("--toggle") => {
                app.activate();
                if let Some(controller) = commands.borrow().as_ref()
                    && args.len() == 2
                {
                    controller.toggle();
                }
                glib::ExitCode::SUCCESS
            }
            _ => glib::ExitCode::from(2),
        }
    });
    let reload = state.clone();
    app.connect_shutdown(move |_| {
        state.take();
    });
    let weak = app.downgrade();
    let term = glib_unix::unix_signal_add_local(libc::SIGTERM, move || {
        if let Some(app) = weak.upgrade() {
            app.quit();
        }
        glib::ControlFlow::Continue
    });
    let weak = app.downgrade();
    let interrupt = glib_unix::unix_signal_add_local(libc::SIGINT, move || {
        if let Some(app) = weak.upgrade() {
            app.quit();
        }
        glib::ControlFlow::Continue
    });
    let weak = app.downgrade();
    let restart = glib_unix::unix_signal_add_local(libc::SIGUSR1, move || {
        if let Some(controller) = reload.borrow().as_ref() {
            controller.keep_shelf();
        }
        if let Some(app) = weak.upgrade() {
            app.quit();
        }
        glib::ControlFlow::Continue
    });
    let result = app.run_with_args(&args);
    term.remove();
    interrupt.remove();
    restart.remove();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn arguments_accept_one_known_flag_and_reject_invalid_text() {
        let parse =
            |args: &[&[u8]]| arguments(args.iter().map(|arg| OsString::from_vec(arg.to_vec())));
        assert_eq!(parse(&[b"hype-notch"]), Some(vec!["hype-notch".into()]));
        assert!(parse(&[b"hype-notch", b"--toggle"]).is_some());
        assert!(parse(&[b"hype-notch", b"--open"]).is_none());
        assert!(parse(&[b"hype-notch", b"--quit", b"--check"]).is_none());
        assert!(parse(&[b"hype-notch", b"--\xff"]).is_none());
    }
}
