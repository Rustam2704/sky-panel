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
//! panel Plasma's keys are as shipped. The listener's thread only hands a press to the sound worker and returns at once; the
//! press is carried out, and its OSD is sent, on the sound worker's thread.
//!
//! One worker thread, one blocking connection, no timer: it sleeps reading the bus.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};

use zbus::blocking::{Connection, fdo::DBusProxy};
use zbus::message::Type;
use zbus::zvariant::OwnedObjectPath;
use zbus::MatchRule;

use crate::data::mute::{self, Kind};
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

/// `QKeySequence` on the wire (one sequence of `[key, 0, 0, 0]`).
pub type Seq = (Vec<i32>,);

/// The stock action's held sequences that are the binding's keys (the first key decides, as the service lists them).
pub fn taken_from(held: &[Seq], b: &Binding) -> Vec<Seq> {
    held.iter().filter(|s| s.0.first().is_some_and(|k| b.keys.contains(k))).cloned().collect()
}

/// The stock action's keys without the panel's; `None` when it holds none of them (nothing to take).
pub fn stock_keys(held: &[Seq], b: &Binding) -> Option<Vec<Seq>> {
    let ours = taken_from(held, b);
    (!ours.is_empty()).then(|| held.iter().filter(|s| !ours.contains(s)).cloned().collect())
}

/// Every call the mute keys need from kglobalacceld, so the take, the give-back and the repair are the same code on the bus
/// (`Connection`) and on a stand-in in the tests.
pub trait Service {
    /// `shortcutKeys` of a stock action (a service that does not know it answers with no keys).
    fn stock_held(&self, id: &[&str]) -> zbus::Result<Vec<Seq>>;
    /// `setForeignShortcutKeys` (what System Settings does on a reassignment; kglobalacceld stores it).
    fn set_stock(&self, id: &[&str], keys: Vec<Seq>) -> zbus::Result<()>;
    /// `actionList(key)`: the `[component, action]` that holds the key now, if any.
    fn holder(&self, key: i32) -> zbus::Result<Option<(String, String)>>;
    /// The panel's own action loses its keys (the service gives a key to no second action while one holds it).
    fn clear_own(&self, b: &Binding) -> zbus::Result<()>;
    /// `doRegister` and the two `setShortcutKeys` of one binding; the keys the service really holds for it.
    fn register_own(&self, b: &Binding) -> zbus::Result<Vec<Seq>>;
    fn inactive(&self, b: &Binding) -> zbus::Result<()>;
    /// `getComponent` of the panel's component: its object path.
    fn component(&self) -> zbus::Result<String>;
}

impl Service for Connection {
    fn stock_held(&self, id: &[&str]) -> zbus::Result<Vec<Seq>> {
        self.call_method(Some(NAME), MANAGER_PATH, Some(MANAGER_IFACE), "shortcutKeys", &(id,))?.body().deserialize()
    }
    fn set_stock(&self, id: &[&str], keys: Vec<Seq>) -> zbus::Result<()> {
        self.call_method(Some(NAME), MANAGER_PATH, Some(MANAGER_IFACE), "setForeignShortcutKeys", &(id, keys)).map(|_| ())
    }
    fn holder(&self, key: i32) -> zbus::Result<Option<(String, String)>> {
        let reply = self.call_method(Some(NAME), MANAGER_PATH, Some(MANAGER_IFACE), "actionList", &((vec![key, 0, 0, 0],),))?;
        let id: Vec<String> = reply.body().deserialize()?;
        Ok(match id.as_slice() { [component, action, ..] => Some((component.clone(), action.clone())), _ => None })
    }
    fn clear_own(&self, b: &Binding) -> zbus::Result<()> {
        let none: Vec<Seq> = Vec::new();
        self.call_method(Some(NAME), MANAGER_PATH, Some(MANAGER_IFACE), "setShortcutKeys", &(action_id(b), none, ACTIVE_FLAGS | NO_AUTOLOADING)).map(|_| ())
    }
    fn register_own(&self, b: &Binding) -> zbus::Result<Vec<Seq>> {
        let id = action_id(b);
        self.call_method(Some(NAME), MANAGER_PATH, Some(MANAGER_IFACE), "doRegister", &(&id,))?;
        let reply = self.call_method(Some(NAME), MANAGER_PATH, Some(MANAGER_IFACE), "setShortcutKeys", &(&id, key_sequences(b), active_flags(b)))?;
        let given: Vec<Seq> = reply.body().deserialize()?;
        // the default is set after the active keys, as the library does (its reply carries nothing)
        self.call_method(Some(NAME), MANAGER_PATH, Some(MANAGER_IFACE), "setShortcutKeys", &(&id, key_sequences(b), DEFAULT_FLAGS))?;
        Ok(given)
    }
    fn inactive(&self, b: &Binding) -> zbus::Result<()> {
        self.call_method(Some(NAME), MANAGER_PATH, Some(MANAGER_IFACE), "setInactive", &(action_id(b),)).map(|_| ())
    }
    fn component(&self) -> zbus::Result<String> {
        let reply = self.call_method(Some(NAME), MANAGER_PATH, Some(MANAGER_IFACE), "getComponent", &(COMPONENT,))?;
        let path: OwnedObjectPath = reply.body().deserialize()?;
        Ok(path.as_str().to_string())
    }
}

/// The process environment, for the place of the record.
pub fn process_env(key: &str) -> Option<String> { std::env::var(key).ok() }

fn mute_bindings() -> impl Iterator<Item = &'static Binding> {
    BINDINGS.iter().filter(|b| matches!(b.does, Does::Mute { .. }))
}

fn stock_id<'a>(stock: &'a str, friendly: &'a str) -> [&'a str; 4] { [STOCK_COMPONENT, stock, STOCK_COMPONENT_FRIENDLY, friendly] }

/// Take the binding's keys from its stock action. The record of what is removed (merged into the one already there) is written
/// BEFORE the service is changed, so whatever happens next, the keys can be found and returned. A stock action that holds none of
/// them (the owner cleared or moved them, or they are taken already) is left alone.
fn take_stock(svc: &impl Service, env: &impl Fn(&str) -> Option<String>, b: &Binding) -> Result<(), String> {
    let Does::Mute { stock, stock_friendly, .. } = b.does else { return Ok(()) };
    let id = stock_id(stock, stock_friendly);
    let held = svc.stock_held(&id).map_err(|e| e.to_string())?;
    let Some(rest) = stock_keys(&held, b) else { return Ok(()) };
    let removed: Vec<Vec<i32>> = taken_from(&held, b).into_iter().map(|s| s.0).collect();
    let mut record = load_record(env).unwrap_or_default();
    record.add(stock, stock_friendly, &removed);
    mute::save_keys_record(&record, env)?;
    svc.set_stock(&id, rest).map_err(|e| e.to_string())?;
    log::info("shortcut-taken", &[("action", b.action), ("from", stock)]);
    Ok(())
}

