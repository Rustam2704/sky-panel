//! Step 2.2c, logic and pictures of the battery item against the originals:
//!
//! * `battery.json` (0.7: `panel-battery-render` and `panel-battery` run on a fake `/sys/class/power_supply` and a fake clock):
//!   every renderer case is replayed through `data::sysfs::read_reading` + `items::battery::render`; the SVG texts and the state
//!   file must be equal as STRINGS (so the picture is the same by construction), including the files that appear and vanish
//!   between steps. The wrapper cases pin the frame choice (`pick`): bolt `now_ms / 100 % 24` (the original's five frames were replaced 16.12), blink on odd seconds.
//! * `oracle/pictures` (0.6): the same SVGs rasterised by resvg at the sourceSize of the reference against the QtSvg PNGs.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use serde_json::Value as J;
use sky_panel::data::sysfs::{NoBattery, read_reading};
use sky_panel::items::battery::{BatteryTheme, Mode, Pick, Rendered, lit_segments, pick, render};
use sky_panel::render::glyphs::Glyphs;

mod common;
use common::qt_diff;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const MANIFEST: &str = concat!(env!("SKY_SAMPLES"), "/2026-11-04-panel-rust/oracle/pictures/manifest.json");
const THEME: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop/theme.json");
const DIABLO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/Diablo.ttf");
const CYR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/DiabloCyr.ttf");

/// SHA-256 (the multi-step case of the fixture lists its pictures by digest).
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be,
        0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa,
        0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85,
        0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3,
        0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f,
        0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

/// The tests run in parallel: each replay gets its own directory.
fn unique_dir() -> sky_testbus::ScratchDir {
    sky_testbus::ScratchDir::new("battery")
}

fn json(path: &str) -> J {
    serde_json::from_str(&std::fs::read_to_string(path).expect("read")).expect("json")
}

fn theme() -> BatteryTheme {
    BatteryTheme::from_json(&std::fs::read_to_string(THEME).expect("theme")).expect("tokens")
}

fn glyphs() -> Glyphs {
    Glyphs::diablo(Path::new(DIABLO), Path::new(CYR)).expect("fonts")
}

/// `sysfs(box, spec)` of the generator: the fake tree is replaced by `{dir: {file: text}}`.
fn write_tree(root: &Path, spec: &J) {
    let _ = std::fs::remove_dir_all(root);
    std::fs::create_dir_all(root).expect("root");
    for (dir, files) in spec.as_object().expect("tree") {
        std::fs::create_dir_all(root.join(dir)).expect("dir");
        for (name, text) in files.as_object().expect("files") {
            std::fs::write(root.join(dir).join(name), text.as_str().expect("text")).expect("file");
        }
    }
}

/// The charging animation is new (owner 16.12, the Python five-frame oracle is retired): 24 frames of 100 ms, every one of them the
/// steady picture's case, segments and digits with only the bolt drawn differently; the frames that look alike are the hold and the pause.
fn charging_frames(r: &Rendered, at: &str) {
    let frames = r.bolt.as_ref().unwrap_or_else(|| panic!("{at}: charging frames"));
    assert_eq!(frames.len(), 24, "{at}");
    let distinct: std::collections::BTreeSet<&String> = frames.iter().collect();
    assert_eq!(distinct.len(), 21, "{at}: 24 frames; the hold (3 frames) and the empty pause (2 frames) repeat");
    let base = r.base.as_ref().unwrap_or_else(|| panic!("{at}: the picture without the bolt"));
    assert!(!base.contains("<path d=\"M19 "), "{at}: no bolt in the base picture");
    for (i, f) in frames.iter().enumerate() {
        assert!(f.contains("stroke-width=\"1.1\""), "{at}: frame {i} keeps the bolt outline");
        assert_eq!(f.contains("url(#charge)"), (i < 22), "{at}: frame {i} has charge exactly until the last two frames");
    }
}

