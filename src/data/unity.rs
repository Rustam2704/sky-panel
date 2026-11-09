//! Unity launcher state for every desktop application and Telegram's dedicated item.
//!
//! Updates are keyed by desktop file id. Sender exit signals clear every entry owned by that
//! connection. The Telegram item reads its count from this same state.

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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Properties {
    pub count: Option<i64>,
    pub count_visible: Option<bool>,
    pub progress: Option<f64>,
    pub progress_visible: Option<bool>,
    pub urgent: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LauncherState {
    pub count: i64,
    pub count_visible: bool,
    pub progress: f64,
    pub progress_visible: bool,
    pub urgent: bool,
    pub sender: String,
}

impl LauncherState {
    pub fn badge(&self) -> Option<i64> { (self.count_visible && self.count > 0).then_some(self.count) }
    pub fn progress_bar(&self) -> Option<f64> { self.progress_visible.then_some(self.progress) }
}

/// A fact, in the order the bus delivered it.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Update { desktop_id: String, sender: String, properties: Properties },
    /// The unique name `sender` left the bus.
    SenderGone { sender: String },
    /// `org.telegram.desktop` got (`present`) or lost its owner: the Telegram process runs / is gone (`pgrep -x Telegram`). Sent once at
    /// the worker's start with the answer of that moment.
    Client { present: bool },
}

