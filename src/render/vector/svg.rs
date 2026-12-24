//! QSvgRenderer (qtsvg 6.12: qsvghandler.cpp, qsvgnode.cpp, qsvggraphics.cpp, qsvgstructure.cpp, qsvgstyle.cpp,
//! qsvgdocument.cpp) for the SVG subset the panel's generators and icon themes use, drawing through `engine::Painter`.
//! Number parsing and the path-data parser are `QGuiSvg` (qtbase/src/gui/util/qguisvg.cpp).
//!
//! The module is a transcription of the C++ control flow (branch for branch, same names in snake_case), so a few style lints
//! that would restructure it are allowed.
#![allow(clippy::collapsible_if, clippy::too_many_arguments, clippy::needless_range_loop, clippy::manual_clamp)]

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use super::bounds;
use super::color::{color_from_name, Color};
use super::engine::{Brush, BrushStyle, CompositionMode, Image, Painter, Pen, RoundedRect};
use super::gradient::{LinearGradient, Spread};
use super::path::{FillRule, PainterPath};
use super::stroker::{CapStyle, JoinStyle};
use super::transform::{fuzzy_compare, fuzzy_is_null, RectF, Transform};
use super::svgtext::{self, Anchor, FontSpec, TextNode};
use super::xml::{self, Element, Node as XmlNode};

// ---------------------------------------------------------------------------------------------------------------
// QGuiSvg number parsing

fn is_digit(c: u8) -> bool {
    c.is_ascii_digit()
}

/// `QGuiSvg::toDouble(QStringView *)`: consumes the number from the front of `s`.
pub fn to_double(s: &mut &[u8]) -> f64 {
    const MAX_LEN: usize = 255;
    let mut temp: Vec<u8> = Vec::new();
    if s.first() == Some(&b'-') {
        temp.push(b'-');
        *s = &s[1..];
    } else if s.first() == Some(&b'+') {
        *s = &s[1..];
    }
    while let Some(&c) = s.first() {
        if is_digit(c) && temp.len() < MAX_LEN {
            temp.push(c);
            *s = &s[1..];
        } else {
            break;
        }
    }
    if s.first() == Some(&b'.') && temp.len() < MAX_LEN {
        temp.push(b'.');
        *s = &s[1..];
    }
    while let Some(&c) = s.first() {
        if is_digit(c) && temp.len() < MAX_LEN {
            temp.push(c);
            *s = &s[1..];
        } else {
            break;
        }
    }
    let mut exponent = false;
    if matches!(s.first(), Some(b'e' | b'E')) && temp.len() < MAX_LEN {
        exponent = true;
        temp.push(b'e');
        *s = &s[1..];
        if matches!(s.first(), Some(b'-' | b'+')) && temp.len() < MAX_LEN {
            temp.push(s[0]);
            *s = &s[1..];
        }
        while let Some(&c) = s.first() {
            if is_digit(c) && temp.len() < MAX_LEN {
                temp.push(c);
                *s = &s[1..];
            } else {
                break;
            }
        }
    }
    if !exponent && temp.len() < 10 {
        let mut ival: i32 = 0;
        let mut t = 0usize;
        let mut neg = false;
        if temp.first() == Some(&b'-') {
            neg = true;
            t += 1;
        }
        while t < temp.len() && temp[t] != b'.' {
            ival = ival.wrapping_mul(10).wrapping_add(i32::from(temp[t]) - 48);
            t += 1;
        }
        let mut val;
        if t < temp.len() && temp[t] == b'.' {
            t += 1;
            let mut div: i32 = 1;
            while t < temp.len() {
                ival = ival.wrapping_mul(10).wrapping_add(i32::from(temp[t]) - 48);
                div = div.wrapping_mul(10);
                t += 1;
            }
            val = f64::from(ival) / f64::from(div);
        } else {
            val = f64::from(ival);
        }
        if neg {
            val = -val;
        }
        val
    } else {
        let txt = String::from_utf8_lossy(&temp).into_owned();
        let v: f64 = txt.parse().unwrap_or(0.0);
        // "Do not tolerate values too wild to be represented normally by floats"
        if !(v as f32).is_normal() { 0.0 } else { v }
    }
}

fn skip_ws(s: &mut &[u8]) {
    while let Some(&c) = s.first() {
        if c.is_ascii_whitespace() {
            *s = &s[1..];
        } else {
            break;
        }
    }
}

/// `QGuiSvg::parseNumbersArray`
fn parse_numbers_array(s: &mut &[u8], pattern: &str) -> Vec<f64> {
    let pat = pattern.as_bytes();
    let mut points = Vec::new();
    skip_ws(s);
    while let Some(&c) = s.first() {
        if !(is_digit(c) || c == b'-' || c == b'+' || c == b'.') {
            break;
        }
        if !pat.is_empty() && pat[points.len() % pat.len()] == b'f' {
            if c != b'0' && c != b'1' {
                return points;
            }
            points.push(if c == b'0' { 0.0 } else { 1.0 });
            *s = &s[1..];
        } else {
            points.push(to_double(s));
        }
        skip_ws(s);
        if s.first() == Some(&b',') {
            *s = &s[1..];
        }
        skip_ws(s);
    }
    points
}

/// `QStringView::toDouble(&ok)` for plain numbers (Qt's C-locale conversion).
fn view_to_double(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    t.parse::<f64>().ok()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LengthType {
    Percent,
    Px,
    Pc,
    Pt,
    Mm,
    Cm,
    In,
    Other,
}

/// `QGuiSvg::trimmed` (space chars: space \t \n \r \f)
fn svg_trim(s: &str) -> &str {
    s.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}'))
}

/// `QGuiSvg::parseLength`: `(value, type, ok)`
fn parse_length(s: &str) -> (f64, LengthType, bool) {
    let mut num = svg_trim(s);
    if num.is_empty() {
        return (0.0, LengthType::Other, false);
    }
    let ty;
    if let Some(r) = num.strip_suffix('%') {
        num = r;
        ty = LengthType::Percent;
    } else if let Some(r) = num.strip_suffix("px") {
        num = r;
        ty = LengthType::Px;
    } else if let Some(r) = num.strip_suffix("pc") {
        num = r;
        ty = LengthType::Pc;
    } else if let Some(r) = num.strip_suffix("pt") {
        num = r;
        ty = LengthType::Pt;
    } else if let Some(r) = num.strip_suffix("mm") {
        num = r;
        ty = LengthType::Mm;
    } else if let Some(r) = num.strip_suffix("cm") {
        num = r;
        ty = LengthType::Cm;
    } else if let Some(r) = num.strip_suffix("in") {
        num = r;
        ty = LengthType::In;
    } else {
        ty = LengthType::Px;
    }
    let mut b = num.as_bytes();
    let v = to_double(&mut b);
    (v, ty, b.is_empty())
}

fn convert_to_pixels(len: f64, ty: LengthType) -> f64 {
    match ty {
        LengthType::Pt => len * 1.25,
        LengthType::Mm => len * 3.543_307,
        LengthType::Cm => len * 35.433_07,
        LengthType::In => len * 90.0,
        _ => len,
    }
}

fn attr_to_double(s: Option<&str>) -> f64 {
    match s {
        Some(v) => {
            let mut b = v.as_bytes();
            to_double(&mut b)
        }
        None => 0.0,
    }
}

// ---------------------------------------------------------------------------------------------------------------
// QGuiSvg::parsePath

fn path_arc_segment(path: &mut PainterPath, xc: f64, yc: f64, th0: f64, th1: f64, rx: f64, ry: f64, x_axis_rotation: f64) {
    let sin_th = (x_axis_rotation * (std::f64::consts::PI / 180.0)).sin();
    let cos_th = (x_axis_rotation * (std::f64::consts::PI / 180.0)).cos();
    let a00 = cos_th * rx;
    let a01 = -sin_th * ry;
    let a10 = sin_th * rx;
    let a11 = cos_th * ry;
    let th_half = 0.5 * (th1 - th0);
    let t = (8.0 / 3.0) * (th_half * 0.5).sin() * (th_half * 0.5).sin() / th_half.sin();
    let x1 = xc + th0.cos() - t * th0.sin();
    let y1 = yc + th0.sin() + t * th0.cos();
    let x3 = xc + th1.cos();
    let y3 = yc + th1.sin();
    let x2 = x3 + t * th1.sin();
    let y2 = y3 - t * th1.cos();
    path.cubic_to(
        (a00 * x1 + a01 * y1, a10 * x1 + a11 * y1),
        (a00 * x2 + a01 * y2, a10 * x2 + a11 * y2),
        (a00 * x3 + a01 * y3, a10 * x3 + a11 * y3),
    );
}

#[allow(clippy::too_many_arguments)]
fn path_arc(path: &mut PainterPath, mut rx: f64, mut ry: f64, x_axis_rotation: f64, large_arc_flag: i32, sweep_flag: i32, x: f64, y: f64, curx: f64, cury: f64) {
    if curx == x && cury == y {
        return;
    }
    let pr1 = rx * rx;
    let pr2 = ry * ry;
    if fuzzy_is_null(pr1) || fuzzy_is_null(pr2) {
        path.line_to(x, y);
        return;
    }
    rx = rx.abs();
    ry = ry.abs();
    let sin_th = (x_axis_rotation * (std::f64::consts::PI / 180.0)).sin();
    let cos_th = (x_axis_rotation * (std::f64::consts::PI / 180.0)).cos();
    let dx = (curx - x) / 2.0;
    let dy = (cury - y) / 2.0;
    let dx1 = cos_th * dx + sin_th * dy;
    let dy1 = -sin_th * dx + cos_th * dy;
    let px = dx1 * dx1;
    let py = dy1 * dy1;
    let check = px / pr1 + py / pr2;
    if check > 1.0 {
        rx *= check.sqrt();
        ry *= check.sqrt();
    }
    let a00 = cos_th / rx;
    let a01 = sin_th / rx;
    let a10 = -sin_th / ry;
    let a11 = cos_th / ry;
    let x0 = a00 * curx + a01 * cury;
    let y0 = a10 * curx + a11 * cury;
    let x1 = a00 * x + a01 * y;
    let y1 = a10 * x + a11 * y;
    let d = (x1 - x0) * (x1 - x0) + (y1 - y0) * (y1 - y0);
    if d == 0.0 {
        return;
    }
    let mut sfactor_sq = 1.0 / d - 0.25;
    if sfactor_sq < 0.0 {
        sfactor_sq = 0.0;
    }
    let mut sfactor = sfactor_sq.sqrt();
    if sweep_flag == large_arc_flag {
        sfactor = -sfactor;
    }
    let xc = 0.5 * (x0 + x1) - sfactor * (y1 - y0);
    let yc = 0.5 * (y0 + y1) + sfactor * (x1 - x0);
    let th0 = (y0 - yc).atan2(x0 - xc);
    let th1 = (y1 - yc).atan2(x1 - xc);
    let mut th_arc = th1 - th0;
    if th_arc < 0.0 && sweep_flag != 0 {
        th_arc += 2.0 * std::f64::consts::PI;
    } else if th_arc > 0.0 && sweep_flag == 0 {
        th_arc -= 2.0 * std::f64::consts::PI;
    }
    let n_segs = (th_arc / (std::f64::consts::PI * 0.5 + 0.001)).abs().ceil() as i32;
    for i in 0..n_segs {
        path_arc_segment(
            path,
            xc,
            yc,
            th0 + f64::from(i) * th_arc / f64::from(n_segs),
            th0 + f64::from(i + 1) * th_arc / f64::from(n_segs),
            rx,
            ry,
            x_axis_rotation,
        );
    }
}

