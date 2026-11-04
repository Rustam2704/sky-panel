//! Differential test of `render::vector::cosmetic` (port of `QCosmeticStroker`) against the real Qt 6.12: every case in
//! `tests/fixtures/vector/cosmetic/cases.txt` was painted by `harness.cpp` with a real QPainter on a
//! `QImage(Format_ARGB32_Premultiplied)` (written by `gen.py`); the Rust pixels must be identical.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use sky_panel::render::frame::IRect;
use sky_panel::render::vector::cosmetic::{self, Cap, Pen, State, Target};
use sky_panel::render::vector::path::{PainterPath, VectorPath};
use sky_panel::render::vector::transform::Transform;

const CASES: &str = include_str!("fixtures/vector/cosmetic/cases.txt");

fn hd(s: &str) -> f64 {
    f64::from_bits(u64::from_str_radix(s, 16).expect("hex double"))
}

enum Draw {
    Rect([f64; 4]),
    Line([f64; 4]),
    Lines(Vec<f64>),
    Point([f64; 2]),
    Polyline(Vec<f64>),
    Polygon(Vec<f64>),
}

struct Case {
    name: String,
    w: i32,
    h: i32,
    bg: u32,
    width: f64,
    cap: Cap,
    cosmetic: bool,
    dash: Vec<f64>,
    dash_offset: f64,
    color: (u32, u32, u32, u32),
    opacity: f64,
    aa: bool,
    matrix: [f64; 6],
    clip: Option<IRect>,
    path: PainterPath,
    draws: Vec<Draw>,
    expected: Vec<(i32, i32, u32)>,
}

fn parse() -> Vec<Case> {
    let mut out = Vec::new();
    let mut lines = CASES.lines().peekable();
    while let Some(first) = lines.next() {
        let name = first.strip_prefix("case ").expect("case header").to_string();
        let mut c = Case {
            name,
            w: 0,
            h: 0,
            bg: 0,
            width: 1.0,
            cap: Cap::Flat,
            cosmetic: false,
            dash: Vec::new(),
            dash_offset: 0.0,
            color: (255, 0, 0, 0),
            opacity: 1.0,
            aa: false,
            matrix: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            clip: None,
            path: PainterPath::new(),
            draws: Vec::new(),
            expected: Vec::new(),
        };
        while let Some(line) = lines.next() {
            if line == "end" {
                break;
            }
            let t: Vec<&str> = line.split_whitespace().collect();
            match t[0] {
                "size" => {
                    c.w = t[1].parse().unwrap();
                    c.h = t[2].parse().unwrap();
                }
                "bg" => c.bg = u32::from_str_radix(t[1], 16).unwrap(),
                "pen" => {
                    c.width = hd(t[1]);
                    c.cap = match t[2] {
                        "0" => Cap::Flat,
                        "1" => Cap::Square,
                        _ => Cap::Round,
                    };
                    c.cosmetic = t[3] == "1";
                }
                "dash" => {
                    let n: usize = t[1].parse().unwrap();
                    c.dash = t[2..2 + n].iter().map(|s| hd(s)).collect();
                    c.dash_offset = hd(t[2 + n]);
                }
                "color" => c.color = (t[1].parse().unwrap(), t[2].parse().unwrap(), t[3].parse().unwrap(), t[4].parse().unwrap()),
                "opacity" => c.opacity = hd(t[1]),
                "aa" => c.aa = t[1] == "1",
                "matrix" => {
                    for i in 0..6 {
                        c.matrix[i] = hd(t[1 + i]);
                    }
                }
                "clip" => {
                    let v: Vec<i32> = t[1..5].iter().map(|s| s.parse().unwrap()).collect();
                    c.clip = Some(IRect::new(v[0], v[1], v[0] + v[2], v[1] + v[3]));
                }
                "path" => {
                    let n: usize = t[1].parse().unwrap();
                    for _ in 0..n {
                        let e = lines.next().unwrap();
                        let p: Vec<&str> = e.split_whitespace().collect();
                        match p[0] {
                            "M" => c.path.move_to(hd(p[1]), hd(p[2])),
                            "L" => c.path.line_to(hd(p[1]), hd(p[2])),
                            "C" => c.path.cubic_to((hd(p[1]), hd(p[2])), (hd(p[3]), hd(p[4])), (hd(p[5]), hd(p[6]))),
                            _ => c.path.close_subpath(),
                        }
                    }
                }
                "rect" => c.draws.push(Draw::Rect([hd(t[1]), hd(t[2]), hd(t[3]), hd(t[4])])),
                "line" => c.draws.push(Draw::Line([hd(t[1]), hd(t[2]), hd(t[3]), hd(t[4])])),
                "point" => c.draws.push(Draw::Point([hd(t[1]), hd(t[2])])),
                "polyline" | "polygon" | "lines" => {
                    let n: usize = t[1].parse().unwrap();
                    let v: Vec<f64> = t[2..2 + 2 * n].iter().map(|s| hd(s)).collect();
                    c.draws.push(match t[0] {
                        "polyline" => Draw::Polyline(v),
                        "polygon" => Draw::Polygon(v),
                        _ => Draw::Lines(v),
                    });
                }
                "px" => {
                    let n: usize = t[1].parse().unwrap();
                    for _ in 0..n {
                        let l = lines.next().unwrap();
                        let p: Vec<&str> = l.split_whitespace().collect();
                        c.expected.push((p[0].parse().unwrap(), p[1].parse().unwrap(), u32::from_str_radix(p[2], 16).unwrap()));
                    }
                }
                other => panic!("unknown field {other}"),
            }
        }
        out.push(c);
    }
    out
}

