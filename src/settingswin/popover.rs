//! The popover frame, the drop-down button with its list, and the tooltip state of the window kit (task K2).
//!
//! - A **popover** (GTK 3's `GtkPopover`: the date field's calendar, the "More ▾" menu) is drawn inside its surface, clipped to it, as
//!   GTK 3 draws one inside its toplevel: a rounded 1 px frame with a notch pointing at the anchor, below it or flipped above it.
//!   It is modal: the page under it runs with `g.blocked = true` (so no widget below takes the press that closes it), and the
//!   popover's own content runs after it with `g.blocked = false`. It reports `close` on a press outside it or Escape; the loss of
//!   the keyboard focus comes to the app as `App::focus_out`.
//! - A **drop-down** (GTK 3's non-editable `GtkComboBoxText`) is a field-looking button; its list is a `wl::Role::Popup` surface
//!   ([`dropdown_popup`]) whose active row covers the field, drawn there with [`Gui::menu_list`].
//! - A **tooltip** is a `wl::Role::Tooltip` surface shown after the hover delay: [`Tooltip`] keeps the state, `App::deadline` /
//!   `App::timer` give the delay (the one loop timer), [`tooltip_size`] and [`Gui::tooltip`] size and paint it.
//!
//! Sizes and colours marked "provisional" are not taken from the original's pictures yet (the V tasks compare them).

use std::time::{Duration, Instant};

use super::fields::{FieldLook, field_text_style};
use super::geom::Rect;
use super::input::{Ev, Key};
use super::kit::{Align, Gui, Id, Pal, Rgba, T, id_of, with_alpha};
use super::wl::{Place, Role, SurfaceId};
use crate::wayland::surfaces::Ui;

/// The height of a popover's notch (GTK 3 `gtkpopover.c` TAIL_HEIGHT, from memory: unverified).
pub const TAIL_H: f64 = 6.0;
/// The width of a popover's notch at its base (GTK 3 TAIL_GAP_WIDTH, from memory: unverified).
pub const TAIL_W: f64 = 24.0;
/// The row height of a drop-down's list (provisional).
pub const MENU_ROW_H: f64 = 26.0;
/// The space above the first and below the last row of a drop-down's list (GTK 3 Adwaita `menu { padding: 4px 0 }`; provisional).
pub const MENU_PAD: f64 = 4.0;
/// The hover delay of a tooltip (GTK 3 `gtktooltip.c` HOVER_TIMEOUT 500 ms, from memory: unverified).
pub const TOOLTIP_DELAY: Duration = Duration::from_millis(500);
/// The cursor box a tooltip is centred under, logical px (the default cursor size).
pub const CURSOR_BOX: i32 = 24;
/// The widest line of a tooltip before it wraps, logical px (provisional).
pub const TOOLTIP_MAX_W: f64 = 360.0;
/// The text's distance from a tooltip's edges: left/right, top/bottom (provisional).
pub const TOOLTIP_PAD: (f64, f64) = (8.0, 6.0);

/// How a popover, a drop-down's list and a tooltip are painted.
#[derive(Clone, Copy, Debug)]
pub struct PopoverLook {
    pub bg: Rgba,
    /// the 1 px frame
    pub border: Rgba,
    pub radius: f64,
    /// the lit row of a list
    pub highlight: Rgba,
}

impl PopoverLook {
    /// The kit's look: the raised surface, the theme's dim edge, radius 6, the accent at 0.6 for the lit row (provisional).
    pub fn kit(pal: &Pal) -> PopoverLook {
        PopoverLook { bg: pal.raised, border: pal.border, radius: 6.0, highlight: with_alpha(pal.accent, 0.6) }
    }
}

/// Where a popover goes: its body (the frame's rectangle, without the notch), whether it is below the anchor, and the notch's tip
/// (on the anchor's bottom edge when below, its top edge when above).
#[derive(Clone, Copy)]
pub struct Placed {
    pub body: Rect,
    pub below: bool,
    pub tip: (f64, f64),
}

/// Places a popover of `size` against `anchor` inside `win` as GTK 3 does inside its toplevel: centred under the anchor with the
/// notch between them; flipped above when it does not fit below and does fit above; slid sideways to stay inside `win`; the notch
/// follows the anchor's centre but stays clear of the rounded corners.
pub fn place_popover(anchor: Rect, size: (f64, f64), win: Rect, radius: f64) -> Placed {
    place_popover_tail(anchor, size, win, radius, TAIL_H)
}

