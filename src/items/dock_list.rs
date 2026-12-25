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
use super::dock_click::menu_entries;
use crate::notches::Notches;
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
/// Space around the divider, the divider itself, and the action bar.
pub const BAR_EXTRA: f64 = 4.0 + 1.0 + 4.0 + ROW_H;
pub const BAR_GAP: f64 = 4.0;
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
/// Not of the original (owner 25.12.2026): a second button of the close button's size, left of it at the row's spacing. It ends the
/// window's program at once. Only with the dock item's `force_close`: without it the title has this place.
pub const KILL_X: f64 = CLOSE_X - ROW_SPACING - CLOSE;
/// The title's width (`Layout.fillWidth`): the row without both margins, the icon, its buttons (`kill`: two of them) and the gaps.
pub fn text_w(kill: bool) -> f64 {
    (if kill { KILL_X } else { CLOSE_X }) - ROW_SPACING - TEXT_X
}

/// What of a row a point is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// the icon, the title, the gaps
    Body,
    /// the close button (`:218-223`)
    Close,
    /// the button that ends the program
    Kill,
}

/// The window's size: `implicitWidth: 300 + 2 * pad; implicitHeight: max(34, 36 * n - 2) + 2 * pad` (`:241`).
pub fn size(n: usize) -> (i32, i32) {
    ((ROW_W + 2.0 * PAD) as i32, ((ROW_H).max(ROW_STEP * n as f64 - 2.0) + 2.0 * PAD) as i32)
}

/// Button rectangles relative to the action bar's top-left corner.
pub fn bar_cells(n: usize) -> impl Iterator<Item = (f64, f64, f64, f64)> {
    let n = n.min(3);
    let width = if n == 0 { 0.0 } else { (ROW_W - BAR_GAP * (n - 1) as f64) / n as f64 };
    (0..n).map(move |i| (i as f64 * (width + BAR_GAP), 0.0, width, ROW_H))
}

pub fn bar_cell_at(n: usize, p: (f64, f64)) -> Option<usize> {
    bar_cells(n).position(|(x, y, w, h)| p.0 >= x && p.0 < x + w && p.1 >= y && p.1 < y + h)
}

/// Whole visible rows and their position in the complete window list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Viewport {
    pub count: usize,
    pub capacity: usize,
    pub first: usize,
    pub bar_count: usize,
    /// the rows have the button that ends the program (`force_close` of the dock item)
    pub kill: bool,
}

impl Viewport {
    pub fn new(count: usize, capacity: usize) -> Self {
        Self { count, capacity: capacity.max(1), first: 0, bar_count: 0, kill: false }
    }

    pub fn fitting(count: usize, room: i32) -> Option<Self> {
        Self::fitting_bar(count, room, 0)
    }

    pub fn fitting_bar(count: usize, room: i32, bar_count: usize) -> Option<Self> {
        let extra = if bar_count > 0 { BAR_EXTRA as i32 } else { 0 };
        if room < size(1).1 + extra { return None; }
        let capacity = 1 + ((room - size(1).1 - extra) / ROW_STEP as i32) as usize;
        Some(Self::new(count, capacity).with_bar(bar_count))
    }

    pub fn with_bar(mut self, bar_count: usize) -> Self {
        self.bar_count = bar_count.min(3);
        self
    }

    pub fn with_kill(mut self, kill: bool) -> Self {
        self.kill = kill;
        self
    }

