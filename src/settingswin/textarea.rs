//! The multi-line text area of the window kit (written by task K3): the part of GTK 3's `GtkTextView` in a `GtkScrolledWindow` that
//! light-year's Notes field uses (wrap mode WORD_CHAR, margins 8 / 8 / 6 / 6). Lines wrap at words through `Ui::wrap`; a word wider
//! than the line breaks between characters. Enter inserts a newline; Up / Down move by visual line and keep the column they started
//! from; Up on the first line goes to the start of its paragraph and Down on the last to its end (GTK 3 [from memory]); Home / End go
//! to the ends of the visual line, Ctrl+Home / Ctrl+End to the ends of the text; Left / Right / Backspace / Delete / Ctrl+A are the
//! one-line field's (`TextEdit::key`). A press places the cursor (Shift extends the selection), a drag selects, the view follows the
//! cursor; the wheel and the scrollbar scroll it. Tab is not taken (it moves the focus).
//!
//! The cursor and the selection are a [`TextEdit`] in `GuiState::edits` under `Gui::id(id)`; the vertical offset and the column of
//! Up / Down are in `GuiState::scroll`. The editing functions [`insert_text`], [`delete_range`], [`selected_text`] are the ones the
//! clipboard calls; Ctrl+C / Ctrl+X / Ctrl+V are `TextEdit::clip_key`'s (K4), and a paste arrives as `Ev::Text` with its newlines.
//! Not translated: double / triple click (the kit's events carry no click count), dragging the selection,
//! undo, the autoscroll timer of a drag held outside the view (the view follows each move instead), the I-beam pointer.

use super::fields::{FieldLook, FieldOut, field_text_style};
use super::geom::Rect;
use super::input::{Ev, Key, Mods};
use super::kit::{Gui, Id, Pal, T, with_alpha};
use super::scrollbar::{ScrollLook, max_offset};
use super::textedit::TextEdit;

/// How a text area is painted: the field (background, edge, caret), the text margins inside the edge, the scrollbar.
#[derive(Clone, Copy, Debug)]
pub struct AreaLook {
    pub field: FieldLook,
    /// `GtkTextView` left / right / top / bottom margins, px inside the 1 px edge
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
    pub bar: ScrollLook,
}

impl AreaLook {
    /// light-year's Notes margins (8 / 8 / 6 / 6) on `field`, with the Sky scrollbar.
    pub fn new(field: FieldLook, pal: &Pal) -> AreaLook {
        AreaLook { field, left: 8.0, right: 8.0, top: 6.0, bottom: 6.0, bar: ScrollLook::sky(pal) }
    }
}

/// One visual line: the characters `start..end` of the text (no newline). `soft` = the paragraph goes on on the next line (a wrap),
/// so the position `end` belongs to the next line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Line {
    start: usize,
    end: usize,
    soft: bool,
}

impl Line {
    /// The characters of this line inside the selection `a..b` (`a < b`); `None` when the selection has no place of this line. The
    /// places of a line are those [`line_of`] gives it: `end` is one of them (the newline) only when the line is not `soft`.
    fn selected(self, a: usize, b: usize) -> Option<(usize, usize)> {
        let begins_here_or_above = if self.soft { a < self.end } else { a <= self.end };
        (begins_here_or_above && b > self.start).then(|| (a.max(self.start), b.min(self.end)))
    }
}

/// Text measuring, the `Gui`'s in the widget and a fixed-width one in the tests.
trait Measure {
    fn wrap(&mut self, paragraph: &str, max: f64) -> Vec<String>;
    fn width(&mut self, s: &str) -> f64;
}

struct GuiMeasure<'g, 'a> {
    g: &'g mut Gui<'a>,
    t: T,
}

impl Measure for GuiMeasure<'_, '_> {
    fn wrap(&mut self, paragraph: &str, max: f64) -> Vec<String> {
        self.g.wrap(paragraph, self.t, max)
    }

    fn width(&mut self, s: &str) -> f64 {
        self.g.text_w(s, self.t)
    }
}

fn byte_of(s: &str, chars: usize) -> usize {
    s.char_indices().nth(chars).map_or(s.len(), |(i, _)| i)
}

fn seg(chars: &[char], a: usize, b: usize) -> String {
    chars[a.min(chars.len())..b.min(chars.len())].iter().collect()
}

/// Where each wrapped line starts in the paragraph: the line's text is found again after the blanks the wrap dropped. The first line
/// starts at 0 (leading blanks stay on it).
fn map_starts(par: &[char], wrapped: &[String]) -> Vec<usize> {
    let mut starts = vec![0];
    let mut pos = 0;
    for (i, l) in wrapped.iter().enumerate() {
        let core: Vec<char> = l.trim().chars().collect();
        if core.is_empty() {
            continue;
        }
        while pos < par.len() && par[pos].is_whitespace() && par.get(pos..pos + core.len()) != Some(core.as_slice()) {
            pos += 1;
        }
        if i > 0 && pos < par.len() && starts.last().is_some_and(|s| *s < pos) {
            starts.push(pos);
        }
        pos = (pos + core.len()).min(par.len());
    }
    starts
}

