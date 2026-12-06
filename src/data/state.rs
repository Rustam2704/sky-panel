//! State inputs of the workspace strip's fire (step 1.7), consumed as the original indicator consumes them.
//!
//! Original (indicator `main.qml`, `IND`): `setVisibility(text)` (lines 69-77) reads `/org/sky/Genmon/state` Json:
//! `fireVisible = !locked && !screen_off && !isFullscreen`, `isFullscreen = Array.isArray(fullscreen_outputs) ?
//! fullscreen_outputs.includes(Screen.name) : !!fullscreen`; an empty text is ignored (line 70); a text that does not parse
//! keeps the previous value (try/catch, line 76); the initial value is `true` (line 52). `/org/sky/Genmon/fire` Json is
//! `fireDir = text.trim() || defaultFireDir` (line 103).
//!
//! The model here is pure: it takes [`Input`]s, in the order the D-Bus worker saw them on the wire, and answers
//! [`StateModel::fire_visible`] per output. Two inputs go beyond the original, both as "direct event source first, the
//! genmond copy as fallback" (deviations M-22 .. M-25): the screen lock comes from `org.freedesktop.ScreenSaver` itself, the
//! screen-off flag of an output from the compositor (`data::screen`).
//!
//! The verdict stops the whole panel of an output (fire, clock, pictures of facts: `wayland::layer`), so it must mean "this panel
//! is not on screen" and nothing weaker. For a fullscreen window that is `fullscreen_outputs` alone: KWin's script lists an output
//! there only while a fullscreen window is stacked ABOVE that output's panel (star-time `kwin/sky-wallpaper-state.js`). The plain
//! `fullscreen` flag of the document is the wallpaper's fact ("a fullscreen window exists", at any depth; before the script's first
//! report: genmond's startup snapshot of every output together) and is not read here: the original fell back to it without the
//! list, which stopped every panel for a window that covered none of them, for as long as the script stayed unloaded. No list =
//! nothing is known to cover the panel = it runs (05.12.2026: the panel above an inactive fullscreen window stood still, its
//! clock minutes behind the other screen's).

use std::path::PathBuf;

use serde_json::Value;

/// One fact that arrived from the session bus (see `dbus::genmon_state`).
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// `/org/sky/Genmon/state` property `Json` (a `Get` reply or a `PropertiesChanged` value)
    StateJson(String),
    /// `/org/sky/Genmon/fire` property `Json`
    FireJson(String),
    /// the owner of `org.sky.WallpaperState` (genmond) is on the bus (true) or gone (false)
    GenmonOwner(bool),
    /// `org.freedesktop.ScreenSaver.ActiveChanged` / `GetActive`
    Locked(bool),
    /// the owner of `org.freedesktop.ScreenSaver` is on the bus (true) or gone (false)
    ScreenSaverOwner(bool),
}

/// What the state JSON says (fields the panel reads; the rest of genmond's document is not the panel's business).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct JsonState {
    pub locked: bool,
    pub screen_off: bool,
    /// the outputs whose panel is under a fullscreen window; `None` when the key is absent or not an array (nothing is known
    /// to cover any panel)
    pub fullscreen_outputs: Option<Vec<String>>,
}

/// JavaScript truthiness of a JSON value (the QML does `!state.locked`, `!!state.fullscreen`).
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// What `setVisibility` does with a text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Parsed {
    /// empty text, invalid JSON or JSON `null` (`null.locked` throws inside the QML's try): the previous value stays
    Ignored,
    State(JsonState),
}

impl JsonState {
    pub fn parse(text: &str) -> Parsed {
        if text.is_empty() {
            return Parsed::Ignored;
        }
        let Ok(value) = serde_json::from_str::<Value>(text) else { return Parsed::Ignored };
        if value.is_null() {
            return Parsed::Ignored;
        }
        // any other JSON value is a legal `state` in JavaScript; only an object has fields, the rest reads as all-undefined
        let get = |k: &str| value.as_object().and_then(|o| o.get(k));
        let fullscreen_outputs = match get("fullscreen_outputs") {
            Some(Value::Array(items)) => Some(items.iter().filter_map(|i| i.as_str().map(str::to_string)).collect()),
            _ => None,
        };
        Parsed::State(JsonState {
            locked: truthy(get("locked")),
            screen_off: truthy(get("screen_off")),
            fullscreen_outputs,
        })
    }

    /// The panel on `output` (`Screen.name`; an unknown name is `""`) is under a fullscreen window: the output is in the list.
    pub fn fullscreen_on(&self, output: &str) -> bool {
        self.fullscreen_outputs.as_ref().is_some_and(|list| list.iter().any(|n| n == output))
    }
}

