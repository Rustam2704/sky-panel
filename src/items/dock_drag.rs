//! Drag to reorder (owner 03.11), `org.sky.panel.dock main.qml:36-51` and the dock slot's `MouseArea` (`:173-204`), as a state machine.
//!
//! Press an icon with the left button, move more than `Qt.styleHints.startDragDistance` horizontally, and the model row moves live under the
//! pointer (`tasks.move(dragSlot.index, target.index)`, manual sort) every time the pointer is over another shown slot; on release
//! `tasks.syncLaunchers()` turns the new launcher order into the launcher list (the caller writes it through the launcher store, step 3.6).
//! `TasksModel` refuses moves it cannot keep (a launcher past running apps with separateLaunchers): the icon then stays where it is.
//!
//! The slot is identified by its row key: the delegate of the QML follows its row through a `move`, the key does the same here.

use crate::data::tasks::Key;

/// `Qt.styleHints.startDragDistance`: Qt's default platform hint is 10 px (`QPlatformTheme::defaultThemeHint`, `StartDragDistance`); the
/// original does not read a KDE override of it (`did not find one` in the KDE platform theme's hint table).
pub const START_DRAG_DISTANCE: f64 = 10.0;

/// What a pointer motion during a press means.
#[derive(Clone, Debug, PartialEq)]
pub enum Motion {
    /// not dragging (no left press on a slot, or the distance is not reached)
    Nothing,
    /// the drag began with this motion (`dragStarted()`); then the slot under `x` is the target as in [`Motion::Over`]
    Started { slot: Key },
    /// dragging: the pointer is at panel x
    Over { slot: Key },
}

#[derive(Debug, Default)]
pub struct Drag {
    /// `dragSlot`
    slot: Option<Key>,
    /// `dragMoved`
    moved: bool,
    /// A click from the release that ended a drag still belongs to that drag.
    suppress_click: bool,
    /// `pressAt.x`
    press_x: f64,
}

impl Drag {
    /// `onPressed` (left button, `main.qml:183-187`).
    pub fn press(&mut self, slot: Key, x: f64) {
        self.slot = Some(slot);
        self.moved = false;
        self.suppress_click = false;
        self.press_x = x;
    }

    /// A press on another dock target starts a fresh click sequence without a draggable slot.
    pub fn press_other(&mut self) {
        self.suppress_click = false;
    }

    /// `dragSlot` while it is dragged, for the slot's light (`root.dragSlot === slot && root.dragMoved`, `:135`).
    pub fn dragged(&self) -> Option<&Key> {
        self.slot.as_ref().filter(|_| self.moved)
    }

    /// `dragSlot !== null`: a press is held on a slot (hover `enter` is suppressed while it is: `:180`).
    pub fn active(&self) -> bool {
        self.slot.is_some()
    }

    /// `onPositionChanged` (`:188-197`). `left_held`: `mouse.buttons & Qt.LeftButton`.
    pub fn motion(&mut self, x: f64, left_held: bool) -> Motion {
        let Some(slot) = self.slot.clone() else { return Motion::Nothing };
        if !left_held {
            return Motion::Nothing;
        }
        if !self.moved {
            if (x - self.press_x).abs() < START_DRAG_DISTANCE {
                return Motion::Nothing;
            }
            self.moved = true;
            return Motion::Started { slot };
        }
        Motion::Over { slot }
    }

    /// `endDrag()` (`:48-51`): true when `syncLaunchers()` has to run. The drag state is consumed here.
    pub fn end(&mut self) -> bool {
        let sync = self.slot.is_some() && self.moved;
        self.slot = None;
        self.moved = false;
        self.suppress_click |= sync;
        sync
    }

    /// `onReleased` of the left button (`:198`): `if (mouse.button === Left && dragMoved) endDrag()`. The original leaves a press
    /// that did not move to `onClicked`; here a click is delivered only when the button goes up over the same slot, so a press let
    /// go a few pixels off it was never ended and `active()` kept the dock's hover off until the next click (P1-2). The release of
    /// the left button is the one event that always ends a press: the slot is cleared here in both cases.
    pub fn released(&mut self) -> bool {
        self.end()
    }

    /// `onClicked` (`:200-204`): whether this click belongs to the drag that just ended.
    pub fn clicked(&mut self, left: bool) -> bool {
        if left {
            self.slot = None;
            return std::mem::take(&mut self.suppress_click);
        }
        false
    }
}

/// `row.childAt(x, row.height / 2)`: the row of the shown slot at panel x. `cells`: the shown slots left to right as `(x, width, row index)`.
pub fn target_at(cells: &[(f64, f64, usize)], x: f64) -> Option<usize> {
    cells.iter().find(|c| x >= c.0 && x < c.0 + c.1).map(|c| c.2)
}

