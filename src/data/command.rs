//! The own `command` item's data (step 2.1a, inventory ITM-020, G1-180..G1-191, G1-053..G1-055, G2-115..G2-124, IND-018, ITX-001).
//!
//! Translation of the part of `desktop-hosts/spectre/bin/sky-genmond` that served the owner's `command` items of `panel.json`
//! (`CommandPanel`, `PanelLive`, `Panel.finish`, `Panel.tick`, `picture_size`, `png_size`) and of the plasmoid's `tag()`:
//!
//! * [`finish`]: `panel-run`'s checks (output under 4000 characters and containing `<txt>`, `<img>` or `<css>`, else [`EMPTY`]);
//! * [`run`]: `sh -c <exec>` with the 10 s timeout; a non-zero exit, a timeout or a start failure is [`EMPTY`] (G1-067..G1-069);
//! * [`Markup::tag`]: `tag(name)` of `main.qml` (case-insensitive, non-greedy, trimmed, first match);
//! * [`Hub`]: one entry per visible command item (`PanelLive.sync`): the first run at once, then every `period` ms (aligned to the
//!   wall clock plus 8 ms for periods up to 1000 ms, `CommandPanel.tick`), one run at a time per item (`Panel.run` busy rule), the
//!   result handed to a sink only when it changed (`write_changed`); an item that is removed or changed is stopped and a result that
//!   was still on its way is dropped (G1-183: the file removal of the original, without its stale in-memory copy).
//!
//! The markup FILE of the original (`$XDG_RUNTIME_DIR/sky-genmon/command-<key>.markup`) and its D-Bus object do not exist any more
//! (retired by this step, contract P4): the result travels as a [`Done`] to the loop. Pictures: the SVG a markup names is read here, on
//! the worker, like `snapshot_svg` (the bytes ARE the identity of the picture; the content-hash copy on disk is not needed).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// `EMPTY` of sky-genmond: what a failed or invalid run publishes.
pub const EMPTY: &str = "<txt></txt>\n<tool></tool>";

/// The kill timeout of one run (`communicate(timeout=10)`).
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// `panel_settings` clamps `period` to this range.
pub const MIN_PERIOD_MS: u32 = 500;
pub const MAX_PERIOD_MS: u32 = 3_600_000;

/// Periods up to this are aligned to the wall clock (`CommandPanel.tick`: `period <= 1000`).
pub const ALIGNED_UP_TO_MS: u32 = 1000;

/// The tolerance of the due test: the item tick is a shared timer (the smallest period of any item of the scene, +8 ms), a tick that
/// is a few ms early must not skip a run.
const SLACK_MS: i64 = 50;

/// Output past this many bytes is no longer read: the run is over. 4000 characters ([`finish`]) take at most 16 000.
const OUTPUT_MAX: usize = 64 * 1024;

/// A picture with a longer side (reference px) has no size: no slot of a panel shows it, and the size a file names is any number.
const PICTURE_SIDE_MAX: u32 = 16384;

/// `Panel.finish(out)`: `panel-run`'s rules. Python's `len` counts characters.
pub fn finish(out: &str) -> String {
    let trimmed = out.trim_end_matches('\n');
    let is_markup = ["<txt>", "<img>", "<css>"].iter().any(|tag| out.contains(tag));
    if trimmed.chars().count() >= 4000 || !is_markup {
        return EMPTY.to_string();
    }
    trimmed.to_string()
}

