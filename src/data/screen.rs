//! Screen-off input per output (step 1.7, plan M2).
//!
//! Original (`sky-genmond:557-588`, G1-124..G1-128, G1-154): `connector_dpms(name)` reads `/sys/class/drm/card*-<name>/dpms`
//! of a connected connector, and the wallpaper thread re-reads it once a second while any screen is off, because "KWin's
//! scripting API exposes neither dpmsState nor a dpmsStateChanged signal" (genmond:576).
//!
//! Event source found (not copied: the poll): KWin 6.8.2 still ships `org_kde_kwin_dpms_manager` v1 (`src/wayland/dpms.cpp`).
//! `get(wl_output)` creates an `org_kde_kwin_dpms` that pushes `supported`, `mode`, `done` at once (the start state, no
//! probe) and again, ended by `done`, on every `BackendOutput::dpmsModeChanged` (dpms.cpp:79-86). `mode` is `On` (0) or
//! `Off` (3): KWin maps every non-On to Off (dpms.cpp:125-129). The original never bound this global (R5 globals table:
//! "not bound"). Not found: a D-Bus signal (powerdevil only issues requests), DRM uevents carry connector hotplug, not
//! DPMS (checked in KWin: `drm_output.cpp` sets the property, no uevent for it).

use std::collections::BTreeMap;

use crate::start::Hooks;

/// `org_kde_kwin_dpms.mode`: `On` = 0; 1 (standby), 2 (suspend) and 3 (off) all mean "screen is not lit".
pub fn mode_is_off(mode: u32) -> bool {
    mode != 0
}

/// A change of one output's lit state, as the panel acts on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub key: u32,
    pub was_off: bool,
    pub now_off: bool,
}

