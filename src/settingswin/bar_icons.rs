//! The picture of a bar icon on the Icons page: one row with the picture worn now, and the dialog with every choice of the collection
//! (`items::art`) for this item: the drawn icon and the built-in sets, then the person's own, then those that break the rules, with what
//! is wrong with them (owner 26.12).

use std::path::Path;

use tiny_skia::Pixmap;

use super::composite::FIELD_H;
use super::dialogs::DialogOut;
use super::geom::Rect;
use super::kit::{Align, Gui, T};
use super::scrollbar::ScrollLook;
use crate::data::strings::Strings;
use crate::items::art::{self, DRAWN};
use crate::items::live::Live;

/// The swatch in the row.
const SWATCH_W: f64 = 64.0;
const SWATCH_H: f64 = 30.0;
/// A cell of the dialog: the picture on the bar's black, its name under it.
const CELL_W: f64 = 128.0;
const BOX_H: f64 = 62.0;
const CELL_H: f64 = BOX_H + 24.0;
const GAP: f64 = 8.0;
const COLUMNS: usize = 4;
const ROWS_SEEN: usize = 4;
const HEAD_H: f64 = 24.0;
const NOTE_H: f64 = 17.0;

struct Choice {
    id: String,
    name: String,
    picture: Option<Pixmap>,
    own: bool,
}

/// What an item can wear.
pub struct Choices {
    kind: String,
    all: Vec<Choice>,
    /// the person's sets that cannot be worn: `<id>: <what is wrong>`
    refused: Vec<String>,
    /// where the person's own sets for this item lie, as it is written for him
    folder: String,
}

impl Choices {
    /// Reads the collection for an item. `None`: the item has no pictures to choose from.
    pub fn read(dir: Option<&Path>, kind: &str, strings: &Strings) -> Option<Choices> {
        let (kind, dir) = (art::KINDS.into_iter().find(|k| *k == kind)?, dir?);
        let (found, refused): (Vec<_>, Vec<_>) = art::collection(dir, kind, strings.language()).into_iter().partition(|e| e.wrong.is_empty());
        let drawn = Choice { id: DRAWN.into(), name: strings.t("settings.art.drawn").into(), picture: Live::drawn_icon(kind), own: false };
        let all = std::iter::once(drawn).chain(found.into_iter().map(|e| Choice { id: e.id, name: e.name, picture: e.preview, own: e.own })).collect();
        let folder = dir.join(kind);
        let folder = match std::env::var_os("HOME").and_then(|home| folder.strip_prefix(home).ok().map(|rest| format!("~/{}", rest.display()))) {
            Some(short) => short,
            None => folder.display().to_string(),
        };
        let refused = refused.into_iter().map(|e| format!("{}: {}", e.id, e.wrong.join("; "))).collect();
        Some(Choices { kind: kind.into(), all, refused, folder })
    }

    pub fn is_for(&self, kind: &str) -> bool {
        self.kind == kind
    }

    /// The choice `id`; one whose folder is gone is drawn as the panel draws it.
    fn worn(&self, id: &str) -> &Choice {
        self.all.iter().find(|c| c.id == id).unwrap_or(&self.all[0])
    }

    pub(super) fn picture_width(&self, id: &str, h: f64) -> f64 {
        self.worn(id).picture.as_ref().map_or(h, |pm| h * f64::from(pm.width()) / f64::from(pm.height()))
    }

    /// Draw the worn choice at its bar proportions, using the same cache as the details swatch.
    pub(super) fn picture_at(&self, g: &mut Gui, id: &str, h: f64, x: f64, y: f64) -> f64 {
        let choice = self.worn(id);
        let w = self.picture_width(id, h);
        let Some(pm) = choice.picture.as_ref().filter(|_| g.paint) else { return w };
        let key = (format!("bar-icon|{}|{}", self.kind, choice.id), h.round() as u32, g.dpr.to_bits());
        if !g.st.icons.contains_key(&key) {
            let px = |v: f64| ((v * g.dpr).round() as u32).max(1);
            g.st.icons.insert(key.clone(), art::sized(pm, px(w), px(h)));
        }
        if let Some(Some(pm)) = g.st.icons.get(&key).cloned() {
            g.picture(&pm, x, y);
        }
        w
    }
}

