use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Default)]
struct Fake {
    /// The profile TLP assigns to the current power source.
    assigned: Mutex<Option<Mode>>,
    active: Mutex<Option<Mode>>,
    /// TLP's manual mode: set by a pick, cleared by Auto.
    manual: AtomicBool,
    unreadable: AtomicBool,
    fail: AtomicBool,
    /// So many next picks find TLP locked: it takes the manual mode, applies nothing and still reports success.
    locked: std::sync::atomic::AtomicUsize,
    writes: Mutex<Vec<Mode>>,
    brightness: Mutex<Vec<(String, i32)>>,
    input_writes: Mutex<Vec<(String, bool)>>,
    input_lock: Mutex<Option<bool>>,
    lock_requests: Mutex<Vec<bool>>,
    displays: Mutex<Vec<Display>>,
    devices: Mutex<Vec<InputDevice>>,
    /// Holds the next `apply_mode` until the test sends.
    start_gate: Mutex<Option<mpsc::Receiver<()>>>,
    /// How many `apply_mode` calls have begun.
    applying: std::sync::atomic::AtomicUsize,
    /// Holds the worker in its next read of the displays until the test sends.
    read_gate: Mutex<Option<mpsc::Receiver<()>>>,
    /// Devices refuse every command.
    refuse: AtomicBool,
    /// The displays and input devices cannot be read.
    blind: AtomicBool,
}
impl PowerBus for Fake {
    fn profile(&self) -> Result<Option<Profile>, String> {
        if self.unreadable.load(Ordering::SeqCst) { return Err("unreadable".into()); }
        Ok(self.active.lock().unwrap().map(|active| Profile { active, assigned: *self.assigned.lock().unwrap(), manual: self.manual.load(Ordering::SeqCst) }))
    }
    fn apply_mode(&self, mode: Mode) -> Result<(), String> {
        self.applying.fetch_add(1, Ordering::SeqCst);
        if let Some(gate) = self.start_gate.lock().unwrap().take() { let _ = gate.recv(); }
        if self.fail.load(Ordering::SeqCst) { Err("failed".into()) } else {
            self.writes.lock().unwrap().push(mode);
            if self.locked.load(Ordering::SeqCst) > 0 {
                self.locked.fetch_sub(1, Ordering::SeqCst);
                self.manual.store(mode != Mode::Auto, Ordering::SeqCst);
                return Ok(());
            }
            let next = if mode == Mode::Auto { *self.assigned.lock().unwrap() } else { Some(mode) };
            *self.active.lock().unwrap() = next;
            self.manual.store(mode != Mode::Auto, Ordering::SeqCst);
            Ok(())
        }
    }
    fn battery(&self) -> Result<Option<Battery>, String> { Ok(None) }
    fn displays(&self) -> Result<Vec<Display>, String> {
        let gate = self.read_gate.lock().unwrap().take();
        if let Some(gate) = gate { let _ = gate.recv(); }
        if self.blind.load(Ordering::SeqCst) { return Err("blind".into()); }
        Ok(self.displays.lock().unwrap().clone())
    }
    fn input_devices(&self) -> Result<Vec<InputDevice>, String> {
        if self.blind.load(Ordering::SeqCst) { return Err("blind".into()); }
        Ok(self.devices.lock().unwrap().clone())
    }
    fn input_lock(&self) -> Result<Option<bool>, String> { Ok(*self.input_lock.lock().unwrap()) }
    fn request_input_lock(&self, on: bool) -> Result<(), String> { self.lock_requests.lock().unwrap().push(on); Ok(()) }
    fn set_brightness(&self, display: &str, raw: i32) -> Result<(), String> {
        if self.refuse.load(Ordering::SeqCst) { return Err("refused".into()); }
        self.brightness.lock().unwrap().push((display.into(), raw)); Ok(())
    }
    fn set_input_enabled(&self, device: &str, enabled: bool) -> Result<(), String> {
        if self.refuse.load(Ordering::SeqCst) { return Err("refused".into()); }
        self.input_writes.lock().unwrap().push((device.into(), enabled)); Ok(())
    }
    fn subscribe(&self, _events: mpsc::Sender<Change>) -> Result<(), String> { Ok(()) }
}
fn handle(fake: Arc<Fake>) -> (PowerHandle, mpsc::Receiver<()>) {
    let (tx, rx) = mpsc::channel();
    (PowerHandle::new(fake, Box::new(move || { let _ = tx.send(()); })), rx)
}
fn await_snapshot(handle: &PowerHandle, rx: &mpsc::Receiver<()>, predicate: impl Fn(&PowerSnapshot) -> bool) -> PowerSnapshot {
    for _ in 0..10 {
        let snapshot = handle.snapshot();
        if predicate(&snapshot) { return snapshot; }
        rx.recv_timeout(Duration::from_secs(1)).unwrap();
    }
    panic!("snapshot did not arrive")
}
fn display(name: &str, internal: bool) -> Display {
    Display { name: name.into(), label: name.into(), internal, brightness: 0, max: 100 }
}
fn device(name: &str, touchpad: bool, touchscreen: bool, enabled: bool) -> InputDevice {
    InputDevice { name: name.into(), touchpad, touchscreen, enabled, output: String::new() }
}
fn screen(name: &str, output: &str, enabled: bool) -> InputDevice {
    InputDevice { output: output.into(), ..device(name, false, true, enabled) }
}

