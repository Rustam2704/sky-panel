//! The keyboard-layout badge (`sky-osd`, desktop-hosts/spectre/bin/sky-osd) as a pure model: no Wayland, no loop.
//!
//! The original shows the name of a new layout (EN / RU / UA, in its language colour) in a box in the middle of the
//! active screen for `HIDE_MS`, when `sky-chords` writes `$XDG_RUNTIME_DIR/sky-layout` ("<index>\n<NAME>") or KWin sends
//! `layoutChanged(index)`. Both triggers name the same layout, so a name equal to the last one known is not news. Each show
//! writes a fresh token into `sky-layout-armed`; `sky-chords` writes it back into `sky-layout-input` when a key is typed,
//! and the badge with that token hides at once. A visible badge follows `sky-genmon/active-screen`.
//!
//! The layout is born in KWin, so the last one known starts as KWin's own answer to the panel's `getLayout()` ([`Input::Current`]),
//! a start value and never a switch; before that answer the first name heard is the start value. The original took it from `sky-layout` at its start (sky-osd:110-114); that file outlives the
//! session (`/run/user/<uid>` stays with Linger), so a previous session's name swallowed the first switch to it, and with no file a
//! start publication of sky-chords showed a badge without a switch. The file is only the switch signal here.
//!
//! [`Model::apply`] turns one [`Input`] into the [`Out`]s the window side runs, in the original's order (plan OSD-P, 2).

use std::io::Read;
use std::path::PathBuf;

use serde::de::{Deserializer, MapAccess, Visitor};
use serde::Deserialize;

use crate::log;

/// osd/hud.py:12 `HIDE_MS`: how long the badge stays.
pub const HIDE_MS: u64 = 1100;
/// sky-osd:27: the environment variable that overrides [`HIDE_MS`] (the bench holds the badge longer).
pub const HIDE_ENV: &str = "SKY_OSD_HIDE_MS";
/// sky-osd:52 `set_namespace`.
pub const NAMESPACE: &str = "sky-osd";
/// sky-osd:61 `set_opacity(0.90)`.
pub const OPACITY: f64 = 0.90;
/// The file names the badge follows (sky-osd:166-173), in `$XDG_RUNTIME_DIR` and in `$XDG_RUNTIME_DIR/sky-genmon`.
pub const NAMES: &[&str] = &["sky-layout-input", "sky-layout", "active-screen"];

/// The paths of sky-osd:26-31: `run` = `$XDG_RUNTIME_DIR`, else "/tmp".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    pub run: PathBuf,
    /// `sky-layout`: "<index>\n<NAME>" written by sky-chords
    pub layout: PathBuf,
    /// `sky-layout-armed`: the token of the badge on screen
    pub armed: PathBuf,
    /// `sky-layout-input`: the token sky-chords hands back when a key is typed
    pub input: PathBuf,
    /// `sky-genmon`
    pub genmon: PathBuf,
    /// `sky-genmon/active-screen`: the connector name of the active screen
    pub active: PathBuf,
}

impl Paths {
    pub fn from_env(env: &dyn Fn(&str) -> Option<String>) -> Paths {
        // os.environ.get("XDG_RUNTIME_DIR", "/tmp"): a set variable is taken as it is
        let run = PathBuf::from(env("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".to_string()));
        let genmon = run.join("sky-genmon");
        Paths {
            layout: run.join("sky-layout"),
            armed: run.join("sky-layout-armed"),
            input: run.join("sky-layout-input"),
            active: genmon.join("active-screen"),
            genmon,
            run,
        }
    }
}

/// sky-osd:27: `SKY_OSD_HIDE_MS` if it parses as a whole number of ms, else [`HIDE_MS`] (Python crashed on a bad value; here one
/// log line `osd-hide-ms-invalid` and the default).
pub fn hide_ms(env: &dyn Fn(&str) -> Option<String>) -> u64 {
    match env(HIDE_ENV) {
        None => HIDE_MS,
        Some(v) => v.trim().parse::<u64>().unwrap_or_else(|_| {
            log::warn("osd-hide-ms-invalid", &[("value", &v), ("used", &HIDE_MS.to_string())]);
            HIDE_MS
        }),
    }
}

