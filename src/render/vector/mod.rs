//! Step 2.R: vector pictures drawn exactly like Qt (QSvgRenderer painting with QPainter's raster engine), see
//! work/2026-11-04-panel-rust/50-done-2-R.md.
pub mod bezier;
pub mod bounds;
pub mod color;
pub mod cosmetic;
pub mod engine;
pub mod gpu;
pub mod gradient;
pub mod image;
pub mod gray;
pub mod path;
pub mod rasterizer;
pub mod stroker;
pub mod svgtext;
pub mod transform;
pub mod xml;
pub mod svg;

use tiny_skia::Pixmap;

/// Render an SVG text at an exact pixel size, as Qt's `QSvgIOHandler` does for a Qt Quick `Image` whose `sourceSize` is `size`
/// at device pixel ratio 1 (the document is stretched into `size`, antialiased, premultiplied). The pixels equal Qt's.
///
/// # Errors
/// The SVG cannot be parsed, or it needs a Qt behaviour this port does not have (the picture would not be exact; the message
/// names it): a picture is never silently inexact.
pub fn render_svg(svg: &[u8], size: (u32, u32)) -> Result<Pixmap, String> {
    let (img, unsupported) = image::render_svg(svg, size.0 as i32, size.1 as i32)?;
    if !unsupported.is_empty() {
        return Err(format!("unsupported Qt behaviour: {}", unsupported.join(", ")));
    }
    image::to_pixmap(&img).ok_or_else(|| "empty size".to_string())
}

/// A Qt Quick `Image` showing an SVG (fillMode Stretch, smooth false) on the software scene graph at device pixel ratio
/// `dpr`: `source_size` is the `sourceSize`, `logical` the item's width/height, `opacity` the item's combined opacity.
/// The result is the item's device-pixel rectangle (`max(1, round(logical * dpr))` per side), byte-equal to the oracle.
///
/// # Errors
/// As [`render_svg`].
pub fn render_picture(svg: &[u8], source_size: (i32, i32), logical: (f64, f64), dpr: f64, opacity: f64) -> Result<Pixmap, String> {
    let (img, unsupported) = image::render_image(svg, source_size, logical, dpr, opacity)?;
    if !unsupported.is_empty() {
        return Err(format!("unsupported Qt behaviour: {}", unsupported.join(", ")));
    }
    image::to_pixmap(&img).ok_or_else(|| "empty size".to_string())
}

/// The device rectangle `(x0, y0, x1, y1)` (exclusive end) the Qt Quick `Image` of a panel item covers on the GPU scene graph
/// (`gpu::covered`): `size` is the item's logical width and height, `origin` the translation of its scene graph node in the window
/// (logical px, see [`node_origin`]), `view` the window.
#[must_use]
pub fn picture_rect(size: (f64, f64), origin: (f64, f64), view: &gpu::View) -> Option<(i32, i32, i32, i32)> {
    gpu::covered(origin, size, view)
}

/// The translation of the scene graph node of an `Image` in the panel window, as Qt accumulates it: every ancestor item with a
/// position has a transform node whose `QMatrix4x4` holds `float` translations (`QQuickWindowPrivate::updateDirtyNode`) and the
/// nodes' matrices are multiplied in float (`QSGNodeUpdater`). `ancestors` is the window-local position of the applet container
/// (integers: the layout's pixel positions plus the drop area), `local` the image's own position inside it (`anchors.centerIn`: a
/// fractional double that Qt narrows to `float`, which moves exact ties of the later scaling).
#[must_use]
pub fn node_origin(ancestors: (f64, f64), local: (f64, f64)) -> (f64, f64) {
    (f64::from(ancestors.0 as f32 + local.0 as f32), f64::from(ancestors.1 as f32 + local.1 as f32))
}

