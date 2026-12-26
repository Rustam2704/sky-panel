//! One layout supplies both the painter and the hit test.

use std::collections::BTreeMap;

use crate::wayland::kit::{Hint, Plate, R, RowIcon, inside};
use crate::data::power_menu::{BatteryStatus, Display, Mode, PowerSnapshot};
use crate::data::screens::{OutputFacts, Role, name_key, roles};
use crate::data::strings::Strings;
use crate::render::menu_icons::{Badge, Glyph, Slot};

use crate::wayland::kit::scale::{BUTTON, GAP, GROUP, ICON, OPTICAL, PAD, ROW, STATE_BUTTON};

pub const WIDTH: i32 = 440;
/// The width between the first and the last column.
const INNER: f64 = WIDTH as f64 - 2.0 * PAD;
/// Header caption line and the tinted caption lines.
const CAPTION_LINE: f64 = 14.0;
/// The name line of the confirmation (a TITLE line).
const TITLE_LINE: f64 = 20.0;
/// Between the two buttons of the confirmation.
const BUTTON_GAP: f64 = 8.0;
/// Two brightness sliders stand side by side, this far apart.
const COLUMN_GAP: f64 = 20.0;
const COLUMN: f64 = (INNER - COLUMN_GAP) / 2.0;
/// The slider's box starts this far into its column: its picture stands at the column's edge.
const SLIDER_IN: f64 = 24.0;
/// Four picture buttons fill a row (the modes; the touch surfaces stand under them in the same columns).
const PER_ROW: usize = 4;
const BUTTONS_GAP: f64 = 8.0;
const BUTTON_WIDTH: f64 = (INNER - (PER_ROW as f64 - 1.0) * BUTTONS_GAP) / PER_ROW as f64;

#[derive(Clone, Debug, PartialEq, Eq)]
/// What a point of the menu stands for. `Slider` carries the screen's name and `Touchscreen` the KWin device name of its row, not the
/// row's place in the snapshot:
/// the worker publishes a new snapshot at any time (a device added, removed, re-mapped), and a press, a confirmation and the command
/// must stay with the screen or device that was pressed.
pub enum Hit { Slider(String), Mode(Mode), InputLock, Touchpad, Touchscreen(String), TurnOff, Cancel, Gear }

