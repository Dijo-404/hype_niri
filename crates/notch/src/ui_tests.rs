use super::*;
use std::{
    collections::HashMap,
    os::unix::fs::PermissionsExt,
    time::{Duration, Instant},
};

fn settle() {
    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline {
        while glib::MainContext::default().iteration(false) {}
        std::thread::sleep(Duration::from_millis(3));
    }
}
fn until(mut condition: impl FnMut() -> bool) {
    for _ in 0..20 {
        if condition() {
            return;
        }
        settle();
    }
    assert!(condition(), "service did not settle");
}
fn sway(command: &str) {
    use std::io::{Read, Write};
    let socket = std::fs::read_dir(glib::user_runtime_dir())
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("sway-ipc."))
        })
        .expect("Sway IPC socket");
    let mut stream = std::os::unix::net::UnixStream::connect(socket).unwrap();
    let length = u32::try_from(command.len()).unwrap();
    stream
        .write_all(
            &[
                b"i3-ipc".as_slice(),
                &length.to_ne_bytes(),
                &0_u32.to_ne_bytes(),
                command.as_bytes(),
            ]
            .concat(),
        )
        .unwrap();
    let mut header = [0; 14];
    stream.read_exact(&mut header).unwrap();
    let mut reply = vec![0; u32::from_ne_bytes(header[6..10].try_into().unwrap()) as usize];
    stream.read_exact(&mut reply).unwrap();
    let reply: String = String::from_utf8_lossy(&reply).split_whitespace().collect();
    assert!(reply.contains("\"success\":true"), "{command}: {reply}");
}
fn metadata(next: bool) -> glib::Variant {
    HashMap::from([
        (
            "xesam:title",
            if next {
                "Next test track"
            } else {
                "<b>Test & track</b>"
            }
            .to_variant(),
        ),
        ("xesam:artist", vec!["Test artist"].to_variant()),
    ])
    .to_variant()
}

#[test]
fn only_a_settled_hidden_notch_uses_the_small_window() {
    assert_eq!(window_height(State::Hidden, true, 54, 40), 94);
    assert_eq!(window_height(State::Hidden, true, 2, 9), 2 + 8 + PILL_PAD);
    assert_eq!(window_height(State::Hidden, true, 900, 40), FULL_HEIGHT);
    assert_eq!(window_height(State::Hidden, false, 54, 40), FULL_HEIGHT);
    for state in [State::Peek, State::Shelf, State::Open] {
        assert_eq!(window_height(state, true, 54, 40), FULL_HEIGHT);
    }
}

#[test]
fn pasted_images_are_read_within_a_size_and_time_limit() {
    let context = glib::MainContext::new();
    let read = |stream: gio::InputStream, limit| {
        context.block_on(read_limited(stream, limit, Duration::from_millis(100)))
    };
    let memory = |data: &'static [u8]| {
        gio::MemoryInputStream::from_bytes(&glib::Bytes::from_static(data)).upcast()
    };
    assert_eq!(read(memory(b"image"), 5).as_deref(), Some(&b"image"[..]));
    assert_eq!(read(memory(b"image!"), 5), None);
    let (reader, writer) = std::io::pipe().unwrap();
    let started = Instant::now();
    assert_eq!(
        read(gio_unix::InputStream::take_fd(reader.into()).upcast(), 5),
        None
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    drop(writer);
}

