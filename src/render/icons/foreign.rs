//! A picture somebody else made - the icon of a program, of a tray item or of a theme, a file picked for a menu row - from its bytes to
//! pixels. The bytes may be anything: what they say of themselves is checked before a decoder allocates by it, and the decoders and
//! the rasteriser, which panic, ask for terabytes or never end on some of them, run in a process of their own, the worker.
//!
//! [`picture`] is the one way in. It waits for the answer of the worker (`sky-panel picture-worker`, [`worker_main`]), which draws with
//! the same [`draw`] this process would. A file the worker dies of is no picture and is not tried again as long as its content is the
//! same. One it does not finish within [`TIME`] of processor time is none at that size and is tried again only where it is a quarter
//! of the work or less. A worker that got no processor time for it (a busy machine) says nothing of the file. A program that has not
//! named a worker ([`use_worker`]: the programs that take this library) and one whose worker does not start draw in their own process;
//! a worker that did not start is tried again later, when a picture is asked for, after a wait that doubles. A picture a worker was
//! lost on is not drawn in this process.
//!
//! The two speak over a socket, the worker's standard input; numbers are little endian:
//!
//! ```text
//! worker  "pictures"                                                        once, it can draw
//! panel   kind u8, width u32, height u32, length u32, the bytes             a picture is asked for
//! worker  0 | 1, width u32, height u32, the pixels (premultiplied RGBA)     none | drawn
//! ```
//!
//! The worker reads no files, the panel hands it their bytes. The end of its input is its end, so it does not outlive the panel: a
//! calculation it is busy with then is ended by the limit of its processor time.

use std::collections::VecDeque;
use std::hash::{BuildHasher as _, RandomState};
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rustix::process::{DumpableBehavior, Resource, Rlimit};
use tiny_skia::{IntSize, Pixmap, PixmapPaint, Transform};

use crate::log;

/// The largest PNG file read as a picture, in bytes.
pub const PNG_MAX_BYTES: usize = 32 * 1024 * 1024;
/// The most pixels a PNG may say it has and a picture may be asked for: 4096 x 4096. No icon of the installed themes is larger; a file
/// of a hundred bytes can say 1 000 000 x 1 000 000, and the decoder allocates what the file says.
const MAX_PIXELS: u64 = 1 << 24;
pub(super) const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// What the bytes are and how they fill the asked size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// an SVG stretched to exactly the size
    SvgStretch,
    /// an SVG in its own aspect ratio, at most the size
    SvgFit,
    /// a PNG stretched to exactly the size
    Png,
    /// a PNG in its own aspect ratio, at most the size, scaled as Qt's `KIconEngine` scales a launcher's icon
    PngFit,
}

impl Kind {
    const ALL: [Kind; 4] = [Kind::SvgStretch, Kind::SvgFit, Kind::Png, Kind::PngFit];

    fn byte(self) -> u8 {
        match self {
            Kind::SvgStretch => 1,
            Kind::SvgFit => 2,
            Kind::Png => 3,
            Kind::PngFit => 4,
        }
    }

    /// the largest file of the kind that is read
    fn max_bytes(self) -> usize {
        match self {
            Kind::SvgStretch | Kind::SvgFit => super::SVG_MAX_BYTES,
            Kind::Png | Kind::PngFit => PNG_MAX_BYTES,
        }
    }
}

/// One picture to be drawn.
#[derive(Clone, Copy, Debug)]
pub struct Ask<'a> {
    pub kind: Kind,
    /// device pixels
    pub size: (u32, u32),
    pub bytes: &'a [u8],
}

impl Ask<'_> {
    fn within_limits(&self) -> bool {
        within_limits(self.kind, self.size, self.bytes.len())
    }

    fn pixels(&self) -> u64 {
        u64::from(self.size.0) * u64::from(self.size.1)
    }
}

fn within_limits(kind: Kind, (w, h): (u32, u32), length: usize) -> bool {
    w > 0 && h > 0 && u64::from(w) * u64::from(h) <= MAX_PIXELS && length <= kind.max_bytes()
}

/// The pixels of `ask`, drawn in this process.
pub(crate) fn draw(ask: &Ask) -> Option<Pixmap> {
    let (w, h) = ask.size;
    match ask.kind {
        Kind::SvgStretch => super::rasterize_svg(ask.bytes, w, h),
        Kind::SvgFit => super::rasterize_svg_fit(ask.bytes, ask.size),
        Kind::Png => stretch_png(ask.bytes, w, h),
        Kind::PngFit => super::kirigami::png_fit(ask.bytes, ask.size),
    }
}

fn stretch_png(data: &[u8], w: u32, h: u32) -> Option<Pixmap> {
    png_head(data)?;
    let src = Pixmap::decode_png(data).ok()?;
    if src.width() == w && src.height() == h {
        return Some(src);
    }
    let mut dst = Pixmap::new(w, h)?;
    let t = Transform::from_scale(w as f32 / src.width() as f32, h as f32 / src.height() as f32);
    let paint = PixmapPaint { quality: tiny_skia::FilterQuality::Bicubic, ..PixmapPaint::default() };
    dst.draw_pixmap(0, 0, src.as_ref(), &paint, t, None);
    Some(dst)
}

