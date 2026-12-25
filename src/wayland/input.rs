//! The input model of the panel (step 1.5): what pointer, touch and pen events mean for the items. Pure logic, no Wayland types, so
//! every rule is unit-tested; `seat.rs` / `seat_tablet.rs` translate protocol events into [`Ev`], `Panel::input` applies the
//! resulting [`Effect`]s (logging, dim/lit, underline, damage).
//!
//! Original (indicator `main.qml`, one shared `MouseArea` per indicator, IND:597-634), every rule checked against Qt 6.12
//! `qquickmousearea.cpp` (clone at `src-qt/`):
//! * `enabled: kind != gap && kind != workspace` (gap and strip have no area here; the strip's per-cell handlers are step 3.5), the stock
//!   kickoff slot is not ours either (its stock applet owns it, step 5.4): no [`Area`].
//! * `acceptedButtons` = Left, telegram Left + Right (INP-001). A press of another button is not accepted: it falls through to
//!   the stock applet's context menu (CTX rows, step 2.5b): [`Effect::Unaccepted`].
//! * `hoverEnabled: true`, `containsMouse` drives the light: `opacity = 1` for the item under the pointer (or with an open popup), else
//!   0.62 (IND:482, LAY-012). A press sets `hovered` (mousePressEvent:641); while a button is held `hovered = contains(pos)`
//!   (mouseMoveEvent:660).
//! * `clicked` = release of a button that was pressed in this area with `hovered` true (setPressed:1244): no timer, no long press
//!   (`pressAndHold` is not connected), `doubleClicked` is not connected either, so a second quick click clicks again.
//! * `contains` = `x >= 0 && y >= 0 && x < width && y < height` of the item (qquickitem.cpp:8941): half-open.
//! * Press on a popup kind flips the underline in the same frame: `PopupClicks.press(anchor, !popupOpen)` (IND:613-618), telegram only
//!   for the Right button. The underline is the optimistic `desiredCentre`; popupd (step 2.4b) clears it when the popup starts closing
//!   ([`Interaction::popup_closed`]).
//! * Wheel: `onWheel` accepts the audio indicator and the battery (owner 18.12: brightness), `steps = angleDelta.y / 120` (IND:626-633).
//!
//! Sources: `pointer`, `touch` (Qt turns the first touch point into mouse press/release when no item takes touch: tap = Left click, no
//! long press, R1 §3.2) and `pen` (a `zwp_tablet_tool_v2` tool: Qt's `QWaylandTabletToolV2` collects a frame and sends one tablet
//! event; `ToolState` is that frame logic).

use crate::layout::{Rect, Slot, SlotKind};

/// Which device the event came from (the `source=` of the click log line).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Pointer,
    Touch,
    Pen,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Pointer => "pointer",
            Source::Touch => "touch",
            Source::Pen => "pen",
        }
    }

    fn index(self) -> usize {
        match self {
            Source::Pointer => 0,
            Source::Touch => 1,
            Source::Pen => 2,
        }
    }

    pub const ALL: [Source; 3] = [Source::Pointer, Source::Touch, Source::Pen];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
}

impl Button {
    pub fn as_str(self) -> &'static str {
        match self {
            Button::Left => "left",
            Button::Right => "right",
        }
    }

    /// `BTN_LEFT/RIGHT` of `wl_pointer.button`; middle and other buttons do nothing.
    pub fn from_pointer(code: u32) -> Option<Button> {
        match code {
            0x110 => Some(Button::Left),
            0x111 => Some(Button::Right),
            _ => None,
        }
    }

    /// Tablet tip and secondary barrel button map to Left and Right; the primary barrel button does nothing.
    pub fn from_tablet(code: u32) -> Option<Button> {
        match code {
            0x110 => Some(Button::Left),
            0x14c => Some(Button::Right),
            _ => None,
        }
    }
}

/// `acceptedButtons` of the shared MouseArea.
pub fn accepts(kind: &str, button: Button) -> bool {
    // a cell of the workspace strip has its own MouseArea with the default `acceptedButtons` (Left only, IND:714); the right button
    // goes through to the stock context menu (INP-027)
    if kind == "cell" {
        return button == Button::Left;
    }
    if matches!(kind, "telegram" | "dock-slot" | "sni") { matches!(button, Button::Left | Button::Right) } else { button == Button::Left }
}

/// `hasPopup` (IND:36).
pub fn has_popup(kind: &str) -> bool {
    matches!(kind, "tray" | "wifi" | "ping" | "battery" | "audio" | "layout" | "weather" | "date" | "clock" | "power" | "telegram")
}

/// Does a press of `button` on `kind` flip the underline (IND:613-618: popup kinds, telegram only for the Right button).
pub fn press_flips_underline(kind: &str, button: Button) -> bool {
    has_popup(kind) && (kind != "telegram" || button == Button::Right)
}

/// Opacity of an indicator (LAY-012): lit 1.0, else 0.62.
pub fn opacity(lit: bool) -> f64 {
    if lit { 1.0 } else { 0.62 }
}

/// One clickable item: a MouseArea.
#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    pub key: String,
    pub kind: String,
    /// Index of the item in the scene (the order of the `SlotKind::Item` slots).
    pub item: usize,
    /// The area in panel-window logical px (layout `Slot.hit`: the slot plus the hidden tray slot in front, INP-002).
    pub rect: Rect,
    /// The item's own rectangle (the applet the tooltip hangs under: `rect` without the tray slot the shared MouseArea spans, INP-002).
    pub slot: Rect,
    /// What the open-popup underline spans (`underlineItem`: the picture or the glyph; popup kinds only), logical px.
    pub underline: Option<Rect>,
    /// Where a menu of this item hangs (`popupAnchor().x` before rounding, panel-local logical px; `Slot::anchor_x`).
    pub anchor_x: Option<f64>,
    /// What stands in a place whose occupant changes: the dock's row in this slot (`key` names the place, `dock-3`).
    pub owner: Option<String>,
}

impl Area {
    /// What a held button and a hover belong to across a new table: the row of the dock, not the place it stood in; else the item.
    pub(super) fn id(&self) -> &str {
        self.owner.as_deref().unwrap_or(&self.key)
    }

    pub fn contains(&self, p: (f64, f64)) -> bool {
        p.0 >= self.rect.x && p.1 >= self.rect.y && p.0 < self.rect.x + self.rect.w && p.1 < self.rect.y + self.rect.h
    }
}

/// The hit-test table of one panel, from the layout.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HitTable {
    pub areas: Vec<Area>,
}

impl HitTable {
    /// One area per Sky indicator with a hit rectangle; gap, workspace (no hit), the kickoff slot and the dock are not ours.
    pub fn from_layout(slots: &[Slot]) -> HitTable {
        let mut areas = Vec::new();
        let mut item = 0usize;
        for slot in slots {
            let SlotKind::Item(kind) = &slot.kind else { continue };
            let index = item;
            item += 1;
            // step 3.5: each cell of the workspace strip is its own mouse area (`MouseArea { anchors.fill: parent }` in the cell, IND:714)
            if kind == "workspace" {
                for (n, cell) in slot.cells.iter().enumerate() {
                    areas.push(Area { key: format!("cell-{}", n + 1), kind: "cell".to_string(), item: index, rect: *cell, slot: *cell, underline: None, anchor_x: None, owner: None });
                }
                continue;
            }
            // step 3.3: each shown slot of the dock is its own mouse area (`MouseArea { anchors.fill: parent }` in the delegate, dock main.qml:173-204)
            if kind == "dock" {
                for (n, cell) in slot.cells.iter().enumerate() {
                    areas.push(Area { key: format!("dock-{}", n + 1), kind: "dock-slot".to_string(), item: index, rect: *cell, slot: *cell, underline: None, anchor_x: None, owner: None });
                }
                continue;
            }
            if matches!(kind.as_str(), "kickoff" | "spacer" | "gap") {
                continue;
            }
            let Some(rect) = slot.hit else { continue };
            let underline = has_popup(kind).then(|| slot.picture.or(slot.glyph).unwrap_or(slot.rect));
            areas.push(Area { key: slot.key.clone(), kind: kind.clone(), item: index, rect, slot: slot.rect, underline, anchor_x: slot.anchor_x, owner: None });
        }
        HitTable { areas }
    }

    /// The rows of the dock's slots, left to right. True when a slot has another row than before.
    pub fn set_dock_rows(&mut self, rows: &[String]) -> bool {
        let mut changed = false;
        for (n, a) in self.areas.iter_mut().filter(|a| a.kind == "dock-slot").enumerate() {
            let row = rows.get(n);
            if a.owner.as_ref() != row {
                a.owner = row.cloned();
                changed = true;
            }
        }
        changed
    }

    /// The area under `p` (the last one wins when areas overlap: the later slot is on top, as in the original's z order).
    pub fn at(&self, p: (f64, f64)) -> Option<usize> {
        self.areas.iter().rposition(|a| a.contains(p))
    }
}

/// What the protocol layers tell the model, per source. Positions are surface-local logical px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ev {
    /// The device is over the panel's surface at `pos` (pointer enter, pen proximity in).
    Enter((f64, f64)),
    Motion((f64, f64)),
    /// The device left the surface (pointer leave, pen proximity out, touch never hovers).
    Leave,
    Button { button: Button, down: bool, pos: (f64, f64) },
    /// The sequence was cancelled (touch cancel, capability gone): no click.
    Cancel,
    /// `angleDelta.y / 120` of one wheel event (positive = away from the user = up).
    Wheel { steps: f64, pos: (f64, f64) },
    /// `angleDelta.x / 120` of one wheel event (horizontal axis; the tray's icons take it, `StatusNotifierItem.qml:82-84`).
    WheelX { steps: f64, pos: (f64, f64) },
}

/// What a model change asks the panel to do. Indices are areas of the table.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// `containsMouse` of an area changed (the telegram's `enter(slot)` / `exit(slot)` seam of step 2.2g).
    Hover { area: usize, enter: bool, source: Source },
    /// The item's light changed: `opacity` 1.0 / 0.62.
    Lit { area: usize, on: bool },
    Underline { area: usize, on: bool },
    /// `onPressed` of an accepted button.
    Press { area: usize, button: Button, source: Source },
    /// A held button ended without a release: none is coming. Once per recorded press (one that hit nothing too), before the hover
    /// effects of the same event, so whatever the press had started is over when the hover moves.
    PressLost { button: Button, source: Source },
    /// `onClicked`: the dispatch seam, Stage 2 fills the actions.
    Click { area: usize, button: Button, source: Source },
    /// A button the area does not accept: the stock applet's context menu gets it (step 2.5b).
    Unaccepted { area: usize, button: Button, source: Source },
    /// A right press on no item (a gap of the panel): the panel's own context menu opens, as the containment's does.
    Background { button: Button, source: Source },
    /// `onWheel` accepted (the volume over audio; the brightness of the screens over the battery, owner 18.12).
    Wheel { area: usize, steps: f64 },
}

