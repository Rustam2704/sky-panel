//! The keyboard layout badge (step 2.2b, inventory ITM-015, IND-030, D2-210..D2-215, G2-057..G2-068).
//!
//! Original, two halves:
//!
//! * `sky-layout-badges` (once per session, `Before=plasma-plasmashell`) draws three SVGs with `osd/layouts.py`
//!   `Layouts.panel_markup`: `EN`, `RU`, `UA`, in the fixed list `NAMES`, one canvas for all of them (the widest code sets the frame,
//!   so a switch never nudges the neighbours). [`badge_svg`] is that function, character for character (the 0.7 fixture `layout.json`
//!   is the oracle: every case's SVG text is compared as a string). The Python stays for the OSD (deviation D-16, rule S): the panel
//!   has its own translation until the OSD block.
//! * the indicator (`main.qml:263-306`) shows the file for `layoutsList[layout].shortName` mapped `us ru ua` -> `EN RU UA`
//!   ([`badge_code`]), swapped at once on KWin's `layoutChanged`; an unknown short name or an index outside the list shows nothing.
//!   The picture file's size is measured once by an `Image` (`artMeasure`): the SVG's `defaultSize`, whole pixels.
//!
//! Here the three pictures are rendered once per panel at the device size the layout gives (`round(logical * dpr)`, the rule of
//! `oracle/pictures`), and a switch only chooses another of them. The badge ignores `panel.json` colours, fonts and the settings
//! window (D2: `sky-layout-badges` runs without `SKY_PANEL_KIND`); the item's light (opacity 0.62 / 1.0, LAY-012) is the only
//! per-item look.

use std::collections::BTreeMap;
use std::rc::Rc;

use tiny_skia::Pixmap;

use super::art::CodeArt;
use super::{Feed, Item};
use crate::layout::Picture;
use crate::render::frame::{IRect, blit_over};
use crate::render::glyphs::Glyphs;
use crate::render::vector::fade;
use super::clock::{picture_box, Placed, Raster};

/// `BADGE_CANVAS`: the height of every panel picture.
pub const BADGE_CANVAS: f64 = 44.0;
/// `BADGE_HEIGHT`: the frame, as tall as the CPU icon, centred in the canvas.
pub const BADGE_HEIGHT: f64 = 36.0;
/// `FRAME`: px, the width of the frame line.
pub const FRAME: f64 = 2.0;
/// `sky-layout-badges` `NAMES`: the codes it draws, in this order (G2-059). The widest of them sets the canvas.
pub const NAMES: [&str; 3] = ["EN", "RU", "UA"];

/// `badgeCodes` (IND:273): KWin's short name -> the badge it shows. Anything else shows no badge.
pub fn badge_code(short_name: &str) -> Option<&'static str> {
    match short_name {
        "us" => Some("EN"),
        "ru" => Some("RU"),
        "ua" => Some("UA"),
        _ => None,
    }
}

/// The theme tokens `panel_markup` reads (`sky_theme.THEME`): `muted` (frame and unknown codes), `layouts` (letter colours),
/// `panel_gap_inner`, `panel_font` (size of the letters).
#[derive(Clone, Debug, PartialEq)]
pub struct BadgeTheme {
    pub muted: String,
    pub layouts: BTreeMap<String, String>,
    pub gap_inner: f64,
    pub panel_font: String,
}

impl BadgeTheme {
    /// The tokens of a `theme.json` text; a missing one is an error as the original's `KeyError` at import. The badge takes no
    /// `panel.json` override (D2: no `SKY_PANEL_KIND`).
    pub fn from_json(text: &str) -> Result<BadgeTheme, String> {
        let v: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string).ok_or_else(|| format!("theme.json: token `{k}` missing"));
        let layouts = v
            .get("layouts")
            .and_then(|x| x.as_object())
            .ok_or("theme.json: token `layouts` missing")?
            .iter()
            .filter_map(|(k, c)| c.as_str().map(|c| (k.clone(), c.to_string())))
            .collect();
        Ok(BadgeTheme {
            muted: s("muted")?,
            layouts,
            gap_inner: v.get("panel_gap_inner").and_then(|x| x.as_f64()).ok_or("theme.json: token `panel_gap_inner` missing")?,
            panel_font: s("panel_font")?,
        })
    }

    /// `LAYOUT_COLOURS.get(name, THEME["muted"])`.
    fn colour(&self, name: &str) -> &str {
        self.layouts.get(name).map_or(&self.muted, String::as_str)
    }
}

