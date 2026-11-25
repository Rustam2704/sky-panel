//! The stock applet host (plan step 5.4, decision V2; inventory LIF-008, WIN-011, ITM-002): keeps one stock `org.kde.plasma.kickoff` applet
//! in the DESKTOP containment of every output, so that the Meta key and the apple click keep opening the launcher after the panel
//! containments (which held the kickoff in the original) are gone. Only the public scripting interface of plasmashell is used,
//! `org.kde.PlasmaShell.evaluateScript` (no private API, no config-file edits).
//! It also keeps one notifications and one clipboard applet per output (N1 11.11, P143), in the SERVICE PANEL of that output: a panel
//! containment of the own type `org.sky.svc` (`desktop-hosts/spectre/share/plasma/plasmoids/org.sky.svc`), about 10 x 2 px in the bottom
//! right corner, no frame, no reserved space, its applets transparent and out of reach of the pointer (P125, owner 10.11 and 11.11: "one
//! transparent non-clickable pixel"; the stock desktop keeps its file icons). The notification centre and the clipboard history open
//! from that corner. Why a panel: on the stock desktop an applet's container is at least 64 x 64 px (`AppletsLayout.minimumItemWidth`
//! = 3 grid units, rounded up to the 16 px cells), draws the applet's icon and takes its clicks; a panel view is the other stock home
//! of an applet, and stock Plasma keeps these two in a panel (the system tray). The same panel keeps the stock device notifier
//! (`org.kde.plasma.devicenotifier`, "Disks & Devices", setup-83 DEV): in the stock panel it was a system tray item, the only place that
//! offers "mount and open" and "safely remove" for a plugged stick (kded `devicenotifications` only tells, without actions). Its popup
//! opens by itself when a device is added (its own `popupOnNewDevice`, default on, `devicenotifier/qml/main.qml` `onLastUdiChanged`),
//! from the same corner as the other two; it has no global key of its own (stock gives it none). The first two are
//! what starts plasmashell's services: the notification server (`org.freedesktop.Notifications`) is created by the applet's QML
//! (`NotificationsModel::NotificationsModel()` calls `Server::self().init()`, libnotificationmanager/notificationsmodel.cpp:47) and
//! Klipper by the clipboard applet's (`Klipper::self()`, klipper/declarative/klipperinterface.cpp:12). plasmashell creates an applet's
//! QML only for a containment that has a view, that is, whose screen is connected (libplasma containmentview.cpp:125,
//! containmentitem.cpp:81). An applet in the containment of an unplugged output is in the config and starts nothing: measured 11.11,
//! both applets lived in the containment of DP-1 (added there 10.11), plasmashell started with eDP-1 alone, and the bus had neither a
//! notification server nor Klipper. So "present" means present in the containments of THIS output, for every applet.
//!
//! # Why a host at all
//! `ShellCorona::activateLauncherMenu(screen)` (plasma-workspace `shell/shellcorona.cpp:2958-2985`, tag v6.8.2) walks the containments of
//! plasmashell and activates the first applet whose plugin says `X-Plasma-Provides=org.kde.plasma.launchermenu`. KGlobalAccel's action
//! `activate application launcher` (Meta, Alt+F1) ends there; so does `invokeShortcut` from the apple (`dbus::kglobalaccel`).
//! The popup is the applet's own, so it needs an applet that lives in some containment of plasmashell.
//!
//! # Does every output need a host? (source + bench `kickoff-host`, work/2026-11-04-panel-rust/50-done-5-4.md)
//! Sorting rule (`shellcorona.cpp:2967-2979`): containments of the active output first, panels before desktops, then by id. With one
//! host only, Meta on the other output still opens the launcher, but on the host's output (the active output has no applet, the loop
//! falls through to the next containment). The popup follows its applet, so the popup appears under the apple of the WRONG
//! output. One host per output is what makes the popup appear on the output the pointer is on, as the original did. The comparator
//! is not a strict weak ordering when containments of other outputs are present (off-screen vs on-screen desktops fall to the id
//! comparison): the bench measured the pick with one host per output, see the done file.
//!
//! # When it runs
//! At panel start (every output the compositor announced) and when an output is added (`add_panel`/`refresh_name` of the app), plus
//! when plasmashell itself appears on the bus (it may start after the panel; this is the same "start" seen from the other side). No
//! timer: the worker thread sleeps on a channel; the second thread sleeps on `NameOwnerChanged`. The available rect follows the output:
//! every change of its logical geometry (move, rescale, mode) re-declares it (review R-14), de-duplicated by (name, rect).
//! Each applet is probed before an add. For kickoff, the host declares the panel's available rect (the strut) before adding it.
//! Declaring the strut before adding the applet ensures a fresh plasmashell lays the applet into a desktop grid that already knows the bar, preventing the popup from opening one 16 px grid row too high (P109).
//!
//! # What it never does
//! It reads `panels()` (to see a kickoff that still lives in a Sky panel containment during the migration). The launcher is written to
//! `desktops()` only: `addWidget` into the desktop containment of the output. The service applets are written to the service panel
//! of the output only, which the host creates when the output has none. It never removes anything, never touches any other panel
//! containment, and never adds an applet already present (the launcher: in the containments of that output; a service applet: in the
//! service panel of that output).

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use zbus::blocking::{Connection, fdo::DBusProxy};
use zbus::message::Type;
use zbus::MatchRule;

use crate::log;

pub const SERVICE: &str = "org.kde.plasmashell";
pub const PATH: &str = "/PlasmaShell";
pub const IFACE: &str = "org.kde.PlasmaShell";
pub const KICKOFF_PLUGIN: &str = "org.kde.plasma.kickoff";
const NOTIFICATIONS_PLUGIN: &str = "org.kde.plasma.notifications";
const CLIPBOARD_PLUGIN: &str = "org.kde.plasma.clipboard";
const DEVICENOTIFIER_PLUGIN: &str = "org.kde.plasma.devicenotifier";
/// The own panel containment of the service applets (a QML package, the host demands QML: it places the applet items and lets nothing
/// be seen or clicked). Installed with the share of the host; [`ENSURE_SERVICE_JS`] names it as a literal.
pub const SERVICE_PANEL_PLUGIN: &str = "org.sky.svc";
const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";

/// Where an applet goes inside the desktop containment of its output. Every applet is kept once per output; only the place differs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Placement {
    /// at the lever rect ([`LEVER_X`]..), the available rect declared first: the launcher, whose popup is anchored on the applet
    Lever,
    /// in the service panel of the output ([`SERVICE_PANEL_PLUGIN`]): the applets kept for the services they start
    ServicePanel,
}

#[derive(Clone, Copy, Debug)]
struct Applet {
    plugin: &'static str,
    placement: Placement,
    /// the global key that opens the applet's popup, "" for none (a service applet's only: its own stock action `activate widget N`)
    key: &'static str,
}

const APPLETS: [Applet; 4] = [
    Applet { plugin: KICKOFF_PLUGIN, placement: Placement::Lever, key: "" },
    // Meta+N opens the notification centre (owner 12.11); the clipboard history has Klipper's own Meta+V
    Applet { plugin: NOTIFICATIONS_PLUGIN, placement: Placement::ServicePanel, key: "Meta+N" },
    Applet { plugin: CLIPBOARD_PLUGIN, placement: Placement::ServicePanel, key: "" },
    // opens by itself on a new device; stock has no default key for it, the owner chooses one (setup-83 DEV report)
    Applet { plugin: DEVICENOTIFIER_PLUGIN, placement: Placement::ServicePanel, key: "" },
];

/// The service applets: every applet of [`APPLETS`] after the launcher.
const SERVICE_APPLETS: usize = APPLETS.len() - 1;

/// Request of `Containment.addWidget(plugin, x, y, w, h)` (containment-item px = logical px of the output). The desktop layout puts the
/// applet CONTAINER at `16 * round(y / 16)` (cell grid, `GridLayoutManager::cellBasedGeometry`, cell = `iconSizes.small` = 16) below the
/// top of its layout area; the applet item (the popup's anchor) lies `p` px lower inside the container (top margin of the theme's
/// `widgets/background`; 0 with the transparent one of the sky theme, see below). `LEVER_Y = 512` is the row 32 of that grid.
pub const LEVER_X: i32 = 14;
pub const LEVER_Y: i32 = 512;
pub const LEVER_W: i32 = 39;
pub const LEVER_H: i32 = 39;