/// The size of a PNG that may be given to the decoder; `None` for a file or a picture over the limits, for one that ends before its
/// pixels, and for a palette that is not a whole number of colours (png 0.18 reads past its end and panics).
pub(super) fn png_head(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() > PNG_MAX_BYTES {
        return None;
    }
    let mut rest = data.strip_prefix(PNG_SIGNATURE)?;
    let mut size = None;
    loop {
        let (length, after) = rest.split_first_chunk::<4>()?;
        let (name, after) = after.split_first_chunk::<4>()?;
        if name == b"IDAT" {
            return size;
        }
        let length = u32::from_be_bytes(*length) as usize;
        let body = after.get(..length)?;
        match name {
            b"IHDR" if length == 13 && size.is_none() => {
                let word = |i: usize| u32::from_be_bytes([body[i], body[i + 1], body[i + 2], body[i + 3]]);
                let (w, h) = (word(0), word(4));
                if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS {
                    return None;
                }
                size = Some((w, h));
            }
            // the header comes first, once and whole
            b"IHDR" => return None,
            _ if size.is_none() => return None,
            b"PLTE" if !length.is_multiple_of(3) => return None,
            _ => {}
        }
        // the checksum
        rest = after.get(length..)?.get(4..)?;
    }
}

// ---------------------------------------------------------------------------------------------------------------
// the panel's side
// ---------------------------------------------------------------------------------------------------------------

/// The worker's word on the command line.
pub const COMMAND: &str = "picture-worker";
/// What the worker says first.
const READY: &[u8; 8] = b"pictures";
/// How long the panel waits, for each of the three [`Waits`]. Not what ends a picture that takes for ever: the worker's
/// own [`TIME`] does, which a busy machine does not shorten. It is longer than [`TIME`], so a worker that is late and has not worked
/// for most of that time was kept from the processor, and its lateness is not the file's.
const WAIT: Duration = Duration::from_secs(5);
/// The longest wait before a worker that did not start is tried again, in times of [`Waits::again`].
const AGAIN_MOST: u32 = 64;

/// How long the panel's side waits, and for what. Three waits and not one: a test that needs one of them short must not cut the others,
/// which a busy machine makes long.
#[derive(Clone, Copy, Debug)]
pub struct Waits {
    /// for the first word of a worker that was just started; one silent for so long did not start
    pub word: Duration,
    /// for each answer; a worker without one by then is ended
    pub answer: Duration,
    /// before a worker that did not start is tried again; doubled with each failure in a row
    pub again: Duration,
}

impl Waits {
    /// The same for all three.
    pub fn all(wait: Duration) -> Waits {
        Waits { word: wait, answer: wait, again: wait }
    }
}

/// The pictures drawn last that are kept for the next time they are asked for: a menu asks for those of its rows at every repaint.
const KEPT: usize = 64;
const KEPT_BYTES: usize = 8 * 1024 * 1024;
/// How many files that are no pictures are remembered.
const REFUSED: usize = 256;

/// The state of the worker and all that is known from it; `None`: this program has not named one.
static PICTURES: Mutex<Option<Pictures>> = Mutex::new(None);

fn pictures() -> MutexGuard<'static, Option<Pictures>> {
    PICTURES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// From here on somebody else's pictures are drawn by `program picture-worker`.
pub fn use_worker(program: PathBuf) {
    use_worker_within(program, Waits::all(WAIT));
}

/// [`use_worker`] with waits of its own: a test on a busy machine gives more, one of a silent worker less.
pub fn use_worker_within(program: PathBuf, waits: Waits) {
    *pictures() = Some(Pictures::new(program, waits));
}

/// Other waits from here on, for the worker there is and those after it; what is known stays: the worker, its failures, the pictures.
/// Nothing where no worker was named. For tests: one goes from "not tried again while the wait lasts" to "tried again" by this call, at
/// a moment of its own choice, and not by a sleep that a busy machine makes too short.
pub fn waits(waits: Waits) {
    if let Some(pictures) = pictures().as_mut() {
        pictures.waits = waits;
    }
}

/// Start the worker, if there is one to be used, before the first picture needs it; does not wait for it.
pub fn warm_up() {
    if let Some(pictures) = pictures().as_mut()
        && pictures.worker.is_none()
    {
        pictures.start();
    }
}

/// The pixels of somebody else's picture; `None` when it is none. `from`, the file, is for the journal.
pub fn picture(ask: &Ask, from: &Path) -> Option<Pixmap> {
    if !ask.within_limits() {
        return None;
    }
    let answer = pictures().as_mut().map_or(Answer::NoWorker, |pictures| pictures.ask(ask, from));
    match answer {
        Answer::Picture(picture) => picture,
        Answer::NoWorker => draw(ask),
    }
}

