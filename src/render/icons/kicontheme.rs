//! `KIconTheme` + `KIconLoader` icon lookup, translated from kiconthemes v6.31.0 (the version installed with Plasma 6.8.2:
//! `pacman -Q kiconthemes` = 6.31.0-1): which file `Kirigami.Icon { source: name }` shows for a name at a logical size and a scale.
//! This is NOT the freedesktop algorithm of `super::IconThemes::lookup` (that one stays for the dock and the tray); the differences
//! that decide which file is drawn:
//! * the extension is the OUTER loop: every directory of a theme is tried for `.png`, then for `.svgz`, then `.svg` (`KDE-Extensions`
//!   default, kicontheme.cpp:437), so a PNG of any size beats an SVG of the exact size inside one theme;
//! * the unscaled directories are searched with `size * scale` truncated to an `int` (`KIconTheme::iconPath`, :651): 22 at 1.4 asks
//!   for 30;
//! * the directory distance rules are those of `KIconThemePrivate::iconPath` (:245: `delta`/`dw`, "rather downsample than upsample");
//! * the theme chain is `KIconLoaderPrivate::initIconThemes` / `addBaseThemes` (kiconloader.cpp:434, :540: root theme, its inherited
//!   themes recursively, the Qt fallback theme, hicolor last; `hicolor` in `Inherits=` is skipped until the end);
//! * a name is also tried with its last `-word` cut off (`findMatchingIcon`, :789: `firefox-developer-edition` -> `firefox-developer`
//!   -> `firefox`) in every theme before the next theme is looked at, then through the mime generic icon (`genericIconFor`).
//!
//! Not translated (listed in 50-done-2-R2.md): `KLocalizedString::localizedFilePath` (a per-language copy of an icon file), `.mng`
//! movies, the `favicons/` overlay, icon effects (state Normal only).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// `KIconLoader::Type` of one directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Fixed,
    Scalable,
    Threshold,
}

/// `KIconThemeDir`.
#[derive(Clone, Debug)]
struct Dir {
    /// `<icnlib>/<theme>/<dir name>/`
    path: PathBuf,
    size: i32,
    scale: i32,
    kind: Kind,
    min: i32,
    max: i32,
    threshold: i32,
}

impl Dir {
    /// `KIconThemeDir::iconPath`: the file when it exists.
    fn icon_path(&self, name: &str) -> Option<PathBuf> {
        let f = self.path.join(name);
        f.exists().then_some(f)
    }
}

/// `KIconLoader::MatchType` (the two values the loader uses).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Match {
    Exact,
    Best,
}

/// The directories the Qt/KDE lookup walks: `QStandardPaths::locateAll(GenericDataLocation, "icons" / "pixmaps", LocateDirectory)`, i.e.
/// the existing `icons` and `pixmaps` folders of `$XDG_DATA_HOME` and `$XDG_DATA_DIRS` (in that order). NOT `~/.icons`: KIconTheme
/// does not read it.
#[derive(Clone, Debug, Default)]
pub struct DataDirs {
    /// the data directories themselves (application specific hicolor additions, shared-mime-info files)
    roots: Vec<PathBuf>,
    icons: Vec<PathBuf>,
    pixmaps: Vec<PathBuf>,
}

