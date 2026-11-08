//! Font outlines as paths: the port of `desktop/share/sky-desktop/glyphs.py` (+ `clockface.outline`), step 1.6.
//!
//! Diablo digits and letters are drawn from their outlines so a number starts and ends where its ink does. The Python
//! original reads the font with fontTools (`SVGPathPen`, `BoundsPen`, `hmtx`, best cmap); here the same data comes from the
//! shaping stack the panel already links (cosmic-text: font database, swash outlines at `size = unitsPerEm` with hinting
//! off, so coordinates are exact font units). The 0.7 fixture `glyphs.json` (written by running the original) is the oracle:
//! advances, ink bounds, the SVG path strings (sha256) and the placed paths of `text_paths`/`tabular_paths`.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use cosmic_text::{CacheKey, CacheKeyFlags, Command, FontSystem, SwashCache};

/// One outline command in font units (y up), as the pens of fontTools see a glyph.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathCmd {
    Move(f64, f64),
    Line(f64, f64),
    Quad(f64, f64, f64, f64),
    Cubic(f64, f64, f64, f64, f64, f64),
    Close,
}

/// `(path, advance, xmin, xmax)` of `glyphs.glyph`, in font units.
#[derive(Clone, Debug, PartialEq)]
pub struct Glyph {
    pub path: Vec<PathCmd>,
    pub advance: i32,
    pub xmin: f64,
    pub xmax: f64,
}

impl Glyph {
    /// What fontTools' `SVGPathPen.getCommands()` prints for this outline.
    pub fn svg_path(&self) -> String {
        svg_path_commands(&self.path)
    }
}

/// A TTF/OTF file loaded for outline extraction.
pub struct OutlineFont {
    fs: FontSystem,
    cache: SwashCache,
    units_per_em: u16,
    /// `OS/2` `sCapHeight` in font units; 0 when the table is absent or older than version 2 (fontTools reads 0 there too).
    cap_height: i16,
}

impl OutlineFont {
    pub fn open(path: &Path) -> std::io::Result<Self> {
        // an empty database: `FontSystem::new*` would load every installed font, and the first face must be ours
        let mut fs = FontSystem::new_with_locale_and_db("en-US".to_string(), Default::default());
        fs.db_mut().load_font_file(path)?;
        let Some(id) = fs.db().faces().next().map(|f| f.id) else {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("no face in {}", path.display())));
        };
        let font = fs
            .get_font(id, cosmic_text::Weight::NORMAL)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "face not loadable"))?;
        let metrics = font.as_swash().metrics(&[]);
        let units_per_em = metrics.units_per_em;
        // swash copies `OS/2` sCapHeight unscaled into `cap_height` (0 for a table version < 2 or no table)
        let cap_height = metrics.cap_height.round() as i16;
        Ok(Self { fs, cache: SwashCache::new(), units_per_em, cap_height })
    }

    /// `OS/2` `sCapHeight` in font units (0 = absent: the original's `and _f["OS/2"].sCapHeight` is falsy then).
    pub fn cap_height(&self) -> i16 {
        self.cap_height
    }

    pub fn units_per_em(&self) -> u16 {
        self.units_per_em
    }

    /// The outline of `ch` (`None` when the font has no glyph for it: cmap miss or `.notdef`).
    pub fn glyph(&mut self, ch: char) -> Option<Glyph> {
        let id = self.fs.db().faces().next().map(|f| f.id)?;
        let font = self.fs.get_font(id, cosmic_text::Weight::NORMAL)?;
        let swash = font.as_swash();
        let gid = swash.charmap().map(ch as u32);
        if gid == 0 {
            return None;
        }
        let advance = swash.glyph_metrics(&[]).advance_width(gid).round() as i32;
        let (key, _, _) = CacheKey::new(id, gid, f32::from(self.units_per_em), (0.0, 0.0), cosmic_text::Weight::NORMAL, CacheKeyFlags::DISABLE_HINTING);
        let cmds = self.cache.get_outline_commands_uncached(&mut self.fs, key);
        let mut path = Vec::new();
        if let Some(cmds) = cmds {
            for c in cmds.iter() {
                path.push(match *c {
                    Command::MoveTo(p) => PathCmd::Move(f64::from(p.x), f64::from(p.y)),
                    Command::LineTo(p) => PathCmd::Line(f64::from(p.x), f64::from(p.y)),
                    Command::QuadTo(a, b) => PathCmd::Quad(f64::from(a.x), f64::from(a.y), f64::from(b.x), f64::from(b.y)),
                    Command::CurveTo(a, b, c) => {
                        PathCmd::Cubic(f64::from(a.x), f64::from(a.y), f64::from(b.x), f64::from(b.y), f64::from(c.x), f64::from(c.y))
                    }
                    Command::Close => PathCmd::Close,
                });
            }
        }
        let (xmin, xmax) = x_bounds(&path).unwrap_or((0.0, 0.0));
        Some(Glyph { path, advance, xmin, xmax })
    }

    /// Y bounds `(ymin, ymax)` of an outline, for the digit ink (`BASE`/`CAP` of a font override).
    pub fn y_bounds_of(&mut self, ch: char) -> Option<(f64, f64)> {
        let g = self.glyph(ch)?;
        bounds(&g.path).map(|b| (b.1, b.3))
    }
}

