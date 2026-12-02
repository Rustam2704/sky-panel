//! Step 2.R text: SVG `<text>` drawn by `render::vector::svgtext` (QSvgText::draw_helper + QTextLayout + the raster engine's cached
//! glyph path) against the Qt reference, byte for byte. Fixtures: tests/fixtures/vector/text (made by make.py with the C++ probe
//! `svgread`: QImageReader + setScaledSize on the owner's machine: Consolas Bold from ~/.local/share/fonts, fontconfig of the
//! session). Each case is an SVG that holds only `<text>` (and masks), rendered at one pixel size.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;

use serde_json::Value as J;
use sky_panel::render::vector::image::render_svg;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/vector/text")
}

struct Diff {
    bad_px: usize,
    max: u8,
    first: Option<(i32, i32, u32, u32)>,
}

fn compare(name: &str, w: i32, h: i32) -> (Diff, Vec<String>) {
    let svg = std::fs::read(dir().join(format!("{name}.svg"))).expect("svg");
    let raw = std::fs::read(dir().join(format!("{name}.argb32p"))).expect("raw");
    assert_eq!(raw.len(), (w * h * 4) as usize, "{name}");
    let want: Vec<u32> = raw.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect();
    let (img, unsupported) = render_svg(&svg, w, h).expect("render");
    assert_eq!((img.width, img.height), (w, h), "{name}");
    let mut d = Diff { bad_px: 0, max: 0, first: None };
    for (i, (a, b)) in img.data.iter().zip(want.iter()).enumerate() {
        if a != b {
            d.bad_px += 1;
            for k in 0..4 {
                d.max = d.max.max(((a >> (8 * k)) & 255).abs_diff((b >> (8 * k)) & 255) as u8);
            }
            d.first.get_or_insert(((i as i32) % w, (i as i32) / w, *a, *b));
        }
    }
    (d, unsupported)
}

/// Every case of the manifest. Cases the port declares unsupported (`Painter::unsupported`) are listed, never counted as exact.
#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
fn text_is_byte_equal_to_qt() {
    let manifest: J = serde_json::from_str(&std::fs::read_to_string(dir().join("manifest.json")).expect("manifest")).expect("json");
    let cases = manifest.as_array().expect("array");
    let (mut exact, mut failures) = (0, Vec::new());
    for c in cases {
        let (name, w, h) = (c["name"].as_str().expect("name"), c["w"].as_i64().expect("w") as i32, c["h"].as_i64().expect("h") as i32);
        let (d, unsupported) = compare(name, w, h);
        if d.bad_px == 0 && unsupported.is_empty() {
            exact += 1;
        } else {
            failures.push(format!("{name}: {} differing px, max {}, first {:?}, unsupported {unsupported:?}", d.bad_px, d.max, d.first));
        }
    }
    println!("VECTOR text: {exact}/{} byte-equal", cases.len());
    for f in &failures {
        println!("    {f}");
    }
    assert!(failures.is_empty(), "{} of {} text pictures differ from Qt", failures.len(), cases.len());
}

/// Outside the glyph cache (pixel size squared times the transform's determinant above 64 * 64) Qt fills glyph paths; the port does not,
/// and says so instead of drawing something else.
#[test]
fn huge_text_is_reported_unsupported() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="60" viewBox="0 0 80 60"><g transform="scale(6 6)"><text x="6" y="9" font-family="Consolas" font-size="13" font-weight="700" fill="black">-97</text></g></svg>"##;
    let (img, unsupported) = render_svg(svg.as_bytes(), 80, 60).expect("render");
    assert_eq!((img.width, img.height), (80, 60));
    assert!(unsupported.iter().any(|u| u.contains("glyph cache")), "{unsupported:?}");
}

/// A bounding rect of `QSvgText::draw_helper` as the mask code maps it: the natural text rect translated by the element's x / y.
/// -97 in Consolas Bold 13 px: width 3 * 457/64, ascent 765/64, descent 208/64; `text-anchor` middle puts the line at
/// `fromReal(-0.5 * 21.421875)` = -685/64 (Qt: QTextLine::setPosition, truncating QFixed::fromReal).
#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
fn natural_text_rect_of_the_wifi_number() {
    use sky_panel::render::vector::engine::{Image, Painter};
    use sky_panel::render::vector::svgtext::{Anchor, FontSpec, TextNode, draw_helper};
    let mut image = Image::new(1, 1);
    let mut p = Painter::new(&mut image);
    let font = FontSpec { families: vec!["Consolas".into()], point_size: 13.0, weight: 700, italic: false };
    let node = TextNode { coord: (28.0, 14.0), chunks: vec!["-97".into()] };
    let r = draw_helper(&mut p, &node, &font, Anchor::Middle, true).expect("rect");
    assert_eq!((r.x, r.y, r.w, r.h), (28.0 - 685.0 / 64.0, 14.0 - 765.0 / 64.0, 1371.0 / 64.0, 973.0 / 64.0));
}
