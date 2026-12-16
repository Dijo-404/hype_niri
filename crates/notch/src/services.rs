use gtk::{gio, glib, prelude::*};
use hype_desktop::controls::{backlight, pulse::Pulse};
use libpulse_binding::volume::Volume;
use std::{
    cell::RefCell,
    path::Path,
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Backlight {
    pub light: backlight::Backlight,
    pub percent: f64,
}

fn brightness_value(percent: f64, maximum: u32) -> u32 {
    ((percent.clamp(1.0, 100.0) / 100.0 * f64::from(maximum)).round() as u32)
        .clamp(1, maximum.max(1))
}
pub(crate) fn read_backlight(root: &Path) -> Result<Backlight> {
    let light = backlight::find(root).ok_or("No backlight device")?;
    let percent = (f64::from(light.current) * 100.0 / f64::from(light.maximum)).clamp(1.0, 100.0);
    Ok(Backlight { light, percent })
}
pub(crate) async fn set_brightness(device: &Backlight, percent: f64) -> Result<()> {
    let value = brightness_value(percent, device.light.maximum);
    backlight::write(&device.light, value)
        .await
        .map_err(|e| e.to_string())
}
const WEATHER_URL: &str = "https://wttr.in/?format=%C|%t|%f|%h|%l";

pub(crate) async fn weather() -> Result<crate::model::Weather> {
    let process = gio::Subprocess::newv(
        &["curl", "-fsS", "--max-time", "15", WEATHER_URL].map(std::ffi::OsStr::new),
        gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE,
    )
    .map_err(|e| e.to_string())?;
    let (stdout, stderr) = process
        .communicate_utf8_future(None)
        .await
        .map_err(|e| e.to_string())?;
    if !process.is_successful() {
        return Err(stderr.map_or_else(|| "Weather request failed".into(), |e| e.trim().into()));
    }
    let text = stdout.unwrap_or_default();
    let text = &text[..text.floor_char_boundary(16384)];
    crate::model::Weather::parse(text).ok_or_else(|| "Invalid weather response".into())
}

const AUDIO_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Default)]
pub(crate) struct Audio(Rc<RefCell<Option<mpsc::Sender<VolumeRequest>>>>);

struct VolumeRequest {
    set: Option<f64>,
    reply: Option<gio::GioFutureResult<Result<(f64, bool)>>>,
}

impl VolumeRequest {
    fn resolve(&mut self, result: Result<(f64, bool)>) {
        if let Some(reply) = self.reply.take() {
            reply.resolve(result);
        }
    }
}

impl Drop for VolumeRequest {
    fn drop(&mut self) {
        self.resolve(Err("Audio worker stopped".into()));
    }
}

impl Audio {
    pub(crate) async fn volume(&self, set: Option<f64>) -> Result<(f64, bool)> {
        gio::GioFuture::new(self, move |audio, _, reply| {
            let mut request = VolumeRequest {
                set,
                reply: Some(reply),
            };
            let mut worker = audio.0.borrow_mut();
            if worker.is_none() {
                let (sender, requests) = mpsc::channel();
                if let Err(error) = std::thread::Builder::new()
                    .name("notch-audio".into())
                    .spawn(move || serve(requests))
                {
                    request.resolve(Err(format!("Could not start audio worker: {error}")));
                    return;
                }
                *worker = Some(sender);
            }
            if worker.as_ref().unwrap().send(request).is_err() {
                *worker = None;
            }
        })
        .await
    }
}

fn serve(requests: mpsc::Receiver<VolumeRequest>) {
    let mut connection: Option<Pulse> = None;
    for mut request in requests {
        let deadline = Instant::now() + AUDIO_TIMEOUT;
        // Process any disconnect that arrived while the worker was idle.
        if connection.as_mut().is_some_and(|pulse| !pulse.alive()) {
            connection = None;
        }
        let pulse = match connection.as_mut() {
            Some(pulse) => {
                pulse.deadline = deadline;
                pulse
            }
            None => match Pulse::connect("Niri Notch", deadline) {
                Ok(pulse) => connection.insert(pulse),
                Err(error) => {
                    request.resolve(Err(error.to_string()));
                    continue;
                }
            },
        };
        let result = volume(pulse, request.set).map_err(|e| e.to_string());
        if result.is_err() {
            connection = None;
        }
        request.resolve(result);
    }
}

fn volume(pulse: &mut Pulse, set: Option<f64>) -> std::io::Result<(f64, bool)> {
    let mut sink = pulse.read(false)?;
    let Some(value) = set else {
        let percent = f64::from(sink.channels.max().0) / f64::from(Volume::NORMAL.0) * 100.0;
        return Ok((percent.clamp(0.0, 100.0), sink.muted));
    };
    let percent = value.clamp(0.0, 100.0);
    sink.channels.scale(Volume(
        (percent / 100.0 * f64::from(Volume::NORMAL.0)).round() as u32,
    ));
    pulse.set_sink_volume(sink.index, &sink.channels)?;
    Ok((percent, sink.muted))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Media {
    pub name: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub can_play: bool,
    pub can_pause: bool,
    pub can_previous: bool,
    pub can_next: bool,
}
impl Media {
    pub(crate) fn from_proxy(proxy: &gio::DBusProxy) -> Self {
        let boolean = |key| {
            proxy
                .cached_property(key)
                .and_then(|v| v.get::<bool>())
                .unwrap_or(false)
        };
        let metadata = proxy
            .cached_property("Metadata")
            .and_then(|v| v.get::<std::collections::HashMap<String, glib::Variant>>())
            .unwrap_or_default();
        let name = proxy
            .name()
            .unwrap_or_default()
            .trim_start_matches("org.mpris.MediaPlayer2.")
            .to_string();
        let title = metadata
            .get("xesam:title")
            .and_then(|v| v.str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&name)
            .to_string();
        let artist = metadata
            .get("xesam:artist")
            .and_then(|v| v.get::<Vec<String>>())
            .unwrap_or_default()
            .join(", ");
        Self {
            name,
            title,
            artist,
            playing: proxy
                .cached_property("PlaybackStatus")
                .and_then(|v| v.str().map(|s| s == "Playing"))
                .unwrap_or(false),
            can_play: boolean("CanPlay"),
            can_pause: boolean("CanPause"),
            can_previous: boolean("CanGoPrevious"),
            can_next: boolean("CanGoNext"),
        }
    }
    pub(crate) fn active(&self) -> bool {
        self.playing || self.can_play || self.can_pause
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn backlight_percent_and_written_value_stay_in_range() {
        let root = tempfile::tempdir().unwrap();
        let panel = root.path().join("panel");
        fs::create_dir(&panel).unwrap();
        fs::write(panel.join("max_brightness"), "400").unwrap();
        fs::write(panel.join("brightness"), "208").unwrap();
        assert_eq!(read_backlight(root.path()).unwrap().percent, 52.0);
        assert_eq!(brightness_value(0.0, 400), 4);
        assert_eq!(brightness_value(52.0, 400), 208);
        assert_eq!(brightness_value(200.0, 400), 400);
    }

    #[test]
    fn audio_worker_disconnect_resolves_request_and_clears_sender() {
        let (sender, requests) = mpsc::channel();
        drop(requests);
        let audio = Audio(Rc::new(RefCell::new(Some(sender))));
        assert_eq!(
            glib::MainContext::new().block_on(audio.volume(None)),
            Err("Audio worker stopped".into())
        );
        assert!(audio.0.borrow().is_none());
    }
}
