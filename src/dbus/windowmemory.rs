//! `org.sky.WindowMemory` as the workspace strip uses it (step 3.5; contract P7, P8).
//!
//! The service is the helper `memory-helper.py` (D-Bus activated; it stays). The panel is its client in two places only:
//!
//! * the desktops: property `Json` of `/org/sky/Genmon/desktops` (interface `org.sky.Genmon.Item`): one `Get` when the strip loads
//!   (`main.qml:117`) and every `PropertiesChanged` after (`main.qml:104-110`). A `Get` on a name nobody owns starts the helper through
//!   its `.service` file, exactly as the QML's `Get` does; a helper that appears later is asked again (`NameOwnerChanged`).
//! * `QueueSwitch(output: s, desktop: d)` on `/Memory` (`main.qml:714`): a click on a digit. The first argument is the REAL connector
//!   name of the panel's output (P50: the applet passed `Screen.name`, which was `Virtual-0` for every panel on the owner's machine).
//!   The KWin script `sky-windows` picks the request up from the long-poll `NextSwitch` and switches that output's desktop; the answer
//!   comes back as a new `Json`. A failed call is one warning ("Sky workspace switch unavailable", `main.qml:714`).
//!
//! `Drag`, `Tick`, `ActiveScreen`, `NextSwitch`, `Favorite`, `Load`, `Save`, `Digits` are calls of the KWin script to the helper; the panel
//! makes none of them (it publishes the digit rectangles as files, `data::strip_files`, which the helper reads for `Digits` and for
//! the drop-target frames of `Drag(true)`).
//!
//! One worker thread owns one blocking connection and reads ONE ordered stream (the design of `dbus::genmon_state`: signals, owner
//! changes and the replies to its own calls in bus order, so a `Get` reply never overtakes a newer signal). It sleeps in `recv`; nothing
//! in it is a timer. The clicks are sent from the loop thread over a clone of the same connection (a plain send: no waiting for the reply,
//! which the worker reads in its stream).

use std::collections::{HashMap, HashSet};
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};

use zbus::blocking::{Connection, MessageIterator, fdo::DBusProxy};
use zbus::message::{Message, Type};
use zbus::names::BusName;
use zbus::zvariant::{OwnedValue, Value};
use zbus::MatchRule;

use crate::log;

pub const NAME: &str = "org.sky.WindowMemory";
pub const MEMORY_PATH: &str = "/Memory";
pub const MEMORY_IFACE: &str = "org.sky.WindowMemory";
pub const DESKTOPS_PATH: &str = "/org/sky/Genmon/desktops";
pub const ITEM_IFACE: &str = "org.sky.Genmon.Item";
const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";

/// What the worker tells the loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The helper is on the bus (true) or gone (false). Only logged; the strip keeps the last desktops, as the QML does.
    Owner(bool),
    /// The text of property `Json` (a `Get` reply or a `PropertiesChanged` value); the strip parses it (`data::desktops`).
    Desktops(String),
}

/// Where the worker hands its facts.
pub type Emit = Box<dyn Fn(Event) + Send>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    HasOwner,
    Get,
}

/// State shared between the worker thread and the loop thread.
#[derive(Default)]
struct Shared {
    /// set by the worker when it is connected; the loop thread sends clicks over a clone
    conn: OnceLock<Connection>,
    /// serials of `QueueSwitch` calls whose reply the worker should look at (errors only are logged)
    switches: Mutex<HashSet<NonZeroU32>>,
}

/// The loop thread's end: sends `QueueSwitch`.
#[derive(Clone)]
pub struct Client {
    shared: Arc<Shared>,
}

/// Why a click could not be sent.
#[derive(Debug)]
pub enum SendError {
    /// the worker has not connected to the bus (yet)
    NotConnected,
    Bus(zbus::Error),
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SendError::NotConnected => f.write_str("not connected to the session bus"),
            SendError::Bus(e) => write!(f, "{e}"),
        }
    }
}

impl Client {
    /// `QueueSwitch(output, desktop)` (`main.qml:714`): `output` is the real connector name, `desktop` the digit's number (a D-Bus `d`).
    /// Returns when the message is written to the socket; the reply is the worker's business.
    pub fn queue_switch(&self, output: &str, desktop: u32) -> Result<(), SendError> {
        let conn = self.shared.conn.get().ok_or(SendError::NotConnected)?;
        let msg = call(MEMORY_PATH, MEMORY_IFACE, "QueueSwitch", &(output, f64::from(desktop))).map_err(SendError::Bus)?;
        // register the serial before the reply can arrive
        let serial = msg.primary_header().serial_num();
        if let Ok(mut set) = self.shared.switches.lock() {
            set.insert(serial);
        }
        conn.send(&msg).map_err(|e| {
            if let Ok(mut set) = self.shared.switches.lock() {
                set.remove(&serial);
            }
            SendError::Bus(e)
        })
    }
}

fn call<B: serde::Serialize + zbus::zvariant::DynamicType>(path: &str, iface: &str, member: &str, body: &B) -> zbus::Result<Message> {
    Message::method_call(path, member)?.destination(BusName::try_from(NAME)?)?.interface(iface)?.build(body)
}

/// Start the worker on the session bus. The thread lives as long as the process (the handle is for tests).
pub fn spawn(emit: Emit) -> std::io::Result<(Client, JoinHandle<()>)> {
    spawn_with(super::connect_session, emit)
}