#[derive(Clone, Debug, PartialEq)]
pub enum Draw {
    /// The battery: its level in the menu's one big size, the state and health beside it. The first `state_len` bytes of the
    /// caption are the state (lit while the battery charges), the rest is the health.
    Header { value: String, caption: String, state_len: usize, charging: bool },
    /// A caption line: a display's name, the warning, a failure.
    Label { text: String, danger: bool },
    /// The name of what a confirmation asks about.
    Title { text: String },
    /// The picture of a brightness slider (the screen and a sun).
    BrightnessIcon(RowIcon),
    /// The slider at step `level` of 1…`steps`.
    /// A brightness slider at `level` of `steps`, and what is written beside it.
    Slider { level: u32, steps: u32, shown: String },
    /// A mode: `runs` on the chosen Auto is the picture of the mode that actually runs under it.
    Mode { icon: RowIcon, plate: Plate, runs: Option<RowIcon> },
    Switch { on: bool, icon: RowIcon },
    Button { label: String, danger: bool },
    Gear,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub rect: R,
    pub draw: Draw,
    pub hit: Option<Hit>,
    /// The control's name and what it does, for a picture without words.
    pub hint: Option<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scene { pub items: Vec<Item>, pub focus: Vec<Hit>, pub height: i32 }

impl Scene {
    pub fn hit(&self, pos: (f64, f64)) -> Option<Hit> {
        self.items.iter().rev().find(|i| i.hit.is_some() && inside(i.rect, pos)).and_then(|i| i.hit.clone())
    }
    pub fn hint(&self, hit: &Hit) -> Option<Hint> {
        let item = self.items.iter().find(|i| i.hit.as_ref() == Some(hit))?;
        item.hint.clone().map(|(title, note)| Hint { rect: item.rect, title, note })
    }
    pub fn rect(&self, hit: &Hit) -> Option<R> { self.items.iter().find(|i| i.hit.as_ref() == Some(hit)).map(|i| i.rect) }
}

pub struct View<'a> {
    pub snapshot: &'a PowerSnapshot,
    pub warning: Option<Hit>,
    pub dragging: Option<(&'a str, u32)>,
    /// What KWin says about every screen, switched-off ones included: the role of a screen (its picture and its name) comes
    /// from these.
    pub facts: &'a [OutputFacts],
    /// The ScreenPad has a backlight of its own (the lower screen is then called by its name).
    pub screenpad: bool,
    /// The chosen picture of a row by slot key (`screen:<connector>`, `touchpad`), from the battery item's `menu_icons`.
    pub icons: &'a BTreeMap<String, String>,
    /// The widths of the confirmation's buttons (turn off, cancel): the text's, measured by the menu with its font.
    pub buttons: [f64; 2],
}

/// The input switches in the menu's order with their state: the touchpad, then each touchscreen.
pub fn inputs(snap: &PowerSnapshot) -> Vec<(Hit, bool)> {
    snap.touchpad.map(|on| (Hit::Touchpad, on)).into_iter()
        .chain(snap.touchscreens.iter().map(|t| (Hit::Touchscreen(t.device.clone()), t.on))).collect()
}

/// All switches in the menu's order.
pub fn switches(snap: &PowerSnapshot) -> Vec<(Hit, bool)> {
    snap.input_lock.map(|on| (Hit::InputLock, on)).into_iter().chain(inputs(snap)).collect()
}

/// The screen a display or a touchscreen belongs to: its connector, its role and its description.
struct Screen<'a> { connector: &'a str, role: Role, description: &'a str }

/// The screen of every display, in the display's order. An internal display is the main screen (the upper one or the laptop's own),
/// a second internal one the lower screen; an external display is the monitor whose description is the display's label; a display
/// that is neither is `None`.
fn display_screens<'a>(displays: &[Display], facts: &'a [OutputFacts], roles: &[(String, Role)]) -> Vec<Option<Screen<'a>>> {
    let role_of = |name: &str| roles.iter().find(|(n, _)| n == name).map(|(_, r)| *r);
    let by_role = |wanted: &[Role]| facts.iter().find(|f| role_of(&f.name).is_some_and(|r| wanted.contains(&r)));
    let mut internal = 0;
    displays.iter().map(|display| {
        let found = if display.internal {
            internal += 1;
            if internal == 1 { by_role(&[Role::Upper, Role::Laptop]) } else { by_role(&[Role::Lower]) }
        } else {
            facts.iter().find(|f| role_of(&f.name) == Some(Role::Monitor) && f.description == display.label)
        };
        found.and_then(|f| Some(Screen { connector: &f.name, role: role_of(&f.name)?, description: &f.description }))
    }).collect()
}

/// The display that dims the picture of a screen whose real backlight is a slider of its own: KWin offers its software dimming for the
/// ScreenPad ("BOE") beside the ScreenPad's backlight, one screen with two sliders (owner 18.12: one of them goes).
pub fn doubled<'a>(displays: &'a [Display], facts: &[OutputFacts], screenpad: bool) -> Option<&'a Display> {
    if !screenpad || !displays.iter().any(Display::is_own) { return None; }
    let lower = roles(facts).into_iter().find(|(_, role)| *role == Role::Lower)?.0;
    let description = &facts.iter().find(|f| f.name == lower)?.description;
    displays.iter().find(|d| !d.is_own() && !d.internal && !d.label.is_empty() && description.starts_with(&d.label))
}

fn role_glyph(role: Role) -> Glyph {
    match role { Role::Upper => Glyph::Upper, Role::Lower => Glyph::Lower, Role::Laptop => Glyph::Laptop, Role::Monitor => Glyph::Monitor }
}

/// The picture of a row of a screen: the role's glyph (`unknown` when the screen is not known: the laptop for a built-in display
/// or a touchscreen, a monitor for an external display), the badge, the stored choice of the screen.
fn screen_icon(screen: Option<&Screen<'_>>, unknown: Glyph, badge: Badge, icons: &BTreeMap<String, String>) -> RowIcon {
    RowIcon {
        chosen: screen.and_then(|sc| icons.get(&Slot::Screen(sc.connector.to_string()).key()).cloned()),
        auto: screen.map_or(unknown, |sc| role_glyph(sc.role)),
        badge: Some(badge),
        off: false,
    }
}