/// The Qt Quick `Image` of a panel item at full opacity as the GPU scene graph draws it, cut to [`picture_rect`]: the pixmap is
/// exactly that rectangle. `source_size` is `PanelScale.device` = `round(logical * dpr)` (main.qml:548-584). `None` when the SVG
/// cannot be drawn exactly (never a different drawing, see [`render_svg`]) or nothing is drawn.
#[must_use]
pub fn item_picture_at(svg: &str, size: (f64, f64), origin: (f64, f64), dpr: f64, view: &gpu::View) -> Option<Pixmap> {
    let (cut, unsupported) = gpu::render(svg.as_bytes(), device_size(size, dpr), size, origin, dpr, view, 1.0).ok()?;
    if !unsupported.is_empty() {
        return None;
    }
    image::to_pixmap(&cut?.1)
}

/// [`item_picture_at`] for a picture whose size comes from a file: only what the window shows of it is made. The rectangle
/// `(x0, y0, x1, y1)` ([`gpu::visible`]) and its pixels, `None` as there. A picture inside the window is the same byte for byte.
#[must_use]
pub fn visible_picture_at(svg: &str, size: (f64, f64), origin: (f64, f64), dpr: f64, view: &gpu::View) -> Option<((i32, i32, i32, i32), Pixmap)> {
    let (cut, unsupported) = gpu::render_visible(svg.as_bytes(), device_size(size, dpr), size, origin, dpr, view, 1.0).ok()?;
    let (rect, image) = cut.filter(|_| unsupported.is_empty())?;
    Some((rect, image::to_pixmap(&image)?))
}

/// `PanelScale.device` (main.qml:548-584), the `sourceSize` of an item's picture. Qt multiplies a `sourceSize` by the pixel ratio once
/// more for its texture: the panel's pictures were always drawn larger than shown and sampled down.
fn device_size(size: (f64, f64), dpr: f64) -> (i32, i32) {
    ((size.0 * dpr).round() as i32, (size.1 * dpr).round() as i32)
}

/// The picture of a panel item as the SOFTWARE scene graph shows it at the window origin (the 2.R oracle's setting; the panel
/// itself runs on the GPU path, see `gpu`). `None` when the SVG cannot be drawn exactly (never a different drawing, see [`render_svg`]).
#[must_use]
pub fn item_picture(svg: &str, logical: (f64, f64), dpr: f64) -> Option<Pixmap> {
    let source = ((logical.0 * dpr).round() as i32, (logical.1 * dpr).round() as i32);
    render_picture(svg.as_bytes(), source, logical, dpr, 1.0).ok()
}

/// `src` (a picture drawn at opacity 1.0) shown at item opacity `opacity`: byte for byte what [`gpu::render`] gives for that opacity
/// (the fragment is `texture * qt_Opacity`, a per-channel function of the opaque picture: [`gpu::mul_opacity`]).
#[must_use]
pub fn fade(src: &Pixmap, opacity: f64) -> Pixmap {
    let mut out = src.clone();
    if opacity >= 1.0 {
        return out;
    }
    for px in out.data_mut().as_chunks_mut::<4>().0 {
        for c in px.iter_mut() {
            *c = gpu::mul_opacity(*c, opacity);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="61.43" height="31.43"><rect x="3" y="2" width="40" height="20" rx="4" fill="#48daf9"/><circle cx="30" cy="16" r="9" fill="#ff5555" opacity="0.5"/></svg>"##;

    #[test]
    fn fading_the_opaque_picture_equals_drawing_at_that_opacity() {
        let view = gpu::View::window((2057, 47), (2880, 66));
        let size: (f64, f64) = (86.0 / 1.4, 44.0 / 1.4);
        let source = (86, 44);
        let origin = node_origin((1900.0, 1.0), (3.785_714_285_714_285_6, 7.0));
        let full = item_picture_at(SVG, size, origin, 1.4, &view).expect("renders");
        for opacity in [0.62, 0.5, 0.9, 1.0] {
            let (cut, _) = gpu::render(SVG.as_bytes(), source, size, origin, 1.4, &view, opacity).expect("renders");
            let direct = image::to_pixmap(&cut.expect("drawn").1).expect("pixmap");
            assert_eq!(fade(&full, opacity).data(), direct.data(), "opacity {opacity}");
        }
    }
}