/// The one record of a held button of one source: made by the press, ended only by [`Interaction::end_press`]: by the release, or
/// without one by [`Interaction::lose_press`] (leave, cancel, a fresh enter, the source gone, the same button pressed again). The
/// release is delivered to `target`, never looked up again.
#[derive(Clone, Copy, Debug)]
struct Pressed {
    /// The area the press hit; `None` = the press hit nothing (a gap, the empty panel) or its item left the table while the button
    /// was down: it is still recorded, because the button is still held, so that it ends with the release, the leave or the cancel
    /// like any other and a later button of the chord does not start a click.
    target: Option<usize>,
    button: Button,
    /// The underline before this press while the press is the only word on it (`PopupClicks`: `pending`); `None` once
    /// `popup_state` published the authoritative value (the original's `pending = false`), after which nothing of the press is undone.
    optimistic: Option<Option<usize>>,
}

/// The state of all sources on one panel. It owns the held buttons: a press that will get no release is reported as
/// [`Effect::PressLost`].
#[derive(Debug)]
pub struct Interaction {
    table: HitTable,
    /// last position of each source while it is over the surface
    pos: [Option<(f64, f64)>; 3],
    /// `containsMouse` per source
    hover: [Option<usize>; 3],
    pressed: [Option<Pressed>; 3],
    /// the item whose popup underline is shown (`popupOpen`)
    underline: Option<usize>,
    /// Hover that moved because the TABLE changed under a still source (review R-15): what QtQuick sends as hover leave / enter when
    /// the item under the pointer changes. Kept by item key (the indices of the old table are gone); the application takes it after
    /// the event that replaced the table.
    rehover: Vec<HoverMove>,
}

/// One source's hover moved with a new table: the item it left (by key) and the area it entered. Delivery comes later, and by then
/// another table may stand: an index lives until the next table, so the entered area is named by its [`Area::id`].
#[derive(Clone, Debug, PartialEq)]
pub struct HoverMove {
    pub left: Option<String>,
    /// the row of the dock's slot that was left
    pub left_owner: Option<String>,
    pub entered: Option<String>,
    pub source: Source,
}

impl Interaction {
    pub fn new(table: HitTable) -> Interaction {
        Interaction { table, pos: [None; 3], hover: [None; 3], pressed: [None; 3], underline: None, rehover: Vec::new() }
    }

    pub fn table(&self) -> &HitTable {
        &self.table
    }

    pub fn underline(&self) -> Option<usize> {
        self.underline
    }

    /// Whether a panel press targets the popup currently underlined here. The caller uses this to close an own menu after this press;
    /// a press on another item closes the old menu first, so its published null cannot erase the new optimistic underline.
    pub fn press_on_underlined_item(&self, button: Button, pos: (f64, f64)) -> bool {
        self.table.at(pos).is_some_and(|area| {
            self.underline == Some(area) && press_flips_underline(&self.table.areas[area].kind, button)
        })
    }

    /// The hover moves of the table replacements since the last call (see [`HoverMove`]), as far as they are still true: an area is
    /// entered only if the source is on it now, and not left if the source is on it again. A move with nothing left is dropped.
    pub fn take_rehover(&mut self) -> Vec<HoverMove> {
        let mut moves = std::mem::take(&mut self.rehover);
        moves.retain_mut(|m| {
            let now = self.hover[m.source.index()].and_then(|a| self.table.areas.get(a)).map(Area::id);
            if m.entered.as_deref() != now {
                m.entered = None;
            }
            if now.is_some() && m.left_owner.as_deref().or(m.left.as_deref()) == now {
                m.left = None;
                m.left_owner = None;
            }
            m.left.is_some() || m.entered.is_some()
        });
        moves
    }

    /// Whether a button (or a finger) that went down on this panel is still down.
    pub fn pressed(&self) -> bool {
        self.pressed.iter().any(Option::is_some)
    }

    /// Whether this button of this source is down on this panel.
    pub fn held(&self, source: Source, button: Button) -> bool {
        self.pressed[source.index()].is_some_and(|p| p.button == button)
    }

    pub fn hovered(&self, source: Source) -> Option<usize> {
        self.hover[source.index()]
    }

    /// A pointer or a pen is over the area (a finger never hovers).
    pub fn under_pointer(&self, area: usize) -> bool {
        self.hover.contains(&Some(area))
    }

    fn lit_of(&self, area: usize) -> bool {
        self.underline == Some(area) || self.hover.contains(&Some(area))
    }

    pub fn lit(&self) -> Vec<bool> {
        (0..self.table.areas.len()).map(|a| self.lit_of(a)).collect()
    }

    /// Hover of a source from its position: while a button is held the pressed area keeps the grab (`hovered = contains`).
    fn rehover(&mut self, src: Source, fx: &mut Vec<Effect>) {
        let i = src.index();
        let new = match (self.pressed[i], self.pos[i]) {
            (Some(Pressed { target: Some(a), .. }), Some(pos)) => self.table.areas[a].contains(pos).then_some(a),
            (Some(Pressed { target: Some(_), .. }), None) => None,
            // a press that hit nothing grabs nothing: the hover follows the position
            (Some(Pressed { target: None, .. }), Some(pos)) if src != Source::Touch => self.table.at(pos),
            (Some(Pressed { target: None, .. }), _) => None,
            // touch never hovers: it only lights what it holds (a finger is not a pointer)
            (None, _) if src == Source::Touch => None,
            (None, Some(pos)) => self.table.at(pos),
            (None, None) => None,
        };
        let old = self.hover[i];
        if old != new {
            if let Some(a) = old {
                fx.push(Effect::Hover { area: a, enter: false, source: src });
            }
            if let Some(a) = new {
                fx.push(Effect::Hover { area: a, enter: true, source: src });
            }
            self.hover[i] = new;
        }
    }

    /// One event of one source. The effects come in the order the original's handlers run: hover, press / click, then the light.
    pub fn handle(&mut self, src: Source, ev: Ev) -> Vec<Effect> {
        let before = self.lit();
        let underline_before = self.underline;
        let mut fx = Vec::new();
        let i = src.index();
        match ev {
            Ev::Enter(p) => {
                self.pos[i] = Some(p);
                // a button still recorded at a fresh enter: its release went elsewhere and will not come
                self.lose_press(src, &mut fx);
                self.rehover(src, &mut fx);
            }
            Ev::Motion(p) => {
                self.pos[i] = Some(p);
                self.rehover(src, &mut fx);
            }
            Ev::Leave => {
                self.pos[i] = None;
                // the compositor does not move the focus while a button is held (a drag past the edge arrives as motion outside), so a
                // leave with a press recorded means something took the button away: its release goes there
                self.lose_press(src, &mut fx);
                self.rehover(src, &mut fx);
            }
            Ev::Button { button, down, pos } => {
                self.pos[i] = Some(pos);
                if down {
                    self.press(src, button, pos, &mut fx);
                } else {
                    self.release(src, button, pos, &mut fx);
                }
            }
            Ev::Cancel => {
                self.lose_press(src, &mut fx);
                self.rehover(src, &mut fx);
            }
            // the panel's own items take no horizontal wheel (`onWheel` reads `angleDelta.y` only, IND:626-633)
            Ev::WheelX { pos, .. } => self.pos[i] = Some(pos),
            Ev::Wheel { steps, pos } => {
                self.pos[i] = Some(pos);
                if let Some(a) = self.table.at(pos)
                    && matches!(self.table.areas[a].kind.as_str(), "audio" | "battery" | "layout")
                    && steps != 0.0
                {
                    fx.push(Effect::Wheel { area: a, steps });
                }
            }
        }
        self.underline_changes(underline_before, &mut fx);
        self.light_changes(&before, &mut fx);
        fx
    }

    fn press(&mut self, src: Source, button: Button, pos: (f64, f64), fx: &mut Vec<Effect>) {
        let i = src.index();
        // a new down of the button already recorded means the old press is over (the compositor is the source of truth; its up never
        // reached us): the old record ends without a click, the new press starts. Only a DIFFERENT button is a chord.
        if self.pressed[i].is_some_and(|p| p.button == button) {
            self.lose_press(src, fx);
        }
        let Some(a) = self.table.at(pos) else {
            // nothing under the press: recorded all the same (see [`Pressed::target`]); one held button per source
            if self.pressed[i].is_none() {
                self.pressed[i] = Some(Pressed { target: None, button, optimistic: None });
            }
            if button == Button::Right {
                fx.push(Effect::Background { button, source: src });
            }
            return;
        };
        let kind = self.table.areas[a].kind.clone();
        if !accepts(&kind, button) {
            fx.push(Effect::Unaccepted { area: a, button, source: src });
            return;
        }
        // one held button per source: a second button while one is held is not tracked (a chord is not a click anywhere in the original)
        if self.pressed[i].is_some() {
            return;
        }
        self.pressed[i] = Some(Pressed { target: Some(a), button, optimistic: Some(self.underline) });
        // mousePressEvent: `setHovered(true)`
        self.rehover(src, fx);
        fx.push(Effect::Press { area: a, button, source: src });
        if press_flips_underline(&kind, button) {
            self.underline = if self.underline == Some(a) { None } else { Some(a) };
        }
    }

    fn release(&mut self, src: Source, button: Button, pos: (f64, f64), fx: &mut Vec<Effect>) {
        let i = src.index();
        let Some(p) = self.pressed[i] else { return };
        if p.button != button {
            return;
        }
        // `isclick = wasPressed && hovered`: the pointer is still inside the area it pressed (the recorded one, not the one under it now)
        let clicked = p.target.filter(|a| self.table.areas[*a].contains(pos));
        self.end_press(i, clicked.is_some());
        if let Some(area) = clicked {
            fx.push(Effect::Click { area, button, source: src });
        }
        self.rehover(src, fx);
    }

    /// A held button of a source ends without its release: no click, and the loss is told.
    fn lose_press(&mut self, src: Source, fx: &mut Vec<Effect>) {
        let i = src.index();
        if let Some(p) = self.pressed[i] {
            self.end_press(i, false);
            fx.push(Effect::PressLost { button: p.button, source: src });
        }
    }