/// A switch's picture and text. With two touchscreens or more each names its screen: the main screen, the lower one (the
/// ScreenPad on a machine that has its backlight), a monitor by the description the compositor gives it; a touchscreen mapped to
/// no screen the compositor lists is named by its output or its device. With one touchscreen the plain name says it all.
fn input_row(hit: &Hit, snap: &PowerSnapshot, view: &View<'_>, roles: &[(String, Role)], s: &Strings) -> (String, RowIcon) {
    if *hit == Hit::InputLock {
        let icon = RowIcon { chosen: view.icons.get(&Slot::InputLock.key()).cloned(), auto: Glyph::InputLock, badge: None, off: false };
        return (s.t("power.input_lock").to_string(), icon);
    }
    let Hit::Touchscreen(device) = hit else {
        let icon = RowIcon { chosen: view.icons.get(&Slot::Touchpad.key()).cloned(), auto: Glyph::Touchpad, badge: None, off: false };
        return (s.t("power.touchpad").to_string(), icon);
    };
    let base = s.t("power.touchscreen");
    let Some(touch) = snap.touchscreens.iter().find(|t| t.device == *device) else {
        return (base.to_string(), screen_icon(None, Glyph::Laptop, Badge::Touch, view.icons));
    };
    let screen = view.facts.iter().find(|f| f.name == touch.output).and_then(|f| {
        let role = roles.iter().find(|(n, _)| *n == f.name)?.1;
        Some(Screen { connector: &f.name, role, description: &f.description })
    });
    // a touchscreen on a screen the compositor does not list: a laptop's own when its connector is a built-in panel's
    let unknown = if touch.output.is_empty() || crate::data::screens::is_internal(&touch.output) { Glyph::Laptop } else { Glyph::Monitor };
    let icon = screen_icon(screen.as_ref(), unknown, Badge::Touch, view.icons);
    if snap.touchscreens.len() < 2 { return (base.to_string(), icon); }
    let named = screen.as_ref().and_then(|sc| match name_key(sc.role, view.screenpad) {
        Some(key) => Some(s.t(key).to_string()),
        None => Some(sc.description.to_string()).filter(|d| !d.is_empty()),
    });
    let label = named.unwrap_or_else(|| {
        let place = if touch.output.is_empty() { touch.device.as_str() } else { touch.output.as_str() };
        format!("{base} · {place}")
    });
    (label, icon)
}

/// The mode buttons in their order: the mode, its name, the key of its description in `strings/<lang>.json` (the TLP profiles of
/// this machine).
pub const MODES: [(Mode, &str, &str); 4] = [
    (Mode::Performance, "Turbo", "power.mode.performance.tlp.desc"),
    (Mode::Balanced, "Balance", "power.mode.balanced.tlp.desc"),
    (Mode::PowerSaver, "Eco", "power.mode.saver.tlp.desc"),
    (Mode::Auto, "Auto", "power.mode.auto.tlp.desc"),
];

/// The picture of a mode's button: the stored choice, else the mode's stained glass.
fn mode_icon(mode: Mode, icons: &BTreeMap<String, String>) -> RowIcon {
    RowIcon { chosen: icons.get(&Slot::Mode(mode).key()).cloned(), auto: Glyph::of_mode(mode)[0], badge: None, off: false }
}

/// The box of picture button `i` of a group whose first row is at `y`.
fn button_box(i: usize, y: f64) -> R {
    (PAD + (i % PER_ROW) as f64 * (BUTTON_WIDTH + BUTTONS_GAP), y + (i / PER_ROW) as f64 * (STATE_BUTTON + BUTTONS_GAP), BUTTON_WIDTH, STATE_BUTTON)
}

