//! Replay of the 0.7 fixtures of `panel_settings.py` (`panel-settings.json`, `panel-settings-fonts.json`,
//! `panel-effective.json`): the loader's output for every case equals the one the Python original produced.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use serde_json::Value as J;
use sky_panel::settings::pyvalue::{self, Value};
use sky_panel::settings::{
    Config, DesktopDirs, Env, FcFailure, FcMatch, LookOf, SettingsError, config_dir, default_config_path, effective, effective_line,
    load_text, look, resolve_font, validate,
};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const TARGET_TMP: &str = env!("CARGO_TARGET_TMPDIR");
const THEME: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../desktop/share/sky-desktop/theme.json");

fn fixture(name: &str) -> J {
    // serde_json's default float parser is not round-trip exact; the loader's parser is
    let text = std::fs::read_to_string(format!("{FIXTURES}/{name}.json")).expect("fixture file");
    pyvalue::parse(&text).expect("fixture json").to_serde()
}

// The Python oracle predates the new built-in inline SNI view.
fn legacy(v: J) -> J {
    match v {
        J::Array(rows) => J::Array(rows.into_iter().filter(|r| r.get("kind").and_then(J::as_str) != Some("sni")).map(legacy).collect()),
        J::Object(o) => J::Object(o.into_iter().map(|(k, v)| (k, legacy(v))).collect()),
        other => other,
    }
}

/// A private directory per test case (HOME of the sandbox).
struct Box {
    root: PathBuf,
}

