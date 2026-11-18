//! The data sources of the Stage 2 items, started in the one calloop loop (step 2 integration; the events and timers are the ones the
//! done files of 2.2a-2.3b list, nothing else wakes the loop):
//!
//! * battery: UPower on the system bus (worker thread -> channel) and the kernel's `power_supply` uevents (netlink fd in the loop);
//!   either one reads `/sys/class/power_supply` again (`SKY_FAKE_POWER_SUPPLY` replaces the root); no timer;
//! * gpu: one timer every 2 s (`data::gpu::PERIOD_MS`), not wall-aligned (G1-058);
//! * cpu and memory: one timer every 2 s (`data::proc::PERIOD_MS`), `SKY_FAKE_PROC` replaces `/proc`;
//! * audio: the pulse subscription worker (channel); the first message is the state at start;
//! * weather: the single-fetcher worker (channel); a screen wake nudges it;
//! * wifi and ping: one timer every second runs one pass of `data::netq`, which also writes `netq.json` (the one writer);
//! * layout: the keyboard layout service worker (channel); it feeds the layout item and the layout OSD;
//! * own command items: `data::command::Hub` (a worker thread per run, a channel for the results that changed; the runs are triggered by the
//!   items' own tick).
//!
//! Every fact becomes a [`Feed`] and goes through `App::feed`: it is remembered (a scene that is built again replays it), given to the
//! items of every panel, and the damage is committed.

use std::path::PathBuf;
use std::time::Duration;

use calloop::channel::{self, Channel};
use calloop::generic::Generic;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{Interest, LoopHandle, Mode, PostAction};

use super::app::App;
use crate::data::{self, command, gpu, launchers, netq, proc, pulse, sysfs, unity, upower, weather};
use crate::dbus::{keyboard, plasmashell, popupstate};
use crate::items::telegram::TelegramState;
use crate::items::Feed;
use crate::log;

/// The state of the sources that is not in the items.
pub struct Sources {
    gpu: gpu::GpuSource,
    sampler: proc::Sampler,
    proc_root: PathBuf,
    power_root: PathBuf,
    pub(crate) battery_trigger: Option<std::sync::mpsc::Sender<()>>,
    net: Option<netq::System>,
    net_state: PathBuf,
    pub(crate) net_writer: Option<std::sync::mpsc::Sender<String>>,
    /// the error the last `netq.json` write ended with (R-10: the log gets a line when this CHANGES, not every second)
    net_state_error: Option<String>,
    weather: Option<weather::Handle>,
    /// `launchers.json`: the single writer and its inotify watcher (step 3.6); the dock (3.2) writes through it
    pub(crate) launchers: Option<launchers::Handle>,
    /// the audio worker lives as long as the process
    _pulse: Option<pulse::Handle>,
    /// 2.4b: the popup-state service (`org.sky.PopupState`) and its last verdict
    popup: Option<popupstate::Handle>,
    /// the door of the popup-state model for the panel's own menu window (`popupstate::Input::Panel`)
    popup_input: Option<channel::Sender<popupstate::Input>>,
    /// step 5.4: the kickoff host (a desktop-hosted kickoff applet per output, the available screen rect); lives as long as the process
    kickoff: Option<plasmashell::Handle>,
    /// the keyboard layout worker runs (started when the first visible layout item exists)
    keyboard_started: bool,
    /// F5a: the `panel.json` watch (its debounce timer)
    pub(crate) settings: crate::settings::watch::Debounce,
    pub(crate) services: crate::settings::watch::Debounce,
}

impl Sources {
    /// The panel's own menu window opened at `(centre, y)` (global logical px) or closed: the popup-state model hears it like
    /// the other producers, so the item's underline and `org.sky.PopupState` follow.
    pub(crate) fn panel_menu(&self, open: Option<(f64, f64)>) {
        if let Some(tx) = &self.popup_input {
            let _ = tx.send(popupstate::Input::Panel(open));
        }
    }

