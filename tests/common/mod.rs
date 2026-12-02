//! Shared helpers of the oracle tests: picture loading and the 0.6 comparison method (`thresholds.json` `method`).
#![allow(clippy::expect_used, clippy::unwrap_used)]
#![allow(dead_code)]

pub mod scratch;

use std::path::PathBuf;

use tiny_skia::Pixmap;

pub const PICS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../setup/work/2026-11-04-panel-rust/oracle/pictures");

pub fn load(rel: &str) -> Pixmap {
    Pixmap::load_png(PathBuf::from(PICS).join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

pub struct Diff {
    pub mae: f64,
    pub max: u8,
    pub bad: f64,
}

/// Composite over black, optional (1 2 1) blur, per-channel absolute difference (the method of thresholds.json).
pub fn diff(a: &Pixmap, b: &Pixmap, blur: bool) -> Option<Diff> {
    if (a.width(), a.height()) != (b.width(), b.height()) {
        return None;
    }
    let (w, h) = (a.width() as usize, a.height() as usize);
    let rgb = |p: &Pixmap| -> Vec<[f64; 3]> {
        p.pixels().iter().map(|px| [f64::from(px.red()), f64::from(px.green()), f64::from(px.blue())]).collect() // premultiplied = over black
    };
    let (mut ra, mut rb) = (rgb(a), rgb(b));
    if blur {
        for v in [&mut ra, &mut rb] {
            let k = [1.0, 2.0, 1.0];
            let mut tmp = v.clone();
            for y in 0..h {
                for x in 0..w {
                    let mut acc = [0.0; 3];
                    for (i, kk) in k.iter().enumerate() {
                        let xx = (x as i64 + i as i64 - 1).clamp(0, w as i64 - 1) as usize;
                        for c in 0..3 {
                            acc[c] += v[y * w + xx][c] * kk / 4.0;
                        }
                    }
                    tmp[y * w + x] = acc;
                }
            }
            let mut out = tmp.clone();
            for y in 0..h {
                for x in 0..w {
                    let mut acc = [0.0; 3];
                    for (i, kk) in k.iter().enumerate() {
                        let yy = (y as i64 + i as i64 - 1).clamp(0, h as i64 - 1) as usize;
                        for c in 0..3 {
                            acc[c] += tmp[yy * w + x][c] * kk / 4.0;
                        }
                    }
                    out[y * w + x] = acc;
                }
            }
            *v = out;
        }
    }
    let (mut sum, mut max, mut bad) = (0.0, 0.0f64, 0usize);
    for (pa, pb) in ra.iter().zip(&rb) {
        let mut m = 0.0f64;
        for c in 0..3 {
            let d = (pa[c] - pb[c]).abs();
            sum += d;
            m = m.max(d);
        }
        max = max.max(m);
        if m > 32.0 {
            bad += 1;
        }
    }
    Some(Diff { mae: sum / (3.0 * (w * h) as f64), max: max.round() as u8, bad: bad as f64 / (w * h) as f64 })
}


/// Step 2 integration: the Qt references are compared by EQUALITY (no thresholds): a picture of the 0.6 manifest drawn by
/// `render::vector` the way the plasmoid's `Image` is drawn (sourceSize from the manifest rule, item size `w/1.4 x h/1.4` logical,
/// opacity of the entry) against the premultiplied bytes Qt produced (`oracle/raw/<id>@<scale>.argb32p`, verified against the PNGs by
/// `oracle/make-raw.py`; the PNG writer's unpremultiply is hardware dependent, so the PNGs are not the reference).
pub const RAW: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../setup/work/2026-11-04-panel-rust/oracle/raw");

/// How many bytes of the picture differ from Qt's (0 = byte-equal); a different size counts as all bytes.
pub fn qt_diff(p: &serde_json::Value, scale: &str, svg: &str) -> usize {
    let id = p["id"].as_str().expect("id");
    let entry = &p["scales"][scale];
    let (w, h) = (entry["px"][0].as_u64().expect("w") as usize, entry["px"][1].as_u64().expect("h") as usize);
    let want = std::fs::read(PathBuf::from(RAW).join(format!("{id}@{scale}.argb32p"))).unwrap_or_else(|e| panic!("{id}@{scale}: {e}"));
    let ss = &p["rule"]["sourceSize"][scale];
    let source = (ss[0].as_i64().expect("sw") as i32, ss[1].as_i64().expect("sh") as i32);
    let logical = (p["w"].as_f64().expect("w") / 1.4, p["h"].as_f64().expect("h") / 1.4);
    let opacity = p["opacity"].as_f64().unwrap_or(1.0);
    let dpr: f64 = scale.parse().expect("dpr");
    let Ok(got) = sky_panel::render::vector::render_picture(svg.as_bytes(), source, logical, dpr, opacity) else { return w * h * 4 };
    if (got.width() as usize, got.height() as usize) != (w, h) || want.len() != w * h * 4 {
        return w * h * 4;
    }
    got.data().chunks(4).zip(want.chunks(4)).map(|(g, q)| usize::from(g[0] != q[2]) + usize::from(g[1] != q[1]) + usize::from(g[2] != q[0]) + usize::from(g[3] != q[3])).sum()
}
