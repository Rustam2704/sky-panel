//! `org.sky.PopupState` (step 2.4b, mechanism M10): the successor of `desktop-hosts/spectre/bin/sky-popupd` and the half of the
//! indicator's `PopupClicks.qml` that decides WHICH item is underlined while a popup is open (inventory G2-001..G2-039, S2-198,
//! IND-008..IND-011, INP-003, INP-029, LAY-010/011).
//!
//! What the original did, and what is kept:
//!
//! * Two sources tell "a popup is open": (1) the KWin script `sky-popups` calls `org.sky.PopupState /PopupState Set(s rows)` with every
//!   window that is not an ordinary client (rows `[resourceClass, caption, windowType, x, y, width, height]`, all strings except the
//!   numbers); (2) the file `$XDG_RUNTIME_DIR/sky-menu-open` (`"<x> <y>"`, `-1` = none), written by `sky-menud` while one of the owner's
//!   layer-shell menus is open and removed when it closes. [`State`] is `popupd`'s `native` / `call` / `publish` translated branch by
//!   branch: the file wins over a native popup, a native popup is an applet popup (`windowType` `"18"` and a Plasma class), the last
//!   such row wins, the published text is `{"centre": <c>, "y": <y>}` and changes only when the text changes.
//! * The duty "a Plasma popup opened, the owner's open menu goes away with it": on the transition "no native popup" to "native popup"
//!   with the file present, `org.sky.Menu.Close` is called (no auto-start, nobody waits for the reply).
//! * The served objects: `/PopupState` (interface `org.sky.PopupState`, method `Set(s rows)`) and `/org/sky/Genmon/popup` (interface
//!   `org.sky.Genmon.Item`, property `Json`, `PropertiesChanged` on every published change and once at start). The panel itself reads
//!   the verdict from [`State`] directly; the objects exist because the contract names them (the retired indicators and anyone else
//!   who asks), and `sky-menud` and the KWin script stay unchanged.
//!
//! `windowType "18"`: KWin's `Window::windowType` is `KWin::WindowType` and `AppletPopup = 18` (`kwin/src/effect/globals.h:376`, the same
//! number as `NET::AppletPopup` in KWindowSystem `netwm_def.h:421`); `xdgshellwindow.cpp:1643-1644` maps a `PlasmaShellSurface` of role
//! `AppletPopup` (what `PlasmaQuick::AppletPopup`, `libplasma/src/plasmaquick/appletpopup.cpp`, creates for every applet popup) to it.
//! The resource class of those windows is `org.kde.plasmashell`; with step 5.1 the panel's own windows carry `sky-panel`, so both names
//! count ([`POPUP_CLASSES`]).
//!
//! What is new (the mechanism, not the behaviour):
//!
//! * events, not polls: the file is watched by inotify on its directory (the original's GIO monitor did the same, on the whole runtime
//!   directory, and so does this: only the one name is looked at), the menu service by `NameOwnerChanged`;
//! * the loss case (`BENCH menud-loss`): when `org.sky.Menu` leaves the bus the file it left behind is stale (sky-menud removes it only
//!   from its `close`); the original kept the underline until the next open-and-close. Here the file counts only while the menu service
//!   has an owner AND a change of the file was seen since that owner appeared ([`State::apply`], `Menu`); the underline of a menu that
//!   can no longer be open goes at once. The same rule is the explicit reset at start: no owner at start = nothing is open;
//! * the underline range is re-derived without the tray compensation ([`underline_target`], critique #16).
//!
//! Threads: one worker coordinates the session connection and processes channel events (publish, close, answers `NameHasOwner`,
//! watches `NameOwnerChanged`, hands `Input`s to the loop); one reader thread reads the D-Bus connection stream; one reads inotify.
//! None poll. The loop owns the [`State`], and publishes through the [`Handle`].

use std::collections::HashMap;
use std::io;
use std::mem::MaybeUninit;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::Value;
use zbus::blocking::{Connection, MessageIterator, fdo::DBusProxy};
use zbus::message::{Flags, Message, Type};
use zbus::names::BusName;
use zbus::zvariant::Value as ZValue;
use zbus::MatchRule;

use crate::layout::Rect;
use crate::log;

pub const NAME: &str = "org.sky.PopupState";
pub const SET_PATH: &str = "/PopupState";
pub const SET_IFACE: &str = "org.sky.PopupState";
pub const ITEM_PATH: &str = "/org/sky/Genmon/popup";
pub const ITEM_IFACE: &str = "org.sky.Genmon.Item";
pub const MENU_NAME: &str = "org.sky.Menu";
pub const MENU_PATH: &str = "/Menu";
pub const MENU_IFACE: &str = "org.sky.Menu";
/// The file `sky-menud` writes while a menu is open (`sky-menud:34`).
pub const OWN_FILE: &str = "sky-menu-open";
/// Resource classes whose `windowType "18"` windows are applet popups (`sky-popupd:69`; `sky-panel` joins with step 5.1).
pub const POPUP_CLASSES: [&str; 2] = ["org.kde.plasmashell", "sky-panel"];
/// `KWin::WindowType::AppletPopup` as the KWin script prints it (`String(w.windowType)`).
pub const APPLET_POPUP_TYPE: &str = "18";
const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";

// ------------------------------------------------------------------------------------------------------------- numbers

/// A number as Python's `json.dumps` writes it: an integer stays an integer (a `y` that KWin sent as `33`), a float is its shortest
/// `repr` (`47.0`, `2057.5`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Num {
    Int(i64),
    Float(f64),
}

impl Num {
    pub fn as_f64(self) -> f64 {
        match self {
            Num::Int(i) => i as f64,
            Num::Float(f) => f,
        }
    }

    /// `json.dumps` of the number (`NaN` / `Infinity` are written bare, as Python does by default).
    pub fn dumps(self) -> String {
        match self {
            Num::Int(i) => i.to_string(),
            Num::Float(f) => py_float_repr(f),
        }
    }
}

/// Python's `repr(float)`: the shortest digits that round-trip; fixed notation for decimal exponents in `-4 .. 16`, else `1e+16` style.
pub fn py_float_repr(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    // `{:e}` is the shortest round-trip digit string: "d.ddde<exp>"
    let sci = format!("{:e}", f.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let decpt = exp + 1;
    let sign = if f < 0.0 { "-" } else { "" };
    let body = if (-3..=16).contains(&decpt) {
        let n = digits.len() as i32;
        if decpt <= 0 {
            format!("0.{}{}", "0".repeat((-decpt) as usize), digits)
        } else if decpt >= n {
            format!("{}{}.0", digits, "0".repeat((decpt - n) as usize))
        } else {
            format!("{}.{}", &digits[..decpt as usize], &digits[decpt as usize..])
        }
    } else {
        let (first, rest) = digits.split_at(1);
        let frac = if rest.is_empty() { String::new() } else { format!(".{rest}") };
        let e = decpt - 1;
        format!("{first}{frac}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs())
    };
    format!("{sign}{body}")
}

// ------------------------------------------------------------------------------------------------------------- the model

/// What the model is told. The worker threads produce these; the event loop applies them.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// `Set(s rows)` from the KWin script.
    Set(String),
    /// The file `sky-menu-open` was created, changed or removed (or read at start).
    Own(OwnFile),
    /// Who owns `org.sky.Menu`: `present`, and `initial` = the answer to the question asked at start (not a change).
    MenuOwner { present: bool, initial: bool },
    /// The panel's own menu window (the network menu, `wayland/wifi_popup.rs`): `(centre, y)` while it is open, as the menu
    /// service writes them for its menus (the item's centre, the panel's bottom; global logical px); `None` when it closed.
    Panel(Option<(f64, f64)>),
}

/// The file `$XDG_RUNTIME_DIR/sky-menu-open` as the worker read it.
#[derive(Clone, Debug, PartialEq)]
pub enum OwnFile {
    /// `lexists` is false
    Missing,
    /// there is such a path and it cannot be read as text (`except (OSError, ValueError): pass` of `publish`)
    Unreadable,
    Text(String),
}

/// What `publish` takes from the file: `(centre, y)`, each `None` when absent or negative.
pub fn parse_own(text: &str) -> (Option<f64>, Option<f64>) {
    // `open(OWN).read().split()`; `float(...)` of one or two tokens, a bad token = ValueError = both stay None
    let mut tokens = text.split_whitespace();
    let (Some(t0), second) = (tokens.next(), tokens.next()) else { return (None, None) };
    let non_negative = |v: f64| if v < 0.0 { None } else { Some(v) };
    match second {
        Some(t1) => match (t0.parse::<f64>(), t1.parse::<f64>()) {
            (Ok(cx), Ok(cy)) => (non_negative(cx), non_negative(cy)),
            _ => (None, None),
        },
        None => (t0.parse::<f64>().ok().and_then(non_negative), None),
    }
}

/// An applet popup the KWin script reported: horizontal centre and top edge, logical px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Native {
    pub centre: f64,
    pub y: Num,
}