    pub fn visible(self) -> usize { self.count.min(self.capacity) }
    pub fn size(self) -> (i32, i32) { let (w, h) = size(self.visible()); (w, h + if self.bar_count > 0 { BAR_EXTRA as i32 } else { 0 }) }
    pub fn shown(self, offset: f64) -> i32 {
        let h = f64::from(self.size().1);
        (h + offset).round().clamp(0.0, h) as i32
    }
    /// The bar's rectangle in window coordinates, when present.
    pub fn bar_rect(self) -> Option<(f64, f64, f64, f64)> {
        (self.bar_count > 0).then(|| (PAD, f64::from(size(self.visible()).1) - PAD + 9.0, ROW_W, ROW_H))
    }
    pub fn bar_at(self, p: (f64, f64)) -> Option<usize> {
        let (x, y, _, _) = self.bar_rect()?;
        bar_cell_at(self.bar_count, (p.0 - x, p.1 - y))
    }
    pub fn has_scroll(self) -> bool { self.count > self.capacity }
    pub fn rows(self) -> impl Iterator<Item = (usize, usize)> {
        (self.first..self.first + self.visible()).enumerate().map(|(local, row)| (row, local))
    }
    pub fn row(self, local: usize) -> Option<usize> { (local < self.visible()).then_some(self.first + local) }
    pub fn at(self, p: (f64, f64)) -> Option<usize> { row_at(self.visible(), p).and_then(|r| self.row(r)) }
    pub fn rect(self, row: usize) -> Option<(f64, f64, f64, f64)> {
        (row >= self.first && row < self.first + self.visible()).then(|| row_rect(row - self.first))
    }
    /// The part of the visible row `row` under `p`; `None` for a row that is not in the window.
    pub fn part(self, row: usize, p: (f64, f64)) -> Option<Part> {
        self.rect(row).map(|_| part_of(row - self.first, p, self.kill))
    }
    /// The row under `p` and the part of it.
    pub fn part_at(self, p: (f64, f64)) -> Option<(usize, Part)> {
        self.at(p).and_then(|row| Some((row, self.part(row, p)?)))
    }
    pub fn with_count(mut self, count: usize) -> Self {
        self.count = count;
        self.first = self.first.min(count.saturating_sub(self.visible()));
        self
    }
    pub fn with_capacity(mut self, capacity: usize) -> Self {
        self.capacity = capacity.max(1);
        self.first = self.first.min(self.count.saturating_sub(self.visible()));
        self
    }
    /// The row at the top of what is seen.
    pub fn first(self) -> usize { self.first }
    pub fn scroll(mut self, rows: i32) -> Self {
        self.first = (self.first as i64 - i64::from(rows)).clamp(0, self.count.saturating_sub(self.visible()) as i64) as usize;
        self
    }
    pub fn mark(self, height: f64) -> Option<(f64, f64)> {
        if !self.has_scroll() { return None; }
        let track = height - 2.0 * PAD - if self.bar_count > 0 { BAR_EXTRA } else { 0.0 };
        let mark = (track * self.visible() as f64 / self.count as f64).max(18.0).min(track);
        let at = PAD + (track - mark) * self.first as f64 / (self.count - self.visible()) as f64;
        Some((at, mark))
    }
}

