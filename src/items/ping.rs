//! The ping item (step 2.3a, D1): the internet round-trip time in two tabular Diablo digits (a red dash for a lost probe, the word
//! "off", three dots while measuring), tooltip with the verdict.
//!
//! Translation of `reading_svg`, `word_svg`, `picture`, `_number` and the picture half of `main()` of `desktop/bin/netqd`. The SVG TEXT is
//! made here ([`PingArt`]: equal to the original's for every fixture case), rasterised through [`super::wifi::rasterise`] (the one
//! function step 2.R swaps) at the device size of the plasmoid's `Image { sourceSize }`, painted over the static layer at the item's
//! opacity (0.62, lit 1.0). The picture is made again only when its text changes (the original's `write_changed`).

use tiny_skia::Pixmap;

use super::{Feed, Item};
use super::clock::{faded, picture_box, Placed, Raster};
use crate::data::netq::{Frame, NetColors, PingView, Tone, colour, fmt};
use crate::layout::Picture;
use crate::render::frame::{IRect, blit_over};
use crate::render::glyphs::{DIGIT_GAP, Glyphs, PlacedPath, TabularAt};

/// `HEIGHT`: canvas height of every panel picture, centred in the 66 px panel.
pub const HEIGHT: f64 = 44.0;

/// The dark edge of a reading that stands inside another item's picture (the colour of the battery's inside number), and how far
/// it reaches around the ink.
const EDGE: &str = "#0c0806";
const EDGE_PX: f64 = 2.0;
/// The part of a picture's width that two digit cells may take inside it (the battery's inside number keeps the same part).
const INSIDE_PART: f64 = 0.66;

/// `picture(width, body)`
fn picture(width: f64, body: &str) -> String {
    format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width:.3}\" height=\"44\" viewBox=\"0 0 {width:.3} 44\">{body}</svg>")
}

/// The drawing of the item: the Diablo outlines, the panel font size at the screen DPI, the theme colours.
pub struct PingArt {
    glyphs: Glyphs,
    colors: NetColors,
    /// `_scale()`: `em_px(dpi) / EM`
    scale: f64,
}

impl PingArt {
    /// `panel_font` is `THEME["panel_font"]` (`Diablo 18`); `dpi` is `sky_text.dpi()` (the panel's Xft.dpi, as for the date).
    pub fn new(glyphs: Glyphs, colors: NetColors, panel_font: &str, dpi: f64) -> Option<PingArt> {
        let scale = glyphs.em_px(panel_font, dpi)? / f64::from(glyphs.em());
        Some(PingArt { glyphs, colors, scale })
    }

    /// `_canvas()`: two tabular digit cells for every state, so adjacent panel items do not move.
    pub fn canvas(&mut self) -> f64 {
        self.glyphs.tabular_width(2, self.scale, DIGIT_GAP)
    }

    /// `ceil(svg width, height)`: what the layout reserves.
    pub fn natural(&mut self) -> Picture {
        Picture { w: self.canvas().ceil(), h: HEIGHT, svg: true }
    }

    /// `_number(text, x, scale, baseline, colour, align)` with `x = 0`, `align = "right"`: one reading in two cells, or a dash for a lost one.
    fn number(&mut self, text: &str, baseline: f64, colour: &str) -> String {
        if !text.is_empty() && text.chars().all(|c| c.is_ascii_digit()) {
            let at = TabularAt { x: 0.0, baseline, gap: DIGIT_GAP, cells: Some(2), align_right: true };
            let body: String = self.glyphs.tabular_paths(text, at, self.scale).iter().map(|p| p.svg()).collect();
            format!("<g fill=\"{colour}\">{body}</g>")
        } else {
            let width = self.canvas();
            let mid = baseline - self.glyphs.cap() * self.scale / 2.0;
            format!("<g fill=\"{colour}\"><rect x=\"{:.3}\" y=\"{:.3}\" width=\"{:.3}\" height=\"2.4\" rx=\"1.2\"/></g>", width * 0.2, mid - 1.2, width * 0.6)
        }
    }