/// `QGuiSvg::parsePath(dataStr, limitLength)`; `None` for invalid data.
fn parse_path(data: &str, limit_length: bool) -> Option<PainterPath> {
    if data.is_empty() {
        return None;
    }
    let mut s: &[u8] = data.as_bytes();
    let mut done = false;
    let max_element_count = 0x7fff;
    let (mut x0, mut y0) = (0.0f64, 0.0f64);
    let (mut x, mut y) = (0.0f64, 0.0f64);
    let mut last_mode = 0u8;
    let mut ctrl_pt = (0.0f64, 0.0f64);
    let mut path = PainterPath::new();
    while !s.is_empty() && !done {
        while s[0].is_ascii_whitespace() && s.len() > 1 {
            s = &s[1..];
        }
        let mut path_elem = s[0];
        s = &s[1..];
        let pattern = if path_elem == b'a' || path_elem == b'A' { "rrrffrr" } else { "" };
        let mut arg = parse_numbers_array(&mut s, pattern);
        if path_elem == b'z' || path_elem == b'Z' {
            arg.push(0.0);
        }
        let mut ni = 0usize;
        let mut count = arg.len() as i32;
        while count > 0 {
            let offset_x = x;
            let offset_y = y;
            match path_elem {
                b'm' => {
                    if count < 2 {
                        done = true;
                        break;
                    }
                    x = arg[ni] + offset_x;
                    x0 = x;
                    y = arg[ni + 1] + offset_y;
                    y0 = y;
                    ni += 2;
                    count -= 2;
                    path.move_to(x0, y0);
                    path_elem = b'l';
                }
                b'M' => {
                    if count < 2 {
                        done = true;
                        break;
                    }
                    x = arg[ni];
                    x0 = x;
                    y = arg[ni + 1];
                    y0 = y;
                    ni += 2;
                    count -= 2;
                    path.move_to(x0, y0);
                    path_elem = b'L';
                }
                b'z' | b'Z' => {
                    x = x0;
                    y = y0;
                    count -= 1;
                    ni += 1;
                    path.close_subpath();
                }
                b'l' => {
                    if count < 2 {
                        done = true;
                        break;
                    }
                    x = arg[ni] + offset_x;
                    y = arg[ni + 1] + offset_y;
                    ni += 2;
                    count -= 2;
                    path.line_to(x, y);
                }
                b'L' => {
                    if count < 2 {
                        done = true;
                        break;
                    }
                    x = arg[ni];
                    y = arg[ni + 1];
                    ni += 2;
                    count -= 2;
                    path.line_to(x, y);
                }
                b'h' => {
                    x = arg[ni] + offset_x;
                    ni += 1;
                    count -= 1;
                    path.line_to(x, y);
                }
                b'H' => {
                    x = arg[ni];
                    ni += 1;
                    count -= 1;
                    path.line_to(x, y);
                }
                b'v' => {
                    y = arg[ni] + offset_y;
                    ni += 1;
                    count -= 1;
                    path.line_to(x, y);
                }
                b'V' => {
                    y = arg[ni];
                    ni += 1;
                    count -= 1;
                    path.line_to(x, y);
                }
                b'c' | b'C' => {
                    if count < 6 {
                        done = true;
                        break;
                    }
                    let (ox, oy) = if path_elem == b'c' { (offset_x, offset_y) } else { (0.0, 0.0) };
                    let c1 = (arg[ni] + ox, arg[ni + 1] + oy);
                    let c2 = (arg[ni + 2] + ox, arg[ni + 3] + oy);
                    let e = (arg[ni + 4] + ox, arg[ni + 5] + oy);
                    ni += 6;
                    count -= 6;
                    path.cubic_to(c1, c2, e);
                    ctrl_pt = c2;
                    x = e.0;
                    y = e.1;
                }
                b's' | b'S' => {
                    if count < 4 {
                        done = true;
                        break;
                    }
                    let (ox, oy) = if path_elem == b's' { (offset_x, offset_y) } else { (0.0, 0.0) };
                    let c1 = if matches!(last_mode, b'c' | b'C' | b's' | b'S') { (2.0 * x - ctrl_pt.0, 2.0 * y - ctrl_pt.1) } else { (x, y) };
                    let c2 = (arg[ni] + ox, arg[ni + 1] + oy);
                    let e = (arg[ni + 2] + ox, arg[ni + 3] + oy);
                    ni += 4;
                    count -= 4;
                    path.cubic_to(c1, c2, e);
                    ctrl_pt = c2;
                    x = e.0;
                    y = e.1;
                }
                b'q' | b'Q' => {
                    if count < 4 {
                        done = true;
                        break;
                    }
                    let (ox, oy) = if path_elem == b'q' { (offset_x, offset_y) } else { (0.0, 0.0) };
                    let c = (arg[ni] + ox, arg[ni + 1] + oy);
                    let e = (arg[ni + 2] + ox, arg[ni + 3] + oy);
                    ni += 4;
                    count -= 4;
                    path.quad_to(c, e);
                    ctrl_pt = c;
                    x = e.0;
                    y = e.1;
                }
                b't' | b'T' => {
                    if count < 2 {
                        done = true;
                        break;
                    }
                    let (ox, oy) = if path_elem == b't' { (offset_x, offset_y) } else { (0.0, 0.0) };
                    let e = (arg[ni] + ox, arg[ni + 1] + oy);
                    ni += 2;
                    count -= 2;
                    let c = if matches!(last_mode, b'q' | b'Q' | b't' | b'T') { (2.0 * x - ctrl_pt.0, 2.0 * y - ctrl_pt.1) } else { (x, y) };
                    path.quad_to(c, e);
                    ctrl_pt = c;
                    x = e.0;
                    y = e.1;
                }
                b'a' | b'A' => {
                    if count < 7 {
                        done = true;
                        break;
                    }
                    let rx = arg[ni];
                    let ry = arg[ni + 1];
                    let rot = arg[ni + 2];
                    let large = arg[ni + 3];
                    let sweep = arg[ni + 4];
                    let (ox, oy) = if path_elem == b'a' { (offset_x, offset_y) } else { (0.0, 0.0) };
                    let ex = arg[ni + 5] + ox;
                    let ey = arg[ni + 6] + oy;
                    ni += 7;
                    count -= 7;
                    path_arc(&mut path, rx, ry, rot, large as i32, sweep as i32, ex, ey, x, y);
                    x = ex;
                    y = ey;
                }
                _ => return None,
            }
            last_mode = path_elem;
            if limit_length && path.elements.len() > max_element_count {
                return None;
            }
        }
    }
    Some(path)
}

// ---------------------------------------------------------------------------------------------------------------
// transform attribute

fn parse_transform(value: &str) -> Transform {
    let mut matrix = Transform::new();
    let mut v: &[u8] = value.as_bytes();
    while !v.is_empty() {
        if v[0].is_ascii_whitespace() || v[0] == b',' {
            v = &v[1..];
            continue;
        }
        #[derive(PartialEq)]
        enum St {
            Matrix,
            Translate,
            Rotate,
            Scale,
            SkewX,
            SkewY,
        }
        let state;
        let starts = |v: &[u8], name: &str| v.starts_with(name.as_bytes());
        if starts(v, "matrix") {
            v = &v[6..];
            state = St::Matrix;
        } else if starts(v, "translate") {
            v = &v[9..];
            state = St::Translate;
        } else if starts(v, "rotate") {
            v = &v[6..];
            state = St::Rotate;
        } else if starts(v, "scale") {
            v = &v[5..];
            state = St::Scale;
        } else if starts(v, "skewX") {
            v = &v[5..];
            state = St::SkewX;
        } else if starts(v, "skewY") {
            v = &v[5..];
            state = St::SkewY;
        } else {
            return matrix;
        }
        while !v.is_empty() && v[0].is_ascii_whitespace() {
            v = &v[1..];
        }
        if v.first() != Some(&b'(') {
            return matrix;
        }
        v = &v[1..];
        let points = parse_numbers_array(&mut v, "");
        if v.first() != Some(&b')') {
            return matrix;
        }
        v = &v[1..];
        match state {
            St::Matrix => {
                if points.len() != 6 {
                    return matrix;
                }
                matrix = Transform::from_affine(points[0], points[1], points[2], points[3], points[4], points[5]).mul(&matrix);
            }
            St::Translate => {
                if points.len() == 1 {
                    matrix.translate(points[0], 0.0);
                } else if points.len() == 2 {
                    matrix.translate(points[0], points[1]);
                } else {
                    return matrix;
                }
            }
            St::Rotate => {
                if points.len() == 1 {
                    matrix.rotate(points[0]);
                } else if points.len() == 3 {
                    matrix.translate(points[1], points[2]);
                    matrix.rotate(points[0]);
                    matrix.translate(-points[1], -points[2]);
                } else {
                    return matrix;
                }
            }
            St::Scale => {
                if points.is_empty() || points.len() > 2 {
                    return matrix;
                }
                let sx = points[0];
                let sy = if points.len() == 2 { points[1] } else { sx };
                matrix.scale(sx, sy);
            }
            St::SkewX => {
                if points.len() != 1 {
                    return matrix;
                }
                matrix.shear((points[0] * (std::f64::consts::PI / 180.0)).tan(), 0.0);
            }
            St::SkewY => {
                if points.len() != 1 {
                    return matrix;
                }
                matrix.shear(0.0, (points[0] * (std::f64::consts::PI / 180.0)).tan());
            }
        }
    }
    matrix
}

// ---------------------------------------------------------------------------------------------------------------
// document model

#[derive(Clone, Debug)]
enum PaintSpec {
    Brush(Brush),
    /// `url(#id)` resolved at draw time against the document's paint servers.
    Server(String),
}

#[derive(Clone, Debug, Default)]
struct FillStyle {
    rule: Option<FillRule>,
    opacity: Option<f64>,
    paint: Option<PaintSpec>,
}

#[derive(Clone, Debug, Default)]
struct StrokeStyle {
    paint: Option<PaintSpec>,
    width: Option<f64>,
    cap: Option<CapStyle>,
    join: Option<JoinStyle>,
    miter_limit: Option<f64>,
    opacity: Option<f64>,
    vector_effect: Option<bool>,
}

/// `QSvgFontStyle`
#[derive(Clone, Debug, Default)]
struct FontStyle {
    family: Option<String>,
    size: Option<f64>,
    weight: Option<i32>,
    italic: Option<bool>,
    anchor: Option<Anchor>,
}

#[derive(Clone, Debug, Default)]
struct Style {
    fill: Option<FillStyle>,
    stroke: Option<StrokeStyle>,
    font: Option<FontStyle>,
    transform: Option<Transform>,
    opacity: Option<f64>,
}

/// `QSvgMask`: x, y, width, height with their unit types (true = `objectBoundingBox`), and `maskContentUnits`.
#[derive(Clone, Debug)]
struct MaskInfo {
    rect: [(f64, bool); 4],
    content_object_bbox: bool,
}