/// [`place_popover`] with a notch `tail_h` high (GTK 3 draws 12 px; [`TAIL_H`] is the kit's).
pub fn place_popover_tail(anchor: Rect, size: (f64, f64), win: Rect, radius: f64, tail_h: f64) -> Placed {
    let (w, h) = (size.0.min(win.w), size.1);
    let cx = anchor.x + anchor.w / 2.0;
    let x = (cx - w / 2.0).min(win.right() - w).max(win.x);
    let below_y = anchor.bottom() + tail_h;
    let above_y = anchor.y - tail_h - h;
    let below = below_y + h <= win.bottom() || above_y < win.y;
    let edge = radius + TAIL_W / 2.0;
    let tip_x = if w >= 2.0 * edge { cx.clamp(x + edge, x + w - edge) } else { x + w / 2.0 };
    let (y, tip_y) = if below { (below_y, anchor.bottom()) } else { (above_y, anchor.y) };
    Placed { body: Rect::new(x, y, w, h), below, tip: (tip_x, tip_y) }
}

/// What a popover did in one pass.
#[derive(Clone, Copy)]
pub struct PopoverOut {
    /// where the content goes: the body inside the 1 px frame
    pub body: Rect,
    /// a press outside the popover (the anchor included: the press is eaten, so the anchor's button does not open it again) or
    /// Escape: the caller closes it
    pub close: bool,
}

/// What a drop-down did in one pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DropOut {
    /// open its list now (a left press on it, or Space / Enter while it has the focus): the caller lists the [`dropdown_popup`]
    /// surface in this turn, so the grab carries the serial of this press
    pub open: bool,
    /// Up / Down while focused, or the wheel over it: the active item moves by this many rows (GTK 3's combo box does that
    /// without opening; from memory: unverified)
    pub step: i32,
}

/// What a drop-down's list did in one pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListOut {
    /// the row chosen (a click on it, or Enter / Space): the caller sets it active and closes the list
    pub chosen: Option<usize>,
    /// Escape: the caller closes the list
    pub close: bool,
}

/// `r` in whole logical px for a [`Role`] anchor: `[x, y, w, h]`, at least 1 x 1.
pub fn rect_px(r: Rect) -> [i32; 4] {
    [r.x.floor() as i32, r.y.floor() as i32, r.w.ceil().max(1.0) as i32, r.h.ceil().max(1.0) as i32]
}

/// The role of a list that opens under `anchor` of surface `parent` with a grab (the time field's list).
pub fn below_popup(parent: SurfaceId, anchor: Rect) -> Role {
    Role::Popup { parent, anchor: rect_px(anchor), place: Place::Below, grab: true }
}

/// The role of a drop-down's list for `field` of surface `parent`: GTK pops the list with the active row over the field, so the
/// popup is moved up by the rows above the active one (the compositor slides it back inside the screen).
pub fn dropdown_popup(parent: SurfaceId, field: Rect, active: usize) -> Role {
    let dy = (field.h - MENU_ROW_H) / 2.0 - MENU_PAD - active as f64 * MENU_ROW_H;
    Role::Popup { parent, anchor: rect_px(field), place: Place::Over { dy: dy.round() as i32 }, grab: true }
}

/// [`dropdown_popup`] for rows `row_h` high; the half of the field's spare height is cut to whole px as GTK 3 does (integer
/// division), where [`dropdown_popup`] rounds it.
pub fn dropdown_popup_rows(parent: SurfaceId, field: Rect, active: usize, row_h: f64) -> Role {
    let dy = ((field.h - row_h) / 2.0).trunc() - MENU_PAD - active as f64 * row_h;
    Role::Popup { parent, anchor: rect_px(field), place: Place::Over { dy: dy.round() as i32 }, grab: true }
}

/// The size of a drop-down's list of `rows` for `field` (for `App::size`): as wide as the field, the rows and the padding high.
pub fn dropdown_size(field: Rect, rows: usize) -> (u32, u32) {
    dropdown_size_rows(field, rows, MENU_ROW_H)
}

/// [`dropdown_size`] for rows `row_h` high.
pub fn dropdown_size_rows(field: Rect, rows: usize, row_h: f64) -> (u32, u32) {
    (field.w.ceil().max(1.0) as u32, (2.0 * MENU_PAD + rows as f64 * row_h).ceil() as u32)
}

