//! One layout supplies both the painter and the hit test.

use crate::wayland::kit::{R, inside};
use crate::data::power_menu::{BatteryStatus, Mode, PowerSnapshot, raw_to_percent};
use crate::data::strings::Strings;

use crate::wayland::kit::scale::{BUTTON, GAP, GROUP, PAD, ROW, ROW2};

pub const WIDTH: i32 = 440;
/// The width between the first and the last column.
const INNER: f64 = WIDTH as f64 - 2.0 * PAD;
/// A row with its own background (a mode, a switch) reaches this far past the content columns: its text starts at `PAD`
/// like everything else, and the hover and the chosen tint are not cut at the text.
pub const BLEED: f64 = 12.0;
/// Header caption line and the tinted caption lines.
const CAPTION_LINE: f64 = 14.0;
/// The column of a display's brightness icon; the slider starts after it.
const ICON_COLUMN: f64 = 24.0;

#[derive(Clone, Debug, PartialEq, Eq)]
/// What a point of the menu stands for. `Touchscreen` carries the KWin device name of its row, not the row's place in the snapshot:
/// the worker publishes a new snapshot at any time (a device added, removed, re-mapped), and a press, a confirmation and the command
/// must stay with the device that was pressed.
pub enum Hit { Slider(usize), Mode(Mode), Touchpad, Touchscreen(String), TurnOff, Cancel, Gear }

#[derive(Clone, Debug, PartialEq)]
pub enum Draw {
    /// The battery: its level in the menu's one big size, the state and health beside it.
    Header { value: String, caption: String },
    /// A caption line: a display's name, the warning, a failure.
    Label { text: String, danger: bool },
    BrightnessIcon,
    Slider { percent: u32 },
    /// `chosen`: the mode set in the menu. `now`: the mode that actually runs while Auto is chosen (it is not the chosen one).
    Mode { title: &'static str, description: String, chosen: bool, now: bool, enabled: bool },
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

fn label(items: &mut Vec<Item>, text: String, rect: R, danger: bool) {
    items.push(Item { rect, draw: Draw::Label { text, danger }, hit: None });
}

/// The battery as a value and a caption: `78 %` and `discharging · health 91%`; without a battery the value says so.
fn battery_header(snapshot: &PowerSnapshot, s: &Strings) -> (String, String) {
    let Some(battery) = &snapshot.battery else { return (s.t("battery.none").to_string(), String::new()) };
    let state = s.t(match battery.status {
        BatteryStatus::Charging => "battery.state.charging",
        BatteryStatus::Full => "battery.state.full",
        BatteryStatus::Discharging => "battery.state.discharging",
        BatteryStatus::NotCharging => "battery.state.plugged_not_charging",
        BatteryStatus::Unknown => "power.unknown",
    });
    let value = battery.percent.map_or_else(|| "–".to_string(), |n| format!("{n} %"));
    let mut caption = state.to_string();
    if let Some(health) = battery.health {
        caption.push_str(" · ");
        caption.push_str(&s.t("power.health").replace("{0}", &health.to_string()));
    }
    (value, caption)
}

pub fn build(view: &View<'_>, s: &Strings) -> Scene {
    let mut items = Vec::new();
    let mut focus = Vec::new();
    let snap = view.snapshot;
    let width = f64::from(WIDTH);
    let (value, caption) = battery_header(snap, s);
    items.push(Item { rect: (PAD, PAD, INNER - BUTTON, BUTTON), draw: Draw::Header { value, caption }, hit: None });
    items.push(Item { rect: (width - PAD - BUTTON, PAD, BUTTON, BUTTON), draw: Draw::Gear, hit: Some(Hit::Gear) });
    let mut y = PAD + BUTTON;
    let many = snap.displays.len() >= 2;
    for (i, display) in snap.displays.iter().enumerate() {
        y += GROUP;
        if many {
            label(&mut items, display.label.clone(), (PAD, y, INNER, CAPTION_LINE), false);
            y += CAPTION_LINE;
        }
        items.push(Item { rect: (PAD, y, ICON_COLUMN, ROW), draw: Draw::BrightnessIcon, hit: None });
        let percent = view.dragging.filter(|(index, _)| *index == i).map_or_else(|| raw_to_percent(display.brightness, display.max), |(_, value)| value);
        items.push(Item { rect: (PAD + ICON_COLUMN, y, INNER - ICON_COLUMN, ROW), draw: Draw::Slider { percent }, hit: Some(Hit::Slider(i)) });
        focus.push(Hit::Slider(i));
        y += ROW;
    }
    y += GROUP;
    for (i, (mode, title, desc)) in MODES.into_iter().enumerate() {
        if i > 0 { y += GAP; }
        let hit = Hit::Mode(mode);
        let draw = Draw::Mode { title, description: s.t(desc).to_string(), chosen: snap.mode == mode, now: snap.mode != mode && snap.active == Some(mode), enabled: !snap.mode_busy };
        items.push(Item { rect: (PAD - BLEED, y, INNER + 2.0 * BLEED, ROW2), draw, hit: (!snap.mode_busy).then_some(hit.clone()) });
        focus.push(hit);
        y += ROW2;
    }
    let present = inputs(snap);
    if !present.is_empty() {
        y += GROUP;
        if view.warning.is_some() {
            label(&mut items, s.t("power.input.warning").to_string(), (PAD, y, INNER, CAPTION_LINE), true);
            let buttons_y = y + CAPTION_LINE + 2.0 * GAP;
            let each = (INNER - GAP * 2.0) / 2.0;
            for (hit, text, x) in [(Hit::TurnOff, s.t("power.input.turn_off"), PAD), (Hit::Cancel, s.t("power.input.cancel"), PAD + each + GAP * 2.0)] {
                items.push(Item { rect: (x, buttons_y, each, BUTTON), draw: Draw::Button { label: text.to_string() }, hit: Some(hit.clone()) });
                focus.push(hit);
            }
            // the confirmation takes the place of the switches and is as high as its own content (no empty strip under it)
            y += CAPTION_LINE + 2.0 * GAP + BUTTON;
        } else {
            for (i, (hit, on)) in present.into_iter().enumerate() {
                if i > 0 { y += GAP; }
                items.push(Item { rect: (PAD - BLEED, y, INNER + 2.0 * BLEED, ROW), draw: Draw::Switch { label: input_label(&hit, snap, view.screens, s), on }, hit: Some(hit.clone()) });
                focus.push(hit);
                y += ROW;
            }
        }
    }
    if snap.mode_failed {
        y += GROUP;
        label(&mut items, s.t("power.failed").to_string(), (PAD, y, INNER, CAPTION_LINE), true);
        y += CAPTION_LINE;
    }
    focus.push(Hit::Gear);
    Scene { items, focus, height: (y + PAD).ceil() as i32 }
}
