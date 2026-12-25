//! Pictures that stand in the place of the drawn icons of the bar (owner 25.12.2026): the two vessels of the first Diablo for the
//! battery (health: how full it is is the charge) and the Wi-Fi (mana: the signal), a window of stained glass behind each letter of
//! the keyboard layout, a horned skull for the power button, whose eyes burn under the pointer.
//!
//! The files are the person's own, `$SKY_DESKTOP_SHARE/bar/*.png` (else `~/.local/share/sky-desktop/bar`), and are not part of the
//! panel: the vessels are the game's. An item whose files are missing, or whose setting `art` is off, is drawn as before.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use tiny_skia::Pixmap;

use super::gpu::pillow;
use crate::render::frame::{IRect, blit_over};

/// The items that have such a picture.
pub const KINDS: [&str; 4] = ["battery", "wifi", "layout", "power"];

/// A vessel, full and empty, of one size.
pub struct Vessel {
    full: Pixmap,
    empty: Pixmap,
}

impl Vessel {
    /// A vessel of two even colours.
    #[cfg(test)]
    pub(crate) fn plain(full: [u8; 4], empty: [u8; 4]) -> Vessel {
        let [full, empty] = [full, empty].map(|rgba| {
            let mut p = Pixmap::new(8, 8).expect("pixmap");
            p.data_mut().as_chunks_mut::<4>().0.fill(rgba);
            p
        });
        Vessel { full, empty }
    }

    /// The vessel `side` px high filled to `level` (0…1), its surface level as in the game.
    pub fn filled(&self, level: f64, side: u32) -> Option<Pixmap> {
        let (full, mut out) = (sized(&self.full, side, side)?, sized(&self.empty, side, side)?);
        let from = (f64::from(side) * (1.0 - level.clamp(0.0, 1.0))).round() as usize * side as usize * 4;
        out.data_mut()[from..].copy_from_slice(&full.data()[from..]);
        Some(out)
    }
}

/// The skull at rest and with its eyes burning.
pub struct Skull {
    pub rest: Pixmap,
    pub lit: Pixmap,
}

/// The pictures that are there, of the items whose setting lets them be shown.
#[derive(Clone, Default)]
pub struct BarArt {
    pub health: Option<Rc<Vessel>>,
    pub mana: Option<Rc<Vessel>>,
    pub window: Option<Rc<Pixmap>>,
    pub skull: Option<Rc<Skull>>,
}

/// Where the pictures live.
pub fn dir(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    super::weather::icons_dir(env)?.parent().map(|share| share.join("bar"))
}

/// The files of an item's picture.
fn files(kind: &str) -> &'static [&'static str] {
    match kind {
        "battery" => &["hp.png", "hp-empty.png"],
        "wifi" => &["mana.png", "mana-empty.png"],
        "layout" => &["window.png"],
        "power" => &["skull.png", "skull-lit.png"],
        _ => &[],
    }
}

/// Are the files of this item's picture there (the settings window offers the choice only then)?
pub fn is_there(dir: &Path, kind: &str) -> bool {
    let files = files(kind);
    !files.is_empty() && files.iter().all(|f| dir.join(f).is_file())
}

impl BarArt {
    /// Reads the pictures of the items `wanted` says yes to.
    pub fn load(dir: &Path, wanted: impl Fn(&str) -> bool) -> BarArt {
        let read = |kind: &str| -> Option<Vec<Pixmap>> {
            if !wanted(kind) || !is_there(dir, kind) {
                return None;
            }
            files(kind).iter().map(|f| Pixmap::load_png(dir.join(f)).map_err(|e| crate::log::error("bar-art", &[("file", f), ("error", &e.to_string())])).ok()).collect()
        };
        let pair = |kind: &str| read(kind).and_then(|p| <[Pixmap; 2]>::try_from(p).ok());
        let vessel = |kind: &str| pair(kind).map(|[full, empty]| Rc::new(Vessel { full, empty }));
        BarArt {
            health: vessel("battery"),
            mana: vessel("wifi"),
            window: read("layout").and_then(|mut p| p.pop()).map(Rc::new),
            skull: pair("power").map(|[rest, lit]| Rc::new(Skull { rest, lit })),
        }
    }
}

