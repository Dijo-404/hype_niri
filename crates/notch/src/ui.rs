use crate::{
    controller::Controller,
    model::{FocusTimer, Stopwatch, stopwatch_text},
    morph::{Morph, PILL, RADIUS, WIDTH},
    services::{Backlight, Media},
    shelf::{CachedFile, MAX_ITEMS, cache_dir, is_png, thumbnail},
    surface::rounded_region,
};
use gtk::{cairo, gdk, gio, glib, prelude::*};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::{Rc, Weak},
    time::Duration,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum State {
    Hidden,
    Peek,
    Shelf,
    Open,
}

const FULL_HEIGHT: i32 = 820;
const PILL_PAD: i32 = 12;
const SETTLE_DELAY: Duration = Duration::from_secs(2);
const ROOM_TIMEOUT_US: i64 = 100_000;
const GEOMETRY_TIMEOUT_US: i64 = 200_000;
const PASTE_LIMIT: usize = 64 << 20;
const PASTE_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn window_height(state: State, settled: bool, top: i32, header: i32) -> i32 {
    if state == State::Hidden && settled {
        (top + header.max(PILL.1 as i32 + PILL_PAD)).min(FULL_HEIGHT)
    } else {
        FULL_HEIGHT
    }
}

struct Level {
    pub row: gtk::Box,
    icon: gtk::Image,
    pub scale: gtk::Scale,
    value: gtk::Label,
    syncing: Cell<bool>,
    device: RefCell<Option<Backlight>>,
}
impl Level {
    fn new(icon: &str, name: &str, min: f64) -> Self {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let icon = gtk::Image::from_icon_name(icon);
        row.append(&icon);
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, min, 100.0, 1.0);
        scale.set_draw_value(false);
        scale.set_hexpand(true);
        scale.set_focus_on_click(false);
        scale.update_property(&[gtk::accessible::Property::Label(name)]);
        row.append(&scale);
        let value = label("", "level-value");
        value.set_xalign(1.0);
        value.set_width_chars(4);
        row.append(&value);
        Self {
            row,
            icon,
            scale,
            value,
            syncing: Cell::new(false),
            device: RefCell::new(None),
        }
    }
    fn sync(&self, value: f64) {
        self.syncing.set(true);
        self.scale.set_value(value);
        self.value
            .set_text(&format!("{}%", self.scale.value() as i32));
        self.syncing.set(false);
        self.row.set_visible(true);
    }
}

