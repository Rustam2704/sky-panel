//! Layout engine against the 0.5 oracle: the owner's `panel.json` (gpu re-inserted by the loader) on the 2057 px panel of the
//! 1.4 output and the 2880 px panel of the 1.0 output. Unchanged fixed slots must equal the historical table;
//! the workspace and stretch slots reflect the full-width strip (Qt's grid arithmetic lives in `src/layout/qgrid.rs`).
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::HashMap;
use std::path::Path;

use serde_json::Value as J;
use sky_panel::layout::{self, DockRow, Params, Picture, SlotKind, TrayWidths};
use sky_panel::settings::pyvalue::{self, Value};
use sky_panel::settings::{DesktopDirs, Env, FcFailure, FcMatch, effective, load_file};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const THEME: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop/theme.json");

struct NoFc;
impl FcMatch for NoFc {
    fn file_of(&self, _family: &str) -> Result<String, FcFailure> {
        Err(FcFailure::Other("not available".into()))
    }
}

fn tables() -> J {
    pyvalue::parse(&std::fs::read_to_string(format!("{FIXTURES}/geom-owner-tables.json")).expect("tables")).expect("json").to_serde()
}

/// kind -> natural picture of the oracle run (`sourceSize` of the Image, svg by file name).
fn pictures(rows: &[J]) -> HashMap<String, Picture> {
    let mut out = HashMap::new();
    for r in rows {
        let kind = r["kind"].as_str().expect("kind");
        if matches!(kind, "apple" | "power") {
            continue;
        }
        let Some(pic) = r["pic"].as_object() else { continue };
        let ss = pic["sourceSize"].as_str().expect("size");
        let (w, h) = ss.split_once('x').expect("WxH");
        let svg = pic["src"].as_str().expect("src").ends_with(".svg");
        out.insert(kind.to_string(), Picture { w: w.parse().expect("w"), h: h.parse().expect("h"), svg });
    }
    out
}

fn owner_items() -> Vec<sky_panel::settings::EffItem> {
    let env = Env { fc: &NoFc, cwd: Path::new("/").to_path_buf() };
    let cfg = load_file(Path::new(&format!("{FIXTURES}/panel-owner.json")), &env);
    let theme: Value = pyvalue::parse(&std::fs::read_to_string(THEME).expect("theme")).expect("theme json");
    effective(&cfg, &theme, &DesktopDirs { dirs: vec![] }).expect("effective")
}

fn run(which: &str) -> (layout::Layout, Vec<J>) {
    let t = tables();
    let rows = t[which]["rows"].as_array().expect("rows").clone();
    let window = t[which]["window_w"].as_f64().expect("w");
    (run_at(window), rows)
}

/// The owner panel at an arbitrary window width (no oracle: the engine is Qt's, see `src/layout/qgrid.rs`).
fn run_at(window: f64) -> layout::Layout {
    let t = tables();
    // natural sizes = sourceSize at scale 1.4 (at 1.0 the Image's sourceSize is the device size of the logical box)
    let pics = pictures(t["v14"]["rows"].as_array().expect("rows"));
    let pic = |k: &str| pics.get(k).copied();
    let fb = |_: &str| 0.0;
    let params = Params {
        window_width: window,
        trays: TrayWidths::default(),
        no_trays: false,
        dock_row: DockRow { count: 7, side: 44.0 },
        picture: &pic,
        fallback_width: &fb,
        strip_cells: 6,
        sni_icon_size: 44.0,
    };
    layout::layout(&owner_items(), &params)
}

fn kind_name(s: &layout::Slot) -> String {
    match &s.kind {
        SlotKind::Item(k) => k.clone(),
        SlotKind::Tray(p) => (*p).to_string(),
    }
}

