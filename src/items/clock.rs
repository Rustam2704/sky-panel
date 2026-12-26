//! The clock item (ITM-017, step 2.2a): `HH:MM` as a seven-segment picture with ghost segments, the colon lit on even seconds.
//!
//! Translation of `panel-clock` (the minute / colon-phase decision), `panel-clock-render` and `clockface.py` (the drawing: DSEG7
//! Classic Bold Italic outlines at 18 pt of the screen DPI, ghost `88:88` at 20 % of the foreground colour, the time in `light`, the
//! colon hidden on odd seconds, one canvas either way). The original writes two SVG files and the plasmoid shows one of them;
//! here the same SVG text is made in process ([`ClockFace::svg`], equal to `clockface.svg` for every fixture case), rasterised at
//! the device size the plasmoid's `Image { sourceSize }` asks for, and drawn over the static layer at the compact opacity (0.62,
//! lit 1.0, LAY-012).
//!
//! Time: the wall second arrives through [`Item::on_second`] (step 1.5, `timerfd` M8). The colon phase is the parity of the EPOCH
//! second (`$(( $2 % 2 ))` of `%s`), the digits are the LOCAL `%H%M` (`data::clock::local`, libc's `localtime_r`).
//! A tick that changes neither damages nothing; a new minute rasterises both faces once (the original renders both files then).

use std::collections::BTreeMap;
use std::path::PathBuf;

use tiny_skia::Pixmap;

use super::Item;
use crate::data::clock::{self, Look};
use crate::layout::{Picture, Rect as LRect};
use crate::render::vector::gpu::View;
use crate::render::frame::{IRect, blit_over};
use crate::render::glyphs::OutlineFont;
use crate::settings::{FaceStyle, FcMatch, SystemFcMatch};
use crate::theme::Rgb;

pub const FONT_FILE: &str = "DSEG7Classic-BoldItalic.ttf";
pub const FONT_FALLBACK: &str = "/usr/share/fonts/TTF/DSEG7Classic-BoldItalic.ttf";
/// The clock's size in pt (it was "DSEG7 Classic Bold Italic 18" in xfconf).
pub const POINTS: f64 = 18.0;
/// `EM` of `clockface.py`: units per em when the font's head table cannot be read.
pub const EM: f64 = 1000.0;
/// Canvas height in px (same as the date block): centred in the 66 px panel.
pub const HEIGHT: i32 = 44;
/// Opacity of the ghost segments (of the foreground colour).
pub const GHOST_OPACITY: f64 = 0.20;
pub const GHOST: &str = "88:88";
/// The clock menu's face (`clockface.svg_seconds`): ghost and canvas height.
pub const SECONDS_GHOST: &str = "88:88:88";
pub const SECONDS_HEIGHT: i32 = 88;
/// The clock menu draws its face at this fixed dpi, not the screen's.
pub const SECONDS_DPI: f64 = 288.0;

/// `font_path()`: the item's font from `panel.json` when it is a file, else the `fc-match` answer when it is the DSEG7 file, else the
/// Arch location.
pub fn dseg_font(look: &Look, fc: &dyn FcMatch) -> PathBuf {
    if let Some(f) = look.font_file() {
        return f;
    }
    let found = fc.file_of("DSEG7 Classic:bold:italic").unwrap_or_default();
    if found.ends_with(FONT_FILE) { PathBuf::from(found) } else { PathBuf::from(FONT_FALLBACK) }
}

/// Everything the drawing depends on besides the time.
#[derive(Clone, Debug, PartialEq)]
pub struct ClockStyle {
    pub font: PathBuf,
    pub face: FaceStyle,
    pub text_scale: f64,
    /// `THEME["foreground"]` (ghost segments)
    pub foreground: String,
    /// `THEME["light"]` (lit segments), `look("clock")` applied
    pub light: String,
    pub dpi: f64,
}

impl ClockStyle {
    pub fn from_look(look: &Look, dpi: f64, fc: &dyn FcMatch) -> Result<ClockStyle, String> {
        let token = |name: &str| look.token(name).ok_or_else(|| format!("KeyError: '{name}' (theme.json)"));
        Ok(ClockStyle { font: dseg_font(look, fc), face: FaceStyle::Segments, text_scale: look.text_scale(), foreground: token("foreground")?, light: token("light")?, dpi })
    }

    pub fn from_look_face(look: &Look, dpi: f64, fc: &dyn FcMatch, env: &dyn Fn(&str) -> Option<String>, face: FaceStyle) -> Result<ClockStyle, String> {
        let mut style = Self::from_look(look, dpi, fc)?;
        style.font = match face {
            FaceStyle::Segments => style.font,
            FaceStyle::Diablo => look.font_file().unwrap_or_else(|| clock::font_dir(env).unwrap_or_default().join("Diablo.ttf")),
        };
        style.face = face;
        Ok(style)
    }

