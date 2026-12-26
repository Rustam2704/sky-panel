//! `panel.json` loader: a branch-by-branch translation of `desktop/share/sky-desktop/panel_settings.py` (step 1.3a).
//!
//! The schema owner is this module while both implementations exist (plan 4.x: shared fixture test). Everything here is
//! pure except `load_file` / `desktop_icon` (file reads) and the `fc-match` runner, which is injected so tests script it
//! exactly as the 0.7 fixtures do. The oracle is `tests/fixtures/panel-settings*.json` + `panel-effective.json`: the
//! original run on 64 + 17 + 11 inputs.
//!
//! Python semantics that matter and are reproduced (see `pyvalue`): `float()` on numbers/bools/strings, `round()` half to
//! even, `bool()` truthiness, `json.loads` accepting NaN/Infinity, a bad value in `load()` (strict = false) falling back
//! to the default of that field, and any `TypeError`/`ValueError` anywhere in `load()` returning the built-in panel.

pub mod pyvalue;
pub mod watch;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub use pyvalue::{PyErr, Value};
use pyvalue::{HashKey, round_half_even, round4};

// ---------------------------------------------------------------------------------------------------------------
// Constants (panel_settings.py:14-48)
// ---------------------------------------------------------------------------------------------------------------

/// `BUILTIN_ORDER`: the 19 built-in kinds in their default order. `kickoff` is the hidden-tray chevron immediately after `apple`.
pub const BUILTIN_ORDER: [&str; 19] = [
    "apple", "kickoff", "spacer", "dock", "workspace", "sni", "telegram", "wifi", "ping", "cpu", "memory", "gpu", "weather",
    "battery", "audio", "layout", "date", "clock", "power",
];

/// `OWN_KINDS`.
pub const OWN_KINDS: [&str; 3] = ["command", "launcher", "gap"];

/// (kind, gap, tray, fixed) of `DEFAULT_ITEMS`; every item has visible = true, scale = 1.0, colour/font null.
const DEFAULTS: [(&str, i64, Option<i64>, bool); 19] = [
    ("apple", 0, None, false),
    ("kickoff", 0, None, true),
    ("spacer", 0, None, true),
    ("dock", 0, None, false),
    ("workspace", 13, None, false),
    ("sni", 12, None, false),
    ("telegram", 12, None, false),
    ("wifi", 12, Some(44), false),
    ("ping", 6, None, false),
    ("cpu", 12, None, false),
    ("memory", 12, None, false),
    ("gpu", 12, None, false),
    ("weather", 12, None, false),
    ("battery", 12, Some(42), false),
    ("audio", 12, Some(42), false),
    ("layout", 17, None, false),
    ("date", 12, None, false),
    ("clock", 12, None, false),
    ("power", 3, None, false),
];

fn default_row(kind: &str) -> Option<&'static (&'static str, i64, Option<i64>, bool)> {
    DEFAULTS.iter().find(|d| d.0 == kind)
}

/// `copy.deepcopy(DEFAULT_ITEMS)`: the Python dicts exactly as the literal writes them (key order kind, visible, gap,
/// [tray], scale, color, font, [fixed]; `Item::to_value` gives the order `validate()` builds, with `tray` after `font`).
/// `load()` hands these out for a missing/corrupt file and `reset` stores them, so the text of `sky-panel-set get` differs
/// between the two paths in the original and has to here (step 4.3).
pub fn default_items_raw() -> Vec<Value> {
    DEFAULTS
        .iter()
        .map(|&(kind, gap, tray, fixed)| {
            let mut o: Vec<(String, Value)> =
                vec![("kind".into(), Value::Str(kind.into())), ("visible".into(), Value::Bool(true)), ("gap".into(), Value::Int(gap))];
            if let Some(t) = tray {
                o.push(("tray".into(), Value::Int(t)));
            }
            o.push(("scale".into(), Value::Float(1.0)));
            o.push(("color".into(), Value::Null));
            o.push(("font".into(), Value::Null));
            if fixed {
                o.push(("fixed".into(), Value::Bool(true)));
            }
            Value::Object(o)
        })
        .collect()
}

/// `dict(DEFAULT_LOOK)` in the literal's key order (font, text_scale, accent, light, muted, text, gap_scale).
pub fn default_look_raw() -> Value {
    Value::Object(vec![
        ("font".into(), Value::Null),
        ("text_scale".into(), Value::Float(1.0)),
        ("accent".into(), Value::Null),
        ("light".into(), Value::Null),
        ("muted".into(), Value::Null),
        ("text".into(), Value::Null),
        ("gap_scale".into(), Value::Float(1.0)),
    ])
}

/// What `load()` returns for a missing or corrupt file, as the raw dict: `{"items": DEFAULT_ITEMS, "look": DEFAULT_LOOK}`.
pub fn default_doc_raw() -> Value {
    Value::Object(vec![("items".into(), Value::List(default_items_raw())), ("look".into(), default_look_raw())])
}

/// A resolved font: `{"family", "file"}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Font {
    pub family: String,
    pub file: String,
}

impl Font {
    fn to_value(&self) -> Value {
        Value::Object(vec![("family".into(), Value::Str(self.family.clone())), ("file".into(), Value::Str(self.file.clone()))])
    }
}

/// Validated `look` block.
#[derive(Clone, Debug, PartialEq)]
pub struct LookCfg {
    pub font: Option<Font>,
    pub text_scale: f64,
    pub gap_scale: f64,
    pub accent: Option<String>,
    pub light: Option<String>,
    pub muted: Option<String>,
    pub text: Option<String>,
}

impl LookCfg {
    /// `DEFAULT_LOOK`.
    pub fn defaults() -> Self {
        Self { font: None, text_scale: 1.0, gap_scale: 1.0, accent: None, light: None, muted: None, text: None }
    }

    pub fn to_value(&self) -> Value {
        let opt = |s: &Option<String>| s.as_ref().map_or(Value::Null, |s| Value::Str(s.clone()));
        Value::Object(vec![
            ("font".into(), self.font.as_ref().map_or(Value::Null, Font::to_value)),
            ("text_scale".into(), Value::Float(self.text_scale)),
            ("gap_scale".into(), Value::Float(self.gap_scale)),
            ("accent".into(), opt(&self.accent)),
            ("light".into(), opt(&self.light)),
            ("muted".into(), opt(&self.muted)),
            ("text".into(), opt(&self.text)),
        ])
    }
}

/// What an item is. Built-in kinds are the 19 of `BUILTIN_ORDER`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Builtin(String),
    Command,
    Launcher,
    Gap,
}

impl Kind {
    pub fn name(&self) -> &str {
        match self {
            Kind::Builtin(k) => k,
            Kind::Command => "command",
            Kind::Launcher => "launcher",
            Kind::Gap => "gap",
        }
    }
}

/// The two looks of the sky at the top of the weather menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SkyStyle {
    /// A photographic sky under the numbers.
    #[default]
    Epic,
    /// A drawn sky with one remark.
    Flat,
}

impl SkyStyle {
    pub fn id(self) -> &'static str {
        match self { SkyStyle::Epic => "epic", SkyStyle::Flat => "flat" }
    }
    pub fn from_id(id: &str) -> Option<SkyStyle> {
        [SkyStyle::Epic, SkyStyle::Flat].into_iter().find(|s| s.id() == id)
    }
    pub fn other(self) -> SkyStyle {
        match self { SkyStyle::Epic => SkyStyle::Flat, SkyStyle::Flat => SkyStyle::Epic }
    }
}

/// The clock's face on the bar and in its menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FaceStyle {
    #[default]
    Segments,
    Diablo,
}

impl FaceStyle {
    pub const ALL: [FaceStyle; 2] = [FaceStyle::Segments, FaceStyle::Diablo];

    pub fn id(self) -> &'static str {
        match self { FaceStyle::Segments => "segments", FaceStyle::Diablo => "diablo" }
    }

    pub fn from_id(id: &str) -> Option<FaceStyle> {
        Self::ALL.into_iter().find(|style| style.id() == id)
    }
}