impl Change {
    /// `woke = SCREEN["off"] and not screen_off` (genmond:693): the transition that re-runs the items.
    pub fn woke(&self) -> bool {
        self.was_off && !self.now_off
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Power {
    /// `mode` received but not yet closed by `done`
    pending: Option<bool>,
    /// last committed state; `None` until the first `done`
    off: Option<bool>,
}

/// The lit state per panel (key = panel id), fed by `org_kde_kwin_dpms` events.
#[derive(Debug, Default)]
pub struct ScreenPower {
    outputs: BTreeMap<u32, Power>,
}

impl ScreenPower {
    pub fn new() -> ScreenPower {
        ScreenPower::default()
    }

    /// An output got its `org_kde_kwin_dpms` object.
    pub fn track(&mut self, key: u32) {
        self.outputs.entry(key).or_default();
    }

    /// The output went away: its last word goes with it.
    pub fn forget(&mut self, key: u32) {
        self.outputs.remove(&key);
    }

    /// `org_kde_kwin_dpms.mode`
    pub fn mode(&mut self, key: u32, mode: u32) {
        if let Some(p) = self.outputs.get_mut(&key) {
            p.pending = Some(mode_is_off(mode));
        }
    }

    /// `org_kde_kwin_dpms.done`: the state pushed since the last `done` is complete.
    pub fn done(&mut self, key: u32) -> Option<Change> {
        let p = self.outputs.get_mut(&key)?;
        let now_off = p.pending.take()?;
        let was_off = p.off.unwrap_or(false);
        let first = p.off.is_none();
        p.off = Some(now_off);
        // the first `done` is the start state, not a change: an output that starts dark is not a "wake" and a lit one is not news
        if (!first && was_off != now_off) || (first && now_off) { Some(Change { key, was_off, now_off }) } else { None }
    }

    /// The compositor's word for this output; `None` when it has not spoken (no DPMS global, no `done` yet).
    pub fn reported_off(&self, key: u32) -> Option<bool> {
        self.outputs.get(&key).and_then(|p| p.off)
    }

    /// Every screen is off: nobody sees what the panel would read and draw.
    pub fn all_off(&self) -> bool {
        !self.outputs.is_empty() && self.outputs.values().all(|p| p.off == Some(true))
    }

    /// The state the panel on `key` (connector `name`) acts on. With `SKY_VIRTUAL_OUTPUT=1` the fake hook of the original
    /// decides (genmond:559-567); otherwise the compositor's report.
    pub fn is_off(&self, key: u32, name: Option<&str>, hooks: &Hooks) -> Option<bool> {
        if hooks.virtual_output {
            return Some(hooks.fake_screen_off.is_off(name.unwrap_or("")));
        }
        self.reported_off(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::start::FakeScreenOff;

    fn feed(p: &mut ScreenPower, key: u32, mode: u32) -> Option<Change> {
        p.mode(key, mode);
        p.done(key)
    }

    #[test]
    fn all_off_needs_the_word_of_every_screen() {
        let mut p = ScreenPower::new();
        assert!(!p.all_off(), "no screen has spoken");
        p.track(1);
        p.track(2);
        feed(&mut p, 1, 3);
        assert!(!p.all_off(), "the second one has not said anything");
        feed(&mut p, 2, 3);
        assert!(p.all_off());
        feed(&mut p, 1, 0);
        assert!(!p.all_off());
        p.forget(1);
        assert!(p.all_off());
    }

    #[test]
    fn modes_off_means_anything_but_on() {
        assert!(!mode_is_off(0));
        assert!(mode_is_off(1) && mode_is_off(2) && mode_is_off(3));
    }

    // parity: G1-124 parity: G1-128
    #[test]
    fn start_state_is_taken_without_a_probe_and_without_a_wake() {
        let mut p = ScreenPower::new();
        p.track(1);
        assert_eq!(p.reported_off(1), None);
        // lit at start: nothing to act on
        assert_eq!(feed(&mut p, 1, 0), None);
        assert_eq!(p.reported_off(1), Some(false));
        // dark at start: reported as a change into off, never as a wake
        p.track(2);
        let c = feed(&mut p, 2, 3).expect("dark start is a state to act on");
        assert!(c.now_off && !c.woke());
        assert_eq!(p.reported_off(2), Some(true));
    }

    // parity: G1-146 parity: G1-147 parity: G1-049
    #[test]
    fn off_then_on_is_a_wake_and_repeats_are_not_changes() {
        let mut p = ScreenPower::new();
        p.track(1);
        feed(&mut p, 1, 0);
        let off = feed(&mut p, 1, 3).expect("off");
        assert!(off.now_off && !off.was_off && !off.woke());
        assert_eq!(feed(&mut p, 1, 3), None);
        assert_eq!(feed(&mut p, 1, 1), None, "standby after off is still off");
        let on = feed(&mut p, 1, 0).expect("on");
        assert!(on.woke());
        assert_eq!(feed(&mut p, 1, 0), None);
    }

    #[test]
    fn a_mode_counts_only_when_done_closes_it() {
        let mut p = ScreenPower::new();
        p.track(1);
        feed(&mut p, 1, 0);
        p.mode(1, 3);
        assert_eq!(p.reported_off(1), Some(false), "pending is not committed");
        assert!(p.done(1).is_some());
        assert_eq!(p.reported_off(1), Some(true));
        assert_eq!(p.done(1), None, "a done without a mode changes nothing");
    }

    #[test]
    fn outputs_are_independent_and_forget_drops_the_last_word() {
        let mut p = ScreenPower::new();
        p.track(1);
        p.track(2);
        feed(&mut p, 1, 0);
        feed(&mut p, 2, 0);
        feed(&mut p, 2, 3);
        assert_eq!(p.reported_off(1), Some(false));
        assert_eq!(p.reported_off(2), Some(true));
        p.forget(2);
        assert_eq!(p.reported_off(2), None);
        assert_eq!(p.done(2), None);
        // events of an untracked key are dropped
        p.mode(9, 3);
        assert_eq!(p.done(9), None);
    }

    // parity: G1-123 parity: G1-127
    #[test]
    fn the_virtual_output_hook_replaces_the_compositor() {
        let mut p = ScreenPower::new();
        p.track(1);
        feed(&mut p, 1, 0);
        let mut h = Hooks::default();
        assert_eq!(p.is_off(1, Some("A"), &h), Some(false));
        h.virtual_output = true;
        assert_eq!(p.is_off(1, Some("A"), &h), Some(false));
        h.fake_screen_off = FakeScreenOff::All;
        assert_eq!(p.is_off(1, Some("A"), &h), Some(true));
        h.fake_screen_off = FakeScreenOff::Names(vec!["B".into()]);
        assert_eq!(p.is_off(1, Some("A"), &h), Some(false));
        assert_eq!(p.is_off(1, Some("B"), &h), Some(true));
    }
}
