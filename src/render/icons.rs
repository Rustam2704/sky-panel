//! Icon lookup and rasterising (step 1.6): freedesktop Icon Theme Specification 0.13 lookup (own implementation: the
//! `freedesktop-icons` crate is not a declared dependency) and SVG/PNG pictures at an exact pixel size through resvg and
//! tiny-skia.
//!
//! The panel needs icons for: the apple (`/usr/share/icons/Papirus/48x48/apps/basilisk2.svg`), the power glyph
//! (`.../Papirus-Dark/64x64/apps/system-shutdown.svg`), launcher indicators (`Icon=` of the `.desktop` file, fallback
//! `application-x-executable`: critique #19) and the dock's window and launcher icons (name or path from the task model).
//! Qt/Kirigami resolve names through the active theme (`kdeglobals [Icons] Theme=Sky-Dark-Icons`, which inherits
//! Papirus-Dark); the chain is a parameter here so tests pin it.

use std::collections::HashMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use tiny_skia::{Pixmap, PixmapPaint, Transform};

pub mod foreign;
pub mod kicontheme;
pub mod kirigami;
pub mod pngdec;
pub mod qpng;

use self::foreign::{Ask, Kind};
use self::kicontheme::{DataDirs, KIconLoader};
use crate::render::vector::gpu::View;

/// Fallback of a launcher whose `.desktop` file has no usable `Icon=`.
pub const FALLBACK_ICON: &str = "application-x-executable";

/// `QCoreApplication::applicationName()` of the process that owns the original panel: `KIconLoader::global()` looks for
/// `<datadir>/plasmashell/icons/hicolor` additions under it.
const KDE_APP: &str = "plasmashell";
/// `QPlatformTheme::SystemIconFallbackThemeName` answered by plasma-integration (khintssettings.cpp:91).
const KDE_FALLBACK_THEME: &str = "hicolor";

/// One directory of a theme (`[48x48/apps]` section of `index.theme`).
#[derive(Clone, Debug, PartialEq)]
struct Dir {
    path: String,
    size: i32,
    scale: i32,
    kind: DirKind,
    min: i32,
    max: i32,
    threshold: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirKind {
    Fixed,
    Scalable,
    Threshold,
}

impl Dir {
    /// `DirectoryMatchesSize`.
    fn matches(&self, size: i32, scale: i32) -> bool {
        if self.scale != scale {
            return false;
        }
        match self.kind {
            DirKind::Fixed => self.size == size,
            DirKind::Scalable => self.min <= size && size <= self.max,
            DirKind::Threshold => self.size - self.threshold <= size && size <= self.size + self.threshold,
        }
    }

