//! The StatusNotifier host of the panel (step 4.1, decisions D4 and deviation D-7; contract C7/P10).
//!
//! Original: Plasma's system tray applets, three invisible ones in the stock panel (`applets/systemtray/statusnotifieritemhost.cpp`,
//! `statusnotifieritemsource.cpp`, `systemtray.cpp`, plasma-workspace v6.8.2), each hosting the SNI items whose id is not in
//! `hiddenTrayItems` (`sky-panel.js:21`). Translated here, branch by branch:
//!
//! * `StatusNotifierItemHost::init`: the host owns `org.kde.StatusNotifierHost-<pid>`, watches `org.kde.StatusNotifierWatcher` for
//!   owner changes, and on every appearance calls `RegisterStatusNotifierHost(name)` and reads `RegisteredStatusNotifierItems`;
//!   `StatusNotifierItemRegistered/Unregistered` add and remove items; a watcher that disappears removes all items
//!   (`removeAllSNIServices`). Item strings are always `service/path` (an item without a `/` is invalid, ctor of the source).
//! * `StatusNotifierItemSource::refresh`: `Properties.GetAll("org.kde.StatusNotifierItem")` after `NewTitle`, `NewIcon`,
//!   `NewAttentionIcon`, `NewOverlayIcon`, `NewToolTip`, `NewStatus`, `NewMenu`; an icon is the `IconName` when non-empty, else the
//!   `IconPixmap`; the attention icon the same way; `IconThemePath` adds a search directory; a missing `Title` takes the tooltip
//!   title (the Discord case).
//! * `SystemTray::activate` / `secondaryActivate` / `openContextMenu`: ask for an xdg-activation token, call
//!   `ProvideXdgActivationToken(token)` on the item and then the action; `scroll` takes no token. A context menu goes through
//!   the item's dbusmenu (`menu.rs`), falling back to `ContextMenu(x, y)` when it has none.
//!
//! Search for a ready-made host crate (04.11-05.11): `system-tray` 0.8.9 (MIT, zbus 5 but built on a tokio reactor: the panel has no
//! async runtime and its idle rule is zero wake-ups; it has no `ProvideXdgActivationToken`; items arrive as raw property
//! structs only), `stray` 0.1.3 (MIT, zbus 2, tokio, a watcher implementation, unmaintained since 2023), `ksni` 0.3.7 (the
//! tray-ICON side, not a host), `dbusmenu-zbus` 0.1.0 (interface definitions only). None covers the host duties above, so the host
//! is written here on the panel's own zbus connection pattern (`dbus::keyboard`: one worker thread, one ordered message stream).
//!
//! Events, not polls: the worker sleeps in the message iterator; a click's calls run on their own short thread so the event loop
//! never waits for a bus. The result of everything is a [`HostEvent`] handed to the loop.

#![allow(clippy::too_many_arguments, clippy::chunks_exact_to_as_chunks, clippy::needless_lifetimes)]

pub mod ctl;
pub mod grid;
pub mod icon;
pub mod menu;
pub mod popup;

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::{Arc, OnceLock};
use std::thread;

use zbus::blocking::{Connection, MessageIterator, fdo::DBusProxy};
use zbus::message::{Message, Type};
use zbus::names::BusName;
use zbus::zvariant::{OwnedValue, Value};
use zbus::MatchRule;

use crate::items::tray::TrayEntry;
use crate::log;

pub const WATCHER: &str = "org.kde.StatusNotifierWatcher";
pub const WATCHER_PATH: &str = "/StatusNotifierWatcher";
pub const ITEM_IFACE: &str = "org.kde.StatusNotifierItem";
const PROPS: &str = "org.freedesktop.DBus.Properties";
const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const MENU_IFACE: &str = "com.canonical.dbusmenu";

/// An icon image of the `a(iiay)` properties: width, height, ARGB32 bytes in network order (A R G B per pixel).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Argb {
    pub w: i32,
    pub h: i32,
    pub data: Vec<u8>,
}

/// One of the item's icons: the theme name, the file the host found for it, or the pixmaps the item sent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IconSet {
    pub name: String,
    /// resolved by the worker (`icon::resolve`): the file of `name` in the item's theme path or the active theme
    pub file: Option<std::path::PathBuf>,
    pub pixmaps: Vec<Argb>,
}