/// `subprocess.Popen(["sh", "-c", exec], stdout=PIPE, stderr=DEVNULL, env=ENV, text=True, errors="replace")` + `communicate(timeout=10)`:
/// the exit code and the standard output, `None` when the shell could not start, did not finish in time or wrote more than
/// [`OUTPUT_MAX`] (its process group is killed then). `ENV` is the daemon's environment with `LC_ALL=C` (G1-010). Same contract as [`super::nm::run_with_timeout`], which cannot
/// set the environment.
///
/// `communicate(timeout)` reads until EOF AND waits for the exit, both inside the one deadline: so does this, on the calling thread
/// (`poll` on the pipe, then on a pidfd), with NO reader thread. The original kills only `sh` on the timeout and then calls
/// `communicate()` again, which blocks while a grandchild keeps the pipe open (inventory G1-068, review R-23); here the shell runs in
/// its own process group, the whole group is killed, and a grandchild that left the group (`setsid`) still cannot hold a thread:
/// the pipe is simply dropped.
fn run_shell(exec: &str, timeout: Duration) -> Option<(i32, String)> {
    use rustix::event::{PollFd, PollFlags, poll};
    use rustix::process::{Pid, PidfdFlags, Signal, kill_process_group, pidfd_open};
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    use std::time::Instant;

    let mut child = std::process::Command::new("sh")
        .args(["-c", exec])
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let pid = Pid::from_child(&child);
    let Some(mut stdout) = child.stdout.take() else {
        let _ = kill_process_group(pid, Signal::KILL);
        let _ = child.wait();
        return None;
    };
    let deadline = Instant::now() + timeout;
    // the time left as a poll timeout (`None` when it has run out)
    let left = || {
        let wait = deadline.checked_duration_since(Instant::now())?;
        Some(rustix::time::Timespec { tv_sec: wait.as_secs() as _, tv_nsec: wait.subsec_nanos() as _ })
    };
    let give_up = |mut child: std::process::Child| {
        let _ = kill_process_group(pid, Signal::KILL);
        let _ = child.wait();
        None
    };
    let mut bytes = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let Some(wait) = left() else { return give_up(child) };
        let mut fds = [PollFd::new(&stdout, PollFlags::IN)];
        match poll(&mut fds, Some(&wait)) {
            Ok(0) => return give_up(child),
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => return give_up(child),
        }
        // readable (data, or the end of the pipe): one read does not block
        match stdout.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                bytes.extend_from_slice(&buf[..n]);
                if bytes.len() > OUTPUT_MAX {
                    return give_up(child);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return give_up(child),
        }
    }
    // the end of the output; the exit has to come inside the same deadline
    let Ok(pidfd) = pidfd_open(pid, PidfdFlags::empty()) else { return give_up(child) };
    loop {
        let Some(wait) = left() else { return give_up(child) };
        let mut fds = [PollFd::new(&pidfd, PollFlags::IN)];
        match poll(&mut fds, Some(&wait)) {
            Ok(0) => return give_up(child),
            Ok(_) => break,
            Err(rustix::io::Errno::INTR) => {}
            Err(_) => return give_up(child),
        }
    }
    let code = child.wait().ok()?.code().unwrap_or(-1);
    Some((code, String::from_utf8_lossy(&bytes).into_owned()))
}

/// One run of `["sh", "-c", exec]` (`CommandPanel.command`, `Panel.work`): the markup it printed, or [`EMPTY`].
pub fn run(exec: &str) -> String {
    run_with(exec, TIMEOUT)
}

