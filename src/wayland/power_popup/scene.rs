//! One layout supplies both the painter and the hit test.

use crate::wayland::kit::{R, inside, row_plate};
use crate::data::power_menu::{BatteryStatus, Mode, PowerSnapshot, raw_to_percent};
use crate::data::strings::Strings;

use crate::wayland::kit::scale::{BUTTON, GAP, GROUP, ICON, OPTICAL, PAD, ROW, ROW2};

pub const WIDTH: i32 = 440;
/// The width between the first and the last column.
const INNER: f64 = WIDTH as f64 - 2.0 * PAD;
/// Header caption line and the tinted caption lines.
const CAPTION_LINE: f64 = 14.0;
/// The name line of the confirmation (a TITLE line).
const TITLE_LINE: f64 = 20.0;
/// Between the two buttons of the confirmation.
const BUTTON_GAP: f64 = 8.0;
/// The slider's box starts here: the icon's glyph stands at PAD, the slider after the icon column (the same x and the same box
/// length as the volume sliders of the sound menu: its width is this menu's plus the mute button and a gap).
pub const SLIDER_X: f64 = PAD + 28.0;

#[derive(Clone, Debug, PartialEq, Eq)]
/// What a point of the menu stands for. `Touchscreen` carries the KWin device name of its row, not the row's place in the snapshot:
/// the worker publishes a new snapshot at any time (a device added, removed, re-mapped), and a press, a confirmation and the command
/// must stay with the device that was pressed.
pub enum Hit { Slider(usize), Mode(Mode), Touchpad, Touchscreen(String), TurnOff, Cancel, Gear }

#[derive(Clone, Debug, PartialEq)]
pub enum Draw {
    /// The battery: its level in the menu's one big size, the state and health beside it. The first `state_len` bytes of the
    /// caption are the state (lit while the battery charges), the rest is the health.
    Header { value: String, caption: String, state_len: usize, charging: bool },
    /// A caption line: a display's name, the warning, a failure.
    Label { text: String, danger: bool },
    /// The name of what a confirmation asks about.
    Title { text: String },
    BrightnessIcon,
    Slider { percent: u32 },
    /// `chosen`: the mode set in the menu. `runs`: on the Auto row, the name of the mode that actually runs under it.
    Mode { title: &'static str, description: String, chosen: bool, runs: Option<&'static str>, enabled: bool },
    Switch { label: String, on: bool },
    Button { label: String, danger: bool },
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
    /// The widths of the confirmation's buttons (turn off, cancel): the text's, measured by the menu with its font.
    pub buttons: [f64; 2],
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

/// The battery as a value and a caption: `78 %` and `discharging · health 91%` (with the length of the state part and whether it
/// charges); without a battery the value says so.
fn battery_header(snapshot: &PowerSnapshot, s: &Strings) -> (String, String, usize, bool) {
    let Some(battery) = &snapshot.battery else { return (s.t("battery.none").to_string(), String::new(), 0, false) };
    let state = s.t(match battery.status {
        BatteryStatus::Charging => "battery.state.charging",
        BatteryStatus::Full => "battery.state.full",
        BatteryStatus::Discharging => "battery.state.discharging",
        BatteryStatus::NotCharging => "battery.state.plugged_not_charging",
        BatteryStatus::Unknown => "power.unknown",
    });
    let value = battery.percent.map_or_else(|| "–".to_string(), |n| format!("{n} %"));
    let mut caption = state.to_string();
    let state_len = caption.len();
    if let Some(health) = battery.health {
        caption.push_str(" · ");
        caption.push_str(&s.t("power.health").replace("{0}", &health.to_string()));
    }
    (value, caption, state_len, battery.status == BatteryStatus::Charging)
}

pub fn build(view: &View<'_>, s: &Strings) -> Scene {
    let mut items = Vec::new();
    let mut focus = Vec::new();
    let snap = view.snapshot;
    let width = f64::from(WIDTH);
    let (value, caption, state_len, charging) = battery_header(snap, s);
    items.push(Item { rect: (PAD, PAD, INNER - BUTTON, BUTTON), draw: Draw::Header { value, caption, state_len, charging }, hit: None });
    items.push(Item { rect: (width - PAD + OPTICAL - BUTTON, PAD, BUTTON, BUTTON), draw: Draw::Gear, hit: Some(Hit::Gear) });
    let mut y = PAD + BUTTON;
    let many = snap.displays.len() >= 2;
    for (i, display) in snap.displays.iter().enumerate() {
        y += GROUP;
        if many {
            label(&mut items, display.label.clone(), (PAD, y, INNER, CAPTION_LINE), false);
            y += CAPTION_LINE;
        }
        items.push(Item { rect: (PAD, y, ICON, ROW), draw: Draw::BrightnessIcon, hit: None });
        let percent = view.dragging.filter(|(index, _)| *index == i).map_or_else(|| raw_to_percent(display.brightness, display.max), |(_, value)| value);
        items.push(Item { rect: (SLIDER_X, y, width - PAD - SLIDER_X, ROW), draw: Draw::Slider { percent }, hit: Some(Hit::Slider(i)) });
        focus.push(Hit::Slider(i));
        y += ROW;
    }
    y += GROUP;
    for (i, (mode, title, desc)) in MODES.into_iter().enumerate() {
        if i > 0 { y += GAP; }
        let hit = Hit::Mode(mode);
        // Auto is the row that says what it runs now; the mode that runs has no mark of its own
        let runs = (mode == Mode::Auto && snap.mode == Mode::Auto).then_some(snap.active).flatten()
            .filter(|active| *active != Mode::Auto).and_then(|active| MODES.iter().find(|m| m.0 == active).map(|m| m.1));
        let draw = Draw::Mode { title, description: s.t(desc).to_string(), chosen: snap.mode == mode, runs, enabled: !snap.mode_busy };
        items.push(Item { rect: row_plate(width, y, ROW2), draw, hit: (!snap.mode_busy).then_some(hit.clone()) });
        focus.push(hit);
        y += ROW2;
    }
    let present = inputs(snap);
    if !present.is_empty() {
        y += GROUP;
        if let Some(asked) = &view.warning {
            items.push(Item { rect: (PAD, y, INNER, TITLE_LINE), draw: Draw::Title { text: input_label(asked, snap, view.screens, s) }, hit: None });
            label(&mut items, s.t("power.input.warning").to_string(), (PAD, y + TITLE_LINE, INNER, CAPTION_LINE), true);
            let buttons_y = y + TITLE_LINE + CAPTION_LINE + GROUP;
            let [turn_off, cancel] = view.buttons;
            // right to left, like the Wi-Fi password line: the action that ends something is the right-most
            let turn_off_x = width - PAD - turn_off;
            for (hit, text, x, w, danger) in [(Hit::TurnOff, s.t("power.input.turn_off"), turn_off_x, turn_off, true), (Hit::Cancel, s.t("power.input.cancel"), turn_off_x - BUTTON_GAP - cancel, cancel, false)] {
                items.push(Item { rect: (x, buttons_y, w, BUTTON), draw: Draw::Button { label: text.to_string(), danger }, hit: Some(hit.clone()) });
                focus.push(hit);
            }
            // the confirmation takes the place of the switches and is as high as its own content (no empty strip under it)
            y += TITLE_LINE + CAPTION_LINE + GROUP + BUTTON;
        } else {
            for (i, (hit, on)) in present.into_iter().enumerate() {
                if i > 0 { y += GAP; }
                items.push(Item { rect: row_plate(width, y, ROW), draw: Draw::Switch { label: input_label(&hit, snap, view.screens, s), on }, hit: Some(hit.clone()) });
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
