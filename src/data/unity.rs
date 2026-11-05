//! Telegram's unread count from the Unity launcher API (step 2.2g-logic, mechanism M3 first half; inventory G2-047..G2-053, G2-055).
//!
//! Original (`desktop-hosts/spectre/bin/sky-telegram-watch`): `signal_subscribe(None, "com.canonical.Unity.LauncherEntry", "Update", ...)`
//! from ANY sender; the handler `badge(launcher, values)`:
//!
//! * `"telegram" not in launcher.lower()` -> ignored (P30: Telegram only; Telegram sends `application://org.telegram.desktop.desktop`);
//! * `visible = values.get("count-visible", False)`, `number = values.get("count", 0)`, each `.unpack()`ed; `count = int(number) if visible
//!   else 0` (so a count of 0 or a negative one is kept as it is; a `number` that `int()` cannot read is only looked at when `visible`
//!   is true, and the exception ends the handler: nothing changes);
//! * every matching signal ran `publish()` (the files deduped it).
//!
//! The original cleared a stale badge with a 5 s timer (`pgrep -x Telegram`). M3 replaces the timer by two events: this file's first
//! half, the `NameOwnerChanged` of the unique name that sent the LAST matching `Update` (a Telegram that exits or crashes drops its
//! connection: the badge clears at once), and the window presence feed (2.2g-presence, `items::telegram::Presence`). Mechanism, not
//! behaviour: the original also cleared when the process was gone but the bus name stayed (impossible for a client of the session bus).
//!
//! "Is Telegram running" (2.2g-presence). The original's rule is NOT a window: `running()` = `pgrep -x Telegram` (sky-telegram-watch:25-27,
//! evaluated at start, on every Update and every 5 s), i.e. the PROCESS exists, also while it sits in the tray with no window. The same
//! worker therefore reports the process by its bus name: Telegram Desktop owns `org.telegram.desktop` on the session bus for as long as it
//! runs (live: `busctl --user list` shows the name owned by the `Telegram` process); `Event::Client` carries "the name has an owner" (the
//! rule is added first, then `NameHasOwner` asks once: no gap), the window presence (`items::telegram`) is the other half of the union.
//!
//! The worker owns one blocking connection and reads one ordered stream. The `NameOwnerChanged` match rule is added for the current
//! sender only (`arg0=<unique name>`), then `NameHasOwner` asks once whether it is still there (subscribe, then ask: no gap in which
//! its exit is lost).

use std::collections::HashMap;
use std::thread::{self, JoinHandle};

use zbus::blocking::{Connection, MessageIterator, fdo::DBusProxy};
use zbus::message::Type;
use zbus::zvariant::Value;
use zbus::MatchRule;

use crate::log;

pub const IFACE: &str = "com.canonical.Unity.LauncherEntry";
pub const MEMBER: &str = "Update";
const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
/// The well-known name of the Telegram Desktop process (its single-instance / activation name).
pub const CLIENT_NAME: &str = "org.telegram.desktop";

/// A fact, in the order the bus delivered it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A Telegram `Update` (`count` already `int(number) if visible else 0`) from the unique name `sender`.
    Update { sender: String, count: i64 },
    /// The unique name `sender` left the bus.
    SenderGone { sender: String },
    /// `org.telegram.desktop` got (`present`) or lost its owner: the Telegram process runs / is gone (`pgrep -x Telegram`). Sent once at
    /// the worker's start with the answer of that moment.
    Client { present: bool },
}

/// `"telegram" in launcher.lower()` (Python `str.lower`: Unicode lower-casing).
pub fn is_telegram(launcher: &str) -> bool {
    launcher.to_lowercase().contains("telegram")
}

/// Python truthiness of an unpacked variant (`visible`).
fn truthy(v: &Value<'_>) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::U8(n) => *n != 0,
        Value::I16(n) => *n != 0,
        Value::U16(n) => *n != 0,
        Value::I32(n) => *n != 0,
        Value::U32(n) => *n != 0,
        Value::I64(n) => *n != 0,
        Value::U64(n) => *n != 0,
        Value::F64(n) => *n != 0.0,
        Value::Str(s) => !s.is_empty(),
        Value::Value(inner) => truthy(inner),
        _ => true,
    }
}

