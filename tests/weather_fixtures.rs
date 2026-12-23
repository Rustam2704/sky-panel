//! Step 2.2f, logic and pictures of the weather item against the original (`weather.json`, 0.7: `bin/panel-weather` run with a patched
//! clock, a scripted `urlopen` and a recorded `Popen`) and the 0.6 picture oracle.
//!
//! * `main/*` (105 cases, 108 steps): the tooltip text, whether the run would start a fetch (`State::wants_fetch` and the lock), the
//!   offline note, the language, the invalid-cache branches. All steps are grouped by the digest of the picture the original wrote:
//!   steps with the same digest must have the same `Shown` (code, temperature, day, dim) and different digests different ones; the
//!   steps that saved a PNG are compared with it (cairo) and with the Qt-drawn oracle (0.6) at DPR 1.4 and 1.0.
//! * `look/*`: the picture under `panel.json` scale / text_scale / font override.
//! * `fetch/*` (12): `fetch_now` with a scripted client: the request URL, the cache file, the `.retry` file, the files in the directory.
//! * `pure/*`: `icon_file`, `temperature_colour`, `valid`, `ink_box`, the constants, the location file.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;

use serde_json::Value as J;
use sky_panel::data::date::{self, Strings};
use sky_panel::data::weather::{self, Fetched, Http, Paths, Snapshot, State};
use sky_panel::items::weather::{Colors, Icon, Look, Shown, WeatherArt, WeatherItem};
use sky_panel::layout::Rect as LRect;
use sky_panel::settings::{self, Env, FcFailure, FcMatch, LookOf, pyvalue};
use tiny_skia::Pixmap;

mod common;
use common::{diff, load};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const SHARE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop");
const FONTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../setup/desktop/share/fonts");
const THEME: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop/theme.json");
const THRESHOLDS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/bench/oracle/thresholds.json");
const PICS: &str = concat!(env!("SKY_SAMPLES"), "/2026-11-04-panel-rust/oracle/pictures");
const W_NOW: f64 = 1_800_000_000.0;

fn json(path: &str) -> J {
    pyvalue::parse(&std::fs::read_to_string(path).expect("read")).expect("parse").to_serde()
}

fn fixture() -> J {
    json(&format!("{FIXTURES}/weather.json"))
}

fn case<'a>(fx: &'a J, name: &str) -> &'a J {
    fx["cases"].as_array().expect("cases").iter().find(|c| c["name"] == name).unwrap_or_else(|| panic!("case {name}"))
}

fn cases_with<'a>(fx: &'a J, prefix: &str) -> Vec<&'a J> {
    fx["cases"].as_array().expect("cases").iter().filter(|c| c["name"].as_str().is_some_and(|n| n.starts_with(prefix))).collect()
}

fn theme() -> pyvalue::Value {
    pyvalue::parse(&std::fs::read_to_string(THEME).expect("theme")).expect("theme json")
}

/// A fresh directory per call (tests run in parallel threads: nothing is shared).
fn sandbox(name: &str) -> sky_testbus::ScratchDir {
    sky_testbus::ScratchDir::new(&format!("weather-{}", name.replace('/', "-")))
}

struct NoFc;
impl FcMatch for NoFc {
    fn file_of(&self, _: &str) -> Result<String, FcFailure> {
        Err(FcFailure::Other("no fc-match in tests".into()))
    }
}

/// `look("weather")` for a `panel.json` text (None / unreadable = defaults), as the original's `panel_settings.look` gives it.
fn weather_look(panel_json: Option<&str>) -> pyvalue::Value {
    let cfg = settings::load_text(panel_json, &Env { fc: &NoFc, cwd: PathBuf::from("/") });
    settings::look(LookOf::Name("weather"), &cfg, &theme()).expect("look")
}

fn art_for(panel_json: Option<&str>) -> Rc<WeatherArt> {
    let look = weather_look(panel_json);
    let gap = theme().get("panel_gap_inner").and_then(|v| v.to_int().ok()).expect("panel_gap_inner");
    Rc::new(
        WeatherArt::new(
            &Look::from_look(&look),
            Colors::from_look(&look).expect("colours"),
            gap,
            &PathBuf::from(SHARE).join("weather"),
            &PathBuf::from(FONTS).join("consola.ttf"),
        )
        .expect("art"),
    )
}

