//! The telegram item (step 2.2g-logic; inventory ITM-006, TGM-006, G2-252..G2-260): the Telegram logo in three art states and the
//! unread badge, drawn in-process.
//!
//! The original (`sky-telegram-watch` + `telegram_panel.py`) chose a PNG of 45 x 37 reference px:
//! * `running() or count > 0` is false -> `telegram-off.png`;
//! * running, `count == 0` -> `telegram.png`;
//! * running, `count != 0` -> `panel-telegram-<label>.png`, `label = str(count)` up to 99, else `99+` (a negative count is its own label),
//!   made once per label by [`badge`] and kept in `$XDG_RUNTIME_DIR` for ever: `telegram-accent.png` with a pill in the accent colour in the
//!   top right corner and the number in white on it (cairo: arcs, `select_font_face(font, NORMAL, BOLD)`, `set_font_size(11 | 9)`,
//!   `text_extents`, `show_text`).
//!
//! The picture goes through Qt Quick as `Image { source: png; smooth: false; sourceSize: round(logical * dpr) }`: the same GPU scene-graph
//! path as the weather PNG with the nearest filter ([`weather::texture`] + `vector::gpu::draw_texture`, `Filter::Nearest`).
//!
//! cairo is translated where its numbers matter (what `show_text` and the fill of the pill do, read in cairo 1.18's source):
//! * the font: the file fontconfig gives `Consolas:bold`; FreeType loads it at `size * 64` 26.6 with the flags of the font's fontconfig
//!   options (`hintstyle=hintslight` -> `FT_LOAD_TARGET_LIGHT`; none -> `NO_HINTING`; else the normal target), `FT_LOAD_NO_BITMAP`;
//! * hint metrics ON (the default of an image surface): per glyph `x1 = bearingX & -64`, `x2 = (bearingX + width + 63) & -64`,
//!   `y1 = -bearingY & -64`, `y2 = (-bearingY + height + 63) & -64`, `advance = (horiAdvance + 32) & -64`; the extents of a string are the
//!   union of those boxes at the pen positions (`cairo_scaled_font_glyph_extents`);
//! * `show_text` draws every glyph bitmap (`FT_Render_Glyph`, 8-bit coverage) at `lround(pen x) + left`, `lround(pen y) - top`; the white
//!   source through the coverage is pixman's `OVER` with an `a8` mask: `d = m + MUL_UN8(d, 255 - m)` per channel;
//! * the pill: `arc` is cut into Bezier segments of at most pi/2 (`_cairo_arc_in_direction`, tolerance 0.1 at radius 9), the straight
//!   edges come from the implicit `line_to` of the second `arc` and `close_path`; the curves are flattened with cairo's tolerance 0.1
//!   and the fill is anti-aliased non-zero with 15 sub-scanlines ([`coverage`]: cairo's tor scan converter is counted, not translated;
//!   the residue is stated in `the_badge_pictures_equal_the_originals`).
//! * the surface is written as PNG (unpremultiplied with `(c * 255 + a / 2) / a`) and Qt reads it back (premultiplied with
//!   `MUL_UN8`): [`through_png`].
//!
//! The data side (the count, the sender) is `data::unity`; "is Telegram running" is the [`Presence`] seam of step 2.2g-presence.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::cell::RefCell;

use freetype::{Face, Library, RenderMode, face::LoadFlag};
use tiny_skia::{IntRect, Pixmap, PixmapPaint, Transform};

use super::clock::Placed;
use super::{Feed, Item};
use crate::layout::Picture;
use crate::render::frame::IRect;
use crate::render::vector::gpu::{self, Filter, View};
use crate::theme::Rgb;

/// The canvas of the three PNGs (reference px).
pub const CANVAS: (u32, u32) = (45, 37);
/// The natural picture of the item for the layout (`.png`: no item scale).
pub const NATURAL: Picture = Picture { w: 45.0, h: 37.0, svg: false };
/// `3.14159265` as the original writes it.
#[allow(clippy::approx_constant)]
const PI: f64 = 3.14159265;
/// The pill: height and minimum width (`height = 18`, `max(18, extents.width + 8)`), top margin 1, right margin 1.
const PILL_H: f64 = 18.0;

// ------------------------------------------------------------------------------------------------------------- the state

/// Is Telegram running? [`TelegramFacts`] answers this from the process (bus name) and the window model; [`Running::Unknown`] while a
/// source has not answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Running {
    Unknown,
    Yes,
    No,
}

/// The seam: `pgrep -x Telegram` of the original -> [`TelegramFacts`] (process by bus name + window rows).
pub trait Presence {
    fn running(&self) -> Running;
}

/// "Is Telegram running", from the two event sources that replace the original's `pgrep -x Telegram` (sky-telegram-watch:25-27; the rule
/// is a PROCESS test, so a Telegram that sits in the tray without a window is running):
/// * the PROCESS: Telegram Desktop owns `org.telegram.desktop` on the session bus while it runs (`data::unity::Event::Client`);
/// * a WINDOW row of the panel's window model whose app id contains "telegram" (`data::windows`, rows as the original's own `TasksModel`:
///   minimized and other-desktop windows count, skip-taskbar windows are not rows), which is what the plan's mechanism M3 names.
///
/// Running when either says so; not running when both answered "no"; unknown while one is missing and the other says "no". The unread
/// count is the third fact. `fed` is the last state handed out, so a fact that changes nothing feeds nothing.
#[derive(Clone, Debug)]
pub struct TelegramFacts {
    count: i64,
    own: Option<i64>,
    windows: Option<bool>,
    client: Option<bool>,
    fed: TelegramState,
}

impl Default for TelegramFacts {
    fn default() -> TelegramFacts {
        TelegramFacts { count: 0, own: None, windows: None, client: None, fed: TelegramState::START }
    }
}

impl Presence for TelegramFacts {
    fn running(&self) -> Running {
        match (self.windows, self.client) {
            (Some(true), _) | (_, Some(true)) => Running::Yes,
            (Some(false), Some(false)) => Running::No,
            _ => Running::Unknown,
        }
    }
}

impl TelegramFacts {
    fn moved(&mut self) -> Option<TelegramState> {
        let now = TelegramState::of(self.own.unwrap_or(self.count).max(0), &*self);
        (now != self.fed).then(|| {
            self.fed = now;
            now
        })
    }