/// Compare fixed slots outside the changed strip with the historical oracle. Returns the number of slots.
fn compare(which: &str) -> usize {
    let (lay, rows) = run(which);
    assert_eq!(lay.slots.len(), rows.len(), "slot count");
    for (i, (slot, row)) in lay.slots.iter().zip(&rows).enumerate() {
        let widget = row["widget"].as_str().expect("widget");
        let kind = row["kind"].as_str().expect("kind");
        let name = kind_name(slot);
        let ok_name = match name.as_str() {
            "spacer" => widget.ends_with("panelspacer"),
            "dock" => widget.ends_with("dock"),
            "kickoff" => widget.ends_with("kickoff"),
            n if n.starts_with("org.kde.plasma") => kind == n,
            n => kind == n,
        };
        assert!(ok_name, "{which} #{i}: ours {name}, oracle {kind} ({widget})");
        let (wx, ww) = (row["x"].as_f64().expect("x"), row["w"].as_f64().expect("w"));
        let id = if slot.stretch { "LAY-013/ITM-003" } else { "LAY-015" };
        // The old oracle predates the full-width workspace slot. Its two stretch slots
        // surrender 13 logical px; fixed items after the strip keep their positions.
        if !matches!(name.as_str(), "spacer" | "dock" | "workspace") {
            assert_eq!(slot.rect.x, wx, "{id} {which} #{i} {name}: x {} vs {wx}", slot.rect.x);
            assert!((slot.rect.w - ww).abs() < 1e-9, "{id} {which} #{i} {name}: w {} vs {ww}", slot.rect.w);
        }
    }
    lay.slots.len()
}

#[test]
fn unchanged_slots_equal_the_oracle_on_both_panels() {
    assert_eq!(compare("v14"), 21);
    assert_eq!(compare("v10"), 21);
}

/// Widths without an oracle: the same engine must keep the arithmetic consistent (growth branch of `calculateGeometries` when the
/// panel is wider than the preferred sizes, minimum branch when it is narrower than the minimum sizes).
#[test]
fn other_panel_widths_stay_consistent() {
    // wider than preferred (4000 px): spacer and dock share exactly what the 19 fixed cells and the gaps leave
    let wide = run_at(4000.0);
    let stretch: f64 = wide.slots.iter().filter(|s| s.stretch).map(|s| s.rect.w).sum();
    assert_eq!(stretch, 4000.0 - 16.0 - 1155.0 - 80.0);
    let last = wide.slots.last().expect("last");
    assert_eq!(last.rect.x + last.cell, layout::INSET + wide.grid_width);
    // narrower than the minimum sizes (900 px): everything sits at its minimum, the dock keeps its row width and the layout overflows
    let narrow = run_at(900.0);
    let dock = narrow.slots.iter().find(|s| s.key == "dock").expect("dock");
    let spacer = narrow.slots.iter().find(|s| s.key == "spacer").expect("spacer");
    assert_eq!((dock.rect.w, spacer.rect.w), (308.0, 1.0));
    let last = narrow.slots.last().expect("last");
    assert!(last.rect.x + last.cell > layout::INSET + narrow.grid_width);
}

#[test]
fn spacer_preferred_width_accounts_for_the_full_strip() {
    // The old oracle measured 238.714... and 1061.714...; adding 18/1.4 to
    // the workspace's fixed width reduces these spacer hints by that amount.
    for (which, want) in [("v14", 225.85714285714312), ("v10", 1048.8571428571431)] {
        let (lay, _) = run(which);
        let spacer = lay.slots.iter().find(|s| s.key == "spacer").expect("spacer");
        assert!((spacer.hint - want).abs() < 1e-9, "LAY-013 {which}: preferred {} vs {want}", spacer.hint);
    }
}

#[test]
fn total_of_the_free_width_accounts_for_the_full_strip() {
    // spacer + dock together are 13 px narrower than the old oracle's 819 and 1642; the last cell (power) still ends on
    // the right edge of the grid
    for (which, want) in [("v14", 806.0), ("v10", 1629.0)] {
        let (lay, _) = run(which);
        let total: f64 = lay.slots.iter().filter(|s| s.stretch).map(|s| s.rect.w).sum();
        assert_eq!(total, want, "{which}");
        let last = lay.slots.last().expect("last");
        assert_eq!(last.cell, 41.0);
        assert_eq!(last.rect.x + last.cell, layout::INSET + lay.grid_width, "{which}");
    }
}

/// Picture / glyph rectangles against the oracle (LAY-007, LAY-008): size, x and y exact (0 px). Qt's `anchors.centerIn` uses
/// `qRound(parent / 2) - qRound(item / 2) + offset` (qquickanchors.cpp), translated in `layout.rs::finish_slot`.
#[test]
fn pictures_against_the_oracle() {
    for which in ["v14", "v10"] {
        pictures_of(which);
    }
}

