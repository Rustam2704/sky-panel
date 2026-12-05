//! The Mute and Mic Mute keys: the panel answers for mute while it is installed (owner, 04.12.2026).
//!
//! Stock Plasma runs these keys in plasma-pa's kded module (`audioshortcutsservice`, 6.2 to master), and its key only
//! toggles plasma-pa's own global-mute flag (`GlobalMuteSinks` / `GlobalMuteSources` in `plasmaparc`). A device muted
//! by anything else (the panel's menu, pavucontrol, a program) stayed muted however often the key was pressed: a trace
//! on 04.12 13:32 caught 76 presses, and the speaker did not change once (REGISTER P365). Here the key decides by the
//! device. The sound server toggles the default device's mute (`pactl set-sink-mute @DEFAULT_SINK@ toggle`: reading and
//! changing it in one server call, so two fast presses are two toggles and none is lost). plasmashell's OSD then shows
//! the result the way plasma-pa showed it: `showMute` / `showMicMute` call `volumeChanged(percent, 100 | 150)` /
//! `microphoneVolumeChanged(percent)` with 0 when muted, only while `MuteOsd` is on (default true), and the maximum
//! follows `RaiseMaximumVolume` (default false), both read from `plasmaparc`. The keys themselves are taken from plasma-pa
//! and given back by `dbus::kglobalaccel`.

use std::path::PathBuf;

use zbus::blocking::Connection;

use crate::data::audio_menu::{AudioBus, first_percent};
use crate::log;

/// Which default device a key mutes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    Output,
    Microphone,
}

impl Device {
    /// `pactl` set, get-mute and get-volume commands, and the server's alias of the default device.
    fn pactl(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Device::Output => ("set-sink-mute", "get-sink-mute", "get-sink-volume", "@DEFAULT_SINK@"),
            Device::Microphone => ("set-source-mute", "get-source-mute", "get-source-volume", "@DEFAULT_SOURCE@"),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Device::Output => "output",
            Device::Microphone => "microphone",
        }
    }
}

/// What the device holds after the toggle; `percent` is `None` when the volume could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct After {
    pub muted: bool,
    pub percent: Option<u32>,
}

/// `pactl` in the C locale: `get-*-mute` prints `Mute: yes|no` in English only there.
fn pactl(bus: &dyn AudioBus, args: &[&str]) -> Result<String, String> {
    let mut argv = vec!["LC_ALL=C", "pactl"];
    argv.extend_from_slice(args);
    bus.run("env", &argv)
}

/// `Mute: yes` / `Mute: no`.
fn parse_mute(text: &str) -> Result<bool, String> {
    match text.trim().strip_prefix("Mute:").map(str::trim) {
        Some("yes") => Ok(true),
        Some("no") => Ok(false),
        _ => Err(format!("unexpected mute answer {:?}", text.trim())),
    }
}

/// The server flips the default device's mute; then its new state is read back.
pub fn toggle(bus: &dyn AudioBus, device: Device) -> Result<After, String> {
    let (set, get_mute, get_volume, name) = device.pactl();
    pactl(bus, &[set, name, "toggle"])?;
    let muted = parse_mute(&pactl(bus, &[get_mute, name])?)?;
    let percent = pactl(bus, &[get_volume, name]).ok().and_then(|text| first_percent(&text));
    Ok(After { muted, percent })
}

/// plasma-pa's two OSD settings (`globalconfig.kcfg`, group `[General]` of `plasmaparc`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OsdSettings {
    pub mute_osd: bool,
    pub maximum: i32,
}

impl OsdSettings {
    pub fn from_plasmaparc(text: &str) -> OsdSettings {
        let raise = kconfig_bool(text, "RaiseMaximumVolume").unwrap_or(false);
        OsdSettings { mute_osd: kconfig_bool(text, "MuteOsd").unwrap_or(true), maximum: if raise { 150 } else { 100 } }
    }

    /// The file as it is now; a missing or unreadable file is the defaults.
    pub fn read() -> OsdSettings {
        let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
        let text = config.and_then(|dir| std::fs::read_to_string(dir.join("plasmaparc")).ok()).unwrap_or_default();
        OsdSettings::from_plasmaparc(&text)
    }
}

/// A Bool of group `[General]` as KConfig reads it (`true`, `on`, `yes`, `1`, any case, are true); absent is `None`.
fn kconfig_bool(text: &str, key: &str) -> Option<bool> {
    let mut general = false;
    let mut value = None;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            general = line == "[General]";
            continue;
        }
        let Some((k, raw)) = line.split_once('=') else { continue };
        if general && k.trim() == key {
            value = Some(matches!(raw.trim().to_ascii_lowercase().as_str(), "true" | "on" | "yes" | "1"));
        }
    }
    value
}

/// The OSD call of one toggle: the method and its percent (0 when muted, as plasma-pa's `showMute(0)`).
pub fn osd_call(device: Device, after: After) -> (&'static str, i32) {
    let percent = if after.muted { 0 } else { after.percent.unwrap_or(0) as i32 };
    match device {
        Device::Output => ("volumeChanged", percent),
        Device::Microphone => ("microphoneVolumeChanged", percent),
    }
}