#[test]
fn input_lock_request_waits_for_the_bus_state() {
    let bus = Arc::new(Fake::default());
    *bus.input_lock.lock().unwrap() = Some(false);
    let (tx, _) = mpsc::channel();
    let mut worker = Worker::new(bus.clone(), tx, Arc::new(Mutex::new(PowerSnapshot::default())), Box::new(|| {}));
    worker.read_devices();
    assert_eq!(worker.snapshot.input_lock, Some(false));
    worker.command(PowerCommand::SetInputLock(true));
    assert_eq!(*bus.lock_requests.lock().unwrap(), [true]);
    assert_eq!(worker.snapshot.input_lock, Some(false));
    *bus.input_lock.lock().unwrap() = Some(true);
    worker.handle(Message::Event(Change::Inputs));
    assert_eq!(worker.snapshot.input_lock, Some(true));
}

fn lit(name: &str, brightness: i32, max: i32) -> Display { Display { name: name.into(), label: name.into(), internal: true, brightness, max } }

// owner 25.12: at 1 % the big screen was not dark enough. A display of PowerDevil goes by tenths of a percent down to 0.0 %, which
// KWin turns into the lowest value of the backlight that is still lit
#[test]
fn a_display_goes_by_tenths_of_a_percent_down_to_zero() {
    let at = |brightness| lit("display1", brightness, 10000);
    assert_eq!(at(0).steps(), 1001);
    assert_eq!([at(0).level(), at(19).level(), at(100).level(), at(3000).level(), at(10000).level(), at(20000).level()], [1, 3, 11, 301, 1001, 1001]);
    assert_eq!([at(0).raw(1), at(0).raw(3), at(0).raw(11), at(0).raw(301), at(0).raw(1001), at(0).raw(5000)], [0, 20, 100, 3000, 10000, 10000]);
    // every step is read back as itself
    for level in 1..=1001 { assert_eq!(at(at(0).raw(level)).level(), level); }
    assert_eq!([at(0).shown(1), at(0).shown(5), at(0).shown(10), at(0).shown(11), at(0).shown(16), at(0).shown(521), at(0).shown(1001)], ["0", "0.4", "0.9", "1", "2", "52", "100"]);
    // a display that cannot be read has one step and asks for nothing
    assert_eq!((lit("display1", 5, 0).level(), lit("display1", 5, 0).raw(7)), (1, 0));
}

