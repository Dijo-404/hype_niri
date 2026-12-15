use crate::{
    model::{FocusTimer, Stopwatch, Weather, WriteQueue},
    services::{Audio, Backlight, Media},
    shelf::{CachedFile, MAX_ITEMS, Shelf},
    ui::{State, View},
};
use gtk::{gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap},
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, SystemTime},
};

#[derive(Clone, Debug)]
pub(crate) struct FlowState {
    pub state: String,
    pub message: String,
    pub level: f64,
    pub visible: bool,
}
impl Default for FlowState {
    fn default() -> Self {
        Self {
            state: "idle".into(),
            message: "Open Hype Flow to start dictation".into(),
            level: 0.0,
            visible: false,
        }
    }
}
impl FlowState {
    pub(crate) fn recording(&self) -> bool {
        matches!(self.state.as_str(), "recording" | "starting")
    }
    fn same_but_level(&self, next: &Self) -> bool {
        self.state == next.state && self.message == next.message && self.visible == next.visible
    }
    fn parse(value: &glib::Variant) -> Option<Self> {
        let (state, message, level, _elapsed, visible) =
            value.get::<(String, String, f64, f64, bool)>()?;
        Some(Self {
            state,
            message,
            level: if level.is_finite() {
                level.clamp(0.0, 1.0)
            } else {
                0.0
            },
            visible,
        })
    }
}

type LevelRequest = (f64, Option<Backlight>);

