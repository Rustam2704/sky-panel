//! One layout supplies both the painter and the hit test.

use crate::wayland::kit::{R, inside};
use crate::data::power_menu::{BatteryStatus, Mode, PowerSnapshot, raw_to_percent};
use crate::data::strings::Strings;

pub const WIDTH: i32 = 572;
pub const BASE_PT: f64 = 10.0;
pub const MODE_PT: f64 = 13.0;
const MARGIN: f64 = 16.0;
const INNER: f64 = 540.0;

#[derive(Clone, Debug, PartialEq, Eq)]
/// What a point of the menu stands for. `Touchscreen` carries the KWin device name of its row, not the row's place in the snapshot:
/// the worker publishes a new snapshot at any time (a device added, removed, re-mapped), and a press, a confirmation and the command
/// must stay with the device that was pressed.
pub enum Hit { Slider(usize), Mode(Mode), Touchpad, Touchscreen(String), TurnOff, Cancel, Gear }

#[derive(Clone, Debug, PartialEq)]
pub enum Draw {
    Label { text: String, pt: f64, danger: bool },
    BrightnessIcon,
    Slider { percent: u32 },
    Mode { title: &'static str, description: String, chosen: bool, enabled: bool },
    Switch { label: String, on: bool },
    Button { label: String },
    Gear,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item { pub rect: R, pub draw: Draw, pub hit: Option<Hit> }

#[derive(Clone, Debug, PartialEq)]
pub struct Scene { pub items: Vec<Item>, pub focus: Vec<Hit>, pub height: i32 }

impl Scene {
    pub fn hit(&self, pos: (f64, f64)) -> Option<Hit> {
        self.items.iter().rev().find(|i| i.hit.is_some() && inside(i.rect, pos)).and_then(|i| i.hit.clone())
    }
    pub fn rect(&self, hit: &Hit) -> Option<R> { self.items.iter().find(|i| i.hit.as_ref() == Some(hit)).map(|i| i.rect) }
}

pub struct View<'a> {
    pub snapshot: &'a PowerSnapshot,
    pub warning: Option<Hit>,
    pub dragging: Option<(usize, u32)>,
    /// The outputs' connector and description (`eDP-1`, `Built-in Screen`): the name of each touchscreen's screen.
    pub screens: &'a [(String, String)],
}

/// The input switches in the menu's order with their state: the touchpad, then each touchscreen.
pub fn inputs(snap: &PowerSnapshot) -> Vec<(Hit, bool)> {
    snap.touchpad.map(|on| (Hit::Touchpad, on)).into_iter()
        .chain(snap.touchscreens.iter().map(|t| (Hit::Touchscreen(t.device.clone()), t.on))).collect()
}

/// A switch's text. With two touchscreens or more each names its screen as the compositor describes it (the same name the
/// display settings show), the connector when there is no description, the device when it is mapped to no screen.
fn input_label(hit: &Hit, snap: &PowerSnapshot, screens: &[(String, String)], s: &Strings) -> String {
    let Hit::Touchscreen(device) = hit else { return s.t("power.touchpad").to_string() };
    let base = s.t("power.touchscreen");
    let Some(touch) = snap.touchscreens.iter().find(|t| t.device == *device).filter(|_| snap.touchscreens.len() >= 2) else { return base.to_string() };
    let screen = screens.iter().find(|(name, _)| *name == touch.output).map(|(_, description)| description.as_str()).filter(|d| !d.is_empty())
        .unwrap_or(if touch.output.is_empty() { touch.device.as_str() } else { touch.output.as_str() });
    format!("{base} · {screen}")
}

/// The mode rows: the mode, its title, the key of its description in `strings/<lang>.json` (the TLP profiles of this machine).
pub const MODES: [(Mode, &str, &str); 4] = [
    (Mode::Auto, "Auto", "power.mode.auto.tlp.desc"),
    (Mode::Performance, "Turbo", "power.mode.performance.tlp.desc"),
    (Mode::Balanced, "Balance", "power.mode.balanced.tlp.desc"),
    (Mode::PowerSaver, "Eco", "power.mode.saver.tlp.desc"),
];

fn label(items: &mut Vec<Item>, text: String, rect: R, pt: f64, danger: bool) {
    items.push(Item { rect, draw: Draw::Label { text, pt, danger }, hit: None });
}

fn battery_line(snapshot: &PowerSnapshot, s: &Strings) -> String {
    let Some(battery) = &snapshot.battery else { return s.t("battery.none").to_string() };
    let state = s.t(match battery.status {
        BatteryStatus::Charging => "battery.state.charging",
        BatteryStatus::Full => "battery.state.full",
        BatteryStatus::Discharging => "battery.state.discharging",
        BatteryStatus::NotCharging => "battery.state.plugged_not_charging",
        BatteryStatus::Unknown => "power.unknown",
    });
    let percent = battery.percent.map_or_else(|| s.t("power.unknown").to_string(), |n| n.to_string());
    let mut line = s.t("power.battery").replace("{0}", &percent).replace("{1}", state);
    if let Some(health) = battery.health {
        line.push_str(" · ");
        line.push_str(&s.t("power.health").replace("{0}", &health.to_string()));
    }
    line
}

pub fn build(view: &View<'_>, s: &Strings) -> Scene {
    let mut items = Vec::new();
    let mut focus = Vec::new();
    let snap = view.snapshot;
    label(&mut items, battery_line(snap, s), (MARGIN, 16.0, INNER, 13.0), 9.0, false);
    let mut y = 41.0;
    let many = snap.displays.len() >= 2;
    for (i, display) in snap.displays.iter().enumerate() {
        if many {
            label(&mut items, display.label.clone(), (MARGIN, y, INNER, 13.0), 9.0, false);
            y += 17.0;
        }
        items.push(Item { rect: (16.0, y, 48.0, 48.0), draw: Draw::BrightnessIcon, hit: None });
        let percent = view.dragging.filter(|(index, _)| *index == i).map_or_else(|| raw_to_percent(display.brightness, display.max), |(_, value)| value);
        items.push(Item { rect: (76.0, y, 480.0, 48.0), draw: Draw::Slider { percent }, hit: Some(Hit::Slider(i)) });
        focus.push(Hit::Slider(i));
        y += 48.0;
        if i + 1 < snap.displays.len() { y += 8.0; }
    }
    if !snap.displays.is_empty() { y += 12.0; }
    for (i, (mode, title, desc)) in MODES.into_iter().enumerate() {
        if i > 0 { y += 12.0; }
        let hit = Hit::Mode(mode);
        items.push(Item { rect: (MARGIN, y, INNER, 50.0), draw: Draw::Mode { title, description: s.t(desc).to_string(), chosen: snap.mode == mode || snap.active == Some(mode), enabled: !snap.mode_busy }, hit: (!snap.mode_busy).then_some(hit.clone()) });
        focus.push(hit);
        y += 50.0;
    }
    let present = inputs(snap);
    if !present.is_empty() { y += 12.0; }
    if view.warning.is_some() {
        label(&mut items, s.t("power.input.warning").to_string(), (MARGIN, y, INNER, 18.0), 9.0, true);
        let buttons_y = y + 24.0;
        for (hit, text, x) in [(Hit::TurnOff, s.t("power.input.turn_off"), MARGIN), (Hit::Cancel, s.t("power.input.cancel"), MARGIN + 276.0)] {
            items.push(Item { rect: (x, buttons_y, 264.0, 38.0), draw: Draw::Button { label: text.to_string() }, hit: Some(hit.clone()) });
            focus.push(hit);
        }
        y += present.len() as f64 * 38.0 + (present.len().saturating_sub(1)) as f64 * 12.0;
    } else {
        for (i, (hit, on)) in present.into_iter().enumerate() {
            if i > 0 { y += 12.0; }
            items.push(Item { rect: (MARGIN, y, INNER, 38.0), draw: Draw::Switch { label: input_label(&hit, snap, view.screens, s), on }, hit: Some(hit.clone()) });
            focus.push(hit);
            y += 38.0;
        }
    }
    y += 12.0;
    if snap.mode_failed { label(&mut items, s.t("power.failed").to_string(), (MARGIN, y, INNER - 46.0, 38.0), 9.0, true); }
    items.push(Item { rect: (522.0, y, 34.0, 38.0), draw: Draw::Gear, hit: Some(Hit::Gear) });
    focus.push(Hit::Gear);
    Scene { items, focus, height: (y + 38.0 + 16.0) as i32 }
}