/// A `Set` that Python's `popupd` would have died on (an uncaught exception in the handler: no reply, no publish, `native` already
/// cleared). Here the call is answered at once (the KWin script never waits for a reply) and the loop logs the rejection
/// (`popup-set-rejected`); the state is left as `popupd` left it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetError {
    Json(String),
    Rows(&'static str),
}

impl std::fmt::Display for SetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SetError::Json(e) => write!(f, "rows are not JSON: {e}"),
            SetError::Rows(e) => write!(f, "bad rows: {e}"),
        }
    }
}

fn is_popup_class(class: &str) -> bool {
    POPUP_CLASSES.contains(&class)
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        // Python: bool is an int
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        _ => None,
    }
}

/// `for row in json.loads(text): if len(row) >= 7 and row[0] == class and row[2] == "18": native = (row[3] + row[5] / 2, row[4])`.
/// `native` is updated row by row (the last matching row wins) and keeps what earlier rows gave when a later row raises.
pub fn scan_rows(text: &str, native: &mut Option<Native>) -> Result<(), SetError> {
    let parsed: Value = serde_json::from_str(text).map_err(|e| SetError::Json(e.to_string()))?;
    let rows: Vec<&Value> = match &parsed {
        Value::Array(a) => a.iter().collect(),
        // iterating an object gives its keys (strings), a string gives characters: neither can be a matching row
        Value::Object(_) | Value::String(_) => Vec::new(),
        _ => return Err(SetError::Rows("not iterable")),
    };
    for row in rows {
        let len = match row {
            Value::Array(a) => a.len(),
            Value::String(s) => s.chars().count(),
            Value::Object(o) => o.len(),
            _ => return Err(SetError::Rows("row has no length")),
        };
        if len < 7 {
            continue;
        }
        let r = match row {
            Value::Array(r) => r,
            Value::Object(_) => return Err(SetError::Rows("object row has no index 0")),
            _ => continue,
        };
        if r[0].as_str().is_none_or(|c| !is_popup_class(c)) || r[2].as_str() != Some(APPLET_POPUP_TYPE) {
            continue;
        }
        let (Some(x), Some(w)) = (number(&r[3]), number(&r[5])) else { return Err(SetError::Rows("x or width is not a number")) };
        let y = match &r[4] {
            Value::Number(n) => n.as_i64().map_or_else(|| Num::Float(n.as_f64().unwrap_or(f64::NAN)), Num::Int),
            Value::Bool(b) => Num::Int(i64::from(*b)),
            _ => return Err(SetError::Rows("y is not a number")),
        };
        *native = Some(Native { centre: x + w / 2.0, y });
    }
    Ok(())
}

/// The state popupd publishes: `{"centre": <logical px or null>, "y": <...>}`.
#[derive(Clone, Debug, PartialEq)]
pub struct Published {
    pub centre: Option<Num>,
    pub y: Option<Num>,
}

impl Published {
    pub const NONE: Published = Published { centre: None, y: None };

    /// `json.dumps({"centre": centre, "y": y})`, default separators.
    pub fn text(&self) -> String {
        let one = |n: &Option<Num>| n.map_or_else(|| "null".to_string(), Num::dumps);
        format!("{{\"centre\": {}, \"y\": {}}}", one(&self.centre), one(&self.y))
    }

    /// `PopupClicks.setJson`: `-1` for a missing value.
    pub fn active(&self) -> Active {
        Active { centre: self.centre.map_or(-1.0, Num::as_f64), y: self.y.map_or(-1.0, Num::as_f64) }
    }
}

/// `PopupClicks.activeCentre` / `activeY`: global logical px, negative = none.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Active {
    pub centre: f64,
    pub y: f64,
}

impl Active {
    pub const NONE: Active = Active { centre: -1.0, y: -1.0 };
}

/// The menu service as the model sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Menu {
    /// nothing known yet (before the first answer)
    Unknown,
    /// no owner: nothing can be open, whatever file is lying around
    Gone,
    /// an owner; `fresh` = a change of the file was seen after it appeared (or at start), so the file tells the truth
    Present { fresh: bool },
}

/// What `apply` asks the caller to do.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    /// `close_own_menu()`: call `org.sky.Menu.Close` (the file exists and a native popup just opened)
    pub close_own_menu: bool,
    /// the published text changed: serve it, emit `PropertiesChanged`
    pub published: Option<Published>,
    /// the `Set` was rejected (the caller logs it, the reply was sent at once); the state is unchanged
    pub error: Option<SetError>,
    /// the panel's own menu is open and a native popup just opened: the panel closes its menu (as `close_own_menu` for the service's)
    pub close_panel_menu: bool,
}

/// `popupd`'s variables: `native`, `last` and the file (`sky-popupd:18-20`).
#[derive(Debug)]
pub struct State {
    native: Option<Native>,
    own: OwnFile,
    menu: Menu,
    /// the panel's own menu window, known first-hand (no file, no service in between)
    panel: Option<(f64, f64)>,
    last: Option<String>,
    current: Published,
}

impl Default for State {
    fn default() -> State {
        State::new()
    }
}

impl State {
    /// `native = None`, `last = None`, then the initial `publish()` of line 88 (no signal); the file is not yet known.
    pub fn new() -> State {
        let mut s = State { native: None, own: OwnFile::Missing, menu: Menu::Unknown, panel: None, last: None, current: Published::NONE };
        let _ = s.publish();
        s
    }

    /// The verdict now (what `Get` of `Json` returns).
    pub fn published(&self) -> &Published {
        &self.current
    }

    /// The verdict as the underline code reads it.
    pub fn active(&self) -> Active {
        self.current.active()
    }

    pub fn native(&self) -> Option<Native> {
        self.native
    }

    /// Does the open-menu file exist (the condition of `close_own_menu`, `os.path.lexists(OWN)`)?
    pub fn own_file_exists(&self) -> bool {
        self.own != OwnFile::Missing
    }

    /// The `(centre, y)` the file contributes: only while the menu service is there and has shown a change of the file since it came.
    fn own_values(&self) -> (Option<f64>, Option<f64>) {
        match (&self.own, self.menu) {
            (OwnFile::Text(t), Menu::Present { fresh: true }) => parse_own(t),
            _ => (None, None),
        }
    }