impl Gui<'_> {
    /// A picture as it looks on the bar: on black, as large as `r` allows.
    fn bar_picture(&mut self, r: Rect, key: &str, picture: Option<&Pixmap>) {
        self.fill(r, 4.0, [0, 0, 0, 255]);
        self.stroke(r, 4.0, self.pal.border, 1.0);
        let Some(pm) = picture.filter(|_| self.paint) else { return };
        let part = ((r.w - 12.0) / f64::from(pm.width())).min((r.h - 6.0) / f64::from(pm.height()));
        let (w, h) = (f64::from(pm.width()) * part, f64::from(pm.height()) * part);
        let key = (format!("bar-icon|{key}"), h.round() as u32, self.dpr.to_bits());
        if !self.st.icons.contains_key(&key) {
            let px = |v: f64| ((v * self.dpr).round() as u32).max(1);
            self.st.icons.insert(key.clone(), art::sized(pm, px(w), px(h)));
        }
        if let Some(Some(pm)) = self.st.icons.get(&key).cloned() {
            self.picture(&pm, r.x + ((r.w - w) / 2.0).trunc(), r.y + ((r.h - h) / 2.0).trunc());
        }
    }
}

/// The row of the details block at (`x`, `y`); true = «Change…» was pressed.
pub fn row(g: &mut Gui, (x, y): (f64, f64), choices: &Choices, worn: &str, strings: &Strings, enabled: bool) -> bool {
    let choice = choices.worn(worn);
    let r = Rect::new(x, y + ((FIELD_H - SWATCH_H) / 2.0).trunc(), SWATCH_W, SWATCH_H);
    g.bar_picture(r, &format!("{}|{}", choices.kind, choice.id), choice.picture.as_ref());
    g.text_in(Rect::new(r.right() + 8.0, y, 150.0, FIELD_H), &choice.name, T::NORMAL, Align::Left);
    g.button("icons.picture", Rect::new(r.right() + 166.0, y, 100.0, FIELD_H), None, strings.t("settings.menu_icons.change"), enabled)
}

/// One line of the dialog from side to side.
enum Line {
    Head(String),
    Note(String),
    /// choices beside each other, by their numbers
    Cells(Vec<usize>),
}

impl Line {
    fn height(&self) -> f64 {
        match self {
            Line::Head(_) => HEAD_H,
            Line::Note(_) => NOTE_H,
            Line::Cells(_) => CELL_H + GAP,
        }
    }
}

/// The open dialog.
pub struct BarIconDialog {
    /// the item it changes
    pub item: String,
    choices: Choices,
    worn: String,
}

impl BarIconDialog {
    pub fn open(item: &str, choices: Choices, worn: &str) -> BarIconDialog {
        let worn = choices.worn(worn).id.clone();
        BarIconDialog { item: item.to_string(), choices, worn }
    }

    /// What stands in the dialog, from the top: the built-in sets, the person's own, the refused ones.
    fn lines(&self, g: &mut Gui, columns: usize, width: f64, strings: &Strings) -> Vec<Line> {
        let of = |own: bool| self.choices.all.iter().enumerate().filter(|(_, c)| c.own == own).map(|(i, _)| i).collect::<Vec<usize>>();
        let cells = |own: bool| of(own).chunks(columns).map(|row| Line::Cells(row.to_vec())).collect::<Vec<_>>();
        let mut lines = vec![Line::Head(strings.t("settings.art.built_in").into())];
        lines.extend(cells(false));
        lines.push(Line::Head(strings.t("settings.art.own").into()));
        lines.push(Line::Note(self.choices.folder.clone()));
        lines.extend(cells(true));
        if !self.choices.refused.is_empty() {
            lines.push(Line::Head(strings.t("settings.art.refused").into()));
            for text in &self.choices.refused {
                lines.extend(g.wrap(text, T::SMALL, width).into_iter().map(Line::Note));
            }
        }
        lines
    }

    fn cell(&self, g: &mut Gui, choice: &Choice, cell: Rect, region: &Rect) -> bool {
        let (clicked, hit) = g.clickable(g.id(&format!("bar-icons.{}", choice.id)), cell.intersect(region), true);
        let r = Rect::new(cell.x, cell.y, CELL_W, BOX_H);
        g.bar_picture(r, &format!("{}|{}", self.choices.kind, choice.id), choice.picture.as_ref());
        if choice.id == self.worn {
            g.stroke(r, 4.0, g.pal.light, 2.0);
        } else if hit {
            g.stroke(r, 4.0, g.pal.accent, 2.0);
        }
        g.text_in(Rect::new(cell.x, r.bottom() + 2.0, CELL_W, 20.0), &choice.name, T::SMALL, Align::Centre);
        clicked
    }