fn hex(c: sky_panel::theme::Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2)
}

// ------------------------------------------------------------------------------------------------------------------------ pure

#[test]
fn pure_icon_file_every_code_day_and_night() {
    let fx = fixture();
    let c = case(&fx, "pure/icon_file");
    let codes: Vec<Option<i64>> = c["input"]["codes"].as_array().expect("codes").iter().map(J::as_i64).collect();
    for (key, day) in [("day", true), ("night", false)] {
        let want = c["expected"][key].as_array().expect("list");
        assert_eq!(want.len(), codes.len());
        for (code, w) in codes.iter().zip(want) {
            assert_eq!(weather::icon_file(*code, day), w.as_str().expect("name"), "code {code:?} day {day}"); // parity: D2-104 D2-105 D2-106 D2-107 D2-108 D2-109 D2-110 D2-111 D2-112 D2-113 D2-114 D2-115 D2-116
        }
    }
}

#[test]
fn pure_temperature_colour_is_the_sign_and_the_dim() {
    let fx = fixture();
    let c = case(&fx, "pure/temperature_colour");
    let look = weather_look(None);
    let colors = Colors::from_look(&look).expect("colours");
    let dim = c["input"]["DIM"].as_str().expect("dim");
    let want = c["expected"]["colour"].as_array().expect("colours");
    for (call, w) in c["input"]["calls"].as_array().expect("calls").iter().zip(want) {
        let temp = call[0].as_i64();
        let is_dim = call[1].as_str() == Some(dim);
        assert_eq!(hex(colors.digits(temp, is_dim)), w.as_str().expect("hex"), "{call}"); // parity: D2-099 D2-100 D2-101 D2-102 D2-103
    }
}