/// `src` at `w` × `h` px, through a filter that takes every pixel of the source into account (a picture several times larger than its
/// place on the bar keeps its fine lines).
pub fn sized(src: &Pixmap, w: u32, h: u32) -> Option<Pixmap> {
    let size = tiny_skia::IntSize::from_wh(w, h)?;
    let mut data = pillow::resize(src.data(), src.width() as usize, src.height() as usize, 4, w as usize, h as usize);
    // the filter overshoots at sharp edges: a premultiplied channel is never above its alpha
    for px in data.as_chunks_mut::<4>().0 {
        for c in 0..3 {
            px[c] = px[c].min(px[3]);
        }
    }
    Pixmap::from_vec(data, size)
}

/// The grey picture `src` in shades of `rgb`: dark lines stay dark, the brightest glass is nearly white.
pub fn tinted(src: &Pixmap, rgb: [u8; 3]) -> Pixmap {
    /// The grey that becomes `rgb` itself.
    const MIDDLE: f64 = 0.62;
    let mut out = src.clone();
    for px in out.data_mut().as_chunks_mut::<4>().0 {
        if px[3] == 0 {
            continue;
        }
        let grey = f64::from(px[0]) / f64::from(px[3]);
        for c in 0..3 {
            let full = f64::from(rgb[c]);
            let v = if grey < MIDDLE { full * (0.12 + 0.88 * grey / MIDDLE) } else { full + (255.0 - full) * 0.6 * (grey - MIDDLE) / (1.0 - MIDDLE) };
            px[c] = (v * f64::from(px[3]) / 255.0).round() as u8;
        }
    }
    out
}

