//! `Kirigami.Icon { source: <name> }` as plasmashell draws it (kirigami v6.31.0 `primitives/icon.cpp`, the installed version; qtbase
//! v6.12.0 `QIcon`; kiconthemes v6.31.0 `KIconEngine` / `KIconLoader`):
//!
//! 1. the file: `KIconLoader` lookup at the ROUNDED logical size (`Units.iconSizes.roundedIconSize(min(width, height))`, an `int`
//!    parameter: 28.57 -> 28 -> 22) and the window's scale (`kicontheme.rs`);
//! 2. the pixmap: `QIcon::pixmap(QSize(22, 22), dpr)` -> `KIconEngine::createPixmap` -> `KIconLoader::loadScaledIcon` ->
//!    `QImageReader` with `setScaledSize(finalSize)`, `finalSize` = the document's default size scaled KEEPING THE ASPECT RATIO into
//!    `QSize(22, 22) * dpr` (each side `qRound`ed: 22 at 1.4 -> 31); an SVG goes through the 2.R `QSvgIOHandler` port; non-square
//!    pixmaps are centred in the transparent square with a smooth bilinear draw as `KIconEngine::createPixmap` does;
//! 3. the node: Kirigami draws its own scene graph node, not a Qt `Image`: `updatePaintedGeometry` gives the painted size
//!    (`round(roundedIconSize * dpr) / dpr`, square for a square icon), `calculateNodeRect` centres it in the item
//!    (`(width - painted) / 2`), `ShaderNode::update` writes the four vertices as `float`, the texture is filtered `Linear`
//!    (`shadernode.cpp:setTexture`), the fragment is `texture * qt_Opacity` (`icon.frag`: highlight 0, desaturate 0, no mask);
//! 4. THE VERTEX SHADER SNAPS (`icon.vert`): `pixel = ndc * viewport_half + viewport_half + 0.0001; round(pixel)`, so the quad's corners
//!    are whole device pixels and the texture (31 x 31 at 1.4) lands on a whole-pixel rectangle: a 1:1 copy when the snapped rectangle is
//!    as large as the texture, else a bilinear resample. The ancestors' translations are narrowed to `float` and summed like the Qt
//!    Quick `Image` of `render::vector::gpu` (P64).

use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

use super::foreign::{self, Ask, Kind};
use super::kicontheme::KIconLoader;
use super::{pngdec, qpng};
use crate::log;
use crate::render::vector::color::q_round;
use crate::render::vector::gpu::View;
use crate::render::vector::image::to_pixmap;
use crate::render::vector::svg::SvgDocument;

/// `Kirigami::Platform::IconSizes::roundedIconSize(int)` (platform/units.cpp:297).
fn rounded_icon_size(size: i32) -> i32 {
    match size {
        s if s < 16 => s,
        s if s < 22 => 16,
        s if s < 32 => 22,
        s if s < 48 => 32,
        s if s < 64 => 48,
        s => s,
    }
}

/// `QSize::scale(wanted, Qt::KeepAspectRatio)` (qsize.cpp: integer arithmetic).
fn scale_keep_aspect(size: (i32, i32), wanted: (i32, i32)) -> (i32, i32) {
    let (wd, ht) = (i64::from(size.0), i64::from(size.1));
    if wd == 0 || ht == 0 {
        return size;
    }
    let rw = i64::from(wanted.1) * wd / ht;
    if rw <= i64::from(wanted.0) { (rw.max(1) as i32, wanted.1) } else { (wanted.0, (i64::from(wanted.0) * ht / wd).max(1) as i32) }
}

/// The device rectangle `(x0, y0, x1, y1)` (exclusive end) a quad covers.
pub type DeviceRect = (i32, i32, i32, i32);

/// What `Icon::findIcon` + `iconPixmap` make: the icon image the texture is made from, premultiplied RGBA8.
///
/// # Errors
/// The icon file is of a kind the port does not translate (the message names it): never a different picture.
pub fn icon_image(loader: &KIconLoader, name: &str, size: (f64, f64), dpr: f64) -> Result<Pixmap, String> {
    icon_image_mode(loader, name, size, dpr, false)
}

