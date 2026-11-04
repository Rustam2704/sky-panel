//! The Qt Quick `Image` path for an SVG with `sourceSize` on the software scene graph: what the indicator's pictures go
//! through (qquickimagebase.cpp loadPixmap, qquickpixmapcache.cpp readImage, qsvgiohandler.cpp read, qquickimage.cpp
//! updatePaintNode, qsgsoftwareimagenode.cpp paint, qsgsoftwarerenderablenode.cpp renderNode,
//! qpaintengine_raster.cpp drawImage, qdrawhelper_sse2.cpp / qblendfunctions_p.h scale functions).
//!
//! 1. the SVG is rendered at `QSize(sourceSize) * dpr` (the pixmap's devicePixelRatio is dpr): `render_svg`;
//! 2. the pixmap is drawn into the item's rectangle (logical units, painter scaled by dpr, antialiasing and smooth transform
//!    off) with `drawPixmap(rect, pixmap, sourceRect)`: a nearest-neighbour scale into the device rectangle, clipped to the
//!    node's integer bounding rectangle: `qt_scale_image_argb32_on_argb32`.

use super::color::{byte_mul, q_round};
use super::engine::Image;
use super::svg::SvgDocument;
use super::transform::{RectF, Transform};

/// `QSvgIOHandler::read` with a scaled size: the document rendered into `w` x `h` pixels (ARGB32_Premultiplied).
///
/// # Errors
/// The SVG text is not parsable. The second value lists Qt behaviours the port does not have yet and that the picture needed.
pub fn render_svg(svg: &[u8], w: i32, h: i32) -> Result<(Image, Vec<String>), String> {
    let doc = SvgDocument::parse(svg)?;
    Ok(doc.render_scaled(w, h))
}

fn mul_f(v: i32, dpr: f64) -> i32 {
    // QSize * qreal: qRound of each component
    q_round(f64::from(v) * dpr)
}

/// `QRectF::toRect()`
fn rect_to_rect(r: RectF) -> (i32, i32, i32, i32) {
    // qrect.h:888 (Qt 6.12): nw = round(w + (xp - nxp) / 2)
    let nxp = q_round(r.x);
    let nyp = q_round(r.y);
    let nw = q_round(r.w + (r.x - f64::from(nxp)) / 2.0);
    let nh = q_round(r.h + (r.y - f64::from(nyp)) / 2.0);
    (nxp, nyp, nw, nh)
}

