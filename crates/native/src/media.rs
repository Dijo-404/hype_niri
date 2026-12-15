//! Media-key control over MPRIS, without a playerctl subprocess.
use crate::{
    Result,
    bus::{self, Properties},
    err,
};
use gtk::{glib, prelude::*};

#[path = "mpris.rs"]
pub mod mpris;

const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PATH: &str = "/org/mpris/MediaPlayer2";

pub async fn run(args: &[String]) -> Result<()> {
    let method = match args {
        [action] if action == "play-pause" => "PlayPause",
        [action] if action == "next" => "Next",
        [action] if action == "previous" => "Previous",
        _ => return Err(err("Usage: hype-control media {play-pause|next|previous}")),
    };
    let connection = bus::session().await?;
    let names = bus::call(
        &connection,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "ListNames",
        None,
        1500,
    )
    .await?
    .get::<(Vec<String>,)>()
    .ok_or_else(|| err("Invalid D-Bus player list"))?
    .0;
    let mut names: Vec<_> = names
        .into_iter()
        .filter(|name| name.starts_with("org.mpris.MediaPlayer2."))
        .collect();
    names.sort();
    // Ask every player at once so one hung player costs its timeout only once.
    let replies: Vec<_> = names
        .into_iter()
        .take(64)
        .map(|name| {
            let connection = connection.clone();
            glib::spawn_future_local(async move {
                let reply = bus::call(
                    &connection,
                    &name,
                    PATH,
                    "org.freedesktop.DBus.Properties",
                    "GetAll",
                    Some(&(PLAYER,).to_variant()),
                    1000,
                )
                .await;
                (name, reply)
            })
        })
        .collect();
    let mut candidates = Vec::new();
    for reply in replies {
        // A player may quit between discovery, property reads and the final action.
        let Ok((name, Ok(reply))) = reply.await else {
            continue;
        };
        if let Some((properties,)) = reply.get::<(Properties,)>()
            && let Some(rank) = mpris::priority(|key| properties.get(key).cloned(), method)
        {
            candidates.push((rank, name));
        }
    }
    candidates.sort();
    for (_, name) in candidates {
        if bus::call(&connection, &name, PATH, PLAYER, method, None, 1500)
            .await
            .is_ok()
        {
            return Ok(());
        }
    }
    // No live capable player is normal when a media key is pressed on an idle desktop.
    Ok(())
}