/// The files of the renderer's run dir after one step, as `battery_files(full=True)` lists them.
fn files_after(files: &mut BTreeMap<String, String>, r: &Rendered, ac_signature: &str, root: &Path, epoch: i64) {
    files.insert("panel-battery.svg".into(), r.steady.clone());
    // The charging frames are a new animation (owner 16.12), not the original's five files: they are checked by `charging_frames`.
    match &r.off {
        Some(s) => {
            files.insert("panel-battery-off.svg".into(), s.clone());
        }
        None => {
            files.remove("panel-battery-off.svg");
        }
    }
    let state = r.state_text(epoch, ac_signature).replace(&root.display().to_string(), "@SYSFS@");
    files.insert("panel-battery.state".into(), state);
}

/// Segments lit by the Python oracle: `max(1, min(4, round(pct / 25)))` with Python's half-to-even `round`.
fn oracle_lit(pct: i64) -> usize {
    if pct <= 0 {
        return 0;
    }
    let x = pct as f64 / 25.0;
    let r = x.round();
    let r = if (x - x.trunc()).abs() == 0.5 && (r as i64) % 2 != 0 { r - 1.0 } else { r };
    (r as i64).clamp(1, 4) as usize
}

/// The oracle's picture with the owner's quarter rule (26.11: `ceil(pct / 25)` segments) applied: the four segment rects
/// and the digits' colour (the topmost lit segment) recoloured, every other byte kept.
fn requarter(oracle: &str, old: usize, new: usize, theme: &BatteryTheme) -> String {
    let colours = [&theme.light, &theme.success, &theme.warning, &theme.danger];
    let digit = |lit: usize| if lit == 0 { theme.danger.as_str() } else { colours[4 - lit].as_str() };
    let mut out = oracle.to_string();
    for (index, y) in ["7.0", "11.5", "16.0", "20.5"].iter().enumerate() {
        let fill = |lit: usize| if index >= 4 - lit { colours[index].as_str() } else { "#23404a" };
        let rect = |lit: usize| format!("<rect x=\"5\" y=\"{y}\" width=\"10\" height=\"3\" rx=\".7\" fill=\"{}\"/>", fill(lit));
        assert_eq!(out.matches(&rect(old)).count(), 1, "segment {index} of the oracle picture");
        out = out.replace(&rect(old), &rect(new));
    }
    let (from, to) = (format!("<g fill=\"{}\">", digit(old)), format!("<g fill=\"{}\">", digit(new)));
    assert!(out.matches(&from).count() <= 1, "one digit group");
    out.replace(&from, &to)
}