impl Box {
    fn new(label: &str) -> Self {
        let safe: String = label.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        let root = Path::new(TARGET_TMP).join(format!("settings-{}-{safe}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home")).expect("mkdir");
        Self { root }
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn write(&self, rel: &str, text: &str) {
        let p = self.home().join(rel);
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(p, text).expect("write");
    }

    /// Replace the `@HOME@` token in every string of a JSON value.
    fn denorm(&self, v: &J) -> J {
        let home = self.home().to_string_lossy().into_owned();
        walk(v, &|s| s.replace("@HOME@", &home))
    }

    fn denorm_str(&self, s: &str) -> String {
        s.replace("@HOME@", &self.home().to_string_lossy())
    }
}

fn walk(v: &J, f: &dyn Fn(&str) -> String) -> J {
    match v {
        J::String(s) => J::String(f(s)),
        J::Array(a) => J::Array(a.iter().map(|x| walk(x, f)).collect()),
        J::Object(o) => J::Object(o.iter().map(|(k, x)| (k.clone(), walk(x, f))).collect()),
        other => other.clone(),
    }
}

fn mk_font_files(b: &Box) {
    for f in ["f/ok.ttf", "f/ok.otf", "f/bad.woff", "f/noext"] {
        b.write(f, "");
    }
}

/// `fc-match` that must not be called (dict fonts only).
struct NoFc;
impl FcMatch for NoFc {
    fn file_of(&self, family: &str) -> Result<String, FcFailure> {
        panic!("fc-match called for {family:?}");
    }
}

/// Scripted `fc-match`: one reply per family, every call recorded.
struct ScriptedFc {
    replies: Vec<(String, Result<String, FcFailure>)>,
    calls: RefCell<Vec<String>>,
}
impl FcMatch for ScriptedFc {
    fn file_of(&self, family: &str) -> Result<String, FcFailure> {
        self.calls.borrow_mut().push(family.to_string());
        self.replies
            .iter()
            .find(|(f, _)| f == family)
            .map_or_else(|| Err(FcFailure::Other(format!("unscripted {family}"))), |(_, r)| r.clone())
    }
}

fn theme() -> Value {
    let text = std::fs::read_to_string(THEME).expect("theme.json");
    pyvalue::parse(&text).expect("theme parse")
}

fn json_text(v: &J) -> String {
    serde_json::to_string(v).expect("json text")
}

fn err_text(e: &SettingsError) -> String {
    e.to_string()
}

#[test]
fn panel_settings_cases() {
    let fx = fixture("panel-settings");
    let cases = fx["cases"].as_array().expect("cases");
    let mut n = 0;
    for case in cases {
        let name = case["name"].as_str().expect("name");
        let b = Box::new(name);
        mk_font_files(&b);
        let env = Env { fc: &NoFc, cwd: b.home() };
        match name.split('/').next().expect("group") {
            "load" => {
                let text: Option<String> = match &case["input"]["panel_json"] {
                    J::Null => None,
                    J::String(s) => Some(b.denorm_str(s)),
                    other => Some(json_text(&b.denorm(other))),
                };
                let got = load_text(text.as_deref(), &env);
                let want = b.denorm(&case["expected"]["load"]);
                assert_eq!(legacy(got.to_value().to_serde()), want, "case {name}");
            }
            "validate-strict" => {
                let cfg = Value::from_serde(&b.denorm(&case["input"]["config"]));
                let got = validate(&cfg, true, &env);
                let exp = &case["expected"];
                if let Some(err) = exp.get("error") {
                    let msg = got.expect_err(name);
                    assert_eq!(J::String(err_text(&msg)), b.denorm(err), "case {name}");
                } else {
                    let cfg = got.expect(name);
                    assert_eq!(legacy(cfg.to_value().to_serde()), b.denorm(&exp["ok"]), "case {name}");
                }
            }
            "look" if name == "look/reads-panel-json-when-d-is-None" => {
                let text = json_text(&b.denorm(&case["input"]["panel_json"]));
                let cfg = load_text(Some(&text), &env);
                let got = look(LookOf::Name("cpu"), &cfg, &theme()).expect(name);
                assert_eq!(got.to_serde(), b.denorm(&case["expected"]["look"]), "case {name}");
                let config_home = b.root.join("config");
                let envf = |k: &str| (k == "XDG_CONFIG_HOME").then(|| config_home.to_string_lossy().into_owned());
                assert_eq!(config_dir(envf), config_home.join("sky-desktop"));
                assert_eq!(default_config_path(envf), config_home.join("sky-desktop/panel.json"));
                assert_eq!(case["expected"]["config_dir"], "@CONFIG@/sky-desktop");
                assert_eq!(case["expected"]["default_path"], "@CONFIG@/sky-desktop/panel.json");
            }
            "look" => {
                let raw = Value::from_serde(&b.denorm(&case["input"]["config"]));
                let cfg: Config = validate(&raw, false, &env).expect(name);
                let theme = theme();
                let kinds = case["input"]["kinds"].as_array().expect("kinds");
                let want = case["expected"]["look"].as_object().expect("look map");
                assert_eq!(want.len(), kinds.len(), "case {name}");
                for k in kinds {
                    let k = k.as_str().expect("kind");
                    let got = if k == "dict:wifi-literal" {
                        let lit = Value::from_serde(&serde_json::json!({"kind": "wifi", "gap": 4, "scale": 2.0, "tray": 40, "fixed": 1, "id": "z"}));
                        look(LookOf::Item(&lit), &cfg, &theme)
                    } else {
                        look(LookOf::Name(k), &cfg, &theme)
                    };
                    assert_eq!(got.expect(k).to_serde(), b.denorm(&want[k]), "case {name} kind {k}");
                }
            }
            "config_dir" => {
                let home = b.home();
                let config = b.root.join("config");
                let xdg = case["input"]["env"]["XDG_CONFIG_HOME"].as_str().expect("xdg").replace("@CONFIG@", &config.to_string_lossy());
                let envf = |k: &str| match k {
                    "XDG_CONFIG_HOME" => Some(xdg.clone()),
                    "HOME" => Some(home.to_string_lossy().into_owned()),
                    _ => None,
                };
                let exp_dir = case["expected"]["config_dir"].as_str().expect("dir");
                let want = if name.ends_with("xdg-set") {
                    exp_dir.replace("@CONFIG@", &config.to_string_lossy())
                } else {
                    exp_dir.replace("@HOME@", &home.to_string_lossy())
                };
                assert_eq!(config_dir(envf).to_string_lossy(), want, "case {name}");
                let want_p = case["expected"]["default_config_path"]
                    .as_str()
                    .expect("path")
                    .replace("@CONFIG@", &config.to_string_lossy())
                    .replace("@HOME@", &home.to_string_lossy());
                assert_eq!(default_config_path(envf).to_string_lossy(), want_p, "case {name}");
            }
            other => panic!("unknown group {other} in case {name}"),
        }
        n += 1;
    }
    assert_eq!(n, 64);
}

#[test]
fn panel_settings_fonts_cases() {
    let fx = fixture("panel-settings-fonts");
    let mut n = 0;
    for case in fx["cases"].as_array().expect("cases") {
        let name = case["name"].as_str().expect("name");
        let b = Box::new(name);
        for f in ["fonts/a.ttf", "fonts/b.OTF", "fonts/c.ttc", "fonts/noext"] {
            b.write(f, "");
        }
        if name == "constants" {
            let want = &case["expected"];
            let order: Vec<J> = sky_panel::settings::BUILTIN_ORDER.iter().filter(|k| **k != "sni").map(|k| J::from(*k)).collect();
            assert_eq!(want["BUILTIN_ORDER"], J::Array(order));
            let dflt = Config::defaults();
            let mut a = Vec::new();
            for it in &dflt.items {
                a.push(it.to_value().to_serde());
            }
            assert_eq!(want["DEFAULT_ITEMS"], legacy(J::Array(a)));
            assert_eq!(want["DEFAULT_LOOK"], dflt.look.to_value().to_serde());
            let own: Vec<J> = sky_panel::settings::OWN_KINDS.iter().map(|k| J::from(*k)).collect();
            let mut own_sorted = own.clone();
            own_sorted.sort_by_key(|v| v.as_str().map(str::to_string));
            assert_eq!(want["OWN_KINDS"], J::Array(own_sorted));
            let fixed: Vec<J> = dflt.items.iter().filter(|i| i.fixed).map(|i| J::from(i.kind.name())).collect();
            let mut fixed_sorted = fixed;
            fixed_sorted.sort_by_key(|v| v.as_str().map(str::to_string));
            assert_eq!(want["FIXED_KINDS"], J::Array(fixed_sorted));
            n += 1;
            continue;
        }
        if name == "validate/string-font-resolved-or-dropped" {
            let home = b.home().to_string_lossy().into_owned();
            let fc = ScriptedFc {
                replies: vec![("Foo".into(), Ok(format!("{home}/fonts/a.ttf"))), ("Bad".into(), Ok(format!("{home}/fonts/none.ttf")))],
                calls: RefCell::new(Vec::new()),
            };
            let env = Env { fc: &fc, cwd: b.home() };
            let raw = Value::from_serde(&serde_json::json!({"items": [{"kind": "wifi", "font": "Foo"}, {"kind": "ping", "font": "Bad"}], "look": {"font": "Foo"}}));
            let lenient = validate(&raw, false, &env).expect("lenient");
            let font_of = |kind: &str| lenient.items.iter().find(|i| i.kind.name() == kind).and_then(|i| i.font.clone());
            let want = &case["expected"];
            let wifi = font_of("wifi").expect("wifi font");
            assert_eq!(J::from(wifi.family), want["wifi_font"]["family"]);
            assert_eq!(b.denorm(&want["wifi_font"])["file"], J::from(wifi.file));
            assert_eq!(font_of("ping"), None);
            assert_eq!(want["ping_font"], J::Null);
            assert_eq!(b.denorm(&want["look_font"])["file"], J::from(lenient.look.font.clone().expect("look font").file));
            let strict = validate(&Value::from_serde(&serde_json::json!({"items": [{"kind": "ping", "font": "Bad"}]})), true, &env);
            assert_eq!(J::String(err_text(&strict.expect_err("strict"))), b.denorm(&want["strict"]["error"]));
            n += 1;
            continue;
        }
        // resolve_font/*
        let input = &case["input"];
        let reply: Result<String, FcFailure> = match input["raises"].as_str() {
            Some("CalledProcessError") => Err(FcFailure::Status(1)),
            Some("FileNotFoundError") => Err(FcFailure::Other("fc-match".into())),
            Some(other) => panic!("unknown raise {other}"),
            None => Ok(b.denorm_str(input["fc_match_stdout"].as_str().unwrap_or(""))),
        };
        let family = Value::from_serde(&input["family"]);
        let fam_key = family.as_str().map(|s| s.trim().to_string()).unwrap_or_default();
        let fc = ScriptedFc { replies: vec![(fam_key, reply)], calls: RefCell::new(Vec::new()) };
        // "relative-output-made-absolute" runs with cwd = HOME
        let env = Env { fc: &fc, cwd: b.home() };
        let got = resolve_font(&family, &env);
        let exp = &case["expected"];
        let calls: Vec<J> = fc.calls.borrow().iter().map(|f| J::Array(vec!["fc-match".into(), "-f".into(), "%{file}".into(), J::from(f.as_str())])).collect();
        assert_eq!(J::Array(calls), exp["fc_match_calls"], "case {name}");
        if let Some(err) = exp.get("error") {
            assert_eq!(J::String(err_text(&got.expect_err(name))), b.denorm(err), "case {name}");
        } else {
            let f = got.expect(name);
            let want = b.denorm(&exp["ok"]);
            assert_eq!(want["family"], J::from(f.family), "case {name}");
            assert_eq!(want["file"], J::from(f.file), "case {name}");
        }
        n += 1;
    }
    assert_eq!(n, 17);
}

#[test]
fn panel_effective_cases() {
    let fx = fixture("panel-effective");
    let theme = theme();
    let mut n = 0;
    for case in fx["cases"].as_array().expect("cases") {
        let name = case["name"].as_str().expect("name");
        let b = Box::new(&format!("eff-{name}"));
        let data = b.root.join("data");
        let dirs2 = b.root.join("dirs");
        if name == "safe_key" {
            let want: Vec<String> = case["expected"]["keys"].as_array().expect("keys").iter().map(|k| k.as_str().expect("k").to_string()).collect();
            let got: Vec<String> = case["input"]["ids"].as_array().expect("ids").iter().map(|k| sky_panel::settings::safe_key(k.as_str().expect("id"))).collect();
            assert_eq!(got, want);
            n += 1;
            continue;
        }
        let envf = |k: &str| match k {
            "HOME" => Some(b.home().to_string_lossy().into_owned()),
            "XDG_DATA_HOME" => Some(data.to_string_lossy().into_owned()),
            "XDG_DATA_DIRS" => Some(dirs2.to_string_lossy().into_owned()),
            _ => None,
        };
        if name.starts_with("desktop_icon") {
            // the fixture stores the file text escaped (documentation); the generator wrote real newlines
            let text = case["input"]["desktop"].as_str().expect("desktop").replace("\\n", "\n");
            let p = b.home().join(".local/share/applications/a.desktop");
            std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
            std::fs::write(&p, text).expect("write");
            let only_home = |k: &str| (k == "HOME").then(|| b.home().to_string_lossy().into_owned());
            let got = DesktopDirs::from_env(only_home).icon_of("a");
            assert_eq!(J::String(got), case["expected"]["icon"], "case {name}");
            n += 1;
            continue;
        }
        // desktop files of the case
        for (dir, files) in case["input"]["desktop_files"].as_object().expect("desktop_files") {
            let base = if dir.starts_with("$XDG_DATA_HOME") { &data } else { &dirs2 };
            let apps = base.join("applications");
            std::fs::create_dir_all(&apps).expect("mkdir");
            for (app, text) in files.as_object().expect("files") {
                std::fs::write(apps.join(format!("{app}.desktop")), text.as_str().expect("text")).expect("write");
            }
        }
        // the sandbox's own ~/.local/share/applications has the same files in the generator; XDG_DATA_HOME wins first
        let text = match &case["input"]["panel_json"] {
            J::Null => None,
            J::String(s) => Some(s.clone()),
            other => Some(json_text(other)),
        };
        let env = Env { fc: &NoFc, cwd: b.home() };
        let cfg = load_text(text.as_deref(), &env);
        let rows = effective(&cfg, &theme, &DesktopDirs::from_env(envf)).expect(name);
        let got: Vec<J> = rows.iter().map(|r| r.to_value().to_serde()).collect();
        assert_eq!(legacy(J::Array(got)), case["expected"]["effective"]["items"], "case {name}");
        let legacy_rows: Vec<_> = rows.into_iter().filter(|r| r.kind != "sni").collect();
        let line = effective_line(&legacy_rows);
        assert_eq!(J::String(line.clone() + "\n"), case["expected"]["stdout_line"], "case {name}");
        n += 1;
    }
    assert_eq!(n, 11);
}

// ---- parity ids proven by this file (step 1.3a/1.6; the reviewer greps `parity: <ID>`) ----
// parity: G2-176
// parity: G2-177
// parity: PJS-002
// parity: S1-001
// parity: S1-002
// parity: S1-003
// parity: S1-004
// parity: S1-005
// parity: S1-006
// parity: S1-007
// parity: S1-008
// parity: S1-009
// parity: S1-010
// parity: S1-011
// parity: S1-012
// parity: S1-013
// parity: S1-014
// parity: S1-015
// parity: S1-016
// parity: S1-017
// parity: S1-018
// parity: S1-019
// parity: S1-020
// parity: S1-021
// parity: S1-022
// parity: S1-023
// parity: S1-024
// parity: S1-025
// parity: S1-026
// parity: S1-027
// parity: S1-028
// parity: S1-029
// parity: S1-030
// parity: S1-031
// parity: S1-032
// parity: S1-033
// parity: S1-034
// parity: S1-035
// parity: S1-036
// parity: S1-037
// parity: S1-038
// parity: S1-039
// parity: S1-040
// parity: S1-041
// parity: S1-042
// parity: S1-043
// parity: S1-044
// parity: S1-045
// parity: S1-046
// parity: S1-047
// parity: S1-048
// parity: S1-049
// parity: S1-050
// parity: S1-051
// parity: S1-052
// parity: S1-053
// parity: S1-054
// parity: S1-055
// parity: S1-056
// parity: S1-057
// parity: S1-058
// parity: S1-059
// parity: S1-060
// parity: S1-061
// parity: S1-062
// parity: S1-063
// parity: S1-064
// parity: S1-065
// parity: S1-066
// parity: S1-067
// parity: S1-068
// parity: S1-069
// parity: S1-070
// parity: S1-071
// parity: S1-072
// parity: S1-073
// parity: S1-074
// parity: S1-075
// parity: S1-076
// parity: S1-077
// parity: S1-078
// parity: S1-079
// parity: S1-080
// parity: S1-081
// parity: S1-082
// parity: S1-083
// parity: S1-084
// parity: S1-085
// parity: S1-086
// parity: S1-087
// parity: S1-182
// parity: S1-183
// parity: S1-184
// parity: S1-185
// parity: S1-186
// parity: S1-187
// parity: S1-188
// parity: S1-189
// parity: S1-190
// parity: S1-191
// parity: S1-192
// parity: S1-193
// parity: S1-194
// parity: S1-195
// parity: S1-196