/// sky-osd:33,42 `CODES.get(n, n.upper())`: "us" | "gb" -> "EN", anything else upper-cased ("ru" -> "RU", "de" -> "DE").
pub fn osd_name(short: &str) -> String {
    match short {
        "us" | "gb" => "EN".to_string(),
        other => other.to_uppercase(),
    }
}

/// sky-osd:131-135 `read().split("\n")[1].strip() or None`: the second line, trimmed; no second line or an empty one -> None.
pub fn parse_layout_file(text: &str) -> Option<String> {
    text.split('\n').nth(1).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// sky-osd:125-129: the file's text trimmed, "" when it could not be read (None).
pub fn parse_active_screen(text: Option<&str>) -> String {
    text.map(|t| t.trim().to_string()).unwrap_or_default()
}

/// sky-osd:142 `os.urandom(8).hex()`: 8 bytes of /dev/urandom as 16 lowercase hex digits.
pub fn new_token() -> std::io::Result<String> {
    let mut bytes = [0u8; 8];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// sky-osd:143-148: `<token>\n` into `armed` + ".tmp", then a rename over `armed`.
pub fn write_token(paths: &Paths, token: &str) -> std::io::Result<()> {
    let mut tmp = paths.armed.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, format!("{token}\n"))?;
    std::fs::rename(&tmp, &paths.armed)
}

/// The theme tokens the badge reads (hud.py:15-18,30,38,43-45): `layouts` (name -> colour, in the file's order), `light`
/// (ACCENT), `background`, and the family of `panel_font` (`rsplit(" ", 1)[0]`, hud.py:16).
#[derive(Clone, Debug, PartialEq)]
pub struct OsdTheme {
    pub layouts: Vec<(String, [u8; 3])>,
    pub light: [u8; 3],
    pub background: [u8; 3],
    pub family: String,
}

/// A JSON object of strings read in the file's order (serde_json's own map would sort the keys).
struct Ordered(Vec<(String, String)>);

impl<'de> Deserialize<'de> for Ordered {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Ordered, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Ordered;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object of colour strings")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Ordered, A::Error> {
                let mut out: Vec<(String, String)> = Vec::new();
                while let Some((k, v)) = map.next_entry::<String, String>()? {
                    // a Python dict keeps a repeated key at its first place with the last value
                    match out.iter_mut().find(|(n, _)| *n == k) {
                        Some(slot) => slot.1 = v,
                        None => out.push((k, v)),
                    }
                }
                Ok(Ordered(out))
            }
        }
        d.deserialize_map(V)
    }
}

#[derive(Deserialize)]
struct RawTheme {
    layouts: Ordered,
    light: String,
    background: String,
    panel_font: String,
}

fn rgb(s: &str) -> Result<[u8; 3], String> {
    crate::theme::parse_hex(s).map(|c| [c.0, c.1, c.2]).map_err(|e| e.to_string())
}

impl OsdTheme {
    /// From the theme.json text the panel already holds. A missing token is an Err (the original's KeyError).
    pub fn from_json(text: &str) -> Result<OsdTheme, String> {
        let raw: RawTheme = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let layouts = raw.layouts.0.iter().map(|(n, c)| Ok((n.clone(), rgb(c)?))).collect::<Result<Vec<_>, String>>()?;
        let family = raw.panel_font.rsplit_once(' ').map_or(raw.panel_font.as_str(), |(f, _)| f).to_string();
        Ok(OsdTheme { layouts, light: rgb(&raw.light)?, background: rgb(&raw.background)?, family })
    }

    /// The LAYOUT_COLOURS keys, in the theme's order: the names whose widest sets the label width (sky-osd:76-80).
    pub fn names(&self) -> Vec<&str> {
        self.layouts.iter().map(|(n, _)| n.as_str()).collect()
    }

    fn colour(&self, name: &str) -> Option<[u8; 3]> {
        self.layouts.iter().find(|(n, _)| n == name).map(|(_, c)| *c)
    }