/// `defaultFireDir` (IND:55): `@HOME@/.local/share/sky-desktop/fire`.
pub fn default_fire_dir(home: &str) -> PathBuf {
    PathBuf::from(home).join(".local/share/sky-desktop/fire")
}

/// `fireDir = text.trim() || defaultFireDir` (IND:103). JavaScript's `trim` also strips the byte order mark.
pub fn fire_dir_from_text(text: &str, home: &str) -> PathBuf {
    let t = text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if t.is_empty() { default_fire_dir(home) } else { PathBuf::from(t) }
}

/// Why the fire of one output is not running (first match in the order of the original's expression).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paused {
    Locked,
    ScreenOff,
    Fullscreen,
}

impl Paused {
    pub fn as_str(self) -> &'static str {
        match self {
            Paused::Locked => "locked",
            Paused::ScreenOff => "screen-off",
            Paused::Fullscreen => "fullscreen",
        }
    }
}

/// Everything the session bus told the panel, as one value. Built fresh at start (nothing is read from a leftover).
#[derive(Clone, Debug, PartialEq)]
pub struct StateModel {
    home: String,
    json: JsonState,
    fire_dir: PathBuf,
    genmond_present: bool,
    /// `Some` only while `org.freedesktop.ScreenSaver` has an owner and its state is known
    saver_locked: Option<bool>,
    saver_present: bool,
}

/// What changed in the model after one [`Input`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Changed {
    /// anything that can change a fire verdict (lock, JSON fields)
    pub visibility: bool,
    /// the sprite-sheet directory changed
    pub fire_dir: bool,
}

impl StateModel {
    pub fn new(home: &str) -> StateModel {
        StateModel {
            home: home.to_string(),
            json: JsonState::default(),
            fire_dir: default_fire_dir(home),
            genmond_present: false,
            saver_locked: None,
            saver_present: false,
        }
    }

    pub fn fire_dir(&self) -> &PathBuf {
        &self.fire_dir
    }

    pub fn json(&self) -> &JsonState {
        &self.json
    }

    pub fn genmond_present(&self) -> bool {
        self.genmond_present
    }

    pub fn saver_present(&self) -> bool {
        self.saver_present
    }

    /// The lock: ScreenSaver itself while it is on the bus (M-23), else the genmond copy (= the original).
    pub fn locked(&self) -> bool {
        self.saver_locked.unwrap_or(self.json.locked)
    }

    pub fn apply(&mut self, input: Input) -> Changed {
        let before_visible = (self.locked(), self.json.clone());
        let before_dir = self.fire_dir.clone();
        match input {
            Input::StateJson(text) => {
                if let Parsed::State(s) = JsonState::parse(&text) {
                    self.json = s;
                }
            }
            Input::FireJson(text) => self.fire_dir = fire_dir_from_text(&text, &self.home),
            Input::GenmonOwner(present) => {
                self.genmond_present = present;
                if !present {
                    // M-22: the owner of the state is gone; its last words are not the truth any more (explicit reset,
                    // the QML Properties keep the last value forever)
                    self.json = JsonState::default();
                    self.fire_dir = default_fire_dir(&self.home);
                }
            }
            Input::ScreenSaverOwner(present) => {
                self.saver_present = present;
                if !present {
                    self.saver_locked = None;
                }
            }
            Input::Locked(l) => {
                // a lock signal from a name that is not (or no longer) on the bus is dropped: ownership is the source
                if self.saver_present {
                    self.saver_locked = Some(l);
                }
            }
        }
        Changed {
            visibility: before_visible != (self.locked(), self.json.clone()),
            fire_dir: before_dir != self.fire_dir,
        }
    }

    /// Why the fire on `output` is paused, `None` when it runs. `screen_off` is the output's own state when the compositor
    /// told it (M-24), else the genmond copy.
    pub fn paused(&self, output: &str, screen_off: Option<bool>) -> Option<Paused> {
        if self.locked() {
            Some(Paused::Locked)
        } else if screen_off.unwrap_or(self.json.screen_off) {
            Some(Paused::ScreenOff)
        } else if self.json.fullscreen_on(output) {
            Some(Paused::Fullscreen)
        } else {
            None
        }
    }

    /// `fireVisible` of the original for the panel on `output`.
    pub fn fire_visible(&self, output: &str, screen_off: Option<bool>) -> bool {
        self.paused(output, screen_off).is_none()
    }
}

/// Remembers the last verdict per panel so that only changes are reported (events, not a stream of repeats).
#[derive(Debug, Default)]
pub struct FireGate {
    last: std::collections::BTreeMap<u32, Option<Paused>>,
}

/// One panel as the gate sees it: id, connector name (`""` while unknown) and the output's own screen state.
pub struct PanelView<'a> {
    pub key: u32,
    pub output: &'a str,
    pub screen_off: Option<bool>,
}

impl FireGate {
    pub fn new() -> FireGate {
        FireGate::default()
    }

