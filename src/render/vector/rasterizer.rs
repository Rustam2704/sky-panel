//! Faithful translation of `QRasterizer::rasterizeLine` (Qt 6.12.0, qtbase/src/gui/painting/qrasterizer.cpp) with the
//! helpers it needs: `QSpanBuffer` batching, `qClipLine`, `q26Dot6Compare`, `snapTo26Dot6Grid`, the `QScFixed` 64-bit
//! fixed point (Q_PROCESSOR_WORDSIZE == 8), `intersectPixelFP`, and the horizontal / vertical / general cases in the
//! antialiased and aliased variants. Every `qreal` operation keeps the C++ order; there is no fused multiply-add and
//! no `f32` arithmetic (the `0.5f` literals are exact in `f64`).
//!
//! Qt draws every rectangle fill (`QRasterPaintEngine::drawRects(const QRectF *)` with a scale+translate matrix) as a
//! thick line from the middle of the left edge to the middle of the right edge, and every straight two point stroke
//! of the `LinesHint` branch of `QRasterPaintEngine::stroke` through the same function.

/// `QT_FT_Span`: a horizontal run of `len` pixels at (`x`, `y`) with the given coverage (1..=255).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub x: i32,
    pub y: i32,
    pub len: u32,
    pub coverage: u8,
}

/// `QRect` clip: `x`, `y`, `w`, `h`; `right()` is `x + w - 1` and `bottom()` is `y + h - 1` as in `QRect`.
#[derive(Clone, Copy, Debug)]
pub struct IRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl IRect {
    fn left(&self) -> i32 {
        self.x
    }
    fn top(&self) -> i32 {
        self.y
    }
    fn right(&self) -> i32 {
        self.x.wrapping_add(self.w).wrapping_sub(1)
    }
    fn bottom(&self) -> i32 {
        self.y.wrapping_add(self.h).wrapping_sub(1)
    }
    fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
}

/// SPAN_BUFFER_SIZE of qrasterizer.cpp.
const SPAN_BUFFER_SIZE: usize = 256;

/// `QSpanBuffer`: collects spans and hands them to the blend callback in batches of 256 (and the rest at the end).
struct SpanBuffer<'a, 'b> {
    spans: Vec<Span>,
    sink: &'a mut (dyn FnMut(&[Span]) + 'b),
}

impl<'a, 'b> SpanBuffer<'a, 'b> {
    fn new(sink: &'a mut (dyn FnMut(&[Span]) + 'b)) -> Self {
        Self {
            spans: Vec::with_capacity(SPAN_BUFFER_SIZE),
            sink,
        }
    }

    fn add_span(&mut self, x: i32, len: i32, y: i32, coverage: i32) {
        if coverage == 0 || len == 0 {
            return;
        }
        // the C++ fields are `int x, y; unsigned len; unsigned char coverage`: plain conversions
        self.spans.push(Span {
            x,
            y,
            len: len as u32,
            coverage: coverage as u8,
        });
        if self.spans.len() == SPAN_BUFFER_SIZE {
            self.flush();
        }
    }

    /// `flushSpans()`; the destructor of the C++ class calls it unconditionally, so the final call may be empty.
    fn flush(&mut self) {
        (self.sink)(&self.spans);
        self.spans.clear();
    }
}

type Fixed = i64;
const FIXED_FACTOR: Fixed = 65536;

fn int_to_fixed(i: i32) -> Fixed {
    (i as Fixed).wrapping_mul(1 << 16)
}
fn fixed_to_int(i: Fixed) -> i32 {
    (i >> 16) as i32
}
/// `QScFixedMultiply` (also `QScFixedFastMultiply`: both multiply in 64 bit on this platform).
fn fixed_mul(x: Fixed, y: Fixed) -> Fixed {
    x.wrapping_mul(y) >> 16
}