#[test]
fn pure_valid_ink_box_constants_and_location() {
    let fx = fixture();
    // valid()
    let c = case(&fx, "pure/valid");
    for entry in c["input"]["cases"].as_array().expect("cases") {
        let name = entry[0].as_str().expect("name");
        let want = c["expected"]["valid"][name].as_bool().expect("bool");
        let data = if name == "big-int" {
            // `temperature_2m = 10**400`: an int too big for isfinite -> OverflowError -> False
            pyvalue::parse(r#"{"current":{"weather_code":0,"temperature_2m":1e400,"apparent_temperature":1},"daily":{"temperature_2m_min":[1],"temperature_2m_max":[2]}}"#).expect("json").to_serde()
        } else {
            entry[1].clone()
        };
        assert_eq!(weather::valid(&data, entry[2].as_bool().expect("flag")), want, "{name}"); // parity: D2-130
    }
    // ink_box()
    let c = case(&fx, "pure/ink_box");
    let icons = PathBuf::from(SHARE).join("weather");
    for (name, b) in c["expected"]["box"].as_object().expect("box") {
        let icon = Icon::load(&icons.join(name)).expect("icon");
        let want: Vec<i64> = b.as_array().expect("box").iter().map(|v| v.as_i64().expect("int")).collect();
        assert_eq!([icon.ink.0, icon.ink.1, icon.ink.2, icon.ink.3].map(i64::from).to_vec(), want, "{name}"); // parity: D2-135
        assert_eq!(c["expected"]["size"][name], J::from(vec![128, 128]));
    }
    // constants
    let c = case(&fx, "pure/constants");
    let e = &c["expected"];
    assert_eq!(weather::url_for(weather::DEFAULT_LAT_LON.0, weather::DEFAULT_LAT_LON.1), e["URL"].as_str().expect("url")); // parity: D2-097
    assert_eq!(weather::MAX_AGE, e["MAX_AGE"].as_f64().expect("max age")); // parity: D2-094
    assert_eq!(weather::STALE_AFTER, e["STALE_AFTER"].as_f64().expect("stale")); // parity: D2-094
    assert_eq!(weather::DEFAULT_LAT_LON, (e["LAT_LON_default"][0].as_f64().expect("lat"), e["LAT_LON_default"][1].as_f64().expect("lon"))); // parity: D2-092
    let m = sky_panel::items::weather::Metrics::new(&Look::DEFAULT, 6, None);
    assert_eq!(m.digit_cell, e["DIGIT_CELL"].as_f64().expect("cell")); // parity: D2-095 D2-138
    assert_eq!(m.digit_top, e["DIGIT_TOP"].as_f64().expect("top"));
    assert_eq!((m.h_canvas, m.h_icon), (e["HEIGHT"].as_u64().expect("h") as u32, e["ICON_HEIGHT"].as_u64().expect("i") as u32));
    let env = |k: &str| match k {
        "HOME" => Some("/home/x".to_string()),
        _ => None,
    };
    let p = Paths::from_env(&env); // parity: D2-093
    assert_eq!(p.cache, PathBuf::from("/home/x/.cache/panel-weather.json"));
    assert_eq!(p.retry, PathBuf::from("/home/x/.cache/panel-weather.json.retry"));
    assert_eq!(p.lock, PathBuf::from("/home/x/.cache/panel-weather.json.lock"));
    let env = |k: &str| match k {
        "HOME" => Some("/home/x".to_string()),
        "XDG_CACHE_HOME" => Some("/c".to_string()),
        _ => None,
    };
    assert_eq!(Paths::from_env(&env).cache, PathBuf::from("/c/panel-weather.json"));
    // the location file
    let dir = sandbox("location");
    let loc = dir.join("weather");
    for (name, text) in [("pure/location-file-moves-the-url", "48.85 2.35\n"), ("pure/location-file-garbage-keeps-default", "abc\n")] {
        let c = case(&fx, name);
        assert_eq!(c["input"]["location_file"].as_str(), Some(text));
        std::fs::write(&loc, text).expect("write");
        let (lat, lon) = weather::read_lat_lon(&loc);
        assert_eq!([lat, lon], [c["expected"]["LAT_LON"][0].as_f64().expect("lat"), c["expected"]["LAT_LON"][1].as_f64().expect("lon")], "{name}");
        if let Some(url) = c["expected"].get("URL") {
            assert_eq!(weather::url_for(lat, lon), url.as_str().expect("url"));
        }
    }
    assert_eq!(weather::read_lat_lon(&dir.join("absent")), weather::DEFAULT_LAT_LON);
    std::fs::write(&loc, "1").expect("write");
    assert_eq!(weather::read_lat_lon(&loc), weather::DEFAULT_LAT_LON, "one field: the unpacking raises, the default stays");
}

// ------------------------------------------------------------------------------------------------------------------------ main

fn lock_holder(paths: &Paths) -> std::fs::File {
    let f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(&paths.lock).expect("lock file");
    rustix::fs::flock(&f, rustix::fs::FlockOperation::LockExclusive).expect("flock");
    f
}

/// The expected `<tool>` text of a step.
fn expected_tool(stdout: &str) -> String {
    let (_, rest) = stdout.split_once("<tool>").expect("<tool>");
    rest.split_once("</tool>").expect("</tool>").0.to_string()
}

struct StepResult {
    snapshot: Snapshot,
    tooltip: String,
    spawn: bool,
}

/// One run of the wrapper: the files of the step, the decision, the text.
fn run_step(paths: &Paths, step: &J, lang_text: Option<&str>) -> StepResult {
    let now = step.get("now").and_then(J::as_f64).unwrap_or(W_NOW);
    for (path, key) in [(&paths.cache, "cache"), (&paths.retry, "retry")] {
        match step.get(key) {
            None | Some(J::Null) => {
                let _ = std::fs::remove_file(path);
            }
            Some(J::String(s)) => std::fs::write(path, s).expect("write"),
            Some(v) => std::fs::write(path, v.to_string()).expect("write"),
        }
    }
    let _holder = step.get("lock").and_then(J::as_bool).unwrap_or(false).then(|| lock_holder(paths));
    let state = State::load(paths);
    let snapshot = state.snapshot(now);
    let spawn = state.wants_fetch(now) && !weather::fetching(paths);
    let mut strings = Strings::new(&PathBuf::from(SHARE).join("strings"));
    let lang = date::lang_of(lang_text);
    let tooltip = weather::tooltip(&mut strings, lang, &snapshot, now);
    StepResult { snapshot, tooltip, spawn }
}

#[test]
fn main_cases_decisions_tooltips_and_picture_inputs() {
    let fx = fixture();
    // What the original's picture depends on: the icon file, the digits shown (`min(99, abs)`), the colour class, the dim.
    type Effective = (String, Option<u64>, i8, bool);
    let effective = |s: &Shown| -> Effective {
        let sign = if s.dim { 0 } else { s.temp.map_or(0, i64::signum) as i8 };
        (weather::icon_file(s.code, s.is_day), s.temp.map(|t| t.unsigned_abs().min(99)), sign, s.dim)
    };
    let mut by_sha: HashMap<String, Effective> = HashMap::new();
    let mut shown_to_sha: HashMap<(Option<i64>, Option<i64>, bool, bool), String> = HashMap::new();
    let (mut steps_n, mut crashes, mut spawns) = (0, 0, 0);
    for c in cases_with(&fx, "main/") {
        let name = c["name"].as_str().expect("name");
        let dir = sandbox(name);
        let paths = Paths::new(dir.join("panel-weather.json"), dir.join("location"));
        let lang_text = c["input"]["lang"].as_str();
        let steps = c["input"]["steps"].as_array().expect("steps");
        let want = c["expected"]["steps"].as_array().expect("expected");
        assert_eq!(steps.len(), want.len());
        for (step, w) in steps.iter().zip(want) {
            steps_n += 1;
            let r = run_step(&paths, step, lang_text);
            if w["exception"].is_string() {
                // `retry.get` on a list: the original dies with AttributeError (M-2.2f-6); here: no crash, the file counts as "no next"
                crashes += 1;
                assert!(r.spawn, "{name}: a stale reading with a list in .retry fetches"); // parity: D2-134
                continue;
            }
            if name == "main/age-negative-clock-jumped" {
                // P420 B7: the original called it "just now" and fetched nothing until the clock reached the stamp again
                assert!(r.spawn && r.snapshot.stale, "{name}");
                assert!(r.tooltip.contains("Updated: ?"), "{name}: {}", r.tooltip);
                continue;
            }
            assert_eq!(r.tooltip, expected_tool(w["stdout"].as_str().expect("stdout")), "{name}"); // parity: D2-129 D2-159 D2-163 D2-164 D2-165 D2-166 D2-167 D2-168 D2-176
            assert_eq!(r.spawn, !w["spawned"].as_array().expect("spawned").is_empty(), "{name}: fetch decision"); // parity: D2-154 D2-156 D2-157
            spawns += usize::from(r.spawn);
            // the picture: the same digest <=> the same inputs of the picture
            let shown = Shown::of(&r.snapshot);
            let sha = w["icon_sha256"].as_str().expect("sha").to_string();
            let key = (shown.code, shown.temp, shown.is_day, shown.dim);
            if let Some(prev) = by_sha.insert(sha.clone(), effective(&shown)) {
                assert_eq!(prev, effective(&shown), "{name}: two pictures with one digest"); // parity: D2-099 D2-100 D2-101 D2-102 D2-103 D2-104 D2-116 D2-145 D2-146 D2-158 D2-160 D2-161
            }
            if let Some(prev) = shown_to_sha.insert(key, sha.clone()) {
                assert_eq!(prev, sha, "{name}: one picture with two digests");
            }
        }
    }
    println!("main: {steps_n} steps, {crashes} original crashes, {spawns} fetch decisions, {} different pictures", by_sha.len());
    assert_eq!(steps_n, 108);
    // and the other way: one effective picture, one digest
    let mut inverse: HashMap<Effective, String> = HashMap::new();
    for (sha, e) in &by_sha {
        assert_eq!(inverse.insert(e.clone(), sha.clone()), None, "{e:?}: two digests for one effective picture");
    }
    assert_eq!(crashes, 1);
}

// ---------------------------------------------------------------------------------------------------------------------- pictures

struct Threshold {
    mae: f64,
    max: f64,
    bad: f64,
}

fn threshold() -> Threshold {
    let th = &json(THRESHOLDS)["items"]["weather"]["threshold"];
    Threshold { mae: th["mae"].as_f64().expect("mae"), max: th["max_delta"].as_f64().expect("max"), bad: th["bad_fraction_gt32"].as_f64().expect("bad") }
}

/// Every PNG the originals saved: name -> (the art of its panel.json, what it shows).
fn saved_pictures(fx: &J) -> BTreeMap<String, (Rc<WeatherArt>, Shown)> {
    let mut out = BTreeMap::new();
    let default_art = art_for(None);
    for c in cases_with(fx, "main/") {
        let dir = sandbox(c["name"].as_str().expect("name"));
        let paths = Paths::new(dir.join("panel-weather.json"), dir.join("location"));
        for (step, w) in c["input"]["steps"].as_array().expect("steps").iter().zip(c["expected"]["steps"].as_array().expect("expected")) {
            if let Some(png) = w.get("png").and_then(|p| p["png"].as_str()) {
                let r = run_step(&paths, step, c["input"]["lang"].as_str());
                out.insert(png.to_string(), (Rc::clone(&default_art), Shown::of(&r.snapshot)));
            }
        }
    }
    let home = sandbox("look-home");
    std::fs::create_dir_all(home.join("f")).expect("dir");
    std::fs::copy(PathBuf::from(FONTS).join("consolab.ttf"), home.join("f/ok.ttf")).expect("copy font");
    for c in cases_with(fx, "look/") {
        let panel = match &c["input"]["panel_json"] {
            J::String(s) => s.clone(),
            v => v.to_string(),
        }
        .replace("@HOME@", &home.to_string_lossy());
        let art = art_for(Some(&panel));
        let png = c["expected"]["steps"][0]["png"]["png"].as_str().expect("png").to_string();
        // cache_age 30, code 61, temp -7.4: round(-7.4) = -7, day, fresh
        let shown = Shown { code: c["input"]["code"].as_i64(), temp: Some(-7), is_day: true, dim: false };
        out.insert(png, (art, shown));
    }
    out
}

#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
fn pictures_equal_the_cairo_pngs_within_the_oracle_thresholds() {
    let fx = fixture();
    let th = threshold();
    let pics = saved_pictures(&fx);
    assert_eq!(pics.len(), 20, "13 main + 7 look pictures");
    let mut worst = (0.0f64, 0.0f64, 0.0f64);
    let mut raw_worst = (0.0f64, 0.0f64, 0.0f64);
    for (name, (art, shown)) in &pics {
        let got = art.render(shown).unwrap_or_else(|| panic!("{name}: render"));
        let want = Pixmap::load_png(format!("{FIXTURES}/{name}")).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!((got.width(), got.height()), (want.width(), want.height()), "{name}: size is exact"); // parity: D2-141 D2-137
        let d = diff(&got, &want, true).expect("diff");
        let raw = diff(&got, &want, false).expect("raw");
        println!("{name}: blurred mae {:.3} max {} bad {:.4}; raw mae {:.3} max {} bad {:.4}", d.mae, d.max, d.bad, raw.mae, raw.max, raw.bad);
        worst = (worst.0.max(d.mae), worst.1.max(f64::from(d.max)), worst.2.max(d.bad));
        raw_worst = (raw_worst.0.max(raw.mae), raw_worst.1.max(f64::from(raw.max)), raw_worst.2.max(raw.bad));
    }
    println!("worst blurred: mae {:.3} (<= {}) max {} (<= {}) bad {:.4} (<= {}); worst raw: mae {:.3} max {} bad {:.4}", worst.0, th.mae, worst.1, th.max, worst.2, th.bad, raw_worst.0, raw_worst.1, raw_worst.2);
    assert!(worst.0 <= th.mae && worst.1 <= th.max && worst.2 <= th.bad); // parity: D2-140 D2-142 D2-143 D2-144 D2-145 D2-146 D2-147
}

#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
fn look_cases_scale_text_scale_and_font_override() {
    let fx = fixture();
    let pics = saved_pictures(&fx);
    for (name, w, h) in [
        ("weather-look-scale-1.25.png", 115u32, 70u32),
        ("weather-look-scale-0.75.png", 69, 42),
        ("weather-look-text-scale-1.3.png", 103, 56),
        ("weather-look-scale-1.5-text-0.75.png", 124, 84),
        ("weather-look-font-override.png", 92, 56),
        ("weather-look-font-override-missing-file-ignored.png", 92, 56),
        ("weather-look-broken-panel-json.png", 92, 56),
    ] {
        let want = Pixmap::load_png(format!("{FIXTURES}/{name}")).expect("png");
        let (art, _) = &pics[name];
        let m = art.metrics();
        assert_eq!((m.width, m.h_canvas), (want.width(), want.height()), "{name}"); // parity: D2-136 D2-137 D2-139
        assert_eq!((want.width(), want.height()), (w, h), "{name}: fixture size");
    }
}

#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
fn pictures_are_inside_the_qt_oracle_at_both_scales() {
    let fx = fixture();
    let th = threshold();
    let pics = saved_pictures(&fx);
    let manifest = json(&format!("{PICS}/manifest.json"));
    let mut n = 0;
    let mut worst = (0.0f64, 0.0f64, 0.0f64);
    for e in manifest["pictures"].as_array().expect("pictures").iter().filter(|e| e["item"] == "weather") {
        let label = e["labels"][0].as_str().expect("label");
        let (art, shown) = pics.get(label).unwrap_or_else(|| panic!("no case for {label}"));
        for (scale, dpr) in [("1.4", 1.4), ("1.0", 1.0)] {
            let rel = e["scales"][scale]["file"].as_str().expect("file");
            let want = load(rel);
            let m = art.metrics();
            let side = (f64::from(m.width) / 1.4, f64::from(m.h_canvas) / 1.4);
            let mut item = WeatherItem::new(LRect { x: 100.0, y: 10.0, w: side.0, h: side.1 }, dpr, Some(Rc::clone(art)));
            item.apply(match shown.temp {
                None => Snapshot::EMPTY,
                Some(temp) => Snapshot {
                    reading: Some(weather::Reading { code: shown.code.unwrap_or(0), is_day: shown.is_day, temp, feels: 0, tmin: 0, tmax: 0, wind: "0".into(), humidity: "0".into(), fetched: W_NOW }),
                    offline: false,
                    stale: shown.dim,
                },
            });
            let got = item.drawn().expect("drawn");
            let d = diff(got, &want, true).unwrap_or_else(|| panic!("{label} at {scale}: size {}x{} vs {}x{}", got.width(), got.height(), want.width(), want.height()));
            println!("{label} dpr {scale}: mae {:.3} max {} bad {:.4}", d.mae, d.max, d.bad);
            worst = (worst.0.max(d.mae), worst.1.max(f64::from(d.max)), worst.2.max(d.bad));
            n += 1;
        }
    }
    println!("oracle: {n} comparisons, worst mae {:.3} (<= {}) max {} (<= {}) bad {:.4} (<= {})", worst.0, th.mae, worst.1, th.max, worst.2, th.bad);
    assert_eq!(n, 30);
    assert!(worst.0 <= th.mae && worst.1 <= th.max && worst.2 <= th.bad); // parity: ITM-012 LAY-007
}

/// The two stages of Qt Quick's image path alone, applied to the cairo PNG itself, against what Qt drew at DPR 1.0 (the oracle scales the
/// same PNG): the picture a 92 x 56 PNG becomes at a logical size of `92 / 1.4` x `56 / 1.4`.
#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
fn qt_image_path_equals_the_oracle_at_dpr_one() {
    let manifest = json(&format!("{PICS}/manifest.json"));
    let mut n = 0;
    let mut worst = 0u8;
    for e in manifest["pictures"].as_array().expect("pictures").iter().filter(|e| e["item"] == "weather") {
        // The manifest was written while the panel was `rust/sky-panel` of setup (until 27.11.2026): its own fixtures are named from there.
        let named = e["fixture_png"].as_str().expect("png");
        let project = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let src = Pixmap::load_png(named.strip_prefix("rust/sky-panel/").map_or_else(|| project.join("../setup").join(named), |own| project.join(own))).expect("fixture png");
        let want = load(e["scales"]["1.0"]["file"].as_str().expect("file"));
        let got = sky_panel::items::weather::device_picture(&src, f64::from(src.width()) / 1.4, f64::from(src.height()) / 1.4, 1.0).expect("scaled");
        let d = diff(&got, &want, false).expect("diff");
        println!("{}: raw max {} mae {:.4}", e["labels"][0], d.max, d.mae);
        worst = worst.max(d.max);
        n += 1;
        // and DPR 1.4 is the file itself
        let same = sky_panel::items::weather::device_picture(&src, f64::from(src.width()) / 1.4, f64::from(src.height()) / 1.4, 1.4).expect("1:1");
        assert_eq!(diff(&same, &src, false).expect("diff").max, 0);
    }
    assert_eq!(n, 15);
    assert!(worst <= 3, "worst raw difference {worst}"); // parity: LAY-007
}

// ------------------------------------------------------------------------------------------------------------------------ fetch

/// A scripted `urlopen`: one answer per call.
struct Scripted {
    answers: Mutex<Vec<Result<Vec<u8>, String>>>,
    seen: std::sync::Arc<Mutex<Vec<String>>>,
}

impl Http for Scripted {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        self.seen.lock().expect("lock").push(url.to_string());
        let mut a = self.answers.lock().expect("lock");
        if a.is_empty() { Err("script exhausted".into()) } else { a.remove(0) }
    }
}

