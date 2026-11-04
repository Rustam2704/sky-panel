//! The timers of the single calloop loop (step 1.4): the 60 ms fire clock and the wall-second clock.
//!
//! Both exist only while something needs them. [`Timers::sync`] is the one place that registers or removes them, it is
//! idempotent, and the owner calls it after every fact that can change the answer (a panel appears or goes, a fire verdict
//! changes, the fire index changes). With neither wanted nothing is registered and the loop sleeps in `poll` with no timeout:
//! zero wake-ups. There is no timer "just in case" and no timer that stops itself (state belongs to the owner, not to the callback).
//!
//! * Fire: `Timer { interval: 60 }` of the strip (IND:481). Deadlines advance by exactly 60 ms from the previous deadline (no drift
//!   from callback time); a loop that fell behind does not fire a burst, the next deadline is one step after now.
//! * Clock: aligned to the wall second, `delay = period - (now_ms % period) + 8` (genmond `Panel.tick`, GM:273-281; period 1000),
//!   re-armed from the wall clock every time, so a jump of the system time (resume, DST, `date -s`) is seen at the next tick,
//!   at most one second later. M8 asks for a `timerfd` on `CLOCK_REALTIME` with `TFD_TIMER_CANCEL_ON_SET`, which would make the jump
//!   immediate; neither `libc` nor `rustix` is a dependency of this crate and `Cargo.toml` is not part of this step, so the bound
//!   stays "one tick" (recorded as M-31).

use std::time::{Duration, Instant};

use calloop::timer::{TimeoutAction, Timer};
use calloop::{LoopHandle, RegistrationToken};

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

/// What the timers call.
pub trait Ticks {
    /// One 60 ms step of the fire.
    fn fire_tick(&mut self);
    /// A wall second.
    fn clock_tick(&mut self);
}

pub struct Timers<D: 'static> {
    handle: LoopHandle<'static, D>,
    fire: Option<RegistrationToken>,
    clock: Option<RegistrationToken>,
}

impl<D: Ticks + 'static> Timers<D> {
    pub fn new(handle: LoopHandle<'static, D>) -> Timers<D> {
        Timers { handle, fire: None, clock: None }
    }

    /// Make the registered timers equal to what is wanted.
    pub fn sync(&mut self, want_fire: bool, want_clock: bool) -> Result<(), String> {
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
                let token = self
                    .handle
                    .insert_source(Timer::from_duration(until_next_second(wall_since_epoch())), |_, _, data: &mut D| {
                        data.clock_tick();
                        TimeoutAction::ToDuration(until_next_second(wall_since_epoch()))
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
        Ok(())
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
    }
    impl Ticks for Counter {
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
        timers.sync(true, false).expect("sync");
        timers.sync(true, false).expect("sync twice");
        assert!(timers.fire_registered() && !timers.clock_registered());
        run_for(&mut event_loop, &mut data, 500);
        // 60 ms steps: 500 ms holds 8 ticks; allow scheduling slack of one either way
        assert!((7..=9).contains(&data.fire), "fire ticks in 500 ms: {}", data.fire);
        timers.sync(false, false).expect("sync");
        let stopped_at = data.fire;
        run_for(&mut event_loop, &mut data, 300);
        assert_eq!(data.fire, stopped_at, "removed timer does not fire");
        assert!(!timers.fire_registered());
    }

    // parity: G1-058
    #[test]
    fn the_clock_timer_fires_on_the_boundary_and_stops_when_not_wanted() {
        let mut event_loop: EventLoop<'static, Counter> = EventLoop::try_new().expect("loop");
        let mut timers = Timers::new(event_loop.handle());
        let mut data = Counter::default();
        timers.sync(false, true).expect("sync");
        let started = Instant::now();
        run_for(&mut event_loop, &mut data, 2_300);
        let elapsed = started.elapsed();
        // at least one and at most three boundaries fall into 2.3 s
        assert!((1..=3).contains(&data.clock), "clock ticks in {elapsed:?}: {}", data.clock);
        timers.sync(false, false).expect("sync");
        let stopped_at = data.clock;
        run_for(&mut event_loop, &mut data, 1_200);
        assert_eq!(data.clock, stopped_at);
        assert!(!timers.clock_registered());
    }
}
