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
//! * `StatusNotifierItemSource::refresh`: `Properties.GetAll("org.kde.StatusNotifierItem")` once per item; after that `NewTitle`,
//!   `NewIcon`, `NewAttentionIcon`, `NewOverlayIcon`, `NewToolTip`, `NewStatus`, `NewMenu` each read with `Properties.Get` only what
//!   they announce ([`Prop::announced_by`]; the original reads everything again, pictures included); an icon is the `IconName` when non-empty, else the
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
//! Events, not polls: the reader (`sni-host`) sleeps in the message iterator and hands every message to the worker (`tray-items`), which
//! owns the items and sleeps on that one channel. Every call the host makes (a click, a wheel notch, a menu fetch) is SENT at once from
//! the caller's thread and never waited for, as the original's `QDBusConnection::asyncCall` / `call(QDBus::NoBlock, ...)` are
//! (`statusnotifieritemsource.cpp:567-613`); a reply is consumed by the worker through the table of calls in flight
//! ([`Shared::pending`]). No thread per call: an item that never answers costs one table row.
//!
//! A call has an end of its own, as `asyncCall` has: the bus promises none (dbus-broker, which runs here, never ends a call whose callee
//! is alive and silent). A row carries its deadline, [`REPLY_TIMEOUT`] after the send, and the worker wakes for the nearest one and at
//! no other time ([`Worker::expire`]). An answer to a question about an item or the list of items is still taken when it comes later
//! than that; a menu and a click of long ago are not. The two calls that make the menu of a click have shorter deadlines
//! ([`ABOUT_TO_SHOW_TIMEOUT`], [`LAYOUT_TIMEOUT`]). A gone item takes its rows with it (`remove_item`). The result of everything is a
//! [`HostEvent`] handed to the loop.

#![allow(clippy::too_many_arguments, clippy::chunks_exact_to_as_chunks, clippy::needless_lifetimes)]

pub mod ctl;
pub mod grid;
pub mod icon;
pub mod menu;
pub mod popup;

use std::collections::{BTreeSet, HashMap};
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use zbus::blocking::{Connection, fdo::DBusProxy};
use zbus::message::{Flags, Message, Type};
use zbus::names::BusName;
use zbus::zvariant::{OwnedValue, Value};
use zbus::MatchRule;

use crate::dbus::calls::REPLY_TIMEOUT;
use crate::items::tray::TrayEntry;
use crate::log;

pub const WATCHER: &str = "org.kde.StatusNotifierWatcher";
pub const WATCHER_PATH: &str = "/StatusNotifierWatcher";
pub const ITEM_IFACE: &str = "org.kde.StatusNotifierItem";
const PROPS: &str = "org.freedesktop.DBus.Properties";
const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const MENU_IFACE: &str = "com.canonical.dbusmenu";

/// How long a click waits for the answer to `AboutToShow` before the menu is read without it, and then for the menu itself before nothing
/// is shown: `ABOUT_TO_SHOW_TIMEOUT` and `REFRESH_TIMEOUT` of libdbusmenu-qt (`src/dbusmenuimporter.cpp`). A deviation from Plasma 6.8.4,
/// whose own copy of that importer has neither and waits libdbus' 25 s for each call: the menu of a program that was busy would come up
/// by itself up to 50 s after the click, over whatever the person does by then.
pub const ABOUT_TO_SHOW_TIMEOUT: Duration = Duration::from_secs(3);
pub const LAYOUT_TIMEOUT: Duration = Duration::from_secs(4);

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
    pub overlay: IconSet,
    pub theme_path: String,
    pub tooltip_title: String,
    pub tooltip_text: String,
    /// object path of the dbusmenu (`Menu`), `None` when absent or `/NO_DBUSMENU`
    pub menu: Option<String>,
    pub item_is_menu: bool,
    /// the process that owns the item's name on the bus; 0 = unknown
    pub pid: u32,
}

/// A live item as the dock and the indicators find it: by its key, its `Id` or its process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LiveItem<'a> {
    pub key: &'a str,
    pub id: &'a str,
    /// 0 = unknown
    pub pid: u32,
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
    /// `Activate(x, y)` was answered with an error: the stock tray then opens the item's context menu (`systemtray.cpp` `activate`, the
    /// `activateResult(false)` connection, "primarily for apps using libappindicator"). An `Activate` that is not answered at all is not
    /// one, unlike in the original: a program that shows a modal window inside `Activate` is silent by right, and the menu would come up
    /// by itself 25 s after the click. `click` is the number that went in with [`Host::act`]: the failure is that click's and no other's.
    ActivateFailed { key: String, x: i32, y: i32, click: u64 },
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

/// What an item may hand over as `IconPixmap`: the data comes from another program and is kept for as long as the item lives.
/// A tray icon is drawn at a few dozen pixels; the sizes applications send go up to 256. Larger pictures and a longer list are
/// not copied at all (P4-2).
const PIXMAP_MAX_SIDE: i32 = 1024;
const PIXMAP_MAX_COUNT: usize = 32;

/// Whether a pixmap of `w` x `h` with `len` bytes is kept: not larger than [`PIXMAP_MAX_SIDE`], and a byte count that is not
/// w * h * 4 is the item's mistake: skipped, as `imageVectorToPixmap` skips a bad image.
fn pixmap_fits(w: i32, h: i32, len: usize) -> bool {
    w > 0 && h > 0 && w <= PIXMAP_MAX_SIDE && h <= PIXMAP_MAX_SIDE && len == (w as usize) * (h as usize) * 4
}

/// The pixmaps of an `a(iiay)` value read as typed data: each `ay` is one slice of the message, copied once into the kept [`Argb`].
fn pixmaps_of_raw(raw: &[(i32, i32, &[u8])]) -> Vec<Argb> {
    raw.iter().filter(|(w, h, data)| pixmap_fits(*w, *h, data.len())).take(PIXMAP_MAX_COUNT).map(|&(w, h, data)| Argb { w, h, data: data.to_vec() }).collect()
}

/// The pixmaps of an array value of any other signature (entries or fields wrapped in variants, e.g. `av`): read value by value.
fn pixmaps_of(v: &Value<'_>) -> Vec<Argb> {
    let Value::Array(array) = v else { return Vec::new() };
    let mut out = Vec::new();
    for entry in array.iter() {
        if out.len() == PIXMAP_MAX_COUNT {
            break;
        }
        let Value::Structure(s) = menu::unwrap_variant(entry) else { continue };
        let fields = s.fields();
        let (Some(Value::I32(w)), Some(Value::I32(h)), Some(Value::Array(bytes))) = (fields.first().map(menu::unwrap_variant), fields.get(1).map(menu::unwrap_variant), fields.get(2).map(menu::unwrap_variant)) else { continue };
        let data: Vec<u8> = bytes.iter().filter_map(|b| if let Value::U8(b) = b { Some(*b) } else { None }).collect();
        if pixmap_fits(*w, *h, data.len()) {
            out.push(Argb { w: *w, h: *h, data });
        }
    }
    out
}

/// A `GetAll("org.kde.StatusNotifierItem")` reply (`a{sv}`). The three pixmap properties are decoded straight into [`Argb`]: a
/// generic [`Value`] would hold every byte of their `ay` as a value of its own (and [`OwnedValue`] copies it once more), ~18 000
/// values for a 48x48 icon and its attention icon, on every `NewIcon`. Every other property stays a value.
#[derive(Clone, Debug, Default)]
pub struct ItemProps {
    pub values: HashMap<String, OwnedValue>,
    pub icon: Vec<Argb>,
    pub attention: Vec<Argb>,
    pub overlay: Vec<Argb>,
    /// `ToolTip`'s title and text; its icon pixmaps are skipped as slices, never read (the tray shows no tooltip icon)
    pub tooltip: (String, String),
}

impl zbus::zvariant::Type for ItemProps {
    const SIGNATURE: &'static zbus::zvariant::Signature = <HashMap<String, OwnedValue> as zbus::zvariant::Type>::SIGNATURE;
}

