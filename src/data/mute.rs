//! Global output and microphone mute, with the OSD and Plasma hand-over.
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zbus::blocking::Connection;
use zbus::message::{Flags, Message};

use crate::log;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind { Output, Microphone }
impl Kind {
    fn slot(self) -> usize { match self { Self::Output => 0, Self::Microphone => 1 } }
    pub fn name(self) -> &'static str { match self { Self::Output => "output", Self::Microphone => "microphone" } }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mode { pub on: bool, #[serde(rename = "muted")] pub muted_by_mode: Vec<String> }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dev { pub name: String, pub port: u32, pub volume: Vec<u32>, pub muted: bool }
impl Dev { fn id(&self) -> String { format!("{}.{}", self.name, self.port) } }
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect { SetMute { kind: Kind, index: u32, muted: bool }, Save }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pressed { pub muted: bool, pub percent: Option<u32> }
/// Two facts about one device: what the server last said of it, and the panel's own last mute command that no answer has shown
/// yet. The server confirms a command before the device has carried it out, so an answer may still show the state before it.
struct Known { said: Dev, owed: Option<bool> }
impl Known {
    /// What the device is taken to be: the commanded value until an answer shows it, then what the server says.
    fn muted(&self) -> bool { self.owed.unwrap_or(self.said.muted) }
}
#[derive(Default)]
pub struct Machine { pub output: Mode, pub microphone: Mode, devices: [HashMap<u32, Known>; 2] }
impl Machine {
    pub fn mode(&self, kind: Kind) -> &Mode { match kind { Kind::Output => &self.output, Kind::Microphone => &self.microphone } }
    fn mode_mut(&mut self, kind: Kind) -> &mut Mode { match kind { Kind::Output => &mut self.output, Kind::Microphone => &mut self.microphone } }
    pub fn fresh_connection(&mut self) { self.devices = Default::default(); }
    /// The one place a mute command is made: it is sent, and owed by the server until an answer shows it. A command that changes
    /// nothing owes nothing: no answer would come to settle it.
    fn command(&mut self, kind: Kind, index: u32, muted: bool, effects: &mut Vec<Effect>) {
        effects.push(Effect::SetMute { kind, index, muted });
        if let Some(known) = self.devices[kind.slot()].get_mut(&index) && known.muted() != muted { known.owed = Some(muted); }
    }
    fn apply(&mut self, kind: Kind, index: u32, on: bool, effects: &mut Vec<Effect>) {
        let Some(known) = self.devices[kind.slot()].get(&index) else { return };
        let id = known.said.id();
        let muted = known.muted();
        let mode = self.mode_mut(kind);
        if on && !muted {
            if !mode.muted_by_mode.contains(&id) { mode.muted_by_mode.push(id); effects.push(Effect::Save); }
            self.command(kind, index, true, effects);
        } else if !on && mode.muted_by_mode.contains(&id) {
            mode.muted_by_mode.retain(|known| known != &id);
            effects.push(Effect::Save);
            self.command(kind, index, false, effects);
        }
    }
    fn change_mode(&mut self, kind: Kind, on: bool) -> Vec<Effect> {
        let mut effects = Vec::new();
        if self.mode(kind).on != on { self.mode_mut(kind).on = on; effects.push(Effect::Save); }
        let indexes: Vec<_> = self.devices[kind.slot()].keys().copied().collect();
        for index in indexes { self.apply(kind, index, on, &mut effects); }
        effects
    }
    pub fn device(&mut self, kind: Kind, index: u32, dev: Dev) -> Vec<Effect> {
        let previous = self.devices[kind.slot()].remove(&index);
        // An answer that shows the commanded value settles it; one that differs is older than the command and no news of the mute.
        // A command is owed for the port it was sent for: on another port the device is a new one to the mode ([`Dev::id`]).
        let owed = previous.as_ref().filter(|old| old.said.port == dev.port).and_then(|old| old.owed).filter(|&owed| owed != dev.muted);
        let known = Known { said: dev, owed };
        let (port, muted) = (known.said.port, known.muted());
        let volume_changed = previous.as_ref().is_some_and(|old| old.said.volume != known.said.volume);
        self.devices[kind.slot()].insert(index, known);
        let mut effects = Vec::new();
        match previous {
            None => self.apply(kind, index, self.mode(kind).on, &mut effects),
            Some(old) if old.said.port != port => self.apply(kind, index, self.mode(kind).on, &mut effects),
            Some(old) if self.mode(kind).on && (volume_changed || (old.muted() && !muted)) => effects.extend(self.change_mode(kind, false)),
            _ => {}
        }
        effects
    }
    pub fn gone(&mut self, kind: Kind, index: u32) { self.devices[kind.slot()].remove(&index); }
    pub fn default_index(&self, kind: Kind, name: &str) -> Option<u32> {
        self.devices[kind.slot()].iter().find_map(|(&index, known)| (known.said.name == name).then_some(index))
    }
    pub fn press(&mut self, kind: Kind, default_index: Option<u32>) -> (Vec<Effect>, Option<Pressed>) {
        let Some(index) = default_index else { return (Vec::new(), None) };
        let Some(known) = self.devices[kind.slot()].get(&index) else { return (Vec::new(), None) };
        let was_muted = known.muted();
        let percent = known.said.volume.first().copied().map(crate::data::pulse::percent_of);
        if !was_muted { return (self.change_mode(kind, true), Some(Pressed { muted: true, percent })); }
        let mut effects = self.change_mode(kind, false);
        if !effects.contains(&Effect::SetMute { kind, index, muted: false }) { self.command(kind, index, false, &mut effects); }
        (effects, Some(Pressed { muted: false, percent }))
    }
    /// Without a default device there is nothing to mute, and the mode is not switched on, as with the key ([`Machine::press`]);
    /// switching it off needs none.
    pub fn set(&mut self, kind: Kind, on: bool, default_index: Option<u32>) -> Vec<Effect> {
        if on { return if default_index.is_some() { self.change_mode(kind, true) } else { Vec::new() }; }
        let mut effects = self.change_mode(kind, false);
        if let Some(index) = default_index.filter(|i| self.devices[kind.slot()].get(i).is_some_and(Known::muted)) {
            self.command(kind, index, false, &mut effects);
        }
        effects
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OsdSettings { pub mute_osd: bool, pub maximum: i32 }
impl OsdSettings {
    pub fn from_plasmaparc(text: &str) -> Self {
        let raise = kconfig_value(text, "RaiseMaximumVolume").is_some_and(kconfig_true);
        Self { mute_osd: kconfig_value(text, "MuteOsd").is_none_or(kconfig_true), maximum: if raise { 150 } else { 100 } }
    }
    pub fn read() -> Self {
        let text = config_path(&|key| std::env::var(key).ok()).and_then(|path| std::fs::read_to_string(path).ok()).unwrap_or_default();
        Self::from_plasmaparc(&text)
    }
}
fn kconfig_true(value: &str) -> bool { matches!(value.trim().to_ascii_lowercase().as_str(), "true" | "on" | "yes" | "1") }
fn kconfig_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let mut general = false;
    let mut found = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') { general = line == "[General]"; continue; }
        if let Some((name, value)) = line.split_once('=') && general && name.trim() == key { found = Some(value.trim()); }
    }
    found
}
pub fn osd_call(kind: Kind, after: Pressed) -> (&'static str, i32) {
    let percent = if after.muted { 0 } else { after.percent.unwrap_or(0) as i32 };
    match kind { Kind::Output => ("volumeChanged", percent), Kind::Microphone => ("microphoneVolumeChanged", percent) }
}
/// Sent and forgotten, as plasma-pa sends it: one send that expects no reply, so a plasmashell that hangs is not waited for. It goes
/// out on the sound worker's thread, which carries the press out; the thread that hears the keys only hands the press over.
fn osd_message<B: serde::Serialize + zbus::zvariant::DynamicType>(method: &str, body: &B) -> zbus::Result<Message> {
    Message::method_call(OSD_PATH, method)?.destination(OSD_NAME)?.interface(OSD_IFACE)?.with_flags(Flags::NoReplyExpected)?.build(body)
}
pub fn show_press(conn: &Connection, kind: Kind, after: Pressed) {
    let settings = OsdSettings::read();
    if !settings.mute_osd { return; }
    let (method, percent) = osd_call(kind, after);
    let message = match kind {
        Kind::Output => osd_message(method, &(percent, settings.maximum)),
        Kind::Microphone => osd_message(method, &(percent,)),
    };
    if let Err(e) = message.and_then(|m| conn.send(&m)) { log::warn("mute-osd-failed", &[("error", &e.to_string())]); }
}
const OSD_NAME: &str = "org.kde.plasmashell";
const OSD_PATH: &str = "/org/kde/osdService";
const OSD_IFACE: &str = "org.kde.osdService";

#[derive(Serialize, Deserialize)]
struct Saved { output: Mode, microphone: Mode }
fn config_path(env: &impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    env("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
        .or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".config"))).map(|d| d.join("plasmaparc"))
}
fn state_dir(env: &impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    env("XDG_STATE_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
        .or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".local/state"))).map(|d| d.join("sky-panel"))
}
fn state_path(env: &impl Fn(&str) -> Option<String>) -> Option<PathBuf> { state_dir(env).map(|d| d.join("mute")) }

