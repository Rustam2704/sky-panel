//! The data rules of the two pages, free of drawing: what each field shows from the state and which `sky-panel set` call each change makes.
//! Every function names the QML lines of `desktop-hosts/spectre/share/sky-desktop/plasma/` it translates (`Look` = SkyPanelLookPage.qml,
//! `Icons` = SkyPanelIconsPage.qml).

use serde_json::Value;

use super::list::Row;
use crate::settings::{FaceStyle, SkyStyle};

/// JS `Math.round`: halves go up.
pub fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// `value || fallback` of a JSON number (0 and a missing value take the fallback).
fn num_or(v: &Value, fallback: f64) -> f64 {
    v.as_f64().filter(|x| *x != 0.0).unwrap_or(fallback)
}

/// A string field, empty when missing or not a string.
fn text_of(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

// ---- Look page ---------------------------------------------------------------------------------------------------------------

/// `Math.round(factor * 100)` of the PercentSpin (Look:36-37): `look.text_scale || 1`, `look.gap_scale || 1`.
pub fn percent_of(look: &Value, prop: &str) -> i32 {
    js_round(num_or(&look[prop], 1.0) * 100.0) as i32
}

/// `onChosen: setLook(prop, value / 100)` (Look:62-66): the call for a percentage.
pub fn look_percent_call(prop: &str, pct: i32) -> Vec<(String, Option<String>)> {
    // JS `String(1.05)`: the shortest text that reads back the same number, which is what `{}` prints
    vec![(format!("look.{prop}"), Some(format!("{}", f64::from(pct) / 100.0)))]
}

/// `setLook(prop, value)` (Look:36-45): `value === null` is the word `null` (reset to the default).
pub fn look_call(prop: &str, value: Option<&str>) -> Vec<(String, Option<String>)> {
    vec![(format!("look.{prop}"), value.map(str::to_string))]
}

/// The family of `look.font` (Look:72): empty when no font is set.
pub fn font_family(font: &Value) -> &str {
    text_of(&font["family"])
}

// ---- Icons page: rows ----------------------------------------------------------------------------------------------------------

pub const OWN_KINDS: [&str; 3] = ["command", "launcher", "gap"];

/// `names[kind] || kind` (Icons:47-50)
pub fn kind_name(kind: &str) -> &str {
    match kind {
        "apple" => "Apple menu",
        "kickoff" => "Application launcher",
        "spacer" => "Space between the sides",
        "dock" => "Dock",
        "workspace" => "Desktops",
        "telegram" => "Telegram",
        "wifi" => "Wi-Fi",
        "ping" => "Ping",
        "cpu" => "CPU",
        "memory" => "Memory",
        "gpu" => "GPU",
        "weather" => "Weather",
        "battery" => "Battery",
        "audio" => "Sound",
        "layout" => "Keyboard layout",
        "date" => "Date",
        "clock" => "Clock",
        "power" => "Power",
        "sni" => "Tray icons",
        other => other,
    }
}

/// `keyOf(it)` (Icons:51): the id of an own item, else the kind.
pub fn key_of(it: &Value) -> String {
    match it["id"].as_str().filter(|s| !s.is_empty()) {
        Some(id) => id.to_string(),
        None => text_of(&it["kind"]).to_string(),
    }
}

pub fn kind_of(it: &Value) -> &str {
    text_of(&it["kind"])
}

pub fn is_own(it: &Value) -> bool {
    OWN_KINDS.contains(&kind_of(it))
}

pub fn is_fixed(it: &Value) -> bool {
    it["fixed"].as_bool().unwrap_or(false)
}

/// `labelOf(it)` (Icons:52-57)
pub fn label_of(it: &Value) -> String {
    match kind_of(it) {
        "command" => format!("Command: {}", text_of(&it["exec"])),
        "launcher" => format!("App: {}", text_of(&it["app"])),
        "gap" => "Gap".to_string(),
        k => kind_name(k).to_string(),
    }
}

/// `detailOf(it)` (Icons:58-63)
pub fn detail_of(it: &Value) -> String {
    if is_fixed(it) {
        return "Stays in place: items move on either side of it".to_string();
    }
    match kind_of(it) {
        "command" => format!("Every {} s", js_round(num_or(&it["period"], 1000.0) / 100.0) / 10.0),
        "gap" => format!("{} px wide", num_or(&it["width"], 0.0)),
        _ => String::new(),
    }
}

/// `row(it)` (Icons:64-67)
pub fn row_of(it: &Value) -> Row {
    Row { key: key_of(it), label: label_of(it), detail: detail_of(it), vis: it["visible"].as_bool() != Some(false), fixed: is_fixed(it) }
}

/// The rows of the list: every item except the Application launcher, which is part of the Apple menu (Icons:71-73).
pub fn rows_of(items: &[Value]) -> Vec<Row> {
    items.iter().filter(|it| kind_of(it) != "kickoff").map(row_of).collect()
}

/// `itemIndex(r)` (Icons:116-120): list row -> index in `panel.json` items (the hidden kickoff row sits at a fixed place no drag crosses).
pub fn item_index(items: &[Value], r: usize) -> usize {
    match items.iter().position(|it| kind_of(it) == "kickoff") {
        Some(k) if r >= k => r + 1,
        _ => r,
    }
}

/// `onDropped` (Icons:208-212): the `move` call of a drop.
pub fn move_args(items: &[Value], from: usize, to: usize) -> Vec<String> {
    vec![format!("from={}", item_index(items, from)), format!("to={}", item_index(items, to))]
}

/// `sel` (Icons:23-26)
pub fn selected<'a>(items: &'a [Value], sel_key: &str) -> Option<&'a Value> {
    items.iter().find(|it| key_of(it) == sel_key)
}