/// Replay every renderer case. Returns the SVG text of every file after every step keyed by the oracle label
/// `<case>::steps/<i>/files/<name>`.
fn replay_renderer() -> (HashMap<String, String>, HashSet<String>) {
    let fx = json(&format!("{FIXTURES}/battery.json"));
    let theme = theme();
    let mut glyphs = glyphs();
    let mut labels = HashMap::new();
    let mut changed_labels = HashSet::new();
    let mut ran = 0;
    let mut quartered = 0;
    let mut maxed_ran = 0;
    let base = unique_dir();
    for case in fx["cases"].as_array().expect("cases") {
        let name = case["name"].as_str().expect("name");
        let steps = case["input"]["steps"].as_array().expect("steps");
        let want = case["expected"]["steps"].as_array().expect("expected");
        if want[0]["mode"] != "render" {
            continue;
        }
        let dpi = case["input"]["dpi"].as_f64().unwrap_or(144.0);
        let root = base.join(name.replace('/', "_"));
        let mut files: BTreeMap<String, String> = BTreeMap::new();
        for (i, (step, exp)) in steps.iter().zip(want).enumerate() {
            if !step["sysfs"].is_null() {
                write_tree(&root, &step["sysfs"]);
            }
            if let Some(junk) = step["state_before"].as_str() {
                files.insert("panel-battery.state".into(), junk.to_string());
            }
            let epoch = step["ms"].as_i64().expect("ms") / 1000;
            let mut changed = false;
            // owner 18.12: the still bolt has the shape of the charging one, and 100 % is the word MAX: the original's pictures of these
            // readings are no longer ours (the unit tests of `items::battery` hold the new ones)
            let mut redrawn = false;
            let mut lit = (0, 0);
            let mut maxed = false;
            match read_reading(&root) {
                Err(NoBattery) => {
                    assert_eq!(exp["rc"], 1, "{name} step {i}: the renderer exits 1");
                    assert!(exp["stderr"].as_str().expect("stderr").contains("no battery found"), "{name}");
                }
                Ok(reading) => {
                    assert_eq!(exp["rc"], 0, "{name} step {i}");
                    let rendered = render(&reading, &theme, &mut glyphs, dpi);
                    let shown = reading.pct.min(100);
                    redrawn = reading.plugged || reading.pct >= 100;
                    lit = (oracle_lit(shown), lit_segments(shown));
                    // The Python oracle stopped the bolt at 60% and forced "Full" or plugged >=97% to 100%.
                    // The owner's rule fills while plugged and charging below 100% and shows full only at 100%.
                    let old_full = reading.status == "Full" || (reading.plugged && reading.pct >= 97);
                    let new_full = reading.pct >= 100;
                    maxed = new_full;
                    let old_fill = reading.plugged && !old_full && reading.pct < 60;
                    let new_fill = reading.plugged && !new_full && reading.status.eq_ignore_ascii_case("Charging");
                    changed = old_full != new_full || old_fill != new_fill;
                    if rendered.mode == Mode::Fill {
                        charging_frames(&rendered, &format!("{name} step {i}"));
                    }
                    if changed {
                        let shown = if new_full { 100 } else { reading.pct };
                        let health = reading.health.map_or(String::new(), |h| format!("\nHealth: {h}% of design capacity"));
                        assert_eq!(rendered.tooltip, format!("Battery: {shown}% ({}){health}", reading.status), "{name} step {i}");
                        if new_fill {
                            assert_eq!(rendered.mode, Mode::Fill, "{name} step {i}");
                        } else {
                            assert_eq!(rendered.mode, Mode::Steady, "{name} step {i}");
                            assert!(rendered.bolt.is_none(), "{name} step {i}");
                            let control = sky_panel::data::sysfs::Reading {
                                pct: reading.pct, status: "Discharging".into(), plugged: false,
                                health: reading.health, ac_signature: reading.ac_signature.clone(),
                            };
                            let unplugged = render(&control, &theme, &mut glyphs, dpi).steady;
                            if reading.plugged && !new_full {
                                // plugged but not charging (a charge limit): the case and segments of the unplugged picture plus the still, complete bolt
                                assert_ne!(rendered.steady, unplugged, "{name} step {i}: the still bolt is drawn");
                                assert!(rendered.steady.contains("stroke-width=\"1.1\""), "{name} step {i}: the bolt outline");
                                let (head, digits) = unplugged.split_once("</g><g fill=").expect("digits group");
                                assert!(rendered.steady.starts_with(head) && rendered.steady.ends_with(&format!("</g><g fill={digits}")), "{name} step {i}: only the bolt is added");
                            } else {
                                assert_eq!(rendered.steady, unplugged, "{name} step {i}: percentage picture");
                            }
                        }
                    }
                    files_after(&mut files, &rendered, &reading.ac_signature, &root, epoch);
                }
            }
            let expected = exp["files"].as_object().expect("files");
            let is_bolt_file = |f: &str| f.starts_with("panel-battery-bolt-");
            let expected_names: Vec<String> = expected.keys().filter(|f| !is_bolt_file(f)).cloned().collect();
            assert_eq!(files.keys().cloned().collect::<Vec<_>>(), expected_names, "{name} step {i}: the set of files");
            for (file, text) in expected {
                if is_bolt_file(file) {
                    continue;
                }
                // MAX stands where the original wrote "00" (owner 18.12)
                if maxed && file == "panel-battery.svg" {
                    assert_eq!(files[file].rsplit_once("</g><g fill=").expect("digits group").1.matches("<path").count(), 3, "MAX");
                    maxed_ran += 1;
                }
                if redrawn && file.ends_with(".svg") {
                    changed_labels.insert(format!("{name}::steps/{i}/files/{file}"));
                    continue;
                }
                if changed && (file == "panel-battery.svg" || file == "panel-battery.state") {
                    if file.ends_with(".svg") {
                        changed_labels.insert(format!("{name}::steps/{i}/files/{file}"));
                    }
                    continue;
                }
                let segments_differ = lit.0 != lit.1 && file.ends_with(".svg");
                match text {
                    J::String(t) if segments_differ => {
                        assert_eq!(files[file], requarter(t, lit.0, lit.1, &theme), "{name} step {i}: {file} (quarter rule)");
                        // the Qt reference was drawn with the old segments: rasterise our picture taken back to them
                        labels.insert(format!("{name}::steps/{i}/files/{file}"), requarter(&files[file], lit.1, lit.0, &theme));
                        quartered += 1;
                    }
                    // full text, or (the multi-step case) the digest of it
                    J::String(t) => {
                        assert_eq!(&files[file], t, "{name} step {i}: {file}");
                        if file.ends_with(".svg") {
                            labels.insert(format!("{name}::steps/{i}/files/{file}"), t.clone());
                        }
                    }
                    digest if segments_differ => {
                        // the oracle keeps only a digest here: take our picture back to round(pct / 25) and compare the digest
                        let back = requarter(&files[file], lit.1, lit.0, &theme);
                        assert_eq!(sha256_hex(back.as_bytes()), digest["sha256"].as_str().expect("digest"), "{name} step {i}: {file} (quarter rule)");
                        quartered += 1;
                    }
                    digest => assert_eq!(sha256_hex(files[file].as_bytes()), digest["sha256"].as_str().expect("digest"), "{name} step {i}: {file}"),
                }
            }
            ran += 1;
        }
    }
    assert!(ran >= 70, "{ran} renderer steps");
    assert!(maxed_ran >= 1, "100 % is one of the cases");
    assert!(quartered >= 1, "the quarter rule is exercised by at least one oracle picture");
    println!("quarter rule: {quartered} oracle pictures recoloured and compared");
    (labels, changed_labels)
}

