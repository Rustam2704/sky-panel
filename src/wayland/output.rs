//! Outputs: one panel per `wl_output`, a role per panel, and the roster of what is on screen (step 1.2).
//!
//! Identity is the connector name the compositor sends on THE `wl_output` the panel's layer surface is bound to
//! (`wl_output.name`, v4; xdg-output name for older servers, both through sctk). There is no screen index and no
//! stored mapping between a panel and an output, so the stale-index state of the original (P46: after disable/enable
//! `panel.screen` stays 0 while `screenForConnector` says 1) and the wrong `Screen.name` at start (P50) cannot exist.
//!
//! Original behaviour kept (inventory OUT-001..OUT-009):
//! * role: `eDP-*` is `main`, every other connector is `copy` (sky-panel.js:202); the internal output off leaves
//!   copies only (clamshell, test_sky_panel_js.py:164);
//! * a panel appears for every output the compositor announces, with its final values at once (R5 3: +229 ms on re-plug);
//! * a removed output takes its panel with it (R5 3); `closed` on a layer surface ends that panel's state completely and, if the
//!   output is still announced, the panel is created again once through the normal `add_panel` (review A4); if the output is
//!   gone, a returning output is a new `wl_output` global and gets a new panel. No timer, no retry;
//! * sleep/resume: the original has no code (R1 4.2); here every `configure` redraws, which is the only thing a resume
//!   needs, and an output that came back is simply a new global.

use smithay_client_toolkit::output::{OutputHandler, OutputState};
use wayland_client::protocol::wl_output;
use wayland_client::{Connection, QueueHandle};

use super::app::App;
use crate::log;

/// Role of the panel on one output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// the internal output's panel: publishes `panel-screen.json` and the digits, its dock lists all windows
    Main,
    /// every other output: same items, dock filtered by screen, publishes no `panel-screen.json`
    Copy,
}

impl Role {
    /// `eDP-*` is main (sky-panel.js:202); `internal` is the bench seam `SKY_FAKE_INTERNAL_OUTPUT`.
    pub fn of(connector: &str, internal: &[String]) -> Role {
        if connector.starts_with("eDP-") || internal.iter().any(|n| n == connector) {
            Role::Main
        } else {
            Role::Copy
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Main => "main",
            Role::Copy => "copy",
        }
    }
}

/// What is on screen: connector names by role.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Roster {
    pub mains: Vec<String>,
    pub copies: Vec<String>,
}

impl Roster {
    /// Build from `(connector name, role)` pairs; names sorted so the same set always gives the same roster.
    pub fn of<'a>(panels: impl IntoIterator<Item = (&'a str, Role)>) -> Roster {
        let mut r = Roster::default();
        for (name, role) in panels {
            match role {
                Role::Main => r.mains.push(name.to_string()),
                Role::Copy => r.copies.push(name.to_string()),
            }
        }
        r.mains.sort();
        r.copies.sort();
        r
    }

    /// Panels exist but none is main: the internal output is off (lid closed) and only external ones are left.
    pub fn clamshell(&self) -> bool {
        self.mains.is_empty() && !self.copies.is_empty()
    }

    pub fn len(&self) -> usize {
        self.mains.len() + self.copies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// One line for the log: `main=a,b copies=c clamshell=false`.
    pub fn fields(&self) -> [(&'static str, String); 4] {
        let list = |v: &[String]| if v.is_empty() { "none".to_string() } else { v.join(",") };
        [
            ("main", list(&self.mains)),
            ("copies", list(&self.copies)),
            ("count", self.len().to_string()),
            ("clamshell", self.clamshell().to_string()),
        ]
    }
}

/// What follows a `zwlr_layer_surface_v1.closed` (review A4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterClosed {
    /// the compositor still announces the output: the panel is created again once, by the same function as for a new output
    Recreate,
    /// the output is gone: its removal (or its return as a new global) goes the normal output path
    WaitForOutput,
}

/// `closed` arrived while the output is `still_announced` or not.
pub fn after_closed(still_announced: bool) -> AfterClosed {
    if still_announced { AfterClosed::Recreate } else { AfterClosed::WaitForOutput }
}

/// Who reads what a screen is called or where it is, and is told when the compositor says something new of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Follower {
    /// the panel's own name and role, and everything kept under the name
    Name,
    /// the rect the kickoff host declares to plasmashell
    Kickoff,
    /// The dock of "each screen its own" (`by_screen`) shows a window on the screen that lies under it. The new places of the windows
    /// may have been told before the new place of the screen, so it does not wait for a window to change.
    Dock,
    /// the fullscreen list names screens: a late name can change the verdict
    Fullscreen,
    Timers,
}

/// Who follows an `update_output` of a screen that has its panel, in this order. `known`: the name the panel has; `told`: the one the
/// compositor gives now. What else changed (the place, the size, the scale) is not said, so an update without a new name is a move.
pub fn after_update(known: Option<&str>, told: Option<&str>) -> &'static [Follower] {
    if told.is_some() && told != known {
        &[Follower::Name, Follower::Kickoff, Follower::Dock, Follower::Fullscreen]
    } else {
        &[Follower::Kickoff, Follower::Dock, Follower::Timers]
    }
}