/// Exact bounds `(xmin, ymin, xmax, ymax)` of an outline (fontTools `BoundsPen`: curve extrema, not control points).
pub fn bounds(path: &[PathCmd]) -> Option<(f64, f64, f64, f64)> {
    let mut b: Option<(f64, f64, f64, f64)> = None;
    let mut add = |x: f64, y: f64| {
        b = Some(match b {
            None => (x, y, x, y),
            Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
        });
    };
    let (mut cx, mut cy) = (0.0, 0.0);
    let (mut sx, mut sy) = (0.0, 0.0);
    for c in path {
        match *c {
            PathCmd::Move(x, y) => {
                add(x, y);
                (cx, cy, sx, sy) = (x, y, x, y);
            }
            PathCmd::Line(x, y) => {
                add(x, y);
                (cx, cy) = (x, y);
            }
            PathCmd::Quad(x1, y1, x2, y2) => {
                add(x2, y2);
                for t in quad_extrema(cx, x1, x2).into_iter().chain(quad_extrema(cy, y1, y2)) {
                    let (px, py) = (quad_at(cx, x1, x2, t), quad_at(cy, y1, y2, t));
                    add(px, py);
                }
                (cx, cy) = (x2, y2);
            }
            PathCmd::Cubic(x1, y1, x2, y2, x3, y3) => {
                add(x3, y3);
                for t in cubic_extrema(cx, x1, x2, x3).into_iter().chain(cubic_extrema(cy, y1, y2, y3)) {
                    add(cubic_at(cx, x1, x2, x3, t), cubic_at(cy, y1, y2, y3, t));
                }
                (cx, cy) = (x3, y3);
            }
            PathCmd::Close => (cx, cy) = (sx, sy),
        }
    }
    b
}

fn x_bounds(path: &[PathCmd]) -> Option<(f64, f64)> {
    bounds(path).map(|b| (b.0, b.2))
}

fn quad_at(p0: f64, p1: f64, p2: f64, t: f64) -> f64 {
    let u = 1.0 - t;
    u * u * p0 + 2.0 * u * t * p1 + t * t * p2
}

/// t of the extremum of one coordinate of a quadratic (0 < t < 1), at most one.
fn quad_extrema(p0: f64, p1: f64, p2: f64) -> Vec<f64> {
    let d = p0 - 2.0 * p1 + p2;
    if d == 0.0 {
        return Vec::new();
    }
    let t = (p0 - p1) / d;
    if t > 0.0 && t < 1.0 { vec![t] } else { Vec::new() }
}

fn cubic_at(p0: f64, p1: f64, p2: f64, p3: f64, t: f64) -> f64 {
    let u = 1.0 - t;
    u * u * u * p0 + 3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t * p3
}

