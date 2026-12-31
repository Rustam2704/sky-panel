//! Somebody else's pictures through the real `sky-panel picture-worker` (`render::icons::foreign`): the same pixels as without it, and a
//! file that kills or stops whoever draws it is no picture, for the worker's price and not the panel's.
#![cfg(feature = "update")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use sky_panel::render::icons::foreign::{self, Ask, Kind, Waits};
use sky_panel::render::icons::{IconThemes, icon_pixmap, load_png_scaled, rasterize_svg, rasterize_svg_fit};
use sky_panel::render::vector::gpu::View;
use sky_testbus::ScratchDir;
use tiny_skia::{Color, Pixmap};

const PROGRAM: &str = env!("CARGO_BIN_EXE_sky-panel");
/// For every answer, on a machine however busy: what a test proves does not hang on it.
const LONG: Duration = Duration::from_secs(120);

/// The worker belongs to the whole process, and a program started by one test must not inherit what another holds open.
static ONE: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The panel's side with a worker that writes down each of its starts.
struct Bench {
    dir: ScratchDir,
    _alone: MutexGuard<'static, ()>,
}

impl Bench {
    fn new(name: &str) -> Bench {
        Bench::with(name, "", Waits::all(LONG))
    }

    /// `first`: shell lines run at every start, before the program itself takes the place of the shell; `$n` is the number of the start.
    fn with(name: &str, first: &str, waits: Waits) -> Bench {
        let alone = alone();
        let dir = ScratchDir::new(&format!("picture-worker-{name}"));
        let program = dir.path().join("program");
        let started = dir.path().join("started");
        fs::write(&started, "").unwrap();
        fs::write(&program, format!("#!/bin/sh\necho $$ >> '{0}'\nn=$(($(wc -l < '{0}')))\n{first}\nexec '{PROGRAM}' \"$@\"\n", started.display())).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        foreign::use_worker_within(program, waits);
        Bench { dir, _alone: alone }
    }

    /// The process of each start so far. One that was only just started may be missing.
    fn started(&self) -> Vec<i32> {
        fs::read_to_string(self.dir.path().join("started")).unwrap().lines().map(|pid| pid.parse().unwrap()).collect()
    }

    /// Ends the worker from outside, as the system may.
    fn end_worker(&self) {
        let pid = *self.started().last().unwrap();
        // SAFETY: `pid` is the worker, a child of this process that has not been waited for.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    }

    /// Whether the worker answers, and how many there were up to that answer.
    fn starts(&self) -> usize {
        // a picture not asked for before
        let new = format!("<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'><rect id='{:?}' width='8' height='8' fill='#00ff00'/></svg>", Instant::now());
        assert_eq!(ask(Kind::SvgStretch, (8, 8), new.as_bytes()).expect("an ordinary picture").pixel(4, 4).unwrap().green(), 255);
        self.started().len()
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        // ends the worker and waits for it; this program is never started
        foreign::use_worker(PathBuf::from("/nonexistent"));
    }
}

fn ask(kind: Kind, size: (u32, u32), bytes: &[u8]) -> Option<Pixmap> {
    foreign::picture(&Ask { kind, size, bytes }, Path::new("some.icon"))
}

fn svg(inside: &str) -> String {
    format!("<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' viewBox='0 0 16 16'>{inside}</svg>")
}

const DOT: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

/// Files the drawing dies of (the finds of the fuzzer).
fn deadly() -> Vec<String> {
    [
        "<rect x='-10000000000' y='-10000000000' width='20000000000' height='20000000000'/>",
        "<path d='M0 8H16' stroke='#000' stroke-width='10000000000'/>",
        "<mask id='m' width='1e38' height='1'><rect width='16' height='16' fill='#fff'/></mask><rect width='16' height='16' mask='url(#m)'/>",
        &format!("<image x='1000000000' width='100' height='1' xlink:href='{DOT}'/>"),
        "<pattern id='p' width='1000000' height='1000000' patternUnits='userSpaceOnUse'><rect width='9' height='9'/></pattern><rect width='16' height='16' fill='url(#p)'/>",
    ]
    .map(svg)
    .to_vec()
}

const TURBULENCE: &str = "<filter id='f'><feTurbulence baseFrequency='0.1' numOctaves='100000000'/></filter><rect width='16' height='16' filter='url(#f)'/>";
const ARC: &str = "<path d='M1 1a2 2 0 0 1 1e38 1z'/>";

/// The processor time of all the children waited for so far.
fn children_time() -> Duration {
    // SAFETY: `usage` is a whole `rusage`, zeroed, which the call fills.
    let usage = unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        assert_eq!(libc::getrusage(libc::RUSAGE_CHILDREN, &raw mut usage), 0);
        usage
    };
    let time = |t: libc::timeval| Duration::new(t.tv_sec as u64, t.tv_usec as u32 * 1000);
    time(usage.ru_utime) + time(usage.ru_stime)
}