fn icon_image_mode(loader: &KIconLoader, name: &str, size: (f64, f64), dpr: f64, launcher: bool) -> Result<Pixmap, String> {
    // `iconSizeHint()` -> `QIcon::actualSize`: with an application dpr above 1 `actualSize(size * dpr) / pixmapDevicePixelRatio`, which
    // returns the requested size back for a size the engine accepts unchanged (KIconEngine::actualSize is the default: the size itself)
    let hint = rounded_icon_size(size.0.min(size.1) as i32);
    let logical = if dpr > 1.0 {
        let target = q_round(f64::from(hint) * dpr);
        q_round(f64::from(target) / dpr)
    } else {
        hint
    };
    let scale = dpr.max(1.0);
    let wanted = (q_round(f64::from(logical) * scale), q_round(f64::from(logical) * scale));
    let path = if launcher {
        loader.launcher_file(name, wanted.0)
    } else {
        loader.icon_file(name, logical, scale).map(|(path, _)| path)
    };
    let Some(path) = path else { return Err(format!("no suitable icon {name:?} in the theme chain")) };
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("svg") => {
            let data = super::read_svg(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            if launcher {
                // a program's icon is a foreign file: resvg draws it, as in the dock and the tray (owner 12.11). The own translation of
                // Qt's SVG renderer below refuses what Qt does not model (gradients of Firefox, `<style>` of Papirus, Dolphin's blend
                // modes) and stays for the panel's own pictures only.
                let size = (wanted.0.max(1) as u32, wanted.1.max(1) as u32);
                let pm = foreign::picture(&Ask { kind: Kind::SvgFit, size, bytes: &data }, &path)
                    .ok_or_else(|| format!("{}: resvg cannot draw the file", path.display()))?;
                return centre_in_square(pm, wanted);
            }
            let doc = SvgDocument::parse(&data).map_err(|e| format!("{}: {e}", path.display()))?;
            let default = doc.size();
            // `finalSize.isNull()` (no usable default size): nothing to scale, `wantedSize`
            let final_size = if default.0 <= 0 || default.1 <= 0 { wanted } else { scale_keep_aspect(default, wanted) };
            let (img, unsupported) = doc.render_scaled(final_size.0, final_size.1);
            if !unsupported.is_empty() {
                return Err(format!("{}: unsupported Qt behaviour: {}", path.display(), unsupported.join(", ")));
            }
            let pm = to_pixmap(&img).ok_or_else(|| "empty icon".to_string())?;
            centre_in_square(pm, wanted)
        }
        Some("png") => {
            // an icon file is kilobytes; a wrong path can name anything
            let data = super::read_limited(&path, foreign::PNG_MAX_BYTES).map_err(|e| format!("{}: {e}", path.display()))?;
            let size = (wanted.0.max(1) as u32, wanted.1.max(1) as u32);
            let pix = foreign::picture(&Ask { kind: Kind::PngFit, size, bytes: &data }, &path)
                .ok_or_else(|| format!("{}: not a PNG that can be drawn", path.display()))?;
            centre_in_square(pix, wanted)
        }
        _ => Err(format!("{}: only SVG and PNG icon files are translated", path.display())),
    }
}

/// A PNG file's picture at the size `KIconEngine` asks `QImageReader` for: the file's size scaled keeping the aspect into `wanted`.
pub(super) fn png_fit(data: &[u8], wanted: (u32, u32)) -> Option<Pixmap> {
    // a header over the limits is refused before any decoder sees the file
    foreign::png_head(data)?;
    let wanted = (i32::try_from(wanted.0).ok()?, i32::try_from(wanted.1).ok()?);
    let png = pngdec::decode(data).ok()?;
    // `qpng` is `QPngHandler` without a scaled size followed by `QImage::scaled(Smooth)` and `QPixmap::fromImage`
    let final_size = scale_keep_aspect((png.width, png.height), wanted);
    match qpng::read_scaled(png.width, png.height, png.has_alpha, &png.rgba, final_size) {
        Ok(read) => qpng_pixmap(&read).ok(),
        Err(why) => {
            // Qt's scaler is only modelled exactly for the SSE4.1 + AVX2 code paths (other CPUs run other code): scale keeping
            // aspect into wanted with bilinear draw_pixmap. Not byte-equal to Qt, never nothing.
            log::warn("icon-png-approximate", &[("reason", &why)]);
            scale_to_fit(premultiplied_pixmap(&png).ok()?, wanted).ok()
        }
    }
}