/// `qt_scale_image_argb32_on_argb32` (SSE2 variant for `const_alpha == 256`, the generic template otherwise).
fn scale_image_argb32(dst: &mut Image, src: &Image, target: RectF, source: RectF, clip: (i32, i32, i32, i32), const_alpha: i32) {
    let sx = source.w / target.w;
    let sy = source.h / target.h;
    let ix = (65536.0 * sx) as i32;
    let iy = (65536.0 * sy) as i32;
    let tn = target.normalized();
    let (tx, ty, tw, th) = rect_to_rect(tn);
    // QRect::intersected
    let (cx, cy, cw, ch) = clip;
    let x1 = tx.max(cx);
    let y1 = ty.max(cy);
    let x2 = (tx + tw).min(cx + cw);
    let y2 = (ty + th).min(cy + ch);
    if x2 <= x1 || y2 <= y1 {
        return;
    }
    let (tx1, ty1) = (x1, y1);
    let mut h = y2 - y1;
    let mut w = x2 - x1;
    let right = target.x + target.w;
    let bottom = target.y + target.h;
    let mut basex: u32 = if sx < 0.0 {
        let dstx = (((f64::from(tx1) + 0.5 - right) * sx * 65536.0).floor()) as i32 + 1;
        ((source.right() * 65536.0) as u32).wrapping_add(dstx as u32)
    } else {
        let dstx = (((f64::from(tx1) + 0.5 - target.x) * sx * 65536.0).ceil()) as i32 - 1;
        ((source.x * 65536.0) as u32).wrapping_add(dstx as u32)
    };
    let mut srcy: u32 = if sy < 0.0 {
        let dsty = (((f64::from(ty1) + 0.5 - bottom) * sy * 65536.0).floor()) as i32 + 1;
        ((source.bottom() * 65536.0) as u32).wrapping_add(dsty as u32)
    } else {
        let dsty = (((f64::from(ty1) + 0.5 - target.y) * sy * 65536.0).ceil()) as i32 - 1;
        ((source.y * 65536.0) as u32).wrapping_add(dsty as u32)
    };
    let srch = src.height;
    let sbpl_px = src.width; // sbpl / sizeof(quint32)
    let ystart = (srcy >> 16) as i32;
    if ystart >= srch && iy < 0 {
        srcy = srcy.wrapping_add(iy as u32);
        h -= 1;
    }
    let xstart = (basex >> 16) as i32;
    if xstart >= sbpl_px && ix < 0 {
        basex = basex.wrapping_add(ix as u32);
        w -= 1;
    }
    let yend = (srcy.wrapping_add((iy.wrapping_mul(h - 1)) as u32) >> 16) as i32;
    if yend < 0 || yend >= srch {
        h -= 1;
    }
    let xend = (basex.wrapping_add((ix.wrapping_mul(w - 1)) as u32) >> 16) as i32;
    if xend < 0 || xend >= sbpl_px {
        w -= 1;
    }
    let m_alpha = ((const_alpha as u32) * 255) >> 8;
    let mut row = ty1;
    while h > 0 {
        h -= 1;
        let src_row = (srcy >> 16) as usize * src.width as usize;
        let mut srcx = basex;
        for x in 0..w.max(0) {
            let s = src.data[src_row + (srcx >> 16) as usize];
            let di = (row * dst.width + tx1 + x) as usize;
            if let Some(d) = dst.data.get_mut(di) {
                if const_alpha == 256 {
                    // dst[x] = s + BYTE_MUL(dst[x], qAlpha(~s))
                    *d = s.wrapping_add(byte_mul(*d, (!s) >> 24));
                } else if m_alpha == 255 {
                    if s >= 0xff00_0000 {
                        *d = s;
                    } else if s != 0 {
                        *d = s.wrapping_add(byte_mul(*d, (!s) >> 24));
                    }
                } else if s != 0 {
                    let sm = byte_mul(s, m_alpha);
                    *d = sm.wrapping_add(byte_mul(*d, (!sm) >> 24));
                }
            }
            srcx = srcx.wrapping_add(ix as u32);
        }
        row += 1;
        srcy = srcy.wrapping_add(iy as u32);
    }
}

/// A Qt Quick `Image` (fillMode Stretch, smooth false, cache false) showing an SVG, painted by the software scene graph at
/// the window's `dpr`: `render_image(svg, sourceSize, (width, height), dpr, opacity)` with the item at the window origin.
/// `width`/`height` are the item's logical size; the result has `max(1, round(width * dpr))` x `max(1, round(height * dpr))`
/// pixels (the oracle crops the window grab to that). `opacity` is the item's combined opacity (`QSGNode` opacity, a float).
///
/// # Errors
/// The SVG text is not parsable.
pub fn render_image(svg: &[u8], source_size: (i32, i32), logical: (f64, f64), dpr: f64, opacity: f64) -> Result<(Image, Vec<String>), String> {
    let win = (q_round(logical.0 * dpr).max(1), q_round(logical.1 * dpr).max(1));
    render_image_at(svg, source_size, logical, (0.0, 0.0), dpr, opacity, win)
}

