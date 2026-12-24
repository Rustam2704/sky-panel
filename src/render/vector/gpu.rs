//! The Qt Quick `Image` as plasmashell really draws it: on the RHI scene graph with the OpenGL backend (bench evidence:
//! `qt.scenegraph.general: Creating QRhi with backend OpenGL ... Mesa Intel(R) Arc(tm) Graphics`; the software scene graph of
//! `image.rs` is what the picture oracle of step 2.R was made with, and it is NOT what the panel runs on: P64).
//!
//! What the GPU path does for an `Image` with `smooth: false` (qquickimage.cpp updatePaintNode, qsgdefaultinternalimagenode.cpp,
//! QSGRenderer, the default texture shader):
//! 1. the SVG is rendered at `sourceSize * dpr` into a texture (`image::render_svg`, the same pixmap as the software path);
//! 2. the item is ONE quad, `QRectF(0, 0, width, height)` in item coordinates, with texture coordinates 0..1 and nearest filtering;
//! 3. every ancestor with a position contributes a `QMatrix4x4` translation (float, `QQuickWindowPrivate::updateDirtyNode`), summed
//!    in float by `QSGNodeUpdater`; the projection is `ortho(0, W, H, 0)` over the window's LOGICAL size and the viewport is the
//!    window's PIXEL size, so logical x maps to device x by `device_width / logical_width`, NOT by `dpr` (2880 / 2057 = 1.40010
//!    for a 2057 wide panel at 1.4: up to 0.2 px of drift along the bar);
//! 4. the rasteriser snaps the corners to 1/256 px and covers the pixels whose CENTRES lie inside (left/top edge inclusive); a
//!    covered pixel samples the texel `floor(u * texture_width)` of its interpolated coordinate: there is no rounding of the
//!    target rectangle at all (the software path rounds it);
//! 5. the fragment is `texture * qt_Opacity` (premultiplied) over the framebuffer. Measured on the bench GPU: with a black
//!    framebuffer the 8-bit result of `c * 0.62` goes DOWN on an exact `.5` tie (`mul_opacity`).

use super::engine::Image;
use super::image::{render_svg_part, CutImage};

/// The window an item is drawn into: its logical size (what the projection spans) and its pixel buffer (the viewport).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum View {
    /// Logical -> device by one factor, no window: tests and items outside a panel.
    Uniform(f64),
    Window { logical: (f64, f64), device: (i32, i32) },
}

impl View {
    /// The panel's window: `logical` surface size, `device` buffer size.
    #[must_use]
    pub fn window(logical: (u32, u32), device: (u32, u32)) -> View {
        View::Window { logical: (f64::from(logical.0), f64::from(logical.1)), device: (device.0 as i32, device.1 as i32) }
    }
}

/// `x` of the item corner `local` (0 or width) in window pixels, as the vertex shader + viewport + rasteriser snap give it.
fn corner(origin: f64, local: f64, logical: f64, device: f64, flip: bool) -> f64 {
    let (tx, x) = (origin as f32, local as f32);
    let (m_scale, m_off) = if flip { (-2.0f32 / logical as f32, 1.0f32) } else { (2.0f32 / logical as f32, -1.0f32) };
    // qt_Matrix = projection * modelview: [3][n] = scale * translation + offset; the shader adds scale * vertex
    let ndc = m_scale * x + (m_scale * tx + m_off);
    let win = if flip { f64::from(-ndc * 0.5 + 0.5) } else { f64::from(ndc * 0.5 + 0.5) } * device;
    (win * 256.0).round() / 256.0
}

