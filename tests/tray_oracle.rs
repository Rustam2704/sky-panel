//! Hidden-tray button (step 1.3b) against the 0.13 mockup: the slot rectangle of `rects-used.json`, every other slot unchanged,
//! empty tray = no glyph pixels, non-empty tray = the chevron of `closed.png` / `open.png`.
//!
//! The mockup is composed by `oracle/tray-mockup/compose.py` (Pillow, 4x supersampled line, Lanczos). The fixtures
//! `tests/fixtures/tray-{closed,open}-crop.png` are crops of its two pictures, device x 74..140, y 0..66 of the 2880 px wide
//! picture (scale 1.4): rows 0..66 are the panel, the popup starts below.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;

use serde_json::Value as J;
use sky_panel::items::{Item, StaticCx};
use sky_panel::layout::{self, DockRow, Params, Picture, TrayWidths};
use sky_panel::render::frame::IRect;
use sky_panel::settings::pyvalue::{self, Value};
use sky_panel::settings::{DesktopDirs, Env, FcFailure, FcMatch, effective, load_file};
use sky_panel::theme::Rgb;
use sky_panel::items::tray::{TrayButton, TrayEntry, TrayEvent};
use tiny_skia::{Color, Pixmap};

mod common;
use common::diff;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const THEME: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop/theme.json");
const RECTS: &str = concat!(env!("SKY_SAMPLES"), "/2026-11-04-panel-rust/oracle/tray-mockup/rects-used.json");

struct NoFc;
impl FcMatch for NoFc {
    fn file_of(&self, _family: &str) -> Result<String, FcFailure> {
        Err(FcFailure::Other("not available".into()))
    }
}

fn json(path: &str) -> J {
    pyvalue::parse(&std::fs::read_to_string(path).expect("read")).expect("json").to_serde()
}

fn layout_at(window: f64) -> layout::Layout {
    let t = json(&format!("{FIXTURES}/geom-owner-tables.json"));
    let mut pics = std::collections::HashMap::new();
    for r in t["v14"]["rows"].as_array().expect("rows") {
        let kind = r["kind"].as_str().expect("kind");
        let (Some(pic), false) = (r["pic"].as_object(), matches!(kind, "apple" | "power")) else { continue };
        let (w, h) = pic["sourceSize"].as_str().expect("size").split_once('x').expect("WxH");
        pics.insert(kind.to_string(), Picture { w: w.parse().expect("w"), h: h.parse().expect("h"), svg: pic["src"].as_str().expect("src").ends_with(".svg") });
    }
    let pic = |k: &str| pics.get(k).copied();
    let fb = |_: &str| 0.0;
    let params = Params { window_width: window, trays: TrayWidths::default(), no_trays: false, dock_row: DockRow { count: 7, side: 44.0 }, picture: &pic, fallback_width: &fb, strip_cells: 6, sni_icon_size: 44.0 };
    let env = Env { fc: &NoFc, cwd: Path::new("/").to_path_buf() };
    let cfg = load_file(Path::new(&format!("{FIXTURES}/panel-owner.json")), &env);
    let theme: Value = pyvalue::parse(&std::fs::read_to_string(THEME).expect("theme")).expect("theme json");
    layout::layout(&effective(&cfg, &theme, &DesktopDirs { dirs: vec![] }).expect("effective"), &params)
}

fn entry() -> TrayEntry {
    TrayEntry { id: "Steam".into(), service: ":1.7/StatusNotifierItem".into(), title: "Steam".into() }
}