fn cubic_extrema(p0: f64, p1: f64, p2: f64, p3: f64) -> Vec<f64> {
    // derivative a t^2 + b t + c
    let a = -p0 + 3.0 * p1 - 3.0 * p2 + p3;
    let b = 2.0 * (p0 - 2.0 * p1 + p2);
    let c = p1 - p0;
    let mut out = Vec::new();
    if a.abs() < 1e-12 {
        if b != 0.0 {
            out.push(-c / b);
        }
    } else {
        let disc = b * b - 4.0 * a * c;
        if disc >= 0.0 {
            let s = disc.sqrt();
            out.push((-b + s) / (2.0 * a));
            out.push((-b - s) / (2.0 * a));
        }
    }
    out.retain(|t| *t > 0.0 && *t < 1.0);
    out
}

/// fontTools `ntos`-style number: integers without a decimal point, others shortest round-trip.
fn num(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// `SVGPathPen.getCommands()`: `M x y`, `V y` / `H x` for axis-aligned lines, a slanted line right after a `M` continues the
/// `M` as an implicit lineto (` x y`), other slanted lines are `L x y`, `Q`, `C`, `Z`; the same command letter is repeated
/// (`H96H128`), never merged. (Oracle: the DSEG7 path of `svg_seconds`, `M583 562 640 499 573 438H232L175 500L243 562Z`.)
pub fn svg_path_commands(path: &[PathCmd]) -> String {
    svg_path_commands_with(path, num)
}

/// [`svg_path_commands`] with the pen's `ntos` (number to string) given: `sysicons.py` prints `%.3f` trimmed (2.3b).
pub fn svg_path_commands_with(path: &[PathCmd], num: impl Fn(f64) -> String) -> String {
    let mut out = String::new();
    let (mut cx, mut cy) = (0.0, 0.0);
    let (mut sx, mut sy) = (0.0, 0.0);
    let mut last = ' ';
    for c in path {
        match *c {
            PathCmd::Move(x, y) => {
                out.push_str(&format!("M{} {}", num(x), num(y)));
                (cx, cy, sx, sy) = (x, y, x, y);
                last = 'M';
            }
            PathCmd::Line(x, y) => {
                if x == cx {
                    out.push_str(&format!("V{}", num(y)));
                    last = 'V';
                } else if y == cy {
                    out.push_str(&format!("H{}", num(x)));
                    last = 'H';
                } else if last == 'M' {
                    out.push_str(&format!(" {} {}", num(x), num(y)));
                } else {
                    out.push_str(&format!("L{} {}", num(x), num(y)));
                    last = 'L';
                }
                (cx, cy) = (x, y);
            }
            PathCmd::Quad(x1, y1, x2, y2) => {
                out.push_str(&format!("Q{} {} {} {}", num(x1), num(y1), num(x2), num(y2)));
                (cx, cy) = (x2, y2);
                last = 'Q';
            }
            PathCmd::Cubic(x1, y1, x2, y2, x3, y3) => {
                out.push_str(&format!("C{} {} {} {} {} {}", num(x1), num(y1), num(x2), num(y2), num(x3), num(y3)));
                (cx, cy) = (x3, y3);
                last = 'C';
            }
            PathCmd::Close => {
                out.push('Z');
                (cx, cy) = (sx, sy);
                last = 'Z';
            }
        }
    }
    out
}

/// Diablo constants of `glyphs.py`.
pub const DIABLO_EM: i32 = 960;
pub const DIABLO_BASE: f64 = 64.0;
pub const DIABLO_CAP: f64 = 544.0;
pub const DIGITS: &str = "0123456789";
pub const DIGIT_GAP: f64 = 3.0;

/// One placed outline: the path in font units plus the transform `translate(tx ty) scale(s -s)` of the original's SVG.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedPath {
    pub path: Vec<PathCmd>,
    pub tx: f64,
    pub ty: f64,
    pub scale: f64,
}

