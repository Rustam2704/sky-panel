//! The launcher oracle of step 2.R2 (`oracle/launchers/<dpr>/<n>-<app>.{json,rgb}`, made by tests/panel_rust_bench/lib/make-launcher-oracle.py from
//! the ORIGINAL plasmashell panel of a `pixels` bench run): its own facts (Kirigami.Icon item, node origin, window, `Icon=`) and the crop of its
//! screenshot. Shared by tests/launcher_oracle.rs and tests/items_static_oracle.rs.
#![allow(clippy::expect_used, clippy::unwrap_used)]
#![allow(dead_code)]

use std::path::PathBuf;

use serde_json::Value;
use sky_panel::items::clock::Placed;
use sky_panel::items::launcher;
use sky_panel::layout::Rect as LRect;
use sky_panel::render::icons::IconThemes;
use sky_panel::render::vector::gpu::View;

pub const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../work/2026-11-04-panel-rust/oracle/launchers");
/// The icon theme of the bench profile's kdeglobals (the owner's: `Sky-Dark-Icons`, inheriting Papirus-Dark).
pub const THEME: &str = "Sky-Dark-Icons";

/// `(x0, y0, x1, y1)`
pub type Rect4 = (i32, i32, i32, i32);

pub struct Case {
    pub id: String,
    pub app: String,
    /// `Icon=` of the desktop file, read by the oracle generator in Python ("" = no desktop file / no Icon=)
    pub icon: String,
    pub dpr: f64,
    pub logical: (u32, u32),
    pub device: (u32, u32),
    pub size: (f64, f64),
    pub origin: (f64, f64),
    pub opacity: f64,
    pub crop: (i32, i32, i32, i32),
    /// RGB of the original's screenshot, `crop` rectangle (premultiplied colour over the black bar)
    pub rgb: Vec<u8>,
}

fn f2(v: &Value) -> (f64, f64) {
    (v[0].as_f64().expect("a"), v[1].as_f64().expect("b"))
}

fn u2(v: &Value) -> (u32, u32) {
    (v[0].as_u64().expect("a") as u32, v[1].as_u64().expect("b") as u32)
}

/// Every case of the oracle directory, sorted by dpr then index.
pub fn cases() -> Vec<Case> {
    let mut out = Vec::new();
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(DIR).expect("oracle/launchers").map(|e| e.expect("entry").path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    for d in dirs {
        let mut files: Vec<PathBuf> = std::fs::read_dir(&d).expect("dir").map(|e| e.expect("entry").path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
        files.sort_by_key(|p| p.file_stem().and_then(|s| s.to_str()).and_then(|s| s.split('-').next()).and_then(|n| n.parse::<u32>().ok()).unwrap_or(0));
        for f in files {
            let meta: Value = serde_json::from_str(&std::fs::read_to_string(&f).expect("json")).expect("parse");
            let rgb = std::fs::read(f.with_extension("rgb")).expect("rgb");
            let c = &meta["crop"];
            let crop = (c[0].as_i64().expect("x0") as i32, c[1].as_i64().expect("y0") as i32, c[2].as_i64().expect("x1") as i32, c[3].as_i64().expect("y1") as i32);
            out.push(Case {
                id: format!("{}@{}", f.file_stem().expect("stem").to_string_lossy(), meta["dpr"].as_f64().expect("dpr")),
                app: meta["app"].as_str().expect("app").to_string(),
                icon: meta["icon"].as_str().expect("icon").to_string(),
                dpr: meta["dpr"].as_f64().expect("dpr"),
                logical: u2(&meta["window"]["logical"]),
                device: u2(&meta["window"]["device"]),
                size: f2(&meta["size"]),
                origin: f2(&meta["origin"]),
                opacity: meta["opacity"].as_f64().expect("opacity"),
                crop,
                rgb,
            });
            assert_eq!(out.last().map(|c| c.rgb.len()), Some(((crop.2 - crop.0) * (crop.3 - crop.1) * 3) as usize), "{f:?}: crop size");
        }
    }
    out
}

/// What the item draws for the case, over the black bar, as RGB of the case's crop rectangle; `None` when the item draws no icon.
/// Also the rectangle the icon covers.
pub fn item_crop(themes: &mut IconThemes, c: &Case) -> Option<(Rect4, Vec<u8>)> {
    let placed = Placed { picture: LRect { x: 0.0, y: 0.0, w: c.size.0, h: c.size.1 }, node: c.origin, view: Some(View::window(c.logical, c.device)) };
    let chain = vec![THEME.to_string()];
    let name = c.icon.as_str();
    let (bounds, pixmap) = launcher::icon_picture(themes, &chain, name, &placed, c.dpr)?;
    let pixmap = if c.opacity < 1.0 { sky_panel::render::vector::fade(&pixmap, c.opacity) } else { pixmap };
    let (cw, ch) = ((c.crop.2 - c.crop.0) as usize, (c.crop.3 - c.crop.1) as usize);
    let mut rgb = vec![0u8; cw * ch * 3];
    for y in 0..pixmap.height() as i32 {
        for x in 0..pixmap.width() as i32 {
            let (px, py) = (bounds.x0 + x, bounds.y0 + y);
            if px < c.crop.0 || px >= c.crop.2 || py < c.crop.1 || py >= c.crop.3 {
                continue;
            }
            let p = pixmap.pixels()[(y as u32 * pixmap.width() + x as u32) as usize];
            let at = ((py - c.crop.1) as usize * cw + (px - c.crop.0) as usize) * 3;
            rgb[at..at + 3].copy_from_slice(&[p.red(), p.green(), p.blue()]);
        }
    }
    Some(((bounds.x0, bounds.y0, bounds.x1, bounds.y1), rgb))
}

/// Number of bytes that differ between the item's crop and the original's, and the bounding box of the differing pixels.
pub fn compare(c: &Case, got: &[u8]) -> (usize, Option<(i32, i32, i32, i32)>) {
    let cw = (c.crop.2 - c.crop.0) as usize;
    let (mut n, mut bb) = (0usize, None::<(i32, i32, i32, i32)>);
    for (i, (a, b)) in got.chunks(3).zip(c.rgb.chunks(3)).enumerate() {
        if a != b {
            n += a.iter().zip(b).filter(|(x, y)| x != y).count();
            let (x, y) = ((i % cw) as i32, (i / cw) as i32);
            bb = Some(bb.map_or((x, y, x + 1, y + 1), |b| (b.0.min(x), b.1.min(y), b.2.max(x + 1), b.3.max(y + 1))));
        }
    }
    (n, bb)
}