// ---- Icons page: the details block ---------------------------------------------------------------------------------------------

/// What the fixed rows of the details block show for the selected item (Icons:262-306).
#[derive(Clone, Debug, PartialEq)]
pub struct Details {
    /// `FormLayout.enabled`: an item is selected and it is not fixed (QML:258, `selEditable`)
    pub editable: bool,
    pub size_enabled: bool,
    /// the item writes letters that follow the font chosen for it ([`WRITES_LETTERS`])
    pub font_enabled: bool,
    pub size_pct: i32,
    pub colour: String,
    pub font: String,
    pub gap_enabled: bool,
    pub gap_label: &'static str,
    pub gap_from: i32,
    pub gap_to: i32,
    pub gap_value: i32,
}

/// The items whose letters follow the font chosen for them. The others write nothing, or their digits belong to a picture: the
/// desktops' digits stand in the sheets of the fire, drawn for one family.
const WRITES_LETTERS: [&str; 10] = ["battery", "wifi", "ping", "layout", "audio", "weather", "date", "clock", "telegram", "command"];

pub fn details_of(sel: Option<&Value>) -> Details {
    let editable = sel.is_some_and(|s| !is_fixed(s));
    let kind = sel.map_or("", kind_of);
    let is_gap = kind == "gap";
    Details {
        editable,
        size_enabled: editable && !is_gap,
        font_enabled: editable && WRITES_LETTERS.contains(&kind),
        size_pct: sel.map_or(100, |s| if num_or(&s["scale"], 0.0) != 0.0 { js_round(num_or(&s["scale"], 0.0) * 100.0) as i32 } else { 100 }),
        colour: sel.map_or("", |s| text_of(&s["color"])).to_string(),
        font: sel.map_or("", |s| font_family(&s["font"])).to_string(),
        gap_enabled: editable && kind != "dock",
        gap_label: if is_gap { "Width:" } else { "Gap:" },
        gap_from: if is_gap { 1 } else { -20 },
        gap_to: if is_gap { 400 } else { 200 },
        gap_value: match sel {
            None => 0,
            Some(s) if is_gap => num_or(&s["width"], 0.0) as i32,
            Some(s) => num_or(&s["gap"], 0.0) as i32,
        },
    }
}

/// `setItem(prop, value)` (Icons:75-91): the path is `item.<key>.<prop>`; `None` is the word `null`.
pub fn item_call(key: &str, prop: &str, value: Option<String>) -> Vec<(String, Option<String>)> {
    vec![(format!("item.{key}.{prop}"), value)]
}

/// `setVisible(key, on)` (Icons:92-98)
pub fn visible_call(key: &str, on: bool) -> Vec<(String, Option<String>)> {
    item_call(key, "visible", Some(on.to_string()))
}

/// `onValueModified: setItem("scale", (value / 100).toFixed(2))` (Icons:270)
pub fn scale_call(key: &str, pct: i32) -> Vec<(String, Option<String>)> {
    item_call(key, "scale", Some(format!("{:.2}", f64::from(pct) / 100.0)))
}

/// The date item's `week_numbers` (the key is absent while it is on).
pub fn week_numbers_of(it: &Value) -> bool {
    it["week_numbers"].as_bool().unwrap_or(true)
}

/// The GPU item's `split` (the key is absent while it is on).
pub fn split_of(it: &Value) -> bool {
    it["split"].as_bool().unwrap_or(true)
}

/// The colour chosen for a language's letters, "" = the theme's.
pub fn layout_colour_of(it: &Value, code: &str) -> String {
    it["layout_colors"][code].as_str().unwrap_or("").to_string()
}

/// `item.<key>.layout_color:<code>`; `None` = the theme's again.
pub fn layout_colour_call(key: &str, code: &str, value: Option<&str>) -> Vec<(String, Option<String>)> {
    item_call(key, &format!("layout_color:{code}"), value.map(str::to_string))
}