/// Start the worker on the connection `connect` makes (inside the thread: connecting waits for the bus).
pub fn spawn_with(connect: impl FnOnce() -> zbus::Result<Connection> + Send + 'static, emit: Emit) -> std::io::Result<(Client, JoinHandle<()>)> {
    let shared = Arc::new(Shared::default());
    let theirs = Arc::clone(&shared);
    let handle = thread::Builder::new().name("window-memory".into()).spawn(move || {
        if let Err(e) = connect().and_then(|conn| run(conn, &theirs, &*emit)) {
            log::error("dbus-worker-ended", &[("worker", "window-memory"), ("error", &e.to_string())]);
        }
    })?;
    Ok((Client { shared }, handle))
}

fn rule(builder: zbus::match_rule::Builder<'_>) -> MatchRule<'static> {
    builder.build().to_owned()
}

struct Worker<'a> {
    conn: Connection,
    shared: &'a Shared,
    pending: HashMap<NonZeroU32, Pending>,
    emit: &'a dyn Fn(Event),
}

impl Worker<'_> {
    fn ask<B: serde::Serialize + zbus::zvariant::DynamicType>(&mut self, what: Pending, dest: &str, path: &str, iface: &str, member: &str, body: &B) -> zbus::Result<()> {
        let msg = Message::method_call(path, member)?.destination(BusName::try_from(dest)?)?.interface(iface)?.build(body)?;
        self.conn.send(&msg)?;
        self.pending.insert(msg.primary_header().serial_num(), what);
        Ok(())
    }

    /// `Get` of the desktops: starts the helper by activation when nobody owns the name (the QML's `Get` did the same).
    fn get_desktops(&mut self) -> zbus::Result<()> {
        self.ask(Pending::Get, NAME, DESKTOPS_PATH, "org.freedesktop.DBus.Properties", "Get", &(ITEM_IFACE, "Json"))
    }

    fn reply(&mut self, msg: &Message) -> zbus::Result<()> {
        let header = msg.header();
        let Some(serial) = header.reply_serial() else { return Ok(()) };
        let failed = header.message_type() == Type::Error;
        let error = header.error_name().map_or("?", |e| e.as_str()).to_string();
        // a click's reply: errors only
        let was_switch = self.shared.switches.lock().map(|mut s| s.remove(&serial)).unwrap_or(false);
        if was_switch {
            if failed {
                log::warn("workspace-switch-failed", &[("error", &error)]);
            }
            return Ok(());
        }
        let Some(what) = self.pending.remove(&serial) else { return Ok(()) };
        if failed {
            // e.g. no helper could be started; the PropertiesChanged that follows a later start carries the value
            log::warn("dbus-call-failed", &[("what", &format!("{what:?}")), ("error", &error)]);
            return Ok(());
        }
        match what {
            Pending::HasOwner => {
                if let Ok(has) = msg.body().deserialize::<bool>() {
                    // the start state of the owner; its value comes from the `Get` sent with this question
                    (self.emit)(Event::Owner(has));
                }
            }
            Pending::Get => {
                if let Some(text) = variant_string(msg) {
                    (self.emit)(Event::Desktops(text));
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
                if name == NAME {
                    let present = !new.is_empty();
                    (self.emit)(Event::Owner(present));
                    if present {
                        // a helper that (re)started: ask for its value
                        self.get_desktops()?;
                    }
                }
            }
            ("org.freedesktop.DBus.Properties", "PropertiesChanged") => {
                if header.path().map(|p| p.as_str()) != Some(DESKTOPS_PATH) {
                    return Ok(());
                }
                let Ok((iface, changed, _invalidated)) = msg.body().deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>() else {
                    return Ok(());
                };
                if iface == ITEM_IFACE
                    && let Some(Ok(text)) = changed.get("Json").map(|v| String::try_from(v.clone()))
                {
                    (self.emit)(Event::Desktops(text));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn run(conn: Connection, shared: &Shared, emit: &dyn Fn(Event)) -> zbus::Result<()> {
    let dbus = DBusProxy::new(&conn)?;
    // subscribe first, ask second: nothing that happens between the two is lost
    dbus.add_match_rule(rule(
        MatchRule::builder().msg_type(Type::Signal).sender(NAME)?.interface("org.freedesktop.DBus.Properties")?.member("PropertiesChanged")?.path(DESKTOPS_PATH)?,
    ))?;
    dbus.add_match_rule(rule(
        MatchRule::builder().msg_type(Type::Signal).sender(DBUS_NAME)?.interface(DBUS_NAME)?.member("NameOwnerChanged")?.path(DBUS_PATH)?.add_arg(NAME)?,
    ))?;
    let stream = MessageIterator::from(&conn);
    // clicks may go from now on (replies come back through `stream`)
    let _ = shared.conn.set(conn.clone());
    let mut w = Worker { conn, shared, pending: HashMap::new(), emit };
    // the start state, like the QML's `Get` at load: it also starts the helper when nobody owns the name
    w.ask(Pending::HasOwner, DBUS_NAME, DBUS_PATH, DBUS_NAME, "NameHasOwner", &(NAME,))?;
    w.get_desktops()?;
    for msg in stream {
        let msg = msg?;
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
