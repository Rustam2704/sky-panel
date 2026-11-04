//! Differential test of the QRasterizer::rasterizeLine port against the REAL Qt 6.12.0 raster engine: every file under
//! tests/fixtures/vector/rasterizer/ holds a case (a rectangle fill = `QRasterPaintEngine::drawRects(const QRectF *)`
//! or a thick straight line = the LinesHint branch of `QRasterPaintEngine::stroke`) and the ARGB32_Premultiplied pixels
//! QPainter produced (harness.cpp + gen.py there regenerate them). The test derives the exact arguments the engine
//! passes to `rasterizeLine`, composites the spans with Qt's solid SourceOver blend and compares pixel for pixel.
use sky_panel::render::vector::rasterizer::{IRect, Span, rasterize_line};
use std::fs;
use std::path::PathBuf;

struct Case {
    kind: String,
    aa: bool,
    w: i32,
    h: i32,
    clip: Option<(i32, i32, i32, i32)>,
    m11: f64,
    dx: f64,
    dy: f64,
    rect: [f64; 4],
    line: [f64; 4],
    pen: f64,
    square: bool,
    pbg: u32,
    pcolor: u32,
    expect: Vec<u32>,
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or(0)
}

fn parse(text: &str) -> Case {
    let mut c = Case {
        kind: String::new(),
        aa: false,
        w: 0,
        h: 0,
        clip: None,
        m11: 1.0,
        dx: 0.0,
        dy: 0.0,
        rect: [0.0; 4],
        line: [0.0; 4],
        pen: 0.0,
        square: false,
        pbg: 0,
        pcolor: 0,
        expect: Vec::new(),
    };
    let mut in_expect = false;
    for line in text.lines() {
        if in_expect {
            c.expect.extend(line.split_whitespace().map(hex));
            continue;
        }
        let t: Vec<&str> = line.split_whitespace().collect();
        let f = |i: usize| t.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        match t.first().copied().unwrap_or("") {
            "kind" => c.kind = t[1].to_string(),
            "aa" => c.aa = t[1] == "1",
            "size" => {
                c.w = t[1].parse().unwrap_or(0);
                c.h = t[2].parse().unwrap_or(0);
            }
            "clip" if t[1] != "none" => {
                let n: Vec<i32> = t[1..].iter().map(|v| v.parse().unwrap_or(0)).collect();
                c.clip = Some((n[0], n[1], n[2], n[3]));
            }
            "xf" => {
                c.m11 = f(1);
                c.dx = f(3);
                c.dy = f(4);
            }
            "rect" => c.rect = [f(1), f(2), f(3), f(4)],
            "line" => {
                c.line = [f(1), f(2), f(3), f(4)];
                c.pen = f(5);
                c.square = t[6] == "square";
            }
            "premult" => {
                c.pbg = hex(t[2]);
                c.pcolor = hex(t[4]);
            }
            "expect" => in_expect = true,
            _ => {}
        }
    }
    c
}

/// QT_FT_Span batches of one `rasterize_line` call flattened.
fn run_line(
    a: (f64, f64),
    b: (f64, f64),
    width: f64,
    square: bool,
    aa: bool,
    clip: IRect,
) -> Vec<Span> {
    let mut spans = Vec::new();
    rasterize_line(a, b, width, square, aa, clip, &mut |batch: &[Span]| {
        spans.extend_from_slice(batch)
    });
    spans
}

/// BYTE_MUL of qdrawhelper_p.h, scalar form, per channel.
fn byte_mul(x: u32, a: u32) -> u32 {
    let mut t = (x & 0x00ff_00ff).wrapping_mul(a);
    t = (t
        .wrapping_add((t >> 8) & 0x00ff_00ff)
        .wrapping_add(0x0080_0080)
        >> 8)
        & 0x00ff_00ff;
    let mut u = ((x >> 8) & 0x00ff_00ff).wrapping_mul(a);
    u = u
        .wrapping_add((u >> 8) & 0x00ff_00ff)
        .wrapping_add(0x0080_0080)
        & 0xff00_ff00;
    u.wrapping_add(t)
}

/// comp_func_solid_SourceOver on ARGB32_Premultiplied with the span coverage as const_alpha.
fn blend(dest: &mut u32, color: u32, coverage: u8) {
    if coverage == 255 && (color >> 24) == 255 {
        *dest = color;
        return;
    }
    let c = if coverage != 255 {
        byte_mul(color, coverage as u32)
    } else {
        color
    };
    let ialpha = 255 - (c >> 24);
    *dest = c.wrapping_add(byte_mul(*dest, ialpha));
}

/// QTransform::map(QPointF) for a scale+translate matrix (`m11 * x + dx`).
fn map(c: &Case, x: f64, y: f64) -> (f64, f64) {
    (c.m11 * x + c.dx, c.m11 * y + c.dy)
}

/// (a, b, width, square_cap)
type Call = ((f64, f64), (f64, f64), f64, bool);