/// P59 (launcher popup +3 px): the top of the available screen rect the panel declares to plasmashell for each output, in px below the
/// top of the output. The popup of an applet in a desktop containment sits ABOVE the applet (`CompactApplet.qml:183-199`,
/// `Plasmoid.location` = Floating), its bottom edge on the applet's top (`popupplasmawindow.cpp:135-184`, margin 0). So
/// `popup top = STRUT_TOP + 16 * row + p - H`, H = height of the popup window (content 487 + the dialog theme's margins). Parity needs
/// `top = 47` (the original's popup under the panel). Measured in the bench (`kickoff-lever`, `kickoff-look2`):
/// * stock theme (p = 14, H = 523): `STRUT_TOP = 47` (the bar's own zone, [`crate::geometry::EXCLUSIVE_ZONE`]) gives tops 34, 50, 66: +3 px
///   (P59); `STRUT_TOP = 44` gives 47 exactly on both outputs (scales 1.0 and 1.4);
/// * sky theme + the transparent `widgets/background.svg` of `work/2026-11-04-panel-rust/50-done-5-4-assets/` (p = 0, H = 508): 43.
///
/// The value is therefore a measured alignment constant of the owner's theme, not a law: it is `47 + H - p` modulo the 16 px grid. The bench
/// scenario `kickoff-host` asserts the popup position (origin + (0, 47) +-1) with the sky theme, so a theme change that moves H or p fails
/// there instead of silently moving the popup. The rect is declared through plasmashell's public `/StrutManager` (`strutmanager.cpp`,
/// intersected with plasmashell's own rect, so it can only shrink the area); it also makes desktop widgets avoid the Rust bar, which the
/// original got from its panel containment. The declaration belongs to the panel's bus connection: plasmashell drops it when the panel
/// exits (`QDBusServiceWatcher`, strutmanager.cpp:29-38).
pub const STRUT_TOP: i32 = 43;
pub const STRUT_PATH: &str = "/StrutManager";
pub const STRUT_IFACE: &str = "org.kde.PlasmaShell.StrutManager";

/// What the host is made of besides the constants: the blank icon the original kickoff had (`General/icon` of the panel applet in
/// `plasma-org.kde.plasma.desktop-appletsrc`), so that the applet draws nothing on the desktop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// absolute path of `blank.svg`
    pub icon: String,
}

impl Config {
    /// `$SKY_DESKTOP_SHARE/plasma/blank.svg`, else the installed copy `~/.local/share/sky-desktop/plasma/blank.svg` (as every item finds its files).
    pub fn from_env(env: &dyn Fn(&str) -> Option<String>) -> Config {
        let share = match env("SKY_DESKTOP_SHARE").filter(|s| !s.is_empty()) {
            Some(s) => s,
            None => format!("{}/.local/share/sky-desktop", env("HOME").unwrap_or_default()),
        };
        Config { icon: format!("{share}/plasma/blank.svg") }
    }
}

/// Reusable script fragment defining
/// `skyEnsureKickoff(name, x, y, w, h, icon, add)`.
/// Each call prints ONE line, `<status> <sx>,<sy>,<sw>,<sh>`, where the numbers are the screen geometry
/// (global logical px) as plasmashell has it and `<status>` is
/// * `no-screen`  plasmashell does not know a screen of that connector name (yet): nothing was done;
/// * `no-desktop` the screen exists, but it has no desktop containment (yet): nothing was done;
/// * `present`    a kickoff already lives in a containment (desktop OR panel) of that screen: nothing was done;
/// * `absent`     the screen and its desktop exist, no kickoff yet, nothing added;
/// * `added`      a kickoff was added to the desktop containment of that screen and given the blank `icon` (a desktop applet draws its
///   icon: the default one would show on the wallpaper; the frame is the theme's business, see [`STRUT_TOP`]).
///
/// Idempotent by construction (the `present` test comes first); it reads `panels()` and never writes to them. The kickoff counts as
/// present only in the containments of the named output (the containment of an unplugged output has no view: its applets do not run). A caller can append
/// `skyEnsureKickoff("<connector>", LEVER_X, LEVER_Y, LEVER_W, LEVER_H, "<blank.svg>");` per output (the numbers are the constants
/// above; the panel must declare [`STRUT_TOP`] for the placement to be exact).
pub const ENSURE_KICKOFF_JS: &str = r#"
function skyEnsureKickoff(name, x, y, w, h, icon, add) {
    if (add === undefined) { add = true; }
    var plugin = "org.kde.plasma.kickoff";
    var idx = screenForConnector(name);
    if (idx < 0) { print("no-screen 0,0,0,0"); return; }
    var g = screenGeometry(idx);
    var geom = g.x + "," + g.y + "," + g.width + "," + g.height;
    var all = desktops().concat(panels());
    var desktop = null;
    var have = 0;
    for (var i = 0; i < all.length; ++i) {
        var c = all[i];
        if (c.screen !== idx) { continue; }
        have += c.widgets(plugin).length;
    }
    var ds = desktops();
    for (var j = 0; j < ds.length; ++j) {
        if (ds[j].screen === idx) { desktop = ds[j]; break; }
    }
    if (have > 0) { print("present " + geom); return; }
    if (desktop === null) { print("no-desktop " + geom); return; }
    if (!add) { print("absent " + geom); return; }
    var widget = desktop.addWidget(plugin, x, y, w, h);
    widget.currentConfigGroup = ["General"];
    widget.writeConfig("icon", icon);
    widget.reloadConfig();
    print("added " + geom);
}
"#;

/// The script fragment of the service applets: defines `skyEnsureService(name, plugin, add, key)`, which prints one line of the same form
/// as [`ENSURE_KICKOFF_JS`]:
/// * `no-screen`  plasmashell does not know a screen of that connector name (yet): nothing was done;
/// * `present`    the service panel of that screen has the applet: nothing was done;
/// * `absent`     it has not (or the screen has no service panel), nothing added;
/// * `no-package` the screen has no service panel and plasmashell does not know the `org.sky.svc` package: nothing was done (a panel
///   of an unknown type would be a broken one);
/// * `added`      the applet was added to the service panel of that screen; the panel was created first when the screen had none.
///
/// The panel as it is created (measured in the bench, scenario `probe-svc-panel`, scale 1.4): bottom edge, right end, custom length
/// 10 (the least `PanelView` takes, `MINSIZE`), height 1 asked (the view makes it 2), `windowsgobelow` = no reserved space
/// (`setExclusiveZone(-1)`, panelview.cpp), not floating. An applet of the same plugin elsewhere (on the desktop) does not count: only
/// the service panel hides it. Idempotent (the `present` test comes first); the only containment it writes to is the service panel.
///
/// `key` ("" = none) is the applet's global key (`Widget.globalShortcut`, the stock action `activate widget N` of plasmashell). A key
/// has one owner: the applet of the first screen (index 0, the primary one), as the stock system tray's applet has it; the same
/// applet of every other service panel is cleared first, so the result does not depend on which output is ensured first or on
/// which screen was the first one before. Written only when it differs.
pub const ENSURE_SERVICE_JS: &str = r#"
function skyServiceKey(idx, plugin, widget, key) {
    if (key === "") { return; }
    var ps = panels();
    for (var i = 0; i < ps.length; ++i) {
        if (ps[i].type !== "org.sky.svc" || ps[i].screen === 0) { continue; }
        var ws = ps[i].widgets(plugin);
        for (var j = 0; j < ws.length; ++j) {
            if (ws[j].globalShortcut !== "") { ws[j].globalShortcut = ""; }
        }
    }
    if (idx === 0 && widget.globalShortcut !== key) { widget.globalShortcut = key; }
}
function skyEnsureService(name, plugin, add, key) {
    var idx = screenForConnector(name);
    if (idx < 0) { print("no-screen 0,0,0,0"); return; }
    var g = screenGeometry(idx);
    var geom = g.x + "," + g.y + "," + g.width + "," + g.height;
    var host = null;
    var ps = panels();
    for (var i = 0; i < ps.length; ++i) {
        if (ps[i].screen === idx && ps[i].type === "org.sky.svc") { host = ps[i]; break; }
    }
    if (host !== null && host.widgets(plugin).length > 0) {
        skyServiceKey(idx, plugin, host.widgets(plugin)[0], key);
        print("present " + geom);
        return;
    }
    if (!add) { print("absent " + geom); return; }
    if (host === null) {
        if (knownPanelTypes.indexOf("org.sky.svc") < 0) { print("no-package " + geom); return; }
        host = new Panel("org.sky.svc");
        host.screen = idx;
        host.location = "bottom";
        host.hiding = "windowsgobelow";
        host.floating = false;
        host.lengthMode = "custom";
        host.alignment = "right";
        host.offset = 0;
        host.minimumLength = 10;
        host.maximumLength = 10;
        host.height = 1;
    }
    skyServiceKey(idx, plugin, host.addWidget(plugin), key);
    print("added " + geom);
}
"#;