/// `read_scaled`'s `0xAARRGGBB` pixels as a pixmap (premultiplied RGBA bytes).
fn qpng_pixmap(read: &qpng::Png) -> Result<Pixmap, String> {
    let mut pm = Pixmap::new(read.width.max(1) as u32, read.height.max(1) as u32).ok_or("empty icon")?;
    for (dst, &p) in pm.data_mut().as_chunks_mut::<4>().0.iter_mut().zip(&read.data) {
        *dst = [(p >> 16) as u8, (p >> 8) as u8, p as u8, (p >> 24) as u8];
    }
    Ok(pm)
}

/// The decoded file at its own size as a premultiplied pixmap (the fallback when `qpng` cannot model this CPU).
fn premultiplied_pixmap(png: &pngdec::Decoded) -> Result<Pixmap, String> {
    let mut pm = Pixmap::new(png.width.max(1) as u32, png.height.max(1) as u32).ok_or("empty icon")?;
    for (dst, src) in pm.data_mut().as_chunks_mut::<4>().0.iter_mut().zip(png.rgba.as_chunks::<4>().0) {
        let a = if png.has_alpha { u32::from(src[3]) } else { 255 };
        let m = |c: u8| ((u32::from(c) * a + 127) / 255) as u8;
        *dst = [m(src[0]), m(src[1]), m(src[2]), a as u8];
    }
    Ok(pm)
}

/// Centres `pix` inside a transparent `wanted` square, matching `KIconEngine::createPixmap`
/// (kiconthemes `kiconengine.cpp`):
/// ```text
/// QPixmap pix2(logicalSize * scale); pix2.fill(transparent);
/// painter.setRenderHint(SmoothPixmapTransform);
/// targetSize = pix.size().scaled(logicalSize, KeepAspectRatio);        // logical units
/// targetRect = QRectF({0,0}, targetSize); targetRect.moveCenter(QRectF(pix2.rect()).center() / scale);
/// painter.drawPixmap(targetRect, pix, pix.rect());
/// ```
fn centre_in_square(pix: Pixmap, wanted: (i32, i32)) -> Result<Pixmap, String> {
    if pix.width() as i32 == wanted.0 && pix.height() as i32 == wanted.1 {
        return Ok(pix);
    }
    let mut out = Pixmap::new(wanted.0.max(1) as u32, wanted.1.max(1) as u32).ok_or_else(|| "empty icon".to_string())?;
    let dx = (wanted.0 as f32 - pix.width() as f32) / 2.0;
    let dy = (wanted.1 as f32 - pix.height() as f32) / 2.0;
    let paint = PixmapPaint { quality: FilterQuality::Bilinear, ..Default::default() };
    out.draw_pixmap(0, 0, pix.as_ref(), &paint, Transform::from_translate(dx, dy), None);
    Ok(out)
}

/// Scales `pix` keeping aspect ratio into `wanted` with a bilinear `draw_pixmap` using `Transform::from_scale`.
fn scale_to_fit(pix: Pixmap, wanted: (i32, i32)) -> Result<Pixmap, String> {
    let final_size = scale_keep_aspect((pix.width() as i32, pix.height() as i32), wanted);
    if (pix.width() as i32, pix.height() as i32) == final_size {
        return Ok(pix);
    }
    let mut out = Pixmap::new(final_size.0.max(1) as u32, final_size.1.max(1) as u32).ok_or_else(|| "empty icon".to_string())?;
    let sx = final_size.0 as f32 / pix.width() as f32;
    let sy = final_size.1 as f32 / pix.height() as f32;
    let paint = PixmapPaint { quality: FilterQuality::Bilinear, ..Default::default() };
    out.draw_pixmap(0, 0, pix.as_ref(), &paint, Transform::from_scale(sx, sy), None);
    Ok(out)
}

