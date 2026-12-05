//! `/kdeglobals`, `/plasmarc`, `/klaunchrc` notifications from `KConfigWatcher` (`org.kde.kconfig.notify.ConfigChanged`).
//!
//! One worker thread owns one blocking connection, registers match rules for the three files, and emits
//! [`Changed`] events with the sorted group names.

use std::collections::HashMap;
use std::thread::{self, JoinHandle};

use zbus::blocking::{fdo::DBusProxy, Connection};
use zbus::message::{Message, Type};
use zbus::MatchRule;

pub const NOTIFY_IFACE: &str = "org.kde.kconfig.notify";
pub const CONFIG_CHANGED: &str = "ConfigChanged";
const SYCOCA_IFACE: &str = "org.kde.KSycoca";
const DATABASE_CHANGED: &str = "notifyDatabaseChanged";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum File {
    KdeGlobals,
    PlasmaRc,
    KLaunchRc,
}

impl File {
    pub fn path(self) -> &'static str {
        match self {
            File::KdeGlobals => "/kdeglobals",
            File::PlasmaRc => "/plasmarc",
            File::KLaunchRc => "/klaunchrc",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            File::KdeGlobals => "kdeglobals",
            File::PlasmaRc => "plasmarc",
            File::KLaunchRc => "klaunchrc",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changed {
    pub file: File,
    pub groups: Vec<String>,
}

pub type Emit = Box<dyn Fn(Changed) + Send>;

/// Start the worker on the session bus. The thread lives as long as the process (the handle is for tests).
pub fn spawn(emit: Emit) -> std::io::Result<JoinHandle<()>> {
    spawn_with(super::connect_session, emit)
}

/// Also deliver application database changes to the dock's cache owner.
pub fn spawn_with_services(emit: Emit, services_changed: Box<dyn Fn() + Send>) -> std::io::Result<JoinHandle<()>> {
    spawn_inner(super::connect_session, emit, services_changed)
}

/// Start the worker on the connection `connect` makes (inside the thread: connecting waits for the bus).
pub fn spawn_with(
    connect: impl Fn() -> zbus::Result<Connection> + Send + 'static,
    emit: Emit,
) -> std::io::Result<JoinHandle<()>> {
    spawn_inner(connect, emit, Box::new(|| {}))
}

fn spawn_inner(
    connect: impl Fn() -> zbus::Result<Connection> + Send + 'static,
    emit: Emit,
    services_changed: Box<dyn Fn() + Send>,
) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new().name("kconfig".into()).spawn(move || {
        super::listen(
            "kconfig",
            connect,
            |conn, live| run(conn, live, &*emit, &*services_changed),
            // nothing to show: a change notice is an event, there is no state of the source that the owner could mark as unknown
            |_| {},
        );
    })
}

fn rule(builder: zbus::match_rule::Builder<'_>) -> MatchRule<'static> {
    builder.build().to_owned()
}

fn run(conn: Connection, live: &super::Live, emit: &dyn Fn(Changed), services_changed: &dyn Fn()) -> zbus::Result<()> {
    let dbus = DBusProxy::new(&conn)?;
    for file in [File::KdeGlobals, File::PlasmaRc, File::KLaunchRc] {
        dbus.add_match_rule(rule(
            MatchRule::builder()
                .msg_type(Type::Signal)
                .interface(NOTIFY_IFACE)?
                .member(CONFIG_CHANGED)?
                .path(file.path())?,
        ))?;
    }
    dbus.add_match_rule(rule(
        MatchRule::builder().msg_type(Type::Signal).interface(SYCOCA_IFACE)?.member(DATABASE_CHANGED)?.path("/")?,
    ))?;
    for msg in live.messages(&conn) {
        if msg.header().message_type() == Type::Signal {
            handle_signal(&msg, emit, services_changed);
        }
    }
    Ok(())
}

fn handle_signal(msg: &Message, emit: &dyn Fn(Changed), services_changed: &dyn Fn()) {
    let header = msg.header();
    if header.interface().map(|i| i.as_str()) == Some(SYCOCA_IFACE)
        && header.member().map(|m| m.as_str()) == Some(DATABASE_CHANGED)
        && header.path().map(|p| p.as_str()) == Some("/")
    {
        services_changed();
        return;
    }
    if header.interface().map(|i| i.as_str()) != Some(NOTIFY_IFACE)
        || header.member().map(|m| m.as_str()) != Some(CONFIG_CHANGED)
    {
        return;
    }
    let path = match header.path() {
        Some(p) => p.as_str(),
        None => return,
    };
    let file = match path {
        "/kdeglobals" => File::KdeGlobals,
        "/plasmarc" => File::PlasmaRc,
        "/klaunchrc" => File::KLaunchRc,
        _ => return,
    };
    let Ok(body) = msg.body().deserialize::<HashMap<String, Vec<Vec<u8>>>>() else {
        return;
    };
    let mut groups: Vec<String> = body.into_keys().collect();
    groups.sort();
    emit(Changed { file, groups });
}
