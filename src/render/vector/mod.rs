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
