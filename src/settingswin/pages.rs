//! The two pages: Look (SkyPanelLookPage.qml, with SkyColorField.qml and SkyFontField.qml) and Icons (SkyPanelIconsPage.qml). Data rules are in
//! `models.rs`; this file lays the widgets out and turns what the user did into `Session` calls.

use super::composite::{Act, FIELD_H, dialog_start};
use super::dialogs::{ColourDialog, DialogOut, FontDialog, installed_families};
use super::geom::Rect;
use super::input::Ev;
use super::kit::{Align, Gui, T};
use super::list::{ListOut, Row};
use super::bar_icons::{self, BarIconDialog, Choices};
use super::menu_icons::{self, IconChooser, Out as MenuIconOut};
use super::models::{self, AddForm, AppEntry, OwnFields};
use super::session::{Runner, Session};
use super::wl::Waker;
use crate::data::strings::Strings;
use crate::settings::{FaceStyle, SkyStyle};
use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver};

/// Kirigami `Units.gridUnit` of the window's default font (the line height of Noto Sans 10).
const LABEL_W: f64 = 130.0;
const ROW: f64 = 38.0;
/// `QQC2.SpinBox` width in the forms.
const SPIN_W: f64 = 132.0;
/// The colour a `SkyColorField` shows for an unset value unless the page gives one (SkyColorField.qml:12).
const GREY: [u8; 3] = [0x80, 0x80, 0x80];

