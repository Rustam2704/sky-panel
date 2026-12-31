//! `org.sky.WindowMemory` as the workspace strip uses it (step 3.5; contract P7, P8).
//!
//! The service is the daemon `sky-window-memory` (rust/sky-window-memory; D-Bus activated as sky-window-memory.service). The panel is its client in two places only:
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
//! changes and the replies to its own calls in bus order). The bus order alone does not make the last value read the newest one: the
//! helper reads the value of a `Get` at one moment and sends the reply at a later one, and a change made in between is signalled before
//! the reply leaves. So a `Get` reply is shown only when no value came by signal since that `Get` was sent; otherwise it is dropped.
//! The worker sleeps in `recv`; nothing in it is a timer. The clicks are sent from the loop thread over a clone of the same connection
//! (a plain send: no waiting for the reply, which the worker reads in its stream).

use std::collections::{HashMap, HashSet};
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use zbus::blocking::{Connection, fdo::DBusProxy};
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
    /// `signalled`: how many values had come by signal when this `Get` was sent (`Worker::signalled`)
    Get { signalled: u64 },
}

impl Pending {
    /// The call's name in the log.
    fn name(self) -> &'static str {
        match self {
            Pending::HasOwner => "HasOwner",
            Pending::Get { .. } => "Get",
        }
    }
}

#[derive(Default)]
struct ConnectionState {
    conn: Option<Connection>,
    /// the click made before the bus was up: one wish, the newest (a digit clicked twice is one destination, not two switches)
    pending: Option<(String, u32)>,
    /// the worker ended (bus gone): clicks are refused, not buffered
    ended: bool,
}

/// State shared between the worker thread and the loop thread.
#[derive(Default)]
struct Shared {
    /// worker's connection and clicks buffered before connection was established
    state: Mutex<ConnectionState>,
    /// serials of `QueueSwitch` calls whose reply the worker should look at (errors only are logged)
    switches: Mutex<HashSet<NonZeroU32>>,
}

impl Shared {
    fn connected(&self, conn: Connection) {
        let pending = {
            let mut state = match self.state.lock() {
                Ok(s) => s,
                Err(p) => p.into_inner(),
            };
            state.conn = Some(conn.clone());
            // a new session after a lost one: clicks go again
            state.ended = false;
            state.pending.take()
        };
        if let Some((output, desktop)) = pending
            && let Err(e) = send_switch(&conn, &self.switches, &output, desktop)
        {
            log::warn("workspace-switch-failed", &[("error", &e.to_string())]);
        }
    }