/// The quad's window-space corners `(x0, x1, y0, y1)` for an item of `size` whose node sits at `origin` (logical px).
#[must_use]
pub fn quad(origin: (f64, f64), size: (f64, f64), view: &View) -> (f64, f64, f64, f64) {
    match *view {
        View::Uniform(dpr) => {
            let s = |v: f64| (v * dpr * 256.0).round() / 256.0;
            (s(origin.0), s(origin.0 + size.0), s(origin.1), s(origin.1 + size.1))
        }
        View::Window { logical, device } => (
            corner(origin.0, 0.0, logical.0, f64::from(device.0), false),
            corner(origin.0, size.0, logical.0, f64::from(device.0), false),
            corner(origin.1, 0.0, logical.1, f64::from(device.1), true),
            corner(origin.1, size.1, logical.1, f64::from(device.1), true),
        ),
    }
}

/// The pixels the quad covers: centres inside, left/top edge included. `(x0, y0, x1, y1)`, exclusive end; `None` when empty.
#[must_use]
pub fn covered(origin: (f64, f64), size: (f64, f64), view: &View) -> Option<(i32, i32, i32, i32)> {
    let (x0, x1, y0, y1) = quad(origin, size, view);
    let r = (((x0 - 0.5).ceil()) as i32, ((y0 - 0.5).ceil()) as i32, ((x1 - 0.5).ceil()) as i32, ((y1 - 0.5).ceil()) as i32);
    (r.2 > r.0 && r.3 > r.1).then_some(r)
}

/// The part of [`covered`] that lies inside the window: what the viewport leaves of the quad. `None` when nothing of it is seen.
#[must_use]
pub fn visible(origin: (f64, f64), size: (f64, f64), view: &View) -> Option<(i32, i32, i32, i32)> {
    let (x0, y0, x1, y1) = covered(origin, size, view)?;
    let View::Window { device, .. } = *view else { return Some((x0, y0, x1, y1)) };
    let r = (x0.max(0), y0.max(0), x1.min(device.0), y1.min(device.1));
    (r.2 > r.0 && r.3 > r.1).then_some(r)
}

/// `c * opacity` as the bench GPU stores it in an 8-bit channel: round to nearest, an exact `.5` goes down.
#[must_use]
pub fn mul_opacity(c: u8, opacity: f64) -> u8 {
    (f64::from(c) * opacity - 0.5).ceil().clamp(0.0, 255.0) as u8
}

/// The Qt Quick `Image` of an item on the GPU scene graph, cut to [`covered`]: `source_size` is the `sourceSize`, `size` the item's
/// logical width/height, `origin` the node's translation (`node_origin`), `dpr` the window's device pixel ratio (the texture is the
/// SVG at `sourceSize * dpr`), `opacity` the item's combined opacity.
///
/// # Errors
/// The SVG text is not parsable.
pub fn render(svg: &[u8], source_size: (i32, i32), size: (f64, f64), origin: (f64, f64), dpr: f64, view: &View, opacity: f64) -> Result<(Option<CutImage>, Vec<String>), String> {
    render_cut(svg, source_size, size, origin, dpr, view, opacity, covered(origin, size, view), false)
}

/// [`render`] cut to [`visible`], for a picture whose size comes from a file: neither the pixels nor the texture are larger than the
/// window asks for, whatever the size. A picture that lies inside the window is [`render`]'s, byte for byte.
///
/// # Errors
/// As [`render`].
pub fn render_visible(svg: &[u8], source_size: (i32, i32), size: (f64, f64), origin: (f64, f64), dpr: f64, view: &View, opacity: f64) -> Result<(Option<CutImage>, Vec<String>), String> {
    let seen = visible(origin, size, view);
    render_cut(svg, source_size, size, origin, dpr, view, opacity, seen, seen != covered(origin, size, view))
}