impl PlacedPath {
    /// `<path d="..." transform="translate(tx ty) scale(s -s)"/>` exactly as `glyphs.py` formats it.
    pub fn svg(&self) -> String {
        format!(
            "<path d=\"{}\" transform=\"translate({:.3} {:.3}) scale({:.6} {:.6})\"/>",
            svg_path_commands(&self.path),
            self.tx,
            self.ty,
            self.scale,
            -self.scale
        )
    }
}

/// Where and how `tabular_paths` lays digits out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabularAt {
    pub x: f64,
    pub baseline: f64,
    /// px between the digit cells.
    pub gap: f64,
    /// Number of cells (`None` = as many as digits).
    pub cells: Option<usize>,
    /// A text shorter than `cells` takes the right cells (`true`) or the left ones.
    pub align_right: bool,
}

/// The outline cache of `glyphs.py`: Diablo plus the Cyrillic companion, or one font override for both.
#[derive(Clone)]
pub struct Glyphs {
    primary: Rc<RefCell<OutlineFont>>,
    fallback: Option<Rc<RefCell<OutlineFont>>>,
    em: i32,
    base: f64,
    cap: f64,
    text_scale: f64,
    cache: Rc<RefCell<std::collections::HashMap<char, Option<Glyph>>>>,
}

impl Glyphs {
    /// Diablo as the panel uses it: `Diablo.ttf` with `DiabloCyr.ttf` filling in what is missing.
    pub fn diablo(diablo: &Path, cyr: &Path) -> std::io::Result<Self> {
        let primary = OutlineFont::open(diablo)?;
        let fallback = OutlineFont::open(cyr).ok();
        Ok(Self {
            primary: Rc::new(RefCell::new(primary)),
            fallback: fallback.map(|f| Rc::new(RefCell::new(f))),
            em: DIABLO_EM,
            base: DIABLO_BASE,
            cap: DIABLO_CAP,
            text_scale: 1.0,
            cache: Default::default(),
        })
    }

    /// A font override of `panel.json` (`look.font` / item font): the same file serves as the Cyrillic companion; `EM`, `BASE`
    /// and `CAP` come from the font: the digit ink bounds, else (no digit glyph with an outline) `CAP = OS/2 sCapHeight` and
    /// `BASE = 0` when that is non-zero, else the Diablo defaults stay (the three branches of `glyphs.py`).
    pub fn with_override(font: &Path, text_scale: f64) -> std::io::Result<Self> {
        let mut primary = OutlineFont::open(font)?;
        let em = i32::from(primary.units_per_em());
        let mut ys: Vec<(f64, f64)> = Vec::new();
        for d in DIGITS.chars() {
            if let Some(b) = primary.y_bounds_of(d) {
                ys.push(b);
            }
        }
        let (base, cap) = if ys.is_empty() {
            match primary.cap_height() {
                0 => (DIABLO_BASE, DIABLO_CAP),
                c => (0.0, f64::from(c)),
            }
        } else {
            let base = ys.iter().map(|b| b.0).fold(f64::INFINITY, f64::min);
            let top = ys.iter().map(|b| b.1).fold(f64::NEG_INFINITY, f64::max);
            (base, top - base)
        };
        Ok(Self {
            primary: Rc::new(RefCell::new(primary)),
            fallback: None,
            em,
            base,
            cap,
            text_scale,
            cache: Default::default(),
        })
    }

    pub fn em(&self) -> i32 {
        self.em
    }
    pub fn base(&self) -> f64 {
        self.base
    }
    pub fn cap(&self) -> f64 {
        self.cap
    }

    /// `glyph(ch)`: `(path, advance, xmin, xmax)`; a space or a char without an outline is empty with advance `EM // 4`.
    pub fn glyph(&mut self, ch: char) -> Glyph {
        if ch == ' ' {
            return Glyph { path: Vec::new(), advance: self.em / 4, xmin: 0.0, xmax: 0.0 };
        }
        if let Some(g) = self.cache.borrow().get(&ch).cloned() {
            return g.unwrap_or(Glyph { path: Vec::new(), advance: self.em / 4, xmin: 0.0, xmax: 0.0 });
        }
        let g = self.primary.borrow_mut().glyph(ch).or_else(|| self.fallback.as_ref().and_then(|f| f.borrow_mut().glyph(ch)));
        self.cache.borrow_mut().insert(ch, g.clone());
        g.unwrap_or(Glyph { path: Vec::new(), advance: self.em / 4, xmin: 0.0, xmax: 0.0 })
    }