// the last percent is walked one step at a time and never jumped over; above it the wheel moves a fiftieth of the travel, a key a percent
#[test]
fn the_dark_end_of_a_slider_is_walked_step_by_step() {
    let d = lit("display1", 0, 10000);
    assert_eq!((d.fine_top(), d.notch(11), d.notch(12), d.key_step(11), d.key_step(12)), (11, 1, 20, 1, 10));
    assert_eq!([d.moved(31, -20), d.moved(21, -20), d.moved(11, -1), d.moved(1, -1), d.moved(1, 1), d.moved(11, 20), d.moved(995, 20)], [11, 11, 10, 1, 2, 31, 1001]);
    // a drag lands on whole percents, and on 0.0 % at the dark end
    assert_eq!([d.snapped(1), d.snapped(5), d.snapped(6), d.snapped(524), d.snapped(1001), d.snapped(4000)], [1, 1, 11, 521, 1001, 1001]);
    // the brightness keys: 5 % a press down to 1 %, then fifths of a percent down to 0.0 %; up again by 5 %
    let step = |brightness, percent| lit("display1", brightness, 10000).stepped(percent);
    assert_eq!([step(1000, -5), step(500, -5), step(300, -5), step(100, -5), step(80, -5), step(20, -5), step(0, -5), step(0, 5)], [500, 100, 100, 80, 60, 0, 0, 500]);
    // an own backlight keeps its raw values: single ones among its last 16, never 0
    let pad = lit("backlight:pad", 20, 255);
    assert_eq!((pad.steps(), pad.level(), pad.fine_top(), pad.notch(16), pad.notch(17), pad.key_step(100)), (255, 20, 16, 1, 5, 1));
    assert_eq!([pad.moved(20, -5), pad.moved(16, -1), pad.moved(1, -1), pad.snapped(137)], [16, 15, 1, 137]);
    assert_eq!((pad.raw(0), pad.stepped(-5)), (1, 7));
    assert_eq!((pad.shown(137), pad.shown(1)), ("137".to_string(), "1".to_string()));
}

#[test]
fn mode_words_and_shown() {
    for mode in Mode::ALL { assert_eq!(Mode::from_word(mode.word()), Some(mode)); }
    assert_eq!(Mode::from_word("unknown"), None);
    let p = |active, assigned| Some(Profile { active, assigned, manual: false });
    assert_eq!(mode_shown(p(Mode::PowerSaver, Some(Mode::PowerSaver))), Mode::Auto);
    assert_eq!(mode_shown(p(Mode::Balanced, Some(Mode::Performance))), Mode::Balanced);
    assert_eq!(mode_shown(p(Mode::Performance, None)), Mode::Performance);
    assert_eq!(mode_shown(None), Mode::Auto);
    let picked = Profile { active: Mode::PowerSaver, assigned: Some(Mode::PowerSaver), manual: true };
    assert_eq!(mode_shown(Some(picked)), Mode::PowerSaver);
}

#[test]
fn worker_shows_tlp_state_and_applies_nothing_at_start() {
    // on battery TLP assigns power saver: Auto is shown while it is active
    let auto = Arc::new(Fake::default());
    *auto.assigned.lock().unwrap() = Some(Mode::PowerSaver);
    *auto.active.lock().unwrap() = Some(Mode::PowerSaver);
    let (handle, rx) = handle(Arc::clone(&auto));
    handle.set_visible(true);
    await_snapshot(&handle, &rx, |s| s.mode == Mode::Auto);

    // a profile picked by hand (TLP holds it until the power source changes) is shown as itself
    let picked = Arc::new(Fake::default());
    *picked.assigned.lock().unwrap() = Some(Mode::Performance);
    *picked.active.lock().unwrap() = Some(Mode::Balanced);
    let (handle, rx) = self::handle(Arc::clone(&picked));
    await_snapshot(&handle, &rx, |s| s.mode == Mode::Balanced);
    // the charger came: TLP switched to its profile, the file event re-reads it
    *picked.active.lock().unwrap() = Some(Mode::Performance);
    handle.set_visible(true);
    await_snapshot(&handle, &rx, |s| s.mode == Mode::Auto);

    let unreadable = Arc::new(Fake::default());
    unreadable.unreadable.store(true, Ordering::SeqCst);
    let (handle, _rx) = self::handle(Arc::clone(&unreadable));
    handle.set_visible(true);
    assert_eq!(handle.snapshot().mode, Mode::Auto);
    for fake in [auto, picked, unreadable] { assert!(fake.writes.lock().unwrap().is_empty(), "no profile applied at start"); }
}