/// [`run`] with another timeout (tests).
pub fn run_with(exec: &str, timeout: Duration) -> String {
    match run_shell(exec, timeout) {
        Some((0, out)) => finish(&out),
        _ => EMPTY.to_string(),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// tag()
// ---------------------------------------------------------------------------------------------------------------

/// JavaScript `String.prototype.trim`: White_Space and line terminators plus U+FEFF.
fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// The genmon markup of one run, as the indicator's `protocol` string.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Markup(pub String);

impl Markup {
    pub fn new(text: impl Into<String>) -> Markup {
        Markup(text.into())
    }

    /// `tag(name)`: `protocol.match(new RegExp("<name>([\\s\\S]*?)<\\/name>", "i"))`, trimmed; `""` when absent. The case folding of
    /// a JavaScript regular expression without the `u` flag keeps ASCII letters apart from everything else, so ASCII lower-casing
    /// (which keeps every byte offset) is the same test.
    pub fn tag(&self, name: &str) -> String {
        let lower = self.0.to_ascii_lowercase();
        let name = name.to_ascii_lowercase();
        let (open, close) = (format!("<{name}>"), format!("</{name}>"));
        // the leftmost opening tag that has a closing one after it: the closing tag after the first opening one is also after every later
        // opening one, so only the first opening tag needs trying
        let Some(start) = lower.find(&open).map(|i| i + open.len()) else { return String::new() };
        let Some(len) = lower[start..].find(&close) else { return String::new() };
        js_trim(&self.0[start..start + len]).to_string()
    }

    /// The text to show when there is no picture: `<txt>`.
    pub fn txt(&self) -> String {
        self.tag("txt")
    }

    /// `<tool>`: the tooltip main text.
    pub fn tool(&self) -> String {
        self.tag("tool")
    }

    /// `imagePath()` for a kind that is not the layout badge: `framePath() || tag("img")`. `framePath` is the first of `<frames>`
    /// when there are several (`boltFrame` only runs for the battery, so it stays 0 here).
    pub fn image_path(&self) -> String {
        let frames = self.tag("frames");
        let frames: Vec<&str> = frames.split('|').collect();
        match frames.as_slice() {
            [first, _, ..] if !first.is_empty() => (*first).to_string(),
            _ => self.tag("img"),
        }
    }

    /// `pictureSize`: the first entry of `<size>` when it is `^(\d+),(\d+)$`.
    pub fn picture_size(&self) -> Option<(u32, u32)> {
        let size = self.tag("size");
        let entry = size.split('|').next()?;
        let (w, h) = entry.split_once(',')?;
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        (digits(w) && digits(h)).then(|| Some((w.parse().ok()?, h.parse().ok()?)))?
    }
}

// ---------------------------------------------------------------------------------------------------------------
// pictures
// ---------------------------------------------------------------------------------------------------------------

/// `SVG` regex of sky-genmond (G1-013): `<img>([^<]*\.[sS][vV][gG])</img>`, the first match.
pub fn svg_path(markup: &str) -> Option<String> {
    let mut rest = markup;
    while let Some(at) = rest.find("<img>") {
        let body = &rest[at + 5..];
        if let Some(end) = body.find('<') {
            let candidate = &body[..end];
            if body[end..].starts_with("</img>") && candidate.len() >= 4 && candidate.is_char_boundary(candidate.len() - 4) && candidate[candidate.len() - 4..].eq_ignore_ascii_case(".svg") {
                return Some(candidate.to_string());
            }
        }
        rest = &rest[at + 5..];
    }
    None
}

/// The picture a markup names: the SVG text that was read and the `<size>` genmond measured.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub path: String,
    pub svg: Arc<str>,
    /// `picture_size`: the intrinsic size in reference px, rounded up; `None` when the SVG has none (no `<size>` was added)
    pub size: Option<(u32, u32)>,
}

/// `picture_size(path)` of sky-genmond: `Rsvg.Handle.get_intrinsic_size_in_pixels()`, each side rounded up. Measured against librsvg
/// on this host (python `gi`, 2.5x): it answers only when BOTH `width` and `height` are absolute lengths (a `viewBox` alone, one side
/// alone, a percentage, none: `ok` is False, so no `<size>`, G1-022); `px`/unitless as they are, `pt` x 1.25, `pc` x 15, `in` x 90,
/// `cm` x 35.43, `mm` x 3.543 (librsvg's 90 dpi), the value narrowed to `f32` as librsvg returns it. `em`, `ex` and anything else:
/// not translated (no size), reported in deviations.md M-2.1a-6.
///
/// A size no panel can show ([`PICTURE_SIDE_MAX`]) is none either.
pub fn svg_intrinsic_size(svg: &str) -> Option<(u32, u32)> {
    svg_named_size(svg).filter(|size| can_be_shown(*size))
}

fn can_be_shown((w, h): (u32, u32)) -> bool {
    (1..=PICTURE_SIDE_MAX).contains(&w) && (1..=PICTURE_SIDE_MAX).contains(&h)
}

/// The size the file names, whatever it is (`u32::MAX` stands for everything above).
fn svg_named_size(svg: &str) -> Option<(u32, u32)> {
    let root = crate::render::vector::xml::parse(svg).ok()?;
    if root.name != "svg" {
        return None;
    }
    let length = |name: &str| -> Option<f64> {
        let v = root.attr(name)?.trim();
        let split = v.find(|c: char| c.is_ascii_alphabetic() || c == '%').unwrap_or(v.len());
        let (number, unit) = v.split_at(split);
        let n: f64 = number.trim().parse().ok()?;
        let factor = match unit {
            "" | "px" => 1.0,
            "pt" => 1.25,
            "pc" => 15.0,
            "in" => 90.0,
            "cm" => 90.0 / 2.54,
            "mm" => 90.0 / 25.4,
            _ => return None,
        };
        let px = f64::from((n * factor) as f32);
        (px > 0.0 && px.is_finite()).then_some(px)
    };
    Some((length("width")?.ceil() as u32, length("height")?.ceil() as u32))
}

/// `png_size(path)` (G1-025..G1-027): the IHDR of the file, not rounded.
pub fn png_size(path: &str) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut head = [0u8; 24];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    if head[..8] != *b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    Some((u32::from_be_bytes(head[16..20].try_into().ok()?), u32::from_be_bytes(head[20..24].try_into().ok()?)))
}