pub(crate) struct View {
    shared: Weak<Controller>,
    pub monitor: gdk::Monitor,
    pub window: gtk::ApplicationWindow,
    pub morph: Morph,
    pub surface: gtk::Box,
    capsule: Capsule,
    header: Header,
    pub body: gtk::Box,
    search: Search,
    shelf: ShelfPanel,
    flow: FlowCard,
    weather: WeatherCard,
    levels: Levels,
    media: MediaCard,
    timers: Timers,
    message: gtk::Label,
    shelf_dirty: Cell<bool>,
    dragging_files: Cell<bool>,
    search_apps: RefCell<Vec<Option<gio::AppInfo>>>,
    pub state: Cell<State>,
    pub pinned: Cell<bool>,
    close_source: RefCell<Option<glib::SourceId>>,
    open_source: RefCell<Option<glib::SourceId>>,
    geometry_tick: RefCell<Option<gtk::TickCallbackId>>,
    room_tick: RefCell<Option<gtk::TickCallbackId>>,
    settle_source: RefCell<Option<glib::SourceId>>,
    applied_input: RefCell<Option<cairo::Region>>,
    wave_tick: RefCell<Option<gtk::TickCallbackId>>,
    animations_handler: RefCell<Option<(gtk::Settings, glib::SignalHandlerId)>>,
}
fn label(text: &str, class: &str) -> gtk::Label {
    let widget = gtk::Label::new(Some(text));
    widget.set_xalign(0.0);
    widget.set_ellipsize(gtk::pango::EllipsizeMode::End);
    if !class.is_empty() {
        widget.add_css_class(class);
    }
    widget
}
fn shelf_preview(texture: &gdk::Texture) -> gtk::Picture {
    let picture = gtk::Picture::for_paintable(texture);
    picture.set_content_fit(gtk::ContentFit::ScaleDown);
    picture.set_size_request(52, 38);
    picture
}
fn button(icon: &str, name: &str) -> gtk::Button {
    let widget = gtk::Button::from_icon_name(icon);
    widget.set_focus_on_click(false);
    widget.set_valign(gtk::Align::Center);
    set_button(&widget, icon, name);
    widget
}
fn set_button(widget: &gtk::Button, icon: &str, name: &str) {
    if widget.icon_name().as_deref() != Some(icon) {
        widget.set_icon_name(icon);
    }
    widget.set_tooltip_text(Some(name));
    widget.update_property(&[gtk::accessible::Property::Label(name)]);
}
fn card(name: &str) -> gtk::Box {
    let widget = gtk::Box::new(gtk::Orientation::Vertical, 6);
    widget.set_widget_name(name);
    widget.add_css_class("card");
    widget
}
fn wave() -> gtk::DrawingArea {
    let wave = gtk::DrawingArea::new();
    wave.set_content_width(18);
    wave.set_content_height(16);
    wave.set_valign(gtk::Align::Center);
    wave.add_css_class("wave");
    wave.set_draw_func(|wave, cr, _, height| {
        let color = wave.color();
        cr.set_source_rgba(
            color.red().into(),
            color.green().into(),
            color.blue().into(),
            color.alpha().into(),
        );
        let now = if wave.settings().is_gtk_enable_animations() {
            wave.frame_clock()
                .map(|clock| clock.frame_time() as f64 / 1e6)
                .unwrap_or(0.0)
        } else {
            0.0
        };
        cr.set_line_width(3.0);
        cr.set_line_cap(cairo::LineCap::Round);
        for i in 0..4 {
            let phase = (now * (1.1 + 0.25 * f64::from(i)) + 0.31 * f64::from(i)).fract();
            let level = if phase < 0.5 {
                phase * 2.0
            } else {
                2.0 - phase * 2.0
            };
            let level = level * level * (3.0 - 2.0 * level);
            let bar = f64::from(height - 4) * (0.3 + 0.7 * level);
            cr.move_to(2.5 + f64::from(i) * 5.0, (f64::from(height) - bar) / 2.0);
            cr.line_to(2.5 + f64::from(i) * 5.0, (f64::from(height) + bar) / 2.0);
        }
        let _ = cr.stroke();
    });
    wave
}
fn timer_page(
    initial: &str,
    state: &str,
    start: &str,
    left: &impl IsA<gtk::Widget>,
    reset: &gtk::Button,
) -> (
    gtk::Box,
    gtk::DrawingArea,
    gtk::Label,
    gtk::Label,
    gtk::Button,
) {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let dial = gtk::Overlay::new();
    dial.set_halign(gtk::Align::Center);
    let ring = gtk::DrawingArea::new();
    ring.set_content_width(96);
    ring.set_content_height(96);
    ring.add_css_class("ring");
    dial.set_child(Some(&ring));
    let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
    text.set_halign(gtk::Align::Center);
    text.set_valign(gtk::Align::Center);
    let value = label(initial, "ring-time");
    value.set_xalign(0.5);
    let state = label(state, "muted");
    state.set_xalign(0.5);
    text.append(&value);
    text.append(&state);
    dial.add_overlay(&text);
    page.append(&dial);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 14);
    row.set_halign(gtk::Align::Center);
    let start = button("media-playback-start-symbolic", start);
    start.add_css_class("primary");
    start.add_css_class("large");
    row.append(left);
    row.append(&start);
    row.append(reset);
    page.append(&row);
    (page, ring, value, state, start)
}
fn layer_window(app: &gtk::Application, monitor: &gdk::Monitor) -> gtk::ApplicationWindow {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Niri Notch")
        .decorated(false)
        .resizable(false)
        .default_width(WIDTH)
        .default_height(FULL_HEIGHT)
        .build();
    window.set_widget_name("niri-notch");
    window.set_size_request(WIDTH, FULL_HEIGHT);
    window.init_layer_shell();
    window.set_namespace(Some("hype-notch"));
    window.set_monitor(Some(monitor));
    window.set_layer(Layer::Top);
    window.set_anchor(Edge::Top, true);
    // Ignore Waybar's exclusive zone; 48 logical pixels clears this repo's bar.
    window.set_exclusive_zone(-1);
    window.set_margin(Edge::Top, top_margin(State::Hidden));
    window.set_keyboard_mode(KeyboardMode::OnDemand);
    window
}
struct Capsule {
    revealer: gtk::Revealer,
    button: gtk::Button,
    meter: gtk::DrawingArea,
    caption: gtk::Label,
}
impl Capsule {
    fn new() -> Self {
        let revealer = gtk::Revealer::new();
        revealer.set_transition_type(gtk::RevealerTransitionType::SlideDown);
        revealer.set_transition_duration(150);
        revealer.set_halign(gtk::Align::Center);
        let button = gtk::Button::new();
        button.set_focus_on_click(false);
        button.set_widget_name("notch-dictation");
        button.set_size_request(WIDTH, -1);
        button.set_margin_top(2);
        button.set_margin_bottom(8);
        let capsule = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let voice = gtk::DrawingArea::new();
        voice.set_content_width(30);
        voice.set_content_height(30);
        voice.set_draw_func(|_, cr, _, _| {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.13);
            cr.arc(15.0, 15.0, 15.0, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.set_line_width(2.0);
            cr.set_line_cap(cairo::LineCap::Round);
            for (x, h) in [(9.0, 6.0), (15.0, 14.0), (21.0, 9.0)] {
                cr.move_to(x, 15.0 - h / 2.0);
                cr.line_to(x, 15.0 + h / 2.0);
            }
            let _ = cr.stroke();
        });
        let caption = label("", "");
        caption.set_hexpand(true);
        let meter = gtk::DrawingArea::new();
        meter.set_content_width(40);
        meter.set_content_height(30);
        meter.set_hexpand(true);
        capsule.append(&voice);
        capsule.append(&caption);
        capsule.append(&meter);
        button.set_child(Some(&capsule));
        revealer.set_child(Some(&button));
        Self {
            revealer,
            button,
            meter,
            caption,
        }
    }
}
struct Header {
    button: gtk::Button,
    media_icon: gtk::Image,
    wave: gtk::DrawingArea,
    summary: gtk::Label,
    compact: gtk::Label,
    weather_icon: gtk::Image,
    weather_temp: gtk::Label,
}
impl Header {
    fn new() -> Self {
        let button = gtk::Button::new();
        button.set_widget_name("notch-header");
        // Mod+N and Escape cover it; as the first focusable widget it would
        // otherwise take initial focus and draw a ring once a key is pressed.
        button.set_can_focus(false);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let media_icon = gtk::Image::from_icon_name("audio-x-generic-symbolic");
        let wave = wave();
        let summary = label("No media playing", "");
        summary.set_max_width_chars(25);
        summary.set_hexpand(true);
        let compact = label("", "chip");
        compact.set_visible(false);
        let glance = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        glance.add_css_class("glance");
        let weather_icon = gtk::Image::from_icon_name("weather-overcast-symbolic");
        let weather_temp = label("--", "");
        glance.append(&weather_icon);
        glance.append(&weather_temp);
        row.append(&media_icon);
        row.append(&wave);
        row.append(&summary);
        row.append(&compact);
        row.append(&glance);
        button.set_child(Some(&row));
        Self {
            button,
            media_icon,
            wave,
            summary,
            compact,
            weather_icon,
            weather_temp,
        }
    }
}
struct Search {
    entry: gtk::Entry,
    results: gtk::ListBox,
    shelf_open: gtk::Button,
}
impl Search {
    fn new(body: &gtk::Box) -> Self {
        let search_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let entry = gtk::Entry::new();
        entry.set_widget_name("notch-search");
        entry.set_placeholder_text(Some("Search apps or the web"));
        entry.set_icon_from_icon_name(
            gtk::EntryIconPosition::Primary,
            Some("system-search-symbolic"),
        );
        entry.update_property(&[gtk::accessible::Property::Label("Quick search")]);
        let results = gtk::ListBox::new();
        results.set_widget_name("notch-results");
        results.set_visible(false);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        entry.set_hexpand(true);
        row.append(&entry);
        let shelf_open = button("folder-symbolic", "Open file shelf");
        shelf_open.set_visible(false);
        row.append(&shelf_open);
        search_box.append(&row);
        search_box.append(&results);
        body.append(&search_box);
        Self {
            entry,
            results,
            shelf_open,
        }
    }
}
struct ShelfPanel {
    panel: gtk::Box,
    controls: gtk::Button,
    message: gtk::Label,
    all: gtk::Button,
    clear: gtk::Button,
    scroll: gtk::ScrolledWindow,
    items: gtk::Box,
}
impl ShelfPanel {
    fn new(surface: &gtk::Box) -> Self {
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 8);
        panel.set_widget_name("notch-shelf");
        panel.set_visible(false);
        panel.set_focusable(true);
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        heading.append(&gtk::Image::from_icon_name("folder-symbolic"));
        let title = label("File shelf", "strong");
        title.set_hexpand(true);
        heading.append(&title);
        let all = button(
            "list-drag-handle-symbolic",
            "Drag all files out of the shelf",
        );
        all.set_visible(false);
        all.set_focusable(false);
        heading.append(&all);
        let clear = button("user-trash-symbolic", "Remove all files from the shelf");
        clear.set_visible(false);
        heading.append(&clear);
        let controls = button("view-grid-symbolic", "Open notch controls");
        heading.append(&controls);
        panel.append(&heading);
        let message = label("Drop files or paste a screenshot", "muted");
        message.add_css_class("shelf-drop-area");
        message.set_xalign(0.5);
        panel.append(&message);
        let items = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .child(&items)
            .visible(false)
            .build();
        panel.append(&scroll);
        surface.append(&panel);
        Self {
            panel,
            controls,
            message,
            all,
            clear,
            scroll,
            items,
        }
    }
}
struct FlowCard {
    card: gtk::Box,
    status: gtk::Label,
    toggle: gtk::Button,
    cancel: gtk::Button,
    copy: gtk::Button,
    show: gtk::Button,
    switch: gtk::Switch,
}
impl FlowCard {
    fn new(body: &gtk::Box) -> Self {
        let card = card("notch-dictation-controls");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let toggle = button("audio-input-microphone-symbolic", "Start dictation");
        toggle.add_css_class("primary");
        let cancel = button("process-stop-symbolic", "Cancel dictation");
        let copy = button("edit-copy-symbolic", "Copy last transcript");
        let show = button("preferences-system-symbolic", "Hype Flow settings");
        let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
        text.set_valign(gtk::Align::Center);
        text.set_margin_start(4);
        text.set_hexpand(true);
        text.append(&label("Hype Flow", "strong"));
        let status = label("Open Hype Flow to start dictation", "muted");
        text.append(&status);
        row.append(&toggle);
        row.append(&text);
        row.append(&cancel);
        row.append(&copy);
        row.append(&show);
        let switch = gtk::Switch::new();
        switch.set_valign(gtk::Align::Center);
        switch.set_focus_on_click(false);
        switch.set_tooltip_text(Some("Run Hype Flow"));
        switch.update_property(&[gtk::accessible::Property::Label("Run Hype Flow")]);
        row.append(&switch);
        card.append(&row);
        body.append(&card);
        Self {
            card,
            status,
            toggle,
            cancel,
            copy,
            show,
            switch,
        }
    }
}
struct WeatherCard {
    icon: gtk::Image,
    temp: gtk::Label,
    condition: gtk::Label,
    detail: gtk::Label,
    place: gtk::Label,
}
impl WeatherCard {
    fn new(body: &gtk::Box) -> Self {
        let card = card("notch-weather");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let icon = gtk::Image::from_icon_name("weather-overcast-symbolic");
        icon.set_pixel_size(28);
        let temp = label("--", "temp");
        let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
        text.set_valign(gtk::Align::Center);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let condition = label("Loading weather", "strong");
        condition.set_hexpand(true);
        let place = label("", "muted");
        place.set_xalign(1.0);
        line.append(&condition);
        line.append(&place);
        let detail = label("", "muted");
        text.append(&line);
        text.append(&detail);
        text.set_hexpand(true);
        row.append(&icon);
        row.append(&temp);
        row.append(&text);
        card.append(&row);
        body.append(&card);
        Self {
            icon,
            temp,
            condition,
            detail,
            place,
        }
    }
}
struct Levels {
    volume: Level,
    brightness: Level,
}
impl Levels {
    fn new(body: &gtk::Box) -> Self {
        let card = card("notch-levels");
        let volume = Level::new("audio-volume-high-symbolic", "Volume", 0.0);
        let brightness = Level::new("display-brightness-symbolic", "Brightness", 1.0);
        card.append(&volume.row);
        card.append(&brightness.row);
        body.append(&card);
        Self { volume, brightness }
    }
}
struct MediaCard {
    card: gtk::Box,
    title: gtk::Label,
    artist: gtk::Label,
    wave: gtk::DrawingArea,
    previous: gtk::Button,
    play: gtk::Button,
    next: gtk::Button,
}
impl MediaCard {
    fn new(body: &gtk::Box) -> Self {
        let card = card("notch-media");
        let title = label("Nothing playing", "track-title");
        title.set_max_width_chars(35);
        title.set_hexpand(true);
        let artist = label("Start a song or video in your media player", "muted");
        artist.set_max_width_chars(42);
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let wave = wave();
        heading.append(&title);
        heading.append(&wave);
        card.append(&heading);
        card.append(&artist);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.set_halign(gtk::Align::Center);
        let previous = button("media-skip-backward-symbolic", "Previous track");
        let play = button("media-playback-start-symbolic", "Play");
        play.add_css_class("primary");
        let next = button("media-skip-forward-symbolic", "Next track");
        row.append(&previous);
        row.append(&play);
        row.append(&next);
        card.append(&row);
        body.append(&card);
        Self {
            card,
            title,
            artist,
            wave,
            previous,
            play,
            next,
        }
    }
}
struct Timers {
    phase: gtk::Label,
    countdown: gtk::Label,
    start: gtk::Button,
    skip: gtk::Button,
    reset: gtk::Button,
    ring: gtk::DrawingArea,
    watch: gtk::Label,
    watch_state: gtk::Label,
    watch_start: gtk::Button,
    watch_reset: gtk::Button,
    watch_ring: gtk::DrawingArea,
}
impl Timers {
    fn new(body: &gtk::Box) -> Self {
        let card = card("notch-timers");
        let stack = gtk::Stack::new();
        stack.set_transition_type(gtk::StackTransitionType::SlideLeftRight);
        stack.set_transition_duration(150);
        let skip = button("media-skip-forward-symbolic", "Skip to next phase");
        let reset = button("view-refresh-symbolic", "Reset focus timer");
        let (page, ring, countdown, phase, start) =
            timer_page("25:00", "Focus", "Start focus timer", &skip, &reset);
        stack.add_titled(&page, Some("pomodoro"), "Pomodoro");
        // Holds the left slot open so the stopwatch controls stay centred.
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_size_request(34, 34);
        let watch_reset = button("view-refresh-symbolic", "Reset stopwatch");
        let (page, watch_ring, watch, watch_state, watch_start) = timer_page(
            "00:00.0",
            "Stopwatch",
            "Start stopwatch",
            &spacer,
            &watch_reset,
        );
        stack.add_titled(&page, Some("stopwatch"), "Stopwatch");
        let switcher = gtk::StackSwitcher::new();
        switcher.set_stack(Some(&stack));
        card.append(&switcher);
        card.append(&stack);
        body.append(&card);
        Self {
            phase,
            countdown,
            start,
            skip,
            reset,
            ring,
            watch,
            watch_state,
            watch_start,
            watch_reset,
            watch_ring,
        }
    }
}
impl View {
    pub(crate) fn new(shared: &Rc<Controller>, monitor: &gdk::Monitor) -> Rc<Self> {
        let window = layer_window(&shared.app, monitor);
        let stage = gtk::Box::new(gtk::Orientation::Vertical, 0);
        stage.set_valign(gtk::Align::Start);
        window.set_child(Some(&stage));
        let capsule = Capsule::new();
        stage.append(&capsule.revealer);
        let surface = gtk::Box::new(gtk::Orientation::Vertical, 0);
        surface.set_widget_name("notch-surface");
        surface.set_focusable(true);
        let header = Header::new();
        surface.append(&header.button);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
        body.set_widget_name("notch-body");
        surface.append(&body);
        let search = Search::new(&body);
        let shelf = ShelfPanel::new(&surface);
        let flow = FlowCard::new(&body);
        let weather = WeatherCard::new(&body);
        let levels = Levels::new(&body);
        let media = MediaCard::new(&body);
        let timers = Timers::new(&body);
        let message = label("", "muted");
        message.set_wrap(true);
        message.set_ellipsize(gtk::pango::EllipsizeMode::None);
        message.set_max_width_chars(40);
        message.set_visible(false);
        body.append(&message);
        let morph = Morph::new(&surface);
        stage.append(&morph);
        body.set_visible(false);
        body.set_child_visible(false);
        let this = Rc::new(Self {
            shared: Rc::downgrade(shared),
            monitor: monitor.clone(),
            window,
            morph,
            surface,
            capsule,
            header,
            body,
            search,
            shelf,
            flow,
            weather,
            levels,
            media,
            timers,
            message,
            shelf_dirty: Cell::new(false),
            dragging_files: Cell::new(false),
            search_apps: RefCell::new(Vec::new()),
            state: Cell::new(State::Hidden),
            pinned: Cell::new(false),
            close_source: RefCell::new(None),
            open_source: RefCell::new(None),
            geometry_tick: RefCell::new(None),
            room_tick: RefCell::new(None),
            settle_source: RefCell::new(None),
            applied_input: RefCell::new(None),
            wave_tick: RefCell::new(None),
            animations_handler: RefCell::new(None),
        });
        this.wire_shelf();
        this.wire_window();
        this.wire_search();
        this.wire_media();
        this.wire_flow();
        this.wire_timers();
        this.wire_levels();
        this.wire_layout();
        this.refresh_levels();
        this.settle_later();
        this
    }
    fn wire_window(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.header.button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.pin(false);
            }
        });
        let weak = Rc::downgrade(self);
        self.window.connect_map(move |_| {
            if let Some(this) = weak.upgrade() {
                this.applied_input.take();
                this.retarget();
                this.sync_geometry();
            }
        });
        let weak = Rc::downgrade(self);
        self.window.connect_is_active_notify(move |window| {
            if !window.is_active()
                && let Some(this) = weak.upgrade()
                && !this.dragging_files.get()
                && !this.shelf.panel.has_css_class("drop-active")
                && (this.pinned.get() || window.keyboard_mode() == KeyboardMode::Exclusive)
            {
                this.collapse();
            }
        });
        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        motion.connect_enter(move |_, _, _| {
            if let Some(this) = weak.upgrade() {
                this.hover();
            }
        });
        let weak = Rc::downgrade(self);
        motion.connect_motion(move |_, _, _| {
            if let Some(this) = weak.upgrade() {
                this.hover();
            }
        });
        let weak = Rc::downgrade(self);
        motion.connect_leave(move |_| {
            if let Some(this) = weak.upgrade() {
                this.leave();
            }
        });
        self.window.add_controller(motion);
        let key = gtk::EventControllerKey::new();
        key.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        key.connect_key_pressed(move |_, key, _, modifiers| {
            let Some(this) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if this.state.get() != State::Hidden
                && matches!(key, gdk::Key::v | gdk::Key::V)
                && modifiers & gtk::accelerator_get_default_mod_mask()
                    == gdk::ModifierType::CONTROL_MASK
                && this
                    .window
                    .clipboard()
                    .formats()
                    .contains_type(gdk::Texture::static_type())
            {
                this.paste_to_shelf();
                return glib::Propagation::Stop;
            }
            if key == gdk::Key::Escape {
                if this.search.entry.text().is_empty() {
                    this.collapse();
                } else {
                    this.search.entry.set_text("");
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.window.add_controller(key);
    }
    fn wire_search(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.search.entry.connect_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.search_changed();
            }
        });
        let weak = Rc::downgrade(self);
        self.search.entry.connect_activate(move |_| {
            if let Some(this) = weak.upgrade()
                && let Some(row) = this.search.results.selected_row()
            {
                this.launch_row(&row);
            }
        });
        let weak = Rc::downgrade(self);
        self.search.results.connect_row_activated(move |_, row| {
            if let Some(this) = weak.upgrade() {
                this.launch_row(row);
            }
        });
        let key = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        key.connect_key_pressed(move |_, key, _, _| {
            let step = if key == gdk::Key::Down {
                1
            } else if key == gdk::Key::Up {
                -1
            } else {
                return glib::Propagation::Proceed;
            };
            if let Some(this) = weak.upgrade() {
                let count = this.search_apps.borrow().len() as i32;
                if count > 0 {
                    let index = this
                        .search
                        .results
                        .selected_row()
                        .map(|row| row.index() + step)
                        .unwrap_or(0)
                        .rem_euclid(count);
                    this.search
                        .results
                        .select_row(this.search.results.row_at_index(index).as_ref());
                }
            }
            glib::Propagation::Stop
        });
        self.search.entry.add_controller(key);
    }
    fn wire_media(self: &Rc<Self>) {
        for (button, action) in [
            (&self.media.previous, "Previous"),
            (&self.media.play, "PlayPause"),
            (&self.media.next, "Next"),
        ] {
            let shared = self.shared.clone();
            button.connect_clicked(move |_| {
                if let Some(shared) = shared.upgrade() {
                    shared.media_action(action);
                }
            });
        }
    }
    fn wire_flow(self: &Rc<Self>) {
        for (button, action) in [
            (&self.flow.toggle, "toggle"),
            (&self.flow.cancel, "cancel"),
            (&self.flow.copy, "copy-last"),
            (&self.flow.show, "show"),
        ] {
            let shared = self.shared.clone();
            button.connect_clicked(move |_| {
                if let Some(shared) = shared.upgrade() {
                    shared.flow_action(action);
                }
            });
        }
        let shared = self.shared.clone();
        self.flow.switch.connect_state_set(move |_, active| {
            if let Some(shared) = shared.upgrade() {
                shared.set_flow_enabled(active);
            }
            glib::Propagation::Proceed
        });
        let shared = self.shared.clone();
        self.capsule.button.connect_clicked(move |_| {
            if let Some(shared) = shared.upgrade() {
                let recording = shared.flow.borrow().recording();
                shared.flow_action(if recording { "toggle" } else { "show" });
            }
        });
        let click = gtk::GestureClick::new();
        click.set_button(3);
        let shared = self.shared.clone();
        click.connect_pressed(move |gesture, _, _, _| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            if let Some(shared) = shared.upgrade() {
                shared.flow_action("cancel");
            }
        });
        self.capsule.button.add_controller(click);
        let shared = self.shared.clone();
        self.capsule
            .meter
            .set_draw_func(move |_, cr, width, height| {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                let levels = shared.flow_levels.borrow();
                let count = (width as usize / 5).min(64);
                cr.set_source_rgb(1.0, 1.0, 1.0);
                cr.set_line_width(2.5);
                cr.set_line_cap(cairo::LineCap::Round);
                for i in 0..count {
                    let bar = 3.0 + 16.5 * levels[64 - count + i];
                    let x = (width as f64 - count as f64 * 5.0) / 2.0 + i as f64 * 5.0 + 2.5;
                    cr.move_to(x, (f64::from(height) - bar) / 2.0);
                    cr.line_to(x, (f64::from(height) + bar) / 2.0);
                }
                let _ = cr.stroke();
            });
    }
    fn wire_timers(self: &Rc<Self>) {
        for (button, operation) in [
            (&self.timers.start, 0),
            (&self.timers.skip, 1),
            (&self.timers.reset, 2),
            (&self.timers.watch_start, 3),
            (&self.timers.watch_reset, 4),
        ] {
            let shared = self.shared.clone();
            button.connect_clicked(move |_| {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                let now = crate::model::now();
                match operation {
                    0 => {
                        let completed = shared.timer.borrow_mut().toggle(now);
                        shared.notify(completed);
                    }
                    1 => shared.timer.borrow_mut().skip(now),
                    2 => *shared.timer.borrow_mut() = FocusTimer::default(),
                    3 => shared.stopwatch.borrow_mut().toggle(now),
                    _ => *shared.stopwatch.borrow_mut() = Stopwatch::default(),
                }
                shared.sync_clocks();
            });
        }
        for (ring, focus) in [(&self.timers.ring, true), (&self.timers.watch_ring, false)] {
            let shared = self.shared.clone();
            ring.set_draw_func(move |ring, cr, width, height| {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                let timer = shared.timer.borrow();
                let fraction = if focus {
                    f64::from(timer.remaining) / f64::from(timer.duration())
                } else {
                    (shared.stopwatch.borrow().elapsed(crate::model::now()) % 60_000_000) as f64
                        / 60_000_000.0
                };
                let color = ring.color();
                let (red, green, blue) = (
                    f64::from(color.red()),
                    f64::from(color.green()),
                    f64::from(color.blue()),
                );
                let (x, y, radius) = (
                    f64::from(width) / 2.0,
                    f64::from(height) / 2.0,
                    f64::from(width.min(height)) / 2.0 - 3.0,
                );
                cr.set_line_width(3.0);
                cr.set_line_cap(cairo::LineCap::Round);
                cr.set_source_rgba(red, green, blue, 0.15);
                cr.arc(x, y, radius, 0.0, std::f64::consts::TAU);
                let _ = cr.stroke();
                if fraction > 0.0 {
                    cr.set_source_rgba(red, green, blue, 1.0);
                    cr.arc(
                        x,
                        y,
                        radius,
                        -std::f64::consts::FRAC_PI_2,
                        -std::f64::consts::FRAC_PI_2 + std::f64::consts::TAU * fraction,
                    );
                    let _ = cr.stroke();
                }
            });
        }
    }
    fn wire_levels(self: &Rc<Self>) {
        for (scale, brightness) in [
            (&self.levels.volume.scale, false),
            (&self.levels.brightness.scale, true),
        ] {
            let weak = Rc::downgrade(self);
            scale.connect_value_changed(move |scale| {
                let Some(this) = weak.upgrade() else {
                    return;
                };
                let level = if brightness {
                    &this.levels.brightness
                } else {
                    &this.levels.volume
                };
                level.value.set_text(&format!("{}%", scale.value() as i32));
                if level.syncing.get() {
                    return;
                }
                if let Some(shared) = this.shared.upgrade() {
                    shared.request_level(brightness, scale.value(), level.device.borrow().clone());
                }
            });
        }
    }
    fn wire_layout(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.capsule
            .revealer
            .connect_child_revealed_notify(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.retarget();
                    this.sync_geometry();
                }
            });
        let weak = Rc::downgrade(self);
        let settings = self.window.settings();
        let handler = settings.connect_gtk_enable_animations_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                this.refresh_media_wave();
                this.retarget();
                this.sync_geometry();
            }
        });
        *self.animations_handler.borrow_mut() = Some((settings, handler));
    }
    fn wire_shelf(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.shelf.controls.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.pin(true);
            }
        });
        let shared = self.shared.clone();
        self.shelf.clear.connect_clicked(move |_| {
            if let Some(shared) = shared.upgrade() {
                shared.clear_files();
            }
        });
        let weak = Rc::downgrade(self);
        self.search.shelf_open.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.open_shelf();
            }
        });
        let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        // An outbound drag over another notch view is still a drag from this shelf.
        target.connect_accept(|target, drop| {
            drop.drag().is_none()
                && target
                    .formats()
                    .is_some_and(|formats| drop.formats().match_(&formats))
        });
        let weak = Rc::downgrade(self);
        target.connect_enter(move |_, _, _| {
            let Some(this) = weak.upgrade() else {
                return gdk::DragAction::empty();
            };
            this.shelf.panel.add_css_class("drop-active");
            this.window.set_keyboard_mode(KeyboardMode::None);
            this.open_shelf();
            gdk::DragAction::COPY
        });
        let weak = Rc::downgrade(self);
        target.connect_leave(move |_| {
            if let Some(this) = weak.upgrade() {
                this.shelf.panel.remove_css_class("drop-active");
                this.leave();
            }
        });
        let weak = Rc::downgrade(self);
        target.connect_drop(move |_, value, _, _| {
            let (Some(this), Ok(files)) = (weak.upgrade(), value.get::<gdk::FileList>()) else {
                return false;
            };
            let files = files.files();
            let paths: Vec<_> = files
                .iter()
                .filter(|file| file.is_native())
                .filter_map(gio::File::path)
                .collect();
            if paths.is_empty() {
                this.show_shelf_message("Drop a local file");
                return false;
            }
            this.store_paths(paths, files.len());
            true
        });
        // Attach to the window so the collapsed pill can receive a file drag.
        self.window.add_controller(target);
        let shared = self.shared.clone();
        self.wire_file_drag(&self.shelf.all, move || {
            shared
                .upgrade()
                .map_or_else(Vec::new, |shared| shared.shelf_files())
        });
    }
    fn store_paths(self: &Rc<Self>, mut paths: Vec<PathBuf>, count: usize) {
        let room = self
            .shared
            .upgrade()
            .map_or(0, |shared| shared.shelf_room());
        let full = paths.len() > room;
        paths.truncate(room);
        let weak = Rc::downgrade(self);
        let shared = self.shared.clone();
        let root = cache_dir();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || {
                paths
                    .into_iter()
                    .filter_map(|path| CachedFile::copy(&root, path).ok())
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            let failed = result.len() != count;
            let stored = shared
                .upgrade()
                .is_none_or(|shared| shared.store_files(result));
            if let Some(this) = weak.upgrade() {
                if full || !stored {
                    this.show_shelf_message(&shelf_full());
                } else if failed {
                    this.show_shelf_message("Some files could not be stored");
                }
            }
            trim_heap();
        });
    }
    fn paste_to_shelf(self: &Rc<Self>) {
        if self
            .shared
            .upgrade()
            .is_some_and(|shared| shared.shelf_room() == 0)
        {
            self.open_shelf();
            self.show_shelf_message(&shelf_full());
            return;
        }
        let clipboard = self.window.clipboard();
        let weak = Rc::downgrade(self);
        let shared = self.shared.clone();
        let root = cache_dir();
        glib::spawn_future_local(async move {
            let (png, texture) = match read_image(&clipboard).await {
                Some(data) if is_png(&data) => (Some(data), None),
                Some(data) => {
                    let texture = gio::spawn_blocking(move || {
                        gdk::Texture::from_bytes(&glib::Bytes::from_owned(data)).ok()
                    });
                    (None, texture.await.ok().flatten())
                }
                None => (None, None),
            };
            if png.is_none() && texture.is_none() {
                if let Some(this) = weak.upgrade()
                    && this.state.get() == State::Shelf
                {
                    this.show_shelf_message("Copy a screenshot first");
                }
                return;
            }
            if let Some(this) = weak.upgrade()
                && this.state.get() != State::Hidden
            {
                this.open_shelf();
            }
            let result = gio::spawn_blocking(move || {
                let png = png
                    .map(glib::Bytes::from_owned)
                    .or_else(|| texture.map(|texture| texture.save_to_png_bytes()));
                CachedFile::screenshot(&root, png.as_deref().unwrap_or_default())
            })
            .await;
            if let Ok(Ok(file)) = result {
                if let Some(shared) = shared.upgrade()
                    && !shared.store_files(vec![file])
                    && let Some(this) = weak.upgrade()
                {
                    this.show_shelf_message(&shelf_full());
                }
            } else if let Some(this) = weak.upgrade() {
                this.show_shelf_message("Could not store screenshot");
            }
            trim_heap();
        });
    }
    fn open_shelf(self: &Rc<Self>) {
        self.pinned.set(false);
        self.set_state(State::Shelf);
        if self.window.keyboard_mode() == KeyboardMode::Exclusive {
            self.shelf.panel.grab_focus();
        }
    }
    fn show_shelf_message(self: &Rc<Self>, text: &str) {
        self.shelf.message.set_text(text);
        self.shelf.message.set_visible(true);
        self.retarget();
        self.sync_geometry();
    }
    fn wire_file_drag(
        self: &Rc<Self>,
        widget: &impl IsA<gtk::Widget>,
        files: impl Fn() -> Vec<Rc<CachedFile>> + 'static,
    ) {
        let source = gtk::DragSource::new();
        source.set_actions(gdk::DragAction::COPY);
        source.connect_prepare(move |_, _, _| {
            let files: Vec<_> = files()
                .iter()
                .map(|file| {
                    gio::File::for_path(
                        std::fs::read_link(file.path()).unwrap_or_else(|_| file.path().into()),
                    )
                })
                .collect();
            (!files.is_empty()).then(|| {
                gdk::ContentProvider::for_value(&gdk::FileList::from_array(&files).to_value())
            })
        });
        let weak = Rc::downgrade(self);
        source.connect_drag_begin(move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.dragging_files.set(true);
                this.window.set_keyboard_mode(KeyboardMode::OnDemand);
            }
        });
        let weak = Rc::downgrade(self);
        source.connect_drag_end(move |_, _, _| {
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                if let Some(this) = weak.upgrade() {
                    this.dragging_files.set(false);
                    if this.shelf_dirty.replace(false)
                        && let Some(shared) = this.shared.upgrade()
                    {
                        this.refresh_shelf(&shared.shelf_files());
                    }
                    this.leave();
                }
            });
        });
        widget.set_cursor_from_name(Some("grab"));
        widget.add_controller(source);
    }
    pub(crate) fn refresh_shelf(self: &Rc<Self>, files: &[Rc<CachedFile>]) {
        if self.dragging_files.get() {
            self.shelf_dirty.set(true);
            return;
        }
        self.shelf
            .message
            .set_text("Drop files or paste a screenshot");
        self.shelf.message.set_visible(files.is_empty());
        set_button(
            &self.shelf.all,
            "list-drag-handle-symbolic",
            &format!("Drag all {} files out of the shelf", files.len()),
        );
        self.shelf.all.set_visible(files.len() > 1);
        self.shelf.clear.set_visible(!files.is_empty());
        self.shelf.scroll.set_visible(!files.is_empty());
        self.search.shelf_open.set_visible(!files.is_empty());
        while let Some(child) = self.shelf.items.first_child() {
            self.shelf.items.remove(&child);
        }
        for file in files {
            let name = file.path().file_name().unwrap_or_default();
            let (content_type, _) = gio::content_type_guess(Some(file.path()), None);
            let icon = gio::content_type_get_symbolic_icon(&content_type);
            let stem = file.path().file_stem().unwrap_or(name);
            let item = gtk::Box::new(gtk::Orientation::Vertical, 4);
            item.add_css_class("shelf-item");
            item.set_size_request(62, -1);
            item.set_tooltip_text(Some(&name.to_string_lossy()));
            let image = gtk::Image::from_gicon(&icon);
            image.set_size_request(52, 38);
            if let Some(Some(preview)) = file.thumbnail.get() {
                item.append(&shelf_preview(preview));
            } else {
                item.append(&image);
            }
            if content_type.starts_with("image/") && file.thumbnail.get().is_none() {
                let mut waiting = file.waiting.borrow_mut();
                waiting.push(image.downgrade().into());
                if waiting.len() == 1 {
                    let path = gio::File::for_path(file.path());
                    let file = Rc::downgrade(file);
                    glib::spawn_future_local(async move {
                        let preview = thumbnail(path).await.map(|texture| texture.upcast());
                        let Some(file) = file.upgrade() else {
                            return;
                        };
                        let waiting = file.waiting.take();
                        if let Some(preview) = file.thumbnail.get_or_init(|| preview) {
                            for image in waiting.iter().filter_map(|image| image.upgrade()) {
                                if let Some(item) = image.parent().and_downcast::<gtk::Box>() {
                                    item.prepend(&shelf_preview(preview));
                                    item.remove(&image);
                                }
                            }
                        }
                    });
                }
            }
            let text = label(&stem.to_string_lossy(), "");
            text.set_xalign(0.5);
            text.set_max_width_chars(7);
            text.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            item.append(&text);
            let tile = gtk::Overlay::new();
            tile.set_child(Some(&item));
            let remove = button(
                "window-close-symbolic",
                &format!("Remove {} from shelf", name.to_string_lossy()),
            );
            remove.add_css_class("shelf-remove");
            remove.set_halign(gtk::Align::End);
            remove.set_valign(gtk::Align::Start);
            let path = file.path().to_path_buf();
            let shared = self.shared.clone();
            remove.connect_clicked(move |_| {
                if let Some(shared) = shared.upgrade() {
                    shared.remove_file(&path);
                }
            });
            tile.add_overlay(&remove);
            let file = file.clone();
            self.wire_file_drag(&item, move || vec![file.clone()]);
            self.shelf.items.append(&tile);
        }
        self.retarget();
        self.sync_geometry();
    }
    pub(crate) fn show_message(self: &Rc<Self>, text: &str) {
        self.message.set_text(text);
        self.message.set_visible(!text.is_empty());
        self.retarget();
        self.sync_geometry();
    }
    pub(crate) fn pin(self: &Rc<Self>, focus: bool) {
        self.pinned.set(!self.pinned.get());
        self.set_state(if self.pinned.get() {
            State::Open
        } else {
            State::Hidden
        });
        if self.pinned.get() && focus {
            self.window.set_keyboard_mode(KeyboardMode::Exclusive);
            self.search.entry.grab_focus();
        }
    }
    fn collapse(self: &Rc<Self>) {
        self.pinned.set(false);
        self.set_state(State::Hidden);
    }
    fn set_state(self: &Rc<Self>, state: State) {
        if let Some(source) = self.close_source.take() {
            source.remove();
        }
        if let Some(source) = self.open_source.take() {
            source.remove();
        }
        let was_hidden = self.state.replace(state) == State::Hidden;
        self.window.set_margin(Edge::Top, top_margin(state));
        self.shelf.panel.set_visible(state == State::Shelf);
        self.header.button.set_visible(state != State::Shelf);
        self.body.set_visible(state == State::Open);
        self.body.set_child_visible(state == State::Open);
        self.header
            .button
            .update_property(&[gtk::accessible::Property::Label(if state == State::Open {
                "Close notch controls"
            } else {
                "Open notch controls"
            })]);
        self.header
            .button
            .update_state(&[gtk::accessible::State::Expanded(Some(state == State::Open))]);
        if state == State::Hidden {
            self.message.set_visible(false);
            if !was_hidden {
                self.settle_later();
            }
        } else {
            if let Some(source) = self.settle_source.take() {
                source.remove();
            }
            self.fit_window(false);
        }
        if state == State::Open {
            self.refresh_levels();
        } else {
            self.search.entry.set_text("");
            if state == State::Hidden {
                self.update_keyboard();
            }
        }
        self.retarget();
        self.sync_geometry();
        self.refresh_media_wave();
        if was_hidden != (state == State::Hidden)
            && let Some(shared) = self.shared.upgrade()
        {
            shared.sync_clocks();
        }
    }
    fn update_keyboard(&self) {
        if self.state.get() != State::Open {
            let flow_visible = self
                .shared
                .upgrade()
                .is_some_and(|shared| shared.flow.borrow().visible);
            self.window.set_keyboard_mode(if flow_visible {
                KeyboardMode::None
            } else {
                KeyboardMode::OnDemand
            });
        }
    }
    fn hover(self: &Rc<Self>) {
        if let Some(source) = self.close_source.take() {
            source.remove();
        }
        if self.state.get() == State::Hidden {
            self.set_state(State::Peek);
        } else if self.state.get() == State::Peek
            && self.open_source.borrow().is_none()
            && !self.morph.animating()
        {
            let weak = Rc::downgrade(self);
            *self.open_source.borrow_mut() = Some(glib::timeout_add_local_once(
                Duration::from_millis(100),
                move || {
                    if let Some(this) = weak.upgrade() {
                        this.open_source.take();
                        this.set_state(State::Open);
                    }
                },
            ));
        }
        if self.window.keyboard_mode() != KeyboardMode::Exclusive
            && !self.dragging_files.get()
            && !self.shelf.panel.has_css_class("drop-active")
        {
            self.window.set_keyboard_mode(KeyboardMode::Exclusive);
            self.surface.grab_focus();
        }
    }
    fn leave(self: &Rc<Self>) {
        if self.pinned.get()
            || self.dragging_files.get()
            || self.shelf.panel.has_css_class("drop-active")
            || !self.search.entry.text().is_empty()
        {
            return;
        }
        if self.window.keyboard_mode() == KeyboardMode::Exclusive {
            self.window.set_keyboard_mode(KeyboardMode::None);
        }
        if let Some(source) = self.open_source.take() {
            source.remove();
        }
        if let Some(source) = self.close_source.take() {
            source.remove();
        }
        let weak = Rc::downgrade(self);
        *self.close_source.borrow_mut() = Some(glib::timeout_add_local_once(
            Duration::from_millis(250),
            move || {
                if let Some(this) = weak.upgrade() {
                    this.close_source.take();
                    this.collapse();
                }
            },
        ));
    }
    fn settle_later(self: &Rc<Self>) {
        if let Some(source) = self.settle_source.take() {
            source.remove();
        }
        let weak = Rc::downgrade(self);
        *self.settle_source.borrow_mut() =
            Some(glib::timeout_add_local_once(SETTLE_DELAY, move || {
                let Some(this) = weak.upgrade() else {
                    return;
                };
                this.settle_source.take();
                if this.morph.animating()
                    || this.capsule.revealer.reveals_child()
                        != this.capsule.revealer.is_child_revealed()
                {
                    this.settle_later();
                } else {
                    this.fit_window(true);
                    trim_heap();
                }
            }));
    }
    fn morph_top(&self) -> f64 {
        self.morph
            .compute_bounds(&self.window)
            .map_or(0.0, |bounds| f64::from(bounds.y()))
    }
    fn fit_window(&self, settled: bool) {
        let height = if settled {
            let top = self
                .capsule
                .button
                .measure(gtk::Orientation::Vertical, WIDTH)
                .1
                + self.morph_top().round() as i32
                - self.capsule.revealer.height();
            let header = self
                .header
                .button
                .measure(gtk::Orientation::Vertical, WIDTH)
                .1;
            window_height(self.state.get(), settled, top, header)
        } else {
            FULL_HEIGHT
        };
        if self.window.default_height() != height {
            self.window.set_size_request(WIDTH, height);
            self.window.set_default_size(WIDTH, height);
        }
    }
    fn retarget(self: &Rc<Self>) {
        let (width, height, header) = self.target();
        let room = self.window.height();
        if self.window.is_mapped()
            && room < FULL_HEIGHT
            && self.morph_top() + height > f64::from(room)
        {
            self.wait_for_room();
        } else {
            self.morph.retarget(width, height, header);
        }
    }
    fn wait_for_room(self: &Rc<Self>) {
        if self.room_tick.borrow().is_some() {
            return;
        }
        let start = glib::monotonic_time();
        let weak = Rc::downgrade(self);
        *self.room_tick.borrow_mut() = Some(self.window.add_tick_callback(move |window, clock| {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if window.height() < FULL_HEIGHT && clock.frame_time() - start < ROOM_TIMEOUT_US {
                return glib::ControlFlow::Continue;
            }
            this.room_tick.take();
            let (width, height, header) = this.target();
            this.morph.retarget(width, height, header);
            this.sync_geometry();
            glib::ControlFlow::Break
        }));
    }
    fn target(&self) -> (f64, f64, i32) {
        let header = self
            .header
            .button
            .measure(gtk::Orientation::Vertical, WIDTH)
            .1
            .max(9);
        let flow_visible = self
            .shared
            .upgrade()
            .is_some_and(|shared| shared.flow.borrow().visible);
        let (width, height) = match self.state.get() {
            State::Hidden => {
                if flow_visible {
                    (0.0, 0.0)
                } else {
                    PILL
                }
            }
            State::Peek => (f64::from(WIDTH), f64::from(header)),
            State::Shelf | State::Open => (
                f64::from(WIDTH),
                f64::from(self.surface.measure(gtk::Orientation::Vertical, WIDTH).1),
            ),
        };
        (width, height, header)
    }
    fn sync_geometry(self: &Rc<Self>) {
        self.update_regions();
        if let Some(tick) = self.geometry_tick.take() {
            tick.remove();
        }
        let start = glib::monotonic_time();
        let frames = Cell::new(0);
        let weak = Rc::downgrade(self);
        *self.geometry_tick.borrow_mut() = Some(self.window.add_tick_callback(move |_, clock| {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            this.update_regions();
            frames.set(frames.get() + 1);
            let settled = frames.get() >= 2
                && !this.morph.animating()
                && this.capsule.revealer.reveals_child()
                    == this.capsule.revealer.is_child_revealed();
            if settled || clock.frame_time() - start >= GEOMETRY_TIMEOUT_US {
                this.geometry_tick.take();
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        }));
    }
    fn update_regions(&self) {
        if let Some(surface) = self.window.surface() {
            let input = self.input_region();
            let mut applied = self.applied_input.borrow_mut();
            if applied.as_ref() != Some(&input) {
                surface.set_input_region(Some(&input));
                // Wayland applies input regions on commit, even when the contents are idle.
                self.morph.queue_draw();
                *applied = Some(input);
            }
        }
    }
    fn input_region(&self) -> cairo::Region {
        let input = cairo::Region::create();
        if let Some(bounds) = self.morph.compute_bounds(&self.window) {
            let (x, y, w, h) = (
                bounds.x().round() as i32,
                bounds.y().round() as i32,
                bounds.width().round() as i32,
                bounds.height().round() as i32,
            );
            if w > 1 && h > 1 {
                if self.state.get() == State::Hidden {
                    // Pad the thin pill so it is easy to hit.
                    let _ = input.union_rectangle(&cairo::RectangleInt::new(
                        x - 28,
                        y,
                        w + 56,
                        h + PILL_PAD,
                    ));
                } else {
                    let _ = input.union(&rounded_region(x, y, w, h, RADIUS));
                }
            }
        }
        if (self.capsule.revealer.reveals_child() || self.capsule.revealer.is_child_revealed())
            && let (Some(button), Some(clip)) = (
                self.capsule.button.compute_bounds(&self.window),
                self.capsule.revealer.compute_bounds(&self.window),
            )
        {
            let region = rounded_region(
                button.x().round() as i32,
                button.y().round() as i32,
                button.width().round() as i32,
                button.height().round() as i32,
                i32::MAX,
            );
            let _ = region.intersect_rectangle(&cairo::RectangleInt::new(
                clip.x().round() as i32,
                clip.y().round() as i32,
                clip.width().round() as i32,
                clip.height().round() as i32,
            ));
            let _ = input.union(&region);
        }
        input
    }
    pub(crate) fn refresh_clocks(&self) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let timer = shared.timer.borrow();
        let watch = shared.stopwatch.borrow();
        let elapsed = watch.elapsed(crate::model::now());
        let countdown = format!("{:02}:{:02}", timer.remaining / 60, timer.remaining % 60);
        self.timers.countdown.set_text(&countdown);
        self.timers.phase.set_text(timer.phase());
        for widget in [
            self.timers.phase.upcast_ref::<gtk::Widget>(),
            self.timers.ring.upcast_ref(),
        ] {
            if timer.on_break {
                widget.add_css_class("break");
            } else {
                widget.remove_css_class("break");
            }
        }
        set_button(
            &self.timers.start,
            if timer.running() {
                "media-playback-pause-symbolic"
            } else {
                "media-playback-start-symbolic"
            },
            &format!(
                "{} {} timer",
                if timer.running() { "Pause" } else { "Start" },
                timer.phase().to_lowercase()
            ),
        );
        self.timers.watch.set_text(&stopwatch_text(elapsed));
        self.timers.watch_state.set_text(if watch.running {
            "Running"
        } else if elapsed > 0 {
            "Paused"
        } else {
            "Stopwatch"
        });
        set_button(
            &self.timers.watch_start,
            if watch.running {
                "media-playback-pause-symbolic"
            } else {
                "media-playback-start-symbolic"
            },
            if watch.running {
                "Pause stopwatch"
            } else {
                "Start stopwatch"
            },
        );
        let focus = timer.running() || timer.on_break || timer.remaining != 1500;
        let watch_text = stopwatch_text(elapsed);
        self.header
            .compact
            .set_text(if focus { &countdown } else { &watch_text });
        self.header.compact.set_visible(focus || elapsed > 0);
        self.timers.ring.queue_draw();
        self.timers.watch_ring.queue_draw();
    }
    pub(crate) fn refresh_weather(self: &Rc<Self>) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        if let Some(weather) = shared.weather.borrow().as_ref() {
            self.header.weather_icon.set_icon_name(Some(weather.icon()));
            self.weather.icon.set_icon_name(Some(weather.icon()));
            self.header.weather_temp.set_text(&weather.temperature);
            self.weather.temp.set_text(&weather.temperature);
            self.weather.condition.set_text(&weather.condition);
            self.weather.detail.set_text(&weather.detail);
            self.weather.place.set_text(&weather.place);
        } else if shared.weather_loaded.get() {
            self.header
                .weather_icon
                .set_icon_name(Some("weather-overcast-symbolic"));
            self.weather
                .icon
                .set_icon_name(Some("weather-overcast-symbolic"));
            self.header.weather_temp.set_text("--");
            self.weather.temp.set_text("--");
            self.weather.condition.set_text("Weather unavailable");
            self.weather.detail.set_text(&format!(
                "Retrying in {} minutes",
                crate::controller::WEATHER_RETRY / 60
            ));
            self.weather.place.set_text("");
        }
        self.retarget();
        self.sync_geometry();
    }
    pub(crate) fn refresh_media(self: &Rc<Self>, media: &Media) {
        self.media.title.set_text(if media.title.is_empty() {
            "Nothing playing"
        } else {
            &media.title
        });
        self.media.artist.set_text(if !media.artist.is_empty() {
            &media.artist
        } else if !media.name.is_empty() {
            &media.name
        } else {
            "Start a song or video in your media player"
        });
        self.header.summary.set_text(if media.active() {
            &media.title
        } else {
            "No media playing"
        });
        if media.active() {
            self.header.summary.remove_css_class("muted");
        } else {
            self.header.summary.add_css_class("muted");
        }
        self.media.card.set_visible(media.active());
        self.header.media_icon.set_visible(!media.playing);
        self.header.wave.set_visible(media.playing);
        self.media.wave.set_visible(media.playing);
        set_button(
            &self.media.play,
            if media.playing {
                "media-playback-pause-symbolic"
            } else {
                "media-playback-start-symbolic"
            },
            if media.playing { "Pause" } else { "Play" },
        );
        self.media.previous.set_sensitive(media.can_previous);
        self.media.next.set_sensitive(media.can_next);
        self.media.play.set_sensitive(if media.playing {
            media.can_pause
        } else {
            media.can_play
        });
        self.refresh_media_wave();
        self.retarget();
        self.sync_geometry();
    }
    fn refresh_media_wave(self: &Rc<Self>) {
        let animate = matches!(self.state.get(), State::Peek | State::Open)
            && self.header.wave.is_visible()
            && self.window.settings().is_gtk_enable_animations();
        if !animate {
            if let Some(tick) = self.wave_tick.take() {
                tick.remove();
            }
            self.header.wave.queue_draw();
            self.media.wave.queue_draw();
            return;
        }
        if self.wave_tick.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        *self.wave_tick.borrow_mut() = Some(self.header.wave.add_tick_callback(move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.header.wave.queue_draw();
                this.media.wave.queue_draw();
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        }));
    }
    pub(crate) fn refresh_flow_level(&self, visible: bool) {
        self.capsule.meter.queue_draw();
        if visible {
            self.window.set_keyboard_mode(KeyboardMode::None);
        }
    }
    pub(crate) fn refresh_flow(self: &Rc<Self>) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let state = shared.flow.borrow();
        let available = shared.flow_actions.borrow().is_some() || flow_desktop().is_some();
        self.flow.card.set_visible(available);
        let was_visible = self.capsule.revealer.reveals_child();
        let visible = state.visible;
        self.capsule.revealer.set_reveal_child(visible);
        self.capsule.meter.set_visible(state.recording());
        self.capsule.meter.queue_draw();
        self.capsule.caption.set_visible(!state.recording());
        let caption = match state.state.as_str() {
            "error" => "Needs attention",
            "done" => &state.message,
            "loading" => "Loading model",
            "delivering" => "Copying",
            _ => "Transcribing",
        };
        self.capsule.caption.set_text(caption);
        let enabled = shared.flow_enabled.get();
        self.flow.switch.set_active(enabled);
        for button in [
            &self.flow.toggle,
            &self.flow.cancel,
            &self.flow.copy,
            &self.flow.show,
        ] {
            button.set_visible(enabled);
        }
        self.flow
            .status
            .set_text(if enabled { &state.message } else { "Off" });
        set_button(
            &self.flow.toggle,
            if state.recording() {
                "media-playback-stop-symbolic"
            } else {
                "audio-input-microphone-symbolic"
            },
            if state.recording() {
                "Finish dictation"
            } else {
                "Start dictation"
            },
        );
        let idle = matches!(state.state.as_str(), "idle" | "done" | "error");
        self.flow.toggle.set_sensitive(idle || state.recording());
        self.flow.cancel.set_sensitive(!idle);
        self.flow.copy.set_sensitive(
            shared
                .flow_actions
                .borrow()
                .as_ref()
                .is_some_and(|actions| actions.has_action("copy-last")),
        );
        let tip = if state.recording() {
            "Listening: click to finish, right-click to cancel"
        } else {
            &state.message
        };
        self.capsule.button.set_tooltip_text(Some(tip));
        self.capsule
            .button
            .update_property(&[gtk::accessible::Property::Label(tip)]);
        drop(state);
        if visible || was_visible {
            self.window.set_keyboard_mode(if visible {
                KeyboardMode::None
            } else {
                KeyboardMode::OnDemand
            });
        }
        self.retarget();
        self.sync_geometry();
    }
    fn refresh_levels(self: &Rc<Self>) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        if !shared.volume_writes.borrow().busy() {
            let revision = shared.volume_writes.borrow().revision();
            let audio = shared.audio.clone();
            let weak = Rc::downgrade(self);
            glib::spawn_future_local(async move {
                let result = audio.volume(None).await;
                if let Some(this) = weak.upgrade() {
                    this.volume_read_done(revision, result.ok());
                }
            });
        }
        if shared.brightness_writes.borrow().busy() {
            return;
        }
        match crate::services::read_backlight(std::path::Path::new("/sys/class/backlight")) {
            Ok(device) => {
                self.levels.brightness.sync(device.percent);
                *self.levels.brightness.device.borrow_mut() = Some(device);
            }
            Err(_) => self.levels.brightness.row.set_visible(false),
        }
    }
    fn volume_read_done(self: &Rc<Self>, revision: u64, result: Option<(f64, bool)>) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        if revision != shared.volume_writes.borrow().revision()
            || shared.volume_writes.borrow().busy()
        {
            return;
        }
        match result {
            Some((value, muted)) => {
                self.levels.volume.sync(value);
                self.levels.volume.icon.set_icon_name(Some(if muted {
                    "audio-volume-muted-symbolic"
                } else {
                    "audio-volume-high-symbolic"
                }));
            }
            None => self.levels.volume.row.set_visible(false),
        }
        self.retarget();
        self.sync_geometry();
    }
    pub(crate) fn sync_level(self: &Rc<Self>, brightness: bool, value: f64) {
        if brightness {
            self.levels.brightness.sync(value);
        } else {
            self.levels.volume.sync(value);
        }
        self.retarget();
        self.sync_geometry();
    }
    fn search_changed(self: &Rc<Self>) {
        while let Some(child) = self.search.results.first_child() {
            self.search.results.remove(&child);
        }
        self.search_apps.borrow_mut().clear();
        let query = self.search.entry.text();
        self.search.results.set_visible(!query.is_empty());
        if !query.is_empty() {
            for group in gio_unix::DesktopAppInfo::search(&query) {
                for id in group {
                    if self.search_apps.borrow().len() >= 5 {
                        break;
                    }
                    if let Some(app) = gio_unix::DesktopAppInfo::new(&id)
                        && app.should_show()
                    {
                        let name = app.name();
                        let icon = app.icon();
                        self.add_result(Some(app.upcast()), &name, icon.as_ref());
                    }
                }
            }
            let web = if query.starts_with("https://") || query.starts_with("http://") {
                format!("Open {query}")
            } else {
                format!("Search the web for “{query}”")
            };
            self.add_result(None, &web, None);
            self.search
                .results
                .select_row(self.search.results.row_at_index(0).as_ref());
        }
        self.retarget();
        self.sync_geometry();
    }
    fn add_result(&self, app: Option<gio::AppInfo>, text: &str, icon: Option<&gio::Icon>) {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let image = icon
            .map(gtk::Image::from_gicon)
            .unwrap_or_else(|| gtk::Image::from_icon_name("web-browser-symbolic"));
        image.set_pixel_size(22);
        let text = label(text, "");
        text.set_hexpand(true);
        row.append(&image);
        row.append(&text);
        self.search.results.append(&row);
        self.search_apps.borrow_mut().push(app);
    }
    fn launch_row(self: &Rc<Self>, row: &gtk::ListBoxRow) {
        let app = self
            .search_apps
            .borrow()
            .get(row.index() as usize)
            .cloned()
            .flatten();
        let context = gtk::prelude::WidgetExt::display(&self.window).app_launch_context();
        if let Some(app) = app {
            let launches = hype_desktop::scope::track(context.upcast_ref());
            match app.launch(&[], Some(&context)) {
                Ok(()) => self.collapse(),
                Err(error) => self.show_message(&error.to_string()),
            }
            glib::spawn_future_local(launches.adopt());
        } else {
            let query = self.search.entry.text();
            let uri = if query.starts_with("https://") || query.starts_with("http://") {
                query.to_string()
            } else {
                format!(
                    "https://duckduckgo.com/?q={}",
                    glib::uri_escape_string(&query, None::<&str>, false)
                )
            };
            let weak = Rc::downgrade(self);
            glib::spawn_future_local(async move {
                let launches = hype_desktop::scope::track(context.upcast_ref());
                let result =
                    gio::AppInfo::launch_default_for_uri_future(&uri, Some(&context)).await;
                if let Some(this) = weak.upgrade() {
                    match result {
                        Ok(()) => this.collapse(),
                        Err(error) => this.show_message(&error.to_string()),
                    }
                }
                launches.adopt().await;
            });
        }
    }
}
async fn read_image(clipboard: &gdk::Clipboard) -> Option<Vec<u8>> {
    let formats = gdk::ContentFormats::new(&["image/png"]).union(
        &gdk::ContentFormats::for_type(gdk::Texture::static_type()).union_deserialize_mime_types(),
    );
    let types = formats.mime_types();
    let types: Vec<_> = types.iter().map(|mime| mime.as_str()).collect();
    let (stream, _) = clipboard
        .read_future(&types, glib::Priority::DEFAULT)
        .await
        .ok()?;
    read_limited(stream, PASTE_LIMIT, PASTE_TIMEOUT).await
}
async fn read_limited(
    stream: gio::InputStream,
    limit: usize,
    timeout: Duration,
) -> Option<Vec<u8>> {
    let read = async move {
        let mut data = Vec::new();
        loop {
            let chunk = stream
                .read_bytes_future(1 << 16, glib::Priority::DEFAULT)
                .await
                .ok()?;
            if chunk.is_empty() {
                return Some(data);
            }
            if data.len() + chunk.len() > limit {
                return None;
            }
            data.extend_from_slice(&chunk);
        }
    };
    glib::future_with_timeout(timeout, read)
        .await
        .ok()
        .flatten()
}
fn shelf_full() -> String {
    format!("The shelf holds up to {MAX_ITEMS} files")
}
fn trim_heap() {
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::malloc_trim(0);
    }
}
pub(crate) fn top_margin(state: State) -> i32 {
    if state == State::Hidden { 47 } else { 48 }
}
pub(crate) fn flow_desktop() -> Option<gio_unix::DesktopAppInfo> {
    gio_unix::DesktopAppInfo::new("dev.hype.Flow.desktop")
}
impl Drop for View {
    fn drop(&mut self) {
        if let Some(source) = self.close_source.take() {
            source.remove();
        }
        if let Some(source) = self.open_source.take() {
            source.remove();
        }
        if let Some(source) = self.settle_source.take() {
            source.remove();
        }
        if let Some(tick) = self.geometry_tick.take() {
            tick.remove();
        }
        if let Some(tick) = self.room_tick.take() {
            tick.remove();
        }
        if let Some(tick) = self.wave_tick.take() {
            tick.remove();
        }
        if let Some((settings, handler)) = self.animations_handler.take() {
            settings.disconnect(handler);
        }
    }
}

#[cfg(test)]
#[path = "ui_tests.rs"]
mod tests;