/// Lays `text` out in lines at most `max` px wide (WORD_CHAR: at words, a too wide word between characters).
fn layout(text: &str, max: f64, m: &mut dyn Measure) -> Vec<Line> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut p0 = 0;
    loop {
        let p1 = chars[p0..].iter().position(|c| *c == '\n').map_or(chars.len(), |i| p0 + i);
        let par = &chars[p0..p1];
        if par.is_empty() {
            out.push(Line { start: p0, end: p0, soft: false });
        } else {
            let wrapped = m.wrap(&seg(par, 0, par.len()), max);
            let starts = map_starts(par, &wrapped);
            for (i, &a) in starts.iter().enumerate() {
                let b = starts.get(i + 1).copied().unwrap_or(par.len());
                split_wide(par, a, b, max, m, &mut |s, e| out.push(Line { start: p0 + s, end: p0 + e, soft: true }));
            }
            if let Some(last) = out.last_mut() {
                last.soft = false;
            }
        }
        if p1 >= chars.len() {
            break;
        }
        p0 = p1 + 1;
    }
    out
}

/// The line `a..b` of `par` as it is when it fits (its trailing blanks hang), else cut between characters, greedily.
fn split_wide(par: &[char], a: usize, b: usize, max: f64, m: &mut dyn Measure, push: &mut dyn FnMut(usize, usize)) {
    let fits = |m: &mut dyn Measure, s: usize, e: usize| m.width(seg(par, s, e).trim_end()) <= max;
    if fits(m, a, b) {
        push(a, b);
        return;
    }
    let mut s = a;
    while s < b {
        let mut e = s + 1;
        while e < b && fits(m, s, e + 1) {
            e += 1;
        }
        push(s, e);
        s = e;
    }
}

/// The visual line of the cursor position `c`.
fn line_of(lines: &[Line], c: usize) -> usize {
    lines.iter().rposition(|l| l.start <= c).unwrap_or(0)
}

fn line_at(lines: &[Line], i: usize) -> Line {
    lines.get(i).copied().unwrap_or(Line { start: 0, end: 0, soft: false })
}

/// The cursor offset in line `l` nearest to `x` (a wrapped line's last place is the next line's first, so it stops before it).
fn index_in_line(chars: &[char], l: Line, x: f64, m: &mut dyn Measure) -> usize {
    let n = l.end - l.start;
    let mut prev = 0.0;
    let mut idx = n;
    for i in 1..=n {
        let w = m.width(&seg(chars, l.start, l.start + i));
        if x < (prev + w) / 2.0 {
            idx = i - 1;
            break;
        }
        prev = w;
    }
    if l.soft && idx == n && n > 0 { idx - 1 } else { idx }
}

fn caret_x(lines: &[Line], chars: &[char], c: usize, m: &mut dyn Measure) -> f64 {
    let l = line_at(lines, line_of(lines, c));
    m.width(&seg(chars, l.start, c))
}

/// The cursor position at `(x, y)` relative to the first line's top-left; lines are `lh` tall.
fn index_at_point(lines: &[Line], chars: &[char], x: f64, y: f64, lh: f64, m: &mut dyn Measure) -> usize {
    let i = (y / lh).floor().clamp(0.0, (lines.len().max(1) - 1) as f64) as usize;
    let l = line_at(lines, i);
    l.start + index_in_line(chars, l, x, m)
}

/// Up (`dir` -1) / Down (+1) from `c` to the column `goal`; past the first / last line: the start / end of the paragraph.
fn vertical(lines: &[Line], chars: &[char], c: usize, dir: i64, goal: f64, m: &mut dyn Measure) -> usize {
    let li = line_of(lines, c) as i64 + dir;
    if li < 0 {
        return chars[..c].iter().rposition(|ch| *ch == '\n').map_or(0, |i| i + 1);
    }
    match lines.get(li as usize) {
        Some(l) => l.start + index_in_line(chars, *l, goal, m),
        None => chars[c..].iter().position(|ch| *ch == '\n').map_or(chars.len(), |i| c + i),
    }
}

/// Text typed or pasted into the area at the cursor: it replaces the selection; `\r\n` and `\r` become `\n`, other control
/// characters are dropped. Returns whether the text changed.
pub fn insert_text(te: &mut TextEdit, s: &mut String, text: &str) -> bool {
    let clean: String = text.replace("\r\n", "\n").replace('\r', "\n").chars().filter(|c| *c == '\n' || !c.is_control()).collect();
    if clean.is_empty() {
        return false;
    }
    let (a, b) = te.range();
    delete_range(te, s, a, b);
    let at = byte_of(s, te.cursor);
    s.insert_str(at, &clean);
    te.cursor += clean.chars().count();
    te.anchor = te.cursor;
    true
}

/// Deletes the characters `from..to` (in characters, either order) and puts the cursor at the first, nothing selected. Returns
/// whether the text changed.
pub fn delete_range(te: &mut TextEdit, s: &mut String, from: usize, to: usize) -> bool {
    let n = s.chars().count();
    let (a, b) = (from.min(to).min(n), from.max(to).min(n));
    te.cursor = a;
    te.anchor = a;
    if a == b {
        return false;
    }
    let (ba, bb) = (byte_of(s, a), byte_of(s, b));
    s.replace_range(ba..bb, "");
    true
}

/// The selected text; `None` when nothing is selected.
pub fn selected_text(te: &TextEdit, s: &str) -> Option<String> {
    let (a, b) = te.range();
    (a != b).then(|| s.chars().skip(a).take(b - a).collect())
}