fn render(c: &Case) -> Vec<u32> {
    let mut img = vec![c.pbg; (c.w * c.h) as usize];
    let mut clip = IRect {
        x: 0,
        y: 0,
        w: c.w,
        h: c.h,
    };
    if let Some((x, y, w, h)) = c.clip {
        // QRect::intersected
        let (l, t) = (clip.x.max(x), clip.y.max(y));
        let (r, b) = ((clip.x + clip.w).min(x + w), (clip.y + clip.h).min(y + h));
        clip = IRect {
            x: l,
            y: t,
            w: r - l,
            h: b - t,
        };
    }
    // (a, b, width, square) the engine hands to rasterizeLine, in call order
    let mut calls: Vec<Call> = Vec::new();
    if c.kind == "rect" {
        let [x, y, w, h] = c.rect;
        if w > 0.0 && h > 0.0 {
            // drawRects: a = matrix.map((topLeft + bottomLeft) * 0.5f), b likewise on the right edge, width h / w
            let a = map(c, (x + x) * 0.5, (y + (y + h)) * 0.5);
            let b = map(c, ((x + w) + (x + w)) * 0.5, (y + (y + h)) * 0.5);
            calls.push((a, b, h / w, false));
        }
    } else {
        let [x1, y1, x2, y2] = c.line;
        let p1 = map(c, x1, y1);
        let p2 = map(c, x2, y2);
        let txscale = c.m11.abs();
        let width = c.pen * txscale;
        if p1 == p2 {
            if c.square {
                let d = width / 2.0;
                calls.push(((p1.0 - d, p1.1), (p1.0 + d, p1.1), 1.0, false));
            }
        } else {
            let len = (p2.0 - p1.0).hypot(p2.1 - p1.1);
            calls.push((p1, p2, width / len, c.square));
        }
    }
    for (a, b, width, square) in calls {
        for s in run_line(a, b, width, square, c.aa, clip) {
            assert!(
                s.x >= clip.x && s.y >= clip.y && s.y < clip.y + clip.h,
                "span outside the clip: {s:?}"
            );
            assert!(
                s.x + s.len as i32 <= clip.x + clip.w,
                "span outside the clip: {s:?}"
            );
            for i in 0..s.len as i32 {
                let idx = (s.y * c.w + s.x + i) as usize;
                blend(&mut img[idx], c.pcolor, s.coverage);
            }
        }
    }
    img
}

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/vector/rasterizer")
}

#[test]
fn matches_qt_pixels() {
    let mut files: Vec<PathBuf> = fs::read_dir(fixtures_dir())
        .map(|d| d.filter_map(|e| e.ok()).map(|e| e.path()).collect())
        .unwrap_or_default();
    files.retain(|p| p.extension().is_some_and(|e| e == "txt"));
    files.sort();
    assert!(files.len() >= 80, "only {} fixtures", files.len());
    let mut bad = Vec::new();
    for f in &files {
        let text = fs::read_to_string(f).unwrap_or_default();
        let c = parse(&text);
        assert_eq!(
            c.expect.len(),
            (c.w * c.h) as usize,
            "{}: bad fixture",
            f.display()
        );
        let got = render(&c);
        if let Some(i) = (0..got.len()).find(|&i| got[i] != c.expect[i]) {
            let n = got.iter().zip(&c.expect).filter(|(a, b)| a != b).count();
            bad.push(format!(
                "{}: {} pixels differ, first at ({}, {}): got {:08x}, Qt {:08x}",
                f.file_name().and_then(|n| n.to_str()).unwrap_or("?"),
                n,
                i as i32 % c.w,
                i as i32 / c.w,
                got[i],
                c.expect[i]
            ));
        }
    }
    assert!(
        bad.is_empty(),
        "{} of {} cases differ:\n{}",
        bad.len(),
        files.len(),
        bad.join("\n")
    );
}

#[test]
fn rejects_degenerate_input_without_calling_the_sink() {
    let clip = IRect {
        x: 0,
        y: 0,
        w: 10,
        h: 10,
    };
    let mut calls = 0;
    let mut sink = |_: &[Span]| calls += 1;
    rasterize_line((1.0, 1.0), (1.0, 1.0), 2.0, false, true, clip, &mut sink);
    rasterize_line((1.0, 1.0), (5.0, 5.0), 0.0, false, true, clip, &mut sink);
    rasterize_line((1.0, 1.0), (5.0, 5.0), -1.0, false, true, clip, &mut sink);
    rasterize_line(
        (1.0, 1.0),
        (5.0, 5.0),
        f64::NAN,
        false,
        true,
        clip,
        &mut sink,
    );
    rasterize_line(
        (1.0, 1.0),
        (5.0, 5.0),
        1.0,
        false,
        true,
        IRect {
            x: 0,
            y: 0,
            w: 0,
            h: 5,
        },
        &mut sink,
    );
    rasterize_line(
        (f64::NAN, 1.0),
        (5.0, 5.0),
        1.0,
        false,
        true,
        clip,
        &mut sink,
    );
    rasterize_line((20.0, 1.0), (30.0, 5.0), 1.0, false, true, clip, &mut sink);
    assert_eq!(calls, 0);
}

#[test]
fn batches_hold_256_spans() {
    // a diagonal AA line over a big clip produces thousands of one pixel spans: QSpanBuffer flushes every 256
    let clip = IRect {
        x: 0,
        y: 0,
        w: 2000,
        h: 2000,
    };
    let mut batches: Vec<usize> = Vec::new();
    rasterize_line(
        (0.0, 0.0),
        (900.0, 700.0),
        0.004,
        false,
        true,
        clip,
        &mut |b: &[Span]| batches.push(b.len()),
    );
    assert!(batches.len() > 3, "{batches:?}");
    let (last, full) = batches.split_last().map_or((0, &[][..]), |(l, f)| (*l, f));
    assert!(full.iter().all(|&n| n == 256), "{batches:?}");
    assert!(last < 256, "{batches:?}");
}