    fn ended(&self) {
        let mut state = match self.state.lock() {
            Ok(s) => s,
            Err(p) => p.into_inner(),
        };
        state.conn = None;
        state.ended = true;
    }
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

fn send_switch(
    conn: &Connection,
    switches: &Mutex<HashSet<NonZeroU32>>,
    output: &str,
    desktop: u32,
) -> Result<(), SendError> {
    let msg = call(MEMORY_PATH, MEMORY_IFACE, "QueueSwitch", &(output, f64::from(desktop))).map_err(SendError::Bus)?;
    let serial = msg.primary_header().serial_num();
    if let Ok(mut set) = switches.lock() {
        set.insert(serial);
    }
    conn.send(&msg).map_err(|e| {
        if let Ok(mut set) = switches.lock() {
            set.remove(&serial);
        }
        SendError::Bus(e)
    })
}

impl Client {
    /// `QueueSwitch(output, desktop)` (`main.qml:714`): `output` is the real connector name, `desktop` the digit's number (a D-Bus `d`).
    /// Returns when the message is written to the socket. Before the worker is connected the wish is kept (the newest one) and
    /// sent the moment the connection is up; after the worker ended it is refused.
    pub fn queue_switch(&self, output: &str, desktop: u32) -> Result<(), SendError> {
        let mut state = match self.shared.state.lock() {
            Ok(s) => s,
            Err(p) => p.into_inner(),
        };
        if let Some(conn) = state.conn.clone() {
            send_switch(&conn, &self.shared.switches, output, desktop)
        } else if state.ended {
            Err(SendError::NotConnected)
        } else {
            state.pending = Some((output.to_string(), desktop));
            Ok(())
        }
    }
}

fn call<B: serde::Serialize + zbus::zvariant::DynamicType>(path: &str, iface: &str, member: &str, body: &B) -> zbus::Result<Message> {
    Message::method_call(path, member)?.destination(BusName::try_from(NAME)?)?.interface(iface)?.build(body)
}

/// Start the worker on the session bus. The thread lives as long as the process (the handle is for tests).
pub fn spawn(emit: Emit) -> std::io::Result<(Client, JoinHandle<()>)> {
    spawn_with(super::connect_session, emit)
}

/// Start the worker on the connection `connect` makes (inside the thread: connecting waits for the bus). The helper's presence is
/// watched on the bus (`NameHasOwner`, `NameOwnerChanged` in `run`); the session bus itself going away ends the worker, like every
/// other bus worker of the panel: `super::listen` starts a new session only when the lost one had taken messages (the connection was
/// real), and ends the thread when there is no bus.
pub fn spawn_with(connect: impl Fn() -> zbus::Result<Connection> + Send + 'static, emit: Emit) -> std::io::Result<(Client, JoinHandle<()>)> {
    let shared = Arc::new(Shared::default());
    let theirs = Arc::clone(&shared);
    let handle = thread::Builder::new().name("window-memory".into()).spawn(move || {
        super::listen(
            "window-memory",
            connect,
            |conn, live| run(conn, live, &theirs, &*emit),
            |_| {
                // clicks are refused until a new session connects; the helper is out of reach, so "gone" (only logged by the loop)
                theirs.ended();
                emit(Event::Owner(false));
            },
        );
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
    /// values of the desktops that came by signal in this session
    signalled: u64,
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
        self.ask(Pending::Get { signalled: self.signalled }, NAME, DESKTOPS_PATH, "org.freedesktop.DBus.Properties", "Get", &(ITEM_IFACE, "Json"))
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
            log::warn("dbus-call-failed", &[("what", what.name()), ("error", &error)]);
            return Ok(());
        }
        match what {
            Pending::HasOwner => {
                if let Ok(has) = msg.body().deserialize::<bool>() {
                    // the start state of the owner; its value comes from the `Get` sent with this question
                    (self.emit)(Event::Owner(has));
                }
            }
            Pending::Get { signalled } => {
                // A value that came by signal after this `Get` was sent is at least as new as the reply: the helper read the reply's
                // value before that change, or after it (the same value, or a newer one whose own signal follows). The reply is dropped.
                if signalled == self.signalled
                    && let Some(text) = variant_string(msg)
                {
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
                        if let Err(e) = self.get_desktops() {
                            log::warn("dbus-call-failed", &[("what", "Get"), ("error", &e.to_string())]);
                        }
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
                    self.signalled += 1;
                    (self.emit)(Event::Desktops(text));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn run(conn: Connection, live: &super::Live, shared: &Shared, emit: &dyn Fn(Event)) -> zbus::Result<()> {
    let dbus = DBusProxy::new(&conn)?;
    // subscribe first, ask second: nothing that happens between the two is lost
    dbus.add_match_rule(rule(
        MatchRule::builder().msg_type(Type::Signal).sender(NAME)?.interface("org.freedesktop.DBus.Properties")?.member("PropertiesChanged")?.path(DESKTOPS_PATH)?,
    ))?;
    dbus.add_match_rule(rule(
        MatchRule::builder().msg_type(Type::Signal).sender(DBUS_NAME)?.interface(DBUS_NAME)?.member("NameOwnerChanged")?.path(DBUS_PATH)?.add_arg(NAME)?,
    ))?;
    let messages = live.messages(&conn);
    // clicks may go from now on (replies come back through `messages`)
    shared.connected(conn.clone());
    let mut w = Worker { conn, shared, pending: HashMap::new(), signalled: 0, emit };
    // the start state, like the QML's `Get` at load: it also starts the helper when nobody owns the name
    if let Err(e) = w.ask(Pending::HasOwner, DBUS_NAME, DBUS_PATH, DBUS_NAME, "NameHasOwner", &(NAME,)) {
        log::warn("dbus-call-failed", &[("what", "HasOwner"), ("error", &e.to_string())]);
    }
    if let Err(e) = w.get_desktops() {
        log::warn("dbus-call-failed", &[("what", "Get"), ("error", &e.to_string())]);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_before_the_bus_is_up_is_kept_and_the_newest_wins() {
        let shared = Arc::new(Shared::default());
        let client = Client { shared: Arc::clone(&shared) };
        assert!(client.queue_switch("Virtual-0", 1).is_ok());
        assert!(client.queue_switch("Virtual-0", 3).is_ok());
        let state = shared.state.lock().expect("lock state");
        assert!(state.conn.is_none());
        assert_eq!(state.pending, Some(("Virtual-0".to_string(), 3)), "one wish, the newest");
    }

    #[test]
    fn a_worker_that_cannot_connect_ends_and_clicks_are_refused() {
        let (client, handle) = spawn_with(|| Err(zbus::Error::Failure("no bus".into())), Box::new(|_| {})).expect("spawn");
        handle.join().expect("join worker thread");
        assert!(matches!(client.queue_switch("Virtual-0", 1), Err(SendError::NotConnected)));
    }
}