    /// This system: `theme.json`, `~/.Xresources`, fontconfig, and the `panel.json` the caller has read (`Some` only when the file
    /// exists).
    pub fn load_system_with(env: &dyn Fn(&str) -> Option<String>, fc: &dyn FcMatch, cfg: Option<&crate::settings::Config>) -> Result<ClockStyle, String> {
        let face = cfg.and_then(|cfg| cfg.items.iter().find(|item| item.kind.name() == "clock")).map_or(FaceStyle::Segments, |item| item.face);
        Self::of_look_face(&Look::load_system_with("clock", env, cfg)?, env, fc, face)
    }

    /// The same of a look already made (`Live`: its own theme and the accepted settings), with this system's fonts.
    pub fn of_look(look: &Look, env: &dyn Fn(&str) -> Option<String>, fc: &dyn FcMatch) -> Result<ClockStyle, String> {
        Self::of_look_face(look, env, fc, FaceStyle::Segments)
    }

    pub fn of_look_face(look: &Look, env: &dyn Fn(&str) -> Option<String>, fc: &dyn FcMatch, face: FaceStyle) -> Result<ClockStyle, String> {
        let dpi = clock::system_dpi(env, &mut |line| crate::log::warn("dpi", &[("detail", line)]));
        ClockStyle::from_look_face(look, dpi, fc, env, face)
    }
}

struct FaceGlyph {
    path: String,
    advance: i32,
    xmin: f64,
    xmax: f64,
}

/// The DSEG7 outlines of `0123456789:` and the drawing rules of `clockface.py`.
pub struct ClockFace {
    glyphs: BTreeMap<char, FaceGlyph>,
    em: f64,
    style: ClockStyle,
    diablo_scale: f64,
    eight_middle: f64,
    /// how far up the colon is moved, in font units
    colon_lift: f64,
    digit_cell: f64,
    reference_seconds_width: f64,
}

impl ClockFace {
    pub fn load(style: &ClockStyle) -> Result<ClockFace, String> {
        let mut font = OutlineFont::open(&style.font).map_err(|e| format!("{}: {e}", style.font.display()))?;
        let mut glyphs = BTreeMap::new();
        for ch in "0123456789:".chars() {
            let g = font.glyph(ch).ok_or_else(|| format!("KeyError: {}", ch as u32))?;
            glyphs.insert(ch, FaceGlyph { path: g.svg_path(), advance: g.advance, xmin: g.xmin, xmax: g.xmax });
        }
        let upem = f64::from(font.units_per_em());
        let em = if upem > 0.0 { upem } else { EM };
        // a digit's cell: the widest ink of the ten and the font's smallest side bearing on either side of it. The advance of the
        // widest digit would stand the others far apart (the zero of Diablo is half again as wide as its neighbours).
        let digits = || (b'0'..=b'9').filter_map(|n| glyphs.get(&(n as char)));
        let bearing = digits().map(|g| g.xmin).fold(f64::INFINITY, f64::min);
        let digit_cell = digits().map(|g| g.xmax - g.xmin).fold(0.0, f64::max) + 2.0 * if bearing.is_finite() { bearing.max(0.0) } else { 0.0 };
        let (ymin, ymax) = font.y_bounds_of('8').ok_or_else(|| "digit 8 has no ink".to_string())?;
        // the colon stands at the middle of the digits' height, wherever the font has drawn it
        let colon_lift = font.y_bounds_of(':').map_or(0.0, |(lo, hi)| (ymin + ymax) / 2.0 - (lo + hi) / 2.0);
        let diablo_scale = match style.face {
            FaceStyle::Segments => 0.0,
            FaceStyle::Diablo => {
                let dseg_height = OutlineFont::open(&PathBuf::from(FONT_FALLBACK)).ok()
                    .and_then(|mut dseg| dseg.y_bounds_of('8').map(|(lo, hi)| (hi - lo) * POINTS * style.text_scale * style.dpi / 72.0 / f64::from(dseg.units_per_em())));
                dseg_height.unwrap_or(0.36 * f64::from(HEIGHT) * style.text_scale * style.dpi / 144.0) / (ymax - ymin)
            }
        };
        let reference_seconds_width = match style.face {
            FaceStyle::Segments => {
                let eight = &glyphs[&'8'];
                let colon = &glyphs[&':'];
                (5.0 * f64::from(eight.advance) + 2.0 * f64::from(colon.advance) + eight.xmax - eight.xmin)
                    * POINTS * style.text_scale * style.dpi / 72.0 / em
            }
            FaceStyle::Diablo => OutlineFont::open(&PathBuf::from(FONT_FALLBACK)).ok().and_then(|mut dseg| {
                let eight = dseg.glyph('8')?;
                let colon = dseg.glyph(':')?;
                Some((5.0 * f64::from(eight.advance) + 2.0 * f64::from(colon.advance) + eight.xmax - eight.xmin)
                    * POINTS * style.text_scale * style.dpi / 72.0 / f64::from(dseg.units_per_em()))
            }).unwrap_or(372.384 * style.text_scale * style.dpi / SECONDS_DPI),
        };
        Ok(ClockFace { glyphs, em, style: style.clone(), diablo_scale, eight_middle: (ymin + ymax) / 2.0, colon_lift, digit_cell, reference_seconds_width })
    }

    /// The style the face was made from.
    #[cfg(test)]
    pub(crate) fn style(&self) -> &ClockStyle {
        &self.style
    }