    /// Read the environment (the bench seams) and build the sources that need no loop. Nothing runs yet.
    pub fn new(env: &dyn Fn(&str) -> Option<String>) -> Sources {
        let net = match netq::system(env) {
            Ok(n) => Some(n),
            Err(e) => {
                log::error("source-failed", &[("source", "netq"), ("error", &e.to_string())]);
                None
            }
        };
        Sources {
            gpu: gpu::GpuSource::from_env(env),
            sampler: proc::Sampler::new(),
            proc_root: proc::root_from_env(env),
            power_root: env("SKY_FAKE_POWER_SUPPLY").filter(|s| !s.is_empty()).map_or_else(|| PathBuf::from(sysfs::POWER_SUPPLY), PathBuf::from),
            battery_trigger: None,
            net,
            net_state: netq::state_path(env),
            net_writer: None,
            net_state_error: None,
            weather: None,
            launchers: None,
            _pulse: None,
            popup: None,
            popup_input: None,
            kickoff: None,
            keyboard_started: false,
            settings: crate::settings::watch::Debounce::default(),
            services: crate::settings::watch::Debounce::default(),
        }
    }
}

/// Start every source in the loop. Each failure is one log line and that item simply gets no facts (as the original's daemon not
/// running); the others go on.
pub fn start(handle: &LoopHandle<'static, App>, app: &mut App, env: &dyn Fn(&str) -> Option<String>) {
    // battery
    let (tx, rx): (_, Channel<Result<sysfs::Reading, sysfs::NoBattery>>) = channel::channel();
    insert_channel(handle, rx, "battery", |app, reading| app.feed(Feed::Battery(reading)));
    let tx_for_worker = tx.clone();
    match spawn_battery_worker(app.sources.power_root.clone(), move |reading| {
        let _ = tx_for_worker.send(reading);
    }) {
        Ok(trigger) => app.sources.battery_trigger = Some(trigger),
        Err(e) => log::error("source-failed", &[("source", "battery"), ("error", &e.to_string())]),
    }
    let power_root = app.sources.power_root.clone();
    let tx_for_upower = tx;
    if let Err(e) = upower::spawn(Box::new(move |_w| {
        let reading = sysfs::read_reading(&power_root);
        let _ = tx_for_upower.send(reading);
    })) {
        log::error("source-failed", &[("source", "upower"), ("error", &e.to_string())]);
    }
    match upower::Uevents::open() {
        Ok(fd) => {
            let r = handle.insert_source(Generic::new(fd, Interest::READ, Mode::Level), |_, fd, app: &mut App| {
                match fd.drain() {
                    Ok(true) => app.battery_pass(),
                    Ok(false) => {}
                    Err(e) => log::error("source-failed", &[("source", "uevent"), ("error", &e.to_string())]),
                }
                Ok(PostAction::Continue)
            });
            if let Err(e) = r {
                log::error("source-failed", &[("source", "uevent"), ("error", &e.to_string())]);
            }
        }
        // a sandbox without netlink: UPower remains
        Err(e) => log::warn("source-missing", &[("source", "uevent"), ("error", &e.to_string())]),
    }
    app.battery_pass();

    // gpu and cpu/memory: one timer each, first pass at once
    timer(handle, "gpu", Duration::ZERO, Duration::from_millis(gpu::PERIOD_MS), |app| app.gpu_pass());
    timer(handle, "proc", Duration::ZERO, Duration::from_millis(proc::PERIOD_MS), |app| app.proc_pass());

    // wifi and ping: one pass BEFORE the first scene so that its first frame already has them
    let (reply_tx, reply_rx): (_, Channel<Result<(), String>>) = channel::channel();
    insert_channel(handle, reply_rx, "netq-write", |app, written| {
        match write_note(&mut app.sources.net_state_error, written) {
            Some(WriteNote::Failed(error)) => log::error("netq-state", &[("error", &error)]),
            Some(WriteNote::Recovered) => log::info("netq-state-ok", &[]),
            None => {}
        }
    });
    match spawn_net_writer(app.sources.net_state.clone(), move |res| {
        let _ = reply_tx.send(res);
    }) {
        Ok(tx) => app.sources.net_writer = Some(tx),
        Err(e) => log::error("source-failed", &[("source", "netq-writer"), ("error", &e.to_string())]),
    }
    app.net_pass();
    timer(handle, "netq", Duration::from_millis(netq::PERIOD_MS), Duration::from_millis(netq::PERIOD_MS), |app| app.net_pass());

    // audio
    let (tx, rx): (_, Channel<pulse::AudioState>) = channel::channel();
    insert_channel(handle, rx, "pulse", |app, state| app.feed(Feed::Audio(state)));
    match pulse::spawn(pulse::Config::from_env(), Box::new(move |s| {
        let _ = tx.send(s);
    })) {
        Ok(h) => app.sources._pulse = Some(h),
        Err(e) => log::error("source-failed", &[("source", "pulse"), ("error", &e.to_string())]),
    }

    // weather
    let (tx, rx): (_, Channel<weather::Snapshot>) = channel::channel();
    insert_channel(handle, rx, "weather", |app, snapshot| app.feed(Feed::Weather(snapshot)));
    let source = weather::Source { paths: weather::Paths::from_env(env), http: Box::new(weather::UreqHttp::new()), now: match app.inputs.fixed_time {
            // SKY_FIXED_TIME: the weather clock is frozen too (a cache fetched inside 15 minutes of it never fetches)
            Some(t) => std::sync::Arc::new(move || t),
            None => std::sync::Arc::new(weather::wall_now),
        } };
    match weather::spawn(source, Box::new(move |s| {
        let _ = tx.send(s);
    })) {
        Ok(h) => app.sources.weather = Some(h),
        Err(e) => log::error("source-failed", &[("source", "weather"), ("error", &e.to_string())]),
    }

    // the kickoff host (step 5.4, decision V2): every output the compositor announced so far, later ones through `add_panel` /
    // `refresh_name`; the worker waits for plasmashell on the bus, no timer
    match plasmashell::spawn(plasmashell::Config::from_env(env)) {
        Ok((h, _)) => {
            for panel in &app.panels {
                if let Some(name) = panel.output_name.as_deref() {
                    h.output_added(name);
                    if let Some(rect) = app.output_rect(&panel.output) {
                        h.output_geometry(name, rect);
                    }
                }
            }
            app.sources.kickoff = Some(h);
        }
        Err(e) => log::error("source-failed", &[("source", "kickoff-host"), ("error", &e.to_string())]),
    }

    // launchers.json (step 3.6): import at start (read-only), then every edit by somebody else; the model is the dock's (3.2). The bench
    // seam SKY_BENCH_LAUNCHERS_OPS makes the panel write once, right after the import was reported.
    let (tx, rx): (_, Channel<launchers::Update>) = channel::channel();
    let mut pending_ops = match env(launchers::OPS_ENV).filter(|s| !s.is_empty()).map(|s| launchers::parse_ops(&s)) {
        Some(Ok(ops)) => Some(ops),
        Some(Err(e)) => {
            log::error("source-failed", &[("source", "launchers-ops"), ("error", &e)]);
            None
        }
        None => None,
    };
    insert_channel(handle, rx, "launchers", move |app, update| {
        launchers::log_update(&update);
        // step 3.2: the dock's launcher rows follow the file
        app.launchers_changed(&update.state);
        if update.origin == launchers::Origin::Start
            && let (Some(ops), Some(h)) = (pending_ops.take(), app.sources.launchers.as_ref())
        {
            launchers::run_ops(h, &ops);
        }
    });
    match launchers::spawn(launchers::Paths::from_env(env), Box::new(move |u| {
        let _ = tx.send(u);
    })) {
        Ok(h) => app.sources.launchers = Some(h),
        Err(e) => log::error("source-failed", &[("source", "launchers"), ("error", &e.to_string())]),
    }

    // own command items (step 2.1a, G1-180..G1-191): the hub runs `sh -c` on worker threads, the first run at once; the items' tick asks it
    // again when due. Only when `panel.json` has a visible command item (F5a: or when a later change of the file brings one).
    sync_commands(handle, app);

    // telegram (2.2g-logic + 2.2g-presence): the unread count from the Unity launcher signal, cleared at once when its sender leaves the bus
    // (M3), and the PROCESS by the bus name `org.telegram.desktop` (the original's `pgrep -x Telegram`); the window rows join in
    // `App::windows_changed` (`App::telegram`). The start state is explicit: count 0, nothing from a file
    let (tx, rx): (_, Channel<unity::Event>) = channel::channel();
    let mut unity_state = unity::State::new();
    app.feed(Feed::Telegram(TelegramState::START));
    insert_channel(handle, rx, "unity", move |app, event| {
        let before_count = unity_state.count();
        let changed = unity_state.apply(event);
        if unity_state.count() != before_count {
            log::info("telegram-count", &[("count", &unity_state.count().to_string())]);
        }
        if !changed.is_empty() {
            app.feed(Feed::Unity(Box::new(unity_state.clone())));
        }
        let fed = app.telegram.set_unity(unity_state.count(), unity_state.client());
        app.telegram_fed(fed);
    });
    if let Err(e) = unity::spawn(Box::new(move |ev| {
        let _ = tx.send(ev);
    })) {
        log::error("source-failed", &[("source", "unity"), ("error", &e.to_string())]);
    }

    // popup state (2.4b): `org.sky.PopupState` (the KWin script's `Set`) and the panel's own menu windows; the model lives in the loop
    let (tx, rx): (_, Channel<popupstate::Input>) = channel::channel();
    // the panel's own menu window reports itself through the same door as the other producers
    app.sources.popup_input = Some(tx.clone());
    let tx = std::sync::Mutex::new(tx);
    match popupstate::spawn(std::sync::Arc::new(move |input| {
        if let Ok(tx) = tx.lock() {
            let _ = tx.send(input);
        }
    })) {
        Ok(h) => {
            app.sources.popup = Some(h.clone());
            let mut model = popupstate::State::new();
            let mut logged: Option<String> = None;
            insert_channel(handle, rx, "popup", move |app, input| {
                let is_set = matches!(input, popupstate::Input::Set(_));
                let out = model.apply(input);
                if let Some(e) = &out.error {
                    log::warn("popup-set-rejected", &[("error", &e.to_string())]);
                }
                if is_set && out.error.is_none() {
                    // the applet popup the KWin script reported (the last matching row), or none
                    let native = model.native().map_or_else(|| "none".to_string(), |n| format!("{} {}", n.centre, n.y.dumps()));
                    if changed_logged_native(&mut logged, &native) {
                        log::info("popup-set", &[("native", &native)]);
                    }
                }
                if out.close_panel_menu {
                    app.close_wifi();
                    app.close_own_menu();
                }
                if let Some(published) = &out.published {
                    h.publish(published);
                    log::info("popup-state", &[("json", &published.text())]);
                    app.popup_changed(model.active());
                }
            });
        }
        Err(e) => log::error("source-failed", &[("source", "popup"), ("error", &e.to_string())]),
    }

    // keyboard layout: the worker always runs (the layout OSD follows KWin whatever panel.json shows)
    ensure_keyboard(handle, app);
    super::osd::start(handle, app);
    // F5a: `panel.json` is watched from here on
    super::settings_live::start(handle, app, env);
    let dirs = app.dock.db().dirs().to_vec();
    if let Err(e) = crate::settings::watch::watch_dirs::<App>(handle, &dirs, ".desktop", 100, |app| &mut app.sources.services, App::services_changed) {
        log::error("source-failed", &[("source", "services-watch"), ("error", &e.to_string())]);
    }
}