    /// The Unity side changed: the unread count and the process (`None` = the worker has not answered yet).
    pub fn set_unity(&mut self, count: i64, client: Option<bool>) -> Option<TelegramState> {
        self.count = count;
        self.client = client;
        self.moved()
    }

    pub fn set_own(&mut self, count: Option<i64>) -> Option<TelegramState> {
        self.own = count;
        self.moved()
    }

    /// The window model changed: is there a Telegram window row ([`windows_running`])?
    pub fn set_windows(&mut self, running: bool) -> Option<TelegramState> {
        self.windows = Some(running);
        self.moved()
    }

    pub fn windows(&self) -> Option<bool> {
        self.windows
    }

    pub fn client(&self) -> Option<bool> {
        self.client
    }
}

/// Is there a Telegram window in the model? `windows::presence` over the window rows of a `TasksModel` without a desktop, activity or
/// screen filter (main.qml:136-142): `chooseSlot` finds a row, hence `telegramBackend.item.slot != null`.
pub fn windows_running(model: &crate::data::windows::Model, screens: &[crate::data::windows::Screen]) -> bool {
    crate::data::windows::presence(model, screens, &crate::data::windows::telegram_window).running()
}

/// The constant answer until 2.2g-presence: nothing is known. Deviation M-2273: an unknown presence counts as "not running" for the
/// art choice (the off logo shows unless a positive count proves a client), so no guess is shown as a fact.
pub struct UnknownPresence;

impl Presence for UnknownPresence {
    fn running(&self) -> Running {
        Running::Unknown
    }
}

/// What the item is fed: the unread count (`data::unity::State::count`) and the presence at that moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TelegramState {
    pub count: i64,
    pub running: Running,
}

impl TelegramState {
    pub const START: TelegramState = TelegramState { count: 0, running: Running::Unknown };

    pub fn of(count: i64, presence: &dyn Presence) -> TelegramState {
        TelegramState { count, running: presence.running() }
    }

    /// The `running` argument of `telegram_panel.render` (`running() or count > 0`).
    pub fn shown_running(&self) -> bool {
        self.running == Running::Yes || self.count > 0
    }

    pub fn art(&self) -> Art {
        art_state(self.shown_running(), self.count)
    }
}

/// The three art states (`telegram_panel.render`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Art {
    Off,
    Normal,
    /// the label of the badge (`1`..`99`, `99+`, or a negative number)
    Badge(String),
}

/// `label = str(count) if count <= 99 else "99+"`.
pub fn label(count: i64) -> String {
    if count <= 99 { count.to_string() } else { "99+".to_string() }
}

pub fn art_state(running: bool, count: i64) -> Art {
    if !running {
        Art::Off
    } else if count != 0 {
        Art::Badge(label(count))
    } else {
        Art::Normal
    }
}

// ------------------------------------------------------------------------------------------------------------- PNG round trip

/// `cairo_surface_write_to_png` then Qt's PNG load: unpremultiply (cairo: `(c * 255 + a / 2) / a`, a == 0 -> 0), premultiply again
/// (`MUL_UN8`, the formula of Qt's `qPremultiply` and of cairo's reader).
pub fn through_png(pm: &Pixmap) -> Pixmap {
    let mut out = pm.clone();
    for px in out.data_mut().as_chunks_mut::<4>().0 {
        let a = u32::from(px[3]);
        if a == 0 {
            *px = [0, 0, 0, 0];
            continue;
        }
        for c in &mut px[..3] {
            let straight = (u32::from(*c) * 255 + a / 2) / a;
            *c = mul_un8(straight.min(255), a);
        }
    }
    out
}

/// The unpremultiplied RGBA bytes cairo writes to the PNG.
pub fn straight_rgba(pm: &Pixmap) -> Vec<u8> {
    let mut out = Vec::with_capacity(pm.data().len());
    for px in pm.data().as_chunks::<4>().0 {
        let a = u32::from(px[3]);
        if a == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            out.extend(px[..3].iter().map(|c| ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8));
            out.push(px[3]);
        }
    }
    out
}

/// pixman's `MUL_UN8(a, b)`.
fn mul_un8(a: u32, b: u32) -> u8 {
    let t = a * b + 0x80;
    (((t >> 8) + t) >> 8) as u8
}

// ------------------------------------------------------------------------------------------------------------- cairo's text

/// The hinting cairo's font options carry (from the fontconfig match of the family).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hint {
    None,
    Light,
    Normal,
}

impl Hint {
    /// `FC_HINTING` / `FC_HINT_STYLE` of the match: hinting off or style 0 -> none, 1 -> slight, else the normal target.
    pub fn from_fc(hinting: Option<bool>, style: Option<i32>) -> Hint {
        match (hinting, style) {
            (Some(false), _) | (_, Some(0)) => Hint::None,
            (_, Some(1)) => Hint::Light,
            _ => Hint::Normal,
        }
    }

    fn flags(self) -> LoadFlag {
        let target = match self {
            Hint::None => LoadFlag::NO_HINTING,
            Hint::Light => LoadFlag::TARGET_LIGHT,
            Hint::Normal => LoadFlag::TARGET_NORMAL,
        };
        LoadFlag::DEFAULT | LoadFlag::NO_BITMAP | target
    }
}

/// `cairo_text_extents_t` (user space, y down).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Extents {
    pub x_bearing: f64,
    pub y_bearing: f64,
    pub width: f64,
    pub height: f64,
}

struct Glyph {
    x_bearing: i64,
    y_bearing: i64,
    width: i64,
    height: i64,
    advance: i64,
}

/// One face at one size, the way cairo's FreeType backend sets it up.
pub struct CairoFont {
    face: Face,
    _lib: Library,
    hint: Hint,
}

impl CairoFont {
    pub fn open(path: &Path, size: f64, hint: Hint) -> Result<CairoFont, freetype::Error> {
        let lib = Library::init()?;
        let face = lib.new_face(path, 0)?;
        let s = (size * 64.0) as isize;
        face.set_char_size(s, s, 0, 0)?;
        Ok(CairoFont { face, _lib: lib, hint })
    }

    fn glyph(&self, ch: char) -> Option<Glyph> {
        let index = self.face.get_char_index(ch as usize)?;
        self.face.load_glyph(index, self.hint.flags()).ok()?;
        let m = self.face.glyph().metrics();
        let (bx, by, w, h) = (m.horiBearingX, m.horiBearingY, m.width, m.height);
        let x1 = bx & !63;
        let x2 = (bx + w + 63) & !63;
        let y1 = (-by) & !63;
        let y2 = (-by + h + 63) & !63;
        Some(Glyph { x_bearing: x1, y_bearing: y1, width: x2 - x1, height: y2 - y1, advance: (m.horiAdvance + 32) & !63 })
    }