enum Answer {
    Picture(Option<Pixmap>),
    /// there is none: the asking process has to draw
    NoWorker,
}

/// A file by what is in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Content {
    hash: u64,
    length: usize,
}

struct Drawn {
    content: Content,
    kind: Kind,
    size: (u32, u32),
    picture: Option<Pixmap>,
}

impl Drawn {
    fn weight(&self) -> usize {
        self.picture.as_ref().map_or(0, |p| p.data().len())
    }
}

/// A file that is no picture.
struct Refused {
    content: Content,
    /// asked for with more pixels than this, it is not tried; 0: at no size
    over: u64,
}

/// The worker did not start or did not say its first word.
struct Failed {
    at: Instant,
    /// how many times in a row
    times: u32,
}

struct Pictures {
    program: PathBuf,
    waits: Waits,
    worker: Option<Worker>,
    /// until it starts again; meanwhile the pictures are drawn in this process
    failed: Option<Failed>,
    /// the keys are drawn anew in each process: nobody can make a file that is taken for another one
    hasher: RandomState,
    refused: VecDeque<Refused>,
    /// the one asked for last is at the back
    drawn: VecDeque<Drawn>,
}

impl Pictures {
    fn new(program: PathBuf, waits: Waits) -> Pictures {
        Pictures { program, waits, worker: None, failed: None, hasher: RandomState::new(), refused: VecDeque::new(), drawn: VecDeque::new() }
    }

    fn ask(&mut self, ask: &Ask, from: &Path) -> Answer {
        let content = Content { hash: self.hasher.hash_one(ask.bytes), length: ask.bytes.len() };
        let pixels = ask.pixels();
        if self.refused.iter().any(|refused| refused.content == content && pixels > refused.over) {
            return Answer::Picture(None);
        }
        if let Some(picture) = self.kept(content, ask) {
            return Answer::Picture(picture);
        }
        let file = from.display().to_string();
        // once more with a new worker when the first was ended from outside
        for again in [false, true] {
            let wait = self.waits.answer;
            let Some(worker) = self.ready_worker() else {
                // what a worker was lost on is not drawn here: it may be what ended that worker
                return if again { Answer::Picture(None) } else { Answer::NoWorker };
            };
            let failure = match worker.draw(ask, wait) {
                Ok(picture) => {
                    self.keep(Drawn { content, kind: ask.kind, size: ask.size, picture: picture.clone() });
                    return Answer::Picture(picture);
                }
                Err(failure) => failure,
            };
            let verdict = worker.verdict(&failure, pixels);
            // at once: the next picture finds a worker that is up
            self.start();
            match verdict {
                Verdict::File { reason, over } => {
                    log::warn("picture-refused", &[("file", &file), ("reason", &reason), ("pixels", &pixels.to_string()), ("tried-up-to", &over.to_string())]);
                    self.refuse(content, over);
                    return Answer::Picture(None);
                }
                Verdict::Busy(reason) => {
                    // not asked again at once: that would be the same wait on the same machine
                    log::warn("picture-late", &[("file", &file), ("reason", &reason)]);
                    return Answer::Picture(None);
                }
                Verdict::Worker(reason) => log::warn("picture-worker-lost", &[("file", &file), ("reason", &reason)]),
            }
        }
        Answer::Picture(None)
    }

    fn refuse(&mut self, content: Content, over: u64) {
        if let Some(known) = self.refused.iter_mut().find(|refused| refused.content == content) {
            known.over = known.over.min(over);
            return;
        }
        if self.refused.len() == REFUSED {
            self.refused.pop_front();
        }
        self.refused.push_back(Refused { content, over });
    }

    /// The answer given before to the same question.
    fn kept(&mut self, content: Content, ask: &Ask) -> Option<Option<Pixmap>> {
        let at = self.drawn.iter().position(|d| d.content == content && d.kind == ask.kind && d.size == ask.size)?;
        let drawn = self.drawn.remove(at)?;
        let picture = drawn.picture.clone();
        self.drawn.push_back(drawn);
        Some(picture)
    }

    fn keep(&mut self, drawn: Drawn) {
        if drawn.weight() > KEPT_BYTES {
            return;
        }
        self.drawn.push_back(drawn);
        let mut bytes: usize = self.drawn.iter().map(Drawn::weight).sum();
        while self.drawn.len() > KEPT || bytes > KEPT_BYTES {
            bytes -= self.drawn.pop_front().map_or(0, |d| d.weight());
        }
    }

