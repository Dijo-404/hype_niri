use crate::{Context, Result, err, reload};
use futures_channel::oneshot;
use gtk::{cairo, gdk, gio, glib, prelude::*};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::{
    cell::{Cell, RefCell},
    f64::consts::{FRAC_PI_2, TAU},
    os::fd::AsFd,
    rc::Rc,
    time::{Duration, Instant},
};

const FADE_IN: Duration = Duration::from_millis(180);
const FADE_OUT: Duration = Duration::from_millis(280);
const MIN_VISIBLE: Duration = Duration::from_millis(600);
const WATCHDOG: Duration = Duration::from_secs(reload::DEADLINE.as_secs() + 2);

const STYLE: &str = r#"
window.hype-reload {
  background: transparent;
  color: #ffffff;
  font-family: "Roboto", sans-serif;
  font-size: 12.6px;
  font-weight: 500;
}
.hype-reload .backdrop {
  background-color: rgba(0, 0, 0, 0.35);
  opacity: 0;
  transition: opacity 180ms cubic-bezier(0.32, 0.72, 0, 1);
}
.hype-reload .backdrop.visible {
  opacity: 1;
}
.hype-reload .backdrop.leaving {
  transition: opacity 280ms cubic-bezier(0.4, 0, 1, 1);
}
.hype-reload .card {
  background-color: rgba(18, 18, 18, 0.94);
  border-radius: 22px;
  box-shadow:
    inset 0 1px 0 rgba(255, 255, 255, 0.12),
    inset 0 0 0 1px rgba(255, 255, 255, 0.08),
    0 16px 40px rgba(0, 0, 0, 0.45);
  margin: 0 16px;
  padding: 24px 26px 20px;
}
.hype-reload .mark {
  margin-top: 14px;
  font-size: 18.9px;
  font-weight: 700;
}
.hype-reload .status {
  margin-top: 2px;
  color: #b0b0b0;
}
.hype-reload .chips {
  margin-top: 18px;
}
.hype-reload .chips > flowboxchild {
  padding: 0;
}
.hype-reload .chip {
  background-color: rgba(255, 255, 255, 0.08);
  border-radius: 8px;
  box-shadow:
    inset 0 1px 0 rgba(255, 255, 255, 0.1),
    inset 0 0 0 1px rgba(255, 255, 255, 0.06);
  padding: 3px 9px;
  color: #e0e0e0;
  font-weight: 700;
  transition: color 180ms ease-out;
}
.hype-reload .dot {
  min-width: 6px;
  min-height: 6px;
  border-radius: 999px;
  background-color: rgba(255, 255, 255, 0.22);
  transition: background-color 180ms ease-out;
}
.hype-reload .chip.ready .dot {
  background-color: #98c379;
}
.hype-reload .chip.failed {
  color: #b0b0b0;
}
.hype-reload .chip.failed .dot {
  background-color: #e06c75;
}
"#;

struct View {
    backdrop: gtk::Box,
    ring: gtk::DrawingArea,
    chips: Vec<(&'static str, gtk::Box)>,
}

fn ring(target: Rc<Cell<f64>>, animate: bool) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::new();
    area.set_content_width(44);
    area.set_content_height(44);
    area.set_halign(gtk::Align::Center);
    let drawn = Rc::new(Cell::new(0.0));
    let spin = Rc::new(Cell::new(0.0));
    area.set_draw_func({
        let (target, drawn, spin) = (target.clone(), drawn.clone(), spin.clone());
        move |_, cr, width, height| {
            let (x, y) = (f64::from(width) / 2.0, f64::from(height) / 2.0);
            let radius = x.min(y) - 2.0;
            let progress = if animate { drawn.get() } else { target.get() };
            cr.set_line_width(3.0);
            cr.set_line_cap(cairo::LineCap::Round);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.14);
            cr.arc(x, y, radius, 0.0, TAU);
            let _ = cr.stroke();
            let start = spin.get() - FRAC_PI_2;
            cr.set_source_rgb(0.878, 0.878, 0.878);
            cr.arc(x, y, radius, start, start + TAU * (0.16 + 0.84 * progress));
            let _ = cr.stroke();
        }
    });
    if animate {
        let last = Cell::new(None);
        area.add_tick_callback(move |area, clock| {
            let now = clock.frame_time();
            let frames = last
                .replace(Some(now))
                .map_or(1.0, |then| (now - then) as f64 / 16_667.0);
            drawn.set(drawn.get() + (target.get() - drawn.get()) * (1.0 - 0.84_f64.powf(frames)));
            spin.set(now as f64 / 1_000_000.0 * TAU / 1.2);
            area.queue_draw();
            glib::ControlFlow::Continue
        });
    }
    area
}

fn chip(label: &str) -> gtk::Box {
    let chip = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    chip.add_css_class("chip");
    chip.set_halign(gtk::Align::Center);
    let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    dot.add_css_class("dot");
    dot.set_valign(gtk::Align::Center);
    chip.append(&dot);
    chip.append(&gtk::Label::new(Some(label)));
    chip
}