/// The pixels `cut` of the quad; `sampled_only`: of the texture only the texels those pixels read are drawn.
#[allow(clippy::too_many_arguments)]
fn render_cut(svg: &[u8], source_size: (i32, i32), size: (f64, f64), origin: (f64, f64), dpr: f64, view: &View, opacity: f64, cut: Option<(i32, i32, i32, i32)>, sampled_only: bool) -> Result<(Option<CutImage>, Vec<String>), String> {
    let (tw, th) = (super::color::q_round(f64::from(source_size.0) * dpr).max(1), super::color::q_round(f64::from(source_size.1) * dpr).max(1));
    let Some((px0, py0, px1, py1)) = cut else {
        // nothing is seen; what the picture would need of Qt is still told
        return Ok((None, render_svg_part(svg, tw, th, (0, 0, 1, 1))?.1));
    };
    let (x0, x1, y0, y1) = quad(origin, size, view);
    // the texel a pixel's centre reads
    let texel = |p: i32, from: f64, to: f64, texels: i32| (((f64::from(p) + 0.5 - from) / (to - from) * f64::from(texels)).floor().max(0.0) as i32).min(texels - 1);
    let part = if sampled_only {
        let (left, top) = (texel(px0, x0, x1, tw), texel(py0, y0, y1, th));
        (left, top, texel(px1 - 1, x0, x1, tw) + 1 - left, texel(py1 - 1, y0, y1, th) + 1 - top)
    } else {
        (0, 0, tw, th)
    };
    let (tex, unsupported) = render_svg_part(svg, tw, th, part)?;
    let mut out = Image::new(px1 - px0, py1 - py0);
    let column: Vec<usize> = (px0..px1).map(|p| (texel(p, x0, x1, tw) - part.0) as usize).collect();
    for py in py0..py1 {
        let ty = (texel(py, y0, y1, th) - part.1) as usize;
        for (i, tx) in column.iter().enumerate() {
            let s = tex.data[ty * part.2 as usize + tx];
            out.data[(py - py0) as usize * out.width as usize + i] = scale_pixel(s, opacity);
        }
    }
    Ok((Some(((px0, py0, px1, py1), out)), unsupported))
}

/// How the fragment shader reads the texture: `Image.smooth` false = nearest, true = bilinear.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Nearest,
    Linear,
}

/// The quad of an item of logical `size` at `origin` drawn with the premultiplied RGBA texture `tex` (the pixmap the image loader made):
/// the covered rectangle `(x0, y0, x1, y1)` and its pixels, without opacity. Centres inside the quad are shaded; the coordinate of a
/// pixel is `(centre - corner) / extent * texture size`; `Linear` blends the 2 x 2 texels around `coordinate - 0.5` (edge clamped, weights in 1/256).
#[must_use]
pub fn draw_texture(tex: &tiny_skia::Pixmap, size: (f64, f64), origin: (f64, f64), view: &View, filter: Filter) -> Option<((i32, i32, i32, i32), tiny_skia::Pixmap)> {
    let (px0, py0, px1, py1) = covered(origin, size, view)?;
    let (x0, x1, y0, y1) = quad(origin, size, view);
    let (tw, th) = (tex.width() as usize, tex.height() as usize);
    let mut out = tiny_skia::Pixmap::new((px1 - px0) as u32, (py1 - py0) as u32)?;
    let texel = |x: usize, y: usize| -> [f64; 4] {
        let p = &tex.data()[(y * tw + x) * 4..(y * tw + x) * 4 + 4];
        [f64::from(p[0]), f64::from(p[1]), f64::from(p[2]), f64::from(p[3])]
    };
    let ow = (px1 - px0) as usize;
    for py in py0..py1 {
        let v = (f64::from(py) + 0.5 - y0) / (y1 - y0) * th as f64;
        for px in px0..px1 {
            let u = (f64::from(px) + 0.5 - x0) / (x1 - x0) * tw as f64;
            let px4: [u8; 4] = match filter {
                Filter::Nearest => {
                    let t = texel((u.floor().max(0.0) as usize).min(tw - 1), (v.floor().max(0.0) as usize).min(th - 1));
                    [t[0] as u8, t[1] as u8, t[2] as u8, t[3] as u8]
                }
                Filter::Linear => {
                    let (cu, cv) = (u - 0.5, v - 0.5);
                    let (iu, iv) = (cu.floor(), cv.floor());
                    // the sampler's weights are 8-bit fractions (measured on the bench GPU: with them 99.9 % of the weather picture's pixels
                    // are exact, with exact weights 98 %)
                    let (fu, fv) = (((cu - iu) * 256.0 + 0.5).floor() / 256.0, ((cv - iv) * 256.0 + 0.5).floor() / 256.0);
                    let at = |i: f64, n: usize| (i.max(0.0) as usize).min(n - 1);
                    let (xa, xb, ya, yb) = (at(iu, tw), at(iu + 1.0, tw), at(iv, th), at(iv + 1.0, th));
                    let (t00, t10, t01, t11) = (texel(xa, ya), texel(xb, ya), texel(xa, yb), texel(xb, yb));
                    let mut o = [0u8; 4];
                    for c in 0..4 {
                        let top = t00[c] * (1.0 - fu) + t10[c] * fu;
                        let bot = t01[c] * (1.0 - fu) + t11[c] * fu;
                        o[c] = (top * (1.0 - fv) + bot * fv).round().clamp(0.0, 255.0) as u8;
                    }
                    o
                }
            };
            let i = ((py - py0) as usize * ow + (px - px0) as usize) * 4;
            out.data_mut()[i..i + 4].copy_from_slice(&px4);
        }
    }
    Some(((px0, py0, px1, py1), out))
}

