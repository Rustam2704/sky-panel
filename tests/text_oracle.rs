//! Text against the 0.6 Qt references (`oracle/pictures`, Qt 6.12 software scene graph): the fallback command text (Diablo 18 pt)
//! and the workspace strip digits (Diablo 22.5 pt, tnum) in the four strip states (occupied, empty, active and urgent are bold).
//! The text pixels are FreeType driven like `QFontEngineFT` (`src/render/text/ft.rs`). Numbers go to `oracle/text-bench.md`.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;

mod common;
use common::{diff, load};

use sky_panel::render::text::ft::HintStyle;
use sky_panel::render::text::{Raster, TextEngine, TextStyle};
use tiny_skia::Pixmap;

const DIABLO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/Diablo.ttf");
const CYR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/DiabloCyr.ttf");

fn engine() -> TextEngine {
    TextEngine::new(&[Path::new(DIABLO), Path::new(CYR)]).expect("fonts")
}

fn style(size_px: f32, colour: [u8; 4], tnum: bool, bold: bool, dpr: f64, opacity: f64) -> TextStyle {
    TextStyle { family: "Diablo".into(), size_px, colour, tabular_figures: tnum, bold, dpr, opacity }
}

/// The oracle run (`render-qtsvg.sh`, P62 fix) has the owner's fontconfig (system `conf.d` + `~/.config/fontconfig`): Diablo gets
/// `hintstyle 1` (slight), `antialias`, `autohint false`, no `rgba`. The engine reads that through `FcFontMatch` like Qt: slight
/// hinting at DPR 1.0, none at DPR 1.4 (`isDprScaling`).
#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
fn oracle_hint_styles_come_from_fontconfig() {
    let mut e = engine();
    let a = e.engine_settings(&style(24.0, [0; 4], false, false, 1.0, 1.0)).expect("Diablo is loaded");
    assert_eq!(a.hint, HintStyle::Light, "fc-match -v Diablo says hintstyle 1; is the owner's fontconfig what this test runs under?");
    assert!(a.antialias && !a.force_autohint);
    assert_eq!(a.format, sky_panel::render::text::fc::GlyphFormat::A8);
    let b = e.engine_settings(&style(24.0, [0; 4], false, false, 1.4, 1.0)).expect("Diablo is loaded");
    assert_eq!(b.hint, HintStyle::None);
    assert!(b.antialias);
}

/// (picture, text, dpr)
const COMMAND_CASES: [(&str, &str, f64); 4] = [
    ("dpr1.0/command/fallback-cmd-output.png", "hello 42", 1.0),
    ("dpr1.4/command/fallback-cmd-output.png", "hello 42", 1.4),
    ("dpr1.0/command/fallback-text-88.png", "88", 1.0),
    ("dpr1.4/command/fallback-text-88.png", "88", 1.4),
];

/// The oracle's wrapper `Item { width: ceil(implicitWidth) + 2; height: ceil(implicitHeight) + 2 }` with the Text at (1, 1).
fn render_command(e: &mut TextEngine, text: &str, dpr: f64, raster: Raster) -> Pixmap {
    let st = style(24.0, [0x48, 0xda, 0xf9, 255], false, false, dpr, 1.0);
    let run = e.shape(text, &st);
    let (w, h) = (run.width.ceil() + 2.0, run.height.ceil() + 2.0);
    let mut pm = Pixmap::new((w * dpr).round() as u32, (h * dpr).round() as u32).expect("pixmap");
    e.draw(&mut pm, &run, &st, 1.0, 1.0, raster);
    pm
}

#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
fn command_fallback_text_matches_the_qt_pictures() {
    let mut e = engine();
    assert_eq!(e.families(), ["Diablo", "Diablo Cyr"]);
    for (rel, text, dpr) in COMMAND_CASES {
        let want = load(rel);
        let pm = render_command(&mut e, text, dpr, Raster::Freetype);
        assert_eq!((pm.width(), pm.height()), (want.width(), want.height()), "size {rel}");
        assert_bit_equal(&pm, &want, rel);
    }
}

