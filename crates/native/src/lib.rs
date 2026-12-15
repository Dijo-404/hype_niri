pub mod bus;
pub mod caffeine;
pub mod dialog;
pub mod doctor;
pub mod helpers;
pub mod ipc;
pub mod network;
pub mod notify;
pub mod reload;
pub mod runtime;
pub mod session;
pub mod splash;
pub mod watchers;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub fn err(message: impl Into<String>) -> Box<dyn std::error::Error> {
    std::io::Error::other(message.into()).into()
}
// GLib deadlocks when two threads register or initialize GObject types at the same time.
#[cfg(test)]
pub(crate) static GIO_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());
pub trait Context<T> {
    fn context(self, what: impl std::fmt::Display) -> std::io::Result<T>;
}
impl<T> Context<T> for std::io::Result<T> {
    fn context(self, what: impl std::fmt::Display) -> std::io::Result<T> {
        self.map_err(|error| std::io::Error::new(error.kind(), format!("{what}: {error}")))
    }
}

pub mod controls;

pub mod temperature;

pub mod display;

pub mod wallpaper;

pub mod drives;

pub mod stealth;

pub mod stealth_client;

pub mod media;

pub mod clipboard;
pub mod emoji;
pub mod keyboard;

pub mod launcher;
pub mod scope;