impl App {
    /// `zwlr_layer_surface_v1.closed` of panel `id`: its state is destroyed whole, then the creation path runs again if the output is
    /// still bound.
    pub(crate) fn panel_closed(&mut self, qh: &QueueHandle<App>, id: u32) {
        let Some(output) = self.panels.iter().find(|p| p.id == id).map(|p| p.output.clone()) else { return };
        self.remove_panel_of(&output, "closed");
        if after_closed(self.output_state.info(&output).is_some()) == AfterClosed::Recreate {
            self.add_panel(qh, output);
        }
        // the panel that was not on screen is gone (or is being created again: then it is waited for)
        self.check_ready(None);
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.add_panel(qh, output);
    }

    /// Mode/scale/geometry changes need nothing here for the panel itself (the logical size comes with `configure`, the scale with
    /// `preferred_scale`) except a name that was not known when the output was announced; the kickoff host is told the new logical
    /// rect (a moved or rescaled output moves the available rect declared to plasmashell, review R-14).
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.refresh_name(&output);
        // 2.4b: a moved output changes the range check of the popup underline
        self.popup_resync();
    }

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.remove_panel_of(&output, "output-gone");
        // sctk still lists the output while this runs
        self.check_ready(Some(&output));
    }
}

/// The roster line is logged by the app after every change; the helper keeps the call sites short.
pub(crate) fn log_roster(roster: &Roster) {
    let fields = roster.fields();
    let refs: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
    log::info("outputs", &refs);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roster(panels: &[(&str, &[String])]) -> Roster {
        Roster::of(panels.iter().map(|(n, internal)| (*n, Role::of(n, internal))))
    }

    /// parity: OUT-001
    #[test]
    fn edp_is_main_everything_else_copy() {
        assert_eq!(Role::of("eDP-1", &[]), Role::Main);
        assert_eq!(Role::of("eDP-2", &[]), Role::Main);
        for copy in ["DP-1", "HDMI-A-1", "Virtual-0", "DP-eDP-1", "edp-1", "eDP1", ""] {
            assert_eq!(Role::of(copy, &[]), Role::Copy, "{copy}");
        }
        // the bench seam adds names, never removes eDP-*
        let internal = vec!["Virtual-0".to_string()];
        assert_eq!(Role::of("Virtual-0", &internal), Role::Main);
        assert_eq!(Role::of("Virtual-1", &internal), Role::Copy);
        assert_eq!(Role::of("eDP-1", &internal), Role::Main);
    }

    /// parity: OUT-006 (test_clamshell_has_copy_only)
    #[test]
    fn clamshell_is_copy_only() {
        let r = roster(&[("DP-1", &[])]);
        assert!(r.clamshell());
        assert_eq!((r.mains.len(), r.copies.len()), (0, 1));
        let normal = roster(&[("eDP-1", &[]), ("DP-1", &[])]);
        assert!(!normal.clamshell());
        assert_eq!(normal.mains, vec!["eDP-1".to_string()]);
        assert!(!Roster::default().clamshell(), "no panel at all is not clamshell");
    }

    /// parity: OUT-002, OUT-003, OUT-005: the roster is a function of the set of live outputs, in any order, any number
    /// (three outputs: the bench cannot add a third output, the model can)
    #[test]
    fn roster_depends_only_on_the_set_of_outputs() {
        let a = roster(&[("eDP-1", &[]), ("DP-1", &[]), ("DP-2", &[])]);
        let b = roster(&[("DP-2", &[]), ("eDP-1", &[]), ("DP-1", &[])]);
        assert_eq!(a, b);
        assert_eq!(a.len(), 3);
        // unplug internal, re-plug it, unplug a copy: always exactly what is present
        let without_main = roster(&[("DP-1", &[]), ("DP-2", &[])]);
        assert!(without_main.clamshell() && without_main.len() == 2);
        assert_eq!(roster(&[("eDP-1", &[]), ("DP-1", &[]), ("DP-2", &[])]), a);
        let only_internal = roster(&[("eDP-1", &[])]);
        assert!(!only_internal.clamshell() && only_internal.len() == 1);
        assert!(roster(&[]).is_empty());
    }

    /// review A4: closed with the output still announced asks for one re-creation, with the output gone for none
    #[test]
    fn closed_recreates_only_while_the_output_is_announced() {
        assert_eq!(after_closed(true), AfterClosed::Recreate);
        assert_eq!(after_closed(false), AfterClosed::WaitForOutput);
    }

    // the dock heard of a screen's new place only when a window changed too
    #[test]
    fn the_dock_follows_every_update_of_a_screen() {
        for (known, told) in [(Some("DP-1"), Some("DP-1")), (Some("DP-1"), None), (None, None), (None, Some("DP-1")), (Some("DP-1"), Some("DP-2"))] {
            let followers = after_update(known, told);
            assert!(followers.contains(&Follower::Dock), "{known:?} -> {told:?}");
            assert_eq!(followers.contains(&Follower::Name), told.is_some() && known != told, "{known:?} -> {told:?}");
            // the kickoff host and the dock know the screen by the name it has now
            assert!(!followers[1..].contains(&Follower::Name));
        }
    }

    #[test]
    fn log_fields_name_the_roles() {
        let r = roster(&[("eDP-1", &[]), ("DP-1", &[])]);
        let f = r.fields();
        assert_eq!(f[0], ("main", "eDP-1".to_string()));
        assert_eq!(f[1], ("copies", "DP-1".to_string()));
        assert_eq!(f[3], ("clamshell", "false".to_string()));
        assert_eq!(Roster::default().fields()[0].1, "none");
    }
}