    /// The colours of one name: text `LAYOUT_COLOURS.get(name, ACCENT)` (sky-osd:90); border the `layout-<code>` class colour for
    /// en / ru / ua (sky-osd:93-94, hud.py:43-45), else ACCENT at alpha round(0.35 * 255) = 89 (hud.py:31).
    pub fn look(&self, name: &str) -> Look {
        let text = self.colour(name).unwrap_or(self.light);
        let lower = name.to_lowercase();
        let class = matches!(lower.as_str(), "en" | "ru" | "ua").then(|| self.colour(&lower.to_uppercase())).flatten();
        let border = match class {
            Some([r, g, b]) => [r, g, b, 255],
            None => [self.light[0], self.light[1], self.light[2], 89],
        };
        Look { text, border }
    }
}

/// Text colour (opaque) and border colour with alpha, straight RGBA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub text: [u8; 3],
    pub border: [u8; 4],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    /// sky-layout changed: [`parse_layout_file`] of its text (None: unreadable / no second line)
    File(Option<String>),
    /// KWin's `layoutChanged(index)` (the signal only)
    Kwin(u32),
    /// KWin's `getLayout()` answer (at the panel's start, at KWin's (re)registration, after `layoutListChanged`): the layout now, a
    /// start value; it sets the last name known by index in KWin's list and shows nothing
    Current(u32),
    /// KWin's `getLayoutsList` short names (raw "us", "ru", ...; mapped by [`osd_name`] inside)
    Names(Vec<String>),
    /// sky-layout-input changed: its text (None: unreadable)
    Token(Option<String>),
    /// active-screen changed: [`parse_active_screen`] of it
    ActiveScreen(String),
    /// the one-shot hide timer
    TimerFired,
    /// the surface went (output removed / layer surface `closed`)
    Gone,
    /// a Show could not make a window (no Ui, no font, no buffer)
    ShowFailed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Out {
    /// place + show_layout (+ restart the timer); `output` is the active-screen text as it is, the window side picks the output
    Show { name: String, look: Look, output: String },
    /// place() of a visible badge; the timer untouched
    Move { output: String },
    /// dismiss(cancel_timeout=True): the window destroyed, the timer removed
    Hide,
    /// write the token through [`write_token`]
    WriteToken(String),
}

pub struct Model {
    theme: OsdTheme,
    names: Vec<String>,
    last: Option<String>,
    token: Option<String>,
    active_screen: String,
    visible: bool,
}

impl Model {
    /// sky-osd:110-114 without the read of sky-layout: `last` unknown until KWin's [`Input::Current`] (see the module text),
    /// `active_screen` read, `names` empty until KWin's list arrives, no token, hidden.
    pub fn new(theme: OsdTheme, active_screen: Option<&str>) -> Model {
        Model {
            theme,
            names: Vec::new(),
            last: None,
            token: None,
            active_screen: parse_active_screen(active_screen),
            visible: false,
        }
    }

    /// One input -> what the window side must do, in order. `fresh_token` is called only by an announce that shows; None from it =
    /// no token this time (no WriteToken, token None).
    pub fn apply(&mut self, input: Input, fresh_token: &mut dyn FnMut() -> Option<String>) -> Vec<Out> {
        match input {
            Input::File(Some(name)) => self.announce(name, fresh_token),
            Input::File(None) => Vec::new(),
            Input::Kwin(index) => match self.names.get(index as usize).cloned() {
                Some(name) => self.announce(name, fresh_token),
                None => Vec::new(),
            },
            Input::Current(index) => {
                if let Some(name) = self.names.get(index as usize) {
                    self.last = Some(name.clone());
                }
                Vec::new()
            }
            Input::Names(list) => {
                self.names = list.iter().map(|n| osd_name(n)).collect();
                Vec::new()
            }
            Input::Token(Some(text)) => {
                if self.visible && self.token.as_deref() == Some(text.trim()) {
                    self.visible = false;
                    vec![Out::Hide]
                } else {
                    Vec::new()
                }
            }
            Input::Token(None) => Vec::new(),
            Input::ActiveScreen(screen) => {
                self.active_screen = screen;
                if self.visible {
                    vec![Out::Move { output: self.active_screen.clone() }]
                } else {
                    Vec::new()
                }
            }
            Input::TimerFired | Input::Gone => {
                if std::mem::replace(&mut self.visible, false) {
                    vec![Out::Hide]
                } else {
                    Vec::new()
                }
            }
            Input::ShowFailed => {
                self.visible = false;
                Vec::new()
            }
        }
    }

