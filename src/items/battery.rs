//! The battery item (step 2.2c, inventory ITM-013): case, four segments, two digits, the charging bolt, the blink under 15 %,
//! the tooltip. A translation of `desktop-hosts/spectre/bin/panel-battery-render` (the SVG pictures and the state), of the frame
//! choice of `desktop/bin/panel-battery` (D2-013..D2-016) and of the plasmoid's bolt clock (IND:127-133, 281-284).
//!
//! * [`render`] keeps the original's steady and blink SVG texts. Charging frames deliberately have a new animation.
//!   They are rasterised by `render::vector` through the Qt Quick `Image` path (`sourceSize` = `round(logical * dpr)`, the
//!   rule of `oracle/pictures`), once per reading, not per tick.
//! * Time: the wrapper picked the frame from the wall clock at every genmon run, the plasmoid by its animation clock. Here the
//!   item is told the wall clock by [`BatteryItem::tick`] and selects one prepared charging frame every 100 ms.
//!   The picture without digits appears on odd seconds while blinking (`now % 2`).
//! * Data: `data::sysfs::read_reading` on an event (`data::upower`, M1), no 30 s cache and no `ac_watch` poll.

use std::rc::Rc;

use tiny_skia::Pixmap;

use super::art::{self, LevelArt, Motion, Number, Show};
use super::gpu::GpuColors;
use super::{Feed, Item};
use crate::data::power_menu::Mode as PowerMode;
use crate::data::sysfs::{NoBattery, Reading};
use crate::layout::Picture;
use crate::render::frame::{IRect, blit_over};
use crate::render::glyphs::{DIGIT_GAP, Glyphs, PlacedPath, TabularAt};
use super::clock::{picture_box, Placed, Raster};

/// Case, segments and bolt are drawn on this 44 px canvas (`HEIGHT`); `UNIT` scales the font-sized 30-unit case onto it.
const HEIGHT: f64 = 44.0;
const UNIT: f64 = 44.0 / 30.0;
const CASE_LEFT: f64 = 1.1;
const BOLT_RIGHT: f64 = 23.6;
pub const CASE_W: f64 = (BOLT_RIGHT - CASE_LEFT) * UNIT;
/// A segment that is not lit.
const DEAD: &str = "#23404a";
/// y of the band edges of the bolt, bottom to top.
const BOLT_CUTS: [f64; 5] = [26.35, 15.6, 14.0, 12.375, 1.65];
const BOLT_BASE: [(f64, f64); 6] = [(19.0, 2.0), (9.0, 18.0), (15.0, 18.0), (13.0, 29.0), (23.0, 13.0), (17.0, 13.0)];
const BOLT_FRAME_COUNT: usize = 24;
const BOLT_FRAME_MS: i64 = 100;
/// The segments' y from the top (the colours come from the theme: accent `light`, then the window buttons' colours).
const SEGMENT_Y: [&str; 4] = ["7.0", "11.5", "16.0", "20.5"];

/// The room of a picture that stands in the place of the drawn case.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArtPlace {
    /// its size, reference px
    pub w: f64,
    pub h: f64,
    /// the number stands in the picture and not beside it
    pub inside: bool,
    /// what says "on the charger" on it
    pub charger: Charger,
}

/// What says "on the charger" on a picture of the collection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Charger {
    /// the picture has a look of its own for it
    Own,
    /// the drawn bolt, over the picture
    Bolt,
    /// the set's own picture in the bolt's place: its size, reference px
    Picture { w: f64, h: f64 },
}

impl ArtPlace {
    pub fn of(art: &LevelArt) -> ArtPlace {
        let Picture { w, h, .. } = art.natural();
        let charger = match art.bolt() {
            _ if art.has_charging() => Charger::Own,
            // (it stays inside the picture it stands on)
            Some(bolt) => {
                let k = (w / bolt.w).min(h / bolt.h).min(1.0);
                Charger::Picture { w: bolt.w * k, h: bolt.h * k }
            }
            None => Charger::Bolt,
        };
        ArtPlace { w, h, inside: art.number == Number::Inside, charger }
    }
}

impl BatteryTheme {
    /// The height of the picture's canvas; everything on it is centred in it.
    fn canvas(&self) -> f64 {
        self.place.map_or(HEIGHT, |p| p.h.max(HEIGHT))
    }

    /// What of the picture's width is the case or what stands in its place.
    fn icon_width(&self) -> f64 {
        self.place.map_or(CASE_W, |p| p.w)
    }

    /// The left top corner of the drawn 44 px canvas of the case and its bolt: the bolt keeps its size in the middle of a picture.
    fn case_at(&self) -> (f64, f64) {
        const BOLT_MIDDLE: f64 = (16.2 - CASE_LEFT) * UNIT;
        self.place.map_or((0.0, 0.0), |p| ((p.w / 2.0 - BOLT_MIDDLE).max(0.0), (self.canvas() - HEIGHT) / 2.0))
    }

    /// Is the bolt drawn: neither a picture's own look for the charger nor a picture in the bolt's place stands for it.
    fn draws_bolt(&self) -> bool {
        self.place.is_none_or(|p| p.charger == Charger::Bolt)
    }

    /// The picture that stands in the bolt's place: its left top corner and its size, reference px.
    fn bolt_picture(&self) -> Option<(f64, f64, f64, f64)> {
        let place = self.place?;
        let Charger::Picture { w, h } = place.charger else { return None };
        Some(((place.w - w) / 2.0, (self.canvas() - h) / 2.0, w, h))
    }

    /// Where the case and the bolt are drawn, as the attribute of their group.
    fn case_transform(&self) -> String {
        let at = match self.case_at() {
            (0.0, 0.0) => String::new(),
            (x, y) => format!("translate({x:.3} {y:.3}) "),
        };
        format!("{at}scale({UNIT:.5}) translate({} 0)", -CASE_LEFT)
    }
}

/// The theme tokens the battery picture uses (`sky_theme.THEME`; `light` may carry the item's own colour).
#[derive(Clone, Debug, PartialEq)]
pub struct BatteryTheme {
    pub text: String,
    pub dim: String,
    pub muted: String,
    pub background: String,
    pub light: String,
    pub success: String,
    pub warning: String,
    /// The outline of the charged part of the bolt.
    pub orange: String,
    pub danger: String,
    /// `PANEL_GAP_INNER`
    pub gap_inner: f64,
    /// `panel_font`, e.g. `Diablo 18`
    pub panel_font: String,
    /// a picture of the collection (`items::art`) stands in the place of the case and its segments
    pub place: Option<ArtPlace>,
}

impl BatteryTheme {
    /// The tokens of a `theme.json` text; a missing one is an error as the original's `KeyError` at import.
    pub fn from_json(text: &str) -> Result<BatteryTheme, String> {
        let v: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string).ok_or_else(|| format!("theme.json: token `{k}` missing"));
        Ok(BatteryTheme {
            text: s("text")?,
            dim: s("dim")?,
            muted: s("muted")?,
            background: s("background")?,
            light: s("light")?,
            success: s("success")?,
            warning: s("warning")?,
            orange: s("orange")?,
            danger: s("danger")?,
            gap_inner: v.get("panel_gap_inner").and_then(|x| x.as_f64()).ok_or("theme.json: token `panel_gap_inner` missing")?,
            panel_font: s("panel_font")?,
            place: None,
        })
    }

    /// `look("battery").color` replaces `light` (sky_theme.py:25-30).
    pub fn with_light(mut self, colour: Option<&str>) -> BatteryTheme {
        if let Some(c) = colour {
            self.light = c.to_string();
        }
        self
    }
}

/// Which of the rendered pictures is on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// charging below 100 %: the bolt's prepared animation frames
    Fill,
    /// under 15 % on battery: the digits blink
    Blink,
    Steady,
}

impl Mode {
    /// The first line of `panel-battery.state`.
    pub fn word(self) -> &'static str {
        match self {
            Mode::Fill => "fill",
            Mode::Blink => "blink",
            Mode::Steady => "steady",
        }
    }
}

/// What `render()` of the renderer writes: the pictures (SVG texts), the mode and the tooltip.
#[derive(Clone, Debug, PartialEq)]
pub struct Rendered {
    pub mode: Mode,
    /// `panel-battery.svg`
    pub steady: String,
    /// The case, bars and digits without the animated bolt; shared by all charging frames.
    pub base: Option<String>,
    /// `panel-battery-off.svg` (digits hidden), only in blink mode
    pub off: Option<String>,
    /// Prepared charging SVG frames, only in fill mode.
    pub bolt: Option<Vec<String>>,
    /// `Battery: N% (Status)` and, when known, `\nHealth: N% of design capacity` (what the wrapper prints in `<tool>`)
    pub tooltip: String,
    /// the picture's width in reference px
    pub width: f64,
    /// the number that stands over the animated bolt (inside a picture; else empty)
    pub over: String,
}