/// One validated item. Fields that do not exist for a kind in the original dict are `None`/absent here as well
/// (a `gap` item has no gap/scale/visible/colour/font keys; only built-ins carry `tray`/`fixed`).
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub kind: Kind,
    pub id: Option<String>,
    pub visible: bool,
    pub gap: i64,
    pub scale: f64,
    pub color: Option<String>,
    pub font: Option<Font>,
    pub tray: Option<i64>,
    pub fixed: bool,
    pub exec: Option<String>,
    pub period: Option<i64>,
    /// `click` key of a command item (present, possibly null).
    pub click: Option<String>,
    pub app: Option<String>,
    pub width: Option<i64>,
    /// `by_screen` of the dock item: copy panels list only the windows of their own screen (Plasma's `filterByScreen`).
    /// Off by default (owner 08.11): every panel shows one and the same list, a click on a running app activates its window.
    pub by_screen: bool,
    /// `force_close` of the dock item: a row of its window lists has a red button that ends the program at once, without asking it
    /// (nothing is saved). Off by default (owner 25.12.2026: it is for those who know what it does); only a JSON `true` turns it on.
    pub force_close: bool,
    /// `week_numbers` of the date item: the calendar behind it (and behind the clock menu's date) has the week-number column.
    /// On by default; only a JSON `false` turns it off (anything else is read as the default).
    pub week_numbers: bool,
    /// `split` of the GPU item: with two video cards the picture is two halves, one for each (owner 18.12). On by default; a JSON
    /// `false` keeps the picture whole, at the level of the busier card.
    pub split: bool,
    /// `picture` of the items in [`crate::items::art::KINDS`]: the id of a picture of the collection that stands in the place of the
    /// drawn icon; `None` = the drawn one.
    pub picture: Option<String>,
    /// `dbm` of the Wi-Fi item: the strength of the signal is written on its icon. On by default; a JSON `false` leaves the icon alone.
    pub dbm: bool,
    /// `ping` of the Wi-Fi item: the ping stands on its icon in the place of the signal's dBm. Off by default; a JSON `true` turns it on.
    pub ping: bool,
    /// `sky` of the weather item: how the top of its menu shows the weather. A JSON `"flat"` is the drawn sky with a remark; anything
    /// else is read as the default, the scenic one.
    pub sky: SkyStyle,
    /// `face` of the clock item: the look of the clock on the bar and in its menu. A JSON `"diablo"` is the Diablo letters;
    /// anything else is the default, the seven-segment face.
    pub face: FaceStyle,
    /// `menu_icons` of the battery (power menu) and audio (sound menu) items: the chosen picture of a row, by slot key
    /// (`screen:<connector>`, `touchpad`, `key_sounds`, `echo_cancel`) → `sky:<glyph>`, a theme icon name or a file.
    pub menu_icons: BTreeMap<String, String>,
    /// `layout_colors` of the layout item (owner 18.12): the colour of a language's letters by its badge code (`EN`), absent = the theme's
    pub layout_colors: BTreeMap<String, String>,
}

/// The `picture` of a built-in item: an id of the collection. Anything else, and the drawn icon's own id, is the drawn icon.
fn picture_of(kind: &str, v: Option<&Value>) -> Option<String> {
    use crate::items::art;
    let id = v.and_then(Value::as_str).filter(|id| art::KINDS.contains(&kind) && art::is_id(id) && *id != art::DRAWN)?;
    Some(id.to_string())
}

fn ping_of(kind: &str, item: &Value) -> bool {
    kind == "wifi" && matches!(obj_get(item, "ping"), Some(Value::Bool(true)))
}

#[cfg(test)]
mod ping_option_tests {
    use super::*;

    #[test]
    fn only_explicit_true_on_wifi_enables_ping() {
        let item = |kind: &str, ping: Option<bool>| {
            let mut fields = vec![("kind".into(), Value::Str(kind.into()))];
            if let Some(ping) = ping {
                fields.push(("ping".into(), Value::Bool(ping)));
            }
            Value::Object(fields)
        };
        assert!(ping_of("wifi", &item("wifi", Some(true))));
        assert!(!ping_of("wifi", &item("wifi", None)));
        assert!(!ping_of("wifi", &item("wifi", Some(false))));
        assert!(!ping_of("ping", &item("ping", Some(true))));
    }
}

impl Item {
    fn builtin_default(kind: &str) -> Option<Item> {
        let &(k, gap, tray, fixed) = default_row(kind)?;
        Some(Item {
            kind: Kind::Builtin(k.to_string()),
            id: None,
            visible: true,
            gap,
            scale: 1.0,
            color: None,
            font: None,
            tray,
            fixed,
            exec: None,
            period: None,
            click: None,
            app: None,
            width: None,
            by_screen: false,
            force_close: false,
            week_numbers: true,
            split: true,
            picture: None,
            dbm: true,
            ping: false,
            sky: SkyStyle::Epic,
            face: FaceStyle::Segments,
            menu_icons: BTreeMap::new(),
            layout_colors: BTreeMap::new(),
        })
    }

    /// The Python dict of this item (key order as the original builds it).
    pub fn to_value(&self) -> Value {
        let mut o: Vec<(String, Value)> = vec![("kind".into(), Value::Str(self.kind.name().to_string()))];
        let opt = |s: &Option<String>| s.as_ref().map_or(Value::Null, |s| Value::Str(s.clone()));
        let font = self.font.as_ref().map_or(Value::Null, Font::to_value);
        match &self.kind {
            Kind::Gap => {
                o.push(("id".into(), Value::Str(self.id.clone().unwrap_or_default())));
                o.push(("width".into(), Value::Int(self.width.unwrap_or(20))));
            }
            Kind::Command => {
                o.push(("id".into(), Value::Str(self.id.clone().unwrap_or_default())));
                o.push(("exec".into(), opt(&self.exec)));
                o.push(("period".into(), Value::Int(self.period.unwrap_or(1000))));
                o.push(("click".into(), opt(&self.click)));
                o.push(("visible".into(), Value::Bool(self.visible)));
                o.push(("gap".into(), Value::Int(self.gap)));
                o.push(("scale".into(), Value::Float(self.scale)));
                o.push(("color".into(), opt(&self.color)));
                o.push(("font".into(), font));
            }
            Kind::Launcher => {
                o.push(("id".into(), Value::Str(self.id.clone().unwrap_or_default())));
                o.push(("app".into(), opt(&self.app)));
                o.push(("visible".into(), Value::Bool(self.visible)));
                o.push(("gap".into(), Value::Int(self.gap)));
                o.push(("scale".into(), Value::Float(self.scale)));
                o.push(("color".into(), opt(&self.color)));
                o.push(("font".into(), font));
            }
            Kind::Builtin(_) => {
                if self.kind.name() == "sni" {
                    if let Some(id) = &self.id {
                        o.push(("id".into(), Value::Str(id.clone())));
                    }
                    if let Some(desktop_id) = &self.app {
                        o.push(("desktop_id".into(), Value::Str(desktop_id.clone())));
                    }
                }
                o.push(("visible".into(), Value::Bool(self.visible)));
                o.push(("gap".into(), Value::Int(self.gap)));
                o.push(("scale".into(), Value::Float(self.scale)));
                o.push(("color".into(), opt(&self.color)));
                o.push(("font".into(), font));
                if let Some(t) = self.tray {
                    o.push(("tray".into(), Value::Int(t)));
                }
                if self.fixed {
                    o.push(("fixed".into(), Value::Bool(true)));
                }
                if self.by_screen {
                    o.push(("by_screen".into(), Value::Bool(true)));
                }
                if self.force_close {
                    o.push(("force_close".into(), Value::Bool(true)));
                }
                if self.kind.name() == "date" && !self.week_numbers {
                    o.push(("week_numbers".into(), Value::Bool(false)));
                }
                if let Some(id) = &self.picture {
                    o.push(("picture".into(), Value::Str(id.clone())));
                }
                if self.kind.name() == "wifi" && !self.dbm {
                    o.push(("dbm".into(), Value::Bool(false)));
                }
                if self.kind.name() == "wifi" && self.ping {
                    o.push(("ping".into(), Value::Bool(true)));
                }
                if self.kind.name() == "gpu" && !self.split {
                    o.push(("split".into(), Value::Bool(false)));
                }
                if self.kind.name() == "weather" && self.sky == SkyStyle::Flat {
                    o.push(("sky".into(), Value::Str(self.sky.id().into())));
                }
                if self.kind.name() == "clock" && self.face != FaceStyle::Segments {
                    o.push(("face".into(), Value::Str(self.face.id().into())));
                }
                if !self.menu_icons.is_empty() {
                    o.push(("menu_icons".into(), text_map_value(&self.menu_icons)));
                }
                if !self.layout_colors.is_empty() {
                    o.push(("layout_colors".into(), text_map_value(&self.layout_colors)));
                }
            }
        }
        Value::Object(o)
    }
}

/// The items whose menus have rows with a picture of the user's choice.
pub const MENU_ICON_KINDS: [&str; 3] = ["battery", "audio", "wifi"];

/// The `menu_icons` or `layout_colors` object of an item as written in the file.
fn text_map_value(map: &BTreeMap<String, String>) -> Value {
    Value::Object(map.iter().map(|(k, v)| (k.clone(), Value::Str(v.clone()))).collect())
}

/// Such an object read leniently: anything that is not an object is no choice; a value that is not a non-empty string is dropped.
fn text_map_of(item: &Value, key: &str) -> BTreeMap<String, String> {
    match obj_get(item, key) {
        Some(Value::Object(o)) => o.iter().filter_map(|(k, v)| v.as_str().filter(|s| !s.is_empty()).map(|s| (k.clone(), s.to_string()))).collect(),
        _ => BTreeMap::new(),
    }
}

/// A validated configuration: `{"items": [...], "look": {...}}`.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub items: Vec<Item>,
    pub look: LookCfg,
}