/// The limit is three seconds; the rest is the start of the program.
fn assert_ended_by_its_own_time(took: Duration) {
    assert!(took > Duration::from_millis(2700) && took < Duration::from_millis(6000), "{took:?}");
}

/// The worker by itself: its input is the other end of the socket.
fn worker() -> (Child, UnixStream) {
    let (mut ours, theirs) = UnixStream::pair().unwrap();
    let child = Command::new(PROGRAM).arg(foreign::COMMAND).stdin(OwnedFd::from(theirs)).stdout(Stdio::null()).spawn().expect("spawn sky-panel");
    ours.set_read_timeout(Some(LONG)).unwrap();
    let mut word = [0; 8];
    ours.read_exact(&mut word).expect("its first word");
    assert_eq!(&word, b"pictures");
    (child, ours)
}

fn end_of(mut child: Child) -> ExitStatus {
    let until = Instant::now() + LONG;
    while Instant::now() < until {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("it did not end by itself");
}

#[test]
fn a_picture_has_the_same_pixels_as_without_the_worker() {
    let bench = Bench::new("same");
    let icons = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/render/menu_icons");
    let mut files: Vec<PathBuf> = fs::read_dir(icons).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "svg")).collect();
    files.sort();
    let mut svgs: Vec<Vec<u8>> = files.iter().map(|f| fs::read(f).unwrap()).collect();
    svgs.push(svg("<defs><radialGradient id='g'><stop stop-color='#f80'/><stop offset='1' stop-color='#08f' stop-opacity='.2'/></radialGradient><filter id='b'><feGaussianBlur stdDeviation='1'/></filter></defs>\
        <circle cx='7' cy='9' r='6' fill='url(#g)' stroke='#123' stroke-width='.7' filter='url(#b)'/>").into_bytes());
    svgs.push(svg(&format!("<image width='9' height='7' xlink:href='{DOT}'/>")).into_bytes());
    svgs.push(b"<svg xmlns='http://www.w3.org/2000/svg' width='30' height='10'><path d='M1 1L29 9' stroke='red'/></svg>".to_vec());
    assert!(svgs.len() > 10);
    for (i, bytes) in svgs.iter().enumerate() {
        for size in [(16, 16), (45, 33), (200, 200)] {
            assert!(ask(Kind::SvgStretch, size, bytes) == rasterize_svg(bytes, size.0, size.1), "svg {i} stretched to {size:?}");
            assert!(ask(Kind::SvgFit, size, bytes) == rasterize_svg_fit(bytes, size), "svg {i} fit into {size:?}");
        }
    }
    let mut picture = Pixmap::new(24, 16).unwrap();
    for (i, pixel) in picture.pixels_mut().iter_mut().enumerate() {
        *pixel = Color::from_rgba8((i * 7) as u8, (i * 3) as u8, 90, (i % 256) as u8).premultiply().to_color_u8();
    }
    let file = bench.dir.path().join("picture.png");
    picture.save_png(&file).unwrap();
    let bytes = fs::read(&file).unwrap();
    for (w, h) in [(24, 16), (22, 22), (200, 100)] {
        let got = ask(Kind::Png, (w, h), &bytes);
        assert!(got.is_some() && got == load_png_scaled(&file, w, h), "png at {w}x{h}");
        assert!(ask(Kind::Png, (w, h), &bytes) == got, "the second time");
    }
    for (kind, bytes) in [(Kind::SvgStretch, &b"no picture"[..]), (Kind::Png, b"no picture"), (Kind::Png, &svgs[0]), (Kind::SvgFit, &bytes)] {
        assert!(ask(kind, (16, 16), bytes).is_none(), "nothing in either");
    }
    assert_eq!(bench.starts(), 1, "one worker for all of it");
}