/// `over` on `under`, whose left top corner is at `at` of a `w` × `h` picture.
pub fn under(over: &Pixmap, under: &Pixmap, at: (i32, i32)) -> Option<Pixmap> {
    let mut out = Pixmap::new(over.width(), over.height())?;
    let whole = IRect::new(0, 0, over.width() as i32, over.height() as i32);
    blit_over(&mut out, under, at.0, at.1, whole);
    blit_over(&mut out, over, 0, 0, whole);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(side: u32, rgba: [u8; 4]) -> Pixmap {
        let mut p = Pixmap::new(side, side).expect("pixmap");
        p.data_mut().as_chunks_mut::<4>().0.fill(rgba);
        p
    }

    #[test]
    fn the_surface_of_a_vessel_stands_at_its_level() {
        let vessel = Vessel::plain([200, 0, 0, 255], [40, 40, 40, 255]);
        let rows = |level: f64| vessel.filled(level, 20).expect("vessel").data().chunks(20 * 4).filter(|row| row[0] == 200).count();
        assert_eq!([0.0, 0.05, 0.5, 1.0, 7.0].map(rows), [0, 1, 10, 20, 20]);
        let half = vessel.filled(0.5, 20).expect("vessel");
        assert_eq!((half.data()[0], half.data()[20 * 20 * 4 - 4]), (40, 200), "the liquid is at the bottom");
    }

    #[test]
    fn a_smaller_copy_stays_premultiplied_and_a_tint_keeps_the_lines_dark() {
        let mut edge = plain(32, [0, 0, 0, 0]);
        for (i, px) in edge.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if i % 32 > 15 { *px = [255, 255, 255, 255]; }
        }
        let small = sized(&edge, 9, 9).expect("small");
        assert!(small.data().as_chunks::<4>().0.iter().all(|p| p[..3].iter().all(|c| *c <= p[3])));
        let brown = [143, 91, 46];
        let px = |grey: u8| { let p = tinted(&plain(1, [grey, grey, grey, 255]), brown); [p.data()[0], p.data()[1], p.data()[2]] };
        assert!(px(0).iter().all(|c| *c < 20) && px(255)[0] > 200);
        assert!(px(158).iter().zip(brown).all(|(a, b)| a.abs_diff(b) <= 1));
    }

    #[test]
    fn an_item_without_its_files_or_with_the_setting_off_has_no_picture() {
        let dir = std::env::temp_dir().join(format!("sky-bar-art-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        plain(4, [9, 9, 9, 255]).save_png(dir.join("window.png")).expect("png");
        plain(4, [9, 9, 9, 255]).save_png(dir.join("hp.png")).expect("png");
        assert!(is_there(&dir, "layout") && !is_there(&dir, "battery") && !is_there(&dir, "clock"));
        let all = BarArt::load(&dir, |_| true);
        assert!(all.window.is_some() && all.health.is_none() && all.mana.is_none() && all.skull.is_none());
        assert!(BarArt::load(&dir, |kind| kind != "layout").window.is_none());
        std::fs::remove_dir_all(&dir).expect("clean");
    }

    /// `SKY_DESKTOP_SHARE=<share> cargo test --lib bar_art_pictures -- --ignored` draws the four items as the panel does, at rest and lit.
    #[test]
    #[ignore = "writes pictures of the person's own files for a look"]
    fn bar_art_pictures() {
        use super::super::{Feed, Item, battery, layout, power, wifi};
        use crate::data::netq::NetColors;
        use crate::layout::Rect as LRect;
        const THEME: &str = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        const FONTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts");
        let dir = dir(&|k| std::env::var(k).ok()).expect("a share");
        let art = BarArt::load(&dir, |_| true);
        let mut glyphs = crate::render::glyphs::Glyphs::diablo(&Path::new(FONTS).join("Diablo.ttf"), &Path::new(FONTS).join("DiabloCyr.ttf")).expect("fonts");
        let dpr = 2.25;
        let place = |w: f64, h: f64| LRect { x: 0.0, y: 0.0, w: w / 1.4, h: h / 1.4 };
        let badges = Rc::new(layout::Badges::on_glass(&layout::BadgeTheme::from_json(THEME).expect("theme"), &mut glyphs, 144.0, art.window.as_ref().expect("window")));
        let colors = NetColors::from_theme(THEME).expect("colours");
        let mut rows: Vec<Vec<Box<dyn Item>>> = Vec::new();
        for (pct, plugged, signal, code) in [(100, true, 100, "ru"), (78, false, 72, "us"), (41, true, 45, "ua"), (9, false, 12, "ru")] {
            let reading = crate::data::sysfs::Reading { pct, status: if plugged { "Charging" } else { "Discharging" }.into(), plugged, health: None, ac_signature: String::new() };
            let theme = battery::BatteryTheme::from_json(THEME).expect("theme");
            let mut b = battery::BatteryItem::new(place(86.0 + battery::VESSEL_ROOM, 44.0), dpr, theme, glyphs.clone(), 144.0).with_vessel(art.health.clone());
            b.set_reading(Ok(reading), 1500);
            let picture = wifi::picture_of(&crate::data::netq::Art::Off, true).expect("vessel");
            let mut w = wifi::WifiItem::new(place(picture.w, picture.h), dpr, colors.clone(), None).with_vessel(art.mana.clone());
            w.preview(signal, -30 - (100 - signal) / 2);
            let mut l = layout::LayoutItem::new(place(badges.width(), 44.0), dpr, &badges);
            l.feed(&Feed::Layout(Some(code.into())), 0);
            let p = power::PowerItem::new(place(60.0, 60.0), dpr, None, "#dfe8ee").with_skull(art.skull.as_deref());
            rows.push(vec![Box::new(w), Box::new(b), Box::new(l), Box::new(p)]);
        }
        let mut sheet = Pixmap::new(1100, 400).expect("sheet");
        sheet.fill(tiny_skia::Color::from_rgba8(5, 8, 11, 255));
        for (r, items) in rows.iter_mut().enumerate() {
            for (column, lit) in [(0, false), (550, true)] {
                let mut x = column + 10;
                for item in items.iter_mut() {
                    item.set_lit(lit);
                    item.set_hover(lit);
                    let b = item.bounds();
                    let mut one = Pixmap::new(b.x1 as u32, b.y1 as u32).expect("one");
                    item.paint_dynamic(&mut one, b);
                    blit_over(&mut sheet, &one, x, r as i32 * 100 + (100 - b.y1) / 2, IRect::new(0, 0, 1100, 400));
                    x += b.x1 + 24;
                }
            }
        }
        sheet.save_png(concat!(env!("CARGO_MANIFEST_DIR"), "/target/bar-art.png")).expect("png");
    }
}
