//! The timers of the single calloop loop (step 1.4): the 60 ms fire clock and the wall-second clock.
//!
//! Both (and the third, the items' own tick of step 2: the battery's bolt and blink, and the readings of the machine's load,
//! [`Loads`]) exist only while something needs them. [`Timers::sync`] is the one place that registers or removes them, it is
//! idempotent, and the owner calls it after every fact that can change the answer (a panel appears or goes, a fire verdict
//! changes, the fire index changes, the settings change, a screen goes dark or comes back). With neither wanted nothing is
//! registered and the loop sleeps in `poll` with no timeout: zero wake-ups. There is no timer "just in case" and no timer that
//! stops itself (state belongs to the owner, not to the callback).
//!
//! * Fire: `Timer { interval: 60 }` of the strip (IND:481). Deadlines advance by exactly 60 ms from the previous deadline (no drift
//!   from callback time); a loop that fell behind does not fire a burst, the next deadline is one step after now.
//! * Clock: aligned to the wall second, absolute deadline `(floor(now) + 1 s) + 8 ms` (genmond `Panel.tick`, GM:273-281; period 1000),
//!   driven by a `timerfd` on `CLOCK_REALTIME` armed with `TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET` (M8, step 1.5): when the wall
//!   clock is set (resume, DST, `date -s`, NTP step) the kernel wakes the fd at once and `read` fails with `ECANCELED`; the panel
//!   draws the new time immediately and re-arms from the new wall clock. The decision "what does this wake mean, when is the next
//!   deadline" is a pure function ([`on_wall_wake`]) so a fake clock tests it; the fd is only the I/O.
//! * Loads: the first reading at once, then one per period of the source (not wall-aligned, like the original daemons' sleeps).

use std::time::{Duration, Instant};

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use calloop::generic::Generic;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{Interest, LoopHandle, Mode, PostAction, RegistrationToken};
use rustix::io::Errno;
use rustix::time::{Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec, timerfd_create, timerfd_settime};

use crate::data::{gpu, proc};
use crate::log;

/// `Timer { interval: 60 }` of the strip.
pub const FIRE_STEP: Duration = Duration::from_millis(60);
/// The clock period (1 s) and the offset after the boundary (GM:273-281).
pub const CLOCK_PERIOD_MS: u64 = 1000;
pub const CLOCK_OFFSET_MS: u64 = 8;

/// `period - (now_ms % period) + 8` for the wall time `since_epoch`.
pub fn until_next_second(since_epoch: Duration) -> Duration {
    let now_ms = since_epoch.as_millis() as u64;
    Duration::from_millis(CLOCK_PERIOD_MS - (now_ms % CLOCK_PERIOD_MS) + CLOCK_OFFSET_MS)
}

fn wall_since_epoch() -> Duration {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default()
}

/// Absolute wall time (since the epoch) of the tick that follows `now`: `now + until_next_second(now)`.
pub fn next_deadline(now: Duration) -> Duration {
    Duration::from_millis(now.as_millis() as u64 + until_next_second(now).as_millis() as u64)
}

/// What a wake of the wall-second `timerfd` was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WallWake {
    /// The deadline passed (one or more expirations).
    Expired,
    /// The wall clock was set discontinuously (`TFD_TIMER_CANCEL_ON_SET`: `read` fails with `ECANCELED`).
    Jumped,
    /// Readable without data (`EAGAIN`): nothing happened.
    Spurious,
}

/// The result of `read(timerfd)` as a wake.
pub fn classify(read: Result<usize, Errno>) -> Result<WallWake, Errno> {
    match read {
        Ok(_) => Ok(WallWake::Expired),
        Err(Errno::CANCELED) => Ok(WallWake::Jumped),
        Err(Errno::AGAIN) => Ok(WallWake::Spurious),
        Err(e) => Err(e),
    }
}

/// What the owner does after a wake: draw the second now, and re-arm at an absolute wall deadline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockWake {
    pub tick: bool,
    /// The items get their tick too: their timer sleeps by the other clock, so a due time may have passed unseen (what is due
    /// is for their own source to say).
    pub items: bool,
    pub rearm: Option<Duration>,
}