    pub fn forget(&mut self, key: u32) {
        self.last.remove(&key);
    }

    /// Verdicts that differ from the last reported ones (a panel seen for the first time is always reported: that is its start
    /// state), as `(key, why paused or None when the fire runs)`.
    pub fn refresh(&mut self, model: &StateModel, panels: &[PanelView<'_>]) -> Vec<(u32, Option<Paused>)> {
        let mut changed = Vec::new();
        for p in panels {
            let now = model.paused(p.output, p.screen_off);
            if self.last.get(&p.key) != Some(&now) {
                self.last.insert(p.key, now);
                changed.push((p.key, now));
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visible(text: &str, output: &str) -> bool {
        let mut m = StateModel::new("/h");
        m.apply(Input::StateJson(text.to_string()));
        m.fire_visible(output, None)
    }

    // parity: STR-007 parity: G1-111
    #[test]
    fn initial_value_is_visible() {
        assert!(StateModel::new("/h").fire_visible("eDP-1", None));
    }

    // parity: STR-007 parity: LIF-006 parity: WIN-010
    #[test]
    fn the_original_expression_over_a_table() {
        // (text, output, fireVisible of setVisibility)
        let table: &[(&str, &str, bool)] = &[
            (r#"{"locked":false,"screen_off":false,"fullscreen":false}"#, "eDP-1", true),
            (r#"{"locked":true}"#, "eDP-1", false),
            (r#"{"screen_off":true}"#, "eDP-1", false),
            // fullscreen_outputs: per output; the plain `fullscreen` flag is the wallpaper's and is never consulted
            (r#"{"fullscreen":true,"fullscreen_outputs":["DP-1"]}"#, "eDP-1", true),
            (r#"{"fullscreen":true,"fullscreen_outputs":["DP-1"]}"#, "DP-1", false),
            (r#"{"fullscreen":false,"fullscreen_outputs":["DP-1","eDP-1"]}"#, "eDP-1", false),
            (r#"{"fullscreen":true,"fullscreen_outputs":[]}"#, "eDP-1", true),
            // no list (genmond's startup snapshot, the script not loaded) or a non-array: nothing is known to cover a panel,
            // it runs (the original, IND:73-74, fell back to `fullscreen` here and stopped every panel)
            (r#"{"fullscreen":true}"#, "eDP-1", true),
            (r#"{"fullscreen":true,"fullscreen_outputs":"eDP-1"}"#, "DP-1", true),
            (r#"{"fullscreen":false,"fullscreen_outputs":null}"#, "DP-1", true),
            // JavaScript truthiness: 1, "x", [] and {} are true; 0, "" and null are false
            (r#"{"locked":1}"#, "x", false),
            (r#"{"locked":"x"}"#, "x", false),
            (r#"{"locked":[]}"#, "x", false),
            (r#"{"locked":0,"screen_off":"","fullscreen":null}"#, "x", true),
            // non-string members never equal a name
            (r#"{"fullscreen_outputs":[1,null,true]}"#, "1", true),
            // JSON that is not an object reads as all-undefined: visible
            ("[]", "x", true),
            ("5", "x", true),
            ("\"abc\"", "x", true),
            ("true", "x", true),
        ];
        for (text, out, want) in table {
            assert_eq!(visible(text, out), *want, "{text} on {out}");
        }
    }

    // parity: STR-007
    #[test]
    fn empty_invalid_and_null_texts_keep_the_previous_value() {
        let mut m = StateModel::new("/h");
        m.apply(Input::StateJson(r#"{"fullscreen_outputs":["DP-1"]}"#.into()));
        for junk in ["", "{", "not json", "null", "{\"a\":"] {
            let c = m.apply(Input::StateJson(junk.into()));
            assert!(!c.visibility, "{junk:?}");
            assert!(!m.fire_visible("DP-1", None), "{junk:?}");
        }
    }

    // parity: STR-009
    #[test]
    fn fire_dir_is_trimmed_and_defaults_when_empty() {
        let d = default_fire_dir("/h");
        assert_eq!(d, PathBuf::from("/h/.local/share/sky-desktop/fire"));
        assert_eq!(fire_dir_from_text("  /a/b \n", "/h"), PathBuf::from("/a/b"));
        assert_eq!(fire_dir_from_text("", "/h"), d);
        assert_eq!(fire_dir_from_text(" \t\n\u{feff}", "/h"), d);
        let mut m = StateModel::new("/h");
        assert!(!m.apply(Input::FireJson("".into())).fire_dir);
        assert!(m.apply(Input::FireJson("/x/y\n".into())).fire_dir);
        assert_eq!(m.fire_dir(), &PathBuf::from("/x/y"));
    }

    // parity: G1-112 parity: G1-136
    #[test]
    fn the_lock_follows_screensaver_while_it_has_an_owner_else_the_json() {
        let mut m = StateModel::new("/h");
        // genmond's copy says locked, ScreenSaver not on the bus: the copy counts (= original)
        m.apply(Input::StateJson(r#"{"locked":true}"#.into()));
        assert!(m.locked());
        // ScreenSaver appears and says not locked: the direct source wins
        m.apply(Input::ScreenSaverOwner(true));
        m.apply(Input::Locked(false));
        assert!(!m.locked());
        m.apply(Input::Locked(true));
        assert!(m.locked());
        assert_eq!(m.paused("x", None), Some(Paused::Locked));
        // ScreenSaver vanishes: its last word is dropped, the copy counts again
        m.apply(Input::ScreenSaverOwner(false));
        assert!(m.locked());
        m.apply(Input::StateJson(r#"{"locked":false}"#.into()));
        assert!(!m.locked());
        // a late signal from a name without an owner is dropped
        m.apply(Input::Locked(true));
        assert!(!m.locked());
    }

    // parity: G1-157 parity: G1-162
    #[test]
    fn losing_genmond_resets_state_and_fire_dir() {
        let mut m = StateModel::new("/h");
        m.apply(Input::GenmonOwner(true));
        m.apply(Input::StateJson(r#"{"fullscreen_outputs":["A"],"screen_off":true}"#.into()));
        m.apply(Input::FireJson("/cache/fire/abc".into()));
        assert!(!m.fire_visible("A", None) && !m.fire_visible("B", None));
        let c = m.apply(Input::GenmonOwner(false));
        assert!(c.visibility && c.fire_dir);
        assert!(m.fire_visible("A", None) && m.fire_visible("B", None));
        assert_eq!(m.fire_dir(), &default_fire_dir("/h"));
        // and back: the new owner's values are taken
        m.apply(Input::GenmonOwner(true));
        m.apply(Input::StateJson(r#"{"fullscreen_outputs":["B"]}"#.into()));
        assert!(m.fire_visible("A", None) && !m.fire_visible("B", None));
    }

    // parity: G1-125 parity: G1-126
    #[test]
    fn the_outputs_own_screen_state_beats_the_copy_and_the_copy_fills_the_gap() {
        let mut m = StateModel::new("/h");
        m.apply(Input::StateJson(r#"{"screen_off":true}"#.into()));
        assert_eq!(m.paused("A", None), Some(Paused::ScreenOff));
        assert_eq!(m.paused("A", Some(false)), None);
        m.apply(Input::StateJson(r#"{"screen_off":false}"#.into()));
        assert_eq!(m.paused("A", Some(true)), Some(Paused::ScreenOff));
        assert_eq!(m.paused("A", None), None);
    }

    #[test]
    fn the_order_of_reasons_is_lock_then_screen_then_fullscreen() {
        let mut m = StateModel::new("/h");
        m.apply(Input::StateJson(r#"{"locked":true,"screen_off":true,"fullscreen_outputs":["A"]}"#.into()));
        assert_eq!(m.paused("A", None), Some(Paused::Locked));
        m.apply(Input::StateJson(r#"{"screen_off":true,"fullscreen_outputs":["A"]}"#.into()));
        assert_eq!(m.paused("A", None), Some(Paused::ScreenOff));
        m.apply(Input::StateJson(r#"{"fullscreen_outputs":["A"]}"#.into()));
        assert_eq!(m.paused("A", None), Some(Paused::Fullscreen));
    }

    // parity: STR-012
    #[test]
    fn the_gate_reports_start_states_and_then_only_changes() {
        let mut m = StateModel::new("/h");
        let mut g = FireGate::new();
        let view = |a: Option<bool>, b: Option<bool>| {
            vec![PanelView { key: 1, output: "A", screen_off: a }, PanelView { key: 2, output: "B", screen_off: b }]
        };
        // first sight: both reported, both running
        assert_eq!(g.refresh(&m, &view(None, None)), vec![(1, None), (2, None)]);
        assert!(g.refresh(&m, &view(None, None)).is_empty());
        // fullscreen on B only
        m.apply(Input::StateJson(r#"{"fullscreen_outputs":["B"]}"#.into()));
        assert_eq!(g.refresh(&m, &view(None, None)), vec![(2, Some(Paused::Fullscreen))]);
        // A goes dark by its own report
        assert_eq!(g.refresh(&m, &view(Some(true), None)), vec![(1, Some(Paused::ScreenOff))]);
        // A wakes
        assert_eq!(g.refresh(&m, &view(Some(false), None)), vec![(1, None)]);
        // a panel that left and came back is reported again
        g.forget(2);
        assert_eq!(g.refresh(&m, &view(Some(false), None)), vec![(2, Some(Paused::Fullscreen))]);
    }
}