    /// `reading_svg(now)`: only the current internet RTT, or a red dash when its last probe failed.
    pub fn reading_svg(&mut self, now: Option<f64>) -> String {
        let width = self.canvas();
        let cap = self.glyphs.cap() * self.scale;
        let baseline = (HEIGHT + cap) / 2.0;
        let hex = self.colors.hex(colour(now, 0)).to_string();
        let body = self.number(&fmt(now, true), baseline, &hex);
        picture(width, &body)
    }

    /// `word_svg(word, colour)`: the offline or measuring indication centred in the same canvas.
    pub fn word_svg(&mut self, word: &str, colour: &str) -> String {
        let width = self.canvas();
        let mut scale = self.scale;
        if word == "\u{2026}" {
            let (r, mid) = (2.2, HEIGHT / 2.0 + self.glyphs.cap() * scale / 2.0 - 2.2);
            let dots: String = (0..3).map(|i| format!("<circle cx=\"{:.3}\" cy=\"{mid:.3}\" r=\"{r}\" fill=\"{colour}\"/>", width / 2.0 + (f64::from(i) - 1.0) * 3.0 * r * 1.5)).collect();
            return picture(width, &dots);
        }
        let mut ink = self.glyphs.text_width(word, scale);
        if ink > width {
            scale *= width / ink;
            ink = self.glyphs.text_width(word, scale);
        }
        let baseline = (HEIGHT + self.glyphs.cap() * scale) / 2.0;
        let body: String = self.glyphs.text_paths(word, (width - ink) / 2.0, baseline, scale).iter().map(|p| p.svg()).collect();
        picture(width, &format!("<g fill=\"{colour}\">{body}</g>"))
    }

    /// The reading inside another item's picture `width` px wide (the Wi-Fi item's sphere or staff, owner 26.12: the size and the
    /// letters of the ping item itself, not a small text): the same outlines at the same size, smaller only where two digit cells
    /// are wider than [`INSIDE_PART`] of the picture; its middle stands on `at`, `colour` over a dark edge. A part of an SVG.
    pub fn inside(&mut self, view: &PingView, colour: &str, at: (f64, f64), width: f64) -> String {
        let scale = self.scale * (INSIDE_PART * width / self.canvas()).min(1.0);
        let cells = self.glyphs.tabular_width(2, scale, DIGIT_GAP);
        let (cap, r) = (self.glyphs.cap() * scale, 2.2 * scale / self.scale);
        let mut word = |text: &str| {
            let fit = scale * (cells / self.glyphs.text_width(text, scale)).min(1.0);
            let ink = self.glyphs.text_width(text, fit);
            let baseline = at.1 + self.glyphs.cap() * fit / 2.0;
            let paths: String = self.glyphs.text_paths(text, at.0 - ink / 2.0, baseline, fit).iter().map(PlacedPath::svg).collect();
            let edge = 2.0 * EDGE_PX / fit;
            format!("<g fill=\"{EDGE}\" stroke=\"{EDGE}\" stroke-width=\"{edge:.3}\" stroke-linejoin=\"round\">{paths}</g><g fill=\"{colour}\">{paths}</g>")
        };
        match view {
            PingView::Off => word("off"),
            PingView::Reading(Some(ms)) => word(&fmt(Some(*ms), true)),
            // a lost probe: the dash of the item, as long as there
            PingView::Reading(None) => {
                let bar = |grow: f64, fill: &str| {
                    let (w, h) = (cells * 0.6 + 2.0 * grow, 2.0 * r + 2.0 * grow);
                    format!("<rect x=\"{:.3}\" y=\"{:.3}\" width=\"{w:.3}\" height=\"{h:.3}\" rx=\"{:.3}\" fill=\"{fill}\"/>", at.0 - w / 2.0, at.1 - h / 2.0, h / 2.0)
                };
                bar(EDGE_PX, EDGE) + &bar(0.0, colour)
            }
            // measuring: the three dots of the item on the line the digits stand on
            PingView::Measuring => {
                let dots = |grow: f64, fill: &str| -> String {
                    (0..3).map(|i| format!("<circle cx=\"{:.3}\" cy=\"{:.3}\" r=\"{:.3}\" fill=\"{fill}\"/>", at.0 + (f64::from(i) - 1.0) * 4.5 * r, at.1 + cap / 2.0 - r, r + grow)).collect()
                };
                dots(EDGE_PX, EDGE) + &dots(0.0, colour)
            }
        }
    }