    /// `DirectorySizeDistance`.
    fn distance(&self, size: i32, scale: i32) -> i32 {
        let want = size * scale;
        match self.kind {
            DirKind::Fixed => (self.size * self.scale - want).abs(),
            DirKind::Scalable => {
                if want < self.min * self.scale {
                    self.min * self.scale - want
                } else if want > self.max * self.scale {
                    want - self.max * self.scale
                } else {
                    0
                }
            }
            DirKind::Threshold => {
                if want < (self.size - self.threshold) * self.scale {
                    (self.size - self.threshold) * self.scale - want
                } else if want > (self.size + self.threshold) * self.scale {
                    want - (self.size + self.threshold) * self.scale
                } else {
                    0
                }
            }
        }
    }
}

/// A theme found in the search path: where it lives, its directories, its parents.
#[derive(Clone, Debug)]
struct Theme {
    roots: Vec<PathBuf>,
    dirs: Vec<Dir>,
    inherits: Vec<String>,
}

/// Icon theme search over the XDG data directories.
pub struct IconThemes {
    /// Base directories that hold `<theme>/index.theme` (`~/.icons`, `$XDG_DATA_HOME/icons`, `$XDG_DATA_DIRS/icons`).
    bases: Vec<PathBuf>,
    pixmaps: Vec<PathBuf>,
    cache: HashMap<String, Theme>,
    /// the KDE lookup of step 2.R2 (`kicontheme.rs`): data directories and the loaders made so far, one per current theme name
    kde_dirs: DataDirs,
    kde: HashMap<String, KIconLoader>,
}

impl IconThemes {
    /// Search path of the spec: `$HOME/.icons`, `$XDG_DATA_HOME/icons`, `$XDG_DATA_DIRS/icons`, then `/usr/share/pixmaps`.
    pub fn from_env(env: impl Fn(&str) -> Option<String>) -> Self {
        let home = env("HOME").unwrap_or_default();
        let data_home = env("XDG_DATA_HOME").filter(|s| !s.is_empty()).unwrap_or_else(|| format!("{home}/.local/share"));
        let data_dirs = env("XDG_DATA_DIRS").filter(|s| !s.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let mut bases = vec![PathBuf::from(format!("{home}/.icons")), PathBuf::from(&data_home).join("icons")];
        bases.extend(data_dirs.split(':').filter(|d| !d.is_empty()).map(|d| PathBuf::from(d).join("icons")));
        let kde_dirs = DataDirs::from_env(&env);
        Self { bases, pixmaps: vec![PathBuf::from("/usr/share/pixmaps")], cache: HashMap::new(), kde_dirs, kde: HashMap::new() }
    }

    /// An explicit set of base directories (tests).
    pub fn with_bases(bases: Vec<PathBuf>) -> Self {
        let kde_dirs = DataDirs::with_icon_dirs(bases.clone());
        Self { bases, pixmaps: Vec::new(), cache: HashMap::new(), kde_dirs, kde: HashMap::new() }
    }

    /// A theme that is not there is asked for again at the next lookup: it may be installed while the panel runs.
    fn theme(&mut self, name: &str) -> Option<Theme> {
        if let Some(t) = self.cache.get(name) {
            return Some(t.clone());
        }
        let t = self.load_theme(name)?;
        self.cache.insert(name.to_string(), t.clone());
        Some(t)
    }

    fn load_theme(&self, name: &str) -> Option<Theme> {
        let mut roots = Vec::new();
        let mut index: Option<String> = None;
        for b in &self.bases {
            let root = b.join(name);
            if root.is_dir() {
                if index.is_none() {
                    index = std::fs::read_to_string(root.join("index.theme")).ok();
                }
                roots.push(root);
            }
        }
        if roots.is_empty() {
            return None;
        }
        let (dirs, inherits) = index.map_or((Vec::new(), Vec::new()), |t| parse_index(&t));
        Some(Theme { roots, dirs, inherits })
    }

    /// `FindIcon(name, size, scale)` through `chain` (theme names, in order), then `hicolor`, then pixmaps. An absolute path
    /// is returned as it is when it exists.
    pub fn lookup(&mut self, chain: &[&str], name: &str, size: i32, scale: i32) -> Option<PathBuf> {
        if name.starts_with('/') {
            return Path::new(name).is_file().then(|| PathBuf::from(name));
        }
        let mut seen: Vec<String> = Vec::new();
        for t in chain {
            if let Some(p) = self.find_in_theme(t, name, size, scale, &mut seen) {
                return Some(p);
            }
        }
        if let Some(p) = self.find_in_theme("hicolor", name, size, scale, &mut seen) {
            return Some(p);
        }
        for dir in &self.pixmaps {
            for ext in ["png", "svg", "xpm"] {
                let f = dir.join(format!("{name}.{ext}"));
                if f.is_file() {
                    return Some(f);
                }
            }
        }
        None
    }

    fn find_in_theme(&mut self, theme: &str, name: &str, size: i32, scale: i32, seen: &mut Vec<String>) -> Option<PathBuf> {
        if seen.iter().any(|s| s == theme) {
            return None;
        }
        seen.push(theme.to_string());
        let t = self.theme(theme)?;
        if let Some(p) = lookup_icon(&t, name, size, scale) {
            return Some(p);
        }
        for parent in &t.inherits {
            if let Some(p) = self.find_in_theme(parent, name, size, scale, seen) {
                return Some(p);
            }
        }
        None
    }

    /// The KDE icon loader (`KIconLoader::global()` of plasmashell) for the current theme `chain[0]` (`KIconTheme::current()`: the
    /// `kdeglobals` theme, `breeze` without one), made once per theme name.
    pub fn kde_loader(&mut self, chain: &[&str]) -> &KIconLoader {
        let current = chain.first().copied().filter(|t| !t.is_empty()).unwrap_or("breeze");
        if !self.kde.contains_key(current) {
            let loader = KIconLoader::new(current, KDE_APP, KDE_FALLBACK_THEME, &self.kde_dirs);
            self.kde.insert(current.to_string(), loader);
        }
        &self.kde[current]
    }

    /// `Kirigami.Icon { source: name }` of `item` size (logical px) whose scene graph node sits at `origin` in the panel window `view`
    /// at `dpr`, as plasmashell draws it on the GPU scene graph (`kirigami::draw_icon`): the covered device rectangle and its pixels at
    /// opacity 1. An icon the loader cannot find is drawn as Kirigami's `unknown` fallback icon.
    ///
    /// # Errors
    /// The icon file is of a kind the port does not translate (see `kirigami::icon_image`).
    pub fn kirigami_icon_at(&mut self, chain: &[&str], name: &str, item: (f64, f64), origin: (f64, f64), dpr: f64, view: &View) -> Result<(kirigami::DeviceRect, Pixmap), String> {
        let loader = self.kde_loader(chain);
        kirigami::draw_icon(loader, name, item, origin, dpr, view)
    }

    /// Launcher lookup uses the painted device size and a vector or a sufficiently large bitmap.
    pub fn launcher_icon_at(&mut self, chain: &[&str], name: &str, item: (f64, f64), origin: (f64, f64), dpr: f64, view: &View) -> Result<(kirigami::DeviceRect, Pixmap), String> {
        let loader = self.kde_loader(chain);
        kirigami::draw_launcher_icon(loader, name, item, origin, dpr, view)
    }

    /// The icon of a launcher: `Icon=` through the chain, else [`FALLBACK_ICON`].
    pub fn launcher_icon(&mut self, chain: &[&str], icon_name: &str, size: i32, scale: i32) -> Option<PathBuf> {
        let name = if icon_name.is_empty() { FALLBACK_ICON } else { icon_name };
        self.lookup(chain, name, size, scale).or_else(|| self.lookup(chain, FALLBACK_ICON, size, scale))
    }
}

/// `LookupIcon` in one theme: an exact size match first, else the closest directory.
fn lookup_icon(theme: &Theme, name: &str, size: i32, scale: i32) -> Option<PathBuf> {
    let exts = ["png", "svg", "xpm"];
    for dir in theme.dirs.iter().filter(|d| d.matches(size, scale)) {
        for root in &theme.roots {
            for ext in exts {
                let f = root.join(&dir.path).join(format!("{name}.{ext}"));
                if f.is_file() {
                    return Some(f);
                }
            }
        }
    }
    // closest directory: KDE (KIconLoader) looks at the directories of the requested scale first and only then at the
    // others; on equal distance the larger directory wins (a 40 px request is answered from 48x48, not 32x32)
    for same_scale in [true, false] {
        let mut best: Option<(i32, i32, PathBuf)> = None;
        for dir in theme.dirs.iter().filter(|d| (d.scale == scale) == same_scale) {
            let dist = dir.distance(size, scale);
            if best.as_ref().is_some_and(|(d, s, _)| dist > *d || (dist == *d && dir.size <= *s)) {
                continue;
            }
            for root in &theme.roots {
                if let Some(f) = exts.iter().map(|ext| root.join(&dir.path).join(format!("{name}.{ext}"))).find(|f| f.is_file()) {
                    best = Some((dist, dir.size, f));
                    break;
                }
            }
        }
        if let Some((_, _, p)) = best {
            return Some(p);
        }
    }
    None
}

/// Parse the parts of `index.theme` the lookup needs.
fn parse_index(text: &str) -> (Vec<Dir>, Vec<String>) {
    let mut sections: Vec<(String, HashMap<String, String>)> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            sections.push((name.to_string(), HashMap::new()));
        } else if let (Some((k, v)), Some(last)) = (line.split_once('='), sections.last_mut()) {
            last.1.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    let split = |s: &str| -> Vec<String> { s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(str::to_string).collect() };
    let head = sections.iter().find(|(n, _)| n == "Icon Theme").map(|(_, m)| m.clone()).unwrap_or_default();
    let mut dir_names = split(head.get("Directories").map_or("", String::as_str));
    dir_names.extend(split(head.get("ScaledDirectories").map_or("", String::as_str)));
    let inherits = split(head.get("Inherits").map_or("", String::as_str));
    let mut dirs = Vec::new();
    for dn in dir_names {
        let Some((_, m)) = sections.iter().find(|(n, _)| *n == dn) else { continue };
        let int = |k: &str, d: i32| m.get(k).and_then(|v| v.parse().ok()).unwrap_or(d);
        let size = int("Size", 0);
        let kind = match m.get("Type").map(String::as_str) {
            Some("Fixed") => DirKind::Fixed,
            Some("Scalable") => DirKind::Scalable,
            _ => DirKind::Threshold,
        };
        dirs.push(Dir { path: dn.clone(), size, scale: int("Scale", 1), kind, min: int("MinSize", size), max: int("MaxSize", size), threshold: int("Threshold", 2) });
    }
    (dirs, inherits)
}

// ---------------------------------------------------------------------------------------------------------------
// rasterising
// ---------------------------------------------------------------------------------------------------------------

/// The largest SVG the panel reads, in bytes. The largest icon on this machine (19.11: breeze `apps/48/kmplot.svg`, 250 032 bytes,
/// the largest of 146 161 `.svg` files under `/usr/share/icons`, `/usr/share/pixmaps`, `~/.local/share/icons`; flatpak and `/opt`
/// have none) with four times headroom.
pub const SVG_MAX_BYTES: usize = 1 << 20;

/// The start of a gzip stream. usvg decompresses such input (an `.svgz` body) without a bound on the expanded size; no SVG the
/// panel draws is compressed (the lookup's `.svgz` paths are not drawn, and none of the 146 161 `.svg` files above is gzip).
const GZIP: [u8; 2] = [0x1f, 0x8b];

/// The options every SVG of the panel is parsed with. An icon is often a foreign file (a program's icon, a tray icon from another
/// program's theme path): an `<image href>` naming a file is not read (usvg's default resolver reads any path from disk); an
/// embedded `data:` image stays drawn, except compressed SVG data and a PNG that [`foreign::png_head`] refuses.
fn svg_options() -> resvg::usvg::Options<'static> {
    let embedded = resvg::usvg::ImageHrefResolver::default_data_resolver();
    resvg::usvg::Options {
        image_href_resolver: resvg::usvg::ImageHrefResolver {
            // by what the data is, not by the type the file gives it
            resolve_data: Box::new(move |mime, data, opts| {
                let refused = data.starts_with(&GZIP) || (data.starts_with(foreign::PNG_SIGNATURE) && foreign::png_head(&data).is_none());
                if refused { None } else { embedded(mime, data, opts) }
            }),
            resolve_string: Box::new(|_, _| None),
        },
        ..resvg::usvg::Options::default()
    }
}

/// The parsed picture, `None` for input above [`SVG_MAX_BYTES`], compressed input or a file usvg refuses.
fn svg_tree(data: &[u8]) -> Option<resvg::usvg::Tree> {
    if data.len() > SVG_MAX_BYTES || data.starts_with(&GZIP) {
        return None;
    }
    resvg::usvg::Tree::from_data(data, &svg_options()).ok()
}

/// A regular file, opened. Opening a pipe nobody writes to would wait for a writer for ever.
fn open_file(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let file = std::fs::File::options().read(true).custom_flags(libc::O_NONBLOCK).open(path)?;
    if file.metadata()?.is_file() { Ok(file) } else { Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a regular file")) }
}

/// The bytes of a file, read up to one byte past `limit`: a longer file is an error, not a read of all of it.
fn read_limited(path: &Path, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut data = Vec::new();
    open_file(path)?.take(limit as u64 + 1).read_to_end(&mut data)?;
    if data.len() > limit {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("larger than {limit} bytes")));
    }
    Ok(data)
}