// parity: D2-018..D2-058 ITM-013 ITX-007 G2-166..G2-175
#[test]
fn every_renderer_case_gives_the_original_files_byte_for_byte() {
    let (labels, changed) = replay_renderer();
    let n = labels.len();
    println!("renderer fixtures: {n} SVG files equal as strings, {} owner-rule exceptions checked by the new charging frames", changed.len());
    // 62 since the original's five bolt frames per charging step are no longer compared (owner 16.12); was 100+
    // 46 since the plugged and the full pictures are the owner's own (18.12)
    assert!(n >= 46, "{n}");
}

// parity: D2-013..D2-016 IND-013 IND-014 G2-171..G2-174 G1-056: the frame the wrapper put on screen
#[test]
fn the_frame_choice_of_the_wrapper_is_pick() {
    let fx = json(&format!("{FIXTURES}/battery.json"));
    let (mut bolt, mut off, mut steady) = (0, 0, 0);
    for case in fx["cases"].as_array().expect("cases") {
        for exp in case["expected"]["steps"].as_array().expect("steps") {
            if exp["mode"] != "wrapper" {
                continue;
            }
            let stdout = exp["stdout"].as_str().expect("stdout");
            let Some(img) = stdout.lines().find_map(|l| l.strip_prefix("<img>").and_then(|l| l.strip_suffix("</img>"))) else { continue };
            let state = exp["files"]["panel-battery.state"].as_str().expect("state");
            let mode = match state.lines().next().expect("mode") {
                "fill" => Mode::Fill,
                "blink" => Mode::Blink,
                _ => Mode::Steady,
            };
            let want = match img.rsplit('/').next().expect("file") {
                "panel-battery.svg" => Pick::Steady,
                "panel-battery-off.svg" => Pick::Off,
                f => Pick::Bolt(f.trim_start_matches("panel-battery-bolt-").trim_end_matches(".svg").parse().expect("frame")),
            };
            let ms = exp["ms"].as_i64().expect("ms");
            match want {
                // the original's `now_ms / 500 % 5` is retired with its five frames: 24 frames of 100 ms (owner 16.12)
                Pick::Bolt(_) => assert_eq!(pick(mode, ms), Pick::Bolt((ms.div_euclid(100) % 24) as usize), "{} {}: mode {mode:?} at {ms}", case["name"], exp["label"]),
                _ => assert_eq!(pick(mode, ms), want, "{} {}: mode {mode:?} at {ms}", case["name"], exp["label"]),
            }
            match want {
                Pick::Bolt(_) => bolt += 1,
                Pick::Off => off += 1,
                Pick::Steady => steady += 1,
            }
        }
    }
    println!("wrapper steps: {bolt} bolt, {off} blink-off, {steady} steady frames match");
    assert!(bolt >= 3 && off >= 1 && steady >= 10, "{bolt} {off} {steady}");
}