fn changed_logged_native(logged: &mut Option<String>, native: &str) -> bool {
    if logged.as_deref() == Some(native) {
        return false;
    }
    *logged = Some(native.to_string());
    true
}

/// `PanelLive.sync` (sky-genmond:912-926): the command hub follows the visible command items of the effective `panel.json`. The hub (its
/// channel and its source in the loop) is made when the first command item exists, at start or after a change of the file (F5a); the
/// facts of an item that is gone are forgotten. Called at start and after every change of the settings.
pub(crate) fn sync_commands(handle: &LoopHandle<'static, App>, app: &mut App) {
    let specs = app.inputs.live.command_specs();
    if app.inputs.live.command_hub().is_none() {
        if specs.is_empty() {
            return;
        }
        let (tx, rx): (_, Channel<command::Done>) = channel::channel();
        insert_channel(handle, rx, "command", |app, done| app.feed(Feed::Command(Box::new(done))));
        let hub = command::Hub::new(std::sync::Arc::new(move |done| {
            let _ = tx.send(done);
        }));
        app.inputs.live.set_command_hub(hub);
    }
    let now_ms = (app.inputs.now() * 1000.0) as i64;
    let Some(hub) = app.inputs.live.command_hub() else { return };
    let removed = hub.sync(&specs, now_ms);
    app.inputs.live.forget_commands(&removed);
}

