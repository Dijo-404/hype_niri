use crate::{Context, Result, err, reload};
use futures_channel::oneshot;
use gtk::{cairo, gdk, gio, glib, prelude::*};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::{
    cell::{Cell, RefCell},
    os::fd::AsFd,
    rc::Rc,
    time::{Duration, Instant},
};

mod critter;

const FADE_IN: Duration = Duration::from_millis(180);
const FADE_OUT: Duration = Duration::from_millis(280);
const MIN_VISIBLE: Duration = Duration::from_millis(600);
const WATCHDOG: Duration = Duration::from_secs(reload::DEADLINE.as_secs() + 2);
const BAR: usize = 28;
const SPIN: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

const STYLE: &str = r#"
window.hype-reload {
  background: transparent;
}
.hype-reload .backdrop {
  background-color: #000000;
  opacity: 0;
  transition: opacity 180ms cubic-bezier(0.32, 0.72, 0, 1);
}
.hype-reload .backdrop.visible {
  opacity: 1;
}
.hype-reload .backdrop.leaving {
  transition: opacity 280ms cubic-bezier(0.4, 0, 1, 1);
}
.hype-reload .status {
  color: #6b6b6b;
  font-family: "JetBrains Mono", monospace;
  font-size: 11px;
}
"#;

#[derive(Default)]
struct Story {
    begun: Cell<Option<Instant>>,
    ready: Cell<Option<f64>>,
    left: Cell<Option<f64>>,
    done: RefCell<Vec<(&'static str, bool, f64)>>,
}

impl Story {
    fn now(&self) -> f64 {
        self.begun
            .get()
            .map_or(0.0, |begun| begun.elapsed().as_secs_f64())
    }
}

struct View {
    backdrop: gtk::Box,
    status: gtk::Label,
}

fn status(chips: &[(&'static str, &'static str)], story: &Story, animate: bool) -> String {
    let c = story.now();
    let done = story.done.borrow();
    let spin = if animate {
        SPIN[(c * 12.0) as usize % SPIN.len()]
    } else {
        '·'
    };
    let fill = (BAR * done.len()).checked_div(chips.len()).unwrap_or(BAR);
    let line = chips
        .iter()
        .map(
            |(name, label)| match done.iter().find(|(done, ..)| done == name) {
                None => format!("{spin} {label}"),
                Some((_, false, _)) => format!("<span foreground='#e06c75'>✗ {label}</span>"),
                Some((_, true, at)) if animate && c - at < 0.35 => {
                    format!("<span foreground='#98c379'>✓ {label}</span>")
                }
                Some(_) => format!("<span foreground='#e0e0e0'>✓ {label}</span>"),
            },
        )
        .collect::<Vec<_>>()
        .join("   ");
    format!(
        "<span foreground='#98c379'>{}</span><span foreground='#262626'>{}</span>  {}/{}\n\n{line}",
        "━".repeat(fill),
        "━".repeat(BAR - fill),
        done.len(),
        chips.len()
    )
}

fn view(
    monitor: &gdk::Monitor,
    chips: &Rc<Vec<(&'static str, &'static str)>>,
    story: &Rc<Story>,
    animate: bool,
) -> (gtk::Window, View) {
    let window = gtk::Window::new();
    window.add_css_class("hype-reload");
    window.set_decorated(false);
    window.init_layer_shell();
    window.set_namespace(Some("hype-reload"));
    window.set_monitor(Some(monitor));
    let geometry = monitor.geometry();
    window.set_default_size(geometry.width(), geometry.height());
    window.set_layer(Layer::Overlay);
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }
    window.set_exclusive_zone(-1);
    window.set_keyboard_mode(KeyboardMode::None);
    let side = f64::from(geometry.width().min(geometry.height()));
    let backdrop = gtk::Box::new(gtk::Orientation::Vertical, 0);
    backdrop.add_css_class("backdrop");
    let stage = gtk::Overlay::new();
    stage.set_vexpand(true);
    let area = gtk::DrawingArea::new();
    area.set_content_width((side * 0.53) as i32);
    area.set_halign(gtk::Align::Center);
    area.set_vexpand(true);
    area.set_draw_func({
        let story = story.clone();
        move |_, cr, width, height| {
            critter::draw(
                cr,
                f64::from(width),
                f64::from(height),
                side,
                &story,
                animate,
            );
        }
    });
    stage.set_child(Some(&area));
    let label = gtk::Label::new(None);
    label.add_css_class("status");
    label.set_justify(gtk::Justification::Center);
    label.set_wrap(true);
    label.set_halign(gtk::Align::Center);
    label.set_valign(gtk::Align::Start);
    label.set_margin_top((f64::from(geometry.height()) / 2.0 + 0.16 * side) as i32);
    label.set_markup(&status(chips, story, animate));
    stage.add_overlay(&label);
    backdrop.append(&stage);
    window.set_child(Some(&backdrop));
    if animate {
        let (chips, story, label) = (chips.clone(), story.clone(), label.clone());
        let drawn = Cell::new(None);
        area.add_tick_callback(move |area, _| {
            let key = critter::key(&story);
            if key.is_none() || drawn.replace(key) != key {
                area.queue_draw();
            }
            let markup = status(&chips, &story, true);
            if label.label().as_str() != markup {
                label.set_markup(&markup);
            }
            glib::ControlFlow::Continue
        });
    }
    (
        window,
        View {
            backdrop,
            status: label,
        },
    )
}

