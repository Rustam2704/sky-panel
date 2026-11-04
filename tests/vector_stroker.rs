//! Step 2.R (card 2R-stroker): `render::vector::stroker` / `render::vector::bezier` against the REAL Qt 6.12
//! (libQt6Gui QStroker / QBezier / qt_scaleForTransform). The fixtures in tests/fixtures/vector/stroker/*.txt are
//! `job + "---" + output of the C++ harness` (see gen.py there); every emitted double must be bit-identical.

use std::fs;
use std::path::PathBuf;

use sky_panel::render::vector::bezier::Bezier;
use sky_panel::render::vector::stroker::{CapStyle, JoinStyle, Matrix, StrokeSink, Stroker, scale_for_transform};

/// One output line of the harness: a tag and its numbers.
type Line = (char, Vec<f64>);

fn dir() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/vector/stroker"))
}

fn parse_line(l: &str) -> Option<Line> {
    let mut it = l.split_whitespace();
    let tag = it.next()?.chars().next()?;
    let nums = it.map(|w| w.parse::<f64>().unwrap_or(f64::NAN)).collect();
    Some((tag, nums))
}

/// (job rows, expected lines)
fn load(path: &PathBuf) -> (Vec<Vec<String>>, Vec<Line>) {
    let text = fs::read_to_string(path).unwrap_or_default();
    let mut job = Vec::new();
    let mut expected = Vec::new();
    let mut in_out = false;
    for l in text.lines() {
        if l == "---" {
            in_out = true;
        } else if in_out {
            if let Some(p) = parse_line(l) {
                expected.push(p);
            }
        } else if !l.trim().is_empty() {
            job.push(l.split_whitespace().map(str::to_string).collect());
        }
    }
    (job, expected)
}

#[derive(Default)]
struct Recorder(Vec<Line>);

impl StrokeSink for Recorder {
    fn move_to(&mut self, x: f64, y: f64) {
        self.0.push(('M', vec![x, y]));
    }
    fn line_to(&mut self, x: f64, y: f64) {
        self.0.push(('L', vec![x, y]));
    }
    fn cubic_to(&mut self, c1: (f64, f64), c2: (f64, f64), e: (f64, f64)) {
        self.0.push(('C', vec![c1.0, c1.1, c2.0, c2.1, e.0, e.1]));
    }
}

fn num(s: &str) -> f64 {
    s.parse::<f64>().unwrap_or(f64::NAN)
}

fn nums(row: &[String], from: usize) -> Vec<f64> {
    row[from..].iter().map(|s| num(s)).collect()
}

fn matrix_of(row: &[String]) -> Matrix {
    let v = nums(row, 1);
    Matrix { m11: v[0], m12: v[1], m21: v[2], m22: v[3], dx: v[4], dy: v[5] }
}

fn bez(v: &[f64]) -> Bezier {
    Bezier { x1: v[0], y1: v[1], x2: v[2], y2: v[3], x3: v[4], y3: v[5], x4: v[6], y4: v[7] }
}

fn bez_line(tag: char, b: &Bezier) -> Line {
    (tag, vec![b.x1, b.y1, b.x2, b.y2, b.x3, b.y3, b.x4, b.y4])
}

/// The call sequence of QPaintEngineEx::stroke (non-cosmetic branch).
fn run_stroke(job: &[Vec<String>]) -> Vec<Line> {
    let p = &job[0];
    let width = num(&p[1]);
    let join = match p[2].as_str() {
        "bevel" => JoinStyle::Bevel,
        "round" => JoinStyle::Round,
        "svgmiter" => JoinStyle::SvgMiter,
        _ => JoinStyle::Miter,
    };
    let cap = match p[3].as_str() {
        "square" => CapStyle::Square,
        "round" => CapStyle::Round,
        _ => CapStyle::Flat,
    };
    let miter = num(&p[4]);
    let force_open = p[5..].iter().any(|s| s == "force_open");
    let implicit_close = p[5..].iter().any(|s| s == "implicit_close");
    let mut matrix = Matrix::IDENTITY;
    let mut els: Vec<&Vec<String>> = Vec::new();
    for row in &job[1..] {
        if row[0] == "matrix" {
            matrix = matrix_of(row);
        } else {
            els.push(row);
        }
    }

    let mut s = Stroker::new(Recorder::default());
    s.set_join_style(join);
    s.set_cap_style(cap);
    s.set_miter_limit(miter);
    s.set_stroke_width(if width == 0.0 { 1.0 } else { width });
    s.set_force_open(force_open);
    s.set_curve_threshold_from_transform(&matrix);
    s.begin();
    let mut first: Option<(f64, f64)> = None;
    for e in els {
        let v = nums(e, 1);
        match e[0].as_str() {
            "M" => {
                first.get_or_insert((v[0], v[1]));
                s.move_to(v[0], v[1]);
            }
            "L" => s.line_to(v[0], v[1]),
            "C" => s.cubic_to(v[0], v[1], v[2], v[3], v[4], v[5]),
            _ => {}
        }
    }
    if implicit_close {
        let (fx, fy) = first.unwrap_or((0.0, 0.0));
        s.line_to(fx, fy);
    }
    s.end();
    s.into_sink().0
}

