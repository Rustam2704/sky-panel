//! KWin's keyboard layout service `org.kde.keyboard` `/Layouts` `org.kde.KeyboardLayouts` as a stream of [`Event`]s (step 2.2b;
//! contract C4, inventory IND-030, INP-008).
//!
//! Original: the indicator's `KeyboardLayouts.KeyboardLayout` QML type (`plasma-workspace/components/keyboardlayout/
//! keyboardlayout.cpp`, v6.8.2), loaded only for the layout item. Its behaviour, translated branch by branch:
//!
//! * `initialize()` runs at construction and every time `org.kde.keyboard` is REGISTERED (`QDBusServiceWatcher`,
//!   `WatchForRegistration`): it connects only when the service is on the bus (`isValid()`), then does what a `layoutListChanged`
//!   does: ask `getLayoutsList()` and `getLayout()`. A service that goes away changes nothing (no watch for unregistration): the
//!   last values stay on screen.
//! * signal `layoutChanged(uint index)` sets the index at once (keyboardlayout.cpp:57-60).
//! * signal `layoutListChanged()` asks both again (:62-65).
//! * a reply that is an error logs a warning and STILL stores `reply.value()`, the default value: an empty list / index 0
//!   (`requestDBusData`, :88-102). Copied: an error reply makes [`Event::List`] empty / [`Event::Layout`] 0.
//! * `switchToNextLayout()` is a plain call whose reply is ignored; an error is a console warning in the indicator
//!   (`switchLayout`, IND:302-306) and a log line here.
//!
//! One worker thread owns one blocking connection and reads ONE ordered stream (signals, owner changes, replies to its own calls),
//! the pattern of `dbus::genmon_state`: a reply can never be overtaken by an older signal, nothing in the thread is a timer, it
//! sleeps in `recv`. The click's call is a separate short thread ([`switch_to_next_layout`]); clicks are human rate.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::thread::{self, JoinHandle};

use zbus::blocking::{Connection, fdo::DBusProxy};
use zbus::message::{Message, Type};
use zbus::names::BusName;
use zbus::MatchRule;

use crate::log;

pub const NAME: &str = "org.kde.keyboard";
pub const PATH: &str = "/Layouts";
pub const IFACE: &str = "org.kde.KeyboardLayouts";
const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";

/// A fact about the layout service, in the order the bus delivered it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// `getLayoutsList()` answered (short names only: the indicator reads nothing else), or errored (empty).
    List(Vec<String>),
    /// the current layout index: `getLayout()` answered, or an error (0). The layout OSD takes it as its start value, never a switch.
    Layout(u32),
    /// KWin's `layoutChanged(index)` signal (the layout OSD shows on this one only, as sky-osd listened to the signal only).
    Changed(u32),
}

/// What the indicator's `KeyboardLayout` object holds (`mLayoutsList`, `mLayout`): empty list and index 0 until the first replies.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    list: Vec<String>,
    layout: u32,
}

impl State {
    /// Apply one event; `true` when [`State::short_name`] may have changed.
    pub fn apply(&mut self, event: Event) -> bool {
        let before = self.short_name().map(str::to_string);
        match event {
            Event::List(list) => self.list = list,
            Event::Layout(index) | Event::Changed(index) => self.layout = index,
        }
        self.short_name().map(str::to_string) != before
    }

    /// `layoutsList[layout].shortName`: `None` when the index is outside the list (`undefined` in QML).
    pub fn short_name(&self) -> Option<&str> {
        self.list.get(self.layout as usize).map(String::as_str)
    }

    pub fn layout(&self) -> u32 {
        self.layout
    }

    pub fn list(&self) -> &[String] {
        &self.list
    }
}

/// Where the worker hands its facts: in the panel a calloop channel sender (which wakes the loop), in tests a std channel.
pub type Emit = Box<dyn Fn(Event) + Send>;

/// What a call of this worker is waiting for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    HasOwner,
    List,
    Layout,
}

/// Start the worker on the session bus. The thread lives as long as the process (the handle is for tests).
pub fn spawn(emit: Emit) -> std::io::Result<JoinHandle<()>> {
    spawn_with(super::connect_session, emit)
}