/// The one decision of the wall-second clock: an expiry and a clock jump both draw now and re-arm from the wall clock as it is NOW
/// (after a jump the old deadline belongs to a timeline that no longer exists); a spurious wake does nothing.
pub fn on_wall_wake(wake: WallWake, now: Duration) -> ClockWake {
    match wake {
        WallWake::Expired | WallWake::Jumped => ClockWake { tick: true, items: wake == WallWake::Jumped, rearm: Some(next_deadline(now)) },
        WallWake::Spurious => ClockWake { tick: false, items: false, rearm: None },
    }
}

/// The fd of the wall-second clock.
struct WallFd(OwnedFd);

impl AsFd for WallFd {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// Arm `fd` at the absolute wall time `at`: one shot, cancelled (readable with `ECANCELED`) when the wall clock is set.
fn arm(fd: BorrowedFd<'_>, at: Duration) -> Result<(), Errno> {
    let value = Timespec { tv_sec: at.as_secs() as _, tv_nsec: at.subsec_nanos().into() };
    let zero = Timespec { tv_sec: 0, tv_nsec: 0 };
    timerfd_settime(fd, TimerfdTimerFlags::ABSTIME | TimerfdTimerFlags::CANCEL_ON_SET, &Itimerspec { it_interval: zero, it_value: value })?;
    Ok(())
}

fn new_wall_fd(at: Duration) -> Result<WallFd, Errno> {
    let fd = timerfd_create(TimerfdClockId::Realtime, TimerfdFlags::CLOEXEC | TimerfdFlags::NONBLOCK)?;
    arm(fd.as_fd(), at)?;
    Ok(WallFd(fd))
}

fn read_wake(fd: BorrowedFd<'_>) -> Result<WallWake, Errno> {
    let mut buf = [0u8; 8];
    classify(rustix::io::read(fd, &mut buf))
}

/// Delay until the next tick of an item timer with period `period_ms`, for the wall time `since_epoch`: the clock's formula
/// `period - (now_ms % period) + 8` (GM:273-281).
pub fn until_next_period(since_epoch: Duration, period_ms: u32) -> Duration {
    let period = u64::from(period_ms.max(1));
    let now_ms = since_epoch.as_millis() as u64;
    Duration::from_millis(period - (now_ms % period) + CLOCK_OFFSET_MS)
}

/// What the timers call.
pub trait Ticks {
    /// A menu bar is in transition or its time to hide came: draw it, then give the next time.
    fn menu_frame(&mut self) -> Option<Instant> { None }
    /// One 60 ms step of the fire.
    fn fire_tick(&mut self);
    /// A wall second.
    fn clock_tick(&mut self);
    /// The wall clock was set, or the machine slept: a deadline counted from the wall time has moved.
    fn clock_jumped(&mut self) {}
    /// The items' own tick (their smallest period, aligned to the wall clock).
    fn item_tick(&mut self) {}
    /// One reading of the graphics card's load.
    fn gpu_tick(&mut self) {}
    /// One reading of the processor and the memory; `first` = the first one since somebody sees it (the processor's load is a share
    /// between two readings, and the one before this lies as far back as the item was hidden or the screens were off).
    fn proc_tick(&mut self, _first: bool) {}
}

/// The readings of the machine's load that somebody sees (the cpu and the memory item share one).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Loads {
    pub gpu: bool,
    pub proc_: bool,
}

pub struct Timers<D: 'static> {
    handle: LoopHandle<'static, D>,
    fire: Option<RegistrationToken>,
    clock: Option<RegistrationToken>,
    /// the items' timer: (period ms, token)
    items: Option<(u32, RegistrationToken)>,
    gpu: Option<RegistrationToken>,
    proc_: Option<RegistrationToken>,
    /// the one-shot source of the menus' scroll bars: there only while a bar is in a transition or waits for its time to hide
    frame: Option<RegistrationToken>,
    /// that source is in its callback: what the callback returns arms it, `frame_at` leaves it alone
    frame_firing: bool,
}

/// One load's timer is there exactly while its reading is seen.
fn sync_load<D: 'static>(handle: &LoopHandle<'static, D>, timer: &mut Option<RegistrationToken>, seen: bool, period: Duration, tick: fn(&mut D, bool)) -> Result<(), String> {
    match (seen, *timer) {
        (true, None) => {
            let mut first = true;
            let token = handle
                .insert_source(Timer::from_duration(Duration::ZERO), move |_, _, data: &mut D| {
                    tick(data, std::mem::take(&mut first));
                    TimeoutAction::ToDuration(period)
                })
                .map_err(|e| format!("load timer: {e}"))?;
            *timer = Some(token);
        }
        (false, Some(token)) => {
            handle.remove(token);
            *timer = None;
        }
        _ => {}
    }
    Ok(())
}