/// The id of the item's picture in the collection (`items::art`); `drawn` = the panel's own icon (the key is absent then).
pub fn picture_of(it: &Value) -> &str {
    it["picture"].as_str().unwrap_or(crate::items::art::DRAWN)
}

/// `item.<key>.picture`: an id of the collection or `drawn`.
pub fn picture_call(key: &str, id: &str) -> Vec<(String, Option<String>)> {
    item_call(key, "picture", Some(id.to_string()))
}

/// The dock's `force_close`: the button that ends a program in the window lists (the key is absent while it is off).
pub fn force_close_of(it: &Value) -> bool {
    it["force_close"].as_bool().unwrap_or(false)
}

pub fn force_close_call(key: &str, on: bool) -> Vec<(String, Option<String>)> {
    item_call(key, "force_close", Some(on.to_string()))
}

/// The Wi-Fi item's `dbm`: the strength of the signal is written on the icon (the key is absent while it is on).
pub fn dbm_of(it: &Value) -> bool {
    it["dbm"].as_bool().unwrap_or(true)
}

pub fn dbm_call(key: &str, on: bool) -> Vec<(String, Option<String>)> {
    item_call(key, "dbm", Some(on.to_string()))
}

/// The Wi-Fi item's `ping`: the ping is written on its icon (off by default).
pub fn ping_of(it: &Value) -> bool {
    it["ping"].as_bool().unwrap_or(false)
}

pub fn ping_call(key: &str, on: bool) -> Vec<(String, Option<String>)> {
    item_call(key, "ping", Some(on.to_string()))
}

#[cfg(test)]
mod ping_option_tests {
    use super::*;

    #[test]
    fn absent_ping_is_off() {
        assert!(!ping_of(&serde_json::json!({})));
    }
}

/// Two halves of the GPU picture or one whole: `item.<key>.split`.
pub fn split_call(key: &str, on: bool) -> Vec<(String, Option<String>)> {
    item_call(key, "split", Some(on.to_string()))
}

/// The weather item's `sky` (the key is absent for the scenic one).
pub fn sky_of(it: &Value) -> SkyStyle {
    it["sky"].as_str().and_then(SkyStyle::from_id).unwrap_or_default()
}

/// The look of the sky in the weather menu: `item.<key>.sky`.
pub fn sky_call(key: &str, style: SkyStyle) -> Vec<(String, Option<String>)> {
    item_call(key, "sky", Some(style.id().to_string()))
}

/// The clock item's face (an absent key is the seven-segment face).
pub fn face_of(it: &Value) -> FaceStyle {
    it["face"].as_str().and_then(FaceStyle::from_id).unwrap_or_default()
}

/// The clock face on the bar and in its menu: `item.<key>.face`.
pub fn face_call(key: &str, style: FaceStyle) -> Vec<(String, Option<String>)> {
    item_call(key, "face", Some(style.id().to_string()))
}

#[cfg(test)]
mod face_tests {
    use super::*;

    #[test]
    fn missing_face_is_segments() {
        assert_eq!(face_of(&serde_json::json!({"kind": "clock"})), FaceStyle::Segments);
    }
}

/// The switch of the date item's calendar column: `item.<key>.week_numbers`.
pub fn week_numbers_call(key: &str, on: bool) -> Vec<(String, Option<String>)> {
    item_call(key, "week_numbers", Some(on.to_string()))
}

/// `ownPeriod` shows `Math.round(period / 1000)` (Icons:109)
pub fn period_seconds(it: &Value) -> i32 {
    js_round(num_or(&it["period"], 1000.0) / 1000.0) as i32
}

// ---- Icons page: applications --------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
}

/// The answer of `sky-panel set apps`: `[{id, name, icon}]` (Icons:381-383).
pub fn parse_apps(text: &str) -> Vec<AppEntry> {
    let Ok(Value::Array(list)) = serde_json::from_str::<Value>(text.trim()) else { return Vec::new() };
    let mut apps: Vec<AppEntry> = list.iter()
        .filter_map(|a| Some(AppEntry { id: a["id"].as_str()?.to_string(), name: a["name"].as_str()?.to_string() }))
        .collect();
    // the page knows an application by the text of its field: two of one name are told apart by their ids
    let mut seen = std::collections::HashMap::new();
    for a in &apps {
        *seen.entry(a.name.clone()).or_insert(0) += 1;
    }
    for a in apps.iter_mut().filter(|a| seen[&a.name] > 1) {
        a.name = format!("{} ({})", a.name, a.id);
    }
    apps
}