/// A key on the area: `(text changed, key taken, the column to keep for the next Up / Down)`.
fn area_key(te: &mut TextEdit, s: &mut String, lines: &[Line], key: Key, mods: Mods, goal: Option<f64>, m: &mut dyn Measure) -> (bool, bool, Option<f64>) {
    let chars: Vec<char> = s.chars().collect();
    let shift = mods.shift;
    let place = |te: &mut TextEdit, pos: usize| {
        te.cursor = pos;
        if !shift {
            te.anchor = pos;
        }
    };
    match key {
        Key::Up | Key::Down if !mods.ctrl => {
            let g = goal.unwrap_or_else(|| caret_x(lines, &chars, te.cursor, m));
            let to = vertical(lines, &chars, te.cursor, if key == Key::Up { -1 } else { 1 }, g, m);
            place(te, to);
            (false, true, Some(g))
        }
        Key::Home => {
            let to = if mods.ctrl { 0 } else { line_at(lines, line_of(lines, te.cursor)).start };
            place(te, to);
            (false, true, None)
        }
        Key::End => {
            let l = line_at(lines, line_of(lines, te.cursor));
            let to = if mods.ctrl {
                chars.len()
            } else if l.soft && l.end > l.start {
                l.end - 1
            } else {
                l.end
            };
            place(te, to);
            (false, true, None)
        }
        Key::Enter => (insert_text(te, s, "\n"), true, None),
        _ => {
            let (changed, took) = te.key(s, key, mods);
            (changed, took, None)
        }
    }
}

/// The keys of the area's offset and Up / Down column in `GuiState::scroll`, and of its scrollbar.
fn off_id(id: Id) -> Id {
    id ^ 0x000a_7e01
}

fn goal_id(id: Id) -> Id {
    id ^ 0x000a_7e02
}

fn bar_id(id: Id) -> Id {
    id ^ 0x000a_7e03
}

