//! The audio item's data (step 2.2d, inventory ITM-014, G1-083..G1-109, D2-208, deviation M4): the translation of `AudioEvents` of
//! `desktop-hosts/spectre/bin/sky-genmond` (GM:371-489).
//!
//! The original: one `pactl subscribe` child; every complete line that contains `on sink`, `on source`, `on source-output` or
//! `on server` arms ONE 150 ms timer (a second such line while it is armed arms nothing); the timer runs `refresh()`, which starts
//! five `pactl` queries in parallel (`get-sink-volume`/`get-sink-mute @DEFAULT_SINK@`, `get-source-volume`/`get-source-mute
//! @DEFAULT_SOURCE@`, `list source-outputs short`; 3 s timeout each, `LC_ALL=C`) and builds the state dict; one render at a time and
//! one queued (`running` / `pending`). EOF of the child: the pipe closes and a 5 s timer starts the child again and refreshes (the
//! state shows "unavailable" while the sound server is gone).
//!
//! Here (M4) the same facts come from the sound server's own protocol, in this process, through libpulse (`pulseaudio`'s client
//! library, which `pipewire-pulse` speaks): ONE connection holds the subscription (`SINK | SOURCE | SOURCE_OUTPUT | SERVER`) and runs
//! the same queries (`get_sink_info_by_name("@DEFAULT_SINK@")`, `get_source_info_by_name("@DEFAULT_SOURCE@")`,
//! `get_source_output_info_list`, the same alias names, resolved by the server exactly as `pactl` does), all asked together and
//! combined into one [`AudioState`]. The batching ([`Scheduler`]) is the original's, branch for branch.
//!
//! * No `pactl` child and no query timeout of the worker's own (the original's was 3 s). A question the server leaves unanswered is
//!   given up by libpulse after about 30 s: until then the last picture stays, then the round ends with failed queries, which is
//!   "unavailable" with an unknown recording flag; the connection stays. The server's death is an event.
//! * Loss: the context state callback (`Failed` / `Terminated`) is the event. The picture changes to "unavailable" at once (the
//!   original showed it up to 5 s later, at the next restart tick) and the worker reconnects at once if the connection has served,
//!   that is, its first round of answers was published. A connection lost before that is a failed attempt like one that never
//!   became ready: a server that takes the panel in and drops it every time is not asked without a pause. While the socket file
//!   exists a failed attempt is repeated: [`SETTLE_TRIES`] short pauses, then doubling ones up to [`RETRY_MAX`]. The socket may be held
//!   by socket activation (`pipewire-pulse.socket`): it stays as it is when the service restarts, and the connection itself is what
//!   starts the server. Without a socket file the worker sleeps on an inotify watch of its directory until the file appears.
//!   A server address that is not a `unix:` path (nothing to watch) is retried every [`BLIND_RETRY`], the original's period.
//! * One connection, one worker thread (the libpulse threaded mainloop runs in its own thread; the callbacks only post messages to
//!   the worker, which owns every decision), like `data::upower`.

use std::io;
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use libpulse_binding::callbacks::ListResult;
use libpulse_binding::context::subscribe::{Facility, InterestMaskSet, Operation};
use libpulse_binding::context::{Context, FlagSet, State};
use libpulse_binding::mainloop::threaded::Mainloop;
use rustix::event::{EventfdFlags, PollFd, PollFlags, eventfd, poll};
use rustix::fs::inotify;

use crate::log;
use crate::data::mute::{self, Kind, Machine, Dev, Effect, Pressed};

/// `GLib.timeout_add(150, self.flush)`: a burst of events is one refresh.
pub const BATCH: Duration = Duration::from_millis(150);
/// What `pactl` sends to the server for `@DEFAULT_SINK@` / `@DEFAULT_SOURCE@` (the server resolves the alias).
pub const DEFAULT_SINK: &str = "@DEFAULT_SINK@";
pub const DEFAULT_SOURCE: &str = "@DEFAULT_SOURCE@";
/// The repeats of a failed connection while the socket file exists, made by the connection's owner (not a watchdog: nothing else
/// reports that a server behind an existing socket answers again). The first `SETTLE_TRIES` are `SETTLE_GAP` apart (a socket that
/// is bound but does not listen yet), then the pause doubles up to `RETRY_MAX`.
pub const SETTLE_TRIES: u32 = 20;
pub const SETTLE_GAP: Duration = Duration::from_millis(50);
pub const RETRY_MAX: Duration = Duration::from_secs(5);

/// The pause after the failed attempt number `tries` (from 1) of one series.
fn retry_gap(tries: u32) -> Duration {
    let doublings = tries.saturating_sub(SETTLE_TRIES).min(16);
    SETTLE_GAP.saturating_mul(1 << doublings).min(RETRY_MAX)
}
/// `GLib.timeout_add_seconds(5, self.restart)`: kept only where there is no socket file to watch (a `tcp:` server).
pub const BLIND_RETRY: Duration = Duration::from_secs(5);
/// `PA_VOLUME_NORM`
const VOLUME_NORM: u64 = 0x10000;

// ---------------------------------------------------------------------------------------------------------------------
// the state (the dict of `AudioEvents.render`)
// ---------------------------------------------------------------------------------------------------------------------

/// Whether something records. `Unknown` = the panel could not ask (the source-output query failed, or there is no connection to the
/// server): a person must not read that as "nothing records" (review 11.11, B4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Recording {
    Yes,
    No,
    Unknown,
}

impl Recording {
    /// The answer of a query that succeeded.
    pub const fn known(recording: bool) -> Recording {
        if recording {
            Recording::Yes
        } else {
            Recording::No
        }
    }
}

/// `{"available", "volume", "muted", "mic", "mic_muted", "recording"}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioState {
    pub available: bool,
    pub source_available: bool,
    pub volume: u32,
    pub muted: bool,
    pub mic: u32,
    pub mic_muted: bool,
    pub recording: Recording,
    /// The generation of the server's device set: one more each time a device came or went or the server's defaults changed
    /// (the subscription's `Msg::Event` with `devices`), and on each new connection (a new server is a new set). The worker's count
    /// goes on across connections, but the state shows it only while there is one: it is 0 before the first connection and again
    /// after each loss ([`AudioState::unavailable`]). [`state_of`] leaves it 0 and `serve` stamps it. The sound menu reads its
    /// device lists again when it moves: this state is the one way from the subscription to the menu.
    pub devices: u64,
    /// The number of the connection to the server this state was read from, 0 while there is none; stamped by `serve` as
    /// `devices` is. A new non-zero number is a new or restarted server (or a new panel): what was loaded into the server has
    /// to be compared with what is wanted again (the sound menu's echo cancellation).
    pub connection: u64,
}

