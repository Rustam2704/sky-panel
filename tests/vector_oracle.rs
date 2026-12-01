//! Step 2.R: every SVG picture of the oracle (oracle/pictures, 0.6) drawn by `render::vector` (a translation of QSvgRenderer,
//! QPainter's raster engine and the Qt Quick Image / software scene graph path) against the Qt reference, byte for byte.
//!
//! The SVG texts are in work/.../oracle/svg/<picture id>.svg (made by oracle/extract-svg.py from the 0.7 fixtures, tokens
//! filled), system icon files are read from the paths in the manifest, the premultiplied Qt references are in oracle/raw.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::Value as J;
use sky_panel::render::vector::image::render_image;

const ORACLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../setup/work/2026-11-04-panel-rust/oracle");

/// The premultiplied Qt reference of `oracle/raw` (see oracle/make-raw.py): little endian ARGB32P words.
fn read_raw(id: &str, scale: &str, w: i32, h: i32) -> Vec<u32> {
    let path = PathBuf::from(ORACLE).join("raw").join(format!("{id}@{scale}.argb32p"));
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert_eq!(bytes.len(), (w * h * 4) as usize, "{id} {scale}");
    bytes.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect()
}

/// Per item totals of the picture comparison.
struct Cmp {
    pictures: usize,
    exact: usize,
    worst_max: u8,
    sum_abs: f64,
    px: f64,
    bad_pix: usize,
    first_bad: Vec<String>,
}

fn svg_bytes(p: &J) -> Vec<u8> {
    if let Some(f) = p["system_file"].as_str() {
        return std::fs::read(f).unwrap_or_else(|e| panic!("{f}: {e}"));
    }
    let id = p["id"].as_str().expect("id");
    std::fs::read(PathBuf::from(ORACLE).join("svg").join(format!("{id}.svg"))).unwrap_or_else(|e| panic!("{id}: {e}"))
}

#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
fn svg_pictures_are_byte_equal_to_qt_at_device_scale_1_0_and_1_4() {
    let manifest: J = serde_json::from_str(&std::fs::read_to_string(PathBuf::from(ORACLE).join("pictures/manifest.json")).expect("manifest")).expect("json");
    let mut per_item: BTreeMap<String, Cmp> = BTreeMap::new();
    for p in manifest["pictures"].as_array().expect("pictures") {
        if p["kind"] != "svg" || p["type"] != "art" || p["role"] != "panel" {
            continue;
        }
        let item = p["item"].as_str().expect("item").to_string();
        let opacity = p["opacity"].as_f64().unwrap_or(1.0);
        let svg = svg_bytes(p);
        for scale in ["1.0", "1.4"] {
            let entry = &p["scales"][scale];
            let (w, h) = (entry["px"][0].as_u64().expect("w") as i32, entry["px"][1].as_u64().expect("h") as i32);
            let want = read_raw(p["id"].as_str().expect("id"), scale, w, h);
            let dpr: f64 = scale.parse().expect("dpr");
            let ss = &p["rule"]["sourceSize"][scale];
            let source = (ss[0].as_i64().expect("sw") as i32, ss[1].as_i64().expect("sh") as i32);
            let logical = (p["w"].as_f64().expect("w") / 1.4, p["h"].as_f64().expect("h") / 1.4);
            let (img, unsupported) = render_image(&svg, source, logical, dpr, opacity).unwrap_or_else(|e| panic!("{}: {e}", p["id"]));
            assert_eq!((img.width, img.height), (w, h), "{}", p["id"]);
            let c = per_item.entry(item.clone()).or_insert(Cmp { pictures: 0, exact: 0, worst_max: 0, sum_abs: 0.0, px: 0.0, bad_pix: 0, first_bad: vec![] });
            c.pictures += 1;
            let mut max = 0u8;
            let mut bad = 0usize;
            for (a, b) in img.data.iter().zip(want.iter()) {
                let mut m = 0u8;
                for k in 0..4 {
                    let d = ((a >> (8 * k)) & 255).abs_diff((b >> (8 * k)) & 255) as u8;
                    c.sum_abs += f64::from(d);
                    m = m.max(d);
                }
                if m > 0 {
                    bad += 1;
                }
                max = max.max(m);
            }
            c.px += f64::from(w * h) * 4.0;
            c.bad_pix += bad;
            c.worst_max = c.worst_max.max(max);
            if bad == 0 && unsupported.is_empty() {
                c.exact += 1;
            } else if c.first_bad.len() < 3 {
                c.first_bad.push(format!("{} @{scale} (bad px {bad}, max {max}, unsupported {unsupported:?})", p["id"].as_str().unwrap_or("?")));
            }
        }
    }
    let mut all_exact = true;
    for (item, c) in &per_item {
        println!(
            "VECTOR {item}: {}/{} byte-equal, mae {:.4}, max {}, differing px {}",
            c.exact,
            c.pictures,
            c.sum_abs / c.px,
            c.worst_max,
            c.bad_pix
        );
        for f in &c.first_bad {
            println!("    first: {f}");
        }
        all_exact &= c.exact == c.pictures;
    }
    assert!(all_exact || std::env::var("VECTOR_ORACLE_REPORT_ONLY").is_ok(), "not every picture is byte-equal (see the VECTOR lines)");
}