pub(crate) struct Controller {
    pub audio: Audio,
    pub volume_writes: RefCell<WriteQueue<LevelRequest>>,
    pub brightness_writes: RefCell<WriteQueue<LevelRequest>>,
    pub app: gtk::Application,
    pub views: RefCell<Vec<Rc<View>>>,
    pub timer: RefCell<FocusTimer>,
    pub stopwatch: RefCell<Stopwatch>,
    pub weather: RefCell<Option<Weather>>,
    pub weather_loaded: Cell<bool>,
    pub flow: RefCell<FlowState>,
    pub flow_levels: RefCell<[f64; 64]>,
    pub flow_actions: RefCell<Option<gio::DBusActionGroup>>,
    pub flow_enabled: Cell<bool>,
    pub media: RefCell<BTreeMap<String, gio::DBusProxy>>,
    pub selected: RefCell<Option<gio::DBusProxy>>,
    last_media: RefCell<Media>,
    clock: RefCell<Option<glib::SourceId>>,
    shelf: RefCell<Shelf>,
    shelf_source: RefCell<Option<glib::SourceId>>,
    weather_source: RefCell<Option<glib::SourceId>>,
    weather_retry: RefCell<Option<glib::SourceId>>,
    flow_watch: RefCell<Option<gio::WatcherId>>,
    bus_signal: RefCell<Option<gio::SignalSubscription>>,
    bluetooth_signal: RefCell<Option<gio::SignalSubscription>>,
    sleep_signal: RefCell<Option<gio::SignalSubscription>>,
    weather_busy: Cell<bool>,
    hold: RefCell<Option<gio::ApplicationHoldGuard>>,
}
impl Controller {
    pub(crate) fn new(app: &gtk::Application) -> Rc<Self> {
        let (timer, stopwatch) = restore_clocks().unwrap_or_default();
        let this = Rc::new(Self {
            app: app.clone(),
            audio: Audio::default(),
            volume_writes: RefCell::new(WriteQueue::default()),
            brightness_writes: RefCell::new(WriteQueue::default()),
            views: RefCell::new(Vec::new()),
            timer: RefCell::new(timer),
            stopwatch: RefCell::new(stopwatch),
            weather: RefCell::new(None),
            weather_loaded: Cell::new(false),
            flow: RefCell::new(FlowState::default()),
            flow_levels: RefCell::new([0.0; 64]),
            flow_actions: RefCell::new(None),
            flow_enabled: Cell::new(!flow_off().exists()),
            media: RefCell::new(BTreeMap::new()),
            selected: RefCell::new(None),
            last_media: RefCell::new(Media::default()),
            clock: RefCell::new(None),
            shelf: RefCell::new(Shelf::default()),
            shelf_source: RefCell::new(None),
            weather_source: RefCell::new(None),
            weather_retry: RefCell::new(None),
            flow_watch: RefCell::new(None),
            bus_signal: RefCell::new(None),
            bluetooth_signal: RefCell::new(None),
            sleep_signal: RefCell::new(None),
            weather_busy: Cell::new(false),
            hold: RefCell::new(Some(app.hold())),
        });
        let capability = gio::SimpleAction::new_stateful("dictation", None, &true.to_variant());
        app.add_action(&capability);
        this.sync_monitors();
        let monitors = gtk::gdk::Display::default().unwrap().monitors();
        let weak = Rc::downgrade(&this);
        monitors.connect_items_changed(move |_, _, _, added| {
            if let Some(this) = weak.upgrade() {
                this.sync_monitors();
                if added > 0 {
                    let weak = weak.clone();
                    glib::timeout_add_local_once(OUTPUT_SETTLE, move || {
                        if weak.upgrade().is_some() {
                            sync_wallpaper();
                        }
                    });
                }
            }
        });
        this.start_services();
        this.sync_clocks();
        this
    }
    fn sync_monitors(self: &Rc<Self>) {
        let monitors = gtk::gdk::Display::default().unwrap().monitors();
        let current: Vec<_> = (0..monitors.n_items())
            .filter_map(|i| monitors.item(i)?.downcast::<gtk::gdk::Monitor>().ok())
            .collect();
        // Stay alive with no monitors connected; views return on monitor-added.
        let removed: Vec<_> = self
            .views
            .borrow_mut()
            .extract_if(.., |view| !current.contains(&view.monitor))
            .collect();
        for view in removed {
            view.window.destroy();
        }
        for monitor in current {
            if self
                .views
                .borrow()
                .iter()
                .any(|view| view.monitor == monitor)
            {
                continue;
            }
            let view = View::new(self, &monitor);
            self.views.borrow_mut().push(view.clone());
            view.window.present();
            view.refresh_clocks();
            view.refresh_weather();
            view.refresh_media(&self.select_media());
            view.refresh_flow();
            view.refresh_shelf(&self.shelf_files());
        }
    }
    pub(crate) fn shelf_files(&self) -> Vec<Rc<CachedFile>> {
        self.shelf.borrow().files()
    }
    pub(crate) fn shelf_room(&self) -> usize {
        MAX_ITEMS.saturating_sub(self.shelf_files().len())
    }
    pub(crate) fn store_files(self: &Rc<Self>, files: Vec<CachedFile>) -> bool {
        if files.is_empty() {
            return true;
        }
        let stored = self.shelf.borrow_mut().add(files, SystemTime::now());
        self.sync_shelf();
        stored
    }
    pub(crate) fn remove_file(self: &Rc<Self>, path: &Path) {
        if self.shelf.borrow_mut().remove(path) {
            self.sync_shelf();
        }
    }
    pub(crate) fn clear_files(self: &Rc<Self>) {
        self.shelf.take();
        self.sync_shelf();
    }
    pub(crate) fn keep_state(&self) {
        self.shelf.take().keep();
        let clocks = crate::model::clocks_text(&self.timer.borrow(), &self.stopwatch.borrow());
        if let Err(error) = clocks_file()
            .and_then(|path| hype_desktop::runtime::atomic_write(&path, clocks.as_bytes()))
        {
            eprintln!("Could not keep the notch timers: {error}");
        }
    }
    fn sync_shelf(self: &Rc<Self>) {
        if let Some(source) = self.shelf_source.take() {
            source.remove();
        }
        self.shelf.borrow_mut().expire(SystemTime::now());
        let files = self.shelf_files();
        for view in self.views.borrow().iter() {
            view.refresh_shelf(&files);
        }
        if let Some(expires) = self.shelf.borrow().next_expiry() {
            let weak = Rc::downgrade(self);
            let delay = expires
                .duration_since(SystemTime::now())
                .unwrap_or_default()
                .max(Duration::from_millis(1));
            *self.shelf_source.borrow_mut() =
                Some(glib::timeout_add_local_once(delay, move || {
                    if let Some(this) = weak.upgrade() {
                        this.shelf_source.take();
                        this.sync_shelf();
                    }
                }));
        }
    }
    pub(crate) fn notify(&self, completed: Option<&str>) {
        let Some(phase) = completed else {
            return;
        };
        let notification = gio::Notification::new(&format!("{phase} complete"));
        notification.set_body(Some(if phase == "Focus" {
            "Take a five-minute break."
        } else {
            "Ready for another focus session."
        }));
        self.app
            .send_notification(Some("focus-timer"), &notification);
    }
    pub(crate) fn sync_clocks(self: &Rc<Self>) {
        self.update_clocks(true);
    }
    fn update_clocks(self: &Rc<Self>, hidden_too: bool) {
        if let Some(source) = self.clock.take() {
            source.remove();
        }
        let now = crate::model::now();
        let completed = self.timer.borrow_mut().update(now);
        self.notify(completed);
        let views = self.views.borrow();
        for view in views.iter() {
            if hidden_too || view.state.get() != State::Hidden {
                view.refresh_clocks();
            }
        }
        let visible = views.iter().any(|view| view.state.get() != State::Hidden);
        drop(views);
        let stopwatch = self.stopwatch.borrow().running;
        let Some(delay) = clock_delay(visible, stopwatch, &self.timer.borrow(), now) else {
            return;
        };
        let weak = Rc::downgrade(self);
        *self.clock.borrow_mut() = Some(glib::timeout_add_local_once(delay, move || {
            if let Some(this) = weak.upgrade() {
                this.clock.take();
                this.update_clocks(false);
            }
        }));
    }
    fn start_services(self: &Rc<Self>) {
        self.fetch_weather();
        self.watch_system_bus();
        prune_shelf(self);
        let weak = Rc::downgrade(self);
        *self.weather_source.borrow_mut() =
            Some(glib::timeout_add_seconds_local(1800, move || {
                if let Some(this) = weak.upgrade() {
                    this.fetch_weather();
                    glib::ControlFlow::Continue
                } else {
                    glib::ControlFlow::Break
                }
            }));
        let appeared = Rc::downgrade(self);
        let vanished = Rc::downgrade(self);
        *self.flow_watch.borrow_mut() = Some(gio::bus_watch_name(
            gio::BusType::Session,
            "dev.hype.Flow",
            gio::BusNameWatcherFlags::NONE,
            move |bus, name, _| {
                let Some(this) = appeared.upgrade() else {
                    return;
                };
                let actions = gio::DBusActionGroup::get(&bus, Some(name), "/dev/hype/Flow");
                if !this.flow_enabled.get() {
                    actions.activate_action("quit", None);
                    return;
                }
                let weak = Rc::downgrade(&this);
                actions.connect_action_state_changed(None, move |_, name, value| {
                    if name == "status"
                        && let Some(this) = weak.upgrade()
                    {
                        this.update_flow(value);
                    }
                });
                let weak = Rc::downgrade(&this);
                actions.connect_action_added(None, move |actions, name| {
                    if name == "status"
                        && let (Some(this), Some(value)) =
                            (weak.upgrade(), actions.action_state("status"))
                    {
                        this.update_flow(&value);
                    }
                });
                *this.flow_actions.borrow_mut() = Some(actions.clone());
                if let Some(value) = actions.action_state("status") {
                    this.update_flow(&value);
                }
                for view in this.views.borrow().iter() {
                    view.refresh_flow();
                }
            },
            move |_, _| {
                if let Some(this) = vanished.upgrade() {
                    this.flow_actions.take();
                    *this.flow.borrow_mut() = FlowState::default();
                    for view in this.views.borrow().iter() {
                        view.refresh_flow();
                    }
                }
            },
        ));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
                return;
            };
            let Some(this) = weak.upgrade() else {
                return;
            };
            let changed = Rc::downgrade(&this);
            let signal = bus.subscribe_to_signal(
                Some("org.freedesktop.DBus"),
                Some("org.freedesktop.DBus"),
                Some("NameOwnerChanged"),
                Some("/org/freedesktop/DBus"),
                Some("org.mpris.MediaPlayer2"),
                gio::DBusSignalFlags::MATCH_ARG0_NAMESPACE,
                move |signal| {
                    let Some((name, _, owner)) =
                        signal.parameters.get::<(String, String, String)>()
                    else {
                        return;
                    };
                    if !name.starts_with("org.mpris.MediaPlayer2.") {
                        return;
                    }
                    if let Some(this) = changed.upgrade() {
                        this.media.borrow_mut().remove(&name);
                        this.refresh_media();
                        if !owner.is_empty() {
                            this.add_player(&name);
                        }
                    }
                },
            );
            *this.bus_signal.borrow_mut() = Some(signal);
            drop(this);
            if let Ok(reply) = bus
                .call_future(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    "org.freedesktop.DBus",
                    "ListNames",
                    None,
                    None,
                    gio::DBusCallFlags::NONE,
                    3000,
                )
                .await
                && let (Some(this), Some((names,))) =
                    (weak.upgrade(), reply.get::<(Vec<String>,)>())
            {
                for name in names {
                    if name.starts_with("org.mpris.MediaPlayer2.") {
                        this.add_player(&name);
                    }
                }
            }
        });
    }
    fn watch_system_bus(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok(bus) = gio::bus_get_future(gio::BusType::System).await else {
                return;
            };
            let Some(this) = weak.upgrade() else {
                return;
            };
            let app = this.app.downgrade();
            let signal = bus.subscribe_to_signal(
                Some("org.bluez"),
                Some("org.freedesktop.DBus.Properties"),
                Some("PropertiesChanged"),
                None,
                Some("org.bluez.Device1"),
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    let Some(connected) = signal
                        .parameters
                        .get::<(String, HashMap<String, glib::Variant>, Vec<String>)>()
                        .and_then(|(_, changed, _)| changed.get("Connected")?.get::<bool>())
                    else {
                        return;
                    };
                    glib::spawn_future_local(notify_bluetooth(
                        app.clone(),
                        signal.connection.clone(),
                        signal.object_path.to_owned(),
                        connected,
                    ));
                },
            );
            *this.bluetooth_signal.borrow_mut() = Some(signal);
            let weak = Rc::downgrade(&this);
            let signal = bus.subscribe_to_signal(
                Some("org.freedesktop.login1"),
                Some("org.freedesktop.login1.Manager"),
                Some("PrepareForSleep"),
                Some("/org/freedesktop/login1"),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    if signal.parameters.get::<(bool,)>() == Some((false,))
                        && let Some(this) = weak.upgrade()
                    {
                        this.sync_clocks();
                        this.sync_shelf();
                        this.fetch_weather();
                    }
                },
            );
            *this.sleep_signal.borrow_mut() = Some(signal);
        });
    }
    fn fetch_weather(self: &Rc<Self>) {
        if self.weather_busy.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let weather = crate::services::weather().await;
            if let Some(this) = weak.upgrade() {
                this.weather_busy.set(false);
                this.weather_loaded.set(true);
                match weather {
                    Ok(weather) => {
                        if let Some(source) = this.weather_retry.take() {
                            source.remove();
                        }
                        *this.weather.borrow_mut() = Some(weather);
                    }
                    Err(error) => {
                        eprintln!("Weather: {error}");
                        this.retry_weather();
                    }
                }
                for view in this.views.borrow().iter() {
                    view.refresh_weather();
                }
            }
        });
    }
    fn retry_weather(self: &Rc<Self>) {
        if self.weather_retry.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        *self.weather_retry.borrow_mut() = Some(glib::timeout_add_seconds_local_once(
            WEATHER_RETRY,
            move || {
                if let Some(this) = weak.upgrade() {
                    this.weather_retry.take();
                    this.fetch_weather();
                }
            },
        ));
    }
    fn add_player(self: &Rc<Self>, name: &str) {
        let name = name.to_owned();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok(proxy) = gio::DBusProxy::for_bus_future(
                gio::BusType::Session,
                gio::DBusProxyFlags::DO_NOT_AUTO_START,
                None,
                &name,
                "/org/mpris/MediaPlayer2",
                "org.mpris.MediaPlayer2.Player",
            )
            .await
            else {
                return;
            };
            if proxy.name_owner().is_none() {
                return;
            }
            let Some(this) = weak.upgrade() else {
                return;
            };
            let changed = Rc::downgrade(&this);
            proxy.connect_local("g-properties-changed", false, move |_| {
                if let Some(this) = changed.upgrade() {
                    this.refresh_media();
                }
                None
            });
            this.media.borrow_mut().insert(name, proxy);
            this.refresh_media();
        });
    }
    fn select_media(&self) -> Media {
        let players = self.media.borrow();
        let selected = players
            .values()
            .filter_map(|proxy| {
                hype_desktop::media::mpris::priority(|key| proxy.cached_property(key), "PlayPause")
                    .map(|rank| (rank, proxy))
            })
            .min_by_key(|(rank, _)| *rank)
            .map(|(_, proxy)| proxy);
        *self.selected.borrow_mut() = selected.cloned();
        if let Some(proxy) = selected {
            return Media::from_proxy(proxy);
        }
        let media: Vec<_> = players.values().map(Media::from_proxy).collect();
        let index = media
            .iter()
            .position(|media| media.playing)
            .or_else(|| media.iter().position(Media::active))
            .unwrap_or(0);
        media
            .into_iter()
            .nth(index)
            .map(|media| Media {
                can_play: false,
                can_pause: false,
                can_previous: false,
                can_next: false,
                ..media
            })
            .unwrap_or_default()
    }
    fn refresh_media(&self) {
        // Still read the state: it updates the player that media_action controls.
        let state = self.select_media();
        if *self.last_media.borrow() == state {
            return;
        }
        *self.last_media.borrow_mut() = state.clone();
        for view in self.views.borrow().iter() {
            view.refresh_media(&state);
        }
    }
    pub(crate) fn media_action(self: &Rc<Self>, method: &str) {
        let Some(proxy) = self.selected.borrow().clone() else {
            return;
        };
        let weak = Rc::downgrade(self);
        let method = method.to_owned();
        glib::spawn_future_local(async move {
            if let Err(error) = proxy
                .call_future(&method, None, gio::DBusCallFlags::NONE, 3000)
                .await
                && let Some(this) = weak.upgrade()
            {
                this.show_error(&error.to_string());
            }
        });
    }
    pub(crate) fn update_flow(&self, value: &glib::Variant) {
        let Some(state) = FlowState::parse(value) else {
            return;
        };
        let mut levels = self.flow_levels.borrow_mut();
        levels.rotate_left(1);
        levels[63] = state.level;
        drop(levels);
        let level_only = self.flow.borrow().same_but_level(&state);
        let visible = state.visible;
        *self.flow.borrow_mut() = state;
        for view in self.views.borrow().iter() {
            if level_only {
                view.refresh_flow_level(visible);
            } else {
                view.refresh_flow();
            }
        }
    }
    pub(crate) fn flow_action(self: &Rc<Self>, action: &str) {
        if let Some(actions) = self.flow_actions.borrow().as_ref()
            && actions.has_action(action)
        {
            actions.activate_action(action, None);
            return;
        }
        if action == "show" || action == "toggle" {
            // Desktop activation lets Hype Flow own its setup and process lifecycle.
            if let Some(app) = crate::ui::flow_desktop() {
                let context = gio::AppLaunchContext::new();
                let launches = hype_desktop::scope::track(&context);
                if let Err(error) = app.launch(&[], Some(&context)) {
                    self.show_error(&error.to_string());
                }
                glib::spawn_future_local(launches.adopt());
            } else {
                self.show_error(
                    "Hype Flow is unavailable. Install its desktop application to start dictation.",
                );
            }
        }
    }
    pub(crate) fn set_flow_enabled(self: &Rc<Self>, enabled: bool) {
        if self.flow_enabled.replace(enabled) == enabled {
            return;
        }
        let path = flow_off();
        let saved = if enabled {
            match fs::remove_file(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            }
        } else {
            path.parent()
                .map_or(Ok(()), fs::create_dir_all)
                .and_then(|_| fs::write(&path, ""))
        };
        if let Err(error) = saved {
            self.show_error(&format!("Could not save the Hype Flow setting: {error}"));
        }
        if enabled {
            let binary = glib::home_dir().join(".local/bin/hype-flow");
            match gio::Subprocess::newv(
                &[binary.as_os_str(), "--background".as_ref()],
                gio::SubprocessFlags::NONE,
            ) {
                Ok(child) => {
                    if let Some(pid) = child.identifier().and_then(|pid| pid.parse().ok()) {
                        glib::spawn_future_local(hype_desktop::scope::adopt_command(pid, binary));
                    }
                }
                Err(error) => self.show_error(&error.to_string()),
            }
        } else if let Some(actions) = self.flow_actions.take() {
            actions.activate_action("quit", None);
            *self.flow.borrow_mut() = FlowState::default();
        }
        for view in self.views.borrow().iter() {
            view.refresh_flow();
        }
    }
    fn show_error(&self, text: &str) {
        for view in self.views.borrow().iter() {
            view.show_message(text);
        }
    }
    pub(crate) fn request_level(
        self: &Rc<Self>,
        brightness: bool,
        value: f64,
        device: Option<Backlight>,
    ) {
        let queue = if brightness {
            &self.brightness_writes
        } else {
            &self.volume_writes
        };
        let request = queue.borrow_mut().request((value, device));
        if let Some(request) = request {
            self.start_level_write(brightness, request);
        }
    }
    fn start_level_write(self: &Rc<Self>, brightness: bool, (value, device): LevelRequest) {
        let weak = Rc::downgrade(self);
        let audio = self.audio.clone();
        glib::spawn_future_local(async move {
            let result = if brightness {
                match device {
                    Some(device) => crate::services::set_brightness(&device, value).await,
                    None => Err("No backlight device".into()),
                }
            } else {
                audio.volume(Some(value)).await.map(|_| ())
            };
            let Some(this) = weak.upgrade() else {
                return;
            };
            if let Err(error) = &result {
                this.show_error(error);
            }
            let queue = if brightness {
                &this.brightness_writes
            } else {
                &this.volume_writes
            };
            let next = queue.borrow_mut().finish();
            if let Some(request) = next {
                this.start_level_write(brightness, request);
            } else if result.is_ok() {
                for view in this.views.borrow().iter() {
                    view.sync_level(brightness, value);
                }
            }
        });
    }
    pub(crate) fn toggle(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let output = gio::spawn_blocking(|| {
                hype_desktop::ipc::request("FocusedOutput".into()).ok()?["FocusedOutput"]["name"]
                    .as_str()
                    .map(str::to_owned)
            })
            .await
            .ok()
            .flatten();
            let Some(this) = weak.upgrade() else {
                return;
            };
            let views = this.views.borrow();
            let selected = output
                .and_then(|name| {
                    views
                        .iter()
                        .find(|view| view.monitor.connector().as_deref() == Some(&name))
                })
                .or_else(|| views.first());
            if let Some(view) = selected {
                view.pin(true);
            }
        });
    }
}

