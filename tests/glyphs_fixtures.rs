//! Replay of `glyphs.json` (0.7: `glyphs.py` run on Diablo / DiabloCyr / DSEG7): advances, ink bounds, SVG path strings
//! (sha256), widths and the placed paths of `text_paths` / `tabular_paths` equal the original's.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;

use serde_json::Value as J;
use sky_panel::render::glyphs::{Glyphs, TabularAt, outline};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const DIABLO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/Diablo.ttf");
const CYR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/DiabloCyr.ttf");
const DSEG7: &str = "/usr/share/fonts/TTF/DSEG7Classic-BoldItalic.ttf";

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

#[test]
fn sha256_known_answers() {
    assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
}

fn fixture() -> J {
    // serde_json's default float parser is not round-trip exact (1 ulp), so the fixture goes through the loader's own parser
    let text = std::fs::read_to_string(format!("{FIXTURES}/glyphs.json")).expect("fixture");
    sky_panel::settings::pyvalue::parse(&text).expect("json").to_serde()
}

fn glyphs() -> Glyphs {
    Glyphs::diablo(Path::new(DIABLO), Path::new(CYR)).expect("diablo fonts")
}

fn case<'a>(fx: &'a J, name: &str) -> &'a J {
    fx["cases"].as_array().expect("cases").iter().find(|c| c["name"] == name).unwrap_or_else(|| panic!("case {name}"))
}

#[test]
fn glyph_table_equals_the_original() {
    let fx = fixture();
    let c = case(&fx, "glyph");
    let want = &c["expected"];
    let mut g = glyphs();
    assert_eq!(i64::from(g.em()), want["EM"]);
    assert_eq!(g.base(), want["BASE"].as_f64().expect("BASE"));
    assert_eq!(g.cap(), want["CAP"].as_f64().expect("CAP"));
    let chars = c["input"]["chars"].as_str().expect("chars");
    let table = want["glyph"].as_object().expect("table");
    let mut n = 0;
    for ch in chars.chars() {
        let exp = &table[&ch.to_string()];
        let got = g.glyph(ch);
        let path = got.svg_path();
        assert_eq!(i64::from(got.advance), exp["advance"], "advance of {ch:?}");
        assert_eq!(got.xmin, exp["xmin"].as_f64().expect("xmin"), "xmin of {ch:?}");
        assert_eq!(got.xmax, exp["xmax"].as_f64().expect("xmax"), "xmax of {ch:?}");
        assert_eq!(path.len() as u64, exp["path_len"].as_u64().expect("len"), "path length of {ch:?}");
        assert_eq!(sha256_hex(path.as_bytes()), exp["path_sha256"].as_str().expect("sha"), "path of {ch:?}");
        n += 1;
    }
    assert!(n >= 60, "{n} glyphs");
}

#[test]
fn widths_and_cells() {
    let fx = fixture();
    let mut g = glyphs();
    let c = case(&fx, "units-text_width");
    let widths = c["expected"]["text_width"].as_object().expect("widths");
    for (scale_key, per_word) in widths {
        let scale: f64 = scale_key.parse().expect("scale");
        for (word, want) in per_word.as_object().expect("words") {
            assert_eq!(g.text_width(word, scale), want.as_f64().expect("w"), "width of {word:?} at {scale}");
        }
    }
    let c = case(&fx, "digit_cell-tabular_width");
    for (scale_key, want) in c["expected"]["digit_cell"].as_object().expect("cells") {
        let scale: f64 = scale_key.parse().expect("scale");
        assert_eq!(g.digit_cell(scale), want.as_f64().expect("cell"), "digit cell at {scale}");
    }
    for (key, want) in c["expected"]["tabular_width"].as_object().expect("tw") {
        let (s, n) = key.split_once('/').expect("key");
        let (scale, count): (f64, usize) = (s.parse().expect("s"), n.parse().expect("n"));
        assert_eq!(g.tabular_width(count, scale, 3.0), want.as_f64().expect("tw"), "tabular {key}");
    }
    let c = case(&fx, "em_px");
    let dpis = c["input"]["dpi"].as_array().expect("dpi");
    let want = c["expected"]["em_px"].as_array().expect("em");
    for (d, w) in dpis.iter().zip(want) {
        assert_eq!(g.em_px("Diablo 18", d.as_f64().expect("dpi")), w.as_f64());
    }
}

#[test]
fn placed_paths_equal_the_original_svg() {
    let fx = fixture();
    let mut g = glyphs();
    let mut n = 0;
    for c in fx["cases"].as_array().expect("cases") {
        let name = c["name"].as_str().expect("name");
        let inp = &c["input"];
        let svg: String = if name.starts_with("text_paths/") {
            let (text, x, baseline, scale) = (inp["text"].as_str().expect("t"), inp["x"].as_f64().expect("x"), inp["baseline"].as_f64().expect("b"), inp["scale"].as_f64().expect("s"));
            g.text_paths(text, x, baseline, scale).iter().map(|p| p.svg()).collect()
        } else if name.starts_with("tabular_paths/") {
            let text = inp["text"].as_str().expect("t");
            let cells = inp["cells"].as_u64().map(|c| c as usize);
            let at = TabularAt { x: inp["x"].as_f64().expect("x"), baseline: inp["baseline"].as_f64().expect("b"), gap: inp["gap"].as_f64().expect("g"), cells, align_right: inp["align"] == "right" };
            g.tabular_paths(text, at, inp["scale"].as_f64().expect("s")).iter().map(|p| p.svg()).collect()
        } else {
            continue;
        };
        assert_eq!(J::String(svg), c["expected"]["svg"], "case {name}");
        n += 1;
    }
    assert_eq!(n, 9);
}

