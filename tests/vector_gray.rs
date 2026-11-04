//! Differential test of the qgrayraster.c port against the real Qt 6.12.0 C code: every file under
//! tests/fixtures/vector/gray/ holds an outline, the clip box and the callback batches the C harness printed
//! (harness.c + gen.py there regenerate them). Equality is exact: every batch boundary, span x/y/len/coverage, order.
use sky_panel::render::vector::gray::{ClipBox, Error, Outline, Span, Vector, render};
use std::fs;
use std::path::PathBuf;

struct Case {
    flags: u32,
    clip: ClipBox,
    points: Vec<Vector>,
    tags: Vec<u8>,
    contours: Vec<i32>,
    expect: Vec<Vec<Span>>,
    expect_err: Option<Error>,
}

fn nums<T: std::str::FromStr>(line: &str) -> Vec<T> {
    line.split_whitespace().filter_map(|t| t.parse().ok()).collect()
}

fn parse(text: &str) -> Case {
    let mut lines = text.lines();
    let mut next = || lines.next().unwrap_or("");
    let flags: Vec<u32> = nums(next());
    let clip: Vec<i32> = nums(next());
    let n: Vec<usize> = nums(next());
    let n = n.first().copied().unwrap_or(0);
    let (mut points, mut tags) = (Vec::new(), Vec::new());
    for _ in 0..n {
        let v: Vec<i64> = nums(next());
        points.push(Vector { x: v[0] as i32, y: v[1] as i32 });
        tags.push(v[2] as u8);
    }
    let nc: Vec<usize> = nums(next());
    let _ = nc;
    let contours: Vec<i32> = nums(next());
    assert_eq!(next(), "expect");
    let mut expect: Vec<Vec<Span>> = Vec::new();
    let mut expect_err = None;
    for line in lines {
        if let Some(rest) = line.strip_prefix("B ") {
            let count: usize = rest.trim().parse().unwrap_or(0);
            expect.push(Vec::with_capacity(count));
        } else if let Some(rest) = line.strip_prefix("E ") {
            expect_err = Some(if rest.trim() == "oom" { Error::OutOfMemory } else { Error::InvalidOutline });
        } else {
            let v: Vec<i64> = nums(line);
            let span = Span { y: v[0] as i32, x: v[1] as i32, len: v[2] as u32, coverage: v[3] as u8 };
            let Some(batch) = expect.last_mut() else { panic!("span before batch header") };
            batch.push(span);
        }
    }
    Case {
        flags: flags[0],
        clip: ClipBox { x_min: clip[0], y_min: clip[1], x_max: clip[2], y_max: clip[3] },
        points,
        tags,
        contours,
        expect,
        expect_err,
    }
}

fn run(case: &Case) -> (Vec<Vec<Span>>, Option<Error>) {
    let outline = Outline { points: &case.points, tags: &case.tags, contours: &case.contours, flags: case.flags };
    let mut got: Vec<Vec<Span>> = Vec::new();
    let r = render(&outline, case.clip, &mut |spans| got.push(spans.to_vec()));
    (got, r.err())
}

fn check_dir(sub: &str, min_files: usize) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/vector/gray").join(sub);
    let Ok(read_dir) = fs::read_dir(&dir) else { panic!("fixture dir {dir:?}") };
    let mut files: Vec<_> = read_dir
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "txt") && p.file_name().is_some_and(|n| n != "README.txt"))
        .collect();
    files.sort();
    assert!(files.len() >= min_files, "only {} fixtures", files.len());
    let mut spans_total = 0usize;
    let mut with_error = 0usize;
    for path in &files {
        let Ok(text) = fs::read_to_string(path) else { panic!("read {path:?}") };
        let case = parse(&text);
        let (got, err) = run(&case);
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        assert_eq!(err, case.expect_err, "{name}: error");
        assert_eq!(got.len(), case.expect.len(), "{name}: number of callback batches");
        for (i, (g, e)) in got.iter().zip(&case.expect).enumerate() {
            assert_eq!(g.len(), e.len(), "{name}: batch {i} length");
            for (j, (gs, es)) in g.iter().zip(e).enumerate() {
                assert_eq!(gs, es, "{name}: batch {i} span {j}");
            }
            spans_total += g.len();
        }
        with_error += usize::from(err.is_some());
    }
    eprintln!("{} fixtures, {} spans compared, {} with an error result", files.len(), spans_total, with_error);
}

#[test]
fn matches_qt_c_code_on_every_fixture() {
    check_dir("", 60);
}

/// The 1 MiB pool overflow ("Rasterization of primitive failed"); quadratic cell lists make it ~30 s in a debug build.
#[test]
#[ignore = "slow in debug builds: cargo test --release -p sky-panel --test vector_gray -- --ignored"]
fn matches_qt_c_code_on_pool_exhaustion() {
    check_dir("slow", 1);
}

#[test]
fn spans_are_batched_by_at_most_256_and_in_scanline_order() {
    // a plain triangle: every batch <= 256, y never decreases, x ascends within a row
    let points = [Vector { x: 64, y: 64 }, Vector { x: 90 * 64, y: 100 * 64 }, Vector { x: 5 * 64, y: 120 * 64 }];
    let tags = [1u8, 1, 1];
    let outline = Outline { points: &points, tags: &tags, contours: &[2], flags: 0 };
    let clip = ClipBox { x_min: 0, y_min: 0, x_max: 100, y_max: 130 };
    let mut last: Option<Span> = None;
    let mut batches = 0;
    let r = render(&outline, clip, &mut |spans| {
        batches += 1;
        assert!(!spans.is_empty() && spans.len() <= 256);
        for s in spans {
            if let Some(p) = last {
                assert!(s.y > p.y || (s.y == p.y && s.x >= p.x + p.len as i32));
            }
            last = Some(*s);
        }
    });
    assert_eq!(r, Ok(()));
    assert!(batches >= 1);
}

#[test]
fn malformed_outlines_are_errors_not_panics() {
    let clip = ClipBox { x_min: 0, y_min: 0, x_max: 10, y_max: 10 };
    let pts = [Vector { x: 0, y: 0 }, Vector { x: 640, y: 0 }, Vector { x: 640, y: 640 }];
    // contour end past the point array
    let o = Outline { points: &pts, tags: &[1, 1, 1], contours: &[7], flags: 0 };
    assert_eq!(render(&o, clip, &mut |_| {}), Err(Error::InvalidOutline));
    // tags shorter than points
    let o = Outline { points: &pts, tags: &[1], contours: &[2], flags: 0 };
    assert_eq!(render(&o, clip, &mut |_| {}), Err(Error::InvalidOutline));
    // contours not covering all points
    let o = Outline { points: &pts, tags: &[1, 1, 1], contours: &[1], flags: 0 };
    assert_eq!(render(&o, clip, &mut |_| {}), Err(Error::InvalidOutline));
    // empty outline is fine and silent
    let o = Outline { points: &[], tags: &[], contours: &[], flags: 0 };
    assert_eq!(render(&o, clip, &mut |_| panic!("no spans expected")), Ok(()));
}
