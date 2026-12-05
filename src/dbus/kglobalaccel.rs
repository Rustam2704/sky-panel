//! KDE's global shortcut service `org.kde.kglobalaccel` (it lives inside `kwin_wayland` on Plasma 6): what the panel calls and the
//! shortcuts it owns (step 2.1b, 2.4a wheel, 2.6; inventory IND-024, INP-005, INP-016, LIF-009; decisions D-2).
//!
//! # Calls (the indicator's `DBus.SessionBus.asyncCall`s)
//! * the apple: `/component/plasmashell` `org.kde.kglobalaccel.Component.invokeShortcut("activate application launcher")` (IND:244-250)
//!   - Plasma's own launcher action, which follows the launcher whatever its applet id;
//! * the wheel over the audio item: `/component/kmix` `invokeShortcut("increase_volume" | "decrease_volume")`, ONE call per wheel event
//!   (`steps = angleDelta.y / 120`, the number of notches is not used; `steps == 0` does nothing; IND:626-633).
//!
//! # The panel's own component (D-2, LIF-009)
//! The three stock applets owned Meta+Ctrl+Alt+F1/F2/F3 (the Wi-Fi, volume and battery applets of the system tray, stored per applet id in
//! `[Shortcuts] global=`); with the trays gone the panel owns the keys itself and they open the owner's menus at the item (as the clicks
//! do). It registers exactly as `desktop-hosts/spectre/bin/sky-shortcuts-register` and `KGlobalAccel` (KF6, `kglobalaccel.cpp`
//! `doRegister`, `updateGlobalShortcut`, `getComponent(remember)`) do:
//! 1. `org.kde.KGlobalAccel` `/kglobalaccel` `doRegister(as [component, action, component friendly, action friendly])`;
//! 2. `setShortcutKeys(actionId, a(ai) keys, u flags)` twice, in the order of `KGlobalAccelPrivate::updateGlobalShortcut`
//!    (`kglobalaccel.cpp:299-359`, reached through `setGlobalShortcut` -> `setShortcutWithDefault`, 685-699): the ACTIVE keys with
//!    `SetPresent` (= 2, autoloading), then the DEFAULT keys with `IsDefault` (= 8). The service (`kglobalacceld.cpp:496-545`) keeps the
//!    keys it already holds for an action that is not fresh and drops the new list (`isAutoloading && !isFresh`), so a rebinding the
//!    owner made in System Settings survives the next start; a fresh action gets the list given. This is what libplasma does with
//!    the keys of an applet: it stores what KGlobalAccel reports (`applet.cpp:745-748`, `applet_p.cpp:295-304`) and applies THAT at
//!    the start (`applet.cpp:143`) - here the service (`kglobalshortcutsrc`) is the store, there is no config of our own to keep in step.
//!    The old registration (`SetPresent | NoAutoloading`, 01.11, Print lost in the register script) wrote the hard-coded keys over
//!    the owner's choice at every start (review R-22). The reply is the keys the service really holds: the default, the owner's own
//!    (`shortcut-registered` carries `key=` the held one and, when it is not the default, `default=`), or none (a key held by another
//!    owner or cleared by the owner: a `shortcut-conflict` line);
//! 3. `getComponent(component)` gives the object path (`/component/` + the name with every non `[A-Za-z0-9_]` char replaced by `_`,
//!    kglobalacceld `component.cpp:142-159`); its signal `globalShortcutPressed(component, action, timestamp)` is the key press.
//!
//! The service restarting (`NameOwnerChanged` of `org.kde.kglobalaccel` with a new owner) registers everything again (`serviceOwnerChanged`
//! -> `reRegisterAll`, kglobalaccel.cpp:507-516). On a clean stop each action is set inactive (`setInactive`, what the library does when
//! its action is destroyed), so the keys are free and the settings keep them.
//!
//! # The mute keys (owner 04.12.2026, REGISTER P365)
//! Volume Mute and Mic Mute / Meta+Volume Mute belong to plasma-pa (`kmix` `mute`, `mic_mute`), whose key never unmutes a
//! device it did not mute itself. While the panel runs it answers for them ([`Does::Mute`], `data::mute`): every registration
//! takes them from the stock actions (`setForeignShortcutKeys`, the other keys of those actions kept) and sets them on the
//! panel's own with `NoAutoloading`; the clean stop clears them from the panel's actions and gives them back, so without the
//! panel Plasma's keys are as shipped. A press is handled on this worker thread, not on the event loop.
//!
//! One worker thread, one blocking connection, no timer: it sleeps reading the bus.