/// What a chooser sets when accepted.
pub enum Target {
    /// `look.<prop>`
    Look(&'static str),
    /// `item.<key>.color` / `item.<key>.font`
    Item(String),
    /// a language of the layout item, by its badge code
    Layout(String, &'static str),
}

pub enum Chooser {
    Colour { target: Target, dlg: ColourDialog },
    Font { target: Target, dlg: FontDialog },
}

impl Chooser {
    fn colour(target: Target, title: &str, value: &str, shown_default: [u8; 3]) -> Chooser {
        Chooser::Colour { target, dlg: ColourDialog::new(title, &dialog_start(value, shown_default)) }
    }

    fn font(g: &Gui, target: Target, family: &str, waker: Waker) -> Chooser {
        // `Qt.font({family: field.family !== "" ? field.family : Qt.application.font.family})` (SkyFontField.qml:22)
        let current = if family.is_empty() { g.default_family() } else { family.to_string() };
        Chooser::Font { target, dlg: FontDialog::open_with("Choose font", &current, waker, installed_families) }
    }

    fn woken(&mut self) {
        if let Chooser::Font { dlg, .. } = self { dlg.woken(); }
    }
}

/// Draws the open chooser; when accepted its value goes to the session as the page's `setLook` / `setItem`.
fn chooser_frame(chooser: &mut Option<Chooser>, g: &mut Gui, win: Rect, session: &mut Session) {
    let Some(c) = chooser else { return };
    let (out, call) = match c {
        Chooser::Colour { target, dlg } => {
            let out = dlg.frame(g, win);
            let v = dlg.result();
            (
                out,
                match target {
                    Target::Look(p) => models::look_call(p, Some(&v)),
                    Target::Item(k) => models::item_call(k, "color", Some(v)),
                    Target::Layout(k, code) => models::layout_colour_call(k, code, Some(&v)),
                },
            )
        }
        Chooser::Font { target, dlg } => {
            let out = dlg.frame(g, win);
            let v = dlg.selected.clone();
            (
                out,
                match target {
                    Target::Look(p) => models::look_call(p, Some(&v)),
                    Target::Item(k) | Target::Layout(k, _) => models::item_call(k, "font", Some(v)),
                },
            )
        }
    };
    match out {
        DialogOut::Accept => {
            session.set(&call);
            *chooser = None;
        }
        DialogOut::Cancel => *chooser = None,
        DialogOut::None => {}
    }
}

// =====================================================================================================================================
// Look

pub struct LookPage {
    pub session: Session,
    chooser: Option<Chooser>,
    waker: Waker,
}

impl LookPage {
    pub fn open(runner: Runner, waker: Waker) -> LookPage {
        LookPage { session: Session::open(runner), chooser: None, waker }
    }

    pub fn woken(&mut self) {
        if let Some(chooser) = &mut self.chooser { chooser.woken(); }
    }

    pub fn modal_open(&self) -> bool {
        self.chooser.is_some()
    }

    /// Look:38-114 (the `Kirigami.FormLayout`).
    pub fn frame(&mut self, g: &mut Gui, area: Rect) {
        let look = self.session.look().clone();
        let enabled = self.session.ready();
        let (lx, fx) = (area.x + 16.0, area.x + 16.0 + LABEL_W + 16.0);
        let mut y = area.y + 16.0;
        let label = |g: &mut Gui, y: f64, s: &str| g.text_in(Rect::new(lx, y, LABEL_W, FIELD_H), s, T::NORMAL, Align::Right);

        label(g, y, "Font:");
        let family = models::font_family(&look["font"]).to_string();
        match g.font_field("look.font", fx, y, &family, enabled) {
            Act::Open => self.chooser = Some(Chooser::font(g, Target::Look("font"), &family, self.waker.clone())),
            Act::Reset => self.session.set(&models::look_call("font", None)),
            Act::None => {}
        }
        y += ROW;
        for (prop, text, from, to, id) in [("text_scale", "Text size:", 75, 150, "look.text"), ("gap_scale", "Gaps:", 50, 200, "look.gaps")] {
            label(g, y, text);
            let pct = models::percent_of(&look, prop);
            if let Some(v) = g.spin(id, Rect::new(fx, y, SPIN_W, FIELD_H), pct, from, to, 5, &|v| format!("{v}%"), enabled) {
                self.session.set(&models::look_percent_call(prop, v));
            }
            y += ROW;
        }
        y += 14.0;
        let accent = [g.pal.accent[0], g.pal.accent[1], g.pal.accent[2]];
        for (prop, text, title, shown) in [
            ("accent", "Accent colour:", "Accent colour", accent),
            ("light", "Light colour:", "Light colour", GREY),
            ("muted", "Muted colour:", "Muted colour", GREY),
            ("text", "Text colour:", "Text colour", GREY),
        ] {
            label(g, y, text);
            let value = look[prop].as_str().unwrap_or("").to_string();
            match g.colour_field(&format!("look.{prop}"), fx, y, &value, shown, enabled) {
                Act::Open => self.chooser = Some(Chooser::colour(Target::Look(prop), title, &value, shown)),
                Act::Reset => self.session.set(&models::look_call(prop, None)),
                Act::None => {}
            }
            y += ROW;
        }
        y += 14.0;
        if g.button("look.reset", Rect::new(fx, y, 230.0, FIELD_H), Some("edit-reset"), "Reset panel to defaults", enabled) {
            self.session.run("reset", &[]);
        }
        error_line(g, area, &self.session);
    }

    pub fn modal_frame(&mut self, g: &mut Gui, win: Rect) {
        chooser_frame(&mut self.chooser, g, win, &mut self.session);
    }
}

fn error_line(g: &mut Gui, area: Rect, session: &Session) {
    if let Some(e) = &session.error {
        let c = g.pal.danger;
        g.text_in(Rect::new(area.x + 16.0, area.bottom() - 28.0, area.w - 32.0, 22.0), e, T::NORMAL.dim(0.9), Align::Left);
        g.fill(Rect::new(area.x + 8.0, area.bottom() - 26.0, 3.0, 18.0), 1.0, c);
    }
}

// =====================================================================================================================================
// Icons

pub struct IconsPage {
    pub session: Session,
    sel_key: String,
    /// the key the own fields were loaded for (`onSelKeyChanged: loadOwnFields()`)
    loaded_key: Option<String>,
    own: OwnFields,
    apps: Vec<AppEntry>,
    apps_receiver: Option<Receiver<Vec<AppEntry>>>,
    waker: Waker,
    chooser: Option<Chooser>,
    add: Option<AddForm>,
    /// the screens the compositor knows (the rows of the power menu's «Menu icons»), and whether the second screen is an ASUS ScreenPad
    screens: Vec<models::ScreenEntry>,
    screenpad: bool,
    /// the dialog that changes the picture of one row of the power or sound menu
    menu_icon: Option<IconChooser>,
    /// the window's words (the date item's "Week numbers" switch; the rest of this page is still English literals)
    strings: Strings,
    /// the theme's colour of each language's letters: what an unset colour field shows
    layout_colours: std::collections::BTreeMap<String, [u8; 3]>,
    /// the collection of pictures for the icons (`items::art`)
    art_dir: Option<std::path::PathBuf>,
    /// what the selected item can wear (`Some(None)`-like: read, nothing there), kept until another kind is selected
    choices: Option<(String, Option<Choices>)>,
    /// One collection read per kind for the miniature bar.
    strip: BTreeMap<String, Option<Choices>>,
    /// the selection the strip has brought into view (its rows are walked to a new selection once, then the wheel is free)
    strip_sel: String,
    bar_icon: Option<BarIconDialog>,
}

/// The backlight of the ASUS ScreenPad: with it the lower screen is the ScreenPad (`data::screens::name_key`).
const SCREENPAD_BACKLIGHT: &str = "/sys/class/backlight/asus_screenpad";
const DETAILS_H: f64 = 372.0;
const ICONS_LIST_MIN_H: f64 = 80.0;
/// The strip of the bar's items: cells of this height, rows this far apart, at most this many rows seen at once.
const STRIP_CELL_H: f64 = 32.0;
const STRIP_ROW_GAP: f64 = 4.0;
const STRIP_ROWS_SEEN: usize = 2;
/// Between two cells of a row; the smaller one is tried before the cells go to a second row.
const STRIP_GAP: f64 = 4.0;
const STRIP_GAP_TIGHT: f64 = 2.0;

/// The height of the strip with `rows` rows of cells: 8 px around its plate, 4 px inside it.
fn strip_height(rows: usize) -> f64 {
    let seen = rows.clamp(1, STRIP_ROWS_SEEN) as f64;
    16.0 + 8.0 + seen * (STRIP_CELL_H + STRIP_ROW_GAP) - STRIP_ROW_GAP
}

pub(super) fn icons_min_content_height() -> f64 {
    strip_height(STRIP_ROWS_SEEN) + DETAILS_H + ICONS_LIST_MIN_H
}

fn theme_layout_colours() -> std::collections::BTreeMap<String, [u8; 3]> {
    let theme = crate::items::layout::BadgeTheme::from_json(crate::theme::BUILT_IN).ok();
    theme.into_iter().flat_map(|t| t.layouts).filter_map(|(code, c)| crate::theme::parse_hex(&c).ok().map(|c| (code, [c.0, c.1, c.2]))).collect()
}

fn icons_layout(area: Rect, strip_rows: usize) -> (Rect, Rect, Rect) {
    let strip = Rect::new(area.x, area.y, area.w, strip_height(strip_rows));
    let list = Rect::new(area.x, strip.bottom(), area.w, (area.h - strip.h - DETAILS_H).max(ICONS_LIST_MIN_H));
    let details = Rect::new(area.x, list.bottom(), area.w, DETAILS_H);
    (strip, list, details)
}

struct StripCell<'a> {
    item: &'a serde_json::Value,
    key: String,
    kind: &'a str,
    label: String,
    width: f64,
}

/// Where the cells of the strip stand in a row `room` wide: `(x, row)` of each (the spacer's is where the free space begins) and
/// the number of rows. While they fit in one row they stand as on the bar, the cells after the spacer ending at the right edge;
/// else they go row after row from the left, so that every item is seen without scrolling.
fn strip_places(widths: &[f64], spacer: Option<usize>, room: f64) -> (Vec<(f64, usize)>, usize) {
    let cells = || widths.iter().enumerate().filter(move |(i, _)| spacer != Some(*i)).map(|(_, w)| *w);
    let (count, total) = (cells().count(), cells().sum::<f64>());
    let fits = |gap: f64| total + gap * count.saturating_sub(1) as f64 <= room;
    if let Some(gap) = [STRIP_GAP, STRIP_GAP_TIGHT].into_iter().find(|gap| fits(*gap)) {
        let after = spacer.map_or(0.0, |at| {
            let right = &widths[at + 1..];
            right.iter().sum::<f64>() + gap * right.len().saturating_sub(1) as f64
        });
        let mut x = 0.0;
        let places = widths
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let at = x;
                x = if spacer == Some(i) { room - after } else { x + w + gap };
                (at, 0)
            })
            .collect();
        return (places, 1);
    }
    let (mut x, mut row) = (0.0, 0);
    let places = widths
        .iter()
        .enumerate()
        .map(|(i, w)| {
            if spacer == Some(i) {
                return (x, row);
            }
            if x > 0.0 && x + w > room {
                (x, row) = (0.0, row + 1);
            }
            let at = (x, row);
            x += w + STRIP_GAP;
            at
        })
        .collect();
    (places, row + 1)
}