    /// `publish()`: the new verdict, `Some` when the text differs from the last one.
    fn publish(&mut self) -> Option<Published> {
        let (own_centre, own_y) = self.own_values();
        let (centre, y) = match (self.panel.map(|p| p.0).or(own_centre), self.native) {
            // the panel's own window speaks first: it is open on this very click, the file follows a service's menu
            (Some(c), _) if self.panel.is_some() => (Some(Num::Float(c)), self.panel.map(|p| Num::Float(p.1))),
            (Some(c), _) => (Some(Num::Float(c)), own_y.map(Num::Float)),
            // `centre, y = native`: BOTH values come from the native popup (the file's `y` is dropped with its missing centre)
            (None, Some(n)) => (Some(Num::Float(n.centre)), Some(n.y)),
            (None, None) => (None, own_y.map(Num::Float)),
        };
        let now = Published { centre, y };
        let text = now.text();
        self.current = now.clone();
        if self.last.as_deref() == Some(text.as_str()) {
            return None;
        }
        self.last = Some(text);
        Some(now)
    }

    /// One fact. Every branch is a branch of `popupd`'s `call` / `publish` / monitor callback (the file and the menu service are the
    /// additions of the module comment).
    pub fn apply(&mut self, input: Input) -> Outcome {
        match input {
            Input::Set(rows) => {
                // parsed first, taken over only when the whole text is good: a bad `Set` changes nothing. (The original cleared `native`
                // and then raised, so the model said "no popup" under a published underline and the next good `Set` looked like a
                // popup opening and closed the owner's menu. Owner 11.11: fixed here, not carried over.)
                let mut native = None;
                if let Err(e) = scan_rows(&rows, &mut native) {
                    return Outcome { error: Some(e), ..Outcome::default() };
                }
                let was = std::mem::replace(&mut self.native, native);
                let opened = self.native.is_some() && was.is_none();
                let close_own_menu = opened && self.own_file_exists();
                // `close_own_menu()` runs BEFORE `publish()`: the file is still there, this publish still shows the own menu
                Outcome { close_own_menu, published: self.publish(), error: None, close_panel_menu: opened && self.panel.is_some() }
            }
            Input::Own(file) => {
                self.own = file;
                if let Menu::Present { fresh } = &mut self.menu {
                    *fresh = true;
                }
                Outcome { published: self.publish(), ..Outcome::default() }
            }
            Input::Panel(open) => {
                self.panel = open;
                Outcome { published: self.publish(), ..Outcome::default() }
            }
            Input::MenuOwner { present, initial } => {
                self.menu = if present { Menu::Present { fresh: initial } } else { Menu::Gone };
                Outcome { published: self.publish(), ..Outcome::default() }
            }
        }
    }
}

// --------------------------------------------------------------------------------------------- underline range (critique #16)

/// `PopupClicks` is one state for every indicator of every panel; an indicator shows its underline when the popup's centre falls
/// into its own span and the popup is on its own output (`main.qml:36-49`).
///
/// * `left = underlineItem.x - 4`, `right = underlineItem.x + underlineItem.width + 4` in global logical px (the original also moved
///   `left` by `trayComp / 1.4` for the hidden tray slot of the stock applets it shared a window with; the panel has no tray slots in
///   front of an indicator, so the term is gone);
/// * `y` of the popup (the panel's bottom for an own menu, the popup's top edge for an applet popup) outside `virtualY .. virtualY +
///   height` of the indicator's own output = another output's popup, no underline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelGeometry {
    /// global logical position of the panel window's top-left corner (the output's logical position plus the layer margins, which are 0)
    pub origin: (f64, f64),
    /// `Screen.virtualY` and `Screen.height` of the panel's output, logical px
    pub output_y: f64,
    pub output_height: f64,
}

/// `underlineItem` spans of one panel: `(rect of the drawn picture in the panel window, logical px)`.
pub fn popup_open(active: Active, geometry: &PanelGeometry, span: &Rect) -> bool {
    if active.centre < 0.0 {
        return false;
    }
    let py = active.y;
    if py >= 0.0 && (py < geometry.output_y || py > geometry.output_y + geometry.output_height) {
        return false;
    }
    let left = geometry.origin.0 + span.x - 4.0;
    let right = geometry.origin.0 + span.x + span.w + 4.0;
    active.centre >= left && active.centre <= right
}

/// The index of the area to underline on one panel, or `None`. `spans[i]` is the underline rectangle of area `i` (`None` = the kind has
/// no popup). Deviation M-2481: the original compared every indicator with the centre on its own and lit all that matched; the panel
/// holds one underline, so when two ranges both contain the centre the first (leftmost) wins. In the owner's geometry the ranges overlap
/// for wifi/ping (1446.00..1449.21), weather/battery (1539.79..1561.50) and battery/audio (1608.79..1609.22) because their pictures lie
/// less than 8 logical px apart or overlap; the centre of an own menu is its picture's centre and never lies in a neighbour's range
/// (test `overlapping_ranges_of_the_owner_geometry_are_listed`); only a Plasma popup centred in one of those bands would show two.
pub fn underline_target(active: Active, geometry: &PanelGeometry, spans: &[Option<Rect>]) -> Option<usize> {
    spans.iter().position(|s| s.as_ref().is_some_and(|r| popup_open(active, geometry, r)))
}

// ---------------------------------------------------------------------------------------------------------------- service

/// Where the worker hands its facts: in the panel a calloop channel sender, in tests a std channel.
pub type Emit = Arc<dyn Fn(Input) + Send + Sync>;

/// Where the open-menu file lives and the bus to serve on.
pub struct Config {
    pub runtime_dir: PathBuf,
}

