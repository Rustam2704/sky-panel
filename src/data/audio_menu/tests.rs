use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

use super::*;

#[derive(Default)]
struct FakeState {
    calls: Vec<Vec<String>>,
    answers: HashMap<Vec<String>, Result<String, String>>,
    keysound: bool,
    echo: bool,
    writes: Vec<(String, bool)>,
}

#[derive(Default)]
struct FakeBus {
    state: Mutex<FakeState>,
    changed: Condvar,
    startup_gate: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}

impl FakeBus {
    fn answer(&self, argv: &[&str], output: &str) {
        self.state.lock().unwrap().answers.insert(argv.iter().map(|s| (*s).to_string()).collect(), Ok(output.to_string()));
    }

    fn fail(&self, argv: &[&str], error: &str) {
        self.state.lock().unwrap().answers.insert(argv.iter().map(|s| (*s).to_string()).collect(), Err(error.to_string()));
    }

    fn calls(&self) -> Vec<Vec<String>> { self.state.lock().unwrap().calls.clone() }

    fn wait_for(&self, count: usize) {
        let state = self.state.lock().unwrap();
        let (_state, timeout) = self.changed.wait_timeout_while(state, Duration::from_secs(3), |state| state.calls.len() < count).unwrap();
        assert!(!timeout.timed_out(), "only {} calls, wanted {count}", self.calls().len());
    }
}

impl AudioBus for FakeBus {
    fn run(&self, program: &str, args: &[&str]) -> Result<String, String> {
        let argv: Vec<String> = std::iter::once(program).chain(args.iter().copied()).map(str::to_string).collect();
        let mut state = self.state.lock().unwrap();
        state.calls.push(argv.clone());
        let answer = state.answers.get(&argv).cloned().unwrap_or_else(|| Ok(String::new()));
        self.changed.notify_all();
        drop(state);
        if args == ["list", "short", "modules"]
            && let Some((entered, release)) = self.startup_gate.lock().unwrap().take() {
                let _ = entered.send(());
                let _ = release.recv();
            }
        answer
    }

    fn read_keysound(&self) -> Result<bool, String> { Ok(self.state.lock().unwrap().keysound) }
    fn read_echo(&self) -> Result<bool, String> { Ok(self.state.lock().unwrap().echo) }
    fn write_keysound(&self, on: bool) -> Result<(), String> {
        let mut state = self.state.lock().unwrap(); state.keysound = on;
        state.writes.push(("keysound".into(), on)); Ok(())
    }
    fn write_echo(&self, on: bool) -> Result<(), String> {
        let mut state = self.state.lock().unwrap(); state.echo = on;
        state.writes.push(("echo".into(), on)); Ok(())
    }
}

fn argv(lines: &[&[&str]]) -> Vec<Vec<String>> {
    lines.iter().map(|line| line.iter().map(|s| (*s).to_string()).collect()).collect()
}

#[test]
fn parse_devices_fallbacks_and_monitors() {
    let raw = r#"[{"name":"a","description":"Speakers"},{"name":"b","properties":{"device.description":"Card"}},{"name":"c","description":"","properties":{"device.description":""}},{"name":"d.monitor"},{"name":"e","properties":{"device.class":"monitor"}},{"description":"unnamed"}]"#;
    assert_eq!(parse_sinks(raw), vec![
        AudioDevice { name: "a".into(), description: "Speakers".into() },
        AudioDevice { name: "b".into(), description: "Card".into() },
        AudioDevice { name: "c".into(), description: "c".into() },
        AudioDevice { name: "d.monitor".into(), description: "d.monitor".into() },
        AudioDevice { name: "e".into(), description: "e".into() },
    ]);
    assert_eq!(parse_sources(raw).len(), 3);
    assert!(parse_sinks("{").is_empty());
    assert!(parse_sources("null").is_empty());
}