impl Config {
    /// What `load()` returns for a missing or corrupt file: `DEFAULT_ITEMS` + `DEFAULT_LOOK`.
    pub fn defaults() -> Self {
        Self { items: BUILTIN_ORDER.iter().filter_map(|k| Item::builtin_default(k)).collect(), look: LookCfg::defaults() }
    }

    pub fn to_value(&self) -> Value {
        Value::Object(vec![
            ("items".into(), Value::List(self.items.iter().map(Item::to_value).collect())),
            ("look".into(), self.look.to_value()),
        ])
    }
}

/// `ValueError` / `TypeError` raised by the original (the text is what `str(err)` gives, used by `sky-panel-set`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsError {
    Value(String),
    Type(String),
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SettingsError::Value(s) | SettingsError::Type(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for SettingsError {}

fn verr(s: impl Into<String>) -> SettingsError {
    SettingsError::Value(s.into())
}

fn from_py(e: PyErr, v: &Value) -> SettingsError {
    match e {
        PyErr::Type => SettingsError::Type(format!("float() argument must be a string or a real number, not {}", py_type_name(v))),
        PyErr::Value => match v {
            Value::Str(s) => SettingsError::Value(format!("could not convert string to float: {}", pyvalue::py_str_repr(s))),
            _ => SettingsError::Value("invalid number".into()),
        },
        PyErr::Overflow => SettingsError::Value("cannot convert float infinity to integer".into()),
    }
}

fn py_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "'NoneType'",
        Value::Bool(_) => "'bool'",
        Value::Int(_) | Value::BigInt(_) => "'int'",
        Value::Float(_) => "'float'",
        Value::Str(_) => "'str'",
        Value::List(_) => "'list'",
        Value::Object(_) => "'dict'",
    }
}

// ---------------------------------------------------------------------------------------------------------------
// the font file of a family (resolve_font)
// ---------------------------------------------------------------------------------------------------------------

/// How the question "the file fontconfig names for the family" ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FcFailure {
    /// `subprocess.CalledProcessError`: "Command 'fc-match' returned non-zero exit status N."
    Status(i32),
    /// `OSError` / `SubprocessError` text (e.g. the program is not installed).
    Other(String),
}

/// The file fontconfig names for the family; injected so tests can script it.
pub trait FcMatch {
    fn file_of(&self, family: &str) -> Result<String, FcFailure>;
}

/// The real thing.
pub struct SystemFcMatch;

static FC_CACHE: OnceLock<Mutex<HashMap<String, Result<String, FcFailure>>>> = OnceLock::new();

fn fc_cache() -> &'static Mutex<HashMap<String, Result<String, FcFailure>>> {
    FC_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

impl SystemFcMatch {
    /// Return a cached font path for `family` if already resolved.
    pub fn cached(&self, family: &str) -> Option<Result<String, FcFailure>> {
        let cache = fc_cache().lock().ok()?;
        cache.get(family).cloned()
    }

    /// Pre-populate the cache with a known mapping.
    pub fn insert_cached(&self, family: &str, result: Result<String, FcFailure>) {
        if let Ok(mut cache) = fc_cache().lock() {
            cache.insert(family.to_string(), result);
        }
    }

    /// Clear the font cache.
    pub fn clear_cache() {
        if let Ok(mut cache) = fc_cache().lock() {
            cache.clear();
        }
    }
}

impl FcMatch for SystemFcMatch {
    fn file_of(&self, family: &str) -> Result<String, FcFailure> {
        if let Ok(cache) = fc_cache().lock()
            && let Some(cached) = cache.get(family)
        {
            return cached.clone();
        }
        let path = crate::render::text::fc::match_pattern(&crate::render::text::fc::FcConfig::current(), family)
            .ok_or_else(|| FcFailure::Other(format!("fontconfig has no font for {family}")))?
            .file
            .to_string_lossy()
            .into_owned();
        // only a success is remembered: a family that is not installed yet is asked again
        if let Ok(mut cache) = fc_cache().lock() {
            cache.insert(family.to_string(), Ok(path.clone()));
        }
        Ok(path)
    }
}

/// Environment a validation needs besides the JSON: the font-file lookup and the cwd (for `os.path.abspath`).
pub struct Env<'a> {
    pub fc: &'a dyn FcMatch,
    pub cwd: PathBuf,
}

/// `os.path.abspath`: join with cwd, collapse `.`/`..`/repeated slashes.
pub fn abspath(p: &str, cwd: &Path) -> String {
    let joined = if p.starts_with('/') { PathBuf::from(p) } else { cwd.join(p) };
    let mut parts: Vec<String> = Vec::new();
    for comp in joined.to_string_lossy().split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            c => parts.push(c.to_string()),
        }
    }
    format!("/{}", parts.join("/"))
}

fn ext_lower(path: &str) -> String {
    // os.path.splitext(path)[1].lower(): the last dot of the final component, not a leading dot
    let name = path.rsplit('/').next().unwrap_or(path);
    let stripped = name.trim_start_matches('.');
    match stripped.rfind('.') {
        Some(i) => name[name.len() - stripped.len() + i..].to_lowercase(),
        None => String::new(),
    }
}

fn is_file(path: &str) -> bool {
    !path.contains('\0') && Path::new(path).is_file()
}

/// `resolve_font(family)`.
pub fn resolve_font(family: &Value, env: &Env) -> Result<Font, SettingsError> {
    let Some(fam) = family.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(verr(format!("Invalid font family: {}", family.py_repr())));
    };
    let stdout = match env.fc.file_of(fam) {
        Ok(s) => s,
        Err(FcFailure::Status(code)) => {
            return Err(verr(format!(
                "Failed to resolve font {}: Command 'fc-match' returned non-zero exit status {code}.",
                pyvalue::py_str_repr(fam)
            )));
        }
        Err(FcFailure::Other(msg)) => {
            return Err(verr(format!("Failed to resolve font {}: {msg}", pyvalue::py_str_repr(fam))));
        }
    };
    let path_str = stdout.trim();
    if path_str.is_empty() {
        return Err(verr(format!("Font {} did not match any file", pyvalue::py_str_repr(fam))));
    }
    let resolved = abspath(path_str, &env.cwd);
    if !is_file(&resolved) {
        return Err(verr(format!("Resolved font file does not exist: {resolved}")));
    }
    let ext = ext_lower(&resolved);
    if ext != ".ttf" && ext != ".otf" {
        return Err(verr(format!("Font {} resolved to non-TTF/OTF file: {resolved}", pyvalue::py_str_repr(fam))));
    }
    Ok(Font { family: fam.to_string(), file: resolved })
}

fn validate_color(val: &Value) -> Result<Option<String>, SettingsError> {
    match val {
        Value::Null => Ok(None),
        Value::Str(s) if is_hex_colour(s) => Ok(Some(s.to_lowercase())),
        other => Err(verr(format!("Invalid colour {}, must be #rrggbb or null", other.py_repr()))),
    }
}