/// The bytes of an SVG file of at most [`SVG_MAX_BYTES`].
pub fn read_svg(path: &Path) -> std::io::Result<Vec<u8>> {
    read_limited(path, SVG_MAX_BYTES)
}

/// Rasterise an SVG file to exactly `w` x `h` device pixels (stretched like `Image.fillMode: Stretch` with `sourceSize`).
pub fn rasterize_svg_file(path: &Path, w: u32, h: u32) -> Option<Pixmap> {
    let data = read_svg(path).ok()?;
    rasterize_svg(&data, w, h)
}

/// A JPEG picture of the panel's own that covers exactly `w` x `h` pixels (what is over on two sides is cut).
pub fn rasterize_jpeg(data: &'static [u8], w: u32, h: u32) -> Option<Pixmap> {
    use resvg::usvg::{ImageHrefResolver, ImageKind, Options, Tree};
    let picture = std::sync::Arc::new(data.to_vec());
    let options = Options {
        image_href_resolver: ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(move |_, _| Some(ImageKind::JPEG(picture.clone()))),
        },
        ..Options::default()
    };
    let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}"><image href="picture" width="{w}" height="{h}" preserveAspectRatio="xMidYMid slice"/></svg>"#);
    let tree = Tree::from_str(&svg, &options).ok()?;
    let mut pm = Pixmap::new(w, h)?;
    resvg::render(&tree, Transform::identity(), &mut pm.as_mut());
    Some(pm)
}

