//! Text: shaping and drawing of the panel's fallback texts and workspace digits (step 1.6), plus the `sky_text.py` helpers.
//!
//! Decision by measurement (plan rule 3, `oracle/text-bench.md`): shaping is cosmic-text (harfrust + fontdb, already linked
//! for the layout step), drawing is either the swash glyph raster (hinted bitmaps, what Qt's software path resembles) or the
//! glyph outline filled by tiny-skia (vector, any scale). Both are exposed so the benchmark can compare them against the
//! Qt references of step 0.6; the panel uses the one the benchmark names.

use std::path::Path;

use cosmic_text::{
    Attrs, Buffer, CacheKey, Command, Family, FeatureTag, FontFeatures, FontSystem, Metrics, PhysicalGlyph, Shaping, SwashCache, SwashContent,
};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Transform};

/// Which rasteriser draws the glyphs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Raster {
    /// swash bitmaps (hinted, one per glyph size and subpixel bin).
    Swash,
    /// glyph outlines filled by tiny-skia (unhinted vector).
    Outline,
}

/// How a run of text looks: the font family as the font database names it, size in device px, colour, OpenType features.
#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    pub family: String,
    pub size_px: f32,
    pub colour: [u8; 4],
    /// `font.features: {"tnum": 1}` (the workspace digits).
    pub tabular_figures: bool,
    /// Device pixels per logical pixel (`QT_SCALE_FACTOR` / the output scale). `size_px` is the LOGICAL size: Qt lays the
    /// text out at the logical size with whole-pixel (hinted) advances and then scales the picture.
    pub dpr: f64,
    /// Qt `Text.RichText` adds a 1 px margin on every side (the command item's fallback); plain `Text` (the strip digits) does not.
    pub rich: bool,
}

/// A shaped single line.
pub struct Run {
    /// Logical width of the item (`implicitWidth`): the whole-pixel advances plus Qt's 1 px rich-text margin on each side.
    pub width: f32,
    /// Logical distance from the top of the item to the baseline (margin + rounded ascent).
    pub baseline: f32,
    /// Logical height of the item (rounded ascent + rounded descent + the margins).
    pub height: f32,
    glyphs: Vec<PhysicalGlyph>,
}

impl Run {
    /// Device size of the picture Qt grabs for this item: `ceil(logical * dpr)` (IEEE doubles, so `100 * 1.4` is 141).
    pub fn device_size(&self, dpr: f64) -> (u32, u32) {
        let d = dpr;
        ((f64::from(self.width) * d).ceil() as u32, (f64::from(self.height) * d).ceil() as u32)
    }
}

/// Qt's rich-text margin around the laid-out text, logical px (oracle: ink starts at column 1, height = 25 + 2).
const RICH_MARGIN: f32 = 1.0;

/// Loaded fonts plus the glyph caches.
pub struct TextEngine {
    fs: FontSystem,
    swash: SwashCache,
}

impl TextEngine {
    /// Load exactly these font files (no system fonts: the panel's faces are the repo's Diablo/Consolas files plus the
    /// installed Nerd Font and DSEG7 given by path).
    pub fn new(files: &[&Path]) -> std::io::Result<Self> {
        let mut fs = FontSystem::new_with_locale_and_db("en-US".to_string(), Default::default());
        for f in files {
            fs.db_mut().load_font_file(f)?;
        }
        Ok(Self { fs, swash: SwashCache::new() })
    }

    /// The family names of the loaded faces (first name of each face).
    pub fn families(&self) -> Vec<String> {
        self.fs.db().faces().filter_map(|f| f.families.first().map(|(n, _)| n.clone())).collect()
    }