// parity: LAY-017 parity: PJS-005
#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
fn tray_slot_rect_is_the_mockups_and_no_other_slot_moved() {
    let rects = json(RECTS);
    let lay = layout_at(2057.0);
    let t = lay.tray_button().expect("kickoff slot");
    let m = &rects["tray-button"];
    let (mx, my, mw, mh) = (m["x"].as_f64().unwrap(), m["y"].as_f64().unwrap(), m["w"].as_f64().unwrap(), m["h"].as_f64().unwrap());
    // the mockup rounds the box to 2 decimals (34.29); the layout carries 48 / 1.4
    assert_eq!((t.picture.x, t.picture.y), (mx, my));
    assert!((t.picture.w - mw).abs() < 0.005 && (t.picture.h - mh).abs() < 0.005, "{:?} vs {mw}x{mh}", t.picture);
    assert_eq!((t.slot.x, t.slot.y, t.slot.w, t.slot.h), (57.0, 4.0, 39.0, 39.0), "the kickoff slot is the 0.5 slot 1");
    let u = &rects["tray-underline"];
    assert_eq!(t.slot.y + t.slot.h, u["bottom"].as_f64().unwrap());
    // the 2880 panel (scale 1.0) has the same slot x
    let wide = layout_at(2880.0).tray_button().expect("kickoff slot");
    assert_eq!((wide.slot.x, wide.slot.w), (57.0, 39.0));
    // every other slot of the owner panel keeps the x of the 0.5 oracle: layout_owner.rs asserts all 21 at 0 px with this very
    // engine; here the other measured rects of the mockup are checked once more against the engine's pictures
    for (name, kind) in [("telegram", "telegram"), ("cpu", "cpu"), ("battery", "battery"), ("clock", "clock")] {
        let slot = lay.slots.iter().find(|s| s.key == kind).expect("slot");
        let pic = slot.picture.expect("picture");
        let mr = &rects[name];
        assert!((pic.x - mr["x"].as_f64().unwrap()).abs() < 0.01, "{name}: {} vs {}", pic.x, mr["x"]);
    }
}

fn glyph_pixels(c: &Pixmap, area: IRect) -> usize {
    let mut n = 0;
    for y in area.y0..area.y1 {
        for x in area.x0..area.x1 {
            let p = c.pixel(x as u32, y as u32).expect("px");
            if p.alpha() > 0 && (p.red() | p.green() | p.blue()) > 0 {
                n += 1;
            }
        }
    }
    n
}

fn black_panel() -> Pixmap {
    let mut c = Pixmap::new(2880, 66).expect("canvas");
    c.fill(Color::from_rgba8(0, 0, 0, 255));
    c
}

fn button(dpr: f64) -> TrayButton {
    let lay = layout_at(2057.0);
    let mut b = TrayButton::new(lay.tray_button().expect("slot"), dpr, Rgb(0xc6, 0xd0, 0xd9));
    let mut scratch = Pixmap::new(8, 8).expect("scratch");
    b.paint_static(&mut StaticCx { layer: &mut scratch, dpr, text: None });
    b
}

// parity: PJS-005 (empty tray)
#[test]
fn empty_tray_draws_no_glyph_pixels_and_keeps_the_slot() {
    let mut b = button(1.4);
    let mut canvas = black_panel();
    b.paint_dynamic(&mut canvas, IRect::full((2880, 66)));
    assert_eq!(glyph_pixels(&canvas, IRect::new(0, 0, 2880, 66)), 0);
    assert_eq!(b.hit(), None);
    // open state without icons: still nothing (the popup never opens empty)
    assert_eq!(b.set_open(true), None);
    b.paint_dynamic(&mut canvas, IRect::full((2880, 66)));
    assert_eq!(glyph_pixels(&canvas, IRect::new(0, 0, 2880, 66)), 0);
    // the slot is still reserved: 39 x 39 at x 57
    assert_eq!(layout_at(2057.0).tray_button().expect("slot").slot.w, 39.0);
}

fn crop(c: &Pixmap) -> Pixmap {
    c.clone_rect(tiny_skia::IntRect::from_xywh(74, 0, 66, 66).expect("rect")).expect("crop")
}

fn load(name: &str) -> Pixmap {
    Pixmap::load_png(format!("{FIXTURES}/{name}")).expect("png")
}