/// `Layouts.panel_markup(name)` with `self.names = names`: the SVG text of one badge, at the screen DPI `dpi` (Xft.dpi, 144).
///
/// The code in its colour inside a `FRAME` px frame, the glyphs centred by their ink (Pango centres by advance, which leaves the
/// Diablo letters ~3 px left of the middle). One canvas for every code: the widest of `names` sets the width.
pub fn badge_svg(name: &str, names: &[&str], dpi: f64, theme: &BadgeTheme, glyphs: &mut Glyphs) -> String {
    let em_px = glyphs.em_px(&theme.panel_font, dpi).unwrap_or(0.0);
    let scale = em_px / f64::from(glyphs.em());
    let ink = names.iter().map(|n| glyphs.text_width(n, scale)).fold(f64::NEG_INFINITY, f64::max);
    let width = ink + 2.0 * (theme.gap_inner + FRAME);
    let colour = theme.colour(name).to_string();
    let top = (BADGE_CANVAS - BADGE_HEIGHT) / 2.0;
    let x = (width - glyphs.text_width(name, scale)) / 2.0;
    let baseline = (BADGE_CANVAS + glyphs.cap() * scale) / 2.0;
    let letters: String = glyphs.text_paths(name, x, baseline, scale).iter().map(|p| p.svg()).collect();
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width:.3}\" height=\"{BADGE_CANVAS}\" viewBox=\"0 0 {width:.3} {BADGE_CANVAS}\">\
         <rect x=\"{:?}\" y=\"{:.3}\" width=\"{:.3}\" height=\"{}\" rx=\"3\" fill=\"none\" stroke=\"{}\" stroke-width=\"{FRAME}\"/>\
         <g fill=\"{colour}\">{letters}</g></svg>",
        FRAME / 2.0,
        top + FRAME / 2.0,
        width - FRAME,
        BADGE_HEIGHT - FRAME,
        theme.muted,
    )
}

/// A letter's window and the gap between two, reference px.
const PANE: f64 = 30.0;
const PANE_GAP: f64 = 1.0;
/// The letters on glass: nearly white in a dark edge, whatever the glass (owner 25.12: the code is read first, its colour is a hint).
const ON_GLASS: &str = "#fff6de";
const GLASS_EDGE: &str = "#0c0806";

/// The letters of `name` over their windows, on the canvas of both.
fn glass_letters(name: &str, theme: &BadgeTheme, glyphs: &mut Glyphs, dpi: f64) -> String {
    let widest = NAMES.concat().chars().map(|c| glyphs.text_width(c.encode_utf8(&mut [0; 4]), 1.0)).fold(1.0, f64::max);
    let scale = (glyphs.em_px(&theme.panel_font, dpi).unwrap_or(0.0) / f64::from(glyphs.em())).min((PANE - 3.0) / widest);
    // the middle of the glass is under the middle of the window: its top is an arch
    let baseline = (BADGE_CANVAS + glyphs.cap() * scale) / 2.0 + 4.0;
    let mut letters = String::new();
    for (i, c) in name.chars().enumerate() {
        let c = c.to_string();
        let x = i as f64 * (PANE + PANE_GAP) + (PANE - glyphs.text_width(&c, scale)) / 2.0;
        letters.extend(glyphs.text_paths(&c, x, baseline, scale).iter().map(|p| p.svg()));
    }
    let width = 2.0 * PANE + PANE_GAP;
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{BADGE_CANVAS}\" viewBox=\"0 0 {width} {BADGE_CANVAS}\">\
         <g fill=\"{GLASS_EDGE}\" stroke=\"{GLASS_EDGE}\" stroke-width=\"{:.3}\" stroke-linejoin=\"round\">{letters}</g><g fill=\"{ON_GLASS}\">{letters}</g></svg>",
        3.0 / scale
    )
}

/// The code in the middle of a picture of `size`.
fn code_over(name: &str, theme: &BadgeTheme, glyphs: &mut Glyphs, dpi: f64, (width, height): (f64, f64)) -> String {
    let widest = NAMES.iter().map(|n| glyphs.text_width(n, 1.0)).fold(1.0, f64::max);
    let scale = (glyphs.em_px(&theme.panel_font, dpi).unwrap_or(0.0) / f64::from(glyphs.em())).min(0.74 * width / widest);
    let (x, baseline) = ((width - glyphs.text_width(name, scale)) / 2.0, (height + glyphs.cap() * scale) / 2.0);
    let letters: String = glyphs.text_paths(name, x, baseline, scale).iter().map(|p| p.svg()).collect();
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\">\
         <g fill=\"{GLASS_EDGE}\" stroke=\"{GLASS_EDGE}\" stroke-width=\"{:.3}\" stroke-linejoin=\"round\">{letters}</g><g fill=\"{ON_GLASS}\">{letters}</g></svg>",
        4.0 / scale
    )
}