// ITM-013 IND-013 (the charging frames differ from each other only in the bolt; blink hides only the digits)
#[test]
fn bolt_frames_and_the_blink_picture_differ_where_the_original_differs() {
    let theme = theme();
    let mut g = glyphs();
    let reading = |pct, plugged| sky_panel::data::sysfs::Reading { pct, status: if plugged { "Charging" } else { "Discharging" }.into(), plugged, health: Some(90), ac_signature: String::new() };
    let r = render(&reading(42, true), &theme, &mut g, 144.0);
    let frames = r.bolt.as_ref().expect("charging frames");
    for i in 0..22 {
        for j in i + 1..22 {
            if (14..17).contains(&i) && (14..17).contains(&j) {
                assert_eq!(frames[i], frames[j], "the hold repeats: frames {i} and {j}");
            } else {
                assert_ne!(frames[i], frames[j], "frames {i} and {j}");
            }
        }
    }
    assert_eq!(frames[22], frames[23], "the empty pause");
    assert_eq!(r.mode, Mode::Fill);
    assert_eq!(frames[15], r.steady, "at rest the bolt is the charged bolt of the animation (owner 18.12)");
    let low = render(&reading(14, false), &theme, &mut g, 144.0);
    assert_eq!(low.mode, Mode::Blink);
    let off = low.off.as_ref().expect("off picture");
    assert!(low.steady.contains("transform=\"translate(") && !off.contains("transform=\"translate("), "digits only in the steady picture");
    assert_eq!(render(&reading(15, false), &theme, &mut g, 144.0).mode, Mode::Steady, "blink is < 15 %");
    assert_eq!(render(&reading(60, true), &theme, &mut g, 144.0).mode, Mode::Fill, "the bolt fills below 100 %");
    assert_eq!(render(&reading(59, true), &theme, &mut g, 144.0).mode, Mode::Fill);
    assert_eq!(render(&reading(99, true), &theme, &mut g, 144.0).mode, Mode::Fill);
    assert_eq!(render(&reading(100, true), &theme, &mut g, 144.0).mode, Mode::Steady);
    assert_eq!(low.tooltip, "Battery: 14% (Discharging)\nHealth: 90% of design capacity");
}

// parity: ITM-013 ORACLE (0.6 pictures, QtSvg references): byte-equal to Qt, no threshold (step 2.R + integration)
#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
fn pictures_are_byte_equal_to_the_qtsvg_references() {
    let (labels, changed) = replay_renderer();
    let manifest = json(MANIFEST);
    let (mut n, mut bad) = (0, Vec::new());
    for p in manifest["pictures"].as_array().expect("pictures") {
        if p["item"] != "battery" {
            continue;
        }
        let label = p["labels"][0].as_str().expect("label");
        if changed.contains(label) || label.contains("panel-battery-bolt-") {
            continue; // the owner's rules draw another picture here; the original's five bolt frames are retired
        }
        if label.contains("panel-battery-bolt-") {
            continue; // the bolt's frames are the panel's own since 16.12: 24 of another drawing, no reference has them
        }
        let svg = labels.get(label).unwrap_or_else(|| panic!("no replayed file for {label}"));
        for scale in ["1.0", "1.4"] {
            let d = qt_diff(p, scale, svg);
            if d != 0 {
                bad.push(format!("{label} @{scale}: {d} bytes differ"));
            }
            n += 1;
        }
    }
    println!("QT-EQUAL battery: {n} comparisons, {} not byte-equal", bad.len());
    assert!(n >= 58, "{n} comparisons");
    assert!(bad.is_empty(), "{bad:?}");
}