/// `re.match(r"^#[0-9a-fA-F]{6}$", s)`: `$` also matches before one trailing newline.
pub fn is_hex_colour(s: &str) -> bool {
    let body = s.strip_suffix('\n').unwrap_or(s);
    body.len() == 7 && body.starts_with('#') && body[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn validate_font(val: &Value, env: &Env) -> Result<Option<Font>, SettingsError> {
    match val {
        Value::Null => Ok(None),
        Value::Str(_) => resolve_font(val, env).map(Some),
        Value::Object(_) => {
            let family = val.get("family").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
            let Some(family) = family else {
                return Err(verr(format!("Font dict missing valid family: {}", val.py_repr())));
            };
            let file = val.get("file").and_then(Value::as_str).filter(|f| f.starts_with('/'));
            let Some(file) = file else {
                return Err(verr(format!("Font dict file must be an absolute path: {}", val.py_repr())));
            };
            if !is_file(file) {
                return Err(verr(format!("Font file does not exist: {}", pyvalue::py_str_repr(file))));
            }
            let ext = ext_lower(file);
            if ext != ".ttf" && ext != ".otf" {
                return Err(verr(format!("Font file must be .ttf or .otf: {}", pyvalue::py_str_repr(file))));
            }
            Ok(Some(Font { family: family.to_string(), file: file.to_string() }))
        }
        other => Err(verr(format!("Invalid font {}", other.py_repr()))),
    }
}

/// `_lenient`: strict raises, loading falls back to None.
fn lenient<T>(r: Result<Option<T>, SettingsError>, strict: bool) -> Result<Option<T>, SettingsError> {
    match r {
        Ok(v) => Ok(v),
        Err(SettingsError::Value(_)) if !strict => Ok(None),
        Err(e) => Err(e),
    }
}

/// `_clamp(val, lo, hi)` with `is_int` false: `round(max(lo, min(hi, float(val))), 4)`.
fn clamp_f(val: &Value, lo: f64, hi: f64) -> Result<f64, SettingsError> {
    Ok(round4(clamp_core(val, lo, hi)?))
}

/// `_clamp(..., is_int=True)`: `int(round(max(lo, min(hi, float(val)))))`.
fn clamp_i(val: &Value, lo: f64, hi: f64) -> Result<i64, SettingsError> {
    let c = clamp_core(val, lo, hi)?;
    // clamp keeps NaN out of reach: python's min/max return the bound for NaN, so c is finite here
    Ok(round_half_even(c) as i64)
}

/// `max(lo, min(hi, f))` with Python's argument-order rules (`min(a, b)` returns `a` unless `b < a`).
fn clamp_core(val: &Value, lo: f64, hi: f64) -> Result<f64, SettingsError> {
    let f = val.to_float().map_err(|e| from_py(e, val))?;
    let m = if f < hi { f } else { hi }; // min(hi, f): NaN -> hi
    Ok(if lo > m { lo } else { m }) // max(lo, m): returns lo unless m > lo; m is not NaN here
}

// ---------------------------------------------------------------------------------------------------------------
// validate / reconcile
// ---------------------------------------------------------------------------------------------------------------

fn obj_get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.get(key)
}

/// `item.get(key, default)` as a Value.
fn get_or(v: &Value, key: &str, default: Value) -> Value {
    obj_get(v, key).cloned().unwrap_or(default)
}

fn default_item_value(kind: &str) -> Option<Value> {
    Item::builtin_default(kind).map(|i| i.to_value())
}

/// `_reconcile_missing_builtins`.
fn reconcile(items: &[Value]) -> Result<Vec<Value>, SettingsError> {
    let mut present: Vec<String> = Vec::new();
    let mut cleaned: Vec<Value> = Vec::new();
    let mut seen_ids: Vec<HashKey> = Vec::new();
    for item in items {
        if !item.is_object() {
            continue;
        }
        let kind = obj_get(item, "kind");
        // `kind in BUILTIN_BY_KIND` hashes the kind: a list/dict raises TypeError (-> load() defaults)
        let hk = match kind {
            Some(k) => Some(k.hash_key().map_err(|_| SettingsError::Type("unhashable type".into()))?),
            None => None,
        };
        let kind_str = match (kind, &hk) {
            (Some(Value::Str(s)), _) => Some(s.as_str()),
            _ => None,
        };
        if let Some(k) = kind_str.filter(|k| default_row(k).is_some()) {
            if present.iter().any(|p| p == k) {
                continue;
            }
            present.push(k.to_string());
            cleaned.push(item.clone());
        } else if kind_str.is_some_and(|k| OWN_KINDS.contains(&k)) {
            let id = obj_get(item, "id");
            if !id.is_some_and(Value::truthy) {
                continue;
            }
            // `item_id in seen_ids` hashes the id
            let key = id.map(Value::hash_key).transpose().map_err(|_| SettingsError::Type("unhashable type".into()))?;
            let Some(key) = key else { continue };
            if seen_ids.contains(&key) {
                continue;
            }
            seen_ids.push(key);
            cleaned.push(item.clone());
        }
    }
    let kind_of = |v: &Value| obj_get(v, "kind").and_then(Value::as_str).map(str::to_string);
    for (def_idx, k) in BUILTIN_ORDER.iter().enumerate() {
        if present.iter().any(|p| p == k) {
            continue;
        }
        let mut insert_at: Option<usize> = None;
        for prev_k in BUILTIN_ORDER[..def_idx].iter().rev() {
            if let Some(idx) = cleaned.iter().position(|it| kind_of(it).as_deref() == Some(prev_k)) {
                insert_at = Some(idx + 1);
                break;
            }
        }
        if insert_at.is_none() {
            for next_k in &BUILTIN_ORDER[def_idx + 1..] {
                if let Some(idx) = cleaned.iter().position(|it| kind_of(it).as_deref() == Some(next_k)) {
                    insert_at = Some(idx);
                    break;
                }
            }
        }
        let at = insert_at.unwrap_or(cleaned.len());
        if let Some(d) = default_item_value(k) {
            cleaned.insert(at, d);
        }
    }
    Ok(cleaned)
}

/// `validate(d, strict)`.
pub fn validate(d: &Value, strict: bool, env: &Env) -> Result<Config, SettingsError> {
    if !d.is_object() {
        return Err(verr("Configuration must be a dictionary"));
    }
    let raw_look = match obj_get(d, "look") {
        Some(l) if l.is_object() => l.clone(),
        _ => Value::Object(Vec::new()),
    };
    let look_font = lenient(validate_font(&obj_get(&raw_look, "font").cloned().unwrap_or(Value::Null), env), strict)?;
    let text_scale = clamp_f(&get_or(&raw_look, "text_scale", Value::Float(1.0)), 0.75, 1.5)?;
    let gap_scale = clamp_f(&get_or(&raw_look, "gap_scale", Value::Float(1.0)), 0.5, 2.0)?;
    let mut cols: Vec<Option<String>> = Vec::new();
    for key in ["accent", "light", "muted", "text"] {
        cols.push(lenient(validate_color(&get_or(&raw_look, key, Value::Null)), strict)?);
    }
    let look = LookCfg {
        font: look_font,
        text_scale,
        gap_scale,
        accent: cols[0].clone(),
        light: cols[1].clone(),
        muted: cols[2].clone(),
        text: cols[3].clone(),
    };

    let raw_items: Vec<Value> = match obj_get(d, "items") {
        Some(Value::List(l)) => l.clone(),
        _ => BUILTIN_ORDER.iter().filter_map(|k| default_item_value(k)).collect(),
    };
    let reconciled = reconcile(&raw_items)?;
    let mut items: Vec<Item> = Vec::new();
    for item in &reconciled {
        let kind = obj_get(item, "kind").and_then(Value::as_str).unwrap_or("");
        if let Some(&(_, dgap, dtray, is_fixed)) = default_row(kind) {
            let mut visible = obj_get(item, "visible").is_none_or(Value::truthy);
            if is_fixed && !visible {
                if strict {
                    return Err(verr(format!("Fixed item {} cannot be hidden", pyvalue::py_str_repr(kind))));
                }
                visible = true;
            }
            let gap = clamp_i(&get_or(item, "gap", Value::Int(dgap)), -20.0, 200.0)?;
            let scale = clamp_f(&get_or(item, "scale", Value::Float(1.0)), 0.75, 1.5)?;
            let color = lenient(validate_color(&get_or(item, "color", Value::Null)), strict)?;
            let font = lenient(validate_font(&get_or(item, "font", Value::Null), env), strict)?;
            let tray = match dtray {
                Some(t) => Some(int_of(&get_or(item, "tray", Value::Int(t)))?),
                None => None,
            };
            items.push(Item {
                kind: Kind::Builtin(kind.to_string()),
                id: (kind == "sni").then(|| obj_get(item, "id").map(Value::py_str)).flatten(),
                visible,
                gap,
                scale,
                color,
                font,
                tray,
                fixed: is_fixed,
                exec: None,
                period: None,
                click: None,
                app: (kind == "sni").then(|| obj_get(item, "desktop_id").map(Value::py_str)).flatten(),
                width: None,
                by_screen: kind == "dock" && obj_get(item, "by_screen").is_some_and(Value::truthy),
                force_close: kind == "dock" && matches!(obj_get(item, "force_close"), Some(Value::Bool(true))),
                week_numbers: !(kind == "date" && matches!(obj_get(item, "week_numbers"), Some(Value::Bool(false)))),
                split: !(kind == "gpu" && matches!(obj_get(item, "split"), Some(Value::Bool(false)))),
                picture: picture_of(kind, obj_get(item, "picture")),
                dbm: !(kind == "wifi" && matches!(obj_get(item, "dbm"), Some(Value::Bool(false)))),
                ping: ping_of(kind, item),
                sky: if kind == "weather" { obj_get(item, "sky").and_then(Value::as_str).and_then(SkyStyle::from_id).unwrap_or_default() } else { SkyStyle::Epic },
                face: if kind == "clock" { obj_get(item, "face").and_then(Value::as_str).and_then(FaceStyle::from_id).unwrap_or_default() } else { FaceStyle::Segments },
                menu_icons: if MENU_ICON_KINDS.contains(&kind) { text_map_of(item, "menu_icons") } else { BTreeMap::new() },
                layout_colors: if kind == "layout" { text_map_of(item, "layout_colors") } else { BTreeMap::new() },
            });
        } else if kind == "command" {
            let item_id = obj_get(item, "id").map(Value::py_str).unwrap_or_default();
            let exec = obj_get(item, "exec").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
            let Some(exec) = exec else {
                if strict {
                    return Err(verr(format!("Command item {} missing exec string", pyvalue::py_str_repr(&item_id))));
                }
                continue;
            };
            let click = match obj_get(item, "click") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v.py_str()),
            };
            let click = click.filter(|c| !c.is_empty()).map(|c| c.trim().to_string());
            let period = clamp_i(&get_or(item, "period", Value::Int(1000)), 500.0, 3_600_000.0)?;
            let gap = clamp_i(&get_or(item, "gap", Value::Int(12)), -20.0, 200.0)?;
            let scale = clamp_f(&get_or(item, "scale", Value::Float(1.0)), 0.75, 1.5)?;
            let visible = obj_get(item, "visible").is_none_or(Value::truthy);
            let color = lenient(validate_color(&get_or(item, "color", Value::Null)), strict)?;
            let font = lenient(validate_font(&get_or(item, "font", Value::Null), env), strict)?;
            items.push(Item {
                kind: Kind::Command,
                id: Some(item_id),
                visible,
                gap,
                scale,
                color,
                font,
                tray: None,
                fixed: false,
                exec: Some(exec.to_string()),
                period: Some(period),
                click,
                app: None,
                width: None,
                by_screen: false,
                force_close: false,
                week_numbers: true,
                split: true,
                picture: None,
                dbm: true,
                ping: false,
                sky: SkyStyle::Epic,
                face: FaceStyle::Segments,
                menu_icons: BTreeMap::new(),
                layout_colors: BTreeMap::new(),
            });
        } else if kind == "launcher" {
            let item_id = obj_get(item, "id").map(Value::py_str).unwrap_or_default();
            let app = obj_get(item, "app").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
            let Some(app) = app else {
                if strict {
                    return Err(verr(format!("Launcher item {} missing app desktop file", pyvalue::py_str_repr(&item_id))));
                }
                continue;
            };
            let gap = clamp_i(&get_or(item, "gap", Value::Int(12)), -20.0, 200.0)?;
            let scale = clamp_f(&get_or(item, "scale", Value::Float(1.0)), 0.75, 1.5)?;
            let visible = obj_get(item, "visible").is_none_or(Value::truthy);
            let color = lenient(validate_color(&get_or(item, "color", Value::Null)), strict)?;
            let font = lenient(validate_font(&get_or(item, "font", Value::Null), env), strict)?;
            items.push(Item {
                kind: Kind::Launcher,
                id: Some(item_id),
                visible,
                gap,
                scale,
                color,
                font,
                tray: None,
                fixed: false,
                exec: None,
                period: None,
                click: None,
                app: Some(app.to_string()),
                width: None,
                by_screen: false,
                force_close: false,
                week_numbers: true,
                split: true,
                picture: None,
                dbm: true,
                ping: false,
                sky: SkyStyle::Epic,
                face: FaceStyle::Segments,
                menu_icons: BTreeMap::new(),
                layout_colors: BTreeMap::new(),
            });
        } else if kind == "gap" {
            let item_id = obj_get(item, "id").map(Value::py_str).unwrap_or_default();
            let width = clamp_i(&get_or(item, "width", Value::Int(20)), 1.0, 400.0)?;
            items.push(Item {
                kind: Kind::Gap,
                id: Some(item_id),
                visible: true,
                gap: 0,
                scale: 1.0,
                color: None,
                font: None,
                tray: None,
                fixed: false,
                exec: None,
                period: None,
                click: None,
                app: None,
                width: Some(width),
                by_screen: false,
                force_close: false,
                week_numbers: true,
                split: true,
                picture: None,
                dbm: true,
                ping: false,
                sky: SkyStyle::Epic,
                face: FaceStyle::Segments,
                menu_icons: BTreeMap::new(),
                layout_colors: BTreeMap::new(),
            });
        }
    }
    Ok(Config { items, look })
}