/// The wifi pictures without their text (`notext`) and with the text replaced by plain rectangles, one of them masked
/// (`maskrect`): everything of the wifi pictures except the glyphs (see oracle/make-variants.py), byte-equal to Qt.
#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
fn wifi_variants_without_glyphs_are_byte_equal_to_qt() {
    for variant in ["notext", "maskrect"] {
        let dir = PathBuf::from(ORACLE).join("variants").join(variant);
        let idx: J = serde_json::from_str(&std::fs::read_to_string(dir.join("index.json")).expect("index")).expect("json");
        let mut bad = Vec::new();
        for e in idx.as_array().expect("array") {
            let n = e["n"].as_i64().expect("n");
            let scale = e["scale"].as_str().expect("scale");
            let (w, h) = (e["px"][0].as_i64().expect("w") as i32, e["px"][1].as_i64().expect("h") as i32);
            let svg = std::fs::read(dir.join(format!("{n}.svg"))).expect("svg");
            let want = std::fs::read(dir.join(format!("{n}@{scale}.raw"))).expect("raw");
            let source = (e["source_size"][0].as_i64().expect("sw") as i32, e["source_size"][1].as_i64().expect("sh") as i32);
            let logical = (e["w"].as_f64().expect("w") / 1.4, e["h"].as_f64().expect("h") / 1.4);
            let (img, unsupported) = render_image(&svg, source, logical, scale.parse().expect("dpr"), 1.0).expect("render");
            assert_eq!((img.width, img.height), (w, h));
            let got: Vec<u8> = img.data.iter().flat_map(|p| p.to_le_bytes()).collect();
            if got != want || !unsupported.is_empty() {
                bad.push(format!("{variant} {n}@{scale}: {} bytes differ, unsupported {unsupported:?}", got.iter().zip(&want).filter(|(a, b)| a != b).count()));
            }
        }
        println!("VARIANT {variant}: {} pictures, {} not equal", idx.as_array().expect("array").len(), bad.len());
        assert!(bad.is_empty(), "{bad:?}");
    }
}

/// Generalisation: random Papirus / Papirus-Dark icon files (what the apple / power / launcher pictures are made of), rendered by
/// `render_svg` and compared byte for byte with Qt's QImageReader result (oracle/make-icons.py). An icon that needs a Qt feature
/// the port does not have (`<use>`, `<style>`, dash arrays ...) must be REPORTED as unsupported, never drawn differently.
#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
fn icon_theme_files_are_byte_equal_to_qt_or_reported() {
    let dir = PathBuf::from(ORACLE).join("icons");
    let idx: J = serde_json::from_str(&std::fs::read_to_string(dir.join("index.json")).expect("index")).expect("json");
    let (mut exact, mut reported) = (0, 0);
    for e in idx.as_array().expect("array") {
        let n = e["n"].as_i64().expect("n");
        let size = e["size"].as_i64().expect("size") as i32;
        let svg = std::fs::read(dir.join(format!("{n}.svg"))).expect("svg");
        let want = std::fs::read(dir.join(format!("{n}.raw"))).expect("raw");
        let (img, unsupported) = sky_panel::render::vector::image::render_svg(&svg, size, size).expect("parse");
        if !unsupported.is_empty() {
            reported += 1;
            continue;
        }
        let got: Vec<u8> = img.data.iter().flat_map(|p| p.to_le_bytes()).collect();
        assert!(got == want, "icon {n} ({}) at {size}px differs from Qt", e["source"]);
        exact += 1;
    }
    println!("ICONS: {exact} byte-equal, {reported} reported as unsupported");
    assert!(exact >= 70, "{exact} {reported}");
}
