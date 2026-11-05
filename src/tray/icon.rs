//! Icons of tray items (step 4.1): where the file of an icon name is, and the picture at an exact device size.
//!
//! Original (`statusnotifieritemsource.cpp:330-400`, `loadIcon`): the `IconName` when it is non-empty and the icon exists, else the
//! `IconPixmap` (`imageVectorToPixmap`); `IconThemePath` is a directory added to the icon search path, with icons either in its
//! root or in app-dir layout (`hicolor/32x32/name.png`). Not translated: the `-symbolic` preference and the recolouring of
//! symbolic icons by `KIconEngine` (deviation M-4.1-3).
//!
//! The worker resolves the file (`resolve`, a few `stat`s on the worker thread); the loop rasterises at the device size
//! (`render`, through resvg / tiny-skia of `render::icons`) and caches the result per item.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

use super::{Argb, IconSet, ItemData};
use crate::render::icons::{self, IconThemes};

/// Size the theme lookup is asked for: the popup draws 32 logical px, up to 45 device px at 1.4; 48 picks the biggest bitmap or the
/// scalable file.
const LOOKUP_SIZE: i32 = 48;

thread_local! {
    static THEMES: RefCell<Option<IconThemes>> = const { RefCell::new(None) };
}

/// The theme the owner's session uses: `$SKY_ICON_THEME`, else `[Icons] Theme=` of `kdeglobals`, else Papirus-Dark (what the
/// installed `Sky-Dark-Icons` inherits). Its parents come from `index.theme`; `hicolor` is the spec's last resort.
pub fn theme_name(env: &dyn Fn(&str) -> Option<String>) -> String {
    if let Some(t) = env("SKY_ICON_THEME").filter(|t| !t.is_empty()) {
        return t;
    }
    let home = env("HOME").unwrap_or_default();
    let config = env("XDG_CONFIG_HOME").filter(|s| !s.is_empty()).unwrap_or_else(|| format!("{home}/.config"));
    let text = std::fs::read_to_string(Path::new(&config).join("kdeglobals")).unwrap_or_default();
    theme_from_kdeglobals(&text).unwrap_or_else(|| "Papirus-Dark".to_string())
}

/// `[Icons]` `Theme=` of a kdeglobals text.
pub fn theme_from_kdeglobals(text: &str) -> Option<String> {
    let mut in_icons = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_icons = line == "[Icons]";
        } else if in_icons && let Some(v) = line.strip_prefix("Theme=") {
            let v = v.trim();
            return (!v.is_empty()).then(|| v.to_string());
        }
    }
    None
}

/// The file of `name` for an item: absolute path, then the item's own theme path, then the session's icon theme.
pub fn find_file(themes: &mut IconThemes, chain: &[&str], theme_path: &str, name: &str) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    if name.starts_with('/') {
        return Path::new(name).is_file().then(|| PathBuf::from(name));
    }
    if !theme_path.is_empty()
        && let Some(f) = scan_theme_path(Path::new(theme_path), name)
    {
        return Some(f);
    }
    themes.lookup(chain, name, LOOKUP_SIZE, 1)
}

/// Icons "in the root directory of the passed path or in an appdir format" (`statusnotifieritemsource.cpp:340`): the file in the root,
/// else the best match up to three directories down (`hicolor/48x48/apps/name.png`, `icons/hicolor/scalable/apps/name.svg`).
fn scan_theme_path(root: &Path, name: &str) -> Option<PathBuf> {
    let mut best: Option<(i32, PathBuf)> = None;
    scan(root, name, 0, &mut best);
    best.map(|b| b.1)
}

fn scan(dir: &Path, name: &str, depth: u8, best: &mut Option<(i32, PathBuf)>) {
    for ext in ["svg", "png"] {
        let f = dir.join(format!("{name}.{ext}"));
        if f.is_file() {
            // an SVG scales to anything; a bitmap is ranked by the size in its directory name (`48x48`, `128`)
            let rank = if ext == "svg" { i32::MAX } else { size_in_path(dir) };
            if best.as_ref().is_none_or(|b| rank > b.0) {
                *best = Some((rank, f));
            }
        }
    }
    if depth >= 3 {
        return;
    }
    let Ok(read) = std::fs::read_dir(dir) else { return };
    let mut subs: Vec<PathBuf> = read.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.is_dir()).collect();
    subs.sort();
    for sub in subs {
        scan(&sub, name, depth + 1, best);
    }
}

fn size_in_path(dir: &Path) -> i32 {
    dir.components()
        .filter_map(|c| {
            let s = c.as_os_str().to_str()?;
            s.split('x').next().and_then(|n| n.parse::<i32>().ok())
        })
        .next_back()
        .unwrap_or(0)
}

/// Fill the `file` of the item's icons. Runs on the worker thread.
pub fn resolve(data: &mut ItemData) {
    THEMES.with(|cell| {
        let mut slot = cell.borrow_mut();
        let env = |k: &str| std::env::var(k).ok();
        let themes = slot.get_or_insert_with(|| IconThemes::from_env(env));
        let theme = theme_name(&env);
        let chain = [theme.as_str()];
        let theme_path = data.theme_path.clone();
        for set in [&mut data.icon, &mut data.attention] {
            set.file = find_file(themes, &chain, &theme_path, &set.name);
        }
    });
}