/// The three pictures `sky-layout-badges` draws (G2-062), as SVG texts, drawn once.
#[derive(Clone, Debug, PartialEq)]
pub struct Badges {
    svgs: [String; 3],
    width: f64,
    /// the canvas' height, reference px
    height: f64,
    /// the window behind each letter, in the colour of its language
    windows: Option<[Pixmap; 3]>,
    /// the picture of each language behind its code
    pictures: Option<[Pixmap; 3]>,
}

impl Badges {
    /// `sky-layout-badges main()`: `panel_markup` for `EN`, `RU`, `UA` with `names = NAMES`.
    pub fn render(theme: &BadgeTheme, glyphs: &mut Glyphs, dpi: f64) -> Badges {
        let svgs = NAMES.map(|n| badge_svg(n, &NAMES, dpi, theme, glyphs));
        let em_px = glyphs.em_px(&theme.panel_font, dpi).unwrap_or(0.0);
        let scale = em_px / f64::from(glyphs.em());
        let ink = NAMES.iter().map(|n| glyphs.text_width(n, scale)).fold(f64::NEG_INFINITY, f64::max);
        Badges { svgs, width: ink + 2.0 * (theme.gap_inner + FRAME), height: BADGE_CANVAS, windows: None, pictures: None }
    }

    /// The codes on stained glass: each letter in a `window` (grey) of its language's colour.
    pub fn on_glass(theme: &BadgeTheme, glyphs: &mut Glyphs, dpi: f64, window: &Pixmap) -> Badges {
        let windows = NAMES.map(|n| {
            let colour = crate::theme::parse_hex(theme.colour(n)).map_or([128; 3], |c| [c.0, c.1, c.2]);
            super::art::tinted(window, colour)
        });
        Badges { svgs: NAMES.map(|n| glass_letters(n, theme, glyphs, dpi)), width: 2.0 * PANE + PANE_GAP, height: BADGE_CANVAS, windows: Some(windows), pictures: None }
    }

    /// A picture for each language, `height` reference px high, with its code over it (`letters`) or without.
    pub fn on_pictures(theme: &BadgeTheme, glyphs: &mut Glyphs, dpi: f64, pictures: &[Pixmap; 3], height: f64, letters: bool) -> Badges {
        let width = (height * f64::from(pictures[0].width()) / f64::from(pictures[0].height())).round();
        let svgs = NAMES.map(|n| if letters { code_over(n, theme, glyphs, dpi, (width, height)) } else { String::new() });
        Badges { svgs, width, height, windows: None, pictures: Some(pictures.clone()) }
    }

    /// What the collection has for this item.
    pub fn with_art(theme: &BadgeTheme, glyphs: &mut Glyphs, dpi: f64, art: &CodeArt) -> Badges {
        match art {
            CodeArt::Glass(window) => Badges::on_glass(theme, glyphs, dpi, window),
            CodeArt::Codes { pictures, letters, height } => Badges::on_pictures(theme, glyphs, dpi, pictures, *height, *letters),
        }
    }

    /// The picture of `NAMES[i]` at the size `raster` makes.
    fn picture(&self, i: usize, raster: &Raster, (w, h): (u32, u32)) -> Option<Pixmap> {
        if let Some(pictures) = &self.pictures {
            let picture = super::art::sized(&pictures[i], w, h)?;
            if self.svgs[i].is_empty() {
                return Some(picture);
            }
            return super::art::under(&raster.svg(&self.svgs[i])?, &picture, (0, 0));
        }
        let letters = raster.svg(&self.svgs[i])?;
        let Some(windows) = &self.windows else { return Some(letters) };
        let px = f64::from(letters.width()) / self.width;
        let pane = super::art::sized(&windows[i], (PANE * px).round() as u32, letters.height())?;
        let mut out = Pixmap::new(letters.width(), letters.height())?;
        let whole = IRect::new(0, 0, letters.width() as i32, letters.height() as i32);
        blit_over(&mut out, &pane, 0, 0, whole);
        blit_over(&mut out, &pane, letters.width() as i32 - pane.width() as i32, 0, whole);
        blit_over(&mut out, &letters, 0, 0, whole);
        Some(out)
    }

    /// `<code>.svg`; `None` for a code that is not drawn.
    pub fn svg(&self, code: &str) -> Option<&str> {
        NAMES.iter().position(|n| *n == code).map(|i| self.svgs[i].as_str())
    }