#[test]
fn mode_success_and_failure() {
    let fake = Arc::new(Fake::default());
    *fake.assigned.lock().unwrap() = Some(Mode::Performance);
    *fake.active.lock().unwrap() = Some(Mode::Performance);
    let (handle, rx) = handle(Arc::clone(&fake));
    handle.command(PowerCommand::SetMode(Mode::Balanced));
    let done = await_snapshot(&handle, &rx, |s| s.mode == Mode::Balanced && !s.mode_busy);
    assert!(!done.mode_failed);
    assert_eq!(*fake.writes.lock().unwrap(), vec![Mode::Balanced]);
    fake.fail.store(true, Ordering::SeqCst);
    handle.command(PowerCommand::SetMode(Mode::PowerSaver));
    let failed = await_snapshot(&handle, &rx, |s| s.mode_failed);
    assert_eq!(failed.mode, Mode::Balanced);
    assert!(!failed.mode_busy);
    assert_eq!(*fake.writes.lock().unwrap(), vec![Mode::Balanced]);
    handle.set_visible(true);
    await_snapshot(&handle, &rx, |s| !s.mode_failed);
    // Auto hands the choice back to TLP: its profile for the power source is active again
    fake.fail.store(false, Ordering::SeqCst);
    handle.command(PowerCommand::SetMode(Mode::Auto));
    let auto = await_snapshot(&handle, &rx, |s| s.mode == Mode::Auto && !s.mode_busy);
    assert!(!auto.mode_failed);
    assert_eq!(*fake.active.lock().unwrap(), Some(Mode::Performance));
    assert_eq!(auto.active, Some(Mode::Performance), "the profile TLP runs under Auto is published");
}

// critic 23.12: in the car TLP is busy with the charger every 3 s; a pick that met its lock was lost without an error
#[test]
fn a_pick_that_met_tlps_lock_is_given_again() {
    let fake = Arc::new(Fake::default());
    *fake.assigned.lock().unwrap() = Some(Mode::Performance);
    *fake.active.lock().unwrap() = Some(Mode::Performance);
    fake.locked.store(2, Ordering::SeqCst);
    let (handle, rx) = handle(Arc::clone(&fake));
    handle.command(PowerCommand::SetMode(Mode::PowerSaver));
    let done = await_snapshot(&handle, &rx, |s| s.mode == Mode::PowerSaver && !s.mode_busy);
    assert!(!done.mode_failed);
    assert_eq!(*fake.writes.lock().unwrap(), vec![Mode::PowerSaver; 3]);
    // locked for good: it ends and says so
    fake.locked.store(100, Ordering::SeqCst);
    handle.command(PowerCommand::SetMode(Mode::Balanced));
    await_snapshot(&handle, &rx, |s| s.mode_failed && !s.mode_busy);
    assert_eq!(fake.writes.lock().unwrap().len(), 3 + MODE_ATTEMPTS);
}

// owner 23.12: "I press Eco, it comes back as Auto" - on battery TLP's own profile is Eco's
#[test]
fn eco_picked_on_battery_stays_eco_across_charger_changes() {
    let fake = Arc::new(Fake::default());
    *fake.assigned.lock().unwrap() = Some(Mode::PowerSaver);
    *fake.active.lock().unwrap() = Some(Mode::PowerSaver);
    let (handle, rx) = handle(Arc::clone(&fake));
    await_snapshot(&handle, &rx, |s| s.mode == Mode::Auto && s.active == Some(Mode::PowerSaver));
    handle.command(PowerCommand::SetMode(Mode::PowerSaver));
    let picked = await_snapshot(&handle, &rx, |s| s.mode == Mode::PowerSaver && !s.mode_busy);
    assert!(!picked.mode_failed);
    // the charger comes and goes: TLP keeps the picked profile, only the source's own one differs
    for (source, touchpad) in [(Mode::Performance, true), (Mode::PowerSaver, false)] {
        *fake.assigned.lock().unwrap() = Some(source);
        // the touchpad's state is published with the mode of the same read
        *fake.devices.lock().unwrap() = vec![device("p1", true, false, touchpad)];
        handle.set_visible(true);
        assert_eq!(await_snapshot(&handle, &rx, |s| s.touchpad == Some(touchpad)).mode, Mode::PowerSaver);
    }
    handle.command(PowerCommand::SetMode(Mode::Auto));
    await_snapshot(&handle, &rx, |s| s.mode == Mode::Auto && !s.mode_busy);
}