/// The lines of a tooltip's text (wrapped at [`TOOLTIP_MAX_W`], a `\n` starts a line), the widest line's width and the line height.
fn tooltip_lines(ui: &mut Ui, text: &str) -> (Vec<String>, f64, f64) {
    let st = ui.style(1.0, 1.0);
    let lh = ui.shape("Ag", &st).height;
    let mut lines = Vec::new();
    for p in text.split('\n') {
        let wrapped = ui.wrap(p, &st, TOOLTIP_MAX_W);
        if wrapped.is_empty() {
            lines.push(String::new());
        } else {
            lines.extend(wrapped);
        }
    }
    let widest = lines.iter().map(|l| ui.shape(l, &st).width).fold(0.0, f64::max);
    (lines, widest, lh)
}

/// The size of the tooltip surface for `text` (for `App::min_size`, which has the `Ui`; `App::size` may give (1, 1)).
pub fn tooltip_size(ui: &mut Ui, text: &str) -> (u32, u32) {
    let (lines, widest, lh) = tooltip_lines(ui, text);
    // one px of slack against a hinting difference between the measuring and the painting scale
    let w = widest + 2.0 * TOOLTIP_PAD.0 + 1.0;
    let h = lines.len() as f64 * lh + 2.0 * TOOLTIP_PAD.1;
    (w.ceil() as u32, h.ceil() as u32)
}