/// Rasterise SVG bytes to exactly `w` x `h` pixels, in this process: for the panel's own pictures, somebody else's go through
/// [`foreign::picture`].
pub fn rasterize_svg(data: &[u8], w: u32, h: u32) -> Option<Pixmap> {
    let tree = svg_tree(data)?;
    let size = tree.size();
    let mut pm = Pixmap::new(w, h)?;
    let sx = w as f32 / size.width();
    let sy = h as f32 / size.height();
    resvg::render(&tree, Transform::from_scale(sx, sy), &mut pm.as_mut());
    Some(pm)
}

/// Rasterise SVG bytes scaled into the `wanted` box keeping the picture's own aspect ratio (resvg's default size of the file): the
/// pixmap has the scaled size, at most `wanted`. In this process, as [`rasterize_svg`].
pub fn rasterize_svg_fit(data: &[u8], wanted: (u32, u32)) -> Option<Pixmap> {
    let tree = svg_tree(data)?;
    let size = tree.size();
    let k = (wanted.0 as f32 / size.width()).min(wanted.1 as f32 / size.height());
    let w = ((size.width() * k).round() as u32).min(wanted.0).max(1);
    let h = ((size.height() * k).round() as u32).min(wanted.1).max(1);
    let mut pm = Pixmap::new(w, h)?;
    resvg::render(&tree, Transform::from_scale(w as f32 / size.width(), h as f32 / size.height()), &mut pm.as_mut());
    Some(pm)
}