impl<'de> serde::Deserialize<'de> for ItemProps {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Props;
        impl<'de> serde::de::Visitor<'de> for Props {
            type Value = ItemProps;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a{sv}")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<ItemProps, A::Error> {
                let mut out = ItemProps::default();
                while let Some(key) = map.next_key::<String>()? {
                    let list = match key.as_str() {
                        "IconPixmap" => &mut out.icon,
                        "AttentionIconPixmap" => &mut out.attention,
                        "OverlayIconPixmap" => &mut out.overlay,
                        "ToolTip" => {
                            out.tooltip = map.next_value::<TooltipVariant>()?.0;
                            continue;
                        }
                        _ => {
                            let value = map.next_value::<OwnedValue>()?;
                            out.values.insert(key, value);
                            continue;
                        }
                    };
                    *list = map.next_value::<PixmapVariant>()?.0;
                }
                Ok(out)
            }
        }
        deserializer.deserialize_map(Props)
    }
}

/// The variant of one pixmap property: `a(iiay)` (the specification's type) is read typed; another array signature value by
/// value ([`pixmaps_of`]); anything else holds no pixmap.
struct PixmapVariant(Vec<Argb>);

/// The body of a `Properties.Get` reply is one variant.
impl zbus::zvariant::Type for PixmapVariant {
    const SIGNATURE: &'static zbus::zvariant::Signature = &zbus::zvariant::Signature::Variant;
}

impl<'de> serde::Deserialize<'de> for PixmapVariant {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Variant;
        impl<'de> serde::de::Visitor<'de> for Variant {
            type Value = PixmapVariant;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a variant")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<PixmapVariant, A::Error> {
                use serde::de::Error;
                use zbus::zvariant::{Array, DynamicDeserialize, Signature, Type};
                let signature: Signature = seq.next_element()?.ok_or_else(|| A::Error::invalid_length(0, &self))?;
                let missing = || A::Error::invalid_length(1, &"a variant");
                if &signature == <Vec<(i32, i32, Vec<u8>)> as Type>::SIGNATURE {
                    let raw: Vec<(i32, i32, &'de [u8])> = seq.next_element()?.ok_or_else(missing)?;
                    return Ok(PixmapVariant(pixmaps_of_raw(&raw)));
                }
                if matches!(signature, Signature::Array(_)) {
                    let seed = Array::deserializer_for_signature(&signature).map_err(A::Error::custom)?;
                    let array = seq.next_element_seed(seed)?.ok_or_else(missing)?;
                    return Ok(PixmapVariant(pixmaps_of(&Value::Array(array))));
                }
                seq.next_element::<serde::de::IgnoredAny>()?.ok_or_else(missing)?;
                Ok(PixmapVariant(Vec::new()))
            }
        }
        deserializer.deserialize_struct("Variant", &["signature", "value"], Variant)
    }
}

/// The variant of `ToolTip`: `(sa(iiay)ss)` (the specification's type) is read typed, the icon's bytes as borrowed slices
/// (as a generic value each byte of its `ay` was a value of its own, on every `NewToolTip`); another structure value by
/// value; anything else holds no tooltip.
struct TooltipVariant((String, String));

impl zbus::zvariant::Type for TooltipVariant {
    const SIGNATURE: &'static zbus::zvariant::Signature = &zbus::zvariant::Signature::Variant;
}

impl<'de> serde::Deserialize<'de> for TooltipVariant {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Variant;
        impl<'de> serde::de::Visitor<'de> for Variant {
            type Value = TooltipVariant;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a variant")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<TooltipVariant, A::Error> {
                use serde::de::Error;
                use zbus::zvariant::{DynamicDeserialize, Signature, Structure, Type};
                type Spec<'a> = (&'a str, Vec<(i32, i32, &'a [u8])>, &'a str, &'a str);
                let signature: Signature = seq.next_element()?.ok_or_else(|| A::Error::invalid_length(0, &self))?;
                let missing = || A::Error::invalid_length(1, &"a variant");
                if &signature == <(String, Vec<(i32, i32, Vec<u8>)>, String, String) as Type>::SIGNATURE {
                    let (_, _, title, text): Spec<'de> = seq.next_element()?.ok_or_else(missing)?;
                    return Ok(TooltipVariant((title.to_owned(), text.to_owned())));
                }
                if matches!(signature, Signature::Structure(_)) {
                    let seed = Structure::deserializer_for_signature(&signature).map_err(A::Error::custom)?;
                    let s = seq.next_element_seed(seed)?.ok_or_else(missing)?;
                    return Ok(TooltipVariant(tooltip_fields(&s)));
                }
                seq.next_element::<serde::de::IgnoredAny>()?.ok_or_else(missing)?;
                Ok(TooltipVariant((String::new(), String::new())))
            }
        }
        deserializer.deserialize_struct("Variant", &["signature", "value"], Variant)
    }
}

/// Title and text of a `ToolTip` structure (fields 2 and 3).
fn tooltip_fields(s: &zbus::zvariant::Structure<'_>) -> (String, String) {
    let fields = s.fields();
    let text = |i: usize| match fields.get(i).map(menu::unwrap_variant) {
        Some(Value::Str(s)) => s.to_string(),
        _ => String::new(),
    };
    (text(2), text(3))
}

/// The record of a `GetAll("org.kde.StatusNotifierItem")` reply (`StatusNotifierItemSource::performRefresh` second half).
pub fn parse_props(key: &str, props: ItemProps) -> ItemData {
    let ItemProps { values, icon, attention, overlay, tooltip: (tooltip_title, tooltip_text) } = props;
    let get = |k: &str| values.get(k);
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
        icon: IconSet { name: string_of(get("IconName")), file: None, pixmaps: icon },
        attention: IconSet { name: string_of(get("AttentionIconName")), file: None, pixmaps: attention },
        overlay: IconSet { name: string_of(get("OverlayIconName")), file: None, pixmaps: overlay },
        theme_path: string_of(get("IconThemePath")),
        tooltip_title,
        tooltip_text,
        menu,
        item_is_menu: matches!(get("ItemIsMenu").map(|v| &**v), Some(Value::Bool(true))),
        // not a property of the item: the host fills in what the bus said
        pid: 0,
    }
}

/// A property that a signal of an item announces as changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Prop {
    Title,
    IconName,
    IconPixmap,
    IconThemePath,
    AttentionIconName,
    AttentionIconPixmap,
    OverlayIconName,
    OverlayIconPixmap,
    ToolTip,
    Status,
    Menu,
}

impl Prop {
    /// What the signal `member` of `org.kde.StatusNotifierItem` says has changed; empty for another signal.
    fn announced_by(member: &str) -> &'static [Prop] {
        match member {
            "NewTitle" => &[Prop::Title],
            "NewIcon" => &[Prop::IconName, Prop::IconPixmap, Prop::IconThemePath],
            "NewAttentionIcon" => &[Prop::AttentionIconName, Prop::AttentionIconPixmap],
            "NewOverlayIcon" => &[Prop::OverlayIconName, Prop::OverlayIconPixmap],
            "NewToolTip" => &[Prop::ToolTip],
            "NewStatus" => &[Prop::Status],
            "NewMenu" => &[Prop::Menu],
            _ => &[],
        }
    }

    fn name(self) -> &'static str {
        match self {
            Prop::Title => "Title",
            Prop::IconName => "IconName",
            Prop::IconPixmap => "IconPixmap",
            Prop::IconThemePath => "IconThemePath",
            Prop::AttentionIconName => "AttentionIconName",
            Prop::AttentionIconPixmap => "AttentionIconPixmap",
            Prop::OverlayIconName => "OverlayIconName",
            Prop::OverlayIconPixmap => "OverlayIconPixmap",
            Prop::ToolTip => "ToolTip",
            Prop::Status => "Status",
            Prop::Menu => "Menu",
        }
    }
}

