//! SVG `<text>` exactly like QtSvg + QTextLayout + the raster engine's glyph path: `QSvgText::draw_helper` (qtsvg
//! `qsvggraphics.cpp` 380-540, Qt 6.12.0) for the single-line, left-to-right, one-font texts of the panel's pictures (the dBm number
//! of the wifi fan: `-97`, `---`, `-47 dBm`, Consolas Bold 13 px, `text-anchor="middle"`).
//!
//! The chain and the Qt source of each step (all under `work/2026-11-04-panel-rust/src-qt/`):
//! * the font: `font.setPixelSize(font.pointSizeF())` (an `int`) and `PreferNoHinting` (`qsvggraphics.cpp:431`), so
//!   `defaultHintStyleFromMatch` returns `HintNone` (`qfontconfigdatabase.cpp:705`) whatever fontconfig says; the file is the one the
//!   fontconfig match of family + weight names (Qt's font database picks the style with the nearest weight: the same file for a family
//!   that has a Bold face);
//! * shaping: HarfBuzz (`shapeTextWithHarfbuzzNG`, `qtextengine.cpp:1596`) gives glyph ids (here cosmic-text's harfrust with the same
//!   default features; the font's `kern`/GPOS adjustments are not read: Consolas has none), the advances are the font engine's:
//!   `HintNone` means design metrics (`QFontEngineFT::shouldUseDesignMetrics`, `qfontengine_ft.cpp:2527`), `linearHoriAdvance >> 10`
//!   in 26.6, kept fractional because `HintNone` supports horizontal sub-pixel positions;
//! * the line: `ascent = metrics.ascender`, `descent = -metrics.descender` (`qfontengine_ft.cpp:2154`), `x = -0.5 * naturalTextWidth`
//!   for `text-anchor` middle, `y = -ascent`, `QTextLine::setPosition` (`QFixed::fromReal`: truncating `(int)(r * 64)`),
//!   `naturalTextRect()`;
//! * `QTextLine::draw_internal` (`qtextlayout.cpp:2674`): the item is drawn at `x = fromReal(px) + line.x`, `y = fromReal(py) + line.y +
//!   ascent` with the pen `QPen(foreground brush, 0)`;
//! * `QRasterPaintEngine::drawTextItem` (`qpaintengine_raster.cpp:3082`) -> `getGlyphPositions` (`qfontengine.cpp:1099`: the
//!   `translate(p)`-ed matrix maps each pen position, truncating to 26.6) -> `drawCachedGlyphs` (`:2764`): per glyph the quarter pixel
//!   `subPixelPositionFor`, the glyph bitmap of `QFontEngineFT::loadGlyph` rendered with `FT_Set_Transform(matrix, (sub-pixel, 0))`
//!   (the painter's scale/rotation as a 16.16 matrix, hinting off), put at `floor(x) + bitmap_left`, `round(y) - bitmap_top`
//!   (`QTextureGlyphCache::populate` takes the box of the rendered bitmap, `alphaMapBoundingBox`, margin 0) and blended by
//!   `alphaPenBlt` ([`Painter::blend_a8_map`]).
//!
//! What is not reproduced is reported through `Painter::unsupported` instead of being drawn wrong: a pen outline, a shear/projective
//! transform or a glyph size above the glyph-cache limit (Qt then fills glyph paths), an LCD (A32) glyph format, a synthesised oblique,
//! right-to-left or complex scripts, characters the font has no glyph for (Qt falls back to other fonts), a non-solid text brush.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use cosmic_text::{Attrs, Buffer, Family, FontSystem, Metrics, Shaping};
use freetype::{Face, Library, RenderMode, face::LoadFlag, ffi};

use super::engine::{Brush, BrushStyle, Painter};
use super::transform::{RectF, Transform, Tx};
use crate::render::text::fc::{self, EngineSettings, FcConfig, FontSettings, GlyphFormat};
use crate::render::text::ft::{HintStyle, subpixel_quarter};