impl IconsPage {
    /// `apps_runner` (a second runner of the page's factory) runs `sky-panel set apps` (Icons:381-385, at page start) on a worker.
    pub fn open(runner: Runner, apps_runner: Runner, waker: Waker) -> IconsPage {
        let mut apps_runner = apps_runner;
        Self::open_with(runner, waker, move || {
            let out = apps_runner.invoke(&["apps".to_string()]);
            if out.code == 0 { models::parse_apps(&out.stdout) } else { Vec::new() }
        })
    }

    fn open_with(runner: Runner, waker: Waker, loader: impl FnOnce() -> Vec<AppEntry> + Send + 'static) -> IconsPage {
        let session = Session::open(runner);
        let (sender, receiver) = mpsc::channel();
        let wake = waker.clone();
        std::thread::spawn(move || {
            let _ = sender.send(loader());
            wake();
        });
        IconsPage { session, sel_key: String::new(), loaded_key: None, own: OwnFields::default(), apps: Vec::new(), apps_receiver: Some(receiver), waker, chooser: None, add: None, screens: Vec::new(), screenpad: std::path::Path::new(SCREENPAD_BACKLIGHT).exists(), menu_icon: None, strings: Strings::load(&|k| std::env::var(k).ok()), layout_colours: theme_layout_colours(), art_dir: None, choices: None, strip: BTreeMap::new(), strip_sel: String::new(), bar_icon: None }
    }

    pub fn woken(&mut self) {
        if let Some(receiver) = &self.apps_receiver && let Ok(apps) = receiver.try_recv() {
            let old_app = self.loaded_key.as_ref().map(|_| models::own_fields(self.sel(), &self.apps).app);
            self.apps = apps;
            self.apps_receiver = None;
            if old_app.as_ref() == Some(&self.own.app) {
                self.own.app = models::own_fields(self.sel(), &self.apps).app;
            }
        }
        if let Some(chooser) = &mut self.chooser { chooser.woken(); }
    }

    pub fn set_art_dir(&mut self, dir: Option<&std::path::Path>) {
        self.art_dir = dir.map(std::path::Path::to_path_buf);
        self.choices = None;
        self.strip.clear();
    }

    pub fn modal_open(&self) -> bool {
        self.chooser.is_some() || self.add.is_some() || self.menu_icon.is_some() || self.bar_icon.is_some()
    }

    /// The screens of the compositor, from the window's connection (asked before every pass).
    pub fn set_screens(&mut self, screens: Vec<models::ScreenEntry>) {
        if self.screens != screens {
            self.screens = screens;
        }
    }