/// `int(unpacked)`: `None` where Python raises (`ValueError` / `OverflowError` / `TypeError`).
fn to_int(v: &Value<'_>) -> Option<i64> {
    match v {
        Value::Bool(b) => Some(i64::from(*b)),
        Value::U8(n) => Some(i64::from(*n)),
        Value::I16(n) => Some(i64::from(*n)),
        Value::U16(n) => Some(i64::from(*n)),
        Value::I32(n) => Some(i64::from(*n)),
        Value::U32(n) => Some(i64::from(*n)),
        Value::I64(n) => Some(*n),
        Value::U64(n) => i64::try_from(*n).ok(),
        Value::F64(n) if n.is_finite() && n.abs() < 9.2e18 => Some(n.trunc() as i64),
        Value::Str(s) => s.trim().parse().ok(),
        Value::Value(inner) => to_int(inner),
        _ => None,
    }
}

/// The handler `badge`: the count a signal carries, `None` when the signal is not Telegram's or the handler would have raised.
pub fn count_of(launcher: &str, values: &HashMap<String, Value<'_>>) -> Option<i64> {
    if !is_telegram(launcher) {
        return None;
    }
    let visible = values.get("count-visible").is_some_and(truthy);
    if !visible {
        return Some(0);
    }
    match values.get("count") {
        None => Some(0),
        Some(n) => to_int(n),
    }
}

/// What the item shows of the Unity side: the unread count and who sent it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    count: i64,
    sender: Option<String>,
    /// the process: `None` until the worker answered the first time
    client: Option<bool>,
}

impl State {
    /// The explicit start state (count 0, no sender): nothing from before a reboot or a crashed client is believed (G2-053).
    pub fn new() -> State {
        State::default()
    }

    pub fn count(&self) -> i64 {
        self.count
    }

    pub fn sender(&self) -> Option<&str> {
        self.sender.as_deref()
    }

    /// Does the Telegram process own its bus name? `None` before the first answer.
    pub fn client(&self) -> Option<bool> {
        self.client
    }

    /// Apply one fact; `true` when the count changed (a `Client` fact never changes the count: the badge is cleared by the exit of the
    /// SENDER, which is the same process only in the normal case).
    pub fn apply(&mut self, event: Event) -> bool {
        let before = self.count;
        match event {
            Event::Client { present } => self.client = Some(present),
            Event::Update { sender, count } => {
                self.sender = Some(sender);
                self.count = count;
            }
            // only the connection that sent the last update counts: an older Telegram's exit changes nothing
            Event::SenderGone { sender } => {
                if self.sender.as_deref() == Some(sender.as_str()) {
                    self.sender = None;
                    self.count = 0;
                }
            }
        }
        self.count != before
    }
}

/// Where the worker hands its facts: in the panel a calloop channel sender, in tests a std channel.
pub type Emit = Box<dyn Fn(Event) + Send>;

pub fn spawn(emit: Emit) -> std::io::Result<JoinHandle<()>> {
    spawn_with(super::super::dbus::connect_session, emit)
}

/// Start the worker on the connection `connect` makes (inside the thread: connecting waits for the bus).
pub fn spawn_with(connect: impl FnOnce() -> zbus::Result<Connection> + Send + 'static, emit: Emit) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new().name("unity-launcher".into()).spawn(move || {
        if let Err(e) = connect().and_then(|conn| run(&conn, &*emit)) {
            log::error("dbus-worker-ended", &[("worker", "unity-launcher"), ("error", &e.to_string())]);
        }
    })
}

fn owner_rule(sender: &str) -> zbus::Result<MatchRule<'static>> {
    Ok(MatchRule::builder().msg_type(Type::Signal).sender(DBUS_NAME)?.interface(DBUS_NAME)?.member("NameOwnerChanged")?.path(DBUS_PATH)?.add_arg(sender)?.build().to_owned())
}

fn client_rule() -> zbus::Result<MatchRule<'static>> {
    owner_rule(CLIENT_NAME)
}

/// End the watch of the current sender: its `NameOwnerChanged` rule is removed from the daemon.
fn forget(dbus: &DBusProxy<'_>, watched: &mut Option<(String, MatchRule<'static>)>) {
    if let Some((_, old)) = watched.take()
        && let Err(e) = dbus.remove_match_rule(old)
    {
        log::warn("unity-rule", &[("error", &e.to_string())]);
    }
}