fn label(items: &mut Vec<Item>, text: String, rect: R, danger: bool) {
    items.push(Item { rect, draw: Draw::Label { text, danger }, hit: None, hint: None });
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
    items.push(Item { rect: (PAD, PAD, INNER - BUTTON, BUTTON), draw: Draw::Header { value, caption, state_len, charging }, hit: None, hint: None });
    items.push(Item { rect: (width - PAD + OPTICAL - BUTTON, PAD, BUTTON, BUTTON), draw: Draw::Gear, hit: Some(Hit::Gear), hint: None });
    let mut y = PAD + BUTTON;
    let roles = roles(view.facts);
    let screens = display_screens(&snap.displays, view.facts, &roles);
    let doubled = doubled(&snap.displays, view.facts, view.screenpad).map(|d| d.name.as_str());
    let shown: Vec<usize> = (0..snap.displays.len()).filter(|i| Some(snap.displays[*i].name.as_str()) != doubled).collect();
    let mut last_row = 0.0;
    for (place, i) in shown.into_iter().enumerate() {
        let display = &snap.displays[i];
        let x = if place % 2 == 0 { PAD } else { PAD + COLUMN + COLUMN_GAP };
        if place % 2 == 0 {
            y += if place == 0 { GROUP } else { GAP + ROW };
        }
        let screen = screens[i].as_ref();
        let icon = screen_icon(screen, if display.internal { Glyph::Laptop } else { Glyph::Monitor }, Badge::Sun, view.icons);
        items.push(Item { rect: (x, y, ICON, ROW), draw: Draw::BrightnessIcon(icon), hit: None, hint: None });
        let level = view.dragging.filter(|(name, _)| *name == display.name).map_or_else(|| display.level(), |(_, value)| value);
        let name = screen.and_then(|sc| name_key(sc.role, view.screenpad)).map_or_else(|| display.label.clone(), |key| s.t(key).to_string());
        items.push(Item {
            rect: (x + SLIDER_IN, y, COLUMN - SLIDER_IN, ROW), draw: Draw::Slider { level, steps: display.steps(), shown: display.shown(level) }, hit: Some(Hit::Slider(display.name.clone())),
            hint: Some((name, s.t("power.hint.brightness").to_string())),
        });
        focus.push(Hit::Slider(display.name.clone()));
        last_row = ROW;
    }
    y += last_row + GROUP;
    let runs = (snap.mode == Mode::Auto).then_some(snap.active).flatten().filter(|active| *active != Mode::Auto);
    for (i, (mode, title, desc)) in MODES.into_iter().enumerate() {
        let hit = Hit::Mode(mode);
        // Auto shows the mode it picked, and that mode's own button is ringed
        let picked = runs.filter(|_| mode == Mode::Auto).and_then(|active| MODES.iter().find(|m| m.0 == active));
        let plate = if snap.mode == mode { Plate::On } else if runs == Some(mode) { Plate::Runs } else { Plate::Off };
        let title = picked.map_or_else(|| title.to_string(), |m| format!("{title} → {}", m.1));
        let draw = Draw::Mode { icon: mode_icon(mode, view.icons), plate, runs: picked.map(|m| mode_icon(m.0, view.icons)) };
        items.push(Item { rect: button_box(i, y), draw, hit: Some(hit.clone()), hint: Some((title, s.t(desc).to_string())) });
        focus.push(hit);
    }
    y += STATE_BUTTON;
    let present = switches(snap);
    if !present.is_empty() {
        if let Some(asked) = &view.warning {
            y += GROUP;
            items.push(Item { rect: (PAD, y, INNER, TITLE_LINE), draw: Draw::Title { text: input_row(asked, snap, view, &roles, s).0 }, hit: None, hint: None });
            label(&mut items, s.t("power.input.warning").to_string(), (PAD, y + TITLE_LINE, INNER, CAPTION_LINE), true);
            let buttons_y = y + TITLE_LINE + CAPTION_LINE + GROUP;
            let [turn_off, cancel] = view.buttons;
            // right to left, like the Wi-Fi password line: the action that ends something is the right-most
            let turn_off_x = width - PAD - turn_off;
            for (hit, text, x, w, danger) in [(Hit::TurnOff, s.t("power.input.turn_off"), turn_off_x, turn_off, true), (Hit::Cancel, s.t("power.input.cancel"), turn_off_x - BUTTON_GAP - cancel, cancel, false)] {
                items.push(Item { rect: (x, buttons_y, w, BUTTON), draw: Draw::Button { label: text.to_string(), danger }, hit: Some(hit.clone()), hint: None });
                focus.push(hit);
            }
            // the confirmation takes the place of the switches and is as high as its own content (no empty strip under it)
            y += TITLE_LINE + CAPTION_LINE + GROUP + BUTTON;
        } else {
            y += BUTTONS_GAP;
            let rows = present.len().div_ceil(PER_ROW) as f64;
            for (i, (hit, on)) in present.into_iter().enumerate() {
                let (label, icon) = input_row(&hit, snap, view, &roles, s);
                let note = s.t(if on { "power.hint.on" } else { "power.hint.off" }).to_string();
                items.push(Item { rect: button_box(i, y), draw: Draw::Switch { on, icon }, hit: Some(hit.clone()), hint: Some((label, note)) });
                focus.push(hit);
            }
            y += rows * STATE_BUTTON + (rows - 1.0) * BUTTONS_GAP;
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