/// The keyboard layout worker, started once at start: the layout OSD follows KWin whatever panel.json shows (the calls after a change
/// of the file find it running).
pub(crate) fn ensure_keyboard(handle: &LoopHandle<'static, App>, app: &mut App) {
    if app.sources.keyboard_started {
        return;
    }
    app.sources.keyboard_started = true;
    let (tx, rx): (_, Channel<keyboard::Event>) = channel::channel();
    let mut model = keyboard::State::default();
    insert_channel(handle, rx, "keyboard", move |app, event| {
        // the OSD takes KWin's list and its signal only (a `getLayout()` answer is not a switch)
        let osd = match &event {
            keyboard::Event::List(list) => Some(data::layout_osd::Input::Names(list.clone())),
            keyboard::Event::Changed(index) => Some(data::layout_osd::Input::Kwin(*index)),
            keyboard::Event::Layout(_) => None,
        };
        // an answer (also an empty one after an error) is KWin having answered; the layout item keeps its width from then on
        model.apply(event);
        app.feed(Feed::Layout(model.short_name().map(str::to_string)));
        if let Some(input) = osd {
            app.osd_input(input);
        }
    });
    if let Err(e) = keyboard::spawn(Box::new(move |ev| {
        let _ = tx.send(ev);
    })) {
        log::error("source-failed", &[("source", "keyboard"), ("error", &e.to_string())]);
    }
}

