use crate::{Result, bus};
use gtk::{glib, prelude::*};
use std::collections::HashMap;
/// `id` 0 always shows a new notification; any other id replaces the last one sent with it.
pub async fn send(
    id: u32,
    title: &str,
    body: &str,
    progress: Option<i32>,
    category: &str,
) -> Result<()> {
    let connection = bus::session().await?;
    bus::call(
        &connection,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        "Notify",
        Some(&request(id, title, body, progress, category)),
        1500,
    )
    .await?;
    Ok(())
}
fn request(
    id: u32,
    title: &str,
    body: &str,
    progress: Option<i32>,
    category: &str,
) -> glib::Variant {
    let mut hints = HashMap::<String, glib::Variant>::new();
    // Servers honour replaces_id only for ids they issued, so replacement goes through the tag.
    if id != 0 {
        hints.insert(
            "x-canonical-private-synchronous".into(),
            format!("hype-niri-{id}").to_variant(),
        );
    }
    if !category.is_empty() {
        hints.insert("category".into(), category.to_variant());
    }
    if let Some(value) = progress {
        hints.insert("value".into(), value.to_variant());
    }
    (
        "hype-niri",
        0_u32,
        "",
        title,
        body,
        Vec::<String>::new(),
        hints,
        -1_i32,
    )
        .to_variant()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replacement_uses_a_per_id_tag_and_never_a_server_id() {
        let hints = |id, category| {
            let message = request(id, "title", "", Some(5), category);
            assert_eq!(message.child_value(1).get::<u32>(), Some(0));
            message
                .child_value(6)
                .get::<HashMap<String, glib::Variant>>()
                .unwrap()
        };
        let osd = hints(2003, "");
        assert_eq!(
            osd["x-canonical-private-synchronous"].str(),
            Some("hype-niri-2003")
        );
        assert!(!osd.contains_key("category"));
        assert_eq!(osd["value"].get::<i32>(), Some(5));
        let error = hints(0, "drives");
        assert!(!error.contains_key("x-canonical-private-synchronous"));
        assert_eq!(error["category"].str(), Some("drives"));
    }
}