impl<D: Ticks + 'static> Timers<D> {
    pub fn new(handle: LoopHandle<'static, D>) -> Timers<D> {
        Timers { handle, fire: None, clock: None, items: None, gpu: None, proc_: None, frame: None, frame_firing: false }
    }

    /// The next time [`Ticks::menu_frame`] is called (`None`: no bar moves and none waits to hide, so there is no source).
    pub fn frame_at(&mut self, at: Option<Instant>) -> Result<(), String> {
        if self.frame_firing { return Ok(()); }
        if let Some(token) = self.frame.take() { self.handle.remove(token); }
        if let Some(at) = at {
            let token = self.handle.insert_source(Timer::from_deadline(at), |_, _, data: &mut D| {
                match data.menu_frame() { Some(next) => TimeoutAction::ToInstant(next), None => TimeoutAction::Drop }
            }).map_err(|e| format!("menu frame timer: {e}"))?;
            self.frame = Some(token);
        }
        Ok(())
    }
    /// [`Ticks::menu_frame`] begins (`firing`) or has ended; `kept`: it named a next time, so the source lives on. A source that
    /// drops itself is forgotten here: its token must not be removed again.
    pub fn frame_firing(&mut self, firing: bool, kept: bool) {
        self.frame_firing = firing;
        if !firing && !kept { self.frame = None; }
    }

    /// Make the registered timers equal to what is wanted.
    pub fn sync(&mut self, want_fire: bool, want_clock: bool, item_period: Option<u32>, loads: Loads) -> Result<(), String> {
        match (want_fire, self.fire) {
            (true, None) => {
                let mut next = Instant::now() + FIRE_STEP;
                let token = self
                    .handle
                    .insert_source(Timer::from_duration(FIRE_STEP), move |now, _, data: &mut D| {
                        data.fire_tick();
                        next += FIRE_STEP;
                        if next <= now {
                            next = now + FIRE_STEP;
                        }
                        TimeoutAction::ToInstant(next)
                    })
                    .map_err(|e| format!("fire timer: {e}"))?;
                self.fire = Some(token);
            }
            (false, Some(token)) => {
                self.handle.remove(token);
                self.fire = None;
            }
            _ => {}
        }
        match (want_clock, self.clock) {
            (true, None) => {
                let fd = new_wall_fd(next_deadline(wall_since_epoch())).map_err(|e| format!("clock timerfd: {e}"))?;
                let token = self
                    .handle
                    .insert_source(Generic::new(fd, Interest::READ, Mode::Level), |_, fd, data: &mut D| {
                        let wake = match read_wake(fd.as_fd()) {
                            Ok(w) => w,
                            Err(e) => {
                                log::error("timer-failed", &[("error", &format!("clock timerfd read: {e}"))]);
                                WallWake::Spurious
                            }
                        };
                        let out = on_wall_wake(wake, wall_since_epoch());
                        if let Some(at) = out.rearm
                            && let Err(e) = arm(fd.as_fd(), at)
                        {
                            log::error("timer-failed", &[("error", &format!("clock timerfd arm: {e}"))]);
                        }
                        if wake == WallWake::Jumped {
                            log::info("clock-jump", &[("action", "redraw-now")]);
                            data.clock_jumped();
                        }
                        if out.items {
                            data.item_tick();
                        }
                        if out.tick {
                            data.clock_tick();
                        }
                        Ok(PostAction::Continue)
                    })
                    .map_err(|e| format!("clock timer: {e}"))?;
                self.clock = Some(token);
            }
            (false, Some(token)) => {
                self.handle.remove(token);
                self.clock = None;
            }
            _ => {}
        }
        match (item_period, self.items) {
            (Some(p), Some((q, _))) if p == q => {}
            (Some(p), old) => {
                if let Some((_, token)) = old {
                    self.handle.remove(token);
                    self.items = None;
                }
                let token = self.item_timer(p)?;
                self.items = Some((p, token));
            }
            (None, Some((_, token))) => {
                self.handle.remove(token);
                self.items = None;
            }
            (None, None) => {}
        }
        sync_load(&self.handle, &mut self.gpu, loads.gpu, Duration::from_millis(gpu::PERIOD_MS), |data, _| data.gpu_tick())?;
        sync_load(&self.handle, &mut self.proc_, loads.proc_, Duration::from_millis(proc::PERIOD_MS), D::proc_tick)
    }

    fn item_timer(&self, period_ms: u32) -> Result<RegistrationToken, String> {
        self.handle
            .insert_source(Timer::from_duration(until_next_period(wall_since_epoch(), period_ms)), move |_, _, data: &mut D| {
                data.item_tick();
                TimeoutAction::ToDuration(until_next_period(wall_since_epoch(), period_ms))
            })
            .map_err(|e| format!("item timer: {e}"))
    }

    /// The wall clock was set, or the machine slept: the item timer's deadline was counted from the old time, so it is
    /// registered again from the clock as it is now.
    pub fn realign_items(&mut self) -> Result<(), String> {
        let Some((period_ms, token)) = self.items.take() else { return Ok(()) };
        self.handle.remove(token);
        self.items = Some((period_ms, self.item_timer(period_ms)?));
        Ok(())
    }

    /// The period (ms) of the registered item timer.
    pub fn items_registered(&self) -> Option<u32> {
        self.items.map(|(p, _)| p)
    }

    pub fn fire_registered(&self) -> bool {
        self.fire.is_some()
    }

    pub fn clock_registered(&self) -> bool {
        self.clock.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use calloop::EventLoop;

    #[derive(Default)]
    struct Counter {
        fire: u32,
        clock: u32,
        items: u32,
        gpu: u32,
        /// `first` of every reading
        proc_: Vec<bool>,
    }
    impl Ticks for Counter {
        fn gpu_tick(&mut self) {
            self.gpu += 1;
        }
        fn proc_tick(&mut self, first: bool) {
            self.proc_.push(first);
        }
        fn item_tick(&mut self) {
            self.items += 1;
        }
        fn fire_tick(&mut self) {
            self.fire += 1;
        }
        fn clock_tick(&mut self) {
            self.clock += 1;
        }
    }

    // parity: G1-058 parity: ITM-017
    #[test]
    fn the_clock_waits_for_the_next_wall_second_plus_8_ms() {
        let at = |s: u64, ms: u64| until_next_second(Duration::from_millis(s * 1000 + ms));
        assert_eq!(at(1_700_000_000, 0), Duration::from_millis(1008));
        assert_eq!(at(1_700_000_000, 250), Duration::from_millis(758));
        assert_eq!(at(1_700_000_000, 999), Duration::from_millis(9));
        assert_eq!(at(1_700_000_000, 992), Duration::from_millis(16));
    }

    // parity: G1-058 parity: ITM-017 (M8)
    #[test]
    fn the_next_deadline_is_the_next_wall_second_plus_8_ms_absolute() {
        let at = |s: u64, ms: u64| next_deadline(Duration::from_millis(s * 1000 + ms));
        assert_eq!(at(1_700_000_000, 250), Duration::from_millis(1_700_000_001_008));
        assert_eq!(at(1_700_000_000, 999), Duration::from_millis(1_700_000_001_008));
        assert_eq!(at(1_700_000_000, 0), Duration::from_millis(1_700_000_001_008));
    }

    #[test]
    fn a_read_result_is_classified_as_expiry_jump_or_nothing() {
        assert_eq!(classify(Ok(8)), Ok(WallWake::Expired));
        assert_eq!(classify(Err(Errno::CANCELED)), Ok(WallWake::Jumped));
        assert_eq!(classify(Err(Errno::AGAIN)), Ok(WallWake::Spurious));
        assert_eq!(classify(Err(Errno::BADF)), Err(Errno::BADF));
    }

    /// Fake wall clock: the timer is armed for an absolute deadline, the clock then jumps; the wake after the jump draws at once and
    /// re-arms from the NEW time (forward: resume after a long sleep; backward: `date -s` into the past).
    #[test]
    fn a_wall_clock_jump_redraws_at_once_and_rearms_from_the_new_time() {
        let secs = |s: f64| Duration::from_secs_f64(s);
        // armed at 1000.25 -> deadline 1001.008
        let armed = next_deadline(secs(1000.25));
        assert_eq!(armed, Duration::from_millis(1_001_008));
        // the normal expiry at 1001.009
        let w = on_wall_wake(WallWake::Expired, secs(1001.009));
        assert_eq!(w, ClockWake { tick: true, items: false, rearm: Some(Duration::from_millis(1_002_008)) });
        // resume: the clock jumps forward one hour while the deadline was 1002.008: the kernel cancels the timer at the jump (1002.5 + 3600)
        let w = on_wall_wake(WallWake::Jumped, secs(4602.5));
        assert_eq!(w, ClockWake { tick: true, items: true, rearm: Some(Duration::from_millis(4_603_008)) });
        // backward: set into the past, the next deadline is in the new timeline, not 1 s after the old one
        let w = on_wall_wake(WallWake::Jumped, secs(500.4));
        assert_eq!(w, ClockWake { tick: true, items: true, rearm: Some(Duration::from_millis(501_008)) });
        // a wake with no data does nothing
        assert_eq!(on_wall_wake(WallWake::Spurious, secs(5.0)), ClockWake { tick: false, items: false, rearm: None });
    }

    /// The real fd: armed with the flags the kernel needs for `CANCEL_ON_SET`, expires at its deadline, and `EAGAIN` before it.
    #[test]
    fn the_real_timerfd_expires_at_its_absolute_wall_deadline() {
        let now = wall_since_epoch();
        let fd = new_wall_fd(now + Duration::from_millis(80)).expect("timerfd with ABSTIME|CANCEL_ON_SET");
        assert_eq!(read_wake(fd.as_fd()), Ok(WallWake::Spurious), "not yet");
        std::thread::sleep(Duration::from_millis(160));
        assert_eq!(read_wake(fd.as_fd()), Ok(WallWake::Expired));
        assert_eq!(read_wake(fd.as_fd()), Ok(WallWake::Spurious), "one shot");
        arm(fd.as_fd(), next_deadline(wall_since_epoch())).expect("re-arm");
    }

    fn run_for(event_loop: &mut EventLoop<'static, Counter>, data: &mut Counter, ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            event_loop.dispatch(Some(end.saturating_duration_since(Instant::now())), data).expect("dispatch");
        }
    }

    // parity: STR-012 parity: LIF-007
    #[test]
    fn the_fire_timer_runs_at_60_ms_only_while_wanted_and_sync_is_idempotent() {
        let mut event_loop: EventLoop<'static, Counter> = EventLoop::try_new().expect("loop");
        let mut timers = Timers::new(event_loop.handle());
        let mut data = Counter::default();
        run_for(&mut event_loop, &mut data, 150);
        assert_eq!((data.fire, data.clock), (0, 0), "nothing wanted: nothing runs");
        timers.sync(true, false, None, Loads::default()).expect("sync");
        timers.sync(true, false, None, Loads::default()).expect("sync twice");
        assert_eq!(FIRE_STEP, Duration::from_millis(60));
        assert!(timers.fire_registered() && !timers.clock_registered());
        let deadline = Instant::now() + Duration::from_secs(5);
        while data.fire == 0 && Instant::now() < deadline {
            event_loop.dispatch(Some(deadline.saturating_duration_since(Instant::now())), &mut data).expect("dispatch");
        }
        assert_eq!(data.fire, 1, "one timer fires after sync is called twice");
        timers.sync(false, false, None, Loads::default()).expect("sync");
        let stopped_at = data.fire;
        run_for(&mut event_loop, &mut data, 300);
        assert_eq!(data.fire, stopped_at, "removed timer does not fire");
        assert!(!timers.fire_registered());
    }

    #[test]
    fn a_load_is_read_at_once_when_it_is_seen_and_not_at_all_when_it_is_not() {
        let mut event_loop: EventLoop<'static, Counter> = EventLoop::try_new().expect("loop");
        let mut timers = Timers::new(event_loop.handle());
        let mut data = Counter::default();
        timers.sync(false, false, None, Loads { gpu: true, proc_: false }).expect("sync");
        timers.sync(false, false, None, Loads { gpu: true, proc_: false }).expect("sync twice");
        run_for(&mut event_loop, &mut data, 100);
        assert_eq!((data.gpu, data.proc_.len()), (1, 0), "one timer, its first reading at once; the other load is not read");
        timers.sync(false, false, None, Loads::default()).expect("sync");
        run_for(&mut event_loop, &mut data, gpu::PERIOD_MS + 200);
        assert_eq!((data.gpu, data.proc_.len()), (1, 0), "nobody sees it: nothing is read");
        timers.sync(false, false, None, Loads { gpu: true, proc_: true }).expect("sync");
        run_for(&mut event_loop, &mut data, 100);
        assert_eq!((data.gpu, data.proc_.len()), (2, 1), "seen again: read anew at once");
        run_for(&mut event_loop, &mut data, proc::PERIOD_MS + 100);
        timers.sync(false, false, None, Loads::default()).expect("sync");
        timers.sync(false, false, None, Loads { gpu: false, proc_: true }).expect("sync");
        run_for(&mut event_loop, &mut data, 100);
        assert_eq!(data.proc_, [true, false, true], "the first reading of every spell is told apart");
    }

    #[test]
    fn the_item_timer_waits_for_the_next_period_boundary_plus_8_ms() {
        let at = |s: u64, ms: u64, p: u32| until_next_period(Duration::from_millis(s * 1000 + ms), p);
        assert_eq!(at(1_700_000_000, 0, 500), Duration::from_millis(508));
        assert_eq!(at(1_700_000_000, 250, 500), Duration::from_millis(258));
        assert_eq!(at(1_700_000_000, 700, 1000), Duration::from_millis(308));
        assert_eq!(at(1_700_000_000, 700, 500), Duration::from_millis(308));
    }

    #[test]
    fn the_item_timer_runs_only_for_a_period_and_follows_a_change_of_it() {
        let mut event_loop: EventLoop<'static, Counter> = EventLoop::try_new().expect("loop");
        let mut timers = Timers::new(event_loop.handle());
        let mut data = Counter::default();
        run_for(&mut event_loop, &mut data, 200);
        assert_eq!(data.items, 0, "no item wants a tick: nothing runs");
        timers.sync(false, false, Some(100), Loads::default()).expect("sync");
        timers.sync(false, false, Some(100), Loads::default()).expect("sync twice");
        assert_eq!(timers.items_registered(), Some(100));
        run_for(&mut event_loop, &mut data, 520);
        assert!((4..=6).contains(&data.items), "ticks in 520 ms at 100 ms: {}", data.items);
        timers.sync(false, false, Some(1000), Loads::default()).expect("a longer period replaces the timer");
        assert_eq!(timers.items_registered(), Some(1000));
        timers.sync(false, false, None, Loads::default()).expect("sync");
        let stopped = data.items;
        run_for(&mut event_loop, &mut data, 1200);
        assert_eq!(data.items, stopped);
        assert_eq!(timers.items_registered(), None);
    }

    #[test]
    fn a_realigned_item_timer_is_still_one_timer_of_the_same_period() {
        let mut event_loop: EventLoop<'static, Counter> = EventLoop::try_new().expect("loop");
        let mut timers = Timers::new(event_loop.handle());
        let mut data = Counter::default();
        timers.realign_items().expect("nothing registered");
        assert_eq!(timers.items_registered(), None);
        timers.sync(false, false, Some(100), Loads::default()).expect("sync");
        timers.realign_items().expect("realign");
        assert_eq!(timers.items_registered(), Some(100));
        run_for(&mut event_loop, &mut data, 520);
        assert!((4..=6).contains(&data.items), "ticks in 520 ms at 100 ms: {}", data.items);
    }

    // parity: G1-058
    #[test]
    fn the_clock_timer_fires_on_the_boundary_and_stops_when_not_wanted() {
        let mut event_loop: EventLoop<'static, Counter> = EventLoop::try_new().expect("loop");
        let mut timers = Timers::new(event_loop.handle());
        let mut data = Counter::default();
        timers.sync(false, true, None, Loads::default()).expect("sync");
        let started = Instant::now();
        run_for(&mut event_loop, &mut data, 2_300);
        let elapsed = started.elapsed();
        // at least one and at most three boundaries fall into 2.3 s
        assert!((1..=3).contains(&data.clock), "clock ticks in {elapsed:?}: {}", data.clock);
        timers.sync(false, false, None, Loads::default()).expect("sync");
        let stopped_at = data.clock;
        run_for(&mut event_loop, &mut data, 1_200);
        assert_eq!(data.clock, stopped_at);
        assert!(!timers.clock_registered());
    }
}