/// The whole script for one output: the fragment and the call. `screen` and `icon` are quoted for JS string literals.
pub fn ensure_kickoff_script(screen: &str, icon: &str, add: bool) -> String {
    format!("{ENSURE_KICKOFF_JS}\nskyEnsureKickoff({}, {LEVER_X}, {LEVER_Y}, {LEVER_W}, {LEVER_H}, {}, {add});\n", js_string(screen), js_string(icon))
}

/// The whole script of one service applet for one output.
pub fn ensure_service_script(screen: &str, plugin: &str, add: bool, key: &str) -> String {
    format!("{ENSURE_SERVICE_JS}\nskyEnsureService({}, {}, {add}, {});\n", js_string(screen), js_string(plugin), js_string(key))
}

fn ensure_applet_script(applet: Applet, screen: &str, icon: &str, add: bool) -> String {
    match applet.placement {
        Placement::Lever => ensure_kickoff_script(screen, icon, add),
        Placement::ServicePanel => ensure_service_script(screen, applet.plugin, add, applet.key),
    }
}

/// A JS double-quoted string literal of `s` (backslash, quote, control characters and the two line separators escaped).
pub fn js_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    NoScreen,
    NoDesktop,
    Absent,
    Present,
    Added,
    /// a service applet only: plasmashell does not know the package of the service panel
    NoPackage,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::NoScreen => "no-screen",
            Status::NoDesktop => "no-desktop",
            Status::Absent => "absent",
            Status::Present => "present",
            Status::Added => "added",
            Status::NoPackage => "no-package",
        }
    }
}

/// The one line [`ENSURE_KICKOFF_JS`] or [`ENSURE_SERVICE_JS`] prints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub status: Status,
    /// screen geometry, global logical px: x, y, width, height
    pub screen: [i32; 4],
}

/// Parse the script's reply; `None` for anything that is not exactly the documented line.
pub fn parse_outcome(reply: &str) -> Option<Outcome> {
    let line = reply.trim();
    let (word, geom) = line.split_once(' ')?;
    let status = match word {
        "no-screen" => Status::NoScreen,
        "no-desktop" => Status::NoDesktop,
        "absent" => Status::Absent,
        "present" => Status::Present,
        "added" => Status::Added,
        "no-package" => Status::NoPackage,
        _ => return None,
    };
    let mut it = geom.split(',').map(|n| n.parse::<f64>().ok().map(|v| v.round() as i32));
    let screen = [it.next()??, it.next()??, it.next()??, it.next()??];
    if it.next().is_some() {
        return None;
    }
    Some(Outcome { status, screen })
}

// ---------------------------------------------------------------------------------------------------------------------
// the decision: which outputs get an `ensure`, when
// ---------------------------------------------------------------------------------------------------------------------

/// A rect in global logical px: x, y, width, height.
pub type Rect = [i32; 4];

/// What the worker is told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// the panel has an output of this connector name (start, hotplug, a late name)
    OutputAdded(String),
    /// the logical geometry of an output the panel already announced (xdg_output: start, move, rescale, mode change); told again with
    /// the same rect it is not news
    OutputGeometry(String, Rect),
    /// the output went away; the host stays in its desktop containment (plasmashell keeps the containment for the screen)
    OutputRemoved(String),
    /// `org.kde.plasmashell` has an owner on the bus
    ShellUp,
    ShellDown,
    /// plasmashell's desktop window of this output appeared in KWin (reported by the KWin script `sky-desktop-ready` over
    /// `org.sky.KickoffHost.DesktopReady`, see `dbus::desktopready`): the screen's containment exists, so `ensure` can succeed now (R-13)
    DesktopReady(String),
}

/// What the worker must do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// run the script for this output; the rect (when the panel knows it) is what the available rect is built from, else the
    /// geometry plasmashell reports
    Ensure(String, Option<Rect>),
    /// plasmashell knows the screen: only the available rect changes (no script)
    Declare(String, Rect),
}

/// One output as the host knows it.
#[derive(Debug, Default)]
struct Slot {
    /// the logical geometry the panel last reported
    rect: Option<Rect>,
    /// the screen rect the available rect was last successfully built from, in this plasmashell session
    declared: Option<Rect>,
    /// the last `ensure` found the screen in plasmashell (status other than `no-screen`)
    screen_known: bool,
    /// the last `ensure` ended in `present` / `added`: the output has its host (`no-screen`, `no-desktop` and a failed call do not)
    ensured: bool,
    /// each service applet (notifications, clipboard, device notifier) was present or added on the last attempt for this output
    service_ensured: [bool; SERVICE_APPLETS],
}

/// The state behind the decision: which outputs the panel knows, where they are, and what plasmashell was told. Pure; the worker only
/// executes the actions and reports their results through [`Host::ensured`] / [`Host::declared`].
#[derive(Debug, Default)]
pub struct Host {
    shell_up: bool,
    outputs: BTreeMap<String, Slot>,
}

impl Host {
    pub fn new() -> Host {
        Host::default()
    }

    pub fn apply(&mut self, event: Event) -> Vec<Action> {
        match event {
            Event::OutputAdded(name) => {
                // told twice (start replay + panel-add): the second is not news
                if self.outputs.contains_key(&name) {
                    return Vec::new();
                }
                self.outputs.insert(name.clone(), Slot::default());
                if self.shell_up { vec![Action::Ensure(name, None)] } else { Vec::new() }
            }
            Event::OutputGeometry(name, rect) => {
                let Some(slot) = self.outputs.get_mut(&name) else { return Vec::new() };
                slot.rect = Some(rect);
                // a move or rescale: the strut of the old geometry is stale (R-14). Only when plasmashell has the screen; an output it does
                // not know yet gets its rect from the `ensure` that finds it (`DesktopReady` says when that is, R-13)
                if self.shell_up && slot.screen_known && slot.declared != Some(rect) {
                    vec![Action::Declare(name, rect)]
                } else {
                    Vec::new()
                }
            }
            Event::OutputRemoved(name) => {
                self.outputs.remove(&name);
                Vec::new()
            }
            // the desktop window of an output appeared (R-13): an output missing any applet is asked again; an ensured one is not (idempotent);
            // an unknown name is not ours; without plasmashell on the bus the `ShellUp` that comes ensures every output anyway
            Event::DesktopReady(name) => match self.outputs.get(&name) {
                Some(slot) if self.shell_up && (!slot.ensured || !slot.service_ensured.iter().all(|ensured| *ensured)) => {
                    vec![Action::Ensure(name, slot.rect)]
                }
                _ => Vec::new(),
            },
            Event::ShellUp => {
                self.shell_up = true;
                self.forget_declarations();
                self.outputs.iter().map(|(n, s)| Action::Ensure(n.clone(), s.rect)).collect()
            }
            Event::ShellDown => {
                self.shell_up = false;
                self.forget_declarations();
                Vec::new()
            }
        }
    }

    /// A plasmashell session forgets what the old one was told (the strut belongs to the session).
    fn forget_declarations(&mut self) {
        for slot in self.outputs.values_mut() {
            slot.declared = None;
            slot.screen_known = false;
            slot.ensured = false;
            slot.service_ensured = [false; SERVICE_APPLETS];
        }
    }