pub fn desktop_id(uri: &str) -> Option<String> {
    let id = uri.strip_prefix("application://")?;
    (!id.is_empty() && !id.contains('/') && !id.contains('?') && id.to_ascii_lowercase().ends_with(".desktop")).then(|| id.to_lowercase())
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

fn to_float(v: &Value<'_>) -> Option<f64> {
    match v {
        Value::Value(inner) => to_float(inner),
        Value::F64(n) if n.is_finite() => Some(*n),
        Value::U8(n) => Some(f64::from(*n)),
        Value::I16(n) => Some(f64::from(*n)),
        Value::U16(n) => Some(f64::from(*n)),
        Value::I32(n) => Some(f64::from(*n)),
        Value::U32(n) => Some(f64::from(*n)),
        Value::I64(n) => Some(*n as f64),
        Value::U64(n) => Some(*n as f64),
        _ => None,
    }
}

pub fn properties_of(values: &HashMap<String, Value<'_>>) -> Option<Properties> {
    let count_visible = values.get("count-visible").map(truthy);
    // Telegram's old handler never converted the number while visibility was false.
    let count = match values.get("count") { Some(v) if count_visible == Some(false) => to_int(v), Some(v) => Some(to_int(v)?), None => None };
    let progress = match values.get("progress") { Some(v) => Some(to_float(v)?.clamp(0.0, 1.0)), None => None };
    Some(Properties {
        count,
        count_visible,
        progress,
        progress_visible: values.get("progress-visible").map(truthy),
        urgent: values.get("urgent").map(truthy),
    })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    apps: HashMap<String, LauncherState>,
    telegram_id: Option<String>,
    client: Option<bool>,
}

impl State {
    pub fn new() -> State { State::default() }
    pub fn app(&self, id: &str) -> Option<&LauncherState> { self.apps.get(&id.to_lowercase()) }
    pub fn count(&self) -> i64 {
        self.telegram_id.as_ref().and_then(|id| self.apps.get(id)).filter(|s| s.count_visible).map_or(0, |s| s.count)
    }
    pub fn client(&self) -> Option<bool> { self.client }

    /// The ids whose dock slots changed. An exit may clear several applications.
    pub fn apply(&mut self, event: Event) -> Vec<String> {
        match event {
            Event::Client { present } => { self.client = Some(present); Vec::new() }
            Event::Update { desktop_id, sender, properties } => {
                let id = desktop_id.to_lowercase();
                let entry = self.apps.entry(id.clone()).or_default();
                let before = entry.clone();
                if entry.sender != sender { *entry = LauncherState { sender, ..LauncherState::default() }; }
                if let Some(v) = properties.count { entry.count = v; }
                if let Some(v) = properties.count_visible { entry.count_visible = v; }
                if let Some(v) = properties.progress { entry.progress = v; }
                if let Some(v) = properties.progress_visible { entry.progress_visible = v; }
                if let Some(v) = properties.urgent { entry.urgent = v; }
                if is_telegram(&id) { self.telegram_id = Some(id.clone()); }
                if *entry == before { Vec::new() } else { vec![id] }
            }
            Event::SenderGone { sender } => {
                let changed: Vec<_> = self.apps.iter().filter(|(_, app)| app.sender == sender).map(|(id, _)| id.clone()).collect();
                for id in &changed { self.apps.remove(id); }
                changed
            }
        }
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

/// End the watch of a sender whose bus connection has gone away.
fn forget(dbus: &DBusProxy<'_>, watched: &mut HashMap<String, MatchRule<'static>>, sender: &str) {
    if let Some(old) = watched.remove(sender)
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
    // One NameOwnerChanged match per live sender that has published an application entry.
    let mut watched: HashMap<String, MatchRule<'static>> = HashMap::new();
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
                let (Some(desktop_id), Some(properties)) = (desktop_id(&launcher), properties_of(&values)) else { continue };
                let Some(sender) = header.sender().map(|s| s.to_string()) else { continue };
                if !watched.contains_key(&sender) {
                    // R-21: a rule or a name query that fails costs the exit watch of this one sender, never the worker
                    match watch(&dbus, &sender) {
                        Ok(rule) => { watched.insert(sender.clone(), rule); }
                        Err(e) => log::warn("unity-rule", &[("error", &e.to_string())]),
                    }
                }
                emit(Event::Update { desktop_id, sender: sender.clone(), properties });
                if watched.contains_key(&sender) {
                    // subscribed, now ask: an exit between the signal and the rule is not lost
                    match sender_is_here(&dbus, &sender) {
                        Ok(true) => {}
                        Ok(false) => {
                            emit(Event::SenderGone { sender: sender.clone() });
                            forget(&dbus, &mut watched, &sender);
                        }
                        Err(e) => log::warn("unity-rule", &[("error", &e.to_string())]),
                    }
                }
            }
            Some("NameOwnerChanged") => {
                let Ok((name, _old, new)) = msg.body().deserialize::<(String, String, String)>() else { continue };
                if name == CLIENT_NAME {
                    emit(Event::Client { present: !new.is_empty() });
                    continue;
                }
                if new.is_empty() && watched.contains_key(&name) {
                    forget(&dbus, &mut watched, &name);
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

    fn update(id: &str, sender: &str, properties: Properties) -> Event {
        Event::Update { desktop_id: id.into(), sender: sender.into(), properties }
    }

    #[test]
    fn every_desktop_launcher_has_independent_count_and_progress() {
        assert_eq!(desktop_id("application://firefox.desktop"), Some("firefox.desktop".into()));
        assert_eq!(desktop_id("else://firefox.desktop"), None);
        let mut s = State::new();
        let p = Properties { count: Some(3), count_visible: Some(true), ..Properties::default() };
        assert_eq!(s.apply(update("firefox.desktop", ":1.5", p)), ["firefox.desktop"]);
        assert_eq!(s.app("firefox.desktop").and_then(LauncherState::badge), Some(3));
        assert_eq!(s.count(), 0);
        s.apply(update("firefox.desktop", ":1.5", Properties { count_visible: Some(false), ..Properties::default() }));
        assert_eq!(s.app("firefox.desktop").and_then(LauncherState::badge), None);
        s.apply(update("firefox.desktop", ":1.5", Properties { progress: Some(0.5), progress_visible: Some(true), ..Properties::default() }));
        assert_eq!(s.app("firefox.desktop").and_then(LauncherState::progress_bar), Some(0.5));
        assert_eq!(s.apply(Event::SenderGone { sender: ":1.5".into() }), ["firefox.desktop"]);
        assert!(s.app("firefox.desktop").is_none());
    }

    #[test]
    fn telegram_item_uses_the_same_entry_and_keeps_its_count_semantics() {
        let mut s = State::new();
        assert_eq!(s.count(), 0);
        s.apply(update("org.telegram.desktop.desktop", ":1.5", Properties { count: Some(3), count_visible: Some(true), ..Properties::default() }));
        assert_eq!(s.count(), 3);
        s.apply(Event::Client { present: false });
        assert_eq!((s.count(), s.client()), (3, Some(false)));
        s.apply(update("org.telegram.desktop.desktop", ":1.5", Properties { count_visible: Some(false), ..Properties::default() }));
        assert_eq!(s.count(), 0);
        s.apply(Event::SenderGone { sender: ":1.5".into() });
        assert_eq!(s.count(), 0);
    }

    #[test]
    fn sender_exit_clears_all_its_apps_only() {
        let mut s = State::new();
        let p = Properties { count: Some(3), count_visible: Some(true), ..Properties::default() };
        s.apply(update("firefox.desktop", ":1.5", p.clone()));
        s.apply(update("kitty.desktop", ":1.5", p.clone()));
        s.apply(update("telegram.desktop", ":1.9", p));
        let mut changed = s.apply(Event::SenderGone { sender: ":1.5".into() });
        changed.sort();
        assert_eq!(changed, ["firefox.desktop", "kitty.desktop"]);
        assert_eq!(s.count(), 3);
    }

    #[test]
    fn all_properties_are_parsed() {
        let mut v = HashMap::new();
        v.insert("count".into(), Value::I64(3));
        v.insert("count-visible".into(), Value::Bool(true));
        v.insert("progress".into(), Value::F64(0.5));
        v.insert("progress-visible".into(), Value::Bool(true));
        v.insert("urgent".into(), Value::Bool(true));
        let p = properties_of(&v).unwrap();
        assert_eq!((p.count, p.count_visible, p.progress, p.progress_visible, p.urgent), (Some(3), Some(true), Some(0.5), Some(true), Some(true)));
        v.insert("count".into(), Value::Str("bad".into()));
        assert!(properties_of(&v).is_none());
        v.insert("count-visible".into(), Value::Bool(false));
        assert_eq!(properties_of(&v).unwrap().count_visible, Some(false), "hidden bad count is ignored");
    }
}