fn state_of(c: &Case) -> State {
    let m = &c.matrix;
    // QColor(r, g, b, a) from 8-bit channels: 16-bit channel = c * 257; s->intOpacity = (int)(opacity * 256)
    let (a, r, g, b) = c.color;
    let int_opacity = (c.opacity * 256.0) as i32;
    State {
        matrix: Transform::from_affine(m[0], m[1], m[2], m[3], m[4], m[5]),
        antialiased: c.aa,
        pen: Pen { width: c.width, cap: c.cap, dash: if c.dash.is_empty() { None } else { Some(c.dash.clone()) }, dash_offset: c.dash_offset, cosmetic: c.cosmetic },
        solid_color: cosmetic::solid_color_rgba64((r * 257) as u16, (g * 257) as u16, (b * 257) as u16, (a * 257) as u16, int_opacity),
        int_opacity,
        rect_clip: c.clip,
    }
}

fn render(c: &Case) -> (Vec<u32>, bool) {
    let state = state_of(c);
    let mut pixels = vec![c.bg; (c.w * c.h) as usize];
    let dev = IRect::new(0, 0, c.w, c.h);
    let fast = cosmetic::is_fast_pen(&state);
    {
        let mut target = Target { pixels: &mut pixels, width: c.w, height: c.h };
        if !c.path.is_empty() {
            cosmetic::draw_path(&state, dev, &mut target, &c.path.vector_path());
        }
        for d in &c.draws {
            match d {
                Draw::Rect(r) => {
                    // QRectVectorPath(QRectF): 4 corners, RectangleHint | ImplicitClose
                    let (l, rr, t, b) = (r[0], r[0] + r[2], r[1], r[1] + r[3]);
                    let vp = VectorPath { points: vec![(l, t), (rr, t), (rr, b), (l, b)], types: None, hints: VectorPath::RECTANGLE_HINT | VectorPath::IMPLICIT_CLOSE };
                    cosmetic::draw_path(&state, dev, &mut target, &vp);
                }
                Draw::Line(l) => cosmetic::draw_line(&state, dev, &mut target, (l[0], l[1]), (l[2], l[3])),
                Draw::Lines(v) => {
                    let ls: Vec<cosmetic::Line> = v.chunks(4).map(|q| ((q[0], q[1]), (q[2], q[3]))).collect();
                    cosmetic::draw_lines(&state, dev, &mut target, &ls);
                }
                Draw::Point(p) => cosmetic::draw_points(&state, dev, &mut target, &[(p[0], p[1])]),
                Draw::Polyline(v) | Draw::Polygon(v) => {
                    let pts: Vec<(f64, f64)> = v.chunks(2).map(|q| (q[0], q[1])).collect();
                    // QVectorPath::polygonFlags: PolylineMode = PolygonHint | ExplicitOpen, OddEvenMode = PolygonHint | OddEvenFill | ImplicitClose
                    let hints = if matches!(d, Draw::Polygon(_)) {
                        VectorPath::AREA_SHAPE | VectorPath::NON_CONVEX_SHAPE | VectorPath::ODD_EVEN_FILL | VectorPath::IMPLICIT_CLOSE
                    } else {
                        VectorPath::AREA_SHAPE | VectorPath::NON_CONVEX_SHAPE | VectorPath::EXPLICIT_OPEN
                    };
                    let vp = VectorPath { points: pts, types: None, hints };
                    cosmetic::draw_path(&state, dev, &mut target, &vp);
                }
            }
        }
    }
    (pixels, fast)
}