#[test]
#[ignore = "requires an isolated session bus and Wayland layer-shell compositor"]
fn gtk4_parity_and_native_dbus() {
    assert_eq!(
        std::env::var("HYPE_NATIVE_PROTOCOL_TESTS").as_deref(),
        Ok("1")
    );
    for private in [
        glib::user_config_dir(),
        glib::user_cache_dir(),
        glib::user_runtime_dir(),
    ] {
        assert!(
            private.starts_with(std::env::temp_dir()),
            "Refuse to test against the desktop configuration and shelf"
        );
    }
    gtk::init().expect("GTK4 display");
    assert!(gtk4_layer_shell::is_supported());
    crate::load_style().unwrap();
    let app = gtk::Application::new(
        Some("dev.hype_niri.Notch.Tests"),
        gio::ApplicationFlags::NON_UNIQUE,
    );
    app.register(None::<&gio::Cancellable>).unwrap();
    let shared = Controller::new(&app);
    assert!(
        shared.views.borrow().len() >= 2,
        "UI tests require two enabled outputs"
    );
    let view = shared.views.borrow()[0].clone();
    view.settle_source.take().unwrap().remove();
    settle();
    view.collapse();
    settle();
    assert_eq!(view.window.width(), 400);
    assert_eq!(view.window.height(), 820);
    assert_eq!(view.morph.width(), 76);
    assert_eq!(view.morph.height(), 8);
    assert!(!view.body.is_child_visible());
    assert_eq!(view.window.exclusive_zone(), -1);
    let overflow = Rc::new(Cell::new(0));
    let overflow_ticks: Vec<_> = shared
        .views
        .borrow()
        .iter()
        .map(|view| {
            let stage = view.window.child().unwrap();
            let seen = overflow.clone();
            view.window.add_tick_callback(move |window, _| {
                let wanted = stage.measure(gtk::Orientation::Vertical, 400).1;
                seen.set(seen.get().max(wanted - window.height()));
                glib::ControlFlow::Continue
            })
        })
        .collect();
    view.settle_later();
    until(|| view.window.height() < 820);
    let small = view.window.height();
    let pill = cairo::RectangleInt::new(0, 0, 0, 0);
    view.input_region().extents(&pill);
    assert!(pill.height() > 8);
    assert!(pill.y() + pill.height() <= small);
    view.set_state(State::Open);
    assert!(view.room_tick.borrow().is_some());
    assert!(!view.morph.animating());
    assert_eq!(view.morph.height(), 8);
    settle();
    assert!(view.room_tick.borrow().is_none());
    assert_eq!(view.window.height(), 820);
    assert!(view.morph.height() > 200);
    view.collapse();
    until(|| view.window.height() < 820);
    view.open_shelf();
    assert!(view.room_tick.borrow().is_some());
    assert_eq!(view.morph.height(), 8);
    settle();
    assert_eq!(view.window.height(), 820);
    view.collapse();
    until(|| view.window.height() < 820);
    assert_eq!(view.window.height(), small);
    assert_eq!(view.morph.width(), 76);
    view.hover();
    assert!(view.room_tick.borrow().is_none());
    assert!(view.morph.animating());
    settle();
    assert_eq!(view.state.get(), State::Peek);
    assert_eq!(view.window.height(), 820);
    let peek = view.morph.compute_bounds(&view.window).unwrap();
    assert!(peek.y() + peek.height() <= small as f32);
    assert_eq!(view.morph.width(), 400);
    assert!(!view.shelf.panel.is_visible());
    assert!(!view.body.is_child_visible());
    assert!(view.morph.height() < 160);
    assert_eq!(view.window.keyboard_mode(), KeyboardMode::Exclusive);
    view.hover();
    settle();
    assert_eq!(view.state.get(), State::Open);
    assert!(!view.shelf.panel.is_visible());
    assert!(view.body.is_child_visible());
    assert!(view.morph.height() > 200);
    let bounds = view.morph.compute_bounds(&view.window).unwrap();
    let input = view.input_region();
    assert!(!input.contains_point(bounds.x().round() as i32, bounds.y().round() as i32));
    assert!(input.contains_point(
        bounds.x().round() as i32 + 22,
        bounds.y().round() as i32 + 1
    ));

    assert_eq!(view.window.height(), 820);
    let fixture = tempfile::tempdir().unwrap();
    let files = (1..=5)
        .map(|index| {
            let path = fixture.path().join(format!("shot {index}.txt"));
            std::fs::write(&path, "shelf item").unwrap();
            CachedFile::copy(&fixture.path().join("cache"), path).unwrap()
        })
        .collect();
    shared.store_files(files);
    settle();
    assert_eq!(view.state.get(), State::Open);
    for other in shared.views.borrow().iter() {
        assert_eq!(
            other.shelf.all.tooltip_text().as_deref(),
            Some("Drag all 5 files out of the shelf")
        );
        assert!(other.shelf.clear.property::<bool>("visible"));
        assert_eq!(other.shelf.items.observe_children().n_items(), 5);
    }
    let cached = shared.shelf_files()[0].path().to_path_buf();
    assert!(view.search.shelf_open.is_visible());
    view.search.shelf_open.emit_clicked();
    settle();
    assert_eq!(view.state.get(), State::Shelf);
    let tile = view.shelf.items.first_child().unwrap();
    let remove = tile
        .last_child()
        .unwrap()
        .downcast::<gtk::Button>()
        .unwrap();
    remove.emit_clicked();
    drop(remove);
    drop(tile);
    settle();
    assert_eq!(shared.shelf_files().len(), 4);
    assert!(!cached.exists());
    assert!(fixture.path().join("shot 1.txt").exists());
    view.shelf.controls.emit_clicked();
    settle();
    assert_eq!(view.state.get(), State::Open);
    assert!(view.pinned.get());
    assert!(
        gtk::prelude::RootExt::focus(&view.window).is_some_and(
            |focus| focus == view.search.entry || focus.is_ancestor(&view.search.entry)
        )
    );
    if let Ok(path) = std::env::var("HYPE_NOTCH_SCREENSHOT") {
        let snapshot = gtk::Snapshot::new();
        let paintable = gtk::WidgetPaintable::new(Some(&view.window));
        paintable.snapshot(&snapshot, 400.0, 820.0);
        let node = snapshot.to_node().unwrap();
        view.window
            .renderer()
            .unwrap()
            .render_texture(&node, None)
            .save_to_png(path)
            .unwrap();
    }
    view.search.entry.set_text("unmatchable-app-fixture-71941");
    settle();
    assert_eq!(view.search_apps.borrow().len(), 1);
    assert_eq!(view.search.results.row_at_index(0).unwrap().index(), 0);
    view.leave();
    settle();
    assert_eq!(view.state.get(), State::Open);
    view.collapse();
    settle();
    assert_eq!(view.window.keyboard_mode(), KeyboardMode::OnDemand);
    view.timers.start.emit_clicked();
    settle();
    assert!(shared.timer.borrow().running());
    for other in shared.views.borrow().iter() {
        assert_eq!(other.timers.countdown.text(), view.timers.countdown.text());
    }
    view.timers.start.emit_clicked();
    assert!(!shared.timer.borrow().running());
    view.timers.watch_start.emit_clicked();
    settle();
    view.timers.watch_start.emit_clicked();
    assert_eq!(view.timers.watch_state.text(), "Paused");
    assert!(view.header.compact.property::<bool>("visible"));
    *shared.timer.borrow_mut() = FocusTimer::default();
    *shared.stopwatch.borrow_mut() = Stopwatch::default();
    shared.sync_clocks();
    assert!(!view.header.compact.property::<bool>("visible"));
    *shared.weather.borrow_mut() =
        crate::model::Weather::parse("Smoky haze|+26°C|+28°C|77%|Chennai, Tamil Nadu, IN");
    view.refresh_weather();
    assert_eq!(view.weather.place.text(), "Chennai");
    assert_eq!(view.header.weather_temp.text(), "26°C");
    assert_eq!(view.weather.detail.text(), "Feels 28°C · 77% humidity");
    // A completed old read must not overwrite a newer drag after its write finishes.
    view.levels.volume.sync(15.0);
    let stale_read = shared.volume_writes.borrow().revision();
    shared.volume_writes.borrow_mut().request((15.0, None));
    view.levels.volume.scale.set_value(77.0);
    shared.volume_writes.borrow_mut().finish();
    shared.volume_writes.borrow_mut().finish();
    view.volume_read_done(stale_read, Some((40.0, false)));
    assert_eq!(view.levels.volume.scale.value(), 77.0);
    let current = shared.volume_writes.borrow().revision();
    view.volume_read_done(current, Some((30.0, true)));
    assert_eq!(
        view.levels.volume.icon.icon_name().as_deref(),
        Some("audio-volume-muted-symbolic")
    );
    view.volume_read_done(current, Some((30.0, false)));
    assert_eq!(
        view.levels.volume.icon.icon_name().as_deref(),
        Some("audio-volume-high-symbolic")
    );
    // Exercise the write queue without touching real backlight hardware.
    view.levels.brightness.device.take();
    view.levels.brightness.scale.set_value(20.0);
    view.levels.brightness.scale.set_value(60.0);
    view.levels.brightness.scale.set_value(85.0);
    settle();
    assert!(!shared.brightness_writes.borrow().busy());
    assert_eq!(view.levels.brightness.value.text(), "85%");
    view.pin(false);
    view.show_message("Audio service unavailable");
    assert!(view.message.property::<bool>("visible"));
    view.collapse();
    assert!(!view.message.property::<bool>("visible"));
    let bus = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>).unwrap();
    let xml = r#"<node><interface name="org.mpris.MediaPlayer2.Player">
    <method name="PlayPause"/><method name="Next"/><method name="Previous"/>
    <property name="PlaybackStatus" type="s" access="read"/>
    <property name="Metadata" type="a{sv}" access="read"/>
    <property name="CanPlay" type="b" access="read"/><property name="CanPause" type="b" access="read"/><property name="CanControl" type="b" access="read"/>
    <property name="CanGoNext" type="b" access="read"/><property name="CanGoPrevious" type="b" access="read"/>
    </interface></node>"#;
    let info = gio::DBusNodeInfo::for_xml(xml).unwrap();
    let interface = info
        .lookup_interface("org.mpris.MediaPlayer2.Player")
        .unwrap();
    let read_playing = Rc::new(Cell::new(true));
    let read_track = Rc::new(Cell::new(false));
    let current = Rc::clone(&read_playing);
    let track = Rc::clone(&read_track);
    let failures = Rc::new(RefCell::new(Vec::<String>::new()));
    let failed = failures.clone();
    let registration = bus
        .register_object("/org/mpris/MediaPlayer2", &interface)
        .property(move |_, _, _, _, property| match property {
            "PlaybackStatus" => if read_playing.get() {
                "Playing"
            } else {
                "Paused"
            }
            .to_variant(),
            "Metadata" => metadata(read_track.get()),
            "CanGoPrevious" => false.to_variant(),
            _ => true.to_variant(),
        })
        .method_call(move |connection, _, path, _, method, _, invocation| {
            if method == "PlayPause" {
                current.set(!current.get());
            }
            if method == "Next" {
                track.set(true);
            }
            let changes = HashMap::from([
                (
                    "PlaybackStatus",
                    if current.get() { "Playing" } else { "Paused" }.to_variant(),
                ),
                ("Metadata", metadata(track.get())),
            ]);
            if let Err(error) = connection.emit_signal(
                None,
                path,
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                Some(
                    &(
                        "org.mpris.MediaPlayer2.Player",
                        changes,
                        Vec::<String>::new(),
                    )
                        .to_variant(),
                ),
            ) {
                failed.borrow_mut().push(error.to_string());
            }
            invocation.return_value(None);
        })
        .build()
        .unwrap();
    let owner = gio::bus_own_name_on_connection(
        &bus,
        "org.mpris.MediaPlayer2.notchtest",
        gio::BusNameOwnerFlags::NONE,
        |_, _| {},
        |_, _| {},
    );
    until(|| view.media.title.text() == "<b>Test & track</b>");
    assert!(!view.media.title.uses_markup());
    assert!(!view.media.previous.is_sensitive());
    assert!(view.media.play.is_sensitive());
    assert!(view.header.wave.property::<bool>("visible"));
    view.media.play.emit_clicked();
    until(|| !view.header.wave.property::<bool>("visible"));
    assert_eq!(view.media.play.tooltip_text().as_deref(), Some("Play"));
    view.media.next.emit_clicked();
    until(|| view.media.title.text() == "Next test track");
    gio::bus_unown_name(owner);
    until(|| !view.media.card.property::<bool>("visible"));
    assert_eq!(view.header.summary.text(), "No media playing");
    bus.unregister_object(registration).unwrap();
    let xml = r#"<node><interface name="org.freedesktop.Notifications">
    <method name="Notify"><arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/><arg type="a{sv}" direction="in"/><arg type="i" direction="in"/><arg type="u" direction="out"/></method>
    <method name="CloseNotification"><arg type="u" direction="in"/></method>
    <method name="GetCapabilities"><arg type="as" direction="out"/></method>
    <method name="GetServerInformation"><arg type="s" direction="out"/><arg type="s" direction="out"/><arg type="s" direction="out"/><arg type="s" direction="out"/></method>
    </interface><interface name="org.bluez.Device1">
    <property name="Alias" type="s" access="read"/><property name="Icon" type="s" access="read"/>
    </interface></node>"#;
    let info = gio::DBusNodeInfo::for_xml(xml).unwrap();
    let notices = Rc::new(RefCell::new(Vec::<(u32, String, String, String)>::new()));
    let seen = notices.clone();
    let failed = failures.clone();
    let server = bus
        .register_object(
            "/org/freedesktop/Notifications",
            &info
                .lookup_interface("org.freedesktop.Notifications")
                .unwrap(),
        )
        .method_call(
            move |_, _, _, _, method, parameters, invocation| match method {
                "Notify" => {
                    let Some((_, replaces, icon, summary, body, _, hints, _)) = parameters.get::<(
                        String,
                        u32,
                        String,
                        String,
                        String,
                        Vec<String>,
                        HashMap<String, glib::Variant>,
                        i32,
                    )>(
                    ) else {
                        failed.borrow_mut().push(format!("Notify {parameters}"));
                        invocation.return_dbus_error(
                            "org.freedesktop.DBus.Error.InvalidArgs",
                            "Unexpected Notify arguments",
                        );
                        return;
                    };
                    let icon = hints
                        .get("image-path")
                        .and_then(|value| value.get::<String>())
                        .unwrap_or(icon);
                    seen.borrow_mut().push((replaces, summary, body, icon));
                    invocation.return_value(Some(&(7_u32,).to_variant()));
                }
                "GetCapabilities" => {
                    invocation.return_value(Some(&(vec!["body"],).to_variant()));
                }
                "GetServerInformation" => {
                    invocation.return_value(Some(&("test", "test", "1", "1.2").to_variant()));
                }
                _ => invocation.return_value(None),
            },
        )
        .build()
        .unwrap();
    let device = bus
        .register_object(
            "/org/bluez/hci0/dev_AA_BB",
            &info.lookup_interface("org.bluez.Device1").unwrap(),
        )
        .property(|_, _, _, _, property| match property {
            "Alias" => "Test keyboard".to_variant(),
            _ => "input-keyboard".to_variant(),
        })
        .build()
        .unwrap();
    let names = [
        "org.freedesktop.Notifications",
        "org.bluez",
        "org.freedesktop.login1",
    ]
    .map(|name| {
        gio::bus_own_name_on_connection(
            &bus,
            name,
            gio::BusNameOwnerFlags::NONE,
            |_, _| {},
            |_, _| {},
        )
    });
    settle();
    for connected in [true, false] {
        bus.emit_signal(
            None,
            "/org/bluez/hci0/dev_AA_BB",
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            Some(
                &(
                    "org.bluez.Device1",
                    HashMap::from([("Connected", connected.to_variant())]),
                    Vec::<String>::new(),
                )
                    .to_variant(),
            ),
        )
        .unwrap();
        let count = if connected { 1 } else { 2 };
        until(|| notices.borrow().len() == count);
    }
    {
        let notices = notices.borrow();
        assert_eq!(notices[0].1, "Test keyboard");
        assert_eq!(notices[0].2, "Connected");
        assert!(notices[0].3.contains("input-keyboard"));
        assert_eq!(notices[1].0, 7);
        assert_eq!(notices[1].2, "Disconnected");
    }
    shared
        .timer
        .borrow_mut()
        .toggle(crate::model::now() - 1_500_000_001);
    bus.emit_signal(
        None,
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
        "PrepareForSleep",
        Some(&(false,).to_variant()),
    )
    .unwrap();
    until(|| shared.timer.borrow().on_break);
    until(|| notices.borrow().len() == 3);
    assert_eq!(notices.borrow()[2].1, "Focus complete");
    *shared.timer.borrow_mut() = FocusTimer::default();
    shared.sync_clocks();
    assert!(failures.borrow().is_empty(), "{:?}", failures.borrow());
    let [notifications, names @ ..] = names;
    for name in names {
        gio::bus_unown_name(name);
    }
    bus.unregister_object(device).unwrap();
    let group = gio::SimpleActionGroup::new();
    let status = gio::SimpleAction::new_stateful(
        "status",
        None,
        &("idle", "Ready", 0.0_f64, 0.0_f64, false).to_variant(),
    );
    group.add_action(&status);
    let toggles = Rc::new(Cell::new(0));
    for name in ["toggle", "cancel", "copy-last", "show"] {
        let action = gio::SimpleAction::new(name, None);
        let count = toggles.clone();
        action.connect_activate(move |_, _| count.set(count.get() + 1));
        group.add_action(&action);
    }
    let export = bus.export_action_group("/dev/hype/Flow", &group).unwrap();
    let owner = gio::bus_own_name_on_connection(
        &bus,
        "dev.hype.Flow",
        gio::BusNameOwnerFlags::NONE,
        |_, _| {},
        |_, _| {},
    );
    until(|| {
        shared
            .flow_actions
            .borrow()
            .as_ref()
            .is_some_and(|actions| actions.has_action("status"))
    });
    view.pin(true);
    assert_eq!(view.window.keyboard_mode(), KeyboardMode::Exclusive);
    status.set_state(&("recording", "Listening", 0.7_f64, 3.0_f64, true).to_variant());
    until(|| view.capsule.revealer.reveals_child());
    settle();
    assert!(view.capsule.meter.is_visible());
    assert_eq!(view.flow.status.text(), "Listening");
    assert_eq!(view.window.keyboard_mode(), KeyboardMode::None);
    view.flow.status.set_text("");
    status.set_state(&("recording", "Listening", 0.3_f64, 3.5_f64, true).to_variant());
    until(|| shared.flow_levels.borrow()[63] == 0.3);
    assert_eq!(view.flow.status.text(), "");
    view.window.set_keyboard_mode(KeyboardMode::Exclusive);
    shared.update_flow(&("recording", "Listening", 0.4_f64, 3.6_f64, true).to_variant());
    assert_eq!(view.window.keyboard_mode(), KeyboardMode::None);
    view.collapse();
    settle();
    assert_eq!(view.morph.height(), 0);
    until(|| view.window.height() < 820);
    let small = view.window.height();
    let capsule = view.capsule.button.compute_bounds(&view.window).unwrap();
    assert!(capsule.y() + capsule.height() + 8.0 <= small as f32);
    view.hover();
    settle();
    let peek = view.morph.compute_bounds(&view.window).unwrap();
    assert!(peek.y() + peek.height() <= small as f32);
    view.collapse();
    settle();
    view.capsule.button.emit_clicked();
    until(|| toggles.get() == 1);
    status.set_state(&("done", "Copied to clipboard", 0.0_f64, 3.0_f64, true).to_variant());
    until(|| view.flow.status.text() == "Copied to clipboard");
    assert!(view.flow.toggle.is_sensitive());
    assert!(!view.flow.cancel.is_sensitive());
    assert_eq!(view.capsule.caption.text(), "Copied to clipboard");
    let quits = Rc::new(Cell::new(0));
    let quit = gio::SimpleAction::new("quit", None);
    let count = quits.clone();
    quit.connect_activate(move |_, _| count.set(count.get() + 1));
    group.add_action(&quit);
    view.flow.switch.set_active(false);
    until(|| quits.get() == 1);
    assert_eq!(view.flow.status.text(), "Off");
    assert!(!view.flow.toggle.is_visible());
    assert!(glib::user_config_dir().join("hype-niri/flow-off").exists());

    gio::bus_unown_name(owner);
    until(|| !view.capsule.revealer.reveals_child());
    settle();
    assert_eq!(view.morph.width(), 76);
    assert_eq!(view.window.keyboard_mode(), KeyboardMode::OnDemand);
    let owner = gio::bus_own_name_on_connection(
        &bus,
        "dev.hype.Flow",
        gio::BusNameOwnerFlags::NONE,
        |_, _| {},
        |_, _| {},
    );
    until(|| quits.get() == 2);
    assert!(shared.flow_actions.borrow().is_none());
    gio::bus_unown_name(owner);
    bus.unexport_action_group(export);
    // Pending callbacks must not retain a removed monitor view.
    let monitor = view.monitor.clone();
    let transient = View::new(&shared, &monitor);
    let weak = Rc::downgrade(&transient);
    transient.window.present();
    transient.set_state(State::Open);
    transient.levels.brightness.device.take();
    transient.levels.brightness.scale.set_value(25.0);
    transient.levels.brightness.scale.set_value(90.0);
    transient.window.destroy();
    drop(transient);
    assert!(weak.upgrade().is_none());
    settle();
    assert!(!shared.brightness_writes.borrow().busy());
    let cached: Vec<_> = shared
        .shelf_files()
        .iter()
        .map(|file| file.path().to_path_buf())
        .collect();
    assert_eq!(cached.len(), 4);
    for path in &cached[1..] {
        shared.remove_file(path);
    }
    settle();
    assert_eq!(shared.shelf_files().len(), 1);
    assert!(view.shelf.clear.property::<bool>("visible"));
    assert!(!view.shelf.all.property::<bool>("visible"));
    view.shelf.clear.emit_clicked();
    settle();
    assert!(shared.shelf_files().is_empty());
    assert!(!view.shelf.clear.property::<bool>("visible"));
    assert!(cached.iter().all(|path| !path.exists()));
    assert!(fixture.path().join("shot 2.txt").exists());
    let clipboard = view.window.clipboard();
    let png = glib::Bytes::from_static(
        b"\x89PNG\r\n\x1a\nstreamed as offered\0\0\0\0IEND\xae\x42\x60\x82",
    );
    clipboard
        .set_content(Some(&gdk::ContentProvider::for_bytes("image/png", &png)))
        .unwrap();
    view.paste_to_shelf();
    until(|| shared.shelf_files().len() == 1);
    assert_eq!(
        std::fs::read(shared.shelf_files()[0].path()).unwrap(),
        &*png
    );
    shared.clear_files();
    let texture = gdk::MemoryTexture::new(
        2,
        2,
        gdk::MemoryFormat::R8g8b8a8,
        &glib::Bytes::from_static(&[255; 16]),
        8,
    );
    clipboard
        .set_content(Some(&gdk::ContentProvider::for_bytes(
            "image/tiff",
            &texture.save_to_tiff_bytes(),
        )))
        .unwrap();
    view.paste_to_shelf();
    until(|| shared.shelf_files().len() == 1);
    let pasted = std::fs::read(shared.shelf_files()[0].path()).unwrap();
    assert!(crate::shelf::is_png(&pasted));
    shared.clear_files();
    let screenshot = CachedFile::screenshot(&fixture.path().join("cache"), &pasted).unwrap();
    shared.store_files(vec![screenshot]);
    view.show_shelf_message("probe");
    until(|| {
        shared.views.borrow().iter().all(|view| {
            view.shelf
                .items
                .first_child()
                .and_downcast::<gtk::Overlay>()
                .and_then(|tile| tile.child()?.first_child())
                .is_some_and(|preview| preview.is::<gtk::Picture>())
        })
    });
    assert_eq!(view.shelf.message.text(), "probe");
    let other_filesystem = tempfile::tempdir_in("/dev/shm").unwrap();
    let large = other_filesystem.path().join("large.iso");
    std::fs::File::create(&large)
        .unwrap()
        .set_len((64 << 20) + 1)
        .unwrap();
    let snapshot = CachedFile::copy(&fixture.path().join("cache"), large.clone()).unwrap();
    assert!(!snapshot.path().is_symlink());
    let stored = snapshot.path().to_path_buf();
    let copied = shared.shelf_files()[0].path().to_path_buf();
    shared.store_files(vec![snapshot]);
    let dragged = |widget: gtk::Widget| -> Vec<PathBuf> {
        let source = widget
            .observe_controllers()
            .iter::<glib::Object>()
            .flatten()
            .find_map(|controller| controller.downcast::<gtk::DragSource>().ok())
            .unwrap();
        source
            .emit_by_name::<Option<gdk::ContentProvider>>("prepare", &[&0.0_f64, &0.0_f64])
            .unwrap()
            .value(gdk::FileList::static_type())
            .unwrap()
            .get::<gdk::FileList>()
            .unwrap()
            .files()
            .iter()
            .filter_map(gio::File::path)
            .collect()
    };
    let tile = view.shelf.items.last_child().and_downcast::<gtk::Overlay>();
    assert_eq!(dragged(tile.unwrap().child().unwrap()), [stored.as_path()]);
    assert_eq!(dragged(view.shelf.all.clone().upcast()), [copied, stored]);
    shared.clear_files();
    view.open_shelf();
    clipboard
        .set_content(Some(&gdk::ContentProvider::for_bytes(
            "image/png",
            &glib::Bytes::from_static(b"GIF89a"),
        )))
        .unwrap();
    view.paste_to_shelf();
    until(|| view.shelf.message.text() == "Copy a screenshot first");
    assert!(shared.shelf_files().is_empty());
    let full = (0..MAX_ITEMS)
        .map(|index| {
            let path = fixture.path().join(format!("full {index}"));
            std::fs::write(&path, "shelf item").unwrap();
            CachedFile::copy(&fixture.path().join("cache"), path).unwrap()
        })
        .collect();
    shared.store_files(full);
    view.paste_to_shelf();
    assert_eq!(view.shelf.message.text(), "The shelf holds up to 64 files");
    assert!(view.shelf.message.property::<bool>("visible"));
    assert_eq!(shared.shelf_files().len(), MAX_ITEMS);
    shared.remove_file(shared.shelf_files()[0].path());
    assert!(!view.shelf.message.property::<bool>("visible"));
    let dropped = (0..3)
        .map(|index| {
            let path = fixture.path().join(format!("drop {index}"));
            std::fs::write(&path, "dropped").unwrap();
            path
        })
        .collect();
    view.store_paths(dropped, 3);
    until(|| view.shelf.message.text() == "The shelf holds up to 64 files");
    let files = shared.shelf_files();
    assert_eq!(files.len(), MAX_ITEMS);
    assert!(files[MAX_ITEMS - 1].path().ends_with("drop 0"));
    drop(files);
    shared.clear_files();
    view.collapse();
    let other = shared.views.borrow()[1].clone();
    until(|| other.window.height() < 820);
    assert!(!other.window.is_active());
    other.pin(true);
    assert_eq!(other.state.get(), State::Open);
    assert!(other.room_tick.borrow().is_some());
    settle();
    assert_eq!(other.state.get(), State::Open);
    assert_eq!(other.window.height(), 820);
    assert!(other.morph.height() > 200);
    other.collapse();
    let removed = Rc::downgrade(&other);
    let output = other.monitor.connector().unwrap();
    drop(other);
    for tick in overflow_ticks {
        tick.remove();
    }
    assert!(
        overflow.get() <= 0,
        "notch clipped by {} px",
        overflow.get()
    );
    sway(&format!("output {output} disable"));
    until(|| shared.views.borrow().len() == 1);
    assert!(removed.upgrade().is_none());
    assert!(Rc::ptr_eq(&shared.views.borrow()[0], &view));
    let fake = std::env::current_exe()
        .unwrap()
        .with_file_name("hype-control");
    let synced = glib::user_runtime_dir().join("wallpaper-sync");
    std::fs::write(
        &fake,
        format!("#!/bin/sh\necho \"$@\" > '{}'\n", synced.display()),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    sway(&format!("output {output} enable"));
    until(|| shared.views.borrow().len() == 2);
    let added = shared.views.borrow()[1].clone();
    assert_eq!(added.monitor.connector().as_deref(), Some(output.as_str()));
    until(|| added.window.is_mapped());
    drop(added);
    until(|| std::fs::read_to_string(&synced).is_ok_and(|args| args == "wallpaper sync\n"));
    std::fs::remove_file(&synced).unwrap();
    let kept = fixture.path().join("kept.txt");
    std::fs::write(&kept, "kept").unwrap();
    view.store_paths(vec![kept], 1);
    until(|| shared.shelf_files().len() == 1);
    let cached = shared.shelf_files()[0].path().to_path_buf();
    let now = crate::model::now();
    shared.timer.borrow_mut().toggle(now - 1_500_000_001);
    shared.stopwatch.borrow_mut().toggle(now);
    let state = Rc::new(RefCell::new(Some(shared.clone())));
    let signals = crate::quit_on_signals(&app, state.clone());
    assert_eq!(unsafe { libc::raise(libc::SIGUSR1) }, 0);
    until(|| shared.shelf_files().is_empty());
    for signal in signals {
        signal.remove();
    }
    state.take();
    let stopped = Rc::downgrade(&shared);
    drop(view);
    drop(shared);
    assert!(stopped.upgrade().is_none());
    settle();
    assert!(cached.is_file());
    let shown = notices.borrow().len();
    let shared = Controller::new(&app);
    until(|| shared.shelf_files().len() == 1);
    assert_eq!(shared.shelf_files()[0].path(), cached);
    assert!(shared.timer.borrow().on_break);
    assert!(shared.stopwatch.borrow().running);
    until(|| notices.borrow().len() == shown + 1);
    assert_eq!(notices.borrow()[shown].1, "Focus complete");
    until(|| {
        shared
            .views
            .borrow()
            .iter()
            .all(|view| view.shelf.items.observe_children().n_items() == 1)
    });
    shared.clear_files();
    assert!(!cached.exists());
    sway(&format!("output {output} disable"));
    until(|| shared.views.borrow().len() == 1);
    sway(&format!("output {output} enable"));
    until(|| shared.views.borrow().len() == 2);
    drop(shared);
    std::thread::sleep(Duration::from_secs(1));
    settle();
    assert!(!synced.exists());
    std::fs::remove_file(fake).unwrap();
    gio::bus_unown_name(notifications);
    bus.unregister_object(server).unwrap();
    assert!(failures.borrow().is_empty(), "{:?}", failures.borrow());
}