    /// A new worker in place of the one there is, if any, which is ended first. One that did not start is tried again only after a
    /// wait that doubles with each failure: asking for a picture is what brings the next try, and no try is made for nothing.
    fn start(&mut self) {
        self.worker = None;
        if let Some(failed) = &self.failed {
            let wait = self.waits.again.saturating_mul(AGAIN_MOST.min(1 << (failed.times - 1).min(31)));
            if failed.at.elapsed() < wait {
                return;
            }
        }
        match Worker::start(&self.program) {
            Ok(worker) => self.worker = Some(worker),
            Err(error) => self.fail(&error),
        }
    }

    fn ready_worker(&mut self) -> Option<&mut Worker> {
        if self.worker.is_none() {
            self.start();
        }
        match self.worker.as_mut()?.wait_ready(self.waits.word) {
            Ok(true) => {
                if let Some(failed) = self.failed.take() {
                    log::info("picture-worker-back", &[("program", &self.program.display().to_string()), ("after-failures", &failed.times.to_string())]);
                }
            }
            Ok(false) => {}
            Err(error) => self.fail(&error),
        }
        self.worker.as_mut()
    }

    /// A worker that cannot start says nothing of the picture: without this no picture would be drawn at all.
    fn fail(&mut self, error: &io::Error) {
        self.worker = None;
        let times = self.failed.as_ref().map_or(0, |failed| failed.times) + 1;
        self.failed = Some(Failed { at: Instant::now(), times });
        log::error("picture-worker-failed", &[("program", &self.program.display().to_string()), ("error", &error.to_string()), ("times", &times.to_string()), ("pictures", "drawn in this process until it starts")]);
    }
}

/// The running process. It ends with this value and is waited for.
struct Worker {
    child: Child,
    socket: UnixStream,
    ready: bool,
}

enum Failure {
    /// The worker did not get the whole question: it has not looked at the picture.
    NotAsked(io::Error),
    /// no answer in the time given
    Late(Duration),
    /// the end of the worker, or an answer to nothing it was asked
    NoAnswer(io::Error),
}

/// Whose fault a failure is.
enum Verdict {
    /// the file's; `over`: with how many pixels at most it may be tried again
    File { reason: String, over: u64 },
    /// the machine's, which gave the worker no time to draw
    Busy(String),
    Worker(String),
}

impl Worker {
    fn start(program: &Path) -> io::Result<Worker> {
        // both ends are closed in every other program the panel starts
        let (socket, theirs) = UnixStream::pair()?;
        let child = Command::new(program).arg0("sky-panel").arg(COMMAND).stdin(OwnedFd::from(theirs)).stdout(Stdio::null()).spawn()?;
        Ok(Worker { child, socket, ready: false })
    }

    /// True: it has said its first word just now.
    fn wait_ready(&mut self, wait: Duration) -> io::Result<bool> {
        if self.ready {
            return Ok(false);
        }
        let mut word = [0; READY.len()];
        Until::after(&self.socket, wait).read_exact(&mut word)?;
        if word != *READY {
            return Err(io::Error::new(ErrorKind::InvalidData, "not a picture worker"));
        }
        self.ready = true;
        Ok(true)
    }

    /// How long the process has been on a processor so far, by the kernel's count; none where the kernel keeps no such count.
    fn worked(&self) -> Option<Duration> {
        let stat = std::fs::read_to_string(format!("/proc/{}/schedstat", self.child.id())).ok()?;
        stat.split_ascii_whitespace().next()?.parse().ok().map(Duration::from_nanos)
    }

    fn draw(&mut self, ask: &Ask, wait: Duration) -> Result<Option<Pixmap>, Failure> {
        let mut line = Until::after(&self.socket, wait);
        send_ask(&mut line, ask).map_err(Failure::NotAsked)?;
        read_answer(&mut line, ask).map_err(|e| match e.kind() {
            // how a socket says that its time is up, and how `Until` does
            ErrorKind::WouldBlock | ErrorKind::TimedOut => Failure::Late(wait),
            _ => Failure::NoAnswer(e),
        })
    }

    /// Whose fault it is that this worker, which is ended here, gave no answer to a picture of `pixels`.
    fn verdict(&mut self, failure: &Failure, pixels: u64) -> Verdict {
        let worked = self.worked();
        let ended = self.end();
        // the work grows with the pixels: a quarter of them is the first size at which the answer may be another one
        let smaller = (pixels / 4).max(1);
        match failure {
            Failure::NotAsked(error) => Verdict::Worker(format!("did not take the picture: {error}")),
            // a worker starts in milliseconds, so nearly all of its time on a processor went to this picture
            Failure::Late(wait) => match worked {
                Some(worked) if worked >= TIME / 2 => Verdict::File { reason: format!("not drawn within {wait:?}, {worked:?} of them at work"), over: smaller },
                Some(worked) => Verdict::Busy(format!("no answer within {wait:?}, and the worker was given {worked:?} of processor time")),
                None => Verdict::Busy(format!("no answer within {wait:?}")),
            },
            // a process closes its descriptors after its end is decided: the signal is its own, not the one sent by `end`
            Failure::NoAnswer(error) => match ended.and_then(|status| status.signal()) {
                Some(libc::SIGPROF) => Verdict::File { reason: format!("not drawn within {TIME:?} of processor time"), over: smaller },
                Some(signal @ (libc::SIGABRT | libc::SIGSEGV | libc::SIGBUS | libc::SIGILL | libc::SIGFPE)) => Verdict::File { reason: format!("the program drawing it died of signal {signal}"), over: 0 },
                _ => Verdict::Worker(format!("{error}, {}", ended.map_or("end unknown".to_string(), |status| status.to_string()))),
            },
        }
    }