fn q_min<T: PartialOrd + Copy>(a: T, b: T) -> T {
    if a < b { a } else { b }
}
fn q_max<T: PartialOrd + Copy>(a: T, b: T) -> T {
    if a < b { b } else { a }
}
fn q_bound<T: PartialOrd + Copy>(min: T, val: T, max: T) -> T {
    q_max(min, q_min(max, val))
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pt {
    x: f64,
    y: f64,
}

fn pt(x: f64, y: f64) -> Pt {
    Pt { x, y }
}
fn sub(a: Pt, b: Pt) -> Pt {
    pt(a.x - b.x, a.y - b.y)
}
fn add(a: Pt, b: Pt) -> Pt {
    pt(a.x + b.x, a.y + b.y)
}
fn scale(a: Pt, c: f64) -> Pt {
    pt(a.x * c, a.y * c)
}

/// `qFuzzyCompare(double,double)` / `QtPrivate::fuzzyCompare` as used by `QPointF::operator==`.
fn fuzzy_compare(a: f64, b: f64) -> bool {
    if a == 0.0 || b == 0.0 {
        (a - b).abs() <= 0.000000000001
    } else {
        (a - b).abs() * 1000000000000. <= q_min(a.abs(), b.abs())
    }
}
fn point_eq(a: Pt, b: Pt) -> bool {
    fuzzy_compare(a.x, b.x) && fuzzy_compare(a.y, b.y)
}

fn q_safe_float_to_fixed(x: f64) -> Fixed {
    let tmp = x * FIXED_FACTOR as f64;
    if tmp > (i32::MAX as f64) * FIXED_FACTOR as f64 {
        return (i32::MAX as Fixed) * FIXED_FACTOR;
    } else if tmp < (i32::MIN as f64) * FIXED_FACTOR as f64 {
        return (i32::MIN as Fixed) * FIXED_FACTOR;
    }
    tmp as Fixed
}

fn q_safe_divide(x: f64, y: f64) -> f64 {
    if y == 0.0 {
        return if x > 0.0 { 1e20 } else { -1e20 };
    }
    x / y
}

fn q_26dot6_compare(p1: f64, p2: f64) -> bool {
    ((p2 - p1) * 64.) as i32 == 0
}

fn snap_to_26dot6_grid(p: Pt) -> Pt {
    pt(
        (p.x * 64.).floor() * (1. / 64.),
        (p.y * 64.).floor() * (1. / 64.),
    )
}

/// `QRectF` made by the `(topLeft, bottomRight)` constructor: only the four edges `left/top/right/bottom()` are read.
struct RectF {
    xp: f64,
    yp: f64,
    w: f64,
    h: f64,
}

/// `qClipLine`: returns true if the whole line gets clipped away.
fn q_clip_line(pt1: &mut Pt, pt2: &mut Pt, clip: &RectF) -> bool {
    if !pt1.x.is_finite() || !pt1.y.is_finite() || !pt2.x.is_finite() || !pt2.y.is_finite() {
        return true;
    }

    let xmin = clip.xp;
    let xmax = clip.xp + clip.w;
    let ymin = clip.yp;
    let ymax = clip.yp + clip.h;

    let (mut x1, mut y1, mut x2, mut y2) = (pt1.x, pt1.y, pt2.x, pt2.y);

    if x1 < xmin {
        if x2 <= xmin {
            return true;
        }
        y1 += (y2 - y1) / (x2 - x1) * (xmin - x1);
        x1 = xmin;
    } else if x1 > xmax {
        if x2 >= xmax {
            return true;
        }
        y1 += (y2 - y1) / (x2 - x1) * (xmax - x1);
        x1 = xmax;
    }
    if x2 < xmin {
        y2 += (y2 - y1) / (x2 - x1) * (xmin - x2);
        x2 = xmin;
    } else if x2 > xmax {
        y2 += (y2 - y1) / (x2 - x1) * (xmax - x2);
        x2 = xmax;
    }

    if y1 < ymin {
        if y2 <= ymin {
            return true;
        }
        x1 += (x2 - x1) / (y2 - y1) * (ymin - y1);
        y1 = ymin;
    } else if y1 > ymax {
        if y2 >= ymax {
            return true;
        }
        x1 += (x2 - x1) / (y2 - y1) * (ymax - y1);
        y1 = ymax;
    }
    if y2 < ymin {
        x2 += (x2 - x1) / (y2 - y1) * (ymin - y2);
        y2 = ymin;
    } else if y2 > ymax {
        x2 += (x2 - x1) / (y2 - y1) * (ymax - y2);
        y2 = ymax;
    }

    *pt1 = pt(x1, y1);
    *pt2 = pt(x2, y2);
    false
}

fn intersect_pixel_fp(
    x: i32,
    top: Fixed,
    bottom: Fixed,
    left_intersect_x: Fixed,
    right_intersect_x: Fixed,
    slope: Fixed,
    inv_slope: Fixed,
) -> Fixed {
    let left_x = int_to_fixed(x);
    let right_x = int_to_fixed(x).wrapping_add(FIXED_FACTOR);

    let compute_intersect_y = || -> (Fixed, Fixed) {
        let left_intersect_y = if slope > 0 {
            top.wrapping_add(fixed_mul(left_x.wrapping_sub(left_intersect_x), inv_slope))
        } else {
            top.wrapping_add(fixed_mul(left_x.wrapping_sub(right_intersect_x), inv_slope))
        };
        (left_intersect_y, left_intersect_y.wrapping_add(inv_slope))
    };

    if left_intersect_x >= left_x && right_intersect_x <= right_x {
        fixed_mul(
            bottom - top,
            left_intersect_x - left_x + ((right_intersect_x - left_intersect_x) >> 1),
        )
    } else if left_intersect_x >= right_x {
        bottom - top
    } else if left_intersect_x >= left_x {
        let (_, right_intersect_y) = compute_intersect_y();
        if slope > 0 {
            (bottom - top) - fixed_mul((right_x - left_intersect_x) >> 1, right_intersect_y - top)
        } else {
            (bottom - top)
                - fixed_mul(
                    (right_x - left_intersect_x) >> 1,
                    bottom - right_intersect_y,
                )
        }
    } else if right_intersect_x <= left_x {
        0
    } else if right_intersect_x <= right_x {
        let (left_intersect_y, _) = compute_intersect_y();
        if slope > 0 {
            fixed_mul((right_intersect_x - left_x) >> 1, bottom - left_intersect_y)
        } else {
            fixed_mul((right_intersect_x - left_x) >> 1, left_intersect_y - top)
        }
    } else {
        let (left_intersect_y, right_intersect_y) = compute_intersect_y();
        if slope > 0 {
            (bottom - right_intersect_y) + ((right_intersect_y - left_intersect_y) >> 1)
        } else {
            (right_intersect_y - top) + ((left_intersect_y - right_intersect_y) >> 1)
        }
    }
}

/// `QRasterizer::rasterizeLine(a, b, width, squareCap)` with `setAntialiased`, `setClipRect` and `initialize` folded in.
/// `width` is relative to `|b - a|`, exactly as the Qt callers pass it. `sink` receives the span batches as QSpanBuffer
/// flushes them (batches of 256, then the rest; the final flush of the C++ destructor may be an empty slice, and an early
/// return before the buffer exists, such as a clipped away line, calls the sink never).
pub fn rasterize_line(
    a: (f64, f64),
    b: (f64, f64),
    width: f64,
    square_cap: bool,
    antialiased: bool,
    clip: IRect,
    sink: &mut dyn FnMut(&[Span]),
) {
    let a = pt(a.0, a.1);
    let b = pt(b.0, b.1);
    let mut width = width;

    if point_eq(a, b) || (width.is_nan() || width <= 0.0) || clip.is_empty() {
        return;
    }

    let mut pa = a;
    let mut pb = b;

    if square_cap {
        let delta = sub(pb, pa);
        // C++: `(0.5f * width) * delta` is QPointF operator*(qreal, QPointF)
        let off = scale(delta, 0.5 * width);
        pa = sub(pa, off);
        pb = add(pb, off);
    }

    let offs = scale(scale(pt((b.y - a.y).abs(), (b.x - a.x).abs()), width), 0.5);
    let tl = pt(clip.left() as f64 - offs.x, clip.top() as f64 - offs.y);
    // clipRect.bottomRight() + QPoint(1, 1) is an integer QPoint; the offset is added after the conversion
    let br = pt(
        (clip.right().wrapping_add(1)) as f64 + offs.x,
        (clip.bottom().wrapping_add(1)) as f64 + offs.y,
    );
    let clip_f = RectF {
        xp: tl.x,
        yp: tl.y,
        w: br.x - tl.x,
        h: br.y - tl.y,
    };
    if q_clip_line(&mut pa, &mut pb, &clip_f) {
        return;
    }

    {
        // old delta
        let d0 = sub(a, b);
        let w0 = d0.x * d0.x + d0.y * d0.y;

        // new delta
        let d = sub(pa, pb);
        let w = d.x * d.x + d.y * d.y;

        if w == 0.0 {
            return;
        }

        // adjust width which is given relative to |b - a|
        width *= (w0 / w).sqrt();
    }

    let mut buffer = SpanBuffer::new(sink);
    rasterize_body(pa, pb, width, antialiased, clip, &mut buffer);
    buffer.flush();
}

fn rasterize_body(
    mut pa: Pt,
    mut pb: Pt,
    mut width: f64,
    antialiased: bool,
    clip: IRect,
    buffer: &mut SpanBuffer,
) {
    if q_26dot6_compare(pa.y, pb.y) {
        let x = (pa.x + pb.x) * 0.5;
        let dx = (pb.x - pa.x).abs() * 0.5;

        let y = pa.y;
        let dy = width * dx;

        pa = pt(x, y - dy);
        pb = pt(x, y + dy);

        width = 1. / width;
    }

    if q_26dot6_compare(pa.x, pb.x) {
        if pa.y > pb.y {
            std::mem::swap(&mut pa, &mut pb);
        }

        let dy = pb.y - pa.y;
        let half_width = 0.5 * width * dy;

        let mut left = pa.x - half_width;
        let mut right = pa.x + half_width;

        // C++ takes qreal(clipRect.right() + 1): the integer sum converts afterwards
        let cr1 = clip.right().wrapping_add(1) as f64;
        left = q_bound(clip.left() as f64, left, cr1);
        right = q_bound(clip.left() as f64, right, cr1);
        let cb1 = clip.bottom().wrapping_add(1) as f64;
        pa.y = q_bound(clip.top() as f64, pa.y, cb1);
        pb.y = q_bound(clip.top() as f64, pb.y, cb1);

        if q_26dot6_compare(left, right) || q_26dot6_compare(pa.y, pb.y) {
            return;
        }

        if antialiased {
            let i_left = left as i32;
            let i_right = right as i32;
            let left_width = int_to_fixed(i_left.wrapping_add(1)) - q_safe_float_to_fixed(left);
            let right_width = q_safe_float_to_fixed(right) - int_to_fixed(i_right);

            let mut coverage: [Fixed; 3] = [0; 3];
            let mut x: [i32; 3] = [0; 3];
            let mut len: [i32; 3] = [0; 3];

            let mut n: usize = 1;
            if i_left == i_right {
                if left_width == FIXED_FACTOR {
                    coverage[0] = right_width * 255;
                } else {
                    coverage[0] = (right_width + left_width - FIXED_FACTOR) * 255;
                }
                x[0] = i_left;
                len[0] = 1;
            } else {
                coverage[0] = left_width * 255;
                x[0] = i_left;
                len[0] = 1;
                if left_width == FIXED_FACTOR {
                    len[0] = i_right - i_left;
                } else if i_right - i_left > 1 {
                    coverage[1] = int_to_fixed(255);
                    x[1] = i_left + 1;
                    len[1] = i_right - i_left - 1;
                    n += 1;
                }
                if right_width != 0 {
                    coverage[n] = right_width * 255;
                    x[n] = i_right;
                    len[n] = 1;
                    n += 1;
                }
            }

            let i_top_fp = int_to_fixed(pa.y as i32);
            let i_bottom_fp = int_to_fixed(pb.y as i32);
            let y_pa = q_safe_float_to_fixed(pa.y);
            let y_pb = q_safe_float_to_fixed(pb.y);
            let mut y_fp = i_top_fp;
            while y_fp <= i_bottom_fp {
                let row_height = q_min(y_fp + FIXED_FACTOR, y_pb) - q_max(y_fp, y_pa);
                let y = fixed_to_int(y_fp);
                if y > clip.bottom() {
                    break;
                }
                for i in 0..n {
                    buffer.add_span(
                        x[i],
                        len[i],
                        y,
                        fixed_to_int(fixed_mul(row_height, coverage[i])),
                    );
                }
                y_fp += FIXED_FACTOR;
            }
        } else {
            // aliased
            let i_top = (pa.y + 0.5) as i32;
            let i_bottom = if pb.y < 0.5 { -1 } else { (pb.y - 0.5) as i32 };
            let i_left = (left + 0.5) as i32;
            let i_right = if right < 0.5 {
                -1
            } else {
                (right - 0.5) as i32
            };

            let i_width = i_right - i_left + 1;
            let mut y = i_top;
            while y <= i_bottom {
                buffer.add_span(i_left, i_width, y, 255);
                y += 1;
            }
        }
    } else {
        if pa.y > pb.y {
            std::mem::swap(&mut pa, &mut pb);
        }

        let delta = scale(sub(pb, pa), 0.5 * width);
        let perp = pt(delta.y, -delta.x);

        let (mut top, mut left, mut right, mut bottom);
        if pa.x < pb.x {
            top = add(pa, perp);
            left = sub(pa, perp);
            right = add(pb, perp);
            bottom = sub(pb, perp);
        } else {
            top = sub(pa, perp);
            left = sub(pb, perp);
            right = add(pa, perp);
            bottom = add(pb, perp);
        }

        top = snap_to_26dot6_grid(top);
        bottom = snap_to_26dot6_grid(bottom);
        left = snap_to_26dot6_grid(left);
        right = snap_to_26dot6_grid(right);

        let top_bound = q_bound(clip.top() as f64, top.y, clip.bottom() as f64);
        let bottom_bound = q_bound(clip.top() as f64, bottom.y, clip.bottom() as f64);

        let top_left_edge = sub(left, top);
        let top_right_edge = sub(right, top);
        let bottom_left_edge = sub(bottom, left);
        let bottom_right_edge = sub(bottom, right);

        let top_left_slope = q_safe_divide(top_left_edge.x, top_left_edge.y);
        let bottom_left_slope = q_safe_divide(bottom_left_edge.x, bottom_left_edge.y);

        let top_right_slope = q_safe_divide(top_right_edge.x, top_right_edge.y);
        let bottom_right_slope = q_safe_divide(bottom_right_edge.x, bottom_right_edge.y);

        let top_left_slope_fp = q_safe_float_to_fixed(top_left_slope);
        let top_right_slope_fp = q_safe_float_to_fixed(top_right_slope);

        let bottom_left_slope_fp = q_safe_float_to_fixed(bottom_left_slope);
        let bottom_right_slope_fp = q_safe_float_to_fixed(bottom_right_slope);

        let inv_top_left_slope_fp = q_safe_float_to_fixed(q_safe_divide(1., top_left_slope));
        let inv_top_right_slope_fp = q_safe_float_to_fixed(q_safe_divide(1., top_right_slope));

        let inv_bottom_left_slope_fp = q_safe_float_to_fixed(q_safe_divide(1., bottom_left_slope));
        let inv_bottom_right_slope_fp =
            q_safe_float_to_fixed(q_safe_divide(1., bottom_right_slope));

        if antialiased {
            let i_top_fp = int_to_fixed(top_bound as i32);
            let i_left_fp = int_to_fixed(left.y as i32);
            let i_right_fp = int_to_fixed(right.y as i32);
            let i_bottom_fp = int_to_fixed(bottom_bound as i32);

            let mut left_intersect_af =
                q_safe_float_to_fixed(top.x + ((top_bound as i32) as f64 - top.y) * top_left_slope);
            let mut right_intersect_af = q_safe_float_to_fixed(
                top.x + ((top_bound as i32) as f64 - top.y) * top_right_slope,
            );
            let mut left_intersect_bf: Fixed = 0;
            let mut right_intersect_bf: Fixed = 0;

            if i_left_fp < i_top_fp {
                left_intersect_bf = q_safe_float_to_fixed(
                    left.x + ((top_bound as i32) as f64 - left.y) * bottom_left_slope,
                );
            }

            if i_right_fp < i_top_fp {
                right_intersect_bf = q_safe_float_to_fixed(
                    right.x + ((top_bound as i32) as f64 - right.y) * bottom_right_slope,
                );
            }

            let y_top_fp = q_safe_float_to_fixed(top.y);
            let y_left_fp = q_safe_float_to_fixed(left.y);
            let y_right_fp = q_safe_float_to_fixed(right.y);
            let y_bottom_fp = q_safe_float_to_fixed(bottom.y);

            let mut row_top = q_max(i_top_fp, y_top_fp);
            let mut top_left_intersect_af =
                left_intersect_af.wrapping_add(fixed_mul(top_left_slope_fp, row_top - i_top_fp));
            let mut top_right_intersect_af =
                right_intersect_af.wrapping_add(fixed_mul(top_right_slope_fp, row_top - i_top_fp));

            let mut y_fp = i_top_fp;
            while y_fp <= i_bottom_fp {
                let row_bottom_left = q_min(y_fp + FIXED_FACTOR, y_left_fp);
                let row_bottom_right = q_min(y_fp + FIXED_FACTOR, y_right_fp);
                let row_top_left = q_max(y_fp, y_left_fp);
                let row_top_right = q_max(y_fp, y_right_fp);
                let row_bottom = q_min(y_fp + FIXED_FACTOR, y_bottom_fp);

                let (top_left_intersect_bf, bottom_left_intersect_af) = if y_fp == i_left_fp {
                    let y = fixed_to_int(y_fp);
                    left_intersect_bf =
                        q_safe_float_to_fixed(left.x + (y as f64 - left.y) * bottom_left_slope);
                    (
                        left_intersect_bf
                            .wrapping_add(fixed_mul(bottom_left_slope_fp, row_top_left - y_fp)),
                        left_intersect_af
                            .wrapping_add(fixed_mul(top_left_slope_fp, row_bottom_left - y_fp)),
                    )
                } else {
                    (
                        left_intersect_bf,
                        left_intersect_af.wrapping_add(top_left_slope_fp),
                    )
                };

                let (top_right_intersect_bf, bottom_right_intersect_af) = if y_fp == i_right_fp {
                    let y = fixed_to_int(y_fp);
                    right_intersect_bf =
                        q_safe_float_to_fixed(right.x + (y as f64 - right.y) * bottom_right_slope);
                    (
                        right_intersect_bf
                            .wrapping_add(fixed_mul(bottom_right_slope_fp, row_top_right - y_fp)),
                        right_intersect_af
                            .wrapping_add(fixed_mul(top_right_slope_fp, row_bottom_right - y_fp)),
                    )
                } else {
                    (
                        right_intersect_bf,
                        right_intersect_af.wrapping_add(top_right_slope_fp),
                    )
                };

                let (bottom_left_intersect_bf, bottom_right_intersect_bf) = if y_fp == i_bottom_fp {
                    (
                        left_intersect_bf
                            .wrapping_add(fixed_mul(bottom_left_slope_fp, row_bottom - y_fp)),
                        right_intersect_bf
                            .wrapping_add(fixed_mul(bottom_right_slope_fp, row_bottom - y_fp)),
                    )
                } else {
                    (
                        left_intersect_bf.wrapping_add(bottom_left_slope_fp),
                        right_intersect_bf.wrapping_add(bottom_right_slope_fp),
                    )
                };

                let (mut left_min, mut left_max);
                if y_fp < i_left_fp {
                    left_min = fixed_to_int(bottom_left_intersect_af);
                    left_max = fixed_to_int(top_left_intersect_af);
                } else if y_fp == i_left_fp {
                    left_min = fixed_to_int(q_max(bottom_left_intersect_af, top_left_intersect_bf));
                    left_max = fixed_to_int(q_max(top_left_intersect_af, bottom_left_intersect_bf));
                } else {
                    left_min = fixed_to_int(top_left_intersect_bf);
                    left_max = fixed_to_int(bottom_left_intersect_bf);
                }

                left_min = q_bound(clip.left(), left_min, clip.right());
                left_max = q_bound(clip.left(), left_max, clip.right());

                let (mut right_min, mut right_max);
                if y_fp < i_right_fp {
                    right_min = fixed_to_int(top_right_intersect_af);
                    right_max = fixed_to_int(bottom_right_intersect_af);
                } else if y_fp == i_right_fp {
                    right_min =
                        fixed_to_int(q_min(top_right_intersect_af, bottom_right_intersect_bf));
                    right_max =
                        fixed_to_int(q_min(bottom_right_intersect_af, top_right_intersect_bf));
                } else {
                    right_min = fixed_to_int(bottom_right_intersect_bf);
                    right_max = fixed_to_int(top_right_intersect_bf);
                }

                right_min = q_bound(clip.left(), right_min, clip.right());
                right_max = q_bound(clip.left(), right_max, clip.right());

                if left_max > right_max {
                    left_max = right_max;
                }
                if right_min < left_min {
                    right_min = left_min;
                }

                let row_height = row_bottom - row_top;

                let mut x = left_min;
                while x <= left_max {
                    let mut excluded: Fixed = 0;

                    if y_fp <= i_left_fp && row_bottom_left > row_top {
                        excluded += intersect_pixel_fp(
                            x,
                            row_top,
                            row_bottom_left,
                            bottom_left_intersect_af,
                            top_left_intersect_af,
                            top_left_slope_fp,
                            inv_top_left_slope_fp,
                        );
                    }
                    if y_fp >= i_left_fp && row_bottom > row_top_left {
                        excluded += intersect_pixel_fp(
                            x,
                            row_top_left,
                            row_bottom,
                            top_left_intersect_bf,
                            bottom_left_intersect_bf,
                            bottom_left_slope_fp,
                            inv_bottom_left_slope_fp,
                        );
                    }
                    if x >= right_min {
                        if y_fp <= i_right_fp && row_bottom_right > row_top {
                            excluded += (row_bottom_right - row_top)
                                - intersect_pixel_fp(
                                    x,
                                    row_top,
                                    row_bottom_right,
                                    top_right_intersect_af,
                                    bottom_right_intersect_af,
                                    top_right_slope_fp,
                                    inv_top_right_slope_fp,
                                );
                        }
                        if y_fp >= i_right_fp && row_bottom > row_top_right {
                            excluded += (row_bottom - row_top_right)
                                - intersect_pixel_fp(
                                    x,
                                    row_top_right,
                                    row_bottom,
                                    bottom_right_intersect_bf,
                                    top_right_intersect_bf,
                                    bottom_right_slope_fp,
                                    inv_bottom_right_slope_fp,
                                );
                        }
                    }

                    let coverage = row_height - excluded;
                    buffer.add_span(x, 1, fixed_to_int(y_fp), fixed_to_int(255 * coverage));
                    x += 1;
                }
                if x < right_min {
                    buffer.add_span(
                        x,
                        right_min - x,
                        fixed_to_int(y_fp),
                        fixed_to_int(255 * row_height),
                    );
                    x = right_min;
                }
                while x <= right_max {
                    let mut excluded: Fixed = 0;
                    if y_fp <= i_right_fp && row_bottom_right > row_top {
                        excluded += (row_bottom_right - row_top)
                            - intersect_pixel_fp(
                                x,
                                row_top,
                                row_bottom_right,
                                top_right_intersect_af,
                                bottom_right_intersect_af,
                                top_right_slope_fp,
                                inv_top_right_slope_fp,
                            );
                    }
                    if y_fp >= i_right_fp && row_bottom > row_top_right {
                        excluded += (row_bottom - row_top_right)
                            - intersect_pixel_fp(
                                x,
                                row_top_right,
                                row_bottom,
                                bottom_right_intersect_bf,
                                top_right_intersect_bf,
                                bottom_right_slope_fp,
                                inv_bottom_right_slope_fp,
                            );
                    }

                    let coverage = row_height - excluded;
                    buffer.add_span(x, 1, fixed_to_int(y_fp), fixed_to_int(255 * coverage));
                    x += 1;
                }

                left_intersect_af = left_intersect_af.wrapping_add(top_left_slope_fp);
                left_intersect_bf = left_intersect_bf.wrapping_add(bottom_left_slope_fp);
                right_intersect_af = right_intersect_af.wrapping_add(top_right_slope_fp);
                right_intersect_bf = right_intersect_bf.wrapping_add(bottom_right_slope_fp);
                top_left_intersect_af = left_intersect_af;
                top_right_intersect_af = right_intersect_af;

                y_fp += FIXED_FACTOR;
                row_top = y_fp;
            }
        } else {
            // aliased
            let i_top = (top.y + 0.5) as i32;
            let mut i_left = if left.y < 0.5 {
                -1
            } else {
                (left.y - 0.5) as i32
            };
            let mut i_right = if right.y < 0.5 {
                -1
            } else {
                (right.y - 0.5) as i32
            };
            let mut i_bottom = if bottom.y < 0.5 {
                -1
            } else {
                (bottom.y - 0.5) as i32
            };
            let mut i_middle = q_min(i_left, i_right);

            let mut left_intersect_af = q_safe_float_to_fixed(
                top.x + 0.5 + ((i_top as f64 + 0.5) - top.y) * top_left_slope,
            );
            let mut left_intersect_bf = q_safe_float_to_fixed(
                left.x + 0.5 + ((i_left as f64 + 1.5) - left.y) * bottom_left_slope,
            );
            let mut right_intersect_af = q_safe_float_to_fixed(
                top.x - 0.5 + ((i_top as f64 + 0.5) - top.y) * top_right_slope,
            );
            let mut right_intersect_bf = q_safe_float_to_fixed(
                right.x - 0.5 + ((i_right as f64 + 1.5) - right.y) * bottom_right_slope,
            );

            let mut y = i_top;
            // DO_SEGMENT(next, li, ri, ls, rs): `next` is clamped in place like the C++ macro does
            macro_rules! do_segment {
                ($next:ident, $li:ident, $ri:ident, $ls:expr, $rs:expr) => {{
                    let ny = q_min($next + 1, clip.top());
                    if y < ny {
                        $li += $ls * (ny - y) as Fixed;
                        $ri += $rs * (ny - y) as Fixed;
                        y = ny;
                    }
                    if $next > clip.bottom() {
                        $next = clip.bottom();
                    }
                    while y <= $next {
                        let x1 = q_max(fixed_to_int($li), clip.left());
                        let x2 = q_min(fixed_to_int($ri), clip.right());
                        if x2 >= x1 {
                            buffer.add_span(x1, x2 - x1 + 1, y, 255);
                        }
                        $li += $ls;
                        $ri += $rs;
                        y += 1;
                    }
                }};
            }

            do_segment!(
                i_middle,
                left_intersect_af,
                right_intersect_af,
                top_left_slope_fp,
                top_right_slope_fp
            );
            do_segment!(
                i_right,
                left_intersect_bf,
                right_intersect_af,
                bottom_left_slope_fp,
                top_right_slope_fp
            );
            do_segment!(
                i_left,
                left_intersect_af,
                right_intersect_bf,
                top_left_slope_fp,
                bottom_right_slope_fp
            );
            do_segment!(
                i_bottom,
                left_intersect_bf,
                right_intersect_bf,
                bottom_left_slope_fp,
                bottom_right_slope_fp
            );
        }
    }
}
