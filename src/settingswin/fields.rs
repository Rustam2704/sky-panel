//! Text field, spin box and editable combo box of the widget kit (`QQC2.TextField`, `QQC2.SpinBox`, `QQC2.ComboBox { editable }` as the
//! settings pages use them). `editingFinished` of the original = Enter or the focus leaving the field.

use super::geom::Rect;
use super::input::{Ev, Key};
use super::kit::{Align, Gui, Id, Pal, Rgba, T, mix, with_alpha};
use super::textedit::TextEdit;

/// Keep fractional wheel movement until one complete notch reaches a spin box.
fn spin_wheel_step(remainder: &mut f64, wheel: f64) -> i32 {
    if wheel == 0.0 { return 0; }
    if remainder.signum() != wheel.signum() { *remainder = 0.0; }
    *remainder += wheel;
    let notches = remainder.trunc() as i32;
    *remainder -= f64::from(notches);
    -notches
}

/// How a field is painted: the kit's QQC2 field, or the `.sky-menu` entry of the date-and-time window.
#[derive(Clone, Copy, Debug)]
pub struct FieldLook {
    pub radius: f64,
    /// the text's distance from the left and right edges
    pub pad: f64,
    pub bg: Rgba,
    pub bg_disabled: Rgba,
    /// the text colour of a disabled field; `None` = the enabled text at 0.4 opacity
    pub fg_disabled: Option<Rgba>,
    /// true: a focused field has a 2 px accent edge and a hovered one a half-accent edge; false: both have a 1 px light edge
    pub edge_focus_accent: bool,
    pub caret: Rgba,
    /// true: a field that does not have the focus (another widget, or a popover over a blocked window, took it) keeps painting its
    /// selection, as a GTK 3 entry does; false: the selection is painted only while the field is focused
    pub unfocused_selection: bool,
    /// the selection's fill and the colour of the selected text; `None` = the accent at 0.55 under the text's own colour (a GTK 3
    /// entry paints `selection` in the theme's selected colours)
    pub selection: Option<(Rgba, Rgba)>,
}

impl FieldLook {
    /// The kit's field (settings window).
    pub fn kit(pal: &Pal) -> FieldLook {
        FieldLook { radius: 3.0, pad: 6.0, bg: pal.field, bg_disabled: pal.field, fg_disabled: None, edge_focus_accent: true, caret: pal.fg, unfocused_selection: false, selection: None }
    }

    /// `.sky-menu entry`: radius 6, the text 10 px in, the surface when enabled, black with muted text when not.
    pub fn sky(pal: &Pal) -> FieldLook {
        FieldLook { radius: 6.0, pad: 10.0, bg: pal.raised, bg_disabled: pal.field, fg_disabled: Some(pal.muted), edge_focus_accent: false, caret: pal.light, unfocused_selection: false, selection: None }
    }
}

/// What a field did in one pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FieldOut {
    /// the text changed by typing
    pub changed: bool,
    /// `editingFinished`: Enter, or the focus left the field
    pub finished: bool,
    /// the field just got the focus
    pub gained: bool,
}

/// JS `parseInt(text)`: leading blanks, an optional sign, the leading digits; anything else is `None` (NaN).
pub fn parse_int_prefix(t: &str) -> Option<i32> {
    let t = t.trim_start();
    let (neg, rest) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    let v: i64 = digits.parse().ok()?;
    i32::try_from(if neg { -v } else { v }).ok()
}