/// `appId(text)` (Icons:99-103): the id of the application of that name, else the text as typed.
pub fn app_id(apps: &[AppEntry], text: &str) -> String {
    let t = text.trim();
    apps.iter().find(|a| a.name == t).map_or_else(|| t.to_string(), |a| a.id.clone())
}

/// `appName(id)` (Icons:104-108)
pub fn app_name(apps: &[AppEntry], id: &str) -> String {
    apps.iter().find(|a| a.id == id).map_or_else(|| id.to_string(), |a| a.name.clone())
}

// ---- Icons page: the fields of an own item ---------------------------------------------------------------------------------------

/// `loadOwnFields()` (Icons:109-114): the text fields under the list for the selected item.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct OwnFields {
    pub exec: String,
    pub period: i32,
    pub click: String,
    pub app: String,
}

pub fn own_fields(sel: Option<&Value>, apps: &[AppEntry]) -> OwnFields {
    let command = sel.filter(|s| kind_of(s) == "command");
    OwnFields {
        exec: command.map_or("", |s| text_of(&s["exec"])).to_string(),
        period: command.map_or(5, period_seconds),
        click: command.map_or("", |s| text_of(&s["click"])).to_string(),
        app: sel.filter(|s| kind_of(s) == "launcher").map_or(String::new(), |s| app_name(apps, text_of(&s["app"]))),
    }
}

/// `ownExec.onEditingFinished` (Icons:340): the call, if the text is a change.
pub fn exec_finished(sel: Option<&Value>, text: &str) -> Option<Vec<(String, Option<String>)>> {
    let s = sel.filter(|s| kind_of(s) == "command")?;
    let t = text.trim();
    (!t.is_empty() && t != text_of(&s["exec"])).then(|| item_call(&key_of(s), "exec", Some(t.to_string())))
}

/// `ownClick.onEditingFinished` (Icons:352): an empty text sets `null`.
pub fn click_finished(sel: Option<&Value>, text: &str) -> Option<Vec<(String, Option<String>)>> {
    let s = sel.filter(|s| kind_of(s) == "command")?;
    let t = text.trim();
    (t != text_of(&s["click"])).then(|| item_call(&key_of(s), "click", if t.is_empty() { None } else { Some(t.to_string()) }))
}

/// `ownPeriod.onValueModified` (Icons:346)
pub fn period_call(sel: Option<&Value>, seconds: i32) -> Option<Vec<(String, Option<String>)>> {
    let s = sel.filter(|s| kind_of(s) == "command")?;
    Some(item_call(&key_of(s), "period", Some((i64::from(seconds) * 1000).to_string())))
}

/// `commitApp()` (Icons:109-113)
pub fn commit_app(sel: Option<&Value>, apps: &[AppEntry], text: &str) -> Option<Vec<(String, Option<String>)>> {
    let s = sel.filter(|s| kind_of(s) == "launcher")?;
    let id = app_id(apps, text);
    (!id.is_empty() && id != text_of(&s["app"])).then(|| item_call(&key_of(s), "app", Some(id)))
}

/// `Remove` (Icons:373): `run("remove", "id=" + quote(key))`; the argv carries the key as it is.
pub fn remove_args(key: &str) -> Vec<String> {
    vec![format!("id={key}")]
}

// ---- Icons page: the Add dialog ----------------------------------------------------------------------------------------------------

/// The form of "Add to the panel" (Icons:386-480); `openFresh()` resets it (Icons:397-402).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddForm {
    /// 0 command output, 1 app launcher, 2 gap
    pub kind: usize,
    pub exec: String,
    pub period: i32,
    pub click: String,
    pub app: String,
    pub width: i32,
}

impl Default for AddForm {
    fn default() -> AddForm {
        AddForm { kind: 0, exec: String::new(), period: 5, click: String::new(), app: String::new(), width: 20 }
    }
}

pub const ADD_KINDS: [&str; 3] = ["Command output", "App launcher", "Gap"];

impl AddForm {
    /// `valid` (Icons:407-408): the OK button's enabled state.
    pub fn valid(&self, apps: &[AppEntry]) -> bool {
        match self.kind {
            0 => !self.exec.trim().is_empty(),
            1 => !app_id(apps, &self.app).is_empty(),
            _ => true,
        }
    }

    /// `onAccepted` (Icons:410-421): the arguments of `add`.
    pub fn args(&self, apps: &[AppEntry]) -> Vec<String> {
        match self.kind {
            0 => {
                let mut a = vec!["kind=command".to_string(), format!("exec={}", self.exec.trim()), format!("period={}", i64::from(self.period) * 1000)];
                if !self.click.trim().is_empty() {
                    a.push(format!("click={}", self.click.trim()));
                }
                a
            }
            1 => vec!["kind=launcher".to_string(), format!("app={}", app_id(apps, &self.app))],
            _ => vec!["kind=gap".to_string(), format!("width={}", self.width)],
        }
    }
}