    /// `scale(dpi)`: px per font unit.
    pub fn scale(&self) -> f64 {
        POINTS * self.style.text_scale * self.style.dpi / 72.0 / self.em
    }

    fn glyph(&self, c: char) -> Result<&FaceGlyph, String> {
        self.glyphs.get(&c).ok_or_else(|| format!("KeyError: {c:?}"))
    }

    /// `canvas(dpi)`: ink width of the complete ghost face in px.
    pub fn canvas(&self) -> f64 {
        if self.style.face == FaceStyle::Diablo { return self.diablo_width(4, 1); }
        let ghost: Vec<char> = GHOST.chars().collect();
        let (first, last) = (&self.glyphs[&ghost[0]], &self.glyphs[&ghost[ghost.len() - 1]]);
        let advances: i32 = ghost[..ghost.len() - 1].iter().map(|c| self.glyphs[c].advance).sum();
        (f64::from(advances) + last.xmax - first.xmin) * self.scale()
    }

    /// `canvas` of another ghost face (`clockface.svg_seconds`: `88:88:88`): its ink width in px; an error for a character the
    /// font lacks or an empty ghost.
    pub fn canvas_of(&self, ghost: &str) -> Result<f64, String> {
        let chars: Vec<char> = ghost.chars().collect();
        let (Some(first), Some(last)) = (chars.first(), chars.last()) else { return Err("empty ghost".into()) };
        let mut advances = 0;
        for c in &chars[..chars.len() - 1] { advances += self.glyph(*c)?.advance; }
        Ok((f64::from(advances) + self.glyph(*last)?.xmax - self.glyph(*first)?.xmin) * self.scale())
    }

    fn diablo_width(&self, digits: usize, colons: usize) -> f64 {
        (digits as f64 * self.digit_cell + colons as f64 * f64::from(self.glyphs[&':'].advance)) * self.diablo_scale
    }

    pub fn canvas_seconds(&self) -> Result<f64, String> {
        match self.style.face {
            FaceStyle::Segments => self.canvas_of(SECONDS_GHOST),
            FaceStyle::Diablo => Ok(self.diablo_width(6, 2)),
        }
    }

    pub fn reference_seconds_width(&self) -> f64 { self.reference_seconds_width }

    fn diablo_paths(&self, time: &str, colon_lit: bool, height: f64) -> Result<String, String> {
        let s = self.diablo_scale;
        let baseline = height / 2.0 + self.eight_middle * s;
        let mut pen = 0.0;
        let mut out = String::new();
        for c in time.chars() {
            let g = self.glyph(c)?;
            let cell = if c == ':' { f64::from(g.advance) } else { self.digit_cell };
            if c != ':' || colon_lit {
                let x = pen * s;
                let inner = (cell - g.xmin - g.xmax) / 2.0;
                let lift = if c == ':' { self.colon_lift } else { 0.0 };
                out.push_str(&format!("<path d=\"{}\" transform=\"translate({x:.3} {baseline:.3}) scale({s:.6} {negative:.6}) translate({inner:.3} {lift:.3})\"/>", g.path, negative = -s));
            }
            pen += cell;
        }
        Ok(format!("<g fill=\"{}\">{out}</g>", self.style.light))
    }

    /// `_paths` on a canvas `height` px high (the baseline centres the em box in it), the pen starting at `-xmin(ghost[0])`.
    fn paths_in(&self, text: &str, fill: &str, opacity: f64, ghost_first: char, height: f64, hide: &str) -> Result<String, String> {
        let s = self.scale();
        let baseline = (height + self.em * s) / 2.0;
        let mut pen = -self.glyph(ghost_first)?.xmin * s;
        let mut out = String::new();
        for c in text.chars() {
            let g = self.glyph(c)?;
            if !hide.contains(c) { out.push_str(&format!("<path d=\"{}\" transform=\"translate({:.3} {:.3}) scale({:.6} {:.6})\"/>", g.path, pen, baseline, s, -s)); }
            pen += f64::from(g.advance) * s;
        }
        let fade = if opacity < 1.0 { format!(" fill-opacity=\"{opacity}\"") } else { String::new() };
        Ok(format!("<g fill=\"{fill}\"{fade}>{out}</g>"))
    }