fn pictures_of(which: &str) {
    let (lay, rows) = run(which);
    let mut worst_x = 0.0f64;
    let mut checked = 0;
    for (slot, row) in lay.slots.iter().zip(&rows) {
        let Some(p) = row["pic"].as_object() else { continue };
        let got = slot.picture.or(slot.glyph);
        let name = kind_name(slot);
        let got = got.unwrap_or_else(|| panic!("{name}: no picture rect"));
        let (wx, wy, ww, wh) = (p["x"].as_f64().expect("x"), p["y"].as_f64().expect("y"), p["w"].as_f64().expect("w"), p["h"].as_f64().expect("h"));
        if name == "power" {
            // the 64 px drawing instead of the oracle's 48 px one (`items::power`): a px(60) box whose right edge stands px(3) left
            // of the oracle's px(65) box, so the disc keeps its size and place; centred like every glyph
            let side = 60.0 / 1.4;
            assert!((got.w - side).abs() < 1e-9 && (got.h - side).abs() < 1e-9, "power: size {}x{}", got.w, got.h);
            assert!((got.x + got.w - (wx + ww - 3.0 / 1.4)).abs() < 1e-9, "{which} power: right edge {} vs oracle {}", got.x + got.w, wx + ww);
            let centre = slot.rect.y + layout::qgrid::q_round(slot.rect.h / 2.0) - layout::qgrid::q_round(got.h / 2.0);
            assert!((got.y - centre).abs() < 1e-9, "{which} power: y {} vs {centre}", got.y);
            checked += 1;
            continue;
        }
        assert!((got.w - ww).abs() < 1e-9 && (got.h - wh).abs() < 1e-9, "{name}: size {}x{} vs {ww}x{wh}", got.w, got.h);
        if name == "apple" {
            let centre = slot.rect.y + layout::qgrid::q_round(slot.rect.h / 2.0) - layout::qgrid::q_round(got.h / 2.0);
            assert!((got.y - centre).abs() < 1e-9, "apple box is centred before its visible pixels are aligned");
        } else {
            assert!((got.y - wy).abs() < 1e-9, "LAY-008 {which} {name}: y {} vs {wy}", got.y);
        }
        worst_x = worst_x.max((got.x - wx).abs());
        assert!((got.x - wx).abs() < 1e-9, "LAY-008 {which} {name}: x {} vs {wx}", got.x);
        println!("{name:<10} picture x {:8.3} (oracle {wx:8.3})", got.x);
        checked += 1;
    }
    println!("pictures checked {checked}, worst |dx| {worst_x:.3}");
    assert!(checked >= 14);
    assert!(worst_x < 1e-9, "LAY-008 worst x {worst_x}");
}

/// Workspace strip areas, kickoff blank slot and the stock tray slots of the oracle (mouse areas of the 0.5 table).
#[test]
fn strip_cells_and_blank_slots() {
    let (lay, rows) = run("v14");
    let ws = lay.slots.iter().find(|s| s.key == "workspace").expect("workspace");
    // The old six-pixel separation is now represented by the cell geometry itself.
    let first = ws.cells[0];
    assert_eq!((first.y, first.h), (4.0, 39.0));
    assert!(first.x >= ws.rect.x && ws.cells[5].right() <= ws.rect.right());
    assert!((first.w - (472.0 / 1.4 - 5.0 * layout::STRIP_CELL_GAP) / 6.0).abs() < 1e-9);
    assert_eq!(ws.cells.len(), 6);
    let widths: Vec<f64> = ws.cells.iter().map(|c| c.w).collect();
    assert!(widths.iter().all(|w| (*w - first.w).abs() < 1e-9));
    assert!((widths.iter().sum::<f64>() + 5.0 * layout::STRIP_CELL_GAP - 472.0 / 1.4).abs() < 1e-9);
    for pair in ws.cells.windows(2) {
        assert!((pair[1].x - pair[0].right() - layout::STRIP_CELL_GAP).abs() < 1e-9);
    }
    assert!((first.x - ws.rect.x - (ws.rect.right() - ws.cells[5].right())).abs() < 1e-9);
    // kickoff blank slot (rule K): 39 x 39 at (57, 4); its hit rect is the slot
    let kick = lay.slots.iter().find(|s| s.key == "kickoff").expect("kickoff");
    assert_eq!((kick.rect.x, kick.rect.w, kick.hit), (57.0, 39.0, Some(kick.rect)));
    // dock: seven 44 x 44 areas at y = 2, right-aligned (oracle 615..879 step 44 on the 1.4 panel at slot x 334)
    let dock = lay.slots.iter().find(|s| s.key == "dock").expect("dock");
    assert_eq!(dock.cells.len(), 7);
    assert!(dock.cells.iter().all(|c| c.w == 44.0 && c.h == 44.0 && c.y == 2.0));
    assert_eq!(dock.cells[6].right(), dock.rect.right());
    // stock tray slots in the 0.5 order: network 26, battery 4, volume 26
    let trays: Vec<f64> = lay.slots.iter().filter(|s| matches!(s.kind, SlotKind::Tray(_))).map(|s| s.rect.w).collect();
    assert_eq!(trays, [26.0, 4.0, 26.0]);
    assert_eq!(rows.len(), lay.slots.len());
}