/// As [`render_image`] with the item at `origin` (logical px, the translation of its scene graph node) inside a window of
/// `window` device pixels: the result is the whole window area (`window.0` x `window.1`, transparent where nothing is drawn).
/// The item's device rectangle, the rounding of the target rectangle and the nearest-neighbour phase depend on the origin
/// exactly as in `QSGSoftwareRenderableNode::update` / `qt_scale_image_argb32_on_argb32`.
///
/// # Errors
/// The SVG text is not parsable.
pub fn render_image_at(
    svg: &[u8],
    source_size: (i32, i32),
    logical: (f64, f64),
    origin: (f64, f64),
    dpr: f64,
    opacity: f64,
    window: (i32, i32),
) -> Result<(Image, Vec<String>), String> {
    // QQuickImageBase::loadPixmap: sourcesize * devicePixelRatio (QSize * qreal rounds)
    let (lw, lh) = (mul_f(source_size.0, dpr), mul_f(source_size.1, dpr));
    let (pix, unsupported) = render_svg(svg, lw.max(1), lh.max(1))?;
    let mut out = Image::new(window.0.max(1), window.1.max(1));
    let item = RectF::new(0.0, 0.0, logical.0, logical.1);
    // QSGSoftwareRenderableNode::update: boundingRect = imageNode->rect().toRect(), transformedRect = m_transform.mapRect(..),
    // m_dirtyRegion = QRegion(toRectMax(transformedRect)) = toAlignedRect
    let (rx, ry, rw, rh) = rect_to_rect(item);
    let node = Transform::from_translate(origin.0, origin.1);
    let tr_rect = node.map_rect(RectF::new(f64::from(rx), f64::from(ry), f64::from(rw), f64::from(rh)));
    let xmin = tr_rect.x.floor() as i32;
    let xmax = (tr_rect.x + tr_rect.w).ceil() as i32;
    let ymin = tr_rect.y.floor() as i32;
    let ymax = (tr_rect.y + tr_rect.h).ceil() as i32;
    // painter->setClipRegion(region) under the hidpi scale: qt_mapFillRect(rect, matrix) of the region's bounding rect
    let hidpi = Transform::from_scale(dpr, dpr);
    let (p1x, p1y) = hidpi.map(f64::from(xmin), f64::from(ymin));
    let (p2x, p2y) = hidpi.map(f64::from(xmax), f64::from(ymax));
    let (x1, y1, x2, y2) = (q_round(p1x), q_round(p1y), q_round(p2x), q_round(p2y));
    if x1 == x2 || y1 == y2 {
        return Ok((out, unsupported));
    }
    // QRect::span(pt1, pt2).adjusted(0, 0, -1, -1), intersected with the device rect
    let (cx0, cy0) = (x1.min(x2).max(0), y1.min(y2).max(0));
    let (cx1, cy1) = ((x1.max(x2) - 1).min(out.width - 1), (y1.max(y2) - 1).min(out.height - 1));
    let clip = (cx0, cy0, cx1 - cx0 + 1, cy1 - cy0 + 1);
    // QSGSoftwareInternalImageNode::paint -> drawPixmap(targetRect, pm, sr) -> QRasterPaintEngine::drawImage(r, img, sr)
    let sr = RectF::new(0.0, 0.0, f64::from(lw), f64::from(lh));
    let int_opacity = (f64::from(opacity as f32) * 256.0) as i32;
    if int_opacity == 0 {
        return Ok((out, unsupported));
    }
    // painter matrix = m_transform * hidpi (a pure scale + translation); `tr = qt_mapRect_non_normalizing(r, matrix)`
    let m = node.mul(&hidpi);
    let (tlx, tly) = m.map(item.x, item.y);
    let (brx, bry) = m.map(item.x + item.w, item.y + item.h);
    let mut tr = RectF::new(tlx, tly, brx - tlx, bry - tly);
    // aliased: QRectF::setX/setY move the left/top edge keeping the right/bottom edge; setWidth/setHeight set the size
    let nx = f64::from(q_round(tr.x));
    tr.w -= nx - tr.x;
    tr.x = nx;
    let ny = f64::from(q_round(tr.y));
    tr.h -= ny - tr.y;
    tr.y = ny;
    tr.w = f64::from(q_round(tr.w));
    tr.h = f64::from(q_round(tr.h));
    scale_image_argb32(&mut out, &pix, tr, sr, clip, int_opacity);
    Ok((out, unsupported))
}

/// The picture as a `tiny_skia::Pixmap` (premultiplied RGBA8): what the panel's frame composition draws.
#[must_use]
pub fn to_pixmap(img: &Image) -> Option<tiny_skia::Pixmap> {
    let mut pm = tiny_skia::Pixmap::new(img.width.max(1) as u32, img.height.max(1) as u32)?;
    for (dst, &p) in pm.data_mut().as_chunks_mut::<4>().0.iter_mut().zip(&img.data) {
        *dst = [(p >> 16) as u8, (p >> 8) as u8, p as u8, (p >> 24) as u8];
    }
    Some(pm)
}
