//! The data sources of the Stage 2 items, started in the one calloop loop (step 2 integration; the events and timers are the ones the
//! done files of 2.2a-2.3b list, nothing else wakes the loop):
//!
//! * battery: UPower on the system bus (worker thread -> channel) and the kernel's `power_supply` uevents (netlink fd in the loop);
//!   either one reads `/sys/class/power_supply` again (`SKY_FAKE_POWER_SUPPLY` replaces the root); no timer;
//! * gpu: one timer every 1 s (`data::gpu::PERIOD_MS`), not wall-aligned (G1-058), while the item is visible and a screen is lit;
//! * cpu and memory: one timer every 2 s (`data::proc::PERIOD_MS`) while one of them is visible and a screen is lit, `SKY_FAKE_PROC`
//!   replaces `/proc`;
//! * audio: the pulse subscription worker (channel); the first message is the state at start;
//! * weather: the single-fetcher worker (channel); a screen wake nudges it;
//! * wifi and ping: one timer every second runs one pass of `data::netq` (no file is written: `netq.json` has no reader left);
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
use crate::dbus::{autostart, keyboard, plasmashell, popupstate};
use crate::items::telegram::TelegramState;
use crate::items::Feed;
use crate::log;
use crate::render::frameloop::Loads;
use crate::settings::EffItem;

/// The state of the sources that is not in the items.
pub struct Sources {
    gpu: gpu::GpuSource,
    sampler: proc::Sampler,
    proc_root: PathBuf,
    power_root: PathBuf,
    pub(crate) battery_trigger: Option<std::sync::mpsc::Sender<()>>,
    net: Option<netq::System>,
    /// the internet answered the last ping
    internet: bool,
    /// when it answered last (epoch seconds)
    answered: Option<f64>,
    weather: Option<weather::Handle>,
    /// `launchers.json`: the single writer and its inotify watcher (step 3.6); the dock (3.2) writes through it
    pub(crate) launchers: Option<launchers::Handle>,
    /// the audio worker lives as long as the process
    _pulse: Option<pulse::Handle>,
    /// 2.4b: the popup-state model and the service (`org.sky.PopupState`) it publishes through; owned by the loop, so a fact born on
    /// the loop (the panel's own menu) is taken in the same step it is born
    pub(crate) popup: PopupModel,
    /// step 5.4: the kickoff host (a desktop-hosted kickoff applet per output, the available screen rect); lives as long as the process
    kickoff: Option<plasmashell::Handle>,
    /// the keyboard layout worker runs (started when the first visible layout item exists)
    keyboard_started: bool,
    /// KWin's layouts and the one in force: the panel's one copy (the badge, the OSD and the language menu are fed from it)
    pub(crate) keyboard: keyboard::State,
    /// F5a: the `panel.json` watch (its debounce timer)
    pub(crate) settings: crate::settings::watch::Debounce,
    pub(crate) services: crate::settings::watch::Debounce,
}

/// The loop's popup-state model (2.4b): the [`popupstate::State`], the service handle it publishes through (none until the service
/// started, or when it could not start: the panel's own underline still follows the model), and the last logged native popup.
#[derive(Default)]
pub(crate) struct PopupModel {
    state: popupstate::State,
    handle: Option<popupstate::Handle>,
    logged: Option<String>,
}

impl PopupModel {
    /// One fact, applied now: a rejected `Set` and a changed native popup are logged, a changed verdict is served on the bus and
    /// logged. The outcome is returned for the loop to act on (the underline, the close of the panel's menu); the model is no longer
    /// borrowed then, so acting on it may apply further facts.
    pub(crate) fn apply(&mut self, input: popupstate::Input) -> popupstate::Outcome {
        let is_set = matches!(input, popupstate::Input::Set(_));
        let out = self.state.apply(input);
        if let Some(e) = &out.error {
            log::warn("popup-set-rejected", &[("error", &e.to_string())]);
        }
        if is_set && out.error.is_none() {
            // the applet popup the KWin script reported (the last matching row), or none
            let native = self.state.native().map_or_else(|| "none".to_string(), |n| format!("{} {}", n.centre, n.y.dumps()));
            if changed_logged_native(&mut self.logged, &native) {
                log::info("popup-set", &[("native", &native)]);
            }
        }
        if let Some(published) = &out.published {
            if let Some(h) = &self.handle {
                h.publish(published);
            }
            log::info("popup-state", &[("json", &published.text())]);
        }
        out
    }
}

impl Sources {
    pub fn mute_control(&self) -> Option<pulse::MuteControl> { self._pulse.as_ref().map(pulse::Handle::mute) }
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
            internet: false,
            answered: None,
            weather: None,
            launchers: None,
            _pulse: None,
            popup: PopupModel::default(),
            kickoff: None,
            keyboard_started: false,
            keyboard: keyboard::State::default(),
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
        if let Some(reading) = sysfs::look(&power_root) {
            let _ = tx_for_upower.send(reading);
        }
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

    // gpu and cpu/memory: read while somebody sees them (`loads_seen`), by the loop's own timers (`App::sync_timers`)