    /// The result of an [`Action::Ensure`]: `None` when the call failed. A failed call changes nothing.
    pub fn ensured(&mut self, name: &str, result: Option<&Ensured>) {
        let (Some(result), Some(slot)) = (result, self.outputs.get_mut(name)) else { return };
        slot.screen_known = result.outcome.status != Status::NoScreen;
        slot.ensured = matches!(result.outcome.status, Status::Present | Status::Added);
        slot.declared = result.declared;
    }

    fn service_ensured(&mut self, name: &str, index: usize, result: Option<&Ensured>) {
        if let Some(slot) = self.outputs.get_mut(name) {
            slot.service_ensured[index] = result.is_some_and(|r| matches!(r.outcome.status, Status::Present | Status::Added));
        }
    }

    /// The result of an [`Action::Declare`]; a failed declaration is asked again by the next geometry event.
    pub fn declared(&mut self, name: &str, rect: Rect, ok: bool) {
        if let Some(slot) = self.outputs.get_mut(name) {
            slot.declared = ok.then_some(rect);
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// the bus
// ---------------------------------------------------------------------------------------------------------------------

/// What the worker needs from plasmashell; a fake in the tests.
pub trait Shell {
    /// `org.kde.PlasmaShell.evaluateScript(script)` -> the script's printed text.
    fn evaluate(&mut self, script: &str) -> Result<String, String>;
    /// `StrutManager.setAvailableScreenRect(<own bus name>, screen, rect)`, rect = x, y, width, height in global logical px.
    fn set_available_rect(&mut self, screen: &str, rect: [i32; 4]) -> Result<(), String>;
}

/// The connection of the bus listener's current session; `None` before the first and between two.
type Session = std::sync::Arc<std::sync::Mutex<Option<Connection>>>;

fn session_of(slot: &Session) -> std::sync::MutexGuard<'_, Option<Connection>> {
    slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct BusShell {
    session: Session,
}

impl BusShell {
    fn conn(&self) -> Result<Connection, String> {
        session_of(&self.session).clone().ok_or_else(|| "no session on the bus".to_string())
    }
}

impl Shell for BusShell {
    fn evaluate(&mut self, script: &str) -> Result<String, String> {
        let reply = self.conn()?.call_method(Some(SERVICE), PATH, Some(IFACE), "evaluateScript", &(script,)).map_err(|e| e.to_string())?;
        reply.body().deserialize::<String>().map_err(|e| e.to_string())
    }

    fn set_available_rect(&mut self, screen: &str, rect: [i32; 4]) -> Result<(), String> {
        let conn = self.conn()?;
        let me = conn.unique_name().map(|n| n.to_string()).ok_or("no unique name")?;
        conn.call_method(Some(SERVICE), STRUT_PATH, Some(STRUT_IFACE), "setAvailableScreenRect", &(me, screen, (rect[0], rect[1], rect[2], rect[3])))
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

/// The rect to declare for an output whose geometry plasmashell reported: the screen minus [`STRUT_TOP`] at the top.
pub fn available_rect(screen: [i32; 4]) -> [i32; 4] {
    [screen[0], screen[1] + STRUT_TOP, screen[2], (screen[3] - STRUT_TOP).max(0)]
}

/// What one `ensure` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ensured {
    pub outcome: Outcome,
    /// the screen rect the available rect was declared from; `None` when nothing was declared (unknown screen, or the call failed)
    pub declared: Option<Rect>,
}

/// Run one `ensure` and log the result (one line per call, the journal is the record). `rect` is the output's geometry as the panel
/// knows it: the available rect is built from it (it is current, and plasmashell intersects it with its own rect when it is used,
/// `strutmanager.cpp:41-50`); without it, from the geometry plasmashell printed.
pub fn ensure(shell: &mut dyn Shell, config: &Config, screen: &str, rect: Option<Rect>) -> Option<Ensured> {
    ensure_applet(shell, config, APPLETS[0], screen, rect)
}

fn ensure_applet(shell: &mut dyn Shell, config: &Config, applet: Applet, screen: &str, rect: Option<Rect>) -> Option<Ensured> {
    let event = if applet.placement == Placement::Lever { "kickoff-host" } else { "stock-applet-host" };
    let failed_event = if applet.placement == Placement::Lever { "kickoff-host-failed" } else { "stock-applet-host-failed" };
    let fields = |status: &str, strut: &str| {
        log::info(event, &[("output", screen), ("plugin", applet.plugin), ("status", status), ("strut", strut)]);
    };
    let error = |message: &str| {
        log::error(failed_event, &[("output", screen), ("plugin", applet.plugin), ("error", message)]);
    };
    let reply = match shell.evaluate(&ensure_applet_script(applet, screen, &config.icon, false)) {
        Ok(r) => r,
        Err(e) => {
            error(&e);
            return None;
        }
    };
    let probe = match parse_outcome(&reply) {
        Some(o) => o,
        None => {
            error(&format!("unexpected reply {reply:?}"));
            return None;
        }
    };
    if probe.status == Status::NoScreen {
        fields(probe.status.as_str(), "-");
        return Some(Ensured { outcome: probe, declared: None });
    }
    let declared = if applet.placement == Placement::Lever {
        let from = rect.unwrap_or(probe.screen);
        if let Err(e) = shell.set_available_rect(screen, available_rect(from)) {
            fields(probe.status.as_str(), &format!("failed:{e}"));
            return Some(Ensured { outcome: probe, declared: None });
        }
        Some(from)
    } else {
        None
    };
    let outcome = if probe.status == Status::Absent {
        let add_reply = match shell.evaluate(&ensure_applet_script(applet, screen, &config.icon, true)) {
            Ok(r) => r,
            Err(e) => {
                error(&e);
                return Some(Ensured { outcome: probe, declared });
            }
        };
        match parse_outcome(&add_reply) {
            Some(o) => o,
            None => {
                error(&format!("unexpected reply {add_reply:?}"));
                return Some(Ensured { outcome: probe, declared });
            }
        }
    } else {
        probe
    };
    fields(outcome.status.as_str(), if declared.is_some() { "set" } else { "-" });
    Some(Ensured { outcome, declared })
}

/// Re-declare the available rect of an output plasmashell already has, after its geometry changed (R-14). True when plasmashell took it.
pub fn declare(shell: &mut dyn Shell, screen: &str, rect: Rect) -> bool {
    let result = shell.set_available_rect(screen, available_rect(rect));
    let strut = match &result {
        Ok(()) => "set".to_string(),
        Err(e) => format!("failed:{e}"),
    };
    let geometry = format!("{},{},{},{}", rect[0], rect[1], rect[2], rect[3]);
    log::info("kickoff-host-strut", &[("output", screen), ("geometry", &geometry), ("strut", &strut)]);
    result.is_ok()
}

/// The worker loop: one event at a time until every sender is gone.
pub fn run_loop(rx: &Receiver<Event>, shell: &mut dyn Shell, config: &Config) {
    let mut host = Host::new();
    while let Ok(event) = rx.recv() {
        if let Event::DesktopReady(name) = &event {
            log::info("kickoff-host-desktop-ready", &[("output", name)]);
        }
        for action in host.apply(event) {
            match action {
                Action::Ensure(screen, rect) => {
                    for (index, applet) in APPLETS.into_iter().enumerate() {
                        let result = ensure_applet(shell, config, applet, &screen, rect);
                        if applet.placement == Placement::Lever {
                            host.ensured(&screen, result.as_ref());
                        } else {
                            host.service_ensured(&screen, index - 1, result.as_ref());
                        }
                        if result.is_none_or(|r| matches!(r.outcome.status, Status::NoScreen | Status::NoDesktop)) {
                            break;
                        }
                    }
                }
                Action::Declare(screen, rect) => {
                    let ok = declare(shell, &screen, rect);
                    host.declared(&screen, rect, ok);
                }
            }
        }
    }
}

/// The panel's end: tell the worker what happens to the outputs. Cheap and never blocks (an unbounded channel).
#[derive(Clone)]
pub struct Handle {
    tx: Sender<Event>,
}

impl Handle {
    pub fn output_added(&self, name: &str) {
        let _ = self.tx.send(Event::OutputAdded(name.to_string()));
    }

    pub fn output_geometry(&self, name: &str, rect: Rect) {
        let _ = self.tx.send(Event::OutputGeometry(name.to_string(), rect));
    }

    pub fn output_removed(&self, name: &str) {
        let _ = self.tx.send(Event::OutputRemoved(name.to_string()));
    }

    /// The KWin script reported plasmashell's desktop window of this output (`dbus::desktopready`).
    pub fn desktop_ready(&self, name: &str) {
        let _ = self.tx.send(Event::DesktopReady(name.to_string()));
    }
}

/// Start the worker on the session bus. `Handle` is usable at once; events sent before plasmashell is on the bus wait in the worker.
pub fn spawn(config: Config) -> std::io::Result<(Handle, JoinHandle<()>)> {
    spawn_with(config, super::connect_session)
}

/// Two threads. `kickoff-host` is the worker: it owns the model ([`Host`]) and makes the calls to plasmashell, one event at a time.
/// `kickoff-host-names` is the bus listener and runs on the one rule for bus threads ([`super::listen`]): a session = a connection,
/// the `org.sky.KickoffHost` object and name on it, the watch of plasmashell's name. The worker calls through the connection of the
/// current session. A session that ends is `ShellDown` for the model (what was declared to plasmashell is not known any more); the
/// next session's answer to "is plasmashell there" is `ShellUp`, which ensures every output again (idempotent).
pub fn spawn_with(config: Config, connect: impl Fn() -> zbus::Result<Connection> + Send + 'static) -> std::io::Result<(Handle, JoinHandle<()>)> {
    let (tx, rx) = mpsc::channel::<Event>();
    let session: Session = Session::default();
    let listener_session = std::sync::Arc::clone(&session);
    let listener_tx = tx.clone();
    let reports = Handle { tx: tx.clone() };
    thread::Builder::new().name("kickoff-host-names".into()).spawn(move || {
        super::listen(
            "kickoff-host",
            connect,
            |conn, live| {
                *session_of(&listener_session) = Some(conn.clone());
                watch_shell(&conn, live, &listener_tx, reports.clone())
            },
            |_| {
                *session_of(&listener_session) = None;
                let _ = listener_tx.send(Event::ShellDown);
            },
        );
    })?;
    let join = thread::Builder::new().name("kickoff-host".into()).spawn(move || run_loop(&rx, &mut BusShell { session }, &config))?;
    Ok((Handle { tx }, join))
}

/// One session of the listener. The object and the name come BEFORE the question about plasmashell: a desktop window that appears
/// from here on is reported; one that appeared earlier has its containment already, so the `ensure` of `ShellUp` finds it. The
/// presence of `org.kde.plasmashell` becomes [`Event::ShellUp`] / [`Event::ShellDown`]: the match rule is installed first, then
/// `NameHasOwner` is asked without waiting (its reply is taken from the stream like any other message - a thread that listens makes
/// no blocking call), so an owner that appears between the two is not missed.
fn watch_shell(conn: &Connection, live: &super::Live, tx: &Sender<Event>, reports: Handle) -> zbus::Result<()> {
    super::desktopready::serve(conn, reports)?;
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(DBUS_NAME)?
        .interface("org.freedesktop.DBus")?
        .member("NameOwnerChanged")?
        .path(DBUS_PATH)?
        .arg(0, SERVICE)?
        .build();
    DBusProxy::new(conn)?.add_match_rule(rule)?;
    let messages = live.messages(conn);
    let ask = zbus::message::Message::method_call(DBUS_PATH, "NameHasOwner")?.destination(DBUS_NAME)?.interface("org.freedesktop.DBus")?.build(&(SERVICE,))?;
    let asked = ask.primary_header().serial_num();
    conn.send(&ask)?;
    for message in messages {
        let header = message.header();
        let event = match header.message_type() {
            Type::MethodReturn if header.reply_serial() == Some(asked) => match message.body().deserialize::<bool>() {
                Ok(true) => Event::ShellUp,
                _ => continue,
            },
            Type::Signal if header.member().map(|m| m.as_str()) == Some("NameOwnerChanged") && header.interface().map(|i| i.as_str()) == Some("org.freedesktop.DBus") => {
                let Ok((name, _old, new)) = message.body().deserialize::<(String, String, String)>() else { continue };
                if name != SERVICE {
                    continue;
                }
                if new.is_empty() { Event::ShellDown } else { Event::ShellUp }
            }
            // calls to the object served on this connection are answered by its object server, replies to the worker's calls go to the worker
            _ => continue,
        };
        if tx.send(event).is_err() {
            return Ok(());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_string_escapes_what_breaks_a_literal() {
        assert_eq!(js_string("Virtual-1"), "\"Virtual-1\"");
        assert_eq!(js_string("a\"b\\c\nd"), "\"a\\\"b\\\\c\\nd\"");
        assert_eq!(js_string("x\u{2028}y"), "\"x\\u2028y\"");
        assert_eq!(js_string("\u{1}"), "\"\\u0001\"");
    }

    #[test]
    fn script_calls_the_fragment_once_with_the_lever() {
        let s = ensure_kickoff_script("DP-3", "/share/plasma/blank.svg", true);
        assert!(s.contains("function skyEnsureKickoff("));
        assert!(s.trim_end().ends_with(&format!("skyEnsureKickoff(\"DP-3\", {LEVER_X}, {LEVER_Y}, {LEVER_W}, {LEVER_H}, \"/share/plasma/blank.svg\", true);")));
        assert_eq!(s.matches("skyEnsureKickoff(").count(), 2); // the definition and the one call
    }

    #[test]
    fn script_only_adds_to_desktops_and_never_removes() {
        // the launcher is written only to a desktop; the fragment neither removes nor writes to panels
        let js = ENSURE_KICKOFF_JS;
        assert_eq!(js.matches("addWidget(").count(), 1);
        assert!(js.contains("desktop.addWidget(plugin, x, y, w, h)"));
        // presence is counted in the containments of the named output only (N1: an applet in the containment of an unplugged output
        // is in the config and starts nothing)
        assert!(js.contains("        if (c.screen !== idx) { continue; }\n        have += c.widgets(plugin).length;"));
        assert!(!js.contains("scope"));
        assert!(js.contains("c.widgets(plugin).length"));
        for forbidden in [".remove(", "location", "height =", "hiding", "new Panel", "destroy"] {
            assert!(!js.contains(forbidden), "{forbidden} must not appear");
        }
        // the only config write is the blank icon of the applet it has just added
        assert_eq!(js.matches("writeConfig(").count(), 1);
        assert!(js.find("addWidget(") < js.find("writeConfig("));
    }

    #[test]
    fn service_script_writes_to_the_service_panel_only_and_never_removes() {
        let js = ENSURE_SERVICE_JS;
        // one add, into the panel of the own type on the named screen; nothing is read from or written to a desktop
        assert_eq!(js.matches("addWidget(").count(), 1);
        assert!(js.contains("host.addWidget(plugin)"));
        // the key goes to the applet of the first screen only, after the other service panels' applets were cleared
        assert!(js.find("ws[j].globalShortcut = \"\"") < js.find("widget.globalShortcut = key"));
        assert!(js.contains("if (idx === 0 && widget.globalShortcut !== key)"));
        assert!(js.contains("if (key === \"\") { return; }"));
        assert!(js.contains(&format!("ps[i].screen === idx && ps[i].type === \"{SERVICE_PANEL_PLUGIN}\"")));
        assert_eq!(js.matches("new Panel(").count(), 1);
        assert!(js.contains(&format!("new Panel(\"{SERVICE_PANEL_PLUGIN}\")")));
        // a panel is created only for a package plasmashell knows, and only when adding
        assert!(js.find("if (!add)") < js.find("knownPanelTypes"));
        assert!(js.find("knownPanelTypes") < js.find("new Panel("));
        // no reserved space, the corner, the least size
        for wanted in ["host.hiding = \"windowsgobelow\"", "host.location = \"bottom\"", "host.alignment = \"right\"", "host.maximumLength = 10", "host.height = 1"] {
            assert!(js.contains(wanted), "{wanted}");
        }
        for forbidden in [".remove(", "desktops()", "destroy", "writeConfig("] {
            assert!(!js.contains(forbidden), "{forbidden} must not appear");
        }
        let s = ensure_service_script("DP-3", NOTIFICATIONS_PLUGIN, true, "Meta+N");
        assert!(s.trim_end().ends_with("skyEnsureService(\"DP-3\", \"org.kde.plasma.notifications\", true, \"Meta+N\");"));
        assert_eq!((APPLETS[1].key, APPLETS[2].key, APPLETS[3].key), ("Meta+N", "", ""));
        assert_eq!(parse_outcome("no-package 0,0,10,10").map(|o| o.status), Some(Status::NoPackage));
    }

    #[test]
    fn the_blank_icon_follows_the_share_like_every_item() {
        let env = |k: &str| match k {
            "SKY_DESKTOP_SHARE" => Some("/run/share".to_string()),
            "HOME" => Some("/home/o".to_string()),
            _ => None,
        };
        assert_eq!(Config::from_env(&env).icon, "/run/share/plasma/blank.svg");
        let env = |k: &str| (k == "HOME").then(|| "/home/o".to_string());
        assert_eq!(Config::from_env(&env).icon, "/home/o/.local/share/sky-desktop/plasma/blank.svg");
    }

    #[test]
    fn outcome_lines_parse() {
        let o = parse_outcome("added 2880,0,2057,1286\n").unwrap_or_else(|| panic!("parse"));
        assert_eq!(o, Outcome { status: Status::Added, screen: [2880, 0, 2057, 1286] });
        assert_eq!(parse_outcome("present 0,0,2880,1800").map(|o| o.status), Some(Status::Present));
        assert_eq!(parse_outcome("absent 1,2,3,4").map(|o| o.status), Some(Status::Absent));
        assert_eq!(parse_outcome("no-screen 0,0,0,0").map(|o| o.status), Some(Status::NoScreen));
        assert_eq!(parse_outcome("no-desktop 0,0,10,10").map(|o| o.status), Some(Status::NoDesktop));
        assert_eq!(parse_outcome("0,0,10,10"), None);
        assert_eq!(parse_outcome("added 1,2,3"), None);
        assert_eq!(parse_outcome("added 1,2,3,4,5"), None);
        assert_eq!(parse_outcome("surprise 1,2,3,4"), None);
        assert_eq!(parse_outcome(""), None);
    }

    /// the names of the `Ensure` actions (a `Declare` shows up as `declare:<name>`)
    fn ensure_of(actions: Vec<Action>) -> Vec<String> {
        actions
            .into_iter()
            .map(|a| match a {
                Action::Ensure(n, _) => n,
                Action::Declare(n, _) => format!("declare:{n}"),
            })
            .collect()
    }

    #[test]
    fn nothing_happens_before_plasmashell_is_there_and_everything_when_it_comes() {
        let mut h = Host::new();
        assert!(h.apply(Event::OutputAdded("Virtual-1".into())).is_empty());
        assert!(h.apply(Event::OutputAdded("Virtual-0".into())).is_empty());
        assert_eq!(ensure_of(h.apply(Event::ShellUp)), ["Virtual-0", "Virtual-1"]);
    }

    #[test]
    fn a_new_output_is_ensured_once_and_a_removed_one_is_forgotten() {
        let mut h = Host::new();
        h.apply(Event::ShellUp);
        assert_eq!(ensure_of(h.apply(Event::OutputAdded("DP-3".into()))), ["DP-3"]);
        assert!(h.apply(Event::OutputRemoved("DP-3".into())).is_empty());
        // plasmashell restarts: the removed output is not asked about again, the live one is
        h.apply(Event::OutputAdded("eDP-1".into()));
        h.apply(Event::ShellDown);
        assert!(h.apply(Event::OutputAdded("DP-4".into())).is_empty());
        assert_eq!(ensure_of(h.apply(Event::ShellUp)), ["DP-4", "eDP-1"]);
        // told twice: asked once
        assert!(h.apply(Event::OutputAdded("eDP-1".into())).is_empty());
        // the same connector plugged again is a new output-added: asked again (the script is idempotent)
        h.apply(Event::OutputRemoved("DP-4".into()));
        assert_eq!(ensure_of(h.apply(Event::OutputAdded("DP-4".into()))), ["DP-4"]);
    }

    struct Fake {
        scripts: Vec<String>,
        /// the answers of `evaluate`, in order; the last one repeats
        replies: Vec<Result<String, String>>,
        rects: Vec<(String, [i32; 4])>,
        rect_error: Option<String>,
        order: Vec<&'static str>,
    }

    impl Fake {
        fn new(reply: Result<String, String>) -> Fake {
            Fake { scripts: Vec::new(), replies: vec![reply], rects: Vec::new(), rect_error: None, order: Vec::new() }
        }
    }

    impl Shell for Fake {
        fn evaluate(&mut self, script: &str) -> Result<String, String> {
            self.scripts.push(script.to_string());
            self.order.push("script");
            if self.replies.len() > 1 {
                self.replies.remove(0)
            } else {
                self.replies.first().cloned().unwrap_or(Err("no replies".into()))
            }
        }

        fn set_available_rect(&mut self, screen: &str, rect: [i32; 4]) -> Result<(), String> {
            self.order.push("rect");
            if let Some(e) = &self.rect_error {
                return Err(e.clone());
            }
            self.rects.push((screen.to_string(), rect));
            Ok(())
        }
    }

    fn run(events: Vec<Event>, fake: &mut Fake) {
        let (tx, rx) = mpsc::channel();
        for e in events {
            tx.send(e).unwrap_or_else(|_| panic!("send"));
        }
        drop(tx);
        run_loop(&rx, fake, &Config { icon: "/i/blank.svg".into() });
    }

    #[test]
    fn the_loop_asks_plasmashell_per_ensure_and_survives_errors() {
        let mut fake = Fake::new(Err("no bus".into()));
        run(vec![Event::OutputAdded("Virtual-0".into()), Event::ShellUp, Event::OutputAdded("Virtual-1".into())], &mut fake);
        assert_eq!(fake.scripts.len(), 2);
        assert!(fake.scripts[0].contains(&format!("skyEnsureKickoff(\"Virtual-0\", {LEVER_X}, ")));
        assert!(fake.scripts[0].contains("\"/i/blank.svg\""));
        assert!(fake.scripts[1].contains(&format!("skyEnsureKickoff(\"Virtual-1\", {LEVER_X}, ")));
    }

    #[test]
    fn the_declared_rect_leaves_the_bar_minus_three_pixels() {
        assert_eq!(STRUT_TOP, 43);
        assert_eq!(available_rect([0, 0, 2880, 1800]), [0, 43, 2880, 1757]);
        // the lever arithmetic of the doc comment: popup top = STRUT_TOP + row + p - H; sky theme with the transparent background (p 0, H 508)
        assert_eq!(STRUT_TOP + 16 * (LEVER_Y / 16) - 508, 47);
        // the stock theme (p 14, H 523) needs 44: the same formula
        assert_eq!(44 + 16 * (LEVER_Y / 16) + 14 - 523, 47);
    }

    #[test]
    fn ensure_reports_the_outcome() {
        let cfg = Config { icon: "/i/blank.svg".into() };
        let mut fake = Fake::new(Ok("absent 2880,0,2057,1286".into()));
        fake.replies = vec![Ok("absent 2880,0,2057,1286".into()), Ok("added 2880,0,2057,1286\n".into())];
        let got = ensure(&mut fake, &cfg, "Virtual-1", None);
        assert_eq!(got.map(|e| e.outcome.status), Some(Status::Added));
        assert_eq!(got.and_then(|e| e.declared), Some([2880, 0, 2057, 1286]));
        assert_eq!(fake.scripts.len(), 2);
        assert!(fake.scripts[0].trim_end().ends_with(", false);"));
        assert!(fake.scripts[1].trim_end().ends_with(", true);"));
        assert_eq!(fake.order, ["script", "rect", "script"]);
        assert_eq!(fake.rects, [("Virtual-1".to_string(), [2880, 43, 2057, 1243])]);
        fake.replies = vec![Ok("present 0,0,2880,1800".into())];
        ensure(&mut fake, &cfg, "Virtual-0", None);
        assert_eq!(fake.rects.len(), 2);
        fake.replies = vec![Ok("no-screen 0,0,0,0".into())];
        let got = ensure(&mut fake, &cfg, "Virtual-9", None);
        assert_eq!(fake.rects.len(), 2, "an unknown screen declares nothing");
        assert_eq!(got.and_then(|e| e.declared), None);
        fake.replies = vec![Ok("garbage".into())];
        assert_eq!(ensure(&mut fake, &cfg, "Virtual-0", None), None);
    }

    #[test]
    fn ensure_probe_present_declares_without_add() {
        let cfg = Config { icon: "/i/blank.svg".into() };
        let mut fake = Fake::new(Ok("present 0,0,2880,1800".into()));
        let got = ensure(&mut fake, &cfg, "Virtual-0", None);
        assert_eq!(got.map(|e| e.outcome.status), Some(Status::Present));
        assert_eq!(fake.scripts.len(), 1);
        assert_eq!(fake.rects.len(), 1);
        assert_eq!(fake.order, ["script", "rect"]);
    }

    #[test]
    fn service_applet_present_is_only_probed() {
        for applet in &APPLETS[1..] {
            let mut fake = Fake::new(Ok("present 0,0,1920,1080".into()));
            let got = ensure_applet(&mut fake, &Config { icon: "/i/blank.svg".into() }, *applet, "A", None);
            assert_eq!(got.map(|r| r.outcome.status), Some(Status::Present));
            assert_eq!(fake.scripts.len(), 1);
            assert!(fake.scripts[0].trim_end().ends_with(&format!("skyEnsureService(\"A\", \"{}\", false, \"{}\");", applet.plugin, applet.key)));
            assert!(fake.rects.is_empty());
        }
    }

    /// setup-83 DEV: the stock device notifier (mount and open, safely remove) lives in the service panel of every output, keyless
    #[test]
    fn the_device_notifier_is_a_keyless_service_applet_of_every_output() {
        let notifier = APPLETS.iter().filter(|a| a.plugin == DEVICENOTIFIER_PLUGIN).collect::<Vec<_>>();
        assert_eq!(notifier.len(), 1);
        assert_eq!((notifier[0].placement, notifier[0].key), (Placement::ServicePanel, ""));
        assert_eq!(SERVICE_APPLETS, 3);
        let s = ensure_service_script("eDP-1", DEVICENOTIFIER_PLUGIN, false, "");
        assert!(s.trim_end().ends_with("skyEnsureService(\"eDP-1\", \"org.kde.plasma.devicenotifier\", false, \"\");"));
        // a ready output missing only the device notifier is asked again
        let mut h = Host::new();
        h.apply(Event::ShellUp);
        h.apply(Event::OutputAdded("A".into()));
        let present = Ensured { outcome: Outcome { status: Status::Present, screen: [0, 0, 100, 100] }, declared: None };
        h.ensured("A", Some(&present));
        h.service_ensured("A", 0, Some(&present));
        h.service_ensured("A", 1, Some(&present));
        h.service_ensured("A", 2, None);
        assert_eq!(ensure_of(h.apply(Event::DesktopReady("A".into()))), ["A"]);
    }

    #[test]
    fn absent_service_applet_is_added_once() {
        for applet in &APPLETS[1..] {
            let mut fake = Fake::new(Ok("absent 0,0,1920,1080".into()));
            fake.replies = vec![Ok("absent 0,0,1920,1080".into()), Ok("added 0,0,1920,1080".into())];
            let got = ensure_applet(&mut fake, &Config { icon: "/i/blank.svg".into() }, *applet, "A", None);
            assert_eq!(got.map(|r| r.outcome.status), Some(Status::Added));
            assert_eq!(fake.scripts.len(), 2);
            assert!(fake.scripts[0].contains(", false, \""));
            assert!(fake.scripts[1].contains(", true, \""));
            assert!(fake.rects.is_empty());
        }
    }

    fn service_adds(fake: &Fake, plugin: &str) -> usize {
        fake.scripts
            .iter()
            .filter(|script| script.contains(&format!("\"{plugin}\", true, \"")))
            .count()
    }

    #[test]
    fn each_output_gets_its_own_service_applets() {
        // the service panel of B has none yet although the one of A has both: B gets its own (what "absent" means is the script's business)
        let mut fake = Fake::new(Ok("present 0,0,1920,1080".into()));
        fake.replies = ["present", "absent", "added", "absent", "added", "absent", "added", "present", "absent", "added", "absent", "added", "absent", "added"]
            .into_iter()
            .map(|status| Ok(format!("{status} 0,0,1920,1080")))
            .collect();
        run(vec![Event::ShellUp, Event::OutputAdded("A".into()), Event::OutputAdded("B".into())], &mut fake);
        assert_eq!(fake.scripts.len(), 14);
        for output in ["A", "B"] {
            for plugin in [NOTIFICATIONS_PLUGIN, CLIPBOARD_PLUGIN, DEVICENOTIFIER_PLUGIN] {
                let call = format!("skyEnsureService(\"{output}\", \"{plugin}\", true, \"");
                assert_eq!(fake.scripts.iter().filter(|s| s.contains(&call)).count(), 1, "{output} {plugin}");
            }
        }
    }

    #[test]
    fn plasmashell_restart_reensures_service_applets() {
        let mut fake = Fake::new(Ok("present 0,0,1920,1080".into()));
        fake.replies = ["present", "absent", "added", "absent", "added", "absent", "added", "present", "absent", "added", "absent", "added", "absent", "added"]
            .into_iter()
            .map(|status| Ok(format!("{status} 0,0,1920,1080")))
            .collect();
        run(vec![Event::ShellUp, Event::OutputAdded("A".into()), Event::ShellDown, Event::ShellUp], &mut fake);
        assert_eq!(fake.scripts.len(), 14);
        assert_eq!(service_adds(&fake, NOTIFICATIONS_PLUGIN), 2);
        assert_eq!(service_adds(&fake, CLIPBOARD_PLUGIN), 2);
        assert_eq!(service_adds(&fake, DEVICENOTIFIER_PLUGIN), 2);
    }

    #[test]
    fn ensure_probe_absent_with_rect_error_does_not_add() {
        let cfg = Config { icon: "/i/blank.svg".into() };
        let mut fake = Fake::new(Ok("absent 2880,0,2057,1286".into()));
        fake.rect_error = Some("failed to set strut".into());
        let got = ensure(&mut fake, &cfg, "Virtual-1", None);
        assert_eq!(got.map(|e| e.outcome.status), Some(Status::Absent));
        assert_eq!(got.and_then(|e| e.declared), None);
        assert_eq!(fake.scripts.len(), 1);
        assert!(fake.rects.is_empty());
        assert_eq!(fake.order, ["script", "rect"]);
    }

    #[test]
    fn ensure_builds_the_rect_from_the_panels_geometry_when_it_has_one() {
        // plasmashell may not have caught up with a move yet; the panel's own rect is current, and the strut is intersected with
        // plasmashell's rect only when it is used
        let cfg = Config { icon: "/i/blank.svg".into() };
        let mut fake = Fake::new(Ok("present 2880,0,2057,1286".into()));
        let got = ensure(&mut fake, &cfg, "Virtual-1", Some([2880, 300, 2057, 1286]));
        assert_eq!(fake.rects, [("Virtual-1".to_string(), [2880, 343, 2057, 1243])]);
        assert_eq!(got.and_then(|e| e.declared), Some([2880, 300, 2057, 1286]));
    }

    /// review R-14: a move or a rescale re-declares the rect, once per (name, rect)
    #[test]
    fn a_move_or_rescale_redeclares_and_the_same_rect_does_not() {
        let mut fake = Fake::new(Ok("present 2880,0,2057,1286".into()));
        let moved = [2880, 300, 2057, 1286];
        let rescaled = [2880, 300, 1440, 900];
        run(
            vec![
                Event::ShellUp,
                Event::OutputAdded("Virtual-1".into()),
                Event::OutputGeometry("Virtual-1".into(), [2880, 0, 2057, 1286]), // what plasmashell said: nothing new
                Event::OutputGeometry("Virtual-1".into(), moved),
                Event::OutputGeometry("Virtual-1".into(), moved), // told again: not news
                Event::OutputGeometry("Virtual-1".into(), rescaled),
                Event::OutputGeometry("Virtual-1".into(), [2880, 0, 2057, 1286]), // moved back: declared again
            ],
            &mut fake,
        );
        assert_eq!(fake.scripts.len(), 4, "a geometry change needs no further script");
        assert_eq!(
            fake.rects,
            [
                ("Virtual-1".to_string(), [2880, 43, 2057, 1243]),
                ("Virtual-1".to_string(), [2880, 343, 2057, 1243]),
                ("Virtual-1".to_string(), [2880, 343, 1440, 857]),
                ("Virtual-1".to_string(), [2880, 43, 2057, 1243]),
            ]
        );
    }

    #[test]
    fn a_failed_declaration_is_asked_again_by_the_next_event_of_the_same_rect() {
        let mut host = Host::new();
        host.apply(Event::ShellUp);
        host.apply(Event::OutputAdded("A".into()));
        host.ensured("A", Some(&Ensured { outcome: Outcome { status: Status::Present, screen: [0, 0, 100, 100] }, declared: None }));
        let rect = [0, 10, 100, 100];
        assert_eq!(ensure_of(host.apply(Event::OutputGeometry("A".into(), rect))), ["declare:A"]);
        host.declared("A", rect, false);
        // the same rect again: it was not stored, so it is asked again (no stuck state)
        assert_eq!(ensure_of(host.apply(Event::OutputGeometry("A".into(), [0, 10, 100, 100]))), ["declare:A"]);
        host.declared("A", rect, true);
        assert!(host.apply(Event::OutputGeometry("A".into(), rect)).is_empty());
    }

    #[test]
    fn an_unknown_screen_is_not_declared_to_and_nothing_retries_it_on_a_geometry_event() {
        // only `DesktopReady` retries an unknown screen (R-13): a geometry event does not stand in for it
        let mut h = Host::new();
        h.apply(Event::ShellUp);
        assert_eq!(ensure_of(h.apply(Event::OutputAdded("DP-3".into()))), ["DP-3"]);
        h.ensured("DP-3", Some(&Ensured { outcome: Outcome { status: Status::NoScreen, screen: [0; 4] }, declared: None }));
        assert!(h.apply(Event::OutputGeometry("DP-3".into(), [0, 0, 1920, 1080])).is_empty());
        // once an ensure finds the screen, its rect is the panel's
        assert_eq!(ensure_of(h.apply(Event::ShellDown)), Vec::<String>::new());
        let acts = h.apply(Event::ShellUp);
        assert_eq!(acts, [Action::Ensure("DP-3".into(), Some([0, 0, 1920, 1080]))]);
    }

    #[test]
    fn a_plasmashell_restart_forgets_the_declarations() {
        let mut fake = Fake::new(Ok("present 0,0,100,100".into()));
        run(
            vec![
                Event::ShellUp,
                Event::OutputAdded("A".into()),
                Event::OutputGeometry("A".into(), [0, 0, 100, 100]),
                Event::ShellDown,
                Event::ShellUp, // new plasmashell: ask and declare again, from the panel's rect
            ],
            &mut fake,
        );
        assert_eq!(fake.scripts.len(), 8);
        assert_eq!(fake.rects.len(), 2);
    }

    #[test]
    fn a_geometry_for_an_output_not_announced_is_ignored() {
        let mut h = Host::new();
        h.apply(Event::ShellUp);
        assert!(h.apply(Event::OutputGeometry("ghost".into(), [0, 0, 1, 1])).is_empty());
        assert!(h.apply(Event::ShellUp).is_empty());
    }

    #[test]
    fn a_desktop_report_asks_again_an_output_that_has_no_host_and_nothing_else() {
        let mut fake = Fake::new(Ok("no-screen 0,0,0,0".into()));
        fake.replies = ["no-screen", "absent", "added", "absent", "added", "absent", "added", "absent", "added"]
            .into_iter()
            .map(|status| Ok(format!("{status} 0,0,1920,1080")))
            .collect();
        run(
            vec![
                Event::ShellUp,
                Event::OutputAdded("DP-3".into()),
                Event::OutputGeometry("DP-3".into(), [0, 0, 1920, 1080]), // unknown to plasmashell: nothing is declared
                Event::DesktopReady("DP-3".into()),                         // its desktop window appeared: asked again, from the panel's rect
            ],
            &mut fake,
        );
        assert_eq!(fake.scripts.len(), 9, "no-screen, then all four applets added");
        assert_eq!(fake.rects, [("DP-3".to_string(), [0, 43, 1920, 1037])]);
    }

    #[test]
    fn a_desktop_report_for_an_ensured_output_or_an_unknown_name_asks_nothing() {
        let mut h = Host::new();
        h.apply(Event::ShellUp);
        h.apply(Event::OutputAdded("A".into()));
        h.ensured("A", Some(&Ensured { outcome: Outcome { status: Status::Added, screen: [0, 0, 100, 100] }, declared: None }));
        let present = Ensured { outcome: Outcome { status: Status::Present, screen: [0, 0, 100, 100] }, declared: None };
        h.service_ensured("A", 0, Some(&present));
        h.service_ensured("A", 1, Some(&present));
        h.service_ensured("A", 2, Some(&present));
        assert!(h.apply(Event::DesktopReady("A".into())).is_empty(), "ensured: idempotent");
        assert!(h.apply(Event::DesktopReady("ghost".into())).is_empty(), "unknown output");
        // `present` counts as ensured too; `no-desktop` and a failed call do not
        h.apply(Event::OutputAdded("B".into()));
        h.ensured("B", Some(&Ensured { outcome: Outcome { status: Status::NoDesktop, screen: [0, 0, 100, 100] }, declared: None }));
        assert_eq!(ensure_of(h.apply(Event::DesktopReady("B".into()))), ["B"]);
        h.ensured("B", Some(&Ensured { outcome: Outcome { status: Status::Present, screen: [0, 0, 100, 100] }, declared: None }));
        h.service_ensured("B", 0, Some(&present));
        h.service_ensured("B", 1, Some(&present));
        h.service_ensured("B", 2, Some(&present));
        assert!(h.apply(Event::DesktopReady("B".into())).is_empty());
        h.apply(Event::OutputAdded("C".into()));
        h.ensured("C", None);
        assert_eq!(ensure_of(h.apply(Event::DesktopReady("C".into()))), ["C"]);
    }

    #[test]
    fn desktop_ready_retries_service_applet_missing_while_kickoff_is_present() {
        let mut h = Host::new();
        h.apply(Event::ShellUp);
        h.apply(Event::OutputAdded("A".into()));
        let present = Ensured { outcome: Outcome { status: Status::Present, screen: [0, 0, 100, 100] }, declared: None };
        h.ensured("A", Some(&present));
        h.service_ensured("A", 0, Some(&Ensured { outcome: Outcome { status: Status::NoDesktop, screen: [0, 0, 100, 100] }, declared: None }));
        h.service_ensured("A", 1, Some(&present));
        h.service_ensured("A", 2, Some(&present));
        assert_eq!(ensure_of(h.apply(Event::DesktopReady("A".into()))), ["A"]);
        h.service_ensured("A", 0, Some(&present));
        assert!(h.apply(Event::DesktopReady("A".into())).is_empty());
    }

    #[test]
    fn a_desktop_report_without_plasmashell_asks_nothing_and_a_restart_forgets_what_was_ensured() {
        let mut h = Host::new();
        h.apply(Event::OutputAdded("A".into()));
        assert!(h.apply(Event::DesktopReady("A".into())).is_empty(), "no plasmashell: the ShellUp that comes ensures");
        h.apply(Event::ShellUp);
        h.ensured("A", Some(&Ensured { outcome: Outcome { status: Status::Added, screen: [0, 0, 100, 100] }, declared: None }));
        h.apply(Event::ShellDown);
        h.apply(Event::ShellUp);
        // the new session has not answered yet: its desktop window is a reason to ask
        assert_eq!(ensure_of(h.apply(Event::DesktopReady("A".into()))), ["A"]);
    }

    /// review R-28: a renamed output is removed under the old name before it is added under the new one; the host forgets the old one
    #[test]
    fn a_renamed_output_is_forgotten_under_the_old_name() {
        let mut h = Host::new();
        h.apply(Event::ShellUp);
        h.apply(Event::OutputAdded("DP-1".into()));
        h.apply(Event::OutputRemoved("DP-1".into()));
        assert_eq!(ensure_of(h.apply(Event::OutputAdded("DP-2".into()))), ["DP-2"]);
        assert_eq!(ensure_of(h.apply(Event::ShellUp)), ["DP-2"], "only the new name is asked about after a restart");
    }
}