#[derive(Clone, Debug)]
enum Kind {
    Doc,
    Group,
    Defs,
    Path(PainterPath),
    Rect { rect: RectF, rx: f64, ry: f64 },
    Ellipse(RectF),
    Line((f64, f64), (f64, f64)),
    Polygon(Vec<(f64, f64)>),
    Polyline(Vec<(f64, f64)>),
    Text(TextNode),
    Mask(MaskInfo),
    Other,
}

#[derive(Clone, Debug)]
struct SvgNode {
    kind: Kind,
    style: Style,
    children: Vec<Rc<SvgNode>>,
    visible: bool,
    display_none: bool,
    mask_id: Option<String>,
    id: Option<String>,
}

pub struct SvgDocument {
    root: SvgNode,
    width: i32,
    height: i32,
    width_set: bool,
    height_set: bool,
    view_box: RectF,
    paint_servers: HashMap<String, Server>,
    /// `mask` elements by id: the nodes of the tree itself
    masks: HashMap<String, Rc<SvgNode>>,
    unsupported: Vec<String>,
    /// The drawing would not end, or not in a time the panel can wait: [`SvgDocument::render_scaled`] does not start it (the reason is
    /// in `unsupported`)
    refused: bool,
}

struct ParseCtx {
    paint_servers: HashMap<String, Server>,
    /// QtSvg features of the document this port does not have (strict: reported, never silently drawn differently)
    unsupported: Vec<String>,
    /// gradient stops copied so far because a gradient adds its own to those it takes by `xlink:href`
    stops_copied: usize,
}

/// Attribute set of one element after `style=""` has been merged (QSvgAttributes + css attributes).
struct Attrs<'a> {
    el: &'a Element,
    css: Vec<(String, String)>,
}