/// One key press: toggle, then the OSD. Runs on the global-shortcuts worker thread (blocking calls are fine there).
pub fn press(conn: &Connection, bus: &dyn AudioBus, device: Device) {
    let after = match toggle(bus, device) {
        Ok(after) => after,
        Err(e) => {
            log::warn("mute-key-failed", &[("device", device.name()), ("error", &e)]);
            return;
        }
    };
    log::info("mute-key", &[("device", device.name()), ("muted", if after.muted { "yes" } else { "no" })]);
    let settings = OsdSettings::read();
    if !settings.mute_osd {
        return;
    }
    let (method, percent) = osd_call(device, after);
    let sent = match device {
        Device::Output => conn.call_method(Some(OSD_NAME), OSD_PATH, Some(OSD_IFACE), method, &(percent, settings.maximum)),
        Device::Microphone => conn.call_method(Some(OSD_NAME), OSD_PATH, Some(OSD_IFACE), method, &(percent,)),
    };
    if let Err(e) = sent {
        log::warn("mute-osd-failed", &[("error", &e.to_string())]);
    }
}

const OSD_NAME: &str = "org.kde.plasmashell";
const OSD_PATH: &str = "/org/kde/osdService";
const OSD_IFACE: &str = "org.kde.osdService";

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A sound server with one mute flag and a fixed volume line.
    struct Server {
        muted: Mutex<bool>,
        calls: Mutex<Vec<String>>,
    }

    impl AudioBus for Server {
        fn run(&self, program: &str, args: &[&str]) -> Result<String, String> {
            self.calls.lock().unwrap().push(std::iter::once(program).chain(args.iter().copied()).collect::<Vec<_>>().join(" "));
            let mut muted = self.muted.lock().unwrap();
            match args {
                ["LC_ALL=C", "pactl", "set-sink-mute" | "set-source-mute", _, "toggle"] => { *muted = !*muted; Ok(String::new()) }
                ["LC_ALL=C", "pactl", "get-sink-mute" | "get-source-mute", _] => Ok(format!("Mute: {}\n", if *muted { "yes" } else { "no" })),
                ["LC_ALL=C", "pactl", "get-sink-volume", _] => Ok("Volume: front-left: 46531 /  71% / -8.92 dB\n".into()),
                _ => Err("unknown".into()),
            }
        }
        fn read_keysound(&self) -> Result<bool, String> { Ok(false) }
        fn read_echo(&self) -> Result<bool, String> { Ok(false) }
        fn write_keysound(&self, _on: bool) -> Result<(), String> { Ok(()) }
        fn write_echo(&self, _on: bool) -> Result<(), String> { Ok(()) }
    }

    // P365: whatever muted the device, the key's next press unmutes it, and the one after mutes it again
    #[test]
    fn the_key_follows_the_device_not_a_flag() {
        let server = Server { muted: Mutex::new(true), calls: Mutex::new(Vec::new()) };
        assert_eq!(toggle(&server, Device::Output), Ok(After { muted: false, percent: Some(71) }));
        assert_eq!(toggle(&server, Device::Output), Ok(After { muted: true, percent: Some(71) }));
        assert_eq!(server.calls.lock().unwrap()[..3], [
            "env LC_ALL=C pactl set-sink-mute @DEFAULT_SINK@ toggle",
            "env LC_ALL=C pactl get-sink-mute @DEFAULT_SINK@",
            "env LC_ALL=C pactl get-sink-volume @DEFAULT_SINK@",
        ]);
        // the microphone's volume could not be read: the toggle still counts
        assert_eq!(toggle(&server, Device::Microphone), Ok(After { muted: false, percent: None }));
    }

    #[test]
    fn the_osd_shows_zero_when_muted_and_the_volume_otherwise() {
        assert_eq!(osd_call(Device::Output, After { muted: true, percent: Some(71) }), ("volumeChanged", 0));
        assert_eq!(osd_call(Device::Output, After { muted: false, percent: Some(71) }), ("volumeChanged", 71));
        assert_eq!(osd_call(Device::Microphone, After { muted: false, percent: None }), ("microphoneVolumeChanged", 0));
    }

    #[test]
    fn plasma_pa_osd_settings_and_their_defaults() {
        assert_eq!(OsdSettings::from_plasmaparc(""), OsdSettings { mute_osd: true, maximum: 100 });
        assert_eq!(OsdSettings::from_plasmaparc("[General]\nRaiseMaximumVolume=true\nMuteOsd=false\n"), OsdSettings { mute_osd: false, maximum: 150 });
        assert_eq!(OsdSettings::from_plasmaparc("[Other]\nRaiseMaximumVolume=true\n"), OsdSettings { mute_osd: true, maximum: 100 });
    }

    #[test]
    fn a_mute_answer_is_yes_or_no() {
        assert_eq!(parse_mute("Mute: yes\n"), Ok(true));
        assert_eq!(parse_mute("Mute: no"), Ok(false));
        assert!(parse_mute("Звук: да").is_err());
    }
}