/// `int(value)` for the `tray` key.
fn int_of(v: &Value) -> Result<i64, SettingsError> {
    v.to_int().map_err(|e| match e {
        PyErr::Type => SettingsError::Type(format!("int() argument must be a string, a bytes-like object or a real number, not {}", py_type_name(v))),
        PyErr::Value => SettingsError::Value(format!("invalid literal for int() with base 10: {}", v.py_repr())),
        PyErr::Overflow => SettingsError::Value("cannot convert float infinity to integer".into()),
    })
}

// ---------------------------------------------------------------------------------------------------------------
// load / config dir
// ---------------------------------------------------------------------------------------------------------------

/// `config_dir()`: `$XDG_CONFIG_HOME` (when set and non-empty) else `~/.config`, plus `sky-desktop`.
pub fn config_dir(env: impl Fn(&str) -> Option<String>) -> PathBuf {
    let base = match env("XDG_CONFIG_HOME").filter(|s| !s.is_empty()) {
        Some(b) => PathBuf::from(b),
        None => PathBuf::from(env("HOME").unwrap_or_default()).join(".config"),
    };
    base.join("sky-desktop")
}

/// `default_config_path()`.
pub fn default_config_path(env: impl Fn(&str) -> Option<String>) -> PathBuf {
    config_dir(env).join("panel.json")
}

/// `load(path)` on text already read: any parse/validation error returns the built-in panel.
pub fn load_text(text: Option<&str>, env: &Env) -> Config {
    let Some(text) = text else { return Config::defaults() };
    let Ok(raw) = pyvalue::parse(text) else { return Config::defaults() };
    if !raw.is_object() {
        return Config::defaults();
    }
    validate(&raw, false, env).unwrap_or_else(|_| Config::defaults())
}

/// `load(path)` on text already read, as the Python dict the original returns: the validated dict (key order of
/// `validate()`), or for a missing/corrupt document the raw `DEFAULT_ITEMS`/`DEFAULT_LOOK` literal whose key order differs
/// (`tray` before `scale`; look keys in literal order). The text of `sky-panel-set get` shows the difference (step 4.3).
pub fn load_value_text(text: Option<&str>, env: &Env) -> Value {
    let Some(text) = text else { return default_doc_raw() };
    match pyvalue::parse(text) {
        Ok(raw) if raw.is_object() => validate(&raw, false, env).map_or_else(|_| default_doc_raw(), |c| c.to_value()),
        _ => default_doc_raw(),
    }
}

/// [`load_value_text`] on a file: a missing, unreadable or non-UTF-8 file is the raw defaults.
pub fn load_value_file(path: &Path, env: &Env) -> Value {
    let text = std::fs::read(path).ok().and_then(|b| String::from_utf8(b).ok());
    load_value_text(text.as_deref(), env)
}

/// Why a `panel.json` that EXISTS cannot be used - the loaders above answer such a file with the built-in panel and say nothing
/// (the original's `load()`), so whoever lets the file in asks here and tells the journal (P8-4). `None`: the file is usable, or
/// there is no file (that is the built-in panel by design, not a fault).
pub fn unusable(path: &Path, env: &Env) -> Option<String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => return Some(format!("cannot read: {e}")),
    };
    let Ok(text) = String::from_utf8(bytes) else { return Some("the file is not UTF-8".into()) };
    let Ok(raw) = pyvalue::parse(&text) else { return Some("the file is not JSON".into()) };
    validate(&raw, false, env).err().map(|e| e.to_string())
}

/// `load(path)`: a missing, unreadable (or not UTF-8) file is the built-in panel.
pub fn load_file(path: &Path, env: &Env) -> Config {
    let text = std::fs::read(path).ok().and_then(|b| String::from_utf8(b).ok());
    load_text(text.as_deref(), env)
}

// ---------------------------------------------------------------------------------------------------------------
// look()
// ---------------------------------------------------------------------------------------------------------------

