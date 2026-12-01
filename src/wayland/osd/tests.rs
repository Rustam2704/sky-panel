use std::path::{Path, PathBuf};

use tiny_skia::Pixmap;

use super::paint::{self, Geom};
use super::pick;
use crate::data::layout_osd::OsdTheme;
use crate::render::text::TextEngine;
use crate::wayland::output::Role;

const DIABLO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/Diablo.ttf");
const CYR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/DiabloCyr.ttf");
const THEME: &str = include_str!("../../../vendor/setup/desktop/share/sky-desktop/theme.json");
const WAVE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../setup/work/2026-11-19-wave/");

/// The engine with the panel's faces, the theme, and the family the badge is drawn in.
fn setup() -> (TextEngine, OsdTheme, String) {
    let engine = TextEngine::new(&[Path::new(DIABLO), Path::new(CYR)]).expect("fonts");
    let theme = OsdTheme::from_json(THEME).expect("theme");
    let family = engine.families().into_iter().find(|f| f.eq_ignore_ascii_case(&theme.family)).expect("the theme's family is loaded");
    (engine, theme, family)
}

fn geom(engine: &mut TextEngine, theme: &OsdTheme, family: &str) -> Geom {
    paint::measure(engine, family, &theme.names())
}

/// Straight RGBA of one pixel.
fn straight(pm: &Pixmap, x: u32, y: u32) -> [u8; 4] {
    let c = pm.pixel(x, y).expect("pixel").demultiply();
    [c.red(), c.green(), c.blue(), c.alpha()]
}

#[test]
fn pick_by_connector_then_main_then_none() {
    let two = [(Some("eDP-1"), Role::Main), (Some("DP-1"), Role::Copy)];
    assert_eq!(pick(&two, "DP-1"), Some(1));
    assert_eq!(pick(&two, "HDMI-A-1"), Some(0));
    assert_eq!(pick(&two, ""), Some(0));
    assert_eq!(pick(&[(Some("DP-1"), Role::Copy)], "HDMI-A-1"), None);
    assert_eq!(pick(&[(None, Role::Copy), (Some("DP-1"), Role::Copy)], ""), None, "a candidate without a name never matches \"\"");
}

#[test]
fn the_badge_measures_147_by_94_at_scale_1() {
    let (mut engine, theme, family) = setup();
    let g = geom(&mut engine, &theme, &family);
    let widths: Vec<f64> = ["EN", "RU", "UA"].iter().map(|n| paint::text_width(&mut engine, &family, n)).collect();
    eprintln!("measured: {g:?}; text widths EN {:.2} RU {:.2} UA {:.2}", widths[0], widths[1], widths[2]);
    // OSD-0 A: label 79 x 50 and 147 x 94; the widths are sums of whole-pixel advances (Pango under GTK 3): U 40 + A 35 + 4 = 79
    assert_eq!((g.label_w, g.label_h), (79.0, 50.0));
    assert!((g.baseline - 42.0).abs() <= 0.5, "baseline {}", g.baseline);
    assert_eq!(g.size, (147, 94));
    for (w, expected) in widths.iter().zip([65.0, 76.0, 79.0]) {
        assert_eq!(*w, expected, "the old badge's text width (OSD-0 A)");
    }
}

#[test]
fn the_device_picture_is_ceil_of_logical_times_scale() {
    let (mut engine, theme, family) = setup();
    let g = geom(&mut engine, &theme, &family);
    let pm = paint::paint(&mut engine, &family, &g, "RU", theme.look("RU"), theme.background, 1.4).expect("picture");
    assert_eq!((pm.width(), pm.height()), (206, 132), "ceil(147 * 1.4) x ceil(94 * 1.4)");
    assert_eq!(paint::device_size(&g, 1.0), (147, 94));
}

#[test]
fn outside_the_corner_is_transparent_and_the_border_is_the_layout_colour() {
    let (mut engine, theme, family) = setup();
    let g = geom(&mut engine, &theme, &family);
    let ru = theme.look("RU");
    let pm = paint::paint(&mut engine, &family, &g, "RU", ru, theme.background, 1.0).expect("picture");
    let border = [ru.border[0], ru.border[1], ru.border[2], 255];
    assert_eq!(straight(&pm, 0, 0)[3], 0);
    assert_eq!(straight(&pm, 60, 0), border);
    assert_eq!(straight(&pm, 0, 47), border);
    assert_eq!(straight(&pm, 20, 47), [0, 0, 0, 255], "the padding is the background, opaque");
    let de = theme.look("DE");
    let pm = paint::paint(&mut engine, &family, &g, "DE", de, theme.background, 1.0).expect("picture");
    let px = straight(&pm, 60, 0);
    assert_eq!(px[3], 89, "a name without its own class: the light border at 0.35");
    for (c, l) in px[..3].iter().zip(theme.light) {
        assert!(c.abs_diff(l) <= 2, "{px:?} vs {:?}", theme.light);
    }
}

