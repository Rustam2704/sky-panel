//! Step 2.R: vector pictures drawn exactly like Qt (QSvgRenderer painting with QPainter's raster engine), see
//! work/2026-11-04-panel-rust/50-done-2-R.md.
pub mod bezier;
pub mod bounds;
pub mod color;
pub mod cosmetic;
pub mod engine;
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

/// The picture of a panel item as the original's Qt Quick `Image` shows it at full opacity: `logical` is the item's width and
/// height (the layout's picture rectangle), the `sourceSize` is `PanelScale.device` = `round(logical * dpr)` (main.qml:548-584).
/// `None` when the SVG cannot be drawn exactly (never a different drawing, see [`render_svg`]).
#[must_use]
pub fn item_picture(svg: &str, logical: (f64, f64), dpr: f64) -> Option<Pixmap> {
    let source = ((logical.0 * dpr).round() as i32, (logical.1 * dpr).round() as i32);
    render_picture(svg.as_bytes(), source, logical, dpr, 1.0).ok()
}

/// `src` (a picture drawn at opacity 1.0) shown at item opacity `opacity`: byte for byte what [`render_picture`] gives for that
/// opacity. Qt scales the pixmap first and blends it afterwards, with `intOpacity = int(opacity * 256)` and, over the transparent
/// destination, `BYTE_MUL(pixel, (intOpacity * 255) >> 8)` (qt_scale_image_argb32_on_argb32), so the faded picture is a function of
/// the opaque one (proved by `fading_the_opaque_picture_equals_drawing_at_that_opacity`).
#[must_use]
pub fn fade(src: &Pixmap, opacity: f64) -> Pixmap {
    let mut out = src.clone();
    let int_opacity = (f64::from(opacity as f32) * 256.0) as i32;
    if int_opacity >= 256 {
        return out;
    }
    let m_alpha = ((int_opacity.max(0) as u32) * 255) >> 8;
    for px in out.data_mut().as_chunks_mut::<4>().0 {
        let s = u32::from_le_bytes([px[2], px[1], px[0], px[3]]);
        let v = if m_alpha == 255 {
            s
        } else if s != 0 {
            color::byte_mul(s, m_alpha)
        } else {
            0
        };
        let b = v.to_le_bytes();
        *px = [b[2], b[1], b[0], b[3]];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="61.43" height="31.43"><rect x="3" y="2" width="40" height="20" rx="4" fill="#48daf9"/><circle cx="30" cy="16" r="9" fill="#ff5555" opacity="0.5"/></svg>"##;

    #[test]
    fn fading_the_opaque_picture_equals_drawing_at_that_opacity() {
        for dpr in [1.0f64, 1.4] {
            let logical: (f64, f64) = (86.0 / 1.4, 44.0 / 1.4);
            let source = ((logical.0 * dpr).round() as i32, (logical.1 * dpr).round() as i32);
            let full = item_picture(SVG, logical, dpr).expect("renders");
            for opacity in [0.62, 0.5, 0.9, 1.0] {
                let direct = render_picture(SVG.as_bytes(), source, logical, dpr, opacity).expect("renders");
                assert_eq!(fade(&full, opacity).data(), direct.data(), "dpr {dpr} opacity {opacity}");
            }
        }
    }
}
