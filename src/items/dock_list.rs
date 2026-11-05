//! The window list a slot shows on hover (`DockInteractions.qml` `listPopup`, `:200-300`) as a state machine, plus its geometry. Pure: time comes in as
//! milliseconds, the answers are [`Act`]s the Wayland side executes (arm or cancel a timer, map or unmap the window, redraw).
//!
//! The numbers are the QML's: `showDelay: 45` (`:27`), `dropMs: 25` (`:28`), the hide timer 120 ms (`:303`), rows 300 x 34 at a 36 px step with 6 px
//! of padding (`:205-211`, `:230-233`), the width 300 + 2 * 6, the height `max(34, 36 * n - 2) + 12`.
//!
//! Translated: `enter`/`exit` (`:156-159`), `dragStarted` (`:161`), the `showTimer`/`hideTimer` handlers (`:302-303`), `showList`/`hideList`
//! (`:279-300`), `refreshList` (`:123-127`), `slotGone` (`:129-137`), `openWindowMenu`/`windowMenuEnded` (`:176-184`), the `dropIn`/`dropOut`
//! animations (`:270-278`, `NumberAnimation` OutCubic / InCubic over `dropMs`) and the list's `HoverHandler` (`:224`).
//!
//! `Qt.callLater` in `showList` (`:281-285`) re-calls it once the group's children are ready; rows carry their children here, so the call runs at once.

use super::dock::{windows_of, WinRef};
use crate::data::tasks::{Key, TopRow};

/// `showDelay` (`:27`).
pub const SHOW_DELAY_MS: u32 = 45;
/// `hideTimer.interval` (`:303`).
pub const HIDE_DELAY_MS: u32 = 120;
/// `dropMs` (`:28`): both drop animations.
pub const DROP_MS: f64 = 25.0;
/// `ListRow`: `implicitWidth: 300; implicitHeight: 34` (`:207`).
pub const ROW_W: f64 = 300.0;
pub const ROW_H: f64 = 34.0;
/// `y: index * 36` (`:233`).
pub const ROW_STEP: f64 = 36.0;
/// `listWindow.pad` (`:239`).
pub const PAD: f64 = 6.0;
/// `RowLayout`: `leftMargin: 10; rightMargin: 6; spacing: 8` (`:215`); the icon is 22 x 22, the close button 24 x 24.
pub const ROW_LEFT: f64 = 10.0;
pub const ROW_RIGHT: f64 = 6.0;
pub const ROW_SPACING: f64 = 8.0;
pub const ICON: f64 = 22.0;
pub const CLOSE: f64 = 24.0;

/// Where a row's parts are, relative to the row's top-left corner.
pub const ICON_X: f64 = ROW_LEFT;
pub const TEXT_X: f64 = ROW_LEFT + ICON + ROW_SPACING;
pub const CLOSE_X: f64 = ROW_W - ROW_RIGHT - CLOSE;
/// The title's width (`Layout.fillWidth`): the row without both margins, the icon, the close button and the two gaps.
pub const TEXT_W: f64 = CLOSE_X - ROW_SPACING - TEXT_X;

/// The window's size: `implicitWidth: 300 + 2 * pad; implicitHeight: max(34, 36 * n - 2) + 2 * pad` (`:241`).
pub fn size(n: usize) -> (i32, i32) {
    ((ROW_W + 2.0 * PAD) as i32, ((ROW_H).max(ROW_STEP * n as f64 - 2.0) + 2.0 * PAD) as i32)
}

/// A row's rectangle in the window: `x: pad, y: pad + index * 36` (`:231-233`).
pub fn row_rect(i: usize) -> (f64, f64, f64, f64) {
    (PAD, PAD + ROW_STEP * i as f64, ROW_W, ROW_H)
}

/// The row under a point of the window (`None` in the padding and in the gap between two rows).
pub fn row_at(n: usize, p: (f64, f64)) -> Option<usize> {
    (0..n).find(|i| {
        let r = row_rect(*i);
        p.0 >= r.0 && p.0 < r.0 + r.2 && p.1 >= r.1 && p.1 < r.1 + r.3
    })
}

/// Is the point on the close button of row `i` (`:218-223`: the 24 x 24 item at the row's right margin, vertically centred)?
pub fn on_close_button(i: usize, p: (f64, f64)) -> bool {
    let r = row_rect(i);
    let (x, y) = (r.0 + CLOSE_X, r.1 + (ROW_H - CLOSE) / 2.0);
    p.0 >= x && p.0 < x + CLOSE && p.1 >= y && p.1 < y + CLOSE
}