/// The keys the panel took from plasma-pa's stock actions (`kmix` `mute`, `mic_mute`), exactly: the record of the take, written
/// before kglobalacceld is changed, read by the give-back (the clean stop, the repair at the next start, `sky-panel return-keys`
/// after a death without unwinding) and deleted when the keys are back. Lives next to the mute state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeysRecord { pub taken: Vec<TakenKeys> }
/// What was removed from one stock action: its name and the key sequences (as the service holds them).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakenKeys { pub stock: String, pub stock_friendly: String, pub keys: Vec<Vec<i32>> }
impl KeysRecord {
    /// Add `keys` removed from `stock`; a sequence already recorded stays once.
    pub fn add(&mut self, stock: &str, stock_friendly: &str, keys: &[Vec<i32>]) {
        let at = match self.taken.iter().position(|t| t.stock == stock) {
            Some(at) => at,
            None => { self.taken.push(TakenKeys { stock: stock.into(), stock_friendly: stock_friendly.into(), keys: Vec::new() }); self.taken.len() - 1 }
        };
        for key in keys { if !self.taken[at].keys.contains(key) { self.taken[at].keys.push(key.clone()); } }
    }
}
fn keys_record_path(env: &impl Fn(&str) -> Option<String>) -> Result<PathBuf, String> {
    state_dir(env).map(|d| d.join("mute-keys.json")).ok_or_else(|| "HOME and XDG_STATE_HOME are unset".to_string())
}
/// `Ok(None)` when there is no record; an unreadable one is an error (the caller decides what to do with it).
pub fn load_keys_record(env: &impl Fn(&str) -> Option<String>) -> Result<Option<KeysRecord>, String> {
    match std::fs::read(keys_record_path(env)?) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}