impl Gui<'_> {
    /// A popover's frame inside this surface (see the module): placed by [`place_popover`] against `anchor`, `size` = the body
    /// with its frame, `win` = the surface. Call it after the page (drawn last, on top) and before its content; the content's
    /// widgets go into `body` of the result. A press outside it or Escape gives `close` and is eaten.
    pub fn popover(&mut self, anchor: Rect, size: (f64, f64), win: Rect, look: &PopoverLook) -> PopoverOut {
        self.popover_tail(anchor, size, win, look, TAIL_H)
    }

    /// [`popover`](Self::popover) with a notch `tail_h` high (GTK 3: 12); `size` does not include the notch.
    pub fn popover_tail(&mut self, anchor: Rect, size: (f64, f64), win: Rect, look: &PopoverLook, tail_h: f64) -> PopoverOut {
        let p = place_popover_tail(anchor, size, win, look.radius, tail_h);
        let tail_y = if p.below { p.tip.1 } else { p.tip.1 - tail_h };
        let tail = Rect::new(p.tip.0 - TAIL_W / 2.0, tail_y, TAIL_W, tail_h);
        let inside = |pt: (f64, f64)| p.body.contains(pt) || tail.contains(pt);
        let close = match &self.ev {
            Some(Ev::Down(x, y) | Ev::Press { x, y, .. }) => !inside((*x, *y)),
            Some(Ev::Key(Key::Escape, _)) => true,
            _ => false,
        };
        if close {
            self.consume();
        }
        if self.paint {
            self.fill(p.body, look.radius, look.bg);
            self.stroke(p.body, look.radius, look.border, 1.0);
            self.notch(p.tip, p.below, look, tail_h);
        }
        PopoverOut { body: p.body.inset(1.0), close }
    }

    /// The notch: filled in rows of one device pixel from the tip to one px into the body (over the body's edge in the gap), then
    /// its two edges.
    fn notch(&mut self, tip: (f64, f64), below: bool, look: &PopoverLook, tail_h: f64) {
        let step = 1.0 / self.dpr.max(1.0);
        let rows = ((tail_h + 1.0) / step).round() as usize;
        for k in 0..rows {
            let t = k as f64 * step;
            let half = TAIL_W / 2.0 * ((t + step) / tail_h).min(1.0);
            let y = if below { tip.1 + t } else { tip.1 - t - step };
            self.fill(Rect::new(tip.0 - half, y, 2.0 * half, step), 0.0, look.bg);
        }
        let base = if below { tip.1 + tail_h } else { tip.1 - tail_h };
        self.polyline(&[(tip.0 - TAIL_W / 2.0, base), tip, (tip.0 + TAIL_W / 2.0, base)], look.border, 1.0);
    }

    /// A drop-down (non-editable combo box) in `r` showing `label` (the active item) and a down chevron, in the field `look`; `open`
    /// = its list is open now (the field keeps its focus edge, and a press on it does not open it again).
    pub fn drop_down(&mut self, id: &str, r: Rect, label: &str, open: bool, enabled: bool, look: &FieldLook) -> DropOut {
        let id = self.id(id);
        self.focusable(id, enabled);
        let hit = enabled && self.hit(r);
        let mut out = DropOut::default();
        match self.ev.clone() {
            // GTK opens the list on the press (the release then lands on the list or on the field)
            Some(Ev::Down(..)) if hit => {
                self.st.active = Some(id);
                self.st.focus = Some(id);
                self.consume();
                out.open = !open;
            }
            Some(Ev::Up(..)) if self.st.active == Some(id) => self.consume(),
            Some(Ev::Key(Key::Space | Key::Enter, _)) if enabled && self.focused(id) => {
                self.consume();
                out.open = !open;
            }
            Some(Ev::Key(Key::Up, _)) if enabled && self.focused(id) => {
                self.consume();
                out.step = -1;
            }
            Some(Ev::Key(Key::Down, _)) if enabled && self.focused(id) => {
                self.consume();
                out.step = 1;
            }
            Some(Ev::Wheel(w)) if hit && w != 0.0 => {
                out.step = if w < 0.0 { -1 } else { 1 };
                self.consume();
            }
            _ => {}
        }
        if self.paint {
            let focused = self.focused(id) || open;
            self.field_frame(r, enabled, hit, focused, look);
            let t = field_text_style(look, enabled);
            let chevron_w = 16.0;
            self.text_in(Rect::new(r.x + look.pad, r.y, (r.w - 2.0 * look.pad - chevron_w).max(0.0), r.h), label, t, Align::Left);
            let (cx, cy) = (r.right() - look.pad - chevron_w / 2.0, r.y + (r.h / 2.0).trunc());
            let c = with_alpha(t.colour.unwrap_or(self.pal.fg), t.opacity);
            self.polyline(&[(cx - 4.0, cy - 2.0), (cx, cy + 2.0), (cx + 4.0, cy - 2.0)], c, 1.5);
        }
        out
    }

    /// The rows of a drop-down's list in its popup surface (`win` = the surface, [`dropdown_size`]): `items` with row `*cursor` lit.
    /// The pointer over a row lights it; a press and release on a row or Enter / Space choose the lit row; Up / Down / Home / End
    /// move the light; Escape closes. Open the list with `*cursor` = the active item.
    pub fn menu_list(&mut self, win: Rect, items: &[&str], cursor: &mut usize, look: &PopoverLook) -> ListOut {
        self.menu_list_rows(win, items, cursor, look, MENU_ROW_H)
    }

    /// [`menu_list`](Self::menu_list) with rows `row_h` high (the surface is [`dropdown_size_rows`]).
    pub fn menu_list_rows(&mut self, win: Rect, items: &[&str], cursor: &mut usize, look: &PopoverLook, row_h: f64) -> ListOut {
        let mut out = ListOut::default();
        let n = items.len();
        if self.paint {
            self.fill(win, look.radius, look.bg);
            self.stroke(win, look.radius, look.border, 1.0);
        }
        for (i, item) in items.iter().enumerate() {
            let row = Rect::new(win.x + 1.0, win.y + MENU_PAD + i as f64 * row_h, (win.w - 2.0).max(0.0), row_h);
            let rid = id_of(&format!("sky-menu-list.{i}"));
            let hit = self.hit(row);
            match self.ev.clone() {
                Some(Ev::Move(..)) if hit => *cursor = i,
                Some(Ev::Down(..)) if hit => {
                    self.st.active = Some(rid);
                    *cursor = i;
                    self.consume();
                }
                Some(Ev::Up(..)) if self.st.active == Some(rid) => {
                    if hit {
                        out.chosen = Some(i);
                    }
                    self.consume();
                }
                _ => {}
            }
            if self.paint {
                if *cursor == i {
                    self.fill(row, 0.0, look.highlight);
                }
                self.text_in(Rect::new(row.x + 8.0, row.y, (row.w - 16.0).max(0.0), row.h), item, T::NORMAL, Align::Left);
            }
        }
        if n > 0 {
            let key = match &self.ev {
                Some(Ev::Key(k, _)) => Some(*k),
                _ => None,
            };
            match key {
                Some(Key::Up) => *cursor = cursor.saturating_sub(1),
                Some(Key::Down) => *cursor = (*cursor + 1).min(n - 1),
                Some(Key::Home | Key::PageUp) => *cursor = 0,
                Some(Key::End | Key::PageDown) => *cursor = n - 1,
                Some(Key::Enter | Key::Space) => out.chosen = Some((*cursor).min(n - 1)),
                Some(Key::Escape) => out.close = true,
                _ => {}
            }
            if key.is_some() {
                self.consume();
            }
        } else if matches!(self.ev, Some(Ev::Key(Key::Escape, _))) {
            out.close = true;
            self.consume();
        }
        out
    }

    /// Paints a tooltip surface (`win` = the surface, sized by [`tooltip_size`]): the frame and the wrapped lines of `text`.
    pub fn tooltip(&mut self, win: Rect, text: &str, look: &PopoverLook) {
        if !self.paint {
            return;
        }
        self.fill(win, look.radius, look.bg);
        self.stroke(win, look.radius, look.border, 1.0);
        let (lines, _, lh) = tooltip_lines(self.ui, text);
        for (k, line) in lines.iter().enumerate() {
            self.text(win.x + TOOLTIP_PAD.0, win.y + TOOLTIP_PAD.1 + k as f64 * lh, line, T::NORMAL);
        }
    }
}