#[test]
fn brightness_burst_keeps_last_per_display() {
    let fake = Arc::new(Fake::default());
    *fake.displays.lock().unwrap() = vec![display("a", false), display("b", true)];
    let (gate_tx, gate_rx) = mpsc::channel();
    *fake.read_gate.lock().unwrap() = Some(gate_rx);
    let (handle, rx) = handle(Arc::clone(&fake));
    handle.command(PowerCommand::SetBrightness { display: "a".into(), raw: 1 });
    handle.command(PowerCommand::SetBrightness { display: "a".into(), raw: 2 });
    handle.command(PowerCommand::SetBrightness { display: "b".into(), raw: 5 });
    handle.command(PowerCommand::SetBrightness { display: "a".into(), raw: 3 });
    gate_tx.send(()).unwrap();
    await_snapshot(&handle, &rx, |s| s.displays.iter().any(|d| d.name == "a" && d.brightness == 3));
    // the menu shows a value before it is written: the next command is taken only when the write before it is done
    handle.command(PowerCommand::SetBrightness { display: "b".into(), raw: 6 });
    await_snapshot(&handle, &rx, |s| s.displays.iter().any(|d| d.name == "b" && d.brightness == 6));
    assert_eq!(fake.brightness.lock().unwrap()[..2], [("b".into(), 5), ("a".into(), 3)]);
    assert_eq!(handle.snapshot().displays[0].name, "b");
}

#[test]
fn touchpad_state_and_writes() {
    let fake = Arc::new(Fake::default());
    let (handle, rx) = handle(Arc::clone(&fake));
    handle.set_visible(true);
    assert_eq!(device_state(&[], |d| d.touchpad), None);
    assert_eq!(handle.snapshot().touchpad, None);
    *fake.devices.lock().unwrap() = vec![device("p1", true, false, true), device("p2", true, false, false), device("screen", false, true, true)];
    handle.set_visible(true);
    await_snapshot(&handle, &rx, |s| s.touchpad == Some(false));
    handle.command(PowerCommand::SetTouchpad(true));
    await_snapshot(&handle, &rx, |s| s.touchpad == Some(true));
    assert_eq!(*fake.input_writes.lock().unwrap(), vec![("p1".into(), true), ("p2".into(), true)]);
}

// owner 16.12: the UX582 has two touchscreens (main screen and ScreenPad); each has its own switch, the main screen's first
#[test]
fn each_touchscreen_switches_alone() {
    let fake = Arc::new(Fake::default());
    *fake.devices.lock().unwrap() = vec![screen("event14", "DP-1", true), device("event20", true, false, true), screen("event8", "eDP-1", true), screen("event3", "", true)];
    let (handle, rx) = handle(Arc::clone(&fake));
    let order = |s: &PowerSnapshot| s.touchscreens.iter().map(|t| (t.device.clone(), t.on)).collect::<Vec<_>>();
    let first = await_snapshot(&handle, &rx, |s| s.touchscreens.len() == 3);
    assert_eq!(order(&first), [("event8".into(), true), ("event14".into(), true), ("event3".into(), true)]);
    handle.command(PowerCommand::SetTouchscreen { device: "event14".into(), on: false });
    let after = await_snapshot(&handle, &rx, |s| s.touchscreens.get(1).is_some_and(|t| !t.on));
    assert_eq!(order(&after), [("event8".into(), true), ("event14".into(), false), ("event3".into(), true)]);
    assert_eq!(after.touchpad, Some(true));
    assert_eq!(*fake.input_writes.lock().unwrap(), vec![("event14".into(), false)]);
}

// owner 16.12: the snapshot has the displays before the first opening (the start reads them; the watch is armed first)
#[test]
fn the_start_reads_every_fact_once() {
    let fake = Arc::new(Fake::default());
    *fake.displays.lock().unwrap() = vec![display("display2", true), display("display8", false)];
    *fake.devices.lock().unwrap() = vec![screen("event8", "eDP-1", true)];
    let (handle, rx) = handle(Arc::clone(&fake));
    let snapshot = await_snapshot(&handle, &rx, |s| !s.displays.is_empty());
    assert_eq!(snapshot.displays.len(), 2);
    assert_eq!(snapshot.touchscreens.len(), 1);
}

#[test]
fn battery_health_energy_and_charge() {
    let dir = crate::scratch::ScratchDir::new("tests-177");
    fs_test::create(&dir, "energy_full", "80");
    fs_test::create(&dir, "energy_full_design", "101");
    assert_eq!(live::battery_at(&dir).health, Some(79));
    std::fs::remove_file(dir.join("energy_full")).unwrap();
    fs_test::create(&dir, "charge_full", "7");
    fs_test::create(&dir, "charge_full_design", "8");
    assert_eq!(live::battery_at(&dir).health, Some(87));
}
mod fs_test {
    pub fn create(dir: &std::path::Path, name: &str, value: &str) {
        std::fs::write(dir.join(name), value).unwrap();
    }
}