/// `x` of a vertex of the quad in window pixels: the vertex shader of `icon.vert` for one coordinate. `origin` is the node's translation
/// and `local` the vertex coordinate in the item (both logical px, narrowed to float), `logical`/`device` the window's size on this axis.
/// `flip` for the y axis (the projection is `ortho(0, W, H, 0)`, the framebuffer's rows count from the bottom).
fn vertex(origin: f64, local: f64, logical: f64, device: f64, flip: bool) -> i32 {
    let (tx, v) = (origin as f32, local as f32);
    let (scale, offset) = if flip { (-2.0f32 / logical as f32, 1.0f32) } else { (2.0f32 / logical as f32, -1.0f32) };
    // qt_Matrix = projection * modelview (float): [3][n] = scale * translation + offset; the shader multiplies the vertex in
    let ndc = scale * v + (scale * tx + offset);
    let half = (device as f32) * 0.5;
    let pixel = ndc * half + half + 0.0001;
    let snapped = pixel.round() as i32;
    if flip { device as i32 - snapped } else { snapped }
}

/// The snapped quad `(x0, y0, x1, y1)` of the icon node: `origin` is the translation of the Icon item's node, `rect` the node rectangle
/// inside the item (`calculateNodeRect`), `view` the window.
#[must_use]
pub fn snapped_quad(origin: (f64, f64), rect: (f64, f64, f64, f64), view: &View) -> DeviceRect {
    match *view {
        View::Uniform(dpr) => {
            let s = |v: f64| (v * dpr + 0.0001).round() as i32;
            (s(origin.0 + rect.0), s(origin.1 + rect.1), s(origin.0 + rect.0 + rect.2), s(origin.1 + rect.1 + rect.3))
        }
        View::Window { logical, device } => (
            vertex(origin.0, rect.0, logical.0, f64::from(device.0), false),
            vertex(origin.1, rect.1, logical.1, f64::from(device.1), true),
            vertex(origin.0, rect.0 + rect.2, logical.0, f64::from(device.0), false),
            vertex(origin.1, rect.1 + rect.3, logical.1, f64::from(device.1), true),
        ),
    }
}