    /// `cairo_text_extents` of `text` (no kerning: the toy API advances by the hinted advance).
    pub fn extents(&self, text: &str) -> Option<Extents> {
        let mut pen = 0_i64;
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
        for ch in text.chars() {
            let g = self.glyph(ch)?;
            let (x1, y1) = (pen + g.x_bearing, g.y_bearing);
            min_x = min_x.min(x1);
            min_y = min_y.min(y1);
            max_x = max_x.max(x1 + g.width);
            max_y = max_y.max(y1 + g.height);
            pen += g.advance;
        }
        if min_x == i64::MAX {
            return Some(Extents { x_bearing: 0.0, y_bearing: 0.0, width: 0.0, height: 0.0 });
        }
        let f = |v: i64| v as f64 / 64.0;
        Some(Extents { x_bearing: f(min_x), y_bearing: f(min_y), width: f(max_x - min_x), height: f(max_y - min_y) })
    }

    /// `show_text` of `text` in white at the current point `(x, y)` onto `surface` (premultiplied ARGB, device = user space).
    pub fn show_white(&self, surface: &mut Pixmap, text: &str, x: f64, y: f64) -> Option<()> {
        let mut pen = x;
        for ch in text.chars() {
            let g = self.glyph(ch)?;
            let index = self.face.get_char_index(ch as usize)?;
            self.face.load_glyph(index, self.hint.flags()).ok()?;
            self.face.glyph().render_glyph(RenderMode::Normal).ok()?;
            let slot = self.face.glyph();
            let bmp = slot.bitmap();
            let (w, rows, pitch) = (bmp.width() as usize, bmp.rows() as usize, bmp.pitch().unsigned_abs() as usize);
            let (left, top) = (slot.bitmap_left(), slot.bitmap_top());
            let gx = (pen + 0.5).floor() as i32 + left;
            let gy = (y + 0.5).floor() as i32 - top;
            let buf = bmp.buffer();
            let (sw, sh) = (surface.width() as i32, surface.height() as i32);
            for r in 0..rows {
                for c in 0..w {
                    let (px, py) = (gx + c as i32, gy + r as i32);
                    if px < 0 || py < 0 || px >= sw || py >= sh {
                        continue;
                    }
                    let m = u32::from(buf[r * pitch + c]);
                    if m == 0 {
                        continue;
                    }
                    let i = (py as usize * sw as usize + px as usize) * 4;
                    let d = &mut surface.data_mut()[i..i + 4];
                    for ch in d.iter_mut() {
                        *ch = (m + u32::from(mul_un8(u32::from(*ch), 255 - m))).min(255) as u8;
                    }
                }
            }
            pen += g.advance as f64 / 64.0;
        }
        Some(())
    }
}

// ------------------------------------------------------------------------------------------------------------- the badge

type Pt = (f64, f64);

/// `cairo_arc(xc, yc, r, a1, a2)` cut as cairo does into cubic segments `(a, b, c, d)`: at most pi/2 each at this radius and tolerance
/// (`_arc_segments_needed`: tolerance 0.1 / r = 0.011 is first satisfied by the table entry pi/2, whose error is 0.00027; the limit is the
/// true pi/2, so an arc of the literal 3.14159265 still has two segments), each with `h = 4/3 tan(da / 4)`.
fn arc_segments(xc: f64, yc: f64, r: f64, a1: f64, a2: f64) -> Vec<[Pt; 4]> {
    let n = ((a2 - a1) / std::f64::consts::FRAC_PI_2).ceil().max(1.0) as usize;
    let da = (a2 - a1) / n as f64;
    let h = 4.0 / 3.0 * (da / 4.0).tan();
    (0..n)
        .map(|i| {
            let (b0, b1) = (a1 + da * i as f64, a1 + da * (i + 1) as f64);
            let (c0, s0, c1, s1) = (b0.cos(), b0.sin(), b1.cos(), b1.sin());
            [(xc + r * c0, yc + r * s0), (xc + r * (c0 - h * s0), yc + r * (s0 + h * c0)), (xc + r * (c1 + h * s1), yc + r * (s1 - h * c1)), (xc + r * c1, yc + r * s1)]
        })
        .collect()
}

/// `_cairo_spline_error_squared`: the larger squared distance of the two control points from the chord (clamped to its ends).
fn spline_error2(a: Pt, b: Pt, c: Pt, d: Pt) -> f64 {
    let (mut bdx, mut bdy, mut cdx, mut cdy) = (b.0 - a.0, b.1 - a.1, c.0 - a.0, c.1 - a.1);
    if a != d {
        let (dx, dy) = (d.0 - a.0, d.1 - a.1);
        let v = dx * dx + dy * dy;
        let u = bdx * dx + bdy * dy;
        if u > 0.0 {
            if v <= u {
                bdx -= dx;
                bdy -= dy;
            } else {
                bdx -= u / v * dx;
                bdy -= u / v * dy;
            }
        }
        let u = cdx * dx + cdy * dy;
        if u > 0.0 {
            if v <= u {
                cdx -= dx;
                cdy -= dy;
            } else {
                cdx -= u / v * dx;
                cdy -= u / v * dy;
            }
        }
    }
    (bdx * bdx + bdy * bdy).max(cdx * cdx + cdy * cdy)
}

/// `_cairo_spline_decompose_into` (de Casteljau until the error is below tolerance 0.1): appends the end points.
fn flatten(a: Pt, b: Pt, c: Pt, d: Pt, out: &mut Vec<Pt>) {
    if spline_error2(a, b, c, d) < 0.01 {
        out.push(d);
        return;
    }
    let mid = |p: Pt, q: Pt| ((p.0 + q.0) / 2.0, (p.1 + q.1) / 2.0);
    let (ab, bc, cd) = (mid(a, b), mid(b, c), mid(c, d));
    let (abc, bcd) = (mid(ab, bc), mid(bc, cd));
    let m = mid(abc, bcd);
    flatten(a, ab, abc, m, out);
    flatten(m, bcd, cd, d, out);
}

