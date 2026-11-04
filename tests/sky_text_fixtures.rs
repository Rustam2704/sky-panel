//! Replay of `sky-text.json` (0.7: `sky_text.py` run for real): `fixed_digits`, `write_changed`, `dpi()`, `panel_font()` and the
//! pass-through branch of `pad_to` (the fixture's targets are all below the text width). The Pango `width` table is
//! Pango-specific (hinted advances of the font fontconfig resolved on the oracle machine) and is not reproduced: 50-done-1-6.md.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;

use serde_json::Value as J;
use sky_panel::render::text::{Content, Measure, XrdbResult, dpi, fixed_digits, pad_to, panel_font, write_changed};
use sky_panel::settings::pyvalue;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const TARGET_TMP: &str = env!("CARGO_TARGET_TMPDIR");

fn fixture() -> J {
    pyvalue::parse(&std::fs::read_to_string(format!("{FIXTURES}/sky-text.json")).expect("fixture")).expect("json").to_serde()
}

fn sandbox(label: &str) -> std::path::PathBuf {
    let p = Path::new(TARGET_TMP).join(format!("skytext-{}-{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).expect("mkdir");
    p
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).expect("hex")).collect()
}

#[test]
fn fixed_digits_equal_the_original() {
    let fx = fixture();
    let c = fx["cases"].as_array().expect("cases").iter().find(|c| c["name"] == "fixed_digits").expect("case");
    let calls = c["input"]["calls"].as_array().expect("calls");
    let want = c["expected"]["markup"].as_array().expect("markup");
    assert_eq!(calls.len(), want.len());
    for (call, w) in calls.iter().zip(want) {
        let got = fixed_digits(call[0].as_str().expect("t"), call[1].as_str().expect("c"), call[2].as_u64().expect("w") as usize, call[3].as_str().expect("s"), call[4].as_bool().expect("o"));
        assert_eq!(J::String(got), *w);
    }
}