/// The record, or `None` when there is none. One that cannot be read is moved aside with a log line (never deleted: it may be
/// the only trace of taken keys) and counts as none; the real state is then found by [`adopt_orphans`].
fn load_record(env: &impl Fn(&str) -> Option<String>) -> Option<mute::KeysRecord> {
    match mute::load_keys_record(env) {
        Ok(record) => record,
        Err(e) => {
            match mute::set_aside_keys_record(env) {
                Ok(aside) => log::warn("mute-keys-record-unreadable", &[("error", &e), ("moved-to", &aside.to_string_lossy())]),
                Err(e2) => log::warn("mute-keys-record-unreadable", &[("error", &e), ("move-failed", &e2)]),
            }
            None
        }
    }
}

fn record_exists(env: &impl Fn(&str) -> Option<String>) -> bool { !matches!(mute::load_keys_record(env), Ok(None)) }

/// Give back exactly what the record says was taken, then delete the record. A recorded key goes back only when the stock action
/// does not hold it already and no other action holds it now (the owner may have bound it elsewhere since); the panel's own mute
/// actions are cleared first, as the service gives a key to no second action. The record is deleted only when every recorded key
/// is confirmed in place (the stock action is read again after the change); a failed or unconfirmed one keeps it for the next try.
pub fn give_back_recorded(svc: &impl Service, env: &impl Fn(&str) -> Option<String>) {
    let Some(record) = load_record(env) else { return };
    for b in mute_bindings() {
        if let Err(e) = svc.clear_own(b) { log::info("shortcut-clear-failed", &[("action", b.action), ("error", &e.to_string())]); }
    }
    let mut failed = false;
    for taken in &record.taken {
        if let Err(e) = restore(svc, taken) {
            log::warn("shortcut-give-back-failed", &[("from", &taken.stock), ("error", &e)]);
            failed = true;
        }
    }
    if !failed && let Err(e) = mute::delete_keys_record(env) { log::warn("mute-keys-record-delete-failed", &[("error", &e)]); }
}

fn restore(svc: &impl Service, taken: &mute::TakenKeys) -> Result<(), String> {
    let id = stock_id(&taken.stock, &taken.stock_friendly);
    let held = svc.stock_held(&id).map_err(|e| e.to_string())?;
    let mut keys = held.clone();
    let mut added = Vec::new();
    for seq in &taken.keys {
        let Some(&key) = seq.first() else { continue };
        if held.iter().any(|s| s.0.first() == Some(&key)) { continue; }
        let free = match svc.holder(key).map_err(|e| e.to_string())? {
            None => true,
            // the panel's own action is cleared above (or gone with the dead panel); the stock action never holds it (checked)
            Some((component, action)) => component == COMPONENT && mute_bindings().any(|b| b.action == action),
        };
        if free { keys.push((seq.clone(),)); added.push(key); } else { log::info("shortcut-kept-elsewhere", &[("from", &taken.stock), ("key", &format!("{key:#x}"))]); }
    }
    if added.is_empty() { return Ok(()); }
    svc.set_stock(&id, keys).map_err(|e| e.to_string())?;
    // a call without an error is not the keys back: the service is asked again
    let now = svc.stock_held(&id).map_err(|e| e.to_string())?;
    if let Some(key) = added.iter().find(|k| !now.iter().any(|s| s.0.first() == Some(*k))) {
        return Err(format!("the key {key:#x} is not on the stock action after it was set"));
    }
    log::info("shortcut-given-back", &[("from", &taken.stock)]);
    Ok(())
}

/// What this process knows about the keys: whether it holds them, and whether the state it found at its start was looked at.
#[derive(Default)]
pub struct KeyState {
    holding: bool,
    checked: bool,
}

/// A death can leave the keys on the panel's own actions with the stock actions empty and no record to say so (the old build wrote
/// none; a record that could not be read was moved aside): the record is made from the state itself, so that the give-back finds it.
/// Only the default keys that the stock action lacks and the panel's own mute action holds count.
fn adopt_orphans(svc: &impl Service, env: &impl Fn(&str) -> Option<String>) -> Result<(), String> {
    let mut orphans = Vec::new();
    for b in mute_bindings() {
        let Does::Mute { stock, stock_friendly, .. } = b.does else { continue };
        let held = svc.stock_held(&stock_id(stock, stock_friendly)).map_err(|e| e.to_string())?;
        for key in b.keys {
            if held.iter().any(|s| s.0.first() == Some(key)) { continue; }
            if svc.holder(*key).map_err(|e| e.to_string())? == Some((COMPONENT.to_string(), b.action.to_string())) {
                orphans.push((stock, stock_friendly, vec![*key, 0, 0, 0]));
            }
        }
    }
    if orphans.is_empty() { return Ok(()); }
    let mut record = load_record(env).unwrap_or_default();
    for (stock, friendly, seq) in &orphans { record.add(stock, friendly, std::slice::from_ref(seq)); }
    mute::save_keys_record(&record, env)?;
    log::warn("mute-keys-orphans", &[("keys", &orphans.len().to_string())]);
    Ok(())
}

/// Once per process, before the first change of the keys: whatever an earlier run that died left is given back (a record, or keys
/// that only the state shows).
fn reconcile(svc: &impl Service, env: &impl Fn(&str) -> Option<String>, held: &mut KeyState) {
    if held.checked { return; }
    match adopt_orphans(svc, env) {
        Ok(()) => held.checked = true,
        // the service did not answer: asked again at the next registration, or when the keys go back
        Err(e) => log::warn("mute-keys-orphans-failed", &[("error", &e)]),
    }
    if record_exists(env) {
        log::warn("mute-keys-repair", &[]);
        give_back_recorded(svc, env);
    }
}