fn expected_image(c: &Case) -> Vec<u32> {
    let mut img = vec![c.bg; (c.w * c.h) as usize];
    for &(x, y, v) in &c.expected {
        img[(y * c.w + x) as usize] = v;
    }
    img
}

fn first_diff(c: &Case, got: &[u32], want: &[u32]) -> Option<String> {
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        if g != w {
            let n = got.iter().zip(want).filter(|(g, w)| g != w).count();
            return Some(format!("{}: pixel ({}, {}) got {:08x} want {:08x} ({} pixels differ)", c.name, i as i32 % c.w, i as i32 / c.w, g, w, n));
        }
    }
    None
}

#[test]
fn matches_qt_pixel_for_pixel() {
    let cases = parse();
    assert!(cases.len() >= 60, "only {} cases", cases.len());
    let mut failures = Vec::new();
    let mut checked = 0;
    for c in &cases {
        let want = expected_image(c);
        let (got, fast) = render(c);
        if c.name.starts_with("notfast-") {
            continue;
        }
        assert!(fast, "{}: Qt routes this pen to the cosmetic stroker but is_fast_pen says no", c.name);
        checked += 1;
        if let Some(msg) = first_diff(c, &got, &want) {
            failures.push(msg);
        }
    }
    assert!(failures.is_empty(), "{} of {} cases differ:\n{}", failures.len(), checked, failures.join("\n"));
}

/// A pen of 1.5 device pixels is not a `fast_pen`: Qt strokes it with the polygon stroker, so the cosmetic output must differ.
#[test]
fn wide_pen_is_not_routed_to_the_cosmetic_stroker() {
    let cases = parse();
    let wide: Vec<&Case> = cases.iter().filter(|c| c.name.starts_with("notfast-")).collect();
    assert_eq!(wide.len(), 2);
    for c in wide {
        let state = state_of(c);
        assert!(!cosmetic::is_fast_pen(&state), "{}", c.name);
        let want = expected_image(c);
        let (got, _) = render(c);
        assert_ne!(got, want, "{}: Qt's 1.5 px stroke equals the cosmetic stroker's output", c.name);
    }
}

/// Every case category the card asks for is present.
#[test]
fn case_coverage() {
    let cases = parse();
    let has = |p: &str| cases.iter().any(|c| c.name.starts_with(p));
    for p in ["oct", "horiz", "vert", "diag", "short", "tri-closed", "poly-open", "cubic-s", "wifi-fan", "cap-flat", "cap-square", "cap-round", "dash-", "xf-flipx", "xf-s115", "xf-s140", "alpha", "opacity", "bg-opaque", "cosm-", "clip-", "edge-", "rect-", "polygon-", "drawlines", "points-"] {
        assert!(has(p), "no case with prefix {p}");
    }
    assert!(cases.iter().any(|c| c.aa) && cases.iter().any(|c| !c.aa));
    assert!(cases.iter().any(|c| c.bg != 0));
}