#[test]
fn strip_areas_match_digits_and_drag_frames_at_both_scales() {
    let lay = run_at(2058.0);
    let index = lay.slots.iter().position(|s| s.key == "workspace").expect("strip");
    let slot = &lay.slots[index];
    for dpr in [1.0, 1.4] {
        let rows = sky_panel::data::strip_files::rows(&slot.cells, (0, 0));
        for (i, (cell, row)) in slot.cells.iter().zip(&rows).enumerate() {
            let digit = cell.x + cell.w / 2.0;
            let frame_centre = row.x + row.w / 2.0;
            assert!((digit - frame_centre).abs() * dpr <= 0.5, "digit {i}: frame centre {frame_centre}, digit {digit}");
            assert_eq!((row.x, row.y, row.w, row.h), (cell.x, cell.y, cell.w, cell.h));
            assert!(cell.x >= slot.rect.x - 1e-9 && cell.right() <= slot.rect.right() + 1e-9);
            if i > 0 { assert!((cell.x - slot.cells[i - 1].right() - layout::STRIP_CELL_GAP).abs() < 1e-9); }
        }
    }
    assert!(slot.cells[0].x >= lay.slots[index - 1].rect.right());
    assert!(slot.cells[5].right() <= lay.slots[index + 1].rect.x);
}

/// Rules without an owner-config oracle (no gap / launcher items on the owner's panel): the original's expressions.
#[test]
fn own_item_widths_follow_the_indicator_expressions() {
    use sky_panel::settings::EffItem;
    let item = |kind: &str, key: &str, gap: i64, scale: f64, width: Option<i64>| EffItem {
        sni_id: None,
        kind: kind.into(),
        visible: true,
        gap,
        scale,
        key: key.into(),
        tray: None,
        width,
        app: None,
        icon: None,
        click: None,
        period: None,
        by_screen: false,
        force_close: false,
        week_numbers: true,
        menu_icons: Default::default(),
    };
    let none = |_: &str| None;
    let fb = |_: &str| 0.0;
    let params = Params { window_width: 800.0, trays: TrayWidths::default(), no_trays: true, dock_row: DockRow { count: 0, side: 44.0 }, picture: &none, fallback_width: &fb, strip_cells: 6, sni_icon_size: 44.0 };
    let lay = layout::layout(&[item("gap", "g", 0, 1.0, Some(30)), item("launcher", "l", 12, 1.0, None), item("launcher", "m", 12, 1.5, None)], &params);
    assert_eq!(lay.slots[0].hint, 30.0 / 1.4);
    // launcher: px(44)/1.4 + (12 - 7)/1.4, the icon px(40)/1.4 centred (+ the gap term)
    assert_eq!(lay.slots[1].hint, 44.0 / 1.4 + 5.0 / 1.4);
    assert_eq!(lay.slots[1].glyph.map(|g| g.w), Some(40.0 / 1.4));
    // scale 1.5: px(44) = round(66) = 66, px(40) = 60
    assert_eq!(lay.slots[2].hint, 66.0 / 1.4 + 5.0 / 1.4);
    assert_eq!(lay.slots[2].glyph.map(|g| g.w), Some(60.0 / 1.4));
}

// ---- parity ids proven by this file (step 1.3a/1.6; the reviewer greps `parity: <ID>`) ----
// parity: IND-004
// parity: IND-006
// parity: ITM-002
// parity: LAY-001
// parity: LAY-002
// parity: LAY-007
// parity: LAY-008
// parity: LAY-013
// parity: ITM-003
// parity: LAY-014
// parity: LAY-015
// parity: LAY-016
// parity: LAY-018
// parity: LAY-021
// parity: LAY-022
// parity: PJS-004
