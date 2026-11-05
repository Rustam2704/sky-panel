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
//! * layout: the keyboard layout service worker (channel);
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
use crate::data::{self, command, gpu, launchers, netq, proc, pulse, sysfs, upower, weather};
use crate::dbus::keyboard;
use crate::items::Feed;
use crate::log;

/// The state of the sources that is not in the items.
pub struct Sources {
    gpu: gpu::GpuSource,
    sampler: proc::Sampler,
    proc_root: PathBuf,
    power_root: PathBuf,
    net: Option<netq::System>,
    net_state: PathBuf,
    weather: Option<weather::Handle>,
    /// `launchers.json`: the single writer and its inotify watcher (step 3.6); the dock (3.2) writes through it
    pub(crate) launchers: Option<launchers::Handle>,
    /// the audio worker lives as long as the process
    _pulse: Option<pulse::Handle>,
}

impl Sources {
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
            net,
            net_state: netq::state_path(env),
            weather: None,
            launchers: None,
            _pulse: None,
        }
    }
}

/// Start every source in the loop. Each failure is one log line and that item simply gets no facts (as the original's daemon not
/// running); the others go on.
pub fn start(handle: &LoopHandle<'static, App>, app: &mut App, env: &dyn Fn(&str) -> Option<String>) {
    // battery
    let (tx, rx): (_, Channel<upower::Wake>) = channel::channel();
    insert_channel(handle, rx, "upower", |app, _wake| app.battery_pass());
    if let Err(e) = upower::spawn(Box::new(move |w| {
        let _ = tx.send(w);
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
    // again when due. Only when `panel.json` has a visible command item.
    let specs = app.inputs.live.command_specs();
    if !specs.is_empty() {
        let (tx, rx): (_, Channel<command::Done>) = channel::channel();
        insert_channel(handle, rx, "command", |app, done| app.feed(Feed::Command(Box::new(done))));
        let hub = command::Hub::new(std::sync::Arc::new(move |done| {
            let _ = tx.send(done);
        }));
        hub.sync(&specs, (app.inputs.now() * 1000.0) as i64);
        app.inputs.live.set_command_hub(hub);
    }

    // keyboard layout, only when the panel has a layout item (the original loads `KeyboardLayout` only for that kind)
    if app.inputs.items.iter().any(|i| i.kind == "layout" && i.visible) {
        let (tx, rx): (_, Channel<keyboard::Event>) = channel::channel();
        let mut model = keyboard::State::default();
        insert_channel(handle, rx, "keyboard", move |app, event| {
            // an answer (also an empty one after an error) is KWin having answered; the layout item keeps its width from then on
            model.apply(event);
            app.feed(Feed::Layout(model.short_name().map(str::to_string)));
        });
        if let Err(e) = keyboard::spawn(Box::new(move |ev| {
            let _ = tx.send(ev);
        })) {
            log::error("source-failed", &[("source", "keyboard"), ("error", &e.to_string())]);
        }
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
        let reading = sysfs::read_reading(&self.sources.power_root);
        self.feed(Feed::Battery(reading));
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
        // `netq.json` has ONE writer: this loop (readers: netmenu, OSD, sky-menud until the menus block)
        if let Err(e) = netq::write_state(&self.sources.net_state, &frame.json) {
            log::error("netq-state", &[("error", &e.to_string())]);
        }
        self.feed(Feed::Net(Box::new(frame)));
    }

    /// The screen came back: everything is read again (the original re-ran every item at `screen_on`).
    pub(crate) fn sources_woke(&mut self) {
        self.battery_pass();
        if let Some(w) = &self.sources.weather {
            w.nudge();
        }
    }
}