/// Where a menu opened for row `i` hangs (`RightPosedTopAlignedPopup` of `windowMenu`, `:309`): the row's right edge and top, window coordinates.
pub fn window_menu_anchor(i: usize) -> (f64, f64) {
    let r = row_rect(i);
    (r.0 + r.2, r.1)
}

fn ease_out_cubic(t: f64) -> f64 {
    1.0 - (1.0 - t).powi(3)
}

fn ease_in_cubic(t: f64) -> f64 {
    t * t * t
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Anim {
    Idle,
    /// `dropIn`: from `from` to 0
    In { from: f64, start: f64 },
    /// `dropOut`: from `from` to `-height`, then the window goes
    Out { from: f64, start: f64 },
}

/// What the Wayland side does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    ArmShow,
    CancelShow,
    ArmHide,
    CancelHide,
    /// `listPopup.visible = true`
    Map,
    /// `listPopup.visible = false`
    Unmap,
    /// the rows, their light or the drop offset changed
    Redraw,
    /// a drop animation runs: ask for frames until [`ListModel::animating`] is false
    Animate,
    /// the list that is up changed its size (`wins`) or its slot (`anchorItem`): the same window is placed again
    Resize,
}

#[derive(Debug)]
pub struct ListModel {
    /// `selectedSlot` (a group parent the hover selected: its children are listed)
    pub selected: Option<Key>,
    /// `hoverSlot`
    pub hover: Option<Key>,
    /// `listPopup.anchorItem`
    pub anchor: Option<Key>,
    /// `listPopup.visible`
    pub visible: bool,
    /// `listPopup.wins`
    pub wins: Vec<WinRef>,
    /// `showTimer.slot`
    show_slot: Option<Key>,
    /// `listHover.hovered`
    pub list_hovered: bool,
    /// `windowMenuOpen`
    pub window_menu_open: bool,
    /// the row under the pointer (`hover.hovered` of `ListRow`)
    pub hover_row: Option<usize>,
    /// `drop.dropOffset`
    offset: f64,
    anim: Anim,
}

impl Default for ListModel {
    fn default() -> Self {
        ListModel { selected: None, hover: None, anchor: None, visible: false, wins: Vec::new(), show_slot: None, list_hovered: false, window_menu_open: false, hover_row: None, offset: 0.0, anim: Anim::Idle }
    }
}

impl ListModel {
    fn height(&self) -> f64 {
        f64::from(size(self.wins.len()).1)
    }

    /// `drop.dropOffset` now (the animation is sampled, not stepped).
    pub fn offset_at(&self, now: f64) -> f64 {
        match self.anim {
            Anim::Idle => self.offset,
            Anim::In { from, start } => from + (0.0 - from) * ease_out_cubic(((now - start) / DROP_MS).clamp(0.0, 1.0)),
            Anim::Out { from, start } => from + (-self.height() - from) * ease_in_cubic(((now - start) / DROP_MS).clamp(0.0, 1.0)),
        }
    }

    pub fn animating(&self) -> bool {
        self.anim != Anim::Idle
    }

    /// Freeze the offset at its value at `now` and stop (`NumberAnimation.stop()`).
    fn stop_anim(&mut self, now: f64) {
        self.offset = self.offset_at(now);
        self.anim = Anim::Idle;
    }

    /// `listPopup.visible = false; listPopup.anchorItem = null`: the ONE place where the list ends (`hideList(true)` and the end of
    /// `dropOut`). The window goes with it, and a destroyed window sends no leave, so what the pointer did over it ends here too
    /// (`listHover.hovered` and the rows' hover are false by themselves in the original once the Dialog is hidden).
    fn closed(&mut self) -> Vec<Act> {
        self.anim = Anim::Idle;
        self.visible = false;
        self.anchor = None;
        self.hover_row = None;
        self.list_hovered = false;
        vec![Act::Unmap]
    }