    fn end(&mut self) -> Option<std::process::ExitStatus> {
        // no effect on a process that has ended
        let _ = self.child.kill();
        self.child.wait().ok()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.end();
    }
}

/// The socket until a moment: whatever is read and written, in however many pieces, is there by then or an error.
struct Until<'a> {
    socket: &'a UnixStream,
    end: Instant,
}

impl Until<'_> {
    fn after(socket: &UnixStream, wait: Duration) -> Until<'_> {
        Until { socket, end: Instant::now() + wait }
    }

    fn left(&self) -> io::Result<Duration> {
        let left = self.end.saturating_duration_since(Instant::now());
        // zero would be "without a limit"
        if left.is_zero() { Err(ErrorKind::TimedOut.into()) } else { Ok(left) }
    }
}

impl Read for Until<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.socket.set_read_timeout(Some(self.left()?))?;
        self.socket.read(buf)
    }
}

impl Write for Until<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(Some(self.left()?))?;
        self.socket.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------------------------
// what they say to each other
// ---------------------------------------------------------------------------------------------------------------

/// kind, width, height, length of the bytes
const ASK_HEAD: usize = 13;
/// drawn or not, width, height
const ANSWER_HEAD: usize = 9;

fn number(bytes: &[u8]) -> u32 {
    bytes.iter().rev().fold(0, |n, byte| n << 8 | u32::from(*byte))
}

fn wrong(what: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, what)
}

fn send_ask(to: &mut impl Write, ask: &Ask) -> io::Result<()> {
    let length = u32::try_from(ask.bytes.len()).map_err(|_| wrong("a file too long"))?;
    let mut head = [0; ASK_HEAD];
    head[0] = ask.kind.byte();
    head[1..5].copy_from_slice(&ask.size.0.to_le_bytes());
    head[5..9].copy_from_slice(&ask.size.1.to_le_bytes());
    head[9..].copy_from_slice(&length.to_le_bytes());
    to.write_all(&head)?;
    to.write_all(ask.bytes)
}

/// An [`Ask`] on the worker's side.
struct Asked {
    kind: Kind,
    size: (u32, u32),
    bytes: Vec<u8>,
}

/// The next question, `None` at the end of the input.
fn read_ask(from: &mut impl Read) -> io::Result<Option<Asked>> {
    let mut head = [0; ASK_HEAD];
    match from.read_exact(&mut head) {
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(None),
        read => read?,
    }
    let kind = Kind::ALL.into_iter().find(|kind| kind.byte() == head[0]).ok_or_else(|| wrong("an unknown kind of picture"))?;
    let (size, length) = ((number(&head[1..5]), number(&head[5..9])), number(&head[9..]) as usize);
    if !within_limits(kind, size, length) {
        return Err(wrong("a picture over the limits"));
    }
    let mut bytes = vec![0; length];
    from.read_exact(&mut bytes)?;
    Ok(Some(Asked { kind, size, bytes }))
}

fn send_answer(to: &mut impl Write, picture: Option<&Pixmap>) -> io::Result<()> {
    let mut head = [0; ANSWER_HEAD];
    if let Some(picture) = picture {
        head[0] = 1;
        head[1..5].copy_from_slice(&picture.width().to_le_bytes());
        head[5..].copy_from_slice(&picture.height().to_le_bytes());
    }
    to.write_all(&head)?;
    to.write_all(picture.map_or(&[], Pixmap::data))
}