impl Rendered {
    /// `panel-battery.state` as the renderer writes it (the fixture seam): mode, epoch seconds, adapter signature, tooltip.
    pub fn state_text(&self, epoch_secs: i64, ac_signature: &str) -> String {
        format!("{}\n{}\n{}\n{}\n", self.mode.word(), epoch_secs, ac_signature, self.tooltip)
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Python number formatting
// ---------------------------------------------------------------------------------------------------------------------

/// Python's `format(x, "g")`: six significant digits, trailing zeros dropped.
pub fn fmt_g(x: f64) -> String {
    if x == 0.0 {
        return "0".to_string();
    }
    let sci = format!("{x:.5e}");
    let (mant, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let trim = |s: &str| -> String { if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() } };
    if !(-4..6).contains(&exp) {
        return format!("{}e{}{:02}", trim(mant), if exp < 0 { '-' } else { '+' }, exp.abs());
    }
    trim(&format!("{:.*}", (5 - exp) as usize, x))
}

// ---------------------------------------------------------------------------------------------------------------------
// the picture
// ---------------------------------------------------------------------------------------------------------------------

fn bolt_points() -> Vec<(f64, f64)> {
    BOLT_BASE.iter().map(|&(x, y)| (x, 1.65 + (y - 2.0) * (26.35 - 1.65) / 27.0)).collect()
}

/// The polygon cut to `low <= y <= high` (Sutherland-Hodgman against two horizontals): QtSvg ignores clip-path, so the bands are real paths.
fn slab(points: &[(f64, f64)], low: f64, high: f64) -> Vec<(f64, f64)> {
    fn cut(poly: &[(f64, f64)], inside: impl Fn((f64, f64)) -> bool, edge: f64) -> Vec<(f64, f64)> {
        let mut out = Vec::new();
        for (index, &current) in poly.iter().enumerate() {
            let before = poly[(index + poly.len() - 1) % poly.len()];
            if inside(current) != inside(before) {
                let t = (edge - before.1) / (current.1 - before.1);
                out.push((before.0 + t * (current.0 - before.0), edge));
            }
            if inside(current) {
                out.push(current);
            }
        }
        out
    }
    let lower = cut(points, |p| p.1 >= low, low);
    cut(&lower, |p| p.1 <= high, high)
}

fn path_d(points: &[(f64, f64)]) -> String {
    let body: Vec<String> = points.iter().map(|&(x, y)| format!("{} {:.3}", fmt_g(x), y)).collect();
    format!("M{}z", body.join(" "))
}

#[derive(Clone, Copy)]
enum BoltPaint {
    Steady,
    Animated(usize),
    Absent,
}

/// Top and bottom of the bolt polygon in the 30-unit drawing (y grows downwards).
const BOLT_TOP: f64 = BOLT_CUTS[4];
const BOLT_BOTTOM: f64 = BOLT_CUTS[0];
/// Width of the front's transition: 0.7 units is about one logical pixel on the 44 px picture.
const EDGE: f64 = 0.7;
/// Frames 0..FILL_FRAMES-1: the front rises; FILL_FRAMES-1..HOLD_END: the bolt is full; then the charge leaves through the tip
/// in `LEAVE_FRAMES` steps; the rest of the 24-frame cycle is the empty pause.
const FILL_FRAMES: usize = 15;
const HOLD_END: usize = 17;
const LEAVE_FRAMES: usize = 5;
/// Share of the bolt's area that is charged in frame 0 (the thin tip is skipped so the first frame already shows charge).
const FILL_START: f64 = 0.19;
/// The charged area follows `1 - (1 - t)^FILL_POWER`: quick at the start, slowing towards the top.
const FILL_POWER: f64 = 1.5;

/// Area of the polygon (shoelace).
fn polygon_area(points: &[(f64, f64)]) -> f64 {
    let n = points.len();
    (0..n).map(|i| points[i].0 * points[(i + 1) % n].1 - points[(i + 1) % n].0 * points[i].1).sum::<f64>().abs() / 2.0
}

/// Area of the bolt that lies below `y`.
fn area_below(points: &[(f64, f64)], y: f64) -> f64 {
    let part = slab(points, y, BOLT_BOTTOM);
    if part.len() < 3 { 0.0 } else { polygon_area(&part) }
}

/// The y at which `share` of the bolt's area lies below (found by bisection; y grows downwards).
fn y_for_area_below(points: &[(f64, f64)], share: f64) -> f64 {
    let target = share * polygon_area(points);
    let (mut low, mut high) = (BOLT_TOP, BOLT_BOTTOM);
    for _ in 0..40 {
        let mid = (low + high) / 2.0;
        if area_below(points, mid) > target { low = mid } else { high = mid }
    }
    (low + high) / 2.0
}

/// The charged part of the bolt in `frame` as `(top, bottom)` y of its two soft edges, or `None` when the bolt is empty.
/// Both fronts are placed by area, not by height: the bolt is thin at its tips, and a front that moves evenly in height would
/// seem to stand still there (and the charge would vanish in one step through the tip).
fn charge_span(frame: usize) -> Option<(f64, f64)> {
    let below = BOLT_BOTTOM + EDGE;
    let above = BOLT_TOP - EDGE;
    if frame < FILL_FRAMES - 1 {
        let t = frame as f64 / (FILL_FRAMES - 1) as f64;
        let wanted = FILL_START + (1.0 - FILL_START) * (1.0 - (1.0 - t).powf(FILL_POWER));
        Some((y_for_area_below(&bolt_points(), wanted), below))
    } else if frame < HOLD_END {
        Some((above, below))
    } else if frame < HOLD_END + LEAVE_FRAMES {
        // the charge that is left after this step; the lower edge climbs so that it shrinks evenly in area
        let left = 1.0 - (frame - HOLD_END + 1) as f64 / (LEAVE_FRAMES + 1) as f64;
        Some((above, y_for_area_below(&bolt_points(), 1.0 - left)))
    } else {
        None
    }
}

/// The animated bolt: an empty bolt is only its outline (muted). The charge is the bolt polygon filled by one vertical gradient
/// whose two ramps (`EDGE` wide, the same colour with alpha 0 to 1) are the soft front and the soft tail; the outline is drawn
/// a second time in orange by the same ramps, so it burns exactly where the charge is. A path per layer, no stacked slices.
fn animated_bolt(theme: &BatteryTheme, points: &[(f64, f64)], frame: usize) -> String {
    let path = path_d(points);
    let outline = |paint: &str| format!("<path d=\"{path}\" fill=\"none\" stroke=\"{paint}\" stroke-width=\"1.1\" stroke-linejoin=\"round\"/>");
    let Some((top, bottom)) = charge_span(frame) else {
        return outline(&theme.muted);
    };
    let (from, to) = (BOLT_TOP - 3.0, BOLT_BOTTOM + 3.0);
    let at = |y: f64| ((y - from) / (to - from)).clamp(0.0, 1.0);
    let gradient = |id: &str, colour: &str| {
        let stop = |y: f64, alpha: u8| format!("<stop offset=\"{:.5}\" stop-color=\"{colour}\" stop-opacity=\"{alpha}\"/>", at(y));
        format!(
            "<linearGradient id=\"{id}\" gradientUnits=\"userSpaceOnUse\" x1=\"0\" y1=\"{from}\" x2=\"0\" y2=\"{to}\">{}{}{}{}</linearGradient>",
            stop(top - EDGE / 2.0, 0),
            stop(top + EDGE / 2.0, 1),
            stop(bottom - EDGE / 2.0, 1),
            stop(bottom + EDGE / 2.0, 0),
        )
    };
    format!(
        "<defs>{}{}</defs><path d=\"{path}\" fill=\"url(#charge)\"/>{}{}",
        gradient("charge", &theme.warning),
        gradient("ember", &theme.orange),
        outline(&theme.muted),
        outline("url(#ember)"),
    )
}

/// The charged part of a picture in the bolt's place in `frame`, from the top of the picture (0) to its bottom (1): the bolt's own
/// fronts, so both tell one story.
fn charge_part(frame: usize) -> Option<(f64, f64)> {
    let part = |y: f64| ((y - BOLT_TOP) / (BOLT_BOTTOM - BOLT_TOP)).clamp(0.0, 1.0);
    charge_span(frame).map(|(top, bottom)| (part(top), part(bottom)))
}

/// The number that stands over the bolt, alone on the picture's canvas.
fn over_svg(theme: &BatteryTheme, width: f64, over: &str) -> String {
    let h = theme.canvas();
    format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width:.3}\" height=\"{h}\" viewBox=\"0 0 {width:.3} {h}\">{over}</svg>")
}

fn bolt_layer_svg(theme: &BatteryTheme, width: f64, frame: usize, over: &str) -> String {
    let bolt = animated_bolt(theme, &bolt_points(), frame);
    let (h, at) = (theme.canvas(), theme.case_transform());
    format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width:.3}\" height=\"{h}\" viewBox=\"0 0 {width:.3} {h}\"><g transform=\"{at}\">{bolt}</g>{over}</svg>")
}

/// How many of the four segments are lit, from the bottom, by quarters: 1..=25 % one, 26..=50 two, 51..=75 three, 76+ four,
/// 0 for an empty battery (`ceil(pct / 25)`, as the CPU item). Owner 26.11: the original's `round(pct / 25)` showed 35 % as one
/// red segment.
pub fn lit_segments(pct: i64) -> usize {
    if pct > 0 { ((pct + 24) / 25).clamp(1, 4) as usize } else { 0 }
}

/// What one reading puts into every picture of its set.
#[derive(Clone, Copy)]
struct State<'a> {
    pct: i64,
    plugged: bool,
    digits: &'a str,
    colour: &'a str,
}

struct Pen<'a> {
    theme: &'a BatteryTheme,
    scale: f64,
    width: f64,
    baseline: f64,
    x: f64,
    /// the power mode's mark, the same in every picture of the set
    mark: &'a str,
}