/// `QFont` as far as QtSvg sets it on the painter (families, point size, weight, italic).
#[derive(Clone, Debug, PartialEq)]
pub struct FontSpec {
    pub families: Vec<String>,
    /// `QFont::pointSizeF()` (QtSvg turns it into `setPixelSize(int(pointSizeF))` before laying out)
    pub point_size: f64,
    /// `QFont::Weight` 100..=900 (Normal 400, Bold 700)
    pub weight: i32,
    pub italic: bool,
}

impl Default for FontSpec {
    fn default() -> Self {
        FontSpec { families: Vec::new(), point_size: 12.0, weight: 400, italic: false }
    }
}

/// `QSvgExtraStates::textAnchor` (`Qt::AlignLeft` / `AlignHCenter` / `AlignRight`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    Start,
    Middle,
    End,
}

/// A `QSvgText` node: its `x`/`y` (`m_coord`) and the character data chunks (`addText`), in document order.
#[derive(Clone, Debug, PartialEq)]
pub struct TextNode {
    pub coord: (f64, f64),
    pub chunks: Vec<String>,
}

// ---------------------------------------------------------------------------------------------------------------
// QFixed
// ---------------------------------------------------------------------------------------------------------------

/// `QFixed::fromReal`: `(int)(r * 64)`, truncating towards zero.
fn from_real(r: f64) -> i64 {
    i64::from((r * 64.0) as i32)
}

/// `QFixed::toReal`.
fn to_real(v: i64) -> f64 {
    v as f64 / 64.0
}

// ---------------------------------------------------------------------------------------------------------------
// the paragraph: QSvgText::draw_helper 395-447
// ---------------------------------------------------------------------------------------------------------------