async fn notify_bluetooth(
    app: glib::WeakRef<gtk::Application>,
    bus: gio::DBusConnection,
    path: String,
    connected: bool,
) {
    let Some((properties,)) = bus
        .call_future(
            Some("org.bluez"),
            &path,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            Some(&("org.bluez.Device1",).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            3000,
        )
        .await
        .ok()
        .and_then(|reply| reply.get::<(HashMap<String, glib::Variant>,)>())
    else {
        return;
    };
    let text = |key: &str| properties.get(key)?.get::<String>();
    let Some(app) = app.upgrade() else {
        return;
    };
    let notification = gio::Notification::new(
        &text("Alias")
            .or_else(|| text("Name"))
            .unwrap_or_else(|| "Bluetooth device".into()),
    );
    notification.set_body(Some(if connected {
        "Connected"
    } else {
        "Disconnected"
    }));
    notification.set_icon(&gio::ThemedIcon::new(
        &text("Icon").unwrap_or_else(|| "bluetooth".into()),
    ));
    app.send_notification(Some(&format!("bluetooth:{path}")), &notification);
}

fn prune_shelf(controller: &Rc<Controller>) {
    let weak = Rc::downgrade(controller);
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(|| {
            crate::shelf::prune(&crate::shelf::cache_dir(), SystemTime::now())
        })
        .await;
        match result {
            Ok(Ok(mut files)) if !files.is_empty() => {
                if let Some(this) = weak.upgrade() {
                    files.sort_by_key(|(_, expires)| *expires);
                    for (file, expires) in files {
                        this.shelf.borrow_mut().restore(file, expires);
                    }
                    this.sync_shelf();
                }
            }
            Ok(Err(error)) => eprintln!("Could not clean up the notch shelf: {error}"),
            _ => (),
        }
    });
}
fn sync_wallpaper() {
    let spawned = std::env::current_exe()
        .map_err(|error| error.to_string())
        .and_then(|exe| {
            gio::Subprocess::newv(
                &[
                    exe.with_file_name("hype-control").as_os_str(),
                    "wallpaper".as_ref(),
                    "sync".as_ref(),
                ],
                gio::SubprocessFlags::NONE,
            )
            .map_err(|error| error.to_string())
        });
    if let Err(error) = spawned {
        eprintln!("Could not sync the wallpaper: {error}");
    }
}
pub(crate) const WEATHER_RETRY: u32 = 120;
const OUTPUT_SETTLE: Duration = Duration::from_secs(1);