#[test]
fn all_setters_use_the_python_argv_and_switches_write() {
    let bus = Arc::new(FakeBus::default());
    let latest = Arc::new(Mutex::new(AudioMenuSnapshot::default()));
    let mut worker = Worker::new(bus.clone(), latest, Box::new(|| {}));
    worker.command(AudioCommand::SetVolume(160));
    worker.command(AudioCommand::SetMicVolume(73));
    worker.command(AudioCommand::SetVolume(0));
    worker.command(AudioCommand::SetMute(true));
    worker.command(AudioCommand::SetMute(false));
    worker.command(AudioCommand::SetMicMute(true));
    worker.command(AudioCommand::SetMicMute(false));
    worker.command(AudioCommand::SetKeysound(false));
    assert_eq!(bus.calls(), argv(&[
        &["pactl", "set-sink-volume", "@DEFAULT_SINK@", "150%"],
        &["pactl", "get-sink-volume", "@DEFAULT_SINK@"],
        &["pactl", "set-sink-mute", "@DEFAULT_SINK@", "0"],
        &["wpctl", "set-volume", "@DEFAULT_AUDIO_SOURCE@", "73%"],
        &["pactl", "get-source-volume", "@DEFAULT_SOURCE@"],
        &["pactl", "set-source-mute", "@DEFAULT_SOURCE@", "0"],
        &["pactl", "set-sink-volume", "@DEFAULT_SINK@", "0%"],
        &["pactl", "get-sink-volume", "@DEFAULT_SINK@"],
        &["pactl", "set-sink-mute", "@DEFAULT_SINK@", "1"],
        &["pactl", "set-sink-mute", "@DEFAULT_SINK@", "1"],
        &["pactl", "set-sink-mute", "@DEFAULT_SINK@", "0"],
        &["pactl", "set-source-mute", "@DEFAULT_SOURCE@", "1"],
        &["pactl", "set-source-mute", "@DEFAULT_SOURCE@", "0"],
    ]));
    assert_eq!(bus.state.lock().unwrap().writes, vec![("keysound".into(), false)]);
    assert!(!worker.snapshot.keysound);
}

#[test]
fn switching_devices_moves_streams_and_reads_lists_again() {
    let bus = Arc::new(FakeBus::default());
    bus.answer(&["pactl", "list", "short", "sink-inputs"], "3\tapp\n4\tapp\n");
    bus.answer(&["pactl", "list", "short", "source-outputs"], "8\tapp\n");
    bus.answer(&["pactl", "get-default-sink"], "new-sink\n");
    bus.answer(&["pactl", "get-default-source"], "new-source\n");
    let latest = Arc::new(Mutex::new(AudioMenuSnapshot::default()));
    let mut worker = Worker::new(bus.clone(), latest, Box::new(|| {}));
    worker.command(AudioCommand::SetSink("new-sink".into()));
    worker.command(AudioCommand::SetSource("new-source".into()));
    assert_eq!(bus.calls(), argv(&[
        &["pactl", "set-default-sink", "new-sink"],
        &["pactl", "list", "short", "sink-inputs"],
        // to the default, not to the device's name: a stream moved to a name binds its whole program to that device (P199)
        &["pactl", "move-sink-input", "3", "@DEFAULT_SINK@"],
        &["pactl", "move-sink-input", "4", "@DEFAULT_SINK@"],
        &["pactl", "-f", "json", "list", "sinks"],
        &["pactl", "get-default-sink"],
        &["pactl", "-f", "json", "list", "sources"],
        &["pactl", "get-default-source"],
        &["pactl", "set-default-source", "new-source"],
        &["pactl", "list", "short", "source-outputs"],
        &["pactl", "move-source-output", "8", "@DEFAULT_SOURCE@"],
        &["pactl", "-f", "json", "list", "sinks"],
        &["pactl", "get-default-sink"],
        &["pactl", "-f", "json", "list", "sources"],
        &["pactl", "get-default-source"],
    ]));
    assert_eq!(worker.snapshot.default_sink, "new-sink");
    assert_eq!(worker.snapshot.default_source, "new-source");
}