/// The exact device size of a logical picture on one output.
pub fn picture_device_size(logical: (f64, f64), dpr: f64) -> (u32, u32) {
    (((logical.0 * dpr).round() as u32).max(1), ((logical.1 * dpr).round() as u32).max(1))
}

/// The size a PNG file says of itself (its header: signature, `IHDR`, width, height).
fn image_size(path: &Path) -> Option<(u32, u32)> {
    let mut head = [0u8; 24];
    open_file(path).ok()?.read_exact(&mut head).ok()?;
    let word = |i: usize| u32::from_be_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
    (head.starts_with(foreign::PNG_SIGNATURE) && head[12..16] == *b"IHDR").then(|| (word(16), word(20)))
}

fn is_svg(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"))
}

/// The files a PNG can be drawn from, the best first: an SVG beside it, then its numbered variants from the largest down, by the size
/// each says of itself. Nothing is decoded to put them in order.
fn picture_sources(path: &Path) -> Vec<PathBuf> {
    let (Some(stem), Some(dir)) = (path.file_stem().and_then(|s| s.to_str()), path.parent()) else { return Vec::new() };
    // `cat-64.png` is a size of `cat` when it is 64 px large; `cat-2.png` is another picture
    let sized = |stem: &str, path: &Path| stem.rsplit_once('-').is_some_and(|(_, n)| n.parse().is_ok_and(|n: u32| image_size(path).is_some_and(|(w, h)| n == w || n == h)));
    let base = if sized(stem, path) { stem.rsplit_once('-').map_or(stem, |(b, _)| b) } else { stem };
    let svg = [stem, base].into_iter().map(|name| path.with_file_name(format!("{name}.svg"))).find(|svg| svg.is_file());
    let mut variants: Vec<(u64, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let candidate = entry.path();
        if candidate.extension().and_then(|s| s.to_str()) != Some("png") {
            continue;
        }
        let Some(name) = candidate.file_stem().and_then(|s| s.to_str()) else { continue };
        let variant = name == base || (name.rsplit_once('-').is_some_and(|(b, _)| b == base) && sized(name, &candidate));
        if variant && let Some((w, h)) = image_size(&candidate) {
            variants.push((u64::from(w) * u64::from(h), candidate));
        }
    }
    variants.sort_by_key(|(area, _)| std::cmp::Reverse(*area));
    svg.into_iter().chain(variants.into_iter().map(|(_, file)| file)).collect()
}

/// The best source of one of the panel's own pictures: an SVG beside the requested PNG, otherwise the largest numbered PNG variant that
/// is a whole picture. Every call decodes the original file, never a previously resized pixmap.
pub(crate) fn picture_source(path: &Path) -> Option<PathBuf> {
    picture_sources(path).into_iter().find(|source| is_svg(source) || Pixmap::load_png(source).is_ok())
}

