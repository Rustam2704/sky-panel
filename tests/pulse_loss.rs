//! Step 2.2d, negative scenario `pulse-loss` (plan §5 item 5) at integration level: the worker of `data::pulse` against a PRIVATE
//! PipeWire + pipewire-pulse (own `XDG_RUNTIME_DIR` under /tmp, no D-Bus, no session manager, no devices: the live sound server is
//! never touched; `pactl` is used only as the oracle and to drive the private server).
//!
//! Without WirePlumber the private server has no default sink, so the worker is pointed at a null sink by NAME (`t1`, source
//! `t1.monitor`) through `Config`; the aliases `@DEFAULT_SINK@` / `@DEFAULT_SOURCE@` of the original are exercised against the live
//! server by the ignored test `live_server_equals_pactl` (read-only).
//!
//! Covered: the state of a real server equals `pactl`'s (volume percent of the first channel, mute, a client's recording stream
//! against a module stream); events arrive batched; the server stopped (SIGTERM and SIGKILL with a stale socket) shows "unavailable",
//! and its restart is found again by itself (inotify on the socket directory, no restart of the worker); a server that does not exist
//! yet when the panel starts (even its directory) is picked up when it appears. Skipped when `pipewire`, `pipewire-pulse` or `pactl` is
//! missing.
//!
//! What goes by the clock here. Every `expect(&rx, …, secs, …)`, like every `recv_timeout` whose answer is required, is a guard
//! against a hang and not a wait for time: the wait ends with what comes through the channel.
//! `Stack::wait_until` looks again and again until a guard runs out and is used only for what the panel's worker does not tell
//! (PipeWire's socket file, `pactl`'s answers, the count of the scripted listener), never for the worker's states, which come through
//! the channel. `nothing_for` is a pause, since «nothing comes» has no event. Two asserts are bounds on time by their nature: a stop
//! is under `STOP_BOUND` because it does not wait for the pause between attempts, and the last test ends with a lower bound
//! (`SETTLE_GAP * SETTLE_TRIES` at the least up to the last connection), which a slow machine cannot fail.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use sky_panel::data::mute::Kind;
use sky_panel::data::pulse::{self, AudioState, Config, Handle, MuteControl, Recording};

/// A guard against a hang, never the thing waited for.
const HANG_GUARD: Duration = Duration::from_secs(5);

/// The longest a stop of the worker may take while it sleeps between two attempts: 1.25 s. The test stops it after more than
/// `SETTLE_TRIES + 5` attempts, so the pause in force is at least `retry_gap(SETTLE_TRIES + 6)` = 50 ms × 2⁶ = 3.2 s: a stop that
/// waited for the pause takes about 3 s, one that woke the worker takes milliseconds.
const STOP_BOUND: Duration = pulse::RETRY_MAX.checked_div(4).expect("a quarter");