fn read_answer(from: &mut impl Read, ask: &Ask) -> io::Result<Option<Pixmap>> {
    let mut head = [0; ANSWER_HEAD];
    from.read_exact(&mut head)?;
    let (w, h) = (number(&head[1..5]), number(&head[5..]));
    let asked = match ask.kind {
        Kind::SvgFit | Kind::PngFit => (1..=ask.size.0).contains(&w) && (1..=ask.size.1).contains(&h),
        Kind::SvgStretch | Kind::Png => (w, h) == ask.size,
    };
    match head[0] {
        0 => Ok(None),
        1 if asked => {
            let mut pixels = vec![0; w as usize * h as usize * 4];
            from.read_exact(&mut pixels)?;
            Ok(IntSize::from_wh(w, h).and_then(|size| Pixmap::from_vec(pixels, size)))
        }
        _ => Err(wrong("not an answer to the question")),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// the worker's side
// ---------------------------------------------------------------------------------------------------------------

/// The processor time of one picture. Measured on 24.12.2026 over the 81 272 SVG and PNG files of the installed themes: half of them
/// take less than 0.001 s, 99.9 % less than 0.015 s at 200 x 200. The slowest (Adwaita `preferences-desktop-appearance-symbolic.svg`,
/// nine masked pictures, and hicolor `xsi-appearance-symbolic.svg`) take 0.26 s at 100 x 100, 0.74 s at 200 x 200 and 1.03 s at
/// 256 x 256; every other file is under 0.45 s at 256 x 256. So the limit is more than ten times the slowest file at the sizes a panel
/// draws icons in (up to 128 x 128) and three times at 256 x 256: a processor that runs slower (a power-saving mode) does not make a
/// good icon into none.
const TIME: Duration = Duration::from_secs(3);
/// The memory of the worker: a file that asks for more ends it. Without a limit of its own it would be ended by the system, and that
/// stops the whole unit (`OOMPolicy=stop`), the panel with it.
const MEMORY: u64 = 512 * 1024 * 1024;
/// Drawn before the first word: what cannot be drawn within the limits by this program is not the fault of any file.
const SAMPLE: &[u8] = b"<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16'><linearGradient id='g'><stop stop-color='#fff'/><stop offset='1'/></linearGradient>\
    <circle cx='8' cy='8' r='6' fill='url(#g)' stroke='#000' opacity='.5'/></svg>";

/// `sky-panel picture-worker`: draws what it is asked for on its standard input, a socket, until that ends. The exit code.
pub fn worker_main() -> i32 {
    // SAFETY: closes descriptors nothing in this process has: this is the first thing `main` does. Whatever the program that started
    // this one had let through (its connections) is not held open here.
    unsafe { libc::close_range(3, libc::c_uint::MAX, 0) };
    let input = io::stdin();
    let socket = rustix::fs::fstat(&input).is_ok_and(|stat| rustix::fs::FileType::from_raw_mode(stat.st_mode).is_socket());
    if !socket {
        eprintln!("sky-panel: {COMMAND} is an internal command of the panel");
        return 2;
    }
    let served = input.as_fd().try_clone_to_owned().and_then(|socket| serve(&mut UnixStream::from(socket)));
    match served {
        Ok(()) => 0,
        // the panel is gone
        Err(e) if matches!(e.kind(), ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::UnexpectedEof) => 0,
        Err(e) => {
            log::error("picture-worker", &[("error", &e.to_string())]);
            1
        }
    }
}

fn serve(socket: &mut UnixStream) -> io::Result<()> {
    confine()?;
    draw(&Ask { kind: Kind::SvgStretch, size: (16, 16), bytes: SAMPLE }).ok_or_else(|| wrong("the sample is not drawn"))?;
    socket.write_all(READY)?;
    while let Some(Asked { kind, size, bytes }) = read_ask(socket)? {
        limit_time(TIME)?;
        let picture = draw(&Ask { kind, size, bytes: &bytes });
        limit_time(Duration::ZERO)?;
        send_answer(socket, picture.as_ref())?;
    }
    Ok(())
}

/// What a picture can do to this process ends it, soon and by a signal.
fn confine() -> io::Result<()> {
    // SAFETY: the name is a C string that lives over the call, which copies it.
    unsafe { libc::prctl(libc::PR_SET_NAME, c"sky-picture".as_ptr()) };
    // an end that is expected leaves no core dump
    rustix::process::set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    let most = rustix::process::getrlimit(Resource::As).maximum.map_or(MEMORY, |most| most.min(MEMORY));
    rustix::process::setrlimit(Resource::As, Rlimit { current: Some(most), maximum: Some(most) })?;
    // in a build whose panics unwind, one would end this process with an exit code, as if the picture had nothing to do with it
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        report(panic);
        std::process::abort();
    }));
    crate::ending::ends_by(libc::SIGPROF)
}

/// SIGPROF ends this process after `time` more of processor time; zero takes the limit back.
fn limit_time(time: Duration) -> io::Result<()> {
    let none = libc::timeval { tv_sec: 0, tv_usec: 0 };
    let first = libc::timeval { tv_sec: time.as_secs() as libc::time_t, tv_usec: libc::suseconds_t::from(time.subsec_micros()) };
    let timer = libc::itimerval { it_interval: none, it_value: first };
    // SAFETY: `timer` is a whole `itimerval` that lives over the call; the timer before is not asked for.
    let done = unsafe { libc::setitimer(libc::ITIMER_PROF, &raw const timer, std::ptr::null_mut()) };
    if done == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(test)]
mod tests {
    use super::super::tests::base64;
    use super::*;