    /// sky-osd:137-148.
    fn announce(&mut self, name: String, fresh_token: &mut dyn FnMut() -> Option<String>) -> Vec<Out> {
        if name.is_empty() || self.last.as_deref() == Some(name.as_str()) {
            return Vec::new();
        }
        // nothing known yet (a login: the panel is up before KWin has its keyboard service): this is the layout now, not a switch
        if self.last.replace(name.clone()).is_none() {
            return Vec::new();
        }
        self.visible = true;
        self.token = fresh_token();
        let mut outs = vec![Out::Show { look: self.theme.look(&name), name, output: self.active_screen.clone() }];
        if let Some(t) = &self.token {
            outs.push(Out::WriteToken(t.clone()));
        }
        outs
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    pub fn last(&self) -> Option<&str> {
        self.last.as_deref()
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// The theme the model was made with (the window side measures and paints with it).
    pub fn theme(&self) -> &OsdTheme {
        &self.theme
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THEME: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop/theme.json");
    const EN: [u8; 3] = [0x3b, 0x7d, 0xdd];
    const RU: [u8; 3] = [0x8f, 0x5b, 0x2e];
    const UA: [u8; 3] = [0xff, 0xd4, 0x47];

    fn theme() -> OsdTheme {
        OsdTheme::from_json(&std::fs::read_to_string(THEME).expect("theme")).expect("osd theme")
    }

    /// A badge whose start value is known, a layout none of the tests switches to.
    fn model(active: Option<&str>) -> Model {
        let mut m = Model::new(theme(), active);
        assert_eq!(m.apply(file("ZZ"), &mut || None), vec![], "the first name heard is the layout now, not a switch (P252)");
        assert!(!m.visible());
        m
    }

    /// "t1", "t2", ...
    fn counter() -> impl FnMut() -> Option<String> {
        let mut n = 0;
        move || {
            n += 1;
            Some(format!("t{n}"))
        }
    }

    fn show(name: &str, output: &str) -> Out {
        Out::Show { name: name.to_string(), look: theme().look(name), output: output.to_string() }
    }

    fn names(list: &[&str]) -> Input {
        Input::Names(list.iter().map(|s| s.to_string()).collect())
    }

    fn file(name: &str) -> Input {
        Input::File(Some(name.to_string()))
    }

    // KWin's getLayout answer is the start value: sky-chords' start publication of the same layout is not news (X2, S4-1 2.2)
    #[test]
    fn no_file_at_start_then_the_first_publication_is_not_news() {
        let mut t = counter();
        let mut m = Model::new(theme(), None);
        assert_eq!(m.last(), None, "nothing known before KWin answers");
        m.apply(names(&["us", "ru", "ua"]), &mut t);
        assert_eq!(m.apply(Input::Current(1), &mut t), vec![], "a start value shows nothing");
        assert_eq!(m.last(), Some("RU"));
        assert_eq!(m.apply(file("RU"), &mut t), vec![]);
        assert_eq!(m.apply(Input::Kwin(1), &mut t), vec![]);
        assert!(!m.visible());
        assert_eq!(m.apply(file("UA"), &mut t), vec![show("UA", ""), Out::WriteToken("t1".into())], "a switch after it shows");
    }

    // the previous session's sky-layout (RU) is not read: KWin starts on EN, and the first switch to RU shows (X2, S4-1 2.2)
    #[test]
    fn the_first_switch_to_the_previous_sessions_name_shows() {
        let mut t = counter();
        let mut m = model(None);
        m.apply(names(&["us", "ru", "ua"]), &mut t);
        m.apply(Input::Current(0), &mut t);
        assert_eq!(m.apply(file("RU"), &mut t), vec![show("RU", ""), Out::WriteToken("t1".into())]);
        m.apply(Input::TimerFired, &mut t);
        assert_eq!(m.apply(Input::Kwin(0), &mut t), vec![show("EN", ""), Out::WriteToken("t2".into())], "and the signal back to EN");
    }

    // a start value outside KWin's list (an error reply: empty list, index 0) changes nothing; a later answer moves `last` silently
    #[test]
    fn a_start_value_outside_the_list_is_ignored_and_a_later_one_is_not_a_switch() {
        let mut t = counter();
        let mut m = Model::new(theme(), None);
        m.apply(names(&[]), &mut t);
        assert_eq!(m.apply(Input::Current(0), &mut t), vec![]);
        assert_eq!(m.last(), None);
        m.apply(names(&["us", "ru", "ua"]), &mut t);
        m.apply(file("UA"), &mut t);
        m.apply(Input::TimerFired, &mut t);
        assert_eq!(m.apply(Input::Current(0), &mut t), vec![], "KWin re-registered on EN: no badge");
        assert_eq!(m.last(), Some("EN"));
        assert!(!m.visible());
    }

    #[test]
    fn a_new_name_shows_on_the_active_screen_and_arms_a_token() {
        let mut t = counter();
        let mut m = model(Some("DP-1\n"));
        assert_eq!(m.apply(file("UA"), &mut t), vec![show("UA", "DP-1"), Out::WriteToken("t1".into())]);
        assert!(m.visible());
        assert_eq!((m.last(), m.token()), (Some("UA"), Some("t1")));
    }

    #[test]
    fn the_same_name_never_shows_again_even_after_the_badge_hid() {
        let mut t = counter();
        let mut m = model(None);
        assert_eq!(m.apply(file("UA"), &mut t).len(), 2);
        assert_eq!(m.apply(Input::TimerFired, &mut t), vec![Out::Hide]);
        assert_eq!(m.apply(file("UA"), &mut t), vec![]);
        assert!(!m.visible());
    }

    #[test]
    fn kwin_signal_names_by_index_with_the_codes_rule() {
        let mut t = counter();
        let mut m = model(None);
        assert_eq!(m.apply(names(&["us", "ru", "ua"]), &mut t), vec![]);
        assert_eq!(m.apply(Input::Kwin(1), &mut t), vec![show("RU", ""), Out::WriteToken("t1".into())]);
        m.apply(names(&["gb", "de"]), &mut t);
        assert_eq!(m.apply(Input::Kwin(0), &mut t), vec![show("EN", ""), Out::WriteToken("t2".into())]);
        let outs = m.apply(Input::Kwin(1), &mut t);
        assert_eq!(outs, vec![show("DE", ""), Out::WriteToken("t3".into())]);
        let th = theme();
        let Out::Show { look, .. } = &outs[0] else { panic!("show") };
        assert_eq!(*look, Look { text: th.light, border: [th.light[0], th.light[1], th.light[2], 89] });
    }

    #[test]
    fn an_index_outside_the_list_shows_nothing() {
        let mut t = counter();
        let mut m = model(None);
        assert_eq!(m.apply(Input::Kwin(0), &mut t), vec![]);
        m.apply(names(&["us", "ru", "ua"]), &mut t);
        assert_eq!(m.apply(Input::Kwin(3), &mut t), vec![]);
        assert!(!m.visible());
    }

    #[test]
    fn file_and_kwin_naming_one_layout_show_once() {
        let mut t = counter();
        let mut m = model(None);
        m.apply(names(&["us", "ru", "ua"]), &mut t);
        assert_eq!(m.apply(file("RU"), &mut t).len(), 2);
        assert_eq!(m.apply(Input::Kwin(1), &mut t), vec![]);
        assert_eq!(m.token(), Some("t1"));
    }

    #[test]
    fn the_token_dismisses_only_a_visible_badge_with_that_token() {
        let mut t = counter();
        let mut m = model(None);
        m.apply(file("EN"), &mut t);
        assert_eq!(m.apply(Input::Token(Some("t2\n".into())), &mut t), vec![]);
        assert!(m.visible());
        assert_eq!(m.apply(Input::Token(Some("t1\n".into())), &mut t), vec![Out::Hide]);
        assert!(!m.visible());
        assert_eq!(m.apply(Input::Token(Some("t1\n".into())), &mut t), vec![]);
        assert_eq!(m.apply(Input::Token(None), &mut t), vec![]);
    }

    #[test]
    fn a_new_show_makes_a_new_token_and_the_old_one_dismisses_nothing() {
        let mut t = counter();
        let mut m = model(None);
        m.apply(file("EN"), &mut t);
        assert_eq!(m.apply(file("RU"), &mut t), vec![show("RU", ""), Out::WriteToken("t2".into())]);
        assert_eq!(m.apply(Input::Token(Some("t1".into())), &mut t), vec![]);
        assert!(m.visible());
        assert_eq!(m.apply(Input::Token(Some("t2".into())), &mut t), vec![Out::Hide]);
    }

    #[test]
    fn a_visible_badge_follows_the_active_screen_a_hidden_one_only_remembers_it() {
        let mut t = counter();
        let mut m = model(Some("eDP-1"));
        m.apply(file("EN"), &mut t);
        assert_eq!(m.apply(Input::ActiveScreen("HDMI-A-1".into()), &mut t), vec![Out::Move { output: "HDMI-A-1".into() }]);
        m.apply(Input::TimerFired, &mut t);
        assert_eq!(m.apply(Input::ActiveScreen("DP-1".into()), &mut t), vec![]);
        assert_eq!(m.apply(file("RU"), &mut t)[0], show("RU", "DP-1"));
        assert_eq!(m.apply(Input::ActiveScreen(String::new()), &mut t), vec![Out::Move { output: String::new() }]);
    }

    #[test]
    fn the_timer_hides_once() {
        let mut t = counter();
        let mut m = model(None);
        m.apply(file("EN"), &mut t);
        assert_eq!(m.apply(Input::TimerFired, &mut t), vec![Out::Hide]);
        assert_eq!(m.apply(Input::TimerFired, &mut t), vec![]);
    }

    #[test]
    fn gone_and_show_failed_leave_the_badge_hidden() {
        let mut t = counter();
        let mut m = model(None);
        m.apply(file("EN"), &mut t);
        assert_eq!(m.apply(Input::Gone, &mut t), vec![Out::Hide]);
        assert!(!m.visible());
        assert_eq!((m.last(), m.token()), (Some("EN"), Some("t1")), "last and token stay");
        assert_eq!(m.apply(Input::Token(Some("t1".into())), &mut t), vec![]);
        assert_eq!(m.apply(Input::Gone, &mut t), vec![]);
        m.apply(file("RU"), &mut t);
        assert!(m.visible());
        assert_eq!(m.apply(Input::ShowFailed, &mut t), vec![]);
        assert!(!m.visible());
        assert_eq!(m.apply(Input::TimerFired, &mut t), vec![]);
    }

    #[test]
    fn no_token_source_means_no_token_file() {
        let mut none = || None;
        let mut m = model(None);
        assert_eq!(m.apply(file("UA"), &mut none), vec![show("UA", "")]);
        assert_eq!(m.token(), None);
        assert!(m.visible());
        assert_eq!(m.apply(Input::Token(Some(String::new())), &mut none), vec![], "no token: nothing matches");
    }

    #[test]
    fn parse_layout_file_cases() {
        assert_eq!(parse_layout_file("1\nRU\n").as_deref(), Some("RU"));
        assert_eq!(parse_layout_file("0\n  EN  \nx").as_deref(), Some("EN"));
        assert_eq!(parse_layout_file("1\n"), None);
        assert_eq!(parse_layout_file("RU"), None);
        assert_eq!(parse_layout_file(""), None);
        assert_eq!(parse_active_screen(Some(" DP-1\n")), "DP-1");
        assert_eq!(parse_active_screen(None), "");
    }

    #[test]
    fn osd_name_is_the_codes_rule() {
        for (short, name) in [("us", "EN"), ("gb", "EN"), ("ru", "RU"), ("ua", "UA"), ("de", "DE"), ("", "")] {
            assert_eq!(osd_name(short), name, "{short}");
        }
    }

    #[test]
    fn look_of_each_name() {
        let th = theme();
        assert_eq!(th.names(), vec!["EN", "RU", "UA"], "the theme's order");
        assert_eq!(th.family, "Diablo");
        assert_eq!(th.background, [0, 0, 0]);
        for (name, c) in [("EN", EN), ("RU", RU), ("UA", UA)] {
            assert_eq!(th.look(name), Look { text: c, border: [c[0], c[1], c[2], 255] }, "{name}");
        }
        let l = th.light;
        assert_eq!(th.look("DE"), Look { text: l, border: [l[0], l[1], l[2], 89] });
        // the border class is case-blind, the text colour is not (sky-osd:90 vs :94)
        assert_eq!(th.look("en"), Look { text: l, border: [EN[0], EN[1], EN[2], 255] });
        // a missing token is an error; the family of a font without a size is the whole name
        assert!(OsdTheme::from_json(r##"{"layouts": {}, "light": "#ffffff", "background": "#000000"}"##).is_err());
        let one = OsdTheme::from_json(r##"{"layouts": {"UA": "#000001", "EN": "#000002"}, "light": "#ffffff", "background": "#000000", "panel_font": "Sky Mono"}"##)
            .expect("theme");
        assert_eq!((one.names(), one.family.as_str()), (vec!["UA", "EN"], "Sky"));
    }

    #[test]
    fn hide_ms_from_the_environment() {
        assert_eq!(hide_ms(&|_| None), 1100);
        assert_eq!(hide_ms(&|k| (k == HIDE_ENV).then(|| "5000".to_string())), 5000);
        assert_eq!(hide_ms(&|k| (k == HIDE_ENV).then(|| "x".to_string())), 1100);
    }

    #[test]
    fn paths_from_the_runtime_dir() {
        let p = Paths::from_env(&|k| (k == "XDG_RUNTIME_DIR").then(|| "/run/user/1000".to_string()));
        assert_eq!(p.run, PathBuf::from("/run/user/1000"));
        assert_eq!(p.layout, PathBuf::from("/run/user/1000/sky-layout"));
        assert_eq!(p.armed, PathBuf::from("/run/user/1000/sky-layout-armed"));
        assert_eq!(p.input, PathBuf::from("/run/user/1000/sky-layout-input"));
        assert_eq!(p.genmon, PathBuf::from("/run/user/1000/sky-genmon"));
        assert_eq!(p.active, PathBuf::from("/run/user/1000/sky-genmon/active-screen"));
        let t = Paths::from_env(&|_| None);
        assert_eq!((t.run, t.active), (PathBuf::from("/tmp"), PathBuf::from("/tmp/sky-genmon/active-screen")));
    }

    #[test]
    fn a_token_is_16_lowercase_hex_digits() {
        let a = new_token().expect("token");
        let b = new_token().expect("token");
        for t in [&a, &b] {
            assert_eq!(t.len(), 16);
            assert!(t.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)), "{t}");
        }
        assert_ne!(a, b);
    }

    #[test]
    fn write_token_replaces_the_file_through_tmp() {
        let dir = crate::scratch::ScratchDir::new("layout-osd-621");
        let paths = Paths::from_env(&|k| (k == "XDG_RUNTIME_DIR").then(|| dir.display().to_string()));
        std::fs::write(&paths.armed, "old\n").expect("old");
        write_token(&paths, "t").expect("write");
        assert_eq!(std::fs::read_to_string(&paths.armed).expect("read"), "t\n");
        let left: Vec<_> = std::fs::read_dir(&dir).expect("ls").map(|e| e.expect("entry").file_name()).collect();
        assert_eq!(left, vec![std::ffi::OsString::from("sky-layout-armed")], "no .tmp left");
    }
}