impl ItemProps {
    /// Put the answer to one `Get` into the record. `None` (an error reply) and a value that cannot be read leave the property
    /// absent, as a key missing from `GetAll` is.
    fn set(&mut self, prop: Prop, body: Option<&zbus::message::Body>) {
        let pixmaps = || body.and_then(|b| b.deserialize::<PixmapVariant>().ok()).map(|p| p.0).unwrap_or_default();
        match prop {
            Prop::IconPixmap => self.icon = pixmaps(),
            Prop::AttentionIconPixmap => self.attention = pixmaps(),
            Prop::OverlayIconPixmap => self.overlay = pixmaps(),
            Prop::ToolTip => self.tooltip = body.and_then(|b| b.deserialize::<TooltipVariant>().ok()).map(|t| t.0).unwrap_or_default(),
            Prop::Title | Prop::IconName | Prop::IconThemePath | Prop::AttentionIconName | Prop::OverlayIconName | Prop::Status | Prop::Menu => {
                match body.and_then(|b| b.deserialize::<OwnedValue>().ok()) {
                    Some(value) => self.values.insert(prop.name().to_string(), value),
                    None => self.values.remove(prop.name()),
                };
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// the worker
// ---------------------------------------------------------------------------------------------------------------

/// What a call in flight waits for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Pending {
    HasOwner,
    RegisterHost,
    Registered,
    Owner(String),
    /// `GetConnectionUnixProcessID` of the item's name
    Pid(String),
    /// the `GetAll` of a refresh
    Props(String),
    /// one `Get` of a refresh
    Prop { key: String, prop: Prop },
    /// the `GetAll` of [`Host::refresh_items`]: not a part of the worker's refresh
    Reread(String),
    /// `Activate(x, y)` of a click: an error reply is `activateResult(false)`. `click`: the number of that click, told with the failure
    Activate { key: String, x: i32, y: i32, click: u64 },
    /// `AboutToShow(parent)` of a menu fetch: any answer lets `GetLayout` follow
    AboutToShow { key: String, path: String, parent: i32, request: u64 },
    /// `GetLayout(parent, -1, [])`. `request`: the menu fetch it belongs to, `None` when an open menu is read again; `again`: the menu
    /// changed while the answer was on its way, it is asked for once more after it
    Layout { key: String, path: String, parent: i32, request: Option<u64>, again: bool },
}

impl Pending {
    /// The item a call belongs to (the rows of a gone item are dropped with it).
    fn key(&self) -> Option<&str> {
        match self {
            Pending::HasOwner | Pending::RegisterHost | Pending::Registered => None,
            Pending::Owner(k) | Pending::Pid(k) | Pending::Props(k) | Pending::Reread(k) => Some(k),
            Pending::Prop { key, .. } | Pending::Activate { key, .. } | Pending::AboutToShow { key, .. } | Pending::Layout { key, .. } => Some(key),
        }
    }

    /// Is an answer that comes after the deadline still an answer? What an item is and which items there are does not go out of date
    /// with the wait: a program that was busy for 40 s at the login is shown then. A menu or a click of long ago is over.
    fn may_be_late(&self) -> bool {
        match self {
            Pending::HasOwner | Pending::Registered | Pending::Owner(_) | Pending::Pid(_) | Pending::Props(_) | Pending::Prop { .. } | Pending::Reread(_) => true,
            Pending::RegisterHost | Pending::Activate { .. } | Pending::AboutToShow { .. } | Pending::Layout { .. } => false,
        }
    }

    /// Does the answer to this call leave nothing to learn from the answer to `earlier`, a call sent before it? Whoever answers may
    /// do it in any order, and what was read first must not be put over what was read last.
    fn outdates(&self, earlier: &Pending) -> bool {
        match (self, earlier) {
            (Pending::Registered, Pending::Registered) => true,
            (Pending::Prop { key, prop }, Pending::Prop { key: k, prop: p }) => key == k && prop == p,
            (Pending::Props(key) | Pending::Reread(key), Pending::Prop { key: k, .. })
            | (Pending::Props(key) | Pending::Reread(key) | Pending::Prop { key, .. }, Pending::Props(k) | Pending::Reread(k)) => key == k,
            _ => false,
        }
    }
}

/// One row of the table of calls in flight.
#[derive(Debug)]
struct InFlight {
    what: Pending,
    /// When the wait for the answer is over; `None`: it is over, and the answer is taken if it still comes ([`Pending::may_be_late`]).
    deadline: Option<Instant>,
}

/// What wakes the worker.
enum Event {
    Message(Message),
    /// A call was sent from another thread: the nearest deadline may be a new one.
    Sent,
    /// The message stream ended: the session is over.
    Closed,
}

/// Messages between the reader and the worker, as many as zbus queues for one stream: a program that talks faster than the worker
/// listens is held up by the bus, it does not fill the panel's memory.
const QUEUE: usize = 64;

#[derive(Debug, Default)]
struct Slot {
    service: String,
    path: String,
    /// the unique name that owns `service` (equal to it for a unique name); known after `GetNameOwner`
    owner: Option<String>,
    /// the object path of the item's dbusmenu (`Menu`), known after the first `GetAll`: a dbusmenu signal belongs to the item whose
    /// connection AND menu path it came from (`DBusMenuImporter` connects with service and path)
    menu: Option<String>,
    /// the process of the connection that owns `service`, as the bus reports it; 0 = unknown
    pid: u32,
    /// the item's properties as last read; `None` until a `GetAll` was answered
    record: Option<ItemProps>,
    /// the calls the refresh in flight still waits for (`StatusNotifierItemSource::m_refreshing`), by serial: empty = none is in flight
    awaited: BTreeSet<NonZeroU32>,
    /// properties announced and not asked for yet (`m_needsReRefreshing`): the next refresh asks for exactly these
    wanted: BTreeSet<Prop>,
}

/// What the worker and every sender share: the connection and the calls in flight.
struct Shared {
    /// the connection of the worker's current session; `None` before the first and between two
    conn: Mutex<Option<Connection>>,
    pending: Mutex<HashMap<NonZeroU32, InFlight>>,
    /// the worker's channel in the current session
    wake: Mutex<Option<SyncSender<Event>>>,
    /// how long an answer is waited for (the menu of a click: [`Shared::patience`])
    timeout: Duration,
    /// the number of the last menu fetch
    requests: AtomicU64,
    icon_theme: Mutex<String>,
}

impl Shared {
    fn conn(&self) -> std::sync::MutexGuard<'_, Option<Connection>> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, HashMap<NonZeroU32, InFlight>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self) -> std::sync::MutexGuard<'_, Option<SyncSender<Event>>> {
        self.wake.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Send one method call without waiting; its serial. `what` is registered BEFORE the send: the reply cannot overtake its row.
    fn send(&self, what: Option<Pending>, dest: &str, path: &str, iface: &str, member: &str, body: &(impl serde::Serialize + zbus::zvariant::DynamicType)) -> zbus::Result<NonZeroU32> {
        let conn = self.conn().clone().ok_or_else(|| zbus::Error::Failure("not connected".into()))?;
        let msg = Message::method_call(path, member)?.destination(BusName::try_from(dest)?)?.interface(iface)?.build(body)?;
        let serial = msg.primary_header().serial_num();
        if let Some(what) = what {
            let deadline = Some(Instant::now() + self.patience(&what));
            self.pending().insert(serial, InFlight { what, deadline });
        }
        let sent = conn.send(&msg);
        if sent.is_err() {
            self.pending().remove(&serial);
        }
        sent.map(|()| serial)
    }

    /// How long the answer to `what` is waited for.
    fn patience(&self, what: &Pending) -> Duration {
        match what {
            Pending::AboutToShow { .. } => self.timeout.min(ABOUT_TO_SHOW_TIMEOUT),
            Pending::Layout { request: Some(_), .. } => self.timeout.min(LAYOUT_TIMEOUT),
            _ => self.timeout,
        }
    }

    /// When the wait for the next answer is over.
    fn next_deadline(&self) -> Option<Instant> {
        self.pending().values().filter_map(|call| call.deadline).min()
    }

    /// The calls whose wait is over at `now`, in the order they were sent. A row whose answer is still taken later stays in the
    /// table without a deadline, one for each question, the latest: an item that never answers does not make the table grow.
    fn take_overdue(&self, now: Instant) -> Vec<(NonZeroU32, Pending)> {
        let mut table = self.pending();
        let mut overdue: Vec<(NonZeroU32, Pending)> = table.iter().filter(|(_, call)| call.deadline.is_some_and(|at| at <= now)).map(|(serial, call)| (*serial, call.what.clone())).collect();
        overdue.sort_unstable_by_key(|(serial, _)| *serial);
        for (serial, what) in &overdue {
            if what.may_be_late() {
                table.retain(|s, call| call.deadline.is_some() || s >= serial || call.what != *what);
                if let Some(call) = table.get_mut(serial) {
                    call.deadline = None;
                }
            } else {
                table.remove(serial);
            }
        }
        overdue
    }
}

/// The handle the loop keeps: it sends the click calls. The connection is the worker's (set once the worker is connected).
#[derive(Clone)]
pub struct Host {
    shared: Arc<Shared>,
    emit: Emit,
    name: String,
}

/// Start the host on the session bus. The thread lives as long as the process.
pub fn spawn(emit: Emit, icon_theme: String) -> std::io::Result<Host> {
    spawn_with(crate::dbus::connect_session, emit, format!("org.kde.StatusNotifierHost-{}", std::process::id()), icon_theme)
}

/// Start the host on the connection `connect` makes (inside the thread: connecting waits for the bus), owning `host_name`.
/// One rule for the worker's life: [`crate::dbus::listen`]. A session that ends takes its items with it (`run` reports each one gone
/// and the watcher absent), the next one registers with the watcher and lists the items from the start.
pub fn spawn_with(connect: impl Fn() -> zbus::Result<Connection> + Send + 'static, emit: Emit, host_name: String, icon_theme: String) -> std::io::Result<Host> {
    spawn_with_timeout(connect, emit, host_name, icon_theme, REPLY_TIMEOUT)
}

/// [`spawn_with`] with another reply timeout (tests).
pub fn spawn_with_timeout(connect: impl Fn() -> zbus::Result<Connection> + Send + 'static, emit: Emit, host_name: String, icon_theme: String, timeout: Duration) -> std::io::Result<Host> {
    let shared = Arc::new(Shared {
        conn: Mutex::new(None),
        pending: Mutex::new(HashMap::new()),
        wake: Mutex::new(None),
        timeout,
        requests: AtomicU64::new(0),
        icon_theme: Mutex::new(icon_theme),
    });
    let host = Host { shared: Arc::clone(&shared), emit: Arc::clone(&emit), name: host_name.clone() };
    thread::Builder::new().name("sni-host".into()).spawn(move || {
        crate::dbus::listen(
            "sni-host",
            connect,
            |conn, live| {
                *shared.conn() = Some(conn.clone());
                let ended = run(conn, live, &shared, &*emit, &host_name);
                *shared.conn() = None;
                ended
            },
            // nothing more to tell: the session that ended has reported its own items gone (it owns the list)
            |_| {},
        );
    })?;
    Ok(host)
}

fn rule(builder: zbus::match_rule::Builder<'_>) -> MatchRule<'static> {
    builder.build().to_owned()
}

struct Worker<'a> {
    shared: &'a Shared,
    host_name: &'a str,
    items: HashMap<String, Slot>,
    watcher_present: bool,
    emit: &'a (dyn Fn(HostEvent) + Send + Sync),
}

impl Worker<'_> {
    /// Ask and leave the answer to [`Worker::reply`]; the call's serial. The worker needs no waking for its own calls: it looks for the
    /// nearest deadline before every sleep.
    fn ask<B: serde::Serialize + zbus::zvariant::DynamicType>(&mut self, what: Pending, dest: &str, path: &str, iface: &str, member: &str, body: &B) -> zbus::Result<NonZeroU32> {
        self.shared.send(Some(what), dest, path, iface, member, body)
    }

    /// The worker's life: one message after another until the stream ends, and in between the calls nobody answered in time. An answer
    /// that waits in the queue has come in time though the worker is behind, so what was queued goes before the deadline; not more
    /// than that, or a program that never stops talking would hold up the end of everybody's calls.
    fn work(&mut self, conn: &Connection, events: &Receiver<Event>) {
        let mut overdue = 0;
        loop {
            let left = self.shared.next_deadline().map(|at| at.saturating_duration_since(Instant::now()));
            overdue = if left == Some(Duration::ZERO) { overdue + 1 } else { 0 };
            let event = match left {
                None => events.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(_) if overdue > QUEUE => Err(RecvTimeoutError::Timeout),
                Some(left) => events.recv_timeout(left),
            };
            match event {
                Ok(Event::Message(msg)) => self.message(conn, &msg),
                Ok(Event::Sent) => {}
                Err(RecvTimeoutError::Timeout) => self.expire(Instant::now()),
                Ok(Event::Closed) | Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// R-21: one message that cannot be handled is that message's failure, never the end of the host for the session. Only a dead
    /// connection ends the session (`Live::messages`).
    fn message(&mut self, conn: &Connection, msg: &Message) {
        let handled = match msg.header().message_type() {
            Type::MethodReturn | Type::Error => self.reply(msg),
            Type::Signal => self.signal(msg),
            Type::MethodCall => {
                let header = msg.header();
                if !expects_method_reply(&header) {
                    Ok(())
                } else {
                    conn.reply_dbus_error(&header, zbus::fdo::Error::UnknownMethod("Unknown method".into()))
                }
            }
        };
        if let Err(e) = handled {
            log::warn("sni-message-failed", &[("error", &e.to_string())]);
        }
    }

    /// The calls that were not answered in time end here, as Qt ends an `asyncCall`. Silence says less than an error does: the item
    /// is there (its owner is on the bus), so it keeps what is known of it and is not removed.
    fn expire(&mut self, now: Instant) {
        for (serial, what) in self.shared.take_overdue(now) {
            log::warn("dbus-call-failed", &[("what", &format!("{what:?}")), ("error", &format!("no reply within {} ms", self.shared.patience(&what).as_millis()))]);
            match what {
                Pending::Props(key) | Pending::Prop { key, .. } => {
                    if let Some(slot) = self.items.get_mut(&key) {
                        slot.awaited.remove(&serial);
                    }
                    self.answered(&key);
                }
                Pending::AboutToShow { key, path, parent, request } => self.ask_layout(key, path, parent, Some(request)),
                Pending::Layout { key, path, parent, request, again } => {
                    // the click that waited for this is over, whatever comes later
                    (self.emit)(HostEvent::Menu { key: key.clone(), event: menu::MenuEvent::Failed { parent, request, error: "GetLayout: no reply".into() } });
                    // the item said meanwhile that the menu changed: an open one is read again, as after an answer
                    if again { self.ask_layout(key, path, parent, None); }
                }
                Pending::HasOwner | Pending::RegisterHost | Pending::Registered | Pending::Owner(_) | Pending::Pid(_) | Pending::Reread(_) | Pending::Activate { .. } => {}
            }
        }
    }

    /// The second step of a menu fetch: `GetLayout`, whatever `AboutToShow` came to.
    fn ask_layout(&mut self, key: String, path: String, parent: i32, request: Option<u64>) {
        let Some((service, _)) = split_key(&key) else { return };
        let names: Vec<&str> = Vec::new();
        if let Err(e) = self.ask(Pending::Layout { key: key.clone(), path: path.clone(), parent, request, again: false }, service, &path, MENU_IFACE, "GetLayout", &(parent, -1i32, names)) {
            (self.emit)(HostEvent::Menu { key, event: menu::MenuEvent::Failed { parent, request, error: e.to_string() } });
        }
    }

    /// `registerWatcher`: tell the watcher this host exists and ask for the items it has.
    fn register_watcher(&mut self) -> zbus::Result<()> {
        self.watcher_present = true;
        (self.emit)(HostEvent::Watcher { present: true });
        let name = self.host_name.to_string();
        self.ask(Pending::RegisterHost, WATCHER, WATCHER_PATH, WATCHER, "RegisterStatusNotifierHost", &(name,))?;
        self.ask(Pending::Registered, WATCHER, WATCHER_PATH, PROPS, "Get", &(WATCHER, "RegisteredStatusNotifierItems")).map(|_| ())
    }

    /// `unregisterWatcher`: `removeAllSNIServices`.
    fn lose_watcher(&mut self) {
        if !self.watcher_present {
            return;
        }
        self.watcher_present = false;
        let keys: Vec<String> = self.items.keys().cloned().collect();
        self.items.clear();
        self.shared.pending().retain(|_, call| call.what.key().is_none());
        for key in keys {
            (self.emit)(HostEvent::Gone(key));
        }
        (self.emit)(HostEvent::Watcher { present: false });
    }

    /// `addSNIService`: a known key is not added twice (the initial list can race the signal). A string the bus refuses (no valid
    /// name or path) is ONE bad item, as `StatusNotifierItemSource` marks one source `m_valid = false`: it is logged and dropped, the
    /// worker goes on with the next (R-21).
    fn add_item(&mut self, key: &str) {
        if self.items.contains_key(key) {
            return;
        }
        let Some((service, path)) = split_key(key) else {
            log::warn("sni-invalid-id", &[("item", key)]);
            return;
        };
        let unique = service.starts_with(':');
        self.items.insert(key.to_string(), Slot { service: service.to_string(), path: path.to_string(), owner: unique.then(|| service.to_string()), menu: None, pid: 0, record: None, awaited: BTreeSet::new(), wanted: BTreeSet::new() });
        let started = if unique { self.refresh(key) } else { self.ask(Pending::Owner(key.to_string()), DBUS_NAME, DBUS_PATH, DBUS_NAME, "GetNameOwner", &(service,)).map(|_| ()) };
        if let Err(e) = started {
            self.drop_bad(key, &e);
        }
    }

    /// One item whose calls cannot even be made: it never enters, the others are untouched.
    fn drop_bad(&mut self, key: &str, e: &zbus::Error) {
        log::warn("sni-item-failed", &[("item", key), ("error", &e.to_string())]);
        self.remove_item(key);
    }

    /// `StatusNotifierItemSource::refresh` + `performRefresh`: one refresh in flight per item. Until the item has a record that is
    /// one `GetAll`, afterwards one `Get` per wanted property. A burst of signals (an item that emits `NewIcon`,
    /// `NewAttentionIcon` and `NewToolTip` together) costs one refresh now and one after its replies, never one per signal; the
    /// original's 10 ms single-shot timer in front of it is not translated (events, no timers): the in-flight guard alone
    /// collapses the burst to two. A refresh ends when each of its calls has: by its answer, by its deadline or by the answer to a
    /// later call.
    fn refresh(&mut self, key: &str) -> zbus::Result<()> {
        let Some(slot) = self.items.get_mut(key) else { return Ok(()) };
        if !slot.awaited.is_empty() || (slot.record.is_some() && slot.wanted.is_empty()) {
            return Ok(());
        }
        let wanted = std::mem::take(&mut slot.wanted);
        let whole = slot.record.is_none();
        let (service, path) = (slot.service.clone(), slot.path.clone());
        let mut awaited = BTreeSet::new();
        if whole {
            // The order matters: the bus answers this call itself before it passes the `GetAll` on to the item, so the process is
            // known when the item is first told, and it does not have to be told a second time.
            self.ask(Pending::Pid(key.to_string()), DBUS_NAME, DBUS_PATH, DBUS_NAME, "GetConnectionUnixProcessID", &(service.as_str(),))?;
            awaited.insert(self.ask(Pending::Props(key.to_string()), &service, &path, PROPS, "GetAll", &(ITEM_IFACE,))?);
        } else {
            for prop in wanted {
                awaited.insert(self.ask(Pending::Prop { key: key.to_string(), prop }, &service, &path, PROPS, "Get", &(ITEM_IFACE, prop.name()))?);
            }
        }
        if let Some(slot) = self.items.get_mut(key) {
            slot.awaited = awaited;
        }
        Ok(())
    }

    /// The answer to `what` is in: the calls sent before it that ask what it has answered are over, their answers would be older.
    fn outdate(&mut self, serial: NonZeroU32, what: &Pending) {
        let mut over: Vec<(NonZeroU32, Pending)> = Vec::new();
        self.shared.pending().retain(|s, call| {
            let keep = *s > serial || !what.outdates(&call.what);
            if !keep {
                over.push((*s, call.what.clone()));
            }
            keep
        });
        for (serial, what) in over {
            if let Some(slot) = what.key().and_then(|key| self.items.get_mut(key)) {
                slot.awaited.remove(&serial);
            }
        }
    }

    /// A call that reads the item has ended. When the refresh waits for no other the record is told and what was announced meanwhile is
    /// asked.
    fn answered(&mut self, key: &str) {
        let Some(slot) = self.items.get_mut(key) else { return };
        if !slot.awaited.is_empty() {
            return;
        }
        // a `GetAll` that could not be read leaves no record: the next signal asks for everything again
        let told = slot.record.is_some();
        if !slot.wanted.is_empty()
            && let Err(e) = self.refresh(key)
        {
            self.drop_bad(key, &e);
            return;
        }
        if told {
            self.tell(key);
        }
    }

    /// Hand the loop the item's whole record.
    fn tell(&mut self, key: &str) {
        let Some(slot) = self.items.get_mut(key) else { return };
        let Some(record) = slot.record.clone() else { return };
        let mut data = parse_props(key, record);
        data.pid = slot.pid;
        slot.menu = data.menu.clone();
        let theme = self.shared.icon_theme.lock().unwrap_or_else(PoisonError::into_inner).clone();
        icon::resolve(&mut data, &theme);
        (self.emit)(HostEvent::Item(Box::new(data)));
    }

    /// Another connection took the item's well-known name: nothing read from the old one stands.
    fn replace_owner(&mut self, key: &str, owner: &str) {
        let Some(slot) = self.items.get_mut(key) else { return };
        slot.owner = Some(owner.to_string());
        slot.pid = 0;
        slot.record = None;
        slot.awaited.clear();
        slot.wanted.clear();
        self.shared.pending().retain(|_, call| !matches!(&call.what, Pending::Pid(k) | Pending::Props(k) | Pending::Reread(k) | Pending::Prop { key: k, .. } if k == key));
        if let Err(e) = self.refresh(key) {
            self.drop_bad(key, &e);
        }
    }

    fn remove_item(&mut self, key: &str) {
        if self.items.remove(key).is_some() {
            self.shared.pending().retain(|_, call| call.what.key() != Some(key));
            (self.emit)(HostEvent::Gone(key.to_string()));
        }
    }

    fn reply(&mut self, msg: &Message) -> zbus::Result<()> {
        let header = msg.header();
        let Some(serial) = header.reply_serial() else { return Ok(()) };
        let Some(InFlight { what, .. }) = self.shared.pending().remove(&serial) else { return Ok(()) };
        self.outdate(serial, &what);
        if let Some(slot) = what.key().and_then(|key| self.items.get_mut(key)) {
            slot.awaited.remove(&serial);
        }
        let failed = header.message_type() == Type::Error;
        let error = header.error_name().map_or("?".to_string(), |e| e.as_str().to_string());
        // a `Get` of a property the item does not have is an answer, not a fault
        if failed && !matches!(what, Pending::Prop { .. }) {
            log::warn("dbus-call-failed", &[("what", &format!("{what:?}")), ("error", &error)]);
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
                    self.add_item(&key);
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
                    if let Err(e) = self.refresh(&key) {
                        self.drop_bad(&key, &e);
                    }
                }
            }
            Pending::Pid(key) => {
                // an unknown process leaves the item as it is: it is then found by its `Id` alone
                if let Some(slot) = self.items.get_mut(&key) {
                    slot.pid = if failed { 0 } else { msg.body().deserialize::<u32>().unwrap_or(0) };
                }
            }
            Pending::Props(key) => {
                if failed {
                    self.remove_item(&key);
                    return Ok(());
                }
                if let Some(slot) = self.items.get_mut(&key) {
                    slot.record = msg.body().deserialize::<ItemProps>().ok();
                }
                self.answered(&key);
            }
            Pending::Prop { key, prop } => {
                if let Some(record) = self.items.get_mut(&key).and_then(|s| s.record.as_mut()) {
                    record.set(prop, (!failed).then(|| msg.body()).as_ref());
                }
                self.answered(&key);
            }
            Pending::Reread(key) => {
                if failed {
                    self.remove_item(&key);
                    return Ok(());
                }
                let Some(slot) = self.items.get_mut(&key) else { return Ok(()) };
                if let Ok(props) = msg.body().deserialize::<ItemProps>() {
                    slot.record = Some(props);
                }
                // not a part of a refresh, but it may have ended one ([`Worker::outdate`])
                if slot.awaited.is_empty() { self.answered(&key) } else { self.tell(&key) }
            }
            Pending::Activate { key, x, y, click } => {
                // `activateResult(!reply.isError())`: any error reply is a failed activation
                if failed {
                    (self.emit)(HostEvent::ActivateFailed { key, x, y, click });
                }
            }
            Pending::AboutToShow { key, path, parent, request } => {
                // the answer (whether the menu changed, or an error: the item may not implement it) does not matter, the layout is asked for in
                // any case (`DBusMenuImporter::updateMenu` -> `slotAboutToShowDBusCallFinished` -> `sendGetLayoutDBusCall`)
                self.ask_layout(key, path, parent, Some(request));
            }
            Pending::Layout { key, path, parent, request, again } => {
                let event = if failed {
                    menu::MenuEvent::Failed { parent, request, error }
                } else {
                    match menu::layout_from_body(&msg.body()) {
                        Some(layout) => menu::MenuEvent::Layout { parent, layout },
                        None => menu::MenuEvent::Failed { parent, request, error: "GetLayout: a reply this host does not understand".into() },
                    }
                };
                if again && !failed
                    && let Some((service, _)) = split_key(&key)
                {
                    // the click still waits only for a menu that came with nothing in it; one that opens now is read again as any open menu is
                    let request = request.filter(|_| matches!(&event, menu::MenuEvent::Layout { layout, .. } if !layout.has_rows()));
                    let names: Vec<&str> = Vec::new();
                    self.ask(Pending::Layout { key: key.clone(), path: path.clone(), parent, request, again: false }, service, &path, MENU_IFACE, "GetLayout", &(parent, -1i32, names))?;
                }
                (self.emit)(HostEvent::Menu { key, event });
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
                    // a watcher that took the name from another one knows neither this host nor its items: both steps
                    if !old.is_empty() {
                        self.lose_watcher();
                    }
                    if !new.is_empty() {
                        self.register_watcher()?;
                    }
                } else if !old.is_empty() && !new.is_empty() {
                    let taken: Vec<String> = self.items.iter().filter(|(_, s)| s.service == name && s.owner.as_deref() == Some(old.as_str())).map(|(k, _)| k.clone()).collect();
                    for key in taken {
                        self.replace_owner(&key, &new);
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
                    self.add_item(&key);
                }
            }
            (WATCHER, "StatusNotifierItemUnregistered") => {
                if let Ok(key) = msg.body().deserialize::<String>() {
                    self.remove_item(&key);
                }
            }
            (ITEM_IFACE, "NewTitle" | "NewIcon" | "NewAttentionIcon" | "NewOverlayIcon" | "NewToolTip" | "NewStatus" | "NewMenu") => {
                if let Some(key) = self.item_of_signal(&header) {
                    if let Some(slot) = self.items.get_mut(&key) {
                        slot.wanted.extend(Prop::announced_by(member.as_str()));
                    }
                    if let Err(e) = self.refresh(&key) {
                        self.drop_bad(&key, &e);
                    }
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

    /// The dbusmenu lives at the item's `Menu` path, not at the item's path: its signals belong to the item whose CONNECTION and MENU
    /// PATH they came from. KStatusNotifierItem puts several items of one process on one connection (`DBusMenuImporter` is made with a
    /// service and a path and connects its signals to that pair).
    fn item_of_signal_menu(&self, header: &zbus::message::Header<'_>) -> Option<String> {
        let sender = header.sender()?.as_str();
        let path = header.path()?.as_str();
        self.items.iter().find(|(_, s)| s.owner.as_deref() == Some(sender) && s.menu.as_deref() == Some(path)).map(|(k, _)| k.clone())
    }
}

fn run(conn: Connection, live: &crate::dbus::Live, shared: &Shared, emit: &(dyn Fn(HostEvent) + Send + Sync), host_name: &str) -> zbus::Result<()> {
    let dbus = DBusProxy::new(&conn)?;
    // subscribe first, ask second: nothing that happens between the two is lost
    dbus.add_match_rule(rule(MatchRule::builder().msg_type(Type::Signal).sender(DBUS_NAME)?.interface(DBUS_NAME)?.member("NameOwnerChanged")?.path(DBUS_PATH)?))?;
    dbus.add_match_rule(rule(MatchRule::builder().msg_type(Type::Signal).sender(WATCHER)?.interface(WATCHER)?))?;
    dbus.add_match_rule(rule(MatchRule::builder().msg_type(Type::Signal).interface(ITEM_IFACE)?))?;
    dbus.add_match_rule(rule(MatchRule::builder().msg_type(Type::Signal).interface(MENU_IFACE)?))?;
    // `registerService(m_serviceName)`: the name stays owned for the life of the connection. This call waits for its answer, so it is
    // made before the message stream is opened: a stream nobody reads yet holds 64 messages, and with it full zbus stops reading the
    // socket, the answer included. No signal is lost by it: the items are asked for after the stream is open.
    if let Err(e) = conn.request_name(host_name) {
        log::warn("sni-host-name", &[("name", host_name), ("error", &e.to_string())]);
    }
    let messages = live.messages(&conn);
    let mut w = Worker { shared, host_name, items: HashMap::new(), watcher_present: false, emit };
    let asked = w.ask(Pending::HasOwner, DBUS_NAME, DBUS_PATH, DBUS_NAME, "NameHasOwner", &(WATCHER,)).map(|_| ());
    let ended = asked.and_then(|()| {
        let (tx, events) = mpsc::sync_channel(QUEUE);
        *shared.wake() = Some(tx.clone());
        let (worker, bus) = (&mut w, &conn);
        let worked = thread::scope(|scope| {
            thread::Builder::new().name("tray-items".into()).spawn_scoped(scope, move || worker.work(bus, &events)).map_err(|e| zbus::Error::InputOutput(Arc::new(e)))?;
            for msg in messages {
                if tx.send(Event::Message(msg)).is_err() {
                    break;
                }
            }
            let _ = tx.send(Event::Closed);
            Ok(())
        });
        *shared.wake() = None;
        worked
    });
    // The session is over: its items went with the connection, and so did every question in flight. The worker owns the list, so
    // it is the one to say so; the next session starts from an empty list.
    w.lose_watcher();
    shared.pending().clear();
    ended
}

fn expects_method_reply(header: &zbus::message::Header<'_>) -> bool {
    !header.primary().flags().contains(Flags::NoReplyExpected)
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

impl Host {
    /// The host name the watcher was told.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Send one call; the worker is told of a deadline it may not know. A full channel needs no word more: the worker is awake then and
    /// looks for the nearest deadline before it sleeps again.
    fn send(&self, tracked: Option<Pending>, service: &str, path: &str, iface: &str, member: &str, body: &(impl serde::Serialize + zbus::zvariant::DynamicType)) -> zbus::Result<()> {
        let waited_for = tracked.is_some();
        self.shared.send(tracked, service, path, iface, member, body)?;
        if waited_for && let Some(worker) = &*self.shared.wake() {
            let _ = worker.try_send(Event::Sent);
        }
        Ok(())
    }

    /// One call, sent and not waited for; a failure to SEND is logged and is all that can fail here.
    fn fire(&self, what: &str, tracked: Option<Pending>, service: &str, path: &str, iface: &str, member: &str, body: &(impl serde::Serialize + zbus::zvariant::DynamicType)) {
        if let Err(e) = self.send(tracked, service, path, iface, member, body) {
            log::warn("sni-call-failed", &[("call", what), ("error", &e.to_string())]);
        }
    }

    /// `ProvideXdgActivationToken(token)` and THEN the action, always both: the token call is fire-and-forget, its answer (an item
    /// without that Plasma extension answers `UnknownMethod`) changes nothing (`SystemTray::activate` runs `source->provideXdgActivationToken(token);
    /// source->activate(x, y)` from the token future, `statusnotifieritemsource.cpp:615-620`). Only `Activate` has its reply watched
    /// (`activateResult`); `SecondaryActivate`, `ContextMenu` and `Scroll` are `QDBus::NoBlock` calls. `click` is the number of the click
    /// that asked to activate, `None` for another action: the failure of this call bears it ([`HostEvent::ActivateFailed`]).
    pub fn act(&self, key: &str, action: Action, x: i32, y: i32, click: Option<u64>, token: Option<String>) {
        let Some((service, path)) = split_key(key) else { return };
        if let Some(token) = token.filter(|t| !t.is_empty()) {
            self.fire("ProvideXdgActivationToken", None, service, path, ITEM_IFACE, "ProvideXdgActivationToken", &(token,));
        }
        let tracked = match (action, click) {
            (Action::Activate, Some(click)) => Some(Pending::Activate { key: key.to_string(), x, y, click }),
            _ => None,
        };
        self.fire(action.method(), tracked, service, path, ITEM_IFACE, action.method(), &(x, y));
    }

    /// `Scroll(delta, orientation)`, no token (`SystemTray::scroll`). A delta of 0 is never sent: "some clients seem to break (kmix)"
    /// (`StatusNotifierItem.qml:77-80`).
    pub fn scroll(&self, key: &str, delta: i32, orientation: &str) {
        if delta == 0 {
            return;
        }
        let Some((service, path)) = split_key(key) else { return };
        self.fire("Scroll", None, service, path, ITEM_IFACE, "Scroll", &(delta, orientation));
    }

    /// `AboutToShow(parent)` then `GetLayout(parent, -1)` of the item's menu; the layout comes back as a [`HostEvent::Menu`]. The
    /// second call is sent by the worker when the first is answered: nobody waits. What was still asked for an earlier opening is over:
    /// with the root (0) the whole menu is new; of the submenus one is looked at, the one entered last. The number returned is this
    /// fetch's own: a failure that bears it is the failure of this one ([`menu::MenuEvent::Failed`]), and not of an earlier fetch whose
    /// deadline came at the same moment.
    #[must_use = "without the number a failure is nobody's"]
    pub fn fetch_menu(&self, key: &str, menu_path: &str, parent: i32) -> u64 {
        let request = self.shared.requests.fetch_add(1, Ordering::Relaxed) + 1;
        let Some((service, _)) = split_key(key) else { return request };
        self.shared.pending().retain(|_, call| match &call.what {
            Pending::AboutToShow { key: k, parent: p, .. } | Pending::Layout { key: k, parent: p, .. } => k != key || (parent != 0 && *p == 0),
            _ => true,
        });
        let tracked = Pending::AboutToShow { key: key.to_string(), path: menu_path.to_string(), parent, request };
        if let Err(e) = self.send(Some(tracked), service, menu_path, MENU_IFACE, "AboutToShow", &(parent,)) {
            (self.emit)(HostEvent::Menu { key: key.to_string(), event: menu::MenuEvent::Failed { parent, request: Some(request), error: e.to_string() } });
        }
        request
    }

    /// The item said its open menu changed: the layout is read again, without `AboutToShow` (`DBusMenuImporter::slotLayoutUpdated` ->
    /// `sendGetLayoutDBusCall`; an application that changes its menu on `AboutToShow` would answer each reading with the next
    /// change). One reading at a time: any number of changes during it is one more after it.
    pub fn refresh_menu(&self, key: &str, menu_path: &str) {
        self.read_again(key, menu_path, None);
    }

    /// The same for a menu that a click still waits for: it came empty, and the item says it has filled it. It is a part of the fetch
    /// `request` and has the deadline of one.
    pub fn refresh_awaited_menu(&self, key: &str, menu_path: &str, request: u64) {
        self.read_again(key, menu_path, Some(request));
    }

    fn read_again(&self, key: &str, menu_path: &str, request: Option<u64>) {
        let Some((service, _)) = split_key(key) else { return };
        for call in self.shared.pending().values_mut() {
            match &mut call.what {
                Pending::AboutToShow { key: k, parent: 0, .. } if k == key => return,
                Pending::Layout { key: k, parent: 0, again, .. } if k == key => {
                    *again = true;
                    return;
                }
                _ => {}
            }
        }
        let tracked = Pending::Layout { key: key.to_string(), path: menu_path.to_string(), parent: 0, request, again: false };
        let names: Vec<&str> = Vec::new();
        if let Err(e) = self.send(Some(tracked), service, menu_path, MENU_IFACE, "GetLayout", &(0i32, -1i32, names)) {
            (self.emit)(HostEvent::Menu { key: key.to_string(), event: menu::MenuEvent::Failed { parent: 0, request, error: e.to_string() } });
        }
    }

    /// A click on a menu row: `ProvideXdgActivationToken` then `Event(id, "clicked", 0, timestamp)` (`actionActivated`, `sendClickedEvent`).
    pub fn click_menu(&self, key: &str, menu_path: &str, id: i32, token: Option<String>) {
        let Some((service, path)) = split_key(key) else { return };
        if let Some(token) = token.filter(|t| !t.is_empty()) {
            self.fire("ProvideXdgActivationToken", None, service, path, ITEM_IFACE, "ProvideXdgActivationToken", &(token,));
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as u32);
        self.fire("Event", None, service, menu_path, MENU_IFACE, "Event", &(id, "clicked", Value::from(0i32), now));
    }

    /// Update the icon theme used to resolve icons.
    pub fn set_icon_theme(&self, theme: &str) {
        *self.shared.icon_theme.lock().unwrap_or_else(PoisonError::into_inner) = theme.to_string();
    }

    /// Re-query all properties of the given items so their icons are re-resolved with the active icon theme.
    pub fn refresh_items(&self, keys: &[String]) {
        for key in keys {
            let Some((service, path)) = split_key(key) else { continue };
            self.fire("GetAll", Some(Pending::Reread(key.clone())), service, path, "org.freedesktop.DBus.Properties", "GetAll", &(ITEM_IFACE,));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::{ObjectPath, Structure};

    #[test]
    fn method_calls_expect_replies_unless_flagged() {
        let call = Message::method_call("/Host", "Unknown").unwrap().build(&()).unwrap();
        assert!(expects_method_reply(&call.header()));
        let no_reply = Message::method_call("/Host", "Unknown").unwrap().with_flags(Flags::NoReplyExpected).unwrap().build(&()).unwrap();
        assert!(!expects_method_reply(&no_reply.header()));
    }

    fn ov<'a, T: Into<Value<'a>>>(v: T) -> OwnedValue {
        OwnedValue::try_from(v.into()).expect("owned")
    }

    /// A property map as an item sends it, decoded the way the worker decodes a reply.
    fn decode(p: &HashMap<String, OwnedValue>) -> ItemProps {
        let ctxt = zbus::zvariant::serialized::Context::new_dbus(zbus::zvariant::LE, 0);
        zbus::zvariant::to_bytes(ctxt, p).expect("a{sv}").deserialize::<ItemProps>().expect("decoded").0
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
    fn oversized_and_endless_icon_pixmaps_are_not_kept() {
        // P4-2: another program decides what `IconPixmap` holds; only the byte count was checked
        // value by value (an `av` array)
        let big = Value::Array(vec![pixmap(PIXMAP_MAX_SIDE + 1, 1, 0xff), pixmap(1, PIXMAP_MAX_SIDE + 1, 0xff), pixmap(2, 2, 0x10)].into());
        assert_eq!(pixmaps_of(&big), vec![Argb { w: 2, h: 2, data: vec![0x10; 16] }]);
        let many = Value::Array((0..PIXMAP_MAX_COUNT + 8).map(|_| pixmap(1, 1, 0x20)).collect::<Vec<_>>().into());
        assert_eq!(pixmaps_of(&many).len(), PIXMAP_MAX_COUNT);
        // typed (`a(iiay)`, what items send), through the reply decode
        let raw = |w: i32, h: i32, fill: u8| (w, h, vec![fill; (w.max(0) * h.max(0) * 4) as usize]);
        let mut p: HashMap<String, OwnedValue> = HashMap::new();
        p.insert("IconPixmap".into(), ov(vec![raw(PIXMAP_MAX_SIDE + 1, 1, 0xff), raw(1, PIXMAP_MAX_SIDE + 1, 0xff), (3, 3, vec![0; 5]), raw(2, 2, 0x10)]));
        p.insert("OverlayIconPixmap".into(), ov((0..PIXMAP_MAX_COUNT + 8).map(|_| raw(1, 1, 0x20)).collect::<Vec<_>>()));
        let d = decode(&p);
        assert_eq!(d.icon, vec![Argb { w: 2, h: 2, data: vec![0x10; 16] }]);
        assert_eq!(d.overlay.len(), PIXMAP_MAX_COUNT);
        assert!(d.values.is_empty(), "pixmap properties are not kept as values");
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
        p.insert("OverlayIconName".into(), ov("steam_overlay"));
        p.insert("ItemIsMenu".into(), ov(true));
        p.insert("Menu".into(), ov(ObjectPath::try_from("/MenuBar").expect("path")));
        p.insert("IconPixmap".into(), ov(Value::Array(vec![pixmap(2, 2, 0xff), pixmap(1, 1, 0x10)].into())));
        p.insert("ToolTip".into(), ov(Value::Structure(Structure::from(("steam", Vec::<(i32, i32, Vec<u8>)>::new(), "Steam", "3 friends online")))));
        let d = parse_props(":1.9/StatusNotifierItem", decode(&p));
        assert_eq!((d.id.as_str(), d.category.as_str(), d.status), ("Steam", "ApplicationStatus", Status::NeedsAttention));
        assert_eq!(d.title, "Steam", "an empty Title takes the tooltip title");
        assert_eq!((d.tooltip_title.as_str(), d.tooltip_text.as_str()), ("Steam", "3 friends online"));
        assert_eq!(d.icon.name, "steam_tray");
        assert_eq!(d.overlay.name, "steam_overlay");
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
        let d = parse_props(":1.1/x", decode(&p));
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

    /// A `GetAll("org.kde.StatusNotifierItem")` reply of rustam's tray item as it came over the bus (26.11, `dbus-monitor --binary`):
    /// the whole message, 19101 bytes, two 48x48 ARGB pixmaps (`IconPixmap`, `AttentionIconPixmap`).
    const RUSTAM_REPLY: &[u8] = include_bytes!("testdata/rustam-getall-reply.bin");

    /// The body of a raw little-endian message: after the 16-byte fixed header and the header fields, padded to 8.
    fn body_of(msg: &[u8]) -> zbus::zvariant::serialized::Data<'static, 'static> {
        assert_eq!(msg[0], b'l');
        let u32_at = |i: usize| u32::from_le_bytes([msg[i], msg[i + 1], msg[i + 2], msg[i + 3]]) as usize;
        let start = (16 + u32_at(12)).div_ceil(8) * 8;
        let body = msg[start..start + u32_at(4)].to_vec();
        zbus::zvariant::serialized::Data::new(body, zbus::zvariant::serialized::Context::new_dbus(zbus::zvariant::LE, 0))
    }

    /// The decode before 26.11: the whole reply as generic values, the pixmaps read value by value.
    fn decode_by_values(data: &zbus::zvariant::serialized::Data<'static, 'static>) -> ItemProps {
        let mut values: HashMap<String, OwnedValue> = data.deserialize().expect("a{sv}").0;
        let mut take = |k: &str| values.remove(k).map(|v| pixmaps_of(&v)).unwrap_or_default();
        let (icon, attention, overlay) = (take("IconPixmap"), take("AttentionIconPixmap"), take("OverlayIconPixmap"));
        let tooltip = match values.remove("ToolTip").as_deref().map(menu::unwrap_variant) {
            Some(Value::Structure(s)) => tooltip_fields(s),
            _ => (String::new(), String::new()),
        };
        ItemProps { values, icon, attention, overlay, tooltip }
    }

    #[test]
    fn a_real_reply_decodes_to_the_same_record_as_by_values() {
        let data = body_of(RUSTAM_REPLY);
        let typed: ItemProps = data.deserialize().expect("decoded").0;
        let by_values = decode_by_values(&data);
        assert_eq!(typed.icon.len(), 1);
        assert_eq!((typed.icon[0].w, typed.icon[0].h, typed.icon[0].data.len()), (48, 48, 9216));
        assert_eq!(typed.attention.len(), 1);
        assert!(typed.overlay.is_empty());
        assert_eq!((&typed.icon, &typed.attention, &typed.overlay), (&by_values.icon, &by_values.attention, &by_values.overlay));
        assert_eq!(typed.values, by_values.values);
        let (a, b) = (parse_props(":1.1792/StatusNotifierItem", typed), parse_props(":1.1792/StatusNotifierItem", by_values));
        assert_eq!(a, b);
        assert_eq!((a.title.as_str(), a.status), ("rustam", Status::Active));
    }

    #[test]
    fn pixmaps_of_another_signature_are_read_by_value_and_a_non_array_is_none() {
        let mut p: HashMap<String, OwnedValue> = HashMap::new();
        // `av` of `(iiay)`: entries wrapped in variants
        p.insert("IconPixmap".into(), ov(Value::Array(vec![Value::Value(Box::new(pixmap(1, 1, 0x30)))].into())));
        p.insert("AttentionIconPixmap".into(), ov("not a pixmap"));
        p.insert("Id".into(), ov("x"));
        let d = decode(&p);
        assert_eq!(d.icon, vec![Argb { w: 1, h: 1, data: vec![0x30; 4] }]);
        assert!(d.attention.is_empty());
        assert_eq!(string_of(d.values.get("Id")), "x", "the property after a skipped one is still read");
    }

    // P306 (1): a tooltip with an icon is read typed (the icon's bytes are skipped); a structure of another signature by value
    #[test]
    fn a_tooltip_with_an_icon_keeps_title_and_text() {
        let mut p: HashMap<String, OwnedValue> = HashMap::new();
        let icon = vec![(2i32, 2i32, vec![7u8; 16])];
        p.insert("ToolTip".into(), ov(Value::Structure(Structure::from(("app", icon, "Title", "Body")))));
        assert_eq!(decode(&p).tooltip, ("Title".to_string(), "Body".to_string()));
        let mut q: HashMap<String, OwnedValue> = HashMap::new();
        q.insert("ToolTip".into(), ov(Value::Structure(Structure::from(("app", 0u32, "T2", "B2")))));
        assert_eq!(decode(&q).tooltip, ("T2".to_string(), "B2".to_string()));
        let mut r: HashMap<String, OwnedValue> = HashMap::new();
        r.insert("ToolTip".into(), ov("not a tooltip"));
        assert_eq!(decode(&r).tooltip, (String::new(), String::new()));
    }

    /// Time per decode of the captured reply: `cargo test -p sky-panel --release -- --ignored --nocapture decode_time`.
    #[test]
    #[ignore]
    fn decode_time_of_a_real_reply() {
        let data = body_of(RUSTAM_REPLY);
        let n = 2000;
        let time = |what: &str, decode: &dyn Fn() -> ItemProps| {
            let t = std::time::Instant::now();
            for _ in 0..n {
                let d = parse_props(":1.1792/StatusNotifierItem", decode());
                assert_eq!(d.icon.pixmaps.len(), 1);
            }
            eprintln!("decode {what}: {:.1} us per reply ({n} runs)", t.elapsed().as_secs_f64() * 1e6 / n as f64);
        };
        time("by values", &|| decode_by_values(&data));
        time("typed", &|| data.deserialize::<ItemProps>().expect("decoded").0);
    }
}