    // wifi and ping: one pass BEFORE the first scene so that its first frame already has them
    app.net_pass();
    timer(handle, "netq", Duration::from_millis(netq::PERIOD_MS), Duration::from_millis(netq::PERIOD_MS), |app| app.net_pass());

    // audio
    let (tx, rx): (_, Channel<pulse::AudioState>) = channel::channel();
    insert_channel(handle, rx, "pulse", |app, state| app.feed(Feed::Audio(state)));
    match pulse::spawn(pulse::Config::from_env(), Box::new(move |s| {
        let _ = tx.send(s);
    })) {
        Ok(h) => { app.own_menus.audio.set_mute_control(h.mute()); app.sources._pulse = Some(h); },
        Err(e) => log::error("source-failed", &[("source", "pulse"), ("error", &e.to_string())]),
    }

    // weather
    let (tx, rx): (_, Channel<weather::Snapshot>) = channel::channel();
    insert_channel(handle, rx, "weather", |app, snapshot| app.feed(Feed::Weather(snapshot)));
    let source = weather::Source { paths: weather::Paths::from_env(env), http: Box::new(weather::UreqHttp::new()), now: match app.inputs.fixed_time {
            // SKY_FIXED_TIME: the weather clock is frozen too (a cache fetched inside 15 minutes of it never fetches)
            Some(t) => std::sync::Arc::new(move || t),
            None => std::sync::Arc::new(weather::wall_now),
        }, placed: Box::new(|paths| data::zone_auto::follow(paths, &data::time_menu::SystemRunner)) };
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
        if let (launchers::Origin::Own { op }, Some(result)) = (update.origin, &update.result) {
            launchers::log_write(op, result);
        }
        // step 3.2: the dock's launcher rows follow the file
        app.launchers_changed(&update.state);
        if matches!(update.origin, launchers::Origin::Start)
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

    #[cfg(feature = "telegram")]
    {
        let (tx, rx): (_, Channel<crate::telegram::live::Live>) = channel::channel();
        insert_channel(handle, rx, "telegram", move |app, event| {
            let fed = match event {
                crate::telegram::live::Live::Count(count) => {
                    log::info("telegram-own", &[("state", "on"), ("count", &count.to_string())]);
                    app.telegram.set_own(Some(count))
                }
                crate::telegram::live::Live::Off(why) => {
                    log::info("telegram-own", &[("state", "off"), ("why", why)]);
                    app.telegram.set_own(None)
                }
            };
            app.telegram_fed(fed);
        });
        if let Err(error) = crate::telegram::live::spawn(Box::new(move |event| { let _ = tx.send(event); })) {
            log::error("source-failed", &[("source", "telegram"), ("error", &error.to_string())]);
        }
    }

    // popup state (2.4b): the model lives in the loop (`Sources::popup`). The KWin script's `Set` is born on the service's worker
    // thread and comes through this channel; the panel's own menu windows are born on the loop and tell the model directly
    // (`App::panel_menu`), in the same step as the open or close itself
    let (tx, rx): (_, Channel<popupstate::Input>) = channel::channel();
    let tx = std::sync::Mutex::new(tx);
    match popupstate::spawn(std::sync::Arc::new(move |input| {
        if let Ok(tx) = tx.lock() {
            let _ = tx.send(input);
        }
    })) {
        Ok(h) => {
            app.sources.popup.handle = Some(h);
            insert_channel(handle, rx, "popup", |app, input| app.popup_input(input));
        }
        Err(e) => log::error("source-failed", &[("source", "popup"), ("error", &e.to_string())]),
    }