impl Gui<'_> {
    /// A multi-line text area in `r` (the edge included) editing the caller's `text`. Focus by a press or Tab; `FieldOut::changed` =
    /// typed / deleted, `finished` = the focus left (Enter is a newline, not an end), `gained` = the focus came (the cursor stays
    /// where it was, as in GTK; it starts at 0). The selection is `self.st.edits[&self.id(id)].te`.
    pub fn text_area(&mut self, id: &str, r: Rect, text: &mut String, enabled: bool, look: &AreaLook) -> FieldOut {
        let id = self.id(id);
        self.focusable(id, enabled);
        let mut es = self.st.edits.remove(&id).unwrap_or_default();
        es.te.clamp(text);
        let t = field_text_style(&look.field, enabled);
        let view = r.inset(1.0);
        let lh = self.text_h(t).max(1.0);
        let wrap_w = (view.w - look.left - look.right).max(1.0);
        let content = |n: usize| look.top + n as f64 * lh + look.bottom;
        let mut lines = layout(text, wrap_w, &mut GuiMeasure { g: self, t });
        let track = look.bar.track(view);
        let mut off = self.st.scroll.get(&off_id(id)).copied().unwrap_or(0.0);
        off = self.scrollbar_input(bar_id(id), track, content(lines.len()), view.h, off, &look.bar);
        off = self.wheel_scroll(view, content(lines.len()), off);
        let hit = enabled && self.hit(view);
        let mut goal = self.st.scroll.get(&goal_id(id)).copied();
        let mut out = FieldOut::default();
        let mut follow = false;
        let (tx, ty) = (view.x + look.left, view.y + look.top - off);
        if !self.consumed_already() {
            let chars: Vec<char> = text.chars().collect();
            match self.ev.clone() {
                Some(Ev::Down(x, y)) if hit => {
                    self.st.active = Some(id);
                    self.st.focus = Some(id);
                    self.consume();
                    let i = index_at_point(&lines, &chars, x - tx, y - ty, lh, &mut GuiMeasure { g: self, t });
                    es.te.cursor = i;
                    if !self.mods.shift {
                        es.te.anchor = i;
                    }
                    (goal, follow) = (None, true);
                }
                Some(Ev::Move(x, y)) if self.st.active == Some(id) && self.st.down => {
                    self.consume();
                    es.te.cursor = index_at_point(&lines, &chars, x - tx, y - ty, lh, &mut GuiMeasure { g: self, t });
                    (goal, follow) = (None, true);
                }
                Some(Ev::Up(..)) if self.st.active == Some(id) => self.consume(),
                Some(Ev::Key(k, mods)) if self.focused(id) && enabled => {
                    if self.st.clipboard
                        && let Some((changed, ask)) = es.te.clip_key(text, k, mods)
                    {
                        // Ctrl+C / Ctrl+X / Ctrl+V: the request for the client; a paste comes back as `Ev::Text` (below), newlines kept
                        out.changed |= changed;
                        if ask.is_some() {
                            self.st.clip = ask;
                        }
                        self.consume();
                        (goal, follow) = (None, true);
                    } else {
                        let (changed, took, g) = area_key(&mut es.te, text, &lines, k, mods, goal, &mut GuiMeasure { g: self, t });
                        out.changed |= changed;
                        if took {
                            self.consume();
                            (goal, follow) = (g, true);
                        }
                    }
                }
                Some(Ev::Text(s)) if self.focused(id) && enabled => {
                    out.changed |= insert_text(&mut es.te, text, &s);
                    self.consume();
                    (goal, follow) = (None, true);
                }
                _ => {}
            }
        }
        let now = self.focused(id);
        out.gained = now && !es.had_focus;
        out.finished = es.had_focus && !now;
        es.had_focus = now;
        es.te.clamp(text);
        if out.changed {
            lines = layout(text, wrap_w, &mut GuiMeasure { g: self, t });
        }
        let total = content(lines.len());
        if follow {
            // the cursor's line into the view; the first and the last line bring their margin with them
            let li = line_of(&lines, es.te.cursor);
            let top = if li == 0 { 0.0 } else { look.top + li as f64 * lh };
            let bottom = if li + 1 == lines.len() { total } else { look.top + (li + 1) as f64 * lh };
            if top < off {
                off = top;
            } else if bottom > off + view.h {
                off = bottom - view.h;
            }
        }
        off = off.clamp(0.0, max_offset(total, view.h));
        self.st.scroll.insert(off_id(id), off);
        match goal {
            Some(g) => self.st.scroll.insert(goal_id(id), g),
            None => self.st.scroll.remove(&goal_id(id)),
        };
        if self.paint {
            self.paint_area(r, view, text, &lines, &es.te, (enabled, hit, now), (tx, view.y + look.top - off, lh, wrap_w), look);
            self.paint_scrollbar(bar_id(id), track, total, view.h, off, &look.bar);
        }
        self.st.edits.insert(id, es);
        out
    }

    /// `state` = (enabled, hovered, focused); `geo` = (text x, first line's top, line height, wrap width).
    #[allow(clippy::too_many_arguments)]
    fn paint_area(&mut self, r: Rect, view: Rect, text: &str, lines: &[Line], te: &TextEdit, state: (bool, bool, bool), geo: (f64, f64, f64, f64), look: &AreaLook) {
        let (enabled, hit, focused) = state;
        let (tx, ty, lh, wrap_w) = geo;
        self.field_frame(r, enabled, hit, focused, &look.field);
        let t = field_text_style(&look.field, enabled);
        let chars: Vec<char> = text.chars().collect();
        let (a, b) = te.range();
        let (accent, caret_c) = (self.pal.accent, look.field.caret);
        let caret_line = line_of(lines, te.cursor);
        self.clipped(view, |g| {
            for (i, l) in lines.iter().enumerate() {
                let y = ty + i as f64 * lh;
                if y + lh < view.y || y > view.bottom() {
                    continue;
                }
                let mut on_text = None;
                if let Some((sa, sb)) = l.selected(a, b).filter(|_| focused && a != b) {
                    let xa = g.text_w(&seg(&chars, l.start, sa), t);
                    // a selection that goes on past the line's end is painted to the wrap width (GTK 3 [from memory])
                    let xb = if b > l.end { wrap_w.max(xa) } else { g.text_w(&seg(&chars, l.start, b), t) };
                    if xb > xa {
                        g.fill(Rect::new(tx + xa, y, xb - xa, lh), 0.0, look.field.selection.map_or(with_alpha(accent, 0.55), |(fill, _)| fill));
                    }
                    on_text = look.field.selection.map(|(_, on)| (sa, sb, on, xa));
                }
                if let Some((sa, sb, on, xa)) = on_text.filter(|(sa, sb, ..)| sb > sa) {
                    let xb = g.text_w(&seg(&chars, l.start, sb), t);
                    g.text(tx, y, &seg(&chars, l.start, sa), t);
                    g.text(tx + xa, y, &seg(&chars, sa, sb), T { colour: Some(on), ..t });
                    g.text(tx + xb, y, &seg(&chars, sb, l.end), t);
                } else {
                    g.text(tx, y, &seg(&chars, l.start, l.end), t);
                }
                if focused && i == caret_line {
                    let x = g.text_w(&seg(&chars, l.start, te.cursor), t);
                    g.fill(Rect::new(tx + x, y, 1.0, lh), 0.0, caret_c);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settingswin::kit::{GuiState, Pass};
    use crate::settingswin::textedit::Clip;
    use crate::wayland::surfaces::Ui;
    use tiny_skia::Pixmap;

    /// 10 px per character; the wrap is greedy at single spaces and drops the space at a break, a long word stays whole.
    struct Mono;

    impl Measure for Mono {
        fn wrap(&mut self, paragraph: &str, max: f64) -> Vec<String> {
            let mut out: Vec<String> = Vec::new();
            let mut cur = String::new();
            for w in paragraph.split(' ').filter(|w| !w.is_empty()) {
                let cand = if cur.is_empty() { w.to_string() } else { format!("{cur} {w}") };
                if cur.is_empty() || self.width(&cand) <= max {
                    cur = cand;
                } else {
                    out.push(std::mem::replace(&mut cur, w.to_string()));
                }
            }
            out.push(cur);
            out
        }

        fn width(&mut self, s: &str) -> f64 {
            10.0 * s.chars().count() as f64
        }
    }

    fn l(start: usize, end: usize, soft: bool) -> Line {
        Line { start, end, soft }
    }

    fn m(shift: bool, ctrl: bool) -> Mods {
        Mods { shift, ctrl, alt: false }
    }

    #[test]
    fn lines_wrap_at_words_and_the_blank_hangs_on_the_upper_line() {
        assert_eq!(layout("aaa bbb ccc", 75.0, &mut Mono), vec![l(0, 8, true), l(8, 11, false)]);
        assert_eq!(map_starts(&"aa  bb".chars().collect::<Vec<_>>(), &["aa".into(), "bb".into()]), vec![0, 4]);
    }

    #[test]
    fn a_word_wider_than_the_line_breaks_between_characters() {
        assert_eq!(layout("abcdefghij", 40.0, &mut Mono), vec![l(0, 4, true), l(4, 8, true), l(8, 10, false)]);
        assert_eq!(layout("ab abcdefgh", 40.0, &mut Mono), vec![l(0, 3, true), l(3, 7, true), l(7, 11, false)]);
    }

    #[test]
    fn newlines_end_paragraphs_and_an_empty_one_is_a_line() {
        let lines = layout("ab\n\ncd\n", 100.0, &mut Mono);
        assert_eq!(lines, vec![l(0, 2, false), l(3, 3, false), l(4, 6, false), l(7, 7, false)]);
        assert_eq!(line_of(&lines, 2), 0);
        assert_eq!(line_of(&lines, 3), 1);
        assert_eq!(line_of(&lines, 7), 3);
        // the place at a wrap belongs to the next line
        let lines = layout("aaa bbb ccc", 75.0, &mut Mono);
        assert_eq!(line_of(&lines, 8), 1);
    }

    #[test]
    fn up_and_down_go_by_visual_line_and_keep_the_column() {
        let mut s = String::from("aaa bbb ccc");
        let lines = layout(&s, 75.0, &mut Mono);
        let mut te = TextEdit { cursor: 10, anchor: 10 };
        let (_, took, goal) = area_key(&mut te, &mut s, &lines, Key::Up, m(false, false), None, &mut Mono);
        assert!(took);
        assert_eq!((te.cursor, goal), (2, Some(20.0)));
        // past the first line: the start of the paragraph
        area_key(&mut te, &mut s, &lines, Key::Up, m(false, false), goal, &mut Mono);
        assert_eq!(te.cursor, 0);
        let mut te = TextEdit { cursor: 2, anchor: 2 };
        area_key(&mut te, &mut s, &lines, Key::Down, m(false, false), None, &mut Mono);
        assert_eq!(te.cursor, 10);
        area_key(&mut te, &mut s, &lines, Key::Down, m(false, false), None, &mut Mono);
        assert_eq!(te.cursor, 11);
        // a long line keeps the column through a short one
        let mut s = String::from("abcdef\nab\nabcdef");
        let lines = layout(&s, 100.0, &mut Mono);
        let mut te = TextEdit { cursor: 5, anchor: 5 };
        let (_, _, goal) = area_key(&mut te, &mut s, &lines, Key::Down, m(false, false), None, &mut Mono);
        assert_eq!(te.cursor, 9);
        area_key(&mut te, &mut s, &lines, Key::Down, m(true, false), goal, &mut Mono);
        assert_eq!((te.cursor, te.anchor), (15, 9));
    }

    #[test]
    fn home_and_end_are_the_visual_line_and_ctrl_the_text() {
        let mut s = String::from("aaa bbb ccc");
        let lines = layout(&s, 75.0, &mut Mono);
        let mut te = TextEdit { cursor: 5, anchor: 5 };
        area_key(&mut te, &mut s, &lines, Key::End, m(false, false), None, &mut Mono);
        assert_eq!(te.cursor, 7);
        area_key(&mut te, &mut s, &lines, Key::Home, m(false, false), None, &mut Mono);
        assert_eq!(te.cursor, 0);
        let mut te = TextEdit { cursor: 9, anchor: 9 };
        area_key(&mut te, &mut s, &lines, Key::Home, m(false, false), None, &mut Mono);
        assert_eq!(te.cursor, 8);
        area_key(&mut te, &mut s, &lines, Key::End, m(true, true), None, &mut Mono);
        assert_eq!((te.cursor, te.anchor), (11, 8));
    }

    #[test]
    fn enter_is_a_newline_and_tab_is_left_to_the_focus_chain() {
        let mut s = String::from("ab");
        let lines = layout(&s, 100.0, &mut Mono);
        let mut te = TextEdit { cursor: 0, anchor: 1 };
        assert_eq!(area_key(&mut te, &mut s, &lines, Key::Enter, m(false, false), None, &mut Mono), (true, true, None));
        assert_eq!((s.as_str(), te.cursor), ("\nb", 1));
        assert_eq!(area_key(&mut te, &mut s, &lines, Key::Tab, m(false, false), None, &mut Mono), (false, false, None));
    }

    #[test]
    fn the_editing_functions_of_the_clipboard() {
        let mut s = String::from("aёb");
        let mut te = TextEdit { cursor: 1, anchor: 3 };
        assert_eq!(selected_text(&te, &s).as_deref(), Some("ёb"));
        assert!(insert_text(&mut te, &mut s, "x\r\ny\rz\t"));
        assert_eq!((s.as_str(), te.cursor), ("ax\ny\nz", 6));
        assert_eq!(selected_text(&te, &s), None);
        assert!(delete_range(&mut te, &mut s, 4, 1));
        assert_eq!((s.as_str(), te.cursor, te.anchor), ("a\nz", 1, 1));
        assert!(!delete_range(&mut te, &mut s, 2, 2));
        assert!(!insert_text(&mut te, &mut s, "\u{7}"));
    }

    #[test]
    fn a_press_places_the_cursor_on_the_visual_line_under_it() {
        let chars: Vec<char> = "aaa bbb ccc".chars().collect();
        let lines = layout("aaa bbb ccc", 75.0, &mut Mono);
        assert_eq!(index_at_point(&lines, &chars, 14.0, 25.0, 20.0, &mut Mono), 9);
        assert_eq!(index_at_point(&lines, &chars, 200.0, 5.0, 20.0, &mut Mono), 7);
        assert_eq!(index_at_point(&lines, &chars, 200.0, 500.0, 20.0, &mut Mono), 11);
        assert_eq!(index_at_point(&lines, &chars, -5.0, -50.0, 20.0, &mut Mono), 0);
    }

    // ---- through `Gui`, on the real text engine -----------------------------------------------------------------------------------

    struct Rig {
        ui: Ui,
        st: GuiState,
        pal: Pal,
    }

    impl Rig {
        fn new() -> Rig {
            let text = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
            let env = |k: &str| std::env::var(k).ok();
            let session = crate::data::sessionconfig::SessionConfig::read(&env);
            Rig { ui: Ui::load(&env, text, &session).expect("ui"), st: GuiState::default(), pal: Pal::from_theme(text) }
        }

        fn pass<R>(&mut self, ev: Option<Ev>, mods: Mods, f: impl FnOnce(&mut Gui) -> R) -> R {
            self.painted(ev, mods, f).0
        }

        /// A pass and the picture it painted.
        fn painted<R>(&mut self, ev: Option<Ev>, mods: Mods, f: impl FnOnce(&mut Gui) -> R) -> (R, Pixmap) {
            let mut pm = Pixmap::new(300, 300).expect("pixmap");
            let mut g = Gui::new(&mut self.ui, &mut pm, &mut self.st, &self.pal, Pass { dpr: 1.0, ev, mods, paint: true });
            let out = f(&mut g);
            g.finish();
            (out, pm)
        }
    }

    const AREA: Rect = Rect { x: 10.0, y: 10.0, w: 200.0, h: 90.0 };

    #[test]
    fn typing_in_the_area_with_enter_and_the_view_follows_the_cursor() {
        let mut rig = Rig::new();
        let look = AreaLook::new(FieldLook::sky(&rig.pal), &rig.pal);
        let mut text = String::from("ab");
        let out = rig.pass(Some(Ev::Down(150.0, 20.0)), Mods::default(), |g| g.text_area("n", AREA, &mut text, true, &look));
        assert!(out.gained);
        rig.pass(Some(Ev::Up(150.0, 20.0)), Mods::default(), |g| g.text_area("n", AREA, &mut text, true, &look));
        let out = rig.pass(Some(Ev::Key(Key::Enter, Mods::default())), Mods::default(), |g| g.text_area("n", AREA, &mut text, true, &look));
        assert!(out.changed);
        rig.pass(Some(Ev::Text("x".into())), Mods::default(), |g| g.text_area("n", AREA, &mut text, true, &look));
        assert_eq!(text, "ab\nx");
        let off = off_id(id_of_n());
        assert_eq!(rig.st.scroll.get(&off).copied(), Some(0.0));
        for _ in 0..12 {
            rig.pass(Some(Ev::Key(Key::Enter, Mods::default())), Mods::default(), |g| g.text_area("n", AREA, &mut text, true, &look));
        }
        let after = rig.st.scroll.get(&off).copied().unwrap_or(0.0);
        assert!(after > 0.0, "the view follows the cursor down, offset {after}");
        // the wheel up scrolls by the GTK step; Ctrl+End brings the end back
        rig.pass(Some(Ev::Move(50.0, 50.0)), Mods::default(), |g| g.text_area("n", AREA, &mut text, true, &look));
        rig.pass(Some(Ev::Wheel(-1.0)), Mods::default(), |g| g.text_area("n", AREA, &mut text, true, &look));
        let up = rig.st.scroll.get(&off).copied().unwrap_or(0.0);
        assert!((after - up - super::super::scrollbar::wheel_step(AREA.h - 2.0).min(after)).abs() < 1e-6, "{after} -> {up}");
        rig.pass(Some(Ev::Key(Key::End, m(false, true))), Mods::default(), |g| g.text_area("n", AREA, &mut text, true, &look));
        assert_eq!(rig.st.scroll.get(&off).copied(), Some(after));
        // the focus leaving finishes
        rig.st.focus = None;
        let out = rig.pass(None, Mods::default(), |g| g.text_area("n", AREA, &mut text, true, &look));
        assert!(out.finished);
    }

    /// The bytes of the visual line `i` of the area `AREA` (not scrolled) in a picture of 1 px per px, the text's width only.
    fn line_bytes(pm: &Pixmap, look: &AreaLook, lh: f64, i: usize) -> Vec<u8> {
        let view = AREA.inset(1.0);
        let row = |k: usize| (view.y + look.top + k as f64 * lh).ceil() as usize;
        let (x0, x1) = ((view.x + look.left) as usize, (view.right() - look.right) as usize);
        (row(i)..row(i + 1) - 1).flat_map(|y| pm.data()[(y * 300 + x0) * 4..(y * 300 + x1) * 4].to_vec()).collect()
    }

    #[test]
    fn a_selection_from_the_start_of_a_wrapped_line_leaves_the_line_above_unpainted() {
        let mut rig = Rig::new();
        let look = AreaLook::new(FieldLook::sky(&rig.pal), &rig.pal);
        let mut text = String::from("some words of a note that are long enough to be wrapped on three lines or more of the area");
        let (lines, lh) = rig.pass(None, Mods::default(), |g| {
            let t = field_text_style(&look.field, true);
            (layout(&text, AREA.w - 2.0 - look.left - look.right, &mut GuiMeasure { g, t }), g.text_h(t))
        });
        assert!(lines.len() > 2 && lines[0].soft && lines[1].soft, "{lines:?}");
        // a press on the second line, Home, Shift+End: the second line's characters but the last place, which is the third line's
        let y = AREA.y + 1.0 + look.top + lh * 1.5;
        rig.pass(Some(Ev::Down(80.0, y)), Mods::default(), |g| g.text_area("n", AREA, &mut text, true, &look));
        rig.pass(Some(Ev::Up(80.0, y)), Mods::default(), |g| g.text_area("n", AREA, &mut text, true, &look));
        let home = Some(Ev::Key(Key::Home, Mods::default()));
        let (_, bare) = rig.painted(home, Mods::default(), |g| g.text_area("n", AREA, &mut text, true, &look));
        let shift = m(true, false);
        let (_, sel) = rig.painted(Some(Ev::Key(Key::End, shift)), shift, |g| g.text_area("n", AREA, &mut text, true, &look));
        assert_eq!(rig.st.edits[&id_of_n()].te, TextEdit { cursor: lines[1].end - 1, anchor: lines[1].start });
        assert!(line_bytes(&bare, &look, lh, 1) != line_bytes(&sel, &look, lh, 1), "the second line is painted as selected");
        assert!(line_bytes(&bare, &look, lh, 0) == line_bytes(&sel, &look, lh, 0), "the first line, where nothing is selected, is painted as selected");
        // the newline of a line that ends a paragraph is a selected place of that line: its blank end is painted
        let mut text = String::from("ab\ncd");
        let at = |rig: &mut Rig, te: TextEdit, text: &mut String| {
            rig.st.edits.get_mut(&id_of_n()).expect("the area's edit state").te = te;
            rig.painted(None, Mods::default(), |g| g.text_area("n", AREA, text, true, &look)).1
        };
        let bare = at(&mut rig, TextEdit { cursor: 4, anchor: 4 }, &mut text);
        let sel = at(&mut rig, TextEdit { cursor: 4, anchor: 2 }, &mut text);
        assert!(line_bytes(&bare, &look, lh, 0) != line_bytes(&sel, &look, lh, 0), "the selected newline is not painted");
    }

    fn id_of_n() -> Id {
        crate::settingswin::kit::id_of("n")
    }

    #[test]
    fn the_scrollbar_drags_and_a_track_press_warps_the_thumb() {
        let mut rig = Rig::new();
        let look = ScrollLook::sky(&rig.pal);
        let track = look.track(AREA);
        let (content, view) = (400.0, AREA.h);
        let thumb = super::super::scrollbar::thumb_rect(track, content, view, 0.0, look.min_thumb).expect("thumb");
        let cx = track.x + 3.0;
        let off = rig.pass(Some(Ev::Down(cx, thumb.y + 2.0)), Mods::default(), |g| g.scrollbar_input(7, track, content, view, 0.0, &look));
        assert_eq!(off, 0.0);
        let travel = track.h - thumb.h;
        let off = rig.pass(Some(Ev::Move(cx, thumb.y + 2.0 + travel / 2.0)), Mods::default(), |g| g.scrollbar_input(7, track, content, view, off, &look));
        assert!((off - (content - view) / 2.0).abs() < 1e-6, "{off}");
        rig.pass(Some(Ev::Up(cx, 0.0)), Mods::default(), |g| g.scrollbar_input(7, track, content, view, off, &look));
        assert_eq!(rig.st.active, None);
        // a press at the track's bottom puts the thumb at the end
        let off = rig.pass(Some(Ev::Down(cx, track.bottom() - 1.0)), Mods::default(), |g| g.scrollbar_input(7, track, content, view, 0.0, &look));
        assert_eq!(off, content - view);
        // a press beside the bar is not the bar's
        rig.pass(Some(Ev::Up(cx, 0.0)), Mods::default(), |_| ());
        let consumed = rig.pass(Some(Ev::Down(AREA.x + 20.0, 50.0)), Mods::default(), |g| {
            g.scrollbar_input(7, track, content, view, 0.0, &look);
            g.consumed_already()
        });
        assert!(!consumed);
    }

    #[test]
    fn cut_copy_and_paste_in_the_area_and_the_entry() {
        let mut rig = Rig::new();
        let look = AreaLook::new(FieldLook::sky(&rig.pal), &rig.pal);
        let ctrl = m(false, true);
        let mut text = String::from("ab\ncd");
        rig.pass(Some(Ev::Down(150.0, 20.0)), Mods::default(), |g| g.text_area("n", AREA, &mut text, true, &look));
        rig.pass(Some(Ev::Up(150.0, 20.0)), Mods::default(), |g| g.text_area("n", AREA, &mut text, true, &look));
        if let Some(es) = rig.st.edits.get_mut(&id_of_n()) {
            es.te = TextEdit { cursor: 4, anchor: 1 };
        }
        // a client without a clipboard (the panel's menus): the keys are what they were - nothing cut, nothing asked
        let out = rig.pass(Some(Ev::Key(Key::Char('x'), ctrl)), ctrl, |g| g.text_area("n", AREA, &mut text, true, &look));
        assert!(!out.changed);
        assert_eq!((text.as_str(), rig.st.clip.clone()), ("ab\ncd", None));
        rig.st.clipboard = true;
        // copy: the selection is offered, the text stays; the request lives one pass
        let out = rig.pass(Some(Ev::Key(Key::Char('c'), ctrl)), ctrl, |g| g.text_area("n", AREA, &mut text, true, &look));
        assert!(!out.changed);
        assert_eq!(rig.st.clip, Some(Clip::Copy("b\nc".into())));
        rig.pass(None, Mods::default(), |g| g.text_area("n", AREA, &mut text, true, &look));
        assert_eq!(rig.st.clip, None);
        // cut: removed and offered
        rig.pass(Some(Ev::Key(Key::Char('x'), ctrl)), ctrl, |g| g.text_area("n", AREA, &mut text, true, &look));
        assert_eq!((text.as_str(), rig.st.clip.clone()), ("ad", Some(Clip::Copy("b\nc".into()))));
        // nothing selected now: copy offers nothing
        rig.pass(Some(Ev::Key(Key::Char('c'), ctrl)), ctrl, |g| g.text_area("n", AREA, &mut text, true, &look));
        assert_eq!(rig.st.clip, None);
        // paste asks; the text read later is typed at the cursor, replacing the selection, with its newline
        rig.pass(Some(Ev::Key(Key::Char('v'), ctrl)), ctrl, |g| g.text_area("n", AREA, &mut text, true, &look));
        assert_eq!(rig.st.clip, Some(Clip::Paste));
        if let Some(es) = rig.st.edits.get_mut(&id_of_n()) {
            es.te = TextEdit { cursor: 2, anchor: 1 };
        }
        let out = rig.pass(Some(Ev::Text("1\r\n2".into())), Mods::default(), |g| g.text_area("n", AREA, &mut text, true, &look));
        assert!(out.changed);
        assert_eq!(text, "a1\n2");
        // the one-line entry: the same keys, a pasted newline is dropped as in typing
        let r = Rect::new(10.0, 150.0, 200.0, 30.0);
        let fl = FieldLook::sky(&rig.pal);
        let mut one = String::from("Мітинг");
        rig.st.clipboard = false;
        rig.pass(Some(Ev::Down(50.0, 160.0)), Mods::default(), |g| g.entry("t", r, &mut one, "Title", true, &fl));
        rig.pass(Some(Ev::Key(Key::Char('a'), ctrl)), ctrl, |g| g.entry("t", r, &mut one, "Title", true, &fl));
        let out = rig.pass(Some(Ev::Key(Key::Char('x'), ctrl)), ctrl, |g| g.entry("t", r, &mut one, "Title", true, &fl));
        assert!(!out.changed);
        assert_eq!((one.as_str(), rig.st.clip.clone()), ("Мітинг", None));
        rig.st.clipboard = true;
        rig.pass(Some(Ev::Down(50.0, 160.0)), Mods::default(), |g| g.entry("t", r, &mut one, "Title", true, &fl));
        rig.pass(Some(Ev::Key(Key::Char('a'), ctrl)), ctrl, |g| g.entry("t", r, &mut one, "Title", true, &fl));
        let out = rig.pass(Some(Ev::Key(Key::Char('x'), ctrl)), ctrl, |g| g.entry("t", r, &mut one, "Title", true, &fl));
        assert!(out.changed);
        assert_eq!((one.as_str(), rig.st.clip.clone()), ("", Some(Clip::Copy("Мітинг".into()))));
        rig.pass(Some(Ev::Text("x\ny".into())), Mods::default(), |g| g.entry("t", r, &mut one, "Title", true, &fl));
        assert_eq!(one, "xy");
    }

    #[test]
    fn the_entry_paints_with_the_callers_look() {
        let mut rig = Rig::new();
        let look = FieldLook { radius: 8.0, ..FieldLook::sky(&rig.pal) };
        let r = Rect::new(10.0, 10.0, 200.0, 30.0);
        let mut text = String::new();
        rig.pass(Some(Ev::Down(50.0, 20.0)), Mods::default(), |g| g.entry("t", r, &mut text, "Title", true, &look));
        let out = rig.pass(Some(Ev::Text("Мітинг".into())), Mods::default(), |g| g.entry("t", r, &mut text, "Title", true, &look));
        assert!(out.changed);
        let out = rig.pass(Some(Ev::Key(Key::Enter, Mods::default())), Mods::default(), |g| g.entry("t", r, &mut text, "Title", true, &look));
        assert!(out.finished);
        assert_eq!(text, "Мітинг");
    }
}