#[test]
fn a_file_the_drawing_dies_of_is_no_picture_and_the_next_one_is_drawn() {
    let bench = Bench::new("deadly");
    assert_eq!(bench.starts(), 1);
    for (i, bytes) in deadly().iter().enumerate() {
        assert!(ask(Kind::SvgStretch, (16, 16), bytes.as_bytes()).is_none(), "{bytes}");
        assert_eq!(bench.starts(), i + 2, "it did not die of {bytes}");
    }
    let starts = bench.starts();
    for bytes in deadly() {
        for (kind, size) in [(Kind::SvgStretch, (16, 16)), (Kind::SvgStretch, (40, 40)), (Kind::SvgFit, (16, 16))] {
            assert!(ask(kind, size, bytes.as_bytes()).is_none());
        }
    }
    assert_eq!(bench.starts(), starts, "no worker is spent on them again");
}

#[test]
fn a_file_that_is_never_done_costs_its_processor_time_once() {
    let bench = Bench::new("endless");
    for inside in [TURBULENCE, ARC] {
        let bytes = svg(inside);
        let starts = bench.starts();
        let before = children_time();
        assert!(ask(Kind::SvgFit, (16, 16), bytes.as_bytes()).is_none(), "{inside}");
        assert_ended_by_its_own_time(children_time() - before);
        assert_eq!(bench.starts(), starts + 1);
        assert!(ask(Kind::SvgFit, (16, 16), bytes.as_bytes()).is_none(), "{inside}");
        assert_eq!(bench.starts(), starts + 1, "known now");
    }
}

// the work grows with the pixels, so a file that was too much at one size may be a picture at a much smaller one
#[test]
fn a_file_not_done_in_time_is_tried_again_only_at_a_quarter_of_the_pixels() {
    let bench = Bench::new("endless-smaller");
    let bytes = svg(TURBULENCE);
    assert!(ask(Kind::SvgStretch, (16, 16), bytes.as_bytes()).is_none());
    let starts = bench.starts();
    for side in [40, 16, 12, 9] {
        assert!(ask(Kind::SvgStretch, (side, side), bytes.as_bytes()).is_none());
        assert_eq!(bench.starts(), starts, "{side}: nearly the same work or more, not tried");
    }
    assert!(ask(Kind::SvgStretch, (8, 8), bytes.as_bytes()).is_none());
    assert_eq!(bench.starts(), starts + 1, "a quarter of the pixels: tried, and it is none there too");
    assert!(ask(Kind::SvgStretch, (8, 8), bytes.as_bytes()).is_none());
    assert_eq!(bench.starts(), starts + 1, "known now");
}

#[test]
fn a_worker_ended_from_outside_costs_no_picture() {
    let bench = Bench::new("killed");
    assert_eq!(bench.starts(), 1);
    let bytes = svg("<rect width='16' height='16' fill='#00ff00'/>");
    for (i, signal) in [libc::SIGKILL, libc::SIGTERM, libc::SIGKILL].into_iter().enumerate() {
        let pid = *bench.started().last().unwrap();
        // SAFETY: `pid` is the worker, a child of this process that has not been waited for.
        assert_eq!(unsafe { libc::kill(pid, signal) }, 0);
        let side = 16 + i as u32;
        assert_eq!(ask(Kind::SvgStretch, (side, side), bytes.as_bytes()).expect("drawn by the next one").pixel(8, 8).unwrap().green(), 255);
        assert_eq!(bench.starts(), i + 2);
    }
}