/// Numbers compare as numbers (the original wrote ints where `time.time` was patched to an int).
fn same_json(a: &J, b: &J) -> bool {
    match (a, b) {
        (J::Number(x), J::Number(y)) => x.as_f64() == y.as_f64(),
        (J::Array(x), J::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same_json(p, q)),
        (J::Object(x), J::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same_json(v, w))),
        _ => a == b,
    }
}

fn read_json_or_none(p: &Path) -> Option<J> {
    std::fs::read_to_string(p).ok().map(|t| pyvalue::parse(&t).expect("our file parses").to_serde())
}

#[test]
fn fetch_cases_cache_retry_files_and_requests() {
    let fx = fixture();
    let mut n = 0;
    for c in cases_with(&fx, "fetch/") {
        let name = c["name"].as_str().expect("name");
        let dir = sandbox(name);
        let paths = Paths::new(dir.join("panel-weather.json"), dir.join("location"));
        if let Some(r0) = c["input"].get("retry_before").filter(|r| !r.is_null()) {
            std::fs::write(&paths.retry, r0.to_string()).expect("retry");
        }
        let force = c["input"]["force"].as_bool().expect("force");
        for (i, (round, want)) in c["input"]["rounds"].as_array().expect("rounds").iter().zip(c["expected"]["rounds"].as_array().expect("expected")).enumerate() {
            let answer = match round["kind"].as_str().expect("kind") {
                "ok" => Ok(match &round["body"] {
                    J::String(s) => s.clone().into_bytes(),
                    v => v.to_string().into_bytes(),
                }),
                other => Err(other.to_string()),
            };
            let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
            let http = Scripted { answers: Mutex::new(vec![answer]), seen: std::sync::Arc::clone(&seen) };
            let t = W_NOW + (i as f64) * 100.0;
            let got = weather::fetch_now(&paths, &http, &|| t, force).expect("fetch_now"); // parity: D2-149 D2-155
            let exit = if got == Fetched::Failed { 1 } else { 0 };
            assert_eq!(J::from(exit), want["exit"], "{name} round {i}: exit code"); // parity: D2-153
            let want_urls: Vec<&str> = want["requested"].as_array().expect("requested").iter().map(|u| u.as_str().expect("url")).collect();
            assert_eq!(*seen.lock().expect("lock"), want_urls, "{name} round {i}: request"); // parity: D2-131
            let mut cache = read_json_or_none(&paths.cache);
            // the coordinates are the panel's own addition to the original's file
            if let Some(cache) = cache.as_mut().and_then(J::as_object_mut) {
                assert!(cache.remove("fetched_for").is_some_and(|at| at.as_array().is_some_and(|a| a.len() == 2)), "{name} round {i}");
            }
            let want_cache = want["cache_file"].as_str().map(|t| pyvalue::parse(t).expect("json").to_serde());
            match (&cache, &want_cache) {
                (Some(a), Some(b)) => assert!(same_json(a, b), "{name} round {i}: cache {a} vs {b}"), // parity: D2-132 D2-133
                (None, None) => {}
                _ => panic!("{name} round {i}: cache presence {cache:?} vs {want_cache:?}"),
            }
            let retry = read_json_or_none(&paths.retry);
            let want_retry = want["retry_file"].as_str().map(|t| pyvalue::parse(t).expect("json").to_serde());
            match (&retry, &want_retry) {
                (Some(a), Some(b)) => assert!(same_json(a, b), "{name} round {i}: retry {a} vs {b}"), // parity: D2-150 D2-151
                (None, None) => {}
                _ => panic!("{name} round {i}: retry presence {retry:?} vs {want_retry:?}"),
            }
            let mut files: Vec<String> = std::fs::read_dir(&dir).expect("dir").flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            files.sort();
            let want_files: Vec<&str> = want["files"].as_array().expect("files").iter().map(|f| f.as_str().expect("name")).collect();
            assert_eq!(files, want_files, "{name} round {i}: files (a .tmp left behind?)"); // parity: D2-148
            n += 1;
        }
    }
    assert_eq!(n, 17, "12 cases: the backoff case has 5 rounds, failure-then-success 2");
}