#[test]
fn wake_only_after_snapshot_change() {
    let fake = Arc::new(Fake::default());
    let (handle, rx) = handle(fake);
    handle.set_visible(false);
    assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
}

// B14: `tlp` runs for up to four times 30 s; brightness and inputs do not wait for it
#[test]
fn a_slow_mode_change_holds_nothing_else() {
    let fake = Arc::new(Fake::default());
    *fake.assigned.lock().unwrap() = Some(Mode::Performance);
    *fake.active.lock().unwrap() = Some(Mode::Performance);
    *fake.displays.lock().unwrap() = vec![display("a", true)];
    *fake.devices.lock().unwrap() = vec![device("p1", true, false, true)];
    let (gate_tx, gate_rx) = mpsc::channel();
    *fake.start_gate.lock().unwrap() = Some(gate_rx);
    let (handle, rx) = handle(Arc::clone(&fake));
    handle.set_visible(true);
    handle.command(PowerCommand::SetMode(Mode::Balanced));
    handle.command(PowerCommand::SetBrightness { display: "a".into(), raw: 7 });
    handle.command(PowerCommand::SetTouchpad(false));
    let during = await_snapshot(&handle, &rx, |s| s.touchpad == Some(false));
    assert!(during.mode_busy);
    assert_eq!(*fake.brightness.lock().unwrap(), vec![("a".into(), 7)]);
    // the pick is shown while TLP works
    assert_eq!((during.mode, during.active), (Mode::Balanced, Some(Mode::Balanced)));
    // TLP's record moves half way, an event and a new opening read the rest but leave the mode to the reply
    *fake.active.lock().unwrap() = Some(Mode::PowerSaver);
    *fake.devices.lock().unwrap() = vec![device("p1", true, false, true)];
    handle.tx.send(Message::Event(Change::Values)).unwrap();
    let event = await_snapshot(&handle, &rx, |s| s.touchpad == Some(true));
    assert!(event.mode_busy);
    assert_eq!(event.mode, Mode::Balanced);
    *fake.devices.lock().unwrap() = vec![device("p1", true, false, false)];
    handle.set_visible(true);
    let reopened = await_snapshot(&handle, &rx, |s| s.touchpad == Some(false));
    assert!(reopened.mode_busy);
    assert_eq!(reopened.mode, Mode::Balanced);
    gate_tx.send(()).unwrap();
    let done = await_snapshot(&handle, &rx, |s| !s.mode_busy);
    assert_eq!(done.mode, Mode::Balanced);
    assert!(!done.mode_failed);
}