/// What becomes of a picture whose first worker takes the question and then does `what`.
fn after_the_first(name: &str, what: &str) -> (Option<Pixmap>, usize) {
    // `cat` of one block: the whole of a short question
    let bench = Bench::with(name, &format!("if [ $n = 1 ]; then printf pictures >&0; dd bs=4096 count=1 of=/dev/null 2>/dev/null; {what}; fi"), Waits::all(LONG));
    let bytes = svg("<rect width='16' height='16' fill='#00ff00'/>");
    let got = ask(Kind::SvgStretch, (16, 16), bytes.as_bytes());
    let again = ask(Kind::SvgStretch, (16, 16), bytes.as_bytes());
    assert!(got == again);
    (got, bench.starts())
}

#[test]
fn a_worker_that_ends_or_babbles_in_the_middle_is_not_the_fault_of_the_file() {
    for (name, what) in [("kill", "kill -KILL $$"), ("term", "kill -TERM $$"), ("exit", "exit 3"), ("babble", "printf 123456789 >&0; exec sleep 600"), ("cut", "printf '\\001\\020' >&0; exit 0")] {
        let (got, starts) = after_the_first(name, what);
        assert_eq!(got.expect(name).pixel(8, 8).unwrap().green(), 255, "{name}");
        assert_eq!(starts, 2, "{name}");
    }
}

// a busy machine: the worker is there and is not given the processor
#[test]
fn a_worker_that_was_given_no_time_is_ended_and_says_nothing_of_the_file() {
    let bench = Bench::with("late", "if [ $n = 1 ]; then printf pictures >&0; exec sleep 600; fi", Waits { answer: Duration::from_secs(2), ..Waits::all(LONG) });
    let bytes = svg("<rect width='16' height='16' fill='#00ff00'/>");
    assert!(ask(Kind::SvgStretch, (16, 16), bytes.as_bytes()).is_none());
    let first = bench.started()[0];
    // SAFETY: signal 0 only asks whether the process is there.
    assert_eq!(unsafe { libc::kill(first, 0) }, -1, "ended and waited for");
    // the two seconds were for the silence of the first
    foreign::waits(Waits::all(LONG));
    assert_eq!(ask(Kind::SvgStretch, (16, 16), bytes.as_bytes()).expect("asked again, of the next worker").pixel(8, 8).unwrap().green(), 255);
    assert_eq!(bench.started().len(), 2);
}

#[test]
fn a_worker_that_worked_all_the_time_and_is_late_makes_the_file_no_picture() {
    // bound to time by what it shows: within these four seconds the machine has to give the worker a second and a half on a processor
    let _bench = Bench::with("late-at-work", "if [ $n = 1 ]; then printf pictures >&0; while :; do :; done; fi", Waits { answer: Duration::from_secs(4), ..Waits::all(LONG) });
    let bytes = svg("<rect width='16' height='16' fill='#00ff00'/>");
    assert!(ask(Kind::SvgStretch, (16, 16), bytes.as_bytes()).is_none());
    foreign::waits(Waits::all(LONG));
    assert!(ask(Kind::SvgStretch, (16, 16), bytes.as_bytes()).is_none(), "not tried again, though the next worker is a good one");
    let other = svg("<rect width='16' height='16' fill='#0000ff'/>");
    assert_eq!(ask(Kind::SvgStretch, (16, 16), other.as_bytes()).expect("another file").pixel(8, 8).unwrap().blue(), 255);
}

#[test]
fn a_worker_that_did_not_start_is_tried_again_later_and_draws_from_then_on() {
    // the first ends without its word: its end, not a wait, says that it did not start, and its start is written down before that
    let bench = Bench::with("again", "if [ $n = 1 ]; then exit 0; fi", Waits::all(LONG));
    let bytes = svg("<rect width='16' height='16' fill='#00ff00'/>");
    for side in [16, 17] {
        assert!(ask(Kind::SvgStretch, (side, side), bytes.as_bytes()).is_some_and(|got| Some(got) == rasterize_svg(bytes.as_bytes(), side, side)), "drawn here");
    }
    assert_eq!(bench.started().len(), 1, "not tried again while the wait before the next try lasts");
    foreign::waits(Waits { again: Duration::ZERO, ..Waits::all(LONG) });
    assert_eq!(bench.starts(), 2, "the next picture after the wait starts one, and it draws");
    let pid = *bench.started().last().unwrap();
    // SAFETY: `pid` is the worker, a child of this process that has not been waited for.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    assert_eq!(bench.starts(), 3, "it was the one that drew: without it another is started");
}