static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn have(tool: &str) -> bool {
    Command::new(tool).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

struct Stack {
    dir: PathBuf,
    pipewire: Option<Child>,
    pulse: Option<Child>,
    recorder: Option<Child>,
}

impl Stack {
    fn new() -> Option<Stack> {
        if !(have("pipewire") && have("pipewire-pulse") && have("pactl") && have("parecord")) {
            eprintln!("skipped: pipewire / pipewire-pulse / pactl / parecord not available");
            return None;
        }
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // a unix socket path is limited to 108 bytes: a short directory
        let dir = PathBuf::from(format!("/tmp/skp-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700)).expect("mode");
        Some(Stack { dir, pipewire: None, pulse: None, recorder: None })
    }

    fn command(&self, program: &str) -> Command {
        let d = &self.dir;
        let mut c = Command::new(program);
        c.env("XDG_RUNTIME_DIR", d)
            .env("PIPEWIRE_RUNTIME_DIR", d)
            .env("HOME", d)
            .env("XDG_CONFIG_HOME", d.join("cfg"))
            .env("XDG_STATE_HOME", d.join("state"))
            .env("XDG_CACHE_HOME", d.join("cache"))
            .env("XDG_DATA_HOME", d.join("data"))
            .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
            .env("PULSE_SERVER", self.server())
            // PipeWire writes to the user's journal past stdout and stderr: here it writes to a file of the test
            .env("PIPEWIRE_LOG_SYSTEMD", "false")
            .env("PIPEWIRE_LOG", d.join("pipewire.log"))
            .env_remove("PIPEWIRE_REMOTE")
            .env_remove("PULSE_RUNTIME_PATH")
            .env_remove("WAYLAND_DISPLAY")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        c
    }

    fn socket(&self) -> PathBuf {
        self.dir.join("pulse/native")
    }

    fn server(&self) -> String {
        format!("unix:{}", self.socket().display())
    }

    fn config(&self) -> Config {
        Config {
            server: Some(self.server()),
            sink: "t1".into(),
            source: "t1.monitor".into(),
            env: vec![("XDG_RUNTIME_DIR".into(), self.dir.display().to_string())],
        }
    }

    /// The panel answers for mute: its state file is there (nothing of the session is read or written for it).
    fn owned_config(&self) -> Config {
        let state = self.dir.join("panel-state");
        std::fs::create_dir_all(state.join("sky-panel")).expect("state");
        std::fs::write(state.join("sky-panel/mute"), r#"{"output":{"on":false,"muted":[]},"microphone":{"on":false,"muted":[]}}"#).expect("state");
        let mut cfg = self.config();
        cfg.env.push(("HOME".into(), self.dir.display().to_string()));
        cfg.env.push(("XDG_STATE_HOME".into(), state.display().to_string()));
        cfg
    }

    fn wait_until(what: &str, mut ok: impl FnMut() -> bool) {
        let t = Instant::now();
        while !ok() {
            assert!(t.elapsed() < Duration::from_secs(10), "timeout: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// pipewire, then pipewire-pulse, then the null sink `t1`.
    fn start(&mut self) {
        self.pipewire = Some(self.command("pipewire").spawn().expect("pipewire"));
        Stack::wait_until("pipewire socket", || self.dir.join("pipewire-0").exists());
        self.start_pulse();
    }

    fn start_pulse(&mut self) {
        self.pulse = Some(self.command("pipewire-pulse").spawn().expect("pipewire-pulse"));
        Stack::wait_until("pactl info", || self.command("pactl").arg("info").status().is_ok_and(|s| s.success()));
        self.load_sink();
    }

    fn load_sink(&self) {
        let ok = self.command("pactl").args(["load-module", "module-null-sink", "sink_name=t1", "channels=2"]).status().expect("pactl").success();
        assert!(ok, "null sink");
    }

    fn pactl_out(&self, args: &[&str]) -> String {
        let out = self.command("pactl").args(args).env("LC_ALL", "C").stdout(Stdio::piped()).output().expect("pactl");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn pactl(&self, args: &[&str]) {
        assert!(self.command("pactl").args(args).status().expect("pactl").success(), "pactl {args:?}");
    }

    /// `pactl`'s own answer: the first `NN%` of `get-sink-volume`, and `Mute: yes`.
    fn oracle_sink(&self) -> (u32, bool) {
        (first_percent(&self.pactl_out(&["get-sink-volume", "t1"])), self.pactl_out(&["get-sink-mute", "t1"]).contains("yes"))
    }

    fn stop_pulse(&mut self, kill: bool) {
        if let Some(mut c) = self.pulse.take() {
            if kill {
                let _ = c.kill();
            } else {
                let _ = Command::new("kill").arg("-TERM").arg(c.id().to_string()).status();
            }
            let _ = c.wait();
        }
    }

    /// The server hangs: its connections stay, nothing is answered any more.
    fn freeze_pulse(&self) {
        let pid = self.pulse.as_ref().expect("running").id().to_string();
        assert!(Command::new("kill").args(["-STOP", &pid]).status().expect("kill").success());
    }

    /// ...and works again.
    fn thaw_pulse(&self) {
        let pid = self.pulse.as_ref().expect("running").id().to_string();
        assert!(Command::new("kill").args(["-CONT", &pid]).status().expect("kill").success());
    }

    fn stop_pipewire(&mut self) {
        if let Some(mut c) = self.pipewire.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn record(&mut self) {
        self.recorder = Some(self.command("parecord").args(["--device=t1.monitor", "--raw", "/dev/null"]).spawn().expect("parecord"));
    }

    fn stop_recording(&mut self) {
        if let Some(mut c) = self.recorder.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        self.stop_recording();
        self.stop_pulse(true);
        self.stop_pipewire();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn first_percent(text: &str) -> u32 {
    let end = text.find('%').expect("a percent");
    text[..end].rsplit(|c: char| !c.is_ascii_digit()).next().expect("digits").parse().expect("number")
}

fn worker(cfg: Config) -> (Handle, Receiver<AudioState>) {
    let (tx, rx) = mpsc::channel();
    let h = pulse::spawn(cfg, Box::new(move |s| {
        let _ = tx.send(s);
    }))
    .expect("spawn");
    (h, rx)
}

/// Press a mute key; the channel gets whether nothing took the press.
fn press(mute: &MuteControl, kind: Kind) -> Receiver<bool> {
    let (tx, done) = mpsc::channel();
    mute.press(kind, Box::new(move |pressed| {
        let _ = tx.send(pressed.is_none());
    }));
    done
}

/// What the worker says of «the panel answers for mute»; returns when it has said yes.
fn answers_for_mute(mute: &MuteControl) -> Receiver<bool> {
    let (tx, said) = mpsc::channel();
    mute.subscribe(Box::new(move |on| {
        let _ = tx.send(on);
    }));
    while !said.recv_timeout(HANG_GUARD).expect("the worker answers for mute") {}
    said
}

/// The first state that satisfies `pred` within `secs`; states that do not are skipped (and returned in `seen`).
fn expect(rx: &Receiver<AudioState>, what: &str, secs: u64, mut pred: impl FnMut(&AudioState) -> bool) -> AudioState {
    let t = Instant::now();
    let mut seen = Vec::new();
    loop {
        let left = Duration::from_secs(secs).saturating_sub(t.elapsed());
        match rx.recv_timeout(left) {
            Ok(s) if pred(&s) => return s,
            Ok(s) => seen.push(s),
            Err(_) => panic!("timeout ({what}); states seen: {seen:?}"),
        }
    }
}

/// No state for `ms`. «Nothing comes» has no event, so this is a pause by the clock. It cannot fail on a sound program, provided the
/// caller has first waited for the LAST state of its step (each call says which that is); it can miss a fault that shows after `ms`.
fn nothing_for(rx: &Receiver<AudioState>, ms: u64, what: &str) {
    if let Ok(s) = rx.recv_timeout(Duration::from_millis(ms)) {
        panic!("{what}: unexpected state {s:?}");
    }
}

// parity: G1-085..G1-100 D2-208 (M4: the state of a real server = pactl's answers; events are batched; a recording is a client stream)
#[test]
fn the_state_of_a_real_server_equals_pactls() {
    let Some(mut st) = Stack::new() else { return };
    st.start();
    st.pactl(&["set-sink-volume", "t1", "42%"]);
    let (_h, rx) = worker(st.config());
    let s = expect(&rx, "first state", 10, |s| s.available);
    let (pct, muted) = st.oracle_sink();
    assert_eq!((s.volume, s.muted), (pct, muted));
    assert_eq!(s.volume, 42);
    assert_eq!(s.mic, first_percent(&st.pactl_out(&["get-source-volume", "t1.monitor"])), "the source's volume is the one pactl prints");
    assert!(s.recording == Recording::No && !s.mic_muted);

    // an event: volume (the 150 ms batch), then the mute flag, then values pactl rounds the same way
    for v in ["70%", "0%", "33%", "100%", "150%"] {
        st.pactl(&["set-sink-volume", "t1", v]);
        let want = first_percent(&st.pactl_out(&["get-sink-volume", "t1"]));
        let s = expect(&rx, v, 3, |s| s.volume == want);
        assert_eq!(s.volume, want, "{v}: native percent = pactl percent");
    }
    st.pactl(&["set-sink-mute", "t1", "1"]);
    expect(&rx, "muted", 3, |s| s.muted);
    st.pactl(&["set-sink-mute", "t1", "0"]);
    expect(&rx, "unmuted", 3, |s| !s.muted);
    st.pactl(&["set-source-mute", "t1.monitor", "1"]);
    let s = expect(&rx, "mic muted", 3, |s| s.mic_muted);
    assert_eq!(s.recording, Recording::No);

    // a client's stream on the source = recording (the original's `list source-outputs short`, client != "-")
    st.record();
    expect(&rx, "recording", 5, |s| s.recording == Recording::Yes);
    st.stop_recording();
    expect(&rx, "recording ended", 5, |s| s.recording == Recording::No);
    // the last state of the step is the one waited for above: the stream is gone, and nothing else has been touched since
    nothing_for(&rx, 400, "idle: no event, no state");
}

// parity: G1-085 G1-096 G1-098 (a burst is one refresh: the last value shows, in far fewer states than events)
#[test]
fn a_burst_of_changes_is_batched() {
    let Some(mut st) = Stack::new() else { return };
    st.start();
    let (_h, rx) = worker(st.config());
    expect(&rx, "first state", 10, |s| s.available);
    for i in 1..=8 {
        st.pactl(&["set-sink-volume", "t1", &format!("{}%", 10 * i)]);
    }
    let mut states = Vec::new();
    let last = expect(&rx, "final volume", 3, |s| {
        states.push(*s);
        s.volume == 80
    });
    assert_eq!(last.volume, 80);
    assert!(states.len() <= 8, "never more states than changes: {states:?}");
}

// parity: G1-093 G1-088 G1-089 SL (M4 negative scenario: the sound server stopped -> unavailable; restarted -> found again, no restart of the item)
#[test]
fn a_stopped_and_restarted_server_is_recovered_without_restarting_the_worker() {
    let Some(mut st) = Stack::new() else { return };
    st.start();
    st.pactl(&["set-sink-volume", "t1", "55%"]);
    let (_h, rx) = worker(st.config());
    expect(&rx, "first state", 10, |s| s.available && s.volume == 55);

    // the server goes away cleanly (SIGTERM: the socket file is removed)
    st.stop_pulse(false);
    let down = expect(&rx, "unavailable after SIGTERM", 5, |s| !s.available);
    assert_eq!(down, AudioState::unavailable());
    // the last state of the step is `down`: the whole of `unavailable()`, after which a server that is gone changes nothing
    nothing_for(&rx, 300, "nothing more while it is down (no polling, no flapping)");

    // it comes back (new process, new socket, no sink yet): the connection is made by itself; the sink appears -> events -> available
    st.start_pulse();
    // the worker may find the new server before pactl has set the volume (first state 100): wait for the state asked for
    st.pactl(&["set-sink-volume", "t1", "30%"]);
    expect(&rx, "available again at 30", 10, |s| s.available && s.volume == 30);

    // and once more with the whole of PipeWire (core socket and pulse) killed
    st.stop_pulse(true);
    st.stop_pipewire();
    expect(&rx, "unavailable after SIGKILL of both", 5, |s| !s.available);
    st.start();
    st.pactl(&["set-sink-volume", "t1", "20%"]);
    expect(&rx, "available after the full restart at 20", 10, |s| s.available && s.volume == 20);
}

// parity: G1-088 (a SIGKILLed server leaves a stale socket file: connecting is refused; the restart's new socket still wakes the worker)
#[test]
fn a_killed_server_with_a_stale_socket_is_recovered() {
    let Some(mut st) = Stack::new() else { return };
    st.start();
    let (_h, rx) = worker(st.config());
    expect(&rx, "first state", 10, |s| s.available);
    st.stop_pulse(true);
    expect(&rx, "unavailable", 5, |s| !s.available);
    assert!(st.socket().exists(), "SIGKILL leaves the socket file behind: the stale case");
    st.start_pulse();
    st.pactl(&["set-sink-volume", "t1", "64%"]);
    expect(&rx, "available again at 64", 10, |s| s.available && s.volume == 64);
}

// parity: G1-086 G1-088 (the panel starts before the server exists, even its directory: unavailable first, then found)
#[test]
fn a_server_that_starts_after_the_panel_is_picked_up() {
    let Some(mut st) = Stack::new() else { return };
    let (_h, rx) = worker(st.config());
    let first = expect(&rx, "unavailable at start", 5, |_| true);
    assert_eq!(first, AudioState::unavailable());
    // the last state of the step is `first`, `unavailable()`: there is no server yet to say anything else
    nothing_for(&rx, 300, "waiting");
    st.start();
    st.pactl(&["set-sink-volume", "t1", "77%"]);
    let up = expect(&rx, "available", 10, |s| s.available);
    assert_eq!(up.volume, 77);
}

/// The menu's mute button works also while plasma-pa keeps the mute mode (the panel's own state could not be taken over).
#[test]
fn the_menus_button_mutes_without_the_panels_mute_mode() {
    let Some(mut st) = Stack::new() else { return };
    st.start();
    let (h, rx) = worker(st.config());
    expect(&rx, "first state", 10, |s| s.available && !s.muted);
    let mute = h.mute();
    assert_eq!(press(&mute, Kind::Output).try_recv(), Ok(true), "the key is plasma-pa's then");
    mute.set(Kind::Output, true);
    expect(&rx, "muted by the button", 5, |s| s.muted);
    assert!(st.oracle_sink().1);
    mute.set(Kind::Microphone, true);
    expect(&rx, "microphone muted by the button", 5, |s| s.mic_muted);
    mute.set(Kind::Output, false);
    expect(&rx, "unmuted by the button", 5, |s| !s.muted);
}

/// A server that hangs and then dies with questions on their way: the press returns while the server is silent (its caller hears
/// every shortcut of the panel), the outcome comes with the end of the connection, no request on the dead connection ends the
/// worker, and the next server is found.
#[test]
fn a_mute_key_pressed_on_a_dying_server_is_let_go() {
    let Some(mut st) = Stack::new() else { return };
    st.start();
    let (h, rx) = worker(st.owned_config());
    // a normal end would hand the state back to plasma-pa over the session bus: this worker ends with the test's process
    let h = std::mem::ManuallyDrop::new(h);
    expect(&rx, "first state", 10, |s| s.available);
    st.freeze_pulse();
    let (mute, (tx, returned)) = (h.mute(), mpsc::channel());
    std::thread::spawn(move || {
        let _ = tx.send(press(&mute, Kind::Output));
    });
    let done = returned.recv_timeout(HANG_GUARD).expect("the press waits for nobody");
    // the server was stopped before the press: no answer can exist
    assert_eq!(done.try_recv(), Err(TryRecvError::Empty), "asked: the panel answers for mute here");
    let mute = h.mute();
    for i in 0..3000 {
        mute.set(Kind::Microphone, i % 2 == 0);
    }
    st.stop_pulse(true);
    assert_eq!(done.recv_timeout(HANG_GUARD), Ok(true), "the end of the connection is the outcome");
    expect(&rx, "unavailable", 5, |s| !s.available);
    assert_eq!(press(&h.mute(), Kind::Output).try_recv(), Ok(true), "no server: answered at once");
    st.start_pulse();
    expect(&rx, "the worker lives and finds the next server", 10, |s| s.available);
}

/// The sound server restarts: the panel goes on answering for mute, so the keys stay where they are (each change of that answer is a
/// score of calls to the shortcut service). A press while there is no server is answered at once, one after its return is asked.
#[test]
fn a_restarted_server_does_not_change_who_answers_for_mute() {
    let Some(mut st) = Stack::new() else { return };
    st.start();
    let (h, rx) = worker(st.owned_config());
    // a normal end would hand the state back to plasma-pa over the session bus: this worker ends with the test's process
    let h = std::mem::ManuallyDrop::new(h);
    let mute = h.mute();
    let said = answers_for_mute(&mute);
    expect(&rx, "first state", 10, |s| s.available);
    st.stop_pulse(true);
    expect(&rx, "unavailable", 5, |s| !s.available);
    assert_eq!(press(&mute, Kind::Output).try_recv(), Ok(true), "no connection: answered at once");
    st.start_pulse();
    expect(&rx, "available again", 10, |s| s.available);
    assert_eq!(said.try_iter().collect::<Vec<_>>(), Vec::<bool>::new(), "the restart changed who answers for mute");
    // the new connection takes presses: the server is stopped before this one, so no answer to it can exist
    st.freeze_pulse();
    let done = press(&mute, Kind::Output);
    assert_eq!(done.try_recv(), Err(TryRecvError::Empty), "asked over the new connection");
    st.stop_pulse(true);
    assert_eq!(done.recv_timeout(HANG_GUARD), Ok(true));
}

/// A server without a single device: there is no default one, the press is answered «not taken», and the connection stays.
#[test]
fn a_mute_key_pressed_on_a_server_without_devices_is_answered() {
    let Some(mut st) = Stack::new() else { return };
    st.start();
    st.pactl(&["unload-module", "module-null-sink"]);
    // the stock configuration's own: it puts up a sink of its own while there is no other. A server whose configuration never loaded
    // it may refuse to unload it, and that is no failure of this step
    if !st.command("pactl").args(["unload-module", "module-always-sink"]).status().expect("pactl").success() {
        let loaded = st.pactl_out(&["list", "short", "modules"]);
        assert!(!loaded.contains("module-always-sink"), "module-always-sink is loaded and was not unloaded: {loaded}");
    }
    Stack::wait_until("no devices", || ["sinks", "sources"].iter().all(|what| st.pactl_out(&["list", "short", what]).trim().is_empty()));
    let (h, rx) = worker(st.owned_config());
    // a normal end would hand the state back to plasma-pa over the session bus: this worker ends with the test's process
    let h = std::mem::ManuallyDrop::new(h);
    let first = expect(&rx, "first state", 10, |s| s.connection != 0);
    let mute = h.mute();
    answers_for_mute(&mute);
    for kind in [Kind::Output, Kind::Microphone] {
        assert_eq!(press(&mute, kind).recv_timeout(HANG_GUARD), Ok(true), "{kind:?}: no default device");
    }
    // the answers were the questions' own and not the end of the connection: the next state comes over the same one
    st.load_sink();
    expect(&rx, "a device", 10, |s| {
        assert_eq!(s.connection, first.connection, "the connection was lost");
        s.available
    });
}

/// A server that hangs and does not die: the library gives the question up, the press is answered «not taken», and the connection
/// stays. The test takes the library's reply timeout, about 30 s: nothing else makes the library fail one question.
#[test]
fn a_question_the_server_never_answers_is_given_up_by_the_library() {
    let Some(mut st) = Stack::new() else { return };
    st.start();
    let (h, rx) = worker(st.owned_config());
    // a normal end would hand the state back to plasma-pa over the session bus: this worker ends with the test's process
    let h = std::mem::ManuallyDrop::new(h);
    let first = expect(&rx, "first state", 10, |s| s.available);
    st.freeze_pulse();
    let asked = Instant::now();
    assert_eq!(press(&h.mute(), Kind::Output).recv_timeout(Duration::from_secs(45)), Ok(true), "the question was not given up");
    // the library's reply timeout is about 30 s: an answer well before it is some other failure, not the question given up
    let waited = asked.elapsed();
    assert!(waited >= Duration::from_secs(20), "answered after {waited:?}: the library did not wait for its reply timeout");
    // the library failed the question and not the connection: the server that works again is heard over the same one
    st.thaw_pulse();
    st.pactl(&["set-sink-volume", "t1", "33%"]);
    expect(&rx, "the volume of the server that works again", 10, |s| {
        assert_eq!(s.connection, first.connection, "the connection was lost");
        s.volume == 33
    });
    st.stop_pulse(true);
}

// the aliases of the original against the LIVE server (read-only queries): `cargo test -- --ignored live_server_equals_pactl`
#[test]
#[ignore = "reads the live sound server"]
fn live_server_equals_pactl() {
    let out = |args: &[&str]| String::from_utf8_lossy(&Command::new("pactl").args(args).env("LC_ALL", "C").output().expect("pactl").stdout).into_owned();
    let cfg = Config::from_env();
    let (_h, rx) = worker(cfg);
    let s = expect(&rx, "live state", 10, |_| true);
    let sink = out(&["get-sink-volume", "@DEFAULT_SINK@"]);
    let want = if sink.contains('%') { first_percent(&sink) } else { 0 };
    assert_eq!(s.available, sink.contains('%'));
    assert_eq!(s.volume, want);
    assert_eq!(s.muted, out(&["get-sink-mute", "@DEFAULT_SINK@"]).contains("yes"));
    let source = out(&["get-source-volume", "@DEFAULT_SOURCE@"]);
    assert_eq!(s.mic, if source.contains('%') { first_percent(&source) } else { 0 });
    assert_eq!(s.mic_muted, out(&["get-source-mute", "@DEFAULT_SOURCE@"]).contains("yes"));
    let outputs = out(&["list", "source-outputs", "short"]);
    let recording = outputs.lines().filter(|l| !l.trim().is_empty()).any(|l| !matches!(l.split('\t').nth(2), None | Some("-")));
    assert_eq!(s.recording, Recording::known(recording));
    println!("live: {s:?}");
}

// a socket that stays while its server refuses (held by socket activation): no file event ever comes, the worker itself asks again
#[test]
fn a_server_that_keeps_closing_is_asked_again() {
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = PathBuf::from(format!("/tmp/skp-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("pulse")).expect("dir");
    let socket = dir.join("pulse/native");
    let listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind");
    let count = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let seen = std::sync::Arc::clone(&count);
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(connection);
        }
    });
    let (h, rx) = worker(Config {
        server: Some(format!("unix:{}", socket.display())),
        sink: "t1".into(),
        source: "t1.monitor".into(),
        env: vec![("XDG_RUNTIME_DIR".into(), dir.display().to_string())],
    });
    expect(&rx, "unavailable", 5, |s| !s.available);
    // past the quick attempts and into the growing pauses
    Stack::wait_until("repeated attempts", || count.load(std::sync::atomic::Ordering::SeqCst) > pulse::SETTLE_TRIES + 5);
    let stopping = Instant::now();
    h.stop();
    assert!(stopping.elapsed() < STOP_BOUND, "stop waited for the pause: {:?}", stopping.elapsed());
    let _ = std::fs::remove_dir_all(&dir);
}

/// One request of a client of the native protocol, read whole: its command and its tag. A packet is five big-endian numbers, the
/// length of the payload first, and the payload, tagged values of which the first two are numbers (`L`): the command and the tag.
fn request(client: &mut std::os::unix::net::UnixStream) -> (u32, u32) {
    use std::io::Read;
    let mut head = [0u8; 20];
    client.read_exact(&mut head).expect("the head of a request");
    let number = |bytes: &[u8]| u32::from_be_bytes(bytes.try_into().expect("four bytes"));
    let mut body = vec![0u8; number(&head[..4]) as usize];
    client.read_exact(&mut body).expect("the body of a request");
    assert_eq!((body[0], body[5]), (b'L', b'L'), "a request begins with two numbers");
    (number(&body[1..5]), number(&body[6..10]))
}

/// The server's answer to the request with this tag: one number.
fn reply(client: &mut std::os::unix::net::UnixStream, tag: u32, value: u32) {
    use std::io::Write;
    const REPLY: u32 = 2;
    let mut packet: Vec<u8> = [15, u32::MAX, 0, 0, 0].into_iter().flat_map(u32::to_be_bytes).collect();
    for number in [REPLY, tag, value] {
        packet.push(b'L');
        packet.extend(number.to_be_bytes());
    }
    client.write_all(&packet).expect("a reply");
}

// A-4: a connection that is taken in and dropped before it has answered anything is a failed attempt like any other: the next one waits
#[test]
fn a_server_that_drops_every_client_it_took_in_is_asked_after_a_pause() {
    const AUTH: u32 = 8;
    const SET_CLIENT_NAME: u32 = 9;
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = PathBuf::from(format!("/tmp/skp-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("pulse")).expect("dir");
    let socket = dir.join("pulse/native");
    let listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind");
    let turns = pulse::SETTLE_TRIES + 2;
    let (tx, dropped) = mpsc::channel();
    std::thread::spawn(move || {
        for _ in 0..turns {
            let (mut client, _) = listener.accept().expect("a client");
            let (command, tag) = request(&mut client);
            assert_eq!(command, AUTH);
            reply(&mut client, tag, 35); // the version of the protocol
            let (command, tag) = request(&mut client);
            assert_eq!(command, SET_CLIENT_NAME);
            reply(&mut client, tag, 0); // the client's number
            // the worker asks only a connection it has seen ready: from here on its end is a loss and not a refusal
            request(&mut client);
            let _ = tx.send(Instant::now());
        }
    });
    let start = Instant::now();
    let (h, rx) = worker(Config {
        server: Some(format!("unix:{}", socket.display())),
        sink: "t1".into(),
        source: "t1.monitor".into(),
        env: vec![("XDG_RUNTIME_DIR".into(), dir.display().to_string())],
    });
    expect(&rx, "unavailable", 5, |s| !s.available);
    let mut last = start;
    for _ in 0..turns {
        last = dropped.recv_timeout(HANG_GUARD).expect("the next connection");
    }
    let took = last.duration_since(start);
    h.stop();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(took >= pulse::SETTLE_GAP * pulse::SETTLE_TRIES, "{turns} connections within {took:?}");
}
