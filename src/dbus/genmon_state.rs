//! `/org/sky/Genmon/state`, `/org/sky/Genmon/fire` (genmond, name `org.sky.WallpaperState`) and
//! `org.freedesktop.ScreenSaver` as a stream of [`Input`]s (step 1.7; contract P5, C5).
//!
//! Original (indicator `main.qml:69-125`): `DBus.Properties` watchers on the two paths plus one `Get` each when the strip
//! loads; no handling of the service going away (the QML keeps the last value). genmond re-emits every object once after
//! its first render "so panels that outlived a daemon restart refresh" (genmond:17-18), which is why a restarted producer
//! heals the original's panel; here the owner coming back is a bus event the worker answers with a fresh `Get`.
//!
//! One worker thread owns one blocking connection and reads ONE ordered stream: signals, name-owner changes and the replies
//! to its own calls arrive in the order the bus delivered them, so a `Get` reply can never be overtaken by an older queued
//! signal (the reason for sending the calls itself instead of using a blocking `call_method`, which would read the socket
//! ahead of the stream). The worker sleeps in `recv`; nothing in it is a timer.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::thread::{self, JoinHandle};

use zbus::blocking::{Connection, fdo::DBusProxy};
use zbus::message::{Message, Type};
use zbus::names::BusName;
use zbus::zvariant::{OwnedValue, Value};
use zbus::MatchRule;

use crate::data::state::Input;
use crate::log;

pub const GENMON_NAME: &str = "org.sky.WallpaperState";
pub const STATE_PATH: &str = "/org/sky/Genmon/state";
pub const FIRE_PATH: &str = "/org/sky/Genmon/fire";
pub const ITEM_IFACE: &str = "org.sky.Genmon.Item";
pub const SAVER_NAME: &str = "org.freedesktop.ScreenSaver";
pub const SAVER_PATH: &str = "/ScreenSaver";
const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";

/// What a call of this worker is waiting for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    HasOwner(Owner),
    Get(Json),
    SaverActive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owner {
    Genmond,
    Saver,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Json {
    State,
    Fire,
}

/// Where the worker hands its facts: in the panel a calloop channel sender (which wakes the loop), in tests a std channel.
pub type Emit = Box<dyn Fn(Input) + Send>;

/// Start the worker on the session bus. The thread lives as long as the process (the handle is for tests).
pub fn spawn(emit: Emit) -> std::io::Result<JoinHandle<()>> {
    spawn_with(super::connect_session, emit)
}

/// Start the worker on the connection `connect` makes (inside the thread: connecting waits for the bus).
pub fn spawn_with(connect: impl Fn() -> zbus::Result<Connection> + Send + 'static, emit: Emit) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new().name("genmon-state".into()).spawn(move || {
        super::listen(
            "genmon-state",
            connect,
            |conn, live| run(conn, live, &*emit),
            // the bus is gone, so neither producer is reachable: the model's "no owner" for both (a new session asks again)
            |_| {
                emit(Input::GenmonOwner(false));
                emit(Input::ScreenSaverOwner(false));
            },
        );
    })
}

fn rule(builder: zbus::match_rule::Builder<'_>) -> MatchRule<'static> {
    builder.build().to_owned()
}

/// The worker's connection and the calls it waits for.
struct Worker<'a> {
    conn: Connection,
    pending: HashMap<NonZeroU32, Pending>,
    emit: &'a dyn Fn(Input),
}