impl AudioState {
    /// Every `pactl` failed (no server, no default sink): the dict of the original's `pactl-missing-OSError` case, except that the
    /// recording flag is `Unknown` (the original said "not recording" here).
    pub const fn unavailable() -> AudioState {
        AudioState { available: false, source_available: false, volume: 0, muted: false, mic: 0, mic_muted: false, recording: Recording::Unknown, devices: 0, connection: 0 }
    }
}

/// What one `get-sink-info` / `get-source-info` says: the first channel's volume (the first `NN%` of `pactl`'s text is the first
/// channel's) and the mute flag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    /// raw `pa_volume_t` of channel 0, `None` for a device without channels (`pactl` prints no `%`)
    pub volume: Option<u32>,
    pub muted: bool,
}

/// The server's answers to one round of queries; `None` = the query failed (the original: `pactl` returned non-zero).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Replies {
    pub sink: Option<Device>,
    pub source: Option<Device>,
    /// at least one source output belongs to a client (module streams, `client = -`, do not count); `Unknown` = the query failed
    pub recording: Recording,
}

/// `pa_volume_snprint`'s percent: `(v * 100 + NORM / 2) / NORM` (`pactl` prints this, the original reads it back with `(\d+)%`).
pub fn percent_of(raw: u32) -> u32 {
    ((u64::from(raw) * 100 + VOLUME_NORM / 2) / VOLUME_NORM) as u32
}

fn percent(d: Option<Device>) -> u32 {
    d.and_then(|d| d.volume).map_or(0, percent_of)
}