/// The texture sampled over the quad `(x0, y0, x1, y1)` (whole device pixels): the coordinate of a pixel is `(centre - corner) /
/// extent * texture size`, `Linear` blends the 2 x 2 texels around `coordinate - 0.5` (edge clamped, 8-bit weights: the GPU sampler, see
/// `render::vector::gpu::draw_texture`).
fn sample(tex: &Pixmap, quad: (i32, i32, i32, i32)) -> Option<Pixmap> {
    let (x0, y0, x1, y1) = quad;
    let (w, h) = ((x1 - x0).max(0) as u32, (y1 - y0).max(0) as u32);
    let mut out = Pixmap::new(w.max(1), h.max(1))?;
    if w == 0 || h == 0 {
        return None;
    }
    let (tw, th) = (tex.width() as usize, tex.height() as usize);
    let texel = |x: usize, y: usize| -> [f64; 4] {
        let p = &tex.data()[(y * tw + x) * 4..(y * tw + x) * 4 + 4];
        [f64::from(p[0]), f64::from(p[1]), f64::from(p[2]), f64::from(p[3])]
    };
    for py in 0..h as usize {
        let v = (py as f64 + 0.5) / f64::from(h) * th as f64;
        for px in 0..w as usize {
            let u = (px as f64 + 0.5) / f64::from(w) * tw as f64;
            let (cu, cv) = (u - 0.5, v - 0.5);
            let (iu, iv) = (cu.floor(), cv.floor());
            let (fu, fv) = (((cu - iu) * 256.0 + 0.5).floor() / 256.0, ((cv - iv) * 256.0 + 0.5).floor() / 256.0);
            let at = |i: f64, n: usize| (i.max(0.0) as usize).min(n - 1);
            let (xa, xb, ya, yb) = (at(iu, tw), at(iu + 1.0, tw), at(iv, th), at(iv + 1.0, th));
            let (t00, t10, t01, t11) = (texel(xa, ya), texel(xb, ya), texel(xa, yb), texel(xb, yb));
            let i = (py * w as usize + px) * 4;
            for c in 0..4 {
                let top = t00[c] * (1.0 - fu) + t10[c] * fu;
                let bot = t01[c] * (1.0 - fu) + t11[c] * fu;
                out.data_mut()[i + c] = (top * (1.0 - fv) + bot * fv).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Some(out)
}

/// The picture of a `Kirigami.Icon` of `item` size (logical px) whose node sits at `origin`, on the window `view` at `dpr`: the covered
/// device rectangle `(x0, y0, x1, y1)` and its premultiplied pixels (opacity 1).
///
/// # Errors
/// See [`icon_image`].
pub fn draw_icon(loader: &KIconLoader, name: &str, item: (f64, f64), origin: (f64, f64), dpr: f64, view: &View) -> Result<(DeviceRect, Pixmap), String> {
    draw_icon_mode(loader, name, item, origin, dpr, view, false)
}

pub fn draw_launcher_icon(loader: &KIconLoader, name: &str, item: (f64, f64), origin: (f64, f64), dpr: f64, view: &View) -> Result<(DeviceRect, Pixmap), String> {
    draw_icon_mode(loader, name, item, origin, dpr, view, true)
}

fn draw_icon_mode(loader: &KIconLoader, name: &str, item: (f64, f64), origin: (f64, f64), dpr: f64, view: &View, launcher: bool) -> Result<(DeviceRect, Pixmap), String> {
    let tex = icon_image_mode(loader, name, item, dpr, launcher)?;
    // `updatePaintedGeometry` (roundToIconSize): the rounded size at the window's dpr, centred by `calculateNodeRect`
    let rounded = f64::from(rounded_icon_size(item.0.min(item.1) as i32));
    let rounded = (rounded * dpr).round() / dpr;
    let painted = if (item.0, item.1) == (rounded, rounded) || tex.width() == tex.height() {
        (rounded, rounded)
    } else if tex.width() > tex.height() {
        (rounded, f64::from(tex.height()) * (rounded / f64::from(tex.width())))
    } else {
        (f64::from(tex.width()) * (rounded / f64::from(tex.height())), rounded)
    };
    let rect = ((item.0 - painted.0) / 2.0, (item.1 - painted.1) / 2.0, painted.0, painted.1);
    let quad = snapped_quad(origin, rect, view);
    let pixels = sample(&tex, quad).ok_or_else(|| "the icon quad is empty".to_string())?;
    Ok((quad, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_sizes_are_the_kirigami_steps() {
        assert_eq!([15, 16, 21, 22, 31, 32, 47, 48, 63, 64, 100].map(rounded_icon_size), [15, 16, 16, 22, 22, 32, 32, 48, 48, 64, 100]);
        // the launcher box 28.57 -> int 28 -> 22
        assert_eq!(rounded_icon_size(28.571_428_571_428_573f64 as i32), 22);
    }

    #[test]
    fn the_fallback_for_other_cpus_premultiplies_and_keeps_the_file_size() {
        let png = pngdec::Decoded { width: 2, height: 1, has_alpha: true, rgba: vec![255, 128, 0, 128, 10, 20, 30, 0] };
        let pm = premultiplied_pixmap(&png).expect("pixmap");
        assert_eq!((pm.width(), pm.height()), (2, 1));
        assert_eq!(pm.data(), &[128, 64, 0, 128, 0, 0, 0, 0]);
        let rgb = pngdec::Decoded { width: 1, height: 1, has_alpha: false, rgba: vec![1, 2, 3, 0] };
        assert_eq!(premultiplied_pixmap(&rgb).expect("pixmap").data(), &[1, 2, 3, 255]);
    }

    #[test]
    fn keep_aspect_is_qsize_scale() {
        assert_eq!(scale_keep_aspect((48, 48), (31, 31)), (31, 31));
        assert_eq!(scale_keep_aspect((64, 32), (31, 31)), (31, 15));
        assert_eq!(scale_keep_aspect((32, 64), (31, 31)), (15, 31));
        assert_eq!(scale_keep_aspect((0, 0), (31, 31)), (0, 0));
    }

    #[test]
    fn a_whole_pixel_node_is_not_moved_by_the_snap() {
        // 1.0: window 2880 x 47, the node at 100.0 / 10.0, 22 x 22 centred in a 28.57 item: rect offset 3.2857 -> 103.29 -> 103
        let view = View::window((2880, 47), (2880, 47));
        let rect = ((28.571_428_571_428_573 - 22.0) / 2.0, (28.571_428_571_428_573 - 22.0) / 2.0, 22.0, 22.0);
        let q = snapped_quad((100.0, 10.0), rect, &view);
        assert_eq!(q, (103, 13, 125, 35));
    }

    #[test]
    fn an_exact_copy_when_the_quad_is_the_texture_size() {
        let mut tex = Pixmap::new(3, 2).expect("pixmap");
        for (i, b) in tex.data_mut().iter_mut().enumerate() {
            *b = (i * 7 % 251) as u8;
        }
        let out = sample(&tex, (10, 5, 13, 7)).expect("sampled");
        assert_eq!(out.data(), tex.data());
    }

    #[test]
    fn centre_in_square_centres_wide_pixmap() {
        let mut src = Pixmap::new(10, 4).expect("pixmap");
        for chunk in src.data_mut().as_chunks_mut::<4>().0 {
            *chunk = [255, 0, 0, 255];
        }
        let res = centre_in_square(src, (10, 10)).expect("centred");
        assert_eq!((res.width(), res.height()), (10, 10));
        let data = res.data();
        for y in [0, 1, 8, 9] {
            for x in 0..10 {
                let idx = (y * 10 + x) * 4;
                assert_eq!(&data[idx..idx + 4], &[0, 0, 0, 0], "expected transparent at ({x}, {y})");
            }
        }
        for y in [4, 5] {
            for x in 0..10 {
                let idx = (y * 10 + x) * 4;
                assert_eq!(&data[idx..idx + 4], &[255, 0, 0, 255], "expected opaque red at ({x}, {y})");
            }
        }
    }

    #[test]
    fn centre_in_square_centres_tall_pixmap() {
        let mut src = Pixmap::new(4, 10).expect("pixmap");
        for chunk in src.data_mut().as_chunks_mut::<4>().0 {
            *chunk = [255, 0, 0, 255];
        }
        let res = centre_in_square(src, (10, 10)).expect("centred");
        assert_eq!((res.width(), res.height()), (10, 10));
        let data = res.data();
        for y in 0..10 {
            for x in [0, 1, 8, 9] {
                let idx = (y * 10 + x) * 4;
                assert_eq!(&data[idx..idx + 4], &[0, 0, 0, 0], "expected transparent at ({x}, {y})");
            }
            for x in [4, 5] {
                let idx = (y * 10 + x) * 4;
                assert_eq!(&data[idx..idx + 4], &[255, 0, 0, 255], "expected opaque red at ({x}, {y})");
            }
        }
    }

    #[test]
    fn centre_in_square_square_input_returned_unchanged() {
        let mut src = Pixmap::new(10, 10).expect("pixmap");
        for (i, b) in src.data_mut().iter_mut().enumerate() {
            *b = (i * 13 % 256) as u8;
        }
        let orig = src.data().to_vec();
        let res = centre_in_square(src, (10, 10)).expect("centred");
        assert_eq!(res.data(), orig.as_slice());
    }
}