/// Chevron / underline against the mockup: composite over black, (1 2 1) blur both (`common::diff`, the 0.6 method), per-channel
/// difference. Calibrated numbers (tiny-skia AA vs Pillow 4x supersample + Lanczos) are printed by `-- --nocapture` and the
/// thresholds below are 1.5x the measured values.
// measured 0.29 / 28 / 0 (open) and 0.18 / 17 / 0 (closed)
const MAE_MAX: f64 = 0.45;
const MAX_DELTA: u8 = 42;
const BAD_MAX: f64 = 0.0;

// parity: PJS-005 (non-empty tray: chevron, dim 0.62) parity: LAY-017
#[test]
fn chevron_at_rest_matches_closed_png() {
    let mut b = button(1.4);
    assert!(b.apply(TrayEvent::Added(entry())).damage.is_some());
    let mut canvas = black_panel();
    b.paint_dynamic(&mut canvas, IRect::full((2880, 66)));
    let d = diff(&crop(&canvas), &load("tray-closed-crop.png"), true).expect("same size");
    eprintln!("closed: mae {:.4} max {} bad {:.5}", d.mae, d.max, d.bad);
    assert!(d.mae <= MAE_MAX && d.max <= MAX_DELTA && d.bad <= BAD_MAX, "mae {} max {} bad {}", d.mae, d.max, d.bad);
    assert!(glyph_pixels(&canvas, b.picture_px()) > 20);
    // nothing outside the picture box was touched
    let all = glyph_pixels(&canvas, IRect::new(0, 0, 2880, 66));
    assert_eq!(all, glyph_pixels(&canvas, b.picture_px()));
}

// parity: PJS-005 (open: lit 1.0 + underline #39a3da, 4 device px)
// The mockup has the underline in the slot's last rows (56..60), where Plasma drew it. Owner 25.12: it lay over the foot of a
// picture as high as the slot, so it is the bar's last rows now (62..66); the mockup still says what the lit chevron looks like.
#[test]
fn open_state_matches_open_png_above_the_underline() {
    let mut b = button(1.4);
    b.apply(TrayEvent::Added(entry()));
    assert!(b.set_open(true).is_some());
    let mut canvas = black_panel();
    b.paint_dynamic(&mut canvas, IRect::full((2880, 66)));
    let chevron = |p: &Pixmap| p.clone_rect(tiny_skia::IntRect::from_xywh(0, 0, 66, 55).expect("rect")).expect("rows above the underline");
    let d = diff(&chevron(&crop(&canvas)), &chevron(&load("tray-open-crop.png")), true).expect("same size");
    eprintln!("open: mae {:.4} max {} bad {:.5}", d.mae, d.max, d.bad);
    assert!(d.mae <= MAE_MAX && d.max <= MAX_DELTA && d.bad <= BAD_MAX, "mae {} max {} bad {}", d.mae, d.max, d.bad);
    // the underline: as wide as the mockup's (x 80..128), in the bar's last rows 62..66, #39a3da
    for (x, y) in [(80, 62), (100, 63), (127, 65)] {
        let p = canvas.pixel(x, y).expect("px");
        assert_eq!((p.red(), p.green(), p.blue()), (0x39, 0xa3, 0xda), "{x},{y}");
    }
    for (x, y) in [(100, 57), (100, 61), (79, 63), (128, 63)] {
        assert_ne!(canvas.pixel(x, y).expect("px").blue(), 0xda, "{x},{y} is outside the underline");
    }
}

#[test]
fn a_clipped_repaint_equals_the_full_one() {
    let mut b = button(1.4);
    b.apply(TrayEvent::Added(entry()));
    b.set_open(true);
    let mut full = black_panel();
    b.paint_dynamic(&mut full, IRect::full((2880, 66)));
    let mut piece = black_panel();
    let bounds = b.bounds();
    // repaint in two halves of the damage rectangle
    let mid = (bounds.x0 + bounds.x1) / 2;
    b.paint_dynamic(&mut piece, IRect::new(bounds.x0, bounds.y0, mid, bounds.y1));
    b.paint_dynamic(&mut piece, IRect::new(mid, bounds.y0, bounds.x1, bounds.y1));
    assert_eq!(full.data(), piece.data());
}