fn insert_channel<T: 'static>(handle: &LoopHandle<'static, App>, rx: Channel<T>, name: &'static str, mut f: impl FnMut(&mut App, T) + 'static) {
    let r = handle.insert_source(rx, move |event, _, app: &mut App| {
        if let channel::Event::Msg(m) = event {
            f(app, m);
        }
    });
    if let Err(e) = r {
        log::error("source-failed", &[("source", name), ("error", &e.to_string())]);
    }
}

/// A repeating timer: the first pass after `first`, then every `period` (not wall-aligned, like the original daemons' sleeps).
fn timer(handle: &LoopHandle<'static, App>, name: &'static str, first: Duration, period: Duration, mut f: impl FnMut(&mut App) + 'static) {
    let r = handle.insert_source(Timer::from_duration(first), move |_, _, app: &mut App| {
        f(app);
        TimeoutAction::ToDuration(period)
    });
    if let Err(e) = r {
        log::error("source-failed", &[("source", name), ("error", &e.to_string())]);
    }
}

impl App {
    /// One look at the power supplies.
    pub(crate) fn battery_pass(&mut self) {
        if let Some(tx) = &self.sources.battery_trigger {
            let _ = tx.send(());
        } else {
            let reading = sysfs::read_reading(&self.sources.power_root);
            self.feed(Feed::Battery(reading));
        }
    }