// owner 25.12: the mode buttons stay in use while TLP works; of the picks made meanwhile only the newest is carried out
#[test]
fn picks_made_during_a_switch_leave_only_the_newest_to_run() {
    let fake = Arc::new(Fake::default());
    *fake.assigned.lock().unwrap() = Some(Mode::Performance);
    *fake.active.lock().unwrap() = Some(Mode::Performance);
    let (gate_tx, gate_rx) = mpsc::channel();
    *fake.start_gate.lock().unwrap() = Some(gate_rx);
    let (handle, rx) = handle(Arc::clone(&fake));
    handle.command(PowerCommand::SetMode(Mode::Balanced));
    // TLP is at work on the first pick when the next two are made
    for _ in 0..400 {
        if fake.applying.load(Ordering::SeqCst) == 1 { break; }
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(fake.applying.load(Ordering::SeqCst), 1);
    handle.command(PowerCommand::SetMode(Mode::PowerSaver));
    handle.command(PowerCommand::SetMode(Mode::Performance));
    // every pick is shown as soon as it is made
    let picked = await_snapshot(&handle, &rx, |s| s.mode == Mode::Performance);
    assert!(picked.mode_busy);
    assert_eq!(picked.active, Some(Mode::Performance));
    gate_tx.send(()).unwrap();
    let done = await_snapshot(&handle, &rx, |s| !s.mode_busy);
    assert_eq!(done.mode, Mode::Performance);
    assert!(!done.mode_failed);
    assert_eq!(*fake.writes.lock().unwrap(), vec![Mode::Balanced, Mode::Performance]);
}

#[test]
fn a_pick_that_failed_gives_way_to_what_tlp_holds() {
    let fake = Arc::new(Fake::default());
    *fake.assigned.lock().unwrap() = Some(Mode::Performance);
    *fake.active.lock().unwrap() = Some(Mode::Performance);
    let (gate_tx, gate_rx) = mpsc::channel();
    *fake.start_gate.lock().unwrap() = Some(gate_rx);
    fake.fail.store(true, Ordering::SeqCst);
    let (handle, rx) = handle(Arc::clone(&fake));
    handle.command(PowerCommand::SetMode(Mode::PowerSaver));
    let picked = await_snapshot(&handle, &rx, |s| s.mode == Mode::PowerSaver);
    assert!(picked.mode_busy);
    gate_tx.send(()).unwrap();
    let done = await_snapshot(&handle, &rx, |s| !s.mode_busy);
    assert!(done.mode_failed);
    assert_eq!((done.mode, done.active), (Mode::Auto, Some(Mode::Performance)));
}

#[test]
fn a_pick_whose_outcome_cannot_be_read_shows_what_was_shown_before_it() {
    let fake = Arc::new(Fake::default());
    *fake.assigned.lock().unwrap() = Some(Mode::Performance);
    *fake.active.lock().unwrap() = Some(Mode::Performance);
    let (gate_tx, gate_rx) = mpsc::channel();
    *fake.start_gate.lock().unwrap() = Some(gate_rx);
    let (handle, rx) = handle(Arc::clone(&fake));
    let before = await_snapshot(&handle, &rx, |s| s.active == Some(Mode::Performance));
    handle.command(PowerCommand::SetMode(Mode::Balanced));
    handle.command(PowerCommand::SetMode(Mode::PowerSaver));
    await_snapshot(&handle, &rx, |s| s.mode == Mode::PowerSaver);
    fake.unreadable.store(true, Ordering::SeqCst);
    gate_tx.send(()).unwrap();
    let done = await_snapshot(&handle, &rx, |s| !s.mode_busy);
    assert!(done.mode_failed);
    assert_eq!((done.mode, done.active), (before.mode, before.active));
}

#[test]
fn only_the_reply_to_the_last_pick_ends_the_wait() {
    let fake = Arc::new(Fake::default());
    let (tx, _rx) = mpsc::channel();
    let mut worker = Worker::new(fake, tx, Arc::new(Mutex::new(PowerSnapshot::default())), Box::new(|| {}));
    worker.mode_serial = 2;
    worker.snapshot.mode_busy = true;
    worker.handle(Message::ModeRan { serial: 1, mode: Mode::Balanced, result: Ok(()) });
    assert!(worker.snapshot.mode_busy);
    assert!(!worker.snapshot.mode_failed);
}

// B15: the menu has drawn what it asked for, so a refusal must wake it with what is real
#[test]
fn a_refused_input_wakes_the_menu_with_the_real_state() {
    let fake = Arc::new(Fake::default());
    *fake.devices.lock().unwrap() = vec![device("p1", true, false, true), screen("event8", "eDP-1", true)];
    fake.refuse.store(true, Ordering::SeqCst);
    let (handle, rx) = handle(Arc::clone(&fake));
    let before = await_snapshot(&handle, &rx, |s| s.touchpad == Some(true));
    handle.command(PowerCommand::SetTouchpad(false));
    let after = await_snapshot(&handle, &rx, |s| s.refused == 1);
    assert_eq!(after, PowerSnapshot { refused: 1, ..before.clone() });
    handle.command(PowerCommand::SetTouchscreen { device: "event8".into(), on: false });
    assert_eq!(await_snapshot(&handle, &rx, |s| s.refused == 2), PowerSnapshot { refused: 2, ..before });
}

#[test]
fn a_refused_brightness_is_taken_back() {
    let fake = Arc::new(Fake::default());
    *fake.displays.lock().unwrap() = vec![Display { brightness: 40, ..display("a", true) }];
    fake.refuse.store(true, Ordering::SeqCst);
    let (handle, rx) = handle(Arc::clone(&fake));
    await_snapshot(&handle, &rx, |s| !s.displays.is_empty());
    handle.command(PowerCommand::SetBrightness { display: "a".into(), raw: 90 });
    assert_eq!(await_snapshot(&handle, &rx, |s| s.refused == 1).displays[0].brightness, 40);
    // the display cannot be read either: the earlier value stays, not the wished one
    fake.blind.store(true, Ordering::SeqCst);
    handle.command(PowerCommand::SetBrightness { display: "a".into(), raw: 90 });
    assert_eq!(await_snapshot(&handle, &rx, |s| s.refused == 2).displays[0].brightness, 40);
}