/// The conditions of `dragTo` (`:43-47`): a target that is another slot than the dragged one. `Some((from, to))` = `tasks.move(from, to)`.
pub fn move_to(dragged_index: Option<usize>, target: Option<usize>) -> Option<(usize, usize)> {
    match (dragged_index, target) {
        (Some(from), Some(to)) if from != to => Some((from, to)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_released_without_moving_is_over_even_when_no_click_follows() {
        let mut d = Drag::default();
        d.press(Key::from("a"), 10.0);
        assert!(d.active());
        assert!(!d.released(), "nothing was dragged: no syncLaunchers()");
        assert!(!d.active(), "the press ended with the button: hover works again");
        assert!(!d.clicked(true), "a click that does arrive is an ordinary click");
    }

    #[test]
    fn a_motion_under_ten_pixels_is_no_drag_and_the_tenth_pixel_starts_it() {
        let mut d = Drag::default();
        assert_eq!(d.motion(100.0, true), Motion::Nothing, "no press");
        d.press("a".into(), 100.0);
        assert_eq!(d.motion(109.0, true), Motion::Nothing);
        assert_eq!(d.motion(110.0, true), Motion::Started { slot: "a".into() });
        assert_eq!(d.dragged().map(String::as_str), Some("a"));
        assert_eq!(d.motion(60.0, true), Motion::Over { slot: "a".into() });
        assert_eq!(d.motion(60.0, false), Motion::Nothing, "the button is not held");
    }

    #[test]
    fn a_motion_to_the_left_counts_by_its_distance() {
        let mut d = Drag::default();
        d.press("a".into(), 100.0);
        assert_eq!(d.motion(90.0, true), Motion::Started { slot: "a".into() });
    }

    #[test]
    fn the_release_of_a_drag_asks_for_the_launcher_sync_once_and_swallows_the_click() {
        let mut d = Drag::default();
        d.press("a".into(), 0.0);
        d.motion(20.0, true);
        assert!(d.released(), "syncLaunchers() runs");
        assert!(!d.released(), "once");
        assert!(d.clicked(true), "the click that follows a drag does nothing");
        assert!(!d.clicked(true), "and the state is reset");
        assert!(!d.active());
    }

    #[test]
    fn a_later_telegram_press_is_not_swallowed_by_an_earlier_drag() {
        let mut d = Drag::default();
        d.press("a".into(), 0.0);
        d.motion(20.0, true);
        assert!(d.released());
        assert!(!d.moved, "the drag ends at its own release");
        d.press_other();
        assert!(!d.clicked(true), "the Telegram click is a fresh click");
    }

    #[test]
    fn a_press_and_release_without_a_drag_is_a_click_and_syncs_nothing() {
        let mut d = Drag::default();
        d.press("a".into(), 0.0);
        d.motion(3.0, true);
        assert!(!d.released());
        assert!(!d.clicked(true));
        assert!(!d.active());
    }

    #[test]
    fn a_right_click_leaves_the_drag_state_alone() {
        let mut d = Drag::default();
        d.press("a".into(), 0.0);
        d.motion(30.0, true);
        assert!(!d.clicked(false), "a right click is never a drag end");
        assert_eq!(d.dragged().map(String::as_str), Some("a"));
    }

    #[test]
    fn a_cancel_ends_the_drag_with_a_sync_only_when_it_moved() {
        let mut d = Drag::default();
        d.press("a".into(), 0.0);
        assert!(!d.end());
        d.press("a".into(), 0.0);
        d.motion(30.0, true);
        assert!(d.end());
        assert_eq!(d.dragged(), None);
    }

    #[test]
    fn the_target_is_the_shown_slot_under_x_and_never_the_dragged_one() {
        // three shown slots 44 wide, right-aligned in an applet ending at 300: rows 2, 1, 0 left to right
        let cells = [(168.0, 44.0, 2), (212.0, 44.0, 1), (256.0, 44.0, 0)];
        assert_eq!(target_at(&cells, 170.0), Some(2));
        assert_eq!(target_at(&cells, 212.0), Some(1), "half open: the left edge belongs to the slot");
        assert_eq!(target_at(&cells, 300.0), None, "right of the row");
        assert_eq!(target_at(&cells, 100.0), None, "left of the row");
        assert_eq!(move_to(Some(0), Some(2)), Some((0, 2)));
        assert_eq!(move_to(Some(1), Some(1)), None);
        assert_eq!(move_to(Some(1), None), None);
        assert_eq!(move_to(None, Some(1)), None);
    }
}