    fn gpu_pass(&mut self) {
        let reading = self.sources.gpu.poll();
        self.feed(Feed::Gpu(reading));
    }

    fn proc_pass(&mut self) {
        match self.sources.sampler.poll(&self.sources.proc_root) {
            Ok(sample) => self.feed(Feed::Proc(sample)),
            // keep the last values
            Err(e) => log::error("proc-error", &[("error", &format!("{e:?}"))]),
        }
    }

    fn net_pass(&mut self) {
        let Some(net) = self.sources.net.as_mut() else { return };
        let frame = net.iterate(data::ping::mono());
        // `netq.json` has ONE writer: background worker (the Python readers netmenu, OSD and sky-menud are gone)
        if let Some(writer) = &self.sources.net_writer {
            let _ = writer.send(frame.json.clone());
        } else {
            let written = netq::write_state(&self.sources.net_state, &frame.json).map(drop).map_err(|e| e.to_string());
            match write_note(&mut self.sources.net_state_error, written) {
                Some(WriteNote::Failed(error)) => log::error("netq-state", &[("error", &error)]),
                Some(WriteNote::Recovered) => log::info("netq-state-ok", &[]),
                None => {}
            }
        }
        self.feed(Feed::Net(Box::new(frame)));
    }

    /// Step 5.4: an output got its connector name (the host ignores a name told twice).
    pub(crate) fn kickoff_output_added(&self, name: &str) {
        if let Some(h) = &self.sources.kickoff {
            h.output_added(name);
        }
    }

    /// Step 5.4 / review R-14: an output is (now) at this logical rect; the host de-duplicates by (name, rect).
    pub(crate) fn kickoff_output_geometry(&self, name: &str, rect: [i32; 4]) {
        if let Some(h) = &self.sources.kickoff {
            h.output_geometry(name, rect);
        }
    }

    /// Step 5.4: an output went away.
    pub(crate) fn kickoff_output_removed(&self, name: &str) {
        if let Some(h) = &self.sources.kickoff {
            h.output_removed(name);
        }
    }

    /// The screen came back: everything is read again (the original re-ran every item at `screen_on`).
    pub(crate) fn sources_woke(&mut self) {
        self.battery_pass();
        if let Some(w) = &self.sources.weather {
            w.nudge();
        }
    }
}

/// What the log hears of one write pass (R-10).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WriteNote {
    /// the write failed with an error that differs from the last pass's (or the first failure)
    Failed(String),
    /// the write works again after a failure
    Recovered,
}

/// `last` is the error of the previous pass; a line only when the state changes: ok -> failed, failed -> another error, failed -> ok.
pub(crate) fn write_note(last: &mut Option<String>, result: Result<(), String>) -> Option<WriteNote> {
    match result {
        Ok(()) => last.take().map(|_| WriteNote::Recovered),
        Err(e) if last.as_deref() == Some(e.as_str()) => None,
        Err(e) => {
            *last = Some(e.clone());
            Some(WriteNote::Failed(e))
        }
    }
}

/// Spawn a background worker that reads battery sysfs attributes off the UI thread and sends updates via `emit`.
pub(crate) fn spawn_battery_worker(
    power_root: PathBuf,
    emit: impl Fn(Result<sysfs::Reading, sysfs::NoBattery>) + Send + 'static,
) -> std::io::Result<std::sync::mpsc::Sender<()>> {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    std::thread::Builder::new().name("battery".into()).spawn(move || {
        while let Ok(()) = rx.recv() {
            while let Ok(()) = rx.try_recv() {}
            let reading = sysfs::read_reading(&power_root);
            emit(reading);
        }
    })?;
    Ok(tx)
}