fn view(
    monitor: &gdk::Monitor,
    chips: &[(&'static str, &'static str)],
    target: &Rc<Cell<f64>>,
    animate: bool,
) -> (gtk::Window, View) {
    let window = gtk::Window::new();
    window.add_css_class("hype-reload");
    window.set_decorated(false);
    window.init_layer_shell();
    window.set_namespace(Some("hype-reload"));
    window.set_monitor(Some(monitor));
    let area = monitor.geometry();
    window.set_default_size(area.width(), area.height());
    window.set_layer(Layer::Overlay);
    for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
        window.set_anchor(edge, true);
    }
    window.set_exclusive_zone(-1);
    window.set_keyboard_mode(KeyboardMode::None);
    let backdrop = gtk::Box::new(gtk::Orientation::Vertical, 0);
    backdrop.add_css_class("backdrop");
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("card");
    card.set_halign(gtk::Align::Center);
    card.set_valign(gtk::Align::Center);
    card.set_vexpand(true);
    let ring = ring(target.clone(), animate);
    card.append(&ring);
    for (text, class) in [("Hype", "mark"), ("Reloading desktop", "status")] {
        let label = gtk::Label::new(Some(text));
        label.add_css_class(class);
        card.append(&label);
    }
    let row = gtk::FlowBox::new();
    row.add_css_class("chips");
    row.set_halign(gtk::Align::Center);
    row.set_selection_mode(gtk::SelectionMode::None);
    row.set_column_spacing(6);
    row.set_row_spacing(6);
    row.set_max_children_per_line(reload::CHIPS.len() as u32);
    let chips = chips
        .iter()
        .map(|(name, label)| {
            let chip = chip(label);
            row.append(&chip);
            (*name, chip)
        })
        .collect();
    card.append(&row);
    backdrop.append(&card);
    window.set_child(Some(&backdrop));
    (
        window,
        View {
            backdrop,
            ring,
            chips,
        },
    )
}

fn shown_when_painted(
    window: &gtk::Window,
    backdrop: gtk::Box,
    pending: Rc<Cell<usize>>,
    shown: Rc<Cell<Option<Instant>>>,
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
        let (backdrop, pending, shown) = (backdrop.clone(), pending.clone(), shown.clone());
        let id = clock.connect_after_paint({
            let handler = handler.clone();
            move |clock| {
                if backdrop.has_css_class("leaving") {
                    return;
                }
                if !backdrop.has_css_class("visible") {
                    backdrop.add_css_class("visible");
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
    let chips: Vec<_> = reload::CHIPS
        .into_iter()
        .filter(|(name, _)| components.iter().any(|component| component == name))
        .collect();
    let monitors: Vec<gdk::Monitor> = display
        .monitors()
        .iter::<gdk::Monitor>()
        .flatten()
        .collect();
    let target = Rc::new(Cell::new(0.0));
    let pending = Rc::new(Cell::new(monitors.len()));
    let shown = Rc::new(Cell::new(None));
    if monitors.is_empty() {
        shown.set(Some(Instant::now()));
        println!("shown");
    }
    let mut views = Vec::new();
    for monitor in &monitors {
        let (window, view) = view(monitor, &chips, &target, animate);
        shown_when_painted(
            &window,
            view.backdrop.clone(),
            pending.clone(),
            shown.clone(),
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
        let (views, finish) = (views.clone(), finish.clone());
        async move {
            let mut done = Vec::new();
            while let Ok(Some(line)) = input.read_line_utf8_future(glib::Priority::DEFAULT).await {
                let Some((name, ready)) = reload::parse(&line) else {
                    continue;
                };
                let Some((name, _)) = chips.iter().find(|(chip, _)| *chip == name) else {
                    continue;
                };
                if done.contains(name) {
                    continue;
                }
                done.push(*name);
                target.set(done.len() as f64 / chips.len() as f64);
                for view in views.iter() {
                    for (_, chip) in view.chips.iter().filter(|(chip, _)| chip == name) {
                        chip.add_css_class(if ready { "ready" } else { "failed" });
                    }
                    view.ring.queue_draw();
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
    if let Some(shown) = shown.get() {
        glib::timeout_future(MIN_VISIBLE.saturating_sub(shown.elapsed())).await;
    }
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
        let (x, y) = (shot.width() / 2, shot.height() / 2);
        let centre = (x - 20..=x + 20)
            .flat_map(|x| (y - 20..=y + 20).map(move |y| (x, y)))
            .map(|(x, y)| at(x, y))
            .collect();
        (centre, at(shot.width() / 20, shot.height() / 20))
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
        thread::sleep(Duration::from_millis(500));
        for (output, raw) in outputs.iter().zip(&background) {
            let (center, corner) = pixels(output);
            assert!(
                center.iter().all(|&pixel| !tinted(pixel))
                    && center.iter().any(|pixel| pixel.iter().all(|&c| c < 40)),
                "{output}: card missing at the centre"
            );
            assert!(
                tinted(corner) && corner[2] + 10 < raw[2] && corner[2] > raw[2] / 3,
                "{output}: backdrop is not a translucent dim {corner:?} over {raw:?}"
            );
        }
        drop(input);
        let closed = Instant::now();
        let status = loop {
            if let Some(status) = splash.0.try_wait().unwrap() {
                break status;
            }
            assert!(
                closed.elapsed() < Duration::from_secs(3),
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