/// The tooltip of one surface, as GTK 3 shows one: [`TOOLTIP_DELAY`] after the pointer has entered a widget with a tooltip (moving
/// inside the widget does not start the delay again), hidden when the pointer leaves the widget or the surface, and on a press or
/// key - then not shown again until the pointer moves to another widget. Use: in every pass, each widget with a tooltip calls [`offer`](Self::offer); before `g.finish()` the pass calls
/// [`end_pass`](Self::end_pass). `App::deadline` returns [`deadline`](Self::deadline), `App::timer` calls [`timer`](Self::timer),
/// and `App::surfaces` lists [`role`](Self::role) while it is `Some` (its frame paints [`text`](Self::text) with `Gui::tooltip`).
#[derive(Debug, Default)]
pub struct Tooltip {
    /// offered in the pass being run
    cand: Option<(Id, String)>,
    /// the widget under the pointer and its text
    on: Option<(Id, String)>,
    /// the pointer while the tooltip is not shown (where it will show)
    at: (f64, f64),
    due: Option<Instant>,
    shown: bool,
    /// hidden by a press or key: not again over the same widget
    muted: bool,
}

impl Tooltip {
    /// The widget `id` in `r` has the tooltip `text` (empty = none): it counts when the pointer is over it in this pass (the last
    /// offer of the pass wins, as the widget drawn last is on top).
    pub fn offer(&mut self, g: &Gui<'_>, id: Id, r: Rect, text: &str) {
        if !text.is_empty() && g.hit(r) {
            self.cand = Some((id, text.to_string()));
        }
    }

    /// The end of a pass of the tooltip's surface: applies the pass's event to the state. Returns whether the tooltip was hidden in
    /// this pass (it was shown before), so the caller can repaint. A paint pass (no event) changes nothing.
    pub fn end_pass(&mut self, g: &Gui<'_>, now: Instant) -> bool {
        let cand = self.cand.take();
        let before = self.shown;
        match &g.ev {
            None => return false,
            Some(Ev::Leave) => *self = Tooltip::default(),
            Some(Ev::Down(..) | Ev::Press { .. } | Ev::Key(..) | Ev::Text(_)) => {
                self.muted = cand.is_some();
                self.on = cand;
                self.shown = false;
                self.due = None;
            }
            Some(_) => {
                if self.on.as_ref().map(|o| o.0) == cand.as_ref().map(|c| c.0) {
                    // the same widget: its text may have changed
                    if let (Some(o), Some(c)) = (&mut self.on, cand) {
                        o.1 = c.1;
                    }
                } else {
                    self.on = cand;
                    self.muted = false;
                    self.shown = false;
                    self.due = self.on.as_ref().map(|_| now + TOOLTIP_DELAY);
                }
                if !self.shown {
                    self.at = g.st.pointer;
                }
            }
        }
        before && !self.shown
    }

    /// The instant the tooltip is due to show (`None` while shown, muted or without a widget).
    pub fn deadline(&self) -> Option<Instant> {
        if self.shown || self.muted { None } else { self.due }
    }

    /// The deadline was reached (`now` = the instant of the call): shows the tooltip when it is due. True when it was shown.
    pub fn timer(&mut self, now: Instant) -> bool {
        if self.shown || self.muted || self.on.is_none() || !self.due.is_some_and(|d| d <= now) {
            return false;
        }
        self.shown = true;
        self.due = None;
        true
    }

    /// The text of the shown tooltip.
    pub fn text(&self) -> Option<&str> {
        if self.shown { self.on.as_ref().map(|o| o.1.as_str()) } else { None }
    }

    /// The tooltip surface's role while it is shown: centred below the cursor box at the pointer, on surface `parent`.
    pub fn role(&self, parent: SurfaceId) -> Option<Role> {
        let (x, y) = (self.at.0.round() as i32, self.at.1.round() as i32);
        self.shown.then_some(Role::Tooltip { parent, anchor: [x - CURSOR_BOX / 2, y - CURSOR_BOX / 2, CURSOR_BOX, CURSOR_BOX] })
    }