#[test]
fn echo_loads_once_and_unloads_every_module() {
    let bus = Arc::new(FakeBus::default());
    let latest = Arc::new(Mutex::new(AudioMenuSnapshot::default()));
    let mut worker = Worker::new(bus.clone(), latest, Box::new(|| {}));
    worker.command(AudioCommand::SetEcho(true));
    assert_eq!(bus.calls(), argv(&[
        &["pactl", "list", "short", "modules"],
        &["pactl", "get-default-sink"],
        &["pactl", "get-default-source"],
        &["pactl", "load-module", "module-echo-cancel", "aec_method=webrtc", "source_name=echo-cancel-source", "sink_name=echo-cancel-sink", "source_properties=device.description=Microphone-echo-cancelled", "sink_properties=device.description=Speakers-echo-cancelled"],
        &["pactl", "set-default-source", "echo-cancel-source"],
        &["pactl", "set-default-sink", "echo-cancel-sink"],
    ]));
    bus.answer(&["pactl", "list", "short", "modules"], "11\tmodule-echo-cancel\tsource_name=echo-cancel-source\t\n12\tmodule-echo-cancel\tsource_name=echo-cancel-source\t\n");
    // a new connection with the module already there asks and changes nothing
    worker.handle(Message::Connected);
    assert_eq!(bus.calls()[6..], argv(&[&["pactl", "list", "short", "modules"]]));
    worker.command(AudioCommand::SetEcho(false));
    assert_eq!(bus.calls()[7..], argv(&[
        &["pactl", "list", "short", "modules"],
        &["pactl", "unload-module", "11"],
        &["pactl", "unload-module", "12"],
    ]));
    assert_eq!(bus.state.lock().unwrap().writes, vec![("echo".into(), true), ("echo".into(), false)]);
}

/// A worker that switched echo cancellation on while `speakers` and `mic` were the defaults, and the server as it is after that.
fn echo_on() -> (Arc<FakeBus>, Worker) {
    let bus = Arc::new(FakeBus::default());
    bus.answer(&["pactl", "get-default-sink"], "speakers\n");
    bus.answer(&["pactl", "get-default-source"], "mic\n");
    let mut worker = Worker::new(bus.clone(), Arc::default(), Box::new(|| {}));
    worker.command(AudioCommand::SetEcho(true));
    bus.answer(&["pactl", "list", "short", "modules"], "11\tmodule-echo-cancel\tsource_name=echo-cancel-source\t\n");
    bus.answer(&["pactl", "get-default-sink"], "echo-cancel-sink\n");
    bus.answer(&["pactl", "get-default-source"], "echo-cancel-source\n");
    (bus, worker)
}

/// The defaults that switching echo cancellation off sets; nothing taken is held afterwards.
fn given_back(bus: &FakeBus, worker: &mut Worker) -> Vec<Vec<String>> {
    let before = bus.calls().len();
    worker.command(AudioCommand::SetEcho(false));
    assert_eq!((&worker.previous_sink, &worker.previous_source), (&None, &None));
    bus.calls()[before..].iter().filter(|call| call[1].starts_with("set-default-")).cloned().collect()
}

#[test]
fn echo_off_gives_both_devices_back() {
    let (bus, mut worker) = echo_on();
    assert_eq!(given_back(&bus, &mut worker), argv(&[
        &["pactl", "set-default-source", "mic"],
        &["pactl", "set-default-sink", "speakers"],
    ]));
}

#[test]
fn echo_off_leaves_an_output_chosen_since() {
    let (bus, mut worker) = echo_on();
    worker.command(AudioCommand::SetSink("headphones".into()));
    bus.answer(&["pactl", "get-default-sink"], "headphones\n");
    assert_eq!(given_back(&bus, &mut worker), argv(&[&["pactl", "set-default-source", "mic"]]));
}

#[test]
fn echo_off_leaves_a_microphone_chosen_since() {
    let (bus, mut worker) = echo_on();
    worker.command(AudioCommand::SetSource("headset".into()));
    bus.answer(&["pactl", "get-default-source"], "headset\n");
    assert_eq!(given_back(&bus, &mut worker), argv(&[&["pactl", "set-default-sink", "speakers"]]));
}

