//! Text against the 0.6 Qt references (`oracle/pictures`): the fallback command text (Diablo 18 pt) and the workspace strip
//! digits (Diablo 22.5 pt, tnum). Numbers go to `oracle/text-bench.md`.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;

mod common;
use common::{diff, load};

use sky_panel::render::text::{Raster, TextEngine, TextStyle};
use tiny_skia::Pixmap;

const DIABLO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../desktop/share/fonts/Diablo.ttf");
const CYR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../desktop/share/fonts/DiabloCyr.ttf");

fn engine() -> TextEngine {
    TextEngine::new(&[Path::new(DIABLO), Path::new(CYR)]).expect("fonts")
}

/// (picture, text, dpr, ceiling of the blurred mae for the swash raster = 1.5 x what was measured, see oracle/text-bench.md)
const COMMAND_CASES: [(&str, &str, f64, f64); 4] = [
    ("dpr1.0/command/fallback-cmd-output.png", "hello 42", 1.0, 2.8),
    ("dpr1.4/command/fallback-cmd-output.png", "hello 42", 1.4, 5.7),
    ("dpr1.0/command/fallback-text-88.png", "88", 1.0, 3.8),
    ("dpr1.4/command/fallback-text-88.png", "88", 1.4, 9.7),
];

#[test]
fn command_fallback_text_matches_the_qt_pictures() {
    let mut e = engine();
    assert_eq!(e.families(), ["Diablo", "Diablo Cyr"]);
    for (rel, text, dpr, ceiling) in COMMAND_CASES {
        let want = load(rel);
        let style = TextStyle { family: "Diablo".into(), size_px: 24.0, colour: [0x48, 0xda, 0xf9, 255], tabular_figures: false, dpr, rich: true };
        let run = e.shape(text, &style);
        let (w, h) = run.device_size(dpr);
        // sizes: exact, except "hello 42" at 1.4 where Qt's item is one device pixel wider (141, logical width not integral)
        assert_eq!(h, want.height(), "{rel}");
        assert!(w == want.width() || (w + 1 == want.width() && rel.contains("dpr1.4/command/fallback-cmd")), "{rel}: {w} vs {}", want.width());
        for raster in [Raster::Swash, Raster::Outline] {
            let mut pm = Pixmap::new(want.width(), want.height()).expect("pixmap");
            e.draw(&mut pm, &run, &style, 0.0, 0.0, raster);
            let d = diff(&pm, &want, true).expect("same size");
            println!("{rel} {raster:?}: blur mae {:.2} max {} bad {:.4}", d.mae, d.max, d.bad);
            if raster == Raster::Swash {
                assert!(d.mae <= ceiling, "{rel}: blur mae {}", d.mae);
            }
        }
    }
}

/// The strip: six cells `[82 x 5, 62]` reference px / 1.4, each digit centred at `32 ref px` of its cell, vertically centred
/// in the 39 px slot, Diablo 22.5 pt (30 logical px) with `tnum`.
fn render_strip(e: &mut TextEngine, colour: [u8; 4], opacity: f32, dpr: f64, raster: Raster) -> Pixmap {
    let cells = [82.0f64, 82.0, 82.0, 82.0, 82.0, 62.0];
    let total: f64 = cells.iter().sum::<f64>() / 1.4;
    let (w, h) = ((total * dpr).round() as u32, (39.0 * dpr).round() as u32);
    let mut pm = Pixmap::new(w, h).expect("pixmap");
    let style = TextStyle { family: "Diablo".into(), size_px: 30.0, colour, tabular_figures: true, dpr, rich: false };
    let mut x = 0.0f64;
    for (i, c) in cells.iter().enumerate() {
        let run = e.shape(&(i + 1).to_string(), &style);
        let lx = x + 32.0 / 1.4 - f64::from(run.width) / 2.0;
        let ly = ((39.0 - f64::from(run.height)) / 2.0).ceil();
        e.draw(&mut pm, &run, &style, (lx * dpr) as f32, (ly * dpr) as f32, raster);
        x += c / 1.4;
    }
    let _ = opacity;
    pm
}

/// (state, colour, dpr, picture dir, ceiling of the blurred mae for the swash raster)
const STRIP_CASES: [(&str, [u8; 4], f64, &str, f64); 4] = [
    ("occupied", [0xc6, 0xd0, 0xd9, 255], 1.0, "dpr1.0", 1.7),
    ("occupied", [0xc6, 0xd0, 0xd9, 255], 1.4, "dpr1.4", 0.4),
    ("empty", [0x3f, 0x4a, 0x52, 255], 1.0, "dpr1.0", 0.6),
    ("empty", [0x3f, 0x4a, 0x52, 255], 1.4, "dpr1.4", 0.2),
];

/// Non-bold strip states (occupied, empty): the bold ones (active, urgent) need synthetic emboldening, not done in 1.6.
#[test]
fn strip_digits_match_the_qt_pictures() {
    let mut e = engine();
    for (state, colour, dpr, dir, ceiling) in STRIP_CASES {
        let want = load(&format!("{dir}/strip/digits-{state}.png"));
        for raster in [Raster::Swash, Raster::Outline] {
            let mut pm = render_strip(&mut e, colour, 0.62, dpr, raster);
            // the oracle picture carries the item opacity 0.62
            for px in pm.data_mut() {
                *px = (f32::from(*px) * 0.62).round() as u8;
            }
            assert_eq!((pm.width(), pm.height()), (want.width(), want.height()), "{state} {dir}");
            let d = diff(&pm, &want, true).expect("same size");
            println!("{state} {dir} {raster:?}: blur mae {:.2} max {} bad {:.4}", d.mae, d.max, d.bad);
            if raster == Raster::Swash {
                assert!(d.mae <= ceiling, "{state} {dir}: blur mae {}", d.mae);
            }
        }
    }
}

#[test]
fn cost_of_the_two_rasters() {
    let mut e = engine();
    let style = TextStyle { family: "Diablo".into(), size_px: 24.0, colour: [0x48, 0xda, 0xf9, 255], tabular_figures: false, dpr: 1.4, rich: true };
    let run = e.shape("hello 42", &style);
    for raster in [Raster::Swash, Raster::Outline] {
        let mut pm = Pixmap::new(141, 38).expect("pixmap");
        let t = std::time::Instant::now();
        for _ in 0..200 {
            e.draw(&mut pm, &run, &style, 0.0, 0.0, raster);
        }
        println!("COST {raster:?}: {:.1} us per draw of \"hello 42\" at 1.4", t.elapsed().as_secs_f64() * 1e6 / 200.0);
    }
}