/// A premultiplied ARGB32 pixel times the item's opacity.
#[must_use]
pub fn scale_pixel(s: u32, opacity: f64) -> u32 {
    if opacity >= 1.0 {
        return s;
    }
    let ch = |shift: u32| u32::from(mul_opacity((s >> shift) as u8, opacity)) << shift;
    ch(24) | ch(16) | ch(8) | ch(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exact_half_goes_down_and_everything_else_rounds() {
        assert_eq!(mul_opacity(25, 0.62), 15, "25 * 0.62 = 15.5");
        assert_eq!(mul_opacity(75, 0.62), 46);
        assert_eq!(mul_opacity(26, 0.62), 16);
        assert_eq!(mul_opacity(255, 0.62), 158);
        assert_eq!(mul_opacity(0, 0.62), 0);
        assert_eq!(mul_opacity(200, 1.0), 200);
    }

    #[test]
    fn the_window_scale_is_device_over_logical_not_dpr() {
        // the cpu picture of the bench panel: node at 1303.7857 (float sum), 25.714 x 31.43 logical, window 2057 x 47 -> 2880 x 66
        let view = View::window((2057, 47), (2880, 66));
        let (x0, x1, y0, y1) = quad((1_303.785_714_3, 8.0), (25.714_285_714_285_715, 31.428_571_428_571_43), &view);
        assert!((x0 - 1_303.785_714_3 * 2880.0 / 2057.0).abs() < 0.01 && (x1 - x0 - 36.0 * 2880.0 / 2057.0 / 1.4).abs() < 0.01, "{x0} {x1}");
        assert!((y0 - 8.0 * 66.0 / 47.0).abs() < 0.01 && (y1 - y0 - 31.428_571 * 66.0 / 47.0).abs() < 0.01, "{y0} {y1}");
        assert_eq!(covered((1_303.785_714_3, 8.0), (25.714_285_714_285_715, 31.428_571_428_571_43), &view), Some((1825, 11, 1861, 55)));
    }

    #[test]
    fn centres_inside_with_the_left_edge_included() {
        let view = View::Uniform(1.0);
        assert_eq!(covered((10.0, 5.0), (4.0, 2.0), &view), Some((10, 5, 14, 7)), "a pixel-aligned quad covers exactly its pixels");
        assert_eq!(covered((10.5, 5.0), (4.0, 2.0), &view), Some((10, 5, 14, 7)), "centre 10.5 is on the left edge: inside; 14.5 on the right: outside");
        assert_eq!(covered((10.6, 5.0), (4.0, 2.0), &view), Some((11, 5, 15, 7)));
        assert_eq!(covered((10.0, 5.0), (0.0, 2.0), &view), None);
    }

    /// Stripes, a round shape and a group with opacity (a buffer of its own) over `w` x `h`.
    fn striped(w: u32, h: u32) -> String {
        let stripes: String = (0..w / 7).map(|i| format!(r##"<rect x="{}" y="0" width="3.4" height="{h}" fill="#{:06x}"/>"##, i * 7, (0x10_20_30 + i * 0x05_03_07) & 0xff_ffff)).collect();
        format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}">{stripes}<circle cx="60" cy="30" r="25.5" fill="#fff"/><g opacity="0.5"><rect x="5" y="9" width="70" height="8" fill="#f00"/><rect x="50" y="5" width="9" height="40" fill="#00f"/></g></svg>"##)
    }

    #[test]
    fn a_picture_inside_the_window_is_the_same_cut_or_not() {
        let view = View::window((2057, 47), (2880, 66));
        let (svg, size) = (striped(86, 44), (86.0 / 1.4, 44.0 / 1.4));
        let origin = (1900.0, 8.0);
        let whole = render(svg.as_bytes(), (86, 44), size, origin, 1.4, &view, 0.62).expect("renders").0.expect("drawn");
        let seen = render_visible(svg.as_bytes(), (86, 44), size, origin, 1.4, &view, 0.62).expect("renders").0.expect("drawn");
        assert_eq!((whole.0, whole.1.data), (seen.0, seen.1.data));
    }

    #[test]
    fn a_picture_over_the_windows_edges_is_drawn_and_kept_only_where_it_is_seen() {
        let view = View::window((300, 47), (420, 66));
        let (svg, size) = (striped(700, 90), (700.0 / 1.4, 90.0 / 1.4));
        for origin in [(-40.0, -9.0), (200.0, 8.0), (-120.0, -20.0)] {
            let (at, whole) = render(svg.as_bytes(), (700, 90), size, origin, 1.4, &view, 1.0).expect("renders").0.expect("drawn");
            let (cut, seen) = render_visible(svg.as_bytes(), (700, 90), size, origin, 1.4, &view, 1.0).expect("renders").0.expect("drawn");
            assert_eq!(Some(cut), visible(origin, size, &view));
            assert!(cut.0 >= 0 && cut.1 >= 0 && cut.2 <= 420 && cut.3 <= 66);
            for y in cut.1..cut.3 {
                for x in cut.0..cut.2 {
                    let (a, b) = (whole.data[((y - at.1) * whole.width + x - at.0) as usize], seen.data[((y - cut.1) * seen.width + x - cut.0) as usize]);
                    assert_eq!(a, b, "{origin:?}: {x},{y}");
                }
            }
        }
    }

    /// 70 GB as a whole.
    #[test]
    fn a_picture_of_any_size_takes_the_memory_of_the_window() {
        let view = View::window((2057, 47), (2880, 66));
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100000" height="100000"><rect width="100000" height="100000" fill="#48daf9"/></svg>"##;
        let size = (100_000.0 / 1.4, 100_000.0 / 1.4);
        let (cut, picture) = render_visible(svg.as_bytes(), (100_000, 100_000), size, (100.0, -30.0), 1.4, &view, 1.0).expect("renders").0.expect("drawn");
        assert_eq!((cut, picture.data.len()), ((140, 0, 2880, 66), 2740 * 66));
        assert!(picture.data.iter().all(|p| *p == 0xff48_daf9));
        assert_eq!(render_visible(svg.as_bytes(), (100_000, 100_000), size, (3000.0, 0.0), 1.4, &view, 1.0).expect("renders").0.map(|c| c.0), None);
    }
}