/// The ink box inside the label rect: pixels with alpha > 0 and a channel brighter than 24.
fn ink_box(pm: &Pixmap, g: &Geom) -> Option<(u32, u32, u32, u32)> {
    let x0 = (paint::BORDER + paint::PAD_X) as u32;
    let y0 = (paint::BORDER + paint::PAD_Y) as u32;
    let mut b: Option<(u32, u32, u32, u32)> = None;
    for y in y0..y0 + g.label_h as u32 {
        for x in x0..x0 + g.label_w as u32 {
            let p = straight(pm, x, y);
            if p[3] > 0 && p[..3].iter().any(|c| *c > 24) {
                b = Some(b.map_or((x, y, x, y), |(a, c, d, e)| (a.min(x), c.min(y), d.max(x), e.max(y))));
            }
        }
    }
    b
}

/// `k = 0.90 * a / 255` over #808080, as OSD-0 composed its on-grey pictures.
fn on_grey(pm: &Pixmap) -> Pixmap {
    let mut out = Pixmap::new(pm.width(), pm.height()).expect("pixmap");
    let (w, h) = (pm.width(), pm.height());
    let data = out.data_mut();
    for y in 0..h {
        for x in 0..w {
            let p = straight(pm, x, y);
            let k = 0.90 * f64::from(p[3]) / 255.0;
            let i = ((y * w + x) * 4) as usize;
            for c in 0..3 {
                data[i + c] = (f64::from(p[c]) * k + 128.0 * (1.0 - k)).round() as u8;
            }
            data[i + 3] = 255;
        }
    }
    out
}

#[test]
#[ignore = "writes work/2026-11-19-wave/new/osd-*.png; run with --ignored"]
fn osd_pictures() {
    let (mut engine, theme, family) = setup();
    let g = geom(&mut engine, &theme, &family);
    let new = PathBuf::from(WAVE).join("new");
    std::fs::create_dir_all(&new).expect("new dir");
    let (w, h) = g.size;
    let mut failures: Vec<String> = Vec::new();
    for (name, file) in [("EN", "EN"), ("RU", "RU"), ("UA", "UA"), ("DE", "other")] {
        let pm = paint::paint(&mut engine, &family, &g, name, theme.look(name), theme.background, 1.0).expect("picture");
        pm.save_png(new.join(format!("osd-{file}.png"))).expect("save png");
        on_grey(&pm).save_png(new.join(format!("osd-{file}-on-grey.png"))).expect("save png");
        let old = Pixmap::load_png(PathBuf::from(WAVE).join(format!("old/osd-{file}.png"))).expect("old png");
        let (ow, oh) = (old.width(), old.height());
        if (ow, oh) != (w, h) {
            failures.push(format!("{name}: size new {w}x{h} old {ow}x{oh}"));
        }
        let (cw, ch) = (w.min(ow), h.min(oh));
        let mut row_bad = 0;
        for y in 0..2 {
            for x in 24..123.min(cw) {
                if straight(&pm, x, y) != straight(&old, x, y) {
                    row_bad += 1;
                }
            }
        }
        if row_bad > 0 {
            failures.push(format!("{name}: {row_bad} border pixels of rows y 0-1, x 24..122 differ"));
        }
        for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            if straight(&pm, x, y)[3] != 0 {
                failures.push(format!("{name}: outside the corner ({x},{y}) not transparent"));
            }
        }
        let (ink_new, ink_old) = (ink_box(&pm, &g).expect("new ink"), ink_box(&old, &g).expect("old ink"));
        let near = |a: u32, b: u32| a.abs_diff(b) <= 2;
        if !(near(ink_new.0, ink_old.0) && near(ink_new.1, ink_old.1) && near(ink_new.2, ink_old.2) && near(ink_new.3, ink_old.3)) {
            failures.push(format!("{name}: ink box new {ink_new:?} old {ink_old:?}"));
        }
        let mut differing = 0;
        let mut alpha_only = 0;
        for y in 0..ch {
            for x in 0..cw {
                let (a, b) = (straight(&pm, x, y), straight(&old, x, y));
                if a.iter().zip(b).any(|(p, q)| p.abs_diff(q) > 8) {
                    differing += 1;
                    if a[..3] == b[..3] {
                        alpha_only += 1;
                    }
                }
            }
        }
        eprintln!("{name}: ink new {ink_new:?} old {ink_old:?}; pixels differing by more than 8 in a channel: {differing} of {} (common area {cw}x{ch}; {alpha_only} in alpha only)", cw * ch);
    }
    for f in &failures {
        eprintln!("FAIL {f}");
    }
    assert!(failures.is_empty(), "{} checks failed: {failures:?}", failures.len());
}