    /// The picture of a [`PingView`] (`text = word_svg("off", DIM)` / `word_svg("…", DIM)` / `reading_svg(now)`).
    pub fn svg(&mut self, view: &PingView) -> String {
        let dim = self.colors.hex(Tone::Dim).to_string();
        match view {
            PingView::Off => self.word_svg("off", &dim),
            PingView::Measuring => self.word_svg("\u{2026}", &dim),
            PingView::Reading(now) => self.reading_svg(*now),
        }
    }
}

pub struct PingItem {
    art: PingArt,
    bounds: IRect,
    raster_of: Raster,
    svg: Option<String>,
    raster: Option<Pixmap>,
    ready: Option<(bool, Pixmap)>,
    tooltip: String,
    lit: bool,
    /// how many times the picture was rasterised
    pub renders: u32,
}

impl PingItem {
    /// `picture`: the logical rectangle of the picture (layout `Slot.picture`; natural size [`PingArt::natural`], 47 x 44 at 144 dpi).
    pub fn new(art: PingArt, picture: impl Into<Placed>, dpr: f64) -> PingItem {
        let node: Placed = picture.into();
        let (bounds, _) = picture_box(node, dpr);
        PingItem { art, bounds, raster_of: Raster::new(&node, dpr), svg: None, raster: None, ready: None, tooltip: String::new(), lit: false, renders: 0 }
    }

    /// A new pass of the loop: the device rectangle that looks different now (`None` when the SVG text is the same).
    pub fn apply(&mut self, frame: &Frame) -> Option<IRect> {
        self.tooltip = frame.tooltip.clone();
        let svg = self.art.svg(&frame.ping);
        if self.svg.as_deref() == Some(svg.as_str()) {
            return None;
        }
        let raster = self.raster_of.svg(&svg);
        self.svg = Some(svg);
        self.raster = raster;
        self.ready = None;
        self.renders += 1;
        Some(self.bounds)
    }

    /// `<tool>` of `netq.txt`; empty until the first pass.
    pub fn tooltip(&self) -> &str {
        &self.tooltip
    }

    pub fn svg(&self) -> Option<&str> {
        self.svg.as_deref()
    }

    pub fn drawn(&self) -> Option<&Pixmap> {
        self.raster.as_ref()
    }
}

impl Item for PingItem {
    fn tooltip(&self, now: f64) -> Option<String> {
        let _ = now;
        Some(self.tooltip().to_string()).filter(|t| !t.is_empty())
    }

    fn feed(&mut self, feed: &Feed, _now_ms: i64) -> Option<IRect> {
        match feed {
            Feed::Net(frame) => self.apply(frame),
            _ => None,
        }
    }

    fn kind(&self) -> &str {
        "ping"
    }

    fn bounds(&self) -> IRect {
        self.bounds
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("ping", self.bounds)]
    }

    fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        if self.lit == lit {
            return None;
        }
        self.lit = lit;
        self.ready = None;
        Some(self.bounds)
    }

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        let Some(raster) = &self.raster else { return };
        if self.ready.as_ref().map(|r| r.0) != Some(self.lit) {
            self.ready = Some((self.lit, faded(raster, crate::wayland::input::opacity(self.lit))));
        }
        if let Some((_, pic)) = &self.ready {
            blit_over(canvas, pic, self.bounds.x0, self.bounds.y0, clip);
        }
    }
}