    fn chunk(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let crc = name.iter().chain(body).fold(u32::MAX, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |crc, _| if crc & 1 == 1 { crc >> 1 ^ 0xedb8_8320 } else { crc >> 1 })
        });
        [&(body.len() as u32).to_be_bytes()[..], name, body, &(!crc).to_be_bytes()].concat()
    }

    /// A PNG of `size` with 8 bit RGBA pixels, of which it has none.
    fn says(size: (u32, u32)) -> Vec<u8> {
        let head = [&size.0.to_be_bytes()[..], &size.1.to_be_bytes(), &[8, 6, 0, 0, 0]].concat();
        [PNG_SIGNATURE, &chunk(b"IHDR", &head), &chunk(b"IDAT", &[0x78, 0x01])].concat()
    }

    /// A whole PNG of one pixel, the first colour of a palette of `palette` bytes.
    fn indexed(palette: usize) -> Vec<u8> {
        let head = [0, 0, 0, 1, 0, 0, 0, 1, 1, 3, 0, 0, 0];
        // zlib, one stored block: no filter, index 0
        let pixels = [0x78, 0x01, 0x01, 0x02, 0x00, 0xfd, 0xff, 0x00, 0x00, 0x00, 0x02, 0x00, 0x01];
        [PNG_SIGNATURE, &chunk(b"IHDR", &head), &chunk(b"PLTE", &vec![200; palette]), &chunk(b"IDAT", &pixels), &chunk(b"IEND", &[])].concat()
    }

    fn png(bytes: &[u8]) -> Option<Pixmap> {
        draw(&Ask { kind: Kind::Png, size: (4, 4), bytes })
    }

    #[test]
    fn a_png_that_says_more_than_a_picture_has_is_refused_before_its_decoder_sees_it() {
        assert_eq!(png_head(&says((4096, 4096))), Some((4096, 4096)), "the largest");
        for size in [(4097, 4096), (1_000_000, 1_000_000), (u32::MAX, u32::MAX), (0, 1), (1, 0)] {
            assert_eq!(png_head(&says(size)), None, "{size:?}");
            assert!(png(&says(size)).is_none(), "{size:?}");
        }
        let mut long = says((1, 1));
        long.resize(PNG_MAX_BYTES + 1, 0);
        assert_eq!(png_head(&long), None);
        long.pop();
        assert_eq!(png_head(&long), Some((1, 1)));
    }

    #[test]
    fn a_palette_is_whole_colours() {
        for colours in [1, 2, 256] {
            let got = png(&indexed(3 * colours)).expect("a whole file");
            assert_eq!(got.pixel(2, 2).unwrap().red(), 200, "{colours} colours");
        }
        for bytes in [4, 5, 7, 767] {
            assert!(png(&indexed(bytes)).is_none(), "{bytes} bytes");
        }
    }

    #[test]
    fn a_png_cut_anywhere_or_with_its_chunks_out_of_order_is_no_picture() {
        let whole = indexed(3);
        let pixels = whole.windows(4).position(|w| w == b"IDAT").expect("pixels") + 4;
        for cut in 0..pixels {
            assert_eq!(png_head(&whole[..cut]), None, "{cut} bytes");
            assert!(png(&whole[..cut]).is_none(), "{cut} bytes");
        }
        assert_eq!(png_head(&whole[..pixels]), Some((1, 1)));
        let (head, palette) = (chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 1, 3, 0, 0, 0]), chunk(b"PLTE", &[0; 3]));
        let pixels = chunk(b"IDAT", &[]);
        for chunks in [&[&palette, &head, &pixels][..], &[&head, &head, &pixels], &[&pixels], &[&chunk(b"IHDR", &[1; 12]), &pixels]] {
            let file: Vec<u8> = PNG_SIGNATURE.iter().chain(chunks.iter().copied().flatten()).copied().collect();
            assert_eq!(png_head(&file), None);
        }
    }

    #[test]
    fn a_refused_png_inside_an_svg_leaves_the_rest_of_the_svg() {
        for (png, drawn) in [(indexed(3), true), (indexed(4), false), (indexed(5), false), (says((1_000_000, 1_000_000)), false)] {
            for mime in ["image/png", "text/plain"] {
                let svg = format!(
                    "<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' width='8' height='8'>\
                     <image width='4' height='8' preserveAspectRatio='none' xlink:href='data:{mime};base64,{}'/><rect x='4' width='4' height='8' fill='#00ff00'/></svg>",
                    base64(&png)
                );
                for kind in [Kind::SvgStretch, Kind::SvgFit] {
                    let got = draw(&Ask { kind, size: (8, 8), bytes: svg.as_bytes() }).expect("the svg itself is whole");
                    assert_eq!(got.pixel(6, 4).unwrap().green(), 255, "the rest");
                    assert_eq!(got.pixel(2, 4).unwrap().alpha() == 255, drawn, "the picture in it");
                }
            }
        }
    }

    fn drawn(hash: u64, side: u32) -> Drawn {
        Drawn { content: Content { hash, length: 1 }, kind: Kind::Png, size: (side, side), picture: Pixmap::new(side, side) }
    }

    /// What is asked of the pictures kept: the answer to `hash` at `side`.
    fn kept(pictures: &mut Pictures, hash: u64, side: u32) -> Option<Option<Pixmap>> {
        pictures.kept(Content { hash, length: 1 }, &Ask { kind: Kind::Png, size: (side, side), bytes: b"x" })
    }

    #[test]
    fn the_pictures_kept_are_the_ones_asked_for_last_within_both_limits() {
        let mut pictures = Pictures::new(PathBuf::new(), Waits::all(WAIT));
        for hash in 0..KEPT as u64 {
            pictures.keep(drawn(hash, 2));
        }
        assert!(kept(&mut pictures, 0, 2).is_some(), "asked for again, it is the last to go");
        assert!(kept(&mut pictures, 0, 3).is_none(), "another size is another picture");
        pictures.keep(drawn(1000, 2));
        assert_eq!(pictures.drawn.len(), KEPT);
        assert!(kept(&mut pictures, 1, 2).is_none());
        assert!(kept(&mut pictures, 0, 2).is_some() && kept(&mut pictures, 1000, 2).is_some());
        // 1024 x 1024 is 4 MB: two fill the store, one of 9 MB is not kept and pushes nothing out
        pictures.keep(drawn(2000, 1024));
        pictures.keep(drawn(2001, 1024));
        assert_eq!(pictures.drawn.len(), 2);
        pictures.keep(drawn(2002, 1536));
        assert!(kept(&mut pictures, 2000, 1024).is_some() && kept(&mut pictures, 2001, 1024).is_some());
        // "it is no picture" is an answer too
        pictures.keep(Drawn { content: Content { hash: 3000, length: 1 }, kind: Kind::Png, size: (2, 2), picture: None });
        assert!(kept(&mut pictures, 3000, 2).is_some_and(|picture| picture.is_none()));
    }

    #[test]
    fn a_question_arrives_as_it_was_asked_and_one_over_the_limits_is_not_read() {
        let ask = |kind, size, bytes| Ask { kind, size, bytes };
        for asked in [ask(Kind::SvgStretch, (1, 70_000), b"<svg/>"), ask(Kind::SvgFit, (300, 2), b""), ask(Kind::Png, (4096, 4096), b"png"), ask(Kind::PngFit, (22, 31), b"png")] {
            let mut line = Vec::new();
            send_ask(&mut line, &asked).expect("sent");
            let mut from = line.as_slice();
            let got = read_ask(&mut from).expect("read").expect("a question");
            assert_eq!((got.kind, got.size, got.bytes.as_slice()), (asked.kind, asked.size, asked.bytes));
            assert!(read_ask(&mut from).expect("the end").is_none());
            assert!(asked.bytes.is_empty() || read_ask(&mut &line[..line.len() - 1]).is_err(), "cut short");
        }
        let line = |kind: u8, w: u32, h: u32, length: u32| [&[kind][..], &w.to_le_bytes(), &h.to_le_bytes(), &length.to_le_bytes()].concat();
        for (kind, w, h, length) in [(0, 1, 1, 0), (5, 1, 1, 0), (1, 0, 1, 0), (1, 1, 0, 0), (3, 4097, 4096, 0), (3, 1, 1, u32::MAX), (1, 1, 1, (1 << 20) + 1)] {
            assert_eq!(read_ask(&mut line(kind, w, h, length).as_slice()).map(|_| ()).map_err(|e| e.kind()), Err(ErrorKind::InvalidData), "{kind} {w}x{h} {length}");
        }
    }

    #[test]
    fn an_answer_is_a_picture_of_the_size_asked_for() {
        let ask = |kind| Ask { kind, size: (4, 3), bytes: b"" };
        let answer = |w, h| {
            let mut line = Vec::new();
            send_answer(&mut line, Pixmap::new(w, h).as_ref()).expect("sent");
            line
        };
        let size = |read: io::Result<Option<Pixmap>>| read.ok().flatten().map(|p| (p.width(), p.height()));
        for kind in Kind::ALL {
            assert_eq!(size(read_answer(&mut answer(4, 3).as_slice(), &ask(kind))), Some((4, 3)));
            let fit = if matches!(kind, Kind::SvgFit | Kind::PngFit) { Some((3, 3)) } else { None };
            assert_eq!(size(read_answer(&mut answer(3, 3).as_slice(), &ask(kind))), fit);
            assert!(read_answer(&mut answer(5, 3).as_slice(), &ask(kind)).is_err(), "larger than asked for");
            assert!(read_answer(&mut &answer(4, 3)[..20], &ask(kind)).is_err(), "cut short");
            assert!(read_answer(&mut [7; 100].as_slice(), &ask(kind)).is_err(), "no answer at all");
            let mut none = Vec::new();
            send_answer(&mut none, None).expect("sent");
            assert!(read_answer(&mut none.as_slice(), &ask(kind)).expect("an answer").is_none());
        }
    }
}