impl IconSet {
    pub fn is_empty(&self) -> bool {
        self.name.is_empty() && self.pixmaps.is_empty()
    }
}

/// `Status` of an item (spec: Passive, Active, NeedsAttention). Unknown strings read as Active, as the stock tray does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    Passive,
    #[default]
    Active,
    NeedsAttention,
}

impl Status {
    pub fn parse(s: &str) -> Status {
        match s {
            "Passive" => Status::Passive,
            "NeedsAttention" => Status::NeedsAttention,
            _ => Status::Active,
        }
    }
}

/// Everything the host knows about one item (`StatusNotifierItemSource`'s fields).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItemData {
    /// `service/path` as the watcher announced it: the key of every later event
    pub key: String,
    pub id: String,
    pub title: String,
    pub category: String,
    pub status: Status,
    pub icon: IconSet,
    pub attention: IconSet,
    pub theme_path: String,
    pub tooltip_title: String,
    pub tooltip_text: String,
    /// object path of the dbusmenu (`Menu`), `None` when absent or `/NO_DBUSMENU`
    pub menu: Option<String>,
    pub item_is_menu: bool,
}

impl ItemData {
    /// The row the model of the button keeps. Hidden-id filtering happens in `TrayModel`, not here.
    pub fn entry(&self) -> TrayEntry {
        TrayEntry { id: self.id.clone(), service: self.key.clone(), title: self.title.clone() }
    }

    /// The icon drawn now: the attention icon while the item needs attention and has one, else the main icon.
    pub fn shown_icon(&self) -> &IconSet {
        if self.status == Status::NeedsAttention && !self.attention.is_empty() { &self.attention } else { &self.icon }
    }
}

/// What the worker tells the loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostEvent {
    /// The watcher is on the bus (the host registered with it) or gone (all its items went).
    Watcher { present: bool },
    /// An item appeared or one of its properties changed (always the whole record).
    Item(Box<ItemData>),
    /// The item left (unregistered, or its owner left the bus).
    Gone(String),
    /// A dbusmenu fact of one item.
    Menu { key: String, event: menu::MenuEvent },
}

/// Where the worker hands its facts: in the panel a calloop channel sender, in tests a std channel.
pub type Emit = Arc<dyn Fn(HostEvent) + Send + Sync>;

// ---------------------------------------------------------------------------------------------------------------
// properties
// ---------------------------------------------------------------------------------------------------------------

/// `service` and `path` of an announced item string. Plasma refuses a string without a `/` (`Invalid notifierItemId`).
pub fn split_key(key: &str) -> Option<(&str, &str)> {
    let slash = key.find('/')?;
    let (service, path) = key.split_at(slash);
    (!service.is_empty()).then_some((service, path))
}

fn string_of(v: Option<&OwnedValue>) -> String {
    v.and_then(|v| <&str>::try_from(&**v).ok()).unwrap_or_default().to_string()
}

fn pixmaps_of(v: Option<&OwnedValue>) -> Vec<Argb> {
    let Some(Value::Array(array)) = v.map(|v| &**v) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in array.iter() {
        let Value::Structure(s) = menu::unwrap_variant(entry) else { continue };
        let fields = s.fields();
        let (Some(Value::I32(w)), Some(Value::I32(h)), Some(Value::Array(bytes))) = (fields.first().map(menu::unwrap_variant), fields.get(1).map(menu::unwrap_variant), fields.get(2).map(menu::unwrap_variant)) else { continue };
        let data: Vec<u8> = bytes.iter().filter_map(|b| if let Value::U8(b) = b { Some(*b) } else { None }).collect();
        // a pixmap whose byte count is not w * h * 4 is the item's mistake: skipped, as `imageVectorToPixmap` skips a bad image
        if *w > 0 && *h > 0 && data.len() == (*w as usize) * (*h as usize) * 4 {
            out.push(Argb { w: *w, h: *h, data });
        }
    }
    out
}