    /// Is it closed now, and the id that was chosen.
    pub fn frame(&mut self, g: &mut Gui, win: Rect, strings: &Strings) -> (bool, Option<String>) {
        let grid_w = COLUMNS as f64 * (CELL_W + GAP) - GAP;
        // (as many columns as the window has room for)
        let columns = (((grid_w.min(win.w - 32.0 - 12.0) + GAP) / (CELL_W + GAP)) as usize).clamp(1, COLUMNS);
        let lines = self.lines(g, columns, grid_w, strings);
        let content: f64 = lines.iter().map(Line::height).sum();
        let seen = content.min(ROWS_SEEN as f64 * (CELL_H + GAP));
        let f = g.dialog_frame(win, (grid_w + 32.0 + 12.0, seen + 54.0 + 56.0), strings.t("settings.art"));
        let region = Rect::new(f.x + 16.0, f.y + 52.0, f.w - 32.0, (f.h - 54.0 - 54.0).max(CELL_H));
        let id = g.id("bar-icons.grid");
        let look = ScrollLook::sky(g.pal);
        let track = look.track(region);
        let mut off = g.scroll_offset(id, region, content);
        off = g.scrollbar_input(id ^ 0x5b, track, content, region.h, off, &look);
        g.st.scroll.insert(id, off);
        let mut picked = None;
        g.clipped(region, |g| {
            let mut y = region.y - off;
            for line in &lines {
                let (top, height) = (y, line.height());
                y += height;
                if y < region.y || top > region.bottom() {
                    continue;
                }
                let whole = Rect::new(region.x, top, region.w - 12.0, height);
                match line {
                    Line::Head(text) => g.text_in(whole, text, T::BOLD, Align::Left),
                    Line::Note(text) => g.text_in(whole, text, T::SMALL, Align::Left),
                    Line::Cells(row) => {
                        for (column, choice) in row.iter().map(|i| &self.choices.all[*i]).enumerate() {
                            let cell = Rect::new(region.x + column as f64 * (CELL_W + GAP), top, CELL_W, CELL_H);
                            if self.cell(g, choice, cell, &region) {
                                picked = Some(choice.id.clone());
                            }
                        }
                    }
                }
            }
        });
        g.paint_scrollbar(id ^ 0x5b, track, content, region.h, off, &look);
        let cancel = Rect::new(f.right() - 16.0 - 96.0, f.bottom() - 42.0, 96.0, 30.0);
        let closed = g.button("dlg.cancel", cancel, Some("dialog-cancel"), "Cancel", true) || g.dialog_keys(false) == DialogOut::Cancel;
        (closed || picked.is_some(), picked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // owner 26.12: for an item the settings offer the built-in icons of that item and the person's own of that item
    #[test]
    fn the_choice_holds_what_is_built_in_and_what_is_the_persons_own_for_this_item() {
        let shelf = crate::scratch::ScratchDir::new("choices");
        let put = |item: &str, id: &str, made_for: &str| {
            let folder = shelf.path().join(item).join(id);
            std::fs::create_dir_all(&folder).expect("folder");
            std::fs::write(folder.join("icon.json"), format!(r#"{{"for":"{made_for}","how":"fill","name":{{"en":"Mine"}}}}"#)).expect("json");
            Pixmap::new(8, 8).expect("pixmap").save_png(folder.join("full.png")).expect("png");
        };
        put("audio", "ear", "audio");
        put("memory", "book", "memory");
        put("memory", "cain", "audio");
        let of = |kind: &str| Choices::read(Some(shelf.path()), kind, &Strings::default()).expect("choices");
        let ids = |c: &Choices, own: bool| c.all.iter().filter(|x| x.own == own).map(|x| x.id.clone()).collect::<Vec<_>>();
        let (audio, memory) = (of("audio"), of("memory"));
        assert_eq!(ids(&audio, false), [DRAWN, "relics", "infernal", "creatures", "crystal", "glasswork", "vfd"]);
        assert_eq!((ids(&audio, true), audio.refused.len()), (vec!["ear".to_string()], 0));
        assert_eq!((ids(&memory, false), ids(&memory, true)), (vec![DRAWN.to_string()], vec!["book".to_string()]));
        assert_eq!(memory.refused, ["cain: is made for `audio` and lies in the folder of `memory`"]);
        assert_eq!(memory.worn("cain").id, DRAWN, "a set that is refused is not shown as worn");
        assert!(memory.folder.ends_with("/memory"));
        assert!(of("cpu").refused.is_empty() && Choices::read(Some(shelf.path()), "clock", &Strings::default()).is_none());
    }
}