use std::thread::{self, JoinHandle};

use zbus::blocking::{Connection, fdo::DBusProxy};
use zbus::message::Type;
use zbus::zvariant::OwnedObjectPath;
use zbus::MatchRule;

use crate::data::mute::Kind;
use crate::data::pulse::MuteControl;
use crate::log;

pub const NAME: &str = "org.kde.kglobalaccel";
pub const MANAGER_PATH: &str = "/kglobalaccel";
pub const MANAGER_IFACE: &str = "org.kde.KGlobalAccel";
pub const COMPONENT_IFACE: &str = "org.kde.kglobalaccel.Component";
pub const PLASMASHELL_PATH: &str = "/component/plasmashell";
pub const KMIX_PATH: &str = "/component/kmix";
pub const LAUNCHER_ACTION: &str = "activate application launcher";
const DBUS_NAME: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";

// ---------------------------------------------------------------------------------------------------------------------
// calls
// ---------------------------------------------------------------------------------------------------------------------

/// `Component.invokeShortcut(action)` on `component_path`; the reply is awaited, an error is returned.
pub fn invoke_shortcut(conn: &Connection, component_path: &str, action: &str) -> zbus::Result<()> {
    conn.call_method(Some(NAME), component_path, Some(COMPONENT_IFACE), "invokeShortcut", &(action,))?;
    Ok(())
}

/// `openLauncher()` without its `closeOwnMenu()` (IND:244-250).
pub fn open_launcher(conn: &Connection) -> zbus::Result<()> {
    invoke_shortcut(conn, PLASMASHELL_PATH, LAUNCHER_ACTION)
}

/// `steps = wheel.angleDelta.y / 120`: `if (steps)` then `steps > 0 ? "increase_volume" : "decrease_volume"`. 0 and NaN do nothing.
pub fn volume_shortcut(steps: f64) -> Option<&'static str> {
    if steps.is_nan() || steps == 0.0 {
        None
    } else if steps > 0.0 {
        Some("increase_volume")
    } else {
        Some("decrease_volume")
    }
}