    /// A frame at `now`: an animation that ended leaves its value; `dropOut` ends with `listPopup.visible = false; anchorItem = null`
    /// (`ScriptAction`, `:277`).
    pub fn tick(&mut self, now: f64) -> Vec<Act> {
        match self.anim {
            Anim::Idle => Vec::new(),
            Anim::In { start, .. } if now - start >= DROP_MS => {
                self.offset = 0.0;
                self.anim = Anim::Idle;
                vec![Act::Redraw]
            }
            Anim::Out { start, .. } if now - start >= DROP_MS => {
                self.offset = -self.height();
                self.closed()
            }
            _ => vec![Act::Redraw],
        }
    }

    // ------------------------------------------------------------------------------------------------ hover

    /// `enter(slot)` (`:156`).
    pub fn enter(&mut self, slot: Option<Key>) -> Vec<Act> {
        self.selected = slot.clone();
        self.hover = slot.clone();
        self.show_slot = slot;
        // `hideTimer.stop(); showTimer.slot = slot; showTimer.restart()`
        vec![Act::CancelHide, Act::ArmShow]
    }

    /// `exit(slot)` (`:157-159`).
    pub fn exit(&mut self, slot: Option<&Key>) -> Vec<Act> {
        if self.hover.is_some() && self.hover.as_ref() == slot {
            self.hover = None;
            return vec![Act::CancelShow, Act::ArmHide];
        }
        Vec::new()
    }

    /// `dragStarted()` (`:161`): no list, no pending hover.
    pub fn drag_started(&mut self, now: f64) -> Vec<Act> {
        self.hover = None;
        let mut acts = vec![Act::CancelShow, Act::CancelHide];
        acts.extend(self.hide(true, now));
        acts
    }

    /// The first half of `click(...)` (`:163`): `showTimer.stop(); hideList(true)`.
    pub fn click_began(&mut self, now: f64) -> Vec<Act> {
        let mut acts = vec![Act::CancelShow];
        acts.extend(self.hide(true, now));
        acts
    }

    /// `listHover.onHoveredChanged` (`:224`).
    pub fn list_hover(&mut self, hovered: bool) -> Vec<Act> {
        if self.list_hovered == hovered {
            return Vec::new();
        }
        self.list_hovered = hovered;
        vec![if hovered { Act::CancelHide } else { Act::ArmHide }]
    }

    /// The pointer moved over the rows (`HoverHandler` of each `ListRow`).
    pub fn hover_row(&mut self, row: Option<usize>) -> Vec<Act> {
        if self.hover_row == row {
            return Vec::new();
        }
        self.hover_row = row;
        vec![Act::Redraw]
    }

    // ------------------------------------------------------------------------------------------------ the timers

    /// `showTimer.onTriggered: root.showList(slot)` (`:302`).
    pub fn show_fired(&mut self, rows: &[TopRow], ids: &[String], now: f64) -> Vec<Act> {
        match self.show_slot.clone() {
            Some(slot) => self.show(rows, ids, &slot, now),
            None => Vec::new(),
        }
    }

    /// `hideTimer.onTriggered: if (!listHover.hovered && !root.hoverSlot && !root.windowMenuOpen) root.hideList(false)` (`:303`).
    pub fn hide_fired(&mut self, now: f64) -> Vec<Act> {
        if !self.list_hovered && self.hover.is_none() && !self.window_menu_open { self.hide(false, now) } else { Vec::new() }
    }

    /// `showList(slot)` (`:279-292`).
    fn show(&mut self, rows: &[TopRow], ids: &[String], slot: &Key, now: f64) -> Vec<Act> {
        let Some(row) = rows.iter().find(|r| &r.key == slot) else { return Vec::new() };
        self.selected = Some(slot.clone());
        // `dropOut.stop()`
        if matches!(self.anim, Anim::Out { .. }) {
            self.stop_anim(now);
        }
        let moved = !self.visible || self.anchor.as_ref() != Some(slot);
        self.anchor = Some(slot.clone());
        let old = self.wins.len();
        self.wins = windows_of(rows, row.index, Some(row.index), ids);
        if self.wins.is_empty() {
            return self.hide(false, now);
        }
        let mut acts = Vec::new();
        if !moved {
            // `dropIn.start()` only; the list stays where it is
            self.anim = Anim::In { from: self.offset_at(now), start: now };
            if self.wins.len() != old {
                acts.push(Act::Resize);
            }
            acts.push(Act::Animate);
            return acts;
        }
        // `dropIn.stop(); drop.dropOffset = -implicitHeight; listPopup.visible = true; dropIn.start()`
        self.anim = Anim::Idle;
        self.offset = -self.height();
        self.anim = Anim::In { from: self.offset, start: now };
        self.hover_row = None;
        // The Dialog is ONE object: `visible = true` on a list that is already up changes nothing, its new `anchorItem` moves it
        // (`visualParent`) and the new `wins` resize it. Only a hidden list is mapped.
        let first = if self.visible { Act::Resize } else { Act::Map };
        self.visible = true;
        vec![first, Act::Animate]
    }