/// An item's `a(iiay)` image as a premultiplied RGBA picture.
pub fn argb_to_pixmap(a: &Argb) -> Option<Pixmap> {
    let (w, h) = (u32::try_from(a.w).ok()?, u32::try_from(a.h).ok()?);
    let mut pm = Pixmap::new(w, h)?;
    for (dst, src) in pm.data_mut().chunks_exact_mut(4).zip(a.data.chunks_exact(4)) {
        let (alpha, r, g, b) = (u32::from(src[0]), u32::from(src[1]), u32::from(src[2]), u32::from(src[3]));
        let mul = |c: u32| ((c * alpha + 127) / 255) as u8;
        dst.copy_from_slice(&[mul(r), mul(g), mul(b), src[0]]);
    }
    Some(pm)
}

/// The icon at `px` x `px` device pixels: the resolved file, else the pixmap nearest above `px` (else the biggest), else `None`.
pub fn render(set: &IconSet, px: u32) -> Option<Pixmap> {
    if px == 0 {
        return None;
    }
    if let Some(file) = &set.file
        && let Some(pm) = icons::icon_pixmap(file, px, px)
    {
        return Some(pm);
    }
    let mut sorted: Vec<&Argb> = set.pixmaps.iter().collect();
    sorted.sort_by_key(|a| a.w.max(a.h));
    let chosen = sorted.iter().find(|a| a.w.max(a.h) >= px as i32).or_else(|| sorted.last())?;
    let src = argb_to_pixmap(chosen)?;
    if src.width() == px && src.height() == px {
        return Some(src);
    }
    // keep the aspect ratio inside the square
    let scale = (px as f32 / src.width() as f32).min(px as f32 / src.height() as f32);
    let (w, h) = (src.width() as f32 * scale, src.height() as f32 * scale);
    let mut out = Pixmap::new(px, px)?;
    let t = Transform::from_row(scale, 0.0, 0.0, scale, (px as f32 - w) / 2.0, (px as f32 - h) / 2.0);
    let paint = PixmapPaint { quality: FilterQuality::Bilinear, ..PixmapPaint::default() };
    out.draw_pixmap(0, 0, src.as_ref(), &paint, t, None);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sky-tray-icon-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("tmp");
        d
    }

    #[test]
    fn kdeglobals_theme_is_read_from_the_icons_section_only() {
        let t = "[General]\nTheme=wrong\n[Icons]\nTheme=Sky-Dark-Icons\n[Other]\nTheme=x\n";
        assert_eq!(theme_from_kdeglobals(t).as_deref(), Some("Sky-Dark-Icons"));
        assert_eq!(theme_from_kdeglobals("[General]\nTheme=a\n"), None);
    }

    #[test]
    fn the_item_theme_path_finds_root_files_and_appdir_layout_and_prefers_svg_then_the_bigger_bitmap() {
        let root = tmp("scan");
        std::fs::create_dir_all(root.join("hicolor/16x16/apps")).expect("dir");
        std::fs::create_dir_all(root.join("hicolor/128x128/apps")).expect("dir");
        std::fs::write(root.join("hicolor/16x16/apps/app.png"), b"").expect("f");
        std::fs::write(root.join("hicolor/128x128/apps/app.png"), b"").expect("f");
        assert_eq!(scan_theme_path(&root, "app"), Some(root.join("hicolor/128x128/apps/app.png")));
        std::fs::write(root.join("app.svg"), b"").expect("f");
        assert_eq!(scan_theme_path(&root, "app"), Some(root.join("app.svg")), "scalable beats any bitmap");
        assert_eq!(scan_theme_path(&root, "other"), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_absolute_name_is_a_file_or_nothing() {
        let root = tmp("abs");
        let f = root.join("a.png");
        std::fs::write(&f, b"").expect("f");
        let mut themes = IconThemes::with_bases(Vec::new());
        assert_eq!(find_file(&mut themes, &["x"], "", f.to_str().expect("utf8")), Some(f));
        assert_eq!(find_file(&mut themes, &["x"], "", "/nonexistent/a.png"), None);
        assert_eq!(find_file(&mut themes, &["x"], "", ""), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn argb_is_premultiplied_and_scaled_into_a_square_keeping_the_aspect() {
        // one opaque red pixel and one half-transparent white pixel (A R G B)
        let img = Argb { w: 2, h: 1, data: vec![255, 255, 0, 0, 128, 255, 255, 255] };
        let pm = argb_to_pixmap(&img).expect("pixmap");
        assert_eq!(&pm.data()[0..4], &[255, 0, 0, 255]);
        assert_eq!(&pm.data()[4..8], &[128, 128, 128, 128], "premultiplied white at 50 %");
        let set = IconSet { name: String::new(), file: None, pixmaps: vec![img] };
        let out = render(&set, 8).expect("render");
        assert_eq!((out.width(), out.height()), (8, 8));
        // a 2 x 1 image fills 8 x 4 in the middle: the rows above and below stay transparent
        assert_eq!(out.pixel(3, 0).map(|p| p.alpha()), Some(0));
        assert!(out.pixel(1, 4).is_some_and(|p| p.alpha() > 200));
        assert_eq!(render(&IconSet::default(), 8), None);
    }

    #[test]
    fn the_nearest_bigger_pixmap_is_chosen() {
        let small = Argb { w: 2, h: 2, data: [255u8, 10, 20, 30].repeat(4) };
        let big = Argb { w: 4, h: 4, data: [255u8, 200, 100, 50].repeat(16) };
        let set = IconSet { name: String::new(), file: None, pixmaps: vec![big, small] };
        let out = render(&set, 3).expect("render");
        // 3 px wanted: the 4 px image, scaled down; red channel of the centre is the big one's 200
        assert!(out.pixel(1, 1).is_some_and(|p| p.red() > 150));
    }
}