    /// The one place a held button of a source ends. A press that ends without a click gives the underline back to what it was before
    /// the press, unless `popup_state` has spoken since; then its word stands. After a click the underline is left to `popup_state`.
    fn end_press(&mut self, i: usize, clicked: bool) {
        if let Some(Pressed { optimistic: Some(before), .. }) = self.pressed[i].take()
            && !clicked
        {
            self.underline = before;
        }
    }

    /// Light changes since `before`: the ones that go dim come first, so a log or a frame never shows two lit items for one move.
    fn light_changes(&self, before: &[bool], fx: &mut Vec<Effect>) {
        for on in [false, true] {
            for (a, was) in before.iter().enumerate() {
                if self.lit_of(a) != *was && self.lit_of(a) == on {
                    fx.push(Effect::Lit { area: a, on });
                }
            }
        }
    }

    /// popupd says the popup starts closing (or is gone): the underline goes (the same as [`Interaction::popup_state`] with no target).
    pub fn popup_closed(&mut self) -> Vec<Effect> {
        self.popup_state(None)
    }

    /// Step 2.4b: the published popup state reached this panel (`PopupClicks.setJson`: the authoritative value replaces the optimistic
    /// one of a press, `pending = false`). `target` is the area whose underline span holds the published centre on this output
    /// (`dbus::popupstate::underline_target`), `None` = no popup here. The underline moves there; the light follows it.
    pub fn popup_state(&mut self, target: Option<usize>) -> Vec<Effect> {
        let before = self.lit();
        let underline_before = self.underline;
        self.underline = target.filter(|a| *a < self.table.areas.len());
        // the authoritative value replaces the optimistic one: a press still held has nothing left to undo
        for p in self.pressed.iter_mut().flatten() {
            p.optimistic = None;
        }
        let mut fx = Vec::new();
        self.underline_changes(underline_before, &mut fx);
        self.light_changes(&before, &mut fx);
        fx
    }

    /// The underline rectangle of every area (`None` = the kind has no popup), in table order: the spans `popupstate::underline_target` reads.
    pub fn underline_spans(&self) -> Vec<Option<crate::layout::Rect>> {
        self.table.areas.iter().map(|a| a.underline).collect()
    }

    /// A source is gone (capability removed, tool removed): its hover and its held button end, no click.
    pub fn reset(&mut self, src: Source) -> Vec<Effect> {
        let before = self.lit();
        let underline_before = self.underline;
        let mut fx = Vec::new();
        let i = src.index();
        self.lose_press(src, &mut fx);
        self.pos[i] = None;
        self.rehover(src, &mut fx);
        self.underline_changes(underline_before, &mut fx);
        self.light_changes(&before, &mut fx);
        fx
    }

    /// The panel was laid out again (size, scale, a tray or clock change): new table, state carried over by item key. A held button
    /// follows its item (the release goes to the item that was pressed, whatever index it has now); when the item is gone the button
    /// stays recorded without a target: its release is no click, and the underline goes back at once. Hover is derived again from
    /// the positions. Returns the effects that bring a FRESH scene to the current state: every lit area and the underline.
    pub fn replace_table(&mut self, table: HitTable) -> Vec<Effect> {
        let old = std::mem::take(&mut self.table.areas);
        let carry = |at: Option<usize>| at.and_then(|o| old.get(o)).and_then(|was| table.areas.iter().position(|a| a.id() == was.id()));
        let underline = carry(self.underline);
        let held = self.pressed;
        let hovered_before: Vec<Option<&Area>> = self.hover.iter().map(|h| h.and_then(|o| old.get(o))).collect();
        self.underline = underline;
        for (i, held) in held.into_iter().enumerate() {
            self.pressed[i] = held.map(|p| match p.target {
                None => p,
                Some(old) => match carry(Some(old)) {
                    Some(target) => Pressed { target: Some(target), optimistic: p.optimistic.map(carry), ..p },
                    None => {
                        // the pressed item is gone: no click for this press any more and the underline goes back to what it was; the button
                        // is still down, so the record stays until its release
                        if let Some(before) = p.optimistic {
                            self.underline = carry(before);
                        }
                        Pressed { target: None, optimistic: None, ..p }
                    }
                },
            });
        }
        self.table = table;
        self.hover = [None; 3];
        let mut ignored = Vec::new();
        for src in Source::ALL {
            self.rehover(src, &mut ignored);
            let entered = self.hover[src.index()].map(|a| self.table.areas[a].id());
            let left = hovered_before[src.index()];
            if left.map(Area::id) != entered {
                self.rehover.push(HoverMove { left: left.map(|a| a.key.clone()), left_owner: left.and_then(|a| a.owner.clone()), entered: entered.map(str::to_string), source: src });
            }
        }
        let mut fx: Vec<Effect> = Vec::new();
        if let Some(a) = self.underline {
            fx.push(Effect::Underline { area: a, on: true });
        }
        for a in 0..self.table.areas.len() {
            if self.lit_of(a) {
                fx.push(Effect::Lit { area: a, on: true });
            }
        }
        fx
    }

    /// The underline moved since `before`: the old one goes off, the new one comes on.
    fn underline_changes(&self, before: Option<usize>, fx: &mut Vec<Effect>) {
        if before == self.underline {
            return;
        }
        if let Some(a) = before {
            fx.push(Effect::Underline { area: a, on: false });
        }
        if let Some(a) = self.underline {
            fx.push(Effect::Underline { area: a, on: true });
        }
    }
}

// ------------------------------------------------------------------------------------------------ pen: tablet-v2 frames

/// Wire state of one tool between two `frame` events (Qt's `QWaylandTabletToolV2::State`).
#[derive(Clone, Debug, PartialEq)]
pub struct ToolWire<S> {
    /// the surface the tool is in proximity of
    pub surface: Option<S>,
    pub pos: (f64, f64),
    /// the tip touches (`down` / `up`)
    pub down: bool,
    /// Right barrel button and Left (rare); primary barrel button is ignored.
    pub buttons: [bool; 2],
}

impl<S> Default for ToolWire<S> {
    fn default() -> Self {
        ToolWire { surface: None, pos: (0.0, 0.0), down: false, buttons: [false; 2] }
    }
}

/// One event of a frame, for the panel that owns `surface`.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolOut<S> {
    pub surface: S,
    pub ev: Ev,
}

/// A tablet tool: `pending` is what the events since the last frame say, `applied` what the last frame already delivered.
#[derive(Debug, Default)]
pub struct ToolState<S> {
    pub pending: ToolWire<S>,
    applied: ToolWire<S>,
}

impl<S: Clone + PartialEq> ToolState<S> {
    pub fn new() -> ToolState<S> {
        ToolState { pending: ToolWire::default(), applied: ToolWire::default() }
    }

    pub fn set_button(&mut self, button: Button, down: bool) {
        let i = match button {
            Button::Left => 0,
            Button::Right => 1,
        };
        self.pending.buttons[i] = down;
    }

    /// `buttons` of the tablet event: the barrel buttons plus Left while the tip touches (`m_pending.buttons | down ? Left`).
    fn held(w: &ToolWire<S>) -> [bool; 2] {
        [w.buttons[0] || w.down, w.buttons[1]]
    }

    /// `zwp_tablet_tool_v2.frame`: turn the pending state into pointer-like events. Leaving proximity delivers the releases of the same
    /// frame first (protocol: "a button release event is sent before this proximity event ... in the same frame"), then the leave.
    pub fn frame(&mut self) -> Vec<ToolOut<S>> {
        let mut out = Vec::new();
        let now = self.pending.clone();
        match (&now.surface, &self.applied.surface) {
            (None, None) => {}
            (None, Some(old)) => {
                let (was, is) = (Self::held(&self.applied), Self::held(&now));
                for (i, b) in [Button::Left, Button::Right].into_iter().enumerate() {
                    if was[i] && !is[i] {
                        out.push(ToolOut { surface: old.clone(), ev: Ev::Button { button: b, down: false, pos: self.applied.pos } });
                    }
                }
                // buttons the wire did not release end with the proximity (Qt resets both states): no click
                if was.iter().zip(is.iter()).any(|(w, i)| *w && *i) {
                    out.push(ToolOut { surface: old.clone(), ev: Ev::Cancel });
                }
                out.push(ToolOut { surface: old.clone(), ev: Ev::Leave });
                self.applied = ToolWire::default();
                self.pending = ToolWire::default();
                return out;
            }
            (Some(s), prev) => {
                let mut was = Self::held(&self.applied);
                if prev.as_ref() != Some(s) {
                    if let Some(old) = prev {
                        out.push(ToolOut { surface: old.clone(), ev: Ev::Cancel });
                        out.push(ToolOut { surface: old.clone(), ev: Ev::Leave });
                        was = Self::held(&now);
                    } else {
                        was = [false; 2];
                    }
                    out.push(ToolOut { surface: s.clone(), ev: Ev::Enter(now.pos) });
                } else if now.pos != self.applied.pos {
                    out.push(ToolOut { surface: s.clone(), ev: Ev::Motion(now.pos) });
                }
                let is = Self::held(&now);
                for (i, b) in [Button::Left, Button::Right].into_iter().enumerate() {
                    if was[i] != is[i] {
                        out.push(ToolOut { surface: s.clone(), ev: Ev::Button { button: b, down: is[i], pos: now.pos } });
                    }
                }
            }
        }
        self.applied = now;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, w: f64) -> Rect {
        Rect { x, y: 4.0, w, h: 39.0 }
    }

    fn area(key: &str, kind: &str, item: usize, x: f64, w: f64) -> Area {
        let underline = has_popup(kind).then(|| rect(x + 2.0, w - 4.0));
        Area { key: key.into(), kind: kind.into(), item, rect: rect(x, w), slot: rect(x, w), underline, anchor_x: None, owner: None }
    }

    /// apple 0..60, wifi 100..160, telegram 200..260, audio 300..360, cpu 400..440
    fn table() -> HitTable {
        HitTable {
            areas: vec![
                area("apple", "apple", 0, 0.0, 60.0),
                area("wifi", "wifi", 2, 100.0, 60.0),
                area("telegram", "telegram", 4, 200.0, 60.0),
                area("audio", "audio", 5, 300.0, 60.0),
                area("cpu", "cpu", 6, 400.0, 40.0),
            ],
        }
    }

    fn at(a: usize) -> (f64, f64) {
        let r = table().areas[a].rect;
        (r.x + r.w / 2.0, 20.0)
    }

    fn click(i: &mut Interaction, src: Source, a: usize, b: Button) -> Vec<Effect> {
        let p = at(a);
        let mut fx = i.handle(src, Ev::Enter(p));
        fx.extend(i.handle(src, Ev::Button { button: b, down: true, pos: p }));
        fx.extend(i.handle(src, Ev::Button { button: b, down: false, pos: p }));
        fx
    }