    /// `hideList(now)` (`:293-300`).
    pub fn hide(&mut self, now_flag: bool, now: f64) -> Vec<Act> {
        // `dropIn.stop()`
        if matches!(self.anim, Anim::In { .. }) {
            self.stop_anim(now);
        }
        if !self.visible {
            self.anchor = None;
            return Vec::new();
        }
        if now_flag {
            return self.closed();
        }
        if matches!(self.anim, Anim::Out { .. }) {
            return Vec::new();
        }
        self.anim = Anim::Out { from: self.offset_at(now), start: now };
        vec![Act::Animate]
    }

    // ------------------------------------------------------------------------------------------------ the model changed

    /// `changed()` -> `refreshList()` (`:123-127`): the rows moved under an open list.
    pub fn refresh(&mut self, rows: &[TopRow], ids: &[String], now: f64) -> Vec<Act> {
        if !self.visible {
            return Vec::new();
        }
        let Some(anchor) = self.anchor.clone() else { return Vec::new() };
        let Some(row) = rows.iter().find(|r| r.key == anchor) else { return self.hide(true, now) };
        let wins = windows_of(rows, row.index, self.selected.as_ref().and_then(|s| rows.iter().find(|r| &r.key == s)).map(|r| r.index), ids);
        if wins.is_empty() {
            self.wins = wins;
            return self.hide(true, now);
        }
        if wins == self.wins {
            return Vec::new();
        }
        let resize = wins.len() != self.wins.len();
        self.wins = wins;
        if self.hover_row.is_some_and(|r| r >= self.wins.len()) {
            self.hover_row = None;
        }
        let mut acts = Vec::new();
        if resize {
            acts.push(Act::Resize);
        }
        acts.push(Act::Redraw);
        acts
    }

    /// `slotGone(slot)` (`:129-137`) for the part that is the list's. Returns whether the slot's menu has to close too is the caller's
    /// (`menuAnchor === slot`).
    pub fn slot_gone(&mut self, slot: &Key, now: f64) -> Vec<Act> {
        let mut acts = Vec::new();
        if self.hover.as_ref() == Some(slot) {
            self.hover = None;
            self.show_slot = None;
            acts.push(Act::CancelShow);
        }
        if self.selected.as_ref() == Some(slot) {
            self.selected = None;
        }
        if self.anchor.as_ref() == Some(slot) {
            acts.extend(self.hide(true, now));
        }
        acts
    }

    // ------------------------------------------------------------------------------------------------ the window menu

    /// `openWindowMenu(row)` (`:176-180`): `hideTimer.stop(); windowMenuOpen = true`.
    pub fn window_menu_opened(&mut self) -> Vec<Act> {
        self.window_menu_open = true;
        vec![Act::CancelHide, Act::Redraw]
    }