/// Every byte of the premultiplied pixmap equals the Qt picture (all four channels: the black "active" digits differ only in alpha).
fn assert_bit_equal(got: &Pixmap, want: &Pixmap, what: &str) {
    let raw = diff(got, want, false).expect("same size");
    let blur = diff(got, want, true).expect("same size");
    let worst = got.data().iter().zip(want.data()).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
    println!("TEXT {what}: raw mae {:.3} max {} bad {:.4}; blur mae {:.3}; worst byte {worst}", raw.mae, raw.max, raw.bad, blur.mae);
    assert_eq!(worst, 0, "{what}: not bit-equal with the Qt picture (text rows G2-192..198 / D-1.6-1)");
}

/// The strip: six cells `[82 x 5, 62]` reference px / 1.4, each digit's Text at `x = 32 / 1.4 - implicitWidth / 2` of its cell and
/// `anchors.verticalCenter` of the 39 px slot (QQuickAnchors: `qRound(39 / 2) - qRound(height / 2)`), Diablo 22.5 pt (30 logical px)
/// with `tnum`, bold for the active and urgent states.
fn render_strip(e: &mut TextEngine, colour: [u8; 4], opacity: f64, bold: bool, dpr: f64, raster: Raster) -> Pixmap {
    let cells = [82.0f64, 82.0, 82.0, 82.0, 82.0, 62.0];
    let total: f64 = (82.0 * 5.0 + 62.0) / 1.4;
    let mut pm = Pixmap::new((total * dpr).round() as u32, (39.0 * dpr).round() as u32).expect("pixmap");
    let st = style(30.0, colour, true, bold, dpr, opacity);
    let mut x = 0.0f64;
    for (i, c) in cells.iter().enumerate() {
        let run = e.shape(&(i + 1).to_string(), &st);
        let lx = 32.0 / 1.4 - run.width / 2.0;
        let ly = qgrid_round(39.0 / 2.0) - qgrid_round(run.height / 2.0);
        // the scene graph keeps every item offset in a float QMatrix4x4 (QSGTransformNode): cell x and label x are rounded to f32
        let origin = f64::from(x as f32) + f64::from(lx as f32);
        e.draw(&mut pm, &run, &st, origin, ly, raster);
        x += c / 1.4;
    }
    pm
}

/// `qRound` of QQuickAnchors (half away from zero) for positive values.
fn qgrid_round(v: f64) -> f64 {
    (v + 0.5).floor()
}

/// (state, colour, bold, opacity)
const STRIP_STATES: [(&str, [u8; 4], bool, f64); 4] = [
    ("occupied", [0xc6, 0xd0, 0xd9, 255], false, 0.62),
    ("empty", [0x3f, 0x4a, 0x52, 255], false, 0.62),
    ("active", [0x00, 0x00, 0x00, 255], true, 1.0),
    ("urgent", [0x0d, 0x8e, 0xcb, 255], true, 0.62),
];

#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
fn strip_digits_match_the_qt_pictures() {
    let mut e = engine();
    for dpr in [1.0, 1.4] {
        for (state, colour, bold, opacity) in STRIP_STATES {
            let dir = if dpr == 1.0 { "dpr1.0" } else { "dpr1.4" };
            let want = load(&format!("{dir}/strip/digits-{state}.png"));
            let pm = render_strip(&mut e, colour, opacity, bold, dpr, Raster::Freetype);
            assert_eq!((pm.width(), pm.height()), (want.width(), want.height()), "{state} {dir}");
            assert_bit_equal(&pm, &want, &format!("strip {state} {dir}"));
        }
    }
}

#[test]
fn cost_of_the_two_rasters() {
    let mut e = engine();
    let st = style(24.0, [0x48, 0xda, 0xf9, 255], false, false, 1.4, 1.0);
    let run = e.shape("hello 42", &st);
    for raster in [Raster::Freetype, Raster::Outline] {
        let mut pm = Pixmap::new(141, 38).expect("pixmap");
        let t = std::time::Instant::now();
        for _ in 0..200 {
            e.draw(&mut pm, &run, &st, 1.0, 1.0, raster);
        }
        println!("COST {raster:?}: {:.1} us per draw of \"hello 42\" at 1.4", t.elapsed().as_secs_f64() * 1e6 / 200.0);
    }
}

// parity: G2-225
// parity: G2-226
// parity: G2-227