fn run_poly(job: &[Vec<String>]) -> Vec<Line> {
    let p = &job[0];
    let th = num(&p[1]);
    let b = bez(&nums(p, 2));
    let mut out = Vec::new();
    let mut pts = Vec::new();
    b.add_to_polygon(&mut pts, th);
    out.extend(pts.iter().map(|&(x, y)| ('P', vec![x, y])));
    out.extend(b.to_polygon(th).iter().map(|&(x, y)| ('T', vec![x, y])));
    out
}

fn run_shift(job: &[Vec<String>]) -> Vec<Line> {
    let p = &job[0];
    let off = num(&p[1]);
    let th = num(&p[2]);
    let b = bez(&nums(p, 3));
    let mut segs = [Bezier::default(); 16];
    let n = b.shifted(&mut segs, 16, off, th as f32);
    let mut out = vec![('N', vec![n as f64])];
    out.extend(segs.iter().take(n as usize).map(|s| bez_line('B', s)));
    out
}

fn run_scale(job: &[Vec<String>]) -> Vec<Line> {
    let (s, r) = scale_for_transform(&matrix_of(&job[0]));
    vec![('S', vec![s, if r { 1.0 } else { 0.0 }])]
}

fn run_misc(job: &[Vec<String>]) -> Vec<Line> {
    let p = &job[0];
    let b = bez(&nums(p, 1));
    let (t0, t1, len) = (num(&p[9]), num(&p[10]), num(&p[11]));
    let r = b.bounds();
    let pt = b.point_at(t0);
    vec![
        ('R', vec![r.x, r.y, r.w, r.h]),
        ('L', vec![b.length(0.01), b.length(0.5)]),
        bez_line('I', &b.bezier_on_interval(t0, t1)),
        bez_line('G', &b.get_sub_range(t0, t1)),
        ('P', vec![pt.x, pt.y]),
        ('A', vec![b.t_at_length(len)]),
    ]
}

fn same(a: f64, b: f64) -> bool {
    (a.is_nan() && b.is_nan()) || a.to_bits() == b.to_bits()
}

fn first_diff(got: &[Line], want: &[Line]) -> Option<String> {
    for (i, (g, w)) in got.iter().zip(want.iter()).enumerate() {
        if g.0 != w.0 || g.1.len() != w.1.len() || !g.1.iter().zip(&w.1).all(|(a, b)| same(*a, *b)) {
            return Some(format!("element {i}: got {} {:?} want {} {:?}", g.0, g.1, w.0, w.1));
        }
    }
    if got.len() != want.len() {
        return Some(format!("element count: got {} want {}", got.len(), want.len()));
    }
    None
}

/// Runs every fixture whose job kind is `kind`; returns how many ran. Panics listing all mismatches.
fn run_kind(kind: &str, run: fn(&[Vec<String>]) -> Vec<Line>) -> usize {
    let mut names: Vec<PathBuf> = fs::read_dir(dir())
        .map(|d| d.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default();
    names.sort();
    let mut ran = 0;
    let mut failures = Vec::new();
    for path in names {
        if path.extension().and_then(|e| e.to_str()) != Some("txt") {
            continue;
        }
        let (job, expected) = load(&path);
        if job.is_empty() || job[0][0] != kind {
            continue;
        }
        ran += 1;
        let got = run(&job);
        if let Some(d) = first_diff(&got, &expected) {
            failures.push(format!("{}: {d}", path.file_name().and_then(|n| n.to_str()).unwrap_or("?")));
        }
    }
    assert!(failures.is_empty(), "{} of {ran} {kind} cases differ from Qt, first: {:#?}", failures.len(), &failures[..failures.len().min(8)]);
    ran
}

#[test]
fn vector_stroker_matches_qt_stroke_cases() {
    let n = run_kind("pen", run_stroke);
    assert!(n >= 80, "only {n} stroke fixtures");
}

#[test]
fn vector_stroker_matches_qt_bezier_flattening() {
    assert!(run_kind("poly", run_poly) >= 20);
}

#[test]
fn vector_stroker_matches_qt_bezier_shifted() {
    assert!(run_kind("shift", run_shift) >= 20);
}

#[test]
fn vector_stroker_matches_qt_bezier_misc() {
    assert!(run_kind("misc", run_misc) >= 10);
}

#[test]
fn vector_stroker_matches_qt_scale_for_transform() {
    assert!(run_kind("scale", run_scale) >= 10);
}