/// How much of a list of `n` rows is in its window at drop offset `offset`: the height, from the window's top, that the shifted
/// picture covers (`drop` moves up inside the clipped window). What lies behind the list (the blur) follows it.
pub fn shown(n: usize, offset: f64) -> i32 {
    let h = f64::from(size(n).1);
    (h + offset).round().clamp(0.0, h) as i32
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

/// The part of row `i` a point of it is on: the close button is the 24 x 24 item at the row's right margin, vertically centred
/// (`:218-223`), the button that ends the program the same square left of it in a list that has it (`kill`).
pub fn part_of(i: usize, p: (f64, f64), kill: bool) -> Part {
    let r = row_rect(i);
    let y = r.1 + (ROW_H - CLOSE) / 2.0;
    let on = |x: f64| p.0 >= r.0 + x && p.0 < r.0 + x + CLOSE && p.1 >= y && p.1 < y + CLOSE;
    if on(CLOSE_X) {
        Part::Close
    } else if kill && on(KILL_X) {
        Part::Kill
    } else {
        Part::Body
    }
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
    /// `dropOut` ran to its end: nothing of the list is left in its window, and the window's LAST picture says so (the compositor
    /// fades the last picture of a window that goes: a list caught half way up would stand there and fade). `Unmap` follows.
    Vanish,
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
    /// `listPopup.wins`
    pub wins: Vec<WinRef>,
    pub viewport: Viewport,
    /// the part of a wheel notch that has not made a row yet
    wheel: Notches,
    /// `showTimer.slot`
    show_slot: Option<Key>,
    /// `listHover.hovered`
    pub list_hovered: bool,
    /// the row under the pointer (`hover.hovered` of `ListRow`)
    pub hover_row: Option<usize>,
    /// `drop.dropOffset`
    offset: f64,
    anim: Anim,
    /// Not of the original: a finger held on the slot asked for this list ([`ListModel::hold`]). A finger rests nowhere once it is
    /// lifted, so no hover holds such a list up: it stays until a tap ends it (on a row, on the panel, or anywhere else, which the
    /// compositor tells its window) or until the pointer takes the list over by entering a slot.
    pub held: bool,
    allow_pin: bool,
}

impl Default for ListModel {
    fn default() -> Self {
        ListModel { selected: None, hover: None, anchor: None, wins: Vec::new(), viewport: Viewport::new(0, usize::MAX), wheel: Notches::default(), show_slot: None, list_hovered: false, hover_row: None, offset: 0.0, anim: Anim::Idle, held: false, allow_pin: false }
    }
}

impl ListModel {
    fn height(&self) -> f64 {
        f64::from(self.viewport.size().1)
    }

    pub fn set_capacity(&mut self, capacity: usize) {
        if self.viewport.capacity == capacity { return; }
        self.viewport = self.viewport.with_capacity(capacity);
        if let Anim::In { start, .. } = self.anim {
            self.offset = -self.height();
            self.anim = Anim::In { from: self.offset, start };
        }
    }

    /// The rows have the button that ends the program, or not. True when that is new.
    pub fn set_kill(&mut self, kill: bool) -> bool {
        let new = self.viewport.kill != kill;
        self.viewport.kill = kill;
        new
    }

    /// The wheel: a notch is a row, the parts of a notch a touchpad sends add up to one.
    pub fn wheel(&mut self, steps: f64) -> bool {
        let whole = self.wheel.take(steps);
        whole != 0 && self.scroll(whole)
    }

    /// A dragged press: the list rests with row `first` at its top, as far as it goes. True when it moved.
    pub fn scroll_to(&mut self, first: usize) -> bool {
        let by = self.viewport.first as i64 - i64::try_from(first).unwrap_or(i64::MAX);
        self.scroll(by.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
    }

    fn scroll(&mut self, steps: i32) -> bool {
        let next = self.viewport.scroll(steps);
        if next == self.viewport { return false; }
        self.viewport = next;
        self.hover_row = None;
        true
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

    /// The list is not up any more (`listPopup.visible = false; listPopup.anchorItem = null`) and the model has nothing left of it: no
    /// animation, no anchor, no row light. Whether a list is up is the WINDOW's fact (the Wayland side owns it and passes it in as `up`), so
    /// the owner of the window calls this when the window is gone for a reason that is not the model's (no place for it, the compositor
    /// dismissed it, its panel went). A destroyed window sends no leave, so what the pointer did over it ends here too (`listHover.hovered`
    /// and the rows' hover are false by themselves in the original once the Dialog is hidden).
    pub fn window_gone(&mut self) {
        self.anim = Anim::Idle;
        self.anchor = None;
        self.hover_row = None;
        self.list_hovered = false;
        self.held = false;
        self.viewport = self.viewport.with_bar(0);
    }

    /// The ONE place where the model ends the list (`hideList(true)` and the end of `dropOut`): the window goes with it.
    fn closed(&mut self) -> Vec<Act> {
        self.window_gone();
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
                let mut acts = vec![Act::Vanish];
                acts.extend(self.closed());
                acts
            }
            _ => vec![Act::Redraw],
        }
    }

    // ------------------------------------------------------------------------------------------------ hover

    /// `enter(slot)` (`:156`).
    pub fn enter(&mut self, slot: Option<Key>) -> Vec<Act> {
        // the pointer is on a slot: the list is its own from here on, and goes when it leaves
        let had_bar = self.viewport.bar_count > 0;
        self.held = false;
        self.viewport = self.viewport.with_bar(0);
        self.selected = slot.clone();
        self.hover = slot.clone();
        self.show_slot = slot;
        // `hideTimer.stop(); showTimer.slot = slot; showTimer.restart()`
        let mut acts = vec![Act::CancelHide, Act::ArmShow];
        if had_bar { acts.push(Act::Resize); }
        acts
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
    pub fn drag_started(&mut self, now: f64, up: bool) -> Vec<Act> {
        self.hover = None;
        let mut acts = vec![Act::CancelShow, Act::CancelHide];
        acts.extend(self.hide(true, now, up));
        acts
    }

    /// The first half of `click(...)` (`:163`): `showTimer.stop(); hideList(true)`.
    pub fn click_began(&mut self, now: f64, up: bool) -> Vec<Act> {
        let mut acts = vec![Act::CancelShow];
        acts.extend(self.hide(true, now, up));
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
    /// `menu_open`: a menu of the dock is open. It holds the pointer (the panel of the original hears no hover under its menu), so no
    /// list comes up over it; [`ListModel::menu_ended`] arms the timer again for the slot the pointer rests on.
    pub fn show_fired(&mut self, rows: &[TopRow], ids: &[String], now: f64, up: bool, menu_open: bool) -> Vec<Act> {
        if menu_open { return Vec::new(); }
        match self.show_slot.clone() {
            Some(slot) => self.show(rows, ids, &slot, now, up),
            None => Vec::new(),
        }
    }

    /// `hideTimer.onTriggered: if (!listHover.hovered && !root.hoverSlot && !root.windowMenuOpen) root.hideList(false)` (`:303`).
    /// `row_menu_open` is `windowMenuOpen`: whether the window of a row's menu exists.
    pub fn hide_fired(&mut self, now: f64, up: bool, row_menu_open: bool) -> Vec<Act> {
        if !self.list_hovered && self.hover.is_none() && !row_menu_open && !self.held { self.hide(false, now, up) } else { Vec::new() }
    }

    /// Not of the original: a finger held on `slot` asks for the list of its windows. It comes at once (the wait before the list is
    /// the pointer's, which may only be passing) and is [`ListModel::held`]. `up`: whether a list window stands, which must be one
    /// that a tap elsewhere ends (the Wayland side sees to it). `None`: the slot has no window to list, and nothing changed.
    pub fn hold(&mut self, rows: &[TopRow], ids: &[String], slot: &Key, now: f64, up: bool, allow_pin: bool) -> Option<Vec<Act>> {
        let row = rows.iter().find(|r| &r.key == slot)?;
        if windows_of(rows, row.index, Some(row.index), ids).is_empty() {
            return None;
        }
        self.held = true;
        self.allow_pin = allow_pin;
        self.show_slot = None;
        let mut acts = vec![Act::CancelShow, Act::CancelHide];
        acts.extend(self.show(rows, ids, slot, now, up));
        Some(acts)
    }

    /// A press on the panel while a held list is up: a tap beside a list a finger asked for ends it, as it ends a menu.
    pub fn press_beside(&mut self, now: f64, up: bool) -> Vec<Act> {
        if self.held { self.hide(true, now, up) } else { Vec::new() }
    }

    /// `showList(slot)` (`:279-292`).
    fn show(&mut self, rows: &[TopRow], ids: &[String], slot: &Key, now: f64, up: bool) -> Vec<Act> {
        let Some(row) = rows.iter().find(|r| &r.key == slot) else { return Vec::new() };
        self.selected = Some(slot.clone());
        // `dropOut.stop()`
        if matches!(self.anim, Anim::Out { .. }) {
            self.stop_anim(now);
        }
        let moved = !up || self.anchor.as_ref() != Some(slot);
        self.anchor = Some(slot.clone());
        let old = self.wins.len();
        self.wins = windows_of(rows, row.index, Some(row.index), ids);
        let bar_count = if self.held { menu_entries(row, self.allow_pin).len() } else { 0 };
        self.viewport = if moved { Viewport::new(self.wins.len(), self.viewport.capacity).with_kill(self.viewport.kill) } else { self.viewport.with_count(self.wins.len()) }.with_bar(bar_count);
        if self.wins.is_empty() {
            return self.hide(false, now, up);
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
        let first = if up { Act::Resize } else { Act::Map };
        vec![first, Act::Animate]
    }

    /// `hideList(now)` (`:293-300`).
    pub fn hide(&mut self, now_flag: bool, now: f64, up: bool) -> Vec<Act> {
        // `dropIn.stop()`
        if matches!(self.anim, Anim::In { .. }) {
            self.stop_anim(now);
        }
        if !up {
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
    pub fn refresh(&mut self, rows: &[TopRow], ids: &[String], now: f64, up: bool) -> Vec<Act> {
        if !up {
            return Vec::new();
        }
        let Some(anchor) = self.anchor.clone() else { return Vec::new() };
        let Some(row) = rows.iter().find(|r| r.key == anchor) else { return self.hide(true, now, up) };
        // the list is the anchor's: a neighbour the pointer brushed on its way to the list is `selected` now, but not listed
        let wins = windows_of(rows, row.index, Some(row.index), ids);
        if wins.is_empty() {
            self.wins = wins;
            return self.hide(true, now, up);
        }
        let bar_count = if self.held { menu_entries(row, self.allow_pin).len() } else { 0 };
        if wins == self.wins && bar_count == self.viewport.bar_count {
            return Vec::new();
        }
        let resize = wins.len() != self.wins.len() || bar_count != self.viewport.bar_count;
        self.wins = wins;
        self.viewport = self.viewport.with_count(self.wins.len()).with_bar(bar_count);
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
    pub fn slot_gone(&mut self, slot: &Key, now: f64, up: bool) -> Vec<Act> {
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
            acts.extend(self.hide(true, now, up));
        }
        acts
    }

    // ------------------------------------------------------------------------------------------------ the window menu

    /// `openWindowMenu(row)` (`:176-180`): `hideTimer.stop(); windowMenuOpen = true`.
    /// Whether a row's menu is open is the menu WINDOW's fact; this only tells the list that one just opened.
    pub fn window_menu_opened(&mut self) -> Vec<Act> {
        vec![Act::CancelHide, Act::Redraw]
    }

    /// The menus of the dock are gone and the pointer rests on a slot: its list is due as after `enter` (the show timer that fired
    /// under the menu showed nothing).
    pub fn menu_ended(&self) -> Vec<Act> {
        if self.hover.is_some() && self.show_slot.is_some() { vec![Act::ArmShow] } else { Vec::new() }
    }

    /// `windowMenuEnded()` (`:182-186`): `if (!hoverSlot) hideList(false)`.
    pub fn window_menu_ended(&mut self, now: f64, up: bool) -> Vec<Act> {
        let mut acts = vec![Act::Redraw];
        if self.hover.is_none() && !self.held {
            acts.extend(self.hide(false, now, up));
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

    /// The window's fact, kept the way the Wayland side keeps it: a `Map` puts the window up, an `Unmap` takes it down.
    fn track(acts: Vec<Act>, up: &mut bool) -> Vec<Act> {
        for a in &acts {
            match a {
                Act::Map => *up = true,
                Act::Unmap => *up = false,
                _ => {}
            }
        }
        acts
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
        assert_eq!(KILL_X, 238.0);
        assert_eq!(text_w(true), 190.0, "the title gives up the second button and its gap");
        assert_eq!(row_at(2, (10.0, 8.0)), Some(0));
        assert_eq!(row_at(2, (10.0, 41.0)), None, "the two px between rows are no row");
        assert_eq!(row_at(2, (10.0, 45.0)), Some(1));
        assert_eq!(row_at(2, (2.0, 8.0)), None, "the padding");
        assert_eq!(part_of(0, (6.0 + 275.0, 6.0 + 17.0), true), Part::Close);
        assert_eq!(part_of(0, (6.0 + 243.0, 6.0 + 17.0), true), Part::Kill);
        assert_eq!(part_of(0, (6.0 + 265.0, 6.0 + 17.0), true), Part::Body, "the gap between the two buttons is neither");
        assert_eq!(part_of(0, (6.0 + 200.0, 6.0 + 17.0), true), Part::Body);
        assert_eq!(part_of(0, (6.0 + 243.0, 6.0 + 2.0), true), Part::Body, "above the button, on the row");
        // without the option its place is the row's, and the title reaches the close button
        assert_eq!(part_of(0, (6.0 + 243.0, 6.0 + 17.0), false), Part::Body);
        assert_eq!(part_of(0, (6.0 + 275.0, 6.0 + 17.0), false), Part::Close);
        assert_eq!(text_w(false), 222.0);
        assert_eq!(window_menu_anchor(1), (306.0, 42.0));
    }

    #[test]
    fn no_list_comes_up_under_a_menu_of_the_dock_and_the_slot_gets_it_when_the_menu_ends() {
        let rows = vec![win(0, false)];
        let slot: Key = "w:0".into();
        let mut m = ListModel::default();
        assert_eq!(m.menu_ended(), [], "the pointer is on no slot");
        assert_eq!(m.enter(Some(slot.clone())), [Act::CancelHide, Act::ArmShow]);
        assert_eq!(m.show_fired(&rows, &[], 0.0, false, true), [], "the menu holds the pointer");
        assert!(m.wins.is_empty() && m.anchor.is_none());
        assert_eq!(m.menu_ended(), [Act::ArmShow]);
        assert_eq!(m.show_fired(&rows, &[], 50.0, false, false), [Act::Map, Act::Animate]);
        assert_eq!(m.anchor.as_ref(), Some(&slot));
        // the pointer left the slot while the menu was open: nothing is due
        let mut m = ListModel::default();
        m.enter(Some(slot.clone()));
        m.exit(Some(&slot));
        assert_eq!(m.menu_ended(), []);
    }

    #[test]
    fn a_dragged_press_rests_the_list_with_a_row_at_its_top() {
        let mut m = ListModel { viewport: Viewport::new(12, 5), ..ListModel::default() };
        assert!(m.scroll_to(3));
        assert_eq!(m.viewport.first(), 3);
        assert!(!m.scroll_to(3), "it is there already");
        assert!(m.scroll_to(100));
        assert_eq!(m.viewport.first(), 7, "the last five rows are seen");
        assert!(!m.scroll_to(usize::MAX));
        assert!(m.scroll_to(0));
        assert_eq!(m.viewport.first(), 0);
        // a list that is seen whole has nowhere to go
        m.viewport = Viewport::new(4, 5);
        assert!(!m.scroll_to(2));
    }

    #[test]
    fn action_bar_cells_share_width_and_gaps_have_no_hit() {
        assert_eq!(bar_cells(0).count(), 0);
        for n in 1..=3 {
            let cells: Vec<_> = bar_cells(n).collect();
            assert_eq!(cells.len(), n);
            assert_eq!(cells[0].0, 0.0);
            assert!((cells[n - 1].0 + cells[n - 1].2 - ROW_W).abs() < 1e-9);
            for (i, &(x, y, w, h)) in cells.iter().enumerate() {
                assert_eq!((y, h), (0.0, ROW_H));
                assert_eq!(bar_cell_at(n, (x + w / 2.0, h / 2.0)), Some(i));
                if i + 1 < n {
                    assert!((cells[i + 1].0 - x - w - BAR_GAP).abs() < 1e-9);
                    assert_eq!(bar_cell_at(n, (x + w + BAR_GAP / 2.0, h / 2.0)), None);
                }
            }
        }
        assert_eq!(bar_cell_at(3, (-1.0, 10.0)), None);
        assert_eq!(bar_cell_at(3, (10.0, ROW_H)), None);
    }

    #[test]
    fn held_viewport_reserves_room_and_hits_only_its_bar_cells() {
        let plain = Viewport::new(4, 2);
        let view = plain.with_bar(3);
        assert_eq!(view.size().1, plain.size().1 + BAR_EXTRA as i32);
        let (x, y, _, _) = view.bar_rect().unwrap();
        assert_eq!(view.part_at((x + 10.0, y + 10.0)), None);
        assert_eq!(view.bar_at((x + 10.0, y - 5.0)), None);
        for (i, (cx, _, cw, _)) in bar_cells(3).enumerate() {
            assert_eq!(view.bar_at((x + cx + cw / 2.0, y + 17.0)), Some(i));
        }
        assert_eq!(Viewport::fitting_bar(4, view.size().1, 3).unwrap().capacity, 2);
        assert_eq!(Viewport::fitting_bar(4, view.size().1 - 1, 3).unwrap().capacity, 1);
        assert!(Viewport::fitting_bar(4, size(1).1 + BAR_EXTRA as i32 - 1, 3).is_none());
        let (top, mark) = view.mark(f64::from(view.size().1)).unwrap();
        assert!(top + mark <= y);
    }

    #[test]
    fn a_bounded_list_scrolls_whole_rows_and_clamps_after_removal() {
        let mut view = Viewport::fitting(24, size(12).1).unwrap().with_kill(true);
        assert_eq!(view.capacity, 12);
        assert_eq!(view.size(), size(12));
        assert_eq!(view.at((10.0, 8.0)), Some(0));
        view = view.scroll(-3);
        assert_eq!(view.first, 3);
        assert_eq!(view.at((10.0, 8.0)), Some(3));
        assert_eq!(view.at((10.0, 8.0 + 11.0 * ROW_STEP)), Some(14));
        assert_eq!(view.part_at((6.0 + 275.0, 6.0 + 17.0)), Some((3, Part::Close)));
        assert_eq!(view.part_at((6.0 + 243.0, 6.0 + 17.0)), Some((3, Part::Kill)));
        assert_eq!(view.part(2, (6.0 + 275.0, 6.0 + 17.0)), None, "a row above the window has no part");
        assert_eq!(view.rect(3), Some(row_rect(0)));
        assert_eq!(view.scroll(-100).first, 12);
        let (top, _) = Viewport::new(24, 12).mark(f64::from(size(12).1)).unwrap();
        let (bottom, length) = view.scroll(-100).mark(f64::from(size(12).1)).unwrap();
        assert_eq!(top, PAD);
        assert_eq!(bottom + length, f64::from(size(12).1) - PAD);
        view = view.scroll(-100).with_count(13);
        assert_eq!(view.first, 1);
        assert_eq!(view.at((10.0, 8.0)), Some(1));
        assert!(view.mark(f64::from(view.size().1)).is_some());
        assert!(Viewport::fitting(3, size(3).1).unwrap().mark(f64::from(size(3).1)).is_none());
        assert!(Viewport::fitting(10, size(1).1 - 1).is_none());
    }

    #[test]
    fn the_parts_of_a_wheel_notch_add_up_to_a_row() {
        let mut m = ListModel { viewport: Viewport::new(20, 5), ..ListModel::default() };
        assert!(!m.wheel(-0.4) && !m.wheel(-0.4));
        assert!(m.wheel(-0.4));
        assert_eq!(m.viewport.first, 1);
        // the other way starts anew
        assert!(!m.wheel(0.9));
        assert!(m.wheel(0.2));
        assert_eq!(m.viewport.first, 0);
        assert!(!m.wheel(1.0), "nothing further up");
        assert!(m.wheel(-3.0));
        assert_eq!(m.viewport.first, 3);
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
        let mut up = false;
        let acts = track(m.show_fired(&rows, &[], 100.0, up, false), &mut up);
        assert_eq!(acts, [Act::Map, Act::Animate]);
        assert!(up);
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
        assert_eq!(m.show_fired(&rows, &[], 0.0, false, false), []);
        assert_eq!(m.anchor, None);
    }

    #[test]
    fn the_hide_timer_hides_unless_the_list_the_slot_or_a_window_menu_holds_the_pointer() {
        let rows = vec![win(0, false)];
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        let mut up = false;
        track(m.show_fired(&rows, &[], 0.0, up, false), &mut up);
        m.tick(40.0);
        m.exit(Some(&"w:0".to_string()));
        m.list_hover(true);
        assert_eq!(m.hide_fired(50.0, up, false), [], "the pointer is on the list");
        m.list_hover(false);
        assert_eq!(m.hide_fired(50.0, up, true), [], "a menu of a row is open");
        assert_eq!(m.hide_fired(50.0, up, false), [Act::Animate], "the drop-out runs first");
        assert!(up);
        assert_eq!(m.hide_fired(60.0, up, false), [], "already dropping out");
        assert_eq!(track(m.tick(80.0), &mut up), [Act::Vanish, Act::Unmap], "the last picture is the empty one, then the window goes");
        assert!(!up);
        assert_eq!(m.anchor, None);
    }

    #[test]
    fn a_list_a_held_finger_asked_for_comes_at_once_and_stays_until_a_tap_ends_it() {
        let rows = vec![win(0, false)];
        let mut m = ListModel::default();
        let mut up = false;
        let slot = "w:0".to_string();
        let acts = track(m.hold(&rows, &[], &slot, 0.0, up, true).unwrap(), &mut up);
        assert_eq!(acts, [Act::CancelShow, Act::CancelHide, Act::Map, Act::Animate], "no wait: the finger is not passing by");
        assert!(up && m.held);
        assert_eq!(m.anchor, Some(slot.clone()));
        m.tick(40.0);
        // the finger is lifted: it rests nowhere, on the slot or on the list, and the list stays
        assert_eq!(m.hide_fired(50.0, up, false), []);
        // a tap on a button of a row comes and goes over the list
        m.list_hover(true);
        m.list_hover(false);
        assert_eq!(m.hide_fired(60.0, up, false), []);
        // the menu of a row that closes leaves it too
        assert_eq!(m.window_menu_ended(70.0, up), [Act::Redraw]);
        // a press on the panel ends it at once
        assert_eq!(track(m.press_beside(80.0, up), &mut up), [Act::Unmap]);
        assert!(!up && !m.held);
        assert_eq!(m.press_beside(90.0, up), [], "nothing is held any more");
    }

    #[test]
    fn a_held_finger_on_a_slot_without_windows_asks_for_no_list() {
        let rows = vec![launcher()];
        let mut m = ListModel::default();
        let key = rows[0].key.clone();
        assert_eq!(m.hold(&rows, &[], &key, 0.0, false, true), None);
        assert!(!m.held);
        assert_eq!(m.hold(&rows, &[], &"gone".to_string(), 0.0, false, true), None);
    }

    #[test]
    fn a_held_list_is_the_pointers_once_the_pointer_enters_a_slot_and_goes_when_its_window_goes() {
        let rows = vec![win(0, false)];
        let mut m = ListModel::default();
        let mut up = false;
        let slot = "w:0".to_string();
        track(m.hold(&rows, &[], &slot, 0.0, up, true).unwrap(), &mut up);
        m.tick(40.0);
        m.enter(Some(slot.clone()));
        assert!(!m.held);
        m.exit(Some(&slot));
        assert_eq!(m.hide_fired(50.0, up, false), [Act::Animate], "it hides as any list the pointer left");
        // the compositor took the window of a held list (a tap on another program): the model keeps nothing of it
        let mut m = ListModel::default();
        let mut up = false;
        track(m.hold(&rows, &[], &slot, 0.0, up, true).unwrap(), &mut up);
        m.window_gone();
        assert!(!m.held);
        assert_eq!(m.anchor, None);
    }

    #[test]
    fn re_entering_the_same_slot_while_dropping_out_drops_in_again_from_where_it_is() {
        let rows = vec![win(0, false)];
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        let mut up = false;
        track(m.show_fired(&rows, &[], 0.0, up, false), &mut up);
        m.tick(30.0);
        m.exit(Some(&"w:0".to_string()));
        m.hide_fired(100.0, up, false);
        let mid = m.offset_at(112.0);
        assert!(mid < 0.0);
        m.enter(Some("w:0".into()));
        let acts = track(m.show_fired(&rows, &[], 112.0, up, false), &mut up);
        assert_eq!(acts, [Act::Animate], "no new window: the same one drops in again");
        assert!(up);
        assert!((m.offset_at(112.0) - mid).abs() < 1e-9, "from the current offset");
    }

    #[test]
    fn moving_to_another_slot_with_windows_moves_the_one_window_and_drops_in_from_above() {
        let rows = vec![win(0, false), win(1, false)];
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        let mut up = false;
        track(m.show_fired(&rows, &[], 0.0, up, false), &mut up);
        m.tick(40.0);
        m.enter(Some("w:1".into()));
        let acts = track(m.show_fired(&rows, &[], 50.0, up, false), &mut up);
        // the Dialog is one object: it is already visible, so it is placed at the new slot, not mapped again
        assert_eq!(acts, [Act::Resize, Act::Animate]);
        assert!(up);
        assert_eq!(m.anchor.as_deref(), Some("w:1"));
        assert_eq!(m.offset_at(50.0), -46.0);
    }

    #[test]
    fn a_click_or_a_drag_closes_the_list_at_once() {
        let rows = vec![win(0, false)];
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        let mut up = false;
        track(m.show_fired(&rows, &[], 0.0, up, false), &mut up);
        assert_eq!(track(m.click_began(10.0, up), &mut up), [Act::CancelShow, Act::Unmap]);
        assert!(!up);
        m.enter(Some("w:0".into()));
        track(m.show_fired(&rows, &[], 100.0, up, false), &mut up);
        let acts = m.drag_started(110.0, up);
        assert_eq!(acts, [Act::CancelShow, Act::CancelHide, Act::Unmap]);
        assert_eq!(m.hover, None);
    }

    #[test]
    fn a_slot_that_goes_clears_the_hover_the_selection_and_the_list() {
        let rows = vec![win(0, false)];
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        let mut up = false;
        track(m.show_fired(&rows, &[], 0.0, up, false), &mut up);
        let acts = track(m.slot_gone(&"w:0".to_string(), 10.0, up), &mut up);
        assert!(acts.contains(&Act::CancelShow) && acts.contains(&Act::Unmap), "{acts:?}");
        assert_eq!((m.hover.clone(), m.selected.clone(), m.anchor.clone(), up), (None, None, None, false));
    }

    #[test]
    fn the_rows_changing_under_an_open_list_redraws_resizes_or_closes_it() {
        let rows = vec![win(0, false)];
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        let mut up = false;
        track(m.show_fired(&rows, &[], 0.0, up, false), &mut up);
        assert_eq!(m.refresh(&rows, &[], 5.0, up), [], "nothing changed");
        let mut active = rows.clone();
        active[0].active = true;
        assert_eq!(m.refresh(&active, &[], 6.0, up), [Act::Redraw]);
        // the window closed: the slot is a launcher row now with no window -> the list closes at once
        let gone = vec![TopRow { key: "w:0".into(), is_window: false, is_launcher: true, uuid: String::new(), ..win(0, false) }];
        assert_eq!(track(m.refresh(&gone, &[], 7.0, up), &mut up), [Act::Unmap]);
        assert!(!up);
        assert_eq!(m.refresh(&gone, &[], 8.0, up), [], "no window, nothing to follow");
    }

    #[test]
    fn closing_the_window_menu_hides_the_list_unless_the_slot_is_hovered() {
        let rows = vec![win(0, false)];
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        let mut up = false;
        track(m.show_fired(&rows, &[], 0.0, up, false), &mut up);
        m.tick(40.0);
        m.exit(Some(&"w:0".to_string()));
        assert_eq!(m.window_menu_opened(), [Act::CancelHide, Act::Redraw]);
        let acts = m.window_menu_ended(50.0, up);
        assert_eq!(acts, [Act::Redraw, Act::Animate]);
        // hovered: it stays
        let mut m = ListModel::default();
        let mut up = false;
        m.enter(Some("w:0".into()));
        track(m.show_fired(&rows, &[], 0.0, up, false), &mut up);
        m.tick(40.0);
        m.window_menu_opened();
        assert_eq!(m.window_menu_ended(50.0, up), [Act::Redraw]);
    }

    #[test]
    fn a_row_menu_that_never_opened_cannot_hold_the_list_up() {
        // P1-1: `window_menu_opened` leaves no flag behind; whether a menu window exists comes in with each hide timer
        let rows = vec![win(0, false)];
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        m.show_fired(&rows, &[], 0.0, false, false);
        m.tick(40.0);
        m.exit(Some(&"w:0".to_string()));
        m.window_menu_opened();
        assert_eq!(m.hide_fired(50.0, true, false), [Act::Animate], "no menu window: the list hides");
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        m.show_fired(&rows, &[], 0.0, false, false);
        m.tick(40.0);
        m.exit(Some(&"w:0".to_string()));
        m.window_menu_opened();
        assert_eq!(m.hide_fired(50.0, true, true), [], "a menu window exists: the list stays");
    }

    #[test]
    fn hide_now_with_a_window_up_always_unmaps() {
        // P12-5: the window is up, so the model ends it, whatever else it believes
        let rows = vec![win(0, false)];
        let mut m = ListModel::default();
        assert_eq!(m.hide(true, 0.0, true), [Act::Unmap], "a fresh model");
        m.enter(Some("w:0".into()));
        m.show_fired(&rows, &[], 0.0, false, false);
        m.exit(Some(&"w:0".to_string()));
        m.hide_fired(10.0, true, false);
        assert!(m.animating());
        assert_eq!(m.hide(true, 15.0, true), [Act::Unmap], "mid drop-out");
        m.window_gone();
        assert_eq!(m.hide(true, 20.0, true), [Act::Unmap], "after the window went");
    }

    #[test]
    fn a_window_that_is_gone_leaves_the_model_ready_to_map_again() {
        let rows = vec![win(0, false)];
        let mut m = ListModel::default();
        m.enter(Some("w:0".into()));
        assert_eq!(m.show_fired(&rows, &[], 0.0, false, false), [Act::Map, Act::Animate]);
        assert!(m.animating());
        m.window_gone();
        assert!(!m.animating());
        assert_eq!(m.anchor, None);
        assert_eq!(m.show_fired(&rows, &[], 5.0, false, false), [Act::Map, Act::Animate], "mapped anew, not resized");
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
        m.show_fired(&rows, &[], 0.0, false, false);
        assert_eq!(m.wins.len(), 2);
        assert_eq!(m.hover_row(Some(1)), [Act::Redraw]);
        assert_eq!(m.hover_row(Some(1)), []);
        // the pointer brushes the neighbour on its way into the list, then a window changes its title: still the group's windows
        let mut rows = vec![rows[0].clone(), win(1, false)];
        m.enter(Some("w:1".into()));
        m.exit(Some(&"w:1".into()));
        rows[0].children[0].title = "new".into();
        m.refresh(&rows, &[], 1.0, true);
        assert_eq!(m.wins.iter().map(|w| w.title.as_str()).collect::<Vec<_>>(), ["new", "c1"]);
    }
}