/// The bytes of a picture file and what they are, SVG or PNG by its name.
fn read_picture(path: &Path) -> Option<(Kind, Vec<u8>)> {
    let (kind, bytes) = if is_svg(path) { (Kind::SvgStretch, read_svg(path)) } else { (Kind::Png, read_limited(path, foreign::PNG_MAX_BYTES)) };
    Some((kind, bytes.ok()?))
}

/// A picture of the panel's own at exactly `w` x `h` device pixels, from the best original source. Drawn in this process: the picture of
/// somebody else is [`icon_pixmap`]'s.
pub fn load_png_scaled(path: &Path, w: u32, h: u32) -> Option<Pixmap> {
    let (kind, bytes) = read_picture(&picture_source(path)?)?;
    foreign::draw(&Ask { kind, size: (w, h), bytes: &bytes })
}

/// `Kirigami::Units::roundedIconSize` (logical px): Kirigami.Icon draws the theme icon at the standard size at or below the
/// item's size and centres it in the box (oracle 0.6: a 28.57 logical launcher box shows the 22 px icon).
pub fn rounded_icon_size(size: f64) -> f64 {
    if size < 16.0 {
        size
    } else if size < 22.0 {
        16.0
    } else if size < 32.0 {
        22.0
    } else if size < 48.0 {
        32.0
    } else if size < 64.0 {
        48.0
    } else if size < 128.0 {
        64.0
    } else {
        size
    }
}

/// Geometry of a `Kirigami.Icon` of `box_logical` x `box_logical` at `dpr`: `(box_px, icon_px, offset_px)`. The icon is
/// `round(rounded_icon_size * dpr)` device px, centred with `round((box - icon_logical) / 2 * dpr)` (measured against the 0.6
/// pictures: 29 px box -> 22 px at offset 3, 40 px box at 1.4 -> 31 px at offset 5, mae 0.2 against Qt).
pub fn kirigami_icon_geometry(box_logical: f64, dpr: f64) -> (u32, u32, i32) {
    let icon_logical = rounded_icon_size(box_logical);
    let box_px = (box_logical * dpr).round() as u32;
    let icon_px = (icon_logical * dpr).round() as u32;
    let offset = ((box_logical - icon_logical) / 2.0 * dpr).round() as i32;
    (box_px, icon_px, offset)
}