impl Pen<'_> {
    fn segment_colour(&self, index: usize) -> &str {
        [&self.theme.light, &self.theme.success, &self.theme.warning, &self.theme.danger][index]
    }

    /// The digits take the colour of the topmost lit segment; an empty battery reads in the danger colour.
    fn digit_colour(&self, pct: i64) -> &str {
        match lit_segments(pct) {
            0 => &self.theme.danger,
            lit => self.segment_colour(4 - lit),
        }
    }

    fn inside(&self) -> bool {
        self.theme.place.is_some_and(|p| p.inside)
    }

    /// The number: over a picture it is nearly white in a dark edge, for the liquid behind it has a colour of its own.
    fn number(&self, paths: &str, colour: &str, scale: f64) -> String {
        if !self.inside() {
            return format!("<g fill=\"{colour}\">{paths}</g>");
        }
        format!("<g fill=\"{EDGE_DARK}\" stroke=\"{EDGE_DARK}\" stroke-width=\"{:.3}\" stroke-linejoin=\"round\">{paths}</g><g fill=\"{INSIDE}\">{paths}</g>", 4.0 / scale)
    }

    /// The number of the reading, or what stands in its place at 100 %.
    fn digits(&self, glyphs: &mut Glyphs, state: &State<'_>) -> String {
        let State { pct, digits, colour, .. } = *state;
        let t = self.theme;
        if pct >= 100 {
            // «MAX» of a maxed-out Diablo attribute, smaller, exactly in the place of the two digits (owner 18.12)
            let room = glyphs.tabular_width(2, self.scale, DIGIT_GAP);
            let scale = self.scale * (room / glyphs.text_width(FULL, self.scale)).min(1.0);
            let baseline = (t.canvas() + glyphs.cap() * scale) / 2.0;
            let paths: String = glyphs.text_paths(FULL, self.x, baseline, scale).iter().map(PlacedPath::svg).collect();
            self.number(&paths, colour, scale)
        } else {
            // in a picture one digit stands in its middle, not at the place of the tens
            let cells = if self.inside() { digits.len() } else { 2 };
            let x = self.x + (glyphs.tabular_width(2, self.scale, DIGIT_GAP) - glyphs.tabular_width(cells, self.scale, DIGIT_GAP)) / 2.0;
            let at = TabularAt { x, baseline: self.baseline, gap: DIGIT_GAP, cells: Some(cells), align_right: false };
            let paths: String = glyphs.tabular_paths(digits, at, self.scale).iter().map(PlacedPath::svg).collect();
            self.number(&paths, colour, self.scale)
        }
    }

    /// `write_icon`: one picture, every state on the same canvas.
    fn icon(&self, glyphs: &mut Glyphs, state: &State<'_>, hide_digits: bool, bolt_paint: BoltPaint) -> String {
        let State { pct, plugged, .. } = *state;
        let lit = lit_segments(pct);
        let t = self.theme;
        let case = format!(
            "<g fill=\"none\" stroke=\"{}\" stroke-width=\"1.8\" stroke-linejoin=\"round\"><rect x=\"2\" y=\"4\" width=\"16\" height=\"22\" rx=\"2\"/><path d=\"M7 4V2h6v2\"/></g>",
            t.text
        );
        let case = if t.place.is_some() { String::new() } else { case };
        let mut bars = String::new();
        for (index, y) in SEGMENT_Y.iter().enumerate().filter(|_| t.place.is_none()) {
            let on = index >= 4 - lit;
            bars.push_str(&format!("<rect x=\"5\" y=\"{y}\" width=\"10\" height=\"3\" rx=\".7\" fill=\"{}\"/>", if on { self.segment_colour(index) } else { DEAD }));
        }
        let mut bolt = String::new();
        if plugged && t.draws_bolt() {
            let points = bolt_points();
            bolt = match bolt_paint {
                BoltPaint::Absent => String::new(),
                // one bolt in every state: at rest it is the charged bolt of the animation (owner 18.12: two shapes looked like two icons)
                BoltPaint::Steady => animated_bolt(t, &points, FILL_FRAMES),
                BoltPaint::Animated(frame) => animated_bolt(t, &points, frame),
            };
        }
        let number = if hide_digits { String::new() } else { self.digits(glyphs, state) };
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w:.3}\" height=\"{h}\" viewBox=\"0 0 {w:.3} {h}\"><g transform=\"{at}\">{case}{bars}{bolt}</g>{number}{mark}</svg>",
            w = self.width,
            h = t.canvas(),
            at = t.case_transform(),
            mark = self.mark,
        )
    }
}

/// The number inside a picture and its edge.
const INSIDE: &str = "#fff6de";
const EDGE_DARK: &str = "#0c0806";
/// The part of a picture's width the number inside it may take.
const INSIDE_PART: f64 = 0.66;

/// What stands in the place of the digits at 100 %.
const FULL: &str = "MAX";
/// The mark of the power mode at the top right of the digits, like a degree sign: its size and the gap before it, reference px.
const MARK: f64 = 13.0;
const MARK_GAP: f64 = 3.0;
/// How far the mark rises over the digits' top.
const MARK_RISE: f64 = 5.0;
/// What the mark adds to the picture's width (none while no power profile is known).
pub const MARK_ROOM: f64 = MARK + MARK_GAP;

/// The mode's mark on a 10-unit square: a rocket, «67», a leaf; solid shapes, for lines this small would be hairs. `Auto` is not
/// a mode of its own here: the mark is the profile Auto has picked.
fn mark_svg(theme: &BatteryTheme, glyphs: &mut Glyphs, mode: PowerMode, x: f64, y: f64) -> String {
    // the colour says the mode before the shape is made out (owner 25.12: the marks are small): what burns the battery is red,
    // what spares it is green
    let fill = match mode {
        PowerMode::Performance => &theme.danger,
        PowerMode::Balanced => &theme.warning,
        PowerMode::PowerSaver => &theme.success,
        PowerMode::Auto => return String::new(),
    };
    let shape = match mode {
        PowerMode::Performance => "<path fill-rule=\"evenodd\" d=\"M5 0.3C7.4 2 8 4.6 7.4 7.2L9 9.4L6.6 8.8H3.4L1 9.4L2.6 7.2C2 4.6 2.6 2 5 0.3ZM5 3.1A1.1 1.1 0 1 0 5 5.3A1.1 1.1 0 1 0 5 3.1Z\"/>".to_string(),
        PowerMode::PowerSaver => format!("<path d=\"M1 9C0.4 4.4 3.6 0.9 9.3 0.7C9.5 6.2 6.2 9.6 1 9Z\"/><path d=\"M1.6 8.4L6.4 3.6\" stroke=\"{}\" stroke-width=\"0.9\" fill=\"none\"/>", theme.background),
        PowerMode::Balanced => {
            let scale = 10.0 / glyphs.text_width("67", 1.0);
            glyphs.text_paths("67", 0.0, (10.0 + glyphs.cap() * scale) / 2.0, scale).iter().map(PlacedPath::svg).collect()
        }
        PowerMode::Auto => return String::new(),
    };
    format!("<g fill=\"{fill}\" transform=\"translate({x:.3} {y:.3}) scale({:.3})\">{shape}</g>", MARK / 10.0)
}

/// The size of the digits when the font setting names none, pt.
const FALLBACK_PT: f64 = 11.0;

/// [`render_with`] without a power mode.
pub fn render(reading: &Reading, theme: &BatteryTheme, glyphs: &mut Glyphs, dpi: f64) -> Rendered {
    render_with(reading, None, theme, glyphs, dpi)
}

/// `render(pct, status, plugged, health, ac_state)` of the renderer, as values instead of files. `dpi` is `sky_text.dpi()` (144 on the
/// owner's machine: Xft.dpi of `~/.Xresources`, M13).
pub fn render_with(reading: &Reading, mode: Option<PowerMode>, theme: &BatteryTheme, glyphs: &mut Glyphs, dpi: f64) -> Rendered {
    let full = reading.pct >= 100;
    let shown = if full { 100 } else { reading.pct };
    let digits = shown.to_string();
    let blink = shown < 15 && !reading.plugged;
    // while the machine saves power the bolt of a charging battery stands still: nothing is redrawn for it (owner 25.12)
    let saving = mode == Some(PowerMode::PowerSaver);
    // (a picture with a look of its own for the charger has nothing over it that fills)
    let filling = !saving && theme.place.is_none_or(|p| p.charger != Charger::Own) && reading.plugged && shown < 100 && reading.status.eq_ignore_ascii_case("Charging");

    // a font setting without a size gives the size the panel's own theme has, not invisible digits
    let em_px = glyphs.em_px(&theme.panel_font, dpi).unwrap_or(FALLBACK_PT * dpi / 72.0);
    let mut scale = em_px / f64::from(glyphs.em());
    let icon_w = theme.icon_width();
    let (x, digits_end) = if theme.place.is_some_and(|p| p.inside) {
        scale = scale.min(INSIDE_PART * icon_w / glyphs.tabular_width(2, 1.0, 0.0));
        ((icon_w - glyphs.tabular_width(2, scale, DIGIT_GAP)) / 2.0, icon_w)
    } else {
        let x = icon_w + theme.gap_inner;
        (x, x + glyphs.tabular_width(2, scale, DIGIT_GAP))
    };
    let baseline = (theme.canvas() + glyphs.cap() * scale) / 2.0;
    let mode = mode.filter(|m| *m != PowerMode::Auto);
    let mark = mode.map_or_else(String::new, |m| mark_svg(theme, glyphs, m, digits_end + MARK_GAP, baseline - glyphs.cap() * scale - MARK_RISE));
    let width = digits_end + if mode.is_some() { MARK_ROOM } else { 0.0 };
    let pen = Pen { theme, scale, width, baseline, x, mark: &mark };
    let colour = pen.digit_colour(shown).to_string();

    let state = State { pct: shown, plugged: reading.plugged, digits: &digits, colour: &colour };
    let steady = pen.icon(glyphs, &state, false, BoltPaint::Steady);
    let base = filling.then(|| pen.icon(glyphs, &state, false, BoltPaint::Absent));
    let bolt = filling.then(|| (0..BOLT_FRAME_COUNT).map(|frame| pen.icon(glyphs, &state, false, BoltPaint::Animated(frame))).collect());
    let off = blink.then(|| pen.icon(glyphs, &state, true, BoltPaint::Steady));
    let over = if filling && pen.inside() { pen.digits(glyphs, &state) } else { String::new() };
    let health = reading.health.map(|h| format!("\nHealth: {h}% of design capacity")).unwrap_or_default();
    let mode = if blink {
        Mode::Blink
    } else if filling {
        Mode::Fill
    } else {
        Mode::Steady
    };
    Rendered { mode, steady, base, off, bolt, tooltip: format!("Battery: {shown}% ({}){health}", reading.status), width, over }
}