    /// `svg_seconds(hhmmss, colon_lit)` (the clock menu's face): the time `HH:MM:SS` with both colons in the same phase,
    /// on a [`SECONDS_HEIGHT`] px canvas. Segments keep their ghost layer; Diablo has only lit outlines.
    pub fn svg_seconds(&self, hhmmss: &str, colon_lit: bool) -> Result<String, String> {
        let digits: Vec<char> = hhmmss.chars().collect();
        if digits.len() != 6 { return Err(format!("not HHMMSS: {hhmmss:?}")); }
        let time: String = [&digits[0..2], &[':'], &digits[2..4], &[':'], &digits[4..6]].concat().into_iter().collect();
        let height = f64::from(SECONDS_HEIGHT);
        let body = match self.style.face {
            FaceStyle::Segments => self.paths_in(SECONDS_GHOST, &self.style.foreground, GHOST_OPACITY, '8', height, "")?
                + &self.paths_in(&time, &self.style.light, 1.0, '8', height, if colon_lit { "" } else { ":" })?,
            FaceStyle::Diablo => self.diablo_paths(&time, colon_lit, height)?,
        };
        let w = self.canvas_seconds()?;
        Ok(format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w:.3}\" height=\"{SECONDS_HEIGHT}\" viewBox=\"0 0 {w:.3} {SECONDS_HEIGHT}\">{body}</svg>"))
    }

    /// The natural picture the layout needs (`size_rule`: ceil of the SVG's width and height, `sky-genmond picture_size`).
    pub fn picture(&self) -> Picture {
        Picture { w: self.canvas().ceil(), h: f64::from(HEIGHT), svg: true }
    }

    /// `_paths(text, fill, opacity, dpi, hide)`: the characters of `hide` keep their place and are not drawn.
    fn paths(&self, text: &str, fill: &str, opacity: f64, hide: &str) -> Result<String, String> {
        let s = self.scale();
        let baseline = (f64::from(HEIGHT) + self.em * s) / 2.0;
        let mut pen = -self.glyph(GHOST.chars().next().unwrap_or('8'))?.xmin * s;
        let mut out = String::new();
        for c in text.chars() {
            let g = self.glyph(c)?;
            if !hide.contains(c) {
                out.push_str(&format!("<path d=\"{}\" transform=\"translate({:.3} {:.3}) scale({:.6} {:.6})\"/>", g.path, pen, baseline, s, -s));
            }
            pen += f64::from(g.advance) * s;
        }
        let fade = if opacity < 1.0 { format!(" fill-opacity=\"{opacity}\"") } else { String::new() };
        Ok(format!("<g fill=\"{fill}\"{fade}>{out}</g>"))
    }

    /// `svg(hhmm, colon_lit, dpi)`: ghost `88:88` and the time on top; the colon is lit or at the ghost level; the canvas is the
    /// same either way. `hhmm` is sliced as given (`hhmm[:2]`, `hhmm[2:]`); a character the font lacks is an error.
    pub fn svg(&self, hhmm: &str, colon_lit: bool) -> Result<String, String> {
        let split = hhmm.char_indices().nth(2).map_or(hhmm.len(), |(i, _)| i);
        let time = format!("{}:{}", &hhmm[..split], &hhmm[split..]);
        let body = match self.style.face {
            FaceStyle::Segments => self.paths(GHOST, &self.style.foreground, GHOST_OPACITY, "")? + &self.paths(&time, &self.style.light, 1.0, if colon_lit { "" } else { ":" })?,
            FaceStyle::Diablo => self.diablo_paths(&time, colon_lit, f64::from(HEIGHT))?,
        };
        let w = self.canvas();
        Ok(format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w:.3}\" height=\"{HEIGHT}\" viewBox=\"0 0 {w:.3} {HEIGHT}\">{body}</svg>"))
    }
}

/// The clock's natural picture for this style (what the layout reserves before the item exists: `size_rule` = ceil of the SVG).
pub fn natural_picture(style: &ClockStyle) -> Result<Picture, String> {
    ClockFace::load(style).map(|f| f.picture())
}

/// `Sky.PanelScale.device(logical, dpr)`.
pub(crate) fn device(logical: f64, dpr: f64) -> u32 {
    (logical * dpr).round().max(1.0) as u32
}

/// The picture of an item: its logical rectangle in the panel and the translation of its Qt Quick scene graph node (what the
/// nearest-neighbour phase and the rounding of the device rectangle depend on, P64: `render::vector::node_origin`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    pub picture: LRect,
    pub node: (f64, f64),
    /// the panel window the picture is drawn into (`None`: one factor `dpr`, tests)
    pub view: Option<View>,
}

/// A bare rectangle: the node sits at the rectangle's own position (tests, items outside a layout).
impl From<LRect> for Placed {
    fn from(picture: LRect) -> Placed {
        Placed { picture, node: (picture.x, picture.y), view: None }
    }
}

impl Placed {
    /// The picture of a laid-out slot: `slot` is the window-local rectangle of the applet container (integer position), the picture's
    /// own position inside it is what Qt narrows to `float` (`anchors.centerIn`).
    pub fn in_slot(slot: &LRect, picture: LRect, view: View) -> Placed {
        Placed { picture, node: crate::render::vector::node_origin((slot.x, slot.y), (picture.x - slot.x, picture.y - slot.y)), view: Some(view) }
    }

    pub(crate) fn view_at(&self, dpr: f64) -> View {
        self.view.unwrap_or(View::Uniform(dpr))
    }
}

/// Where the picture of `art` lands on the device grid: the rectangle the Qt Quick `Image` paints at its real node origin
/// (`render::vector::picture_rect`) and its size. Only when nothing would be drawn the plain `round(size * dpr)` box at the rounded
/// position stands in.
pub(crate) fn picture_box(art: impl Into<Placed>, dpr: f64) -> (IRect, (u32, u32)) {
    let art: Placed = art.into();
    let picture = art.picture;
    if let Some((x0, y0, x1, y1)) = crate::render::vector::picture_rect((picture.w, picture.h), art.node, &art.view_at(dpr)) {
        return (IRect::new(x0, y0, x1, y1), ((x1 - x0) as u32, (y1 - y0) as u32));
    }
    let size = (device(picture.w, dpr), device(picture.h, dpr));
    let (x, y) = ((picture.x * dpr).round() as i32, (picture.y * dpr).round() as i32);
    (IRect::new(x, y, x + size.0 as i32, y + size.1 as i32), size)
}