impl DataDirs {
    /// `QStandardPaths::standardLocations(GenericDataLocation)` from an environment.
    pub fn from_env(env: impl Fn(&str) -> Option<String>) -> Self {
        let home = env("HOME").unwrap_or_default();
        let data_home = env("XDG_DATA_HOME").filter(|s| !s.is_empty()).unwrap_or_else(|| format!("{home}/.local/share"));
        let data_dirs = env("XDG_DATA_DIRS").filter(|s| !s.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let mut roots = vec![PathBuf::from(data_home)];
        roots.extend(data_dirs.split(':').filter(|d| !d.is_empty()).map(PathBuf::from));
        let mut seen = HashSet::new();
        roots.retain(|d| seen.insert(d.clone()));
        let located = |sub: &str| -> Vec<PathBuf> { roots.iter().map(|d| d.join(sub)).filter(|p| p.is_dir()).collect() };
        let (icons, pixmaps) = (located("icons"), located("pixmaps"));
        Self { roots, icons, pixmaps }
    }

    /// Explicit icon base directories (tests): each holds `<theme>/index.theme`.
    pub fn with_icon_dirs(icons: Vec<PathBuf>) -> Self {
        Self { roots: Vec::new(), icons, pixmaps: Vec::new() }
    }
}

/// One theme: `KIconTheme`.
#[derive(Clone, Debug)]
struct Theme {
    internal_name: String,
    inherits: Vec<String>,
    extensions: Vec<String>,
    dirs: Vec<Dir>,
    scaled_dirs: Vec<Dir>,
}

type Sections = HashMap<String, HashMap<String, String>>;

/// The groups of an `index.theme` as `KConfig` (SimpleConfig) reads them: later keys win, `Key[locale]` entries are other keys.
fn parse_groups(text: &str) -> Sections {
    let mut out: Sections = HashMap::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            current = Some(name.to_string());
            out.entry(name.to_string()).or_default();
        } else if let (Some((k, v)), Some(g)) = (line.split_once('='), current.as_ref()) {
            out.entry(g.clone()).or_default().insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    out
}

/// `KConfigGroup::readEntry(key, QStringList)`: comma separated, `\,` escapes a comma.
fn read_list(group: &HashMap<String, String>, key: &str) -> Vec<String> {
    let Some(v) = group.get(key) else { return Vec::new() };
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = v.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&',') => {
                cur.push(',');
                chars.next();
            }
            ',' => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn read_int(group: Option<&HashMap<String, String>>, key: &str, default: i32) -> i32 {
    group.and_then(|g| g.get(key)).and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

/// `KIconThemeDir::KIconThemeDir`: `None` = not valid (the directory is skipped).
fn make_dir(path: PathBuf, group: Option<&HashMap<String, String>>) -> Option<Dir> {
    let size = read_int(group, "Size", 0);
    if size == 0 {
        return None;
    }
    let scale = read_int(group, "Scale", 1);
    let context = group.and_then(|g| g.get("Context")).map_or("", String::as_str);
    // `Context=` names KIconLoader knows are fine; the listed legacy names are skipped silently (invalid directory); the rest invalid
    const KNOWN: [&str; 11] = ["Devices", "MimeTypes", "Applications", "Actions", "Animations", "Categories", "Emblems", "Emotes", "International", "Places", "Status"];
    if !context.is_empty() && !KNOWN.contains(&context) {
        return None;
    }
    let kind = match group.and_then(|g| g.get("Type")).map_or("Threshold", String::as_str) {
        "Fixed" => Kind::Fixed,
        "Scalable" => Kind::Scalable,
        "Threshold" => Kind::Threshold,
        _ => return None,
    };
    let (min, max) = if kind == Kind::Scalable { (read_int(group, "MinSize", size), read_int(group, "MaxSize", size)) } else { (1, 50) };
    let threshold = if kind == Kind::Threshold { read_int(group, "Threshold", 2) } else { 2 };
    Some(Dir { path, size, scale, kind, min, max, threshold })
}

impl Theme {
    /// `KIconTheme::KIconTheme(name, appName)`; `None` when no `index.theme` is found (`isValid()` false).
    fn load(name: &str, app: &str, data: &DataDirs) -> Option<Theme> {
        if name.is_empty() {
            return None;
        }
        let mut theme_dirs: Vec<PathBuf> = Vec::new();
        // application specific additions to hicolor / locolor / the default theme (`defaultThemeName()` = hicolor)
        if !app.is_empty() && (name == "hicolor" || name == "locolor") {
            for d in &data.roots {
                let p = d.join(app).join("icons").join(name);
                if p.exists() {
                    theme_dirs.push(p);
                }
            }
        }
        let mut libs = data.icons.clone();
        libs.extend(data.pixmaps.iter().cloned());
        let mut index: Option<(String, &str)> = None;
        for lib in libs {
            let dir = lib.join(name);
            if !dir.is_dir() {
                continue;
            }
            theme_dirs.push(dir.clone());
            if index.is_none() {
                if let Ok(t) = std::fs::read_to_string(dir.join("index.theme")) {
                    index = Some((t, "Icon Theme"));
                } else if let Ok(t) = std::fs::read_to_string(dir.join("theme.desktop")) {
                    index = Some((t, "KDE Icon Theme"));
                }
            }
        }
        let (text, main) = index?;
        let groups = parse_groups(&text);
        let head = groups.get(main).cloned().unwrap_or_default();
        let mut inherits = read_list(&head, "Inherits");
        if name != "hicolor" {
            for i in &mut inherits {
                if i == "default" {
                    *i = "hicolor".to_string();
                }
            }
        }
        let mut extensions = read_list(&head, "KDE-Extensions");
        if extensions.is_empty() {
            extensions = [".png", ".svgz", ".svg", ".xpm"].map(String::from).to_vec();
        }
        let mut names = read_list(&head, "Directories");
        names.extend(read_list(&head, "ScaledDirectories"));
        let (mut dirs, mut scaled_dirs) = (Vec::new(), Vec::new());
        let mut added: HashSet<PathBuf> = HashSet::new();
        for dn in names {
            let group = groups.get(&dn);
            for td in &theme_dirs {
                let current = td.join(&dn);
                if !added.contains(&current) && current.exists() {
                    added.insert(current.clone());
                    if let Some(dir) = make_dir(current, group) {
                        if dir.scale > 1 {
                            scaled_dirs.push(dir);
                        } else {
                            dirs.push(dir);
                        }
                    }
                }
            }
        }
        Some(Theme { internal_name: name.to_string(), inherits, extensions, dirs, scaled_dirs })
    }

    /// `KIconThemePrivate::iconPath(dirs, name, size, scale, match)` (kicontheme.cpp:245).
    fn dir_search(dirs: &[Dir], name: &str, size: i32, scale: f64, matching: Match) -> Option<PathBuf> {
        let mut path: Option<PathBuf> = None;
        let mut delta: i32 = -i32::MAX;
        // rather downsample than upsample
        let integer_scale = scale.ceil() as i32;
        for dir in dirs {
            if dir.scale != integer_scale {
                continue;
            }
            let mut dw = i32::MAX;
            if matching == Match::Exact {
                if dir.kind == Kind::Fixed && dir.size != size {
                    continue;
                }
                if dir.kind == Kind::Scalable && (size < dir.min || size > dir.max) {
                    continue;
                }
                if dir.kind == Kind::Threshold && (dir.size - size).abs() > dir.threshold {
                    continue;
                }
            } else {
                // dw < 0: scaling up is needed; only done when no larger icon is available
                match dir.kind {
                    Kind::Fixed => dw = dir.size - size,
                    Kind::Scalable => {
                        dw = if size < dir.min {
                            dir.min - size
                        } else if size > dir.max {
                            dir.max - size
                        } else {
                            0
                        };
                    }
                    Kind::Threshold => {
                        dw = if size < dir.size - dir.threshold {
                            dir.size - dir.threshold - size
                        } else if size > dir.size + dir.threshold {
                            dir.size + dir.threshold - size
                        } else {
                            0
                        };
                    }
                }
                if dw.abs() >= delta.abs() && (dw < 0 || delta > 0) {
                    continue;
                }
            }
            let Some(temp) = dir.icon_path(name) else { continue };
            path = Some(temp);
            if matching == Match::Exact {
                return path;
            }
            delta = dw;
            if delta == 0 {
                return path;
            }
        }
        path
    }

    /// `KIconTheme::iconPath(name, size, match, scale)` (kicontheme.cpp:651).
    fn icon_path(&self, name: &str, size: i32, matching: Match, scale: f64) -> Option<PathBuf> {
        // first look for a scaled image at exactly the requested size
        Self::dir_search(&self.scaled_dirs, name, size, scale, Match::Exact)
            // then an unscaled one, requested at the larger size so it does not become blurry (`size * scale` converted to int)
            .or_else(|| Self::dir_search(&self.dirs, name, (f64::from(size) * scale) as i32, 1.0, matching))
    }

    /// `KIconTheme::iconPathByName`: the extensions are the outer loop.
    fn icon_path_by_name(&self, name: &str, size: i32, matching: Match, scale: f64) -> Option<PathBuf> {
        self.extensions.iter().find_map(|ext| self.icon_path(&format!("{name}{ext}"), size, matching, scale))
    }
}

/// `KIconLoader`: the theme chain (`links`) of one loader.
#[derive(Debug)]
pub struct KIconLoader {
    links: Vec<Theme>,
    generic: GenericIcons,
}

impl KIconLoader {
    /// Launcher-only lookup at the number of pixels actually painted. A vector wins; raster files
    /// must have enough real pixels in both dimensions, and the closest larger one wins.
    pub fn launcher_file(&self, name: &str, pixels: i32) -> Option<PathBuf> {
        if name.starts_with('/') {
            let path = PathBuf::from(name);
            return sharp_source(&path, pixels).then_some(path);
        }
        let name = remove_extension(name);
        let mut candidates = vec![name.to_string()];
        if let Some(generic) = self.generic.of(name) {
            candidates.push(generic.to_string());
        }
        let mut shorter = name;
        while let Some((prefix, _)) = shorter.rsplit_once('-') {
            candidates.push(prefix.to_string());
            shorter = prefix;
        }
        candidates.push("unknown".to_string());
        for candidate in candidates {
            // Icon themes can ship different artwork for 16, 22, 32 and 48 px SVGs.
            // Pick the nearest nominal size that does not need enlargement, then render
            // the vector at the exact device size. Keep theme precedence intact.
            for theme in &self.links {
                let mut best: Option<((bool, i32, bool), PathBuf)> = None;
                for dir in theme.dirs.iter().chain(&theme.scaled_dirs) {
                    let path = dir.path.join(format!("{candidate}.svg"));
                    if path.is_file() {
                        let nominal = dir.size.saturating_mul(dir.scale);
                        let key = (nominal < pixels, (nominal - pixels).abs(), dir.scale > 1);
                        if best.as_ref().is_none_or(|(previous, _)| key < *previous) {
                            best = Some((key, path));
                        }
                    }
                }
                if let Some((_, path)) = best {
                    return Some(path);
                }
            }
            for theme in &self.links {
                let mut best: Option<(i32, PathBuf)> = None;
                for dir in theme.dirs.iter().chain(&theme.scaled_dirs) {
                    let path = dir.path.join(format!("{candidate}.png"));
                    if !path.is_file() {
                        continue;
                    }
                    let Some(size) = png_smaller_dimension(&path) else { continue };
                    if size < pixels {
                        continue;
                    }
                    if best.as_ref().is_none_or(|(previous, _)| size < *previous) {
                        best = Some((size, path));
                    }
                }
                if let Some((_, path)) = best {
                    return Some(path);
                }
            }
        }
        None
    }

    /// `KIconLoader::global()` of an application called `app` (`plasmashell`) whose current theme is `current` (`KIconTheme::current()`:
    /// `kdeglobals [Icons] Theme=` through the platform theme, else `breeze`) and whose Qt fallback theme is `fallback_theme`
    /// (plasma-integration answers `hicolor`).
    pub fn new(current: &str, app: &str, fallback_theme: &str, data: &DataDirs) -> Self {
        let mut links = Vec::new();
        let mut in_tree: Vec<String> = Vec::new();
        let root = Theme::load(current, app, data).or_else(|| Theme::load("hicolor", app, data));
        if let Some(root) = root {
            in_tree.push(root.internal_name.clone());
            let node = root.clone();
            links.push(root);
            // addBaseThemes
            add_inherited(&node, app, data, &mut links, &mut in_tree);
            if !fallback_theme.is_empty() {
                add_by_name(fallback_theme, app, data, &mut links, &mut in_tree);
            }
            add_by_name("hicolor", app, data, &mut links, &mut in_tree);
        }
        Self { links, generic: GenericIcons::load(data) }
    }

    /// The names of the themes in lookup order (tests, diagnostics).
    pub fn chain(&self) -> Vec<&str> {
        self.links.iter().map(|t| t.internal_name.as_str()).collect()
    }

    /// `KIconLoaderPrivate::findMatchingIconWithGenericFallbacks` (kiconloader.cpp:775).
    pub fn find_with_generic_fallbacks(&self, name: &str, size: i32, scale: f64) -> Option<PathBuf> {
        self.find_matching(name, size, scale).or_else(|| {
            let generic = self.generic.of(name)?;
            self.find_matching(generic, size, scale)
        })
    }

    /// `KIconLoaderPrivate::findMatchingIcon` (kiconloader.cpp:789).
    pub fn find_matching(&self, name: &str, size: i32, scale: f64) -> Option<PathBuf> {
        let mut generic_fallback = name.ends_with("-x-generic");
        let is_symbolic = name.ends_with("-symbolic");
        const MEDIA: [&str; 11] = ["text", "application", "image", "audio", "inode", "video", "message", "model", "multipart", "x-content", "x-epoc"];
        for node in &self.links {
            let mut current = name.to_string();
            while !current.is_empty() {
                if let Some(p) = node.icon_path_by_name(&current, size, Match::Best, scale) {
                    return Some(p);
                }
                if generic_fallback {
                    // the base name was tested already
                    break;
                }
                // a symbolic icon keeps its suffix: `a-b-symbolic` -> `a-symbolic`, non-symbolic `a-b` tried first
                if is_symbolic {
                    if let Some(b) = current.strip_suffix("-symbolic") {
                        current = b.to_string();
                    }
                    if let Some(p) = node.icon_path_by_name(&current, size, Match::Best, scale) {
                        return Some(p);
                    }
                }
                match current.rfind('-') {
                    Some(r) if r > 1 => {
                        current.truncate(r);
                        if current.ends_with("-x") {
                            current.truncate(current.len() - 2);
                        }
                        if is_symbolic {
                            current.push_str("-symbolic");
                        }
                    }
                    _ => {
                        // update-mime-database.c: a bare media type gets `-x-generic`
                        if MEDIA.contains(&current.as_str()) {
                            current.push_str("-x-generic");
                            generic_fallback = true;
                        } else {
                            break;
                        }
                    }
                }
            }
        }
        None
    }

    /// The file `KIconLoader::loadScaledIcon(name, Desktop, scale, QSize(size, size), ...)` loads (kiconloader.cpp:1069) and whether it is
    /// the `unknown` icon (`canReturnNull` false): `None` only when not even `unknown` exists. An absolute path is the file itself.
    pub fn icon_file(&self, name: &str, size: i32, scale: f64) -> Option<(PathBuf, bool)> {
        if name.is_empty() {
            return None;
        }
        if name.starts_with('/') {
            return Some((PathBuf::from(name), false));
        }
        let name = remove_extension(name);
        if let Some(p) = self.find_with_generic_fallbacks(name, size, scale) {
            return Some((p, false));
        }
        // `iconPath(name, User, ...)`: a plain file in the icon search paths (`<datadir>/icons/<name>.svg|.svgz|.png|.xpm`)
        self.find_matching("unknown", size, scale).map(|p| (p, true))
    }

    /// `KIconLoader::hasIcon` (`preferredIconPath`: the Desktop group size 32 at scale 1).
    pub fn has_icon(&self, name: &str) -> bool {
        name.starts_with('/') || self.find_with_generic_fallbacks(remove_extension(name), 32, 1.0).is_some()
    }
}

fn sharp_source(path: &std::path::Path, pixels: i32) -> bool {
    match path.extension().and_then(|e| e.to_str()) {
        Some("svg") => path.is_file(),
        Some("png") => png_smaller_dimension(path).is_some_and(|n| n >= pixels),
        _ => false,
    }
}

fn png_smaller_dimension(path: &std::path::Path) -> Option<i32> {
    use std::io::Read;
    let mut header = [0u8; 24];
    super::open_file(path).ok()?.read_exact(&mut header).ok()?;
    if &header[..8] != b"\x89PNG\r\n\x1a\n" || &header[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(header[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(header[20..24].try_into().ok()?);
    i32::try_from(width.min(height)).ok()
}

fn remove_extension(name: &str) -> &str {
    for ext in [".png", ".xpm", ".svg"] {
        if let Some(b) = name.strip_suffix(ext) {
            return b;
        }
    }
    name.strip_suffix(".svgz").unwrap_or(name)
}

fn add_inherited(node: &Theme, app: &str, data: &DataDirs, links: &mut Vec<Theme>, in_tree: &mut Vec<String>) {
    for t in &node.inherits {
        // hicolor must be the very last of all inherited themes: added at the end of addBaseThemes
        if t == "hicolor" {
            continue;
        }
        add_by_name(t, app, data, links, in_tree);
    }
}

fn add_by_name(name: &str, app: &str, data: &DataDirs, links: &mut Vec<Theme>, in_tree: &mut Vec<String>) {
    let key = format!("{name}{app}");
    if in_tree.contains(&key) {
        return;
    }
    let Some(theme) = Theme::load(name, app, data) else { return };
    in_tree.push(key);
    let node = theme.clone();
    links.push(theme);
    add_inherited(&node, app, data, links, in_tree);
}

/// `KIconLoaderGlobalData::genericIconFor`: for every mime type its icon name -> its generic icon name (`QMimeType::iconName()` /
/// `genericIconName()` from shared-mime-info's `types`, `icons` and `generic-icons` files).
#[derive(Debug, Default)]
struct GenericIcons {
    map: HashMap<String, String>,
}

impl GenericIcons {
    fn load(data: &DataDirs) -> Self {
        let read = |file: &str| -> Vec<String> {
            let mut out = Vec::new();
            for d in &data.roots {
                if let Ok(t) = std::fs::read_to_string(d.join("mime").join(file)) {
                    out.extend(t.lines().map(str::to_string));
                }
            }
            out
        };
        let pairs = |lines: Vec<String>| -> HashMap<String, String> {
            let mut m = HashMap::new();
            for l in lines {
                if let Some((k, v)) = l.split_once(':') {
                    m.entry(k.trim().to_string()).or_insert_with(|| v.trim().to_string());
                }
            }
            m
        };
        let icons = pairs(read("icons"));
        let generics = pairs(read("generic-icons"));
        let mut map = HashMap::new();
        for mime in read("types") {
            let mime = mime.trim();
            if mime.is_empty() {
                continue;
            }
            let icon = icons.get(mime).cloned().unwrap_or_else(|| mime.replace('/', "-"));
            let generic = generics.get(mime).cloned().unwrap_or_else(|| format!("{}-x-generic", mime.split('/').next().unwrap_or(mime)));
            map.insert(icon, generic);
        }
        Self { map }
    }

    fn of(&self, icon: &str) -> Option<&str> {
        self.map.get(icon).map(String::as_str).filter(|s| !s.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_png_keeps_theme_precedence_over_closer_size() {
        let tmp = crate::scratch::ScratchDir::new("kicontheme-595");
        let mut links = Vec::new();
        for (name, size) in [("first", 48u32), ("second", 32u32)] {
            let path = tmp.join(name);
            std::fs::create_dir_all(&path).expect("mkdir");
            let mut header = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            header.extend_from_slice(&size.to_be_bytes());
            header.extend_from_slice(&size.to_be_bytes());
            std::fs::write(path.join("test.png"), header).expect("png header");
            links.push(Theme { internal_name: name.into(), inherits: vec![], extensions: vec![], dirs: vec![Dir { path, ..fixed(size as i32) }], scaled_dirs: vec![] });
        }
        let loader = KIconLoader { links, generic: GenericIcons::default() };
        assert!(loader.launcher_file("test", 24).expect("png").ends_with("first/test.png"));
    }

    #[test]
    fn a_pipe_named_like_a_png_is_an_error_at_once() {
        use std::os::unix::ffi::OsStrExt as _;
        let tmp = crate::scratch::ScratchDir::new("kicontheme-pipe");
        let path = tmp.join("pipe.png");
        let name = std::ffi::CString::new(path.as_os_str().as_bytes()).expect("a path without zeros");
        // SAFETY: `name` is a C string that lives over the call.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let (done, waited) = std::sync::mpsc::channel();
        // nobody writes to the pipe: whoever opens it to wait stays there
        std::thread::spawn(move || {
            let loader = KIconLoader { links: Vec::new(), generic: GenericIcons::default() };
            let view = crate::render::vector::gpu::View::Uniform(1.0);
            let icon = path.display().to_string();
            let drawn = super::super::kirigami::draw_launcher_icon(&loader, &icon, (22.0, 22.0), (0.0, 0.0), 1.0, &view);
            // the panel's own icons take the name as it is, without a look into the file: the read of its bytes meets the pipe
            let read = super::super::kirigami::draw_icon(&loader, &icon, (22.0, 22.0), (0.0, 0.0), 1.0, &view);
            done.send((drawn.map(|_| ()), read.map(|_| ()), png_smaller_dimension(&path), sharp_source(&path, 1))).expect("sent");
        });
        let (drawn, read, smaller, sharp) = waited.recv_timeout(std::time::Duration::from_secs(5)).expect("no waiting on the pipe");
        assert!(drawn.is_err(), "the launcher");
        let error = read.expect_err("no picture");
        assert!(error.contains("not a regular file"), "{error}");
        assert_eq!((smaller, sharp), (None, false));
    }

    fn fixed(size: i32) -> Dir {
        Dir { path: PathBuf::from(format!("/t/{size}x{size}/apps")), size, scale: 1, kind: Kind::Fixed, min: size, max: size, threshold: 2 }
    }

    #[test]
    fn list_reading_follows_kconfig() {
        let g = parse_groups("[Icon Theme]\nDirectories=a/b,c,d\\,e\nName[ru]=x\nName=y\n");
        let h = &g["Icon Theme"];
        assert_eq!(read_list(h, "Directories"), vec!["a/b".to_string(), "c".to_string(), "d,e".to_string()]);
        assert_eq!(h["Name"], "y");
    }

    #[test]
    fn invalid_directories_are_skipped() {
        let g = parse_groups("[a]\nSize=0\n[b]\nSize=16\nContext=Legacy\n[c]\nSize=16\nType=Bogus\n[d]\nSize=16\nContext=Applications\nType=Scalable\nMinSize=8\nMaxSize=256\n");
        assert!(make_dir(PathBuf::new(), g.get("a")).is_none());
        assert!(make_dir(PathBuf::new(), g.get("b")).is_none());
        assert!(make_dir(PathBuf::new(), g.get("c")).is_none());
        let d = make_dir(PathBuf::new(), g.get("d")).expect("valid");
        assert_eq!((d.kind, d.min, d.max), (Kind::Scalable, 8, 256));
        // Type defaults to Threshold (2); a missing group is a dir with Size 0
        assert!(make_dir(PathBuf::new(), None).is_none());
    }

    #[test]
    fn best_match_prefers_the_exact_directory_then_downsampling() {
        // files do not exist: icon_path() is the only filesystem touch, so build a real tree
        let tmp = crate::scratch::ScratchDir::new("kicontheme-639");
        let mut dirs = Vec::new();
        for s in [16, 22, 32, 48] {
            let d = fixed(s);
            let real = tmp.join(format!("{s}x{s}/apps"));
            std::fs::create_dir_all(&real).expect("mkdir");
            std::fs::write(real.join("x.svg"), b"<svg/>").expect("write");
            dirs.push(Dir { path: real, ..d });
        }
        let want = |size: i32, scale: f64| Theme::dir_search(&dirs, "x.svg", (f64::from(size) * scale) as i32, 1.0, Match::Best).map(|p| p.parent().and_then(|p| p.parent()).and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        assert_eq!(want(22, 1.0).as_deref(), Some("22x22"), "exact");
        // 22 * 1.4 = 30.8 truncated to 30: 32 is closest above (dw = 2), 22 below (dw = -8): the larger one wins
        assert_eq!(want(22, 1.4).as_deref(), Some("32x32"));
        assert_eq!(want(40, 1.0).as_deref(), Some("48x48"), "rather downsample than upsample");
        assert_eq!(want(100, 1.0).as_deref(), Some("48x48"), "only smaller ones: the largest");
    }

    #[test]
    fn name_truncation_runs_inside_each_theme() {
        let tmp = crate::scratch::ScratchDir::new("kicontheme-659");
        let icons = tmp.join("icons");
        for (theme, inherits, file) in [("A", "B", "firefox.svg"), ("B", "", "firefox-developer-edition.svg")] {
            let root = icons.join(theme);
            std::fs::create_dir_all(root.join("s")).expect("mkdir");
            std::fs::write(root.join("index.theme"), format!("[Icon Theme]\nInherits={inherits}\nDirectories=s\n[s]\nSize=48\nType=Scalable\nMinSize=8\nMaxSize=512\n")).expect("index");
            std::fs::write(root.join("s").join(file), b"<svg/>").expect("file");
        }
        let loader = KIconLoader::new("A", "app", "", &DataDirs::with_icon_dirs(vec![icons.clone()]));
        assert_eq!(loader.chain(), vec!["A", "B"]);
        // theme A has `firefox`, theme B has the exact name: A wins because the truncated name is tried in A before B is looked at
        let p = loader.find_matching("firefox-developer-edition", 22, 1.0).expect("found");
        assert!(p.ends_with("A/s/firefox.svg"), "{}", p.display());
    }
}