/// Start the worker on the connection `connect` makes (inside the thread: connecting waits for the bus).
pub fn spawn_with(connect: impl Fn() -> zbus::Result<Connection> + Send + 'static, emit: Emit) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new().name("keyboard-layouts".into()).spawn(move || {
        super::listen(
            "keyboard-layouts",
            connect,
            |conn, live| run(conn, live, &*emit),
            // no layout service reachable: the model's "no data" (an empty list, as an error reply gives); a new session asks again
            |_| emit(Event::List(Vec::new())),
        );
    })
}

fn rule(builder: zbus::match_rule::Builder<'_>) -> MatchRule<'static> {
    builder.build().to_owned()
}

struct Worker<'a> {
    conn: Connection,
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

    /// `initialize()` / the `layoutListChanged` handler: ask for the list and the index.
    fn initialize(&mut self) -> zbus::Result<()> {
        self.ask(Pending::List, NAME, PATH, IFACE, "getLayoutsList", &())?;
        self.ask(Pending::Layout, NAME, PATH, IFACE, "getLayout", &())
    }

    fn reply(&mut self, msg: &Message) -> zbus::Result<()> {
        let header = msg.header();
        let Some(what) = header.reply_serial().and_then(|s| self.pending.remove(&s)) else { return Ok(()) };
        let failed = header.message_type() == Type::Error;
        if failed {
            log::warn("dbus-call-failed", &[("what", &format!("{what:?}")), ("error", header.error_name().map_or("?", |e| e.as_str()))]);
        }
        match what {
            Pending::HasOwner => {
                if !failed && msg.body().deserialize::<bool>().unwrap_or(false) {
                    self.initialize()?;
                }
            }
            // keyboardlayout.cpp:97 `out = reply.value()`: an error stores the default value
            Pending::List => {
                let list = if failed { Vec::new() } else { msg.body().deserialize::<Vec<(String, String, String)>>().map(|l| l.into_iter().map(|n| n.0).collect()).unwrap_or_default() };
                (self.emit)(Event::List(list));
            }
            Pending::Layout => {
                let index = if failed { 0 } else { msg.body().deserialize::<u32>().unwrap_or(0) };
                (self.emit)(Event::Layout(index));
            }
        }
        Ok(())
    }

    fn signal(&mut self, msg: &Message) -> zbus::Result<()> {
        let header = msg.header();
        let (Some(member), Some(iface)) = (header.member(), header.interface()) else { return Ok(()) };
        match (iface.as_str(), member.as_str()) {
            (DBUS_NAME, "NameOwnerChanged") => {
                let Ok((name, _old, new)) = msg.body().deserialize::<(String, String, String)>() else { return Ok(()) };
                // `serviceRegistered` only: an unregistration changes nothing
                if name == NAME && !new.is_empty() {
                    self.initialize()?;
                }
            }
            (IFACE, "layoutChanged") => {
                if let Ok(index) = msg.body().deserialize::<u32>() {
                    (self.emit)(Event::Changed(index));
                }
            }
            (IFACE, "layoutListChanged") => self.initialize()?,
            _ => {}
        }
        Ok(())
    }
}

fn run(conn: Connection, live: &super::Live, emit: &dyn Fn(Event)) -> zbus::Result<()> {
    let dbus = DBusProxy::new(&conn)?;
    // subscribe first, ask second: nothing that happens between the two is lost
    dbus.add_match_rule(rule(MatchRule::builder().msg_type(Type::Signal).sender(NAME)?.interface(IFACE)?.path(PATH)?))?;
    dbus.add_match_rule(rule(
        MatchRule::builder().msg_type(Type::Signal).sender(DBUS_NAME)?.interface(DBUS_NAME)?.member("NameOwnerChanged")?.path(DBUS_PATH)?.add_arg(NAME)?,
    ))?;
    let messages = live.messages(&conn);
    let mut w = Worker { conn, pending: HashMap::new(), emit };
    // construction: connect only when the service is on the bus
    w.ask(Pending::HasOwner, DBUS_NAME, DBUS_PATH, DBUS_NAME, "NameHasOwner", &(NAME,))?;
    for msg in messages {
        match msg.header().message_type() {
            Type::MethodReturn | Type::Error => w.reply(&msg)?,
            Type::Signal => w.signal(&msg)?,
            Type::MethodCall => {}
        }
    }
    Ok(())
}