fn watch(dbus: &DBusProxy<'_>, sender: &str) -> zbus::Result<MatchRule<'static>> {
    let rule = owner_rule(sender)?;
    dbus.add_match_rule(rule.clone())?;
    Ok(rule)
}

fn sender_is_here(dbus: &DBusProxy<'_>, sender: &str) -> zbus::Result<bool> {
    Ok(dbus.name_has_owner(zbus::names::BusName::try_from(sender)?)?)
}

fn run(conn: &Connection, emit: &dyn Fn(Event)) -> zbus::Result<()> {
    let dbus = DBusProxy::new(conn)?;
    let update = MatchRule::builder().msg_type(Type::Signal).interface(IFACE)?.member(MEMBER)?.build().to_owned();
    dbus.add_match_rule(update)?;
    dbus.add_match_rule(client_rule()?)?;
    let stream = MessageIterator::from(conn);
    // subscribed, now ask: the process that started or ended before the rule existed is not lost
    emit(Event::Client { present: dbus.name_has_owner(zbus::names::BusName::try_from(CLIENT_NAME)?)? });
    // the unique name whose exit is being watched (the sender of the last matching Update) and its rule
    let mut watched: Option<(String, MatchRule<'static>)> = None;
    for msg in stream {
        let msg = msg?;
        if msg.message_type() != Type::Signal {
            continue;
        }
        let header = msg.header();
        match header.member().map(|m| m.as_str()) {
            Some(MEMBER) if header.interface().map(|i| i.as_str()) == Some(IFACE) => {
                let body = msg.body();
                let Ok((launcher, values)) = body.deserialize::<(String, HashMap<String, Value<'_>>)>() else { continue };
                let Some(count) = count_of(&launcher, &values) else { continue };
                let Some(sender) = header.sender().map(|s| s.to_string()) else { continue };
                if watched.as_ref().map(|w| w.0.as_str()) != Some(sender.as_str()) {
                    forget(&dbus, &mut watched);
                    // R-21: a rule or a name query that fails costs the exit watch of this one sender, never the worker
                    match watch(&dbus, &sender) {
                        Ok(rule) => watched = Some((sender.clone(), rule)),
                        Err(e) => log::warn("unity-rule", &[("error", &e.to_string())]),
                    }
                    emit(Event::Update { sender: sender.clone(), count });
                    if watched.is_some() {
                        // subscribed, now ask: an exit between the signal and the rule is not lost
                        match sender_is_here(&dbus, &sender) {
                            Ok(true) => {}
                            Ok(false) => {
                                emit(Event::SenderGone { sender });
                                // the sender is gone: its `NameOwnerChanged` rule goes too (it was leaked here before)
                                forget(&dbus, &mut watched);
                            }
                            Err(e) => log::warn("unity-rule", &[("error", &e.to_string())]),
                        }
                    }
                } else {
                    emit(Event::Update { sender, count });
                }
            }
            Some("NameOwnerChanged") => {
                let Ok((name, _old, new)) = msg.body().deserialize::<(String, String, String)>() else { continue };
                if name == CLIENT_NAME {
                    emit(Event::Client { present: !new.is_empty() });
                    continue;
                }
                if new.is_empty() && watched.as_ref().is_some_and(|w| w.0 == name) {
                    forget(&dbus, &mut watched);
                    emit(Event::SenderGone { sender: name });
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vals(visible: Option<Value<'static>>, count: Option<Value<'static>>) -> HashMap<String, Value<'static>> {
        let mut m = HashMap::new();
        if let Some(v) = visible {
            m.insert("count-visible".to_string(), v);
        }
        if let Some(c) = count {
            m.insert("count".to_string(), c);
        }
        m
    }

    // parity: G2-047 (only launchers with "telegram" in the lower-cased id)
    #[test]
    fn only_telegram_launchers_count() {
        let v = vals(Some(Value::Bool(true)), Some(Value::I64(3)));
        assert_eq!(count_of("application://org.telegram.desktop.desktop", &v), Some(3));
        assert_eq!(count_of("application://TelegramDesktop.desktop", &v), Some(3));
        assert_eq!(count_of("application://org.mozilla.firefox.desktop", &v), None);
        assert_eq!(count_of("", &v), None);
    }

    // parity: G2-048, G2-049 (defaults: visible False, count 0; count = int(number) if visible else 0; 0 and negatives kept)
    #[test]
    fn the_count_is_int_of_the_number_only_when_visible() {
        let t = "application://telegram.desktop";
        assert_eq!(count_of(t, &vals(Some(Value::Bool(true)), Some(Value::I64(7)))), Some(7));
        assert_eq!(count_of(t, &vals(Some(Value::Bool(false)), Some(Value::I64(7)))), Some(0), "not visible: 0");
        assert_eq!(count_of(t, &vals(None, Some(Value::I64(7)))), Some(0), "count-visible absent: False");
        assert_eq!(count_of(t, &vals(Some(Value::Bool(true)), None)), Some(0), "count absent: 0");
        assert_eq!(count_of(t, &vals(Some(Value::Bool(true)), Some(Value::I64(0)))), Some(0));
        assert_eq!(count_of(t, &vals(Some(Value::Bool(true)), Some(Value::I64(-1)))), Some(-1), "kept as it is");
        assert_eq!(count_of(t, &vals(Some(Value::Bool(true)), Some(Value::I32(12)))), Some(12), "any integer width");
        assert_eq!(count_of(t, &vals(Some(Value::Bool(true)), Some(Value::F64(4.9)))), Some(4), "int() truncates");
        assert_eq!(count_of(t, &vals(Some(Value::Bool(true)), Some(Value::F64(f64::NAN)))), None, "int(nan) raises: the handler ends");
        assert_eq!(count_of(t, &vals(Some(Value::Bool(true)), Some(Value::Str("x".into())))), None, "int('x') raises");
        assert_eq!(count_of(t, &vals(Some(Value::Bool(false)), Some(Value::Str("x".into())))), Some(0), "…but is not looked at when not visible");
        assert_eq!(count_of(t, &vals(Some(Value::U32(1)), Some(Value::I64(2)))), Some(2), "Python truthiness of the flag");
        assert_eq!(count_of(t, &vals(Some(Value::Value(Box::new(Value::Bool(true)))), Some(Value::Value(Box::new(Value::I64(5)))))), Some(5), "variant in variant");
    }

    // parity: G2-053 (start: count 0), G2-049/G2-050 (every matching signal sets the count)
    #[test]
    fn the_state_starts_at_zero_and_follows_the_last_update() {
        let mut s = State::new();
        assert_eq!((s.count(), s.sender()), (0, None));
        assert!(s.apply(Event::Update { sender: ":1.5".into(), count: 3 }));
        assert_eq!((s.count(), s.sender()), (3, Some(":1.5")));
        assert!(!s.apply(Event::Update { sender: ":1.5".into(), count: 3 }), "same count: no change");
        assert!(s.apply(Event::Update { sender: ":1.5".into(), count: 0 }));
        assert_eq!(s.sender(), Some(":1.5"), "the sender stays after a 0");
    }

    // M3 (first half): the last sender leaving clears the badge at once; an older sender's exit changes nothing
    #[test]
    fn the_exit_of_the_last_sender_clears_the_count() {
        let mut s = State::new();
        s.apply(Event::Update { sender: ":1.5".into(), count: 3 });
        assert!(!s.apply(Event::SenderGone { sender: ":1.9".into() }), "somebody else");
        assert_eq!(s.count(), 3);
        assert!(s.apply(Event::SenderGone { sender: ":1.5".into() }));
        assert_eq!((s.count(), s.sender()), (0, None));
        assert!(!s.apply(Event::SenderGone { sender: ":1.5".into() }), "idempotent");
        // a restarted Telegram: new unique name; the old one's late exit does not clear the new count
        s.apply(Event::Update { sender: ":1.5".into(), count: 2 });
        s.apply(Event::Update { sender: ":1.12".into(), count: 4 });
        assert!(!s.apply(Event::SenderGone { sender: ":1.5".into() }));
        assert_eq!(s.count(), 4);
    }

    // 2.2g-presence: the process by its bus name; it never touches the count
    #[test]
    fn the_client_fact_is_kept_apart_from_the_count() {
        let mut s = State::new();
        assert_eq!(s.client(), None, "unknown until the worker answered");
        s.apply(Event::Update { sender: ":1.5".into(), count: 3 });
        assert!(!s.apply(Event::Client { present: true }));
        assert_eq!((s.client(), s.count()), (Some(true), 3));
        assert!(!s.apply(Event::Client { present: false }));
        assert_eq!((s.client(), s.count()), (Some(false), 3), "the badge is cleared by the sender's exit, not by the name");
    }
}