// ---- Icons page: the pictures of the menus' rows -------------------------------------------------------------------------------

/// The name of one row picture: the key of a window string, or a plain text (a monitor has only its own description).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotName {
    Key(&'static str),
    Plain(String),
}

/// The screens as the page keeps them: connector, role, the text a monitor is called by.
pub type ScreenEntry = (String, crate::data::screens::Role, String);

/// Every output KWin knows with its role in the layout and its description (`make model (connector)`, the connector alone when the
/// output tells nothing else).
pub fn screen_entries(devices: &[crate::wayland::output_devices::OutputDevice]) -> Vec<ScreenEntry> {
    let facts: Vec<crate::data::screens::OutputFacts> = devices
        .iter()
        .map(|d| {
            let said = format!("{} {}", d.make.trim(), d.model.trim()).trim().to_string();
            let description = if said.is_empty() { d.name.clone() } else { format!("{said} ({})", d.name) };
            crate::data::screens::OutputFacts { name: d.name.clone(), description, physical_mm: d.physical_mm, position: d.position, size: d.logical_size }
        })
        .collect();
    crate::data::screens::roles(&facts)
        .into_iter()
        .zip(facts)
        .map(|((name, role), f)| (name, role, f.description))
        .collect()
}

/// The rows of a menu whose picture can be chosen, in the order of the menu: the power menu (`battery` item) has one per screen,
/// then the touchpad and the four power modes; the sound menu (`audio`) the key sounds and the echo cancellation; no other item has any.
pub fn menu_icon_slots(kind: &str, screens: &[ScreenEntry], screenpad: bool) -> Vec<(String, SlotName)> {
    use crate::render::menu_icons::Slot;
    match kind {
        "battery" => screens
            .iter()
            .map(|(name, role, description)| {
                let label = crate::data::screens::name_key(*role, screenpad).map_or_else(|| SlotName::Plain(description.clone()), SlotName::Key);
                (Slot::Screen(name.clone()).key(), label)
            })
            .chain([(Slot::InputLock.key(), SlotName::Key("power.input_lock")), (Slot::Touchpad.key(), SlotName::Key("power.touchpad"))])
            .chain(crate::wayland::power_popup::MODES.into_iter().map(|(mode, title, _)| (Slot::Mode(mode).key(), SlotName::Plain(title.to_string()))))
            .collect(),
        "audio" => vec![(Slot::KeySounds.key(), SlotName::Key("audio.keysound")), (Slot::EchoCancel.key(), SlotName::Key("audio.echo"))],
        "wifi" => vec![(Slot::Airplane.key(), SlotName::Key("net.airplane")), (Slot::Hotspot.key(), SlotName::Key("net.hotspot"))],
        _ => Vec::new(),
    }
}

/// The glyph a row shows while nothing is chosen.
pub fn auto_glyph(slot: &str, screens: &[ScreenEntry]) -> crate::render::menu_icons::Glyph {
    use crate::data::screens::Role;
    use crate::render::menu_icons::{Glyph, Slot};
    match Slot::from_key(slot) {
        Some(Slot::Screen(name)) => match screens.iter().find(|(n, ..)| *n == name).map(|(_, r, _)| *r) {
            Some(Role::Upper) => Glyph::Upper,
            Some(Role::Lower) => Glyph::Lower,
            Some(Role::Laptop) => Glyph::Laptop,
            _ => Glyph::Monitor,
        },
        Some(Slot::Mode(mode)) => Glyph::of_mode(mode)[0],
        Some(Slot::InputLock) => Glyph::InputLock,
        Some(Slot::Touchpad) | None => Glyph::Touchpad,
        Some(Slot::KeySounds) => Glyph::KeySounds,
        Some(Slot::EchoCancel) => Glyph::EchoCancel,
        Some(Slot::Airplane) => Glyph::Airplane,
        Some(Slot::Hotspot) => Glyph::Hotspot,
    }
}

/// What is chosen for a slot of the selected item: `item.<key>.menu_icons.<slot>` (absent = automatic).
pub fn menu_icon_of<'a>(it: &'a Value, slot: &str) -> Option<&'a str> {
    it["menu_icons"][slot].as_str().filter(|s| !s.is_empty())
}