/// `switchLayout()` (IND:302-306): ask KWin's keyboard service for the next layout over `conn`; the reply is awaited and an error
/// is returned (the indicator prints "Sky layout switch unavailable").
pub fn switch_next_on(conn: &Connection) -> zbus::Result<()> {
    conn.call_method(Some(NAME), PATH, Some(IFACE), "switchToNextLayout", &())?;
    Ok(())
}

/// A click on the layout item: the call runs on its own short thread (the event loop never waits for the bus) and a failure is a
/// log line, the indicator's console warning.
pub fn switch_to_next_layout() {
    switch_to_next_layout_with(super::connect_session);
}

pub fn switch_to_next_layout_with(connect: impl FnOnce() -> zbus::Result<Connection> + Send + 'static) {
    let started = thread::Builder::new().name("keyboard-switch".into()).spawn(move || {
        if let Err(e) = connect().and_then(|conn| switch_next_on(&conn)) {
            log::warn("layout-switch-unavailable", &[("error", &e.to_string())]);
        }
    });
    if let Err(e) = started {
        log::warn("layout-switch-unavailable", &[("error", &e.to_string())]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(names: &[&str]) -> Event {
        Event::List(names.iter().map(|s| s.to_string()).collect())
    }

    // parity: IND-030 (`layoutsList[layout].shortName`; nothing until both answers are in)
    #[test]
    fn the_short_name_is_the_list_entry_at_the_index() {
        let mut s = State::default();
        assert_eq!(s.short_name(), None, "empty list, index 0");
        assert!(s.apply(list(&["us", "ru", "ua"])), "us appears");
        assert_eq!(s.short_name(), Some("us"));
        assert!(s.apply(Event::Layout(2)));
        assert_eq!(s.short_name(), Some("ua"));
        assert!(!s.apply(Event::Layout(2)), "same index: nothing moved");
        assert!(!s.apply(list(&["us", "ru", "ua"])), "same list: nothing moved");
    }

    // parity: IND-030 (`layoutsList[kbd.layout]` outside the list is `undefined`: no badge)
    #[test]
    fn an_index_outside_the_list_has_no_entry() {
        let mut s = State::default();
        s.apply(list(&["us", "ru"]));
        s.apply(Event::Layout(5));
        assert_eq!(s.short_name(), None);
        s.apply(list(&["us", "ru", "ua", "de", "fr", "pl"]));
        assert_eq!(s.short_name(), Some("pl"), "the index stays, a longer list fills it");
    }

    // parity: IND-030 (keyboardlayout.cpp:97 an error reply stores the default value)
    #[test]
    fn an_error_reply_means_an_empty_list_and_index_zero() {
        let mut s = State::default();
        s.apply(list(&["us", "ru"]));
        s.apply(Event::Layout(1));
        assert!(s.apply(Event::List(Vec::new())));
        assert_eq!(s.short_name(), None);
        assert!(!s.apply(Event::Layout(0)), "still no entry: nothing moved");
        assert_eq!((s.layout(), s.list().len()), (0, 0));
    }

    // the signal's own variant (for the layout OSD) moves the index exactly like a `getLayout()` answer
    #[test]
    fn the_changed_signal_moves_the_index_like_a_layout_answer() {
        let (mut a, mut b) = (State::default(), State::default());
        a.apply(list(&["us", "ru", "ua"]));
        b.apply(list(&["us", "ru", "ua"]));
        assert_eq!(a.apply(Event::Changed(2)), b.apply(Event::Layout(2)));
        assert_eq!(a, b);
        assert_eq!(a.short_name(), Some("ua"));
        assert!(!a.apply(Event::Changed(2)), "same index: nothing moved");
    }
}