/// Which item `look()` describes.
pub enum LookOf<'a> {
    /// A kind name or an own item's id.
    Name(&'a str),
    /// A literal item dict (used as is, no validation).
    Item(&'a Value),
}

/// `look(kind, cfg)`: the effective appearance of an item. `cfg` is the already validated configuration (the original
/// validates the raw dict it is given with strict = false; callers do that with [`validate`]); `theme` is `theme.json`.
pub fn look(kind: LookOf, cfg: &Config, theme: &Value) -> Result<Value, SettingsError> {
    let items: Vec<Value> = cfg.items.iter().map(Item::to_value).collect();
    let item: Value = match kind {
        LookOf::Item(v) => v.clone(),
        LookOf::Name(name) => {
            let found = items.iter().find(|it| {
                it.get("kind").and_then(Value::as_str) == Some(name) || it.get("id").and_then(Value::as_str) == Some(name)
            });
            match found {
                Some(f) => f.clone(),
                None => match default_item_value(name) {
                    Some(d) => d,
                    None => Value::Object(vec![
                        ("kind".into(), Value::Str(name.to_string())),
                        ("visible".into(), Value::Bool(true)),
                        ("gap".into(), Value::Int(12)),
                        ("scale".into(), Value::Float(1.0)),
                        ("color".into(), Value::Null),
                        ("font".into(), Value::Null),
                    ]),
                },
            }
        }
    };
    let look_v = cfg.look.to_value();
    let font_of = |v: Option<&Value>| -> Option<(String, String)> {
        let f = v?;
        if !f.is_object() {
            return None;
        }
        let file = f.get("file").filter(|x| x.truthy())?;
        let family = f.get("family").map(Value::py_str).unwrap_or_default();
        Some((file.py_str(), family))
    };
    let chosen = font_of(item.get("font")).or_else(|| font_of(look_v.get("font")));
    let (font_file, font_family) = match &chosen {
        Some((f, fam)) => (Value::Str(f.clone()), Value::Str(fam.clone())),
        None => (Value::Null, Value::Null),
    };

    let num = |v: &Value| -> Result<f64, SettingsError> { v.to_float().map_err(|e| from_py(e, v)) };
    let scale = num(&get_or(&item, "scale", Value::Float(1.0)))?;
    let text_scale = num(&get_or(&look_v, "text_scale", Value::Float(1.0)))?;
    let gap_scale = num(&get_or(&look_v, "gap_scale", Value::Float(1.0)))?;
    let numeric = |v: &Value| -> Result<f64, SettingsError> {
        match v {
            Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::BigInt(_) => num(v),
            other => Err(SettingsError::Type(format!("can't multiply sequence by non-int of type 'float' ({})", py_type_name(other)))),
        }
    };
    let gap_px = round_half_even(numeric(&get_or(&item, "gap", Value::Int(0)))? * gap_scale) as i64;

    let theme_tok = |k: &str| theme.get(k).cloned().unwrap_or(Value::Null);
    let pick = |lk: &str| -> Value {
        match look_v.get(lk) {
            Some(v) if v.truthy() => v.clone(),
            _ => theme_tok(lk),
        }
    };

    let mut res: Vec<(String, Value)> = vec![
        ("kind".into(), item.get("kind").cloned().unwrap_or(Value::Null)),
        ("visible".into(), Value::Bool(item.get("visible").is_none_or(Value::truthy))),
        ("font".into(), font_file.clone()),
        ("font_file".into(), font_file),
        ("font_family".into(), font_family),
        ("scale".into(), Value::Float(scale)),
        ("text_scale".into(), Value::Float(text_scale)),
        ("gap".into(), Value::Int(gap_px)),
        ("gap_scale".into(), Value::Float(gap_scale)),
        ("color".into(), item.get("color").cloned().unwrap_or(Value::Null)),
    ];
    let set = |res: &mut Vec<(String, Value)>, k: &str, v: Value| {
        if let Some(slot) = res.iter_mut().find(|(rk, _)| rk == k) {
            slot.1 = v;
        } else {
            res.push((k.to_string(), v));
        }
    };
    if let Value::Object(entries) = theme {
        for (k, v) in entries {
            if let Value::Str(s) = v
                && s.starts_with('#')
                && s.chars().count() == 7
            {
                set(&mut res, k, v.clone());
            }
        }
    }
    for k in ["accent", "light", "muted", "text"] {
        set(&mut res, k, pick(k));
    }
    if let Some(v) = item.get("id") {
        set(&mut res, "id", v.clone());
    }
    if let Some(v) = item.get("tray") {
        set(&mut res, "tray", Value::Int(int_of(v)?));
    }
    if let Some(v) = item.get("fixed") {
        set(&mut res, "fixed", Value::Bool(v.truthy()));
    }
    if let Some(v) = item.get("width") {
        set(&mut res, "width", Value::Int(round_half_even(numeric(v)? * gap_scale) as i64));
    }
    if let Some(v) = item.get("exec") {
        set(&mut res, "exec", v.clone());
    }
    if let Some(v) = item.get("period") {
        set(&mut res, "period", Value::Int(int_of(v)?));
    }
    if let Some(v) = item.get("click") {
        set(&mut res, "click", v.clone());
    }
    if let Some(v) = item.get("app") {
        set(&mut res, "app", v.clone());
    }
    Ok(Value::Object(res))
}

// ---------------------------------------------------------------------------------------------------------------
// effective() (desktop-hosts/spectre/bin/sky-panel-effective)
// ---------------------------------------------------------------------------------------------------------------

/// `safe_key(item_id)`: every character outside `[A-Za-z0-9_.-]` becomes `_` (one `_` per character).
pub fn safe_key(item_id: &str) -> String {
    item_id.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') { c } else { '_' }).collect()
}

/// `cell-<n>` is the key of the n-th cell of the workspace strip in a panel's hit table (`HitTable::from_layout`), `dock-<n>` that of the
/// n-th slot of the dock.
pub(crate) fn is_strip_key(key: &str) -> bool {
    ["cell-", "dock-"].iter().any(|prefix| key.strip_prefix(prefix).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
}

/// What the widget key of an item is made of.
pub(crate) enum KeyOf {
    /// a built-in item: its kind is its key
    Kind(String),
    /// an own item: the `safe_key` of its id
    Id(String),
}

/// The widget keys of the items of one panel, in their order; the only place where a key is given. No two items have the same one:
/// the panel finds an item, its picture and its command by the key. An own item whose key is taken, by a built-in kind (`cpu`), by a
/// cell of the workspace strip (`cell-1`), by a slot of the dock (`dock-1`) or by an id before it that differs only in replaced characters (`c a`, `c+a` -> `c_a`), gets
/// the key with a number, `c_a-2`; the ids in the file stay as they are. An empty id has no key ("").
pub(crate) fn unique_keys(items: &[KeyOf]) -> Vec<String> {
    let wanted: Vec<String> = items
        .iter()
        .map(|i| match i {
            KeyOf::Kind(kind) => kind.clone(),
            KeyOf::Id(id) => safe_key(id),
        })
        .collect();
    let mut given: Vec<String> = Vec::with_capacity(items.len());
    for (item, key) in items.iter().zip(&wanted) {
        let free = |k: &String| !BUILTIN_ORDER.contains(&k.as_str()) && !is_strip_key(k) && !given.contains(k);
        let key = match item {
            // a numbered key that is somebody's own stays theirs
            KeyOf::Id(_) if !key.is_empty() && !free(key) => (2u64..).map(|n| format!("{key}-{n}")).find(|k| free(k) && !wanted.contains(k)).unwrap_or_default(),
            _ => key.clone(),
        };
        given.push(key);
    }
    given
}

/// [`unique_keys`] of the items of a configuration.
pub fn item_keys(cfg: &Config) -> Vec<String> {
    let names: Vec<KeyOf> = cfg
        .items
        .iter()
        .map(|i| match &i.kind {
            Kind::Command | Kind::Launcher | Kind::Gap => KeyOf::Id(i.id.clone().unwrap_or_default()),
            Kind::Builtin(kind) => KeyOf::Kind(kind.clone()),
        })
        .collect();
    unique_keys(&names)
}

/// Where `.desktop` files are looked up (`$XDG_DATA_HOME`, then `$XDG_DATA_DIRS`).
pub struct DesktopDirs {
    pub dirs: Vec<PathBuf>,
}

impl DesktopDirs {
    /// Python: `XDG_DATA_HOME or ~/.local/share`, then `(XDG_DATA_DIRS or "/usr/local/share:/usr/share").split(":")`.
    pub fn from_env(env: impl Fn(&str) -> Option<String>) -> Self {
        let first = match env("XDG_DATA_HOME").filter(|s| !s.is_empty()) {
            Some(d) => PathBuf::from(d),
            None => PathBuf::from(env("HOME").unwrap_or_default()).join(".local/share"),
        };
        let rest = env("XDG_DATA_DIRS").filter(|s| !s.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let mut dirs = vec![first];
        dirs.extend(rest.split(':').map(PathBuf::from));
        Self { dirs }
    }

    /// `desktop_icon(app)`: `Icon=` of `<app>.desktop` inside `[Desktop Entry]` ("" when not found).
    pub fn icon_of(&self, app: &str) -> String {
        for dir in &self.dirs {
            let path = dir.join("applications").join(format!("{app}.desktop"));
            let Ok(bytes) = std::fs::read(&path) else { continue };
            let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n").replace('\r', "\n");
            let mut inside = false;
            for line in text.split('\n') {
                let line = line.trim();
                if line.starts_with('[') {
                    inside = line == "[Desktop Entry]";
                } else if let (true, Some(rest)) = (inside, line.strip_prefix("Icon=")) {
                    return rest.trim().to_string();
                }
            }
        }
        String::new()
    }
}

/// One row of the effective panel (what `sky-panel.js` used to receive as `skyPanel.items`).
#[derive(Clone, Debug, PartialEq)]
pub struct EffItem {
    pub kind: String,
    /// SNI Id selected by a pinned inline item.
    pub sni_id: Option<String>,
    pub visible: bool,
    /// Gap in reference px after `look.gap_scale` (already rounded half to even).
    pub gap: i64,
    pub scale: f64,
    /// Widget key: the kind for built-ins, the file-name safe id for own items.
    pub key: String,
    pub tray: Option<i64>,
    pub width: Option<i64>,
    pub app: Option<String>,
    pub icon: Option<String>,
    pub click: Option<String>,
    pub period: Option<i64>,
    /// dock only: filter the copy panels' lists by their own screen (see `Item::by_screen`).
    pub by_screen: bool,
    /// dock only: the button that ends a program in the window lists (see `Item::force_close`).
    pub force_close: bool,
    /// date only: the calendar's week-number column (see `Item::week_numbers`).
    pub week_numbers: bool,
    /// battery and audio only: the chosen pictures of the menu's rows (see `Item::menu_icons`).
    pub menu_icons: BTreeMap<String, String>,
}

impl EffItem {
    /// The JSON object `sky-panel-effective` prints (same key order).
    pub fn to_value(&self) -> Value {
        let mut o: Vec<(String, Value)> = vec![
            ("kind".into(), Value::Str(self.kind.clone())),
            ("visible".into(), Value::Bool(self.visible)),
            ("gap".into(), Value::Int(self.gap)),
            ("scale".into(), Value::Float(self.scale)),
            ("key".into(), Value::Str(self.key.clone())),
        ];
        if let Some(id) = &self.sni_id {
            o.push(("id".into(), Value::Str(id.clone())));
        }
        if let Some(t) = self.tray {
            o.push(("tray".into(), Value::Int(t)));
        }
        if let Some(w) = self.width {
            o.push(("width".into(), Value::Int(w)));
        }
        if let Some(a) = &self.app {
            o.push(("app".into(), Value::Str(a.clone())));
        }
        if let Some(i) = &self.icon {
            o.push(("icon".into(), Value::Str(i.clone())));
        }
        if let Some(c) = &self.click {
            o.push(("click".into(), Value::Str(c.clone())));
        }
        if let Some(p) = self.period {
            o.push(("period".into(), Value::Int(p)));
        }
        if self.by_screen {
            o.push(("by_screen".into(), Value::Bool(true)));
        }
        if self.force_close {
            o.push(("force_close".into(), Value::Bool(true)));
        }
        if !self.week_numbers {
            o.push(("week_numbers".into(), Value::Bool(false)));
        }
        if !self.menu_icons.is_empty() {
            o.push(("menu_icons".into(), text_map_value(&self.menu_icons)));
        }
        Value::Object(o)
    }
}

/// `re.match(r"^[A-Za-z0-9_.+-]+$", app)`: `$` accepts one trailing newline.
fn app_matches(app: &str) -> bool {
    let body = app.strip_suffix('\n').unwrap_or(app);
    !body.is_empty() && body.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-'))
}

/// `re.sub(r"\.desktop$", "", app)`: also before one trailing newline.
fn strip_desktop_suffix(app: &str) -> String {
    if let Some(body) = app.strip_suffix(".desktop\n") {
        return format!("{body}\n");
    }
    app.strip_suffix(".desktop").unwrap_or(app).to_string()
}

/// `effective(cfg)`: the rows of the panel for the layout.
pub fn effective(cfg: &Config, theme: &Value, desktop: &DesktopDirs) -> Result<Vec<EffItem>, SettingsError> {
    let mut out = Vec::new();
    for (item, key) in cfg.items.iter().zip(item_keys(cfg)) {
        let item_v = item.to_value();
        let lk = look(LookOf::Item(&item_v), cfg, theme)?;
        let mut gap = match lk.get("gap") {
            Some(Value::Int(g)) => *g,
            _ => 0,
        };
        if item.kind.name() == "sni" && item.app.is_some() && gap == 0 {
            gap = 12; // the original inline entry used zero; match the next application indicator
        }
        let scale = lk.get("scale").and_then(|s| s.to_float().ok()).unwrap_or(1.0);
        let mut row = EffItem {
            kind: item.kind.name().to_string(),
            sni_id: (item.kind.name() == "sni").then(|| item.id.clone()).flatten(),
            visible: item.visible,
            gap,
            scale,
            key,
            tray: None,
            width: None,
            app: (item.kind.name() == "sni").then(|| item.app.clone()).flatten(),
            icon: None,
            click: None,
            period: None,
            by_screen: item.by_screen,
            force_close: item.force_close,
            week_numbers: item.week_numbers,
            menu_icons: item.menu_icons.clone(),
        };
        if row.key.is_empty() {
            continue;
        }
        row.tray = item.tray;
        match item.kind {
            Kind::Gap => {
                row.width = match lk.get("width") {
                    Some(Value::Int(w)) => Some(*w),
                    _ => None,
                };
            }
            Kind::Launcher => {
                let app = strip_desktop_suffix(item.app.as_deref().unwrap_or(""));
                if !app_matches(&app) {
                    continue;
                }
                let icon = desktop.icon_of(&app);
                row.icon = Some(if icon.is_empty() { "application-x-executable".to_string() } else { icon });
                row.app = Some(app);
            }
            Kind::Command => {
                row.click = Some(item.click.clone().unwrap_or_default());
                row.period = item.period;
            }
            Kind::Builtin(_) => {
                if item.kind.name() == "sni" && let Some(id) = row.app.as_deref() {
                    // the id may be written with the file's `.desktop`, or end so itself (`org.telegram.desktop`)
                    let icon = Some(desktop.icon_of(id)).filter(|icon| !icon.is_empty()).unwrap_or_else(|| desktop.icon_of(&strip_desktop_suffix(id)));
                    row.icon = Some(if icon.is_empty() { id.to_string() } else { icon });
                }
            }
        }
        out.push(row);
    }
    Ok(out)
}

/// The stdout line of `sky-panel-effective`: `{"items":[...]}` in `json.dumps(separators=(",", ":"))` form.
pub fn effective_line(rows: &[EffItem]) -> String {
    Value::Object(vec![("items".into(), Value::List(rows.iter().map(EffItem::to_value).collect()))]).dumps_compact()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `date` item of a panel.json with `"week_numbers": <value>` (or without the key), read leniently, and its effective row.
    fn date_week_numbers(value: Option<&str>) -> (bool, bool, Option<Value>) {
        let key = value.map_or(String::new(), |v| format!(r#", "week_numbers": {v}"#));
        let raw = pyvalue::parse(&format!(r#"{{"items": [{{"kind": "date", "visible": true{key}}}, {{"kind": "dock", "week_numbers": false}}]}}"#)).expect("json");
        let env = Env { fc: &SystemFcMatch, cwd: PathBuf::from("/") };
        let cfg = validate(&raw, false, &env).expect("valid");
        let date = cfg.items.iter().find(|i| i.kind.name() == "date").expect("date item");
        let dock = cfg.items.iter().find(|i| i.kind.name() == "dock").expect("dock item");
        assert!(dock.week_numbers, "the option belongs to the date item only");
        let theme = Value::Object(Vec::new());
        let eff = effective(&cfg, &theme, &DesktopDirs { dirs: Vec::new() }).ok().and_then(|rows| rows.into_iter().find(|r| r.kind == "date")).map(|r| r.to_value());
        (date.week_numbers, obj_get(&date.to_value(), "week_numbers").is_some(), eff)
    }

    #[test]
    fn clock_face_is_read_only_for_the_clock() {
        for (value, want) in [
            (r#"{"kind":"clock","face":"diablo"}"#, FaceStyle::Diablo),
            (r#"{"kind":"clock"}"#, FaceStyle::Segments),
            (r#"{"kind":"clock","face":"gothic"}"#, FaceStyle::Segments),
            (r#"{"kind":"wifi","face":"diablo"}"#, FaceStyle::Segments),
        ] {
            let items = read_items(value);
            let item = items.iter().find(|item| item.kind.name() == if value.contains("wifi") { "wifi" } else { "clock" }).expect("item");
            assert_eq!(item.face, want, "{value}");
            assert_eq!(obj_get(&item.to_value(), "face").and_then(Value::as_str), (want == FaceStyle::Diablo).then_some("diablo"));
        }
    }

    /// The items of a panel.json made of `items_json`, read leniently.
    fn read_items(items_json: &str) -> Vec<Item> {
        let raw = pyvalue::parse(&format!(r#"{{"items": [{items_json}]}}"#)).expect("json");
        let env = Env { fc: &SystemFcMatch, cwd: PathBuf::from("/") };
        validate(&raw, false, &env).expect("valid").items
    }

    // `org.telegram.desktop` is an id, its file is `org.telegram.desktop.desktop`
    #[test]
    fn the_icon_of_an_application_on_the_bar_is_found_by_its_id_and_by_its_file_name() {
        let data = crate::scratch::ScratchDir::new("settings-app-icon");
        std::fs::create_dir_all(data.join("applications")).expect("dir");
        for file in ["org.telegram.desktop.desktop", "org.example.App.desktop"] {
            std::fs::write(data.join("applications").join(file), format!("[Desktop Entry]\nIcon=icon of {file}\n")).expect("desktop file");
        }
        let desktop = DesktopDirs { dirs: vec![data.path().to_path_buf()] };
        for (id, icon) in [
            ("org.telegram.desktop", "icon of org.telegram.desktop.desktop"),
            ("org.example.App", "icon of org.example.App.desktop"),
            ("org.example.App.desktop", "icon of org.example.App.desktop"),
            ("not.there", "not.there"),
        ] {
            let items = read_items(&format!(r#"{{"kind": "sni", "id": "x", "desktop_id": "{id}", "visible": true}}"#));
            let rows = effective(&Config { items, ..Config::defaults() }, &Value::Object(Vec::new()), &desktop).expect("effective");
            let row = rows.iter().find(|row| row.kind == "sni").expect("sni row");
            assert_eq!(row.icon.as_deref(), Some(icon), "{id}");
        }
    }

    #[test]
    fn menu_icons_of_the_battery_and_audio_items() {
        let items = read_items(r#"{"kind": "battery", "menu_icons": {"screen:eDP-1": "sky:lower", "touchpad": 5, "key_sounds": ""}}, {"kind": "audio", "menu_icons": {"echo_cancel": "audio-input-microphone"}}, {"kind": "date", "menu_icons": {"touchpad": "x"}}"#);
        let by = |k: &str| items.iter().find(|i| i.kind.name() == k).expect(k);
        // only the string values survive
        assert_eq!(by("battery").menu_icons.iter().collect::<Vec<_>>(), vec![(&"screen:eDP-1".to_string(), &"sky:lower".to_string())]);
        assert_eq!(by("audio").menu_icons.get("echo_cancel").map(String::as_str), Some("audio-input-microphone"));
        assert!(by("date").menu_icons.is_empty(), "the option belongs to the two menus' items");
        // written back only when there is a choice
        assert_eq!(obj_get(&by("battery").to_value(), "menu_icons").and_then(|m| obj_get(m, "screen:eDP-1")).and_then(Value::as_str), Some("sky:lower"));
        assert!(obj_get(&by("date").to_value(), "menu_icons").is_none());
        // a non-object is no choice, and nothing is written
        for bad in ["null", "[]", r#""sky:lower""#, "3"] {
            let items = read_items(&format!(r#"{{"kind": "battery", "menu_icons": {bad}}}"#));
            assert!(items[0].menu_icons.is_empty(), "{bad}");
            assert!(obj_get(&items[0].to_value(), "menu_icons").is_none(), "{bad}");
        }
        // and it reaches the effective row
        let items = read_items(r#"{"kind": "audio", "menu_icons": {"touchpad": "sky:touchpad"}}"#);
        let cfg = Config { items, look: LookCfg::defaults() };
        let rows = effective(&cfg, &Value::Object(Vec::new()), &DesktopDirs { dirs: Vec::new() }).expect("effective");
        let audio = rows.iter().find(|r| r.kind == "audio").expect("audio row");
        assert_eq!(audio.menu_icons.get("touchpad").map(String::as_str), Some("sky:touchpad"));
        assert!(audio.to_value().get("menu_icons").is_some());
        // every slot the settings window offers belongs to an item that keeps it
        for kind in MENU_ICON_KINDS {
            let items = read_items(&format!(r#"{{"kind": "{kind}", "menu_icons": {{"hotspot": "sky:x"}}}}"#));
            assert_eq!(items.iter().find(|i| i.kind.name() == kind).expect(kind).menu_icons.len(), 1, "{kind}");
        }
        assert!(rows.iter().filter(|r| r.kind != "audio").all(|r| r.to_value().get("menu_icons").is_none()));
    }

    #[test]
    fn force_close_is_the_docks_and_off_unless_it_is_true() {
        let read = |kind: &str, value: &str| {
            let raw = pyvalue::parse(&format!(r#"{{"items": [{{"kind": "{kind}", "visible": true{value}}}]}}"#)).expect("json");
            let env = Env { fc: &SystemFcMatch, cwd: PathBuf::from("/") };
            let cfg = validate(&raw, false, &env).expect("lenient");
            let item = cfg.items.iter().find(|i| i.kind.name() == kind).expect("the item").clone();
            (item.force_close, obj_get(&item.to_value(), "force_close").is_some())
        };
        assert_eq!(read("dock", ""), (false, false));
        assert_eq!(read("dock", r#", "force_close": true"#), (true, true));
        for other in ["false", "1", r#""true""#, "null"] {
            assert_eq!(read("dock", &format!(r#", "force_close": {other}"#)), (false, false), "{other}");
        }
        assert_eq!(read("clock", r#", "force_close": true"#), (false, false));
    }

    #[test]
    fn week_numbers_option_of_the_date_item() {
        // absent: on, and nothing written back (the key appears only when it is off)
        assert!(date_week_numbers(None).0);
        assert!(!date_week_numbers(None).1);
        assert!(date_week_numbers(Some("true")).0);
        // off: kept, written back as false
        let (on, written, _) = date_week_numbers(Some("false"));
        assert!(!on && written);
        // a bad value is the default
        for bad in ["0", r#""false""#, "null", "[]", "2"] {
            assert!(date_week_numbers(Some(bad)).0, "{bad}");
        }
    }

    #[test]
    fn default_sni_has_no_removed_hub_identity() {
        let item = Item::builtin_default("sni").expect("sni default");
        assert_eq!(item.id, None);
        assert_eq!(item.app, None);
        assert!(obj_get(&item.to_value(), "id").is_none());
        let raw = default_items_raw();
        let sni = raw.iter().find(|item| obj_get(item, "kind").and_then(Value::as_str) == Some("sni")).expect("raw sni default");
        assert!(obj_get(sni, "id").is_none());
        assert!(obj_get(sni, "desktop_id").is_none());
    }

    // the one test of the process-wide FC_CACHE (a second one would race it: tests run in parallel); it ends with the clear
    // `session_looks_changed` makes before `Ui::load`, which must leave nothing behind
    #[test]
    fn system_fc_match_cache_and_font_resolution() {
        SystemFcMatch::clear_cache();
        let fc = SystemFcMatch;
        assert_eq!(fc.cached("NonExistentFamilyForTest123"), None);

        // Pre-caching returns the inserted result without calling subprocess
        fc.insert_cached("CustomTestFont", Ok("/path/to/custom.ttf".to_string()));
        assert_eq!(fc.cached("CustomTestFont"), Some(Ok("/path/to/custom.ttf".to_string())));
        assert_eq!(fc.file_of("CustomTestFont"), Ok("/path/to/custom.ttf".to_string()));

        // Error results are also cached
        fc.insert_cached("BadFont", Err(FcFailure::Status(1)));
        assert_eq!(fc.file_of("BadFont"), Err(FcFailure::Status(1)));

        // resolve_font uses the cached mapping without calling fc-match
        let dir = std::env::temp_dir();
        let font_path = dir.join("test_cached_font.ttf");
        let _ = std::fs::write(&font_path, b"dummy font");
        fc.insert_cached("MockFamily", Ok(font_path.to_string_lossy().to_string()));
        let env = Env { fc: &SystemFcMatch, cwd: PathBuf::from("/") };
        let res = resolve_font(&Value::Str("MockFamily".into()), &env);
        let _ = std::fs::remove_file(&font_path);

        let font = res.expect("resolve_font with cached SystemFcMatch");
        assert_eq!(font.family, "MockFamily");
        assert_eq!(font.file, font_path.to_string_lossy().to_string());

        SystemFcMatch::clear_cache();
        assert_eq!(fc.cached("CustomTestFont"), None);
        assert_eq!(fc.cached("MockFamily"), None);
    }

    /// Own items whose ids give the key of a built-in item or of each other, as an older panel.json can have them: every item has a key
    /// of its own, and the ids stay as they are.
    #[test]
    fn no_two_items_have_the_same_key() {
        let env = Env { fc: &SystemFcMatch, cwd: PathBuf::from("/") };
        let own = |id: &str| format!(r#"{{"kind": "command", "id": "{id}", "exec": "echo {id}"}}"#);
        let ids = ["cpu", "c a", "c+a", "c_a-2", "c1"];
        let raw = format!(r#"{{"items": [{{"kind": "cpu", "visible": false}}, {}, {{"kind": "gap", "id": "gpu", "width": 9}}]}}"#, ids.map(own).join(", "));
        let cfg = validate(&pyvalue::parse(&raw).expect("json"), false, &env).expect("valid");
        assert_eq!(cfg.items.iter().filter(|i| i.kind == Kind::Command).filter_map(|i| i.id.as_deref()).collect::<Vec<_>>(), ids);
        let rows = effective(&cfg, &Value::Object(Vec::new()), &DesktopDirs { dirs: Vec::new() }).expect("effective");
        assert_eq!(rows.iter().filter(|r| r.kind == "command").map(|r| r.key.as_str()).collect::<Vec<_>>(), ["cpu-2", "c_a", "c_a-3", "c_a-2", "c1"]);
        assert_eq!(rows.iter().find(|r| r.kind == "gap").map(|r| r.key.as_str()), Some("gpu-2"));
        assert!(rows.iter().filter(|r| BUILTIN_ORDER.contains(&r.kind.as_str())).all(|r| r.key == r.kind));
        let keys: std::collections::HashSet<&str> = rows.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys.len(), rows.len());
        assert_eq!(item_keys(&cfg), rows.iter().map(|r| r.key.clone()).collect::<Vec<_>>());
    }

    /// The cells of the workspace strip are `cell-<n>` and the slots of the dock `dock-<n>` in the hit table an own item's key is looked up in.
    #[test]
    fn an_own_item_never_has_the_key_of_a_strip_cell() {
        let ids = ["cell-1", "cell-12", "cell-x", "cell-", "dock-1", "dock-x"];
        let names: Vec<KeyOf> = ids.iter().map(|id| KeyOf::Id((*id).to_string())).collect();
        assert_eq!(unique_keys(&names), ["cell-1-2", "cell-12-2", "cell-x", "cell-", "dock-1-2", "dock-x"]);
    }
}