/// `item.<key>.menu_icon:<slot>`: the choice of a row's picture; `None` takes the choice out (`sky-panel set` reads `null` so).
pub fn menu_icon_call(key: &str, slot: &str, value: Option<&str>) -> Vec<(String, Option<String>)> {
    item_call(key, &format!("menu_icon:{slot}"), value.map(str::to_string))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn items() -> Vec<Value> {
        vec![
            json!({"kind": "apple", "visible": true, "gap": 0, "scale": 1.0, "color": null, "font": null}),
            json!({"kind": "kickoff", "visible": true, "gap": 0, "scale": 1.0, "color": null, "font": null}),
            json!({"kind": "spacer", "visible": true, "gap": 0, "scale": 1.0, "color": null, "font": null, "fixed": true}),
            json!({"kind": "command", "id": "c1", "visible": false, "exec": "date", "period": 2500, "click": "foot"}),
            json!({"kind": "launcher", "id": "l1", "visible": true, "app": "org.kde.dolphin"}),
            json!({"kind": "gap", "id": "g1", "visible": true, "width": 20}),
            json!({"kind": "dock", "visible": true, "gap": 6, "scale": 1.25, "color": "#112233", "font": {"family": "Consolas", "file": "x"}}),
        ]
    }

    #[test]
    fn rows_skip_kickoff_and_carry_the_original_labels() {
        let rows = rows_of(&items());
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0].label, "Apple menu");
        assert_eq!(rows[1].key, "spacer");
        assert!(rows[1].fixed && rows[1].detail.starts_with("Stays in place"));
        assert_eq!(rows[2].key, "c1");
        assert_eq!(rows[2].label, "Command: date");
        assert_eq!(rows[2].detail, "Every 2.5 s");
        assert!(!rows[2].vis);
        assert_eq!(rows[3].label, "App: org.kde.dolphin");
        assert_eq!((rows[4].label.as_str(), rows[4].detail.as_str()), ("Gap", "20 px wide"));
        assert_eq!(rows[5].label, "Dock");
    }

    #[test]
    fn a_drop_maps_list_rows_to_panel_indexes_around_kickoff() {
        let it = items();
        // kickoff sits at index 1: list row 0 -> item 0, list row 1 -> item 2
        assert_eq!(item_index(&it, 0), 0);
        assert_eq!(item_index(&it, 1), 2);
        assert_eq!(item_index(&it, 3), 4);
        assert_eq!(move_args(&it, 3, 5), vec!["from=4", "to=6"]);
        // no kickoff: unchanged
        assert_eq!(item_index(&it[..1], 0), 0);
    }

    #[test]
    fn look_calls_follow_the_original() {
        assert_eq!(look_percent_call("text_scale", 105), vec![("look.text_scale".to_string(), Some("1.05".to_string()))]);
        assert_eq!(look_percent_call("gap_scale", 100), vec![("look.gap_scale".to_string(), Some("1".to_string()))]);
        assert_eq!(look_percent_call("gap_scale", 50), vec![("look.gap_scale".to_string(), Some("0.5".to_string()))]);
        assert_eq!(look_call("accent", None), vec![("look.accent".to_string(), None)]);
        assert_eq!(percent_of(&json!({"text_scale": 1.15}), "text_scale"), 115);
        assert_eq!(percent_of(&json!({"text_scale": 0.0}), "text_scale"), 100);
        assert_eq!(percent_of(&json!({}), "gap_scale"), 100);
    }

    #[test]
    fn item_calls_use_the_item_path() {
        assert_eq!(scale_call("dock", 115), vec![("item.dock.scale".to_string(), Some("1.15".to_string()))]);
        assert_eq!(visible_call("c1", false), vec![("item.c1.visible".to_string(), Some("false".to_string()))]);
        assert_eq!(item_call("dock", "color", None), vec![("item.dock.color".to_string(), None)]);
        assert_eq!(week_numbers_call("date", false), vec![("item.date.week_numbers".to_string(), Some("false".to_string()))]);
        assert!(week_numbers_of(&json!({"kind": "date"})) && !week_numbers_of(&json!({"kind": "date", "week_numbers": false})));
    }

    #[test]
    fn details_follow_the_selection() {
        let it = items();
        let none = details_of(None);
        assert!(!none.editable && none.gap_value == 0);
        let dock = details_of(Some(&it[6]));
        assert!(dock.size_enabled && !dock.gap_enabled);
        // a font is offered where letters follow it: the dock writes none, the desktops' digits are the fire's
        let font_of = |kind: &str| details_of(Some(&serde_json::json!({"kind": kind}))).font_enabled;
        assert!(!dock.font_enabled && !font_of("workspace") && !font_of("cpu") && !font_of("gap"));
        assert!(font_of("clock") && font_of("battery") && font_of("telegram") && font_of("command"));
        assert_eq!((dock.size_pct, dock.colour.as_str(), dock.font.as_str()), (125, "#112233", "Consolas"));
        let gap = details_of(Some(&it[5]));
        assert!(!gap.size_enabled && gap.gap_enabled);
        assert_eq!((gap.gap_label, gap.gap_from, gap.gap_to, gap.gap_value), ("Width:", 1, 400, 20));
        let apple = details_of(Some(&it[0]));
        assert_eq!((apple.gap_label, apple.gap_from, apple.gap_to), ("Gap:", -20, 200));
        let fixed = details_of(Some(&it[2]));
        assert!(!fixed.editable && !fixed.size_enabled && !fixed.gap_enabled);
    }

    #[test]
    fn own_fields_commit_rules() {
        let it = items();
        let cmd = Some(&it[3]);
        let apps = vec![AppEntry { id: "org.kde.dolphin".into(), name: "Dolphin".into() }];
        assert_eq!(own_fields(cmd, &apps), OwnFields { exec: "date".into(), period: 3, click: "foot".into(), app: String::new() });
        assert_eq!(own_fields(Some(&it[4]), &apps).app, "Dolphin");
        assert_eq!(own_fields(None, &apps), OwnFields { exec: String::new(), period: 5, click: String::new(), app: String::new() });
        // exec: only a non-empty change
        assert_eq!(exec_finished(cmd, "  uptime "), Some(vec![("item.c1.exec".to_string(), Some("uptime".to_string()))]));
        assert_eq!(exec_finished(cmd, "date"), None);
        assert_eq!(exec_finished(cmd, "   "), None);
        // click: an empty text clears it
        assert_eq!(click_finished(cmd, ""), Some(vec![("item.c1.click".to_string(), None)]));
        assert_eq!(click_finished(cmd, "foot"), None);
        // period in ms
        assert_eq!(period_call(cmd, 7), Some(vec![("item.c1.period".to_string(), Some("7000".to_string()))]));
        // the launcher: a name becomes its id, an unknown text stays
        assert_eq!(commit_app(Some(&it[4]), &apps, "Dolphin"), None);
        assert_eq!(commit_app(Some(&it[4]), &apps, "firefox"), Some(vec![("item.l1.app".to_string(), Some("firefox".to_string()))]));
        assert_eq!(commit_app(Some(&it[4]), &apps, ""), None);
        // wrong kinds do nothing
        assert_eq!(exec_finished(Some(&it[4]), "x"), None);
    }

    #[test]
    fn the_add_form_validates_and_builds_arguments() {
        let apps = vec![AppEntry { id: "org.kde.dolphin".into(), name: "Dolphin".into() }];
        let mut f = AddForm::default();
        assert!(!f.valid(&apps));
        f.exec = " date ".into();
        f.click = " foot ".into();
        f.period = 3;
        assert!(f.valid(&apps));
        assert_eq!(f.args(&apps), vec!["kind=command", "exec=date", "period=3000", "click=foot"]);
        f.click = "  ".into();
        assert_eq!(f.args(&apps), vec!["kind=command", "exec=date", "period=3000"]);
        f.kind = 1;
        assert!(!f.valid(&apps));
        f.app = "Dolphin".into();
        assert!(f.valid(&apps));
        assert_eq!(f.args(&apps), vec!["kind=launcher", "app=org.kde.dolphin"]);
        f.kind = 2;
        assert!(f.valid(&apps));
        assert_eq!(f.args(&apps), vec!["kind=gap", "width=20"]);
    }

    #[test]
    fn apps_parse_and_map() {
        let apps = parse_apps(r#"[{"id":"a","name":"Alpha","icon":"x"},{"id":"b","name":"Beta"}]"#);
        assert_eq!(apps.len(), 2);
        assert_eq!(app_id(&apps, " Beta "), "b");
        assert_eq!(app_id(&apps, "zeta"), "zeta");
        assert_eq!(app_name(&apps, "a"), "Alpha");
        assert_eq!(app_name(&apps, "q"), "q");
        assert!(parse_apps("not json").is_empty());
        let twins = parse_apps(r#"[{"id":"a","name":"Files"},{"id":"b","name":"Files"},{"id":"c","name":"Mail"}]"#);
        assert_eq!(twins.iter().map(|t| app_id(&twins, &app_name(&twins, &t.id))).collect::<Vec<_>>(), ["a", "b", "c"]);
        assert_eq!(app_name(&twins, "c"), "Mail");
    }

    #[test]
    fn js_round_rounds_halves_up() {
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_round(-2.5), -2.0);
        assert_eq!(js_round(104.99999999999999), 105.0);
    }

    fn screen(name: &str, role: crate::data::screens::Role, description: &str) -> ScreenEntry {
        (name.to_string(), role, description.to_string())
    }

    #[test]
    fn the_power_menu_has_a_row_per_screen_the_touchpad_and_the_modes() {
        use crate::data::screens::Role;
        let screens = [screen("DP-2", Role::Monitor, "Dell (DP-2)"), screen("eDP-1", Role::Upper, "x"), screen("DP-1", Role::Lower, "y")];
        let slots = menu_icon_slots("battery", &screens, true);
        assert_eq!(
            slots,
            vec![
                ("screen:DP-2".to_string(), SlotName::Plain("Dell (DP-2)".into())),
                ("screen:eDP-1".to_string(), SlotName::Key("power.screen.main")),
                ("screen:DP-1".to_string(), SlotName::Key("power.screen.screenpad")),
                ("input_lock".to_string(), SlotName::Key("power.input_lock")),
                ("touchpad".to_string(), SlotName::Key("power.touchpad")),
                ("mode:performance".to_string(), SlotName::Plain("Turbo".into())),
                ("mode:balanced".to_string(), SlotName::Plain("Balance".into())),
                ("mode:power-saver".to_string(), SlotName::Plain("Eco".into())),
                ("mode:auto".to_string(), SlotName::Plain("Auto".into())),
            ]
        );
        // a mode shows its stained glass until another picture is chosen, and is offered that and its line glyph
        use crate::render::menu_icons::{Glyph, Slot};
        assert_eq!(auto_glyph("mode:power-saver", &screens), Glyph::GlassEco);
        assert_eq!(Glyph::choices(&Slot::Mode(crate::data::power_menu::Mode::PowerSaver)), [Glyph::GlassEco, Glyph::Eco]);
        assert!(Glyph::choices(&Slot::Touchpad).iter().all(|g| !g.is_screen() && !g.is_painted()));
        assert_eq!(menu_icon_slots("battery", &screens, false)[2].1, SlotName::Key("power.screen.lower"));
        assert_eq!(menu_icon_slots("battery", &[], false).first(), Some(&("input_lock".to_string(), SlotName::Key("power.input_lock"))));
    }

    #[test]
    fn the_sound_menu_has_two_rows_and_other_items_none() {
        let slots = menu_icon_slots("audio", &[], false);
        assert_eq!(slots, vec![("key_sounds".to_string(), SlotName::Key("audio.keysound")), ("echo_cancel".to_string(), SlotName::Key("audio.echo"))]);
        assert_eq!(menu_icon_slots("wifi", &[], false), vec![("airplane".to_string(), SlotName::Key("net.airplane")), ("hotspot".to_string(), SlotName::Key("net.hotspot"))]);
        for kind in ["date", "dock", ""] {
            assert!(menu_icon_slots(kind, &[screen("eDP-1", crate::data::screens::Role::Laptop, "x")], false).is_empty());
        }
    }

    #[test]
    fn every_slot_key_is_one_the_cli_accepts_and_has_an_automatic_glyph() {
        use crate::data::screens::Role;
        use crate::render::menu_icons::{Glyph, Slot};
        let screens = [screen("eDP-1", Role::Laptop, "x"), screen("DP-1", Role::Monitor, "y")];
        for kind in ["battery", "audio", "wifi"] {
            for (slot, _) in menu_icon_slots(kind, &screens, false) {
                assert!(Slot::from_key(&slot).is_some(), "{slot}");
            }
        }
        assert_eq!(auto_glyph("screen:eDP-1", &screens), Glyph::Laptop);
        assert_eq!(auto_glyph("screen:DP-1", &screens), Glyph::Monitor);
        assert_eq!(auto_glyph("screen:gone", &screens), Glyph::Monitor);
        assert_eq!(auto_glyph("echo_cancel", &screens), Glyph::EchoCancel);
    }

    #[test]
    fn a_menu_icon_call_sets_or_takes_out() {
        assert_eq!(menu_icon_call("battery", "touchpad", Some("sky:touchpad")), vec![("item.battery.menu_icon:touchpad".to_string(), Some("sky:touchpad".to_string()))]);
        assert_eq!(menu_icon_call("audio", "echo_cancel", None), vec![("item.audio.menu_icon:echo_cancel".to_string(), None)]);
        let it = json!({"kind": "battery", "menu_icons": {"touchpad": "sky:touchpad", "key_sounds": ""}});
        assert_eq!(menu_icon_of(&it, "touchpad"), Some("sky:touchpad"));
        assert_eq!(menu_icon_of(&it, "key_sounds"), None);
        assert_eq!(menu_icon_of(&it, "echo_cancel"), None);
    }

    #[test]
    fn screens_get_roles_and_descriptions_from_the_devices() {
        use crate::data::screens::Role;
        use crate::wayland::output_devices::OutputDevice;
        let dev = |name: &str, make: &str, model: &str| OutputDevice { name: name.into(), enabled: true, make: make.into(), model: model.into(), physical_mm: (340, 190), position: (0, 0), logical_size: (1920, 1080) };
        let got = screen_entries(&[dev("eDP-1", "", ""), dev("DP-1", "Dell", "U2720Q ")]);
        assert_eq!(got[0].1, Role::Laptop);
        assert_eq!(got[1].2, "Dell U2720Q (DP-1)");
        assert_eq!(got[0].2, "eDP-1");
    }
}