impl Gui<'_> {
    /// Width of the first `n` characters of `text`.
    pub fn prefix_w(&mut self, text: &str, n: usize) -> f64 {
        let end = text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
        self.text_w(&text[..end], T::NORMAL)
    }

    /// The character boundary nearest to `x` (logical px from the start of the text).
    pub fn index_at(&mut self, text: &str, x: f64) -> usize {
        let n = text.chars().count();
        let mut prev = 0.0;
        for i in 1..=n {
            let w = self.prefix_w(text, i);
            if x < (prev + w) / 2.0 {
                return i - 1;
            }
            prev = w;
        }
        n
    }

    /// The shared field machinery: focus by click or Tab, the cursor, typing, `finished`. `text` is the field's string.
    #[allow(clippy::too_many_arguments)]
    fn edit_core(&mut self, id: Id, r: Rect, text: &mut String, placeholder: &str, enabled: bool, digits_only: bool, look: &FieldLook) -> FieldOut {
        self.focusable(id, enabled);
        let hit = enabled && self.hit(r);
        let inner = Rect::new(r.x + look.pad, r.y, (r.w - 2.0 * look.pad).max(1.0), r.h);
        let mut out = FieldOut::default();
        let mut es = self.st.edits.remove(&id).unwrap_or_default();
        es.te.clamp(text);
        match self.ev.clone() {
            Some(Ev::Down(x, _)) if hit => {
                self.st.active = Some(id);
                self.st.focus = Some(id);
                self.consume();
                let i = self.index_at(text, x - inner.x + es.scroll_x);
                es.te.cursor = i;
                if !self.mods.shift {
                    es.te.anchor = i;
                }
            }
            Some(Ev::Move(x, _)) if self.st.active == Some(id) && self.st.down => {
                self.consume();
                es.te.cursor = self.index_at(text, x - inner.x + es.scroll_x);
            }
            Some(Ev::Up(..)) if self.st.active == Some(id) => self.consume(),
            Some(Ev::Key(k, mods)) if self.focused(id) && enabled => {
                let (changed, took) = if self.st.clipboard { es.te.key_or_clip(text, k, mods, &mut self.st.clip) } else { es.te.key(text, k, mods) };
                out.changed |= changed;
                if took {
                    self.consume();
                } else if k == Key::Enter {
                    out.finished = true;
                    self.consume();
                }
            }
            Some(Ev::Text(s)) if self.focused(id) && enabled => {
                let s: String = if digits_only { s.chars().filter(|c| c.is_ascii_digit() || *c == '-' || *c == '+').collect() } else { s };
                if es.te.insert(text, &s) {
                    out.changed = true;
                }
                self.consume();
            }
            _ => {}
        }
        let now = self.focused(id);
        if now && !es.had_focus {
            out.gained = true;
            if self.st.active != Some(id) {
                es.te = TextEdit::at_end(text);
            }
        }
        if es.had_focus && !now {
            out.finished = true;
        }
        es.had_focus = now;
        es.te.clamp(text);

        // keep the cursor inside the visible part
        let caret = self.prefix_w(text, es.te.cursor);
        if self.text_w(text, T::NORMAL) <= inner.w - 2.0 {
            es.scroll_x = 0.0;
        } else if caret - es.scroll_x > inner.w - 2.0 {
            es.scroll_x = caret - inner.w + 2.0;
        } else if caret - es.scroll_x < 0.0 {
            es.scroll_x = caret;
        }

        if self.paint {
            self.paint_field(r, inner, text, placeholder, enabled, hit, now, &es, caret, look);
        }
        self.st.edits.insert(id, es);
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_field(&mut self, r: Rect, inner: Rect, text: &str, placeholder: &str, enabled: bool, hit: bool, focused: bool, es: &super::kit::EditState, caret: f64, look: &FieldLook) {
        self.field_frame(r, enabled, hit, focused, look);
        let t = field_text_style(look, enabled);
        let th = self.text_h(t);
        let ty = r.y + ((r.h - th) / 2.0).trunc();
        let (a, b) = es.te.range();
        let (xa, xb) = (self.prefix_w(text, a), self.prefix_w(text, b));
        let (accent, fg) = (self.pal.accent, look.caret);
        let x0 = inner.x - es.scroll_x;
        self.clipped(inner, |g| {
            let selected = (focused || look.unfocused_selection) && a != b;
            if selected {
                g.fill(Rect::new(x0 + xa, ty, xb - xa, th), 0.0, look.selection.map_or(with_alpha(accent, 0.55), |(fill, _)| fill));
            }
            if text.is_empty() && !placeholder.is_empty() && !focused {
                g.text(x0, ty, placeholder, T::NORMAL.dim(0.5).disabled(enabled));
            } else if let (true, Some((_, on))) = (selected, look.selection) {
                let chars: Vec<char> = text.chars().collect();
                let part = |from: usize, to: usize| chars[from.min(chars.len())..to.min(chars.len())].iter().collect::<String>();
                g.text(x0, ty, &part(0, a), t);
                g.text(x0 + xa, ty, &part(a, b), T { colour: Some(on), ..t });
                g.text(x0 + xb, ty, &part(b, chars.len()), t);
            } else {
                g.text(x0, ty, text, t);
            }
            if focused {
                g.fill(Rect::new(x0 + caret, ty, 1.0, th), 0.0, fg);
            }
        });
    }

    /// The background and the edge of a field in `look` (also the frame of the text area): `hit` = the pointer is over it.
    pub(super) fn field_frame(&mut self, r: Rect, enabled: bool, hit: bool, focused: bool, look: &FieldLook) {
        self.fill(r, look.radius, if enabled { look.bg } else { look.bg_disabled });
        let (edge, width) = if look.edge_focus_accent {
            (if focused { self.pal.accent } else if hit { mix(self.pal.border, self.pal.accent, 0.5) } else { self.pal.border }, if focused { 2.0 } else { 1.0 })
        } else {
            (if focused || hit { self.pal.light } else { self.pal.border }, 1.0)
        };
        self.stroke(r, look.radius, edge, width);
    }

    /// A one-line entry painted with the caller's `look` (the light-year dialog's fields: black, radius 8, light focus edge). The string
    /// is the caller's; cursor, selection and horizontal scroll are the kit's (`GuiState::edits` under `Gui::id(id)`, so the caller can
    /// select all when the dialog opens). Enter = `finished`, as in `text_field`.
    pub fn entry(&mut self, id: &str, r: Rect, text: &mut String, placeholder: &str, enabled: bool, look: &FieldLook) -> FieldOut {
        let id = self.id(id);
        self.edit_core(id, r, text, placeholder, enabled, false, look)
    }

    /// A one-line text field. The string is the caller's; cursor and selection are the kit's.
    pub fn text_field(&mut self, id: &str, r: Rect, text: &mut String, placeholder: &str, enabled: bool) -> FieldOut {
        let id = self.id(id);
        let look = FieldLook::kit(self.pal);
        self.edit_core(id, r, text, placeholder, enabled, false, &look)
    }

    /// The `.sky-menu` one-line entry (the date-and-time window): Enter does nothing more than in `text_field`.
    pub fn sky_entry(&mut self, id: &str, r: Rect, text: &mut String, enabled: bool) -> FieldOut {
        let id = self.id(id);
        let look = FieldLook::sky(self.pal);
        self.edit_core(id, r, text, "", enabled, false, &look)
    }

    /// A spin box (`QQC2.SpinBox`): `[-] value [+]`. The text is `fmt(value)` until something is typed; typed text is read with
    /// `parseInt` and clamped when editing finishes, and a text nobody typed is never read. Returns the new value when the user changed it (`onValueModified`).
    #[allow(clippy::too_many_arguments)]
    pub fn spin(&mut self, id: &str, r: Rect, value: i32, from: i32, to: i32, step: i32, fmt: &dyn Fn(i32) -> String, enabled: bool) -> Option<i32> {
        let sid = self.id(id);
        let bw = 26.0;
        let (rest, plus_r) = r.split_right(bw);
        let (minus_r, field_r) = rest.split_left(bw);
        let mut new = None;
        let clamp = |v: i32| v.clamp(from, to);
        if self.button(&format!("{id}.minus"), minus_r, None, "−", enabled && value > from) {
            new = Some(clamp(value - step));
        }
        if self.button(&format!("{id}.plus"), plus_r, None, "+", enabled && value < to) {
            new = Some(clamp(value + step));
        }
        let mut es_buf = self.st.edits.get_mut(&sid).and_then(|e| e.buf.take());
        let mut shown = es_buf.clone().unwrap_or_else(|| fmt(value));
        let look = FieldLook::kit(self.pal);
        let out = self.edit_core(sid, field_r, &mut shown, "", enabled, true, &look);
        if out.gained && let Some(e) = self.st.edits.get_mut(&sid) {
            e.te.select_all(&shown);
        }
        if out.changed {
            es_buf = Some(shown.clone());
        }
        if out.finished {
            if let Some(v) = es_buf.as_deref().and_then(parse_int_prefix).map(clamp)
                && v != value
            {
                new = Some(v);
            }
            es_buf = None;
        }
        // the keys and the wheel of a focused / hovered spin box
        let hover = enabled && self.hit(r);
        if !hover && let Some(e) = self.st.edits.get_mut(&sid) { e.wheel = 0.0; }
        if enabled {
            let focused = self.focused(sid);
            let dir = match self.ev {
                Some(Ev::Key(Key::Up, _)) if focused => 1,
                Some(Ev::Key(Key::Down, _)) if focused => -1,
                Some(Ev::Wheel(w)) if hover => {
                    self.consume();
                    let remainder = &mut self.st.edits.entry(sid).or_default().wheel;
                    spin_wheel_step(remainder, w)
                }
                _ => 0,
            };
            if dir != 0 {
                self.consume();
                let v = clamp(value + dir * step);
                if v != value {
                    new = Some(v);
                }
                es_buf = None;
            }
        }
        if new.is_some() {
            es_buf = None;
        }
        if let Some(e) = self.st.edits.get_mut(&sid) {
            e.buf = es_buf;
        }
        new
    }

    /// An editable combo box: a text field with an arrow; its list (all `options` that contain the typed text) opens on the arrow or while
    /// typing. Returns a [`FieldOut`]: `finished` = `editingFinished` / `accepted` / a choice; `changed` = the text changed, by typing
    /// or by a choice. The chosen option replaces the text.
    pub fn combo(&mut self, id: &str, r: Rect, text: &mut String, options: &[String], enabled: bool) -> FieldOut {
        let cid = self.id(id);
        let arrow_id = self.id(&format!("{id}.arrow"));
        let (field_r, arrow_r) = r.split_right(26.0);
        let look = FieldLook::kit(self.pal);
        let mut out = self.edit_core(cid, field_r, text, "", enabled, false, &look);
        let released = if matches!(self.ev, Some(Ev::Up(..))) && self.st.combo_press.is_some_and(|(id, _)| id == cid) {
            self.st.combo_press.take()
        } else {
            None
        };
        let open = self.st.combo_open == Some(cid);
        if self.button(&format!("{id}.arrow"), arrow_r, None, if open { "▴" } else { "▾" }, enabled) {
            self.st.combo_open = toggle_combo(self.st.combo_open, cid);
            self.st.focus = Some(cid);
        }
        if out.changed && self.focused(cid) {
            self.st.combo_open = Some(cid);
        }
        // a question over the window owns the keys and the pointer, so the list under it goes away
        let left = combo_lost_focus(self.st.combo_open, cid, self.st.focus, arrow_id)
            && !self.st.captures.iter().any(|c| c.contains(self.pointer_in_window()));
        if left || (self.blocked && self.st.combo_open == Some(cid)) {
            self.st.combo_open = None;
        }
        if matches!(self.ev, Some(Ev::Key(Key::Escape, _))) && self.st.combo_open == Some(cid) {
            self.st.combo_open = None;
            self.consume();
        }
        if self.st.combo_open != Some(cid) && self.st.combo_press.is_some_and(|(id, _)| id == cid) {
            self.st.combo_press = None;
        }
        if self.st.combo_open == Some(cid) {
            let needle = text.to_lowercase();
            let shown: Vec<&String> = options.iter().filter(|o| needle.is_empty() || o.to_lowercase().contains(&needle)).collect();
            let rows = shown.len().min(8);
            if rows > 0 {
                let row_h = 26.0;
                let list = Rect::new(r.x, r.bottom() + 1.0, r.w, row_h * rows as f64 + 2.0);
                self.capture(list);
                let off_id = id_scroll(cid);
                let content = row_h * shown.len() as f64;
                let off = self.scroll_offset(off_id, list, content);
                let mut chosen = None;
                let hit_list = self.hit_popup(list);
                if let Some(Ev::Down(..)) = self.ev
                    && hit_list
                {
                    let y = self.pointer_in_window().1 - list.y - 1.0 + off;
                    let i = (y / row_h).floor();
                    if i >= 0.0 && (i as usize) < shown.len() {
                        self.st.combo_press = Some((cid, i as usize));
                    }
                    self.consume();
                }
                if let Some((_, pressed)) = released
                    && hit_list
                {
                    let y = self.pointer_in_window().1 - list.y - 1.0 + off;
                    let i = (y / row_h).floor();
                    if i >= 0.0 && i as usize == pressed && pressed < shown.len() {
                        chosen = Some(shown[pressed].clone());
                    }
                    self.consume();
                }
                let pressed = self.st.combo_press.and_then(|(id, i)| (id == cid).then_some(i));
                self.popups.push(PopupDraw { list, shown: shown.iter().map(|s| (*s).clone()).collect(), off, row_h, pressed });
                if let Some(c) = chosen {
                    *text = c;
                    out.finished = true;
                    out.changed = true;
                    self.st.combo_open = None;
                    if let Some(e) = self.st.edits.get_mut(&cid) {
                        e.te = TextEdit::at_end(text);
                    }
                }
            }
        }
        out
    }
}