fn clock_delay(visible: bool, stopwatch: bool, timer: &FocusTimer, now: i64) -> Option<Duration> {
    if visible && stopwatch {
        return Some(Duration::from_millis(100));
    }
    let wait = timer.wait(now, visible)?;
    Some(Duration::from_millis((wait as u64).div_ceil(1000)))
}
impl Drop for Controller {
    fn drop(&mut self) {
        if let Some(source) = self.clock.take() {
            source.remove();
        }
        if let Some(source) = self.shelf_source.take() {
            source.remove();
        }
        if let Some(source) = self.weather_source.take() {
            source.remove();
        }
        if let Some(source) = self.weather_retry.take() {
            source.remove();
        }
        if let Some(watch) = self.flow_watch.take() {
            gio::bus_unwatch_name(watch);
        }
        self.bus_signal.take();
        self.bluetooth_signal.take();
        self.sleep_signal.take();
        for view in self.views.get_mut().drain(..) {
            view.window.destroy();
        }
        self.hold.take();
    }
}

fn clocks_file() -> hype_desktop::Result<PathBuf> {
    Ok(hype_desktop::runtime::dir()?.join("hype-notch-clocks"))
}

fn restore_clocks() -> Option<(FocusTimer, Stopwatch)> {
    let path = clocks_file().ok()?;
    let text = fs::read_to_string(&path).ok()?;
    let _ = fs::remove_file(&path);
    crate::model::parse_clocks(&text)
}