/// `snapshot_svg`: the bytes of the file.
///
/// # Errors
/// The file cannot be read, is longer than `icons::SVG_MAX_BYTES` or is not text.
fn read_snapshot(path: &str) -> std::io::Result<Snapshot> {
    let bytes = crate::render::icons::read_svg(std::path::Path::new(path))?;
    let svg: Arc<str> = String::from_utf8(bytes).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?.into();
    let size = svg_intrinsic_size(&svg);
    Ok(Snapshot { path: path.to_string(), svg, size })
}

// ---------------------------------------------------------------------------------------------------------------
// the hub
// ---------------------------------------------------------------------------------------------------------------

/// One visible `command` item of `panel.json` (`CommandPanel.__init__`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    /// the widget key (`settings::item_keys`, `command_key`)
    pub key: String,
    pub exec: String,
    pub period_ms: u32,
}

/// What a finished run publishes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Done {
    pub key: String,
    pub markup: Markup,
    /// the SVG the markup names (`None` when it names none, or none that could ever be read)
    pub picture: Option<Snapshot>,
    /// `png_size` of a named PNG when the markup has no `<size>` (G1-081)
    pub png: Option<(u32, u32)>,
}

impl Done {
    /// `pictureSize` of the picture at `path`: what the SVG names, else `<size>`, else the PNG's; `None` when there is none that a panel
    /// can show. Every size the item is laid out and drawn with comes from here.
    pub fn picture_size(&self, path: &str) -> Option<(u32, u32)> {
        let svg = self.picture.as_ref().filter(|s| s.path == path).and_then(|s| s.size);
        svg.or_else(|| self.markup.picture_size()).or(self.png).filter(|size| can_be_shown(*size))
    }

    /// The size of its picture that was refused, for the journal.
    fn refused_size(&self) -> Option<(u32, u32)> {
        let named = self.picture.as_ref().and_then(|s| svg_named_size(&s.svg));
        [named, self.markup.picture_size(), self.png].into_iter().flatten().find(|size| !can_be_shown(*size))
    }
}

/// The state of one command item between runs.
struct Entry {
    spec: Spec,
    /// bumped by `sync` when the item is replaced: a run that started under an older generation is dropped
    generation: u64,
    running: bool,
    /// a run was asked for while one was going (`Panel.run`: `pending`)
    pending: bool,
    /// wall clock ms (`CommandPanel.tick`: the next time the chain fires)
    due_ms: i64,
    /// the last picture that could be read (`last_picture`: a vanished file keeps the previous picture)
    last_picture: Option<Snapshot>,
    /// the last thing handed to the sink (`write_changed`)
    sent: Option<Done>,
}