#[test]
fn echo_off_takes_nothing_over_a_default_the_server_did_not_name() {
    let (bus, mut worker) = echo_on();
    // the name kept from before is the panel's own: it is not an answer
    worker.read_devices();
    bus.fail(&["pactl", "get-default-sink"], "no server");
    assert_eq!(given_back(&bus, &mut worker), argv(&[&["pactl", "set-default-source", "mic"]]));
}

#[test]
fn queued_steps_of_one_slider_add_up_and_stay_in_the_slider_range() {
    let bus = Arc::new(FakeBus::default());
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    *bus.startup_gate.lock().unwrap() = Some((entered_tx, release_rx));
    let handle = AudioMenuHandle::new(bus.clone(), Box::new(|| {}));
    handle.connected();
    entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    for by in [2, 2, 2] { handle.command(AudioCommand::StepVolume(by)); }
    handle.command(AudioCommand::StepMicVolume(-1));
    handle.command(AudioCommand::StepVolume(-2));
    handle.command(AudioCommand::StepMicVolume(-1));
    bus.answer(&["pactl", "get-sink-volume", "@DEFAULT_SINK@"], "Volume: front-left: 26214 /  40% / -23.88 dB");
    bus.answer(&["pactl", "get-source-volume", "@DEFAULT_SOURCE@"], "Volume: mono: 0 /   0% / -inf dB");
    release_tx.send(()).unwrap();
    bus.wait_for(7);
    // each step reads the new volume back and sets the mute by it: unmuted above 0, muted at 0
    assert_eq!(bus.calls(), argv(&[
        &["pactl", "list", "short", "modules"],
        &["wpctl", "set-volume", "-l", "1.5", "@DEFAULT_AUDIO_SINK@", "4%+"],
        &["pactl", "get-sink-volume", "@DEFAULT_SINK@"],
        &["pactl", "set-sink-mute", "@DEFAULT_SINK@", "0"],
        &["wpctl", "set-volume", "-l", "1.5", "@DEFAULT_AUDIO_SOURCE@", "2%-"],
        &["pactl", "get-source-volume", "@DEFAULT_SOURCE@"],
        &["pactl", "set-source-mute", "@DEFAULT_SOURCE@", "1"],
    ]));
}

#[test]
fn queued_sliders_coalesce_across_mute_and_wake_only_on_change() {
    let bus = Arc::new(FakeBus::default());
    bus.state.lock().unwrap().keysound = true;
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    *bus.startup_gate.lock().unwrap() = Some((entered_tx, release_rx));
    let wakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let wake_count = Arc::clone(&wakes);
    let handle = AudioMenuHandle::new(bus.clone(), Box::new(move || { wake_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst); }));
    handle.connected();
    entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    handle.command(AudioCommand::SetVolume(10));
    handle.command(AudioCommand::SetMute(true));
    handle.command(AudioCommand::SetVolume(20));
    handle.command(AudioCommand::SetMicVolume(30));
    handle.command(AudioCommand::SetMicVolume(40));
    // the last command only marks the end: when its call is seen, everything before it has been published
    handle.command(AudioCommand::SetMute(false));
    release_tx.send(()).unwrap();
    bus.wait_for(9);
    assert_eq!(bus.calls(), argv(&[
        &["pactl", "list", "short", "modules"],
        &["pactl", "set-sink-mute", "@DEFAULT_SINK@", "1"],
        &["pactl", "set-sink-volume", "@DEFAULT_SINK@", "20%"],
        &["pactl", "get-sink-volume", "@DEFAULT_SINK@"],
        &["pactl", "set-sink-mute", "@DEFAULT_SINK@", "0"],
        &["wpctl", "set-volume", "@DEFAULT_AUDIO_SOURCE@", "40%"],
        &["pactl", "get-source-volume", "@DEFAULT_SOURCE@"],
        &["pactl", "set-source-mute", "@DEFAULT_SOURCE@", "0"],
        &["pactl", "set-sink-mute", "@DEFAULT_SINK@", "0"],
    ]));
    assert!(handle.snapshot().keysound);
    // the start-up picture, the server's answer about its modules, then one answer per executed slider command
    assert_eq!(wakes.load(std::sync::atomic::Ordering::SeqCst), 4);
    assert_eq!(handle.snapshot().settled.map(|s| s.map(|s| (s.asked, s.serial))), [Some((20, 1)), Some((40, 1))]);
}