impl<'a> Attrs<'a> {
    fn new(el: &'a Element) -> Attrs<'a> {
        let mut css = Vec::new();
        if let Some(style) = el.attr("style") {
            for decl in style.split(';') {
                if let Some((k, v)) = decl.split_once(':') {
                    let k = k.trim();
                    let v = v.trim().trim_end_matches("!important").trim();
                    if !k.is_empty() {
                        css.push((k.to_string(), v.to_string()));
                    }
                }
            }
        }
        Attrs { el, css }
    }
    /// css wins over presentation attributes (parseStyle order); non-empty values only
    fn get(&self, name: &str) -> Option<&str> {
        for (k, v) in self.css.iter().rev() {
            if k == name && !v.is_empty() {
                return Some(v.as_str());
            }
        }
        self.el.attr(name).filter(|v| !v.is_empty())
    }
}

fn id_from_iri(iri: &str) -> Option<&str> {
    let t = iri.trim();
    t.strip_prefix('#')
}

fn id_from_func_iri(iri: &str) -> Option<&str> {
    let t = iri.trim();
    let r = t.strip_prefix("url(")?;
    let end = r.find(')')?;
    id_from_iri(&r[..end])
}

/// `resolveColor`: `Some(color)` or `None` (= inherit/invalid).
fn resolve_color(s: &str, current: Color) -> Option<Color> {
    let t = svg_trim(s);
    if t.is_empty() {
        return None;
    }
    match t.as_bytes()[0] {
        b'#' => {
            // qsvg_get_hex_rgb: #rrggbb / #rgb / #rrrgggbbb...
            let h = &t[1..];
            let dig: Option<Vec<u32>> = h.chars().map(|c| c.to_digit(16)).collect();
            let dig = dig?;
            match dig.len() {
                6 => Some(Color::rgb((dig[0] * 16 + dig[1]) as u8, (dig[2] * 16 + dig[3]) as u8, (dig[4] * 16 + dig[5]) as u8)),
                3 => Some(Color::rgb((dig[0] * 17) as u8, (dig[1] * 17) as u8, (dig[2] * 17) as u8)),
                _ => None,
            }
        }
        b'r' if t.len() >= 7 && t.ends_with(')') && t.starts_with("rgb(") => {
            let mut sv: &[u8] = &t.as_bytes()[4..];
            // `rgb(100%, 50%, 0%)`: the parts are of 255 (`resolveColor`)
            let plain = t.replace('%', " ");
            let percent = plain.len() == t.len() && plain != t;
            if percent {
                sv = &plain.as_bytes()[4..];
            }
            let mut compo = parse_numbers_list(&mut sv);
            if percent {
                compo.iter_mut().for_each(|c| *c = *c * 255.0 / 100.0);
            }
            if compo.len() == 3 {
                Some(Color::rgb(compo[0] as i32 as u8, compo[1] as i32 as u8, compo[2] as i32 as u8))
            } else {
                None
            }
        }
        b'c' if t == "currentColor" => Some(current),
        b'i' if t == "inherit" => None,
        _ => color_from_name(t),
    }
}

fn parse_numbers_list(s: &mut &[u8]) -> Vec<f64> {
    let mut points = Vec::new();
    while let Some(&c) = s.first() {
        if c.is_ascii_whitespace() {
            *s = &s[1..];
        } else {
            break;
        }
    }
    while let Some(&c) = s.first() {
        if !(is_digit(c) || c == b'-' || c == b'+' || c == b'.') {
            break;
        }
        points.push(to_double(s));
        skip_ws(s);
        if s.first() == Some(&b',') {
            *s = &s[1..];
        }
        skip_ws(s);
    }
    points
}

/// `setAlpha(opacity, &color)`
fn set_alpha(opacity: &str, color: &mut Color) {
    let v = view_to_double(opacity);
    let (op, ok) = match v {
        Some(v) => (v.clamp(0.0, 1.0), true),
        None => (0.0, false),
    };
    color.set_alpha_f(if ok { op } else { 1.0 });
}

fn parse_style(a: &Attrs<'_>, current_color: &mut Color, ctx: &ParseCtx) -> Style {
    let _ = ctx;
    let mut style = Style::default();
    // parseColor
    if let Some(cs) = a.get("color") {
        if let Some(rc) = resolve_color(cs, *current_color) {
            let mut c = rc;
            if let Some(op) = a.get("color-opacity") {
                set_alpha(op, &mut c);
            }
            *current_color = c;
        }
    }
    // parseBrush
    let fill = a.get("fill");
    let fill_rule = a.get("fill-rule");
    let fill_opacity = a.get("fill-opacity");
    if fill.is_some() || fill_rule.is_some() || fill_opacity.is_some() {
        let mut f = FillStyle::default();
        if let Some(r) = fill_rule {
            if r != "inherit" {
                if r == "evenodd" {
                    f.rule = Some(FillRule::OddEven);
                } else if r == "nonzero" {
                    f.rule = Some(FillRule::Winding);
                }
            }
        }
        if let Some(o) = fill_opacity {
            if o != "inherit" {
                f.opacity = Some(attr_to_double(Some(o)).clamp(0.0, 1.0));
            }
        }
        if let Some(fv) = fill {
            if fv != "inherit" {
                if fv.starts_with("url") {
                    if let Some(id) = id_from_func_iri(fv) {
                        f.paint = Some(PaintSpec::Server(id.to_string()));
                    }
                } else if fv != "none" {
                    if let Some(c) = resolve_color(fv, *current_color) {
                        f.paint = Some(PaintSpec::Brush(Brush::solid(c)));
                    }
                } else {
                    f.paint = Some(PaintSpec::Brush(Brush::none()));
                }
            }
        }
        style.fill = Some(f);
    }
    // parsePen
    let stroke = a.get("stroke");
    let sw = a.get("stroke-width");
    let sda = a.get("stroke-dasharray");
    let sdo = a.get("stroke-dashoffset");
    let slc = a.get("stroke-linecap");
    let slj = a.get("stroke-linejoin");
    let sml = a.get("stroke-miterlimit");
    let so = a.get("stroke-opacity");
    let ve = a.get("vector-effect");
    if stroke.is_some() || sw.is_some() || sda.is_some() || sdo.is_some() || slc.is_some() || slj.is_some() || sml.is_some() || so.is_some() || ve.is_some() {
        let mut s = StrokeStyle::default();
        if let Some(sv) = stroke {
            if sv != "inherit" {
                if sv.starts_with("url") {
                    if let Some(id) = id_from_func_iri(sv) {
                        s.paint = Some(PaintSpec::Server(id.to_string()));
                    }
                } else if sv != "none" {
                    if let Some(c) = resolve_color(sv, *current_color) {
                        s.paint = Some(PaintSpec::Brush(Brush::solid(c)));
                    }
                } else {
                    s.paint = Some(PaintSpec::Brush(Brush::none()));
                }
            }
        }
        if let Some(w) = sw {
            if w != "inherit" {
                s.width = Some(parse_length(w).0);
            }
        }
        // stroke-dasharray / dashoffset: not produced by the panel's pictures (dashing is not ported; reported by `render`)
        if let Some(j) = slj {
            s.join = match j {
                "miter" => Some(JoinStyle::SvgMiter),
                "round" => Some(JoinStyle::Round),
                "bevel" => Some(JoinStyle::Bevel),
                _ => None,
            };
        }
        if let Some(c) = slc {
            s.cap = match c {
                "butt" => Some(CapStyle::Flat),
                "round" => Some(CapStyle::Round),
                "square" => Some(CapStyle::Square),
                _ => None,
            };
        }
        if let Some(v) = ve {
            if v == "non-scaling-stroke" {
                s.vector_effect = Some(true);
            } else if v == "none" {
                s.vector_effect = Some(false);
            }
        }
        if let Some(m) = sml {
            if m != "inherit" {
                s.miter_limit = Some(attr_to_double(Some(m)));
            }
        }
        if let Some(o) = so {
            if o != "inherit" {
                s.opacity = Some(attr_to_double(Some(o)).clamp(0.0, 1.0));
            }
        }
        style.stroke = Some(s);
    }
    // parseFont
    {
        let family = a.get("font-family");
        let size = a.get("font-size").filter(|s| *s != "inherit").and_then(|s| {
            let (v, ty, ok) = parse_length(s);
            ok.then(|| convert_to_pixels(v, ty).min(f64::from(0xffff_u32)))
        });
        let weight = a.get("font-weight").and_then(|s| match s {
            "inherit" => None,
            "normal" => Some(400),
            "bold" => Some(700),
            other => other.trim().parse::<i32>().ok(),
        });
        let anchor = match a.get("text-anchor") {
            Some("start") => Some(Anchor::Start),
            Some("middle") => Some(Anchor::Middle),
            Some("end") => Some(Anchor::End),
            _ => None,
        };
        let italic = match a.get("font-style") {
            Some("normal") => Some(false),
            Some("italic" | "oblique") => Some(true),
            _ => None,
        };
        if family.is_some() || size.is_some() || weight.is_some() || anchor.is_some() || italic.is_some() {
            let family = family.filter(|f| *f != "inherit").map(|f| {
                let f = f.trim();
                let f = match f.strip_prefix('\'').or_else(|| f.strip_prefix('"')) {
                    Some(inner) => inner.strip_suffix('\'').or_else(|| inner.strip_suffix('"')).unwrap_or(inner),
                    None => f,
                };
                f.to_string()
            });
            style.font = Some(FontStyle { family, size, weight, italic, anchor });
        }
    }
    // parseTransform
    if let Some(t) = a.get("transform") {
        let m = parse_transform(t.trim());
        if !m.is_identity() {
            style.transform = Some(m);
        }
    }
    // parseOpacity
    if let Some(o) = a.get("opacity") {
        if let Some(v) = view_to_double(o) {
            style.opacity = Some(v.clamp(0.0, 1.0));
        }
    }
    style
}

fn display_none(a: &Attrs<'_>) -> bool {
    matches!(a.get("display").map(str::trim), Some("none"))
}

fn visibility(a: &Attrs<'_>, parent_visible: bool) -> bool {
    match a.get("visibility") {
        None | Some("inherit") => parent_visible,
        Some("hidden" | "collapse") => false,
        _ => true,
    }
}

fn create_rect(el: &Element) -> Option<Kind> {
    let width = el.attr("width").unwrap_or("");
    let height = el.attr("height").unwrap_or("");
    let (mut nw, ty, ok) = parse_length(width);
    if !ok {
        return None;
    }
    nw = convert_to_pixels(nw, ty);
    let (mut nh, ty2, ok2) = parse_length(height);
    if !ok2 {
        return None;
    }
    nh = convert_to_pixels(nh, ty2);
    let rx_s = el.attr("rx");
    let ry_s = el.attr("ry");
    let mut nrx = attr_to_double(rx_s);
    let mut nry = attr_to_double(ry_s);
    let bounds = RectF::new(attr_to_double(el.attr("x")), attr_to_double(el.attr("y")), nw, nh);
    if bounds.is_empty() {
        return None;
    }
    let rx_present = rx_s.is_some_and(|s| !s.is_empty());
    let ry_present = ry_s.is_some_and(|s| !s.is_empty());
    if rx_present && !ry_present {
        nry = nrx;
    } else if ry_present && !rx_present {
        nrx = nry;
    }
    if nrx > bounds.w / 2.0 {
        nrx = bounds.w / 2.0;
    }
    if nry > bounds.h / 2.0 {
        nry = bounds.h / 2.0;
    }
    nrx *= 100.0 / (bounds.w / 2.0);
    nry *= 100.0 / (bounds.h / 2.0);
    Some(Kind::Rect { rect: bounds, rx: nrx, ry: nry })
}

/// A `QSvgGradientPaint`: the gradient, its `gradientTransform` and the `xlink:href` it takes stops from.
#[derive(Clone, Debug)]
struct Server {
    gradient: LinearGradient,
    transform: Transform,
    href: Option<String>,
}

fn parse_gradient(el: &Element, ctx: &mut ParseCtx) -> Server {
    let conv = |v: Option<&str>, d: f64| -> f64 {
        match v {
            Some(s) if !s.is_empty() => {
                let (n, ty, _) = parse_length(s);
                if ty == LengthType::Percent { n / 100.0 } else { n }
            }
            _ => d,
        }
    };
    let (x1, y1, x2, y2) = (conv(el.attr("x1"), 0.0), conv(el.attr("y1"), 0.0), conv(el.attr("x2"), 1.0), conv(el.attr("y2"), 0.0));
    let mut g = LinearGradient::new(x1, y1, x2, y2);
    g.color_interpolation = false;
    let mut stops_set = false;
    // xlink:href inheritance of stops
    let href = el.attr("xlink:href").and_then(id_from_iri).map(str::to_string);
    let mut transform = Transform::new();
    if let Some(h) = &href {
        if let Some(inh) = ctx.paint_servers.get(h) {
            g.stops = Arc::clone(&inh.gradient.stops);
            stops_set = !inh.gradient.stops.is_empty();
            transform = inh.transform.clone();
        }
    }
    let own_stop = |child: &XmlNode| matches!(child, XmlNode::Element(e) if e.name == "stop");
    if stops_set && el.children.iter().any(own_stop) {
        ctx.stops_copied = ctx.stops_copied.saturating_add(g.stops.len());
        if ctx.stops_copied > STOPS_COPIED_MAX {
            ctx.unsupported.push("gradients that copy too many stops of others".into());
            return Server { gradient: g, transform, href };
        }
    }
    if let Some(tr) = el.attr("gradientTransform").filter(|s| !s.is_empty()) {
        transform = parse_transform(tr);
    }
    if let Some(sp) = el.attr("spreadMethod") {
        g.spread = match sp {
            "pad" => Spread::Pad,
            "reflect" => Spread::Reflect,
            "repeat" => Spread::Repeat,
            _ => g.spread,
        };
    }
    let units = el.attr("gradientUnits").unwrap_or("");
    if units.is_empty() || units == "objectBoundingBox" {
        g.object_mode = true;
    }
    let mut current = Color::rgb(0, 0, 0);
    if let Some(cs) = el.attr("color") {
        if let Some(c) = resolve_color(cs, current) {
            current = c;
        }
    }
    for child in &el.children {
        let XmlNode::Element(st) = child else { continue };
        if st.name != "stop" {
            continue;
        }
        let a = Attrs::new(st);
        if let Some(cs) = a.get("color") {
            if let Some(c) = resolve_color(cs, current) {
                current = c;
            }
        }
        let offset_s = a.get("offset").unwrap_or("");
        let (mut offset, ty, ok) = if offset_s.is_empty() { (0.0, LengthType::Px, false) } else { parse_length(offset_s) };
        if ty == LengthType::Percent {
            offset /= 100.0;
        }
        if !ok {
            offset = 0.0;
        }
        let stop_opacity = a.get("stop-opacity");
        // constructColor(stop-color, stop-opacity); an unresolvable colour is black with the stop opacity applied
        let mut color = a.get("stop-color").and_then(|s| resolve_color(s, current)).unwrap_or(Color::rgb(0, 0, 0));
        if let Some(op) = stop_opacity {
            set_alpha(op, &mut color);
        }
        offset = offset.clamp(0.0, 1.0);
        if stops_set {
            let last = g.stops[g.stops.len() - 1].0;
            if offset <= last {
                offset = last + f64::from(f32::EPSILON);
            }
        }
        if offset > 1.0 {
            let n = g.stops.len();
            if n == 1 || g.stops[n - 2].0 < 1.0 - f64::from(f32::EPSILON) {
                Arc::make_mut(&mut g.stops)[n - 1].0 = 1.0 - f64::from(f32::EPSILON);
            }
            offset = 1.0;
        }
        g.set_color_at(offset, color);
        stops_set = true;
    }
    Server { gradient: g, transform, href }
}

fn build_node(el: &Element, parent_visible: bool, mut current_color: Color, ctx: &mut ParseCtx, ctx_view_box: RectF, depth: u32) -> Option<SvgNode> {
    if depth > 256 {
        return None;
    }
    let a = Attrs::new(el);
    // whitelist of what this port translates (the panel's generators and the Papirus icons); anything else is reported
    const KNOWN: [&str; 17] = ["svg", "g", "defs", "path", "rect", "circle", "ellipse", "line", "polygon", "polyline", "text", "mask", "linearGradient", "stop", "title", "desc", "metadata"];
    if !KNOWN.contains(&el.name.as_str()) {
        ctx.unsupported.push(format!("element <{}>", el.name));
    }
    for name in ["stroke-dasharray", "clip-path", "filter", "marker-start", "marker-mid", "marker-end", "mix-blend-mode"] {
        if a.get(name).is_some_and(|v| v != "none") {
            ctx.unsupported.push(format!("attribute {name}"));
        }
    }
    let mut kind = match el.name.as_str() {
        "svg" => Kind::Doc,
        "g" => Kind::Group,
        "defs" => Kind::Defs,
        "path" => {
            let mut p = parse_path(el.attr("d").unwrap_or(""), true)?;
            p.set_fill_rule(FillRule::Winding);
            Kind::Path(p)
        }
        "rect" => create_rect(el)?,
        "circle" => {
            let (cx, cy, r) = (attr_to_double(el.attr("cx")), attr_to_double(el.attr("cy")), attr_to_double(el.attr("r")));
            if r < 0.0 {
                return None;
            }
            Kind::Ellipse(RectF::new(cx - r, cy - r, r * 2.0, r * 2.0))
        }
        "ellipse" => {
            let (cx, cy) = (attr_to_double(el.attr("cx")), attr_to_double(el.attr("cy")));
            let (rx, ry) = (attr_to_double(el.attr("rx")), attr_to_double(el.attr("ry")));
            Kind::Ellipse(RectF::new(cx - rx, cy - ry, rx * 2.0, ry * 2.0))
        }
        "line" => Kind::Line(
            (attr_to_double(el.attr("x1")), attr_to_double(el.attr("y1"))),
            (attr_to_double(el.attr("x2")), attr_to_double(el.attr("y2"))),
        ),
        "polygon" | "polyline" => {
            let mut s: &[u8] = el.attr("points").unwrap_or("").as_bytes();
            let nums = parse_numbers_list(&mut s);
            if nums.len() < 4 {
                return None;
            }
            let pts: Vec<(f64, f64)> = nums.as_chunks::<2>().0.iter().map(|c| (c[0], c[1])).collect();
            if el.name == "polygon" { Kind::Polygon(pts) } else { Kind::Polyline(pts) }
        }
        "text" => {
            let (x, _, _) = parse_length(el.attr("x").unwrap_or(""));
            let (y, _, _) = parse_length(el.attr("y").unwrap_or(""));
            let mut chunks = Vec::new();
            text_chunks(el, &mut chunks);
            Kind::Text(TextNode { coord: (x, y), chunks })
        }
        "mask" => create_mask(el, ctx_view_box)?,
        _ => Kind::Other,
    };
    let style = parse_style(&a, &mut current_color, ctx);
    let visible = visibility(&a, parent_visible);
    let mask_id = a.get("mask").and_then(id_from_func_iri).map(str::to_string);
    let id = el.attr("id").or_else(|| el.attr("xml:id")).map(str::to_string);
    let mut children = Vec::new();
    if matches!(kind, Kind::Doc | Kind::Group | Kind::Defs | Kind::Mask(_)) {
        for c in &el.children {
            let XmlNode::Element(ce) = c else { continue };
            match ce.name.as_str() {
                "linearGradient" => {
                    let g = parse_gradient(ce, ctx);
                    if let Some(id) = ce.attr("id") {
                        ctx.paint_servers.insert(id.to_string(), g);
                    }
                }
                "radialGradient" | "solidColor" | "pattern" => {
                    // paint servers the panel's pictures do not use
                    ctx.unsupported.push(format!("paint server <{}>", ce.name));
                }
                _ => {
                    if let Some(n) = build_node(ce, visible, current_color, ctx, ctx_view_box, depth + 1) {
                        // QtSvg creates no node for elements it only parses (title, desc, metadata, unknown ones)
                        if !matches!(n.kind, Kind::Other) {
                            children.push(Rc::new(n));
                        }
                    }
                }
            }
        }
    }
    if matches!(kind, Kind::Other) {
        // unknown element: skipped (children too), like the handler's skip stack
        kind = Kind::Other;
    }
    Some(SvgNode {
        kind,
        style,
        children,
        visible,
        display_none: display_none(&a),
        mask_id,
        id,
    })
}

/// `createMaskNode` (qsvghandler.cpp 2150)
fn create_mask(el: &Element, view_box: RectF) -> Option<Kind> {
    let mu_user = el.attr("maskUnits").is_some_and(|s| s.contains("userSpaceOnUse"));
    let mcu_object = el.attr("maskContentUnits").is_some_and(|s| s.contains("objectBoundingBox"));
    let mut rect = [(0.0, true); 4];
    let defaults = [-0.1, -0.1, 1.2, 1.2];
    let names = ["x", "y", "width", "height"];
    let dims = [view_box.w, view_box.h, view_box.w, view_box.h];
    for i in 0..4 {
        let s = el.attr(names[i]).unwrap_or("");
        let (v, ty, ok) = parse_length(s);
        let v = convert_to_pixels(v, ty);
        if s.is_empty() || !ok {
            rect[i] = (defaults[i], true);
        } else if ty == LengthType::Percent && mu_user {
            rect[i] = (v / 100.0 * dims[i], !mu_user);
        } else if ty == LengthType::Percent {
            rect[i] = (v / 100.0, !mu_user);
        } else {
            rect[i] = (v, !mu_user);
        }
    }
    let bounds = RectF::new(rect[0].0, rect[1].0, rect[2].0, rect[3].0);
    if bounds.is_empty() {
        return None;
    }
    Some(Kind::Mask(MaskInfo { rect, content_object_bbox: mcu_object }))
}

fn parse_view_box(s: &str) -> Option<RectF> {
    let mut v: &[u8] = s.as_bytes();
    let nums = parse_numbers_array(&mut v, "");
    if nums.len() == 4 {
        Some(RectF::new(nums[0], nums[1], nums[2], nums[3]))
    } else {
        None
    }
}

fn collect_masks(n: &SvgNode, out: &mut HashMap<String, Rc<SvgNode>>) {
    for c in &n.children {
        if let (Kind::Mask(_), Some(id)) = (&c.kind, &c.id) {
            out.insert(id.clone(), Rc::clone(c));
        }
        collect_masks(c, out);
    }
}

/// The most stops the gradients of one file may copy from each other.
const STOPS_COPIED_MAX: usize = 100_000;

/// The most nodes one picture may draw, each counted as often as it is drawn: a node under a mask draws the content of the mask, and
/// that may be masked in turn, so a short file can ask for any number.
const DRAWINGS_MAX: u64 = 100_000;

/// What drawing a node or the content of a mask takes.
#[derive(Clone, Copy, Default)]
struct Load {
    /// nodes drawn
    drawings: u64,
    /// nodes and masks drawn inside each other at the deepest place, that is, how deep the drawing calls itself
    nesting: usize,
}

impl Load {
    fn and(self, other: Load) -> Load {
        Load { drawings: self.drawings.saturating_add(other.drawings), nesting: self.nesting.max(other.nesting) }
    }
}

/// Counts what a document asks the painter for before anything is drawn. Each mask is counted once.
struct Counting<'a> {
    masks: &'a HashMap<String, Rc<SvgNode>>,
    /// `None`: being counted now
    counted: HashMap<&'a str, Option<Load>>,
}