/// The coverage (0..255) of a closed polygon under the non-zero rule, the way cairo's scan converter counts it: x in 24.8 fixed point,
/// 15 sub-scanlines per pixel sampled at their centres, exact horizontal span coverage in each. The residue against cairo (its edge
/// stepping and area rounding are not translated): at most 6 of 255 on the rim pixels (test `the_badge_pictures_equal_the_originals`).
fn coverage(poly: &[Pt], w: usize, h: usize) -> Vec<u8> {
    const SUB: usize = 15;
    let fixed = |v: f64| (v * 256.0).round() / 256.0;
    let poly: Vec<Pt> = poly.iter().map(|p| (fixed(p.0), fixed(p.1))).collect();
    let mut acc = vec![0.0_f64; w * h];
    for py in 0..h {
        for k in 0..SUB {
            let ys = py as f64 + (k as f64 + 0.5) / SUB as f64;
            let mut xs: Vec<(f64, i32)> = Vec::new();
            for i in 0..poly.len() {
                let (p, q) = (poly[i], poly[(i + 1) % poly.len()]);
                if (p.1 <= ys && ys < q.1) || (q.1 <= ys && ys < p.1) {
                    let t = (ys - p.1) / (q.1 - p.1);
                    xs.push((p.0 + t * (q.0 - p.0), if q.1 > p.1 { 1 } else { -1 }));
                }
            }
            xs.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut wind = 0;
            for j in 0..xs.len() {
                if wind != 0 {
                    let (x0, x1) = (xs[j - 1].0, xs[j].0);
                    let (first, last) = (x0.floor().max(0.0) as usize, (x1.ceil().max(0.0) as usize).min(w));
                    for px in first..last {
                        acc[py * w + px] += ((x1.min(px as f64 + 1.0) - x0.max(px as f64)).max(0.0)) / SUB as f64;
                    }
                }
                wind += xs[j].1;
            }
        }
    }
    acc.iter().map(|c| (c * 255.0).round().clamp(0.0, 255.0) as u8).collect()
}

/// The pill of `badge()` as a coverage mask: `arc` (left half, bottom to top), `arc` (right half, top to bottom; the implicit `line_to`
/// runs along the top), `close_path` (along the bottom).
fn pill_mask(x: f64, y: f64, width: f64, height: f64, w: usize, h: usize) -> Vec<u8> {
    let first = arc_segments(x + height / 2.0, y + height / 2.0, height / 2.0, 0.5 * PI, 1.5 * PI);
    let second = arc_segments(x + width - height / 2.0, y + height / 2.0, height / 2.0, 1.5 * PI, 2.5 * PI);
    let mut poly: Vec<Pt> = vec![first[0][0]];
    for (i, seg) in first.iter().chain(second.iter()).enumerate() {
        if i == first.len() {
            poly.push(seg[0]);
        }
        flatten(seg[0], seg[1], seg[2], seg[3], &mut poly);
    }
    coverage(&poly, w, h)
}

/// `badge` with a pre-loaded [`CairoFont`].
pub fn badge_with_font(base: &Pixmap, label: &str, accent: Rgb, font: &CairoFont) -> Option<Pixmap> {
    badge_with_font_scaled(base, label, accent, font, 1.0, 1.0)
}

fn badge_with_font_scaled(base: &Pixmap, label: &str, accent: Rgb, font: &CairoFont, sx: f64, sy: f64) -> Option<Pixmap> {
    let mut surface = base.clone();
    let e = font.extents(label)?;
    let width = f64::max(18.0 * sx, e.width + 8.0 * sx);
    let (x, y, height) = (f64::from(surface.width()) - width - sx, sy, PILL_H * sy);
    // the pill
    let mask = pill_mask(x, y, width, height, surface.width() as usize, surface.height() as usize);
    let Rgb(r, g, b) = accent;
    for (d, m) in surface.data_mut().as_chunks_mut::<4>().0.iter_mut().zip(mask.iter()) {
        let cov = u32::from(*m);
        if cov == 0 {
            continue;
        }
        // OVER with an a8 mask and an opaque solid: d = s * m + d * (1 - m)
        for (ch, s) in d.iter_mut().zip([r, g, b, 255]) {
            *ch = (u32::from(mul_un8(u32::from(s), cov)) + u32::from(mul_un8(u32::from(*ch), 255 - cov))).min(255) as u8;
        }
    }
    // the number
    font.show_white(&mut surface, label, x + (width - e.width) / 2.0 - e.x_bearing, y + (height - e.height) / 2.0 - e.y_bearing)?;
    Some(through_png(&surface))
}

/// `badge(icons, count)` of `telegram_panel.py` on the in-memory `base` (`telegram-accent.png` as cairo reads it). The picture as Qt gets it
/// from the PNG (already [`through_png`]).
pub fn badge(base: &Pixmap, label: &str, accent: Rgb, font_path: &Path, hint: Hint) -> Option<Pixmap> {
    let size = if label.chars().count() < 3 { 11.0 } else { 9.0 };
    let font = CairoFont::open(font_path, size, hint).ok()?;
    badge_with_font(base, label, accent, &font)
}

// ------------------------------------------------------------------------------------------------------------- the art

/// Where the PNGs of the logo live: `$SKY_PANEL_ICONS`, else `~/.local/share/panel-icons` (`os.path.expanduser`).
pub fn icons_dir(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if let Some(d) = env("SKY_PANEL_ICONS").filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(d));
    }
    Some(PathBuf::from(env("HOME").filter(|h| !h.is_empty())?).join(".local/share/panel-icons"))
}

/// `NUMBER_FONT`'s sibling: the file of `Consolas:bold` (`~/.local/share/fonts/consolab.ttf`, else beside the share).
pub fn bold_font(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let home = PathBuf::from(env("HOME").filter(|h| !h.is_empty())?);
    let installed = home.join(".local/share/fonts/consolab.ttf");
    if installed.is_file() {
        return Some(installed);
    }
    let share = match env("SKY_DESKTOP_SHARE").filter(|s| !s.is_empty()) {
        Some(s) => PathBuf::from(s),
        None => home.join(".local/share/sky-desktop"),
    };
    let beside = share.parent().map(|p| p.join("fonts/consolab.ttf")).filter(|p| p.is_file());
    Some(beside.unwrap_or(installed))
}

/// The three pictures (as Qt gets them from the PNG files) and the maker of badges, with the per-label cache of `panel-telegram-<label>.png`.
type DeviceArtCache = HashMap<(Art, u32, u32), Option<Rc<Pixmap>>>;