#[test]
fn unchanged_snapshot_does_not_wake() {
    let bus = Arc::new(FakeBus::default());
    let latest = Arc::new(Mutex::new(AudioMenuSnapshot::default()));
    let wakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let wake_count = Arc::clone(&wakes);
    let mut worker = Worker::new(bus, latest, Box::new(move || { wake_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst); }));
    worker.publish();
    assert_eq!(wakes.load(std::sync::atomic::Ordering::SeqCst), 0);
    worker.snapshot.keysound = true;
    worker.publish();
    worker.publish();
    worker.handle(Message::Visible(false));
    worker.publish();
    assert_eq!(wakes.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn failed_read_keeps_previous_fact() {
    let bus = Arc::new(FakeBus::default());
    bus.fail(&["pactl", "get-default-sink"], "sound server unavailable");
    let latest = Arc::new(Mutex::new(AudioMenuSnapshot::default()));
    let mut worker = Worker::new(bus, latest, Box::new(|| {}));
    worker.snapshot.default_sink = "known-sink".into();
    worker.read_devices();
    assert_eq!(worker.snapshot.default_sink, "known-sink");
}

#[test]
fn a_slider_command_is_answered_with_the_servers_own_value() {
    let bus = Arc::new(FakeBus::default());
    bus.answer(&["pactl", "get-sink-volume", "@DEFAULT_SINK@"], "Volume: front-left: 24248 /  37% / -25.91 dB,   front-right: 26214 /  40% / -23.88 dB\n        balance 0.04\n");
    bus.fail(&["pactl", "get-source-volume", "@DEFAULT_SOURCE@"], "no source");
    let latest = Arc::new(Mutex::new(AudioMenuSnapshot::default()));
    let mut worker = Worker::new(bus, latest, Box::new(|| {}));
    worker.command(AudioCommand::SetVolume(38));
    worker.command(AudioCommand::SetVolume(38));
    worker.command(AudioCommand::SetMicVolume(50));
    assert_eq!(worker.snapshot.settled, [Some(Settled { asked: 38, now: Some(37), serial: 2 }), Some(Settled { asked: 50, now: None, serial: 1 })]);
    assert_eq!(first_percent("Volume: mono: 65536 / 100% / 0.00 dB"), Some(100));
    assert_eq!(first_percent("no percent here"), None);
    assert_eq!(first_percent("%"), None);
}

#[test]
fn a_device_change_reaches_the_worker_of_the_handle_it_was_given_to_and_no_other() {
    // P200 (b): the change came through one slot of the process, set by whichever handle was made last.
    let (first, second) = (Arc::new(FakeBus::default()), Arc::new(FakeBus::default()));
    let a = AudioMenuHandle::new(first.clone(), Box::new(|| {}));
    let b = AudioMenuHandle::new(second.clone(), Box::new(|| {}));
    a.set_visible(true);
    b.set_visible(true);
    a.devices_changed();
    // the last command only marks the end: when its call is seen, everything before it has been handled
    a.command(AudioCommand::SetMute(true));
    b.command(AudioCommand::SetMute(true));
    first.wait_for(11);
    second.wait_for(6);
    let lists = |bus: &FakeBus| bus.calls().iter().filter(|c| c[..] == ["pactl", "-f", "json", "list", "sinks"]).count();
    assert_eq!((lists(&first), lists(&second)), (2, 1));
    assert_eq!(second.calls().len(), 6);
}