    fn clicks(fx: &[Effect]) -> Vec<(usize, Button, Source)> {
        fx.iter().filter_map(|e| if let Effect::Click { area, button, source } = e { Some((*area, *button, *source)) } else { None }).collect()
    }

    // parity: INP-001
    #[test]
    fn buttons_per_item_follow_the_r1_matrix() {
        // every ordinary item accepts Left; telegram accepts Left and Right
        for (a, kind) in [(0usize, "apple"), (1, "wifi"), (3, "audio"), (4, "cpu")] {
            for src in Source::ALL {
                let mut i = Interaction::new(table());
                assert_eq!(clicks(&click(&mut i, src, a, Button::Left)), vec![(a, Button::Left, src)], "{kind} left {src:?}");
                let mut i = Interaction::new(table());
                let fx = click(&mut i, src, a, Button::Right);
                assert!(clicks(&fx).is_empty(), "{kind} right is not accepted");
                assert!(fx.contains(&Effect::Unaccepted { area: a, button: Button::Right, source: src }));
            }
        }
        let mut i = Interaction::new(table());
        assert_eq!(clicks(&click(&mut i, Source::Pointer, 2, Button::Left)), vec![(2, Button::Left, Source::Pointer)]);
        let mut i = Interaction::new(table());
        assert_eq!(clicks(&click(&mut i, Source::Pointer, 2, Button::Right)), vec![(2, Button::Right, Source::Pointer)]);
        assert_eq!(Button::from_pointer(0x112), None, "middle pointer button does nothing");
        assert_eq!(Button::from_tablet(0x14b), None, "primary barrel button does nothing");
    }