pub struct TelegramArt {
    icons: PathBuf,
    font_path: PathBuf,
    hint: Hint,
    off: Pixmap,
    normal: Pixmap,
    accent_base: Pixmap,
    accent: Rgb,
    font_11: CairoFont,
    font_9: CairoFont,
    badges: RefCell<HashMap<String, Option<Rc<Pixmap>>>>,
    pills: RefCell<HashMap<String, Option<Rc<Pixmap>>>>,
    device: RefCell<DeviceArtCache>,
}

impl TelegramArt {
    pub fn load(icons: &Path, accent: Rgb, font: PathBuf, hint: Hint) -> Option<TelegramArt> {
        let load = |name: &str| Pixmap::load_png(icons.join(name)).ok();
        let font_11 = CairoFont::open(&font, 11.0, hint).ok()?;
        let font_9 = CairoFont::open(&font, 9.0, hint).ok()?;
        Some(TelegramArt {
            icons: icons.to_path_buf(),
            font_path: font,
            hint,
            off: crate::render::vector::fade(&load("telegram-off.png")?, 0.50),
            normal: load("telegram.png")?,
            accent_base: load("telegram-accent.png")?,
            accent,
            font_11,
            font_9,
            badges: RefCell::new(HashMap::new()),
            pills: RefCell::new(HashMap::new()),
            device: RefCell::new(HashMap::new()),
        })
    }

    /// The file the digits are written with.
    pub fn font(&self) -> &Path {
        &self.font_path
    }

    /// The same art with the digits of another font file; `None`: the file does not open as a font.
    pub fn with_font(&self, font: PathBuf) -> Option<TelegramArt> {
        TelegramArt::load(&self.icons, self.accent, font, self.hint)
    }

    /// The picture of an art state (reference px, 45 x 37), `None` when a badge could not be made.
    pub fn picture(&self, art: &Art) -> Option<Rc<Pixmap>> {
        match art {
            Art::Off => Some(Rc::new(self.off.clone())),
            Art::Normal => Some(Rc::new(self.normal.clone())),
            Art::Badge(label) => self
                .badges
                .borrow_mut()
                .entry(label.clone())
                .or_insert_with(|| {
                    let font = if label.chars().count() < 3 { &self.font_11 } else { &self.font_9 };
                    badge_with_font(&self.accent_base, label, self.accent, font).map(Rc::new)
                })
                .clone(),
        }
    }

    /// Compose at the output size; the cache keeps both outputs' sizes side by side.
    pub fn picture_at(&self, art: &Art, size: (u32, u32)) -> Option<Rc<Pixmap>> {
        if size == CANVAS {
            return self.picture(art);
        }
        let key = (art.clone(), size.0, size.1);
        if let Some(pm) = self.device.borrow().get(&key) {
            return pm.clone();
        }
        let load = |name: &str| crate::render::icons::load_png_scaled(&self.icons.join(name), size.0, size.1);
        let made = match art {
            Art::Off => Some(crate::render::vector::fade(&load("telegram-off.png")?, 0.50)),
            Art::Normal => load("telegram.png"),
            Art::Badge(label) => {
                let sx = f64::from(size.0) / f64::from(CANVAS.0);
                let sy = f64::from(size.1) / f64::from(CANVAS.1);
                let font_size = if label.chars().count() < 3 { 11.0 } else { 9.0 };
                let font = CairoFont::open(&self.font_path, font_size * sy, self.hint).ok()?;
                badge_with_font_scaled(&load("telegram-accent.png")?, label, self.accent, &font, sx, sy)
            }
        };
        let made = made.map(Rc::new);
        self.device.borrow_mut().insert(key, made.clone());
        made
    }

    /// The same pill drawing used on Telegram's own picture, on a transparent base for dock icons.
    pub fn pill(&self, label: &str) -> Option<Rc<Pixmap>> {
        self.pills.borrow_mut().entry(label.to_owned()).or_insert_with(|| {
            let font = if label.chars().count() < 3 { &self.font_11 } else { &self.font_9 };
            let width = f64::max(18.0, font.extents(label)?.width + 8.0).ceil() as u32 + 1;
            badge_with_font(&Pixmap::new(width, 20)?, label, self.accent, font).map(Rc::new)
        }).clone()
    }
}

// ------------------------------------------------------------------------------------------------------------- the item

/// The item in the panel: no click of its own here (the window list and the toggle are step 3.2), no tooltip (`<tool></tool>`).
pub struct TelegramItem {
    art: Option<Rc<TelegramArt>>,
    dpr: f64,
    logical: (f64, f64),
    origin: (f64, f64),
    view: View,
    shown_at: IRect,
    bounds: IRect,
    state: TelegramState,
    shown: Art,
    drawn: Option<Pixmap>,
    lit: bool,
    pub paints: u32,
}

impl TelegramItem {
    pub fn new(picture: impl Into<Placed>, dpr: f64, art: Option<Rc<TelegramArt>>) -> TelegramItem {
        let placed: Placed = picture.into();
        let picture = placed.picture;
        let (view, origin) = (placed.view_at(dpr), placed.node);
        let (x0, y0, x1, y1) = crate::render::vector::picture_rect((picture.w, picture.h), origin, &view).unwrap_or_else(|| {
            let (x, y) = ((picture.x * dpr).round() as i32, (picture.y * dpr).round() as i32);
            (x, y, x + ((picture.w * dpr).round() as i32).max(1), y + ((picture.h * dpr).round() as i32).max(1))
        });
        let mut item = TelegramItem {
            art,
            dpr,
            logical: (picture.w, picture.h),
            origin,
            view,
            shown_at: IRect::new(x0, y0, x1, y1),
            bounds: IRect::covering(picture.x, picture.y, picture.w, picture.h, dpr).union(IRect::new(x0, y0, x1, y1)),
            state: TelegramState::START,
            shown: TelegramState::START.art(),
            drawn: None,
            lit: false,
            paints: 0,
        };
        item.drawn = item.make_picture();
        item
    }

    fn make_picture(&self) -> Option<Pixmap> {
        let size = crate::render::icons::picture_device_size(self.logical, self.dpr);
        let tex = self.art.as_ref()?.picture_at(&self.shown, size)?;
        gpu::draw_texture(&tex, self.logical, self.origin, &self.view, Filter::Nearest).map(|(_, pm)| pm)
    }

    pub fn state(&self) -> TelegramState {
        self.state
    }

    /// The art state now shown.
    pub fn shown(&self) -> &Art {
        &self.shown
    }