/// The text style of a field's text in `look`.
pub(super) fn field_text_style(look: &FieldLook, enabled: bool) -> T {
    match look.fg_disabled {
        Some(c) if !enabled => T { colour: Some(c), ..T::NORMAL },
        _ => T::NORMAL.disabled(enabled),
    }
}

fn toggle_combo(open: Option<Id>, cid: Id) -> Option<Id> {
    if open == Some(cid) { None } else { Some(cid) }
}

fn combo_lost_focus(open: Option<Id>, cid: Id, focus: Option<Id>, arrow_id: Id) -> bool {
    open == Some(cid) && focus != Some(cid) && focus != Some(arrow_id)
}

fn id_scroll(id: Id) -> Id {
    id ^ 0x0005_c011
}

/// A popup list that is drawn after the page (so it is on top).
pub struct PopupDraw {
    pub list: Rect,
    pub shown: Vec<String>,
    pub off: f64,
    pub row_h: f64,
    pub pressed: Option<usize>,
}

impl Gui<'_> {
    /// The scroll offset of a scrollable region `view` showing `content` px of height; the wheel over it scrolls by 3 rows of 26 px.
    pub fn scroll_offset(&mut self, id: Id, view: Rect, content: f64) -> f64 {
        let max = (content - view.h).max(0.0);
        let mut off = self.st.scroll.get(&id).copied().unwrap_or(0.0);
        if let Some(Ev::Wheel(w)) = self.ev
            && (self.hit(view) || self.hit_popup(view))
        {
            off += w * 26.0 * 3.0;
            self.consume();
        }
        off = off.clamp(0.0, max);
        self.st.scroll.insert(id, off);
        off
    }

    /// Paints the popups queued by this pass (call at the end of the page's pass).
    pub fn draw_popups(&mut self) {
        let popups = std::mem::take(&mut self.popups);
        if !self.paint {
            return;
        }
        for p in popups {
            self.fill(p.list, 3.0, self.pal.raised);
            self.stroke(p.list, 3.0, self.pal.accent, 1.0);
            let inner = p.list.inset(1.0);
            let hover = self.hit_popup(p.list).then(|| ((self.st.pointer.1 - inner.y + p.off) / p.row_h).floor());
            self.clipped(inner, |g| {
                for (i, s) in p.shown.iter().enumerate() {
                    let y = inner.y + i as f64 * p.row_h - p.off;
                    if y + p.row_h < inner.y || y > inner.bottom() {
                        continue;
                    }
                    let row = Rect::new(inner.x, y, inner.w, p.row_h);
                    if p.pressed == Some(i) || hover == Some(i as f64) {
                        g.fill(row, 0.0, with_alpha(g.pal.accent, if p.pressed == Some(i) { 0.75 } else { 0.6 }));
                    }
                    g.text_in(Rect::new(row.x + 6.0, row.y, row.w - 12.0, row.h), s, T::NORMAL, Align::Left);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FieldLook, combo_lost_focus, parse_int_prefix, spin_wheel_step, toggle_combo};
    use crate::settingswin::geom::Rect;
    use crate::settingswin::input::{Ev, Key, Mods};
    use crate::settingswin::kit::{Gui, GuiState, Pal, Pass};
    use crate::wayland::surfaces::Ui;
    use tiny_skia::Pixmap;

    /// A field in a window blocked by a popover (so it is not focused), with the whole text selected or with nothing selected: how
    /// many pixels the selection changed.
    fn selection_pixels(unfocused_selection: bool) -> usize {
        const THEME: &str = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let env = |k: &str| std::env::var(k).ok();
        let session = crate::data::sessionconfig::SessionConfig::read(&env);
        let mut ui = Ui::load(&env, THEME, &session).expect("ui");
        let pal = Pal::from_theme(THEME);
        let look = FieldLook { unfocused_selection, ..FieldLook::sky(&pal) };
        let (mut st, mut text) = (GuiState::default(), String::from("Standup"));
        let r = Rect::new(10.0, 10.0, 200.0, 34.0);
        let mut pass = |st: &mut GuiState, ev: Option<Ev>, blocked: bool| {
            let mut pm = Pixmap::new(240, 60).expect("pixmap");
            let mut g = Gui::new(&mut ui, &mut pm, st, &pal, Pass { dpr: 1.0, ev, mods: Mods::default(), paint: true });
            g.blocked = blocked;
            g.entry("t", r, &mut text, "", true, &look);
            g.finish();
            pm
        };
        pass(&mut st, Some(Ev::Down(100.0, 20.0)), false);
        pass(&mut st, Some(Ev::Up(100.0, 20.0)), false);
        let mut blocked = |st: &mut GuiState, from: usize, to: usize| {
            st.edits.values_mut().for_each(|e| {
                e.te.anchor = from;
                e.te.cursor = to;
            });
            pass(st, None, true)
        };
        let selected = blocked(&mut st, 0, 7);
        let none = blocked(&mut st, 7, 7);
        selected.data().chunks(4).zip(none.data().chunks(4)).filter(|(a, b)| a != b).count()
    }

    #[test]
    fn an_unfocused_field_paints_its_selection_only_when_its_look_asks_for_it() {
        assert_eq!(selection_pixels(false), 0, "the kit's fields drop the selection with the focus");
        assert!(selection_pixels(true) > 100, "the GTK 3 entry keeps it");
    }

    #[test]
    fn parse_int_is_js_parse_int() {
        assert_eq!(parse_int_prefix("105%"), Some(105));
        assert_eq!(parse_int_prefix("  -20 px"), Some(-20));
        assert_eq!(parse_int_prefix("+7"), Some(7));
        assert_eq!(parse_int_prefix("abc"), None);
        assert_eq!(parse_int_prefix(""), None);
        assert_eq!(parse_int_prefix("-"), None);
        assert_eq!(parse_int_prefix("12abc3"), Some(12));
    }

    #[test]
    fn spin_wheel_waits_for_a_whole_notch() {
        let mut remainder = 0.0;
        for _ in 0..3 { assert_eq!(spin_wheel_step(&mut remainder, -0.125), 0); }
        for _ in 3..7 { assert_eq!(spin_wheel_step(&mut remainder, -0.125), 0); }
        assert_eq!(spin_wheel_step(&mut remainder, -0.125), 1);
        assert_eq!(spin_wheel_step(&mut remainder, -1.0), 1);
        assert_eq!(spin_wheel_step(&mut remainder, 0.125), 0);
        assert_eq!(spin_wheel_step(&mut remainder, -0.125), 0);
        assert_eq!(remainder, -0.125);
    }

    #[test]
    fn clicking_combo_arrow_twice_closes_the_list() {
        let (cid, arrow_id) = (1, 2);
        let mut open = toggle_combo(None, cid);
        assert_eq!(open, Some(cid));
        assert!(!combo_lost_focus(open, cid, Some(arrow_id), arrow_id));
        open = toggle_combo(open, cid);
        assert_eq!(open, None);
    }

    fn combo_pass(st: &mut GuiState, text: &mut String, ev: Option<Ev>) -> super::FieldOut {
        combo_pass_in(None, st, text, ev)
    }

    /// `moved`: the combo stands in a layer over the whole window that is moved down by so much.
    fn combo_pass_in(moved: Option<f64>, st: &mut GuiState, text: &mut String, ev: Option<Ev>) -> super::FieldOut {
        const THEME: &str = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let env = |k: &str| std::env::var(k).ok();
        let session = crate::data::sessionconfig::SessionConfig::read(&env);
        let mut ui = Ui::load(&env, THEME, &session).expect("ui");
        let pal = Pal::from_theme(THEME);
        let mut pm = Pixmap::new(240, 140).expect("pixmap");
        let mut g = Gui::new(&mut ui, &mut pm, st, &pal, Pass { dpr: 1.0, ev, mods: Mods::default(), paint: true });
        let mut combo = |g: &mut Gui| g.combo("choice", Rect::new(10.0, 10.0, 200.0, 34.0), text, &["Alpha".into(), "Beta".into()], true);
        let out = match moved {
            Some(dy) => g.layer(1, Rect::new(0.0, 0.0, 240.0, 140.0), (0.0, dy), 1.0, combo),
            None => combo(&mut g),
        };
        g.finish();
        out
    }

    fn open_combo(st: &mut GuiState, text: &mut String) {
        combo_pass(st, text, Some(Ev::Down(195.0, 25.0)));
        combo_pass(st, text, Some(Ev::Up(195.0, 25.0)));
        assert!(st.combo_open.is_some());
    }

    #[test]
    fn combo_chooses_row_only_on_matching_release() {
        let (mut st, mut text) = (GuiState::default(), String::new());
        open_combo(&mut st, &mut text);
        let down = combo_pass(&mut st, &mut text, Some(Ev::Down(30.0, 50.0)));
        assert!(!down.finished && !down.changed);
        assert_eq!(text, "");
        assert!(st.combo_press.is_some());
        let up = combo_pass(&mut st, &mut text, Some(Ev::Up(30.0, 50.0)));
        assert!(up.finished && up.changed);
        assert_eq!(text, "Alpha");
        assert!(st.combo_open.is_none());
        assert!(st.combo_press.is_none());
    }

    #[test]
    fn combo_release_on_another_row_chooses_nothing() {
        let (mut st, mut text) = (GuiState::default(), String::new());
        open_combo(&mut st, &mut text);
        combo_pass(&mut st, &mut text, Some(Ev::Down(30.0, 50.0)));
        let up = combo_pass(&mut st, &mut text, Some(Ev::Up(30.0, 76.0)));
        assert!(!up.finished && !up.changed);
        assert_eq!(text, "");
        assert!(st.combo_open.is_some());
        assert!(st.combo_press.is_none());
    }

    #[test]
    fn combo_escape_cancels_press_and_later_release() {
        let (mut st, mut text) = (GuiState::default(), String::new());
        open_combo(&mut st, &mut text);
        combo_pass(&mut st, &mut text, Some(Ev::Down(30.0, 50.0)));
        combo_pass(&mut st, &mut text, Some(Ev::Key(Key::Escape, Mods::default())));
        assert!(st.combo_open.is_none());
        assert!(st.combo_press.is_none());
        let up = combo_pass(&mut st, &mut text, Some(Ev::Up(30.0, 50.0)));
        assert!(!up.finished && !up.changed);
        assert_eq!(text, "");
    }

    const MOVED: f64 = 26.0;

    /// The combo in a layer moved down by a row, its list opened by the arrow where the layer shows it. The list is drawn over
    /// everything and no layer moves it: its rows are at 46..72 and 72..98 of the window.
    fn open_combo_in_a_moved_layer() -> (GuiState, String) {
        let (mut st, mut text) = (GuiState::default(), String::new());
        combo_pass_in(Some(MOVED), &mut st, &mut text, Some(Ev::Down(195.0, 25.0 + MOVED)));
        combo_pass_in(Some(MOVED), &mut st, &mut text, Some(Ev::Up(195.0, 25.0 + MOVED)));
        assert!(st.combo_open.is_some());
        (st, text)
    }

    #[test]
    fn a_combo_in_a_moved_layer_takes_the_row_under_the_pointer() {
        for (y, row) in [(50.0, "Alpha"), (85.0, "Beta")] {
            let (mut st, mut text) = open_combo_in_a_moved_layer();
            combo_pass_in(Some(MOVED), &mut st, &mut text, Some(Ev::Down(30.0, y)));
            let up = combo_pass_in(Some(MOVED), &mut st, &mut text, Some(Ev::Up(30.0, y)));
            assert_eq!(text, row, "pressed and released at y = {y}");
            assert!(up.finished && up.changed);
            assert!(st.combo_open.is_none());
        }
    }

    #[test]
    fn a_combo_in_a_moved_layer_that_lost_the_focus_keeps_its_list_only_under_the_pointer() {
        for (y, stays) in [(50.0, true), (110.0, false)] {
            let (mut st, mut text) = open_combo_in_a_moved_layer();
            combo_pass_in(Some(MOVED), &mut st, &mut text, Some(Ev::Move(30.0, y)));
            assert!(st.combo_open.is_some(), "y = {y}: the combo has the focus");
            st.focus = None;
            combo_pass_in(Some(MOVED), &mut st, &mut text, None);
            assert_eq!(st.combo_open.is_some(), stays, "the pointer is at y = {y}, the list at 45..99");
        }
    }

    /// A pass of a window with a question over it, as the settings window draws one: the page with its combo is blocked, then the
    /// question's button, which lies where the combo's list was, is not. Returns (the page took the event, the button was clicked).
    fn pass_under_a_question(st: &mut GuiState, text: &mut String, ev: Option<Ev>) -> (bool, bool) {
        const THEME: &str = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let env = |k: &str| std::env::var(k).ok();
        let session = crate::data::sessionconfig::SessionConfig::read(&env);
        let mut ui = Ui::load(&env, THEME, &session).expect("ui");
        let pal = Pal::from_theme(THEME);
        let mut pm = Pixmap::new(240, 140).expect("pixmap");
        let mut g = Gui::new(&mut ui, &mut pm, st, &pal, Pass { dpr: 1.0, ev, mods: Mods::default(), paint: true });
        g.blocked = true;
        g.combo("choice", Rect::new(10.0, 10.0, 200.0, 34.0), text, &["Alpha".into(), "Beta".into()], true);
        let taken = g.consumed_already();
        g.blocked = false;
        g.draw_popups();
        let clicked = g.button("question", Rect::new(20.0, 50.0, 100.0, 30.0), None, "Apply", true);
        g.finish();
        (taken, clicked)
    }

    #[test]
    fn a_question_over_the_window_gets_the_first_escape_not_the_combo_under_it() {
        let (mut st, mut text) = (GuiState::default(), String::new());
        open_combo(&mut st, &mut text);
        let (taken, _) = pass_under_a_question(&mut st, &mut text, Some(Ev::Key(Key::Escape, Mods::default())));
        assert!(!taken, "the blocked combo took the key of the question");
        assert!(st.combo_open.is_none());
    }

    #[test]
    fn a_question_over_the_window_closes_the_list_that_lay_over_its_button() {
        let (mut st, mut text) = (GuiState::default(), String::new());
        open_combo(&mut st, &mut text);
        pass_under_a_question(&mut st, &mut text, None);
        assert!(st.combo_open.is_none(), "a blocked combo has no open list");
        pass_under_a_question(&mut st, &mut text, Some(Ev::Down(30.0, 60.0)));
        let (_, clicked) = pass_under_a_question(&mut st, &mut text, Some(Ev::Up(30.0, 60.0)));
        assert!(clicked, "the button under the place of the list does not answer");
        assert_eq!(text, "", "no row was chosen");
    }

    /// What a spin box of `value` reports after the focus came and went, with `typed` in between; `left_with` is the value it is drawn
    /// with when the focus leaves.
    fn spin_visit(value: i32, typed: Option<&str>, left_with: i32, fmt: fn(i32) -> String) -> Option<i32> {
        const THEME: &str = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let env = |k: &str| std::env::var(k).ok();
        let session = crate::data::sessionconfig::SessionConfig::read(&env);
        let mut ui = Ui::load(&env, THEME, &session).expect("ui");
        let pal = Pal::from_theme(THEME);
        let mut st = GuiState::default();
        let mut pass = |st: &mut GuiState, value: i32, ev: Option<Ev>| {
            let mut pm = Pixmap::new(240, 60).expect("pixmap");
            let mut g = Gui::new(&mut ui, &mut pm, st, &pal, Pass { dpr: 1.0, ev, mods: Mods::default(), paint: true });
            let new = g.spin("n", Rect::new(10.0, 10.0, 200.0, 34.0), value, 0, 40, 1, &fmt, true);
            g.finish();
            new
        };
        st.focus = Some(crate::settingswin::kit::id_of("n"));
        assert_eq!(pass(&mut st, value, None), None);
        if let Some(t) = typed {
            assert_eq!(pass(&mut st, value, Some(Ev::Text(t.to_string()))), None, "a number is reported when its editing ends");
        }
        st.focus = None;
        pass(&mut st, left_with, None)
    }

    #[test]
    fn a_spin_box_that_only_had_the_focus_reports_nothing() {
        // a text that begins with another number than the value
        let fmt = |v: i32| format!("{} of 41: {v}", v + 1);
        assert_eq!(spin_visit(7, None, 7, fmt), None, "the box read its own text as if it had been typed");
        assert_eq!(spin_visit(7, Some("12"), 7, fmt), Some(12), "a typed number is reported when the focus leaves");
    }

    #[test]
    fn a_spin_box_that_only_had_the_focus_does_not_undo_a_change_from_elsewhere() {
        assert_eq!(spin_visit(7, None, 9, |v| format!("{v} px")), None, "the box wrote back the value it had when the focus came");
    }
}