#[test]
fn a_running_fetch_holds_the_lock_and_the_cache_format_is_pythons() {
    let dir = sandbox("busy");
    let paths = Paths::new(dir.join("panel-weather.json"), dir.join("location"));
    let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
    let http = Scripted { answers: Mutex::new(vec![Err("must not be asked".into())]), seen: std::sync::Arc::clone(&seen) };
    let holder = lock_holder(&paths);
    assert_eq!(weather::fetch_now(&paths, &http, &|| W_NOW, false).expect("fetch"), Fetched::Busy); // parity: D2-148 D2-154
    assert!(seen.lock().expect("lock").is_empty());
    assert!(weather::fetching(&paths));
    drop(holder);
    assert!(!weather::fetching(&paths));
    // the text the Python readers and `json.load` see: ", " and ": ", ASCII only
    let ok = r#"{"current":{"weather_code":0,"temperature_2m":12.4,"apparent_temperature":10.1,"wind_speed_10m":5.2,"relative_humidity_2m":63,"is_day":1},"daily":{"temperature_2m_min":[3.0,1.0],"temperature_2m_max":[14.0,2.0]},"hourly":{"time":["t","t","t","t","t","t","t","t","t","t","t","t","t","t","t","t","t","t","t","t","t","t","t","t"],"weather_code":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],"temperature_2m":[1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0,1.0],"is_day":[1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1]}}"#;
    let http = Scripted { answers: Mutex::new(vec![Ok(ok.as_bytes().to_vec())]), seen };
    assert_eq!(weather::fetch_now(&paths, &http, &|| W_NOW + 0.25, true).expect("fetch"), Fetched::Done);
    let text = std::fs::read_to_string(&paths.cache).expect("cache");
    assert!(text.starts_with(r#"{"current": {"apparent_temperature": 10.1, "#), "{text}");
    assert!(text.contains(r#", "fetched": 1800000000.25, "#), "{text}");
    assert!(weather::load_cache(&paths.cache).is_some());
    // the forecast belongs to the place it was asked for: another place has none until its own comes
    assert!(State::load(&paths).cache.is_some());
    std::fs::create_dir_all(paths.location.parent().expect("dir")).expect("dir");
    std::fs::write(&paths.location, "49.84 24.03\nLviv, Ukraine\n").expect("location");
    let moved = State::load(&paths);
    assert!(moved.cache.is_none() && moved.wants_fetch(W_NOW + 1.0), "the old place's numbers are not the new place's");
}