#[test]
fn a_picture_a_worker_was_lost_on_is_not_drawn_here_when_no_other_starts() {
    // the first takes the question and ends; none after it says its word
    let _bench = Bench::with("lost", "if [ $n = 1 ]; then printf pictures >&0; dd bs=4096 count=1 of=/dev/null 2>/dev/null; exit 3; fi; exit 0", Waits::all(LONG));
    let bytes = svg("<rect width='16' height='16' fill='#00ff00'/>");
    assert!(ask(Kind::SvgStretch, (16, 16), bytes.as_bytes()).is_none(), "it may be what ended the worker");
    let other = svg("<rect width='16' height='16' fill='#0000ff'/>");
    assert!(ask(Kind::SvgStretch, (16, 16), other.as_bytes()).is_some_and(|got| Some(got) == rasterize_svg(other.as_bytes(), 16, 16)), "what no worker was lost on is drawn here");
}

#[test]
fn without_a_worker_that_works_pictures_are_drawn_here() {
    let bytes = svg("<rect width='16' height='16' fill='#00ff00'/>");
    let drawn_here = || {
        for side in [16, 20] {
            assert!(ask(Kind::SvgStretch, (side, side), bytes.as_bytes()).is_some_and(|got| Some(got) == rasterize_svg(bytes.as_bytes(), side, side)));
        }
    };
    {
        let _alone = alone();
        foreign::use_worker(PathBuf::from("/nonexistent/sky-panel"));
        foreign::warm_up();
        drawn_here();
    }
    // the last two are ended here, not waited for
    // only a wait shows that the silent one is silent; its second try is as far off as that of the others
    for (name, what, word) in [("ends", "exit 0", LONG), ("silent", "exec sleep 600", Duration::from_millis(300)), ("other", "printf 'no such!' >&0; exec sleep 600", LONG)] {
        let bench = Bench::with(name, what, Waits { word, ..Waits::all(LONG) });
        drawn_here();
        foreign::warm_up();
        let started = bench.started();
        assert!(started.len() <= 1, "{name}: tried once");
        for pid in started {
            // SAFETY: signal 0 only asks whether the process is there.
            assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "{name}: gone");
        }
    }
}

#[test]
fn a_worker_started_early_is_the_one_that_draws() {
    let bench = Bench::new("early");
    foreign::warm_up();
    foreign::warm_up();
    assert_eq!(bench.starts(), 1);
}

#[test]
fn a_worker_ends_with_its_panel() {
    let _alone = alone();
    let (child, socket) = worker();
    drop(socket);
    assert_eq!(end_of(child).code(), Some(0), "nothing to do");

    let (child, mut socket) = worker();
    let bytes = svg(TURBULENCE);
    let head = [&[1][..], &16u32.to_le_bytes(), &16u32.to_le_bytes(), &(bytes.len() as u32).to_le_bytes()].concat();
    socket.write_all(&[&head, bytes.as_bytes()].concat()).unwrap();
    let before = children_time();
    drop(socket);
    assert_eq!(end_of(child).signal(), Some(libc::SIGPROF), "busy for ever");
    assert_ended_by_its_own_time(children_time() - before);
}

#[test]
fn a_worker_holds_nothing_open_that_its_panel_let_through() {
    let _alone = alone();
    let (mut reader, writer) = std::io::pipe().unwrap();
    rustix::io::fcntl_setfd(&writer, rustix::io::FdFlags::empty()).unwrap();
    rustix::fs::fcntl_setfl(&reader, rustix::fs::OFlags::NONBLOCK).unwrap();
    let (mut child, socket) = worker();
    assert_eq!(reader.read(&mut [0]).map_err(|e| e.kind()), Err(ErrorKind::WouldBlock), "this process has it open");
    drop(writer);
    assert_eq!(reader.read(&mut [0]).unwrap(), 0, "and nobody else");
    assert!(child.try_wait().unwrap().is_none(), "the worker is there");
    drop(socket);
    assert_eq!(end_of(child).code(), Some(0));
}