pub fn save_keys_record(record: &KeysRecord, env: &impl Fn(&str) -> Option<String>) -> Result<(), String> {
    let path = keys_record_path(env)?;
    if let Some(parent) = path.parent() { std::fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
    crate::atomic::replace(&path, &serde_json::to_vec(record).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}
/// An unreadable record is moved aside (`mute-keys.json.bad`, an older one there is replaced), never deleted: what it says may be
/// the only trace of keys that were taken. Returns where it went.
pub fn set_aside_keys_record(env: &impl Fn(&str) -> Option<String>) -> Result<PathBuf, String> {
    let path = keys_record_path(env)?;
    let aside = path.with_file_name("mute-keys.json.bad");
    std::fs::rename(&path, &aside).map_err(|e| e.to_string())?;
    Ok(aside)
}
pub fn delete_keys_record(env: &impl Fn(&str) -> Option<String>) -> Result<(), String> {
    match std::fs::remove_file(keys_record_path(env)?) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}
/// The crate's writer of "replace a file" (a link stays a link), plus the parent folder; a file it makes is closed to others.
fn atomic_write(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() { std::fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
    crate::atomic::replace_or_make(path, content, 0o600).map_err(|e| e.to_string())
}
pub fn save(machine: &Machine, env: &impl Fn(&str) -> Option<String>) -> Result<(), String> {
    let path = state_path(env).ok_or("HOME and XDG_STATE_HOME are unset")?;
    let json = serde_json::to_vec(&Saved { output: machine.output.clone(), microphone: machine.microphone.clone() }).map_err(|e| e.to_string())?;
    atomic_write(&path, &json)
}
fn parse_list(raw: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut item = String::new();
    let mut escaped = false;
    for ch in raw.chars() {
        if escaped { item.push(ch); escaped = false; }
        else if ch == '\\' { escaped = true; }
        else if ch == ',' { items.push(std::mem::take(&mut item)); }
        else { item.push(ch); }
    }
    if escaped { item.push('\\'); }
    if !item.is_empty() || !raw.is_empty() { items.push(item); }
    items
}
fn format_list(items: &[String]) -> String { items.iter().map(|s| s.replace('\\', "\\\\").replace(',', "\\,")).collect::<Vec<_>>().join(",") }
const KEYS: [&str; 4] = ["GlobalMuteSinks", "GlobalMuteSinksMutedDevices", "GlobalMuteSources", "GlobalMuteSourcesMutedDevices"];
fn plasma_values(machine: &Machine) -> [String; 4] {
    [machine.output.on.to_string(), format_list(&machine.output.muted_by_mode), machine.microphone.on.to_string(), format_list(&machine.microphone.muted_by_mode)]
}
fn edit_plasmaparc(text: &str, values: &[String; 4]) -> String {
    let mut result = String::new();
    let mut in_general = false;
    let mut found_general = false;
    let mut seen = [false; 4];
    for line in text.split_inclusive('\n') {
        if line.trim_start().starts_with('[') {
            if in_general { for i in 0..4 { if !seen[i] { result.push_str(&format!("{}={}\n", KEYS[i], values[i])); seen[i] = true; } } }
            in_general = line.trim() == "[General]";
            found_general |= in_general;
        }
        let key = line.split_once('=').map(|(key, _)| key.trim());
        if in_general && let Some(i) = KEYS.iter().position(|k| Some(*k) == key) {
            if !seen[i] { result.push_str(&format!("{}={}\n", KEYS[i], values[i])); seen[i] = true; }
        } else { result.push_str(line); }
    }
    if !found_general { if !result.is_empty() && !result.ends_with('\n') { result.push('\n'); } result.push_str("[General]\n"); }
    if in_general || !found_general { for i in 0..4 { if !seen[i] { if !result.ends_with('\n') { result.push('\n'); } result.push_str(&format!("{}={}\n", KEYS[i], values[i])); } } }
    result
}
fn notify_plasma() -> Result<(), String> {
    let session = crate::dbus::connect_session().map_err(|e| e.to_string())?;
    let body: HashMap<&str, Vec<Vec<u8>>> = HashMap::from([("General", KEYS.iter().map(|k| k.as_bytes().to_vec()).collect())]);
    session.emit_signal(None::<zbus::names::BusName<'_>>, "/plasmaparc", "org.kde.kconfig.notify", "ConfigChanged", &(body,)).map_err(|e| e.to_string())
}
fn read_plasma(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e.to_string()),
    }
}
fn write_plasma(machine: &Machine, env: &impl Fn(&str) -> Option<String>) -> Result<(), String> {
    let path = config_path(env).ok_or("HOME and XDG_CONFIG_HOME are unset")?;
    let old = read_plasma(&path)?;
    atomic_write(&path, edit_plasmaparc(&old, &plasma_values(machine)).as_bytes())?;
    if let Err(e) = notify_plasma() { log::warn("mute-config-notify", &[("error", &e)]); }
    Ok(())
}
/// The state the panel saved, if it did. A damaged file is kept beside and counts as none, so the state is taken from plasma-pa's config
/// again as at the very first start; left in place it kept the panel from answering for mute at every start.
fn saved(state: &std::path::Path) -> Result<Option<Machine>, String> {
    let text = match std::fs::read(state) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        text => text.map_err(|e| e.to_string())?,
    };
    match serde_json::from_slice::<Saved>(&text) {
        Ok(saved) => Ok(Some(Machine { output: saved.output, microphone: saved.microphone, ..Default::default() })),
        Err(e) => {
            log::warn("mute-state-set-aside", &[("error", &e.to_string())]);
            std::fs::rename(state, state.with_extension("broken")).map_err(|e| e.to_string())?;
            Ok(None)
        }
    }
}
pub fn take_over(env: &impl Fn(&str) -> Option<String>) -> Result<Machine, String> {
    let state = state_path(env).ok_or("HOME and XDG_STATE_HOME are unset")?;
    if let Some(machine) = saved(&state)? { return Ok(machine); }
    let plasma = match config_path(env) { Some(path) => read_plasma(&path)?, None => return Err("HOME and XDG_CONFIG_HOME are unset".into()) };
    let machine = Machine {
        output: Mode { on: kconfig_value(&plasma, KEYS[0]).is_some_and(kconfig_true), muted_by_mode: kconfig_value(&plasma, KEYS[1]).map(parse_list).unwrap_or_default() },
        microphone: Mode { on: kconfig_value(&plasma, KEYS[2]).is_some_and(kconfig_true), muted_by_mode: kconfig_value(&plasma, KEYS[3]).map(parse_list).unwrap_or_default() },
        ..Default::default()
    };
    save(&machine, env)?;
    if let Err(e) = write_plasma(&Machine::default(), env) {
        let _ = std::fs::remove_file(state);
        return Err(e);
    }
    Ok(machine)
}
pub fn give_back(machine: &Machine, env: &impl Fn(&str) -> Option<String>) -> Result<(), String> {
    write_plasma(machine, env)?;
    if let Some(path) = state_path(env) { std::fs::remove_file(path).map_err(|e| e.to_string())?; }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn dev(name: &str, port: u32, muted: bool, volume: u32) -> Dev { Dev { name: name.into(), port, muted, volume: vec![volume] } }
    #[test]
    fn new_sink_and_port_change_are_muted() {
        for kind in [Kind::Output, Kind::Microphone] {
            let mut m = Machine::default();
            m.device(kind, 1, dev("built-in", 0, false, 65536));
            m.press(kind, Some(1));
            assert!(m.device(kind, 2, dev("headset", 0, false, 65536)).contains(&Effect::SetMute { kind, index: 2, muted: true }));
            assert!(m.device(kind, 1, dev("built-in", 1, false, 65536)).contains(&Effect::SetMute { kind, index: 1, muted: true }));
        }
    }
    #[test]
    fn volume_change_disables_only_our_mutes_and_echo_does_not() {
        let mut m = Machine::default();
        m.device(Kind::Output, 1, dev("a", 0, false, 65536));
        m.device(Kind::Output, 2, dev("b", 0, true, 65536));
        m.press(Kind::Output, Some(1));
        assert!(m.device(Kind::Output, 1, dev("a", 0, true, 65536)).is_empty());
        assert!(m.output.on);
        let effects = m.device(Kind::Output, 1, dev("a", 0, true, 32768));
        assert!(!m.output.on);
        assert!(effects.contains(&Effect::SetMute { kind: Kind::Output, index: 1, muted: false }));
        assert!(!effects.contains(&Effect::SetMute { kind: Kind::Output, index: 2, muted: false }));
    }
    #[test]
    fn default_muted_elsewhere_is_unmuted_and_microphone_behaves_the_same() {
        for kind in [Kind::Output, Kind::Microphone] {
            let mut m = Machine::default();
            m.device(kind, 1, dev("other", 0, true, 65536));
            let (effects, after) = m.press(kind, Some(1));
            assert_eq!(after, Some(Pressed { muted: false, percent: Some(100) }));
            assert!(effects.contains(&Effect::SetMute { kind, index: 1, muted: false }));
            m.device(kind, 1, dev("other", 0, false, 65536));
            assert!(m.set(kind, true, Some(1)).contains(&Effect::SetMute { kind, index: 1, muted: true }));
        }
    }
    #[test]
    fn without_a_default_device_the_mode_is_not_switched_on_but_can_be_switched_off() {
        let mut m = Machine::default();
        m.device(Kind::Output, 1, dev("speaker", 0, false, 65536));
        assert_eq!(m.set(Kind::Microphone, true, None), []);
        assert!(!m.microphone.on);
        assert_eq!(m.device(Kind::Microphone, 7, dev("headset", 0, false, 65536)), [], "the next microphone is not muted");
        assert!(m.set(Kind::Output, true, Some(1)).contains(&Effect::SetMute { kind: Kind::Output, index: 1, muted: true }));
        assert!(m.output.on);
        assert!(m.set(Kind::Output, false, None).contains(&Effect::SetMute { kind: Kind::Output, index: 1, muted: false }));
        assert!(!m.output.on);
    }
    #[test]
    fn two_quick_presses_follow_the_issued_mute() {
        let mut m = Machine::default();
        m.device(Kind::Output, 1, dev("speaker", 0, false, 65536));
        assert!(m.press(Kind::Output, Some(1)).1.unwrap().muted);
        assert!(!m.press(Kind::Output, Some(1)).1.unwrap().muted);
        assert!(!m.output.on);
    }
    #[test]
    fn an_answer_older_than_the_modes_own_mute_is_not_someone_unmuting() {
        for kind in [Kind::Output, Kind::Microphone] {
            let mut m = Machine::default();
            m.device(kind, 1, dev("built-in", 0, false, 65536));
            m.press(kind, Some(1));
            m.device(kind, 1, dev("built-in", 0, true, 65536));
            let plugged = || dev("headset", 0, false, 65536);
            assert!(m.device(kind, 2, plugged()).contains(&Effect::SetMute { kind, index: 2, muted: true }));
            for _ in 0..2 {
                assert_eq!(m.device(kind, 2, plugged()), [], "the mute is on its way");
                assert!(m.mode(kind).on);
            }
            assert_eq!(m.device(kind, 2, dev("headset", 0, true, 65536)), []);
            assert!(m.mode(kind).on);
            let effects = m.device(kind, 2, plugged());
            assert!(!m.mode(kind).on, "someone unmuted it");
            assert!(effects.contains(&Effect::SetMute { kind, index: 1, muted: false }));
            assert_eq!(m.device(kind, 2, dev("headset", 0, true, 65536)), []);
            assert!(!m.press(kind, Some(2)).1.unwrap().muted, "someone muted it: nothing was owed for a device that was unmuted already");
        }
    }
    #[test]
    fn a_changed_volume_ends_the_mode_before_the_mute_is_seen_too() {
        let mut m = Machine::default();
        m.device(Kind::Output, 1, dev("a", 0, false, 65536));
        m.press(Kind::Output, Some(1));
        let effects = m.device(Kind::Output, 1, dev("a", 0, false, 32768));
        assert!(!m.output.on);
        assert!(effects.contains(&Effect::SetMute { kind: Kind::Output, index: 1, muted: false }));
        assert_eq!(m.device(Kind::Output, 1, dev("a", 0, true, 32768)), [], "the mute shows, the unmute is on its way");
        assert!(m.press(Kind::Output, Some(1)).1.unwrap().muted, "the device is taken to be unmuted");
    }
    #[test]
    fn config_roundtrip_and_preservation() {
        let list = vec!["a,b\\c".into(), "x".into()];
        assert_eq!(parse_list(&format_list(&list)), list);
        let input = "[Other]\nx=1\n[General]\nKeep=this\nGlobalMuteSinks=true\n[Tail]\nz=2\n";
        let output = edit_plasmaparc(input, &plasma_values(&Machine::default()));
        assert!(output.starts_with("[Other]\nx=1\n[General]\nKeep=this\nGlobalMuteSinks=false\n"));
        assert!(output.ends_with("[Tail]\nz=2\n"));
    }
    #[test]
    fn keys_record_round_trips_merges_and_is_deleted() {
        let scratch = crate::scratch::ScratchDir::new("keys-record");
        let env = |key: &str| match key { "HOME" => Some(scratch.path().to_string_lossy().into_owned()), _ => None };
        assert_eq!(load_keys_record(&env), Ok(None));
        let mut record = KeysRecord::default();
        record.add("mic_mute", "Mute Microphone", &[vec![0x0100_0113, 0, 0, 0]]);
        record.add("mic_mute", "Mute Microphone", &[vec![0x0100_0113, 0, 0, 0], vec![0x1100_0071, 0, 0, 0]]);
        save_keys_record(&record, &env).unwrap();
        assert_eq!(load_keys_record(&env), Ok(Some(record.clone())));
        assert_eq!(record.taken[0].keys.len(), 2);
        std::fs::write(keys_record_path(&env).unwrap(), b"not json").unwrap();
        assert!(load_keys_record(&env).is_err());
        save_keys_record(&record, &env).unwrap();
        delete_keys_record(&env).unwrap();
        assert_eq!(load_keys_record(&env), Ok(None));
        delete_keys_record(&env).unwrap();
    }
    #[test]
    fn osd_settings() { assert_eq!(OsdSettings::from_plasmaparc("[General]\nMuteOsd=false\nRaiseMaximumVolume=true\n"), OsdSettings { mute_osd: false, maximum: 150 }); }
    #[test]
    fn existing_state_wins_over_plasmaparc() {
        let scratch = crate::scratch::ScratchDir::new("mute-handover");
        let env = |key: &str| match key {
            "HOME" => Some(scratch.path().to_string_lossy().into_owned()),
            _ => None,
        };
        let mut saved = Machine::default();
        saved.microphone.on = true;
        saved.microphone.muted_by_mode.push("headset.0".into());
        save(&saved, &env).unwrap();
        let config = config_path(&env).unwrap();
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let plasma = "[General]\nGlobalMuteSinks=true\nOther=kept\n";
        std::fs::write(&config, plasma).unwrap();
        let adopted = take_over(&env).unwrap();
        assert_eq!(adopted.microphone, saved.microphone);
        assert!(!adopted.output.on);
        assert_eq!(std::fs::read_to_string(config).unwrap(), plasma);
    }
    #[test]
    fn the_writer_keeps_a_link_a_link_and_a_files_mode() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = crate::scratch::ScratchDir::new("mute-writer");
        let (config, dotfiles) = (scratch.path().join("config"), scratch.path().join("dotfiles"));
        std::fs::create_dir(&config).unwrap();
        std::fs::create_dir(&dotfiles).unwrap();
        let file = dotfiles.join("plasmaparc");
        std::fs::write(&file, "old").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
        let link = config.join("plasmaparc");
        std::os::unix::fs::symlink("../dotfiles/plasmaparc", &link).unwrap();
        atomic_write(&link, b"new").unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink(), "the link became a file");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o7777, 0o640);
        assert_eq!(std::fs::read_dir(&config).unwrap().count(), 1);
        let state = scratch.path().join("state/mute");
        atomic_write(&state, b"state").unwrap();
        assert_eq!(std::fs::read_to_string(&state).unwrap(), "state");
        assert_eq!(std::fs::metadata(&state).unwrap().permissions().mode() & 0o777, 0o600);
    }
    #[test]
    fn a_damaged_state_file_is_set_aside_and_not_an_end_of_the_mute_mode() {
        let scratch = crate::scratch::ScratchDir::new("mute-damaged");
        let state = scratch.path().join("mute");
        assert_eq!(saved(&state).map(|m| m.is_none()), Ok(true), "none yet");
        std::fs::write(&state, b"{\"output\":{\"on\"").unwrap();
        assert_eq!(saved(&state).map(|m| m.is_none()), Ok(true));
        assert!(!state.exists() && state.with_extension("broken").exists());
        std::fs::write(&state, br#"{"output":{"on":true,"muted":["a.0"]},"microphone":{"on":false,"muted":[]}}"#).unwrap();
        assert!(saved(&state).unwrap().is_some_and(|m| m.output.on));
    }
}