/// The panel answers for mute: take the keys of both mute bindings and register them as the panel's own.
fn take_mute(svc: &impl Service, env: &impl Fn(&str) -> Option<String>, held: &mut KeyState) {
    reconcile(svc, env, held);
    take_mute_bindings(svc, env, held);
}

/// What a log line of a change of the mute keys that was not made names as the event that makes it.
const AT_REGISTRATION: &str = "at the next registration";

/// The take of both mute bindings, all or nothing. A key is taken in two steps, off the stock action and then onto the panel's
/// own, and a take that stopped between them would leave the key on no action. So the first step that fails gives the whole
/// take up at once, in one pass and over the same connection, and the keys are plasma-pa's again. What takes them again is the
/// next registration ([`register_all`]: kglobalacceld restarted, or the listener connected anew) and nothing else: the mute
/// worker says «I answer for mute» once in its life. When the service does not answer the give-back either, the record stays
/// for that registration or for the stop.
fn take_mute_bindings(svc: &impl Service, env: &impl Fn(&str) -> Option<String>, held: &mut KeyState) {
    for b in mute_bindings() {
        let failed = match take_stock(svc, env, b) {
            Err(e) => Some(("shortcut-take-failed", e)),
            Ok(()) => register_binding(svc, b).err().map(|e| ("shortcut-register-failed", e.to_string())),
        };
        let Some((event, error)) = failed else { continue };
        log::warn(event, &[("action", b.action), ("error", &error)]);
        hand_back(svc, env, held);
        log::warn("mute-keys-take-undone", &[("error", &error), ("again", AT_REGISTRATION)]);
        return;
    }
    held.holding = true;
}

/// The panel stops answering for mute: the recorded keys go back and its own mute actions are set inactive.
fn release_mute(svc: &impl Service, env: &impl Fn(&str) -> Option<String>, held: &mut KeyState) {
    reconcile(svc, env, held);
    if !held.holding && !record_exists(env) { return; }
    hand_back(svc, env, held);
}

/// The recorded keys go back, the panel's own mute actions are set inactive, and the process holds nothing.
fn hand_back(svc: &impl Service, env: &impl Fn(&str) -> Option<String>, held: &mut KeyState) {
    give_back_recorded(svc, env);
    for b in mute_bindings() {
        if let Err(e) = svc.inactive(b) { log::warn("shortcut-inactive-failed", &[("action", b.action), ("error", &e.to_string())]); }
    }
    held.holding = false;
}

/// A connection for giving the keys back, at the stop or when the mute worker ends, with the 2 s method timeout of the other short
/// commands; the take is not made over it (see `apply`). The limit is per call and a stop makes several: a kglobalacceld that does
/// not answer holds the caller (the panel's event loop in `Drop`) for 2 s at each of them; the record stays. Before its calls the
/// caller also waits for the lock of the keys (`Duty::lock`).
pub fn connect_session_short() -> zbus::Result<Connection> {
    super::connect_with_timeout(&zbus::address::Address::session()?, std::time::Duration::from_secs(2))
}

