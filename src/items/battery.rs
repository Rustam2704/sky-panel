//! The battery item (step 2.2c, inventory ITM-013): case, four segments, two digits, the charging bolt, the blink under 15 %,
//! the tooltip. A translation of `desktop-hosts/spectre/bin/panel-battery-render` (the SVG pictures and the state), of the frame
//! choice of `desktop/bin/panel-battery` (D2-013..D2-016) and of the plasmoid's bolt clock (IND:127-133, 281-284).
//!
//! * [`render`] makes the original's SVG texts byte for byte (the 0.7 fixture `battery.json` is the oracle: every case's files
//!   are compared as strings). They are rasterised by `render::vector` through the Qt Quick `Image` path (`sourceSize` = `round(logical * dpr)`, the
//!   rule of `oracle/pictures`), once per reading, not per tick.
//! * Time: the wrapper picked the frame from the wall clock at every genmon run, the plasmoid by its animation clock. Here the
//!   item is told the wall clock by [`BatteryItem::tick`] and shows `(now_ms / 500) % 5` while filling (five frames x 500 ms, the
//!   wrapper's own formula: ONE clock, no drift) and the picture without digits on odd seconds while blinking (`now % 2`). The
//!   timer that calls `tick` runs only while [`BatteryItem::tick_period_ms`] says so (500 ms filling, 1000 ms blinking, none else:
//!   genmond's `interval()`, GM:261-266, with the bolt's 500 ms moved from the plasmoid's animation to the same one timer).
//! * Data: `data::sysfs::read_reading` on an event (`data::upower`, M1), no 30 s cache and no `ac_watch` poll.

use tiny_skia::Pixmap;

use super::{Feed, Item};
use crate::data::sysfs::{NoBattery, Reading};
use crate::render::frame::{IRect, blit_over};
use crate::render::glyphs::{DIGIT_GAP, Glyphs, PlacedPath, TabularAt};
use super::clock::{picture_box, Placed, Raster};

/// Case, segments and bolt are drawn on this 44 px canvas (`HEIGHT`); `UNIT` scales the font-sized 30-unit case onto it.
const HEIGHT: f64 = 44.0;
const UNIT: f64 = 44.0 / 30.0;
const CASE_LEFT: f64 = 1.1;
const BOLT_RIGHT: f64 = 23.6;
/// A segment that is not lit.
const DEAD: &str = "#23404a";
/// y of the band edges of the bolt, bottom to top.
const BOLT_CUTS: [f64; 5] = [26.35, 15.6, 14.0, 12.375, 1.65];
const BOLT_BASE: [(f64, f64); 6] = [(19.0, 2.0), (9.0, 18.0), (15.0, 18.0), (13.0, 29.0), (23.0, 13.0), (17.0, 13.0)];
/// The segments' y from the top (the colours come from the theme: accent `light`, then the window buttons' colours).
const SEGMENT_Y: [&str; 4] = ["7.0", "11.5", "16.0", "20.5"];

/// The theme tokens the battery picture uses (`sky_theme.THEME`; `light` may carry the item's own colour).
#[derive(Clone, Debug, PartialEq)]
pub struct BatteryTheme {
    pub text: String,
    pub dim: String,
    pub background: String,
    pub light: String,
    pub success: String,
    pub warning: String,
    pub danger: String,
    /// `PANEL_GAP_INNER`
    pub gap_inner: f64,
    /// `panel_font`, e.g. `Diablo 18`
    pub panel_font: String,
}