    /// The cells of the strip: the items the bar shows, in its order, each as wide as its picture or its name needs.
    fn strip_cells<'a>(&mut self, g: &mut Gui, items: &'a [serde_json::Value], rows: &[Row]) -> Vec<StripCell<'a>> {
        rows.iter().filter(|row| row.vis).filter_map(|row| {
            let item = items.iter().find(|item| models::key_of(item) == row.key)?;
            let kind = models::kind_of(item);
            let art = crate::items::art::KINDS.contains(&kind);
            let choice = if art {
                Some(self.strip.entry(kind.to_string()).or_insert_with(|| Choices::read(self.art_dir.as_deref(), kind, &self.strings)))
            } else {
                None
            };
            let label = if matches!(kind, "command" | "launcher") {
                let name = models::label_of(item);
                if name.chars().count() > 12 { format!("{}…", name.chars().take(12).collect::<String>()) } else { name }
            } else {
                models::kind_name(kind).to_string()
            };
            let width = match kind {
                "spacer" => 0.0,
                "gap" => 8.0,
                _ => match choice.and_then(|c| c.as_ref()) {
                    Some(c) => c.picture_width(models::picture_of(item), 28.0) + 8.0,
                    None => g.text_w(&label, T::SMALL) + 12.0,
                },
            };
            Some(StripCell { item, key: row.key.clone(), kind, label, width })
        }).collect()
    }

    /// The strip in `area` with its cells at `places` (of [`strip_places`], `rows` rows of them); the key of a cell that was clicked.
    /// More rows than the strip shows are walked with the wheel.
    fn strip_frame(&self, g: &mut Gui, area: Rect, cells: &[StripCell<'_>], places: &[(f64, usize)], rows: usize, reveal: bool) -> Option<String> {
        let plate = Rect::new(area.x + 8.0, area.y + 8.0, area.w - 16.0, area.h - 16.0);
        g.fill(plate, 6.0, [0, 0, 0, 255]);
        g.stroke(plate, 6.0, g.pal.border, 1.0);

        let step = STRIP_CELL_H + STRIP_ROW_GAP;
        let overflow = rows.saturating_sub(STRIP_ROWS_SEEN) as f64 * step;
        let id = g.id("icons.strip");
        let mut off = g.st.scroll.get(&id).copied().unwrap_or(0.0).clamp(0.0, overflow);
        if overflow > 0.0 && g.hit(plate) && let Some(Ev::Wheel(delta)) = g.ev {
            off = (off + delta * step).clamp(0.0, overflow);
            g.consume();
        }
        if reveal && let Some((_, (_, row))) = cells.iter().zip(places).find(|(cell, _)| cell.key == self.sel_key) {
            // as little as brings the row of the selected item among the rows seen
            let top = *row as f64 * step;
            off = off.clamp((top - (STRIP_ROWS_SEEN - 1) as f64 * step).max(0.0), top).clamp(0.0, overflow);
        }
        g.st.scroll.insert(id, off);

        let mut picked = None;
        g.clipped(plate, |g| {
            for (cell, &(x, row)) in cells.iter().zip(places) {
                if cell.kind == "spacer" {
                    continue;
                }
                let r = Rect::new(plate.x + 8.0 + x, plate.y + 4.0 + row as f64 * step - off, cell.width, STRIP_CELL_H);
                if r.bottom() <= plate.y || r.y >= plate.bottom() {
                    continue;
                }
                let (clicked, hit) = g.clickable(g.id(&format!("icons.strip.{}", cell.key)), r.intersect(&plate), true);
                match self.strip.get(cell.kind) {
                    Some(Some(choices)) => drop(choices.picture_at(g, models::picture_of(cell.item), 28.0, r.x + 4.0, r.y + 2.0)),
                    _ if cell.kind == "gap" => {}
                    _ => {
                        g.stroke(r, 4.0, g.pal.border, 1.0);
                        g.text_in(Rect::new(r.x + 6.0, r.y, r.w - 12.0, r.h), &cell.label, T::SMALL, Align::Centre);
                    }
                }
                if cell.key == self.sel_key {
                    g.stroke(r, 4.0, g.pal.light, 2.0);
                }
                if hit {
                    g.stroke(r, 4.0, g.pal.accent, 2.0);
                }
                if clicked {
                    picked = Some(cell.key.clone());
                }
            }
        });
        picked
    }

    fn sel(&self) -> Option<&serde_json::Value> {
        models::selected(self.session.items(), &self.sel_key)
    }

    fn load_own_fields(&mut self) {
        let sel = models::selected(self.session.items(), &self.sel_key);
        self.own = models::own_fields(sel, &self.apps);
        self.loaded_key = Some(self.sel_key.clone());
    }

    fn call(&mut self, pairs: Option<Vec<(String, Option<String>)>>) {
        if let Some(p) = pairs {
            self.session.set(&p);
        }
    }

    /// Commit the selected item's edited text before the shell snapshots the page.
    pub fn commit_pending_text(&mut self) {
        let sel = self.sel().cloned();
        match sel.as_ref().map(models::kind_of) {
            Some("command") => {
                self.call(models::click_finished(sel.as_ref(), &self.own.click));
                let sel = self.sel().cloned();
                if let Some(call) = models::exec_finished(sel.as_ref(), &self.own.exec) {
                    self.call(Some(call));
                } else if self.own.exec.trim().is_empty() {
                    self.load_own_fields();
                }
            }
            Some("launcher") => self.call(models::commit_app(sel.as_ref(), &self.apps, &self.own.app)),
            _ => {}
        }
    }

    pub fn pending_text(&self) -> bool {
        let sel = self.sel();
        match sel.map(models::kind_of) {
            Some("command") => models::exec_finished(sel, &self.own.exec).is_some() || models::click_finished(sel, &self.own.click).is_some(),
            Some("launcher") => models::commit_app(sel, &self.apps, &self.own.app).is_some(),
            _ => false,
        }
    }

    pub fn frame(&mut self, g: &mut Gui, area: Rect) {
        let items: Vec<serde_json::Value> = self.session.items().to_vec();
        let rows = models::rows_of(&items);
        // sync(): a selected row that is gone clears the selection (Icons:78-79)
        if !self.sel_key.is_empty() && !rows.iter().any(|r| r.key == self.sel_key) {
            self.sel_key.clear();
        }
        if self.loaded_key.as_deref() != Some(self.sel_key.as_str()) {
            self.load_own_fields();
        }
        let enabled = self.session.ready();

        // ---- the miniature bar and the list (Icons:122-181)
        let cells = self.strip_cells(g, &items, &rows);
        let widths: Vec<f64> = cells.iter().map(|cell| cell.width).collect();
        // (the plate stands 8 px inside the area and its cells 8 px inside the plate)
        let (places, strip_rows) = strip_places(&widths, cells.iter().position(|cell| cell.kind == "spacer"), area.w - 32.0);
        let (strip_r, list_r, details_r) = icons_layout(area, strip_rows);
        let reveal = self.strip_sel != self.sel_key;
        self.strip_sel.clone_from(&self.sel_key);
        if let Some(key) = self.strip_frame(g, strip_r, &cells, &places, strip_rows, reveal)
            && let Some(index) = rows.iter().position(|row| row.key == key)
        {
            self.sel_key = key;
            g.row_list_show("icons.list", list_r, index, rows.len());
        }
        for out in g.row_list("icons.list", list_r, &rows, &self.sel_key) {
            match out {
                ListOut::Select(k) => self.sel_key = k,
                ListOut::Visible(k, on) => self.session.set(&models::visible_call(&k, on)),
                ListOut::Moved { from, to } => self.session.run("move", &models::move_args(&items, from, to)),
            }
        }

        // ---- the details block (Icons:183-376)
        let top = details_r.y;
        g.fill(Rect::new(area.x, top, area.w, 1.0), 0.0, g.pal.border);
        let sel = self.sel().cloned();
        let title = sel.as_ref().map_or_else(|| "Click an item above or in the list to change its icon, size, colour, font and gap".to_string(), models::label_of);
        g.text_in(Rect::new(area.x + 8.0, top + 6.0, area.w - 16.0, 24.0), &title, T::BOLD, Align::Left);
        let d = models::details_of(sel.as_ref());
        let key = self.sel_key.clone();
        let (lx, fx) = (area.x + 16.0, area.x + 16.0 + LABEL_W + 16.0);
        let mut y = top + 36.0;
        let label = |g: &mut Gui, y: f64, s: &str| g.text_in(Rect::new(lx, y, LABEL_W, FIELD_H), s, T::NORMAL, Align::Right);
        let form = enabled && d.editable;

        label(g, y, "Size:");
        if let Some(v) = g.spin("icons.size", Rect::new(fx, y, SPIN_W, FIELD_H), d.size_pct, 75, 150, 5, &|v| format!("{v}%"), form && d.size_enabled) {
            self.session.set(&models::scale_call(&key, v));
        }
        y += 34.0;
        label(g, y, "Colour:");
        match g.colour_field("icons.colour", fx, y, &d.colour, GREY, form && d.size_enabled) {
            Act::Open => self.chooser = Some(Chooser::colour(Target::Item(key.clone()), "Item colour", &d.colour, GREY)),
            Act::Reset => self.session.set(&models::item_call(&key, "color", None)),
            Act::None => {}
        }
        y += 34.0;
        label(g, y, "Font:");
        match g.font_field("icons.font", fx, y, &d.font, form && d.font_enabled) {
            Act::Open => self.chooser = Some(Chooser::font(g, Target::Item(key.clone()), &d.font, self.waker.clone())),
            Act::Reset => self.session.set(&models::item_call(&key, "font", None)),
            Act::None => {}
        }
        y += 34.0;
        label(g, y, d.gap_label);
        let gap_fmt = |v: i32| format!("{v} px");
        if let Some(v) = g.spin("icons.gap", Rect::new(fx, y, SPIN_W, FIELD_H), d.gap_value, d.gap_from, d.gap_to, 1, &gap_fmt, form && d.gap_enabled) {
            let prop = if sel.as_ref().is_some_and(|s| models::kind_of(s) == "gap") { "width" } else { "gap" };
            self.session.set(&models::item_call(&key, prop, Some(v.to_string())));
        }
        y += 40.0;

        // the own item's fields (Icons:307-355): one stack, the rows keep their place
        let kind = sel.as_ref().map_or("", |s| models::kind_of(s)).to_string();
        let (ox, ow) = (area.x + 16.0, (area.w - 32.0).min(560.0));
        let field_x = ox + 126.0 + 16.0;
        let field_w = (ow - 126.0 - 16.0).max(80.0);
        // the picture of the icon: one of the collection or the panel's own. With nothing selected the row is there too and says
        // where the choice is (owner 25.12: "no settings of the icons anywhere"); an item without pictures has no such row
        let has_art = crate::items::art::KINDS.contains(&kind.as_str());
        if has_art && self.choices.as_ref().is_none_or(|(k, _)| *k != kind) {
            self.choices = Some((kind.clone(), Choices::read(self.art_dir.as_deref(), &kind, &self.strings)));
        }
        match (&self.choices, sel.as_ref()) {
            (Some((of, Some(choices))), Some(sel)) if has_art && *of == kind => {
                label(g, y, &format!("{}:", self.strings.t("settings.art")));
                if bar_icons::row(g, (fx, y), choices, models::picture_of(sel), &self.strings, form) {
                    // (read again: a folder may have come since)
                    self.bar_icon = Choices::read(self.art_dir.as_deref(), &kind, &self.strings).map(|c| BarIconDialog::open(&key, c, models::picture_of(sel)));
                    self.choices = None;
                    self.strip.clear();
                }
                y += 36.0;
            }
            (_, None) => {
                label(g, y, &format!("{}:", self.strings.t("settings.art")));
                let names: Vec<&str> = crate::items::art::KINDS.into_iter().map(models::kind_name).collect();
                g.text_in(Rect::new(fx, y, (area.right() - fx - 16.0).max(0.0), FIELD_H), &format!("Pictures to choose from: {}", names.join(", ")), T::SMALL, Align::Left);
            }
            _ => {}
        }
        match kind.as_str() {
            "clock" => {
                let label = format!("{}:", self.strings.t("settings.clock_style"));
                g.text_in(Rect::new(lx, y, LABEL_W, FIELD_H), &label, T::NORMAL, Align::Right);
                let now = sel.as_ref().map(models::face_of).unwrap_or_default();
                for (i, style) in FaceStyle::ALL.into_iter().enumerate() {
                    let r = Rect::new(fx + i as f64 * 140.0, y, 134.0, FIELD_H);
                    let name = self.strings.t(&format!("settings.clock_style.{}", style.id())).to_string();
                    if g.checkbox(&format!("icons.face.{}", style.id()), r, now == style, form) == Some(true) {
                        self.session.set(&models::face_call(&key, style));
                    }
                    g.text_in(Rect::new(r.x + 26.0, y, r.w - 26.0, FIELD_H), &name, T::NORMAL, Align::Left);
                }
            }
            "command" => {
                g.text_in(Rect::new(ox, y, 126.0, FIELD_H), "Command:", T::NORMAL, Align::Left);
                let mut text = std::mem::take(&mut self.own.exec);
                let out = g.text_field("icons.exec", Rect::new(field_x, y, field_w, FIELD_H), &mut text, "prints <txt>text</txt>", enabled);
                self.own.exec = text;
                if out.finished {
                    let call = models::exec_finished(sel.as_ref(), &self.own.exec);
                    if call.is_some() {
                        self.call(call);
                    } else {
                        self.load_own_fields();
                    }
                }
                y += 34.0;
                g.text_in(Rect::new(ox, y, 126.0, FIELD_H), "Every (seconds):", T::NORMAL, Align::Left);
                if let Some(v) = g.spin("icons.period", Rect::new(field_x, y, SPIN_W, FIELD_H), self.own.period, 1, 3600, 1, &|v| v.to_string(), enabled) {
                    self.own.period = v;
                    let call = models::period_call(sel.as_ref(), v);
                    self.call(call);
                }
                y += 34.0;
                g.text_in(Rect::new(ox, y, 126.0, FIELD_H), "On click:", T::NORMAL, Align::Left);
                let mut text = std::mem::take(&mut self.own.click);
                let out = g.text_field("icons.click", Rect::new(field_x, y, field_w, FIELD_H), &mut text, "command to run", enabled);
                self.own.click = text;
                if out.finished {
                    let call = models::click_finished(sel.as_ref(), &self.own.click);
                    self.call(call);
                }
            }
            "launcher" => {
                g.text_in(Rect::new(ox, y, 126.0, FIELD_H), "Application:", T::NORMAL, Align::Left);
                let names: Vec<String> = self.apps.iter().map(|a| a.name.clone()).collect();
                let mut text = std::mem::take(&mut self.own.app);
                let out = g.combo("icons.app", Rect::new(field_x, y, field_w, FIELD_H), &mut text, &names, enabled);
                self.own.app = text;
                // onActivated / onAccepted / focus lost -> commitApp()
                if out.finished {
                    let call = models::commit_app(sel.as_ref(), &self.apps, &self.own.app);
                    self.call(call);
                }
            }
            "date" => {
                // the calendar behind the date item: its week-number column (an absent key is the default, on)
                let label = format!("{}:", self.strings.t("settings.week_numbers"));
                g.text_in(Rect::new(lx, y, LABEL_W, FIELD_H), &label, T::NORMAL, Align::Right);
                let on = sel.as_ref().is_none_or(models::week_numbers_of);
                if let Some(v) = g.checkbox("icons.week_numbers", Rect::new(fx, y, 22.0, FIELD_H), on, form) {
                    self.session.set(&models::week_numbers_call(&key, v));
                }
            }
            "dock" => {
                // a row of the window list can have the button that ends its program at once
                let label = format!("{}:", self.strings.t("settings.window_list"));
                g.text_in(Rect::new(lx, y, LABEL_W, FIELD_H), &label, T::NORMAL, Align::Right);
                let r = Rect::new(fx, y, 420.0, FIELD_H);
                let on = sel.as_ref().is_some_and(models::force_close_of);
                if let Some(v) = g.checkbox("icons.force_close", r, on, form) {
                    self.session.set(&models::force_close_call(&key, v));
                }
                g.text_in(Rect::new(r.x + 26.0, y, r.w - 26.0, FIELD_H), self.strings.t("settings.force_close"), T::NORMAL, Align::Left);
            }
            "wifi" => {
                // the strength of the signal over the icon
                let label = format!("{}:", self.strings.t("settings.dbm"));
                g.text_in(Rect::new(lx, y, LABEL_W, FIELD_H), &label, T::NORMAL, Align::Right);
                let on = sel.as_ref().is_none_or(models::dbm_of);
                if let Some(v) = g.checkbox("icons.dbm", Rect::new(fx, y, 22.0, FIELD_H), on, form) {
                    self.session.set(&models::dbm_call(&key, v));
                }
                y += 34.0;
                let label = format!("{}:", self.strings.t("settings.wifi_ping"));
                g.text_in(Rect::new(lx, y, LABEL_W, FIELD_H), &label, T::NORMAL, Align::Right);
                let on = sel.as_ref().is_some_and(models::ping_of);
                if let Some(v) = g.checkbox("icons.wifi_ping", Rect::new(fx, y, 22.0, FIELD_H), on, form) {
                    self.session.set(&models::ping_call(&key, v));
                }
                y += 34.0;
            }
            "gpu" => {
                // one half of the picture for each of two video cards, or the whole picture for the busier one
                let label = format!("{}:", self.strings.t("settings.gpu_split"));
                g.text_in(Rect::new(lx, y, LABEL_W, FIELD_H), &label, T::NORMAL, Align::Right);
                let on = sel.as_ref().is_none_or(models::split_of);
                if let Some(v) = g.checkbox("icons.gpu_split", Rect::new(fx, y, 22.0, FIELD_H), on, form) {
                    self.session.set(&models::split_call(&key, v));
                }
            }
            "weather" => {
                // the sky at the top of the weather menu: one of two looks, each with its own mark
                let label = format!("{}:", self.strings.t("weather.sky"));
                g.text_in(Rect::new(lx, y, LABEL_W, FIELD_H), &label, T::NORMAL, Align::Right);
                let now = sel.as_ref().map(models::sky_of).unwrap_or_default();
                for (i, style) in [SkyStyle::Epic, SkyStyle::Flat].into_iter().enumerate() {
                    let r = Rect::new(fx + i as f64 * 140.0, y, 134.0, FIELD_H);
                    let name = crate::data::weather_menu::capitalize(self.strings.t(&format!("weather.sky.{}", style.id())));
                    if g.checkbox(&format!("icons.sky.{}", style.id()), r, now == style, form) == Some(true) {
                        self.session.set(&models::sky_call(&key, style));
                    }
                    g.text_in(Rect::new(r.x + 26.0, y, r.w - 26.0, FIELD_H), &name, T::NORMAL, Align::Left);
                }
            }
            "layout" => {
                // the colour of each language's letters, on the bar and in its menu
                for code in crate::items::layout::NAMES {
                    let title = format!("{}: {code}", self.strings.t("settings.layout_colour"));
                    g.text_in(Rect::new(lx, y, LABEL_W, FIELD_H), &title, T::NORMAL, Align::Right);
                    let value = sel.as_ref().map(|s| models::layout_colour_of(s, code)).unwrap_or_default();
                    let shown = self.layout_colours.get(code).copied().unwrap_or(GREY);
                    match g.colour_field(&format!("icons.layout.{code}"), fx, y, &value, shown, form) {
                        Act::Open => self.chooser = Some(Chooser::colour(Target::Layout(key.clone(), code), &title, &value, shown)),
                        Act::Reset => self.session.set(&models::layout_colour_call(&key, code, None)),
                        Act::None => {}
                    }
                    y += 34.0;
                }
            }
            _ => {}
        }

        // ---- Add… / Remove (Icons:356-376)
        let by = area.bottom() - 40.0;

        // the pictures of the rows of the item's menu: a scrolled region between the fields and the buttons
        let slots = models::menu_icon_slots(&kind, &self.screens, self.screenpad);
        if let (false, Some(sel)) = (slots.is_empty(), sel.as_ref()) {
            let region = Rect::new(area.x, y - 6.0, area.w, (by - 6.0 - (y - 6.0)).max(0.0));
            match menu_icons::section(g, region, &self.strings, sel, &slots, &self.screens, form) {
                Some(MenuIconOut::Change { slot, title }) => {
                    let chosen = models::menu_icon_of(sel, &slot);
                    self.menu_icon = Some(IconChooser::open(&key, &slot, title, chosen));
                }
                Some(MenuIconOut::Reset(slot)) => self.session.set(&models::menu_icon_call(&key, &slot, None)),
                None => {}
            }
        }
        if g.button("icons.add", Rect::new(area.x + 8.0, by, 100.0, FIELD_H), Some("list-add"), "Add…", enabled) {
            self.add = Some(AddForm::default());
        }
        let own_sel = sel.as_ref().is_some_and(models::is_own);
        if g.button("icons.remove", Rect::new(area.x + 8.0 + 108.0, by, 110.0, FIELD_H), Some("list-remove"), "Remove", enabled && own_sel) {
            self.sel_key.clear();
            self.session.run("remove", &models::remove_args(&key));
        }
        error_line(g, Rect::new(area.x, area.y, area.w, area.h - 44.0), &self.session);
    }

    pub fn modal_frame(&mut self, g: &mut Gui, win: Rect) {
        chooser_frame(&mut self.chooser, g, win, &mut self.session);
        if self.add.is_some() {
            self.add_frame(g, win);
        }
        if let Some(mut dialog) = self.bar_icon.take() {
            let (done, id) = dialog.frame(g, win, &self.strings);
            if let Some(id) = id {
                self.session.set(&models::picture_call(&dialog.item, &id));
                self.choices = None;
                self.strip.clear();
            }
            if !done {
                self.bar_icon = Some(dialog);
            }
        }
        if let Some(mut chooser) = self.menu_icon.take() {
            let (done, value) = chooser.frame(g, win, &self.strings);
            if let Some(v) = value {
                self.session.set(&models::menu_icon_call(&chooser.item, &chooser.slot, Some(&v)));
            }
            if !done {
                self.menu_icon = Some(chooser);
            }
        }
    }

    /// The "Add to the panel" dialog (Icons:386-480).
    fn add_frame(&mut self, g: &mut Gui, win: Rect) {
        let Some(mut form) = self.add.take() else { return };
        let f = g.dialog_frame(win, (560.0, 300.0), "Add to the panel");
        let x = f.x + 16.0;
        g.text_in(Rect::new(x, f.y + 52.0, 110.0, FIELD_H), "Type:", T::NORMAL, Align::Left);
        // QQC2.ComboBox of three entries: three buttons, the chosen one marked
        for (i, name) in models::ADD_KINDS.iter().enumerate() {
            let r = Rect::new(x + 126.0 + i as f64 * 122.0, f.y + 52.0, 118.0, FIELD_H);
            if g.button(&format!("add.kind.{i}"), r, None, name, true) {
                form.kind = i;
            }
            if form.kind == i {
                g.stroke(r, 4.0, g.pal.accent, 2.0);
            }
        }
        let (fx, fw) = (x + 126.0, f.w - 32.0 - 126.0);
        let mut y = f.y + 100.0;
        let mut field_finished = false;
        match form.kind {
            0 => {
                g.text_in(Rect::new(x, y, 126.0, FIELD_H), "Command:", T::NORMAL, Align::Left);
                field_finished |= g.text_field("add.exec", Rect::new(fx, y, fw, FIELD_H), &mut form.exec, "prints <txt>text</txt>", true).finished;
                y += 38.0;
                g.text_in(Rect::new(x, y, 126.0, FIELD_H), "Every (seconds):", T::NORMAL, Align::Left);
                if let Some(v) = g.spin("add.period", Rect::new(fx, y, SPIN_W, FIELD_H), form.period, 1, 3600, 1, &|v| v.to_string(), true) {
                    form.period = v;
                }
                y += 38.0;
                g.text_in(Rect::new(x, y, 126.0, FIELD_H), "On click:", T::NORMAL, Align::Left);
                field_finished |= g.text_field("add.click", Rect::new(fx, y, fw, FIELD_H), &mut form.click, "command to run", true).finished;
            }
            1 => {
                g.text_in(Rect::new(x, y, 126.0, FIELD_H), "Application:", T::NORMAL, Align::Left);
                let names: Vec<String> = self.apps.iter().map(|a| a.name.clone()).collect();
                field_finished = g.combo("add.app", Rect::new(fx, y, fw, FIELD_H), &mut form.app, &names, true).finished;
            }
            _ => {
                g.text_in(Rect::new(x, y, 126.0, FIELD_H), "Width (px):", T::NORMAL, Align::Left);
                if let Some(v) = g.spin("add.width", Rect::new(fx, y, SPIN_W, FIELD_H), form.width, 1, 400, 1, &|v| v.to_string(), true) {
                    form.width = v;
                }
            }
        }
        let valid = form.valid(&self.apps);
        let out = match g.dialog_buttons(f, valid) {
            DialogOut::None => g.dialog_keys_after_field(valid, field_finished),
            o => o,
        };
        g.draw_popups();
        match out {
            DialogOut::Accept => {
                let before = models::rows_of(self.session.items()).len();
                self.session.run("add", &form.args(&self.apps));
                let rows = models::rows_of(self.session.items());
                // `selectNewest`: a row that appeared is selected and shown (Icons:84, 74-77)
                if rows.len() > before
                    && let Some(last) = rows.last()
                {
                    self.sel_key = last.key.clone();
                    g.scroll_list_to_end("icons.list");
                }
            }
            DialogOut::Cancel => {}
            DialogOut::None => self.add = Some(form),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, mpsc};

    #[test]
    fn icons_layout_keeps_list_and_details_apart_at_minimum_and_taller() {
        for (height, rows) in [(icons_min_content_height(), 1), (icons_min_content_height(), 5), (648.0, 2)] {
            let area = Rect::new(171.0, 0.0, 389.0, height);
            let (strip, list, details) = icons_layout(area, rows);
            assert_eq!(strip.h, [56.0, 92.0][rows.min(STRIP_ROWS_SEEN) - 1]);
            assert_eq!(list.y, strip.bottom());
            assert!(list.h >= ICONS_LIST_MIN_H);
            assert!(list.bottom() <= details.y);
            assert!(details.bottom() <= area.bottom());
            assert_eq!(details.y, area.bottom() - DETAILS_H);
        }
    }

    #[test]
    fn cells_that_fit_stand_as_on_the_bar_with_the_right_side_at_the_edge() {
        let (places, rows) = strip_places(&[32.0, 20.0, 0.0, 40.0, 10.0], Some(2), 357.0);
        assert_eq!(rows, 1);
        assert_eq!(places, [(0.0, 0), (36.0, 0), (60.0, 0), (303.0, 0), (347.0, 0)]);
        // no spacer: all from the left; a row that is too full by 4 px gaps takes the 2 px ones first
        assert_eq!(strip_places(&[31.0, 31.0, 31.0], None, 100.0), (vec![(0.0, 0), (33.0, 0), (66.0, 0)], 1));
    }

    #[test]
    fn cells_that_do_not_fit_go_to_the_next_row_and_none_is_cut() {
        let (places, rows) = strip_places(&[40.0, 40.0, 0.0, 40.0, 40.0, 40.0], Some(2), 100.0);
        assert_eq!(rows, 3);
        assert_eq!(places, [(0.0, 0), (44.0, 0), (88.0, 0), (0.0, 1), (44.0, 1), (0.0, 2)]);
        assert!(places.iter().zip([40.0, 40.0, 0.0, 40.0, 40.0, 40.0]).all(|((x, _), w)| x + w <= 100.0 || w == 0.0));
        // a cell wider than the row still has a row of its own
        assert_eq!(strip_places(&[150.0, 20.0], None, 100.0), (vec![(0.0, 0), (0.0, 1)], 2));
    }

    #[test]
    fn icons_worker_result_arrives_on_woken() {
        let (wake_tx, wake_rx) = mpsc::channel();
        let mut page = IconsPage::open_with(super::super::session::system_runner(), Arc::new(move || { wake_tx.send(()).unwrap(); }), Vec::new);
        assert!(page.apps_receiver.is_some());
        wake_rx.recv().unwrap();
        page.woken();
        assert!(page.apps_receiver.is_none());
        assert!(page.apps.is_empty());
    }
}