    /// Shape one line of text the way Qt's software Text item does it (oracle 0.6): size and advances in logical px, every
    /// advance rounded to a whole pixel (hinted metrics), glyph raster at the device size.
    pub fn shape(&mut self, text: &str, style: &TextStyle) -> Run {
        let size = style.size_px;
        let mut buffer = Buffer::new(&mut self.fs, Metrics::new(size, size));
        buffer.set_size(None, None);
        let mut features = FontFeatures::new();
        if style.tabular_figures {
            features.set(FeatureTag::new(b"tnum"), 1);
        }
        let attrs = Attrs::new().family(Family::Name(&style.family)).font_features(features);
        buffer.set_text(text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fs, false);
        let margin = if style.rich { RICH_MARGIN } else { 0.0 };
        let mut pen = 0.0f32;
        let mut glyphs = Vec::new();
        for run in buffer.layout_runs() {
            for g in run.glyphs {
                let mut placed = g.clone();
                placed.x = pen + margin;
                pen += g.w.round();
                glyphs.push(placed.physical((0.0, 0.0), style.dpr as f32));
            }
        }
        let (ascent, descent) = self.vertical_metrics(&style.family, size).unwrap_or((size * 0.8, size * 0.2));
        let (ascent, descent) = (ascent.round(), descent.round());
        Run { width: pen + 2.0 * margin, baseline: margin + ascent, height: ascent + descent + 2.0 * margin, glyphs }
    }

    fn vertical_metrics(&mut self, family: &str, size: f32) -> Option<(f32, f32)> {
        let id = self.fs.db().faces().find(|f| f.families.iter().any(|(n, _)| n == family)).map(|f| f.id)?;
        let font = self.fs.get_font(id, cosmic_text::Weight::NORMAL)?;
        let m = font.as_swash().metrics(&[]).scale(size);
        Some((m.ascent, m.descent))
    }

    /// Draw a shaped run with its top-left at `(x, y)` onto `pixmap` (premultiplied RGBA, source-over).
    pub fn draw(&mut self, pixmap: &mut Pixmap, run: &Run, style: &TextStyle, x: f32, y: f32, raster: Raster) {
        let [r, g, b, a] = style.colour;
        let baseline = y + (f64::from(run.baseline) * style.dpr).round() as f32;
        match raster {
            Raster::Swash => {
                for pg in &run.glyphs {
                    let Some(img) = self.swash.get_image(&mut self.fs, pg.cache_key).clone() else { continue };
                    if !matches!(img.content, SwashContent::Mask) {
                        continue;
                    }
                    let gx = (x + pg.x as f32 + img.placement.left as f32).round() as i32;
                    let gy = (baseline + pg.y as f32 - img.placement.top as f32).round() as i32;
                    blit_mask(pixmap, &img.data, img.placement.width as i32, img.placement.height as i32, gx, gy, [r, g, b, a]);
                }
            }
            Raster::Outline => {
                let mut paint = Paint::default();
                paint.set_color(Color::from_rgba8(r, g, b, a));
                paint.anti_alias = true;
                for pg in &run.glyphs {
                    let key: CacheKey = pg.cache_key;
                    let Some(cmds) = self.swash.get_outline_commands(&mut self.fs, key) else { continue };
                    let mut pb = PathBuilder::new();
                    for c in cmds {
                        match *c {
                            Command::MoveTo(p) => pb.move_to(p.x, -p.y),
                            Command::LineTo(p) => pb.line_to(p.x, -p.y),
                            Command::QuadTo(c1, p) => pb.quad_to(c1.x, -c1.y, p.x, -p.y),
                            Command::CurveTo(c1, c2, p) => pb.cubic_to(c1.x, -c1.y, c2.x, -c2.y, p.x, -p.y),
                            Command::Close => pb.close(),
                        }
                    }
                    if let Some(path) = pb.finish() {
                        let t = Transform::from_translate(x + pg.x as f32, baseline + pg.y as f32);
                        pixmap.fill_path(&path, &paint, FillRule::Winding, t, None);
                    }
                }
            }
        }
    }
}