impl Config {
    /// `$XDG_RUNTIME_DIR`, else `/tmp` (an empty variable stays empty, as in `os.environ.get`).
    pub fn from_env(env: &dyn Fn(&str) -> Option<String>) -> Config {
        Config { runtime_dir: PathBuf::from(env("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into())) }
    }

    pub fn own_file(&self) -> PathBuf {
        self.runtime_dir.join(OWN_FILE)
    }
}

#[derive(Debug)]
enum Event {
    /// `shared.json` changed: announce it. The text is read when the worker gets to it, so a burst (and everything published before
    /// the bus was up) collapses to the newest value.
    Publish,
    CloseOwnMenu,
    Dbus(u64, Message),
    /// The reader thread lost the connection for this session.
    BusLost(u64, zbus::Error),
}

struct Shared {
    json: Mutex<String>,
}

/// What the event loop keeps: publishes the verdict on the bus and sends `Close`.
#[derive(Clone)]
pub struct Handle {
    shared: Arc<Shared>,
    tx: Sender<Event>,
}

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Handle {
    /// Serve `published` as `Json` and announce the change. Before the bus connection exists only the value is stored (the worker
    /// announces the stored value once when it has registered the objects, `acquired` of the original).
    pub fn publish(&self, published: &Published) {
        *locked(&self.shared.json) = published.text();
        let _ = self.tx.send(Event::Publish);
    }

    /// `close_own_menu()`: `org.sky.Menu.Close()` with no auto-start, the reply is not awaited (the original's callback was `lambda *_: None`).
    pub fn close_own_menu(&self) {
        let _ = self.tx.send(Event::CloseOwnMenu);
    }
}

fn close_own_menu_on_bus(conn: &Connection) {
    let sent = Message::method_call(MENU_PATH, "Close")
        .and_then(|b| b.destination(BusName::try_from(MENU_NAME)?))
        .and_then(|b| b.interface(MENU_IFACE))
        .and_then(|b| b.with_flags(Flags::NoAutoStart))
        .and_then(|b| b.build(&()))
        .and_then(|m| conn.send(&m));
    if let Err(e) = sent {
        log::warn("popup-close-menu", &[("error", &e.to_string())]);
    }
}

fn announce(conn: &Connection, text: &str) {
    let mut changed: HashMap<&str, ZValue<'_>> = HashMap::new();
    changed.insert("Json", ZValue::from(text));
    if let Err(e) = conn.emit_signal(None::<&str>, ITEM_PATH, "org.freedesktop.DBus.Properties", "PropertiesChanged", &(ITEM_IFACE, changed, Vec::<&str>::new())) {
        log::warn("popup-announce", &[("error", &e.to_string())]);
    }
}

struct SetService {
    emit: Emit,
}

#[zbus::interface(name = "org.sky.PopupState")]
impl SetService {
    /// `Set(s rows)`: the rows are handed to the loop; the model decides (and a bad text is logged there).
    fn set(&self, rows: String) {
        (self.emit)(Input::Set(rows));
    }
}

struct ItemService {
    shared: Arc<Shared>,
}

#[zbus::interface(name = "org.sky.Genmon.Item")]
impl ItemService {
    #[zbus(property)]
    fn json(&self) -> String {
        locked(&self.shared.json).clone()
    }
}

/// What a call of the worker waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    MenuHasOwner,
}

/// Start the service on the session bus and the file watch. The threads live as long as the process.
pub fn spawn(config: Config, emit: Emit) -> io::Result<Handle> {
    spawn_with(super::connect_session, config, emit)
}

/// As [`spawn`] on the connection `connect` makes (inside the worker thread: connecting waits for the bus).
pub fn spawn_with(connect: impl Fn() -> zbus::Result<Connection> + Send + 'static, config: Config, emit: Emit) -> io::Result<Handle> {
    let (tx, rx) = mpsc::channel();
    let shared = Arc::new(Shared { json: Mutex::new(Published::NONE.text()) });
    // subscribe to the file BEFORE the first read: a change between the two is not lost
    let watch = Watch::open(&config.runtime_dir)?;
    let handle = Handle { shared: shared.clone(), tx: tx.clone() };
    let mut worker = Worker { rx, tx, shared, emit, own: config.own_file(), watch: Some(watch), session: 0 };
    thread::Builder::new().name("popup-state".into()).spawn(move || {
        crate::dbus::listen(
            "popup-state",
            connect,
            |conn, live| {
                worker.session += 1;
                run(conn, live, &mut worker)
            },
            |_| {},
        );
    })?;
    Ok(handle)
}

/// Flags with nothing set (`RequestNameFlags`' own `Default` is `AllowReplacement | ReplaceExisting | DoNotQueue`): `d ^ d`.
#[allow(clippy::eq_op)]
fn empty_of<F: Default + Copy + std::ops::BitXor<Output = F>>() -> F {
    let d = F::default();
    d ^ d
}

fn rule(builder: zbus::match_rule::Builder<'_>) -> MatchRule<'static> {
    builder.build().to_owned()
}

/// `lexists` + `open().read()` of the open-menu file.
pub fn read_own(path: &Path) -> OwnFile {
    match std::fs::symlink_metadata(path) {
        Err(_) => OwnFile::Missing,
        Ok(_) => std::fs::read(path).ok().and_then(|b| String::from_utf8(b).ok()).map_or(OwnFile::Unreadable, OwnFile::Text),
    }
}

struct Worker {
    rx: Receiver<Event>,
    tx: Sender<Event>,
    shared: Arc<Shared>,
    emit: Emit,
    own: PathBuf,
    watch: Option<Watch>,
    session: u64,
}

fn run(conn: Connection, live: &crate::dbus::Live, worker: &mut Worker) -> zbus::Result<()> {
    let session = worker.session;
    // objects first, name second: a call that arrives the moment the name is ours finds its object
    conn.object_server().at(SET_PATH, SetService { emit: worker.emit.clone() })?;
    conn.object_server().at(ITEM_PATH, ItemService { shared: worker.shared.clone() })?;
    let dbus = DBusProxy::new(&conn)?;
    dbus.add_match_rule(rule(
        MatchRule::builder().msg_type(Type::Signal).sender(DBUS_NAME)?.interface(DBUS_NAME)?.member("NameOwnerChanged")?.path(DBUS_PATH)?.add_arg(MENU_NAME)?,
    ))?;
    let stream = MessageIterator::from(&conn);
    // The reader thread owns the stream; tell `listen` that this session reached listening.
    let _ = live.messages(&conn);
    let dbus_tx = worker.tx.clone();
    thread::Builder::new()
        .name("popup-state-rx".into())
        .spawn(move || {
            for msg in stream {
                match msg {
                    Ok(m) => {
                        if dbus_tx.send(Event::Dbus(session, m)).is_err() {
                            return;
                        }
                    }
                    Err(e) => {
                        let _ = dbus_tx.send(Event::BusLost(session, e));
                        return;
                    }
                }
            }
            let _ = dbus_tx.send(Event::BusLost(session, zbus::Error::InputOutput(Arc::new(io::Error::new(io::ErrorKind::UnexpectedEof, "D-Bus message stream ended")))));
        })
        .map_err(|e| zbus::Error::InputOutput(Arc::new(e)))?;

    // GIO's `bus_own_name` with flags NONE: queued behind another owner (the old popupd until step 5.9), taken when it leaves
    // zbus's default flags are DoNotQueue | ReplaceExisting | AllowReplacement: that would steal the name from the old popupd. GIO NONE = no flags.
    let reply = conn.request_name_with_flags(NAME, empty_of())?;
    log::info("popup-state-name", &[("name", NAME), ("reply", &format!("{reply:?}"))]);
    // the popups that are open now were reported while nobody had this name (a restarted panel): ask for the list again
    super::ask_kwin_script(&conn, "Sky Report Popups");
    // `acquired()` announces the state once
    let current = locked(&worker.shared.json).clone();
    announce(&conn, &current);
    let mut last_announced = current;
    let mut pending: HashMap<NonZeroU32, Pending> = HashMap::new();
    let ask = Message::method_call(DBUS_PATH, "NameHasOwner")?.destination(BusName::try_from(DBUS_NAME)?)?.interface(DBUS_NAME)?.build(&(MENU_NAME,))?;
    conn.send(&ask)?;
    pending.insert(ask.primary_header().serial_num(), Pending::MenuHasOwner);
    for event in &worker.rx {
        match event {
            Event::Publish => {
                let text = locked(&worker.shared.json).clone();
                if text != last_announced {
                    announce(&conn, &text);
                    last_announced = text;
                }
            }
            Event::BusLost(id, e) => {
                if id == session {
                    return Err(e);
                }
            }
            Event::CloseOwnMenu => {
                close_own_menu_on_bus(&conn);
            }
            Event::Dbus(id, msg) if id == session => {
                match msg.header().message_type() {
                    Type::MethodReturn | Type::Error => {
                        let header = msg.header();
                        let Some(Pending::MenuHasOwner) = header.reply_serial().and_then(|s| pending.remove(&s)) else { continue };
                        // the start state: who is on the bus now, then what the file says now, in this order (the model reads the file by the owner)
                        let present = header.message_type() == Type::MethodReturn && msg.body().deserialize::<bool>().unwrap_or(false);
                        (worker.emit)(Input::MenuOwner { present, initial: true });
                        (worker.emit)(Input::Own(read_own(&worker.own)));
                        if let Some(w) = worker.watch.take() {
                            w.spawn(worker.own.clone(), worker.emit.clone())?;
                        }
                    }
                    Type::Signal => {
                        let header = msg.header();
                        if header.member().map(|m| m.as_str()) == Some("NameOwnerChanged")
                            && let Ok((name, _old, new)) = msg.body().deserialize::<(String, String, String)>()
                            && name == MENU_NAME
                        {
                            (worker.emit)(Input::MenuOwner { present: !new.is_empty(), initial: false });
                        }
                    }
                    Type::MethodCall => {}
                }
            }
            Event::Dbus(_, _) => {}
        }
    }
    Ok(())
}

// -------------------------------------------------------------------------------------------------------------- the file watch

/// An inotify watch on the runtime directory (the original watched it with `Gio.File.monitor_directory(WATCH_MOVES)`).
pub struct Watch {
    fd: rustix::fd::OwnedFd,
}

impl Watch {
    pub fn open(dir: &Path) -> io::Result<Watch> {
        use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
        let fd = inotify::init(CreateFlags::CLOEXEC)?;
        inotify::add_watch(
            &fd,
            dir,
            WatchFlags::CREATE | WatchFlags::DELETE | WatchFlags::MODIFY | WatchFlags::CLOSE_WRITE | WatchFlags::MOVED_FROM | WatchFlags::MOVED_TO | WatchFlags::ATTRIB,
        )?;
        Ok(Watch { fd })
    }

    /// Read events in a thread of its own, forever. One `Input::Own` per batch of events that named the file (a write is CREATE + MODIFY +
    /// CLOSE_WRITE; the file is read once after the batch).
    pub fn spawn(self, own: PathBuf, emit: Emit) -> io::Result<()> {
        thread::Builder::new().name("popup-file".into()).spawn(move || {
            use rustix::fs::inotify::Reader;
            let name = own.file_name().map(std::ffi::OsStr::to_owned).unwrap_or_default();
            let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
            let mut reader = Reader::new(&self.fd, &mut buf);
            loop {
                let mut hit = false;
                // block for the first event, then take what is already queued (the buffer holds the rest of this read)
                loop {
                    match reader.next() {
                        Ok(ev) => hit |= ev.file_name().is_some_and(|n| n.to_bytes() == name.as_encoded_bytes()),
                        Err(e) => {
                            log::error("popup-file-watch-ended", &[("error", &e.to_string())]);
                            return;
                        }
                    }
                    if reader.is_buffer_empty() {
                        break;
                    }
                }
                if hit {
                    emit(Input::Own(read_own(&own)));
                }
            }
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(items: &[&str]) -> String {
        format!("[{}]", items.join(","))
    }

    fn popup_row(x: f64, y: i64, w: f64) -> String {
        format!(r#"["org.kde.plasmashell","Wi-Fi","18",{x},{y},{w},300]"#)
    }

    fn live_menu() -> State {
        let mut s = State::new();
        s.apply(Input::MenuOwner { present: true, initial: true });
        s
    }

    // parity: G2-020 (exact text, default separators, key order)
    #[test]
    fn the_published_text_is_what_json_dumps_writes() {
        assert_eq!(Published::NONE.text(), r#"{"centre": null, "y": null}"#);
        assert_eq!(Published { centre: Some(Num::Float(123.5)), y: Some(Num::Int(33)) }.text(), r#"{"centre": 123.5, "y": 33}"#);
        assert_eq!(Published { centre: Some(Num::Float(2200.0)), y: Some(Num::Float(47.0)) }.text(), r#"{"centre": 2200.0, "y": 47.0}"#);
    }

    // parity: G2-016 (nan/inf are written bare), G2-020
    #[test]
    fn python_float_repr_cases() {
        for (f, want) in [
            (0.1, "0.1"),
            (1.0, "1.0"),
            (123456789.0, "123456789.0"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1.5e16, "1.5e+16"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (-47.25, "-47.25"),
            (2057.5, "2057.5"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ] {
            assert_eq!(py_float_repr(f), want, "{f}");
        }
    }

    // parity: G2-012..G2-017 (the file: two tokens, one token, empty, garbage, negative = none)
    #[test]
    fn the_open_menu_file_is_read_like_popupd_reads_it() {
        assert_eq!(parse_own("2200.0 47.0"), (Some(2200.0), Some(47.0)));
        assert_eq!(parse_own("  2200 \n 47 \n"), (Some(2200.0), Some(47.0)), "any amount of whitespace");
        assert_eq!(parse_own("2200.5"), (Some(2200.5), None), "one token: no y");
        assert_eq!(parse_own("-1 -1"), (None, None), "none");
        assert_eq!(parse_own("-1 47"), (None, Some(47.0)), "the file's y survives a missing centre");
        assert_eq!(parse_own(""), (None, None), "the instant between create and write (G2-015)");
        assert_eq!(parse_own("abc 47"), (None, None), "ValueError: both stay None");
        assert_eq!(parse_own("2200 abc"), (None, None), "the tuple is built first: a bad second token drops the first");
        assert_eq!(parse_own("2200 47 99"), (Some(2200.0), Some(47.0)), "extra tokens ignored");
        assert!(parse_own("nan 1").0.is_some_and(f64::is_nan), "nan < 0 is false: centre = nan (G2-016)");
    }

    // parity: G2-027..G2-030 (rows: class, windowType "18", centre = x + width / 2, y = the top edge, the last row wins)
    #[test]
    fn only_applet_popup_rows_count_and_the_last_wins() {
        let mut n = None;
        scan_rows(&rows(&[&popup_row(100.0, 47, 200.0), r#"["org.kde.plasmashell","panel","2",0,0,2057,47]"#, r#"["org.example","x","18",5,5,5,5]"#]), &mut n).unwrap();
        assert_eq!(n, Some(Native { centre: 200.0, y: Num::Int(47) }));
        let mut n = None;
        scan_rows(&rows(&[&popup_row(100.0, 47, 200.0), &popup_row(500.0, 50, 100.0)]), &mut n).unwrap();
        assert_eq!(n, Some(Native { centre: 550.0, y: Num::Int(50) }), "the last matching row");
        let mut n = None;
        scan_rows(r#"[["error","boom"]]"#, &mut n).unwrap();
        assert_eq!(n, None, "a row shorter than 7 is skipped (the script's catch row)");
        scan_rows("[]", &mut n).unwrap();
        assert_eq!(n, None);
    }

    // parity: G2-028 + the 5.1 identity: both names pass, a number type does not (the script sends `String(windowType)`)
    #[test]
    fn both_plasma_class_names_pass_and_the_type_is_the_string_18() {
        for class in ["org.kde.plasmashell", "sky-panel"] {
            let mut n = None;
            scan_rows(&format!(r#"[["{class}","Popup","18",10,20,30,40]]"#), &mut n).unwrap();
            assert_eq!(n, Some(Native { centre: 25.0, y: Num::Int(20) }), "{class}");
        }
        let mut n = None;
        scan_rows(r#"[["sky-panel","Popup",18,10,20,30,40],["org.kde.plasmashell","Popup","17",10,20,30,40],["org.kde.dolphin","Popup","18",10,20,30,40]]"#, &mut n).unwrap();
        assert_eq!(n, None);
    }

    // G2-026, deliberately NOT parity (owner 11.11): the Python handler cleared `native` and then raised; here a bad `Set` changes nothing
    #[test]
    fn a_bad_set_changes_nothing() {
        let mut s = State::new();
        s.apply(Input::Set(rows(&[&popup_row(100.0, 47, 200.0)])));
        assert_eq!(s.active().centre, 200.0);
        let before = s.native();
        assert!(before.is_some());
        let out = s.apply(Input::Set("not json".into()));
        assert!(matches!(out.error, Some(SetError::Json(_))));
        assert_eq!(out.published, None);
        assert!(!out.close_own_menu);
        assert_eq!(s.native(), before, "the model still holds the popup that is published");
        assert_eq!(s.active().centre, 200.0, "the published text is the old one");
        let out = s.apply(Input::Set(r#"[["org.kde.plasmashell","x","18","a",1,2,3]]"#.into()));
        assert!(out.error.is_some());
        assert_eq!(s.native(), before, "a bad row leaves it too");
        // the same popup reported again by a good Set is not a popup that just opened: the owner's menu is not closed
        let out = s.apply(Input::Set(rows(&[&popup_row(100.0, 47, 200.0)])));
        assert!(out.error.is_none());
        assert!(!out.close_own_menu, "nothing opened: the popup was there all along");
    }

    // parity: G2-018, G2-019, G2-021 (the file wins; native fills in both values; nothing = nulls; unchanged text = no signal)
    #[test]
    fn publish_prefers_the_file_then_the_native_popup_and_dedupes() {
        let mut s = live_menu();
        assert_eq!(s.apply(Input::Own(OwnFile::Missing)).published, None, "still nothing: same text as at start");
        let out = s.apply(Input::Set(rows(&[&popup_row(1000.0, 47, 200.0)])));
        assert_eq!(out.published.map(|p| p.text()), Some(r#"{"centre": 1100.0, "y": 47}"#.to_string()));
        let out = s.apply(Input::Own(OwnFile::Text("2200.0 47.0".into())));
        assert_eq!(out.published.map(|p| p.text()), Some(r#"{"centre": 2200.0, "y": 47.0}"#.to_string()), "the file wins");
        assert_eq!(s.apply(Input::Own(OwnFile::Text("2200.0 47.0".into()))).published, None, "same text: no signal");
        let out = s.apply(Input::Own(OwnFile::Missing));
        assert_eq!(out.published.map(|p| p.text()), Some(r#"{"centre": 1100.0, "y": 47}"#.to_string()), "closed: the native one is shown");
        let out = s.apply(Input::Set("[]".into()));
        assert_eq!(out.published, Some(Published::NONE));
    }

    /// The panel's own menu window (the network menu): known first-hand, it needs neither the file nor the menu service;
    /// a native popup that opens over it closes it; when it closes, what else is open shows again.
    #[test]
    fn the_panels_own_menu_is_published_without_file_or_service() {
        let mut s = State::new();
        s.apply(Input::MenuOwner { present: false, initial: true });
        let out = s.apply(Input::Panel(Some((1296.0, 47.0))));
        assert_eq!(out.published.map(|p| p.text()), Some(r#"{"centre": 1296.0, "y": 47.0}"#.to_string()));
        assert_eq!(s.active(), Active { centre: 1296.0, y: 47.0 });
        let out = s.apply(Input::Set(rows(&[&popup_row(1000.0, 47, 200.0)])));
        assert!(out.close_panel_menu && !out.close_own_menu, "a native popup opened: the panel closes its own menu");
        assert_eq!(out.published, None, "until it has closed, the panel's menu is what is shown");
        let out = s.apply(Input::Panel(None));
        assert_eq!(out.published.map(|p| p.text()), Some(r#"{"centre": 1100.0, "y": 47}"#.to_string()), "closed: the native one is shown");
        let out = s.apply(Input::Set("[]".into()));
        assert_eq!(out.published, Some(Published::NONE));
        assert!(!s.apply(Input::Set(rows(&[&popup_row(1000.0, 47, 200.0)]))).close_panel_menu, "nothing of the panel's is open");
    }

    // parity: G2-015, G2-017 (the instant between create and write; an unreadable path: no centre, but the file exists)
    #[test]
    fn an_empty_or_unreadable_file_gives_no_centre_but_still_exists() {
        let mut s = live_menu();
        s.apply(Input::Own(OwnFile::Text(String::new())));
        assert_eq!(s.active(), Active::NONE);
        assert!(s.own_file_exists());
        s.apply(Input::Own(OwnFile::Unreadable));
        assert!(s.own_file_exists());
        assert_eq!(s.active(), Active::NONE);
    }

    // parity: G2-018 (a missing centre takes BOTH values from the native popup, the file's y is dropped)
    #[test]
    fn a_file_without_centre_but_with_y_loses_y_to_the_native_popup() {
        let mut s = live_menu();
        s.apply(Input::Own(OwnFile::Text("-1 47".into())));
        assert_eq!(s.published().text(), r#"{"centre": null, "y": 47.0}"#);
        s.apply(Input::Set(rows(&[&popup_row(1000.0, 33, 200.0)])));
        assert_eq!(s.published().text(), r#"{"centre": 1100.0, "y": 33}"#);
    }

    // parity: G2-023, G2-031, G2-032 (Close only on the transition none -> native, only when the file exists; this publish still shows the own menu)
    #[test]
    fn a_native_popup_closes_the_own_menu_once_and_the_own_menu_wins_that_publish() {
        let mut s = live_menu();
        s.apply(Input::Own(OwnFile::Text("2200.0 47.0".into())));
        let first = s.apply(Input::Set(rows(&[&popup_row(1000.0, 47, 200.0)])));
        assert!(first.close_own_menu, "native appeared while the file exists");
        assert_eq!(first.published, None, "the file still wins: the text did not change");
        assert_eq!(s.active().centre, 2200.0);
        let again = s.apply(Input::Set(rows(&[&popup_row(1010.0, 47, 200.0)])));
        assert!(!again.close_own_menu, "native -> native is not a transition");
        // the menu closes (menud unlinks the file): the native centre appears
        let out = s.apply(Input::Own(OwnFile::Missing));
        assert_eq!(out.published.map(|p| p.active().centre), Some(1110.0));
        // native popup with no own menu: no Close
        let mut t = live_menu();
        assert!(!t.apply(Input::Set(rows(&[&popup_row(1000.0, 47, 200.0)]))).close_own_menu);
    }

    // BENCH menud-loss at unit level: the menu service leaves with a stale file; nothing is open, the underline source is clear
    #[test]
    fn the_menu_service_leaving_clears_the_stale_file() {
        let mut s = live_menu();
        s.apply(Input::Own(OwnFile::Text("2200.0 47.0".into())));
        assert_eq!(s.active().centre, 2200.0);
        let out = s.apply(Input::MenuOwner { present: false, initial: false });
        assert_eq!(out.published, Some(Published::NONE), "the open menu is gone with its service");
        assert_eq!(s.active(), Active::NONE);
        // the service comes back: the stale file is not believed until a change of the file is seen
        let out = s.apply(Input::MenuOwner { present: true, initial: false });
        assert_eq!(out.published, None);
        assert_eq!(s.active(), Active::NONE, "stale file ignored");
        let out = s.apply(Input::Own(OwnFile::Text("1800.0 47.0".into())));
        assert_eq!(out.published.map(|p| p.active().centre), Some(1800.0), "a new open is believed");
    }

    // the explicit start reset: no owner at start = nothing is open, whatever file is lying around; an owner at start = the file is current
    #[test]
    fn start_state_follows_the_menu_service() {
        let mut s = State::new();
        s.apply(Input::MenuOwner { present: false, initial: true });
        s.apply(Input::Own(OwnFile::Text("2200.0 47.0".into())));
        assert_eq!(s.active(), Active::NONE, "a stale file of a crashed service");
        let mut t = State::new();
        t.apply(Input::MenuOwner { present: true, initial: true });
        t.apply(Input::Own(OwnFile::Text("2200.0 47.0".into())));
        assert_eq!(t.active().centre, 2200.0, "a menu that is really open when the panel starts");
        // the opposite arrival order of the two start facts
        let mut u = State::new();
        u.apply(Input::Own(OwnFile::Text("2200.0 47.0".into())));
        u.apply(Input::MenuOwner { present: true, initial: true });
        assert_eq!(u.active().centre, 2200.0);
    }

    // The owner's panel at dpr 1.4, 2057 logical px wide (oracle/geom-owner/geom-tables.txt, "pictures ... per slot": the `art` image of every
    // popup kind, panel-window-local logical px = `underlineItem`). The popup kinds only, in panel order.
    const OWNER: [(&str, f64, f64); 8] = [
        ("telegram", 1263.79, 32.14),
        ("wifi", 1408.07, 37.14),
        ("ping", 1450.00, 33.57),
        ("weather", 1491.79, 65.71),
        ("battery", 1543.79, 61.43),
        ("audio", 1612.79, 61.43),
        ("date", 1741.79, 167.86),
        ("clock", 1917.79, 86.43),
    ];

    fn owner_spans() -> Vec<Option<Rect>> {
        let mut v: Vec<Option<Rect>> = OWNER.iter().map(|(_, x, w)| Some(Rect { x: *x, y: 8.0, w: *w, h: 31.43 })).collect();
        // cpu (no popup) sits between telegram and wifi in the panel: it never has a span
        v.insert(1, None);
        v
    }

    fn index_of(name: &str) -> usize {
        // area order of `owner_spans`: telegram, cpu, wifi, ping, weather, battery, audio, date, clock
        ["telegram", "cpu", "wifi", "ping", "weather", "battery", "audio", "date", "clock"].iter().position(|n| *n == name).unwrap()
    }

    fn v0() -> PanelGeometry {
        PanelGeometry { origin: (0.0, 0.0), output_y: 0.0, output_height: 1286.0 }
    }

    fn v1() -> PanelGeometry {
        PanelGeometry { origin: (2057.0, 0.0), output_y: 0.0, output_height: 1286.0 }
    }

    // parity: IND-011 (range = picture span +- 4 in global logical px, edges inclusive; no tray term)
    #[test]
    fn the_underline_range_is_the_picture_plus_four_each_side() {
        let a = |c: f64| Active { centre: c, y: 47.0 };
        let spans = owner_spans();
        let audio = index_of("audio");
        assert_eq!(underline_target(a(1643.5), &v0(), &spans), Some(audio), "its own centre");
        // date picture 1741.79 .. 1909.65 (no neighbour range reaches it): range 1737.79 .. 1913.65
        let date = index_of("date");
        let (left, right) = (1741.79 - 4.0, 1741.79 + 167.86 + 4.0);
        assert_eq!(underline_target(a(left), &v0(), &spans), Some(date), "left edge, inclusive");
        assert_eq!(underline_target(a(right), &v0(), &spans), Some(date), "right edge, inclusive");
        assert_eq!(underline_target(a(left - 0.01), &v0(), &spans), None, "just left of the range");
        assert_eq!(underline_target(a(right + 0.01), &v0(), &spans), None, "just right of the range");
        // telegram: 1263.79 .. 1295.93, range 1259.79 .. 1299.93; cpu (no popup) is never a target even where its picture is
        assert_eq!(underline_target(a(1280.0), &v0(), &spans), Some(index_of("telegram")));
        assert_eq!(underline_target(a(1300.0), &v0(), &spans), None, "over the cpu picture (1303.79..1329.5): no popup kind there");
        assert_eq!(underline_target(a(1300.0), &v0(), &[None, None]), None);
        // the centre of every own menu is the centre of its picture, rounded (`popupAnchor`: the compact item's middle shifted by the same
        // offset the picture is centred with, `Math.round`): inside its own range
        for (name, x, w) in OWNER {
            assert_eq!(underline_target(a((x + w / 2.0).round()), &v0(), &spans), Some(index_of(name)), "{name}");
        }
    }

    // M-2481: the original lit EVERY indicator whose range held the centre; the Rust seam holds one underline per panel and takes the
    // first. Where two ranges overlap in the owner's geometry (only a centre inside the overlap shows it; own menus anchor at the item
    // centre, which never lies in a neighbour's range):
    #[test]
    fn overlapping_ranges_of_the_owner_geometry_are_listed() {
        let spans = owner_spans();
        let mut pairs = Vec::new();
        for i in 0..spans.len() {
            for j in i + 1..spans.len() {
                if let (Some(a), Some(b)) = (spans[i], spans[j]) {
                    let (lo, hi) = ((b.x - 4.0).max(a.x - 4.0), (a.x + a.w + 4.0).min(b.x + b.w + 4.0));
                    if lo <= hi {
                        pairs.push(format!("{}/{} {:.2}..{:.2}", OWNER.iter().find(|o| index_of(o.0) == i).map_or("?", |o| o.0), OWNER.iter().find(|o| index_of(o.0) == j).map_or("?", |o| o.0), lo, hi));
                    }
                }
            }
        }
        assert_eq!(pairs, vec!["wifi/ping 1446.00..1449.21", "weather/battery 1539.79..1561.50", "battery/audio 1608.79..1609.22"]);
        // no item's own menu centre (the picture's centre, `popupAnchor`) lies in a neighbour's range: the pairs never show for own menus
        for (name, x, w) in OWNER {
            let c = (x + w / 2.0).round();
            let lit: Vec<&str> = OWNER.iter().filter(|(n, ..)| popup_open(Active { centre: c, y: 47.0 }, &v0(), &spans[index_of(n)].unwrap())).map(|o| o.0).collect();
            assert_eq!(lit, vec![name], "{name}");
        }
    }

    // parity: IND-009 (centre < 0 = no underline), IND-008's twin for the other kinds
    #[test]
    fn no_centre_means_no_underline() {
        assert_eq!(underline_target(Active::NONE, &v0(), &owner_spans()), None);
        assert_eq!(underline_target(Active { centre: -0.5, y: 47.0 }, &v0(), &owner_spans()), None);
    }

    // parity: IND-010 (a popup on another output does not light this output's panel)
    #[test]
    fn a_popup_on_the_other_output_does_not_light_this_panel() {
        let spans = owner_spans();
        let clock = index_of("clock");
        // output 1 is right of output 0 (2057 logical px wide): its clock picture sits at 2057 + 1917.79 .. 2057 + 2004.22
        let on_v1 = Active { centre: 2057.0 + 1961.0, y: 47.0 };
        assert_eq!(underline_target(on_v1, &v1(), &spans), Some(clock));
        assert_eq!(underline_target(on_v1, &v0(), &spans), None, "x is outside output 0's items anyway");
        // two outputs stacked: the same x range, the y decides
        let above = PanelGeometry { origin: (0.0, 0.0), output_y: 0.0, output_height: 1286.0 };
        let below = PanelGeometry { origin: (0.0, 1286.0), output_y: 1286.0, output_height: 1286.0 };
        let audio = index_of("audio");
        let popup_below = Active { centre: 1644.0, y: 1286.0 + 47.0 };
        assert_eq!(underline_target(popup_below, &above, &spans), None);
        assert_eq!(underline_target(popup_below, &below, &spans), Some(audio), "same x range on the lower output: it lights there");
        // the y bounds are inclusive and a y of -1 (unknown) skips the check
        assert_eq!(underline_target(Active { centre: 1644.0, y: 1286.0 }, &above, &spans), Some(audio));
        assert_eq!(underline_target(Active { centre: 1644.0, y: -1.0 }, &below, &spans), Some(audio));
    }

    // INP-029: setJson of the published text (null -> -1)
    #[test]
    fn the_indicators_read_null_as_minus_one() {
        assert_eq!(Published::NONE.active(), Active::NONE);
        assert_eq!(Published { centre: Some(Num::Float(1656.0)), y: Some(Num::Int(47)) }.active(), Active { centre: 1656.0, y: 47.0 });
    }

    // F-S3-1: Handle::publish and Handle::close_own_menu offload blocking D-Bus writes to the worker channel
    #[test]
    fn handle_offloads_publish_and_close_to_channel() {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared { json: Mutex::new(Published::NONE.text()) });
        let handle = Handle { shared: shared.clone(), tx };

        assert_eq!(*locked(&shared.json), Published::NONE.text());

        let published = Published { centre: Some(Num::Float(500.0)), y: Some(Num::Int(30)) };
        handle.publish(&published);
        assert_eq!(*locked(&shared.json), published.text());

        let ev = rx.try_recv().expect("publish event");
        assert!(matches!(ev, Event::Publish));

        handle.close_own_menu();
        let ev = rx.try_recv().expect("close event");
        assert!(matches!(ev, Event::CloseOwnMenu));

        assert!(rx.try_recv().is_err());
    }

    struct Daemon {
        child: std::process::Child,
        address: String,
    }

    impl Daemon {
        fn start() -> Option<Daemon> {
            use std::io::{BufRead, BufReader};
            use std::process::{Command, Stdio};
            let mut child = Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address", "--address=unix:tmpdir=/tmp"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            let mut line = String::new();
            BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
            if line.trim().is_empty() {
                let _ = child.wait();
                return None;
            }
            Some(Daemon { child, address: line.trim().to_string() })
        }
    }

    impl Drop for Daemon {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    struct MenuService {
        closed: Arc<Mutex<bool>>,
    }

    #[zbus::interface(name = "org.sky.Menu")]
    impl MenuService {
        fn close(&self) {
            *self.closed.lock().unwrap() = true;
        }
    }

    #[test]
    fn worker_publishes_state_and_closes_menu_on_bus() {
        let Some(daemon) = Daemon::start() else {
            eprintln!("skipped: dbus-daemon not available");
            return;
        };

        let menu_closed = Arc::new(Mutex::new(false));
        let menu_conn = crate::dbus::connect(&daemon.address.parse().unwrap()).unwrap();
        menu_conn
            .object_server()
            .at(MENU_PATH, MenuService { closed: menu_closed.clone() })
            .unwrap();
        menu_conn.request_name_with_flags(MENU_NAME, empty_of()).unwrap();

        let client_conn = crate::dbus::connect(&daemon.address.parse().unwrap()).unwrap();
        let client_dbus = DBusProxy::new(&client_conn).unwrap();
        client_dbus
            .add_match_rule(rule(
                MatchRule::builder()
                    .msg_type(Type::Signal)
                    .interface("org.freedesktop.DBus.Properties")
                    .unwrap()
                    .member("PropertiesChanged")
                    .unwrap()
                    .path(ITEM_PATH)
                    .unwrap(),
            ))
            .unwrap();
        let mut client_stream = MessageIterator::from(&client_conn);

        let temp_dir = std::env::temp_dir().join(format!("popup-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&temp_dir);
        let config = Config { runtime_dir: temp_dir.clone() };

        let (emit_tx, _emit_rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |inp| {
            let _ = emit_tx.send(inp);
        });

        let addr = daemon.address.clone();
        let handle = spawn_with(move || crate::dbus::connect(&addr.parse().unwrap()), config, emit).unwrap();

        // The worker should announce initial state
        let mut initial_announced = false;
        for msg in &mut client_stream {
            let msg = msg.unwrap();
            if msg.header().message_type() == Type::Signal {
                initial_announced = true;
                break;
            }
        }
        assert!(initial_announced);

        // Calling handle.publish from caller thread
        let pub_state = Published { centre: Some(Num::Float(456.0)), y: Some(Num::Int(22)) };
        handle.publish(&pub_state);

        let mut signal_text = None;
        for msg in &mut client_stream {
            let msg = msg.unwrap();
            if msg.header().message_type() == Type::Signal {
                let body = msg.body();
                let (_iface, changed, _invalidated) = body.deserialize::<(&str, HashMap<String, ZValue<'_>>, Vec<&str>)>().unwrap();
                if let Some(ZValue::Str(s)) = changed.get("Json") {
                    signal_text = Some(s.to_string());
                    break;
                }
            }
        }
        assert_eq!(signal_text.as_deref(), Some(pub_state.text().as_str()));

        // Calling handle.close_own_menu
        handle.close_own_menu();
        for _ in 0..50 {
            if *menu_closed.lock().unwrap() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(*menu_closed.lock().unwrap(), "Menu.Close was called via worker thread");

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn worker_republishes_state_after_bus_loss() {
        let Some(first) = Daemon::start() else {
            eprintln!("skipped: dbus-daemon not available");
            return;
        };
        let first_client = crate::dbus::connect(&first.address.parse().unwrap()).unwrap();
        let first_dbus = DBusProxy::new(&first_client).unwrap();
        let signal_rule = rule(
            MatchRule::builder()
                .msg_type(Type::Signal)
                .interface("org.freedesktop.DBus.Properties")
                .unwrap()
                .member("PropertiesChanged")
                .unwrap()
                .path(ITEM_PATH)
                .unwrap(),
        );
        first_dbus.add_match_rule(signal_rule.clone()).unwrap();
        let mut first_stream = MessageIterator::from(&first_client);

        let temp_dir = std::env::temp_dir().join(format!("popup-reconnect-test-{}", std::process::id()));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let address = Arc::new(Mutex::new(first.address.clone()));
        let next_address = address.clone();
        let (emit_tx, _emit_rx) = mpsc::channel();
        let emit: Emit = Arc::new(move |input| {
            let _ = emit_tx.send(input);
        });
        let config = Config { runtime_dir: temp_dir.clone() };
        let handle = spawn_with(
            move || crate::dbus::connect(&locked(&next_address).parse().unwrap()),
            config,
            emit,
        )
        .unwrap();
        let published = Published { centre: Some(Num::Float(456.0)), y: Some(Num::Int(22)) };
        handle.publish(&published);
        let mut first_published = false;
        for msg in &mut first_stream {
            let msg = msg.unwrap();
            if let Ok((_iface, changed, _invalidated)) = msg.body().deserialize::<(&str, HashMap<String, ZValue<'_>>, Vec<&str>)>()
                && matches!(changed.get("Json"), Some(ZValue::Str(s)) if s.as_str() == published.text())
            {
                first_published = true;
                break;
            }
        }
        assert!(first_published, "the first connection announces the published state");

        let second = Daemon::start().expect("second test bus");
        let second_client = crate::dbus::connect(&second.address.parse().unwrap()).unwrap();
        let second_dbus = DBusProxy::new(&second_client).unwrap();
        second_dbus.add_match_rule(signal_rule).unwrap();
        let mut second_stream = MessageIterator::from(&second_client);
        *locked(&address) = second.address.clone();
        drop(first);

        let mut republished = false;
        for msg in &mut second_stream {
            let msg = msg.unwrap();
            if let Ok((_iface, changed, _invalidated)) = msg.body().deserialize::<(&str, HashMap<String, ZValue<'_>>, Vec<&str>)>()
                && matches!(changed.get("Json"), Some(ZValue::Str(s)) if s.as_str() == published.text())
            {
                republished = true;
                break;
            }
        }
        assert!(republished, "the new connection announces the current state");
        let item = zbus::blocking::Proxy::new(&second_client, NAME, ITEM_PATH, ITEM_IFACE).unwrap();
        assert_eq!(item.get_property::<String>("Json").unwrap(), published.text());
        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