/// A copy of `src` (drawn at opacity 1.0) at item opacity `opacity`, as Qt shows it (`render::vector::fade`).
pub(crate) fn faded(src: &Pixmap, opacity: f64) -> Pixmap {
    crate::render::vector::fade(src, opacity)
}

/// How an item's SVG becomes pixels: the Qt Quick `Image` path of `render::vector` for the item's logical rectangle at `dpr`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Raster {
    logical: (f64, f64),
    origin: (f64, f64),
    dpr: f64,
    view: View,
}

impl Raster {
    pub(crate) fn new(art: &Placed, dpr: f64) -> Raster {
        Raster { logical: (art.picture.w, art.picture.h), origin: art.node, dpr, view: art.view_at(dpr) }
    }

    /// The pixmap of exactly [`picture_box`]'s rectangle.
    pub(crate) fn svg(&self, svg: &str) -> Option<Pixmap> {
        crate::render::vector::item_picture_at(svg, self.logical, self.origin, self.dpr, &self.view)
    }
}

pub struct ClockItem {
    bounds: IRect,
    raster_of: Raster,
    face: Option<ClockFace>,
    /// what the picture shows now: (colon lit, `HHMM` as a number)
    shown: Option<(bool, u32)>,
    /// the two faces of `raster_for`'s minute: [colon at the ghost level, colon lit]
    faces: [Option<Pixmap>; 2],
    raster_for: Option<u32>,
    /// `faces[..]` at the current light, ready to blit: (colon lit, lit, minute)
    ready: Option<((bool, bool, u32), Pixmap)>,
    /// how many times the picture was drawn (a tick without a change draws nothing)
    pub paints: u32,
    /// how many SVGs were rasterised (two per minute, none per second)
    pub rasterised: u32,
    /// the item is lit (pointer over it, or its popup open): opacity 1.0 instead of 0.62 (LAY-012, step 1.5)
    lit: bool,
}

impl ClockItem {
    /// The clock of a bare scene (no resources loaded, unit tests); the panel's own clock is made by `Live::make_item` from the
    /// accepted settings. `picture`: the logical rectangle of the clock's picture in the panel (layout `Slot.picture`). Style and
    /// face are this system's plain theme, without `panel.json`; the colour argument is not used (the drawing takes its colours from
    /// the theme like the renderer did). A system whose theme or font cannot be read gets an item that keeps its slot and draws
    /// nothing, with one error line.
    pub fn new(picture: impl Into<Placed>, dpr: f64, _colour: Rgb) -> ClockItem {
        let face = ClockStyle::load_system_with(&clock::process_env, &SystemFcMatch, None).and_then(|s| ClockFace::load(&s));
        if let Err(e) = &face {
            crate::log::error("clock-face", &[("error", e)]);
        }
        ClockItem::with_face(picture, dpr, face.ok())
    }

    pub fn with_face(picture: impl Into<Placed>, dpr: f64, face: Option<ClockFace>) -> ClockItem {
        let art: Placed = picture.into();
        let (bounds, _) = picture_box(art, dpr);
        ClockItem { bounds, raster_of: Raster::new(&art, dpr), face, shown: None, faces: [None, None], raster_for: None, ready: None, paints: 0, rasterised: 0, lit: false }
    }

    /// What the clock shows at `unix_secs` (the displayed time): the colon phase of the epoch second and the local `HHMM`.
    /// `None` when libc cannot convert the instant.
    pub fn state_of(unix_secs: f64) -> Option<(bool, u32)> {
        let s = unix_secs.floor() as i64;
        let local = clock::local(s)?;
        Some((s.rem_euclid(2) == 0, local.hour * 100 + local.minute))
    }

    pub fn colon_on(&self) -> bool {
        self.shown.is_some_and(|(on, _)| on)
    }

    /// The picture the layout reserves (`None` without a face).
    pub fn picture(&self) -> Option<Picture> {
        self.face.as_ref().map(ClockFace::picture)
    }

    fn raster(&mut self, hhmm: u32) {
        if self.raster_for == Some(hhmm) {
            return;
        }
        self.faces = [None, None];
        self.ready = None;
        self.raster_for = Some(hhmm);
        // the renderer writes both pictures of a minute together
        let Some(face) = self.face.as_ref() else { return };
        for lit in [false, true] {
            let Ok(svg) = face.svg(&format!("{hhmm:04}"), lit) else { return };
            self.rasterised += 1;
            self.faces[usize::from(lit)] = self.raster_of.svg(&svg);
        }
    }
}

impl Item for ClockItem {
    fn tooltip(&self, now: f64) -> Option<String> {
        let _ = now;
        crate::data::clock::clock_tooltip(now.floor() as i64)
    }