#[test]
fn write_changed_sequence() {
    let fx = fixture();
    let c = fx["cases"].as_array().expect("cases").iter().find(|c| c["name"] == "write_changed/sequence").expect("case");
    let dir = sandbox("write");
    let file = dir.join("f.txt");
    for (step, want) in c["input"]["steps"].as_array().expect("steps").iter().zip(c["expected"]["steps"].as_array().expect("want")) {
        let name = step[0].as_str().expect("name");
        let returned = match &step[1] {
            J::String(t) => write_changed(&file, &Content::Text(t)).expect("write"),
            obj => write_changed(&file, &Content::Bytes(&unhex(obj["hex"].as_str().expect("hex")))).expect("write"),
        };
        assert_eq!(J::Bool(returned), want["returns"], "step {name}");
        assert_eq!(J::String(hex(&std::fs::read(&file).expect("read"))), want["file_hex"], "step {name}");
        let mut names: Vec<String> = std::fs::read_dir(&dir).expect("dir").map(|e| e.expect("e").file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(serde_json::to_value(names).expect("v"), want["files"], "no stray tmp file after {name}");
    }
}

#[test]
fn dpi_cases() {
    let fx = fixture();
    let mut n = 0;
    for c in fx["cases"].as_array().expect("cases") {
        let name = c["name"].as_str().expect("name");
        if !name.starts_with("dpi/") {
            continue;
        }
        let home = "/sandbox/home";
        let xres = c["input"]["Xresources"].as_str().map(str::to_string);
        let q = &c["input"]["xrdb_query"];
        let stdout = q["stdout"].as_str().expect("stdout").to_string();
        let rc = q["rc"].as_i64().expect("rc") as i32;
        let mut calls = 0;
        let mut log: Vec<String> = Vec::new();
        let mut run_twice = |log: &mut Vec<String>| -> f64 {
            // `first` and `second` of the fixture: the original caches only a successful xrdb answer
            let mut xrdb = || {
                calls += 1;
                match stdout.as_str() {
                    "!oserror" => XrdbResult::Failed("scripted".into()),
                    "!timeout" => XrdbResult::TimedOut,
                    s => XrdbResult::Ran(rc, s.to_string()),
                }
            };
            let mut xresources = || match &xres {
                Some(t) => Ok(t.clone()),
                None => Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
            };
            let mut sink = |l: &str| log.push(format!("{l}\n"));
            dpi(&mut xrdb, &mut xresources, &format!("{home}/.Xresources"), &mut sink)
        };
        let first = run_twice(&mut log);
        // the original caches a dpi that xrdb answered (the two cases whose xrdb_calls is 1), nothing else
        let cached = name == "dpi/xrdb-144" || name == "dpi/xrdb-120.5";
        let second = if cached { first } else { run_twice(&mut log) };
        let exp = &c["expected"];
        assert_eq!(J::from(first), exp["first"], "{name}");
        assert_eq!(J::from(second), exp["second"], "{name}");
        let want_log = exp["stdout"].as_str().expect("log").replace("@HOME@", home);
        assert_eq!(log.concat(), want_log, "{name}");
        assert_eq!(J::from(calls), exp["xrdb_calls"], "{name} xrdb calls");
        n += 1;
    }
    assert_eq!(n, 12);
}

#[test]
fn panel_font_cases() {
    let fx = fixture();
    for c in fx["cases"].as_array().expect("cases") {
        let name = c["name"].as_str().expect("name");
        if !name.starts_with("panel_font/") {
            continue;
        }
        let out = if c["input"]["raises"].as_bool() == Some(true) { "" } else { c["input"]["xfconf_query_stdout"].as_str().expect("out") };
        assert_eq!(J::String(panel_font(out, "Diablo 18")), c["expected"]["font"], "{name}");
    }
}

/// Consolas 11 at 144 dpi is monospace: 13312 Pango units per glyph, a 5 % zero 1024.
struct Mono;
impl Measure for Mono {
    fn width(&mut self, markup: &str) -> i64 {
        if markup == "<span alpha=\"1\" size=\"5%\">0</span>" {
            return 1024;
        }
        let mut in_tag = false;
        let mut n = 0;
        for ch in markup.chars() {
            match ch {
                '<' => in_tag = true,
                '>' => in_tag = false,
                _ if !in_tag => n += 1,
                _ => {}
            }
        }
        n * 13312
    }
}

#[test]
fn pad_to_fixture_calls_pass_through_and_the_arithmetic_pads() {
    let fx = fixture();
    let c = fx["cases"].as_array().expect("cases").iter().find(|c| c["name"] == "pad_to/consolas11-144dpi").expect("case");
    let results = c["expected"]["results"].as_array().expect("results");
    let calls = c["input"]["calls"].as_array().expect("calls");
    // every (markup, target) of the fixture appears twice (align right, then center)
    for (i, r) in results.iter().enumerate() {
        let call = &calls[i / 2];
        let (markup, target) = (call[0].as_str().expect("m"), call[1].as_i64().expect("t"));
        let center = r["align"] == "center";
        let out = pad_to(&mut Mono, markup, target, center, None, "");
        assert_eq!(J::String(out), r["out"], "{markup} {target} {}", r["align"]);
        assert_eq!(J::String(pad_to(&mut Mono, markup, target, center, Some(""), "")), r["out_after_empty"]);
    }
    // a target above the text width pads: right aligned "5" to 3 cells is two transparent cells on the left
    let padded = pad_to(&mut Mono, "5", 3 * 13312, false, None, "");
    assert!(padded.starts_with("<span font_features=\"tnum\"><span alpha=\"1\" letter_spacing="), "{padded}");
    assert!(padded.ends_with("5</span>"), "{padded}");
}

// ---- parity ids proven by this file (step 1.3a/1.6; the reviewer greps `parity: <ID>`) ----
// parity: G2-192
// parity: G2-193
// parity: G2-194
// parity: G2-195
// parity: G2-196
// parity: G2-197
// parity: G2-198
// parity: G2-205
// parity: G2-208
