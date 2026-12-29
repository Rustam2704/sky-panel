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
pub fn resolve(data: &mut ItemData, icon_theme: &str) {
    THEMES.with(|cell| {
        let mut slot = cell.borrow_mut();
        let env = |k: &str| std::env::var(k).ok();
        let themes = slot.get_or_insert_with(|| IconThemes::from_env(env));
        let chain = [icon_theme];
        let theme_path = data.theme_path.clone();
        for set in [&mut data.icon, &mut data.attention, &mut data.overlay] {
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
/// A pixmap is scaled with the filter of the PNG files (`foreign::draw`), so a program's own picture is as sharp as its theme icon.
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
    let paint = PixmapPaint { quality: FilterQuality::Bicubic, ..PixmapPaint::default() };
    out.draw_pixmap(0, 0, src.as_ref(), &paint, t, None);
    Some(out)
}

/// The icon at `px` x `px` device pixels with the overlay drawn over it.
pub fn render_with_overlay(set: &IconSet, overlay: &IconSet, px: u32, dpr: f64) -> Option<Pixmap> {
    Some(with_overlay(render(set, px)?, overlay, px, dpr))
}

/// `base`, an icon of `px` x `px` device pixels, with the overlay drawn over it.
pub fn with_overlay(mut base: Pixmap, overlay: &IconSet, px: u32, dpr: f64) -> Pixmap {
    if !overlay.is_empty() {
        let (overlay_size, margin) = if overlay.file.is_some() {
            let s = if px < 32 {
                8
            } else if px <= 48 {
                16
            } else if px <= 96 {
                22
            } else if px < 256 {
                32
            } else {
                64
            };
            (s, (dpr * 0.05 * px as f64) as i32)
        } else {
            (((px as f64) * 16.0 / 48.0).round() as u32, 0)
        };
        if let Some(src) = render(overlay, overlay_size) {
            let x = base.width() as i32 - src.width() as i32 - margin;
            let y = base.height() as i32 - src.height() as i32 - margin;
            base.draw_pixmap(x, y, src.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
    }
    base
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> crate::scratch::ScratchDir {
        crate::scratch::ScratchDir::new(tag)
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

    #[test]
    fn overlay_draws_in_the_bottom_right_corner() {
        let base_img = Argb { w: 48, h: 48, data: [255u8, 0, 0, 255].repeat(48 * 48) };
        let base = IconSet { name: String::new(), file: None, pixmaps: vec![base_img] };
        let overlay_img = Argb { w: 8, h: 8, data: [255u8, 255, 0, 0].repeat(8 * 8) };
        let overlay = IconSet { name: String::new(), file: None, pixmaps: vec![overlay_img] };
        let out = render_with_overlay(&base, &overlay, 48, 1.0).expect("rendered");

        // Pixmap overlay side = round(48 * 16 / 48) = 16, placed bottom-right at (48 - 16, 48 - 16) = (32, 32).
        // Bottom-right corner (47, 47) is overlay red
        let p_br = out.pixel(47, 47).expect("pixel 47,47");
        assert_eq!((p_br.red(), p_br.green(), p_br.blue()), (255, 0, 0));

        // Top-left corner (0, 0) is base blue
        let p_tl = out.pixel(0, 0).expect("pixel 0,0");
        assert_eq!((p_tl.red(), p_tl.green(), p_tl.blue()), (0, 0, 255));

        // Outside the 16 px square: (47 - 16, 47 - 16 + 1) = (31, 32) is blue
        let p_out = out.pixel(47 - 16, 47 - 16 + 1).expect("pixel 31,32");
        assert_eq!((p_out.red(), p_out.green(), p_out.blue()), (0, 0, 255));

        // Inside the 16 px square: (47 - 16 + 1, 47 - 16 + 1) = (32, 32) is red
        let p_in = out.pixel(47 - 16 + 1, 47 - 16 + 1).expect("pixel 32,32");
        assert_eq!((p_in.red(), p_in.green(), p_in.blue()), (255, 0, 0));

        // Empty overlay leaves icon untouched
        let out_no_overlay = render_with_overlay(&base, &IconSet::default(), 48, 1.0).expect("rendered");
        let p_clean = out_no_overlay.pixel(47, 47).expect("pixel 47,47");
        assert_eq!((p_clean.red(), p_clean.green(), p_clean.blue()), (0, 0, 255));
    }
}