/// `QString::simplified()`: whitespace trimmed at both ends and every inner run replaced by one space.
fn simplified(s: &str) -> String {
    s.split(char::is_whitespace).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// The text of the one paragraph `draw_helper` builds from the chunks (default whitespace mode, one style): tab and newline become spaces, runs are simplified, and a space the chunk started or ended with survives as one space
/// between two chunks (`prependSpace` / `appendSpace`).
fn paragraph(node: &TextNode) -> String {
    let mut out = String::new();
    let mut append_space = false;
    for chunk in &node.chunks {
        let mut new_text = chunk.replace(['\t', '\n'], " ");
        let prepend_space = !append_space && !out.is_empty() && new_text.starts_with(' ');
        if append_space || prepend_space {
            out.push(' ');
        }
        let mut append_space_next = new_text.ends_with(' ');
        new_text = simplified(&new_text);
        if new_text.is_empty() {
            append_space_next = false;
        }
        append_space = append_space_next;
        out.push_str(&new_text);
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// the font engine: QFontEngineFT with PreferNoHinting
// ---------------------------------------------------------------------------------------------------------------

/// One rendered glyph (`QFontEngineFT::Glyph`, A8).
struct Bitmap {
    left: i32,
    top: i32,
    width: usize,
    rows: usize,
    data: Vec<u8>,
}

/// `FcWeightFromOpenType` (fontconfig's piecewise linear table).
fn fc_weight(ot: i32) -> i32 {
    const TABLE: [(i32, i32); 13] =
        [(0, 0), (100, 0), (200, 40), (300, 50), (350, 55), (380, 75), (400, 80), (500, 100), (600, 180), (700, 200), (800, 205), (900, 210), (1000, 215)];
    for w in TABLE.windows(2) {
        let ((o0, f0), (o1, f1)) = (w[0], w[1]);
        if ot <= o1 {
            return f0 + (f1 - f0) * (ot - o0) / (o1 - o0);
        }
    }
    215
}

/// Escape of a family name in a fontconfig pattern string.
fn fc_escape(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if matches!(c, '\\' | '-' | ':' | ',') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A big-endian table of the face (`QFontEngine::getSfntTable`).
fn sfnt_table(face: &Face, tag: &[u8; 4]) -> Vec<u8> {
    let tag = ffi::FT_ULong::from(u32::from_be_bytes(*tag));
    let mut len: ffi::FT_ULong = 0;
    // SAFETY: a size query (null buffer) on a live face, then a read into a buffer of exactly that length.
    unsafe {
        if ffi::FT_Load_Sfnt_Table(face.raw() as *const _ as ffi::FT_Face, tag, 0, std::ptr::null_mut(), &mut len) != 0 || len == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u8; len as usize];
        if ffi::FT_Load_Sfnt_Table(face.raw() as *const _ as ffi::FT_Face, tag, 0, buf.as_mut_ptr(), &mut len) != 0 {
            return Vec::new();
        }
        buf
    }
}

/// `QFontEngine::initializeHeightMetrics` (`qfontengine.cpp:430`, `QFontEngineFT::initializeHeightMetrics` `qfontengine_ft.cpp:2152`):
/// the ascent / descent start as FreeType's size metrics, then `processHheaTable` and `processOS2Table` replace them with the table
/// values `QFixed::fromReal(value * pixelSize / unitsPerEm)` (unrounded: `HintNone` supports sub-pixel positions). Faces with embedded
/// bitmaps keep FreeType's.
fn height_metrics(face: &Face, pixel_size: i32, ft_ascent: i64, ft_descent: i64) -> (i64, i64) {
    let (mut ascent, mut descent) = (ft_ascent, ft_descent);
    if [b"EBLC", b"CBLC", b"bdat"].iter().any(|t| !sfnt_table(face, t).is_empty()) {
        return (ascent, descent);
    }
    let units = f64::from(face.em_size() as i32);
    let size = f64::from(pixel_size);
    let be16 = |t: &[u8], at: usize| i16::from_be_bytes([t[at], t[at + 1]]);
    let hhea = sfnt_table(face, b"hhea");
    if hhea.len() >= 10 {
        let (a, d) = (be16(&hhea, 4), be16(&hhea, 6));
        if !(a == 0 && d == 0) {
            ascent = from_real(f64::from(a) * size / units);
            descent = -from_real(f64::from(d) * size / units);
        }
    }
    let os2 = sfnt_table(face, b"OS/2");
    if os2.len() >= 78 {
        let fs_selection = u16::from_be_bytes([os2[62], os2[63]]);
        let (typo_a, typo_d) = (be16(&os2, 68), be16(&os2, 70));
        let (win_a, win_d) = (u16::from_be_bytes([os2[74], os2[75]]), u16::from_be_bytes([os2[76], os2[77]]));
        if fs_selection & 0x80 != 0 {
            if !(typo_a == 0 && typo_d == 0) {
                ascent = from_real(f64::from(typo_a) * size / units);
                descent = -from_real(f64::from(typo_d) * size / units);
            }
        } else if !(win_a == 0 && win_d == 0) {
            ascent = from_real(f64::from(win_a) * size / units);
            descent = from_real(f64::from(win_d) * size / units);
        }
    }
    (ascent, descent)
}

/// A face at one pixel size with the settings Qt's font engine has for it.
struct SvgFace {
    face: Face,
    _lib: Library,
    settings: EngineSettings,
    embolden: bool,
    /// The face is not italic but the font asks for it (Qt synthesises an oblique: not reproduced).
    fake_oblique: bool,
    /// `QFontEngine::ascent()` / `descent()` as QFixed (26.6 logical px), see [`height_metrics`].
    ascent: i64,
    descent: i64,
    pixel_size: i32,
    fs: FontSystem,
    family: String,
    bitmaps: HashMap<(u32, i64, [i64; 4]), Option<Bitmap>>,
    /// the pixels held by `bitmaps`
    bitmap_bytes: usize,
}

/// The most pixels a glyph drawn from FreeType's raster may have along one axis. `QT_MAX_CACHED_GLYPH_SIZE` looks at the area of the em
/// square alone, and a transform that stretches one axis and squeezes the other leaves it small.
const GLYPH_SIDE_MAX: i64 = 512;
/// What the rasters of one face may hold (at least eight of the largest): the sizes come from a file, which is not ours to bound.
const BITMAP_BYTES_MAX: usize = 2 << 20;
/// A label has tens of glyphs; an animated or zoomed text makes new keys for ever.
const BITMAPS_MAX: usize = 2048;

/// The raster of a glyph would be longer than [`GLYPH_SIDE_MAX`]: it is not made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TooLarge;

impl SvgFace {
    fn new(path: &Path, index: i32, family: &str, pixel_size: i32, bold: bool, italic: bool) -> Option<SvgFace> {
        let lib = Library::init().ok()?;
        let face = lib.new_face(path, isize::try_from(index).ok()?).ok()?;
        // QFreetypeFace::computeSize: FT_Set_Char_Size(qRound(pixelSize * 64)) at the logical size
        let xsize = isize::try_from(i64::from(pixel_size) * 64).ok()?;
        face.set_char_size(xsize, xsize, 0, 0).ok()?;
        let is_bold_face = face.style_flags().contains(freetype::face::StyleFlag::BOLD);
        let is_italic_face = face.style_flags().contains(freetype::face::StyleFlag::ITALIC);
        let embolden = bold && !is_bold_face && !face.is_fixed_width() && pixel_size < 64;
        let m = face.size_metrics()?;
        let (ascent, descent) = height_metrics(&face, pixel_size, m.ascender, -m.descender);
        // setupFontEngine at DPR 1, then PreferNoHinting overrides the hint style (defaultHintStyleFromMatch)
        let mut settings = FontSettings::query(&FcConfig::current(), family, f64::from(pixel_size), Some((path, index))).resolve(1.0);
        settings.hint = HintStyle::None;
        let mut fs = FontSystem::new_with_locale_and_db("en-US".to_string(), Default::default());
        // the shaper sees the one face fontconfig chose (a collection holds many)
        let before: Vec<_> = fs.db().faces().map(|f| f.id).collect();
        fs.db_mut().load_font_file(path).ok()?;
        let wanted = u32::try_from(index & 0xffff).ok()?;
        let loaded: Vec<_> = fs.db().faces().filter(|f| !before.contains(&f.id)).map(|f| (f.id, f.index)).collect();
        for (id, i) in &loaded {
            if *i != wanted {
                fs.db_mut().remove_face(*id);
            }
        }
        let family_name = fs.db().faces().next()?.families.first()?.0.clone();
        Some(SvgFace {
            face,
            _lib: lib,
            settings,
            embolden,
            fake_oblique: italic && !is_italic_face,
            ascent,
            descent,
            pixel_size,
            fs,
            family: family_name,
            bitmaps: HashMap::new(),
            bitmap_bytes: 0,
        })
    }

    /// `QFontEngineFT::loadFlags` for `HintNone`: `FT_LOAD_DEFAULT | IGNORE_GLOBAL_ADVANCE_WIDTH | NO_HINTING`, `FORCE_AUTOHINT` from
    /// fontconfig, `NO_BITMAP` (scalable faces, grey format).
    fn load_flags(&self) -> LoadFlag {
        let mut flags = LoadFlag::IGNORE_GLOBAL_ADVANCE_WITH | LoadFlag::NO_HINTING | LoadFlag::NO_BITMAP;
        if self.settings.force_autohint {
            flags |= LoadFlag::FORCE_AUTOHINT;
        }
        flags
    }

    /// Glyph ids of `text` (HarfBuzz default features through cosmic-text) with the pair adjustment the shaper added to each glyph's
    /// advance (`positions->x_advance - font advance`, GPOS `kern`) in 26.6 logical px, scaled the way HarfBuzz scales font units for
    /// Qt's font (`hb_font_set_scale(pixelSize * 64)`, `em_mult`: `(v * x_mult + 32768) >> 16`, `x_mult = (scale << 16) / upem`);
    /// `None` when the face lacks a glyph.
    fn shape(&mut self, text: &str) -> Option<Vec<(u32, i64)>> {
        let size = self.size_for_shaper();
        let mut buffer = Buffer::new(&mut self.fs, Metrics::new(size, size));
        buffer.set_size(None, None);
        let attrs = Attrs::new().family(Family::Name(&self.family));
        buffer.set_text(text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fs, false);
        let upem = i64::from(self.face.em_size() as i32).max(1);
        let x_mult = ((i64::from(self.pixel_size) * 64) << 16) / upem;
        let mut out = Vec::new();
        for run in buffer.layout_runs() {
            for g in run.glyphs {
                let id = u32::from(g.glyph_id);
                // font units the shaper advanced by (the layout glyph's `w` is that times size / upem), minus the plain advance
                let shaped_units = (f64::from(g.w) * upem as f64 / f64::from(self.size_for_shaper())).round() as i64;
                let kern_units = shaped_units - self.units_advance(id);
                out.push((id, (kern_units * x_mult + 32768) >> 16));
            }
        }
        out.iter().all(|&(g, _)| g != 0).then_some(out)
    }

    /// The size the shaper's buffer is made at (its glyph widths are in these px).
    fn size_for_shaper(&self) -> f32 {
        (self.ascent as f32 / 64.0).max(1.0)
    }

    /// The glyph's advance in font units (`hmtx`), unscaled.
    fn units_advance(&self, glyph: u32) -> i64 {
        if self.face.load_glyph(glyph, LoadFlag::NO_SCALE | LoadFlag::NO_RECURSE).is_err() {
            return 0;
        }
        self.face.glyph().metrics().horiAdvance
    }

    /// `recalcAdvances` with design metrics: `linearHoriAdvance >> 10` (26.6 logical px).
    fn advance(&self, glyph: u32) -> i64 {
        self.face.set_transform(&mut ffi::FT_Matrix { xx: 0x10000, xy: 0, yx: 0, yy: 0x10000 }, &mut ffi::FT_Vector { x: 0, y: 0 });
        if self.face.load_glyph(glyph, self.load_flags()).is_err() {
            return 0;
        }
        self.face.glyph().linear_hori_advance() >> 10
    }

    /// `QFontEngineFT::loadGlyphFor` + `loadGlyph` (`qfontengine_ft.cpp:2814`, `1783`): the glyph rendered with the 16.16 matrix of
    /// `QTransformToFTMatrix(t)` and the sub-pixel offset `sub` (26.6, 0 for the mono format), FreeType's normal render mode.
    fn bitmap(&mut self, glyph: u32, t: &Transform, sub: i64) -> Result<Option<&Bitmap>, TooLarge> {
        // QTransformToFTMatrix: FT_Fixed(m * 65536) truncates
        let fixed = |m: f64| (m * 65536.0) as i64;
        let matrix = [fixed(t.m11()), fixed(-t.m21()), fixed(-t.m12()), fixed(t.m22())];
        let mono = self.settings.format == GlyphFormat::Mono;
        let sub = if mono { 0 } else { sub };
        let key = (glyph, sub, matrix);
        if !self.bitmaps.contains_key(&key) {
            let b = self.render(glyph, matrix, sub, mono)?;
            let bytes = b.as_ref().map_or(0, |b| b.data.len());
            if self.bitmaps.len() >= BITMAPS_MAX || self.bitmap_bytes + bytes > BITMAP_BYTES_MAX {
                self.bitmaps.clear();
                self.bitmap_bytes = 0;
            }
            self.bitmap_bytes += bytes;
            self.bitmaps.insert(key, b);
        }
        Ok(self.bitmaps.get(&key).and_then(Option::as_ref))
    }

    fn render(&self, glyph: u32, matrix: [i64; 4], sub: i64, mono: bool) -> Result<Option<Bitmap>, TooLarge> {
        let mut m = ffi::FT_Matrix { xx: matrix[0] as ffi::FT_Fixed, xy: matrix[1] as ffi::FT_Fixed, yx: matrix[2] as ffi::FT_Fixed, yy: matrix[3] as ffi::FT_Fixed };
        let mut delta = ffi::FT_Vector { x: sub as ffi::FT_Pos, y: 0 };
        self.face.set_transform(&mut m, &mut delta);
        if self.face.load_glyph(glyph, self.load_flags()).is_err() {
            return Ok(None);
        }
        if self.embolden {
            // SAFETY: the slot of the face just loaded.
            unsafe { ffi::FT_GlyphSlot_Embolden(self.face.raw().glyph) };
        }
        let slot = self.face.glyph();
        // the outline is under the matrix already: its box is the raster FreeType would allocate
        let mut cbox = ffi::FT_BBox { xMin: 0, yMin: 0, xMax: 0, yMax: 0 };
        // SAFETY: the slot of the face just loaded (a glyph without an outline has an empty one) and a box of our own.
        unsafe { ffi::FT_Outline_Get_CBox(&(*self.face.raw().glyph).outline, &mut cbox) };
        if (cbox.xMax - cbox.xMin).max(cbox.yMax - cbox.yMin) > GLYPH_SIDE_MAX * 64 {
            return Err(TooLarge);
        }
        if slot.render_glyph(if mono { RenderMode::Mono } else { RenderMode::Normal }).is_err() {
            return Ok(None);
        }
        let bmp = slot.bitmap();
        let (width, rows, pitch) = (bmp.width() as usize, bmp.rows() as usize, bmp.pitch().unsigned_abs() as usize);
        if width == 0 || rows == 0 {
            return Ok(None);
        }
        let buf = bmp.buffer();
        let mut data = Vec::with_capacity(width * rows);
        for r in 0..rows {
            if mono {
                data.extend((0..width).map(|c| if buf[r * pitch + c / 8] & (0x80 >> (c % 8)) != 0 { 255 } else { 0 }));
            } else {
                data.extend_from_slice(&buf[r * pitch..r * pitch + width]);
            }
        }
        Ok(Some(Bitmap { left: slot.bitmap_left(), top: slot.bitmap_top(), width, rows, data }))
    }
}

type FontKey = (Vec<String>, i32, bool, i32);

thread_local! {
    /// Faces per (families, weight, italic, pixel size): the fontconfig match and the FreeType face are made once; a failure is not remembered.
    static FACES: RefCell<HashMap<FontKey, SvgFace>> = RefCell::new(HashMap::new());
}

/// The font file and face index fontconfig names for the families (in order) at the weight / slant (`fc::match_pattern`, as the other
/// font lookups of the panel; a variable font is not handled: its named instance would be needed).
fn font_file(font: &FontSpec) -> Option<(PathBuf, i32)> {
    let families: Vec<String> = font.families.iter().map(|f| fc_escape(f)).collect();
    let mut pattern = families.join(",");
    pattern.push_str(&format!(":weight={}:slant={}", fc_weight(font.weight), if font.italic { "italic" } else { "roman" }));
    let matched = fc::match_pattern(&FcConfig::current(), &pattern)?;
    (!matched.variable).then_some((matched.file, matched.index))
}

/// The most faces kept: the key comes from an icon file (families, weight, slant, size), which is not ours to bound.
const FACES_MAX: usize = 32;

fn with_face<R>(font: &FontSpec, pixel_size: i32, f: impl FnOnce(&mut SvgFace) -> R) -> Option<R> {
    FACES.with(|cell| {
        let mut map = cell.borrow_mut();
        let key: FontKey = (font.families.clone(), font.weight, font.italic, pixel_size);
        if !map.contains_key(&key) {
            let (path, index) = font_file(font)?;
            let family = font.families.first().cloned().unwrap_or_default();
            let face = SvgFace::new(&path, index, &family, pixel_size, font.weight >= 700, font.italic)?;
            if map.len() >= FACES_MAX {
                map.clear();
            }
            map.insert(key.clone(), face);
        }
        map.get_mut(&key).map(f)
    })
}

/// Characters the single-script layout of this module does not handle (right-to-left and the complex scripts of
/// `QTextEngine::itemize` / HarfBuzz shaping beyond a glyph per character).
fn is_complex(c: char) -> bool {
    matches!(u32::from(c), 0x0590..=0x1FFF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF)
}

// ---------------------------------------------------------------------------------------------------------------
// QSvgText::draw_helper
// ---------------------------------------------------------------------------------------------------------------

/// `QSvgText::draw_helper(p, states, boundingRect)`. `font` / `anchor` are the values of `states` / `p->font()` at the call.
/// With `bounding == true` nothing is painted and the result is `*boundingRect` (the union of the lines' `naturalTextRect()`,
/// translated by `m_coord`; `None` when `draw_helper` did not produce one); otherwise the text is painted through `p` (its
/// transform, brush, pen, opacity, composition mode, antialiasing) and the result is `None`.
pub fn draw_helper(p: &mut Painter<'_>, node: &TextNode, font: &FontSpec, anchor: Anchor, bounding: bool) -> Option<RectF> {
    let text = paragraph(node);
    // QFont::setPixelSize(int) of pointSizeF()
    let pixel_size = font.point_size as i32;
    if pixel_size <= 0 {
        return None;
    }
    if text.chars().any(is_complex) {
        if !bounding {
            p.unsupported.push("text: right-to-left or complex script (QTextEngine itemize / bidi)".into());
        }
        return None;
    }
    // the pen of the element: `range.format.setTextOutline(p->pen())` when it is set
    let pen = p.pen();
    let outlined = pen.solid && !pen.brush.is_none();
    let brush: Brush = p.brush().clone();
    let world = p.world_transform();
    let painting = !bounding;

    let (layout, ascent, descent) = with_face(font, pixel_size, |face| {
        if face.fake_oblique && painting {
            return None;
        }
        let shaped = if text.is_empty() { Some(Vec::new()) } else { face.shape(&text) };
        let shaped = shaped?;
        let ids: Vec<u32> = shaped.iter().map(|&(g, _)| g).collect();
        let advances: Vec<i64> = shaped.iter().map(|&(g, kern)| face.advance(g) + kern).collect();
        Some((Layout { ids, advances }, face.ascent, face.descent))
    })
    .flatten()
    .or_else(|| {
        if !bounding {
            p.unsupported.push("text: font file, glyph or synthesised oblique not available (QFontEngineMulti fallback)".into());
        }
        None
    })?;

    // QTextLine: textWidth (sum of the advances), setPosition(x, y), naturalTextRect
    let text_width: i64 = layout.advances.iter().sum();
    let natural_width = to_real(text_width);
    let mut x = 0.0;
    match anchor {
        Anchor::Middle => x -= 0.5 * natural_width,
        Anchor::End => x -= natural_width,
        Anchor::Start => {}
    }
    let y = -to_real(ascent);
    let (line_x, line_y) = (from_real(x), from_real(y));
    if bounding {
        let r = RectF::new(to_real(line_x), to_real(line_y), natural_width, to_real(ascent + descent));
        return Some(RectF::new(r.x + node.coord.0, r.y + node.coord.1, r.w, r.h));
    }
    if layout.ids.is_empty() {
        return None;
    }
    if outlined {
        p.unsupported.push("text with an outline pen (QTextCharFormat::setTextOutline)".into());
        return None;
    }
    draw_item(p, node, font, pixel_size, &layout, &brush, &world, (line_x, line_y), ascent);
    None
}

struct Layout {
    ids: Vec<u32>,
    /// 26.6 logical px
    advances: Vec<i64>,
}

#[allow(clippy::too_many_arguments)]
fn draw_item(p: &mut Painter<'_>, node: &TextNode, font: &FontSpec, pixel_size: i32, layout: &Layout, brush: &Brush, world: &Transform, line: (i64, i64), ascent: i64) {
    // QTextLayout::draw(p, (px, py)) -> QTextLine::draw_internal: pos = (fromReal(px) + line.x, fromReal(py) + line.y + ascent)
    let item_x = to_real(from_real(node.coord.0) + line.0);
    let item_y = to_real(from_real(node.coord.1) + line.1 + ascent);

    // setPen(p, pen, format): QPen(foreground, 0); a transparent / absent foreground paints nothing
    match &brush.style {
        BrushStyle::None => return,
        BrushStyle::Solid(_) => {}
        BrushStyle::LinearGradient(_) => {
            p.unsupported.push("text with a gradient brush".into());
            return;
        }
    }

    // QRasterPaintEngine::drawTextItem: shouldDrawCachedGlyphs(fontEngine, matrix)
    if world.tx_type() > Tx::Rotate {
        p.unsupported.push("text under a shear / projective transform (QPaintEngineEx::drawTextItem path fill)".into());
        return;
    }
    const GLYPH_PATHS: &str = "text above the glyph cache size (QT_MAX_CACHED_GLYPH_SIZE: glyph paths)";
    let size = f64::from(pixel_size);
    if size * size * world.determinant().abs() > 64.0 * 64.0 {
        p.unsupported.push(GLYPH_PATHS.into());
        return;
    }
    let mut matrix = world.clone();
    matrix.translate(item_x, item_y);
    let transform = matrix.m11() != 1.0 || matrix.m12() != 0.0 || matrix.m21() != 0.0 || matrix.m22() != 1.0;
    // QFontEngine::getGlyphPositions (left to right)
    let (mut xpos, ypos) = if transform { (0i64, 0i64) } else { (from_real(matrix.dx()), from_real(matrix.dy())) };
    let mut positions = Vec::with_capacity(layout.ids.len());
    for &advance in &layout.advances {
        if transform {
            let (gx, gy) = matrix.map(to_real(xpos), to_real(ypos));
            positions.push((from_real(gx), from_real(gy)));
        } else {
            positions.push((xpos, ypos));
        }
        xpos += advance;
    }

    let glyph_format_unsupported = with_face(font, pixel_size, |face| face.settings.format == GlyphFormat::A32).unwrap_or(false);
    if glyph_format_unsupported {
        p.unsupported.push("text with an LCD (A32) glyph format".into());
        return;
    }
    // drawCachedGlyphs
    for (&glyph, &(px, py)) in layout.ids.iter().zip(&positions) {
        let sub = subpixel_quarter(px);
        let placed = with_face(font, pixel_size, |face| {
            let bitmap = face.bitmap(glyph, &matrix, sub)?;
            Ok(bitmap.map(|b| {
                // x = qFloor(position.x) + alphaMap->x, y = qRound(position.y) - alphaMap->y
                let gx = (px >> 6) as i32 + b.left;
                let gy = (((py + 32) & !63) >> 6) as i32 - b.top;
                (gx, gy, b.width, b.rows, b.data.clone())
            }))
        });
        if let Some(Err(TooLarge)) = placed {
            p.unsupported.push(GLYPH_PATHS.into());
            return;
        }
        if let Some(Ok(Some((gx, gy, w, h, data)))) = placed {
            p.blend_a8_map(brush, gx, gy, w, h, &data);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unsupported(size: u32, transform: &str) -> Vec<String> {
        let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><g transform="{transform}"><text x="1" y="1" font-size="{size}">HM</text></g></svg>"#);
        super::super::svg::SvgDocument::parse(svg.as_bytes()).expect("parse").render_scaled(32, 32).1
    }

    // The area of the em square stays under Qt's limit (size * size * |det| <= 64 * 64) while one side of the glyph is thousands of
    // pixels: whether FreeType takes such a thin matrix or drops it, the raster it would make is longer than the limit on one axis.
    #[test]
    fn a_glyph_stretched_along_one_axis_is_not_rastered_however_small_its_area() {
        assert!(unsupported(20, "scale(0.5 2)").is_empty());
        for transform in ["scale(0.001 1)", "scale(1 0.001)", "rotate(30) scale(0.001 1)", "scale(0.0005 2)"] {
            assert!(unsupported(2000, transform).iter().any(|reason| reason.contains("glyph paths")), "{transform}");
        }
    }

    #[test]
    fn the_rasters_a_face_keeps_are_bounded_in_bytes() {
        let held = || {
            FACES.with(|faces| {
                let faces = faces.borrow();
                let bytes = |face: &SvgFace| face.bitmaps.values().flatten().map(|b| b.data.len()).sum::<usize>();
                assert!(faces.values().all(|face| bytes(face) == face.bitmap_bytes));
                faces.values().map(bytes).max().unwrap_or(0)
            })
        };
        // every step is another matrix, so two more rasters of some 60 px: more of them than the limit holds, fewer than BITMAPS_MAX
        let (mut most, mut made) = (0, 0);
        for step in 0..1000 {
            let before = held();
            assert!(unsupported(64, &format!("scale({})", 1.0 - f64::from(step) / 20000.0)).is_empty());
            made += held().saturating_sub(before);
            most = most.max(held());
        }
        assert!(made > BITMAP_BYTES_MAX && most <= BITMAP_BYTES_MAX, "made {made}, held {most}");
    }
}