fn shown_when_painted(
    window: &gtk::Window,
    backdrop: gtk::Box,
    pending: Rc<Cell<usize>>,
    shown: Rc<Cell<Option<Instant>>>,
    story: Rc<Story>,
    animate: bool,
) {
    window.connect_map(move |window| {
        if let Some(surface) = window.surface() {
            surface.set_input_region(Some(&cairo::Region::create()));
        }
        let Some(clock) = window.frame_clock() else {
            return;
        };
        let handler = Rc::new(RefCell::new(None));
        let (backdrop, pending, shown, story) = (
            backdrop.clone(),
            pending.clone(),
            shown.clone(),
            story.clone(),
        );
        let id = clock.connect_after_paint({
            let handler = handler.clone();
            move |clock| {
                if backdrop.has_css_class("leaving") {
                    return;
                }
                if !backdrop.has_css_class("visible") {
                    backdrop.add_css_class("visible");
                    if story.begun.get().is_none() {
                        story.begun.set(Some(Instant::now()));
                    }
                    return;
                }
                if let Some(id) = handler.take() {
                    clock.disconnect(id);
                }
                pending.set(pending.get().saturating_sub(1));
                if pending.get() == 0 && shown.get().is_none() {
                    shown.set(Some(Instant::now()));
                    glib::spawn_future_local(async move {
                        if animate {
                            glib::timeout_future(FADE_IN).await;
                        }
                        println!("shown");
                    });
                }
            }
        });
        handler.replace(Some(id));
    });
}