    /// The canvas width in reference px (67.6 at 144 dpi; the height is [`BADGE_CANVAS`]).
    pub fn width(&self) -> f64 {
        self.width
    }

    /// What `artMeasure` reports for the layout item, reference px: the SVG's `defaultSize` is whole pixels (67.6 -> 67, 50.4 -> 50,
    /// 84.8 -> 84: the sizes of the 0.6 pictures at DPR 1.4, which equal the natural size). The layout input of `Scene::build` (the
    /// item scale is applied by the layout, LAY-006: `.svg`).
    pub fn natural_picture(&self) -> Picture {
        Picture { w: self.width.trunc(), h: self.height, svg: true }
    }
}

/// The layout item of one panel.
pub struct LayoutItem {
    bounds: IRect,
    /// the three badges rasterised at the item's device size, in `NAMES` order; `None` for one that did not render
    pictures: [Option<Pixmap>; 3],
    /// index into `NAMES` of the badge on screen; `None` = no badge
    code: Option<usize>,
    lit: bool,
    /// what is drawn now: the badge at the item's opacity
    shown: Option<Pixmap>,
}

impl LayoutItem {
    /// `picture`: the logical rectangle of the picture in the panel (layout `Slot.picture`). The badges are rasterised here, once, at
    /// `round(logical * dpr)` (the `sourceSize` rule of the indicator), and the item shows none until [`Self::set_short_name`].
    pub fn new(picture: impl Into<Placed>, dpr: f64, badges: &Rc<Badges>) -> LayoutItem {
        let art: Placed = picture.into();
        let (bounds, _) = picture_box(art, dpr);
        let raster = Raster::new(&art, dpr);
        let pictures = std::array::from_fn(|i| badges.picture(i, &raster, (bounds.width() as u32, bounds.height() as u32)));
        LayoutItem { bounds, pictures, code: None, lit: false, shown: None }
    }

    /// KWin's state moved: `short_name` is `layoutsList[layout].shortName` (`dbus::keyboard::State::short_name`). Answers with the
    /// device rectangle that looks different now, `None` when the same badge stays.
    pub fn set_short_name(&mut self, short_name: Option<&str>) -> Option<IRect> {
        let code = short_name.and_then(badge_code).and_then(|c| NAMES.iter().position(|n| *n == c));
        if code == self.code {
            return None;
        }
        self.code = code;
        self.refresh();
        Some(self.bounds)
    }

    /// The code on screen (`EN`, `RU`, `UA`), `None` = nothing.
    pub fn code(&self) -> Option<&'static str> {
        self.code.map(|i| NAMES[i])
    }

    fn refresh(&mut self) {
        self.shown = self.code.and_then(|i| self.pictures[i].as_ref()).map(|p| fade(p, crate::wayland::input::opacity(self.lit)));
    }

    /// The pixels on screen now (premultiplied RGBA at the item's opacity), for tests and the bench.
    pub fn shown(&self) -> Option<&Pixmap> {
        self.shown.as_ref()
    }
}

impl Item for LayoutItem {
    fn feed(&mut self, feed: &Feed, _now_ms: i64) -> Option<IRect> {
        match feed {
            Feed::Layout(short_name) => self.set_short_name(short_name.as_deref()),
            _ => None,
        }
    }

    fn kind(&self) -> &str {
        "layout"
    }