impl Worker<'_> {
    fn ask<B: serde::Serialize + zbus::zvariant::DynamicType>(
        &mut self,
        what: Pending,
        dest: &str,
        path: &str,
        iface: &str,
        member: &str,
        body: &B,
    ) -> zbus::Result<()> {
        let msg = Message::method_call(path, member)?.destination(BusName::try_from(dest)?)?.interface(iface)?.build(body)?;
        self.conn.send(&msg)?;
        self.pending.insert(msg.primary_header().serial_num(), what);
        Ok(())
    }

    /// An owner appeared or went: tell the model, and ask the newcomer for its values.
    fn owner_changed(&mut self, owner: Owner, present: bool) -> zbus::Result<()> {
        match owner {
            Owner::Genmond => {
                (self.emit)(Input::GenmonOwner(present));
                if present {
                    for (which, path) in [(Json::State, STATE_PATH), (Json::Fire, FIRE_PATH)] {
                        self.ask(Pending::Get(which), GENMON_NAME, path, "org.freedesktop.DBus.Properties", "Get", &(ITEM_IFACE, "Json"))?;
                    }
                }
            }
            Owner::Saver => {
                (self.emit)(Input::ScreenSaverOwner(present));
                if present {
                    self.ask(Pending::SaverActive, SAVER_NAME, SAVER_PATH, SAVER_NAME, "GetActive", &())?;
                }
            }
        }
        Ok(())
    }

    fn reply(&mut self, msg: &Message) -> zbus::Result<()> {
        let header = msg.header();
        let Some(what) = header.reply_serial().and_then(|s| self.pending.remove(&s)) else { return Ok(()) };
        if header.message_type() == Type::Error {
            // e.g. a Get before the object is registered; the PropertiesChanged that follows carries the value
            log::warn("dbus-call-failed", &[("what", &format!("{what:?}")), ("error", header.error_name().map_or("?", |e| e.as_str()))]);
            return Ok(());
        }
        match what {
            Pending::HasOwner(owner) => {
                if let Ok(has) = msg.body().deserialize::<bool>() {
                    self.owner_changed(owner, has)?;
                }
            }
            Pending::Get(which) => {
                if let Some(text) = variant_string(msg) {
                    (self.emit)(json_input(which, text));
                }
            }
            Pending::SaverActive => {
                if let Ok(active) = msg.body().deserialize::<bool>() {
                    (self.emit)(Input::Locked(active));
                }
            }
        }
        Ok(())
    }

    fn signal(&mut self, msg: &Message) -> zbus::Result<()> {
        let header = msg.header();
        let (Some(member), Some(iface)) = (header.member(), header.interface()) else { return Ok(()) };
        match (iface.as_str(), member.as_str()) {
            ("org.freedesktop.DBus", "NameOwnerChanged") => {
                let Ok((name, _old, new)) = msg.body().deserialize::<(String, String, String)>() else { return Ok(()) };
                match name.as_str() {
                    GENMON_NAME => self.owner_changed(Owner::Genmond, !new.is_empty())?,
                    SAVER_NAME => self.owner_changed(Owner::Saver, !new.is_empty())?,
                    _ => {}
                }
            }
            ("org.freedesktop.ScreenSaver", "ActiveChanged") => {
                if let Ok(active) = msg.body().deserialize::<bool>() {
                    (self.emit)(Input::Locked(active));
                }
            }
            ("org.freedesktop.DBus.Properties", "PropertiesChanged") => {
                let which = match header.path().map(|p| p.as_str()) {
                    Some(STATE_PATH) => Json::State,
                    Some(FIRE_PATH) => Json::Fire,
                    _ => return Ok(()),
                };
                let Ok((iface, changed, _invalidated)) = msg.body().deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>() else {
                    return Ok(());
                };
                if iface == ITEM_IFACE
                    && let Some(Ok(text)) = changed.get("Json").map(|v| String::try_from(v.clone()))
                {
                    (self.emit)(json_input(which, text));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn json_input(which: Json, text: String) -> Input {
    match which {
        Json::State => Input::StateJson(text),
        Json::Fire => Input::FireJson(text),
    }
}

fn run(conn: Connection, live: &super::Live, emit: &dyn Fn(Input)) -> zbus::Result<()> {
    let dbus = DBusProxy::new(&conn)?;
    // subscribe first, ask second: nothing that happens between the two is lost
    dbus.add_match_rule(rule(
        MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(GENMON_NAME)?
            .interface("org.freedesktop.DBus.Properties")?
            .member("PropertiesChanged")?
            .path_namespace("/org/sky/Genmon")?,
    ))?;
    dbus.add_match_rule(rule(MatchRule::builder().msg_type(Type::Signal).interface(SAVER_NAME)?.member("ActiveChanged")?))?;
    for name in [GENMON_NAME, SAVER_NAME] {
        dbus.add_match_rule(rule(
            MatchRule::builder().msg_type(Type::Signal).sender(DBUS_NAME)?.interface(DBUS_NAME)?.member("NameOwnerChanged")?.path(DBUS_PATH)?.add_arg(name)?,
        ))?;
    }
    let messages = live.messages(&conn);
    let mut w = Worker { conn, pending: HashMap::new(), emit };
    // the start state: who is on the bus now
    for (owner, name) in [(Owner::Genmond, GENMON_NAME), (Owner::Saver, SAVER_NAME)] {
        w.ask(Pending::HasOwner(owner), DBUS_NAME, DBUS_PATH, DBUS_NAME, "NameHasOwner", &(name,))?;
    }
    for msg in messages {
        match msg.header().message_type() {
            Type::MethodReturn | Type::Error => w.reply(&msg)?,
            Type::Signal => w.signal(&msg)?,
            Type::MethodCall => {}
        }
    }
    Ok(())
}

/// The `v` of a `Properties.Get` reply as a string.
fn variant_string(msg: &Message) -> Option<String> {
    let v: OwnedValue = msg.body().deserialize().ok()?;
    match &*v {
        Value::Str(s) => Some(s.to_string()),
        _ => None,
    }
}