#[test]
fn a_person_who_types_the_command_is_told_that_it_is_not_for_them() {
    let _alone = alone();
    let out = Command::new(PROGRAM).arg(foreign::COMMAND).stdin(Stdio::null()).output().expect("spawn sky-panel");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("internal command"));
}

#[test]
fn the_icon_file_of_a_program_is_drawn_by_the_worker_wherever_it_shows() {
    let bench = Bench::new("files");
    let dir = bench.dir.path().join("icons");
    fs::create_dir(&dir).unwrap();
    let deadly = deadly();
    let starts = bench.starts();
    // the tray, the dock, the menus
    let icon = dir.join("app.svg");
    fs::write(&icon, &deadly[0]).unwrap();
    assert!(icon_pixmap(&icon, 16, 16).is_none());
    assert_eq!(bench.starts(), starts + 1);
    let mut green = Pixmap::new(16, 16).unwrap();
    green.fill(Color::from_rgba8(0, 255, 0, 255));
    green.save_png(dir.join("app.png")).unwrap();
    assert_eq!(icon_pixmap(&dir.join("app.png"), 16, 16).expect("the picture beside it").pixel(8, 8).unwrap().green(), 255);
    // a launcher on the bar
    let mut themes = IconThemes::with_bases(vec![dir.clone()]);
    let mut launcher = |name: &str| themes.launcher_icon_at(&["none"], &dir.join(name).display().to_string(), (22.0, 22.0), (0.0, 0.0), 1.0, &View::Uniform(1.0));
    fs::write(dir.join("launcher.svg"), &deadly[1]).unwrap();
    assert!(launcher("launcher.svg").is_err());
    assert_eq!(bench.starts(), starts + 2);
    fs::write(dir.join("launcher.svg"), svg("<rect width='16' height='16' fill='#00ff00'/>")).unwrap();
    let (_, drawn) = launcher("launcher.svg").expect("another file by the same name");
    assert_eq!(drawn.pixel(11, 11).unwrap().green(), 255);
    assert_eq!(bench.starts(), starts + 2);
    // a launcher takes a PNG of its own size or larger. Only a picture the worker is asked for finds that it is gone and starts
    // the next one
    let mut large = Pixmap::new(32, 32).unwrap();
    large.fill(Color::from_rgba8(0, 255, 0, 255));
    large.save_png(dir.join("launcher.png")).unwrap();
    bench.end_worker();
    let (_, drawn) = launcher("launcher.png").expect("a PNG");
    assert_eq!(drawn.pixel(11, 11).unwrap().green(), 255);
    assert_eq!(bench.started().len(), starts + 3);
}

#[test]
fn a_png_fit_into_a_size_is_drawn_by_the_worker() {
    let bench = Bench::new("png-fit");
    assert_eq!(bench.starts(), 1);
    let mut green = Pixmap::new(64, 32).unwrap();
    green.fill(Color::from_rgba8(0, 255, 0, 255));
    let bytes = green.encode_png().unwrap();
    bench.end_worker();
    let got = ask(Kind::PngFit, (22, 22), &bytes).expect("drawn");
    assert_eq!((got.width(), got.height(), got.pixel(11, 5).unwrap().green()), (22, 11, 255));
    assert_eq!(bench.started().len(), 2, "not asked of the worker");
}

#[test]
fn a_png_that_says_it_is_huge_is_refused_and_the_worker_stays() {
    let bench = Bench::new("png-huge");
    assert_eq!(bench.starts(), 1);
    let side = 100_000u32.to_be_bytes();
    // the signature, IHDR of 8 bit RGBA, an empty IDAT; the checksums are not looked at before the size is
    let bytes = [&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..], &side, &side, &[8, 6, 0, 0, 0], &[0; 4], b"\0\0\0\0IDAT", &[0; 4]].concat();
    assert!(ask(Kind::PngFit, (22, 22), &bytes).is_none());
    assert_eq!(bench.starts(), 1, "the same worker");
}
