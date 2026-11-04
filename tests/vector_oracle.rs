//! Step 2.R: every SVG picture of the oracle (oracle/pictures, 0.6) drawn by `render::vector` (a translation of QSvgRenderer
//! + QPainter's raster engine + the Qt Quick Image / software scene graph path) against the Qt reference, byte for byte.
//! The SVG texts are in work/.../oracle/svg/<picture id>.svg (made by oracle/extract-svg.py from the 0.7 fixtures, tokens
//! filled), system icon files are read from the paths in the manifest.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value as J;
use sky_panel::render::vector::svg::SvgDocument;

const ORACLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../work/2026-11-04-panel-rust/oracle");

#[allow(dead_code)]
fn read_png(path: &Path) -> (u32, u32, Vec<u8>) {
    let file = std::fs::File::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut dec = png::Decoder::new(std::io::BufReader::new(file));
    dec.set_transformations(png::Transformations::EXPAND);
    let mut reader = dec.read_info().expect("png header");
    let mut buf = vec![0; reader.output_buffer_size().expect("size")];
    let info = reader.next_frame(&mut buf).expect("png frame");
    assert_eq!(info.color_type, png::ColorType::Rgba, "{}", path.display());
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

/// The premultiplied Qt reference of `oracle/raw` (see oracle/make-raw.py): little endian ARGB32P words.
fn read_raw(id: &str, scale: &str, w: i32, h: i32) -> Vec<u32> {
    let path = PathBuf::from(ORACLE).join("raw").join(format!("{id}@{scale}.argb32p"));
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert_eq!(bytes.len(), (w * h * 4) as usize, "{id} {scale}");
    bytes.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// `qUnpremultiply` of an ARGB32_Premultiplied pixel, as QImage::save(PNG) does it.
#[allow(dead_code)]
fn unpremultiply(img: &sky_panel::render::vector::engine::Image) -> Vec<u8> {
    let mut out = Vec::with_capacity(img.data.len() * 4);
    for &p in &img.data {
        let a = p >> 24;
        let (r, g, b) = ((p >> 16) & 0xff, (p >> 8) & 0xff, p & 0xff);
        let (r, g, b) = if a == 255 {
            (r, g, b)
        } else if a == 0 {
            (0, 0, 0)
        } else {
            let inv = 0x00ff_00ffu32 / a;
            ((r * inv + 0x8000) >> 16, (g * inv + 0x8000) >> 16, (b * inv + 0x8000) >> 16)
        };
        out.extend_from_slice(&[r as u8, g as u8, b as u8, a as u8]);
    }
    out
}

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
fn svg_pictures_at_device_scale_1_0_are_byte_equal_to_qt() {
    let manifest: J = serde_json::from_str(&std::fs::read_to_string(PathBuf::from(ORACLE).join("pictures/manifest.json")).expect("manifest")).expect("json");
    let mut per_item: BTreeMap<String, Cmp> = BTreeMap::new();
    for p in manifest["pictures"].as_array().expect("pictures") {
        if p["kind"] != "svg" || p["type"] != "art" || p["role"] != "panel" {
            continue;
        }
        if p["opacity"].as_f64().is_some_and(|o| o != 1.0) {
            continue; // the Image item's opacity is applied by the scene graph (checked separately)
        }
        let item = p["item"].as_str().expect("item").to_string();
        let entry = &p["scales"]["1.0"];
        let (w, h) = (entry["px"][0].as_u64().expect("w") as i32, entry["px"][1].as_u64().expect("h") as i32);
        let want = read_raw(p["id"].as_str().expect("id"), "1.0", w, h);
        let doc = SvgDocument::parse(&svg_bytes(p)).unwrap_or_else(|e| panic!("{}: {e}", p["id"]));
        let (img, unsupported) = doc.render_scaled(w, h);
        let got = img.data.clone();
        let c = per_item.entry(item).or_insert(Cmp { pictures: 0, exact: 0, worst_max: 0, sum_abs: 0.0, px: 0.0, bad_pix: 0, first_bad: vec![] });
        c.pictures += 1;
        let mut max = 0u8;
        let mut bad = 0usize;
        for (a, b) in got.iter().zip(want.iter()) {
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
        c.px += (w * h) as f64 * 4.0;
        c.bad_pix += bad;
        c.worst_max = c.worst_max.max(max);
        if bad == 0 && unsupported.is_empty() {
            c.exact += 1;
        } else if c.first_bad.len() < 3 {
            c.first_bad.push(format!("{} (bad px {bad}, max {max}, unsupported {unsupported:?})", p["id"].as_str().unwrap_or("?")));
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