/// Spawn a background worker that writes `netq.json` off the UI thread and reports results via `reply`.
pub(crate) fn spawn_net_writer(
    path: PathBuf,
    reply: impl Fn(Result<(), String>) + Send + 'static,
) -> std::io::Result<std::sync::mpsc::Sender<String>> {
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::Builder::new().name("netq-writer".into()).spawn(move || {
        while let Ok(json) = rx.recv() {
            let mut latest = json;
            while let Ok(newer) = rx.try_recv() {
                latest = newer;
            }
            let written = netq::write_state(&path, &latest).map(drop).map_err(|e| e.to_string());
            reply(written);
        }
    })?;
    Ok(tx)
}

#[cfg(test)]
mod write_note_tests {
    use super::*;

    #[test]
    fn popup_native_is_logged_only_when_it_changes() {
        let mut logged = None;
        assert!(changed_logged_native(&mut logged, "none"));
        assert!(!changed_logged_native(&mut logged, "none"));
        assert!(changed_logged_native(&mut logged, "20 40"));
        assert!(!changed_logged_native(&mut logged, "20 40"));
        assert!(changed_logged_native(&mut logged, "none"));
    }

    // R-10: B5 of the stage-1/2 review wrote 6 identical lines in 6 s while netq.json could not be written
    #[test]
    fn the_same_failure_is_one_line_a_change_is_another() {
        let mut last = None;
        assert_eq!(write_note(&mut last, Ok(())), None);
        assert_eq!(write_note(&mut last, Err("is a directory".into())), Some(WriteNote::Failed("is a directory".into())));
        for _ in 0..6 {
            assert_eq!(write_note(&mut last, Err("is a directory".into())), None);
        }
        assert_eq!(write_note(&mut last, Err("no space".into())), Some(WriteNote::Failed("no space".into())));
        assert_eq!(write_note(&mut last, Ok(())), Some(WriteNote::Recovered));
        assert_eq!(write_note(&mut last, Ok(())), None);
        assert_eq!(write_note(&mut last, Err("no space".into())), Some(WriteNote::Failed("no space".into())));
    }

    #[test]
    fn net_writer_offloads_and_coalesces_writes() {
        let dir = std::env::temp_dir().join(format!("sky-test-net-writer-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let target = dir.join("netq.json");
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let writer = spawn_net_writer(target.clone(), move |res| {
            let _ = done_tx.send(res);
        })
        .expect("spawn");

        writer.send("{\"first\": 1}".into()).expect("send");
        writer.send("{\"second\": 2}".into()).expect("send");

        let res = done_rx.recv_timeout(Duration::from_secs(2)).expect("result");
        assert_eq!(res, Ok(()));
        let content = std::fs::read_to_string(&target).expect("read");
        assert!(content == "{\"first\": 1}" || content == "{\"second\": 2}");

        drop(writer);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn battery_worker_offloads_sysfs_read_off_calling_thread() {
        let dir = std::env::temp_dir().join(format!("sky-test-battery-worker-{}", std::process::id()));
        let bat = dir.join("BAT0");
        let _ = std::fs::create_dir_all(&bat);
        std::fs::write(bat.join("status"), "Discharging\n").expect("write");
        std::fs::write(bat.join("capacity"), "88\n").expect("write");

        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let trigger = spawn_battery_worker(dir.clone(), move |reading| {
            let _ = reply_tx.send(reading);
        })
        .expect("spawn");

        trigger.send(()).expect("send trigger");
        let reading = reply_rx.recv_timeout(Duration::from_secs(2)).expect("reply").expect("reading");
        assert_eq!(reading.pct, 88);
        assert_eq!(reading.status, "Discharging");
        assert!(!reading.plugged);

        drop(trigger);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