    /// `windowMenuEnded()` (`:182-186`): `if (!hoverSlot) hideList(false)`.
    pub fn window_menu_ended(&mut self, now: f64) -> Vec<Act> {
        if !self.window_menu_open {
            return Vec::new();
        }
        self.window_menu_open = false;
        let mut acts = vec![Act::Redraw];
        if self.hover.is_none() {
            acts.extend(self.hide(false, now));
        }
        acts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(i: usize, active: bool) -> TopRow {
        TopRow {
            index: i,
            key: format!("w:{i}"),
            app_id: "kitty".into(),
            app_name: "kitty".into(),
            launcher_url: "applications:kitty.desktop".into(),
            is_window: true,
            is_launcher: false,
            is_startup: false,
            is_group_parent: false,
            demanding: false,
            active,
            minimized: false,
            title: format!("t{i}"),
            icon: None,
            desktops: Vec::new(),
            child_count: 0,
            children: Vec::new(),
            uuid: format!("{{{i}}}"),
            pinned: false,
        }
    }

    fn launcher() -> TopRow {
        TopRow { key: "l:0".into(), is_window: false, is_launcher: true, uuid: String::new(), ..win(0, false) }
    }

    #[test]
    fn the_geometry_is_the_qmls() {
        // the oracle's list of one window: 312 x 46 (probe 0.9 (a): `set_size(312, 46)`)
        assert_eq!(size(1), (312, 46));
        assert_eq!(size(0), (312, 46));
        assert_eq!(size(2), (312, 82));
        assert_eq!(size(3), (312, 118));
        assert_eq!(row_rect(2), (6.0, 78.0, 300.0, 34.0));
        assert_eq!(TEXT_X, 40.0);
        assert_eq!(CLOSE_X, 270.0);
        assert_eq!(TEXT_W, 222.0);
        assert_eq!(row_at(2, (10.0, 8.0)), Some(0));
        assert_eq!(row_at(2, (10.0, 41.0)), None, "the two px between rows are no row");
        assert_eq!(row_at(2, (10.0, 45.0)), Some(1));
        assert_eq!(row_at(2, (2.0, 8.0)), None, "the padding");
        assert!(on_close_button(0, (6.0 + 275.0, 6.0 + 17.0)));
        assert!(!on_close_button(0, (6.0 + 200.0, 6.0 + 17.0)));
        assert_eq!(window_menu_anchor(1), (306.0, 42.0));
    }

    #[test]
    fn hovering_arms_the_show_timer_and_leaving_arms_the_hide_timer() {
        let mut m = ListModel::default();
        assert_eq!(m.enter(Some("w:0".into())), [Act::CancelHide, Act::ArmShow]);
        assert_eq!(m.exit(Some(&"w:1".to_string())), [], "a neighbour's exit is not ours");
        assert_eq!(m.exit(Some(&"w:0".to_string())), [Act::CancelShow, Act::ArmHide]);
        assert_eq!(m.exit(Some(&"w:0".to_string())), [], "twice: nothing");
    }

    #[test]
    fn the_show_timer_maps_the_list_with_the_drop_in_from_above() {
        let rows = vec![win(0, false)];
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        let acts = m.show_fired(&rows, &[], 100.0);
        assert_eq!(acts, [Act::Map, Act::Animate]);
        assert!(m.visible);
        assert_eq!(m.anchor.as_deref(), Some("w:0"));
        assert_eq!(m.offset_at(100.0), -46.0, "starts one height above");
        assert!(m.offset_at(112.5) > -46.0 && m.offset_at(112.5) < 0.0);
        assert_eq!(m.offset_at(125.0), 0.0);
        assert_eq!(m.tick(130.0), [Act::Redraw]);
        assert!(!m.animating());
        assert_eq!(m.offset_at(500.0), 0.0);
    }

    #[test]
    fn a_launcher_without_windows_shows_no_list() {
        let rows = vec![launcher()];
        let mut m = ListModel::default();
        m.enter(Some("l:0".into()));
        assert_eq!(m.show_fired(&rows, &[], 0.0), []);
        assert!(!m.visible);
        assert_eq!(m.anchor, None);
    }

    #[test]
    fn the_hide_timer_hides_unless_the_list_the_slot_or_a_window_menu_holds_the_pointer() {
        let rows = vec![win(0, false)];
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        m.show_fired(&rows, &[], 0.0);
        m.tick(40.0);
        m.exit(Some(&"w:0".to_string()));
        m.list_hover(true);
        assert_eq!(m.hide_fired(50.0), [], "the pointer is on the list");
        m.list_hover(false);
        m.window_menu_open = true;
        assert_eq!(m.hide_fired(50.0), [], "a menu of a row is open");
        m.window_menu_open = false;
        assert_eq!(m.hide_fired(50.0), [Act::Animate], "the drop-out runs first");
        assert!(m.visible);
        assert_eq!(m.hide_fired(60.0), [], "already dropping out");
        assert_eq!(m.tick(80.0), [Act::Unmap]);
        assert!(!m.visible);
        assert_eq!(m.anchor, None);
    }

    #[test]
    fn re_entering_the_same_slot_while_dropping_out_drops_in_again_from_where_it_is() {
        let rows = vec![win(0, false)];
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        m.show_fired(&rows, &[], 0.0);
        m.tick(30.0);
        m.exit(Some(&"w:0".to_string()));
        m.hide_fired(100.0);
        let mid = m.offset_at(112.0);
        assert!(mid < 0.0);
        m.enter(Some("w:0".into()));
        let acts = m.show_fired(&rows, &[], 112.0);
        assert_eq!(acts, [Act::Animate], "no new window: the same one drops in again");
        assert!(m.visible);
        assert!((m.offset_at(112.0) - mid).abs() < 1e-9, "from the current offset");
    }

    #[test]
    fn moving_to_another_slot_with_windows_moves_the_one_window_and_drops_in_from_above() {
        let rows = vec![win(0, false), win(1, false)];
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        m.show_fired(&rows, &[], 0.0);
        m.tick(40.0);
        m.enter(Some("w:1".into()));
        let acts = m.show_fired(&rows, &[], 50.0);
        // the Dialog is one object: it is already visible, so it is placed at the new slot, not mapped again
        assert_eq!(acts, [Act::Resize, Act::Animate]);
        assert!(m.visible);
        assert_eq!(m.anchor.as_deref(), Some("w:1"));
        assert_eq!(m.offset_at(50.0), -46.0);
    }

    #[test]
    fn a_click_or_a_drag_closes_the_list_at_once() {
        let rows = vec![win(0, false)];
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        m.show_fired(&rows, &[], 0.0);
        assert_eq!(m.click_began(10.0), [Act::CancelShow, Act::Unmap]);
        assert!(!m.visible);
        m.enter(Some("w:0".into()));
        m.show_fired(&rows, &[], 100.0);
        let acts = m.drag_started(110.0);
        assert_eq!(acts, [Act::CancelShow, Act::CancelHide, Act::Unmap]);
        assert_eq!(m.hover, None);
    }

    #[test]
    fn a_slot_that_goes_clears_the_hover_the_selection_and_the_list() {
        let rows = vec![win(0, false)];
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        m.show_fired(&rows, &[], 0.0);
        let acts = m.slot_gone(&"w:0".to_string(), 10.0);
        assert!(acts.contains(&Act::CancelShow) && acts.contains(&Act::Unmap), "{acts:?}");
        assert_eq!((m.hover.clone(), m.selected.clone(), m.anchor.clone(), m.visible), (None, None, None, false));
    }

    #[test]
    fn the_rows_changing_under_an_open_list_redraws_resizes_or_closes_it() {
        let rows = vec![win(0, false)];
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        m.show_fired(&rows, &[], 0.0);
        assert_eq!(m.refresh(&rows, &[], 5.0), [], "nothing changed");
        let mut active = rows.clone();
        active[0].active = true;
        assert_eq!(m.refresh(&active, &[], 6.0), [Act::Redraw]);
        // the window closed: the slot is a launcher row now with no window -> the list closes at once
        let gone = vec![TopRow { key: "w:0".into(), is_window: false, is_launcher: true, uuid: String::new(), ..win(0, false) }];
        assert_eq!(m.refresh(&gone, &[], 7.0), [Act::Unmap]);
        assert!(!m.visible);
    }

    #[test]
    fn closing_the_window_menu_hides_the_list_unless_the_slot_is_hovered() {
        let rows = vec![win(0, false)];
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        m.show_fired(&rows, &[], 0.0);
        m.tick(40.0);
        m.exit(Some(&"w:0".to_string()));
        assert_eq!(m.window_menu_opened(), [Act::CancelHide, Act::Redraw]);
        let acts = m.window_menu_ended(50.0);
        assert_eq!(acts, [Act::Redraw, Act::Animate]);
        assert_eq!(m.window_menu_ended(51.0), [], "twice: nothing");
        // hovered: it stays
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        m.show_fired(&rows, &[], 0.0);
        m.tick(40.0);
        m.window_menu_opened();
        assert_eq!(m.window_menu_ended(50.0), [Act::Redraw]);
    }

    #[test]
    fn a_group_lists_its_children_once_selected_and_the_row_light_follows_the_pointer() {
        let mut g = win(0, false);
        g.is_group_parent = true;
        g.uuid = String::new();
        g.child_count = 2;
        g.children = (0..2).map(|c| crate::data::tasks::Child { key: format!("c{c}"), uuid: format!("{{c{c}}}"), title: format!("c{c}"), icon: None, active: false, minimized: false, demanding: false, desktops: vec![] }).collect();
        let rows = vec![g];
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        m.show_fired(&rows, &[], 0.0);
        assert_eq!(m.wins.len(), 2);
        assert_eq!(m.hover_row(Some(1)), [Act::Redraw]);
        assert_eq!(m.hover_row(Some(1)), []);
    }
}