impl BatteryTheme {
    /// The tokens of a `theme.json` text; a missing one is an error as the original's `KeyError` at import.
    pub fn from_json(text: &str) -> Result<BatteryTheme, String> {
        let v: serde_json::Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string).ok_or_else(|| format!("theme.json: token `{k}` missing"));
        Ok(BatteryTheme {
            text: s("text")?,
            dim: s("dim")?,
            background: s("background")?,
            light: s("light")?,
            success: s("success")?,
            warning: s("warning")?,
            danger: s("danger")?,
            gap_inner: v.get("panel_gap_inner").and_then(|x| x.as_f64()).ok_or("theme.json: token `panel_gap_inner` missing")?,
            panel_font: s("panel_font")?,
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
    /// charging below 100 %: the bolt's five frames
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
    /// `panel-battery-off.svg` (digits hidden), only in blink mode
    pub off: Option<String>,
    /// `panel-battery-bolt-0..4.svg`, only in fill mode
    pub bolt: Option<[String; 5]>,
    /// `Battery: N% (Status)` and, when known, `\nHealth: N% of design capacity` (what the wrapper prints in `<tool>`)
    pub tooltip: String,
    /// the picture's width in reference px (its height is 44)
    pub width: f64,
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

/// Python's `round(x)` (half to even) for the values here.
fn round_even(x: f64) -> i64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 && (r as i64) % 2 != 0 { (r - x.signum()) as i64 } else { r as i64 }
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

/// How many of the four segments are lit, from the bottom: `max(1, min(4, round(pct / 25)))`, 0 for an empty battery.
pub fn lit_segments(pct: i64) -> usize {
    if pct > 0 { round_even(pct as f64 / 25.0).clamp(1, 4) as usize } else { 0 }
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

    /// `write_icon`: one picture, every state on the same canvas.
    fn icon(&self, glyphs: &mut Glyphs, state: &State<'_>, hide_digits: bool, bolt_segments: usize) -> String {
        let State { pct, plugged, digits, colour } = *state;
        let lit = lit_segments(pct);
        let t = self.theme;
        let case = format!(
            "<g fill=\"none\" stroke=\"{}\" stroke-width=\"1.8\" stroke-linejoin=\"round\"><rect x=\"2\" y=\"4\" width=\"16\" height=\"22\" rx=\"2\"/><path d=\"M7 4V2h6v2\"/></g>",
            t.text
        );
        let mut bars = String::new();
        for (index, y) in SEGMENT_Y.iter().enumerate() {
            let on = index >= 4 - lit;
            bars.push_str(&format!("<rect x=\"5\" y=\"{y}\" width=\"10\" height=\"3\" rx=\".7\" fill=\"{}\"/>", if on { self.segment_colour(index) } else { DEAD }));
        }
        let mut bolt = String::new();
        if plugged {
            let points = bolt_points();
            let bolt_path = path_d(&points);
            let mut bands = String::new();
            for i in 0..4 {
                let fill = if i < bolt_segments { &t.warning } else { &t.dim };
                bands.push_str(&format!("<path d=\"{}\" fill=\"{fill}\"/>", path_d(&slab(&points, BOLT_CUTS[i + 1], BOLT_CUTS[i]))));
            }
            bolt = format!(
                "<path d=\"{bolt_path}\" fill=\"{}\"/>{bands}<path d=\"{bolt_path}\" fill=\"none\" stroke=\"{}\" stroke-width=\"1.1\" stroke-linejoin=\"round\"/>",
                t.dim, t.background
            );
        }
        let number = if hide_digits {
            String::new()
        } else {
            let at = TabularAt { x: self.x, baseline: self.baseline, gap: DIGIT_GAP, cells: Some(2), align_right: false };
            let paths: String = glyphs.tabular_paths(digits, at, self.scale).iter().map(PlacedPath::svg).collect();
            format!("<g fill=\"{colour}\">{paths}</g>")
        };
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w:.3}\" height=\"44\" viewBox=\"0 0 {w:.3} 44\"><g transform=\"scale({UNIT:.5}) translate({left} 0)\">{case}{bars}{bolt}</g>{number}</svg>",
            w = self.width,
            left = -CASE_LEFT,
        )
    }
}

/// `render(pct, status, plugged, health, ac_state)` of the renderer, as values instead of files. `dpi` is `sky_text.dpi()` (144 on the
/// owner's machine: Xft.dpi of `~/.Xresources`, M13).
pub fn render(reading: &Reading, theme: &BatteryTheme, glyphs: &mut Glyphs, dpi: f64) -> Rendered {
    let full = reading.pct >= 100;
    let shown = if full { 100 } else { reading.pct };
    let digits = if shown >= 100 { "00".to_string() } else { shown.to_string() };
    let blink = shown < 15 && !reading.plugged;
    let filling = reading.plugged && shown < 100;

    let em_px = glyphs.em_px(&theme.panel_font, dpi).unwrap_or(0.0);
    let scale = em_px / f64::from(glyphs.em());
    let icon_w = (BOLT_RIGHT - CASE_LEFT) * UNIT;
    let x = icon_w + theme.gap_inner;
    let width = x + glyphs.tabular_width(2, scale, DIGIT_GAP);
    let baseline = (HEIGHT + glyphs.cap() * scale) / 2.0;
    let pen = Pen { theme, scale, width, baseline, x };
    let colour = pen.digit_colour(shown).to_string();

    let state = State { pct: shown, plugged: reading.plugged, digits: &digits, colour: &colour };
    let steady = pen.icon(glyphs, &state, false, 4);
    let bolt = filling.then(|| std::array::from_fn(|frame| pen.icon(glyphs, &state, false, frame)));
    let off = blink.then(|| pen.icon(glyphs, &state, true, 4));
    let health = reading.health.map(|h| format!("\nHealth: {h}% of design capacity")).unwrap_or_default();
    let mode = if blink {
        Mode::Blink
    } else if filling {
        Mode::Fill
    } else {
        Mode::Steady
    };
    Rendered { mode, steady, off, bolt, tooltip: format!("Battery: {shown}% ({}){health}", reading.status), width }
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
        Mode::Fill => Pick::Bolt(now_ms.div_euclid(500).rem_euclid(5) as usize),
        Mode::Blink if now_ms.div_euclid(1000).rem_euclid(2) == 1 => Pick::Off,
        _ => Pick::Steady,
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// the item
// ---------------------------------------------------------------------------------------------------------------------

/// The rasterised pictures of one [`Rendered`].
struct Pictures {
    steady: Pixmap,
    off: Option<Pixmap>,
    bolt: Vec<Pixmap>,
}

pub struct BatteryItem {
    bounds: IRect,
    raster_of: Raster,
    theme: BatteryTheme,
    glyphs: Glyphs,
    dpi: f64,
    rendered: Option<Rendered>,
    pictures: Option<Pictures>,
    pick: Pick,
    /// what is drawn now: the picked picture at the item's opacity
    shown: Option<Pixmap>,
    lit: bool,
}

impl BatteryItem {
    /// `picture`: the logical rectangle of the picture in the panel (layout `Slot.picture`). `dpi` = Xft.dpi (144).
    pub fn new(picture: impl Into<Placed>, dpr: f64, theme: BatteryTheme, glyphs: Glyphs, dpi: f64) -> BatteryItem {
        let art: Placed = picture.into();
        let (bounds, _) = picture_box(art, dpr);
        BatteryItem { bounds, raster_of: Raster::new(&art, dpr), theme, glyphs, dpi, rendered: None, pictures: None, pick: Pick::Steady, shown: None, lit: false }
    }

    /// A new look at the power supplies (an event of `data::upower`, or the start). `now_ms` is the displayed wall clock. Answers with
    /// the device rectangle that looks different now. No battery: nothing is drawn and the tooltip is empty (the renderer exits 1 and the
    /// wrapper prints an empty indicator, D2-012/D2-052).
    pub fn set_reading(&mut self, reading: Result<Reading, NoBattery>, now_ms: i64) -> Option<IRect> {
        let new = reading.ok().map(|r| render(&r, &self.theme, &mut self.glyphs, self.dpi));
        if new == self.rendered {
            return None;
        }
        let same_pictures = match (&new, &self.rendered) {
            (Some(n), Some(o)) => (&n.steady, &n.off, &n.bolt, n.mode) == (&o.steady, &o.off, &o.bolt, o.mode),
            _ => false,
        };
        if !same_pictures {
            self.pictures = new.as_ref().and_then(|n| self.rasterise(n));
        }
        let old_pick = self.pick;
        self.rendered = new;
        self.pick = self.rendered.as_ref().map_or(Pick::Steady, |r| pick(r.mode, now_ms));
        self.refresh();
        // a tooltip that changed alone draws nothing new
        (!same_pictures || old_pick != self.pick).then_some(self.bounds)
    }

    fn rasterise(&self, r: &Rendered) -> Option<Pictures> {
        let one = |svg: &str| self.raster_of.svg(svg);
        Some(Pictures {
            steady: one(&r.steady)?,
            off: r.off.as_deref().and_then(one),
            bolt: r.bolt.as_ref().map(|b| b.iter().filter_map(|s| one(s)).collect()).unwrap_or_default(),
        })
    }

    fn refresh(&mut self) {
        self.shown = self.pictures.as_ref().map(|p| {
            let base = match self.pick {
                Pick::Off => p.off.as_ref(),
                Pick::Bolt(i) => p.bolt.get(i),
                Pick::Steady => None,
            }
            .unwrap_or(&p.steady);
            crate::render::vector::fade(base, crate::wayland::input::opacity(self.lit))
        });
    }

    /// The wall clock moved (the item's own timer, [`Self::tick_period_ms`]): the frame or the blink phase may have changed.
    pub fn tick(&mut self, now_ms: i64) -> Option<IRect> {
        let want = self.rendered.as_ref().map_or(Pick::Steady, |r| pick(r.mode, now_ms));
        if want == self.pick {
            return None;
        }
        self.pick = want;
        self.refresh();
        Some(self.bounds)
    }

    /// How often the item wants [`Self::tick`] right now: 500 ms while the bolt animates, 1000 ms while blinking, else never.
    pub fn tick_period_ms(&self) -> Option<u32> {
        match self.rendered.as_ref()?.mode {
            Mode::Fill => Some(500),
            Mode::Blink => Some(1000),
            Mode::Steady => None,
        }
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

    /// The pixels on screen now (premultiplied RGBA at the item's opacity), for tests and the bench.
    pub fn shown(&self) -> Option<&Pixmap> {
        self.shown.as_ref()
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
            _ => None,
        }
    }

    fn tick_period_ms(&self) -> Option<u32> {
        BatteryItem::tick_period_ms(self)
    }

    fn on_tick(&mut self, now_ms: i64) -> Option<IRect> {
        self.tick(now_ms)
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

    #[test]
    fn python_g_format() {
        for (x, want) in [(19.0, "19"), (9.0, "9"), (13.5, "13.5"), (12.345678, "12.3457"), (0.0, "0"), (14.0, "14"), (0.0001234, "0.0001234"), (1234567.0, "1.23457e+06"), (-1.1, "-1.1")] {
            assert_eq!(fmt_g(x), want, "{x}");
        }
    }

    #[test]
    fn python_round_is_half_to_even() {
        for (x, want) in [(0.5, 0), (1.5, 2), (2.5, 2), (3.5, 4), (-0.5, 0), (-1.5, -2), (1.4, 1), (3.6, 4)] {
            assert_eq!(round_even(x), want, "{x}");
        }
    }

    // parity: ITM-013 (segments lit from the bottom)
    #[test]
    fn segments_light_from_the_bottom_by_quarters() {
        let got: Vec<usize> = [-5, 0, 1, 12, 13, 25, 37, 38, 50, 62, 63, 75, 87, 88, 100, 150].iter().map(|p| lit_segments(*p)).collect();
        assert_eq!(got, [0, 0, 1, 1, 1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4, 4]);
    }

    // parity: IND-013 G2-171..G2-173 (frame choice of the wrapper, the 500 ms bolt clock)
    #[test]
    fn the_bolt_steps_every_500_ms_over_five_frames_and_the_blink_by_second_parity() {
        let t = 1_700_000_000_000i64;
        let frames: Vec<Pick> = (0..12).map(|i| pick(Mode::Fill, t + i * 500)).collect();
        let idx = (t / 500 % 5) as usize;
        for (i, f) in frames.iter().enumerate() {
            assert_eq!(*f, Pick::Bolt((idx + i) % 5), "step {i}");
        }
        assert_eq!(pick(Mode::Fill, t + 499), pick(Mode::Fill, t), "inside one 500 ms step");
        assert_ne!(pick(Mode::Fill, t + 500), pick(Mode::Fill, t));
        // 1_700_000_000 s is even: on, off, on ...
        assert_eq!(pick(Mode::Blink, t), Pick::Steady);
        assert_eq!(pick(Mode::Blink, t + 999), Pick::Steady);
        assert_eq!(pick(Mode::Blink, t + 1000), Pick::Off);
        assert_eq!(pick(Mode::Blink, t + 2000), Pick::Steady);
        assert_eq!(pick(Mode::Steady, t + 1000), Pick::Steady);
    }

    fn item() -> BatteryItem {
        let theme = BatteryTheme::from_json(include_str!("../../../../desktop/share/sky-desktop/theme.json")).expect("theme");
        let glyphs = Glyphs::diablo(
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../desktop/share/fonts/Diablo.ttf")),
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../desktop/share/fonts/DiabloCyr.ttf")),
        )
        .expect("fonts");
        BatteryItem::new(LRect { x: 100.0, y: 8.0, w: 86.0 / 1.4, h: 44.0 / 1.4 }, 1.4, theme, glyphs, 144.0)
    }

    fn reading(pct: i64, plugged: bool) -> Reading {
        Reading { pct, status: if plugged { "Charging" } else { "Discharging" }.into(), plugged, health: None, ac_signature: String::new() }
    }

    #[test]
    fn charging_bolt_runs_through_99_percent_and_stops_at_100() {
        let theme = BatteryTheme::from_json(include_str!("../../../../desktop/share/sky-desktop/theme.json")).expect("theme");
        let mut glyphs = Glyphs::diablo(
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../desktop/share/fonts/Diablo.ttf")),
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../desktop/share/fonts/DiabloCyr.ttf")),
        )
        .expect("fonts");
        for pct in [1, 59, 60, 80, 96, 97, 99] {
            let rendered = render(&reading(pct, true), &theme, &mut glyphs, 144.0);
            assert_eq!(rendered.mode, Mode::Fill, "{pct}%");
            assert_eq!(rendered.tooltip, format!("Battery: {pct}% (Charging)"));
        }
        assert_eq!(render(&reading(100, true), &theme, &mut glyphs, 144.0).mode, Mode::Steady);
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
        assert_eq!(it.tick_period_ms(), Some(500));
        assert_eq!(it.set_reading(Ok(reading(42, true)), t), None, "same reading");
        assert_eq!(it.tick(t + 1), None, "same 500 ms step");
        assert_eq!(it.tick(t + 500), Some(it.bounds()), "next frame");
        assert!(it.set_reading(Ok(reading(80, false)), t).is_some());
        assert_eq!(it.tick_period_ms(), None);
        assert_eq!(it.set_reading(Err(NoBattery), t), Some(it.bounds()));
        assert_eq!((it.tooltip(), it.shown().is_none(), it.natural_size()), ("", true, None));
    }
}

