use crate::{Result, err};
use gtk::{gio, glib, prelude::*};
use std::{collections::HashMap, time::Duration};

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
) -> Result<Option<glib::variant::ObjectPath>> {
    match call(
        connection,
        SYSTEMD,
        SYSTEMD_PATH,
        SYSTEMD_MANAGER,
        "GetUnit",
        Some(&(unit,).to_variant()),
        5000,
    )
    .await
    {
        Ok(reply) => reply
            .get::<(glib::variant::ObjectPath,)>()
            .map(|v| Some(v.0))
            .ok_or_else(|| err("Invalid systemd unit path")),
        Err(error)
            if remote_error(&*error).as_deref() == Some("org.freedesktop.systemd1.NoSuchUnit") =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}
pub async fn unit_state(connection: &gio::DBusConnection, unit: &str) -> Result<String> {
    let Some(path) = unit_path(connection, unit).await? else {
        return Ok("inactive".into());
    };
    property(
        connection,
        SYSTEMD,
        path.as_str(),
        "org.freedesktop.systemd1.Unit",
        "ActiveState",
    )
    .await
}
pub async fn unit_change(
    connection: &gio::DBusConnection,
    unit: &str,
    start: bool,
    timeout: Duration,
) -> Result<String> {
    let manager = async |method: &str, args: Option<&glib::Variant>| {
        call(
            connection,
            SYSTEMD,
            SYSTEMD_PATH,
            SYSTEMD_MANAGER,
            method,
            args,
            5000,
        )
        .await
    };
    if start && unit_state(connection, unit).await? == "failed" {
        manager("ResetFailedUnit", Some(&(unit,).to_variant())).await?;
    }
    let (sender, mut removed) = futures_channel::mpsc::unbounded();
    let _subscription = connection.subscribe_to_signal(
        connection.unique_name().map(|_| SYSTEMD),
        Some(SYSTEMD_MANAGER),
        Some("JobRemoved"),
        Some(SYSTEMD_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            if let Some((_, job, _, _)) =
                signal
                    .parameters
                    .get::<(u32, glib::variant::ObjectPath, String, String)>()
            {
                let _ = sender.unbounded_send(job);
            }
        },
    );
    if let Err(error) = manager("Subscribe", None).await
        && remote_error(&*error).as_deref() != Some("org.freedesktop.systemd1.AlreadySubscribed")
    {
        return Err(error);
    }
    let job = manager(
        if start { "StartUnit" } else { "StopUnit" },
        Some(&(unit, "replace").to_variant()),
    )
    .await?
    .get::<(glib::variant::ObjectPath,)>()
    .ok_or_else(|| err("Invalid systemd job path"))?
    .0;
    let _ = glib::future_with_timeout(timeout, async {
        while removed.recv().await.is_ok_and(|removed| removed != job) {}
    })
    .await;
    unit_state(connection, unit).await
}
#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::{cell::RefCell, os::unix::net::UnixStream, rc::Rc};

    pub(crate) async fn peers() -> (gio::DBusConnection, gio::DBusConnection) {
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
        let server = server.await.unwrap().unwrap();
        server.set_exit_on_close(false);
        client.set_exit_on_close(false);
        (server, client)
    }

    #[derive(Default)]
    pub(crate) struct Units {
        pub(crate) states: HashMap<String, String>,
        pub(crate) finish: HashMap<(String, bool), String>,
        pub(crate) calls: Vec<String>,
        pub(crate) reads: usize,
        subscribed: bool,
        jobs: u32,
    }

    pub(crate) struct Systemd {
        pub(crate) client: gio::DBusConnection,
        pub(crate) units: Rc<RefCell<Units>>,
        server: gio::DBusConnection,
        registrations: Vec<gio::RegistrationId>,
    }

    impl Drop for Systemd {
        fn drop(&mut self) {
            for registration in self.registrations.drain(..) {
                let _ = self.server.unregister_object(registration);
            }
        }
    }

    pub(crate) async fn systemd(units: &[(&str, &str)]) -> Systemd {
        let (server, client) = peers().await;
        let xml = gio::DBusNodeInfo::for_xml(
            r#"<node>
              <interface name="org.freedesktop.systemd1.Manager">
                <method name="GetUnit"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
                <method name="ResetFailedUnit"><arg type="s" direction="in"/></method>
                <method name="Subscribe"/>
                <method name="StartUnit"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
                <method name="StopUnit"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
                <signal name="JobRemoved"><arg type="u"/><arg type="o"/><arg type="s"/><arg type="s"/></signal>
              </interface>
              <interface name="org.freedesktop.systemd1.Unit">
                <property name="ActiveState" type="s" access="read"/>
              </interface>
            </node>"#,
        )
        .unwrap();
        let state = Rc::new(RefCell::new(Units {
            states: units
                .iter()
                .map(|&(unit, state)| (unit.into(), state.into()))
                .collect(),
            ..Default::default()
        }));
        let path = |index: usize| format!("/org/freedesktop/systemd1/unit/{index}");
        let names: Vec<String> = units.iter().map(|&(unit, _)| unit.into()).collect();
        let mut registrations = Vec::new();
        for (index, unit) in names.iter().cloned().enumerate() {
            let state = state.clone();
            registrations.push(
                server
                    .register_object(
                        &path(index),
                        &xml.lookup_interface("org.freedesktop.systemd1.Unit")
                            .unwrap(),
                    )
                    .property(move |_, _, _, _, _| {
                        let mut units = state.borrow_mut();
                        units.reads += 1;
                        units.states[&unit].to_variant()
                    })
                    .build()
                    .unwrap(),
            );
        }
        let manager = state.clone();
        registrations.push(
            server
                .register_object(
                    SYSTEMD_PATH,
                    &xml.lookup_interface(SYSTEMD_MANAGER).unwrap(),
                )
                .method_call(move |connection, _, _, _, method, args, invocation| {
                    let unit = args.try_child_get::<String>(0).ok().flatten();
                    let mut units = manager.borrow_mut();
                    units.calls.push(
                        format!("{method} {}", unit.as_deref().unwrap_or(""))
                            .trim()
                            .into(),
                    );
                    let index = unit
                        .as_ref()
                        .and_then(|unit| names.iter().position(|name| name == unit));
                    match (method, index, unit) {
                        ("Subscribe", ..) => {
                            units.subscribed = true;
                            invocation.return_value(None);
                        }
                        ("GetUnit", Some(index), _) => invocation.return_value(Some(
                            &(glib::variant::ObjectPath::try_from(path(index)).unwrap(),)
                                .to_variant(),
                        )),
                        ("ResetFailedUnit", Some(_), Some(unit)) => {
                            if units.states[&unit] == "failed" {
                                units.states.insert(unit, "inactive".into());
                            }
                            invocation.return_value(None);
                        }
                        ("StartUnit" | "StopUnit", Some(_), Some(unit)) => {
                            let start = method == "StartUnit";
                            units.jobs += 1;
                            let job = format!("/org/freedesktop/systemd1/job/{}", units.jobs);
                            let pending = if start { "activating" } else { "deactivating" };
                            let finish = units
                                .finish
                                .get(&(unit.clone(), start))
                                .cloned()
                                .unwrap_or_else(|| {
                                    if start { "active" } else { "inactive" }.into()
                                });
                            units.states.insert(unit.clone(), pending.into());
                            invocation.return_value(Some(
                                &(glib::variant::ObjectPath::try_from(job.as_str()).unwrap(),)
                                    .to_variant(),
                            ));
                            let (connection, manager) = (connection.clone(), manager.clone());
                            let id = units.jobs;
                            glib::spawn_future_local(async move {
                                let removed = |id: u32, job: &str| {
                                    let job = glib::variant::ObjectPath::try_from(job).unwrap();
                                    let signal = gio::DBusMessage::new_signal(
                                        SYSTEMD_PATH,
                                        SYSTEMD_MANAGER,
                                        "JobRemoved",
                                    );
                                    signal.set_sender(Some(SYSTEMD));
                                    signal
                                        .set_body(&(id, job, "other.service", "done").to_variant());
                                    let _ = connection
                                        .send_message(&signal, gio::DBusSendMessageFlags::NONE);
                                };
                                glib::timeout_future(Duration::from_millis(50)).await;
                                removed(0, "/org/freedesktop/systemd1/job/0");
                                glib::timeout_future(Duration::from_millis(50)).await;
                                if manager.borrow().subscribed && finish != pending {
                                    manager.borrow_mut().states.insert(unit, finish);
                                    removed(id, &job);
                                }
                            });
                        }
                        ("GetUnit", ..) => invocation.return_dbus_error(
                            "org.freedesktop.systemd1.NoSuchUnit",
                            "Unit not loaded",
                        ),
                        _ => invocation
                            .return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method),
                    }
                })
                .build()
                .unwrap(),
        );
        server.start_message_processing();
        Systemd {
            client,
            units: state,
            server,
            registrations,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(future: impl std::future::Future<Output = ()>) {
        let _gio = crate::GIO_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        glib::MainContext::new().block_on(future)
    }

    #[test]
    fn unit_change_resets_a_failed_unit_and_waits_for_its_own_job() {
        run(async {
            let systemd = fake::systemd(&[("demo.service", "failed")]).await;
            assert_eq!(
                unit_change(
                    &systemd.client,
                    "demo.service",
                    true,
                    Duration::from_secs(5)
                )
                .await
                .unwrap(),
                "active"
            );
            let units = systemd.units.borrow();
            assert_eq!(
                units.calls,
                [
                    "GetUnit demo.service",
                    "ResetFailedUnit demo.service",
                    "Subscribe",
                    "StartUnit demo.service",
                    "GetUnit demo.service"
                ]
            );
            assert_eq!(units.reads, 2);
        });
    }

    #[test]
    fn unloaded_units_are_inactive_and_unfinished_jobs_time_out() {
        run(async {
            let systemd = fake::systemd(&[("slow.service", "inactive")]).await;
            assert_eq!(
                unit_state(&systemd.client, "missing.service")
                    .await
                    .unwrap(),
                "inactive"
            );
            systemd
                .units
                .borrow_mut()
                .finish
                .insert(("slow.service".into(), true), "activating".into());
            assert_eq!(
                unit_change(
                    &systemd.client,
                    "slow.service",
                    true,
                    Duration::from_millis(200)
                )
                .await
                .unwrap(),
                "activating"
            );
        });
    }
}