/// A `Kirigami.Icon` showing the icon file at `path` (a file path as source: the 0.6 references do this).
pub fn kirigami_icon_file(path: &Path, box_logical: f64, dpr: f64) -> Option<Pixmap> {
    let (box_px, icon_px, off) = kirigami_icon_geometry(box_logical, dpr);
    let icon = icon_pixmap(path, icon_px, icon_px)?;
    let mut out = Pixmap::new(box_px, box_px)?;
    out.draw_pixmap(off, off, icon.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    Some(out)
}

impl IconThemes {
    /// `Kirigami.Icon { source: name }`: the theme file looked up at the rounded logical size, then drawn like
    /// [`kirigami_icon_file`]. `None` when neither the name nor the fallback icon exists.
    pub fn kirigami_icon(&mut self, chain: &[&str], name: &str, box_logical: f64, dpr: f64) -> Option<Pixmap> {
        let inner = rounded_icon_size(box_logical).round() as i32;
        let path = self.launcher_icon(chain, name, inner, 1)?;
        kirigami_icon_file(&path, box_logical, dpr)
    }
}

/// The picture of an icon file, somebody else's, at `w` x `h`: an SVG from the file itself, a PNG from the best of its variants that can
/// be drawn.
pub fn icon_pixmap(path: &Path, w: u32, h: u32) -> Option<Pixmap> {
    let drawn = |file: &Path| {
        let (kind, bytes) = read_picture(file)?;
        foreign::picture(&Ask { kind, size: (w, h), bytes: &bytes }, file)
    };
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("svg") => drawn(path),
        Some("png") => picture_sources(path).iter().find_map(|source| drawn(source)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_theme_installed_while_the_panel_runs_is_found() {
        let dir = crate::scratch::ScratchDir::new("icons-late-theme");
        let mut themes = IconThemes::with_bases(vec![dir.to_path_buf()]);
        assert_eq!(themes.lookup(&["late"], "app", 48, 1), None);
        let apps = dir.join("late/48x48/apps");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::write(dir.join("late/index.theme"), "[Icon Theme]\nName=late\nDirectories=48x48/apps\n[48x48/apps]\nSize=48\nType=Fixed\n").unwrap();
        std::fs::write(apps.join("app.svg"), "<svg/>").unwrap();
        assert_eq!(themes.lookup(&["late"], "app", 48, 1), Some(apps.join("app.svg")));
    }

    #[test]
    fn picture_loader_prefers_vector_then_largest_original() {
        let dir = crate::scratch::ScratchDir::new("icons-498");
        let small = dir.join("picture.png");
        let large = dir.join("picture-64.png");
        let mut red = Pixmap::new(16, 16).unwrap();
        red.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        red.save_png(&small).unwrap();
        let mut blue = Pixmap::new(64, 64).unwrap();
        blue.fill(tiny_skia::Color::from_rgba8(0, 0, 255, 255));
        blue.save_png(&large).unwrap();
        let got = load_png_scaled(&small, 32, 32).unwrap();
        assert_eq!((got.width(), got.height()), (32, 32));
        assert_eq!(got.pixel(16, 16).unwrap().blue(), 255);
        // a number that is no size makes another picture, not a size of this one
        std::fs::copy(&small, dir.join("photo-2.png")).unwrap();
        std::fs::copy(&large, dir.join("photo.png")).unwrap();
        std::fs::copy(&large, dir.join("photo-3.png")).unwrap();
        assert_eq!(picture_source(&dir.join("photo-2.png")), Some(dir.join("photo-2.png")));
        std::fs::write(dir.join("picture.svg"), b"<svg xmlns='http://www.w3.org/2000/svg' width='64' height='64'><rect width='64' height='64' fill='#00ff00'/></svg>").unwrap();
        let got = load_png_scaled(&small, 48, 48).unwrap();
        assert_eq!(got.pixel(24, 24).unwrap().green(), 255);
    }

    pub(super) fn base64(data: &[u8]) -> String {
        const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
            for i in 0..4 {
                out.push(if i <= chunk.len() { A[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
            }
        }
        out
    }

    #[test]
    fn a_broken_variant_gives_way_to_the_next_one() {
        let dir = crate::scratch::ScratchDir::new("icons-variants");
        let small = dir.join("app.png");
        let mut red = Pixmap::new(16, 16).unwrap();
        red.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        red.save_png(&small).unwrap();
        let mut blue = Pixmap::new(64, 64).unwrap();
        blue.fill(tiny_skia::Color::from_rgba8(0, 0, 255, 255));
        blue.save_png(dir.join("app-64.png")).unwrap();
        let large = std::fs::read(dir.join("app-64.png")).unwrap();
        // says 128 x 128 and has the pixels of 64 x 64
        let mut says_more = large.clone();
        says_more[16..24].copy_from_slice(&[0, 0, 0, 128, 0, 0, 0, 128]);
        std::fs::write(dir.join("app-128.png"), says_more).unwrap();
        let blue_drawn = |got: Option<Pixmap>| got.is_some_and(|p| p.pixel(16, 16).unwrap().blue() == 255);
        assert_eq!(picture_sources(&small), [dir.join("app-128.png"), dir.join("app-64.png"), small.clone()]);
        assert!(blue_drawn(icon_pixmap(&small, 32, 32)), "the largest whole one");
        std::fs::write(dir.join("app-64.png"), &large[..large.len() / 2]).unwrap();
        assert_eq!(icon_pixmap(&small, 32, 32).expect("the small one").pixel(16, 16).unwrap().red(), 255);
        std::fs::write(dir.join("app.svg"), "<svg").unwrap();
        assert!(icon_pixmap(&small, 32, 32).is_some(), "a broken SVG beside it takes nothing away");
    }

    #[test]
    fn a_pipe_is_no_picture_and_is_not_waited_for() {
        let dir = crate::scratch::ScratchDir::new("icons-pipe");
        for name in ["icon.svg", "icon.png"] {
            rustix::fs::mknodat(rustix::fs::CWD, dir.join(name), rustix::fs::FileType::Fifo, rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR, 0).unwrap();
            assert!(read_svg(&dir.join(name)).is_err());
            assert!(icon_pixmap(&dir.join(name), 16, 16).is_none());
        }
        assert!(read_svg(dir.path()).is_err(), "nor is a directory");
    }

    #[test]
    fn an_image_href_naming_a_file_is_not_read_and_embedded_data_is_drawn() {
        let dir = crate::scratch::ScratchDir::new("icons-531");
        let png = dir.join("red.png");
        let mut red = Pixmap::new(8, 8).unwrap();
        red.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        red.save_png(&png).unwrap();
        let svg = |href: &str| format!("<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' width='8' height='8'><image width='8' height='8' xlink:href='{href}'/></svg>");
        for href in [png.display().to_string(), format!("file://{}", png.display()), "red.png".to_string()] {
            let got = rasterize_svg(svg(&href).as_bytes(), 8, 8).expect("the svg itself is valid");
            assert_eq!(got.pixel(4, 4).unwrap().alpha(), 0, "{href}: a file named by the picture is not read");
            let got = rasterize_svg_fit(svg(&href).as_bytes(), (8, 8)).expect("the svg itself is valid");
            assert_eq!(got.pixel(4, 4).unwrap().alpha(), 0, "{href}: a file named by the picture is not read");
        }
        let embedded = format!("data:image/png;base64,{}", base64(&std::fs::read(&png).unwrap()));
        let got = rasterize_svg(svg(&embedded).as_bytes(), 8, 8).expect("embedded");
        assert_eq!((got.pixel(4, 4).unwrap().red(), got.pixel(4, 4).unwrap().alpha()), (255, 255), "embedded data stays drawn");
    }

    #[test]
    fn input_above_the_byte_limit_or_compressed_is_refused() {
        let svg = |len: usize| {
            let head = "<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'><rect width='8' height='8' fill='#00ff00'/><!--";
            let tail = "--></svg>";
            format!("{head}{}{tail}", "x".repeat(len - head.len() - tail.len()))
        };
        assert_eq!(SVG_MAX_BYTES, 1 << 20);
        assert!(rasterize_svg(svg(SVG_MAX_BYTES).as_bytes(), 8, 8).is_some(), "exactly the limit is read");
        assert!(rasterize_svg(svg(SVG_MAX_BYTES + 1).as_bytes(), 8, 8).is_none());
        assert!(rasterize_svg_fit(svg(SVG_MAX_BYTES + 1).as_bytes(), (8, 8)).is_none());
        let dir = crate::scratch::ScratchDir::new("icons-561");
        let big = dir.join("big.svg");
        std::fs::write(&big, svg(SVG_MAX_BYTES + 1)).unwrap();
        assert!(rasterize_svg_file(&big, 8, 8).is_none());
        assert!(read_svg(&big).is_err(), "the reader stops at the limit");
        // a gzip stream (an `.svgz` body) is not decompressed: its expanded size is not bounded by its length
        assert!(rasterize_svg(&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3], 8, 8).is_none());
    }

    #[test]
    fn size_distance_rules() {
        let fixed = Dir { path: "48x48/apps".into(), size: 48, scale: 1, kind: DirKind::Fixed, min: 48, max: 48, threshold: 2 };
        assert!(fixed.matches(48, 1));
        assert!(!fixed.matches(47, 1));
        assert_eq!(fixed.distance(40, 1), 8);
        let scalable = Dir { path: "scalable/apps".into(), size: 48, scale: 1, kind: DirKind::Scalable, min: 8, max: 512, threshold: 2 };
        assert!(scalable.matches(100, 1));
        assert_eq!(scalable.distance(600, 1), 88);
        let thr = Dir { path: "x".into(), size: 32, scale: 1, kind: DirKind::Threshold, min: 32, max: 32, threshold: 2 };
        assert!(thr.matches(34, 1) && !thr.matches(35, 1));
        assert_eq!(thr.distance(40, 1), 6);
    }

    #[test]
    fn kirigami_geometry_matches_the_references() {
        // 28.5714 logical box (px(40)/1.4): 29 x 29 at 1.0 with a 22 px icon at 3; 40 x 40 at 1.4 with 31 px at 5
        assert_eq!(kirigami_icon_geometry(40.0 / 1.4, 1.0), (29, 22, 3));
        assert_eq!(kirigami_icon_geometry(40.0 / 1.4, 1.4), (40, 31, 5));
    }

    #[test]
    fn index_parsing() {
        let (dirs, inh) = parse_index("[Icon Theme]\nName=T\nInherits=a, b\nDirectories=16x16/apps,scalable/apps\n\n[16x16/apps]\nSize=16\n\n[scalable/apps]\nSize=48\nMinSize=8\nMaxSize=512\nType=Scalable\n");
        assert_eq!(inh, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(dirs.len(), 2);
        assert_eq!(dirs[0].kind, DirKind::Threshold);
        assert_eq!(dirs[1].kind, DirKind::Scalable);
        assert_eq!(dirs[1].max, 512);
    }
}