/// Source-over blend of an 8-bit coverage mask, tinted with an (unpremultiplied) colour, onto a premultiplied pixmap.
fn blit_mask(pixmap: &mut Pixmap, mask: &[u8], w: i32, h: i32, x0: i32, y0: i32, rgba: [u8; 4]) {
    let (pw, ph) = (pixmap.width() as i32, pixmap.height() as i32);
    let stride = pw as usize * 4;
    let data = pixmap.data_mut();
    for my in 0..h {
        let py = y0 + my;
        if py < 0 || py >= ph {
            continue;
        }
        for mx in 0..w {
            let px = x0 + mx;
            if px < 0 || px >= pw {
                continue;
            }
            let cov = u32::from(mask[(my * w + mx) as usize]) * u32::from(rgba[3]) / 255;
            if cov == 0 {
                continue;
            }
            let o = py as usize * stride + px as usize * 4;
            let inv = 255 - cov;
            for (i, c) in rgba[..3].iter().enumerate() {
                let src = u32::from(*c) * cov / 255;
                data[o + i] = (src + u32::from(data[o + i]) * inv / 255).min(255) as u8;
            }
            data[o + 3] = (cov + u32::from(data[o + 3]) * inv / 255).min(255) as u8;
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// sky_text.py helpers
// ---------------------------------------------------------------------------------------------------------------

/// `fixed_digits(text, colour, width, size, outer_features)`: a fixed-width digit cell with transparent zeroes on the left.
pub fn fixed_digits(text: &str, colour: &str, width: usize, size: &str, outer_features: bool) -> String {
    let room = "0".repeat(width.saturating_sub(text.chars().count()));
    if outer_features {
        format!("<span font_features=\"tnum\" foreground=\"{colour}\"><span alpha=\"1\">{room}</span>{text}</span>")
    } else {
        format!("<span{size} foreground=\"{colour}\"><span alpha=\"1\">{room}</span>{text}</span>")
    }
}

/// What `write_changed` was asked to write.
pub enum Content<'a> {
    Text(&'a str),
    Bytes(&'a [u8]),
}

/// `write_changed(path, content)`: replace the file atomically only when its contents change (`path.name + ".tmp"` in the
/// same directory, then rename). Returns whether it wrote. A text value is compared as text (a file that is not valid UTF-8
/// differs), bytes as bytes, like the original's `read_text()` / `read_bytes()` choice.
pub fn write_changed(path: &Path, content: &Content) -> std::io::Result<bool> {
    let old = std::fs::read(path);
    match (&old, content) {
        (Ok(bytes), Content::Bytes(b)) if bytes == b => return Ok(false),
        (Ok(bytes), Content::Text(t)) if std::str::from_utf8(bytes).is_ok_and(|s| s == *t) => return Ok(false),
        (Err(e), _) if e.kind() != std::io::ErrorKind::NotFound => return Err(std::io::Error::new(e.kind(), e.to_string())),
        _ => {}
    }
    let mut name = path.file_name().map(std::ffi::OsStr::to_os_string).unwrap_or_default();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    match content {
        Content::Bytes(b) => std::fs::write(&tmp, b)?,
        Content::Text(t) => std::fs::write(&tmp, t.as_bytes())?,
    }
    std::fs::rename(&tmp, path)?;
    Ok(true)
}

/// The `Xft.dpi` of `xrdb -query` output: the first line starting with `Xft.dpi:`, second whitespace-separated token as a
/// float. `Err` carries Python's message (`could not convert string to float: 'abc'`, `list index out of range`).
pub fn dpi_from_xrdb(stdout: &str) -> Option<Result<f64, String>> {
    let line = stdout.lines().find(|l| l.starts_with("Xft.dpi:"))?;
    Some(match line.split_whitespace().nth(1) {
        None => Err("list index out of range".into()),
        Some(tok) => tok.parse::<f64>().map_err(|_| format!("could not convert string to float: '{tok}'")),
    })
}

/// The `Xft.dpi` of `~/.Xresources` text: the first line (stripped) starting with `Xft.dpi:`, value after the colon.
pub fn dpi_from_xresources(text: &str) -> Option<Result<f64, String>> {
    let line = text.lines().find(|l| l.trim().starts_with("Xft.dpi:"))?;
    let value = line.split_once(':').map_or("", |x| x.1).trim();
    Some(value.parse::<f64>().map_err(|_| format!("could not convert string to float: '{value}'")))
}

/// How `xrdb -query` ended (the original catches these separately).
pub enum XrdbResult {
    /// Exit code and stdout.
    Ran(i32, String),
    TimedOut,
    /// `OSError` text (e.g. the program is not installed).
    Failed(String),
}

/// `dpi()` without its cache: ask `xrdb -query`, then `~/.Xresources`, else 96. `log` receives the lines the original prints
/// (`sky_text: ...`). A failure is not cached by the caller (a display may appear later).
pub fn dpi(xrdb: &mut dyn FnMut() -> XrdbResult, xresources: &mut dyn FnMut() -> std::io::Result<String>, xresources_path: &str, log: &mut dyn FnMut(&str)) -> f64 {
    match xrdb() {
        XrdbResult::Ran(0, out) => match dpi_from_xrdb(&out) {
            Some(Ok(v)) => return v,
            Some(Err(e)) => log(&format!("sky_text: xrdb -query failed: {e}")),
            None => {}
        },
        XrdbResult::Ran(..) => {}
        XrdbResult::TimedOut => log("sky_text: xrdb -query timed out"),
        XrdbResult::Failed(e) => log(&format!("sky_text: xrdb -query failed: {e}")),
    }
    match xresources() {
        Ok(text) => match dpi_from_xresources(&text) {
            Some(Ok(v)) => return v,
            Some(Err(e)) => log(&format!("sky_text: Xresources DPI unavailable: {e}")),
            None => {}
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            log(&format!("sky_text: Xresources DPI unavailable: [Errno 2] No such file or directory: '{xresources_path}'"));
        }
        Err(e) => log(&format!("sky_text: Xresources DPI unavailable: {e}")),
    }
    96.0
}

/// `panel_font(plugin_id)` fallback rule: the xfconf value when non-empty, else the theme's panel font.
pub fn panel_font(xfconf_stdout: &str, theme_panel_font: &str) -> String {
    let out = xfconf_stdout.trim();
    if out.is_empty() { theme_panel_font.to_string() } else { out.to_string() }
}

/// Measures Pango markup in Pango units (1/1024 px), for [`pad_to`]. The original asks Pango at the screen DPI; the Rust
/// panel supplies its own measurement (a cosmic-text based one, or a table in tests).
pub trait Measure {
    fn width(&mut self, markup: &str) -> i64;
}

/// `pad_to(markup, target, align, after, before)`: `markup` padded with transparent zeroes to exactly `target` Pango units,
/// the text against the right edge or centred. A direct translation of the original's arithmetic, branch by branch.
pub fn pad_to(m: &mut dyn Measure, markup: &str, target: i64, align_center: bool, after: Option<&str>, before: &str) -> String {
    let base = m.width(markup);
    if base >= target {
        return markup.to_string();
    }
    let zero = m.width("<span font_features=\"tnum\">0</span>");
    let tiny = m.width("<span alpha=\"1\" size=\"5%\">0</span>");
    let gap = target - base;
    let right_units = if align_center { gap.div_euclid(2) } else { 0 };
    let (n_r, rest) = (right_units.div_euclid(zero), right_units.rem_euclid(zero));
    // Python round(): half to even
    let mut m_r = py_round_div(rest, tiny);

    let right_filler = |n_r: i64, m_r: i64, right_units: i64| -> String {
        if right_units == 0 {
            return String::new();
        }
        let mut s = String::new();
        if n_r > 0 {
            s.push_str(&format!("<span alpha=\"1\">{}</span>", "0".repeat(n_r as usize)));
        }
        if m_r > 0 {
            s.push_str(&format!("<span alpha=\"1\" size=\"5%\">{}</span>", "0".repeat(m_r as usize)));
        }
        s
    };
    let left_budget = |m: &mut dyn Measure, n_r: i64, m_r: i64| -> i64 {
        let r = right_filler(n_r, m_r, right_units);
        target - base - if r.is_empty() { 0 } else { m.width(&format!("<span font_features=\"tnum\">{r}</span>")) }
    };
    let mut left = left_budget(m, n_r, m_r);
    if 0 < left && left < tiny && m_r != 0 {
        m_r -= 1;
        left = left_budget(m, n_r, m_r);
    }
    let n = ((left - tiny).div_euclid(zero)).max(0);
    let mut part: Option<(i64, i64)> = if left > 0 { Some((n, (left - (n * zero + tiny)).max(0))) } else { None };

    let left_filler = |part: Option<(i64, i64)>| -> String {
        let Some((n, spacing)) = part else { return String::new() };
        if n > 0 {
            format!(
                "<span alpha=\"1\" letter_spacing=\"{spacing}\">0</span><span alpha=\"1\">{}</span><span alpha=\"1\" size=\"5%\">0</span>",
                "0".repeat((n - 1) as usize)
            )
        } else {
            format!("<span alpha=\"1\" size=\"5%\" letter_spacing=\"{spacing}\">0</span>")
        }
    };
    let build = |part: Option<(i64, i64)>| format!("<span font_features=\"tnum\">{}{}{}</span>", left_filler(part), markup, right_filler(n_r, m_r, right_units));
    let mut out = build(part);
    let tail = after.map_or_else(|| "<span alpha=\"1\">0</span>".to_string(), str::to_string);
    for _ in 0..8 {
        let Some((n0, sp0)) = part else { break };
        let whole = m.width(&format!("{before}{out}{tail}"));
        let before_w = if before.is_empty() { 0 } else { m.width(before) };
        let tail_w = if tail.is_empty() { 0 } else { m.width(&tail) };
        let off = target - (whole - before_w - tail_w);
        if off == 0 {
            break;
        }
        let (mut n1, mut spacing) = (n0, sp0 + off);
        while spacing < 0 && n1 > 0 {
            n1 -= 1;
            spacing += zero;
        }
        part = Some((n1, spacing.max(0)));
        out = build(part);
    }
    out
}

/// Python `round(a / b)` (half to even) for positive integers.
fn py_round_div(a: i64, b: i64) -> i64 {
    if b == 0 {
        return 0;
    }
    let q = a.div_euclid(b);
    let r2 = (a.rem_euclid(b)) * 2;
    match r2.cmp(&b) {
        std::cmp::Ordering::Less => q,
        std::cmp::Ordering::Greater => q + 1,
        std::cmp::Ordering::Equal => if q % 2 == 0 { q } else { q + 1 },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_digits_shapes() {
        assert_eq!(fixed_digits("5", "#fff", 2, "", false), "<span foreground=\"#fff\"><span alpha=\"1\">0</span>5</span>");
        assert_eq!(fixed_digits("123", "#fff", 2, "", false), "<span foreground=\"#fff\"><span alpha=\"1\"></span>123</span>");
    }

    #[test]
    fn xrdb_parsing() {
        assert_eq!(dpi_from_xrdb("Xft.antialias:\t1\nXft.dpi:\t144\n"), Some(Ok(144.0)));
        assert_eq!(dpi_from_xrdb("Xft.dpi:\n"), Some(Err("list index out of range".into())));
        assert_eq!(dpi_from_xrdb("Xft.dpi: abc\n"), Some(Err("could not convert string to float: 'abc'".into())));
        assert_eq!(dpi_from_xrdb("nothing"), None);
        assert_eq!(dpi_from_xresources("*foreground: #fff\n  Xft.dpi: 130\n"), Some(Ok(130.0)));
    }

    #[test]
    fn py_round_is_half_even() {
        assert_eq!(py_round_div(1, 2), 0);
        assert_eq!(py_round_div(3, 2), 2);
        assert_eq!(py_round_div(5, 2), 2);
        assert_eq!(py_round_div(7, 3), 2);
    }
}