    if let Err(e) = autostart::spawn() {
        log::error("source-failed", &[("source", "autostart"), ("error", &e.to_string())]);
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
    insert_channel(handle, rx, "keyboard", move |app, event| {
        // the OSD announces KWin's signal only; a `getLayout()` answer is not a switch, it is the OSD's start value
        let osd = match &event {
            keyboard::Event::List(list) => data::layout_osd::Input::Names(list.iter().map(|l| l.short.clone()).collect()),
            keyboard::Event::Changed(index) => data::layout_osd::Input::Kwin(*index),
            keyboard::Event::Layout(index) => data::layout_osd::Input::Current(*index),
        };
        // an answer (also an empty one after an error) is KWin having answered; the layout item keeps its width from then on
        app.sources.keyboard.apply(event);
        app.feed(Feed::Layout(app.sources.keyboard.short_name().map(str::to_string)));
        app.own_menu_layouts();
        app.osd_input(osd);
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

/// Which loads somebody sees: the item is on the panel and a panel is on a lit screen. Reading one nobody sees costs wake-ups, and
/// asking the graphics card for its load keeps the card awake.
pub(crate) fn loads_seen(items: &[EffItem], lit: bool) -> Loads {
    let shown = |kinds: &[&str]| lit && items.iter().any(|i| i.visible && kinds.contains(&i.kind.as_str()));
    Loads { gpu: shown(&["gpu"]), proc_: shown(&["cpu", "memory"]) }
}

impl App {
    /// The panel's own menu window (an own menu, the network menu) opened at `(centre, y)` (global logical px) or closed. The fact is
    /// born here, on the loop: the model takes it now, so the published state and the item's underline follow before the caller's next
    /// step (a press that closed a menu and then flips the underline sees the close already applied).
    pub(crate) fn panel_menu(&mut self, open: Option<(f64, f64)>) {
        self.popup_input(popupstate::Input::Panel(open));
    }

    /// One fact for the popup-state model (a `Set` from the channel, the panel's own menu from `panel_menu`) and what follows from it:
    /// a changed verdict moves the underline of every panel; a native popup that opened over the panel's open menu closes that menu
    /// (its close is one more fact, applied as it happens).
    pub(crate) fn popup_input(&mut self, input: popupstate::Input) {
        let out = self.sources.popup.apply(input);
        if let Some(published) = &out.published {
            self.popup_changed(published.active());
        }
        if out.close_panel_menu {
            self.close_wifi();
            self.close_own_menu();
        }
    }

    /// One look at the power supplies.
    pub(crate) fn battery_pass(&mut self) {
        if let Some(tx) = &self.sources.battery_trigger {
            let _ = tx.send(());
        } else {
            if let Some(reading) = sysfs::look(&self.sources.power_root) {
                self.feed(Feed::Battery(reading));
            }
        }
    }

    pub(crate) fn gpu_pass(&mut self) {
        let reading = self.sources.gpu.poll();
        self.feed(Feed::Gpu(reading));
    }

    pub(crate) fn proc_pass(&mut self, first: bool) {
        if first { self.sources.sampler = proc::Sampler::new(); }
        match self.sources.sampler.poll(&self.sources.proc_root) {
            Ok(sample) => self.feed(Feed::Proc(sample)),
            // keep the last values
            Err(e) => log::error("proc-error", &[("error", &format!("{e:?}"))]),
        }
    }

    fn net_pass(&mut self) {
        let Some(net) = self.sources.net.as_mut() else { return };
        let frame = net.iterate(data::ping::mono());
        let answers = frame.internet.is_some_and(|i| i.fresh && i.now.is_some());
        if answers && !std::mem::replace(&mut self.sources.internet, answers) && let Some(w) = &self.sources.weather {
            w.back_online(self.sources.answered);
        }
        self.sources.internet = answers;
        if answers {
            self.sources.answered = Some(data::weather::wall_now());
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

    /// The screen came back: everything is read again (the original re-ran every item at `screen_on`). The gpu, the processor and the
    /// memory are read by their timers, which begin with a reading when the first screen comes back.
    pub(crate) fn sources_woke(&mut self) {
        self.battery_pass();
        if let Some(w) = &self.sources.weather {
            w.nudge();
        }
    }

    /// The forecast's age is counted by the wall clock, and its worker sleeps by the other one: it looks at the age again.
    pub(crate) fn weather_clock_moved(&self) {
        if let Some(w) = &self.sources.weather {
            w.nudge();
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
            if let Some(reading) = sysfs::look(&power_root) {
                emit(reading);
            }
        }
    })?;
    Ok(tx)
}

#[cfg(test)]
mod tests {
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

    #[test]
    fn a_load_is_seen_only_through_a_visible_item_on_a_lit_screen() {
        let theme = crate::settings::pyvalue::parse(include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json")).expect("theme");
        let mut items = crate::settings::effective(&crate::settings::Config::defaults(), &theme, &crate::settings::DesktopDirs { dirs: Vec::new() }).expect("items");
        let mut show = |kinds: &[&str]| {
            for item in &mut items {
                item.visible = kinds.contains(&item.kind.as_str());
            }
            (loads_seen(&items, true), loads_seen(&items, false))
        };
        let none = Loads::default();
        assert_eq!(show(&["gpu", "cpu", "memory"]), (Loads { gpu: true, proc_: true }, none));
        assert_eq!(show(&["memory", "clock"]), (Loads { gpu: false, proc_: true }, none), "the memory alone needs the shared reading");
        assert_eq!(show(&["cpu"]), (Loads { gpu: false, proc_: true }, none));
        assert_eq!(show(&["gpu"]), (Loads { gpu: true, proc_: false }, none));
        assert_eq!(show(&["clock", "battery"]), (none, none));
    }

    #[test]
    fn battery_worker_offloads_sysfs_read_off_calling_thread() {
        let dir = crate::scratch::ScratchDir::new("sources-490");
        let bat = dir.join("BAT0");
        let _ = std::fs::create_dir_all(&bat);
        std::fs::write(bat.join("status"), "Discharging\n").expect("write");
        std::fs::write(bat.join("capacity"), "88\n").expect("write");

        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let trigger = spawn_battery_worker(dir.path().to_path_buf(), move |reading| {
            let _ = reply_tx.send(reading);
        })
        .expect("spawn");

        trigger.send(()).expect("send trigger");
        let reading = reply_rx.recv_timeout(Duration::from_secs(2)).expect("reply").expect("reading");
        assert_eq!(reading.pct, 88);
        assert_eq!(reading.status, "Discharging");
        assert!(!reading.plugged);

        drop(trigger);
    }
}