    fn kind(&self) -> &str {
        "clock"
    }

    fn bounds(&self) -> IRect {
        self.bounds
    }

    fn wants_clock(&self) -> bool {
        true
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("clock", self.bounds)]
    }

    fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        if self.lit == lit {
            return None;
        }
        self.lit = lit;
        Some(self.bounds)
    }

    fn on_second(&mut self, unix_secs: f64) -> Option<IRect> {
        let now = Self::state_of(unix_secs)?;
        if self.shown == Some(now) {
            return None;
        }
        self.shown = Some(now);
        self.raster(now.1);
        Some(self.bounds)
    }

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        self.paints += 1;
        let Some((colon, hhmm)) = self.shown else { return };
        let key = (colon, self.lit, hhmm);
        if self.ready.as_ref().map(|r| r.0) != Some(key) {
            let opacity = crate::wayland::input::opacity(self.lit);
            let Some(raster) = self.faces[usize::from(colon)].as_ref() else { return };
            let pic = faded(raster, opacity);
            self.ready = Some((key, pic));
        }
        if let Some((_, pic)) = &self.ready {
            blit_over(canvas, pic, self.bounds.x0, self.bounds.y0, clip);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THEME: &str = r##"{"foreground": "#dfe8ee", "light": "#48daf9"}"##;

    fn style(dpi: f64) -> ClockStyle {
        ClockStyle { font: PathBuf::from(FONT_FALLBACK), face: FaceStyle::Segments, text_scale: 1.0, foreground: "#dfe8ee".into(), light: "#48daf9".into(), dpi }
    }

    #[test]
    fn diablo_has_fixed_digit_cells_and_no_ghost() {
        let style = ClockStyle { font: PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/Diablo.ttf")), face: FaceStyle::Diablo, ..style(144.0) };
        let face = ClockFace::load(&style).expect("Diablo face");
        let a = face.svg("1111", true).expect("1111");
        let b = face.svg("0808", true).expect("0808");
        let off = face.svg("0808", false).expect("colon off");
        let width = |svg: &str| svg.split("width=\"").nth(1).expect("width").split('"').next().expect("value").to_string();
        let fourth_x = |svg: &str| svg.split("translate(").nth(5).expect("fourth digit").split(' ').next().expect("x").to_string();
        assert_eq!(width(&a), width(&b));
        assert_eq!(width(&b), width(&off));
        assert_eq!(fourth_x(&a), fourth_x(&b));
        assert_eq!(off.matches("<path").count() + 1, b.matches("<path").count());
        assert!(!a.contains("fill-opacity") && !b.contains("fill-opacity") && !off.contains("fill-opacity"));
    }

    #[test]
    fn segment_seconds_hide_only_the_two_lit_colons() {
        let face = ClockFace::load(&style(288.0)).expect("segments");
        let on = face.svg_seconds("224443", true).expect("on");
        let off = face.svg_seconds("224443", false).expect("off");
        assert_eq!(on.matches("<path").count(), off.matches("<path").count() + 2);
        let light_paths = |svg: &str| svg.split("</g>").nth(1).expect("light").split("<path").skip(1).map(|path| path.split("/>").next().expect("path").to_string()).collect::<Vec<_>>();
        let on_paths = light_paths(&on);
        let off_paths = light_paths(&off);
        assert_eq!(off_paths, on_paths.into_iter().enumerate().filter_map(|(i, p)| (!matches!(i, 2 | 5)).then_some(p)).collect::<Vec<_>>());
    }

    #[test]
    #[ignore = "gallery"]
    fn gallery_faces() {
        use crate::wayland::gallery;
        use tiny_skia::{PixmapPaint, Transform};
        let dpr = gallery::DPR;
        let mut canvas = Pixmap::new((550.0 * dpr) as u32, (110.0 * dpr) as u32).expect("canvas");
        canvas.fill(tiny_skia::Color::from_rgba8(5, 8, 11, 255));
        for (row, kind) in FaceStyle::ALL.into_iter().enumerate() {
            let style = match kind {
                FaceStyle::Segments => style(144.0),
                FaceStyle::Diablo => ClockStyle { font: PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/Diablo.ttf")), face: kind, ..style(144.0) },
            };
            let face = ClockFace::load(&style).expect("face");
            for (col, (time, lit)) in [("1234", true), ("1234", false), ("0808", true), ("1111", true)].into_iter().enumerate() {
                let picture = face.picture();
                let placed = Placed::from(LRect { x: 10.0 + 135.0 * col as f64, y: 5.0 + 50.0 * row as f64, w: picture.w / dpr, h: picture.h / dpr });
                let svg = face.svg(time, lit).expect("svg");
                let pm = Raster::new(&placed, dpr).svg(&svg).expect("picture");
                let (rect, _) = picture_box(placed, dpr);
                canvas.draw_pixmap(rect.x0, rect.y0, pm.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            }
        }
        gallery::save(Some(canvas), "bar", "clock-faces");
    }

    fn item() -> ClockItem {
        let face = ClockFace::load(&style(144.0)).expect("face");
        ClockItem::with_face(LRect { x: 1917.78, y: 8.0, w: 86.43, h: 31.43 }, 1.4, Some(face))
    }

    // parity: ITM-017 parity: G2-141
    #[test]
    fn the_colon_is_on_at_even_epoch_seconds_and_the_digits_are_local() {
        assert!(ClockItem::state_of(1_700_000_000.2).expect("t").0, "even second");
        assert!(!ClockItem::state_of(1_700_000_001.9).expect("t").0, "odd second");
        let (_, a) = ClockItem::state_of(1_699_999_980.0 + 59.5).expect("t");
        let (_, b) = ClockItem::state_of(1_699_999_981.0).expect("t");
        assert_eq!(a, b, "same minute");
        let (_, c) = ClockItem::state_of(1_699_999_980.0 + 60.0).expect("t");
        assert_ne!(a, c);
        assert!(!ClockItem::state_of(-1.0).expect("t").0, "before the epoch: second -1 is odd");
        let local = clock::local(1_793_786_400).expect("local");
        assert_eq!(ClockItem::state_of(1_793_786_400.0).expect("t").1, local.hour * 100 + local.minute);
    }

    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
    fn a_second_changes_the_picture_only_when_the_state_changes() {
        let mut c = item();
        let bounds = c.bounds();
        assert_eq!(c.on_second(10.0), Some(bounds), "first time: the picture is new");
        assert_eq!(c.on_second(10.7), None, "same second: nothing to draw");
        assert_eq!(c.on_second(11.0), Some(bounds), "colon flips");
        assert_eq!(c.on_second(12.0), Some(bounds));
        // a fixed time (SKY_FIXED_TIME) never changes: no damage at all
        let mut fixed = item();
        assert!(fixed.on_second(1_700_000_000.0).is_some());
        for _ in 0..5 {
            assert_eq!(fixed.on_second(1_700_000_000.0), None);
        }
    }

    // parity: M8 (critique #30)
    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
    fn a_time_jump_is_shown_at_the_next_tick() {
        let mut c = item();
        c.on_second(1_700_000_000.0);
        // the clock was set back an hour: the very next tick draws the new state
        assert!(c.on_second(1_700_000_000.0 - 3600.0 + 1.0).is_some());
    }

    // parity: LAY-012
    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
    fn the_clock_is_dim_until_lit_and_a_change_of_light_damages_its_picture() {
        let alpha = |c: &mut ClockItem| {
            let mut pm = Pixmap::new(2900, 66).expect("pixmap");
            c.paint_dynamic(&mut pm, IRect::full((2900, 66)));
            pm.pixels().iter().map(|p| p.alpha()).max().unwrap_or(0)
        };
        let mut c = item();
        c.on_second(10.0);
        assert_eq!(alpha(&mut c), 158, "0.62 of a full digit pixel on the GPU scene graph: round(255 * 0.62)");
        assert_eq!(c.set_lit(true), Some(c.bounds()));
        assert_eq!(c.set_lit(true), None, "no change, no damage");
        assert_eq!(alpha(&mut c), 255, "1.0");
        assert_eq!(c.set_lit(false), Some(c.bounds()));
        assert_eq!(alpha(&mut c), 158);
    }

    // parity: ITM-017
    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
    fn the_picture_is_drawn_inside_the_bounds_and_the_colon_blinks() {
        let mut c = item();
        let draw = |c: &mut ClockItem, secs: f64| {
            let mut pm = Pixmap::new(2900, 66).expect("pixmap");
            c.on_second(secs);
            c.paint_dynamic(&mut pm, IRect::full((2900, 66)));
            pm
        };
        let on = draw(&mut c, 1_700_000_000.0);
        let off = draw(&mut c, 1_700_000_001.0);
        let b = c.bounds();
        for pm in [&on, &off] {
            let lit: Vec<usize> = pm.pixels().iter().enumerate().filter(|(_, p)| p.alpha() != 0).map(|(i, _)| i).collect();
            assert!(!lit.is_empty());
            assert!(lit.iter().all(|i| b.contains(&IRect::new((i % 2900) as i32, (i / 2900) as i32, (i % 2900) as i32 + 1, (i / 2900) as i32 + 1))));
        }
        let ink = |pm: &Pixmap| pm.pixels().iter().filter(|p| p.alpha() > 100).count();
        assert!(ink(&on) > ink(&off), "the lit colon adds ink: {} vs {}", ink(&on), ink(&off));
        // two faces per minute, none per second
        assert_eq!(c.rasterised, 2);
        draw(&mut c, 1_700_000_002.0);
        draw(&mut c, 1_700_000_003.0);
        assert_eq!(c.rasterised, 2, "seconds of the same minute draw from the cache");
        draw(&mut c, 1_700_000_000.0 + 60.0);
        assert_eq!(c.rasterised, 4, "a new minute rasterises both faces");
    }

    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
    fn minute_rollover_rasterization_occurs_in_on_second_not_paint_dynamic() {
        let mut c = item();
        let mut pm = Pixmap::new(2900, 66).expect("pixmap");
        assert_eq!(c.rasterised, 0);

        // on_second rasterizes both faces on the initial tick / minute rollover
        c.on_second(1_700_000_000.0);
        assert_eq!(c.rasterised, 2, "initial tick rasterizes both faces in on_second");

        // paint_dynamic must NOT perform any SVG rasterization
        c.paint_dynamic(&mut pm, IRect::full((2900, 66)));
        assert_eq!(c.rasterised, 2, "paint_dynamic performs no rasterization");

        // Subsequent seconds in the same minute
        c.on_second(1_700_000_001.0);
        assert_eq!(c.rasterised, 2, "subsequent second uses cache, no rasterization");
        c.paint_dynamic(&mut pm, IRect::full((2900, 66)));
        assert_eq!(c.rasterised, 2, "paint_dynamic uses pre-rasterized face");

        // Minute rollover: rasterization happens in on_second
        c.on_second(1_700_000_000.0 + 60.0);
        assert_eq!(c.rasterised, 4, "minute rollover rasterizes in on_second");
        c.paint_dynamic(&mut pm, IRect::full((2900, 66)));
        assert_eq!(c.rasterised, 4, "paint_dynamic on rollover does no rasterization");
    }

    /// The item draws exactly what the rasteriser makes of the SVG at the device size (lit: opacity 1): no second pipeline.
    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
    fn the_item_draws_the_rasterised_svg_at_its_bounds() {
        let face = ClockFace::load(&style(144.0)).expect("face");
        let mut c = item();
        let secs = 1_700_000_000.0; // even second
        c.on_second(secs);
        c.set_lit(true);
        let mut pm = Pixmap::new(2900, 66).expect("pixmap");
        c.paint_dynamic(&mut pm, IRect::full((2900, 66)));
        let (state_colon, hhmm) = ClockItem::state_of(secs).expect("state");
        let svg = face.svg(&format!("{hhmm:04}"), state_colon).expect("svg");
        let want = c.raster_of.svg(&svg).expect("raster");
        let b = c.bounds();
        for y in 0..want.height() {
            for x in 0..want.width() {
                let got = pm.pixel((b.x0 as u32) + x, (b.y0 as u32) + y).expect("px");
                assert_eq!(got, want.pixel(x, y).expect("px"), "pixel {x},{y}");
            }
        }
    }

    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
    fn damage_clip_limits_the_drawing() {
        let mut c = item();
        c.on_second(1_700_000_000.0);
        let b = c.bounds();
        let clip = IRect::new(b.x0, b.y0, b.x0 + 10, b.y1);
        let mut pm = Pixmap::new(2900, 66).expect("pixmap");
        c.paint_dynamic(&mut pm, clip);
        assert!(pm.pixels().iter().enumerate().all(|(i, p)| p.alpha() == 0 || ((i % 2900) as i32) < b.x0 + 10));
    }

    #[test]
    fn without_a_face_the_slot_is_kept_and_nothing_is_drawn() {
        let mut c = ClockItem::with_face(LRect { x: 100.0, y: 8.0, w: 86.43, h: 31.43 }, 1.4, None);
        assert!(c.on_second(10.0).is_some());
        let mut pm = Pixmap::new(400, 66).expect("pixmap");
        c.paint_dynamic(&mut pm, IRect::full((400, 66)));
        assert!(pm.pixels().iter().all(|p| p.alpha() == 0));
        assert!(c.picture().is_none());
    }

    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
    fn the_natural_picture_is_the_ceil_of_the_canvas() {
        let face = ClockFace::load(&style(144.0)).expect("face");
        assert_eq!(face.picture(), Picture { w: 121.0, h: 44.0, svg: true });
        let small = ClockFace::load(&style(96.0)).expect("face");
        assert_eq!(small.picture().w, 81.0);
        assert_eq!(natural_picture(&style(144.0)), Ok(face.picture()));
        let _ = THEME;
    }

    #[test]
    fn the_picture_box_is_the_devices_size_at_the_rounded_position() {
        let (b, size) = picture_box(LRect { x: 1917.78, y: 8.0, w: 86.4286, h: 31.4286 }, 1.4);
        assert_eq!(size, (121, 44));
        assert_eq!((b.width(), b.height()), (121, 44));
        assert_eq!(b.x0, (1917.78_f64 * 1.4).round() as i32);
        let (_, one) = picture_box(LRect { x: 0.0, y: 0.0, w: 86.4286, h: 31.4286 }, 1.0);
        assert_eq!(one, (86, 31), "oracle sourceSize at scale 1.0");
    }

    #[test]
    fn a_font_the_system_does_not_name_falls_back_to_the_arch_path() {
        struct Fc(&'static str);
        impl FcMatch for Fc {
            fn file_of(&self, _: &str) -> Result<String, crate::settings::FcFailure> {
                Ok(self.0.to_string())
            }
        }
        let theme = crate::settings::pyvalue::parse(THEME).expect("theme");
        let look = Look::from_parts("clock", theme, None);
        assert_eq!(dseg_font(&look, &Fc("/x/DSEG7Classic-BoldItalic.ttf")), PathBuf::from("/x/DSEG7Classic-BoldItalic.ttf"));
        assert_eq!(dseg_font(&look, &Fc("/x/DejaVuSans.ttf")), PathBuf::from(FONT_FALLBACK));
    }
}