    /// A new count / presence. The device rectangle that looks different now (the picture rectangle when the art state changed).
    pub fn apply(&mut self, state: TelegramState) -> Option<IRect> {
        self.state = state;
        let art = state.art();
        if art == self.shown {
            return None;
        }
        self.shown = art;
        self.drawn = self.make_picture();
        Some(self.bounds)
    }

    /// The device pixels of the picture now shown.
    pub fn drawn(&self) -> Option<&Pixmap> {
        self.drawn.as_ref()
    }
}

impl Item for TelegramItem {
    fn feed(&mut self, feed: &Feed, _now_ms: i64) -> Option<IRect> {
        match feed {
            Feed::Telegram(state) => self.apply(*state),
            _ => None,
        }
    }

    fn kind(&self) -> &str {
        "telegram"
    }

    fn bounds(&self) -> IRect {
        self.bounds
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("telegram", self.bounds)]
    }

    fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        if self.lit == lit {
            return None;
        }
        self.lit = lit;
        Some(self.bounds)
    }

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        self.paints += 1;
        let Some(pm) = &self.drawn else { return };
        let area = self.shown_at.intersect(clip).clip_to((canvas.width(), canvas.height()));
        if area.is_empty() {
            return;
        }
        let local = IntRect::from_xywh(area.x0 - self.shown_at.x0, area.y0 - self.shown_at.y0, area.width() as u32, area.height() as u32);
        let Some(part) = local.and_then(|r| pm.clone_rect(r)) else { return };
        let part = crate::render::vector::fade(&part, crate::wayland::input::opacity(self.lit));
        canvas.draw_pixmap(area.x0, area.y0, part.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
    fn telegram_badge_is_composed_and_cached_at_each_output_size() {
        let art = Rc::new(art());
        let logical = (45.0 / 1.4, 37.0 / 1.4);
        let badge = Art::Badge("42".into());
        let mut sizes = Vec::new();
        for dpr in [1.0, 1.5, 2.0] {
            let size = crate::render::icons::picture_device_size(logical, dpr);
            let pm = art.picture_at(&badge, size).expect("badge");
            assert_eq!((pm.width(), pm.height()), size);
            sizes.push(size);
        }
        let first = art.picture_at(&badge, sizes[0]).unwrap();
        let second = art.picture_at(&badge, sizes[1]).unwrap();
        assert!(!Rc::ptr_eq(&first, &second));
        assert!(Rc::ptr_eq(&first, &art.picture_at(&badge, sizes[0]).unwrap()));
    }

    fn repo() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../setup")
    }

    fn icons() -> PathBuf {
        repo().join("desktop/share/panel-icons")
    }

    fn font() -> PathBuf {
        repo().join("desktop/share/fonts/consolab.ttf")
    }

    fn art() -> TelegramArt {
        // the owner's fontconfig: hintslight
        TelegramArt::load(&icons(), Rgb(0x0d, 0x8e, 0xcb), font(), Hint::Light).expect("art")
    }

    /// The digits take another font file, and a file that is no font changes nothing.
    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
    fn the_counter_takes_another_font_file() {
        let art = art();
        assert_eq!(art.font(), font());
        let other = repo().join("desktop/share/fonts/consola.ttf");
        let with = art.with_font(other.clone()).expect("the regular Consolas");
        assert_eq!(with.font(), other);
        let (bold, regular) = (art.picture(&Art::Badge("7".into())).expect("badge"), with.picture(&Art::Badge("7".into())).expect("badge"));
        assert_ne!(bold.data(), regular.data(), "the digit is drawn with the other file");
        assert!(art.with_font(repo().join("desktop/share/sky-desktop/theme.json")).is_none());
    }

    // parity: G2-252 (label), G2-259 (the three states: running() or count > 0 decides off, then count decides plain / badge)
    #[test]
    fn labels_and_art_states_follow_render() {
        assert_eq!(label(1), "1");
        assert_eq!(label(99), "99");
        assert_eq!(label(100), "99+");
        assert_eq!(label(1234), "99+");
        assert_eq!(label(-1), "-1");
        assert_eq!(art_state(false, 0), Art::Off);
        assert_eq!(art_state(false, 5), Art::Off, "render(False, 5): the off logo (publish passes running() or count > 0)");
        assert_eq!(art_state(true, 0), Art::Normal);
        assert_eq!(art_state(true, 9), Art::Badge("9".into()));
        assert_eq!(art_state(true, -1), Art::Badge("-1".into()), "`elif count:` is true for a negative count");
        let s = |count, running| TelegramState { count, running };
        assert_eq!(s(0, Running::Unknown).art(), Art::Off, "unknown presence: M-2273");
        assert_eq!(s(0, Running::No).art(), Art::Off);
        assert_eq!(s(0, Running::Yes).art(), Art::Normal);
        assert_eq!(s(3, Running::Unknown).art(), Art::Badge("3".into()), "a positive count proves a client: running() or count > 0");
        assert_eq!(s(3, Running::No).art(), Art::Badge("3".into()));
        assert_eq!(s(-1, Running::No).art(), Art::Off, "count > 0 is false for -1");
        assert_eq!(s(-1, Running::Yes).art(), Art::Badge("-1".into()));
    }

    // the seam: a presence that is not known yet
    #[test]
    fn the_unknown_presence_is_the_start_state() {
        assert_eq!(TelegramState::of(0, &UnknownPresence), TelegramState::START);
        struct Fixed(Running);
        impl Presence for Fixed {
            fn running(&self) -> Running {
                self.0
            }
        }
        assert_eq!(TelegramState::of(2, &Fixed(Running::Yes)), TelegramState { count: 2, running: Running::Yes });
    }

    // The off PNG is faded at load time; the running picture keeps its original pixels.
    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
    fn the_plain_states_are_the_png_files() {
        let a = art();
        let off = a.picture(&Art::Off).unwrap();
        let normal = a.picture(&Art::Normal).unwrap();
        assert_eq!((off.width(), off.height()), CANVAS);
        assert_eq!((normal.width(), normal.height()), CANVAS);
        assert_ne!(off.data(), normal.data());
        let original = Pixmap::load_png(icons().join("telegram-off.png")).expect("off PNG");
        assert_eq!(off.data(), crate::render::vector::fade(&original, 0.50).data());
    }

    fn fixture(name: &str) -> Vec<u8> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
        let pm = Pixmap::load_png(&path).expect("fixture png");
        straight_rgba(&pm)
    }

    /// Per-channel comparison of two straight RGBA buffers: (pixels that differ, max delta, sum of deltas).
    fn compare(a: &[u8], b: &[u8]) -> (usize, i32, i64) {
        let (mut n, mut max, mut sum) = (0, 0, 0_i64);
        for (p, q) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
            let d = p.iter().zip(q).map(|(x, y)| (i32::from(*x) - i32::from(*y)).abs()).max().unwrap_or(0);
            if d > 0 {
                n += 1;
                max = max.max(d);
                sum += i64::from(d);
            }
        }
        (n, max, sum)
    }

    fn item(art: Option<Rc<TelegramArt>>) -> TelegramItem {
        // the owner's slot at dpr 1.4: the picture 45 / 1.4 x 37 / 1.4 logical px at an integer position
        let rect = crate::layout::Rect { x: 1264.0, y: 11.0, w: 45.0 / 1.4, h: 37.0 / 1.4 };
        TelegramItem::new(rect, 1.4, art)
    }

    fn oracle(state: &str) -> Vec<u8> {
        let dir = repo().join("work/2026-11-04-panel-rust/oracle/pictures/dpr1.4/telegram");
        let file = std::fs::read_dir(dir).unwrap().filter_map(Result::ok).map(|e| e.path()).find(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(state))).expect("oracle picture");
        Pixmap::load_png(file).unwrap().data().to_vec()
    }

    // parity: ITM-006, TGM-006 (the plain art states drawn 1:1 at dpr 1.4 are what Qt drew: oracle/pictures/dpr1.4/telegram, compared as premultiplied
    // pixels = over black; the Qt reference is the software scene graph, the item draws the GPU model. The oracle's LAST row (y = 36) is empty where the PNG
    // has a faint edge (alpha 5..143): the software renderer cut the 37.0 px picture one row short; the GPU quad covers all 37 rows, as the file does)
    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
    fn the_item_draws_the_png_one_to_one_like_qt() {
        let a = Rc::new(art());
        let mut it = item(Some(a));
        // start: nothing known, off
        assert_eq!(it.shown(), &Art::Off);
        let original = Pixmap::load_png(icons().join("telegram-off.png")).expect("off PNG");
        let faded = crate::render::vector::fade(&original, 0.50);
        let (n, max, _) = compare(&it.drawn().unwrap().data()[..36 * 45 * 4], &faded.data()[..36 * 45 * 4]);
        assert!(n <= 3 && max <= 2, "off: {n} px, max {max}");
        assert!(it.apply(TelegramState { count: 0, running: Running::Yes }).is_some());
        let (n, max, _) = compare(&it.drawn().unwrap().data()[..36 * 45 * 4], &oracle("art-normal")[..36 * 45 * 4]);
        assert!(n <= 3 && max <= 2, "normal: {n} px, max {max}");
    }

    // the damage rule: only a change of the art state answers a rectangle; the count behind the same art, or the same fact again, none
    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
    fn only_a_change_of_art_repaints() {
        let mut it = item(Some(Rc::new(art())));
        let s = |count, running| TelegramState { count, running };
        assert_eq!(it.apply(s(0, Running::Unknown)), None, "the start state again");
        assert!(it.apply(s(3, Running::Unknown)).is_some(), "off -> badge 3");
        assert_eq!(it.shown(), &Art::Badge("3".into()));
        assert!(it.apply(s(4, Running::Yes)).is_some(), "badge 3 -> badge 4");
        assert!(it.apply(s(100, Running::Yes)).is_some());
        assert_eq!(it.apply(s(250, Running::Yes)), None, "99+ stays 99+");
        assert!(it.apply(s(0, Running::Yes)).is_some(), "-> plain");
        assert!(it.apply(s(0, Running::No)).is_some(), "-> off");
        // the Feed seam
        use super::super::Feed;
        assert!(it.feed(&Feed::Telegram(s(1, Running::Yes)), 0).is_some());
        assert_eq!(it.feed(&Feed::Layout(None), 0), None, "other facts are not its business");
        // lit / dim
        assert!(it.set_lit(true).is_some());
        assert_eq!(it.set_lit(true), None);
    }

    // no icons or font on the machine: the item still lays out and draws nothing (the original's markup then fell back to the text)
    #[test]
    fn an_item_without_art_draws_nothing_and_does_not_panic() {
        let mut it = item(None);
        assert!(it.drawn().is_none());
        assert!(it.apply(TelegramState { count: 5, running: Running::Yes }).is_some());
        assert!(it.drawn().is_none());
    }

    // parity: G2-252..G2-258. Oracle: tests/fixtures/telegram-consolas-*.png, made by the ORIGINAL telegram_panel.badge() (pycairo 1.29, cairo 1.18, the
    // owner's Consolas Bold); the older telegram-badge-*.png of the 0.7 fixture set were made in a sandbox without the font (a fallback face) and are not the
    // panel's look
    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
    fn extents_equal_cairo() {
        // pycairo 1.29 / cairo 1.18, Consolas Bold, the owner's fontconfig
        for (text, size, want) in [("1", 11.0, (0.0, -8.0, 6.0, 8.0)), ("42", 11.0, (0.0, -8.0, 12.0, 8.0)), ("99+", 9.0, (0.0, -6.0, 15.0, 6.0))] {
            let f = CairoFont::open(&font(), size, Hint::Light).unwrap();
            let e = f.extents(text).unwrap();
            assert_eq!((e.x_bearing, e.y_bearing, e.width, e.height), want, "{text}");
        }
    }

    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
    fn the_badge_pictures_equal_the_originals() {
        let a = art();
        let mut report = Vec::new();
        for (count, file) in [(1, "telegram-consolas-1.png"), (9, "telegram-consolas-9.png"), (10, "telegram-consolas-10.png"), (42, "telegram-consolas-42.png"), (99, "telegram-consolas-99.png"), (100, "telegram-consolas-99plus.png"), (-1, "telegram-consolas-minus1.png")] {
            let pm = a.picture(&Art::Badge(label(count))).expect("badge");
            let ours = straight_rgba(&pm);
            let want = fixture(file);
            let (n, max, sum) = compare(&ours, &want);
            report.push(format!("{file}: differing px {n} max {max} sum {sum}"));
            assert_eq!(ours.len(), want.len());
            // text, pill position, colours and every untouched pixel are exact; what differs is the rim of the pill: cairo's own coverage
            // arithmetic (tor scan converter) is counted here, not translated
            assert!(max <= 6 && n <= 45, "{file}: differing px {n} max {max}");
        }
        eprintln!("{}", report.join("\n"));
    }

    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
    fn telegram_art_reuses_cached_fonts_across_badge_updates() {
        let a = art();
        let pm1 = a.picture(&Art::Badge("1".into())).expect("badge 1");
        let pm42 = a.picture(&Art::Badge("42".into())).expect("badge 42");
        let pm100 = a.picture(&Art::Badge("99+".into())).expect("badge 99+");
        assert_eq!((pm1.width(), pm1.height()), CANVAS);
        assert_eq!((pm42.width(), pm42.height()), CANVAS);
        assert_eq!((pm100.width(), pm100.height()), CANVAS);
    }

    // ---- 2.2g-presence: the presence rule over a scripted window model and the process fact -------------------------------------------

    use crate::data::windows::{Event as WEvent, Model, Rect, Screen, WindowEvent, state};

    fn screens() -> Vec<Screen> {
        vec![Screen { name: "Virtual-0".into(), rect: Rect::new(0, 0, 1440, 900) }]
    }

    fn open(m: &mut Model, uuid: &str, app: &str, flags: u32) {
        m.apply(WEvent::Created { uuid: uuid.into() }, 0);
        for e in [WindowEvent::AppId(app.into()), WindowEvent::Title("t".into()), WindowEvent::State(flags), WindowEvent::Geometry(Rect::new(10, 10, 100, 100)), WindowEvent::InitialState] {
            m.apply(WEvent::Window { uuid: uuid.into(), event: e }, 0);
        }
    }

    fn ev(m: &mut Model, uuid: &str, e: WindowEvent) {
        m.apply(WEvent::Window { uuid: uuid.into(), event: e }, 0);
    }

    // parity: G2-045, TGM-001, TGM-002 (a Telegram row of the unfiltered model = running; other apps are not Telegram)
    #[test]
    fn a_telegram_window_appears_and_disappears() {
        let mut m = Model::new();
        let sc = screens();
        assert!(!windows_running(&m, &sc));
        open(&mut m, "{x}", "org.kde.dolphin", 0);
        assert!(!windows_running(&m, &sc), "another program's window");
        open(&mut m, "{t}", "org.telegram.desktop", state::CLOSEABLE);
        assert!(windows_running(&m, &sc));
        open(&mut m, "{t2}", "TelegramDesktop", 0);
        ev(&mut m, "{t}", WindowEvent::Unmapped);
        assert!(windows_running(&m, &sc), "the second Telegram window keeps it running (case-insensitive id)");
        ev(&mut m, "{t2}", WindowEvent::Unmapped);
        assert!(!windows_running(&m, &sc));
    }

    // TGM-001: no desktop / activity / screen filter, minimized rows stay; skip-taskbar windows are not rows
    #[test]
    fn minimized_and_other_desktop_windows_count_a_tray_window_does_not() {
        let sc = screens();
        let mut m = Model::new();
        open(&mut m, "{t}", "org.telegram.desktop", state::MINIMIZED);
        assert!(windows_running(&m, &sc), "minimized");
        let mut m = Model::new();
        open(&mut m, "{t}", "org.telegram.desktop", 0);
        ev(&mut m, "{t}", WindowEvent::DesktopEntered("{desktop-3}".into()));
        assert!(windows_running(&m, &sc), "on a desktop that is not the current one (filterByVirtualDesktop false)");
        let mut m = Model::new();
        open(&mut m, "{t}", "org.telegram.desktop", 0);
        ev(&mut m, "{t}", WindowEvent::ActivityEntered("{some-activity}".into()));
        assert!(windows_running(&m, &sc), "on another activity (filterByActivity false)");
        let mut m = Model::new();
        open(&mut m, "{t}", "org.telegram.desktop", state::SKIPTASKBAR);
        assert!(!windows_running(&m, &sc), "skip-taskbar: no row; the process fact covers the tray");
    }

    // G2-045 mechanism: the union of the window rows and the process; the process alone keeps the logo lit (Telegram in the tray)
    #[test]
    fn running_is_the_union_of_the_window_and_the_process() {
        let mut f = TelegramFacts::default();
        assert_eq!(f.running(), Running::Unknown);
        assert_eq!(f.set_windows(false), None, "the start state is Unknown; windows alone answering no is still Unknown (the off art is unchanged)");
        assert_eq!(f.running(), Running::Unknown);
        // the process answers: no -> No (the art is the same, so nothing is fed)
        assert_eq!(f.set_unity(0, Some(false)), Some(TelegramState { count: 0, running: Running::No }));
        // a window appears
        assert_eq!(f.set_windows(true), Some(TelegramState { count: 0, running: Running::Yes }));
        assert_eq!(f.set_windows(true), None, "no change, no feed");
        // the window closes to the tray: the process stays
        assert_eq!(f.set_unity(0, Some(true)), None, "still Yes");
        assert_eq!(f.set_windows(false), None, "tray: the process keeps it running");
        assert_eq!(f.running(), Running::Yes);
        // the process exits
        assert_eq!(f.set_unity(0, Some(false)), Some(TelegramState { count: 0, running: Running::No }));
        assert_eq!(f.running(), Running::No);
    }

    // the count is the third fact: `running() or count > 0`
    #[test]
    fn a_count_without_any_window_is_a_badge() {
        let mut f = TelegramFacts::default();
        f.set_windows(false);
        f.set_unity(0, Some(false));
        let s = f.set_unity(3, Some(false)).expect("count changed");
        assert_eq!(s.art(), Art::Badge("3".into()), "count > 0 proves a client");
        let s = f.set_unity(0, Some(false)).expect("count cleared");
        assert_eq!(s.art(), Art::Off);
        f.set_windows(true);
        assert_eq!(f.set_unity(5, Some(false)).map(|s| s.art()), Some(Art::Badge("5".into())));
    }

    #[test]
    fn own_count_overrides_unity_and_falls_back_without_changing_presence() {
        let mut f = TelegramFacts::default();
        f.set_windows(false);
        f.set_unity(4, Some(true));
        assert_eq!(f.set_own(Some(2)), Some(TelegramState { count: 2, running: Running::Yes }));
        assert_eq!(f.set_unity(7, Some(true)), None);
        assert_eq!(f.set_own(Some(0)), Some(TelegramState { count: 0, running: Running::Yes }));
        assert_eq!(f.set_own(None), Some(TelegramState { count: 7, running: Running::Yes }));
        assert_eq!(f.client(), Some(true));
    }
}