/// GM:455-459: `available = sink is not None`, the volumes as percents (no match -> 0), the mute flags, the recording flag.
pub fn state_of(r: &Replies) -> AudioState {
    AudioState {
        available: r.sink.is_some(),
        source_available: r.source.is_some(),
        volume: percent(r.sink),
        muted: r.sink.is_some_and(|d| d.muted),
        mic: percent(r.source),
        mic_muted: r.source.is_some_and(|d| d.muted),
        recording: r.recording,
        devices: 0,
        connection: 0,
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// batching (on_read / flush / refresh / finished)
// ---------------------------------------------------------------------------------------------------------------------

/// Which kinds of events matter: `on sink`, `on source`, `on source-output`, `on server` (GM:413). `on sink-input` also contains the
/// substring `on sink` and so woke the original too; it is not subscribed here (a playback stream coming or going changes none of the
/// five answers: deviation M-2.2d-3).
pub fn interest() -> InterestMaskSet {
    InterestMaskSet::SINK | InterestMaskSet::SOURCE | InterestMaskSet::SOURCE_OUTPUT | InterestMaskSet::SERVER
}

/// The three state variables of `AudioEvents`: `batch` (a 150 ms timer is armed), `running`, `pending`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scheduler {
    deadline: Option<Instant>,
    running: bool,
    pending: bool,
}

impl Scheduler {
    /// A relevant event: arms the timer only when none is armed (`and not self.batch`).
    pub fn on_event(&mut self, now: Instant) {
        if self.deadline.is_none() {
            self.deadline = Some(now + BATCH);
        }
    }

    /// When the 150 ms timer fires, if armed.
    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// The loop woke at `now`: `flush()` when the timer is due. `true` = start the queries now.
    pub fn on_timer(&mut self, now: Instant) -> bool {
        match self.deadline {
            Some(d) if now >= d => {
                self.deadline = None;
                self.refresh()
            }
            _ => false,
        }
    }

    /// `refresh()`: one at a time, one queued. `true` = start the queries now.
    pub fn refresh(&mut self) -> bool {
        if self.running {
            self.pending = true;
            false
        } else {
            self.running = true;
            true
        }
    }

    /// `finished()`: the round is over. `true` = a queued refresh starts now.
    pub fn done(&mut self) -> bool {
        self.running = false;
        if self.pending {
            self.pending = false;
            self.refresh()
        } else {
            false
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// the socket the server listens on
// ---------------------------------------------------------------------------------------------------------------------

/// Where libpulse will look for the server: an explicit `unix:/path` or `/path` server string, else `$PULSE_SERVER` the same way,
/// else `$PULSE_RUNTIME_PATH/native`, else `$XDG_RUNTIME_DIR/pulse/native`. `None` = no file to watch (`tcp:`, empty).
pub fn socket_path(server: Option<&str>, env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let spec = server.map(str::to_string).or_else(|| env("PULSE_SERVER").filter(|s| !s.is_empty()));
    if let Some(spec) = spec {
        let first = spec.split_whitespace().next()?;
        let path = first.strip_prefix("unix:").unwrap_or(first);
        return path.starts_with('/').then(|| PathBuf::from(path));
    }
    let dir = match env("PULSE_RUNTIME_PATH").filter(|s| !s.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => PathBuf::from(env("XDG_RUNTIME_DIR").filter(|s| !s.is_empty())?).join("pulse"),
    };
    Some(dir.join("native"))
}

// ---------------------------------------------------------------------------------------------------------------------
// the connection
// ---------------------------------------------------------------------------------------------------------------------

/// What the worker needs to know.
#[derive(Clone, Debug)]
pub struct Config {
    /// `None` = libpulse's own choice (`$PULSE_SERVER`, the runtime socket); tests give `unix:<path>`
    pub server: Option<String>,
    /// the devices asked for; the aliases of the original unless a test has a server without a default device
    pub sink: String,
    pub source: String,
    /// `$XDG_RUNTIME_DIR` etc. for [`socket_path`] (a test passes its private one)
    pub env: Vec<(String, String)>,
}

impl Config {
    pub fn from_env() -> Config {
        Config { server: None, sink: DEFAULT_SINK.into(), source: DEFAULT_SOURCE.into(), env: std::env::vars().collect() }
    }

    fn socket_path(&self) -> Option<PathBuf> {
        socket_path(self.server.as_deref(), |k| self.env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()))
    }
}

enum Part {
    Sink(Option<Device>),
    Source(Option<Device>),
    Outputs(Recording),
}

/// What the libpulse thread (callbacks) and the handle post to the worker. `u64` = the connection's number: a late message of an
/// older connection is ignored.
enum Msg {
    Ctx(u64),
    Event(u64, bool),
    Part(u64, Part),
    MuteEvent(u64, Kind, Operation, u32),
    /// a device's info; the last field is [`Conn::sets`] when its query was sent
    MuteDevice(u64, Kind, u32, Dev, u64),
    MuteCommand(Kind, Option<bool>, Option<KeyReply>),
    /// the default device's name, `None` when there is none or the server failed to say; the second number is the question's
    /// ([`Conn::asked`])
    MuteDefault(u64, u64, Kind, Option<bool>, Option<String>),
    Stop,
}

/// What a pressed mute key did; `None` = nothing took the press ([`MuteControl::press`]).
pub type KeyOutcome = Box<dyn FnOnce(Option<Pressed>) + Send>;

/// The outcome of one pressed mute key on its way through the worker: given exactly once, whatever becomes of the question. An
/// answer gives it ([`KeyReply::answer`]); a reply dropped without one gives `None`. The ends of a question:
/// * answered: the server named its default device, or none, or failed the question (`serve`, `Msg::MuteDefault`);
/// * the worker does not own the mute state (`serve`, `Msg::MuteCommand`);
/// * the connection is no longer ready when the question is to be sent ([`Conn::mute_default`] drops the reply);
/// * still in the queue when the connection is lost (`run` empties the queue);
/// * asked, and the connection ended first ([`Conn::asked`] is dropped with the connection);
/// * still in the queue when the worker ends (the queue is dropped with its receiver);
/// * sent to a worker that is gone (the message comes back in the error and is dropped in [`MuteControl::press`]);
/// * the worker does not answer for mute or has no connection ([`MuteLink::while_on`] drops the closure that owns the reply).
struct KeyReply(Option<KeyOutcome>);

impl KeyReply {
    fn answer(mut self, pressed: Option<Pressed>) {
        if let Some(done) = self.0.take() { done(pressed); }
    }
}

impl Drop for KeyReply {
    fn drop(&mut self) {
        if let Some(done) = self.0.take() { done(None); }
    }
}

/// One round of the five queries, collecting.
#[derive(Default)]
struct Round {
    sink: Option<Option<Device>>,
    source: Option<Option<Device>>,
    outputs: Option<Recording>,
}

impl Round {
    fn add(&mut self, p: Part) {
        match p {
            Part::Sink(d) => self.sink = Some(d),
            Part::Source(d) => self.source = Some(d),
            Part::Outputs(r) => self.outputs = Some(r),
        }
    }

    /// All three answers are in: the state, and the round is empty again.
    fn take(&mut self) -> Option<AudioState> {
        let (Some(sink), Some(source), Some(recording)) = (self.sink, self.source, self.outputs) else { return None };
        *self = Round::default();
        Some(state_of(&Replies { sink, source, recording }))
    }
}

enum OpenError {
    Stopped,
    Failed(String),
}

/// A context on a threaded mainloop. Everything libpulse is called with the mainloop lock held.
struct Conn {
    // `ctx` before `ml`: the context goes first (see `Drop`)
    ctx: Context,
    ml: Mainloop,
    id: u64,
    tx: Sender<Msg>,
    sink: String,
    source: String,
    /// Mute commands sent on this connection so far, and the count after the last one sent to each device. The server
    /// answers in the order it was asked: an info reply to a query sent before a device's last mute command shows the
    /// device as it was before that command. Such a reply is dropped: the command's own change event brings a fresh one.
    /// One that differs from the command would be no news of the mute to the machine anyway, which holds the command as owed
    /// until an answer shows it (`mute.rs`, `Known`). One that equals it by chance would do harm: after mute, unmute and mute
    /// again a reply asked before the last command can say "muted" and would settle what is owed too early, and the next
    /// "not muted" would then end the mode.
    sets: u64,
    last_set: std::collections::HashMap<(Kind, u32), u64>,
    /// The outcomes of the pressed mute keys whose question is on its way, by the number of the question. They live here and not
    /// in the question's callback: the library never calls (nor frees) the callback of a question the server did not live to
    /// answer, and the outcome would never come. With the connection they are dropped, which is their «not taken».
    asked: std::collections::HashMap<u64, KeyReply>,
    questions: u64,
}

impl Conn {
    /// Connect and wait until the context is ready (`Failed` / `Terminated` / a stop message end the wait).
    fn open(cfg: &Config, id: u64, tx: &Sender<Msg>, rx: &Receiver<Msg>) -> Result<Conn, OpenError> {
        let mut ml = Mainloop::new().ok_or_else(|| OpenError::Failed("no mainloop".into()))?;
        let mut ctx = Context::new(&ml, "sky-panel").ok_or_else(|| OpenError::Failed("no context".into()))?;
        let t = tx.clone();
        ctx.set_state_callback(Some(Box::new(move || {
            let _ = t.send(Msg::Ctx(id));
        })));
        ml.lock();
        let connected = ctx.connect(cfg.server.as_deref(), FlagSet::NOAUTOSPAWN, None);
        ml.unlock();
        let mut conn = Conn { ctx, ml, id, tx: tx.clone(), sink: cfg.sink.clone(), source: cfg.source.clone(), sets: 0, last_set: std::collections::HashMap::new(), asked: std::collections::HashMap::new(), questions: 0 };
        connected.map_err(|e| OpenError::Failed(e.to_string().unwrap_or_default()))?;
        conn.ml.start().map_err(|e| OpenError::Failed(e.to_string().unwrap_or_default()))?;
        loop {
            match conn.state() {
                State::Ready => return Ok(conn),
                State::Failed | State::Terminated => return Err(OpenError::Failed(conn.errno())),
                _ => {}
            }
            match rx.recv() {
                Ok(Msg::Stop) | Err(_) => return Err(OpenError::Stopped),
                Ok(_) => {}
            }
        }
    }

    fn state(&mut self) -> State {
        self.ml.lock();
        let s = self.ctx.get_state();
        self.ml.unlock();
        s
    }

    fn errno(&mut self) -> String {
        self.ml.lock();
        let e = self.ctx.errno().to_string().unwrap_or_default();
        self.ml.unlock();
        e
    }

    /// Talk to the server while the connection is ready. The library refuses every request on a connection that has ended, and the
    /// binding answers a refusal with an assertion (the panel is gone); the end itself is a message on its way to the worker
    /// (`Msg::Ctx`). The lock keeps the state: it changes only in the library's own thread, under the same lock.
    fn ready(&mut self, ask: impl FnOnce(&mut Context)) -> bool {
        self.ml.lock();
        let ready = self.ctx.get_state() == State::Ready;
        if ready { ask(&mut self.ctx); }
        self.ml.unlock();
        ready
    }

    fn subscribe(&mut self) {
        let (tx, id) = (self.tx.clone(), self.id);
        self.ready(|ctx| {
            ctx.set_subscribe_callback(Some(Box::new(move |facility, operation, index| {
                // The lists of the sound menu change when a device comes or goes and when the server's defaults change. A
                // `changed` sink or source is its volume or mute: every step of a dragged slider is one, and re-reading the lists
                // (four `pactl` runs) for each would stand in the queue before the slider's own commands.
                let devices = matches!((facility, operation), (Some(Facility::Sink | Facility::Source), Some(Operation::New | Operation::Removed)) | (Some(Facility::Server), _));
                let _ = tx.send(Msg::Event(id, devices));
                if let (Some(kind), Some(operation)) = (match facility { Some(Facility::Sink) => Some(Kind::Output), Some(Facility::Source) => Some(Kind::Microphone), _ => None }, operation) {
                    let _ = tx.send(Msg::MuteEvent(id, kind, operation, index));
                }
            })));
            let _ = ctx.subscribe(interest(), |_| {});
        });
    }

    /// Start one round: the three queries, asked together (the original's five `pactl` in a pool of 5). Each answer is one message.
    fn query(&mut self) {
        let (id, sink, source, answers) = (self.id, self.sink.clone(), self.source.clone(), self.tx.clone());
        self.ready(|ctx| {
            let intro = ctx.introspect();
            let tx = answers.clone();
            let mut seen = false;
            let _ = intro.get_sink_info_by_name(&sink, move |r| match r {
                ListResult::Item(i) => {
                    seen = true;
                    let _ = tx.send(Msg::Part(id, Part::Sink(Some(Device { volume: i.volume.get().first().map(|v| v.0), muted: i.mute }))));
                }
                ListResult::End | ListResult::Error => {
                    if !seen {
                        let _ = tx.send(Msg::Part(id, Part::Sink(None)));
                    }
                }
            });
            let tx = answers.clone();
            let mut seen = false;
            let _ = intro.get_source_info_by_name(&source, move |r| match r {
                ListResult::Item(i) => {
                    seen = true;
                    let _ = tx.send(Msg::Part(id, Part::Source(Some(Device { volume: i.volume.get().first().map(|v| v.0), muted: i.mute }))));
                }
                ListResult::End | ListResult::Error => {
                    if !seen {
                        let _ = tx.send(Msg::Part(id, Part::Source(None)));
                    }
                }
            });
            let tx = answers;
            let mut recording = false;
            let _ = intro.get_source_output_info_list(move |r| match r {
                ListResult::Item(i) => recording |= i.client.is_some(),
                ListResult::End => {
                    let _ = tx.send(Msg::Part(id, Part::Outputs(Recording::known(recording))));
                }
                ListResult::Error => {
                    let _ = tx.send(Msg::Part(id, Part::Outputs(Recording::Unknown)));
                }
            });
        });
    }

    fn mute_list(&mut self) {
        let (id, answers, sent) = (self.id, self.tx.clone(), self.sets);
        self.ready(|ctx| {
            let intro = ctx.introspect();
            let tx = answers.clone();
            let _ = intro.get_sink_info_list(move |r| {
                if let ListResult::Item(i) = r { let _ = tx.send(Msg::MuteDevice(id, Kind::Output, i.index, sink_dev(i), sent)); }
            });
            let tx = answers;
            let _ = intro.get_source_info_list(move |r| {
                if let ListResult::Item(i) = r && i.monitor_of_sink.is_none() { let _ = tx.send(Msg::MuteDevice(id, Kind::Microphone, i.index, source_dev(i), sent)); }
            });
        });
    }
    fn mute_index(&mut self, kind: Kind, index: u32) {
        let (id, tx, sent) = (self.id, self.tx.clone(), self.sets);
        self.ready(|ctx| {
            let intro = ctx.introspect();
            match kind {
                Kind::Output => { let _ = intro.get_sink_info_by_index(index, move |r| {
                    if let ListResult::Item(i) = r { let _ = tx.send(Msg::MuteDevice(id, kind, i.index, sink_dev(i), sent)); }
                }); }
                Kind::Microphone => { let _ = intro.get_source_info_by_index(index, move |r| {
                    if let ListResult::Item(i) = r && i.monitor_of_sink.is_none() { let _ = tx.send(Msg::MuteDevice(id, kind, i.index, source_dev(i), sent)); }
                }); }
            }
        });
    }
    /// Which device is the server's default now, whatever device the bar's picture is told to show ([`Config::sink`]): the first half
    /// of a pressed mute. It is asked as a device by the server's alias and not as the server's info: a failed or unanswered question
    /// ends this list with an error, which is the answer «no device», while the binding asserts that a server's info is there and
    /// the assertion ends the panel.
    fn mute_default(&mut self, kind: Kind, on: Option<bool>, reply: Option<KeyReply>) {
        self.questions += 1;
        let (id, number, tx) = (self.id, self.questions, self.tx.clone());
        let asked = self.ready(|ctx| {
            let intro = ctx.introspect();
            let mut name = None;
            match kind {
                Kind::Output => { let _ = intro.get_sink_info_by_name(DEFAULT_SINK, move |r| match r {
                    ListResult::Item(i) => name = i.name.as_ref().map(|s| s.to_string()),
                    ListResult::End | ListResult::Error => { let _ = tx.send(Msg::MuteDefault(id, number, kind, on, name.take())); }
                }); }
                Kind::Microphone => { let _ = intro.get_source_info_by_name(DEFAULT_SOURCE, move |r| match r {
                    ListResult::Item(i) => name = i.name.as_ref().map(|s| s.to_string()),
                    ListResult::End | ListResult::Error => { let _ = tx.send(Msg::MuteDefault(id, number, kind, on, name.take())); }
                }); }
            }
        });
        if asked && let Some(reply) = reply { self.asked.insert(number, reply); }
    }
    /// The default device muted or unmuted and nothing more: what the menu's button does while plasma-pa keeps the mute mode.
    fn mute_plain(&mut self, kind: Kind, muted: bool) {
        let (sink, source) = (self.sink.clone(), self.source.clone());
        self.ready(|ctx| {
            let _ = match kind {
                Kind::Output => ctx.introspect().set_sink_mute_by_name(&sink, muted, None),
                Kind::Microphone => ctx.introspect().set_source_mute_by_name(&source, muted, None),
            };
        });
    }
    fn mute_effects(&mut self, effects: &[Effect], machine: &Machine, env: &impl Fn(&str) -> Option<String>) {
        for effect in effects {
            if let Effect::SetMute { kind, index, .. } = *effect {
                self.sets += 1;
                self.last_set.insert((kind, index), self.sets);
            }
            match *effect {
                Effect::SetMute { kind: Kind::Output, index, muted } => {
                    self.ready(|ctx| { let _ = ctx.introspect().set_sink_mute_by_index(index, muted, None); });
                }
                Effect::SetMute { kind: Kind::Microphone, index, muted } => {
                    self.ready(|ctx| { let _ = ctx.introspect().set_source_mute_by_index(index, muted, None); });
                }
                Effect::Save => {}
            }
        }
        if effects.contains(&Effect::Save) && let Err(e) = mute::save(machine, env) { log::warn("mute-save", &[("error", &e)]); }
    }
}

fn sink_dev(i: &libpulse_binding::context::introspect::SinkInfo<'_>) -> Dev {
    Dev { name: i.name.as_deref().unwrap_or_default().to_string(),
        port: i.active_port.as_ref().and_then(|a| i.ports.iter().position(|p| p.name == a.name)).map_or(u32::MAX, |p| p as u32),
        volume: i.volume.get().iter().map(|v| v.0).collect(), muted: i.mute }
}
fn source_dev(i: &libpulse_binding::context::introspect::SourceInfo<'_>) -> Dev {
    Dev { name: i.name.as_deref().unwrap_or_default().to_string(),
        port: i.active_port.as_ref().and_then(|a| i.ports.iter().position(|p| p.name == a.name)).map_or(u32::MAX, |p| p as u32),
        volume: i.volume.get().iter().map(|v| v.0).collect(), muted: i.mute }
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.ml.lock();
        self.ctx.set_state_callback(None);
        self.ctx.set_subscribe_callback(None);
        self.ctx.disconnect();
        self.ml.unlock();
        self.ml.stop();
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// the worker
// ---------------------------------------------------------------------------------------------------------------------

/// Where the worker hands the state: in the panel a calloop channel sender, in tests a std channel. Called only when the state
/// changed (the original's `write_changed`).
pub type Emit = Box<dyn Fn(AudioState) + Send>;

/// The worker's handle; dropping it ends the thread (and with it the connection).
pub struct Handle {
    tx: Sender<Msg>,
    wake: Arc<OwnedFd>,
    stop: Arc<AtomicBool>,
    connected: Arc<MuteLink>,
    join: Option<JoinHandle<()>>,
}

impl Handle {
    pub fn mute(&self) -> MuteControl { MuteControl { tx: self.tx.clone(), connected: Arc::clone(&self.connected) } }
    fn signal(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.tx.send(Msg::Stop);
        let _ = rustix::io::write(&*self.wake, &1u64.to_ne_bytes());
    }

    /// End the thread and wait for it.
    pub fn stop(mut self) {
        self.signal();
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.signal();
        if let Some(j) = self.join.take() { let _ = j.join(); }
    }
}

#[derive(Clone)]
pub struct MuteControl { tx: Sender<Msg>, connected: Arc<MuteLink> }

/// Who gets told when the worker begins to answer for mute (it owns the mute state and has had its first connection to the sound
/// server) and when it stops doing so (it ends). A lost connection is not told: the worker finds the server again by itself.
pub type MuteHook = Box<dyn Fn(bool) + Send>;

/// Two facts about the worker, owned here, by the worker. «It answers for mute» is what the hook is told: the shortcut owner
/// (`dbus::kglobalaccel`) takes plasma-pa's keys while it is true and gives them back when it ends. «There is a connection this
/// instant» is told to nobody and only lets a press through. Both change under one lock, and the hook runs while it is held: it
/// sees every change in order, a late subscriber is told the current value first, and a press cannot straddle a change.
#[derive(Default)]
pub struct MuteLink(Mutex<LinkState>);

#[derive(Default)]
struct LinkState { on: bool, live: bool, hook: Option<MuteHook> }

impl MuteLink {
    fn lock(&self) -> std::sync::MutexGuard<'_, LinkState> { self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) }
    /// The worker answers for mute, or does no more.
    fn set(&self, on: bool) {
        let mut link = self.lock();
        if std::mem::replace(&mut link.on, on) != on && let Some(hook) = link.hook.as_ref() { hook(on); }
    }
    /// There is a connection to the sound server, or there is none.
    fn set_live(&self, live: bool) { self.lock().live = live; }
    /// `ask` only while the worker answers for mute over a connection; neither can end in the middle.
    fn while_on<T>(&self, ask: impl FnOnce() -> T) -> Option<T> {
        let link = self.lock();
        (link.on && link.live).then(ask)
    }
    fn subscribe(&self, hook: MuteHook) {
        let mut link = self.lock();
        hook(link.on);
        link.hook = Some(hook);
    }
}
impl MuteControl {
    /// Tell `hook` now whether the worker answers for mute, and again at every change. One hook: a second replaces the first.
    pub fn subscribe(&self, hook: MuteHook) { self.connected.subscribe(hook); }
    /// A pressed mute key. Returns at once; `done` gets the outcome, exactly once: what the press did, or `None` when nothing took
    /// it (the worker does not answer for mute, there is no connection or no default device, or the server failed the question or
    /// never answered it). It runs on the worker's thread, or on the caller's before `press` returns, when nobody is there to ask;
    /// the link's lock is held then, so `done` must not call into the same `MuteControl`.
    pub fn press(&self, kind: Kind, done: KeyOutcome) {
        let reply = KeyReply(Some(done));
        self.connected.while_on(move || { let _ = self.tx.send(Msg::MuteCommand(kind, None, Some(reply))); });
    }
    pub fn set(&self, kind: Kind, on: bool) { let _ = self.tx.send(Msg::MuteCommand(kind, Some(on), None)); }
}

/// Start the worker. `emit` gets the first state as soon as it is known (also "unavailable" when there is no server) and then every
/// change.
pub fn spawn(cfg: Config, emit: Emit) -> io::Result<Handle> {
    let wake = Arc::new(eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?);
    let stop = Arc::new(AtomicBool::new(false));
    let connected = Arc::new(MuteLink::default());
    let (tx, rx) = mpsc::channel();
    let (w, s, t) = (Arc::clone(&wake), Arc::clone(&stop), tx.clone());
    let c = Arc::clone(&connected);
    let join = std::thread::Builder::new().name("pulse".into()).spawn(move || run(&cfg, &emit, &t, &rx, &w, &s, &c))?;
    Ok(Handle { tx, wake, stop, connected, join: Some(join) })
}

/// `emit` only for a state that differs from the last one handed out.
struct Publisher<'a> {
    emit: &'a Emit,
    last: Option<AudioState>,
}

impl Publisher<'_> {
    fn publish(&mut self, s: AudioState) {
        if self.last != Some(s) {
            // one line on the transition into "unknown", not on every state that stays unknown
            if s.recording == Recording::Unknown && self.last.map(|l| l.recording) != Some(Recording::Unknown) {
                log::warn("recording-unknown", &[]);
            }
            self.last = Some(s);
            (self.emit)(s);
        }
    }
}

enum Outcome {
    Stop,
    /// The connection ended; `served` = it had answered a whole round and the state was published.
    Lost { served: bool },
}

fn run(cfg: &Config, emit: &Emit, tx: &Sender<Msg>, rx: &Receiver<Msg>, wake: &OwnedFd, stop: &AtomicBool, connected: &MuteLink) {
    let env = |key: &str| cfg.env.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let (mut machine, owned) = match mute::take_over(&env) {
        Ok(m) => (m, true),
        Err(e) => { log::warn("mute-take-over", &[("error", &e)]); (Machine::default(), false) }
    };
    let path = cfg.socket_path();
    let mut out = Publisher { emit, last: None };
    let mut id = 0u64;
    let mut devices = 0u64;
    // failed attempts of the current series: over at a connection that has served and at what the watch reports (a new socket file, a
    // directory gone)
    let mut tries = 0u32;
    while !stop.load(Ordering::SeqCst) {
        // watch BEFORE the attempt: a socket created between a failed attempt and the sleep still wakes it
        let watcher = path.as_deref().and_then(|p| Watcher::new(p).ok());
        id += 1;
        let served = match Conn::open(cfg, id, tx, rx) {
            Ok(conn) => match serve(conn, id, &mut devices, &mut out, rx, stop, connected, &mut machine, &env, owned) {
                Outcome::Stop => break,
                Outcome::Lost { served } => {
                    // before the queue is emptied: a press either saw the connection and is in the queue, or saw that it is gone
                    connected.set_live(false);
                    // what was asked of the lost connection gets no answer from the next one: nobody waits for the server to come back
                    // (a stop is in `stop` too)
                    while rx.try_recv().is_ok() {}
                    log::warn("pulse-lost", &[]);
                    served
                }
            },
            Err(OpenError::Stopped) => break,
            Err(OpenError::Failed(why)) => {
                if out.last != Some(AudioState::unavailable()) {
                    log::warn("pulse-unavailable", &[("error", &why)]);
                }
                false
            }
        };
        out.publish(AudioState::unavailable());
        if served {
            tries = 0;
            continue;
        }
        // a socket file that is there: ask again after a growing pause, which a new socket file or the handle cuts short
        if path.as_deref().is_some_and(Path::exists) {
            tries = tries.saturating_add(1);
            let gap = retry_gap(tries);
            match &watcher {
                Some(w) => if w.wait(wake, Some(gap)) { tries = 0 },
                None => sleep(wake, Some(gap)),
            }
            continue;
        }
        match &watcher {
            Some(w) => { w.wait(wake, None); }
            None => sleep(wake, Some(BLIND_RETRY)),
        }
        tries = 0;
    }
    connected.set_live(false);
    connected.set(false);
    if owned && let Err(e) = mute::give_back(&machine, &env) { log::warn("mute-give-back", &[("error", &e)]); }
}

#[allow(clippy::too_many_arguments)] // The existing publisher and scheduler arguments are independent of mute ownership.
fn serve(mut conn: Conn, id: u64, devices: &mut u64, out: &mut Publisher<'_>, rx: &Receiver<Msg>, stop: &AtomicBool, connected: &MuteLink, machine: &mut Machine, env: &impl Fn(&str) -> Option<String>, owned: bool) -> Outcome {
    conn.subscribe();
    if owned { machine.fresh_connection(); conn.mute_list(); }
    connected.set(owned);
    connected.set_live(true);
    // a new connection is a new device set for whoever listed the old one
    *devices += 1;
    let mut sched = Scheduler::default();
    let mut round = Round::default();
    let mut served = false;
    // `self.refresh()` at construction: the initial state, including a recording that began before the panel
    if sched.refresh() {
        conn.query();
    }
    loop {
        if stop.load(Ordering::SeqCst) {
            return Outcome::Stop;
        }
        let msg = match sched.deadline() {
            Some(d) => match rx.recv_timeout(d.saturating_duration_since(Instant::now())) {
                Ok(m) => m,
                Err(RecvTimeoutError::Timeout) => {
                    if sched.on_timer(Instant::now()) {
                        conn.query();
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return Outcome::Stop,
            },
            None => match rx.recv() {
                Ok(m) => m,
                Err(_) => return Outcome::Stop,
            },
        };
        match msg {
            Msg::Stop => return Outcome::Stop,
            Msg::Ctx(g) if g == id => {
                if matches!(conn.state(), State::Failed | State::Terminated) {
                    return Outcome::Lost { served };
                }
            }
            Msg::Event(g, set_changed) if g == id => {
                if set_changed { *devices += 1; }
                sched.on_event(Instant::now());
            }
            Msg::MuteEvent(g, kind, operation, index) if g == id && owned => match operation {
                Operation::Removed => { machine.gone(kind, index); conn.last_set.remove(&(kind, index)); }
                Operation::New | Operation::Changed => conn.mute_index(kind, index),
            },
            Msg::MuteDevice(g, kind, index, _, sent) if g == id && owned && conn.last_set.get(&(kind, index)).is_some_and(|&last| sent < last) => {}
            Msg::MuteDevice(g, kind, index, dev, _) if g == id && owned => {
                let before = machine.mode(kind).on;
                let effects = machine.device(kind, index, dev);
                conn.mute_effects(&effects, machine, env);
                log_mode_change(machine, kind, before);
            }
            Msg::MuteCommand(kind, on, reply) if owned => conn.mute_default(kind, on, reply),
            Msg::MuteCommand(_, _, Some(reply)) => reply.answer(None),
            Msg::MuteCommand(kind, Some(on), None) => conn.mute_plain(kind, on),
            Msg::MuteDefault(g, number, kind, on, name) if g == id && owned => {
                let index = name.as_deref().and_then(|name| machine.default_index(kind, name));
                let before = machine.mode(kind).on;
                let (effects, pressed) = match on { Some(on) => (machine.set(kind, on, index), None), None => machine.press(kind, index) };
                conn.mute_effects(&effects, machine, env);
                log_mode_change(machine, kind, before);
                if let Some(reply) = conn.asked.remove(&number) { reply.answer(pressed); }
            }
            Msg::Part(g, p) if g == id => {
                round.add(p);
                if let Some(mut state) = round.take() {
                    state.devices = *devices;
                    state.connection = id;
                    out.publish(state);
                    served = true;
                    if sched.done() {
                        conn.query();
                    }
                }
            }
            _ => {}
        }
    }
}
fn log_mode_change(machine: &Machine, kind: Kind, before: bool) {
    let mode = machine.mode(kind);
    if mode.on != before { log::info("mute-mode", &[("kind", kind.name()), ("on", if mode.on { "true" } else { "false" }), ("devices", &mode.muted_by_mode.len().to_string())]); }
}

// ---------------------------------------------------------------------------------------------------------------------
// waiting for the server's socket
// ---------------------------------------------------------------------------------------------------------------------

/// An inotify watch on the nearest existing directory above the server's socket, filtered to the name that leads to it.
struct Watcher {
    ino: OwnedFd,
    name: std::ffi::OsString,
}

impl Watcher {
    fn new(socket: &Path) -> io::Result<Watcher> {
        let mut dir = socket.parent().map(Path::to_path_buf).unwrap_or_default();
        while !dir.is_dir() {
            if !dir.pop() {
                return Err(io::Error::new(io::ErrorKind::NotFound, "no directory above the socket"));
            }
        }
        let name = socket.strip_prefix(&dir).ok().and_then(|rest| rest.components().next()).map(|c| c.as_os_str().to_os_string()).unwrap_or_default();
        let ino = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
        let seen = inotify::WatchFlags::CREATE | inotify::WatchFlags::MOVED_TO | inotify::WatchFlags::DELETE_SELF | inotify::WatchFlags::MOVE_SELF;
        inotify::add_watch(&ino, &dir, seen)?;
        Ok(Watcher { ino, name })
    }

    /// Sleep until the socket (or the directory leading to it) is created or the watched directory itself is removed or moved away
    /// (`true`: look again), the handle is dropped or `limit` has passed. A watch is of one directory and not of its path: once that
    /// directory is gone nothing made at the path is seen by it, and the next look needs a new `Watcher`. Other names created in the
    /// directory do not extend the limit.
    fn wait(&self, wake: &OwnedFd, limit: Option<Duration>) -> bool {
        let until = limit.map(|d| Instant::now() + d);
        loop {
            let left = until.map(|t| t.saturating_duration_since(Instant::now()));
            if left.is_some_and(|d| d.is_zero()) {
                return false;
            }
            let mut fds = [PollFd::new(&self.ino, PollFlags::IN), PollFd::new(wake, PollFlags::IN)];
            match poll(&mut fds, left.map(timespec).as_ref()) {
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(_) => return false,
            }
            if fds[1].revents().contains(PollFlags::IN) {
                return false;
            }
            let gone = inotify::ReadFlags::IGNORED | inotify::ReadFlags::DELETE_SELF | inotify::ReadFlags::MOVE_SELF;
            let mut hit = false;
            let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
            let mut reader = inotify::Reader::new(&self.ino, &mut buf);
            while let Ok(ev) = reader.next() {
                hit |= ev.events().intersects(gone) || ev.file_name().is_some_and(|n| n.to_bytes() == self.name.as_encoded_bytes());
            }
            if hit {
                return true;
            }
        }
    }
}

fn timespec(d: Duration) -> rustix::time::Timespec {
    rustix::time::Timespec { tv_sec: d.as_secs() as i64, tv_nsec: i64::from(d.subsec_nanos()) }
}

/// Sleep `gap` or until the handle is dropped.
fn sleep(wake: &OwnedFd, gap: Option<Duration>) {
    let timeout = gap.map(timespec);
    loop {
        let mut fds = [PollFd::new(wake, PollFlags::IN)];
        match poll(&mut fds, timeout.as_ref()) {
            Err(rustix::io::Errno::INTR) => continue,
            _ => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(raw: Option<u32>, muted: bool) -> Option<Device> {
        Some(Device { volume: raw, muted })
    }

    #[test]
    fn the_pause_between_attempts_doubles_after_the_quick_ones_up_to_the_limit() {
        assert!((1..=SETTLE_TRIES).all(|n| retry_gap(n) == SETTLE_GAP));
        assert_eq!(retry_gap(SETTLE_TRIES + 1), SETTLE_GAP * 2);
        assert_eq!(retry_gap(SETTLE_TRIES + 2), SETTLE_GAP * 4);
        assert_eq!(retry_gap(SETTLE_TRIES + 7), RETRY_MAX);
        assert_eq!(retry_gap(u32::MAX), RETRY_MAX);
    }

    // parity: G1-099 (`pactl`'s percent of the first channel: 42575 -> 65, 98250 -> 150; weird -> 0)
    #[test]
    fn percent_is_pulses_rounding_of_the_raw_volume() {
        for (raw, want) in [(0, 0), (42575, 65), (52400, 80), (98250, 150), (26200, 40), (65536, 100), (32768, 50), (32767, 50), (327, 0), (328, 1), (19650, 30)] {
            assert_eq!(percent_of(raw), want, "{raw}");
        }
        assert_eq!(percent(None), 0);
        assert_eq!(percent(dev(None, false)), 0, "a device without channels prints no %");
    }

    // parity: G1-100 (the dict: available = sink answered; failed answers are 0 / not muted / not recording)
    #[test]
    fn the_state_is_the_dict_of_render() {
        let all = Replies { sink: dev(Some(42575), false), source: dev(Some(52400), true), recording: Recording::Yes };
        assert_eq!(state_of(&all), AudioState { available: true, source_available: true, volume: 65, muted: false, mic: 80, mic_muted: true, recording: Recording::Yes, devices: 0, connection: 0 });
        let none = Replies { sink: None, source: None, recording: Recording::Unknown };
        assert_eq!(state_of(&none), AudioState::unavailable());
        let sources_broken = Replies { sink: dev(Some(36025), false), source: None, recording: Recording::No };
        assert_eq!(state_of(&sources_broken), AudioState { available: true, source_available: false, volume: 55, muted: false, mic: 0, mic_muted: false, recording: Recording::No, devices: 0, connection: 0 });
        let muted_sink_gone = Replies { sink: None, source: dev(Some(1), true), recording: Recording::No };
        let s = state_of(&muted_sink_gone);
        assert!(!s.available && !s.muted && s.mic_muted, "{s:?}");
    }

    #[test]
    fn source_availability_follows_its_own_query() {
        let source = dev(Some(0), false);
        assert!(state_of(&Replies { sink: None, source, recording: Recording::No }).source_available);
        assert!(!state_of(&Replies { sink: dev(Some(0), false), source: None, recording: Recording::No }).source_available);
    }

    // B4: a failed source-output query is "unknown", never "not recording"
    #[test]
    fn a_failed_recording_query_is_unknown_not_idle() {
        let failed = Replies { sink: dev(Some(36025), false), source: dev(Some(52400), false), recording: Recording::Unknown };
        assert_eq!(state_of(&failed).recording, Recording::Unknown);
        assert_ne!(state_of(&failed), state_of(&Replies { recording: Recording::No, ..failed }));
        let mut round = Round::default();
        round.add(Part::Sink(failed.sink));
        round.add(Part::Source(failed.source));
        round.add(Part::Outputs(Recording::Unknown));
        assert_eq!(round.take().map(|s| s.recording), Some(Recording::Unknown));
        assert_eq!(Recording::known(false), Recording::No);
        assert_eq!(Recording::known(true), Recording::Yes);
        assert_eq!(AudioState::unavailable().recording, Recording::Unknown, "no server: the panel cannot know either");
    }

    // parity: G1-092 G1-095 G1-096 G1-108 (batching: one timer armed by the first event; refresh one at a time, one queued)
    #[test]
    fn the_scheduler_is_batch_running_pending() {
        let t0 = Instant::now();
        let mut s = Scheduler::default();
        assert_eq!(s.deadline(), None);
        s.on_event(t0);
        assert_eq!(s.deadline(), Some(t0 + BATCH));
        s.on_event(t0 + Duration::from_millis(100));
        assert_eq!(s.deadline(), Some(t0 + BATCH), "a second event while armed arms nothing");
        assert!(!s.on_timer(t0 + Duration::from_millis(149)), "not due");
        assert!(s.on_timer(t0 + BATCH), "flush: batch = 0, refresh()");
        assert_eq!(s.deadline(), None);
        // another burst while the queries still run: queued once
        s.on_event(t0 + Duration::from_millis(200));
        assert!(!s.on_timer(t0 + Duration::from_millis(350)), "running: pending = True");
        s.on_event(t0 + Duration::from_millis(360));
        assert!(!s.on_timer(t0 + Duration::from_millis(510)), "still one queued");
        assert!(s.done(), "finished(): the queued refresh starts");
        assert!(!s.done(), "...and only one");
        assert!(!s.done());
    }

    fn lines(text: &str) -> Vec<&str> {
        text.split_inclusive('\n').filter(|l| l.ends_with('\n')).collect()
    }

    /// The facility of a `pactl subscribe` line: `Event 'change' on sink #5` -> `sink`.
    fn facility(line: &str) -> Option<&str> {
        line.split(" on ").nth(1)?.split([' ', '\n']).next()
    }

    // parity: G1-091 G1-092 G1-095 (the fixture's `AudioEvents.on_read/sequence`: which lines arm the 150 ms timer, replayed with typed events)
    #[test]
    fn the_on_read_fixture_arms_the_timer_on_the_same_events() {
        let fixture: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/audio.json")).expect("fixture")).expect("json");
        let case = fixture["cases"].as_array().expect("cases").iter().find(|c| c["name"] == "AudioEvents.on_read/sequence").expect("case");
        let t0 = Instant::now();
        let mut now = t0;
        let mut s = Scheduler::default();
        let mut buffer = String::new();
        let mut refreshes = 0;
        for (input, want) in case["input"]["steps"].as_array().expect("steps").iter().zip(case["expected"]["steps"].as_array().expect("expected")) {
            let name = input[0].as_str().expect("name");
            let data = input[1].as_str();
            match data {
                Some("FLUSH") => {
                    now += BATCH;
                    if s.on_timer(now) {
                        refreshes += 1;
                        s.done();
                    }
                }
                Some(text) if !text.is_empty() => {
                    buffer.push_str(text);
                    let complete: Vec<String> = lines(&buffer).iter().map(|l| l.to_string()).collect();
                    let keep = buffer.rfind('\n').map_or(0, |i| i + 1);
                    buffer = buffer[keep..].to_string();
                    // `Facility` of the typed event of the native subscription
                    for l in &complete {
                        if matches!(facility(l), Some("sink" | "source" | "source-output" | "server")) {
                            s.on_event(now);
                        }
                    }
                }
                _ => {}
            }
            if name != "eof" && !name.starts_with("data-with-HUP") {
                assert_eq!(s.deadline().is_some(), want["batch_armed"].as_bool().expect("armed"), "{name}");
            }
        }
        assert_eq!(refreshes, 5, "five FLUSH steps -> five refreshes");
    }

    // parity: G1-097 (server address -> socket file to watch)
    #[test]
    fn the_socket_path_follows_libpulses_choice() {
        let env = |pairs: &'static [(&'static str, &'static str)]| move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string());
        assert_eq!(socket_path(None, env(&[("XDG_RUNTIME_DIR", "/run/user/1000")])), Some("/run/user/1000/pulse/native".into()));
        assert_eq!(socket_path(None, env(&[("XDG_RUNTIME_DIR", "/run/user/1000"), ("PULSE_RUNTIME_PATH", "/x/p")])), Some("/x/p/native".into()));
        assert_eq!(socket_path(None, env(&[("PULSE_SERVER", "unix:/a/b"), ("XDG_RUNTIME_DIR", "/r")])), Some("/a/b".into()));
        assert_eq!(socket_path(None, env(&[("PULSE_SERVER", "/a/b unix:/c")])), Some("/a/b".into()));
        assert_eq!(socket_path(Some("unix:/t/native"), env(&[("PULSE_SERVER", "unix:/a/b")])), Some("/t/native".into()), "the explicit one wins");
        assert_eq!(socket_path(None, env(&[("PULSE_SERVER", "tcp:host")])), None, "nothing to watch");
        assert_eq!(socket_path(None, env(&[])), None);
    }

    /// `act` while `w` waits without a limit on a thread of its own: what the wait came back with, `None` when it did not come back.
    fn ended_by(w: Watcher, act: impl FnOnce()) -> Option<bool> {
        let wake = Arc::new(eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).expect("eventfd"));
        let (tx, rx) = mpsc::channel();
        let theirs = Arc::clone(&wake);
        let sleeper = std::thread::spawn(move || {
            let _ = tx.send(w.wait(&theirs, None));
        });
        act();
        let got = rx.recv_timeout(Duration::from_secs(5)).ok();
        if got.is_none() {
            let _ = rustix::io::write(&*wake, &1u64.to_ne_bytes());
        }
        sleeper.join().expect("the waiting thread");
        got
    }

    // A-8: the kernel ends the watch of a directory that is removed, and the watch of one that is moved away stays with the moved one
    #[test]
    fn the_wait_ends_when_the_watched_directory_itself_goes_away() {
        let base = std::env::temp_dir().join(format!("skp-w-{}", std::process::id()));
        let (dir, away) = (base.join("pulse"), base.join("away"));
        let socket = dir.join("native");
        let watch = || Watcher::new(&socket).expect("a watch");
        std::fs::create_dir_all(&dir).expect("the directory");
        let removed = ended_by(watch(), || std::fs::remove_dir(&dir).expect("rmdir"));
        let made = ended_by(watch(), || std::fs::create_dir(&dir).expect("mkdir"));
        let moved = ended_by(watch(), || std::fs::rename(&dir, &away).expect("rename"));
        std::fs::remove_dir_all(&base).expect("the temp directory");
        assert_eq!(made, Some(true), "without the directory its parent is watched, and the new directory ends the wait");
        assert_eq!(removed, Some(true), "the directory is removed: look again");
        assert_eq!(moved, Some(true), "the directory is moved away: look again");
    }
}