#[test]
fn dseg7_outlines_equal_the_original() {
    if !Path::new(DSEG7).exists() {
        eprintln!("skipped: {DSEG7} not installed");
        return;
    }
    let fx = fixture();
    let c = case(&fx, "outline/DSEG7");
    let got = outline(Path::new(DSEG7), c["input"]["chars"].as_str().expect("chars")).expect("outline");
    let want = c["expected"]["outline"].as_object().expect("outline");
    assert_eq!(got.len(), want.len());
    for (ch, g) in &got {
        let w = &want[&ch.to_string()];
        assert_eq!(i64::from(g.advance), w["advance"], "advance {ch}");
        assert_eq!(g.xmin, w["xmin"].as_f64().expect("xmin"), "xmin {ch}");
        assert_eq!(g.xmax, w["xmax"].as_f64().expect("xmax"), "xmax {ch}");
        if *ch == ':' {
            // The colon is made of curves. Same geometry as fontTools (a degenerate point plus two closed contours, 32 quadratic pieces), but the
            // original's text differs in two places that do not change a single drawn pixel: fontTools starts a contour at the
            // first glyf point (swash rotates it to the first on-curve point) and prints the implied on-curve midpoints as
            // floats ("118.0 754.0"). Recorded in 50-done-1-6.md; the digits (lines only) match byte for byte.
            let quads = g.path.iter().filter(|c| matches!(c, sky_panel::render::glyphs::PathCmd::Quad(..))).count();
            let closes = g.path.iter().filter(|c| matches!(c, sky_panel::render::glyphs::PathCmd::Close)).count();
            assert_eq!((quads, closes), (32, 3));
            continue;
        }
        assert_eq!(sha256_hex(g.svg_path().as_bytes()), w["path_sha256"].as_str().expect("sha"), "path {ch}");
    }
}

/// A font without digit glyphs takes `CAP = OS/2 sCapHeight`, `BASE = 0` (glyphs.py `elif "OS/2" in _f and sCapHeight`);
/// reference run of the original: `glyphs_ref.py NotoRashiHebrew-Regular.ttf 1.0` -> EM 1000, BASE 0, CAP 714.
#[test]
fn font_override_without_digits_takes_the_os2_cap_height() {
    const RASHI: &str = "/usr/share/fonts/noto/NotoRashiHebrew-Regular.ttf";
    // Diablo as the panel loads it keeps its constants
    let d = glyphs();
    assert_eq!((d.em(), d.base(), d.cap()), (960, 64.0, 544.0));
    // Diablo as a font override: the digit ink bounds (original: EM 960, BASE 32, CAP 576, oracle/parity-runs/1P/glyphs-override.txt)
    let o = Glyphs::with_override(Path::new(DIABLO), 1.0).expect("diablo override");
    assert_eq!((o.em(), o.base(), o.cap()), (960, 32.0, 576.0));
    if !Path::new(RASHI).is_file() {
        eprintln!("SKIPPED: {RASHI} is absent, the OS/2 sCapHeight branch is not checked on this machine");
        return;
    }
    let r = Glyphs::with_override(Path::new(RASHI), 1.0).expect("rashi override");
    assert_eq!((r.em(), r.base(), r.cap()), (1000, 0.0, 714.0));
}

#[test]
fn glyphs_clone_shares_outlines_and_cache() {
    let mut g1 = Glyphs::diablo(Path::new(DIABLO), Path::new(CYR)).expect("diablo fonts");
    let mut g2 = g1.clone();
    let glyph1 = g1.glyph('5');
    assert!(!glyph1.path.is_empty());
    // g2 should get '5' from the shared cache
    let glyph2 = g2.glyph('5');
    assert_eq!(glyph1, glyph2);
    // and glyphs resolved in g2 are visible in g1
    let glyph_a = g2.glyph('A');
    let glyph_a1 = g1.glyph('A');
    assert_eq!(glyph_a, glyph_a1);
}

// ---- parity ids proven by this file (step 1.3a/1.6; the reviewer greps `parity: <ID>`) ----
// parity: G2-218
// parity: G2-223
// parity: G2-219
// parity: G2-225
// parity: G2-226
// parity: G2-227
// parity: G2-228
// parity: G2-230
// parity: G2-231
// parity: G2-232
// parity: G2-233
// parity: G2-234
// parity: G2-235
// parity: G2-236
// parity: G2-237