/// The call of one wheel event; nothing is sent for `steps == 0`.
pub fn volume_wheel(conn: &Connection, steps: f64) -> zbus::Result<()> {
    match volume_shortcut(steps) {
        Some(action) => invoke_shortcut(conn, KMIX_PATH, action),
        None => Ok(()),
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// the panel's own component
// ---------------------------------------------------------------------------------------------------------------------

const META: i32 = 0x1000_0000;
const SHIFT: i32 = 0x0200_0000;
const CTRL: i32 = 0x0400_0000;
const ALT: i32 = 0x0800_0000;
const KEY_F1: i32 = 0x0100_0030;
const KEY_E: i32 = 0x45;
const KEY_VOLUME_MUTE: i32 = 0x0100_0071;
const KEY_MIC_MUTE: i32 = 0x0100_0113;
/// `SetShortcutFlag` of kglobalaccel_p.h.
const SET_PRESENT: u32 = 2;
/// The keys given are set even on an action the service already knows (only the mute keys: [`Does::Mute`]).
const NO_AUTOLOADING: u32 = 4;
const IS_DEFAULT: u32 = 8;
/// The flags of the two `setShortcutKeys` calls of one action (`updateGlobalShortcut`: active then default).
pub const ACTIVE_FLAGS: u32 = SET_PRESENT;
pub const DEFAULT_FLAGS: u32 = IS_DEFAULT;

/// The component's unique name (the key of its group in `kglobalshortcutsrc`) and its friendly name.
pub const COMPONENT: &str = "sky-panel";
pub const COMPONENT_FRIENDLY: &str = "Sky Panel";

/// One shortcut of the panel: its keys (the first is the one a log line names) and what a press does.
#[derive(Debug, PartialEq, Eq)]
pub struct Binding {
    pub action: &'static str,
    pub friendly: &'static str,
    pub keys: &'static [i32],
    pub does: Does,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Does {
    /// open `menu` at the panel item of kind `item` (on the event loop)
    Menu { menu: &'static str, item: &'static str },
    /// change the global mute mode (`data::mute`, on the Pulse worker). The keys are plasma-pa's (`kmix` `stock`):
    /// taken from it at every registration, given back on a clean stop. kglobalacceld gives a key to no second action
    /// while one holds it, active or not (`Component::isShortcutAvailable`), hence the taking.
    Mute { device: Kind, stock: &'static str, stock_friendly: &'static str },
}

/// F1 Wi-Fi (was the networkmanagement applet, applet id 449), F2 sound (volume, 493), F3 power (battery, 500; LIF-009).
/// Meta+Shift+E opens the session menu at the power button. Volume Mute, and Mic Mute or Meta+Volume Mute, are plasma-pa's
/// stock keys (`kmix` `mute`, `mic_mute`); the panel answers for them while it runs (owner 04.12.2026, P365).
pub const BINDINGS: [Binding; 6] = [
    Binding { action: "wifi-menu", friendly: "Open the Wi-Fi menu", keys: &[META | CTRL | ALT | KEY_F1], does: Does::Menu { menu: "wifi", item: "wifi" } },
    Binding { action: "audio-menu", friendly: "Open the sound menu", keys: &[META | CTRL | ALT | (KEY_F1 + 1)], does: Does::Menu { menu: "audio", item: "audio" } },
    Binding { action: "power-menu", friendly: "Open the power menu", keys: &[META | CTRL | ALT | (KEY_F1 + 2)], does: Does::Menu { menu: "power", item: "battery" } },
    Binding { action: "session-menu", friendly: "Open the session menu", keys: &[META | SHIFT | KEY_E], does: Does::Menu { menu: "session", item: "power" } },
    Binding { action: "mute", friendly: "Mute", keys: &[KEY_VOLUME_MUTE],
        does: Does::Mute { device: Kind::Output, stock: "mute", stock_friendly: "Mute" } },
    Binding { action: "mic-mute", friendly: "Mute the microphone", keys: &[KEY_MIC_MUTE, META | KEY_VOLUME_MUTE],
        does: Does::Mute { device: Kind::Microphone, stock: "mic_mute", stock_friendly: "Mute Microphone" } },
];

/// plasma-pa's component (`audioshortcutsservice`: `componentName` `kmix`, display name "Audio Volume").
pub const STOCK_COMPONENT: &str = "kmix";
const STOCK_COMPONENT_FRIENDLY: &str = "Audio Volume";

/// The object path of a component (kglobalacceld `Component::dbusPath`).
pub fn component_path(unique: &str) -> String {
    let name: String = unique.chars().map(|c| if c == '_' || c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    format!("/component/{name}")
}

/// The action id of the D-Bus calls: `[component unique, action unique, component friendly, action friendly]`.
pub fn action_id(b: &Binding) -> Vec<&'static str> {
    vec![COMPONENT, b.action, COMPONENT_FRIENDLY, b.friendly]
}

/// `QList<QKeySequence>` on the wire: one sequence of `[key, 0, 0, 0]` per key.
pub fn key_sequences(b: &Binding) -> Vec<(Vec<i32>,)> {
    b.keys.iter().map(|k| (vec![*k, 0, 0, 0],)).collect()
}

/// The flags of the active-keys call: the stored keys win (R-22), except for the mute keys, which are set every time (the
/// clean stop cleared them to give them back).
fn active_flags(b: &Binding) -> u32 {
    match b.does {
        Does::Menu { .. } => ACTIVE_FLAGS,
        Does::Mute { .. } => ACTIVE_FLAGS | NO_AUTOLOADING,
    }
}

/// The stock action's keys without the panel's (`take`) or with them added (`give back`); `None` when nothing changes.
pub fn stock_keys(held: &[(Vec<i32>,)], b: &Binding, take: bool) -> Option<Vec<(Vec<i32>,)>> {
    let ours = |s: &(Vec<i32>,)| s.0.first().is_some_and(|k| b.keys.contains(k));
    if take {
        held.iter().any(ours).then(|| held.iter().filter(|s| !ours(s)).cloned().collect())
    } else {
        let mut keys = held.to_vec();
        for k in b.keys {
            if !held.iter().any(|s| s.0.first() == Some(k)) {
                keys.push((vec![*k, 0, 0, 0],));
            }
        }
        (keys.len() != held.len()).then_some(keys)
    }
}

/// Take the mute keys from plasma-pa (`take`) or give them back: `shortcutKeys` of the stock action, then
/// `setForeignShortcutKeys` (what System Settings does on a reassignment; kglobalacceld stores it). A service that does
/// not know the stock action answers with no keys: nothing to take.
fn move_stock_keys(conn: &Connection, b: &Binding, take: bool) -> zbus::Result<()> {
    let Does::Mute { stock, stock_friendly, .. } = b.does else { return Ok(()) };
    let id = vec![STOCK_COMPONENT, stock, STOCK_COMPONENT_FRIENDLY, stock_friendly];
    let reply = conn.call_method(Some(NAME), MANAGER_PATH, Some(MANAGER_IFACE), "shortcutKeys", &(&id,))?;
    let held: Vec<(Vec<i32>,)> = reply.body().deserialize()?;
    if let Some(keys) = stock_keys(&held, b, take) {
        conn.call_method(Some(NAME), MANAGER_PATH, Some(MANAGER_IFACE), "setForeignShortcutKeys", &(&id, keys))?;
        log::info(if take { "shortcut-taken" } else { "shortcut-given-back" }, &[("action", b.action), ("from", stock)]);
    }
    Ok(())
}

pub fn binding_for(component: &str, action: &str) -> Option<&'static Binding> {
    if component != COMPONENT {
        return None;
    }
    BINDINGS.iter().find(|b| b.action == action)
}

/// What the service holds for an action after the registration, against the default of the binding.
#[derive(Debug, PartialEq, Eq)]
pub enum Held {
    /// the default key (a fresh action, or the owner never rebound it)
    Default,
    /// another first key: the owner's rebinding (kept, R-22)
    Other(i32),
    /// no key: held by another owner, or cleared by the owner
    None,
}

/// The first non-zero key of the reply, compared with the binding's default.
pub fn classify(b: &Binding, given: &[(Vec<i32>,)]) -> Held {
    // the service may list several keys in its own order: the default is held when it is among them
    if given.iter().any(|s| s.0.first() == b.keys.first()) {
        return Held::Default;
    }
    match given.iter().filter_map(|s| s.0.first().copied()).find(|k| *k != 0) {
        Some(k) => Held::Other(k),
        None => Held::None,
    }
}

/// `doRegister` + the two `setShortcutKeys` of every binding, then `getComponent`: the whole registration over `conn`.
pub fn register_all(conn: &Connection) -> zbus::Result<()> {
    for b in &BINDINGS {
        let id = action_id(b);
        if let Err(e) = move_stock_keys(conn, b, true) {
            log::warn("shortcut-take-failed", &[("action", b.action), ("error", &e.to_string())]);
        }
        conn.call_method(Some(NAME), MANAGER_PATH, Some(MANAGER_IFACE), "doRegister", &(&id,))?;
        let reply = conn.call_method(Some(NAME), MANAGER_PATH, Some(MANAGER_IFACE), "setShortcutKeys", &(&id, key_sequences(b), active_flags(b)))?;
        let given: Vec<(Vec<i32>,)> = reply.body().deserialize()?;
        // the default is set after the active keys, as the library does (its reply carries nothing)
        conn.call_method(Some(NAME), MANAGER_PATH, Some(MANAGER_IFACE), "setShortcutKeys", &(&id, key_sequences(b), DEFAULT_FLAGS))?;
        let default = format!("{:#x}", b.keys[0]);
        match classify(b, &given) {
            Held::Default => log::info("shortcut-registered", &[("action", b.action), ("key", &default)]),
            Held::Other(k) => log::info("shortcut-registered", &[("action", b.action), ("key", &format!("{k:#x}")), ("default", &default)]),
            // a key another owner holds (the stock applets until they are gone), or an action the owner cleared
            Held::None => log::warn("shortcut-conflict", &[("action", b.action), ("wanted", &default), ("given", "none")]),
        }
    }
    let reply = conn.call_method(Some(NAME), MANAGER_PATH, Some(MANAGER_IFACE), "getComponent", &(COMPONENT,))?;
    let path: OwnedObjectPath = reply.body().deserialize()?;
    if path.as_str() != component_path(COMPONENT) {
        // the subscription below is to the computed path; a service that names it otherwise would never be heard
        log::warn("shortcut-component-path", &[("expected", &component_path(COMPONENT)), ("got", path.as_str())]);
    }
    Ok(())
}

/// The clean stop: the mute keys go back to plasma-pa (cleared from the panel's action first, or the service would refuse
/// them to the stock one), then every binding is set inactive. Errors are only reported.
pub fn set_inactive_all(conn: &Connection) {
    for b in BINDINGS.iter().filter(|b| matches!(b.does, Does::Mute { .. })) {
        let id = action_id(b);
        let none: Vec<(Vec<i32>,)> = Vec::new();
        let cleared = conn.call_method(Some(NAME), MANAGER_PATH, Some(MANAGER_IFACE), "setShortcutKeys", &(&id, none, ACTIVE_FLAGS | NO_AUTOLOADING));
        if let Err(e) = cleared.map(|_| ()).and_then(|()| move_stock_keys(conn, b, false)) {
            log::warn("shortcut-give-back-failed", &[("action", b.action), ("error", &e.to_string())]);
        }
    }
    for b in &BINDINGS {
        let id = action_id(b);
        if let Err(e) = conn.call_method(Some(NAME), MANAGER_PATH, Some(MANAGER_IFACE), "setInactive", &(&id,)) {
            log::warn("shortcut-inactive-failed", &[("action", b.action), ("error", &e.to_string())]);
        }
    }
}

/// Where a key press goes: in the panel a calloop channel sender, in tests a std channel.
pub type Emit = Box<dyn Fn(&'static Binding) + Send>;

/// The running worker. Dropping it (the panel stops) sets the actions inactive on a fresh connection.
pub struct Shortcuts {
    _thread: JoinHandle<()>,
    connect: fn() -> zbus::Result<Connection>,
}

impl Drop for Shortcuts {
    fn drop(&mut self) {
        match (self.connect)() {
            Ok(conn) => set_inactive_all(&conn),
            Err(e) => log::warn("shortcut-inactive-failed", &[("error", &e.to_string())]),
        }
    }
}

/// Start the worker on the session bus.
pub fn spawn(emit: Emit, mute: Option<MuteControl>) -> std::io::Result<Shortcuts> {
    spawn_with_mute(super::connect_session, emit, mute)
}

pub fn spawn_with(connect: fn() -> zbus::Result<Connection>, emit: Emit) -> std::io::Result<Shortcuts> {
    spawn_with_mute(connect, emit, None)
}

fn spawn_with_mute(connect: fn() -> zbus::Result<Connection>, emit: Emit, mute: Option<MuteControl>) -> std::io::Result<Shortcuts> {
    let thread = thread::Builder::new().name("global-shortcuts".into()).spawn(move || {
        super::listen(
            "global-shortcuts",
            connect,
            |conn, live| run(conn, live, &*emit, mute.as_ref()),
            // nothing to show: a key press is an event, and a new session registers the shortcuts again
            |_| {},
        );
    })?;
    Ok(Shortcuts { _thread: thread, connect })
}

fn rule(builder: zbus::match_rule::Builder<'_>) -> MatchRule<'static> {
    builder.build().to_owned()
}

fn run(conn: Connection, live: &super::Live, emit: &dyn Fn(&'static Binding), mute: Option<&MuteControl>) -> zbus::Result<()> {
    let dbus = DBusProxy::new(&conn)?;
    // subscribe first, register second: a press between the two is not lost
    dbus.add_match_rule(rule(
        MatchRule::builder().msg_type(Type::Signal).sender(NAME)?.interface(COMPONENT_IFACE)?.path(component_path(COMPONENT))?.member("globalShortcutPressed")?,
    ))?;
    dbus.add_match_rule(rule(
        MatchRule::builder().msg_type(Type::Signal).sender(DBUS_NAME)?.interface(DBUS_NAME)?.member("NameOwnerChanged")?.path(DBUS_PATH)?.add_arg(NAME)?,
    ))?;
    let messages = live.messages(&conn);
    // the service is in `kwin_wayland`: normally already there; when not, its arrival is the event
    if dbus.name_has_owner(NAME.try_into()?)? {
        register_or_report(&conn);
    }
    for msg in messages {
        if msg.header().message_type() != Type::Signal {
            continue;
        }
        let header = msg.header();
        let (Some(member), Some(iface)) = (header.member(), header.interface()) else { continue };
        match (iface.as_str(), member.as_str()) {
            (DBUS_NAME, "NameOwnerChanged") => {
                let Ok((name, _old, new)) = msg.body().deserialize::<(String, String, String)>() else { continue };
                if name == NAME && !new.is_empty() {
                    log::info("shortcut-service-came", &[]);
                    register_or_report(&conn);
                }
            }
            (COMPONENT_IFACE, "globalShortcutPressed") => {
                let Ok((component, action, _timestamp)) = msg.body().deserialize::<(String, String, i64)>() else { continue };
                if let Some(b) = binding_for(&component, &action) {
                    log::info("shortcut-pressed", &[("action", b.action)]);
                    match b.does {
                        Does::Menu { .. } => emit(b),
                        Does::Mute { device, .. } => {
                            // one line per press with what it did: a press the sound server did not take (no connection yet, no
                            // default device in the table) says so instead of passing silently
                            match mute.and_then(|control| control.press(device)) {
                                Some(after) => {
                                    log::info("mute-key", &[("kind", device.name()), ("muted", if after.muted { "yes" } else { "no" })]);
                                    crate::data::mute::show_press(&conn, device, after);
                                }
                                None => log::warn("mute-key-unanswered", &[("kind", device.name()), ("control", if mute.is_some() { "yes" } else { "no" })]),
                            }
                        },
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn register_or_report(conn: &Connection) {
    if let Err(e) = register_all(conn) {
        log::warn("shortcut-register-failed", &[("error", &e.to_string())]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // parity: LIF-009 (Meta+Ctrl+Alt+F1/F2/F3 as Qt combines them: Meta 0x10000000, Ctrl 0x04000000, Alt 0x08000000, Key_F1.. 0x01000030..)
    #[test]
    fn the_four_keys_open_their_menus() {
        let keys: Vec<i32> = BINDINGS.iter().map(|b| b.keys[0]).collect();
        assert_eq!(keys[..4], [0x1d00_0030, 0x1d00_0031, 0x1d00_0032, 0x1200_0045]);
        let menus: Vec<_> = BINDINGS.iter().filter_map(|b| match b.does { Does::Menu { menu, item } => Some((menu, item)), Does::Mute { .. } => None }).collect();
        assert_eq!(menus, [("wifi", "wifi"), ("audio", "audio"), ("power", "battery"), ("session", "power")]);
    }

    // parity: LIF-009 (the 4-string action id, [key,0,0,0]); R-22: the active call autoloads (the stored keys win), the default call is
    // IsDefault (kglobalaccel.cpp updateGlobalShortcut: SetPresent for the active keys, IsDefault for the default keys; kglobalacceld.h:38-41)
    #[test]
    fn the_registration_arguments_let_the_stored_keys_win() {
        let b = &BINDINGS[0];
        assert_eq!(action_id(b), ["sky-panel", "wifi-menu", "Sky Panel", "Open the Wi-Fi menu"]);
        assert_eq!(key_sequences(b), vec![(vec![0x1d00_0030, 0, 0, 0],)]);
        assert_eq!(ACTIVE_FLAGS, 2);
        assert_eq!(ACTIVE_FLAGS & NO_AUTOLOADING, 0, "NoAutoloading would overwrite the owner's rebinding at every start (R-22)");
        assert_eq!(DEFAULT_FLAGS, 8);
    }

    // R-22: what the service answers decides the log line: the default, the owner's own key, none
    #[test]
    fn the_held_key_is_the_default_the_owners_or_none() {
        let b = &BINDINGS[0];
        assert_eq!(classify(b, &[(vec![b.keys[0], 0, 0, 0],)]), Held::Default);
        assert_eq!(classify(b, &[(vec![0x1d00_0034, 0, 0, 0],)]), Held::Other(0x1d00_0034));
        assert_eq!(classify(b, &[(vec![0, 0, 0, 0],)]), Held::None);
        assert_eq!(classify(b, &[]), Held::None);
        assert_eq!(classify(&BINDINGS[5], &[(vec![0x1100_0071, 0, 0, 0],), (vec![0x0100_0113, 0, 0, 0],)]), Held::Default);
    }

    // parity: LIF-009 (kglobalacceld component.cpp:142-159)
    #[test]
    fn the_component_path_replaces_every_odd_character() {
        assert_eq!(component_path("sky-panel"), "/component/sky_panel");
        assert_eq!(component_path("plasmashell"), "/component/plasmashell");
        assert_eq!(component_path("a b.c_d9"), "/component/a_b_c_d9");
    }

    #[test]
    fn a_press_maps_to_its_binding_only_for_this_component() {
        assert_eq!(binding_for("sky-panel", "audio-menu").map(|b| &b.does), Some(&Does::Menu { menu: "audio", item: "audio" }));
        assert_eq!(binding_for("sky-panel", "nothing"), None);
        assert_eq!(binding_for("kmix", "audio-menu"), None);
    }

    // P365: plasma-pa's stock keys (kmix mute = Volume Mute; mic_mute = Microphone Mute, Meta+Volume Mute: Qt 0x01000071,
    // 0x01000113), forced at every registration, taken from the stock action and given back with the other keys it holds kept
    #[test]
    fn the_mute_keys_are_taken_from_plasma_pa_and_given_back() {
        let mute = &BINDINGS[4];
        let mic = &BINDINGS[5];
        assert_eq!(key_sequences(mute), vec![(vec![0x0100_0071, 0, 0, 0],)]);
        assert_eq!(key_sequences(mic), vec![(vec![0x0100_0113, 0, 0, 0],), (vec![0x1100_0071, 0, 0, 0],)]);
        assert_eq!(active_flags(mute), 6);
        assert_eq!(active_flags(&BINDINGS[0]), 2);
        let other = (vec![0x0100_0030, 0, 0, 0],);
        let held = vec![(vec![0x0100_0113, 0, 0, 0],), other.clone(), (vec![0x1100_0071, 0, 0, 0],)];
        assert_eq!(stock_keys(&held, mic, true), Some(vec![other.clone()]));
        assert_eq!(stock_keys(std::slice::from_ref(&other), mic, true), None);
        assert_eq!(stock_keys(std::slice::from_ref(&other), mic, false), Some(vec![other.clone(), (vec![0x0100_0113, 0, 0, 0],), (vec![0x1100_0071, 0, 0, 0],)]));
        assert_eq!(stock_keys(&held, mic, false), None);
        assert_eq!(binding_for("sky-panel", "mic-mute").map(|b| &b.does), Some(&Does::Mute { device: Kind::Microphone, stock: "mic_mute", stock_friendly: "Mute Microphone" }));
    }

    // parity: INP-016 (steps = angleDelta.y / 120: the sign picks the action, zero does nothing)
    #[test]
    fn the_wheel_picks_the_shortcut_by_sign() {
        assert_eq!(volume_shortcut(1.0), Some("increase_volume"));
        assert_eq!(volume_shortcut(3.0), Some("increase_volume"));
        assert_eq!(volume_shortcut(-0.5), Some("decrease_volume"));
        assert_eq!(volume_shortcut(0.0), None);
        assert_eq!(volume_shortcut(f64::NAN), None);
    }
}