    // parity: INP-001
    #[test]
    fn gap_workspace_and_empty_panel_have_no_area_so_nothing_happens() {
        let mut i = Interaction::new(table());
        // between the items and far to the right
        for x in [80.0, 180.0, 500.0, 2000.0] {
            let p = (x, 20.0);
            let mut fx = i.handle(Source::Pointer, Ev::Enter(p));
            fx.extend(i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: true, pos: p }));
            fx.extend(i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: false, pos: p }));
            assert!(fx.is_empty(), "{x}: {fx:?}");
            // the right button there opens the panel's own context menu (owner 02.12: a right press on any empty place)
            let fx = i.handle(Source::Pointer, Ev::Button { button: Button::Right, down: true, pos: p });
            assert_eq!(fx, [Effect::Background { button: Button::Right, source: Source::Pointer }], "{x}");
            assert!(i.handle(Source::Pointer, Ev::Button { button: Button::Right, down: false, pos: p }).is_empty(), "{x}");
        }
    }

    // parity: INP-001
    #[test]
    fn the_area_is_half_open_like_qquickitem_contains() {
        let t = table();
        assert_eq!(t.at((100.0, 4.0)), Some(1));
        assert_eq!(t.at((99.99, 20.0)), None);
        assert_eq!(t.at((159.99, 42.99)), Some(1));
        assert_eq!(t.at((160.0, 20.0)), None);
        assert_eq!(t.at((130.0, 43.0)), None, "y = 4 + 39 is outside");
        assert_eq!(t.at((130.0, 3.99)), None);
    }

    // parity: LAY-012 parity: INP-019
    #[test]
    fn only_the_item_under_the_pointer_is_lit() {
        let mut i = Interaction::new(table());
        let fx = i.handle(Source::Pointer, Ev::Enter(at(1)));
        assert_eq!(fx, vec![Effect::Hover { area: 1, enter: true, source: Source::Pointer }, Effect::Lit { area: 1, on: true }]);
        // moving inside the item changes nothing
        assert!(i.handle(Source::Pointer, Ev::Motion((at(1).0 + 5.0, 30.0))).is_empty());
        // moving to the next item: the first goes dim, the second lights
        let fx = i.handle(Source::Pointer, Ev::Motion(at(3)));
        assert_eq!(
            fx,
            vec![
                Effect::Hover { area: 1, enter: false, source: Source::Pointer },
                Effect::Hover { area: 3, enter: true, source: Source::Pointer },
                Effect::Lit { area: 1, on: false },
                Effect::Lit { area: 3, on: true },
            ]
        );
        // leaving the surface dims everything
        let fx = i.handle(Source::Pointer, Ev::Leave);
        assert_eq!(fx, vec![Effect::Hover { area: 3, enter: false, source: Source::Pointer }, Effect::Lit { area: 3, on: false }]);
        assert_eq!(opacity(true), 1.0);
        assert_eq!(opacity(false), 0.62);
    }

    // parity: LAY-012
    #[test]
    fn the_old_item_goes_dim_before_the_new_one_lights_whatever_their_order() {
        let mut i = Interaction::new(table());
        i.handle(Source::Pointer, Ev::Enter(at(3)));
        // from area 3 to area 1: the dim of 3 is listed before the light of 1 although 1 < 3
        let fx = i.handle(Source::Pointer, Ev::Motion(at(1)));
        let lits: Vec<&Effect> = fx.iter().filter(|e| matches!(e, Effect::Lit { .. })).collect();
        assert_eq!(lits, vec![&Effect::Lit { area: 3, on: false }, &Effect::Lit { area: 1, on: true }]);
    }

    // parity: INP-003 parity: LAY-011
    #[test]
    fn a_press_on_a_popup_item_flips_the_underline_in_the_same_event() {
        let mut i = Interaction::new(table());
        let p = at(1);
        i.handle(Source::Pointer, Ev::Enter(p));
        i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: true, pos: p });
        assert_eq!(i.underline(), Some(1), "underline is on after the press, before the release");
        i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: false, pos: p });
        assert_eq!(i.underline(), Some(1));
        // the second press on the same item closes it (`!popupOpen` = false)
        i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: true, pos: p });
        assert_eq!(i.underline(), None);
        i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: false, pos: p });
        // a press on another popup item moves it
        i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: true, pos: p });
        let q = at(3);
        i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: false, pos: p });
        i.handle(Source::Pointer, Ev::Motion(q));
        i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: true, pos: q });
        assert_eq!(i.underline(), Some(3), "left press underlines the new popup");
        // a kind without popup (apple, cpu) never underlines
        let mut j = Interaction::new(table());
        click(&mut j, Source::Pointer, 0, Button::Left);
        click(&mut j, Source::Pointer, 4, Button::Left);
        assert_eq!(j.underline(), None);
    }

    // parity: INP-003
    #[test]
    fn telegram_underlines_only_on_the_right_button_and_not_on_left() {
        let mut i = Interaction::new(table());
        click(&mut i, Source::Pointer, 2, Button::Left);
        assert_eq!(i.underline(), None, "left on telegram goes to the window list / toggle, no underline");
        click(&mut i, Source::Pointer, 2, Button::Right);
        assert_eq!(i.underline(), Some(2));
    }

    // parity: INP-003
    #[test]
    fn the_underline_lights_its_item_and_goes_when_the_popup_closes() {
        let mut i = Interaction::new(table());
        let fx = click(&mut i, Source::Pointer, 1, Button::Left);
        assert!(fx.contains(&Effect::Lit { area: 1, on: true }));
        // the pointer leaves: the item stays lit (popupOpen), the underline stays
        let fx = i.handle(Source::Pointer, Ev::Leave);
        assert!(!fx.iter().any(|e| matches!(e, Effect::Lit { on: false, .. })), "{fx:?}");
        assert_eq!(i.underline(), Some(1));
        // popupd: the popup starts closing
        let fx = i.popup_closed();
        assert_eq!(fx, vec![Effect::Underline { area: 1, on: false }, Effect::Lit { area: 1, on: false }]);
        assert_eq!(i.underline(), None);
        assert!(i.popup_closed().is_empty(), "idempotent");
    }

    // parity: INP-029 (setJson: the authoritative value replaces the optimistic one; pending = false), IND-008..IND-011 through the real range
    #[test]
    fn the_published_popup_state_replaces_the_optimistic_underline() {
        use crate::dbus::popupstate::{underline_target, Active, Input, PanelGeometry, State};
        let geometry = PanelGeometry { origin: (0.0, 0.0), output_y: 0.0, output_height: 900.0 };
        let mut i = Interaction::new(table());
        let spans = i.underline_spans();
        assert_eq!(spans.iter().map(Option::is_some).collect::<Vec<_>>(), vec![false, true, true, true, false], "popup kinds only");
        let mut model = State::new();
        // press on audio (area 3): optimistic underline at once
        click(&mut i, Source::Pointer, 3, Button::Left);
        assert_eq!(i.underline(), Some(3));
        // the panel's own menu reports `(x, y)` with x = the item centre: the verdict says the same, nothing moves
        let out = model.apply(Input::Panel(Some((330.0, 47.0))));
        assert!(out.published.is_some());
        let fx = i.popup_state(underline_target(model.active(), &geometry, &spans));
        assert!(fx.is_empty(), "the optimistic value was right: {fx:?}");
        assert_eq!(i.underline(), Some(3));
        // the pointer leaves (the menu is open: the item stays lit by the underline); the menu is closed from elsewhere (Escape): the
        // menu reports its close, the underline goes with it, the item dims
        i.handle(Source::Pointer, Ev::Leave);
        model.apply(Input::Panel(None));
        assert_eq!(model.active(), Active::NONE);
        let fx = i.popup_state(underline_target(model.active(), &geometry, &spans));
        assert_eq!(fx, vec![Effect::Underline { area: 3, on: false }, Effect::Lit { area: 3, on: false }]);
        // a shortcut opens the wifi menu without any press: the underline comes from the verdict alone, and lights the item
        model.apply(Input::Panel(Some((130.0, 47.0))));
        let fx = i.popup_state(underline_target(model.active(), &geometry, &spans));
        assert_eq!(fx, vec![Effect::Underline { area: 1, on: true }, Effect::Lit { area: 1, on: true }]);
        // a menu on the other output (y outside this output's range) lights nothing here
        model.apply(Input::Panel(Some((330.0, 1000.0))));
        let fx = i.popup_state(underline_target(model.active(), &geometry, &spans));
        assert_eq!(fx, vec![Effect::Underline { area: 1, on: false }, Effect::Lit { area: 1, on: false }]);
        // an area that does not exist (a stale index) is no underline
        assert!(i.popup_state(Some(99)).is_empty());
        assert_eq!(i.underline(), None);
    }

    // REGISTER P244 а: one own menu open (audio, area 3) and a press on another item (wifi, area 1). `App::deliver` closes the open
    // menu at the press and then hands the press to the panel; the close is a fact of the loop, and the loop's model
    // (`sources::PopupModel`, what `App::panel_menu` applies) takes it in that same step. The release opens the new menu. The new
    // item's underline goes on once and never off; one null is published, and before the new underline. (With the close arriving one
    // dispatch late, through the channel, the log was: audio off, wifi on, null, wifi off, 130, wifi on.)
    #[test]
    fn switching_own_menus_lights_the_new_item_once_and_publishes_one_null_before_it() {
        use crate::dbus::popupstate::{underline_target, Input, PanelGeometry};
        use crate::wayland::sources::PopupModel;
        let geometry = PanelGeometry { origin: (0.0, 0.0), output_y: 0.0, output_height: 900.0 };
        let mut i = Interaction::new(table());
        let spans = i.underline_spans();
        let mut model = PopupModel::default();
        let mut log: Vec<String> = Vec::new();
        fn underlines(fx: &[Effect], log: &mut Vec<String>) {
            for e in fx {
                if let Effect::Underline { area, on } = e {
                    log.push(format!("underline {area} {on}"));
                }
            }
        }
        // `App::popup_input`: a changed verdict goes to the panel's underline
        let mut tell = |i: &mut Interaction, input: Input, log: &mut Vec<String>| {
            if let Some(published) = model.apply(input).published {
                log.push(published.text());
                underlines(&i.popup_state(underline_target(published.active(), &geometry, &spans)), log);
            }
        };
        // the audio menu is open: its click, then its own report
        underlines(&click(&mut i, Source::Pointer, 3, Button::Left), &mut log);
        tell(&mut i, Input::Panel(Some((330.0, 47.0))), &mut log);
        assert_eq!(log, ["underline 3 true", "{\"centre\": 330.0, \"y\": 47.0}"]);
        log.clear();
        // the pointer goes to wifi and presses: `App::deliver` closes the audio menu first, then the panel takes the press
        underlines(&i.handle(Source::Pointer, Ev::Motion(at(1))), &mut log);
        tell(&mut i, Input::Panel(None), &mut log);
        underlines(&i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: true, pos: at(1) }), &mut log);
        // the release is the click that opens the network menu, which reports itself
        let fx = i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: false, pos: at(1) });
        assert_eq!(clicks(&fx), vec![(1, Button::Left, Source::Pointer)]);
        underlines(&fx, &mut log);
        tell(&mut i, Input::Panel(Some((130.0, 47.0))), &mut log);
        assert_eq!(
            log,
            ["{\"centre\": null, \"y\": null}", "underline 3 false", "underline 1 true", "{\"centre\": 130.0, \"y\": 47.0}"],
            "the close and the new underline in one step, one null and before the new underline, wifi on once and never off"
        );
        assert_eq!(i.underline(), Some(1));
    }

    #[test]
    fn second_click_close_leaves_next_press_ready_to_underline_once() {
        let mut i = Interaction::new(table());
        let pos = at(1);
        let press = Ev::Button { button: Button::Left, down: true, pos };
        let release = Ev::Button { button: Button::Left, down: false, pos };
        i.handle(Source::Pointer, Ev::Enter(pos));
        let opened = i.handle(Source::Pointer, press);
        assert!(opened.contains(&Effect::Underline { area: 1, on: true }));
        i.handle(Source::Pointer, release);
        i.popup_state(Some(1));

        // App::deliver closes an open menu around a press. Its order comes from the underline owner.
        let second = if i.press_on_underlined_item(Button::Left, pos) {
            let mut fx = i.handle(Source::Pointer, press);
            fx.extend(i.popup_state(None));
            fx
        } else {
            let mut fx = i.popup_state(None);
            fx.extend(i.handle(Source::Pointer, press));
            fx
        };
        i.handle(Source::Pointer, release);
        let third = i.handle(Source::Pointer, press);
        let underlines = |fx: Vec<Effect>| fx.into_iter().filter(|e| matches!(e, Effect::Underline { .. })).collect::<Vec<_>>();
        assert_eq!(underlines(second), vec![Effect::Underline { area: 1, on: false }], "the closing press turns the underline off once");
        assert_eq!(underlines(third), vec![Effect::Underline { area: 1, on: true }], "the next press turns it on once");
        assert_eq!(i.underline(), Some(1));
    }

    // parity: INP-004
    #[test]
    fn a_release_outside_the_pressed_area_is_not_a_click_and_a_return_is() {
        let mut i = Interaction::new(table());
        let p = at(1);
        i.handle(Source::Pointer, Ev::Enter(p));
        i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: true, pos: p });
        // drag out: the pressed area loses `containsMouse`, nothing else gains it (grab)
        let fx = i.handle(Source::Pointer, Ev::Motion(at(3)));
        assert!(fx.contains(&Effect::Hover { area: 1, enter: false, source: Source::Pointer }));
        assert!(!fx.iter().any(|e| matches!(e, Effect::Hover { area: 3, .. })), "{fx:?}");
        let fx = i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: false, pos: at(3) });
        assert!(clicks(&fx).is_empty());
        // press, drag out, come back, release: a click
        i.handle(Source::Pointer, Ev::Motion(p));
        i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: true, pos: p });
        i.handle(Source::Pointer, Ev::Motion(at(3)));
        i.handle(Source::Pointer, Ev::Motion(p));
        let fx = i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: false, pos: p });
        assert_eq!(clicks(&fx), vec![(1, Button::Left, Source::Pointer)]);
    }

    fn lost(fx: &[Effect]) -> usize {
        fx.iter().filter(|e| matches!(e, Effect::PressLost { .. })).count()
    }

    // parity: INP-004
    #[test]
    fn the_surface_leave_during_a_held_button_ends_the_press() {
        let mut i = Interaction::new(table());
        let p = at(1); // wifi: the press flips the underline on
        i.handle(Source::Pointer, Ev::Enter(p));
        down(&mut i, Source::Pointer, Button::Left, p);
        let fx = i.handle(Source::Pointer, Ev::Leave);
        let source = Source::Pointer;
        assert_eq!(
            fx,
            vec![
                Effect::PressLost { button: Button::Left, source },
                Effect::Hover { area: 1, enter: false, source },
                Effect::Underline { area: 1, on: false },
                Effect::Lit { area: 1, on: false },
            ]
        );
        assert!(!i.held(source, Button::Left) && !i.pressed());
        assert_eq!(i.underline(), None);
        let fx = up(&mut i, source, Button::Left, p);
        assert!(clicks(&fx).is_empty() && lost(&fx) == 0, "a late release is no click: {fx:?}");
        assert_eq!(lost(&i.handle(source, Ev::Enter(p))), 0, "the loss was told once");
    }

    #[test]
    fn every_end_without_a_release_is_told_once_and_a_release_never() {
        let p = at(1);
        let source = Source::Pointer;
        let gone = Effect::PressLost { button: Button::Left, source };
        let held = || {
            let mut i = Interaction::new(table());
            i.handle(source, Ev::Enter(p));
            down(&mut i, source, Button::Left, p);
            assert!(i.held(source, Button::Left) && !i.held(source, Button::Right) && !i.held(Source::Pen, Button::Left));
            i
        };
        // an enter over the recorded press: the loss before the hover of the new place
        let fx = held().handle(source, Ev::Enter(at(3)));
        assert_eq!((fx.first(), lost(&fx)), (Some(&gone), 1), "{fx:?}");
        assert!(fx.contains(&Effect::Hover { area: 3, enter: true, source }), "{fx:?}");
        let fx = held().handle(source, Ev::Cancel);
        assert_eq!((fx.first(), lost(&fx)), (Some(&gone), 1), "{fx:?}");
        let fx = held().reset(source);
        assert_eq!((fx.first(), lost(&fx)), (Some(&gone), 1), "{fx:?}");
        // the same button again: the old press is lost, then the new one starts
        let fx = down(&mut held(), source, Button::Left, p);
        let press = fx.iter().position(|e| matches!(e, Effect::Press { .. }));
        assert!(fx.first() == Some(&gone) && press.is_some_and(|at| at > 0) && lost(&fx) == 1, "{fx:?}");
        let mut i = held();
        assert_eq!(lost(&up(&mut i, source, Button::Left, p)), 0);
        assert_eq!(lost(&i.handle(source, Ev::Leave)), 0);
        // a press that hit nothing is a press too
        let mut i = Interaction::new(table());
        down(&mut i, source, Button::Left, (80.0, 20.0));
        assert_eq!(i.handle(source, Ev::Leave), vec![gone]);
    }

    #[test]
    fn a_drag_whose_button_was_taken_away_does_not_follow_the_pointer() {
        use crate::items::dock_drag::{Drag, Motion};
        let mut i = Interaction::new(dock_table(&["a", "b"]));
        let mut drag = Drag::default();
        i.handle(Source::Pointer, Ev::Enter((10.0, 20.0)));
        down(&mut i, Source::Pointer, Button::Left, (10.0, 20.0));
        drag.press("a".into(), String::new(), 10.0);
        i.handle(Source::Pointer, Ev::Motion((60.0, 20.0)));
        assert!(matches!(drag.motion(60.0, i.held(Source::Pointer, Button::Left)), Motion::Started { .. }));
        assert_eq!(lost(&i.handle(Source::Pointer, Ev::Leave)), 1);
        assert!(drag.cancel());
        i.handle(Source::Pointer, Ev::Enter((10.0, 20.0)));
        assert_eq!(drag.motion(60.0, i.held(Source::Pointer, Button::Left)), Motion::Nothing);
    }

    // parity: INP-004
    #[test]
    fn a_second_button_while_one_is_held_is_not_tracked() {
        let mut i = Interaction::new(table());
        let p = at(1);
        i.handle(Source::Pointer, Ev::Enter(p));
        i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: true, pos: p });
        let fx = i.handle(Source::Pointer, Ev::Button { button: Button::Right, down: true, pos: p });
        assert!(clicks(&fx).is_empty(), "right press cannot start another click");
        assert!(clicks(&i.handle(Source::Pointer, Ev::Button { button: Button::Right, down: false, pos: p })).is_empty());
        assert_eq!(clicks(&i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: false, pos: p })).len(), 1);
    }

    // parity: INP-023
    #[test]
    fn a_touch_tap_is_a_left_click_and_a_finger_does_not_hover() {
        let mut i = Interaction::new(table());
        let p = at(3);
        // touch down: motion to the point, then the Left press
        assert!(i.handle(Source::Touch, Ev::Motion(p)).is_empty(), "a finger above the glass hovers nothing");
        let fx = i.handle(Source::Touch, Ev::Button { button: Button::Left, down: true, pos: p });
        assert!(fx.contains(&Effect::Lit { area: 3, on: true }) && fx.contains(&Effect::Press { area: 3, button: Button::Left, source: Source::Touch }));
        let fx = i.handle(Source::Touch, Ev::Button { button: Button::Left, down: false, pos: p });
        assert_eq!(clicks(&fx), vec![(3, Button::Left, Source::Touch)]);
        // the item is lit by the underline (audio is a popup kind), not by a hover that never existed
        assert_eq!(i.hovered(Source::Touch), None);
        // a tap on cpu (no popup): lit only while the finger is down
        let q = at(4);
        i.handle(Source::Touch, Ev::Motion(q));
        let down = i.handle(Source::Touch, Ev::Button { button: Button::Left, down: true, pos: q });
        assert!(down.contains(&Effect::Lit { area: 4, on: true }));
        let up = i.handle(Source::Touch, Ev::Button { button: Button::Left, down: false, pos: q });
        assert!(up.contains(&Effect::Lit { area: 4, on: false }), "{up:?}");
    }

    // parity: INP-023
    #[test]
    fn a_cancelled_touch_is_no_click() {
        let mut i = Interaction::new(table());
        let p = at(4);
        i.handle(Source::Touch, Ev::Motion(p));
        i.handle(Source::Touch, Ev::Button { button: Button::Left, down: true, pos: p });
        let fx = i.handle(Source::Touch, Ev::Cancel);
        assert!(clicks(&fx).is_empty() && fx.contains(&Effect::Lit { area: 4, on: false }), "{fx:?}");
        assert!(clicks(&i.handle(Source::Touch, Ev::Button { button: Button::Left, down: false, pos: p })).is_empty());
    }

    // parity: INP-023
    #[test]
    fn sources_are_independent() {
        let mut i = Interaction::new(table());
        i.handle(Source::Pointer, Ev::Enter(at(0)));
        let p = at(4);
        i.handle(Source::Pen, Ev::Enter(p));
        assert_eq!((i.hovered(Source::Pointer), i.hovered(Source::Pen)), (Some(0), Some(4)));
        // the pen clicks, the pointer stays where it is
        let fx = i.handle(Source::Pen, Ev::Button { button: Button::Left, down: true, pos: p });
        let fx2 = i.handle(Source::Pen, Ev::Button { button: Button::Left, down: false, pos: p });
        assert!(fx.contains(&Effect::Press { area: 4, button: Button::Left, source: Source::Pen }));
        assert_eq!(clicks(&fx2), vec![(4, Button::Left, Source::Pen)]);
        assert_eq!(i.hovered(Source::Pointer), Some(0));
        // the lit state is the union: leaving with the pen leaves the pointer's item lit
        i.handle(Source::Pen, Ev::Leave);
        assert_eq!(i.hovered(Source::Pen), None);
    }

    // parity: INP-001
    #[test]
    fn only_audio_takes_the_wheel() {
        let mut i = Interaction::new(table());
        assert_eq!(i.handle(Source::Pointer, Ev::Wheel { steps: 1.0, pos: at(3) }), vec![Effect::Wheel { area: 3, steps: 1.0 }]);
        assert_eq!(i.handle(Source::Pointer, Ev::Wheel { steps: -2.0, pos: at(3) }), vec![Effect::Wheel { area: 3, steps: -2.0 }]);
        assert!(i.handle(Source::Pointer, Ev::Wheel { steps: 1.0, pos: at(1) }).is_empty(), "wifi: `wheel.accepted = false`");
        assert!(i.handle(Source::Pointer, Ev::Wheel { steps: 0.0, pos: at(3) }).is_empty(), "`if (steps)`");
        assert!(i.handle(Source::Pointer, Ev::Wheel { steps: 1.0, pos: (700.0, 20.0) }).is_empty());
    }

    #[test]
    fn a_vanished_source_ends_its_hover_and_its_held_button_without_a_click() {
        let mut i = Interaction::new(table());
        let p = at(4);
        i.handle(Source::Pointer, Ev::Enter(p));
        i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: true, pos: p });
        let fx = i.reset(Source::Pointer);
        assert!(clicks(&fx).is_empty());
        assert!(fx.contains(&Effect::Lit { area: 4, on: false }), "{fx:?}");
        assert!(clicks(&i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: false, pos: p })).is_empty());
    }

    #[test]
    fn a_new_layout_carries_the_underline_by_key_and_rederives_the_hover() {
        let mut i = Interaction::new(table());
        click(&mut i, Source::Pointer, 3, Button::Left); // audio: underline + hover
        // the same panel at another width: the items moved
        let moved = HitTable {
            areas: vec![area("apple", "apple", 0, 0.0, 60.0), area("audio", "audio", 5, 500.0, 60.0), area("wifi", "wifi", 2, 100.0, 60.0)],
        };
        let fx = i.replace_table(moved);
        // the pointer still sits at x = 330: nothing is there any more; the underline follows the key
        assert_eq!(i.underline(), Some(1));
        assert!(fx.contains(&Effect::Underline { area: 1, on: true }) && fx.contains(&Effect::Lit { area: 1, on: true }), "{fx:?}");
        assert_eq!(i.hovered(Source::Pointer), None);
        // R-15: the hover that ended with the layout is reported by key, once
        assert_eq!(i.take_rehover(), vec![HoverMove { left: Some("audio".to_string()), left_owner: None, entered: None, source: Source::Pointer }]);
        assert!(i.take_rehover().is_empty());
        // an underline whose item is gone is dropped
        let fx = i.replace_table(HitTable { areas: vec![area("apple", "apple", 0, 0.0, 60.0)] });
        assert!(fx.is_empty() && i.underline().is_none());
    }

    /// The dock with these rows in its slots, 44 px each from x = 0.
    fn dock_table(rows: &[&str]) -> HitTable {
        let mut t = HitTable { areas: (0..rows.len()).map(|n| area(&format!("dock-{}", n + 1), "dock-slot", 7, 44.0 * n as f64, 44.0)).collect() };
        assert!(t.set_dock_rows(&rows.iter().map(|r| r.to_string()).collect::<Vec<_>>()));
        t
    }

    #[test]
    fn a_click_in_the_dock_belongs_to_the_row_that_was_pressed() {
        let at = (60.0, 20.0); // the second slot
        // a program started on the left while the button was down: another row stands under the pointer now, it gets no click
        let mut i = Interaction::new(dock_table(&["a", "b", "c"]));
        i.handle(Source::Pointer, Ev::Enter(at));
        down(&mut i, Source::Pointer, Button::Left, at);
        i.replace_table(dock_table(&["new", "a", "b", "c"]));
        assert!(clicks(&up(&mut i, Source::Pointer, Button::Left, at)).is_empty());
        // the pointer followed the pressed row: its click
        down(&mut i, Source::Pointer, Button::Left, at);
        i.replace_table(dock_table(&["a", "new", "b", "c"]));
        i.handle(Source::Pointer, Ev::Motion((10.0, 20.0)));
        assert_eq!(clicks(&up(&mut i, Source::Pointer, Button::Left, (10.0, 20.0))).len(), 1);
        // the pressed row ended: nothing is clicked, its neighbour least of all
        i.handle(Source::Pointer, Ev::Motion(at));
        down(&mut i, Source::Pointer, Button::Left, at);
        i.replace_table(dock_table(&["a", "b", "c"]));
        assert!(clicks(&up(&mut i, Source::Pointer, Button::Left, at)).is_empty());
    }

    #[test]
    fn a_resting_pointer_leaves_the_row_that_moved_away_and_enters_the_new_one() {
        let mut i = Interaction::new(dock_table(&["a", "b", "c"]));
        i.handle(Source::Pointer, Ev::Enter((60.0, 20.0)));
        i.replace_table(dock_table(&["new", "a", "b", "c"]));
        assert_eq!(i.take_rehover(), vec![HoverMove { left: Some("dock-2".into()), left_owner: Some("b".into()), entered: Some("a".into()), source: Source::Pointer }]);
        // the same rows again, or other rows elsewhere: the hover did not move
        i.replace_table(dock_table(&["new", "a", "c", "b"]));
        assert!(i.take_rehover().is_empty());
    }

    /// A pointer resting on the second slot of a dock that then gets each of these rows in turn, none of the moves delivered yet.
    fn rested_through(tables: &[&[&str]]) -> Interaction {
        let mut i = Interaction::new(dock_table(&["a", "b", "c"]));
        i.handle(Source::Pointer, Ev::Enter((60.0, 20.0)));
        for rows in tables {
            i.replace_table(dock_table(rows));
        }
        i
    }

    fn entered(moves: &[HoverMove]) -> Vec<&str> {
        moves.iter().filter_map(|m| m.entered.as_deref()).collect()
    }

    #[test]
    fn a_pointer_that_left_before_the_delivery_enters_nothing() {
        let mut i = rested_through(&[&["new", "a", "b"]]);
        i.handle(Source::Pointer, Ev::Leave);
        let moves = i.take_rehover();
        assert!(entered(&moves).is_empty(), "{moves:?}");
        assert_eq!(moves.first().and_then(|m| m.left_owner.as_deref()), Some("b"));
    }

    #[test]
    fn of_two_new_tables_only_the_area_under_the_pointer_is_entered() {
        let moves = rested_through(&[&["a", "x", "b"], &["a", "y", "x"]]).take_rehover();
        assert_eq!(entered(&moves), ["y"], "{moves:?}");
    }

    #[test]
    fn a_row_that_is_back_under_the_pointer_was_not_left() {
        let moves = rested_through(&[&["a", "c"], &["a", "b"]]).take_rehover();
        assert_eq!(moves, vec![HoverMove { left: Some("dock-2".into()), left_owner: Some("c".into()), entered: Some("b".into()), source: Source::Pointer }]);
    }

    #[test]
    fn an_entered_area_gone_with_the_next_table_is_not_delivered() {
        let moves = rested_through(&[&["a", "x"], &["a"]]).take_rehover();
        assert!(entered(&moves).is_empty(), "{moves:?}");
    }

    fn down(i: &mut Interaction, src: Source, b: Button, pos: (f64, f64)) -> Vec<Effect> {
        i.handle(src, Ev::Button { button: b, down: true, pos })
    }

    fn up(i: &mut Interaction, src: Source, b: Button, pos: (f64, f64)) -> Vec<Effect> {
        i.handle(src, Ev::Button { button: b, down: false, pos })
    }

    #[test]
    fn a_press_that_hit_nothing_is_recorded_and_ends_with_release_cancel_and_leave() {
        let gap = (80.0, 20.0);
        // release: dragged into an item and released there, no click; the next press is a normal one
        let mut i = Interaction::new(table());
        i.handle(Source::Pointer, Ev::Enter(gap));
        assert!(down(&mut i, Source::Pointer, Button::Left, gap).is_empty());
        i.handle(Source::Pointer, Ev::Motion(at(1)));
        assert!(clicks(&up(&mut i, Source::Pointer, Button::Left, at(1))).is_empty(), "a press from the gap is not a click on the item");
        assert_eq!(clicks(&click(&mut i, Source::Pointer, 1, Button::Left)), vec![(1, Button::Left, Source::Pointer)]);
        // while it is held, ANOTHER button on an item is a chord: not tracked; after the release it is tracked again
        let mut i = Interaction::new(table());
        i.handle(Source::Pointer, Ev::Enter(gap));
        down(&mut i, Source::Pointer, Button::Left, gap);
        let fx = down(&mut i, Source::Pointer, Button::Right, at(2));
        assert!(!fx.iter().any(|e| matches!(e, Effect::Press { .. })), "{fx:?}");
        up(&mut i, Source::Pointer, Button::Left, gap);
        assert!(down(&mut i, Source::Pointer, Button::Right, at(2)).iter().any(|e| matches!(e, Effect::Press { area: 2, .. })));
        // a second down of the SAME button (the up never came) ends the stale press and starts a new one
        let mut i = Interaction::new(table());
        i.handle(Source::Pointer, Ev::Enter(gap));
        down(&mut i, Source::Pointer, Button::Left, gap);
        assert!(down(&mut i, Source::Pointer, Button::Left, at(1)).iter().any(|e| matches!(e, Effect::Press { area: 1, .. })));
        assert_eq!(clicks(&up(&mut i, Source::Pointer, Button::Left, at(1))), vec![(1, Button::Left, Source::Pointer)]);
        // cancel: the record is gone, the next press on an item starts
        let mut i = Interaction::new(table());
        i.handle(Source::Touch, Ev::Motion(gap));
        down(&mut i, Source::Touch, Button::Left, gap);
        i.handle(Source::Touch, Ev::Cancel);
        assert!(down(&mut i, Source::Touch, Button::Left, at(1)).iter().any(|e| matches!(e, Effect::Press { area: 1, .. })));
        // leave: the record ends and the hover ends with the pointer
        let mut i = Interaction::new(table());
        i.handle(Source::Pointer, Ev::Enter(gap));
        down(&mut i, Source::Pointer, Button::Left, gap);
        i.handle(Source::Pointer, Ev::Motion(at(1)));
        assert_eq!(i.hovered(Source::Pointer), Some(1));
        i.handle(Source::Pointer, Ev::Leave);
        assert_eq!(i.hovered(Source::Pointer), None);
        assert!(down(&mut i, Source::Pointer, Button::Left, at(3)).iter().any(|e| matches!(e, Effect::Press { area: 3, .. })), "the leave ended the record");
    }

    #[test]
    fn the_release_goes_to_the_item_pressed_even_when_the_table_changed_under_the_held_button() {
        let mut i = Interaction::new(table());
        let p = at(3); // audio
        i.handle(Source::Pointer, Ev::Enter(p));
        down(&mut i, Source::Pointer, Button::Left, p);
        assert_eq!(i.underline(), Some(3));
        // a tick of the clock / a tray icon: audio is index 1 now and 200 px to the right; the old index 3 is another item
        let moved = HitTable {
            areas: vec![area("apple", "apple", 0, 0.0, 60.0), area("audio", "audio", 5, 500.0, 60.0), area("wifi", "wifi", 2, 100.0, 60.0), area("cpu", "cpu", 6, 300.0, 40.0)],
        };
        i.replace_table(moved);
        assert_eq!(i.underline(), Some(1), "the underline follows the key");
        let fx = up(&mut i, Source::Pointer, Button::Left, (530.0, 20.0));
        assert_eq!(clicks(&fx), vec![(1, Button::Left, Source::Pointer)], "the press was on audio, whichever index it has now");
        assert_eq!(i.underline(), Some(1));
        // and the old position, now another item, is not a click for the press
        let mut i = Interaction::new(table());
        i.handle(Source::Pointer, Ev::Enter(p));
        down(&mut i, Source::Pointer, Button::Left, p);
        i.replace_table(HitTable { areas: vec![area("apple", "apple", 0, 0.0, 60.0), area("audio", "audio", 5, 500.0, 60.0), area("cpu", "cpu", 6, 300.0, 40.0)] });
        assert!(clicks(&up(&mut i, Source::Pointer, Button::Left, (320.0, 20.0))).is_empty());
    }

    #[test]
    fn a_pressed_item_that_vanishes_leaves_the_button_held_without_a_click_and_gives_the_underline_back() {
        let mut i = Interaction::new(table());
        let p = at(1); // wifi: the press flips the underline on
        i.handle(Source::Pointer, Ev::Enter(p));
        down(&mut i, Source::Pointer, Button::Left, p);
        assert_eq!(i.underline(), Some(1));
        i.replace_table(HitTable { areas: vec![area("apple", "apple", 0, 0.0, 60.0), area("audio", "audio", 5, 300.0, 60.0)] });
        assert_eq!(i.underline(), None, "the optimistic underline is undone, nobody else would");
        assert!(i.held(Source::Pointer, Button::Left), "the button is still down");
        let fx = up(&mut i, Source::Pointer, Button::Left, p);
        assert!(clicks(&fx).is_empty() && lost(&fx) == 0, "{fx:?}");
        assert!(!i.held(Source::Pointer, Button::Left), "the release ends it");
        // the surface left after the item vanished: one loss
        let mut k = Interaction::new(table());
        k.handle(Source::Pointer, Ev::Enter(p));
        down(&mut k, Source::Pointer, Button::Left, p);
        k.replace_table(HitTable { areas: vec![area("apple", "apple", 0, 0.0, 60.0)] });
        assert_eq!(lost(&k.handle(Source::Pointer, Ev::Leave)), 1);
        assert_eq!(lost(&k.handle(Source::Pointer, Ev::Leave)), 0);
        // a cancelled touch on a popup item undoes it too
        let mut j = Interaction::new(table());
        j.handle(Source::Touch, Ev::Motion(p));
        down(&mut j, Source::Touch, Button::Left, p);
        assert_eq!(j.underline(), Some(1));
        j.handle(Source::Touch, Ev::Cancel);
        assert_eq!(j.underline(), None);
    }

    // parity: INP-002
    #[test]
    fn the_area_comes_from_the_layout_hit_rectangle_with_the_tray_slot_and_skips_the_stock_slots() {
        use crate::layout::{DockRow, Params, Picture, TrayWidths, layout};
        use crate::settings::EffItem;
        let item = |kind: &str| EffItem {
            sni_id: None,
            kind: kind.into(),
            visible: true,
            gap: 15,
            scale: 1.0,
            key: kind.into(),
            tray: (kind == "wifi").then_some(44),
            width: None,
            app: None,
            icon: None,
            click: None,
            period: None,
            by_screen: false,
            force_close: false,
            week_numbers: true,
            menu_icons: Default::default(),
        };
        let items: Vec<EffItem> = ["apple", "kickoff", "spacer", "wifi", "gap", "workspace", "clock"].iter().map(|k| item(k)).collect();
        let pic = |k: &str| match k {
            "wifi" => Some(Picture { w: 52.0, h: 30.0, svg: true }),
            "clock" => Some(Picture { w: 121.0, h: 44.0, svg: true }),
            _ => None,
        };
        let none = |_: &str| 0.0;
        let params = Params { window_width: 2057.0, trays: TrayWidths::default(), no_trays: false, dock_row: DockRow { count: 7, side: 44.0 }, picture: &pic, fallback_width: &none, strip_cells: 6, sni_icon_size: 44.0 };
        let laid = layout(&items, &params);
        let table = HitTable::from_layout(&laid.slots);
        let keys: Vec<&str> = table.areas.iter().map(|a| a.key.as_str()).collect();
        assert_eq!(
            keys,
            vec!["apple", "wifi", "cell-1", "cell-2", "cell-3", "cell-4", "cell-5", "cell-6", "clock"],
            "kickoff, spacer, gap and tray slots have no area; each cell of the workspace strip has its own (step 3.5)"
        );
        let wifi_slot = laid.slots.iter().find(|s| s.key == "wifi").expect("wifi slot");
        let wifi = &table.areas[1];
        assert_eq!(Some(wifi.rect), wifi_slot.hit);
        assert!(wifi.rect.x < wifi_slot.rect.x, "the area reaches over the hidden tray slot in front (INP-002)");
        assert_eq!(wifi.underline, wifi_slot.picture, "the underline spans the drawn picture");
        assert_eq!(table.areas[0].underline, None, "apple has no popup");
        // item indices count every Item slot (the scene's order)
        let order: Vec<&str> = laid.slots.iter().filter_map(|s| if let SlotKind::Item(k) = &s.kind { Some(k.as_str()) } else { None }).collect();
        assert_eq!(order[table.areas[8].item], "clock");
        // The six equal cells belong to the strip item and carry no underline.
        let strip_slot = laid.slots.iter().find(|s| s.key == "workspace").expect("workspace slot");
        let cells: Vec<&Area> = table.areas.iter().filter(|a| a.kind == "cell").collect();
        assert_eq!(cells.len(), 6);
        for (a, r) in cells.iter().zip(&strip_slot.cells) {
            assert_eq!(a.rect, *r);
            assert!(a.underline.is_none() && order[a.item] == "workspace");
        }
        let expected = (472.0 / 1.4 - 5.0 * crate::layout::STRIP_CELL_GAP) / 6.0;
        assert!(cells.iter().all(|cell| (cell.rect.w - expected).abs() < 1e-9));
        for pair in cells.windows(2) {
            assert!((pair[1].rect.x - pair[0].rect.right() - crate::layout::STRIP_CELL_GAP).abs() < 1e-9);
        }
    }

    // parity: INP-025 parity: INP-026 parity: INP-027
    #[test]
    fn a_cell_takes_the_left_button_only_lights_alone_and_clicks_by_its_number() {
        let cell = |n: usize, x: f64| Area { key: format!("cell-{n}"), kind: "cell".into(), item: 3, rect: rect(x, 58.0), slot: rect(x, 58.0), underline: None, anchor_x: None, owner: None };
        let table = HitTable { areas: vec![cell(1, 100.0), cell(2, 158.0), cell(3, 216.0)] };
        let at = |n: usize| (100.0 + 58.0 * (n as f64 - 1.0) + 29.0, 20.0);
        let press = |i: &mut Interaction, src: Source, n: usize, b: Button| {
            let mut fx = i.handle(src, Ev::Enter(at(n)));
            fx.extend(i.handle(src, Ev::Button { button: b, down: true, pos: at(n) }));
            fx.extend(i.handle(src, Ev::Button { button: b, down: false, pos: at(n) }));
            fx
        };
        let mut i = Interaction::new(table.clone());
        // Left: a click on the cell under the pointer
        let fx = press(&mut i, Source::Pointer, 1, Button::Left);
        assert_eq!(clicks(&fx), vec![(0, Button::Left, Source::Pointer)]);
        // Right is not accepted (INP-027: it goes to the stock context menu), no click
        let fx = press(&mut i, Source::Pointer, 2, Button::Right);
        assert!(clicks(&fx).is_empty(), "Right");
        assert!(fx.iter().any(|e| matches!(e, Effect::Unaccepted { area: 1, .. })), "Right: {fx:?}");
        // a tap is a Left click (the QML MouseArea takes touch)
        let mut i = Interaction::new(table.clone());
        let fx = i.handle(Source::Touch, Ev::Button { button: Button::Left, down: true, pos: at(3) });
        let mut fx2 = i.handle(Source::Touch, Ev::Button { button: Button::Left, down: false, pos: at(3) });
        fx2.splice(0..0, fx);
        assert_eq!(clicks(&fx2), vec![(2, Button::Left, Source::Touch)]);
        // hovering: only the cell under the pointer lights
        let mut i = Interaction::new(table);
        let fx = i.handle(Source::Pointer, Ev::Enter(at(1)));
        assert!(fx.contains(&Effect::Lit { area: 0, on: true }));
        let fx = i.handle(Source::Pointer, Ev::Motion(at(2)));
        let lit: Vec<(usize, bool)> = fx.iter().filter_map(|e| if let Effect::Lit { area, on } = e { Some((*area, *on)) } else { None }).collect();
        assert_eq!(lit, vec![(0, false), (1, true)], "the old cell goes dim before the new one lights");
        assert!(!accepts("cell", Button::Right) && accepts("cell", Button::Left) && !has_popup("cell"));
    }

    // ---------------------------------------------------------------- pen frames

    type Tool = ToolState<&'static str>;

    #[test]
    fn a_pen_touching_down_and_up_is_one_left_click_with_hover_before_it() {
        let mut t = Tool::new();
        t.pending.surface = Some("panel");
        t.pending.pos = (130.0, 20.0);
        let out = t.frame();
        assert_eq!(out, vec![ToolOut { surface: "panel", ev: Ev::Enter((130.0, 20.0)) }]);
        t.pending.down = true;
        assert_eq!(t.frame(), vec![ToolOut { surface: "panel", ev: Ev::Button { button: Button::Left, down: true, pos: (130.0, 20.0) } }]);
        assert!(t.frame().is_empty(), "a frame without change says nothing");
        t.pending.down = false;
        assert_eq!(t.frame(), vec![ToolOut { surface: "panel", ev: Ev::Button { button: Button::Left, down: false, pos: (130.0, 20.0) } }]);
        // feed the whole sequence into the model: hover, then a click
        let mut i = Interaction::new(table());
        let mut all = Vec::new();
        let mut t = Tool::new();
        t.pending.surface = Some("panel");
        t.pending.pos = at(3);
        for step in 0..3 {
            match step {
                1 => t.pending.down = true,
                2 => t.pending.down = false,
                _ => {}
            }
            for o in t.frame() {
                all.extend(i.handle(Source::Pen, o.ev));
            }
        }
        assert_eq!(clicks(&all), vec![(3, Button::Left, Source::Pen)]);
    }

    #[test]
    fn tablet_buttons_map_tip_and_secondary_barrel() {
        assert_eq!(Button::from_tablet(0x14b), None);
        assert_eq!(Button::from_tablet(0x14c), Some(Button::Right));
        assert_eq!(Button::from_tablet(0x110), Some(Button::Left));
        assert_eq!(Button::from_tablet(0x149), None);
        let mut t = Tool::new();
        t.pending.surface = Some("p");
        t.frame();
        t.set_button(Button::Right, true);
        assert_eq!(t.frame(), vec![ToolOut { surface: "p", ev: Ev::Button { button: Button::Right, down: true, pos: (0.0, 0.0) } }]);
    }

    #[test]
    fn leaving_proximity_with_the_tip_down_releases_first_then_leaves_and_resets() {
        let mut t = Tool::new();
        t.pending.surface = Some("p");
        t.pending.pos = (5.0, 5.0);
        t.pending.down = true;
        let out = t.frame();
        assert_eq!(out.len(), 2, "enter and press");
        // the wire: up, proximity_out in one frame
        t.pending.down = false;
        t.pending.surface = None;
        let out = t.frame();
        assert_eq!(
            out,
            vec![
                ToolOut { surface: "p", ev: Ev::Button { button: Button::Left, down: false, pos: (5.0, 5.0) } },
                ToolOut { surface: "p", ev: Ev::Leave },
            ]
        );
        assert_eq!(t.pending, ToolWire::default());
        // proximity out with the tip still down on the wire (no up): the press ends without a click
        let mut t = Tool::new();
        t.pending.surface = Some("p");
        t.pending.down = true;
        t.frame();
        t.pending.surface = None;
        let out = t.frame();
        assert_eq!(out.iter().map(|o| o.ev).collect::<Vec<_>>(), vec![Ev::Cancel, Ev::Leave]);
    }

    #[test]
    fn a_pen_moving_between_two_panels_leaves_the_first_and_enters_the_second() {
        let mut t = Tool::new();
        t.pending.surface = Some("a");
        t.frame();
        t.pending.surface = Some("b");
        t.pending.pos = (9.0, 9.0);
        let out = t.frame();
        assert_eq!(
            out,
            vec![
                ToolOut { surface: "a", ev: Ev::Cancel },
                ToolOut { surface: "a", ev: Ev::Leave },
                ToolOut { surface: "b", ev: Ev::Enter((9.0, 9.0)) },
            ]
        );
    }

    #[test]
    fn a_frame_without_proximity_and_never_entered_says_nothing() {
        let mut t = Tool::new();
        assert!(t.frame().is_empty());
    }

    // F-S1-2: Drag-cancelled press on popup reverts optimistic underline
    #[test]
    fn drag_cancelled_press_on_popup_reverts_underline() {
        let mut i = Interaction::new(table());
        let p = at(1); // wifi (popup kind)
        let fx_enter = i.handle(Source::Pointer, Ev::Enter(p));
        assert!(fx_enter.contains(&Effect::Lit { area: 1, on: true }));
        let fx = i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: true, pos: p });
        assert_eq!(i.underline(), Some(1));
        assert!(fx.contains(&Effect::Underline { area: 1, on: true }));

        // Drag outside wifi area to audio
        i.handle(Source::Pointer, Ev::Motion(at(3)));
        // Release outside
        let fx = i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: false, pos: at(3) });
        assert!(clicks(&fx).is_empty(), "release outside is not a click");
        assert_eq!(i.underline(), None, "underline is reverted to pre-press state");
        assert!(fx.contains(&Effect::Underline { area: 1, on: false }));
        assert!(fx.contains(&Effect::Lit { area: 1, on: false }));
        assert!(!i.lit_of(1), "wifi is no longer lit");
    }

    // the authoritative popup state published between a press and its release outside is not undone by the press's revert
    #[test]
    fn popup_state_during_a_press_outlives_a_release_outside() {
        let mut i = Interaction::new(table());
        let p = at(1);
        i.handle(Source::Pointer, Ev::Enter(p));
        i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: true, pos: p });
        assert_eq!(i.underline(), Some(1), "optimistic");
        i.popup_state(Some(1));
        i.handle(Source::Pointer, Ev::Motion(at(3)));
        i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: false, pos: at(3) });
        assert_eq!(i.underline(), Some(1), "the published state stands");
        // and the other way: the press lit it, the bus says nothing is open, the release outside leaves the bus's word
        i.handle(Source::Pointer, Ev::Motion(p));
        i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: true, pos: p });
        assert_eq!(i.underline(), None, "a press on the underlined item takes the underline off optimistically");
        i.popup_state(None);
        i.handle(Source::Pointer, Ev::Cancel);
        assert_eq!(i.underline(), None);
    }

    // F-S1-3: a press whose release went elsewhere is over by the next enter; the next click counts
    #[test]
    fn the_next_click_counts_after_a_press_whose_release_never_came() {
        let mut i = Interaction::new(table());
        let p = at(1);
        i.handle(Source::Pointer, Ev::Enter(p));
        i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: true, pos: p });
        // Pointer leaves without a release (e.g. focus loss or release dropped off-surface)
        i.handle(Source::Pointer, Ev::Leave);

        // Pointer enters again at area 3
        let q = at(3);
        i.handle(Source::Pointer, Ev::Enter(q));
        // Next click on area 3 must not be dropped
        let fx = i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: true, pos: q });
        assert!(fx.contains(&Effect::Press { area: 3, button: Button::Left, source: Source::Pointer }));
        let fx2 = i.handle(Source::Pointer, Ev::Button { button: Button::Left, down: false, pos: q });
        assert_eq!(clicks(&fx2), vec![(3, Button::Left, Source::Pointer)]);
    }

    // F-S1-7: Pen crossing surface boundary with tip down emits Enter but no spurious button down
    #[test]
    fn pen_crossing_surface_boundary_with_tip_held_does_not_emit_spurious_press() {
        let mut t = Tool::new();
        t.pending.surface = Some("a");
        t.pending.down = true;
        t.frame();

        // Cross boundary into surface "b" with tip still down
        t.pending.surface = Some("b");
        t.pending.pos = (20.0, 20.0);
        let out = t.frame();
        assert_eq!(
            out,
            vec![
                ToolOut { surface: "a", ev: Ev::Cancel },
                ToolOut { surface: "a", ev: Ev::Leave },
                ToolOut { surface: "b", ev: Ev::Enter((20.0, 20.0)) },
            ],
            "no spurious button down on entering surface b"
        );

        // Lifting the tip on surface "b"
        t.pending.down = false;
        let out2 = t.frame();
        assert_eq!(
            out2,
            vec![ToolOut { surface: "b", ev: Ev::Button { button: Button::Left, down: false, pos: (20.0, 20.0) } }]
        );

        // Feeding into Interaction must not result in a click
        let mut i = Interaction::new(table());
        let mut all = Vec::new();
        for o in out.into_iter().chain(out2) {
            all.extend(i.handle(Source::Pen, o.ev));
        }
        assert!(clicks(&all).is_empty(), "spurious tip contact produced no click");
    }
}
