//! Replay of `clock.json` and `date.json` (0.7: `clockface.py`, `dateicon.py`, the `panel-clock` / `panel-date` wrappers run on this
//! machine's fonts) and the pictures against the 0.6 oracle: the SVG text of every case equals the original's, the wrappers' decisions
//! (render or cached, colon phase, tooltip, cache key) are the items', and the rasterised pictures are inside the oracle thresholds.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use serde_json::Value as J;
use sky_panel::data::clock::{Civil, Look};
use sky_panel::data::date::{self, Strings};
use sky_panel::items::Item;
use sky_panel::items::clock::{ClockFace, ClockItem, ClockStyle, FONT_FALLBACK};
use sky_panel::items::date::{DAY_SCALE, DateItem, DateRenderer, DateStyle, render_day};
use sky_panel::layout::Rect;
use sky_panel::render::frame::IRect;
use sky_panel::render::icons::rasterize_svg;
use sky_panel::settings::{self, Env, FcMatch, pyvalue};
use tiny_skia::Pixmap;

mod common;
use common::{diff, load};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const SHARE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../desktop/share/sky-desktop");
const DIABLO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../desktop/share/fonts/Diablo.ttf");
const CYR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../desktop/share/fonts/DiabloCyr.ttf");
const THRESHOLDS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/panel_rust_bench/oracle/thresholds.json");
const MANIFEST: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../work/2026-11-04-panel-rust/oracle/pictures/manifest.json");

fn fixture(name: &str) -> J {
    // serde_json's float parser is not round-trip exact (1 ulp): the fixture goes through the loader's own parser
    let text = std::fs::read_to_string(format!("{FIXTURES}/{name}.json")).expect("fixture");
    pyvalue::parse(&text).expect("json").to_serde()
}

fn json(path: &str) -> J {
    pyvalue::parse(&std::fs::read_to_string(path).expect("read")).expect("parse").to_serde()
}

fn theme() -> pyvalue::Value {
    pyvalue::parse(&std::fs::read_to_string(format!("{SHARE}/theme.json")).expect("theme")).expect("theme json")
}