struct Inner {
    entries: Mutex<HashMap<String, Entry>>,
    /// source of `Entry::generation`
    generations: AtomicU64,
    sink: Arc<dyn Fn(Done) + Send + Sync>,
}

/// The runner of every command item. Cheap to clone; the clones share their state. Threads: one short-lived worker per run.
#[derive(Clone)]
pub struct Hub {
    inner: Arc<Inner>,
}

/// The next time `CommandPanel.tick` fires after `now_ms`.
pub fn next_due(now_ms: i64, period_ms: u32) -> i64 {
    let period = i64::from(period_ms.max(1));
    if period_ms <= ALIGNED_UP_TO_MS { now_ms + period - now_ms.rem_euclid(period) + 8 } else { now_ms + period }
}

impl Hub {
    /// `sink` is called from a worker thread with every result that differs from the previous one.
    pub fn new(sink: Arc<dyn Fn(Done) + Send + Sync>) -> Hub {
        Hub { inner: Arc::new(Inner { entries: Mutex::new(HashMap::new()), generations: AtomicU64::new(0), sink }) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Entry>> {
        self.inner.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `PanelLive.sync`: make the entries the given specs. An item that is gone or whose `(exec, period)` changed is stopped (its result
    /// in flight is dropped); a new or changed one starts at once. Returns the keys that were stopped and not replaced.
    pub fn sync(&self, specs: &[Spec], now_ms: i64) -> Vec<String> {
        let mut start = Vec::new();
        let mut removed = Vec::new();
        {
            let mut entries = self.lock();
            let wanted: HashMap<&str, &Spec> = specs.iter().map(|s| (s.key.as_str(), s)).collect();
            entries.retain(|key, entry| {
                let keep = wanted.get(key.as_str()).is_some_and(|s| **s == entry.spec);
                if !keep && !wanted.contains_key(key.as_str()) {
                    removed.push(key.clone());
                }
                keep
            });
            for spec in specs {
                if entries.contains_key(&spec.key) {
                    continue;
                }
                let generation = self.inner.generations.fetch_add(1, Ordering::Relaxed) + 1;
                let due = next_due(now_ms, spec.period_ms);
                entries.insert(spec.key.clone(), Entry { spec: spec.clone(), generation, running: true, pending: false, due_ms: due, last_picture: None, sent: None });
                start.push((spec.clone(), generation));
            }
        }
        for (spec, generation) in start {
            self.spawn(spec, generation);
        }
        removed
    }

    /// The item's own tick (`CommandPanel.tick` -> `go`): run when due, once at a time. Called by every scene's item for every tick of
    /// the shared item timer; only the first call after the due time starts a run.
    pub fn poll(&self, key: &str, now_ms: i64) {
        let start = {
            let mut entries = self.lock();
            let Some(entry) = entries.get_mut(key) else { return };
            // a due time further ahead than one period is from before the clock was set back
            if entry.due_ms > now_ms + i64::from(entry.spec.period_ms) + SLACK_MS {
                entry.due_ms = now_ms;
            }
            if now_ms + SLACK_MS < entry.due_ms {
                return;
            }
            // The next tick after the one served now. Counted from "now" alone, a poll that came a little early (within the slack)
            // gave the very due time it had just served, and the next scene's poll ran the command again; counted from the
            // served time alone, a panel that slept would run the command at every poll until the due time caught up.
            entry.due_ms = next_due(now_ms.max(entry.due_ms), entry.spec.period_ms);
            if entry.running {
                // `Panel.run`: a run asked for while one is going waits for it
                entry.pending = true;
                None
            } else {
                entry.running = true;
                Some((entry.spec.clone(), entry.generation))
            }
        };
        if let Some((spec, generation)) = start {
            self.spawn(spec, generation);
        }
    }

    /// The items the hub runs now, by key (`PanelLive.commands`).
    pub fn specs(&self) -> Vec<Spec> {
        let mut specs: Vec<Spec> = self.lock().values().map(|e| e.spec.clone()).collect();
        specs.sort_by(|a, b| a.key.cmp(&b.key));
        specs
    }

    fn spawn(&self, spec: Spec, generation: u64) {
        let hub = self.clone();
        let key = spec.key.clone();
        let started = std::thread::Builder::new().name(format!("command-{key}")).spawn(move || hub.work(&spec, generation));
        if let Err(e) = started {
            // no thread: the run did not happen; the next tick asks again
            crate::log::error("command-spawn", &[("key", &key), ("error", &e.to_string())]);
            if let Some(entry) = self.lock().get_mut(&key) {
                entry.running = false;
            }
        }
    }

    /// `Panel.work` + `finished` + `publish` for one run.
    fn work(&self, spec: &Spec, generation: u64) {
        let mut next = Some((spec.clone(), generation));
        while let Some((spec, generation)) = next.take() {
            let markup = run(&spec.exec);
            let svg = svg_path(&markup);
            let snapshot = svg.as_deref().map(read_snapshot);
            let png = if markup.contains("<size>") { None } else { png_path(&markup).and_then(|p| png_size(&p)) };
            let (done, pending_again) = {
                let mut entries = self.lock();
                let Some(entry) = entries.get_mut(&spec.key) else { return };
                if entry.generation != generation || entry.spec != spec {
                    // the item was stopped and started again while this ran: its result is not the new item's
                    return;
                }
                entry.running = false;
                let mut unread = None;
                let picture = match snapshot {
                    Some(Ok(s)) => {
                        entry.last_picture = Some(s.clone());
                        Some(s)
                    }
                    // the file is gone: the previous picture stays (G1-079)
                    Some(Err(e)) => {
                        unread = Some(e);
                        entry.last_picture.clone()
                    }
                    None => None,
                };
                let done = Done { key: spec.key.clone(), markup: Markup(markup), picture, png };
                let changed = entry.sent.as_ref() != Some(&done);
                if changed {
                    entry.sent = Some(done.clone());
                }
                let again = std::mem::take(&mut entry.pending);
                if again {
                    entry.running = true;
                }
                (changed.then_some((done, unread)), again)
            };
            // one line for each result that is news, not one for each run
            if let Some((done, unread)) = done {
                if let (Some(e), Some(path)) = (unread, &svg) {
                    crate::log::warn("command-picture-unread", &[("key", &done.key), ("path", path), ("error", &e.to_string())]);
                }
                if let Some((w, h)) = done.refused_size() {
                    crate::log::warn("command-picture-refused", &[("key", &done.key), ("size", &format!("{w}x{h}")), ("most", &PICTURE_SIDE_MAX.to_string())]);
                }
                (self.inner.sink)(done);
            }
            if pending_again {
                next = Some((spec, generation));
            }
        }
    }
}

/// `PNG_IMG` regex of sky-genmond (G1-013).
fn png_path(markup: &str) -> Option<String> {
    let at = markup.find("<img>")? + 5;
    let end = markup[at..].find('<')? + at;
    let path = &markup[at..end];
    (markup[end..].starts_with("</img>") && path.len() >= 4 && path.is_char_boundary(path.len() - 4) && path[path.len() - 4..].eq_ignore_ascii_case(".png")).then(|| path.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_is_case_insensitive_non_greedy_and_trimmed() {
        let m = Markup::new("<TXT> hello\n</Txt>\n<tool>a</tool><tool>b</tool>");
        assert_eq!(m.tag("txt"), "hello");
        assert_eq!(m.tag("tool"), "a");
        assert_eq!(m.tag("img"), "");
        // an opening tag without a closing one
        assert_eq!(Markup::new("<txt>open").tag("txt"), "");
        // the closing tag must come after the opening one
        assert_eq!(Markup::new("</txt><txt>x</txt>").tag("txt"), "x");
        assert_eq!(Markup::new("<click>\u{feff} osd menu audio \n</click>").tag("click"), "osd menu audio");
    }

    #[test]
    fn picture_size_is_the_first_w_comma_h() {
        assert_eq!(Markup::new("<size>86,44</size>").picture_size(), Some((86, 44)));
        assert_eq!(Markup::new("<size>86,44|87,44</size>").picture_size(), Some((86, 44)));
        assert_eq!(Markup::new("<size>86,4x</size>").picture_size(), None);
        assert_eq!(Markup::new("<size>-1,2</size>").picture_size(), None);
        assert_eq!(Markup::new("<size></size>").picture_size(), None);
        assert_eq!(Markup::new("<txt>x</txt>").picture_size(), None);
    }

    #[test]
    fn frames_win_over_img_only_when_there_are_several() {
        assert_eq!(Markup::new("<img>/a.svg</img><frames>/f0.svg|/f1.svg</frames>").image_path(), "/f0.svg");
        assert_eq!(Markup::new("<img>/a.svg</img><frames>/f0.svg</frames>").image_path(), "/a.svg");
        assert_eq!(Markup::new("<img>/a.svg</img>").image_path(), "/a.svg");
    }

    #[test]
    fn svg_and_png_paths_follow_the_genmond_regexes() {
        assert_eq!(svg_path("<css>c</css>\n<img>/run/x/a.SVG</img>"), Some("/run/x/a.SVG".into()));
        assert_eq!(svg_path("<img>/a.png</img>"), None);
        assert_eq!(svg_path("<img>/a.svg</img>"), Some("/a.svg".into()));
        assert_eq!(svg_path("<img>/a.svg"), None);
        assert_eq!(png_path("<img>/w/clear.png</img>"), Some("/w/clear.png".into()));
        assert_eq!(png_path("<img>/a.svg</img>"), None);
    }

    #[test]
    fn intrinsic_size_is_librsvgs() {
        let svg = |attrs: &str| format!("<svg xmlns=\"http://www.w3.org/2000/svg\" {attrs}/>");
        // measured with python gi Rsvg on this host (see the doc comment)
        assert_eq!(svg_intrinsic_size(&svg("width=\"85.2\" height=\"44\" viewBox=\"0 0 85.2 44\"")), Some((86, 44)));
        assert_eq!(svg_intrinsic_size(&svg("width=\"12.5\" height=\"3\"")), Some((13, 3)));
        assert_eq!(svg_intrinsic_size(&svg("width=\"12px\" height=\"3.2px\"")), Some((12, 4)));
        assert_eq!(svg_intrinsic_size(&svg("width=\"12pt\" height=\"3pt\"")), Some((15, 4)));
        assert_eq!(svg_intrinsic_size(&svg("viewBox=\"0 0 10 20.5\"")), None);
        assert_eq!(svg_intrinsic_size(&svg("width=\"30\" viewBox=\"0 0 10 20\"")), None);
        assert_eq!(svg_intrinsic_size(&svg("width=\"50%\" height=\"50%\" viewBox=\"0 0 10 20\"")), None);
        assert_eq!(svg_intrinsic_size(&svg("")), None);
        assert_eq!(svg_intrinsic_size("not xml"), None);
    }

    #[test]
    fn a_picture_no_panel_can_show_has_no_size() {
        let svg = |w: &str, h: &str| format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\"></svg>");
        assert_eq!(svg_intrinsic_size(&svg("16384", "44")), Some((16384, 44)));
        for (w, h) in [("100000", "100000"), ("16384.5", "44"), ("44", "4000000000"), ("44", "4e9"), ("-5", "44"), ("0", "44"), ("nan", "44"), (&"9".repeat(400), "44")] {
            assert_eq!(svg_intrinsic_size(&svg(w, h)), None, "{w} x {h}");
        }
        let done = |markup: &str, size: Option<(u32, u32)>, png: Option<(u32, u32)>| Done {
            key: "k".into(),
            markup: Markup::new(markup),
            picture: size.map(|size| Snapshot { path: "/a.svg".into(), svg: svg(&size.0.to_string(), &size.1.to_string()).into(), size: Some(size).filter(|s| can_be_shown(*s)) }),
            png,
        };
        let huge = Some((100_000, 100_000));
        assert_eq!(done("<img>/a.svg</img>", Some((86, 44)), None).picture_size("/a.svg"), Some((86, 44)));
        assert_eq!(done("<img>/a.svg</img>", huge, None).picture_size("/a.svg"), None);
        assert_eq!(done("<img>/a.svg</img><size>86,44</size>", huge, None).picture_size("/a.svg"), Some((86, 44)), "the size the command names");
        assert_eq!(done("<img>/a.svg</img><size>4000000000,44</size>", None, None).picture_size("/a.svg"), None);
        assert_eq!(done("<img>/a.png</img>", None, Some((u32::MAX, u32::MAX))).picture_size("/a.png"), None);
        // the journal names what was refused, and only that
        assert_eq!(done("<img>/a.svg</img>", huge, None).refused_size(), huge);
        assert_eq!(done("<img>/a.svg</img>", Some((86, 44)), None).refused_size(), None);
        assert_eq!(done("<txt>x</txt>", None, None).refused_size(), None);
    }

    #[test]
    fn a_picture_file_is_read_up_to_the_limit_of_every_svg() {
        let dir = crate::scratch::ScratchDir::new("command-picture");
        let file = |name: &str, bytes: &[u8]| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            read_snapshot(&path.display().to_string())
        };
        let small = br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="9"/>"#;
        assert_eq!(file("small.svg", small).unwrap().size, Some((8, 9)));
        let mut long = small.to_vec();
        long.resize(crate::render::icons::SVG_MAX_BYTES + 1, b' ');
        assert!(file("long.svg", &long).is_err());
        assert!(file("bytes.svg", &[0xff, 0xfe, 0x00]).is_err());
    }

    #[test]
    fn a_command_that_does_not_stop_writing_is_ended_at_once() {
        let start = std::time::Instant::now();
        assert_eq!(run_with("yes '<txt>x</txt>'", Duration::from_secs(120)), EMPTY);
        assert!(start.elapsed() < Duration::from_secs(60), "not at the end of its time: {:?}", start.elapsed());
        // the longest output that is shown is far from the limit
        let shown = "ы".repeat(3980);
        assert_eq!(run_with(&format!("printf '<txt>{shown}</txt>'"), Duration::from_secs(120)), format!("<txt>{shown}</txt>"));
    }

    #[test]
    fn due_times_follow_the_wall_clock() {
        // period 1000 at t = 1_234_567_890: next boundary + 8 ms
        assert_eq!(next_due(1_234_567_890, 1000), 1_234_568_008);
        assert_eq!(next_due(1_000, 500), 1_508);
        // above a second the period is plain
        assert_eq!(next_due(1_234_567_890, 2000), 1_234_569_890);
    }

    #[test]
    fn early_poll_serves_due_time_only_once() {
        let hub = Hub::new(Arc::new(|_| {}));
        hub.lock().insert("test".into(), Entry {
            spec: Spec { key: "test".into(), exec: String::new(), period_ms: 500 }, generation: 1,
            running: true, pending: false, due_ms: 1_508, last_picture: None, sent: None,
        });
        hub.poll("test", 1_460);
        assert_eq!(hub.lock().get("test").unwrap().due_ms, 2_008);
        hub.poll("test", 1_461);
        assert_eq!(hub.lock().get("test").unwrap().due_ms, 2_008);
        // after a sleep the due time is the next tick after now, not one period after the tick missed long ago
        hub.poll("test", 60_000);
        assert_eq!(hub.lock().get("test").unwrap().due_ms, 60_508);
        // the clock set back by an hour: served at once and once a period from there, not after the hour
        hub.poll("test", 10_000);
        assert_eq!(hub.lock().get("test").unwrap().due_ms, 10_508);
    }
}