    /// Hides it (the app closes it: a dialog opened, the window hidden, `popup_done` of the tooltip); not again over this widget.
    pub fn hide(&mut self) {
        self.muted = self.on.is_some();
        self.shown = false;
        self.due = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settingswin::input::Mods;
    use crate::settingswin::kit::{GuiState, Pass};
    use tiny_skia::Pixmap;

    const THEME: &str = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");

    struct Rig {
        ui: Ui,
        pm: Pixmap,
        pal: Pal,
    }

    impl Rig {
        fn new() -> Rig {
            let env = |k: &str| std::env::var(k).ok();
            let session = crate::data::sessionconfig::SessionConfig::read(&env);
            Rig { ui: Ui::load(&env, THEME, &session).expect("ui"), pm: Pixmap::new(800, 600).expect("pm"), pal: Pal::from_theme(THEME) }
        }

        /// One pass with `ev`: what `f` returned and whether the event was consumed.
        fn pass<R>(&mut self, st: &mut GuiState, ev: Option<Ev>, f: impl FnOnce(&mut Gui) -> R) -> (R, bool) {
            let paint = ev.is_none();
            let mut g = Gui::new(&mut self.ui, &mut self.pm, st, &self.pal, Pass { dpr: 1.0, ev, mods: Mods::default(), paint });
            let r = f(&mut g);
            (r, g.finish())
        }
    }

    const WIN: Rect = Rect { x: 0.0, y: 0.0, w: 800.0, h: 600.0 };

    #[test]
    fn the_notch_and_the_list_rows_are_the_callers_choice_and_the_old_calls_keep_the_kit_values() {
        let anchor = Rect::new(100.0, 100.0, 50.0, 20.0);
        let old = place_popover(anchor, (200.0, 150.0), WIN, 6.0);
        let same = place_popover_tail(anchor, (200.0, 150.0), WIN, 6.0, TAIL_H);
        assert_eq!((old.body.y, old.tip), (same.body.y, same.tip));
        // GTK 3's 12 px notch: the body 6 px lower, above too
        let gtk = place_popover_tail(anchor, (200.0, 150.0), WIN, 6.0, 12.0);
        assert_eq!((gtk.body.y, gtk.tip), (132.0, (125.0, 120.0)));
        let gtk = place_popover_tail(Rect::new(100.0, 500.0, 50.0, 20.0), (200.0, 150.0), WIN, 6.0, 12.0);
        assert_eq!((gtk.body.y, gtk.below), (338.0, false));
        let field = Rect::new(16.0, 0.0, 300.0, 34.0);
        assert_eq!(dropdown_size(field, 3), dropdown_size_rows(field, 3, MENU_ROW_H));
        assert_eq!(dropdown_size_rows(field, 3, 25.0), (300, 83));
    }

    #[test]
    fn a_popover_goes_below_its_anchor_flips_above_and_slides_inside_the_window() {
        let p = place_popover(Rect::new(100.0, 100.0, 50.0, 20.0), (200.0, 150.0), WIN, 6.0);
        assert_eq!((p.body.x, p.body.y, p.body.w, p.body.h, p.below, p.tip), (25.0, 126.0, 200.0, 150.0, true, (125.0, 120.0)));
        // at the right edge: slid left, the notch still over the anchor's centre
        let p = place_popover(Rect::new(760.0, 100.0, 30.0, 20.0), (200.0, 150.0), WIN, 6.0);
        assert_eq!((p.body.x, p.tip.0), (600.0, 775.0));
        // an anchor at the very edge: the notch stops clear of the corner
        let p = place_popover(Rect::new(790.0, 100.0, 10.0, 20.0), (200.0, 150.0), WIN, 6.0);
        assert_eq!(p.tip.0, 800.0 - 6.0 - TAIL_W / 2.0);
        // no room below: above, the notch on the anchor's top edge
        let p = place_popover(Rect::new(100.0, 500.0, 50.0, 20.0), (200.0, 150.0), WIN, 6.0);
        assert_eq!((p.body.y, p.below, p.tip.1), (344.0, false, 500.0));
    }

    #[test]
    fn a_popover_closes_on_an_outside_press_and_escape_and_eats_them() {
        let mut rig = Rig::new();
        let mut st = GuiState::default();
        let anchor = Rect::new(100.0, 100.0, 50.0, 20.0);
        let look = PopoverLook::kit(&rig.pal);
        let mut run = |rig: &mut Rig, ev: Option<Ev>| rig.pass(&mut st, ev, |g| g.popover(anchor, (200.0, 150.0), WIN, &look).close);
        assert_eq!(run(&mut rig, Some(Ev::Down(5.0, 5.0))), (true, true));
        assert_eq!(run(&mut rig, Some(Ev::Press { button: 0x111, x: 700.0, y: 500.0 })), (true, true));
        // on the anchor itself: closes too (the press does not reach the anchor's button)
        assert_eq!(run(&mut rig, Some(Ev::Down(120.0, 110.0))), (true, true));
        // inside the body or the notch: the content's
        assert_eq!(run(&mut rig, Some(Ev::Down(125.0, 200.0))), (false, false));
        assert_eq!(run(&mut rig, Some(Ev::Down(125.0, 123.0))), (false, false));
        assert_eq!(run(&mut rig, Some(Ev::Key(Key::Escape, Mods::default()))), (true, true));
        assert_eq!(run(&mut rig, Some(Ev::Move(5.0, 5.0))), (false, false));
        // the paint pass draws the frame and the notch
        assert!(!run(&mut rig, None).0);
        let body = rig.pm.pixel(125, 200).expect("pixel");
        assert_eq!((body.red(), body.green(), body.blue()), (look.bg[0], look.bg[1], look.bg[2]));
        let notch = rig.pm.pixel(125, 124).expect("pixel");
        assert_eq!((notch.red(), notch.green(), notch.blue()), (look.bg[0], look.bg[1], look.bg[2]), "the notch is filled");
    }

    #[test]
    fn a_drop_down_opens_on_the_press_and_its_list_covers_the_field_with_the_active_row() {
        let mut rig = Rig::new();
        let mut st = GuiState::default();
        let field = Rect::new(20.0, 400.0, 200.0, 34.0);
        let look = FieldLook::kit(&rig.pal);
        let mut run = |rig: &mut Rig, ev: Option<Ev>, open: bool| rig.pass(&mut st, ev, |g| g.drop_down("scope", field, "This event", open, true, &look)).0;
        run(&mut rig, Some(Ev::Move(50.0, 410.0)), false);
        assert_eq!(run(&mut rig, Some(Ev::Down(50.0, 410.0)), false), DropOut { open: true, step: 0 });
        assert_eq!(run(&mut rig, Some(Ev::Up(50.0, 410.0)), true), DropOut::default());
        assert_eq!(run(&mut rig, Some(Ev::Key(Key::Space, Mods::default())), false), DropOut { open: true, step: 0 });
        assert_eq!(run(&mut rig, Some(Ev::Key(Key::Down, Mods::default())), false), DropOut { open: false, step: 1 });
        assert_eq!(run(&mut rig, Some(Ev::Wheel(-1.0)), false), DropOut { open: false, step: -1 });
        run(&mut rig, None, false);
        // the third item active: the list moves up so that row 2 sits on the field
        let role = dropdown_popup(1, field, 2);
        assert_eq!(role, Role::Popup { parent: 1, anchor: [20, 400, 200, 34], place: Place::Over { dy: -52 }, grab: true });
        let Role::Popup { place: Place::Over { dy }, .. } = role else { panic!("over") };
        assert_eq!(400.0 + f64::from(dy) + MENU_PAD + 2.0 * MENU_ROW_H, field.y + (field.h - MENU_ROW_H) / 2.0);
        assert_eq!(dropdown_size(field, 3), (200, 86));
        assert_eq!(below_popup(1, Rect::new(463.0, 300.5, 96.4, 34.0)), Role::Popup { parent: 1, anchor: [463, 300, 97, 34], place: Place::Below, grab: true });
    }

    #[test]
    fn the_list_lights_the_hovered_row_and_chooses_by_click_or_enter() {
        let mut rig = Rig::new();
        let mut st = GuiState::default();
        let items = ["This event", "This and following events", "All events", "x"];
        let (w, h) = dropdown_size(Rect::new(0.0, 0.0, 200.0, 34.0), items.len());
        let win = Rect::new(0.0, 0.0, f64::from(w), f64::from(h));
        let look = PopoverLook::kit(&rig.pal);
        let mut cursor = 0;
        let row2 = MENU_PAD + 2.5 * MENU_ROW_H;
        let mut run = |rig: &mut Rig, cursor: &mut usize, ev: Option<Ev>| rig.pass(&mut st, ev, |g| g.menu_list(win, &items, cursor, &look)).0;
        run(&mut rig, &mut cursor, Some(Ev::Move(50.0, row2)));
        assert_eq!(cursor, 2);
        assert_eq!(run(&mut rig, &mut cursor, Some(Ev::Down(50.0, row2))), ListOut::default());
        assert_eq!(run(&mut rig, &mut cursor, Some(Ev::Up(50.0, row2))), ListOut { chosen: Some(2), close: false });
        let key = |k| Some(Ev::Key(k, Mods::default()));
        run(&mut rig, &mut cursor, key(Key::Down));
        run(&mut rig, &mut cursor, key(Key::Down));
        assert_eq!(cursor, 3, "stops at the last row");
        run(&mut rig, &mut cursor, key(Key::Home));
        assert_eq!(run(&mut rig, &mut cursor, key(Key::Enter)), ListOut { chosen: Some(0), close: false });
        assert_eq!(run(&mut rig, &mut cursor, key(Key::Escape)), ListOut { chosen: None, close: true });
        run(&mut rig, &mut cursor, None);
    }

    #[test]
    fn a_tooltip_shows_after_the_delay_and_hides_on_a_press_or_leave() {
        let mut rig = Rig::new();
        let mut st = GuiState::default();
        let mut tip = Tooltip::default();
        let t0 = Instant::now();
        let button = Rect::new(0.0, 0.0, 50.0, 50.0);
        let mut run = |rig: &mut Rig, tip: &mut Tooltip, ev: Ev, now: Instant| {
            rig.pass(&mut st, Some(ev), |g| {
                tip.offer(g, 7, button, "Reload");
                tip.end_pass(g, now)
            })
            .0
        };
        assert!(!run(&mut rig, &mut tip, Ev::Move(10.0, 10.0), t0));
        assert_eq!(tip.deadline(), Some(t0 + TOOLTIP_DELAY));
        assert!(!tip.timer(t0 + Duration::from_millis(499)));
        assert!(tip.timer(t0 + TOOLTIP_DELAY));
        assert_eq!((tip.text(), tip.deadline()), (Some("Reload"), None));
        assert_eq!(tip.role(0), Some(Role::Tooltip { parent: 0, anchor: [-2, -2, 24, 24] }));
        // moving inside the widget keeps it
        assert!(!run(&mut rig, &mut tip, Ev::Move(12.0, 12.0), t0));
        assert_eq!(tip.text(), Some("Reload"));
        // a press hides it, and it does not come back over the same widget
        assert!(run(&mut rig, &mut tip, Ev::Down(12.0, 12.0), t0));
        assert_eq!((tip.text(), tip.deadline(), tip.role(0)), (None, None, None));
        run(&mut rig, &mut tip, Ev::Move(14.0, 14.0), t0);
        assert!(!tip.timer(t0 + Duration::from_secs(5)));
        // off the widget, then onto it again: a new delay
        run(&mut rig, &mut tip, Ev::Move(100.0, 100.0), t0);
        assert_eq!(tip.deadline(), None);
        let t1 = t0 + Duration::from_secs(1);
        run(&mut rig, &mut tip, Ev::Move(20.0, 20.0), t1);
        assert_eq!(tip.deadline(), Some(t1 + TOOLTIP_DELAY));
        // the pointer leaves the surface: nothing pending
        run(&mut rig, &mut tip, Ev::Leave, t1);
        assert_eq!((tip.deadline(), tip.text()), (None, None));
        // the app hides a shown one
        run(&mut rig, &mut tip, Ev::Move(20.0, 20.0), t1);
        assert!(tip.timer(t1 + TOOLTIP_DELAY));
        tip.hide();
        assert_eq!((tip.text(), tip.deadline()), (None, None));
    }

    #[test]
    fn a_tooltip_is_sized_to_its_wrapped_text() {
        let mut rig = Rig::new();
        let (w1, h1) = tooltip_size(&mut rig.ui, "Reload");
        assert!(w1 > 2 * TOOLTIP_PAD.0 as u32 && h1 > 2 * TOOLTIP_PAD.1 as u32, "{w1}x{h1}");
        let long = "word ".repeat(80);
        let (w2, h2) = tooltip_size(&mut rig.ui, &long);
        assert!(f64::from(w2) <= TOOLTIP_MAX_W + 2.0 * TOOLTIP_PAD.0 + 2.0, "{w2}");
        assert!(h2 >= 2 * h1 - 2 * TOOLTIP_PAD.1 as u32, "wrapped: {h2} against one line {h1}");
        let (_, h3) = tooltip_size(&mut rig.ui, "a\nb");
        assert!(h3 > h1, "a newline starts a line");
        let mut st = GuiState::default();
        rig.pass(&mut st, None, |g| g.tooltip(Rect::new(0.0, 0.0, f64::from(w1), f64::from(h1)), "Reload", &PopoverLook::kit(g.pal)));
    }
}