/// `sky-panel return-keys`, for a panel that died without giving the keys back (`ExecStopPost=`): the same record-based give-back
/// over the session bus. No record (a clean stop gave them back): exit 0 at once, without a connection. No bus: one log line and
/// exit 0 - the record stays for the next start's repair.
pub fn return_keys_main() -> i32 {
    if matches!(mute::load_keys_record(&process_env), Ok(None)) { return 0; }
    let conn = match connect_session_short() {
        Ok(conn) => conn,
        Err(e) => { log::warn("return-keys-no-bus", &[("error", &e.to_string())]); return 0; }
    };
    // asked first, so that no call can start the service by name (the session may be ending); the next start repairs
    let owner = || -> zbus::Result<bool> { Ok(DBusProxy::new(&conn)?.name_has_owner(NAME.try_into()?)?) };
    match owner() {
        Ok(true) => give_back_recorded(&conn, &process_env),
        Ok(false) => log::warn("return-keys-no-service", &[]),
        Err(e) => log::warn("return-keys-no-bus", &[("error", &e.to_string())]),
    }
    0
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

/// One binding registered: the keys the service really holds for it are reported (the default, the owner's own, or none).
fn register_binding(svc: &impl Service, b: &Binding) -> zbus::Result<()> {
    let given = svc.register_own(b)?;
    let default = format!("{:#x}", b.keys[0]);
    match classify(b, &given) {
        Held::Default => log::info("shortcut-registered", &[("action", b.action), ("key", &default)]),
        Held::Other(k) => log::info("shortcut-registered", &[("action", b.action), ("key", &format!("{k:#x}")), ("default", &default)]),
        // a key another owner holds (the stock applets until they are gone), or an action the owner cleared
        Held::None => log::warn("shortcut-conflict", &[("action", b.action), ("wanted", &default), ("given", "none")]),
    }
    Ok(())
}

/// Whether the panel answers for the mute keys, and whether this process holds them. `wanted` is set by the mute worker (the one
/// who knows it owns the mute state): from its first connection to the sound server to its end, whatever happens to the
/// connection in between. `holding` is the lock of every change of the keys. A registration and a take hold it over calls with the
/// session's ordinary limit, up to 25 s each (`dbus::CALL_TIMEOUT`), so whoever waits for it, the stop on the panel's event loop
/// included, can wait that long at each call of the one in flight.
pub struct Duty {
    wanted: AtomicBool,
    closed: AtomicBool,
    holding: Mutex<KeyState>,
}

impl Duty {
    pub fn new() -> Duty { Duty { wanted: AtomicBool::new(false), closed: AtomicBool::new(false), holding: Mutex::new(KeyState::default()) } }
    fn is_wanted(&self) -> bool { self.wanted.load(Ordering::SeqCst) && !self.closed.load(Ordering::SeqCst) }
    fn lock(&self) -> std::sync::MutexGuard<'_, KeyState> { self.holding.lock().unwrap_or_else(std::sync::PoisonError::into_inner) }
}

impl Default for Duty { fn default() -> Self { Self::new() } }

/// Bring the keys in line with `duty`: taken while the panel answers for mute, given back when it does not. What is to be done is
/// known only under the lock of the keys, so the connection is made there. The take goes over `connect`, with the session's
/// ordinary limit for a call, as a registration does: a kglobalacceld that is slow (the login, a loaded machine) is waited for, as
/// the wish to take comes once. For one that does not answer within that either, its restart brings a registration, which takes.
/// Giving back goes over `connect_short`. The error is of the connection: nothing was changed.
fn apply<S: Service>(connect: impl FnOnce() -> zbus::Result<S>, connect_short: impl FnOnce() -> zbus::Result<S>, env: &impl Fn(&str) -> Option<String>, duty: &Duty) -> zbus::Result<()> {
    let mut holding = duty.lock();
    if duty.is_wanted() { take_mute(&connect()?, env, &mut holding); } else { release_mute(&connect_short()?, env, &mut holding); }
    Ok(())
}

/// `doRegister` + the two `setShortcutKeys` of every binding, then `getComponent`: the whole registration over `svc`. The mute
/// bindings (and their keys, taken from plasma-pa) only while `duty` says the panel answers for mute.
pub fn register_all(svc: &impl Service, env: &impl Fn(&str) -> Option<String>, duty: &Duty) -> zbus::Result<()> {
    let mut holding = duty.lock();
    let wanted = duty.is_wanted();
    if wanted { reconcile(svc, env, &mut holding); } else { release_mute(svc, env, &mut holding); }
    for b in BINDINGS.iter().filter(|b| !matches!(b.does, Does::Mute { .. })) {
        register_binding(svc, b)?;
    }
    // a take that fails is given up and logged where it failed; it is no failure of the registration
    if wanted { take_mute_bindings(svc, env, &mut holding); }
    let path = svc.component()?;
    if path != component_path(COMPONENT) {
        // the subscription below is to the computed path; a service that names it otherwise would never be heard
        log::warn("shortcut-component-path", &[("expected", &component_path(COMPONENT)), ("got", &path)]);
    }
    Ok(())
}

/// The clean stop: the mute keys go back to plasma-pa (cleared from the panel's action first, or the service would refuse
/// them to the stock one), then every binding is set inactive. Errors are only reported.
pub fn set_inactive_all(svc: &impl Service, env: &impl Fn(&str) -> Option<String>, duty: &Duty) {
    duty.closed.store(true, Ordering::SeqCst);
    release_mute(svc, env, &mut duty.lock());
    for b in BINDINGS.iter().filter(|b| matches!(b.does, Does::Menu { .. })) {
        if let Err(e) = svc.inactive(b) {
            log::warn("shortcut-inactive-failed", &[("action", b.action), ("error", &e.to_string())]);
        }
    }
}

/// Where a key press goes: in the panel a calloop channel sender, in tests a std channel.
pub type Emit = Box<dyn Fn(&'static Binding) + Send>;

/// The running worker (its listener's connection and the one of a take of the mute keys have the session's default method timeout, 25 s per call; giving the keys back and the stop use `connect_short`). Dropping it (the panel stops) gives the mute keys back and sets the actions inactive on a fresh connection.
pub struct Shortcuts {
    _thread: JoinHandle<()>,
    connect_short: fn() -> zbus::Result<Connection>,
    duty: Arc<Duty>,
}

impl Drop for Shortcuts {
    fn drop(&mut self) {
        match (self.connect_short)() {
            Ok(conn) => set_inactive_all(&conn, &process_env, &self.duty),
            Err(e) => log::warn("shortcut-inactive-failed", &[("error", &e.to_string())]),
        }
    }
}

/// Start the worker on the session bus.
pub fn spawn(emit: Emit, mute: Option<MuteControl>) -> std::io::Result<Shortcuts> {
    spawn_with_mute(super::connect_session, connect_session_short, emit, mute)
}

pub fn spawn_with(connect: fn() -> zbus::Result<Connection>, emit: Emit) -> std::io::Result<Shortcuts> {
    spawn_with_mute(connect, connect, emit, None)
}

fn spawn_with_mute(connect: fn() -> zbus::Result<Connection>, connect_short: fn() -> zbus::Result<Connection>, emit: Emit, mute: Option<MuteControl>) -> std::io::Result<Shortcuts> {
    let duty = Arc::new(Duty::new());
    // The mute worker is the owner of "the panel answers for mute"; it tells this side, and the keys follow: taken when it
    // says yes (its first connection to the sound server), given back when it says no (its end); a sound server that goes and
    // comes back moves no key. The bus work of a change is done by this thread, never by the mute worker.
    let (changed, changes) = mpsc::channel::<()>();
    let keys_thread = thread::Builder::new().name("mute-keys".into()).spawn({
        let duty = Arc::clone(&duty);
        move || {
            for () in changes {
                // without a bus the wish waits for the next registration: the listener's own connection, when it was lost too,
                // comes back with one; a wish to give back is also met by the stop
                if let Err(e) = apply(connect, connect_short, &process_env, &duty) {
                    log::warn("mute-keys-no-bus", &[("error", &e.to_string()), ("again", AT_REGISTRATION)]);
                }
            }
        }
    })?;
    drop(keys_thread);
    if let Some(control) = mute.as_ref() {
        let duty = Arc::clone(&duty);
        control.subscribe(Box::new(move |on| {
            duty.wanted.store(on, Ordering::SeqCst);
            let _ = changed.send(());
        }));
    }
    let worker_duty = Arc::clone(&duty);
    let thread = thread::Builder::new().name("global-shortcuts".into()).spawn(move || {
        super::listen(
            "global-shortcuts",
            connect,
            |conn, live| run(conn, live, &*emit, mute.as_ref(), &worker_duty),
            // nothing to show: a key press is an event, and a new session registers the shortcuts again
            |_| {},
        );
    })?;
    Ok(Shortcuts { _thread: thread, connect_short, duty })
}

fn rule(builder: zbus::match_rule::Builder<'_>) -> MatchRule<'static> {
    builder.build().to_owned()
}

fn run(conn: Connection, live: &super::Live, emit: &dyn Fn(&'static Binding), mute: Option<&MuteControl>, duty: &Duty) -> zbus::Result<()> {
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
        register_or_report(&conn, duty);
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
                    register_or_report(&conn, duty);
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
                            let unanswered = move |control| log::warn("mute-key-unanswered", &[("kind", device.name()), ("control", control)]);
                            match mute {
                                Some(control) => {
                                    let conn = conn.clone();
                                    control.press(device, Box::new(move |after| match after {
                                        Some(after) => {
                                            log::info("mute-key", &[("kind", device.name()), ("muted", if after.muted { "yes" } else { "no" })]);
                                            crate::data::mute::show_press(&conn, device, after);
                                        }
                                        None => unanswered("yes"),
                                    }));
                                }
                                None => unanswered("no"),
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

fn register_or_report(conn: &Connection, duty: &Duty) {
    if let Err(e) = register_all(conn, &process_env, duty) {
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
    // 0x01000113), forced at every registration, taken from the stock action with the other keys it holds kept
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
        assert_eq!(stock_keys(&held, mic), Some(vec![other.clone()]));
        assert_eq!(stock_keys(std::slice::from_ref(&other), mic), None);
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

    // ---- the take, the record and the give-back on a stand-in for kglobalacceld ----

    const A: i32 = KEY_MIC_MUTE;
    const B: i32 = META | KEY_VOLUME_MUTE;
    fn seq(k: i32) -> Seq { (vec![k, 0, 0, 0],) }

    /// The service as far as the mute keys go: who holds which keys, and every call in order.
    #[derive(Default)]
    struct Fake {
        /// (component, action) -> keys
        held: std::cell::RefCell<std::collections::BTreeMap<(String, String), Vec<Seq>>>,
        calls: std::cell::RefCell<Vec<String>>,
        /// keys the service takes without an error and does not apply
        refuse: std::cell::RefCell<Vec<i32>>,
        /// calls, named as in `calls`, that the service fails once and does not carry out
        failing: std::cell::RefCell<Vec<String>>,
    }
    impl Fake {
        fn with_stock(mute: Vec<Seq>, mic: Vec<Seq>) -> Fake {
            let fake = Fake::default();
            fake.held.borrow_mut().insert(("kmix".into(), "mute".into()), mute);
            fake.held.borrow_mut().insert(("kmix".into(), "mic_mute".into()), mic);
            fake
        }
        fn keys(&self, component: &str, action: &str) -> Vec<i32> {
            self.held.borrow().get(&(component.into(), action.into())).map(|v| v.iter().map(|s| s.0[0]).collect()).unwrap_or_default()
        }
        fn called(&self, what: &str) -> usize { self.calls.borrow().iter().filter(|c| c.starts_with(what)).count() }
        /// Records the call; fails it when `failing` names it, and only that once.
        fn call(&self, call: String) -> zbus::Result<()> {
            self.calls.borrow_mut().push(call.clone());
            let mut failing = self.failing.borrow_mut();
            let Some(i) = failing.iter().position(|f| *f == call) else { return Ok(()) };
            failing.remove(i);
            Err(zbus::Error::Failure(call))
        }
    }
    impl Service for Fake {
        fn stock_held(&self, id: &[&str]) -> zbus::Result<Vec<Seq>> {
            Ok(self.held.borrow().get(&(id[0].into(), id[1].into())).cloned().unwrap_or_default())
        }
        fn set_stock(&self, id: &[&str], keys: Vec<Seq>) -> zbus::Result<()> {
            self.call(format!("set_stock {}", id[1]))?;
            // the service gives a key to no second action
            for k in &keys {
                let other = self.held.borrow().iter().find(|(h, v)| **h != (id[0].to_string(), id[1].to_string()) && v.contains(k)).map(|(h, _)| h.clone());
                assert!(other.is_none() || self.held.borrow()[&(id[0].to_string(), id[1].to_string())].contains(k), "{:?} is held by {other:?}", k.0);
            }
            let keys: Vec<Seq> = keys.into_iter().filter(|k| !self.refuse.borrow().contains(&k.0[0])).collect();
            self.held.borrow_mut().insert((id[0].into(), id[1].into()), keys);
            Ok(())
        }
        fn holder(&self, key: i32) -> zbus::Result<Option<(String, String)>> {
            Ok(self.held.borrow().iter().find(|(_, v)| v.iter().any(|s| s.0[0] == key)).map(|(h, _)| h.clone()))
        }
        fn clear_own(&self, b: &Binding) -> zbus::Result<()> {
            self.calls.borrow_mut().push(format!("clear_own {}", b.action));
            self.held.borrow_mut().remove(&(COMPONENT.to_string(), b.action.to_string()));
            Ok(())
        }
        fn register_own(&self, b: &Binding) -> zbus::Result<Vec<Seq>> {
            self.call(format!("register_own {}", b.action))?;
            // what the service accepts: the keys no other action holds
            let given: Vec<Seq> = b.keys.iter().filter(|k| self.holder(**k).unwrap().is_none()).map(|k| seq(*k)).collect();
            self.held.borrow_mut().insert((COMPONENT.to_string(), b.action.to_string()), given.clone());
            Ok(given)
        }
        fn inactive(&self, b: &Binding) -> zbus::Result<()> { self.calls.borrow_mut().push(format!("inactive {}", b.action)); Ok(()) }
        fn component(&self) -> zbus::Result<String> { Ok(component_path(COMPONENT)) }
    }

    /// A connection to the stand-in, as `apply` makes one for itself.
    impl Service for &Fake {
        fn stock_held(&self, id: &[&str]) -> zbus::Result<Vec<Seq>> { (**self).stock_held(id) }
        fn set_stock(&self, id: &[&str], keys: Vec<Seq>) -> zbus::Result<()> { (**self).set_stock(id, keys) }
        fn holder(&self, key: i32) -> zbus::Result<Option<(String, String)>> { (**self).holder(key) }
        fn clear_own(&self, b: &Binding) -> zbus::Result<()> { (**self).clear_own(b) }
        fn register_own(&self, b: &Binding) -> zbus::Result<Vec<Seq>> { (**self).register_own(b) }
        fn inactive(&self, b: &Binding) -> zbus::Result<()> { (**self).inactive(b) }
        fn component(&self) -> zbus::Result<String> { (**self).component() }
    }
    /// A change of the keys where it does not matter which limit its calls have.
    fn apply(svc: &Fake, env: &impl Fn(&str) -> Option<String>, duty: &Duty) { super::apply(|| Ok(svc), || Ok(svc), env, duty).unwrap(); }

    fn env(dir: &crate::scratch::ScratchDir) -> impl Fn(&str) -> Option<String> {
        let home = dir.path().to_string_lossy().into_owned();
        move |key: &str| (key == "HOME").then(|| home.clone())
    }
    fn duty(wanted: bool) -> Duty {
        let d = Duty::new();
        d.wanted.store(wanted, Ordering::SeqCst);
        d
    }

    // defect 1: the give-back returns exactly what the take recorded, not the built-in list
    #[test]
    fn the_give_back_adds_only_the_recorded_keys() {
        let dir = crate::scratch::ScratchDir::new("keys-giveback");
        let env = env(&dir);
        let other = seq(0x0100_0030);
        // the owner had removed Meta+Volume Mute from the stock action in System Settings: only Mic Mute is there to take
        let svc = Fake::with_stock(vec![seq(KEY_VOLUME_MUTE)], vec![seq(A), other.clone()]);
        register_all(&svc, &env, &duty(true)).unwrap();
        assert_eq!(svc.keys("kmix", "mic_mute"), [other.0[0]]);
        assert_eq!(svc.keys("sky-panel", "mic-mute"), [A, B], "the panel owns both of its keys while it answers");
        let record = mute::load_keys_record(&env).unwrap().unwrap();
        assert_eq!(record.taken.iter().find(|t| t.stock == "mic_mute").unwrap().keys, [vec![A, 0, 0, 0]]);
        let mut holding = KeyState { holding: true, checked: true };
        release_mute(&svc, &env, &mut holding);
        // Meta+Volume Mute is not in the record: it is not added back (the old built-in list added it)
        assert_eq!(svc.keys("kmix", "mic_mute"), [other.0[0], A]);
        assert_eq!(svc.keys("kmix", "mute"), [KEY_VOLUME_MUTE]);
        assert_eq!(mute::load_keys_record(&env), Ok(None), "the record is deleted when the keys are back");
    }

    // defect 1: a key the owner bound to another action after the take is not taken back from there
    #[test]
    fn a_recorded_key_bound_elsewhere_since_is_not_returned() {
        let dir = crate::scratch::ScratchDir::new("keys-elsewhere");
        let env = env(&dir);
        let svc = Fake::with_stock(vec![seq(KEY_VOLUME_MUTE)], vec![seq(A)]);
        register_all(&svc, &env, &duty(true)).unwrap();
        // the owner rebinds Volume Mute to another action while the panel runs (it is the panel's action that loses it)
        svc.held.borrow_mut().insert((COMPONENT.into(), "mute".into()), Vec::new());
        svc.held.borrow_mut().insert(("khotkeys".into(), "silence".into()), vec![seq(KEY_VOLUME_MUTE)]);
        let mut holding = KeyState { holding: true, checked: true };
        release_mute(&svc, &env, &mut holding);
        assert_eq!(svc.keys("kmix", "mute"), Vec::<i32>::new());
        assert_eq!(svc.keys("khotkeys", "silence"), [KEY_VOLUME_MUTE]);
        assert_eq!(svc.keys("kmix", "mic_mute"), [A]);
        assert_eq!(mute::load_keys_record(&env), Ok(None));
    }

    // defect 2: while the mute worker does not answer for mute (no mute state, no connection) nothing is taken
    #[test]
    fn the_keys_are_not_taken_while_the_panel_does_not_answer_for_mute() {
        let dir = crate::scratch::ScratchDir::new("keys-notowned");
        let env = env(&dir);
        let svc = Fake::with_stock(vec![seq(KEY_VOLUME_MUTE)], vec![seq(A), seq(B)]);
        register_all(&svc, &env, &duty(false)).unwrap();
        assert_eq!(svc.keys("kmix", "mute"), [KEY_VOLUME_MUTE]);
        assert_eq!(svc.keys("kmix", "mic_mute"), [A, B]);
        assert_eq!(svc.called("set_stock"), 0);
        assert_eq!(svc.called("register_own mute"), 0);
        assert_eq!(svc.called("register_own mic-mute"), 0);
        assert_eq!(svc.called("register_own wifi-menu"), 1, "the menu keys are registered all the same");
        assert_eq!(mute::load_keys_record(&env), Ok(None));
        // the worker then connects: the keys are taken; it is lost again: they are back
        let wanted = duty(true);
        apply(&svc, &env, &wanted);
        assert_eq!(svc.keys("kmix", "mute"), Vec::<i32>::new());
        assert_eq!(svc.keys("sky-panel", "mute"), [KEY_VOLUME_MUTE]);
        wanted.wanted.store(false, Ordering::SeqCst);
        apply(&svc, &env, &wanted);
        assert_eq!(svc.keys("kmix", "mute"), [KEY_VOLUME_MUTE]);
        assert_eq!(svc.keys("kmix", "mic_mute"), [A, B]);
        assert_eq!(svc.keys("sky-panel", "mute"), Vec::<i32>::new());
    }

    // defect 3: a record of a run that died is given back first at the next start, then the normal take follows
    #[test]
    fn a_leftover_record_is_repaired_at_start_before_the_take() {
        let dir = crate::scratch::ScratchDir::new("keys-repair");
        let env = env(&dir);
        let mut record = mute::KeysRecord::default();
        record.add("mute", "Mute", &[vec![KEY_VOLUME_MUTE, 0, 0, 0]]);
        mute::save_keys_record(&record, &env).unwrap();
        // the dead panel's action still holds the key, the stock action is empty
        let svc = Fake::with_stock(Vec::new(), Vec::new());
        svc.held.borrow_mut().insert((COMPONENT.into(), "mute".into()), vec![seq(KEY_VOLUME_MUTE)]);
        register_all(&svc, &env, &duty(true)).unwrap();
        let calls = svc.calls.borrow().clone();
        let back = calls.iter().position(|c| c == "set_stock mute").expect("the key went back to the stock action");
        let own = calls.iter().position(|c| c == "register_own mute").unwrap();
        assert!(back < own, "{calls:?}");
        // the take that followed recorded it again (the stock action held it for that moment)
        assert_eq!(svc.called("set_stock mute"), 2, "returned by the repair, taken by the take: {calls:?}");
        assert_eq!(svc.keys("sky-panel", "mute"), [KEY_VOLUME_MUTE]);
        assert_eq!(svc.keys("kmix", "mute"), Vec::<i32>::new());
        assert!(mute::load_keys_record(&env).unwrap().is_some());
    }

    // defect 3: `sky-panel return-keys` after a death: the record's keys go back, a second run finds no record
    #[test]
    fn return_keys_gives_back_the_record_and_is_harmless_without_one() {
        let dir = crate::scratch::ScratchDir::new("keys-return");
        let env = env(&dir);
        let svc = Fake::with_stock(vec![seq(KEY_VOLUME_MUTE)], vec![seq(A), seq(B)]);
        register_all(&svc, &env, &duty(true)).unwrap();
        assert_eq!(svc.keys("kmix", "mic_mute"), Vec::<i32>::new());
        // the panel dies here: nothing but the record is left
        give_back_recorded(&svc, &env);
        assert_eq!(svc.keys("kmix", "mute"), [KEY_VOLUME_MUTE]);
        assert_eq!(svc.keys("kmix", "mic_mute"), [A, B]);
        assert_eq!(mute::load_keys_record(&env), Ok(None));
        let before = svc.calls.borrow().len();
        give_back_recorded(&svc, &env);
        assert_eq!(svc.calls.borrow().len(), before, "no record: no call at all");
    }

    fn record_dir(dir: &crate::scratch::ScratchDir) -> std::path::PathBuf { dir.join(".local/state/sky-panel") }

    // review 1: a call that returned without an error is not the keys back: the record stays until the service shows them
    #[test]
    fn the_record_stays_until_the_keys_are_confirmed_on_the_stock_action() {
        let dir = crate::scratch::ScratchDir::new("keys-confirm");
        let env = env(&dir);
        let svc = Fake::with_stock(vec![seq(KEY_VOLUME_MUTE)], vec![seq(A), seq(B)]);
        register_all(&svc, &env, &duty(true)).unwrap();
        svc.refuse.borrow_mut().push(A);
        give_back_recorded(&svc, &env);
        assert_eq!(svc.keys("kmix", "mic_mute"), [B], "the service did not apply Mic Mute");
        let record = mute::load_keys_record(&env).unwrap().expect("the record is kept");
        assert!(record.taken.iter().any(|t| t.stock == "mic_mute" && t.keys.contains(&vec![A, 0, 0, 0])));
        svc.refuse.borrow_mut().clear();
        give_back_recorded(&svc, &env);
        assert_eq!(svc.keys("kmix", "mic_mute"), [B, A]);
        assert_eq!(mute::load_keys_record(&env), Ok(None));
    }

    // review 2a: an old build died with the keys on the panel's actions and wrote no record: the state itself is the record
    #[test]
    fn keys_left_on_the_panels_actions_without_a_record_are_returned() {
        let dir = crate::scratch::ScratchDir::new("keys-orphans");
        let env = env(&dir);
        let svc = Fake::with_stock(Vec::new(), Vec::new());
        svc.held.borrow_mut().insert((COMPONENT.into(), "mute".into()), vec![seq(KEY_VOLUME_MUTE)]);
        svc.held.borrow_mut().insert((COMPONENT.into(), "mic-mute".into()), vec![seq(A), seq(B)]);
        // the first thing this process finds out is that it does not answer for mute (or is not connected yet)
        apply(&svc, &env, &duty(false));
        assert_eq!(svc.keys("kmix", "mute"), [KEY_VOLUME_MUTE]);
        assert_eq!(svc.keys("kmix", "mic_mute"), [A, B]);
        assert_eq!(svc.keys(COMPONENT, "mute"), Vec::<i32>::new());
        assert_eq!(mute::load_keys_record(&env), Ok(None));
        // a key the stock action lacks and nobody of ours holds (the owner cleared it) is not invented
        let svc = Fake::with_stock(Vec::new(), vec![seq(A)]);
        apply(&svc, &env, &duty(false));
        assert_eq!(svc.keys("kmix", "mic_mute"), [A]);
        assert_eq!(svc.keys("kmix", "mute"), Vec::<i32>::new());
        assert_eq!(svc.called("set_stock"), 0);
    }

    // review 2b: a record that cannot be read is moved aside, not deleted, and the take does not overwrite it with an empty one
    #[test]
    fn an_unreadable_record_is_moved_aside_and_the_state_is_still_repaired() {
        let dir = crate::scratch::ScratchDir::new("keys-corrupt");
        let env = env(&dir);
        std::fs::create_dir_all(record_dir(&dir)).unwrap();
        std::fs::write(record_dir(&dir).join("mute-keys.json"), b"garbage").unwrap();
        let svc = Fake::with_stock(Vec::new(), vec![seq(A)]);
        svc.held.borrow_mut().insert((COMPONENT.into(), "mute".into()), vec![seq(KEY_VOLUME_MUTE)]);
        register_all(&svc, &env, &duty(true)).unwrap();
        assert_eq!(std::fs::read(record_dir(&dir).join("mute-keys.json.bad")).unwrap(), b"garbage");
        assert!(svc.called("set_stock mute") >= 1, "the orphan was returned first");
        assert_eq!(svc.keys(COMPONENT, "mute"), [KEY_VOLUME_MUTE]);
        let record = mute::load_keys_record(&env).unwrap().unwrap();
        assert!(record.taken.iter().any(|t| t.stock == "mute" && t.keys == [vec![KEY_VOLUME_MUTE, 0, 0, 0]]));
        assert!(record.taken.iter().any(|t| t.stock == "mic_mute"));
        // and the take alone, over an unreadable record
        std::fs::remove_file(record_dir(&dir).join("mute-keys.json.bad")).unwrap();
        std::fs::write(record_dir(&dir).join("mute-keys.json"), b"{").unwrap();
        let svc = Fake::with_stock(Vec::new(), vec![seq(A)]);
        take_stock(&svc, &env, &BINDINGS[5]).unwrap();
        assert_eq!(std::fs::read(record_dir(&dir).join("mute-keys.json.bad")).unwrap(), b"{");
        assert_eq!(mute::load_keys_record(&env).unwrap().unwrap().taken[0].keys, [vec![A, 0, 0, 0]]);
    }

    /// The keys are on the stock actions and nowhere else, with no record of a take.
    fn assert_keys_on_stock(svc: &Fake, env: &impl Fn(&str) -> Option<String>, case: &str) {
        assert_eq!(svc.keys("kmix", "mute"), [KEY_VOLUME_MUTE], "the stock action holds its key ({case})");
        assert_eq!(svc.keys("kmix", "mic_mute"), [A, B], "the stock action holds its keys ({case})");
        assert_eq!(mute::load_keys_record(env), Ok(None), "no record is left ({case})");
        for b in mute_bindings() {
            assert_eq!(svc.keys(COMPONENT, b.action), Vec::<i32>::new(), "{} holds none ({case})", b.action);
            assert_eq!(svc.called(&format!("inactive {}", b.action)), 1, "{} is set inactive ({case})", b.action);
        }
    }

    fn assert_keys_taken(svc: &Fake, case: &str) {
        assert_eq!(svc.keys("kmix", "mute"), Vec::<i32>::new(), "{case}");
        assert_eq!(svc.keys("kmix", "mic_mute"), Vec::<i32>::new(), "{case}");
        assert_eq!(svc.keys(COMPONENT, "mute"), [KEY_VOLUME_MUTE], "{case}");
        assert_eq!(svc.keys(COMPONENT, "mic-mute"), [A, B], "{case}");
    }

    // a take that fails half-way is given up whole, whichever binding it fails at: no key is left on no action
    #[test]
    fn a_take_that_fails_half_way_leaves_the_keys_on_the_stock_actions() {
        for b in mute_bindings() {
            let dir = crate::scratch::ScratchDir::new("keys-undone");
            let env = env(&dir);
            let svc = Fake::with_stock(vec![seq(KEY_VOLUME_MUTE)], vec![seq(A), seq(B)]);
            svc.failing.borrow_mut().push(format!("register_own {}", b.action));
            let wanted = duty(true);
            apply(&svc, &env, &wanted);
            assert_keys_on_stock(&svc, &env, b.action);
            assert!(!wanted.lock().holding);
            // the wish to take does not come again: the next registration takes them
            register_all(&svc, &env, &wanted).unwrap();
            assert_keys_taken(&svc, b.action);
            assert!(wanted.lock().holding);
        }
    }

    // the wish to take comes once, so a slow service is waited for: the take has the ordinary limit. The short one is for the
    // way back, which the panel's event loop may be waiting for
    #[test]
    fn the_take_has_the_ordinary_limit_and_the_give_back_the_short_one() {
        let dir = crate::scratch::ScratchDir::new("keys-limits");
        let env = env(&dir);
        let svc = Fake::with_stock(vec![seq(KEY_VOLUME_MUTE)], vec![seq(A), seq(B)]);
        let made = std::cell::RefCell::new(Vec::new());
        let ordinary = || { made.borrow_mut().push("ordinary"); Ok(&svc) };
        let short = || { made.borrow_mut().push("short"); Ok(&svc) };
        let life = duty(true);
        super::apply(ordinary, short, &env, &life).unwrap();
        assert_keys_taken(&svc, "taken");
        assert_eq!(made.take(), ["ordinary"], "the take");
        life.wanted.store(false, Ordering::SeqCst);
        super::apply(ordinary, short, &env, &life).unwrap();
        assert_keys_on_stock(&svc, &env, "given back");
        assert_eq!(made.take(), ["short"], "the give-back");
        // the panel is stopping: whatever the mute worker said last, nothing is taken any more
        life.wanted.store(true, Ordering::SeqCst);
        life.closed.store(true, Ordering::SeqCst);
        super::apply(ordinary, short, &env, &life).unwrap();
        assert_keys_on_stock(&svc, &env, "stopping");
        assert_eq!(made.take(), ["short"], "a change that comes behind the stop");
    }

    // no bus at the one moment the wish to take came: nothing is changed, and the next registration takes the keys
    #[test]
    fn a_take_that_found_no_bus_is_made_by_the_next_registration() {
        let dir = crate::scratch::ScratchDir::new("keys-no-bus");
        let env = env(&dir);
        let svc = Fake::with_stock(vec![seq(KEY_VOLUME_MUTE)], vec![seq(A), seq(B)]);
        let no_bus = || -> zbus::Result<&Fake> { Err(zbus::Error::Failure("no bus".into())) };
        let wanted = duty(true);
        assert!(super::apply(no_bus, no_bus, &env, &wanted).is_err());
        assert!(!wanted.lock().holding);
        assert_eq!(mute::load_keys_record(&env), Ok(None));
        register_all(&svc, &env, &wanted).unwrap();
        assert_keys_taken(&svc, "registered");
        assert!(wanted.lock().holding);
    }

    // the same through the registration, which registers the menu keys all the same
    #[test]
    fn a_registration_whose_take_fails_gives_the_keys_back_and_registers_the_menus() {
        for b in mute_bindings() {
            let dir = crate::scratch::ScratchDir::new("keys-undone-register");
            let env = env(&dir);
            let svc = Fake::with_stock(vec![seq(KEY_VOLUME_MUTE)], vec![seq(A), seq(B)]);
            svc.failing.borrow_mut().push(format!("register_own {}", b.action));
            let wanted = duty(true);
            let registered = register_all(&svc, &env, &wanted);
            assert_keys_on_stock(&svc, &env, b.action);
            assert!(!wanted.lock().holding);
            let menus: Vec<&Binding> = BINDINGS.iter().filter(|m| matches!(m.does, Does::Menu { .. })).collect();
            assert_eq!(menus.len(), 4);
            for m in menus {
                assert_eq!(svc.called(&format!("register_own {}", m.action)), 1, "{}", m.action);
            }
            registered.unwrap();
            register_all(&svc, &env, &wanted).unwrap();
            assert_keys_taken(&svc, b.action);
            assert!(wanted.lock().holding);
        }
    }

    // a return that failed is not forgotten: the record keeps it for the next change
    #[test]
    fn a_return_that_failed_once_is_done_at_the_next_change() {
        let dir = crate::scratch::ScratchDir::new("keys-return-failed");
        let env = env(&dir);
        let svc = Fake::with_stock(vec![seq(KEY_VOLUME_MUTE)], vec![seq(A), seq(B)]);
        // one `Duty` for the whole life, as in the panel: a fresh one repairs what it finds before its first change
        let life = duty(true);
        apply(&svc, &env, &life);
        assert_keys_taken(&svc, "taken");
        svc.failing.borrow_mut().push("set_stock mute".into());
        life.wanted.store(false, Ordering::SeqCst);
        apply(&svc, &env, &life);
        assert_eq!(svc.keys("kmix", "mute"), Vec::<i32>::new(), "the return of this key failed");
        assert!(mute::load_keys_record(&env).unwrap().is_some(), "the record is kept");
        apply(&svc, &env, &life);
        assert_eq!(svc.keys("kmix", "mute"), [KEY_VOLUME_MUTE]);
        assert_eq!(svc.keys("kmix", "mic_mute"), [A, B]);
        assert_eq!(mute::load_keys_record(&env), Ok(None));
    }
}