fn flow_off() -> PathBuf {
    glib::user_config_dir().join("hype-niri/flow-off")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_new_level_skips_the_full_flow_refresh() {
        let idle = FlowState::default();
        let louder = FlowState {
            level: 0.8,
            ..idle.clone()
        };
        assert!(idle.same_but_level(&louder));
        for changed in [
            FlowState {
                state: "recording".into(),
                ..louder.clone()
            },
            FlowState {
                message: "Listening".into(),
                ..louder.clone()
            },
            FlowState {
                visible: true,
                ..louder.clone()
            },
        ] {
            assert!(!idle.same_but_level(&changed));
        }
    }

    #[test]
    fn clocks_tick_on_shown_seconds_and_wait_for_the_deadline_while_hidden() {
        let mut timer = FocusTimer::default();
        assert_eq!(
            clock_delay(true, true, &timer, 0),
            Some(Duration::from_millis(100))
        );
        assert_eq!(clock_delay(false, true, &timer, 0), None);
        assert_eq!(clock_delay(true, false, &timer, 0), None);
        timer.toggle(0);
        assert_eq!(
            clock_delay(true, false, &timer, 250_000),
            Some(Duration::from_millis(750))
        );
        assert_eq!(
            clock_delay(true, false, &timer, 1_000_000),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            clock_delay(true, false, &timer, 1_000_001),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            clock_delay(false, true, &timer, 250_000),
            Some(Duration::from_micros(1_499_750_000))
        );
        assert_eq!(
            clock_delay(true, false, &timer, 1_600_000_000),
            Some(Duration::ZERO)
        );
    }
}