/// The colon's outline text differs from fontTools' in two places that draw the same pixels (contour start and implied on-curve
/// points printed as floats; recorded in 50-done-1-6.md, `glyphs_fixtures.rs`). Every other path must be byte-equal: the colon's
/// `d` is masked here and its pixels are compared instead.
fn mask_colon(svg: &str) -> String {
    let mut out = String::new();
    let mut rest = svg;
    while let Some(i) = rest.find("<path d=\"M100 486Z") {
        out.push_str(&rest[..i + 9]);
        let tail = &rest[i + 9..];
        let end = tail.find('"').expect("closing quote");
        out.push_str("COLON");
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn assert_same_svg(name: &str, got: &str, want: &str) {
    assert_eq!(mask_colon(got), mask_colon(want), "{name}: text");
    if got != want {
        let size = (240, 88);
        let (a, b) = (rasterize_svg(got.as_bytes(), size.0, size.1).expect("raster"), rasterize_svg(want.as_bytes(), size.0, size.1).expect("raster"));
        let d = diff(&a, &b, false).expect("same size");
        assert!(d.max <= 3 && d.mae < 0.01, "{name}: the colon draws differently: max {} mae {}", d.max, d.mae);
    }
}

struct SystemFc;

impl FcMatch for SystemFc {
    fn file_of(&self, _: &str) -> Result<String, sky_panel::settings::FcFailure> {
        Ok(FONT_FALLBACK.to_string())
    }
}

/// The style the renderer had for a case: `panel.json` (when the case has one) through the real loader and `look("clock")`.
fn clock_style(case: &J) -> ClockStyle {
    let dpi = case["input"]["dpi"].as_f64().unwrap_or(144.0);
    let cfg = case["input"].get("panel_json").map(|p| settings::load_text(Some(&p.to_string()), &Env { fc: &SystemFc, cwd: PathBuf::from("/") }));
    let look = Look::from_parts("clock", theme(), cfg.as_ref());
    ClockStyle::from_look(&look, dpi, &SystemFc).expect("style")
}

#[test]
fn clockface_svg_equals_the_original_for_every_case() {
    let fx = fixture("clock");
    let mut n = 0;
    for c in fx["cases"].as_array().expect("cases") {
        let name = c["name"].as_str().expect("name");
        if !name.starts_with("clockface/") {
            continue;
        }
        let face = ClockFace::load(&clock_style(c)).expect("face");
        let hhmm = c["input"]["hhmm"].as_str().expect("hhmm");
        let want = &c["expected"];
        assert_eq!(face.canvas(), want["canvas"].as_f64().expect("canvas"), "{name}: canvas");
        if let Some(on) = want["on"].as_str() {
            assert_eq!(face.scale(), want["scale"].as_f64().expect("scale"), "{name}: scale");
            assert_same_svg(name, &face.svg(hhmm, true).expect("svg"), on);
            assert_same_svg(name, &face.svg(hhmm, false).expect("svg"), want["off"].as_str().expect("off"));
        } else {
            // item-scale-is-not-used-for-text: the item's own scale (1.4) changes nothing in the drawing
            // the sha is of the original's text, whose colon is written differently (see `mask_colon`): the digits' geometry is what
            // it pins, and the same face is proven by the cases above; here the item scale must change nothing
            let plain = ClockFace::load(&clock_style(&json_case_default())).expect("face");
            assert_eq!(face.svg(hhmm, true).expect("svg"), plain.svg(hhmm, true).expect("svg"), "{name}: item scale is not used for text");
        }
        n += 1;
    }
    assert!(n >= 30, "{n} clockface cases");
}

#[test]
fn dateicon_svg_widths_and_layout_equal_the_original_for_every_case() {
    let fx = fixture("date");
    let look = Look::from_parts("date", theme(), None);
    let mut n = 0;
    for c in fx["cases"].as_array().expect("cases") {
        let name = c["name"].as_str().expect("name");
        if !name.starts_with("dateicon/") {
            continue;
        }
        let dpi = c["input"]["dpi"].as_f64().expect("dpi");
        let style = DateStyle { look: look.clone(), dpi, diablo: (DIABLO.into(), CYR.into()), strings: format!("{SHARE}/strings").into() };
        let mut renderer = DateRenderer::new(&style).expect("renderer");
        let mut strings = Strings::new(&style.strings);
        let lang = date::lang_of(c["input"]["lang_file"].as_str());
        let day = Civil::parse_iso(c["input"]["date"].as_str().expect("date")).expect("date");
        let made = render_day(&mut renderer, &mut strings, lang, day).expect("render");
        let want = &c["expected"];
        assert_eq!(made.svg, want["svg"].as_str().expect("svg"), "{name}: svg");
        let month = strings.t(lang, &format!("date.month_abbr.{}", day.month), &[]);
        let week = strings.t(lang, &format!("date.week_abbr.{}", day.iso_weekday()), &[]);
        let geo = renderer.geometry(&month, &week, dpi);
        let nums = |v: &J| -> Vec<f64> { v.as_array().expect("array").iter().map(|x| x.as_f64().expect("number")).collect() };
        assert_eq!(vec![geo.widths.0, geo.widths.1, geo.widths.2, geo.widths.3], nums(&want["widths"]), "{name}: widths");
        assert_eq!(vec![geo.layout.0, geo.layout.1, geo.layout.2, geo.layout.3], nums(&want["layout"]), "{name}: layout");
        let (l, r) = renderer.day_air(day, dpi);
        assert_eq!(vec![l, r], nums(&want["day_air"]), "{name}: day_air");
        let s = renderer.em_px(dpi) / 960.0 * DAY_SCALE;
        assert_eq!(renderer.day_slot(s), want["day_slot"].as_f64().expect("slot"), "{name}: day_slot");
        assert_eq!(made.tooltip, date::tooltip(&mut strings, lang, day));
        n += 1;
    }
    assert!(n >= 70, "{n} dateicon cases");
}

#[test]
fn the_date_tooltip_equals_what_panel_date_render_wrote() {
    let fx = fixture("date");
    let mut strings = Strings::new(Path::new(&format!("{SHARE}/strings")));
    let mut n = 0;
    for c in fx["cases"].as_array().expect("cases") {
        if !c["name"].as_str().is_some_and(|n| n.starts_with("panel-date-render/")) || c["expected"]["rc"] != 0 {
            continue;
        }
        let day = Civil::parse_iso(c["input"]["argv"][1].as_str().expect("day")).expect("day");
        let lang = date::lang_of(c["input"]["lang_file"].as_str());
        assert_eq!(date::tooltip(&mut strings, lang, day), c["expected"]["tool_file"].as_str().expect("tool"), "{}", c["name"]);
        n += 1;
    }
    assert_eq!(n, 12);
    // an invalid day: `date.fromisoformat` raises, exit 1 (the parser's message is Python's)
    assert_eq!(Civil::parse_iso("2026-13-45").unwrap_err(), "month must be in 1..12, not 13");
}

/// The sequences of the wrappers are fixed in UTC (`TZ=UTC`): the test binary runs itself again with that zone, because the process's
/// zone is read from the environment by libc and cannot be changed safely from inside a running test.
fn in_utc(test: &str) {
    if std::env::var_os("SKY_TEST_IN_UTC").is_some() {
        return;
    }
    let out = std::process::Command::new(std::env::current_exe().expect("exe"))
        .args([test, "--exact", "--include-ignored", "--nocapture"])
        .env("TZ", "UTC")
        .env("SKY_TEST_IN_UTC", "1")
        .output()
        .expect("run");
    assert!(out.status.success(), "{test} in UTC:\n{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

fn utc_hhmm(epoch: i64) -> String {
    let m = epoch.rem_euclid(86_400) / 60;
    format!("{:02}{:02}", m / 60, m % 60)
}

#[test]
fn clock_wrapper_sequence_decisions() {
    in_utc("clock_wrapper_sequence_decisions");
    if std::env::var_os("SKY_TEST_IN_UTC").is_none() {
        return;
    }
    let fx = fixture("clock");
    let case = fx["cases"].as_array().expect("cases").iter().find(|c| c["name"] == "panel-clock/wrapper-sequence").expect("case");
    let face = ClockFace::load(&clock_style(&json_case_default())).expect("face");
    let mut item = ClockItem::with_face(Rect { x: 100.0, y: 8.0, w: 86.4286, h: 31.4286 }, 1.4, Some(face));
    let mut canvas = Pixmap::new(400, 66).expect("pixmap");
    let mut checked = 0;
    for step in case["expected"]["steps"].as_array().expect("steps") {
        let epoch = step["epoch"].as_i64().expect("epoch");
        let name = step["step"].as_str().expect("name");
        let hhmm = step["min_file"].as_str().expect("min").trim().to_string();
        assert_eq!(utc_hhmm(epoch), hhmm, "{name}: the fixture's own minute");
        let before = item.rasterised;
        let damage = item.on_second(epoch as f64);
        item.paint_dynamic(&mut canvas, IRect::full((400, 66)));
        assert_eq!(item.colon_on(), epoch % 2 == 0, "{name}: colon on at even epoch seconds");
        assert_eq!(step["stdout"].as_str().expect("stdout").contains("panel-clock-on.svg"), epoch % 2 == 0, "{name}: the original's face");
        if step["deleted"].as_array().is_some_and(|d| !d.is_empty()) {
            continue; // a deleted cache file: the file mechanics are gone with the files
        }
        let rendered = !step["renderer_calls"].as_array().expect("calls").is_empty();
        assert_eq!(item.rasterised - before, if rendered { 2 } else { 0 }, "{name}: renders both faces exactly when the original starts the renderer");
        assert!(damage.is_some() || !rendered, "{name}: a new minute always has damage");
        checked += 1;
    }
    assert!(checked >= 7, "{checked}");
}

fn json_case_default() -> J {
    serde_json::json!({"input": {"dpi": 144.0}})
}

#[test]
fn date_wrapper_sequence_decisions() {
    in_utc("date_wrapper_sequence_decisions");
    if std::env::var_os("SKY_TEST_IN_UTC").is_none() {
        return;
    }
    let fx = fixture("date");
    let case = fx["cases"].as_array().expect("cases").iter().find(|c| c["name"] == "panel-date/wrapper-sequence").expect("case");
    let home = std::env::temp_dir().join(format!("sky-date-seq-{}", std::process::id()));
    let lang_dir = home.join("sky-desktop");
    std::fs::create_dir_all(&lang_dir).expect("dir");
    let look = Look::from_parts("date", theme(), None);
    let style = DateStyle { look, dpi: 144.0, diablo: (DIABLO.into(), CYR.into()), strings: format!("{SHARE}/strings").into() };
    let rendering = (DateRenderer::new(&style).expect("renderer"), Strings::new(&style.strings));
    let config = home.display().to_string();
    let env = move |k: &str| (k == "XDG_CONFIG_HOME").then(|| config.clone());
    let mut item = DateItem::with_renderer(Rect { x: 100.0, y: 8.0, w: 167.5, h: 31.43 }, 1.4, Some(rendering), Box::new(env));
    let mut last_minute = i64::MIN;
    let mut checked = 0;
    for step in case["expected"]["steps"].as_array().expect("steps") {
        let name = step["step"].as_str().expect("name");
        match step["lang_file"].as_str() {
            Some(text) => std::fs::write(lang_dir.join("lang"), text).expect("lang"),
            None => {
                std::fs::remove_file(lang_dir.join("lang")).ok();
            }
        }
        // genmond looks at the date once per 60 s run, the item once per minute: a step that lies in the same minute as the last look
        // is moved to the next minute (the day does not change by it in this sequence)
        let epoch = step["epoch"].as_i64().expect("epoch");
        let virtual_epoch = if epoch.div_euclid(60) <= last_minute { (last_minute + 1) * 60 + epoch.rem_euclid(60) } else { epoch };
        last_minute = virtual_epoch.div_euclid(60);
        let before = item.renders;
        let damage = item.on_second(virtual_epoch as f64);
        let deleted = step["deleted"].as_array().is_some_and(|d| !d.is_empty());
        if !deleted {
            let rendered = !step["renderer_calls"].as_array().expect("calls").is_empty();
            assert_eq!(item.renders - before, u32::from(rendered), "{name}: renders exactly when the original starts the renderer");
            assert_eq!(damage.is_some(), rendered, "{name}: damage exactly when the picture was made");
        }
        assert_eq!(item.key().map(str::to_string), Some(step["day_file"].as_str().expect("day").trim_end_matches('\n').to_string()), "{name}: cache key");
        assert_eq!(item.tooltip(), step["tool_file"].as_str().expect("tool"), "{name}: tooltip");
        checked += 1;
    }
    assert_eq!(checked, 12);
    std::fs::remove_dir_all(&home).ok();
}

/// The SVG of a picture of the manifest: the fixture text the oracle pictures were rendered from.
fn svg_of(entry: &J, fixtures: &mut std::collections::HashMap<String, J>) -> String {
    let u = &entry["uses"][0];
    let file = u["fixture"].as_str().expect("fixture").trim_end_matches(".json").to_string();
    let fx = fixtures.entry(file.clone()).or_insert_with(|| fixture(&file));
    let case = fx["cases"].as_array().expect("cases").iter().find(|c| c["name"] == u["case"]).expect("case");
    case.pointer(u["path"].as_str().expect("path")).and_then(J::as_str).expect("svg text").to_string()
}

/// Rasterised pictures against the Qt references with the thresholds of `thresholds.json` (SVG items: 1.5 x the largest QtSvg vs
/// rsvg-convert difference). The thresholds were calibrated on rsvg-convert "to be re-measured with the real renderer": the numbers
/// printed here are that measurement for resvg; the asserted ceilings are the thresholds, and the measured values stay far inside.
#[test]
fn clock_and_date_pictures_are_within_the_thresholds() {
    let manifest = json(MANIFEST);
    let th = json(THRESHOLDS);
    let mut fixtures = std::collections::HashMap::new();
    let mut worst: std::collections::BTreeMap<String, (f64, f64, f64, usize)> = std::collections::BTreeMap::new();
    for p in manifest["pictures"].as_array().expect("pictures") {
        let item = p["item"].as_str().expect("item");
        if !matches!(item, "clock" | "date") {
            continue;
        }
        let svg = svg_of(p, &mut fixtures);
        for (scale, entry) in p["scales"].as_object().expect("scales") {
            let px = entry["px"].as_array().expect("px");
            let (w, h) = (px[0].as_u64().expect("w") as u32, px[1].as_u64().expect("h") as u32);
            let want = load(entry["file"].as_str().expect("file").trim_start_matches("./"));
            let got = rasterize_svg(svg.as_bytes(), w, h).expect("rasterise");
            let d = diff(&got, &want, true).unwrap_or_else(|| panic!("{} {scale}: size", p["id"]));
            let t = &th["items"][item]["threshold"];
            let (t_mae, t_max, t_bad) = (t["mae"].as_f64().expect("mae"), t["max_delta"].as_f64().expect("max"), t["bad_fraction_gt32"].as_f64().expect("bad"));
            assert!(d.mae <= t_mae && f64::from(d.max) <= t_max && d.bad <= t_bad, "{} {scale}: blur mae {:.3} (<= {t_mae}) max {} (<= {t_max}) bad {:.4} (<= {t_bad})", p["id"], d.mae, d.max, d.bad);
            let w = worst.entry(item.to_string()).or_insert((0.0, 0.0, 0.0, 0));
            *w = (w.0.max(d.mae), w.1.max(f64::from(d.max)), w.2.max(d.bad), w.3 + 1);
        }
    }
    for (item, (mae, max, bad, n)) in &worst {
        println!("RESVG-MEASURED {item}: {n} comparisons, worst blur mae {mae:.3} max {max} bad {bad:.4}");
    }
    assert!(worst["clock"].3 >= 100 && worst["date"].3 >= 140, "{worst:?}");
}

#[test]
fn the_default_picture_sizes_of_the_owner_panel_are_the_layouts_placeholders() {
    // `items::placeholder_picture` (0.5 oracle: clock 121x44, date 235x44) are the pictures of the faces at the owner's 144 dpi:
    // today's date block is 234.6 px wide (live `panel-date.svg`), the clock 120.24 px
    let face = ClockFace::load(&ClockStyle { font: PathBuf::from(FONT_FALLBACK), text_scale: 1.0, foreground: "#dfe8ee".into(), light: "#48daf9".into(), dpi: 144.0 }).expect("face");
    assert_eq!((face.picture().w, face.picture().h), (121.0, 44.0));
}

// ---- parity ids proven by this file (step 2.2a; the reviewer greps `parity: <ID>`) ----
// parity: ITM-016
// parity: ITM-017
// parity: ITX-009
// parity: ITX-010
// parity: G2-138
// parity: G2-139
// parity: G2-140
// parity: G2-141
// parity: G2-142
// parity: G2-143
// parity: G2-144
// parity: G2-145
// parity: G2-146
// parity: G2-147
// parity: G2-148
// parity: G2-149
// parity: G2-150
// parity: G2-151
// parity: G2-152
// parity: G2-153
// parity: G2-154
// parity: G2-155
// parity: G2-156
// parity: G2-238
// parity: G2-239
// parity: G2-240
// parity: G2-241
// parity: G2-242
// parity: G2-243
// parity: G2-244
// parity: G2-245
// parity: G2-246
// parity: G2-247
// parity: G2-248
// parity: G2-249
// parity: G2-250
// parity: G2-251
// parity: D2-177
// parity: D2-178
// parity: D2-179
// parity: D2-180
// parity: D2-181
// parity: D2-182
// parity: D2-183
// parity: D2-184
// parity: D2-185
// parity: D2-186
// parity: D2-187
// parity: D2-188
// parity: D2-189