/// The width of the picture without the mark of a power mode, reference px: every charge has it.
pub fn natural_width(theme: &BatteryTheme, glyphs: &mut Glyphs, dpi: f64) -> f64 {
    let icon_w = theme.icon_width();
    if theme.place.is_some_and(|p| p.inside) {
        return icon_w;
    }
    let scale = glyphs.em_px(&theme.panel_font, dpi).unwrap_or(FALLBACK_PT * dpi / 72.0) / f64::from(glyphs.em());
    icon_w + theme.gap_inner + glyphs.tabular_width(2, scale, DIGIT_GAP)
}

/// What the wrapper's frame choice puts on screen at `now_ms` (D2-013..D2-015).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Steady,
    Off,
    Bolt(usize),
}

pub fn pick(mode: Mode, now_ms: i64) -> Pick {
    match mode {
        Mode::Fill => Pick::Bolt(now_ms.div_euclid(BOLT_FRAME_MS).rem_euclid(BOLT_FRAME_COUNT as i64) as usize),
        Mode::Blink if now_ms.div_euclid(1000).rem_euclid(2) == 1 => Pick::Off,
        _ => Pick::Steady,
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// the item
// ---------------------------------------------------------------------------------------------------------------------

/// Both item opacities are prepared with the reading. A timer tick only selects a pixmap.
struct Prepared {
    full: Pixmap,
    compact: Pixmap,
}

impl Prepared {
    fn at(&self, lit: bool) -> &Pixmap {
        if lit { &self.full } else { &self.compact }
    }
}

/// The rasterised pictures of one [`Rendered`].
struct Pictures {
    steady: Prepared,
    /// the second and the further frames of a picture of the collection that moves
    frames: Vec<Prepared>,
    off: Option<Prepared>,
    /// The distinct cropped bolt layers; frames that look the same (the hold, the empty pause) share one.
    bolt: Vec<Prepared>,
    /// Frame number to its entry in `bolt`.
    bolt_frame: Vec<usize>,
    bolt_origin: (i32, i32),
}

impl Pictures {
    /// The whole picture without the bolt layer, in this frame of its movement.
    fn steady_at(&self, frame: usize) -> &Prepared {
        frame.checked_sub(1).and_then(|n| self.frames.get(n)).unwrap_or(&self.steady)
    }

    fn bolt_layer(&self, frame: usize) -> Option<&Prepared> {
        self.bolt.get(*self.bolt_frame.get(frame)?)
    }

    /// Bytes of pixel data held for the charging animation (the static picture and all cropped layers, both opacities).
    #[cfg(test)]
    fn pixel_bytes(&self) -> usize {
        let both = |p: &Prepared| p.full.data().len() + p.compact.data().len();
        both(&self.steady) + self.bolt.iter().map(both).sum::<usize>()
    }
}

/// Crop the prepared animation to the bolt's device-pixel rectangle (of a picture in the bolt's place: to the picture's). Both opacity
/// variants share the same bounds; the case and digits live in one static pixmap.
fn bolt_crop(theme: &BatteryTheme, full: &Pixmap, svg_width: f64) -> (u32, u32, u32, u32) {
    let sx = f64::from(full.width()) / svg_width;
    let sy = f64::from(full.height()) / theme.canvas();
    if let Some((x, y, w, h)) = theme.bolt_picture() {
        let (x0, y0) = (((x * sx).round().max(0.0) as u32).min(full.width() - 1), ((y * sy).round().max(0.0) as u32).min(full.height() - 1));
        let (w, h) = ((w * sx).round().max(1.0) as u32, (h * sy).round().max(1.0) as u32);
        return (x0, y0, (x0 + w).min(full.width()), (y0 + h).min(full.height()));
    }
    let (left, top) = theme.case_at();
    let x0 = ((left + (8.3 - CASE_LEFT) * UNIT) * sx).floor().max(0.0) as u32;
    let x1 = ((left + (24.1 - CASE_LEFT) * UNIT) * sx).ceil().min(f64::from(full.width())) as u32;
    let y0 = ((top + UNIT) * sy).floor().max(0.0) as u32;
    let y1 = ((top + 27.2 * UNIT) * sy).ceil().min(f64::from(full.height())) as u32;
    (x0, y0, x1, y1)
}

fn crop_pixmap(full: &Pixmap, crop: (u32, u32, u32, u32)) -> Option<Pixmap> {
    let (x0, y0, x1, y1) = crop;
    let mut part = Pixmap::new(x1 - x0, y1 - y0)?;
    let width = (x1 - x0) as usize * 4;
    for y in y0..y1 {
        let src = ((y * full.width() + x0) * 4) as usize;
        let dst = ((y - y0) * (x1 - x0) * 4) as usize;
        part.data_mut()[dst..dst + width].copy_from_slice(&full.data()[src..src + width]);
    }
    Some(part)
}

pub struct BatteryItem {
    bounds: IRect,
    raster_of: Raster,
    theme: BatteryTheme,
    glyphs: Glyphs,
    dpi: f64,
    /// the two facts the picture is drawn from: the reading (`None` without a battery) and the power profile in force
    reading: Option<Reading>,
    power: Option<PowerMode>,
    rendered: Option<Rendered>,
    pictures: Option<Pictures>,
    pick: Pick,
    lit: bool,
    art: Option<(Rc<LevelArt>, GpuColors)>,
    /// what the collection's picture shows in `pictures` (`None`: there is none)
    pictured: Option<Show>,
    hover: bool,
    motion: Motion,
}

impl BatteryItem {
    /// `picture`: the logical rectangle of the picture in the panel (layout `Slot.picture`). `dpi` = Xft.dpi (144).
    pub fn new(picture: impl Into<Placed>, dpr: f64, theme: BatteryTheme, glyphs: Glyphs, dpi: f64) -> BatteryItem {
        let art: Placed = picture.into();
        let (bounds, _) = picture_box(art, dpr);
        BatteryItem { bounds, raster_of: Raster::new(&art, dpr), theme, glyphs, dpi, reading: None, power: None, rendered: None, pictures: None, pick: Pick::Steady, lit: false, art: None, pictured: None, hover: false, motion: Motion::default() }
    }

    /// A picture of the collection in the place of the case (`None`: the case).
    pub fn with_art(mut self, art: Option<Rc<LevelArt>>) -> BatteryItem {
        self.theme.place = art.as_deref().map(ArtPlace::of);
        let colours = GpuColors::of([&self.theme.danger, &self.theme.warning, &self.theme.success, &self.theme.light], &self.theme.muted);
        self.art = art.zip(colours);
        self
    }

    /// A new look at the power supplies (an event of `data::upower`, or the start). `now_ms` is the displayed wall clock. Answers with
    /// the device rectangle that looks different now. No battery: nothing is drawn and the tooltip is empty (the renderer exits 1 and the
    /// wrapper prints an empty indicator, D2-012/D2-052).
    pub fn set_reading(&mut self, reading: Result<Reading, NoBattery>, now_ms: i64) -> Option<IRect> {
        self.reading = reading.ok();
        self.redraw(now_ms)
    }

    /// The power profile in force changed.
    pub fn set_power_mode(&mut self, mode: Option<PowerMode>, now_ms: i64) -> Option<IRect> {
        self.power = mode;
        self.redraw(now_ms)
    }

    fn redraw(&mut self, now_ms: i64) -> Option<IRect> {
        let new = self.reading.as_ref().map(|r| render_with(r, self.power, &self.theme, &mut self.glyphs, self.dpi));
        if new == self.rendered {
            return None;
        }
        // (a picture of the collection is no part of the texts: on and off the charger it can differ where they do not)
        let pictured = self.art.as_ref().map(|(art, _)| art.seen(self.show()));
        let same_pictures = pictured == self.pictured
            && match (&new, &self.rendered) {
                (Some(n), Some(o)) => (&n.steady, &n.base, &n.off, &n.bolt, n.mode) == (&o.steady, &o.base, &o.off, &o.bolt, o.mode),
                _ => false,
            };
        if !same_pictures {
            self.pictures = new.as_ref().and_then(|n| self.rasterise(n));
        }
        self.pictured = pictured;
        let old_pick = self.pick;
        self.rendered = new;
        self.pick = self.rendered.as_ref().map_or(Pick::Steady, |r| pick(r.mode, now_ms));
        let moved = self.turn();
        // a tooltip that changed alone draws nothing new
        (!same_pictures || old_pick != self.pick || moved).then_some(self.bounds)
    }

    /// The movement of a picture of the collection for what it shows now; is another frame of it seen than before?
    fn turn(&mut self) -> bool {
        let moves = self.art.as_ref().and_then(|(art, _)| art.moves(self.show(), self.hover));
        self.motion.set(moves)
    }

    /// What a picture of the collection has to show for the reading.
    fn show(&self) -> Show {
        let level = |r: &Reading| r.pct as f64 / 100.0;
        self.reading.as_ref().map_or(Show::None, |r| if r.plugged { Show::Charging(level(r)) } else { Show::Level(level(r)) })
    }

    fn rasterise(&self, r: &Rendered) -> Option<Pictures> {
        // the set's picture in the bolt's place and where it stands in a picture `full`
        let own_bolt = |full: &Pixmap, lit: Option<(f64, f64)>| {
            self.theme.bolt_picture()?;
            let at = bolt_crop(&self.theme, full, r.width);
            Some((self.art.as_ref()?.0.bolt_drawn(lit, at.2 - at.0, at.3 - at.1)?, at))
        };
        // `whole_bolt`: on the charger with nothing to fill, the picture in the bolt's place stands whole
        let one = |svg: &str, whole_bolt: bool, frame: usize| {
            let mut full = self.raster_of.svg(svg)?;
            if let Some(((art, colours), place)) = self.art.as_ref().zip(self.theme.place) {
                let px = f64::from(full.height()) / self.theme.canvas();
                let mut picture = art.drawn(self.show(), frame, colours, (place.w * px).round() as u32, (place.h * px).round() as u32)?;
                let mut top = ((self.theme.canvas() - place.h) / 2.0 * px).round() as i32;
                if let Some((bolt, at)) = own_bolt(&full, Some((0.0, 1.0))).filter(|_| whole_bolt) {
                    let whole = IRect::new(0, 0, full.width() as i32, full.height() as i32);
                    let mut both = Pixmap::new(full.width(), full.height())?;
                    blit_over(&mut both, &picture, 0, top, whole);
                    blit_over(&mut both, &bolt, at.0 as i32, at.1 as i32, whole);
                    (picture, top) = (both, 0);
                }
                full = art::under(&full, &picture, (0, top))?;
            }
            let compact = crate::render::vector::fade(&full, crate::wayland::input::opacity(false));
            Some(Prepared { full, compact })
        };
        let plugged = self.reading.as_ref().is_some_and(|r| r.plugged);
        let (base, whole_bolt) = (r.base.as_deref().unwrap_or(&r.steady), plugged && r.bolt.is_none());
        let steady = one(base, whole_bolt, 0)?;
        let moves = self.art.as_ref().and_then(|(art, _)| art.moves(self.show(), true));
        let frames = (1..moves.map_or(1, |m| m.frames)).map(|n| one(base, whole_bolt, n)).collect::<Option<Vec<_>>>()?;
        let (mut bolt, mut bolt_frame) = (Vec::new(), Vec::new());
        let mut bolt_origin = (0, 0);
        if let Some(frames) = &r.bolt {
            let crop = bolt_crop(&self.theme, &steady.full, r.width);
            bolt_origin = (crop.0 as i32, crop.1 as i32);
            // (the number of a picture stands over what is in the bolt's place)
            let number = if self.theme.bolt_picture().is_some() && !r.over.is_empty() {
                Some(crop_pixmap(&self.raster_of.svg(&over_svg(&self.theme, r.width, &r.over))?, crop)?)
            } else {
                None
            };
            for frame in 0..frames.len() {
                let full = match own_bolt(&steady.full, charge_part(frame)) {
                    Some((mut bolt, _)) => {
                        if let Some(number) = &number {
                            let whole = IRect::new(0, 0, bolt.width() as i32, bolt.height() as i32);
                            blit_over(&mut bolt, number, 0, 0, whole);
                        }
                        bolt
                    }
                    None => crop_pixmap(&self.raster_of.svg(&bolt_layer_svg(&self.theme, r.width, frame, &r.over))?, crop)?,
                };
                match bolt.iter().position(|p: &Prepared| p.full.data() == full.data()) {
                    Some(same) => bolt_frame.push(same),
                    None => {
                        let compact = crate::render::vector::fade(&full, crate::wayland::input::opacity(false));
                        bolt_frame.push(bolt.len());
                        bolt.push(Prepared { full, compact });
                    }
                }
            }
        }
        Some(Pictures {
            steady,
            frames,
            off: r.off.as_deref().and_then(|svg| one(svg, false, 0)),
            bolt,
            bolt_frame,
            bolt_origin,
        })
    }

    /// The wall clock moved (the item's own timer, [`Self::tick_period_ms`]): the frame or the blink phase may have changed.
    pub fn tick(&mut self, now_ms: i64) -> Option<IRect> {
        let want = self.rendered.as_ref().map_or(Pick::Steady, |r| pick(r.mode, now_ms));
        let moved = self.motion.tick(now_ms);
        (std::mem::replace(&mut self.pick, want) != want || moved).then_some(self.bounds)
    }

    /// How often the item wants [`Self::tick`] right now: 100 ms while charging, 1000 ms while blinking, else never; more often when a
    /// picture of the collection moves faster.
    pub fn tick_period_ms(&self) -> Option<u32> {
        let own = match self.rendered.as_ref()?.mode {
            Mode::Fill => Some(BOLT_FRAME_MS as u32),
            Mode::Blink => Some(1000),
            Mode::Steady => None,
        };
        own.into_iter().chain(self.motion.period_ms()).min()
    }

    /// The whole picture as `paint_dynamic` puts it on the canvas (the bolt layer over the static picture), for tests and previews.
    pub fn composed(&self) -> Option<Pixmap> {
        let base = self.shown()?;
        let mut out = Pixmap::new(base.width(), base.height())?;
        let whole = IRect::new(0, 0, base.width() as i32, base.height() as i32);
        blit_over(&mut out, base, 0, 0, whole);
        if let (Pick::Bolt(frame), Some(pictures)) = (self.pick, &self.pictures)
            && let Some(bolt) = pictures.bolt_layer(frame)
        {
            blit_over(&mut out, bolt.at(self.lit), pictures.bolt_origin.0, pictures.bolt_origin.1, whole);
        }
        Some(out)
    }

    /// Tooltip text (`<tool>`): empty without a battery.
    pub fn tooltip(&self) -> &str {
        self.rendered.as_ref().map_or("", |r| r.tooltip.as_str())
    }

    /// The picture's natural size in reference px (`<size>` of genmond), `None` without a battery.
    pub fn natural_size(&self) -> Option<(f64, f64)> {
        self.rendered.as_ref().map(|r| (r.width, HEIGHT))
    }

    pub fn mode(&self) -> Option<Mode> {
        self.rendered.as_ref().map(|r| r.mode)
    }

    pub fn current_pick(&self) -> Pick {
        self.pick
    }

    /// The selected prepared whole picture. While charging this is the picture without the bolt; the cropped bolt layer
    /// is laid over it at paint time (see [`Self::composed`]).
    pub fn shown(&self) -> Option<&Pixmap> {
        let pictures = self.pictures.as_ref()?;
        let picture = match self.pick {
            Pick::Off => pictures.off.as_ref(),
            Pick::Bolt(_) => None,
            Pick::Steady => None,
        }
        .unwrap_or_else(|| pictures.steady_at(self.motion.frame()));
        Some(picture.at(self.lit))
    }
}

impl Item for BatteryItem {
    fn tooltip(&self, now: f64) -> Option<String> {
        let _ = now;
        Some(self.tooltip().to_string()).filter(|t| !t.is_empty())
    }

    fn feed(&mut self, feed: &Feed, now_ms: i64) -> Option<IRect> {
        match feed {
            Feed::Battery(reading) => self.set_reading(reading.clone(), now_ms),
            Feed::PowerMode(mode) => self.set_power_mode(*mode, now_ms),
            _ => None,
        }
    }

    fn tick_period_ms(&self) -> Option<u32> {
        BatteryItem::tick_period_ms(self)
    }

    fn on_tick(&mut self, now_ms: i64) -> Option<IRect> {
        self.tick(now_ms)
    }

    fn set_hover(&mut self, hover: bool) -> Option<IRect> {
        self.hover = hover;
        self.turn().then_some(self.bounds)
    }

    fn kind(&self) -> &str {
        "battery"
    }

    fn bounds(&self) -> IRect {
        self.bounds
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("battery", self.bounds)]
    }

    fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        if self.lit == lit {
            return None;
        }
        self.lit = lit;
        self.pictures.is_some().then_some(self.bounds)
    }

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        if let Some(pictures) = &self.pictures {
            if let Pick::Bolt(index) = self.pick {
                blit_over(canvas, pictures.steady_at(self.motion.frame()).at(self.lit), self.bounds.x0, self.bounds.y0, clip);
                if let Some(bolt) = pictures.bolt_layer(index) {
                    blit_over(canvas, bolt.at(self.lit), self.bounds.x0 + pictures.bolt_origin.0, self.bounds.y0 + pictures.bolt_origin.1, clip);
                }
            } else if let Some(p) = self.shown() {
                blit_over(canvas, p, self.bounds.x0, self.bounds.y0, clip);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Rect as LRect;

    /// The five frames of the original animation (bands lit from the bottom), only for the before / after sheet.
    fn old_bolt_layer(theme: &BatteryTheme, width: f64, lit_bands: usize) -> String {
        let points = bolt_points();
        let path = path_d(&points);
        let mut bands = String::new();
        for i in 0..4 {
            let fill = if i < lit_bands { &theme.warning } else { &theme.dim };
            bands.push_str(&format!("<path d=\"{}\" fill=\"{fill}\"/>", path_d(&slab(&points, BOLT_CUTS[i + 1], BOLT_CUTS[i]))));
        }
        let bolt = format!("<path d=\"{path}\" fill=\"{}\"/>{bands}<path d=\"{path}\" fill=\"none\" stroke=\"{}\" stroke-width=\"1.1\" stroke-linejoin=\"round\"/>", theme.dim, theme.background);
        format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width:.3}\" height=\"44\" viewBox=\"0 0 {width:.3} 44\"><g transform=\"scale({UNIT:.5}) translate({left} 0)\">{bolt}</g></svg>", left = -CASE_LEFT)
    }

    /// Draw the real raster path at the owner's DPR (2.25), compose every frame as the item paints it, then assemble the
    /// panel-strip pictures, the ×3 sheet and the GIFs (real tick, and ×2). `BOLT_STAGE` names the output directory.
    #[test]
    #[ignore = "bolt preview"]
    fn bolt_preview() {
        let stage = std::env::var("BOLT_STAGE").unwrap_or_else(|_| "latest".into());
        let target = std::env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| "target".into());
        let dir = std::path::Path::new(&target).join("bolt").join(stage);
        std::fs::create_dir_all(&dir).expect("preview dir");
        let theme = BatteryTheme::from_json(include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json")).expect("theme");
        let mut glyphs = Glyphs::diablo(
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/Diablo.ttf")),
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/DiabloCyr.ttf")),
        )
        .expect("fonts");
        let rendered = render(&reading(42, true), &theme, &mut glyphs, 144.0);
        let mut item = BatteryItem::new(LRect { x: 0.0, y: 0.0, w: rendered.width, h: HEIGHT }, 2.25, theme.clone(), glyphs, 144.0);
        let start = std::time::Instant::now();
        item.set_reading(Ok(reading(42, true)), 0);
        item.set_lit(true);
        let prepare = start.elapsed();
        let pictures = item.pictures.as_ref().expect("prepared pictures");
        let bytes = pictures.pixel_bytes();
        println!("battery preparation: {} distinct bolt layers for {} frames, {bytes} pixel bytes ({:.3} MiB), set_reading {prepare:?}", pictures.bolt.len(), BOLT_FRAME_COUNT, bytes as f64 / 1048576.0);
        assert!(bytes <= 1024 * 1024, "charging pictures exceed 1 MiB: {bytes}");
        for frame in 0..BOLT_FRAME_COUNT {
            item.tick(frame as i64 * BOLT_FRAME_MS);
            assert_eq!(item.current_pick(), Pick::Bolt(frame));
            item.composed().expect("composed frame").save_png(dir.join(format!("frame-{frame:02}.png"))).expect("save png");
        }
        let base = item.pictures.as_ref().expect("pictures").steady.full.clone();
        for lit in 0..5 {
            let mut old = base.clone();
            let layer = item.raster_of.svg(&old_bolt_layer(&theme, rendered.width, lit)).expect("old bolt layer");
            blit_over(&mut old, &layer, 0, 0, IRect::new(0, 0, base.width() as i32, base.height() as i32));
            old.save_png(dir.join(format!("old-{lit}.png"))).expect("save old");
        }
        let script = r#"
from PIL import Image
from pathlib import Path
import sys
root = Path(sys.argv[1])
frames = [Image.open(root / f'frame-{i:02}.png').convert('RGBA') for i in range(24)]
panel_h = round(47 * 2.25)
panels = []
for frame in frames:
    panel = Image.new('RGBA', (frame.width + 24, panel_h), (0, 0, 0, 230))
    panel.alpha_composite(frame, (12, (panel_h - frame.height) // 2))
    panels.append(panel)
panels[0].save(root / 'panel-1x.png')
panels[0].resize((panels[0].width * 2, panels[0].height * 2), Image.Resampling.NEAREST).save(root / 'panel-2x.png')
scale = 3
gap = 12
cell_w, cell_h = panels[0].width * scale, panels[0].height * scale
strip = Image.new('RGB', (cell_w * 6 + gap * 5, cell_h * 4 + gap * 3), '#151a20')
for i, panel in enumerate(panels):
    sheet_frame = panel.resize((cell_w, cell_h), Image.Resampling.NEAREST).convert('RGB')
    strip.paste(sheet_frame, ((i % 6) * (cell_w + gap), (i // 6) * (cell_h + gap)))
strip.save(root / 'strip.png')
panels[0].save(root / 'anim.gif', save_all=True, append_images=panels[1:], duration=100, loop=0, disposal=2)
double = [panel.resize((panel.width * 2, panel.height * 2), Image.Resampling.NEAREST) for panel in panels]
double[0].save(root / 'anim-2x.gif', save_all=True, append_images=double[1:], duration=100, loop=0, disposal=2)
"#;
        let result = std::process::Command::new("python3").args(["-I", "-c", script]).arg(&dir).status().expect("Pillow preview");
        assert!(result.success(), "assemble preview");
    }

    /// The bar's battery in every state with every mark at the owner's scale, to look at (`target/gallery/<stage>/bar-battery.png`).
    #[test]
    #[ignore = "gallery"]
    fn bar_battery_pictures() {
        let stage = std::env::var("GALLERY_STAGE").unwrap_or_else(|_| "latest".into());
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/gallery").join(stage);
        std::fs::create_dir_all(&dir).expect("gallery dir");
        let mut sheet = Pixmap::new(1200, 480).expect("sheet");
        sheet.fill(tiny_skia::Color::BLACK);
        let idle = Reading { status: "Not charging".into(), ..reading(80, true) };
        let states = [reading(100, true), idle, reading(42, true), reading(64, false)];
        for (row, state) in states.iter().enumerate() {
            for (column, mode) in [None, Some(PowerMode::Performance), Some(PowerMode::Balanced), Some(PowerMode::PowerSaver)].into_iter().enumerate() {
                let mut it = item();
                let width = render_with(state, mode, &it.theme, &mut it.glyphs, it.dpi).width;
                let mut it = BatteryItem::new(LRect { x: 0.0, y: 0.0, w: width, h: HEIGHT }, 2.25, it.theme, it.glyphs, it.dpi);
                it.set_lit(true);
                it.set_power_mode(mode, 0);
                it.set_reading(Ok(state.clone()), 800);
                let picture = it.composed().expect("picture");
                blit_over(&mut sheet, &picture, 20 + 290 * column as i32, 10 + 115 * row as i32, IRect::new(0, 0, 1200, 480));
            }
        }
        sheet.save_png(dir.join("bar-battery.png")).expect("png");
    }

    #[test]
    fn at_rest_the_bolt_has_the_shape_of_the_charging_one() {
        let it = &mut item();
        let idle = Reading { status: "Not charging".into(), ..reading(80, true) };
        let still = render(&idle, &it.theme, &mut it.glyphs, it.dpi).steady;
        assert!(still.contains(&animated_bolt(&it.theme, &bolt_points(), FILL_FRAMES)));
    }

    #[test]
    fn the_mark_widens_the_picture_and_full_is_the_word_in_the_digits_place() {
        let it = &mut item();
        let plain = render(&reading(64, false), &it.theme, &mut it.glyphs, it.dpi).width;
        for mode in [PowerMode::Performance, PowerMode::Balanced, PowerMode::PowerSaver] {
            assert_eq!(render_with(&reading(64, false), Some(mode), &it.theme, &mut it.glyphs, it.dpi).width, plain + MARK_ROOM);
        }
        assert_eq!(render(&reading(100, true), &it.theme, &mut it.glyphs, it.dpi).width, plain);
    }

    #[test]
    fn the_bolt_of_a_charging_battery_stands_still_while_the_machine_saves_power() {
        let it = &mut item();
        // with the case and its segments, and with a picture in their place
        for vessel in [false, true] {
            let place = vessel.then_some(ArtPlace { w: 52.0, h: 52.5, inside: false, charger: Charger::Bolt });
            let theme = BatteryTheme { place, ..it.theme.clone() };
            assert_eq!(render_with(&reading(50, true), Some(PowerMode::Balanced), &theme, &mut it.glyphs, it.dpi).mode, Mode::Fill, "vessel {vessel}");
            let saving = render_with(&reading(50, true), Some(PowerMode::PowerSaver), &theme, &mut it.glyphs, it.dpi);
            assert_eq!(saving.mode, Mode::Steady, "vessel {vessel}");
            assert!(saving.bolt.is_none(), "vessel {vessel}");
            // the bolt is in the picture that stays
            let unplugged = render_with(&reading(50, false), Some(PowerMode::PowerSaver), &theme, &mut it.glyphs, it.dpi);
            assert_ne!(saving.steady, unplugged.steady, "vessel {vessel}");
            // the warning of a battery that runs out still blinks
            assert_eq!(render_with(&reading(10, false), Some(PowerMode::PowerSaver), &theme, &mut it.glyphs, it.dpi).mode, Mode::Blink, "vessel {vessel}");
        }
    }

    // owner 25.12: the marks are small, their colour says the mode: red burns the battery, green spares it
    #[test]
    fn the_mark_has_the_colour_of_its_mode() {
        let it = &mut item();
        let theme = it.theme.clone();
        for (mode, colour) in [(PowerMode::Performance, &theme.danger), (PowerMode::Balanced, &theme.warning), (PowerMode::PowerSaver, &theme.success)] {
            let picture = render_with(&reading(64, false), Some(mode), &theme, &mut it.glyphs, it.dpi).steady;
            let plain = render(&reading(64, false), &theme, &mut it.glyphs, it.dpi).steady;
            let mark = format!("<g fill=\"{colour}\" transform=");
            assert!(picture.contains(&mark), "{mode:?}: no mark in {colour}");
            assert!(!plain.contains(&mark), "{mode:?}: the picture without a mode has no mark");
        }
        assert_ne!(theme.danger, theme.success);
        assert_ne!(theme.warning, theme.success);
    }

    #[test]
    fn python_g_format() {
        for (x, want) in [(19.0, "19"), (9.0, "9"), (13.5, "13.5"), (12.345678, "12.3457"), (0.0, "0"), (14.0, "14"), (0.0001234, "0.0001234"), (1234567.0, "1.23457e+06"), (-1.1, "-1.1")] {
            assert_eq!(fmt_g(x), want, "{x}");
        }
    }

    // parity: ITM-013 (segments lit from the bottom)
    #[test]
    fn segments_light_from_the_bottom_by_quarters() {
        let got: Vec<usize> = [-5, 0, 1, 12, 13, 25, 37, 38, 50, 62, 63, 75, 87, 88, 100, 150].iter().map(|p| lit_segments(*p)).collect();
        assert_eq!(got, [0, 0, 1, 1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4, 4, 4]);
        let edges: Vec<usize> = [25, 26, 35, 50, 51, 75, 76].iter().map(|p| lit_segments(*p)).collect();
        assert_eq!(edges, [1, 2, 2, 2, 3, 3, 4]);
    }

    // The charging clock is wall-aligned; the low-battery blink retains second parity.
    #[test]
    fn the_bolt_steps_every_100_ms_over_twenty_four_frames_and_the_blink_by_second_parity() {
        let t = 1_700_000_000_000i64;
        let frames: Vec<Pick> = (0..BOLT_FRAME_COUNT * 2).map(|i| pick(Mode::Fill, t + i as i64 * BOLT_FRAME_MS)).collect();
        let idx = (t / BOLT_FRAME_MS % BOLT_FRAME_COUNT as i64) as usize;
        for (i, f) in frames.iter().enumerate() {
            assert_eq!(*f, Pick::Bolt((idx + i) % BOLT_FRAME_COUNT), "step {i}");
        }
        assert_eq!(pick(Mode::Fill, t + BOLT_FRAME_MS - 1), pick(Mode::Fill, t));
        assert_ne!(pick(Mode::Fill, t + BOLT_FRAME_MS), pick(Mode::Fill, t));
        // 1_700_000_000 s is even: on, off, on ...
        assert_eq!(pick(Mode::Blink, t), Pick::Steady);
        assert_eq!(pick(Mode::Blink, t + 999), Pick::Steady);
        assert_eq!(pick(Mode::Blink, t + 1000), Pick::Off);
        assert_eq!(pick(Mode::Blink, t + 2000), Pick::Steady);
        assert_eq!(pick(Mode::Steady, t + 1000), Pick::Steady);
    }

    fn item() -> BatteryItem {
        let theme = BatteryTheme::from_json(include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json")).expect("theme");
        let glyphs = Glyphs::diablo(
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/Diablo.ttf")),
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/DiabloCyr.ttf")),
        )
        .expect("fonts");
        BatteryItem::new(LRect { x: 100.0, y: 8.0, w: 86.0 / 1.4, h: 44.0 / 1.4 }, 1.4, theme, glyphs, 144.0)
    }

    fn reading(pct: i64, plugged: bool) -> Reading {
        Reading { pct, status: if plugged { "Charging" } else { "Discharging" }.into(), plugged, health: None, ac_signature: String::new() }
    }

    #[test]
    fn cropped_bolt_keeps_every_visible_pixel_at_the_small_item_size() {
        let mut it = item();
        let rendered = render(&reading(42, true), &it.theme, &mut it.glyphs, it.dpi);
        let pictures = it.rasterise(&rendered).expect("prepared pictures");
        let (x0, y0) = pictures.bolt_origin;
        for frame in 0..BOLT_FRAME_COUNT {
            let full = it.raster_of.svg(&bolt_layer_svg(&it.theme, rendered.width, frame, &rendered.over)).expect("full bolt layer");
            let cropped = &pictures.bolt_layer(frame).expect("layer").full;
            let box_end = (x0 + cropped.width() as i32, y0 + cropped.height() as i32);
            for y in 0..full.height() as i32 {
                for x in 0..full.width() as i32 {
                    let alpha = full.data()[((y as u32 * full.width() + x as u32) * 4 + 3) as usize];
                    assert!(alpha == 0 || (x >= x0 && x < box_end.0 && y >= y0 && y < box_end.1), "frame {frame}: clipped visible pixel at {x},{y}");
                }
            }
        }
    }

    #[test]
    fn the_cycle_fills_holds_pushes_the_charge_out_and_pauses_empty() {
        let spans: Vec<Option<(f64, f64)>> = (0..BOLT_FRAME_COUNT).map(charge_span).collect();
        // the first frame already shows charge, and the front only moves up while filling
        let tops: Vec<f64> = spans[..FILL_FRAMES].iter().map(|s| s.expect("charged").0).collect();
        assert!(tops.windows(2).all(|w| w[1] < w[0]));
        let points = bolt_points();
        let total = polygon_area(&points);
        let shares: Vec<f64> = tops.iter().map(|&y| (area_below(&points, y) / total).min(1.0)).collect();
        assert!((0.17..=0.22).contains(&shares[0]), "charge is visible from the first frame: {}", shares[0]);
        assert!(shares.windows(2).all(|w| w[1] - w[0] >= 0.012), "the charge never stands still while rising: {shares:?}");
        // the full bolt holds, then the lower edge climbs through the tip, then the bolt is empty for a short pause
        assert!(spans[FILL_FRAMES..HOLD_END].iter().all(|s| s.expect("held").0 < BOLT_TOP));
        let bottoms: Vec<f64> = spans[HOLD_END..HOLD_END + LEAVE_FRAMES].iter().map(|s| s.expect("leaving").1).collect();
        assert!(bottoms.windows(2).all(|w| w[1] < w[0]));
        let pause = spans.iter().skip(HOLD_END).filter(|s| s.is_none()).count();
        assert!((1..=2).contains(&pause), "empty for {pause} frames");
        assert_eq!(BOLT_FRAME_COUNT as i64 * BOLT_FRAME_MS, 2400);
        assert_eq!(HOLD_END - (FILL_FRAMES - 1) + LEAVE_FRAMES + pause + FILL_FRAMES - 1, BOLT_FRAME_COUNT);
        // the charge leaves in 4..=5 steps, none of them taking more than a third of the bolt
        assert!((4..=5).contains(&LEAVE_FRAMES));
        // one soft edge each, never stacked slices: one gradient of four stops for the fill and one for the outline
        let theme = BatteryTheme::from_json(include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json")).expect("theme");
        let svg = animated_bolt(&theme, &bolt_points(), 5);
        assert_eq!((svg.matches("<stop ").count(), svg.matches("url(#charge)").count(), svg.matches("url(#ember)").count()), (8, 1, 1));
        let empty = animated_bolt(&theme, &bolt_points(), BOLT_FRAME_COUNT - 1);
        assert!(!empty.contains("<stop") && !empty.contains(&theme.orange), "empty bolt = muted outline only");
        assert!(svg.contains(&theme.muted), "the empty part keeps the muted outline under the lit one");
    }

    #[test]
    fn the_prepared_charging_pictures_stay_under_one_mebibyte_at_the_owners_scale() {
        let theme = BatteryTheme::from_json(include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json")).expect("theme");
        let mut glyphs = Glyphs::diablo(
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/Diablo.ttf")),
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/DiabloCyr.ttf")),
        )
        .expect("fonts");
        let rendered = render(&reading(42, true), &theme, &mut glyphs, 144.0);
        let it = BatteryItem::new(LRect { x: 0.0, y: 0.0, w: rendered.width, h: HEIGHT }, 2.25, theme, glyphs, 144.0);
        let pictures = it.rasterise(&rendered).expect("prepared pictures");
        assert!(pictures.pixel_bytes() <= 1024 * 1024, "{} bytes", pictures.pixel_bytes());
    }

    #[test]
    fn charging_bolt_runs_through_99_percent_and_stops_at_100() {
        let theme = BatteryTheme::from_json(include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json")).expect("theme");
        let mut glyphs = Glyphs::diablo(
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/Diablo.ttf")),
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/DiabloCyr.ttf")),
        )
        .expect("fonts");
        for pct in [1, 59, 60, 80, 96, 97, 99] {
            let rendered = render(&reading(pct, true), &theme, &mut glyphs, 144.0);
            assert_eq!(rendered.mode, Mode::Fill, "{pct}%");
            assert_eq!(rendered.bolt.as_ref().map(Vec::len), Some(BOLT_FRAME_COUNT));
            assert_eq!(rendered.tooltip, format!("Battery: {pct}% (Charging)"));
        }
        let full = render(&reading(100, true), &theme, &mut glyphs, 144.0);
        assert_eq!(full.mode, Mode::Steady);
        assert!(full.bolt.is_none());
        let idle = Reading { status: "Not charging".into(), ..reading(80, true) };
        let idle = render(&idle, &theme, &mut glyphs, 144.0);
        assert_eq!(idle.mode, Mode::Steady);
        assert!(idle.bolt.is_none());
    }

    // parity: ITM-013 LAY-012 (the picture sits at its layout rectangle; compact opacity 0.62, lit 1.0)
    #[test]
    fn the_picture_is_painted_at_its_rectangle_inside_the_clip_with_the_item_opacity() {
        let mut it = item();
        assert_eq!(it.bounds(), IRect::new(140, 11, 226, 55), "a node at x = 100 covers 140..226 (centres inside, GPU scene graph)");
        assert_eq!(it.set_reading(Ok(reading(80, false)), 1_700_000_000_000), Some(it.bounds()));
        let mut canvas = Pixmap::new(300, 70).expect("pixmap");
        it.paint_dynamic(&mut canvas, IRect::new(0, 0, 300, 70));
        let alpha_dim = canvas.data().chunks(4).map(|p| u32::from(p[3])).max().expect("pixels");
        assert!((150..=160).contains(&alpha_dim), "0.62 of 255 is 158, got {alpha_dim}");
        assert!(canvas.data().chunks(4).enumerate().all(|(i, p)| p[3] == 0 || it.bounds().contains(&IRect::new((i % 300) as i32, (i / 300) as i32, (i % 300) as i32 + 1, (i / 300) as i32 + 1))), "nothing outside the bounds");
        assert_eq!(it.set_lit(true), Some(it.bounds()));
        assert_eq!(it.set_lit(true), None);
        let mut lit = Pixmap::new(300, 70).expect("pixmap");
        it.paint_dynamic(&mut lit, IRect::new(0, 0, 300, 70));
        assert_eq!(lit.data().chunks(4).map(|p| u32::from(p[3])).max(), Some(255));
        // a clip that leaves the left half out paints nothing of it
        let mut half = Pixmap::new(300, 70).expect("pixmap");
        it.paint_dynamic(&mut half, IRect::new(183, 0, 300, 70));
        assert!(half.data().chunks(4).enumerate().all(|(i, p)| p[3] == 0 || (i % 300) >= 183));
    }

    // parity: M1 (a reading that changes nothing visible is not damage; a tooltip alone draws nothing)
    #[test]
    fn an_unchanged_reading_is_no_damage_and_a_tick_inside_a_step_is_none() {
        let mut it = item();
        let t = 1_700_000_000_000;
        assert!(it.set_reading(Ok(reading(42, true)), t).is_some());
        assert_eq!(it.tick_period_ms(), Some(100));
        assert_eq!(it.set_reading(Ok(reading(42, true)), t), None, "same reading");
        assert_eq!(it.tick(t + 1), None, "same 100 ms step");
        assert_eq!(it.tick(t + 100), Some(it.bounds()), "next frame");
        assert!(it.set_reading(Ok(reading(80, false)), t).is_some());
        assert_eq!(it.tick_period_ms(), None);
        assert_eq!(it.set_reading(Err(NoBattery), t), Some(it.bounds()));
        assert_eq!((it.tooltip(), it.shown().is_none(), it.natural_size()), ("", true, None));
    }

    // owner 25.12: a vessel is as large as the bar allows, and its state never moves the neighbours
    #[test]
    fn a_picture_has_one_width_in_every_state_with_the_number_beside_or_inside_it() {
        for number in ["beside", "inside"] {
            let art = LevelArt::plain(&format!(r#"{{"how":"fill","height":52.5,"number":"{number}"}}"#), [200, 0, 0]);
            let mut it = item();
            let theme = BatteryTheme { place: Some(ArtPlace::of(&art)), ..it.theme.clone() };
            let width = natural_width(&theme, &mut it.glyphs, it.dpi);
            for (pct, plugged) in [(0, false), (7, false), (64, true), (99, true), (100, true)] {
                let drawn = render_with(&reading(pct, plugged), None, &theme, &mut it.glyphs, it.dpi);
                assert!((drawn.width - width).abs() < 1e-9, "{number} {pct}");
                assert!(drawn.steady.contains("viewBox=\"0 0 ") && drawn.steady.contains(" 52.5\""), "{number} {pct}: the canvas is as high as the picture");
                assert_eq!(drawn.over.is_empty(), number == "beside" || drawn.mode != Mode::Fill, "{number} {pct}: the number stands over the moving bolt");
            }
            assert_eq!(number == "inside", (width - 53.0).abs() < 1.5, "{number}: {width}");
        }
    }

    #[test]
    fn the_level_and_the_number_of_a_picture_are_on_the_bar() {
        let art = LevelArt::plain(r#"{"how":"fill","height":52.5,"number":"inside"}"#, [200, 0, 0]);
        let natural = art.natural();
        let old = item();
        let place = LRect { x: 0.0, y: 0.0, w: natural.w, h: natural.h };
        let mut it = BatteryItem::new(place, 1.0, old.theme, old.glyphs, 144.0).with_art(Some(art));
        let look = |it: &BatteryItem| {
            let p = it.composed().expect("picture");
            let red = (0..p.height()).filter(|y| p.pixel(0, *y).is_some_and(|c| c.red() > 110 && c.blue() < 30)).count();
            let number = p.pixels().iter().filter(|c| c.green() > 130).count();
            (red, number)
        };
        assert!(it.set_reading(Ok(reading(50, false)), 0).is_some());
        let (half, number) = look(&it);
        assert!((25..=28).contains(&half) && number > 20, "{half} {number}");
        assert!(it.set_reading(Ok(reading(100, false)), 0).is_some());
        assert!(look(&it).0 >= 52);
    }

    // owner 25.12: what stands in the bolt's place can be a picture of the set (the healer of the game): it fills while the battery
    // charges and is whole once the battery is charged
    #[test]
    fn a_picture_in_the_bolts_place_fills_while_charging_and_is_whole_when_charged() {
        for number in ["beside", "inside"] {
            let art = LevelArt::plain_with_bolt(&format!(r#"{{"how":"fill","height":52.5,"bolt_height":40,"number":"{number}"}}"#), [200, 0, 0], [0, 200, 0]);
            let old = item();
            assert_eq!(ArtPlace::of(&art).charger, Charger::Picture { w: 16.0, h: 40.0 });
            let theme = BatteryTheme { place: Some(ArtPlace::of(&art)), ..old.theme.clone() };
            let mut glyphs = old.glyphs;
            let width = natural_width(&theme, &mut glyphs, 144.0) + MARK_ROOM;
            let place = LRect { x: 0.0, y: 0.0, w: width, h: 52.5 };
            // the grey of its part that waits (no other grey of the picture)
            let grey = art.bolt_drawn(None, 8, 20).and_then(|p| p.pixel(0, 0)).map(|c| c.red()).expect("the picture");
            assert_ne!(grey, 30);
            let mut it = BatteryItem::new(place, 1.0, old.theme, glyphs, 144.0).with_art(Some(art));
            it.set_lit(true);
            // of the picture in the bolt's place: the pixels that are lit and those that wait
            let look = |it: &BatteryItem| {
                let p = it.composed().expect("picture");
                let count = |of: &dyn Fn(&tiny_skia::PremultipliedColorU8) -> bool| p.pixels().iter().filter(|c| of(c)).count();
                (count(&|c| c.green() == 200 && c.red() == 0), count(&|c| c.alpha() == 255 && [c.red(), c.green(), c.blue()] == [grey; 3]))
            };
            assert!(it.set_reading(Ok(reading(50, false)), 0).is_some());
            assert_eq!(look(&it), (0, 0), "{number}: nothing of it on the battery");

            assert!(it.set_reading(Ok(reading(50, true)), 0).is_some());
            assert_eq!(it.tick_period_ms(), Some(100), "{number}");
            let first = look(&it);
            assert!(first.0 > 0 && first.1 > 0, "{number}: partly lit at the start, {first:?}");
            assert!(it.tick(500).is_some());
            let later = look(&it);
            assert!(later.0 > first.0 && later.1 < first.1, "{number}: the charge rises, {first:?} then {later:?}");
            assert!(it.tick(100 * (FILL_FRAMES as i64 - 1)).is_some());
            let whole = look(&it);
            assert!(whole.0 > later.0 && whole.1 == 0, "{number}: whole at the hold, {whole:?}");
            assert!(it.tick(100 * (BOLT_FRAME_COUNT as i64 - 1)).is_some());
            let pause = look(&it);
            assert!(pause.0 == 0 && pause.1 > first.1, "{number}: dark in the pause, {pause:?}");
            let texts = it.rendered.as_ref().map(|r| format!("{}{}", r.steady, r.bolt.iter().flatten().cloned().collect::<String>())).expect("rendered");
            assert!(!texts.contains("#charge") && !texts.contains("stroke-width=\"1.1\""), "{number}: no drawn bolt");

            // charged, and on the charger while the machine saves power: whole and still
            assert!(it.set_reading(Ok(reading(100, true)), 0).is_some());
            // (the number of a charged battery is another word, so not the same pixels of it are covered)
            let charged = look(&it);
            assert!(it.tick_period_ms().is_none() && charged.0 > later.0 && charged.1 == 0, "{number}: charged, {charged:?}");
            // off the charger with the same charge: the same texts, yet another picture
            assert_eq!(it.set_reading(Ok(reading(100, false)), 0), Some(it.bounds()), "{number}: unplugged");
            assert_eq!(look(&it), (0, 0), "{number}: unplugged");
            assert!(it.set_reading(Ok(reading(50, true)), 0).is_some());
            assert!(it.set_power_mode(Some(PowerMode::PowerSaver), 0).is_some());
            assert_eq!((it.tick_period_ms(), look(&it).1), (None, 0), "{number}: saving power");
        }
    }
}
