use crate::{Result, err};
use gtk::{gio, glib, prelude::*};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

pub const LOGIN: &str = "org.freedesktop.login1";
pub const LOGIN_MANAGER: &str = "org.freedesktop.login1.Manager";
pub const LOGIN_PATH: &str = "/org/freedesktop/login1";
pub const SYSTEMD: &str = "org.freedesktop.systemd1";
pub const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
pub const SYSTEMD_MANAGER: &str = "org.freedesktop.systemd1.Manager";
pub type Properties = HashMap<String, glib::Variant>;

pub async fn system() -> Result<gio::DBusConnection> {
    Ok(gio::bus_get_future(gio::BusType::System).await?)
}
pub async fn session() -> Result<gio::DBusConnection> {
    Ok(gio::bus_get_future(gio::BusType::Session).await?)
}
pub async fn call(
    connection: &gio::DBusConnection,
    destination: &str,
    path: &str,
    interface: &str,
    method: &str,
    args: Option<&glib::Variant>,
    timeout_ms: i32,
) -> Result<glib::Variant> {
    Ok(connection
        .call_future(
            Some(destination),
            path,
            interface,
            method,
            args,
            None,
            gio::DBusCallFlags::NONE,
            timeout_ms,
        )
        .await?)
}
pub fn remote_error(error: &(dyn std::error::Error + 'static)) -> Option<String> {
    error
        .downcast_ref::<glib::Error>()
        .and_then(gio::DBusError::remote_error)
        .map(String::from)
}
pub async fn property<T: glib::variant::FromVariant>(
    connection: &gio::DBusConnection,
    destination: &str,
    path: &str,
    interface: &str,
    property: &str,
) -> Result<T> {
    let reply = call(
        connection,
        destination,
        path,
        "org.freedesktop.DBus.Properties",
        "Get",
        Some(&(interface, property).to_variant()),
        5000,
    )
    .await?;
    let (value,) = reply
        .get::<(glib::Variant,)>()
        .ok_or_else(|| err("Invalid D-Bus property reply"))?;
    value
        .get::<T>()
        .ok_or_else(|| err(format!("Invalid D-Bus property type: {property}")))
}
pub async fn set_property(
    connection: &gio::DBusConnection,
    destination: &str,
    path: &str,
    interface: &str,
    property: &str,
    value: &glib::Variant,
) -> Result<()> {
    call(
        connection,
        destination,
        path,
        "org.freedesktop.DBus.Properties",
        "Set",
        Some(&(interface, property, value.clone()).to_variant()),
        5000,
    )
    .await?;
    Ok(())
}
async fn unit_path(
    connection: &gio::DBusConnection,
    unit: &str,
) -> Result<glib::variant::ObjectPath> {
    call(
        connection,
        SYSTEMD,
        SYSTEMD_PATH,
        SYSTEMD_MANAGER,
        "LoadUnit",
        Some(&(unit,).to_variant()),
        5000,
    )
    .await?
    .get::<(glib::variant::ObjectPath,)>()
    .map(|v| v.0)
    .ok_or_else(|| err("Invalid systemd unit path"))
}
async fn active_state(connection: &gio::DBusConnection, path: &str) -> Result<String> {
    property(
        connection,
        SYSTEMD,
        path,
        "org.freedesktop.systemd1.Unit",
        "ActiveState",
    )
    .await
}
pub async fn unit_state(connection: &gio::DBusConnection, unit: &str) -> Result<String> {
    active_state(connection, unit_path(connection, unit).await?.as_str()).await
}
pub async fn unit_change(
    connection: &gio::DBusConnection,
    unit: &str,
    start: bool,
    timeout: Duration,
) -> Result<String> {
    let path = unit_path(connection, unit).await?;
    // A failed unit keeps reporting "failed" until systemd runs the new start job.
    if start && active_state(connection, path.as_str()).await? == "failed" {
        call(
            connection,
            SYSTEMD,
            SYSTEMD_PATH,
            SYSTEMD_MANAGER,
            "ResetFailedUnit",
            Some(&(unit,).to_variant()),
            5000,
        )
        .await?;
    }
    call(
        connection,
        SYSTEMD,
        SYSTEMD_PATH,
        SYSTEMD_MANAGER,
        if start { "StartUnit" } else { "StopUnit" },
        Some(&(unit, "replace").to_variant()),
        5000,
    )
    .await?;
    let deadline = Instant::now() + timeout;
    loop {
        let state = active_state(connection, path.as_str()).await?;
        if state == if start { "active" } else { "inactive" }
            || state == "failed"
            || Instant::now() >= deadline
        {
            return Ok(state);
        }
        glib::timeout_future(Duration::from_millis(200)).await;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, os::unix::net::UnixStream, rc::Rc};

    async fn peers() -> (gio::DBusConnection, gio::DBusConnection) {
        let (server, client) = UnixStream::pair().unwrap();
        let stream = |socket: UnixStream| {
            gio::Socket::from_fd(socket.into())
                .unwrap()
                .connection_factory_create_connection()
        };
        let guid = gio::dbus_generate_guid();
        let server = glib::spawn_future_local(gio::DBusConnection::new_future(
            &stream(server),
            Some(&guid),
            gio::DBusConnectionFlags::AUTHENTICATION_SERVER
                | gio::DBusConnectionFlags::DELAY_MESSAGE_PROCESSING,
            None,
        ));
        let client = gio::DBusConnection::new_future(
            &stream(client),
            None,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT,
            None,
        )
        .await
        .unwrap();
        (server.await.unwrap().unwrap(), client)
    }

    #[test]
    fn starting_a_failed_unit_waits_for_the_new_job() {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                context.block_on(async {
                    let (server, client) = peers().await;
                    let xml = gio::DBusNodeInfo::for_xml(
                        r#"<node>
                          <interface name="org.freedesktop.systemd1.Manager">
                            <method name="LoadUnit"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
                            <method name="ResetFailedUnit"><arg type="s" direction="in"/></method>
                            <method name="StartUnit"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
                          </interface>
                          <interface name="org.freedesktop.systemd1.Unit">
                            <property name="ActiveState" type="s" access="read"/>
                          </interface>
                        </node>"#,
                    )
                    .unwrap();
                    let unit = "/org/freedesktop/systemd1/unit/demo_2eservice";
                    // PID 1 runs the queued job only after the client's first state read.
                    let state = Rc::new(RefCell::new(("failed", false)));
                    let manager = state.clone();
                    let _manager = server
                        .register_object(SYSTEMD_PATH, &xml.lookup_interface(SYSTEMD_MANAGER).unwrap())
                        .method_call(move |_, _, _, _, method, _, invocation| match method {
                            "LoadUnit" => invocation.return_value(Some(
                                &(glib::variant::ObjectPath::try_from(unit).unwrap(),).to_variant(),
                            )),
                            "ResetFailedUnit" => {
                                manager.borrow_mut().0 = "inactive";
                                invocation.return_value(None);
                            }
                            "StartUnit" => {
                                manager.borrow_mut().1 = true;
                                invocation.return_value(Some(
                                    &(glib::variant::ObjectPath::try_from(
                                        "/org/freedesktop/systemd1/job/1",
                                    )
                                    .unwrap(),)
                                        .to_variant(),
                                ));
                            }
                            _ => panic!("Unexpected manager method {method}"),
                        })
                        .build()
                        .unwrap();
                    let reads = state.clone();
                    let _unit = server
                        .register_object(
                            unit,
                            &xml.lookup_interface("org.freedesktop.systemd1.Unit").unwrap(),
                        )
                        .property(move |_, _, _, _, _| {
                            let mut state = reads.borrow_mut();
                            let current = state.0;
                            if std::mem::take(&mut state.1) {
                                state.0 = "active";
                            }
                            current.to_variant()
                        })
                        .build()
                        .unwrap();
                    server.start_message_processing();
                    assert_eq!(
                        unit_change(&client, "demo.service", true, Duration::from_secs(5))
                            .await
                            .unwrap(),
                        "active"
                    );
                })
            })
            .unwrap();
    }
}
