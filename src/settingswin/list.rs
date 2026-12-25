//! The reorderable list of the Icons page (`ListView` of `QQC2.ItemDelegate`s with `Kirigami.ListItemDragHandle`, SkyPanelIconsPage.qml
//! 160-241): a drag handle, a show/hide box and two text lines per row; fixed rows have a dimmed handle and cannot be dragged and no drag
//! crosses them; the list scrolls.

use super::geom::Rect;
use super::input::{Ev, Key};
use super::kit::{Align, Gui, T, id_of, with_alpha};

/// Row height: `Kirigami.Units.gridUnit * 2.6` (QML:171), gridUnit = 18.
pub const ROW_H: f64 = 46.8;
const HANDLE_W: f64 = 30.0;
const BOX_W: f64 = 28.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub key: String,
    pub label: String,
    pub detail: String,
    pub vis: bool,
    pub fixed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListOut {
    Select(String),
    /// the show/hide box: (key, new value)
    Visible(String, bool),
    /// dropped: row index `from` of the given rows ends at `to`
    Moved { from: usize, to: usize },
}

#[derive(Clone, Debug)]
struct Drag {
    /// index in the given rows where the drag started
    from: usize,
    /// display order: indices into the given rows
    order: Vec<usize>,
}

#[derive(Default)]
pub struct ListState {
    drag: Option<Drag>,
    /// a press on a row body that may become a click
    press: Option<usize>,
}

impl ListState {
    fn cancel_gesture(&mut self) {
        self.drag = None;
        self.press = None;
    }
}

/// `crossesFixed(from, to)` (QML:149): does a move from `from` to `to` pass a fixed row (the target row included)?
pub fn crosses_fixed(fixed: &[bool], from: usize, to: usize) -> bool {
    if from == to {
        return false;
    }
    let step: isize = if to > from { 1 } else { -1 };
    let mut i = from as isize + step;
    while i >= 0 && (i as usize) < fixed.len() {
        if fixed[i as usize] {
            return true;
        }
        if i as usize == to {
            break;
        }
        i += step;
    }
    false
}