    fn bounds(&self) -> IRect {
        self.bounds
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("layout", self.bounds)]
    }

    fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        if self.lit == lit {
            return None;
        }
        self.lit = lit;
        self.refresh();
        self.shown.is_some().then_some(self.bounds)
    }

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        if let Some(p) = &self.shown {
            blit_over(canvas, p, self.bounds.x0, self.bounds.y0, clip);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Rect as LRect;

    const DIABLO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/Diablo.ttf");
    const CYR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/DiabloCyr.ttf");
    const THEME: &str = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");

    fn setup() -> (BadgeTheme, Glyphs) {
        let theme = BadgeTheme::from_json(THEME).expect("theme");
        let glyphs = Glyphs::diablo(std::path::Path::new(DIABLO), std::path::Path::new(CYR)).expect("fonts");
        (theme, glyphs)
    }

    fn item(dpr: f64) -> LayoutItem {
        let (theme, mut glyphs) = setup();
        let badges = Rc::new(Badges::render(&theme, &mut glyphs, 144.0));
        LayoutItem::new(LRect { x: 100.0, y: 8.0, w: 67.0 / 1.4, h: 44.0 / 1.4 }, dpr, &badges)
    }

    // parity: IND-030 (`badgeCodes`: us ru ua; anything else shows nothing)
    #[test]
    fn short_names_map_to_codes_and_unknown_ones_to_nothing() {
        let got: Vec<_> = ["us", "ru", "ua", "de", "US", "", "uk", "gb"].iter().map(|s| badge_code(s)).collect();
        assert_eq!(got, [Some("EN"), Some("RU"), Some("UA"), None, None, None, None, None]);
    }

    // parity: D2-211 ITM-015 (67.6 wide at 144 dpi, whole 67 for the layout; 44 high)
    #[test]
    fn the_canvas_is_67_6_wide_at_144_dpi_and_the_natural_size_is_whole_pixels() {
        let (theme, mut glyphs) = setup();
        let b = Badges::render(&theme, &mut glyphs, 144.0);
        assert_eq!(format!("{:.3}", b.width()), "67.600");
        assert_eq!(b.natural_picture(), Picture { w: 67.0, h: 44.0, svg: true });
        assert!(b.svg("EN").is_some() && b.svg("RU").is_some() && b.svg("UA").is_some() && b.svg("DE").is_none());
    }

    // parity: ITM-015 (every badge is drawn once; a switch only picks another picture; same badge again is no damage)
    #[test]
    fn a_switch_changes_the_picture_and_the_same_badge_is_no_damage() {
        let mut it = item(1.4);
        assert_eq!((it.code(), it.shown().is_none()), (None, true), "nothing before KWin answered");
        assert_eq!(it.set_short_name(Some("us")), Some(it.bounds()));
        assert_eq!(it.code(), Some("EN"));
        assert_eq!(it.set_short_name(Some("us")), None);
        let en = it.shown().expect("en").data().to_vec();
        assert_eq!(it.set_short_name(Some("ru")), Some(it.bounds()));
        assert_ne!(it.shown().expect("ru").data(), &en[..], "another picture");
        assert_eq!(it.set_short_name(Some("de")), Some(it.bounds()), "unknown short name: the badge goes");
        assert!(it.shown().is_none());
        assert_eq!(it.set_short_name(None), None, "still nothing");
        assert_eq!(it.set_short_name(Some("ua")), Some(it.bounds()));
        assert_eq!(it.code(), Some("UA"));
    }

    // parity: LAY-012 LAY-007 (picture at its layout rectangle, round(logical * dpr); opacity 0.62 / 1.0; nothing outside the clip)
    #[test]
    fn the_badge_is_painted_at_its_rectangle_with_the_item_opacity() {
        let mut it = item(1.4);
        assert_eq!(it.bounds(), IRect::new(140, 11, 207, 55), "67 x 44 device px at round(100 * 1.4), round(8 * 1.4)");
        it.set_short_name(Some("us"));
        let alpha = |it: &mut LayoutItem, clip: IRect| {
            let mut canvas = Pixmap::new(300, 70).expect("pixmap");
            it.paint_dynamic(&mut canvas, clip);
            let outside = canvas.data().chunks(4).enumerate().any(|(i, p)| {
                p[3] != 0 && !it.bounds().contains(&IRect::new((i % 300) as i32, (i / 300) as i32, (i % 300) as i32 + 1, (i / 300) as i32 + 1))
            });
            (canvas.data().chunks(4).map(|p| u32::from(p[3])).max().expect("pixels"), outside)
        };
        let (dim, outside) = alpha(&mut it, IRect::new(0, 0, 300, 70));
        assert!((150..=160).contains(&dim) && !outside, "0.62 of 255 is 158, got {dim}");
        assert_eq!(it.set_lit(true), Some(it.bounds()));
        assert_eq!(it.set_lit(true), None);
        assert_eq!(alpha(&mut it, IRect::new(0, 0, 300, 70)).0, 255);
        // a clip that leaves the left half out paints nothing of it
        let mut half = Pixmap::new(300, 70).expect("pixmap");
        it.paint_dynamic(&mut half, IRect::new(173, 0, 300, 70));
        assert!(half.data().chunks(4).enumerate().all(|(i, p)| p[3] == 0 || (i % 300) >= 173));
    }

    // parity: LAY-012 (lighting an item that shows no badge changes nothing)
    #[test]
    fn lighting_an_empty_item_is_no_damage() {
        let mut it = item(1.0);
        assert_eq!(it.set_lit(true), None);
        assert_eq!(it.set_short_name(Some("ru")), Some(it.bounds()));
        assert_eq!(it.set_lit(false), Some(it.bounds()));
    }
}