fn tooltip_of(v: Option<&OwnedValue>) -> (String, String) {
    let Some(Value::Structure(s)) = v.map(|v| menu::unwrap_variant(v)) else { return (String::new(), String::new()) };
    let fields = s.fields();
    let text = |i: usize| match fields.get(i).map(menu::unwrap_variant) {
        Some(Value::Str(s)) => s.to_string(),
        _ => String::new(),
    };
    (text(2), text(3))
}

/// The record of a `GetAll("org.kde.StatusNotifierItem")` reply (`StatusNotifierItemSource::performRefresh` second half).
pub fn parse_props(key: &str, props: &HashMap<String, OwnedValue>) -> ItemData {
    let get = |k: &str| props.get(k);
    let (tooltip_title, tooltip_text) = tooltip_of(get("ToolTip"));
    let mut title = string_of(get("Title"));
    if title.is_empty() && !tooltip_title.is_empty() {
        title = tooltip_title.clone();
    }
    let menu = match get("Menu").map(|v| &**v) {
        Some(Value::ObjectPath(p)) if !p.as_str().is_empty() && p.as_str() != "/NO_DBUSMENU" => Some(p.to_string()),
        _ => None,
    };
    ItemData {
        key: key.to_string(),
        id: string_of(get("Id")),
        title,
        category: string_of(get("Category")),
        status: Status::parse(&string_of(get("Status"))),
        icon: IconSet { name: string_of(get("IconName")), file: None, pixmaps: pixmaps_of(get("IconPixmap")) },
        attention: IconSet { name: string_of(get("AttentionIconName")), file: None, pixmaps: pixmaps_of(get("AttentionIconPixmap")) },
        theme_path: string_of(get("IconThemePath")),
        tooltip_title,
        tooltip_text,
        menu,
        item_is_menu: matches!(get("ItemIsMenu").map(|v| &**v), Some(Value::Bool(true))),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// the worker
// ---------------------------------------------------------------------------------------------------------------

/// What a call of the worker waits for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Pending {
    HasOwner,
    RegisterHost,
    Registered,
    Owner(String),
    Props(String),
}

#[derive(Debug, Default)]
struct Slot {
    service: String,
    path: String,
    /// the unique name that owns `service` (equal to it for a unique name); known after `GetNameOwner`
    owner: Option<String>,
}

/// The handle the loop keeps: it starts the click calls. The connection is the worker's (set once the worker is connected).
#[derive(Clone)]
pub struct Host {
    conn: Arc<OnceLock<Connection>>,
    emit: Emit,
    name: String,
}

/// Start the host on the session bus. The thread lives as long as the process.
pub fn spawn(emit: Emit) -> std::io::Result<Host> {
    spawn_with(crate::dbus::connect_session, emit, format!("org.kde.StatusNotifierHost-{}", std::process::id()))
}

/// Start the host on the connection `connect` makes (inside the thread: connecting waits for the bus), owning `host_name`.
pub fn spawn_with(connect: impl FnOnce() -> zbus::Result<Connection> + Send + 'static, emit: Emit, host_name: String) -> std::io::Result<Host> {
    let conn = Arc::new(OnceLock::new());
    let host = Host { conn: Arc::clone(&conn), emit: Arc::clone(&emit), name: host_name.clone() };
    thread::Builder::new().name("sni-host".into()).spawn(move || {
        let run = connect().and_then(|c| {
            let _ = conn.set(c.clone());
            run(c, &*emit, &host_name)
        });
        if let Err(e) = run {
            log::error("dbus-worker-ended", &[("worker", "sni-host"), ("error", &e.to_string())]);
        }
    })?;
    Ok(host)
}

fn rule(builder: zbus::match_rule::Builder<'_>) -> MatchRule<'static> {
    builder.build().to_owned()
}

struct Worker<'a> {
    conn: Connection,
    host_name: &'a str,
    pending: HashMap<NonZeroU32, Pending>,
    items: HashMap<String, Slot>,
    watcher_present: bool,
    emit: &'a dyn Fn(HostEvent),
}

impl Worker<'_> {
    fn ask<B: serde::Serialize + zbus::zvariant::DynamicType>(&mut self, what: Pending, dest: &str, path: &str, iface: &str, member: &str, body: &B) -> zbus::Result<()> {
        let msg = Message::method_call(path, member)?.destination(BusName::try_from(dest)?)?.interface(iface)?.build(body)?;
        self.conn.send(&msg)?;
        self.pending.insert(msg.primary_header().serial_num(), what);
        Ok(())
    }

    /// `registerWatcher`: tell the watcher this host exists and ask for the items it has.
    fn register_watcher(&mut self) -> zbus::Result<()> {
        self.watcher_present = true;
        (self.emit)(HostEvent::Watcher { present: true });
        let name = self.host_name.to_string();
        self.ask(Pending::RegisterHost, WATCHER, WATCHER_PATH, WATCHER, "RegisterStatusNotifierHost", &(name,))?;
        self.ask(Pending::Registered, WATCHER, WATCHER_PATH, PROPS, "Get", &(WATCHER, "RegisteredStatusNotifierItems"))
    }

    /// `unregisterWatcher`: `removeAllSNIServices`.
    fn lose_watcher(&mut self) {
        if !self.watcher_present {
            return;
        }
        self.watcher_present = false;
        let keys: Vec<String> = self.items.keys().cloned().collect();
        self.items.clear();
        for key in keys {
            (self.emit)(HostEvent::Gone(key));
        }
        (self.emit)(HostEvent::Watcher { present: false });
    }

    /// `addSNIService`: a known key is not added twice (the initial list can race the signal).
    fn add_item(&mut self, key: &str) -> zbus::Result<()> {
        if self.items.contains_key(key) {
            return Ok(());
        }
        let Some((service, path)) = split_key(key) else {
            log::warn("sni-invalid-id", &[("item", key)]);
            return Ok(());
        };
        let unique = service.starts_with(':');
        self.items.insert(key.to_string(), Slot { service: service.to_string(), path: path.to_string(), owner: unique.then(|| service.to_string()) });
        if unique {
            self.refresh(key)
        } else {
            self.ask(Pending::Owner(key.to_string()), DBUS_NAME, DBUS_PATH, DBUS_NAME, "GetNameOwner", &(service,))
        }
    }

    fn refresh(&mut self, key: &str) -> zbus::Result<()> {
        let Some(slot) = self.items.get(key) else { return Ok(()) };
        let (service, path) = (slot.service.clone(), slot.path.clone());
        self.ask(Pending::Props(key.to_string()), &service, &path, PROPS, "GetAll", &(ITEM_IFACE,))
    }

    fn remove_item(&mut self, key: &str) {
        if self.items.remove(key).is_some() {
            (self.emit)(HostEvent::Gone(key.to_string()));
        }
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
                    self.register_watcher()?;
                }
            }
            Pending::RegisterHost => {}
            Pending::Registered => {
                if failed {
                    return Ok(());
                }
                let listed = msg.body().deserialize::<OwnedValue>().ok().and_then(|v| Vec::<String>::try_from(v).ok()).unwrap_or_default();
                for key in listed {
                    self.add_item(&key)?;
                }
            }
            Pending::Owner(key) => {
                if failed {
                    // the service is not on the bus (any more): there is nothing to host
                    self.remove_item(&key);
                    return Ok(());
                }
                if let (Some(slot), Ok(owner)) = (self.items.get_mut(&key), msg.body().deserialize::<String>()) {
                    slot.owner = Some(owner);
                    self.refresh(&key)?;
                }
            }
            Pending::Props(key) => {
                if failed {
                    self.remove_item(&key);
                    return Ok(());
                }
                if !self.items.contains_key(&key) {
                    return Ok(());
                }
                let Ok(props) = msg.body().deserialize::<HashMap<String, OwnedValue>>() else { return Ok(()) };
                let mut data = parse_props(&key, &props);
                icon::resolve(&mut data);
                (self.emit)(HostEvent::Item(Box::new(data)));
            }
        }
        Ok(())
    }

    fn item_of_signal(&self, header: &zbus::message::Header<'_>) -> Option<String> {
        let sender = header.sender()?.as_str();
        let path = header.path()?.as_str();
        self.items.iter().find(|(_, s)| s.owner.as_deref() == Some(sender) && s.path == path).map(|(k, _)| k.clone())
    }

    fn signal(&mut self, msg: &Message) -> zbus::Result<()> {
        let header = msg.header();
        let (Some(member), Some(iface)) = (header.member(), header.interface()) else { return Ok(()) };
        match (iface.as_str(), member.as_str()) {
            (DBUS_NAME, "NameOwnerChanged") => {
                let Ok((name, old, new)) = msg.body().deserialize::<(String, String, String)>() else { return Ok(()) };
                if name == WATCHER {
                    if new.is_empty() {
                        self.lose_watcher();
                    } else if old.is_empty() {
                        self.register_watcher()?;
                    }
                } else if new.is_empty() {
                    // an item whose owner left the bus without unregistering (the watcher tells the same; the second removal is a no-op)
                    let gone: Vec<String> = self.items.iter().filter(|(_, s)| s.service == name || s.owner.as_deref() == Some(name.as_str())).map(|(k, _)| k.clone()).collect();
                    for key in gone {
                        self.remove_item(&key);
                    }
                }
            }
            (WATCHER, "StatusNotifierItemRegistered") => {
                if let Ok(key) = msg.body().deserialize::<String>() {
                    self.add_item(&key)?;
                }
            }
            (WATCHER, "StatusNotifierItemUnregistered") => {
                if let Ok(key) = msg.body().deserialize::<String>() {
                    self.remove_item(&key);
                }
            }
            (ITEM_IFACE, "NewTitle" | "NewIcon" | "NewAttentionIcon" | "NewOverlayIcon" | "NewToolTip" | "NewStatus" | "NewMenu") => {
                if let Some(key) = self.item_of_signal(&header) {
                    self.refresh(&key)?;
                }
            }
            (MENU_IFACE, "LayoutUpdated" | "ItemsPropertiesUpdated") => {
                if let Some(key) = self.item_of_signal_menu(&header) {
                    (self.emit)(HostEvent::Menu { key, event: menu::MenuEvent::Changed });
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The dbusmenu lives at the item's `Menu` path, not at the item's path: match on the owner only (one menu per item).
    fn item_of_signal_menu(&self, header: &zbus::message::Header<'_>) -> Option<String> {
        let sender = header.sender()?.as_str();
        self.items.iter().find(|(_, s)| s.owner.as_deref() == Some(sender)).map(|(k, _)| k.clone())
    }
}

fn run(conn: Connection, emit: &dyn Fn(HostEvent), host_name: &str) -> zbus::Result<()> {
    let dbus = DBusProxy::new(&conn)?;
    // subscribe first, ask second: nothing that happens between the two is lost
    dbus.add_match_rule(rule(MatchRule::builder().msg_type(Type::Signal).sender(DBUS_NAME)?.interface(DBUS_NAME)?.member("NameOwnerChanged")?.path(DBUS_PATH)?))?;
    dbus.add_match_rule(rule(MatchRule::builder().msg_type(Type::Signal).sender(WATCHER)?.interface(WATCHER)?))?;
    dbus.add_match_rule(rule(MatchRule::builder().msg_type(Type::Signal).interface(ITEM_IFACE)?))?;
    dbus.add_match_rule(rule(MatchRule::builder().msg_type(Type::Signal).interface(MENU_IFACE)?))?;
    let stream = MessageIterator::from(&conn);
    // `registerService(m_serviceName)`: the name stays owned for the life of the process
    if let Err(e) = conn.request_name(host_name) {
        log::warn("sni-host-name", &[("name", host_name), ("error", &e.to_string())]);
    }
    let mut w = Worker { conn, host_name, pending: HashMap::new(), items: HashMap::new(), watcher_present: false, emit };
    w.ask(Pending::HasOwner, DBUS_NAME, DBUS_PATH, DBUS_NAME, "NameHasOwner", &(WATCHER,))?;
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

// ---------------------------------------------------------------------------------------------------------------
// clicks
// ---------------------------------------------------------------------------------------------------------------

/// What a click on a cell asks of the item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// left click / tap: `Activate(x, y)`
    Activate,
    /// middle click: `SecondaryActivate(x, y)`
    Secondary,
    /// right click on an item without a menu: `ContextMenu(x, y)`
    ContextMenu,
}

impl Action {
    fn method(self) -> &'static str {
        match self {
            Action::Activate => "Activate",
            Action::Secondary => "SecondaryActivate",
            Action::ContextMenu => "ContextMenu",
        }
    }
}

/// `ProvideXdgActivationToken(token)` then `method(x, y)`: the order of `SystemTray::activate` (the item may raise its window with
/// the token while handling the action).
pub fn act_on(conn: &Connection, key: &str, action: Action, x: i32, y: i32, token: Option<&str>) -> zbus::Result<()> {
    let Some((service, path)) = split_key(key) else { return Ok(()) };
    if let Some(token) = token.filter(|t| !t.is_empty()) {
        conn.call_method(Some(service), path, Some(ITEM_IFACE), "ProvideXdgActivationToken", &(token,))?;
    }
    conn.call_method(Some(service), path, Some(ITEM_IFACE), action.method(), &(x, y))?;
    Ok(())
}

/// `Scroll(delta, orientation)`, no token (`SystemTray::scroll`).
pub fn scroll_on(conn: &Connection, key: &str, delta: i32, orientation: &str) -> zbus::Result<()> {
    let Some((service, path)) = split_key(key) else { return Ok(()) };
    conn.call_method(Some(service), path, Some(ITEM_IFACE), "Scroll", &(delta, orientation))?;
    Ok(())
}

impl Host {
    /// The host name the watcher was told.
    pub fn name(&self) -> &str {
        &self.name
    }

    fn run_call(&self, what: &'static str, f: impl FnOnce(&Connection, &Emit) -> zbus::Result<()> + Send + 'static) {
        let (conn, emit) = (Arc::clone(&self.conn), Arc::clone(&self.emit));
        let started = thread::Builder::new().name(format!("sni-{what}")).spawn(move || {
            let Some(conn) = conn.get() else {
                log::warn("sni-call-failed", &[("call", what), ("error", "not connected")]);
                return;
            };
            if let Err(e) = f(conn, &emit) {
                log::warn("sni-call-failed", &[("call", what), ("error", &e.to_string())]);
            }
        });
        if let Err(e) = started {
            log::warn("sni-call-failed", &[("call", what), ("error", &e.to_string())]);
        }
    }

    /// A click on a cell: the call runs on its own short thread (a click is human rate; the loop never waits).
    pub fn act(&self, key: &str, action: Action, x: i32, y: i32, token: Option<String>) {
        let key = key.to_string();
        self.run_call(action.method(), move |conn, _| act_on(conn, &key, action, x, y, token.as_deref()));
    }

    pub fn scroll(&self, key: &str, delta: i32, orientation: &str) {
        let (key, orientation) = (key.to_string(), orientation.to_string());
        self.run_call("Scroll", move |conn, _| scroll_on(conn, &key, delta, &orientation));
    }

    /// `AboutToShow(parent)` then `GetLayout(parent, -1)` of the item's menu; the layout comes back as a [`HostEvent::Menu`].
    pub fn fetch_menu(&self, key: &str, menu_path: &str, parent: i32) {
        let (key, menu_path) = (key.to_string(), menu_path.to_string());
        self.run_call("GetLayout", move |conn, emit| {
            let Some((service, _)) = split_key(&key) else { return Ok(()) };
            let event = match menu::fetch(conn, service, &menu_path, parent) {
                Ok(layout) => menu::MenuEvent::Layout { parent, layout },
                Err(e) => menu::MenuEvent::Failed(e.to_string()),
            };
            emit(HostEvent::Menu { key, event });
            Ok(())
        });
    }

    /// A click on a menu row: `ProvideXdgActivationToken` then `Event(id, "clicked", 0, timestamp)` (`actionActivated`).
    pub fn click_menu(&self, key: &str, menu_path: &str, id: i32, token: Option<String>) {
        let (key, menu_path) = (key.to_string(), menu_path.to_string());
        self.run_call("Event", move |conn, _| {
            let Some((service, path)) = split_key(&key) else { return Ok(()) };
            if let Some(token) = token.filter(|t| !t.is_empty()) {
                conn.call_method(Some(service), path, Some(ITEM_IFACE), "ProvideXdgActivationToken", &(token,))?;
            }
            menu::click(conn, service, &menu_path, id)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::{ObjectPath, Structure};

    fn ov<'a, T: Into<Value<'a>>>(v: T) -> OwnedValue {
        OwnedValue::try_from(v.into()).expect("owned")
    }

    fn pixmap(w: i32, h: i32, fill: u8) -> Value<'static> {
        let bytes: Vec<u8> = vec![fill; (w * h * 4) as usize];
        Value::Structure(Structure::from((w, h, bytes)))
    }

    #[test]
    fn keys_are_service_slash_path_and_nothing_else() {
        assert_eq!(split_key(":1.7/StatusNotifierItem"), Some((":1.7", "/StatusNotifierItem")));
        assert_eq!(split_key("org.kde.foo/a/b"), Some(("org.kde.foo", "/a/b")));
        assert_eq!(split_key("nope"), None, "Invalid notifierItemId");
        assert_eq!(split_key("/path-only"), None);
    }

    #[test]
    fn a_get_all_reply_becomes_the_record() {
        let mut p: HashMap<String, OwnedValue> = HashMap::new();
        p.insert("Id".into(), ov("Steam"));
        p.insert("Title".into(), ov(""));
        p.insert("Status".into(), ov("NeedsAttention"));
        p.insert("Category".into(), ov("ApplicationStatus"));
        p.insert("IconName".into(), ov("steam_tray"));
        p.insert("IconThemePath".into(), ov("/opt/steam/icons"));
        p.insert("AttentionIconName".into(), ov(""));
        p.insert("ItemIsMenu".into(), ov(true));
        p.insert("Menu".into(), ov(ObjectPath::try_from("/MenuBar").expect("path")));
        p.insert("IconPixmap".into(), ov(Value::Array(vec![pixmap(2, 2, 0xff), pixmap(1, 1, 0x10)].into())));
        p.insert("ToolTip".into(), ov(Value::Structure(Structure::from(("steam", Vec::<(i32, i32, Vec<u8>)>::new(), "Steam", "3 friends online")))));
        let d = parse_props(":1.9/StatusNotifierItem", &p);
        assert_eq!((d.id.as_str(), d.category.as_str(), d.status), ("Steam", "ApplicationStatus", Status::NeedsAttention));
        assert_eq!(d.title, "Steam", "an empty Title takes the tooltip title");
        assert_eq!((d.tooltip_title.as_str(), d.tooltip_text.as_str()), ("Steam", "3 friends online"));
        assert_eq!(d.icon.name, "steam_tray");
        assert_eq!(d.icon.pixmaps.len(), 2);
        assert_eq!(d.icon.pixmaps[0], Argb { w: 2, h: 2, data: vec![0xff; 16] });
        assert_eq!(d.theme_path, "/opt/steam/icons");
        assert_eq!(d.menu.as_deref(), Some("/MenuBar"));
        assert!(d.item_is_menu);
        assert_eq!(d.entry(), TrayEntry { id: "Steam".into(), service: ":1.9/StatusNotifierItem".into(), title: "Steam".into() });
        // the attention icon is empty: the main icon stays on screen
        assert_eq!(d.shown_icon().name, "steam_tray");
    }

    #[test]
    fn a_pixmap_of_the_wrong_size_and_no_dbusmenu_are_skipped() {
        let mut p: HashMap<String, OwnedValue> = HashMap::new();
        p.insert("Id".into(), ov("x"));
        p.insert("Menu".into(), ov(ObjectPath::try_from("/NO_DBUSMENU").expect("path")));
        let short = Value::Structure(Structure::from((4i32, 4i32, vec![0u8; 10])));
        p.insert("IconPixmap".into(), ov(Value::Array(vec![short].into())));
        let d = parse_props(":1.1/x", &p);
        assert!(d.icon.pixmaps.is_empty());
        assert_eq!(d.menu, None, "/NO_DBUSMENU disables the menu");
        assert_eq!(d.status, Status::Active, "no Status: active");
        assert_eq!(Status::parse("Passive"), Status::Passive);
        assert_eq!(Status::parse("garbage"), Status::Active);
    }

    #[test]
    fn the_attention_icon_shows_only_while_attention_is_needed() {
        let mut d = ItemData { status: Status::NeedsAttention, ..ItemData::default() };
        d.icon.name = "idle".into();
        d.attention.name = "alert".into();
        assert_eq!(d.shown_icon().name, "alert");
        d.status = Status::Active;
        assert_eq!(d.shown_icon().name, "idle");
    }
}