impl<'a> Counting<'a> {
    /// Why the painter must not start on this document, if it must not.
    fn refusal(root: &'a SvgNode, masks: &'a HashMap<String, Rc<SvgNode>>) -> Result<(), String> {
        let mut counting = Counting { masks, counted: HashMap::new() };
        for id in masks.keys() {
            counting.mask(id, 0)?;
        }
        let drawings = counting.nodes(&root.children, 0)?.drawings;
        if drawings > DRAWINGS_MAX {
            return Err(format!("{drawings} nodes to draw, masks included (at most {DRAWINGS_MAX})"));
        }
        Ok(())
    }

    /// `depth`: how deep inside each other the nodes are drawn. The parser bounds the nesting of the elements; masks that use masks add
    /// theirs to it.
    fn nodes(&mut self, nodes: &'a [Rc<SvgNode>], depth: usize) -> Result<Load, String> {
        nodes.iter().try_fold(Load::default(), |sum, n| Ok(sum.and(self.node(n, depth)?)))
    }

    fn node(&mut self, n: &'a SvgNode, depth: usize) -> Result<Load, String> {
        if !n.visible || n.display_none || matches!(n.kind, Kind::Defs | Kind::Mask(_)) {
            // not drawn
            return Ok(Load::default());
        }
        Self::fits(depth)?;
        let mask = n.mask_id.as_deref().map_or(Ok(Load::default()), |id| self.mask(id, depth + 1))?;
        let inside = mask.and(self.nodes(&n.children, depth + 1)?);
        Ok(Load { drawings: inside.drawings.saturating_add(1), nesting: inside.nesting + 1 })
    }

    fn mask(&mut self, id: &'a str, depth: usize) -> Result<Load, String> {
        match self.counted.get(id) {
            Some(Some(load)) => {
                Self::fits(depth + load.nesting)?;
                return Ok(*load);
            }
            Some(None) => return Err("mask that uses itself".into()),
            None => {}
        }
        // `mask="url(#none)"`: drawn without one
        let Some(mask) = self.masks.get(id) else { return Ok(Load::default()) };
        self.counted.insert(id, None);
        let inside = self.nodes(&mask.children, depth + 1)?;
        let load = Load { nesting: inside.nesting + 1, ..inside };
        self.counted.insert(id, Some(load));
        Ok(load)
    }

    fn fits(depth: usize) -> Result<(), String> {
        if depth > xml::MAX_DEPTH { Err(format!("groups and masks nested deeper than {}", xml::MAX_DEPTH)) } else { Ok(()) }
    }
}

impl SvgDocument {
    /// `QSvgRenderer::load(QByteArray)`.
    ///
    /// # Errors
    /// Returns a message when the XML is malformed or has no `<svg>` root.
    pub fn parse(data: &[u8]) -> Result<SvgDocument, String> {
        let text = std::str::from_utf8(data).map_err(|e| e.to_string())?;
        let root = xml::parse(text).map_err(|e| e.0)?;
        if root.name != "svg" {
            return Err("root is not <svg>".into());
        }
        let width_s = root.attr("width").unwrap_or("");
        let height_s = root.attr("height").unwrap_or("");
        let mut width = 0.0;
        let mut height = 0.0;
        let mut ty = LengthType::Px;
        let (mut w_set, mut h_set) = (false, false);
        let mut size_w = 0;
        let mut size_h = 0;
        if !width_s.is_empty() {
            let (w, t, _) = parse_length(width_s);
            ty = t;
            width = if ty != LengthType::Pt { convert_to_pixels(w, ty) } else { w };
            size_w = width as i32;
            w_set = true;
        }
        if !height_s.is_empty() {
            let (h, t, _) = parse_length(height_s);
            ty = t;
            height = if ty != LengthType::Pt { convert_to_pixels(h, ty) } else { h };
            size_h = height as i32;
            h_set = true;
        }
        let view_box = if let Some(vb) = root.attr("viewBox").and_then(parse_view_box) {
            vb
        } else if width != 0.0 && height != 0.0 {
            if ty == LengthType::Pt {
                RectF::new(0.0, 0.0, convert_to_pixels(width, ty), convert_to_pixels(height, ty))
            } else {
                RectF::new(0.0, 0.0, width, height)
            }
        } else {
            RectF::new(0.0, 0.0, 0.0, 0.0)
        };
        let mut ctx = ParseCtx { paint_servers: HashMap::new(), unsupported: Vec::new(), stops_copied: 0 };
        let node = build_node(&root, true, Color::rgb(0, 0, 0), &mut ctx, view_box, 0).ok_or("bad root")?;
        let mut masks = HashMap::new();
        collect_masks(&node, &mut masks);
        let refusal = Counting::refusal(&node, &masks).err();
        let refused = refusal.is_some();
        if let Some(reason) = refusal {
            crate::log::warn("svg-refused", &[("reason", &reason)]);
            ctx.unsupported.push(reason);
        }
        Ok(SvgDocument { root: node, width: size_w, height: size_h, width_set: w_set, height_set: h_set, view_box, paint_servers: ctx.paint_servers, masks, unsupported: ctx.unsupported, refused })
    }