impl Gui<'_> {
    /// Scrolls the list `name` to its end at the next pass (a new row was added: `positionViewAtEnd`).
    pub fn scroll_list_to_end(&mut self, name: &str) {
        self.st.scroll.insert(id_of(name) ^ 0x11, f64::MAX);
    }

    /// Move only as far as needed to show a whole row in the list viewport.
    pub fn row_list_show(&mut self, name: &str, r: Rect, index: usize, count: usize) {
        if index >= count {
            return;
        }
        let id = id_of(name) ^ 0x11;
        let limit = (ROW_H * count as f64 - r.h).max(0.0);
        let off = self.st.scroll.get(&id).copied().unwrap_or(0.0).clamp(0.0, limit);
        let top = index as f64 * ROW_H;
        let shown = if top < off { top } else if top + ROW_H > off + r.h { top + ROW_H - r.h } else { off };
        self.st.scroll.insert(id, shown.clamp(0.0, limit));
    }

    /// The list. `selected` is the key of the selected row. Returns what the user did in this pass.
    pub fn row_list(&mut self, name: &str, r: Rect, rows: &[Row], selected: &str) -> Vec<ListOut> {
        let id = self.id(name);
        self.focusable(id, true);
        let mut outs = Vec::new();
        let off = self.scroll_offset(id ^ 0x11, r, ROW_H * rows.len() as f64);
        let hit_list = self.hit(r);
        let pointer = self.st.pointer;
        // the rows were changed under a held handle (one removed, the file read again): the order it was dragging is of other rows
        if self.st.list.drag.as_ref().is_some_and(|d| d.order.len() != rows.len()) {
            self.st.list.drag = None;
        }
        let row_at = |y: f64| -> Option<usize> {
            let i = ((y - r.y + off) / ROW_H).floor();
            (i >= 0.0 && (i as usize) < rows.len()).then_some(i as usize)
        };
        match self.ev.clone() {
            Some(Ev::Down(x, y)) if hit_list => {
                self.consume();
                self.st.focus = Some(id);
                if let Some(i) = row_at(y) {
                    let in_handle = x < r.x + HANDLE_W;
                    let in_box = !in_handle && x < r.x + HANDLE_W + BOX_W;
                    if in_handle && !rows[i].fixed {
                        self.st.list.drag = Some(Drag { from: i, order: (0..rows.len()).collect() });
                        self.st.active = Some(id);
                    } else if !in_handle && !in_box {
                        self.st.list.press = Some(i);
                        self.st.active = Some(id);
                    }
                }
            }
            Some(Ev::Move(_, y)) if self.st.active == Some(id) && self.st.down && self.st.list.drag.is_some() => {
                self.consume();
                if let Some(target) = row_at_clamped(y, r, off, rows.len())
                    && let Some(d) = self.st.list.drag.as_mut()
                {
                    // the position of the dragged row in the display order moves one row at a time towards the target (onMoveRequested)
                    let mut cur = d.order.iter().position(|&i| i == d.from).unwrap_or(0);
                    while cur != target {
                        let next = if target > cur { cur + 1 } else { cur - 1 };
                        let f: Vec<bool> = d.order.iter().map(|&i| rows[i].fixed).collect();
                        if f[next] || crosses_fixed(&f, cur, next) {
                            break;
                        }
                        d.order.swap(cur, next);
                        cur = next;
                    }
                }
            }
            Some(Ev::Up(..)) if self.st.active == Some(id) => {
                self.consume();
                if let Some(d) = self.st.list.drag.take() {
                    let to = d.order.iter().position(|&i| i == d.from).unwrap_or(d.from);
                    if to != d.from {
                        outs.push(ListOut::Moved { from: d.from, to });
                    }
                } else if let Some(p) = self.st.list.press.take()
                    && hit_list
                    && row_at(pointer.1) == Some(p)
                {
                    outs.push(ListOut::Select(rows[p].key.clone()));
                }
            }
            Some(Ev::Leave) => self.st.list.cancel_gesture(),
            Some(Ev::Key(k, mods)) if self.focused(id) => {
                let at = rows.iter().position(|row| row.key == selected);
                match (k, at) {
                    (Key::Up | Key::Down, Some(i)) if mods.alt => {
                        let to = if k == Key::Up { i.checked_sub(1) } else { (i + 1 < rows.len()).then_some(i + 1) };
                        let f: Vec<bool> = rows.iter().map(|x| x.fixed).collect();
                        if let Some(to) = to
                            && !rows[i].fixed
                            && !crosses_fixed(&f, i, to)
                        {
                            outs.push(ListOut::Moved { from: i, to });
                        }
                        self.consume();
                    }
                    (Key::Up, Some(i)) if i > 0 => {
                        outs.push(ListOut::Select(rows[i - 1].key.clone()));
                        self.consume();
                    }
                    (Key::Down, Some(i)) if i + 1 < rows.len() => {
                        outs.push(ListOut::Select(rows[i + 1].key.clone()));
                        self.consume();
                    }
                    (Key::Up | Key::Down, None) if !rows.is_empty() => {
                        outs.push(ListOut::Select(rows[if k == Key::Up { rows.len() - 1 } else { 0 }].key.clone()));
                        self.consume();
                    }
                    (Key::Space, Some(i)) if !rows[i].fixed => {
                        outs.push(ListOut::Visible(rows[i].key.clone(), !rows[i].vis));
                        self.consume();
                    }
                    _ => {}
                }
            }
            _ => {}
        }

        // a row chosen or moved with the keys is brought into the view
        let by_key = match outs.last() {
            Some(ListOut::Select(key)) => rows.iter().position(|row| row.key == *key),
            Some(ListOut::Moved { to, .. }) => Some(*to),
            _ => None,
        };
        if matches!(self.ev, Some(Ev::Key(..)))
            && let Some(i) = by_key
        {
            let top = i as f64 * ROW_H;
            let shown = off.min(top).max(top + ROW_H - r.h);
            self.st.scroll.insert(id ^ 0x11, shown);
        }

        // the show/hide boxes are widgets of their own (a click on one does not select the row)
        let order: Vec<usize> = self.st.list.drag.as_ref().map_or_else(|| (0..rows.len()).collect(), |d| d.order.clone());
        let box_rows: Vec<(usize, Rect)> = order.iter().enumerate().map(|(pos, &i)| (i, Rect::new(r.x + HANDLE_W, r.y + pos as f64 * ROW_H - off, BOX_W, ROW_H))).collect();
        let focused = self.focused(id);
        let dragging = self.st.list.drag.is_some();
        self.clipped(r, |g| {
            for (pos, &i) in order.iter().enumerate() {
                let row = &rows[i];
                let y = r.y + pos as f64 * ROW_H - off;
                if y + ROW_H < r.y || y > r.bottom() {
                    continue;
                }
                let rr = Rect::new(r.x, y, r.w, ROW_H);
                // the marks of a row (chosen, hovered, dragged) are plates inset from the row with the side bar's 5 px radius
                let plate = Rect::new(r.x + 4.0, y + 2.0, r.w - 8.0, ROW_H - 4.0);
                let is_sel = row.key == selected;
                let hover = hit_list && rr.contains(g.st.pointer) && !dragging;
                if g.paint {
                    if is_sel {
                        g.fill(plate, 5.0, with_alpha(g.pal.accent, if focused { 0.55 } else { 0.4 }));
                    } else if hover {
                        let alpha = if g.st.list.press == Some(i) { 0.3 } else { 0.15 };
                        g.fill(plate, 5.0, with_alpha(g.pal.accent, alpha));
                    }
                    if dragging && g.st.list.drag.as_ref().is_some_and(|d| d.from == i) {
                        g.fill(plate, 5.0, with_alpha(g.pal.accent, 0.3));
                    }
                    g.fill(Rect::new(r.x, y + ROW_H - 1.0, r.w, 1.0), 0.0, with_alpha(g.pal.border, 0.5));
                    // the drag handle: three bars (dimmed on a fixed row)
                    let o = if row.fixed { 0.25 } else { 0.8 };
                    for k in 0..3 {
                        g.fill(Rect::new(r.x + 9.0, y + ROW_H / 2.0 - 6.0 + k as f64 * 5.0, 12.0, 2.0), 1.0, with_alpha(g.pal.fg, o));
                    }
                    let tx = r.x + HANDLE_W + BOX_W + 6.0;
                    let dim = if row.vis { 1.0 } else { 0.45 };
                    let tw = (r.right() - tx - 8.0).max(0.0);
                    if row.detail.is_empty() {
                        g.text_in(Rect::new(tx, y, tw, ROW_H), &row.label, T::NORMAL.dim(dim), Align::Left);
                    } else {
                        let h1 = g.text_h(T::NORMAL);
                        let h2 = g.text_h(T::SMALL);
                        let top = y + ((ROW_H - h1 - h2) / 2.0).trunc();
                        g.text_in(Rect::new(tx, top, tw, h1), &row.label, T::NORMAL.dim(dim), Align::Left);
                        g.text_in(Rect::new(tx, top + h1, tw, h2), &row.detail, T::SMALL.dim(dim), Align::Left);
                    }
                }
            }
            // check boxes last: they are real widgets (hit tests, focus order)
            for (i, br) in box_rows {
                let row = &rows[i];
                if br.bottom() < r.y || br.y > r.bottom() {
                    continue;
                }
                let area = Rect::new(br.x + 3.0, br.y, 22.0, br.h);
                if let Some(v) = g.checkbox(&format!("{name}.vis.{}", row.key), area, row.vis, !row.fixed) {
                    outs.push(ListOut::Visible(row.key.clone(), v));
                }
            }
        });
        outs
    }
}

fn row_at_clamped(y: f64, r: Rect, off: f64, n: usize) -> Option<usize> {
    if n == 0 {
        return None;
    }
    let i = ((y - r.y + off) / ROW_H).floor();
    Some(i.clamp(0.0, (n - 1) as f64) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_move_across_a_fixed_row_is_refused() {
        // rows: a, FIXED, b, c
        let f = [false, true, false, false];
        assert!(crosses_fixed(&f, 0, 2));
        assert!(crosses_fixed(&f, 3, 1));
        assert!(!crosses_fixed(&f, 2, 3));
        assert!(!crosses_fixed(&f, 3, 2));
        assert!(!crosses_fixed(&f, 2, 2));
    }

    #[test]
    fn the_target_row_counts() {
        let f = [false, false, true];
        assert!(crosses_fixed(&f, 0, 2));
        assert!(!crosses_fixed(&f, 0, 1));
    }

    #[test]
    fn cancelled_gesture_discards_drag_and_press() {
        let mut state = ListState {
            drag: Some(Drag { from: 0, order: vec![1, 0] }),
            press: Some(0),
        };
        state.cancel_gesture();
        assert!(state.drag.is_none());
        assert!(state.press.is_none());
    }
}