    /// `em_px(dpi)`: pixels per em of "Diablo 18" at the screen DPI.
    pub fn em_px(&self, panel_font: &str, dpi: f64) -> Option<f64> {
        let size: f64 = panel_font.rsplit_once(' ')?.1.parse().ok()?;
        Some(size * dpi / 72.0 * self.text_scale)
    }

    /// `units(text)`: ink width in font units, first ink edge to last ink edge.
    pub fn units(&mut self, text: &str) -> f64 {
        let gs: Vec<Glyph> = text.chars().map(|c| self.glyph(c)).collect();
        let Some(last) = gs.last() else { return 0.0 };
        let sum: i32 = gs[..gs.len() - 1].iter().map(|g| g.advance).sum();
        f64::from(sum) + last.xmax - gs[0].xmin
    }

    /// `digit_cell(scale)`: the widest digit's ink in px.
    pub fn digit_cell(&mut self, scale: f64) -> f64 {
        let mut m = f64::NEG_INFINITY;
        for d in DIGITS.chars() {
            let g = self.glyph(d);
            m = m.max(g.xmax - g.xmin);
        }
        m * scale
    }

    pub fn text_width(&mut self, text: &str, scale: f64) -> f64 {
        self.units(text) * scale
    }

    pub fn tabular_width(&mut self, count: usize, scale: f64, gap: f64) -> f64 {
        count as f64 * self.digit_cell(scale) + (count as f64 - 1.0) * gap
    }

    /// `text_paths(text, x, baseline, scale)`: paths with the ink's left edge at `x`, the capital bottom at `baseline`.
    pub fn text_paths(&mut self, text: &str, x: f64, baseline: f64, scale: f64) -> Vec<PlacedPath> {
        let Some(first) = text.chars().next() else { return Vec::new() };
        let mut pen = x - self.glyph(first).xmin * scale;
        let mut out = Vec::new();
        for c in text.chars() {
            let g = self.glyph(c);
            if !g.path.is_empty() {
                out.push(PlacedPath { path: g.path.clone(), tx: pen, ty: baseline + self.base * scale, scale });
            }
            pen += f64::from(g.advance) * scale;
        }
        out
    }

    /// `tabular_paths(...)`: every digit centred in its own cell; `cells` defaults to the digit count, a shorter text takes
    /// the right cells (`align_right`) or the left ones.
    pub fn tabular_paths(&mut self, text: &str, at: TabularAt, scale: f64) -> Vec<PlacedPath> {
        let TabularAt { x, baseline, gap, cells, align_right } = at;
        let n = text.chars().count();
        let cells = cells.filter(|c| *c > 0).unwrap_or(n);
        let cell = self.digit_cell(scale);
        let first = if align_right { cells.saturating_sub(n) } else { 0 };
        let mut out = Vec::new();
        for (i, c) in text.chars().enumerate() {
            let g = self.glyph(c);
            let left = x + (first + i) as f64 * (cell + gap) + (cell - (g.xmax - g.xmin) * scale) / 2.0;
            out.push(PlacedPath { path: g.path.clone(), tx: left - g.xmin * scale, ty: baseline + self.base * scale, scale });
        }
        out
    }
}

/// `clockface`-style `outline(font_path, chars)`: the outlines of a font that is not Diablo (the clock's DSEG7). A char the
/// font lacks is an error here as the original raises `KeyError`.
pub fn outline(font: &Path, chars: &str) -> Result<std::collections::BTreeMap<char, Glyph>, String> {
    let mut f = OutlineFont::open(font).map_err(|e| e.to_string())?;
    let mut out = std::collections::BTreeMap::new();
    for ch in chars.chars() {
        let g = f.glyph(ch).ok_or_else(|| format!("KeyError: {}", ch as u32))?;
        out.insert(ch, g);
    }
    Ok(out)
}