pub async fn run(components: &[String]) -> Result<()> {
    gtk::init().map_err(|error| err(format!("Cannot show the reload splash: {error}")))?;
    if !gtk4_layer_shell::is_supported() {
        return Err(err("The reload splash requires layer-shell support"));
    }
    let display = gdk::Display::default().ok_or_else(|| err("No display for the reload splash"))?;
    let style = gtk::CssProvider::new();
    style.load_from_string(STYLE);
    gtk::style_context_add_provider_for_display(
        &display,
        &style,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let animate = gtk::Settings::for_display(&display).is_gtk_enable_animations();
    let chips: Rc<Vec<_>> = Rc::new(
        reload::CHIPS
            .into_iter()
            .filter(|(name, _)| components.iter().any(|component| component == name))
            .collect(),
    );
    let monitors: Vec<gdk::Monitor> = display
        .monitors()
        .iter::<gdk::Monitor>()
        .flatten()
        .collect();
    let story = Rc::new(Story::default());
    let pending = Rc::new(Cell::new(monitors.len()));
    let shown = Rc::new(Cell::new(None));
    if monitors.is_empty() {
        shown.set(Some(Instant::now()));
        println!("shown");
    }
    let mut views = Vec::new();
    for monitor in &monitors {
        let (window, view) = view(monitor, &chips, &story, animate);
        shown_when_painted(
            &window,
            view.backdrop.clone(),
            pending.clone(),
            shown.clone(),
            story.clone(),
            animate,
        );
        window.present();
        views.push(view);
    }
    let views = Rc::new(views);
    let (finish, finished) = oneshot::channel();
    let finish = Rc::new(RefCell::new(Some(finish)));
    let input = gio::DataInputStream::new(&gio_unix::InputStream::take_fd(
        std::io::stdin()
            .as_fd()
            .try_clone_to_owned()
            .context("standard input")?,
    ));
    glib::spawn_future_local({
        let (views, finish, story, chips) =
            (views.clone(), finish.clone(), story.clone(), chips.clone());
        async move {
            while let Ok(Some(line)) = input.read_line_utf8_future(glib::Priority::DEFAULT).await {
                let Some((name, ready)) = reload::parse(&line) else {
                    continue;
                };
                let Some((name, _)) = chips.iter().find(|(chip, _)| *chip == name) else {
                    continue;
                };
                if story.done.borrow().iter().any(|(done, ..)| done == name) {
                    continue;
                }
                story.done.borrow_mut().push((name, ready, story.now()));
                if !animate {
                    for view in views.iter() {
                        view.status.set_markup(&status(&chips, &story, false));
                    }
                }
            }
            if let Some(finish) = finish.take() {
                let _ = finish.send(());
            }
        }
    });
    glib::spawn_future_local(async move {
        glib::timeout_future(WATCHDOG).await;
        if let Some(finish) = finish.take() {
            let _ = finish.send(());
        }
    });
    let _ = finished.await;
    let ready = story.now();
    story.ready.set(Some(ready));
    if animate && story.begun.get().is_some() {
        glib::timeout_future(Duration::from_secs_f64(critter::end(ready) - ready)).await;
    } else if let Some(shown) = shown.get() {
        glib::timeout_future(MIN_VISIBLE.saturating_sub(shown.elapsed())).await;
    }
    story.left.set(Some(story.now()));
    for view in views.iter() {
        view.backdrop.remove_css_class("visible");
        view.backdrop.add_css_class("leaving");
    }
    if animate {
        glib::timeout_future(FADE_OUT).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use gtk::prelude::*;
    use std::{
        io::{BufRead, BufReader, Write},
        path::PathBuf,
        process::{Command, Stdio},
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    fn screenshot(output: &str) -> image::RgbaImage {
        let shot = Command::new("grim")
            .args(["-o", output, "-"])
            .output()
            .expect("grim is required");
        assert!(shot.status.success(), "{shot:?}");
        image::load_from_memory(&shot.stdout).unwrap().to_rgba8()
    }

    fn pixels(output: &str) -> (Vec<[u8; 3]>, [u8; 3]) {
        let shot = screenshot(output);
        let at = |x: u32, y: u32| {
            let [r, g, b, _] = shot.get_pixel(x, y).0;
            [r, g, b]
        };
        let (x, y) = (shot.width() / 2, shot.height() * 2 / 5);
        let head = (x - 20..=x + 20)
            .flat_map(|x| (y - 20..=y + 20).map(move |y| (x, y)))
            .map(|(x, y)| at(x, y))
            .collect();
        (head, at(shot.width() / 20, shot.height() / 20))
    }

    fn tinted([r, _, b]: [u8; 3]) -> bool {
        i32::from(b) - i32::from(r) > 30
    }

    #[test]
    #[ignore = "requires HYPE_NATIVE_PROTOCOL_TESTS=1, grim and an isolated Wayland compositor with a solid background"]
    fn gtk4_reload_splash_covers_every_output_and_exits_after_input_closes() {
        assert_eq!(
            std::env::var("HYPE_NATIVE_PROTOCOL_TESTS").as_deref(),
            Ok("1")
        );
        let binary = std::env::var_os("HYPE_CONTROL_TEST_BINARY")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/hype-control")
            });
        gtk::init().unwrap();
        let outputs: Vec<String> = gtk::gdk::Display::default()
            .unwrap()
            .monitors()
            .iter::<gtk::gdk::Monitor>()
            .flatten()
            .filter_map(|monitor| monitor.connector().map(String::from))
            .collect();
        assert!(outputs.len() >= 2, "{outputs:?}");
        let deadline = Instant::now() + Duration::from_secs(5);
        let background: Vec<_> = outputs
            .iter()
            .map(|output| {
                loop {
                    let (_, corner) = pixels(output);
                    if tinted(corner) {
                        break corner;
                    }
                    assert!(Instant::now() < deadline, "No solid background on {output}");
                    thread::sleep(Duration::from_millis(50));
                }
            })
            .collect();
        let mut splash = crate::KillOnDrop(
            Command::new(&binary)
                .args([
                    "reload-splash",
                    "bar",
                    "notch",
                    "wallpaper",
                    "notifications",
                ])
                .args(["tray", "idle", "watchers", "polkit", "display"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let stdout = splash.0.stdout.take().unwrap();
        let (sender, shown) = mpsc::channel();
        thread::spawn(move || {
            let mut line = String::new();
            let _ = BufReader::new(stdout).read_line(&mut line);
            let _ = sender.send(line);
        });
        assert_eq!(
            shown.recv_timeout(Duration::from_secs(5)).unwrap(),
            "shown\n"
        );
        for (output, raw) in outputs.iter().zip(&background) {
            let (_, corner) = pixels(output);
            assert!(
                corner[2] + 10 < raw[2],
                "{output}: not dimmed when shown {corner:?} over {raw:?}"
            );
        }
        let mut input = splash.0.stdin.take().unwrap();
        input
            .write_all(b"bar ready\nnotch failed\npolkit ready\n")
            .unwrap();
        thread::sleep(Duration::from_millis(1000));
        for output in &outputs {
            let (head, corner) = pixels(output);
            assert!(
                head.iter().any(|pixel| pixel.iter().all(|&c| c > 180)),
                "{output}: critter missing above the centre"
            );
            assert!(
                corner.iter().all(|&c| c < 8),
                "{output}: backdrop is not opaque black {corner:?}"
            );
        }
        drop(input);
        let closed = Instant::now();
        let status = loop {
            if let Some(status) = splash.0.try_wait().unwrap() {
                break status;
            }
            assert!(
                closed.elapsed() < Duration::from_secs(6),
                "Splash did not exit"
            );
            thread::sleep(Duration::from_millis(20));
        };
        assert!(status.success());
        for (output, raw) in outputs.iter().zip(&background) {
            assert_eq!(pixels(output).1, *raw, "{output} still covered");
        }
    }
}