    /// `QSvgDocument::size()` (integer default size).
    #[must_use]
    pub fn size(&self) -> (i32, i32) {
        if self.width <= 0 || self.height <= 0 || !self.width_set || !self.height_set {
            // m_size.isEmpty(): viewBox().size().toSize()
            return (super::color::q_round(self.view_box.w), super::color::q_round(self.view_box.h));
        }
        (self.width, self.height)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// drawing

struct States {
    fill_opacity: f64,
    stroke_opacity: f64,
    fill_rule: FillRule,
    font: FontSpec,
    anchor: Anchor,
}

impl States {
    fn new() -> States {
        States { fill_opacity: 1.0, stroke_opacity: 1.0, fill_rule: FillRule::Winding, font: FontSpec::default(), anchor: Anchor::Start }
    }
}

struct Saved {
    brush: Option<Brush>,
    pen: Option<Pen>,
    world: Option<Transform>,
    opacity: Option<f64>,
    fill_opacity: f64,
    stroke_opacity: f64,
    fill_rule: FillRule,
    font: Option<(FontSpec, Anchor)>,
}

impl SvgDocument {
    fn server_brush(&self, id: &str) -> Brush {
        match self.paint_servers.get(id) {
            Some(server) => {
                let mut g = server.gradient.clone();
                // QSvgGradientPaint::resolveStops: stops of the linked gradient when this one has none
                let mut link = server.href.clone();
                let mut visited = vec![id.to_string()];
                while g.stops.is_empty() {
                    let Some(l) = link.take() else { break };
                    if visited.contains(&l) {
                        break;
                    }
                    let Some(next) = self.paint_servers.get(&l) else { break };
                    g.stops = Arc::clone(&next.gradient.stops);
                    visited.push(l);
                    link = next.href.clone();
                }
                // if the gradient is marked as empty, insert transparent black
                if g.stops.is_empty() {
                    g.stops = Arc::new(vec![(0.0, Color::TRANSPARENT)]);
                }
                Brush { style: BrushStyle::LinearGradient(g), transform: server.transform.clone() }
            }
            None => Brush::none(),
        }
    }

    /// `QSvgStaticStyle::apply`
    fn apply_style(&self, style: &Style, p: &mut Painter<'_>, st: &mut States) -> Saved {
        let mut saved = Saved { brush: None, pen: None, world: None, opacity: None, fill_opacity: st.fill_opacity, stroke_opacity: st.stroke_opacity, fill_rule: st.fill_rule, font: None };
        if let Some(f) = &style.fill {
            saved.brush = Some(p.brush().clone());
            if let Some(r) = f.rule {
                st.fill_rule = r;
            }
            if let Some(paint) = &f.paint {
                match paint {
                    PaintSpec::Brush(b) => p.set_brush(b.clone()),
                    PaintSpec::Server(id) => p.set_brush(self.server_brush(id)),
                }
            }
            if let Some(o) = f.opacity {
                st.fill_opacity = o;
            }
        }
        if let Some(s) = &style.stroke {
            saved.pen = Some(p.pen().clone());
            let mut pen = p.pen().clone();
            if let Some(o) = s.opacity {
                st.stroke_opacity = o;
            }
            if let Some(paint) = &s.paint {
                pen.brush = match paint {
                    PaintSpec::Brush(b) => b.clone(),
                    PaintSpec::Server(id) => self.server_brush(id),
                };
            }
            if let Some(w) = s.width {
                pen.width = w;
            }
            if let Some(c) = s.cap {
                pen.cap = c;
            }
            if let Some(j) = s.join {
                pen.join = j;
            }
            if let Some(m) = s.miter_limit {
                pen.miter_limit = m;
            }
            pen.cosmetic = s.vector_effect.unwrap_or(false);
            p.set_pen(pen);
        }
        if let Some(f) = &style.font {
            // QSvgFontStyle::apply
            saved.font = Some((st.font.clone(), st.anchor));
            if let Some(a) = f.anchor {
                st.anchor = a;
            }
            if let Some(fam) = &f.family {
                st.font.families = vec![fam.clone()];
            }
            if let Some(s) = f.size {
                st.font.point_size = s;
            }
            if let Some(w) = f.weight {
                st.font.weight = w.clamp(100, 900);
            }
            if let Some(i) = f.italic {
                st.font.italic = i;
            }
        }
        if let Some(t) = &style.transform {
            saved.world = Some(p.world_transform());
            p.set_world_transform(t, true);
        }
        if let Some(o) = style.opacity {
            let old = p.opacity();
            saved.opacity = Some(old);
            p.set_opacity(o * old);
        }
        saved
    }

    fn revert_style(&self, saved: Saved, p: &mut Painter<'_>, st: &mut States) {
        if let Some(b) = saved.brush {
            p.set_brush(b);
        }
        if let Some(pen) = saved.pen {
            p.set_pen(pen);
        }
        if let Some(w) = saved.world {
            p.set_world_transform(&w, false);
        }
        if let Some(o) = saved.opacity {
            p.set_opacity(o);
        }
        if let Some((f, a)) = saved.font {
            st.font = f;
            st.anchor = a;
        }
        st.fill_opacity = saved.fill_opacity;
        st.stroke_opacity = saved.stroke_opacity;
        st.fill_rule = saved.fill_rule;
    }

    fn separate_fill_stroke(&self, node: &SvgNode, p: &Painter<'_>, st: &States) -> bool {
        match &node.kind {
            Kind::Ellipse(_) | Kind::Rect { .. } | Kind::Text(_) | Kind::Polygon(_) | Kind::Polyline(_) => true,
            Kind::Path(_) => !fuzzy_compare(st.fill_opacity, st.stroke_opacity) || fuzzy_is_null(p.pen().width),
            _ => false,
        }
    }

    fn draw_command(&self, node: &SvgNode, p: &mut Painter<'_>, st: &mut States) {
        match &node.kind {
            Kind::Group => {
                for c in &node.children {
                    if c.visible && !c.display_none {
                        self.draw_node(c, p, st);
                    }
                }
            }
            Kind::Path(path) => {
                let old_opacity = p.opacity();
                let one_pass = !self.separate_fill_stroke(node, p, st);
                if one_pass {
                    p.set_opacity(old_opacity * st.fill_opacity);
                }
                let mut path = path.clone();
                path.set_fill_rule(st.fill_rule);
                let br = path.control_point_rect();
                if br.is_null() && p.pen().cap != CapStyle::Flat {
                    p.unsupported.push("drawPoint".into());
                } else {
                    p.draw_path(&path);
                }
                if one_pass {
                    p.set_opacity(old_opacity);
                }
            }
            Kind::Rect { rect, rx, ry } => {
                if *rx != 0.0 || *ry != 0.0 {
                    p.draw_rounded_rect_relative(RoundedRect { rect: *rect, x_radius: *rx, y_radius: *ry });
                } else {
                    p.draw_rect(*rect);
                }
            }
            Kind::Ellipse(r) => p.draw_ellipse(*r),
            Kind::Text(tn) => {
                svgtext::draw_helper(p, tn, &st.font, st.anchor, false);
            }
            Kind::Line(p1, p2) => {
                if p.pen().width != 0.0 {
                    let old = p.opacity();
                    p.set_opacity(old * st.stroke_opacity);
                    let eq = |a: f64, b: f64| if a == 0.0 || b == 0.0 { fuzzy_is_null(a - b) } else { fuzzy_compare(a, b) };
                    if eq(p1.0, p2.0) && eq(p1.1, p2.1) && p.pen().cap != CapStyle::Flat {
                        p.unsupported.push("drawPoint".into());
                    } else {
                        p.draw_line(*p1, *p2);
                    }
                    p.set_opacity(old);
                }
            }
            Kind::Polygon(poly) => {
                if poly_bounding_is_null(poly) && p.pen().cap != CapStyle::Flat {
                    p.unsupported.push("drawPoint".into());
                } else {
                    p.draw_polygon(poly, st.fill_rule == FillRule::Winding, false);
                }
            }
            Kind::Polyline(poly) => {
                if !p.brush().is_none() {
                    p.draw_polygon(poly, st.fill_rule == FillRule::Winding, false);
                } else if poly_bounding_is_null(poly) && p.pen().cap != CapStyle::Flat {
                    p.unsupported.push("drawPoint".into());
                } else {
                    p.draw_polygon(poly, false, true);
                }
            }
            Kind::Mask(_) => {}
            Kind::Doc | Kind::Defs | Kind::Other => {}
        }
    }


    /// `QSvgNode::bounds(p, states)` / `decoratedBounds`: the node's style applied around `internalBounds`.
    fn node_bounds(&self, node: &SvgNode, p: &mut Painter<'_>, st: &mut States, decorated: bool) -> Option<RectF> {
        let saved = self.apply_style(&node.style, p, st);
        let r = self.internal_bounds(node, p, st, decorated);
        self.revert_style(saved, p, st);
        r
    }

    /// `QSvgNode::internalBounds` (`decorated`: `decoratedInternalBounds`, i.e. `BoundsMode::IncludeMiterLimit`) for the node
    /// kinds this port draws; `None` for the others (reported as unsupported by the caller).
    fn internal_bounds(&self, node: &SvgNode, p: &mut Painter<'_>, st: &mut States, decorated: bool) -> Option<RectF> {
        let join = if decorated { Some((p.pen().join, p.pen().miter_limit)) } else { None };
        let sw = stroke_width(p);
        let t = p.world_transform();
        match &node.kind {
            Kind::Doc | Kind::Group | Kind::Defs | Kind::Mask(_) => {
                let mut bounds = RectF::new(0.0, 0.0, 0.0, 0.0);
                for c in &node.children {
                    bounds = bounds::united(bounds, self.node_bounds(c, p, st, decorated)?);
                }
                Some(bounds)
            }
            Kind::Path(path) => {
                if fuzzy_is_null(sw) {
                    bounds::map_path(&t, path).map(|m| bounds::path_bounding_rect(&m))
                } else {
                    Some(bounds::bounds_on_stroke(&t, path, sw, join))
                }
            }
            Kind::Rect { rect, .. } => {
                if fuzzy_is_null(sw) {
                    Some(t.map_rect(*rect))
                } else {
                    let mut path = PainterPath::new();
                    path.add_rect(*rect);
                    Some(bounds::bounds_on_stroke(&t, &path, sw, join))
                }
            }
            Kind::Ellipse(r) => {
                let path = bounds::ellipse_path(*r);
                if fuzzy_is_null(sw) {
                    bounds::map_path(&t, &path).map(|m| bounds::path_bounding_rect(&m))
                } else {
                    Some(bounds::bounds_on_stroke(&t, &path, sw, join))
                }
            }
            Kind::Text(tn) => {
                let brect = svgtext::draw_helper(p, tn, &st.font, st.anchor, true).unwrap_or(RectF::new(0.0, 0.0, 0.0, 0.0));
                Some(t.map_rect(brect))
            }
            Kind::Line(p1, p2) => Some(open_bounds(&t, &[*p1, *p2], sw, join)),
            Kind::Polyline(poly) => Some(open_bounds(&t, poly, sw, join)),
            Kind::Polygon(poly) => {
                if fuzzy_is_null(sw) {
                    let mapped: Vec<(f64, f64)> = poly.iter().map(|q| t.map(q.0, q.1)).collect();
                    Some(poly_bounding_rect(&mapped))
                } else {
                    let mut path = PainterPath::new();
                    path.move_to(poly[0].0, poly[0].1);
                    for q in &poly[1..] {
                        path.line_to(q.0, q.1);
                    }
                    Some(bounds::bounds_on_stroke(&t, &path, sw, join))
                }
            }
            Kind::Other => None,
        }
    }

    /// `QSvgNode::requiresGroupRendering`
    fn requires_group_rendering(node: &SvgNode) -> bool {
        matches!(node.kind, Kind::Group) && node.children.len() > 1
    }

    /// `QSvgNode::drawIntoBuffer(p, states, boundsRect)`
    fn draw_into_buffer(&self, node: &SvgNode, p: &mut Painter<'_>, st: &mut States, x: i32, y: i32, w: i32, h: i32) -> Option<Image> {
        let Some(mut proxy) = Image::try_new(w, h) else {
            p.unsupported.push("group buffer larger than the picture can address".into());
            return None;
        };
        let t = p.world_transform();
        let mut pp = Painter::new(&mut proxy);
        pp.set_pen(p.pen().clone());
        pp.set_brush(p.brush().clone());
        pp.set_antialiasing(p.is_antialiased());
        pp.translate(-f64::from(x), -f64::from(y));
        pp.set_world_transform(&t, true);
        if self.separate_fill_stroke(node, &pp, st) {
            self.fill_then_stroke(node, &mut pp, st);
        } else {
            self.draw_command(node, &mut pp, st);
        }
        p.unsupported.append(&mut pp.unsupported);
        Some(proxy)
    }

    /// The part of the aligned rectangle `[xmin, xmax) x [ymin, ymax)` (device pixels) that lies inside the target picture, as
    /// `(x, y, w, h)`; `None` when it is empty. Content outside the picture is never seen, so an intermediate buffer never needs
    /// more than this, whatever coordinates the file holds.
    fn visible_part(p: &Painter<'_>, xmin: i32, xmax: i32, ymin: i32, ymax: i32) -> Option<(i32, i32, i32, i32)> {
        let (x0, y0) = (xmin.max(0), ymin.max(0));
        let (x1, y1) = (xmax.min(p.image.width), ymax.min(p.image.height));
        (x1 > x0 && y1 > y0).then_some((x0, y0, x1 - x0, y1 - y0))
    }

    /// The group rendering branch of `QSvgNode::draw` (qsvgnode.cpp 88-107): the node is drawn into a buffer and composed with
    /// the painter's opacity.
    fn draw_group_rendering(&self, node: &SvgNode, p: &mut Painter<'_>, st: &mut States) {
        let xf = p.world_transform();
        p.reset_transform();
        let Some(local) = self.internal_bounds_decorated(node, p, st) else {
            p.unsupported.push("group bounds of a node kind the port does not have".into());
            p.set_world_transform(&xf, false);
            return;
        };
        let mut b = xf.map_rect(local);
        // adding safety border needed because of the antialiazing effects
        let dx = (b.w * 0.1) as i32;
        let dy = (b.h * 0.1) as i32;
        b = RectF::new(b.x - f64::from(dx), b.y - f64::from(dy), b.w + f64::from(dx) + f64::from(dx), b.h + f64::from(dy) + f64::from(dy));
        p.set_world_transform(&xf, false);
        // QRectF::toAlignedRect
        let xmin = b.x.floor() as i32;
        let xmax = (b.x + b.w).ceil() as i32;
        let ymin = b.y.floor() as i32;
        let ymax = (b.y + b.h).ceil() as i32;
        let Some((xmin, ymin, bw, bh)) = Self::visible_part(p, xmin, xmax, ymin, ymax) else {
            return;
        };
        let Some(proxy) = self.draw_into_buffer(node, p, st, xmin, ymin, bw, bh) else {
            return;
        };
        // applyBufferToCanvas
        let xf = p.world_transform();
        p.reset_transform();
        p.draw_image_over(xmin, ymin, &proxy);
        p.set_world_transform(&xf, false);
    }

    /// `QSvgNode::decoratedInternalBounds` (no filters in this port).
    fn internal_bounds_decorated(&self, node: &SvgNode, p: &mut Painter<'_>, st: &mut States) -> Option<RectF> {
        self.internal_bounds(node, p, st, true)
    }

    /// `internalBounds` as the mask code needs it (`createMask` uses `targetNode->internalBounds(p, states)`).
    fn mask_target_bounds(&self, node: &SvgNode, p: &mut Painter<'_>, st: &mut States) -> Option<RectF> {
        self.internal_bounds(node, p, st, false)
    }

    /// `QSvgNode::drawWithMask` with `QSvgMask::createMask(p, states, targetNode, &boundsRect)` (qsvgnode.cpp 107-150,
    /// qsvgstructure.cpp 775-866).
    fn draw_with_mask(&self, node: &SvgNode, mask: &SvgNode, p: &mut Painter<'_>, st: &mut States) {
        let Kind::Mask(info) = &mask.kind else { return };
        // createMask(p, states, targetNode, globalRect)
        let t = p.world_transform();
        p.reset_transform();
        let Some(basic) = self.mask_target_bounds(node, p, st) else {
            p.unsupported.push("mask on this node kind (QSvgNode::internalBounds)".into());
            p.set_world_transform(&t, false);
            return;
        };
        let global = t.map_rect(basic);
        p.set_world_transform(&t, false);
        let local = basic;
        // QRectF::toAlignedRect
        let xmin = global.x.floor() as i32;
        let xmax = (global.x + global.w).ceil() as i32;
        let ymin = global.y.floor() as i32;
        let ymax = (global.y + global.h).ceil() as i32;
        let Some((xmin, ymin, bw, bh)) = Self::visible_part(p, xmin, xmax, ymin, ymax) else {
            return;
        };
        let Some(mut mask_img) = Image::try_new(bw, bh) else {
            p.unsupported.push("mask buffer larger than the picture can address".into());
            return;
        };
        {
            let mut mp = Painter::new(&mut mask_img);
            mp.set_pen(Pen::svg_default());
            mp.set_brush(Brush::solid(Color::rgb(0, 0, 0)));
            mp.set_antialiasing(true);
            let mut ms = States::new();
            // applyStyleRecursive: the document's style, then the mask's own
            let s_root = self.apply_style(&self.root.style, &mut mp, &mut ms);
            let s_mask = self.apply_style(&mask.style, &mut mp, &mut ms);
            mp.reset_transform();
            mp.translate(-f64::from(xmin), -f64::from(ymin));
            mp.set_world_transform(&t, true);
            let old_t = mp.world_transform();
            if info.content_object_bbox {
                mp.translate(local.x, local.y);
                mp.scale(local.w, local.h);
            }
            for c in &mask.children {
                if c.visible && !c.display_none {
                    self.draw_node(c, &mut mp, &mut ms);
                }
            }
            // luminanceToAlpha times alpha (the buffer is RGBA8888 in Qt: bytes R G B A read back as QRgb = swapped R/B)
            for px in mask_img_data(&mut mp).iter_mut() {
                let a = *px >> 24;
                let r = (*px >> 16) & 0xff;
                let g = (*px >> 8) & 0xff;
                let b = *px & 0xff;
                // qRed(line[j]) of RGBA8888 memory is the B byte, qBlue the R byte
                let (qr, qg, qb) = (b, g, r);
                let (rc, gc, bc) = (0.2125f64, 0.7154f64, 0.0721f64);
                let alpha = (255.0 - (f64::from(qr) * rc + f64::from(qg) * gc + f64::from(qb) * bc) * f64::from(a) / 255.0) as i32;
                *px = (alpha as u32) << 24;
            }
            // the clip rectangle drawn inverted in black
            let clip_rect = RectF::new(
                if info.rect[0].1 { local.x + info.rect[0].0 * local.w } else { info.rect[0].0 },
                if info.rect[1].1 { local.y + info.rect[1].0 * local.h } else { info.rect[1].0 },
                if info.rect[2].1 { info.rect[2].0 * local.w } else { info.rect[2].0 },
                if info.rect[3].1 { info.rect[3].0 * local.h } else { info.rect[3].0 },
            );
            let mut clip_path = PainterPath::new();
            clip_path.set_fill_rule(FillRule::OddEven);
            clip_path.add_rect(RectF::new(-10.0, -10.0, f64::from(bw) + 30.0, f64::from(bh) + 30.0));
            let corners = [
                (clip_rect.x, clip_rect.y),
                (clip_rect.x + clip_rect.w, clip_rect.y),
                (clip_rect.x + clip_rect.w, clip_rect.y + clip_rect.h),
                (clip_rect.x, clip_rect.y + clip_rect.h),
                (clip_rect.x, clip_rect.y),
            ];
            let mapped: Vec<(f64, f64)> = corners.iter().map(|c| old_t.map(c.0, c.1)).collect();
            clip_path.move_to(mapped[0].0, mapped[0].1);
            for c in &mapped[1..] {
                clip_path.line_to(c.0, c.1);
            }
            mp.reset_transform();
            mp.fill_path(&clip_path, &Brush::solid(Color::rgb(0, 0, 0)));
            self.revert_style(s_mask, &mut mp, &mut ms);
            self.revert_style(s_root, &mut mp, &mut ms);
            p.unsupported.append(&mut mp.unsupported);
        }
        // drawWithMask(p, states, mask, boundsRect.toRect()) -> drawIntoBuffer
        let Some(mut proxy) = self.draw_into_buffer(node, p, st, xmin, ymin, bw, bh) else {
            return;
        };
        // applyMaskToBuffer: DestinationOut, drawImage(QRect(0, 0, mask.w, mask.h), mask)
        for (d, m) in proxy.data.iter_mut().zip(mask_img.data.iter()) {
            *d = super::color::byte_mul(*d, 255 - (*m >> 24));
        }
        // p->save(); p->resetTransform(); p->drawImage(boundsRect, proxy); p->restore();
        p.save();
        p.reset_transform();
        p.draw_image_over(xmin, ymin, &proxy);
        p.restore();
    }

    /// `QSvgNode::fillThenStroke`
    fn fill_then_stroke(&self, node: &SvgNode, p: &mut Painter<'_>, st: &mut States) {
        let old_opacity = p.opacity();
        if !p.brush().is_none() {
            let old_pen = p.pen().clone();
            let mut np = old_pen.clone();
            np.solid = false;
            p.set_pen(np);
            p.set_opacity(old_opacity * st.fill_opacity);
            self.draw_command(node, p, st);
            p.set_pen(old_pen);
        }
        let pen = p.pen().clone();
        if pen.solid && !pen.brush.is_none() && pen.width != 0.0 {
            let old_brush = p.brush().clone();
            p.set_opacity(old_opacity * st.stroke_opacity);
            p.set_brush(Brush::none());
            self.draw_command(node, p, st);
            p.set_brush(old_brush);
        }
        p.set_opacity(old_opacity);
    }

    /// `QSvgNode::draw`
    fn draw_node(&self, node: &SvgNode, p: &mut Painter<'_>, st: &mut States) {
        if node.display_none || matches!(node.kind, Kind::Defs | Kind::Mask(_)) {
            // QSvgDefs::shouldDrawNode / QSvgMask::shouldDrawNode are false
            return;
        }
        let saved = self.apply_style(&node.style, p, st);
        if let Some(mask) = node.mask_id.as_ref().and_then(|id| self.masks.get(id)) {
            self.draw_with_mask(node, mask, p, st);
        } else if node.mask_id.is_some() {
            // `maskNode && maskNode->type() == Mask` failed: drawn without the mask
            if self.separate_fill_stroke(node, p, st) {
                self.fill_then_stroke(node, p, st);
            } else {
                self.draw_command(node, p, st);
            }
        } else if !fuzzy_compare(p.opacity(), 1.0) && Self::requires_group_rendering(node) {
            self.draw_group_rendering(node, p, st);
        } else if self.separate_fill_stroke(node, p, st) {
            self.fill_then_stroke(node, p, st);
        } else {
            self.draw_command(node, p, st);
        }
        self.revert_style(saved, p, st);
    }

    /// `QSvgDocument::draw(QPainter*, bounds)`
    fn draw_document(&self, p: &mut Painter<'_>, bounds: RectF) {
        p.save();
        self.map_source_to_target(p, bounds);
        // initPainter
        p.set_pen(Pen::svg_default());
        p.set_brush(Brush::solid(Color::rgb(0, 0, 0)));
        p.set_antialiasing(true);
        let mut st = States::new();
        let saved = self.apply_style(&self.root.style, p, &mut st);
        for c in &self.root.children {
            if c.visible && !c.display_none {
                self.draw_node(c, p, &mut st);
            }
        }
        self.revert_style(saved, p, &mut st);
        p.restore();
    }

    fn map_source_to_target(&self, p: &mut Painter<'_>, target: RectF) {
        let old = p.world_transform();
        let source = self.view_box;
        let same = rect_eq(&source, &target);
        if !same && !fuzzy_is_null(source.w) && !fuzzy_is_null(source.h) {
            // m_implicitViewBox || !preserveAspectRatio(): always true (preserveAspectRatio is never set)
            let mut t = Transform::new();
            t.scale(target.w / source.w, target.h / source.h);
            let c2 = t.map_rect(source);
            p.translate(target.x - c2.x, target.y - c2.y);
            p.scale(target.w / source.w, target.h / source.h);
        }
        let det = p.world_transform().determinant();
        if !det.is_finite() {
            p.set_world_transform(&old, false);
        }
    }

    /// The `QSvgIOHandler::read` path with `scaledSize` set (what a Qt Quick `Image` does for an SVG with `sourceSize`):
    /// the document is rendered into `final_w` x `final_h` ARGB32_Premultiplied pixels.
    #[must_use]
    pub fn render_scaled(&self, final_w: i32, final_h: i32) -> (Image, Vec<String>) {
        self.render_part(final_w, final_h, (0, 0, final_w, final_h))
    }

    /// The rectangle `(x, y, w, h)` of what [`SvgDocument::render_scaled`] gives: only its pixels are made. (An edge exactly between two
    /// 1/64 px steps may be rounded the other way when the rectangle does not start at the corner.)
    #[must_use]
    pub fn render_part(&self, final_w: i32, final_h: i32, (x, y, w, h): (i32, i32, i32, i32)) -> (Image, Vec<String>) {
        let (dw, dh) = self.size();
        let mut bounds = RectF::new(0.0, 0.0, f64::from(dw), f64::from(dh));
        if dw > 0 && dh > 0 {
            let scx = f64::from(final_w) / f64::from(dw);
            let scy = f64::from(final_h) / f64::from(dh);
            let mut t = Transform::new();
            t.scale(scx, scy);
            bounds = t.map_rect(bounds);
        }
        let mut image = Image::new(w, h);
        let mut unsupported = self.unsupported.clone();
        {
            let mut p = Painter::new(&mut image);
            if (x, y) != (0, 0) {
                p.translate(-f64::from(x), -f64::from(y));
            }
            if !self.refused {
                self.draw_document(&mut p, bounds);
            }
            unsupported.append(&mut p.unsupported);
        }
        (image, unsupported)
    }
}

/// The bounds of a line or a row of lines: its points without a pen, else what the pen covers.
fn open_bounds(t: &Transform, points: &[(f64, f64)], width: f64, join: Option<(JoinStyle, f64)>) -> RectF {
    if fuzzy_is_null(width) {
        let mapped: Vec<(f64, f64)> = points.iter().map(|q| t.map(q.0, q.1)).collect();
        return poly_bounding_rect(&mapped);
    }
    let mut path = PainterPath::new();
    path.move_to(points[0].0, points[0].1);
    for q in &points[1..] {
        path.line_to(q.0, q.1);
    }
    bounds::bounds_on_stroke(t, &path, width, join)
}

/// The character data of a `<text>` in document order, that of its `<tspan>`s too (their text is drawn in the style of the whole:
/// a `tspan`'s own place, colour and font are not read).
fn text_chunks(el: &Element, out: &mut Vec<String>) {
    for child in &el.children {
        match child {
            XmlNode::Text(s) => out.push(s.clone()),
            XmlNode::Element(e) if e.name == "tspan" => text_chunks(e, out),
            XmlNode::Element(_) => {}
        }
    }
}

/// `QPolygonF::boundingRect`
fn poly_bounding_rect(poly: &[(f64, f64)]) -> RectF {
    let (mut minx, mut maxx, mut miny, mut maxy) = (poly[0].0, poly[0].0, poly[0].1, poly[0].1);
    for q in &poly[1..] {
        if q.0 < minx {
            minx = q.0;
        } else if q.0 > maxx {
            maxx = q.0;
        }
        if q.1 < miny {
            miny = q.1;
        } else if q.1 > maxy {
            maxy = q.1;
        }
    }
    RectF::new(minx, miny, maxx - minx, maxy - miny)
}

fn poly_bounding_is_null(poly: &[(f64, f64)]) -> bool {
    poly_bounding_rect(poly).is_null()
}

fn stroke_width(p: &Painter<'_>) -> f64 {
    // QSvgNode::strokeWidth
    let pen = p.pen();
    if !pen.solid || pen.brush.is_none() || pen.is_cosmetic() { 0.0 } else { pen.width }
}

fn mask_img_data<'a>(p: &'a mut Painter<'_>) -> &'a mut Vec<u32> {
    &mut p.image.data
}

fn rect_eq(a: &RectF, b: &RectF) -> bool {
    let eq = |p: f64, q: f64| -> bool { if p == 0.0 || q == 0.0 { fuzzy_is_null(p - q) } else { fuzzy_compare(p, q) } };
    eq(a.x, b.x) && eq(a.y, b.y) && eq(a.w, b.w) && eq(a.h, b.h)
}

#[allow(dead_code)]
fn unused(_: CompositionMode) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(svg: &str) -> (Image, Vec<String>) {
        SvgDocument::parse(svg.as_bytes()).expect("parse").render_scaled(32, 32)
    }

    #[test]
    fn p10_4_font_family_with_a_quote_and_a_multibyte_end_does_not_panic() {
        for family in ["'Шрифт", "\"Шрифт", "'", "'Ш'", "Шрифт'", "\"\"", "'é"] {
            let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><text x="1" y="20" font-family="{family}">a</text></svg>"#);
            let _ = render(&svg);
        }
    }

    #[test]
    fn p10_1_a_mask_used_inside_itself_is_refused_without_overflowing_the_stack() {
        let own = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><defs><mask id="m"><rect width="32" height="32" fill="#fff" mask="url(#m)"/></mask></defs><rect width="32" height="32" mask="url(#m)"/></svg>"##;
        let (_, unsupported) = render(own);
        assert!(!unsupported.is_empty());
        let two = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><defs><mask id="a"><g><rect width="9" height="9" mask="url(#b)"/></g></mask><mask id="b"><rect width="9" height="9" mask="url(#a)"/></mask></defs><rect width="32" height="32" mask="url(#a)"/></svg>"##;
        let (_, unsupported) = render(two);
        assert!(!unsupported.is_empty());
        // a mask inside another one, without a loop, stays supported
        let fine = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><defs><mask id="a"><rect width="9" height="9" mask="url(#b)"/></mask><mask id="b"><rect width="9" height="9" fill="#fff"/></mask></defs><rect width="32" height="32" mask="url(#a)"/></svg>"##;
        assert!(render(fine).1.is_empty());
    }

    #[test]
    fn masks_that_multiply_the_drawing_are_refused_before_it_starts() {
        let file = |masks: usize, content: &dyn Fn(usize) -> String| {
            let defs: String = (0..masks).map(|i| format!(r##"<mask id="m{i}">{}</mask>"##, content(i))).collect();
            format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><defs>{defs}</defs><rect width="32" height="32" mask="url(#m0)"/></svg>"##)
        };
        let two = |i: usize| format!(r##"<rect width="32" height="32" fill="#fff" mask="url(#m{})"/>"##, i + 1).repeat(2);
        // every mask draws the next one twice: 2^40 rectangles
        for masks in [24, 40, 100] {
            let (image, unsupported) = render(&file(masks, &two));
            assert!(unsupported.len() == 1 && unsupported[0].contains("nodes to draw"), "{masks}: {unsupported:?}");
            assert!(image.data.iter().all(|p| *p == 0));
        }
        assert!(render(&file(5, &two)).1.is_empty(), "a few are drawn");
        // one mask used by many is a mask drawn many times, not a deep one
        let many = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><defs><mask id="m"><rect width="9" height="9" fill="#fff"/></mask></defs>{}</svg>"##, r##"<rect width="8" height="8" mask="url(#m)"/>"##.repeat(300));
        assert!(render(&many).1.is_empty());
        // groups inside masks inside masks: the stack holds them all at once
        let deep = |i: usize| format!(r##"{}<rect width="9" height="9" mask="url(#m{})"/>{}"##, "<g>".repeat(100), i + 1, "</g>".repeat(100));
        let (_, unsupported) = render(&file(200, &deep));
        assert!(unsupported.len() == 1 && unsupported[0].contains("nested deeper"), "{unsupported:?}");
    }

    #[test]
    fn a_mask_is_the_node_of_the_tree_and_a_gradient_shares_the_stops_it_takes() {
        let stops = r##"<stop offset="0" stop-color="#f00"/><stop offset="0.4" stop-color="#0f0"/><stop offset="1" stop-color="#00f"/>"##;
        let svg = |gradients: &str| format!(r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="32" height="32"><defs><mask id="m"><g><mask id="n"><rect width="9" height="9"/></mask></g></mask>{gradients}</defs><rect width="32" height="32" fill="url(#b)"/></svg>"##);
        let shared = svg(&format!(r##"<linearGradient id="a">{stops}</linearGradient><linearGradient id="b" xlink:href="#a"/>"##));
        let doc = SvgDocument::parse(shared.as_bytes()).expect("parse");
        assert!(Arc::ptr_eq(&doc.paint_servers["a"].gradient.stops, &doc.paint_servers["b"].gradient.stops));
        assert_eq!(doc.masks.len(), 2);
        assert!(doc.masks.values().all(|mask| Rc::strong_count(mask) == 2), "the tree and the table");
        assert_eq!(render(&shared).0.data, render(&svg(&format!(r##"<linearGradient id="b">{stops}</linearGradient>"##))).0.data);
        // its own stop beside those it takes: a copy, and the copies of a file are bounded
        let own = r##"<linearGradient id="b" xlink:href="#a"><stop offset="1" stop-color="#fff"/></linearGradient>"##;
        let added = svg(&format!(r##"<linearGradient id="a">{stops}</linearGradient>{own}"##));
        let doc = SvgDocument::parse(added.as_bytes()).expect("parse");
        assert_eq!((doc.paint_servers["a"].gradient.stops.len(), doc.paint_servers["b"].gradient.stops.len()), (3, 4));
        assert!(render(&added).1.is_empty());
        let long: String = (0..1000).map(|i| format!(r##"<stop offset="{}"/>"##, f64::from(i) / 1000.0)).collect();
        let copies = svg(&format!(r##"<linearGradient id="a">{long}</linearGradient>{}"##, own.repeat(101)));
        assert!(render(&copies).1.iter().any(|reason| reason.contains("stops")));
    }

    #[test]
    fn p10_2_a_group_with_opacity_and_huge_coordinates_does_not_allocate_by_the_file() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><g opacity="0.5"><rect x="-1e7" y="0" width="2e7" height="32" fill="#f00"/><rect x="0" y="-1e7" width="32" height="2e7" fill="#00f"/></g><rect x="0" y="0" width="1e100" height="32" fill="#0f0" mask="url(#m)"/><defs><mask id="m"><rect width="32" height="32" fill="#fff"/></mask></defs></svg>"##;
        let (img, _) = render(svg);
        assert_eq!((img.width, img.height), (32, 32));
    }

    #[test]
    fn every_svg_colour_name_and_percent_colours_are_drawn() {
        let middle = |fill: &str| render(&format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="{fill}"/></svg>"#)).0.data[16 * 32 + 16];
        assert_eq!(middle("orange"), 0xffff_a500);
        assert_eq!(middle("DarkSlateGray"), 0xff2f_4f4f);
        assert_eq!(middle("rgb(100%, 50%, 0%)"), 0xffff_7f00);
        assert_eq!(middle("rgb(255, 128, 0)"), 0xffff_8000);
    }

    #[test]
    fn a_tspans_text_is_part_of_its_text() {
        let text = |inner: &str| render(&format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><text x="1" y="20" font-size="12">{inner}</text></svg>"#)).0;
        assert_eq!(text("<tspan>ab</tspan>").data, text("ab").data);
        assert!(text("ab").data.iter().any(|p| *p != 0));
    }

    #[test]
    fn a_line_has_bounds() {
        let t = Transform::default();
        let r = open_bounds(&t, &[(2.0, 3.0), (10.0, 3.0), (10.0, 9.0)], 0.0, None);
        assert_eq!((r.x, r.y, r.w, r.h), (2.0, 3.0, 8.0, 6.0));
        let r = open_bounds(&t, &[(2.0, 3.0), (10.0, 3.0)], 2.0, None);
        assert!(r.w >= 8.0 && (r.h - 2.0).abs() < 1e-6, "{r:?}");
    }
}
