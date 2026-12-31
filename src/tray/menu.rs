//! `com.canonical.dbusmenu` client and the menu list the panel draws (step 4.1; decisions D4: «our own menu style»).
//!
//! Original: `PlasmaDBusMenuImporter` (a `DBusMenuImporter` of dbusmenu-qt) builds a `QMenu` out of the item's menu and Plasma shows it
//! (`StatusNotifierItemSource::contextMenu` -> `updateMenu`). The protocol part is translated from that importer:
//!
//! * `AboutToShow(id)` before a menu is shown, then `GetLayout(parentId, recursionDepth = -1, propertyNames = [])` whose reply is
//!   `(u revision, (i id, a{sv} properties, av children))`, every child again `(ia{sv}av)`;
//! * properties read: `label` (underscore = mnemonic mark, `__` a literal underscore), `enabled` (default true), `visible` (default
//!   true), `type` (`separator`), `toggle-type` (`checkmark` / `radio`) with `toggle-state` (1 = on), `children-display`
//!   (`submenu`), `icon-name`;
//! * a click is `Event(id, "clicked", variant 0, timestamp)` (`sendClickedEvent`), after `ProvideXdgActivationToken` (`actionActivated`);
//! * `LayoutUpdated` / `ItemsPropertiesUpdated` of the item make the open menu ask again.
//!
//! The list is drawn by the panel itself with the same row geometry and text engine as the dock window list
//! (`DockInteractions.qml:212-262`: pad 6, rows 34 high every 36, radius 4, hover = accent at 0.22, text 14 px, left margin 10, right
//! margin 6). A submenu is entered inside the same list (a "back" row on top), which is touch-friendly and needs no second surface
//! per level (deviation M-4.1-4: Plasma opens a cascaded QMenu).

use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;

use tiny_skia::{Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Rect as SkRect, Stroke, Transform};
use zbus::zvariant::{OwnedValue, Value};

use super::grid::Look;
use crate::render::elide::{bounded, elide_right};
use crate::render::text::{Raster, TextEngine, TextStyle};
use crate::settings::{FcMatch, SystemFcMatch};

/// Row geometry, logical px (the dock list's `ListRow`, DockInteractions.qml:212-262).
pub const PAD: f64 = 6.0;
pub const ROW_H: f64 = 34.0;
pub const ROW_STEP: f64 = 36.0;
/// A separator takes this much of the list (a 1 px line in the middle of a short row).
pub const SEP_H: f64 = 9.0;
pub const RADIUS: f64 = 4.0;
/// The light of the row under the pointer (owner 18.12: half as strong again as the original's 0.22).
pub const HOVER: f32 = 0.33;
pub const TEXT_PX: f32 = 14.0;
pub const LEFT: f64 = 10.0;
pub const RIGHT: f64 = 6.0;
/// The mark column (check / radio) and the submenu arrow column.
const MARK_W: f64 = 18.0;
const ARROW_W: f64 = 16.0;
pub const MIN_W: f64 = 160.0;
pub const MAX_W: f64 = 360.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Toggle {
    #[default]
    None,
    Check(bool),
    Radio(bool),
}

/// One node of a dbusmenu layout.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuItem {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub visible: bool,
    pub separator: bool,
    pub toggle: Toggle,
    pub icon_name: String,
    pub submenu: bool,
    pub children: Vec<MenuItem>,
}

impl MenuItem {
    /// Whether a list of its children shows any row ([`MenuView::is_empty`]: a menu without one is not opened).
    pub fn has_rows(&self) -> bool {
        self.children.iter().any(MenuItem::is_row)
    }

    /// Whether the list above shows it as an entry.
    fn is_row(&self) -> bool {
        self.visible && !self.separator
    }
}

/// What the host tells the loop about a menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuEvent {
    /// `GetLayout(parent)` answered: the node `parent` with its subtree.
    Layout { parent: i32, layout: MenuItem },
    /// The node `parent` could not be read. `request`: the reading a click asked for (the number [`super::Host::fetch_menu`] gave it);
    /// `None`: a reading of an open menu that said it changed, nobody waits for it.
    Failed { parent: i32, request: Option<u64>, error: String },
    /// `LayoutUpdated` / `ItemsPropertiesUpdated`: the open menu asks again.
    Changed,
}

// ---------------------------------------------------------------------------------------------------------------
// protocol
// ---------------------------------------------------------------------------------------------------------------

/// `_File` -> `File`, `Save__As` -> `Save_As` (the dbusmenu spec's mnemonic marker).
pub fn strip_mnemonic(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut chars = label.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' {
            if chars.peek() == Some(&'_') {
                out.push('_');
                chars.next();
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub(super) fn unwrap_variant<'a, 'b>(v: &'b Value<'a>) -> &'b Value<'a> {
    match v {
        Value::Value(inner) => unwrap_variant(inner),
        other => other,
    }
}

fn props_of(v: &Value<'_>) -> HashMap<String, Value<'static>> {
    let mut out = HashMap::new();
    if let Value::Dict(d) = unwrap_variant(v) {
        for (k, val) in d.iter() {
            if let Value::Str(key) = unwrap_variant(k)
                && let Ok(owned) = OwnedValue::try_from(unwrap_variant(val))
            {
                out.insert(key.to_string(), Value::from(owned));
            }
        }
    }
    out
}

fn item_from(id: i32, props: &HashMap<String, Value<'static>>, children: Vec<MenuItem>) -> MenuItem {
    let text = |k: &str| match props.get(k) {
        Some(Value::Str(s)) => s.to_string(),
        _ => String::new(),
    };
    let flag = |k: &str, default: bool| match props.get(k) {
        Some(Value::Bool(b)) => *b,
        _ => default,
    };
    let state = matches!(props.get("toggle-state"), Some(Value::I32(1)));
    let toggle = match text("toggle-type").as_str() {
        "checkmark" => Toggle::Check(state),
        "radio" => Toggle::Radio(state),
        _ => Toggle::None,
    };
    MenuItem {
        id,
        label: bounded(&strip_mnemonic(&text("label"))).to_string(),
        enabled: flag("enabled", true),
        visible: flag("visible", true),
        separator: text("type") == "separator",
        toggle,
        icon_name: text("icon-name"),
        submenu: text("children-display") == "submenu" || (!children.is_empty() && id != 0),
        children,
    }
}

/// The most entries one menu may bring (submenus included): what comes after them is not read. A person's menu has tens; the reply of
/// a broken program could have millions, and every one is kept and measured. The depth is bounded by the D-Bus reader itself.
const MAX_ITEMS: usize = 2000;

/// A node of the `av` children list (or the structure itself): `(ia{sv}av)`; `left` = how many more entries this menu may bring.
fn node_from_value(v: &Value<'_>, left: &mut usize) -> Option<MenuItem> {
    *left = left.checked_sub(1)?;
    let Value::Structure(s) = unwrap_variant(v) else { return None };
    let f = s.fields();
    let Some(Value::I32(id)) = f.first().map(unwrap_variant) else { return None };
    let props = props_of(f.get(1)?);
    let mut children = Vec::new();
    if let Some(Value::Array(a)) = f.get(2).map(unwrap_variant) {
        for c in a.iter() {
            if *left == 0 {
                break;
            }
            if let Some(n) = node_from_value(c, left) {
                children.push(n);
            }
        }
    }
    Some(item_from(*id, &props, children))
}

/// The node of a `GetLayout` reply, `(ia{sv}av)`, with its children still dynamic.
type WireNode = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

/// The reply of `GetLayout`: `(u(ia{sv}av))`, a revision and the root node. (The node is a plain structure on the wire, not a variant:
/// reading it as a `Value` fails the signature check, so the top level is typed and only the children, an `av`, are dynamic.)
pub fn layout_from_body(body: &zbus::message::Body) -> Option<MenuItem> {
    let (_revision, (id, props, children)): (u32, WireNode) = body.deserialize().ok()?;
    let props: HashMap<String, Value<'static>> = props.into_iter().map(|(k, v)| (k, Value::from(v))).collect();
    let mut left = MAX_ITEMS;
    let children = children.iter().map_while(|c| (left > 0).then(|| node_from_value(c, &mut left))).flatten().collect();
    Some(item_from(id, &props, children))
}

// ---------------------------------------------------------------------------------------------------------------
// the list the panel draws
// ---------------------------------------------------------------------------------------------------------------

/// One drawn row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// the first row inside a submenu: its title and a way out
    Back(String),
    Item(MenuItem),
    Separator,
}

/// What activating a row does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    Nothing,
    /// send `Event(id, "clicked")` and close the menu
    Click(i32),
    /// open the submenu `id` (ask for it first: `AboutToShow` + `GetLayout(id)`)
    Enter(i32),
    Back,
}

/// The state of an open menu list: the layout, where in it we are, where the pointer is.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuView {
    root: MenuItem,
    /// ids of the submenus entered, outermost first
    stack: Vec<i32>,
    /// the submenu entered last and the reading asked for it, until it has come or failed
    awaited: Option<(i32, u64)>,
    rows: Vec<Row>,
    /// Elided labels for the current rows and logical width.
    labels: Option<(u64, Vec<Option<String>>)>,
    /// where the pointer is, logical px of the window; `None` while it is away or drags the list
    pointer: Option<(f64, f64)>,
    /// the greatest height of the window; rows below it are scrolled to
    limit: Option<u32>,
    /// the width of the window, once it is known
    window_width: Option<u32>,
    scroll: f64,
}

impl MenuView {
    /// The root is the node asked for with 0, whatever id its answer names.
    pub fn new(root: MenuItem) -> MenuView {
        let root = MenuItem { id: 0, ..root };
        let mut view = MenuView { root, stack: Vec::new(), awaited: None, rows: Vec::new(), labels: None, pointer: None, limit: None, window_width: None, scroll: 0.0 };
        view.rebuild_rows();
        view
    }

    /// The node at the end of `stack`, or the last one on the way that is still reached: the list of each node must show the next as a row.
    fn node<'a>(root: &'a MenuItem, stack: &[i32]) -> &'a MenuItem {
        let mut cur = root;
        for id in stack {
            match cur.children.iter().find(|c| c.id == *id && c.is_row()) {
                Some(n) => cur = n,
                None => break,
            }
        }
        cur
    }

    fn node_mut<'a>(root: &'a mut MenuItem, id: i32) -> Option<&'a mut MenuItem> {
        if root.id == id {
            return Some(root);
        }
        root.children.iter_mut().find_map(|c| Self::node_mut(c, id))
    }

    /// The node the list shows now.
    pub fn current(&self) -> &MenuItem {
        Self::node(&self.root, &self.stack)
    }

    /// A `GetLayout(parent)` answer: the children of that node (the whole menu when `parent` is 0, the root). The node itself keeps its id
    /// and its properties, as in the original (`DBusMenuImporter::slotGetLayoutFinished` reads the children only, for the id it asked
    /// with): Qt sends the root of such an answer without any. A menu that changed under the open list keeps the submenu the user is in
    /// while the list above still shows its entry.
    pub fn apply(&mut self, parent: i32, layout: MenuItem) {
        self.awaited.take_if(|(id, _)| *id == parent);
        if parent == 0 {
            self.root.children = layout.children;
        } else if let Some(n) = Self::node_mut(&mut self.root, parent) {
            n.children = layout.children;
            n.submenu |= !n.children.is_empty();
        }
        // leave submenus that are gone or hidden
        while !self.stack.is_empty() && Self::node(&self.root, &self.stack).id != *self.stack.last().unwrap_or(&0) {
            self.leave();
        }
        self.rebuild_rows();
    }

    /// Out of the submenu, by its Back row or because nothing leads to it now: the list above starts from its top, and the scroll of the
    /// submenu ends with it. The caller rebuilds the rows.
    fn leave(&mut self) {
        self.stack.pop();
        self.scroll = 0.0;
    }

    fn rebuild_rows(&mut self) {
        let cur = self.current();
        let mut rows = Vec::new();
        if !self.stack.is_empty() {
            rows.push(Row::Back(cur.label.clone()));
        }
        let mut last_sep = true; // no separator first, none twice in a row (QMenu hides them as well)
        for c in cur.children.iter().filter(|c| c.visible) {
            if c.separator {
                if !last_sep {
                    rows.push(Row::Separator);
                    last_sep = true;
                }
            } else {
                rows.push(Row::Item(c.clone()));
                last_sep = false;
            }
        }
        if matches!(rows.last(), Some(Row::Separator)) {
            rows.pop();
        }
        self.rows = rows;
        self.labels = None;
        self.scroll = self.scroll.min(self.scroll_end());
    }

    /// The fonts changed: the labels are elided again at the next paint.
    pub fn forget_labels(&mut self) {
        self.labels = None;
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows().is_empty()
    }

    /// Rows with their top edge and height, logical px inside the list (below the top pad).
    pub fn row_boxes(rows: &[Row]) -> impl Iterator<Item = (f64, f64)> {
        let mut y = PAD;
        rows.iter().map(move |r| {
            let h = if matches!(r, Row::Separator) { SEP_H } else { ROW_H };
            let b = (y, h);
            y += h + (ROW_STEP - ROW_H);
            b
        })
    }

    /// The height of the list for `rows`.
    pub fn height(rows: &[Row]) -> f64 {
        match Self::row_boxes(rows).last() {
            Some((y, h)) => y + h + PAD,
            None => 2.0 * PAD + ROW_H,
        }
    }

    /// The window is at most `limit` px high (`wayland::menu_view::limit` of its screen).
    pub fn set_limit(&mut self, limit: i32) {
        self.limit = u32::try_from(limit).ok();
        self.scroll = self.scroll.min(self.scroll_end());
    }

    /// The window is `width` px wide: what is beside it is over no row.
    pub fn set_window_width(&mut self, width: u32) {
        self.window_width = Some(width);
    }

    /// The height of the window.
    pub fn window_height(&self) -> u32 {
        let all = Self::height(&self.rows).ceil() as u32;
        self.limit.map_or(all, |l| all.min(l))
    }

    fn scroll_end(&self) -> f64 {
        (Self::height(&self.rows) - f64::from(self.window_height())).max(0.0)
    }

    /// The current scroll in logical px.
    pub fn scroll(&self) -> f64 { self.scroll }

    /// Whether the list extends beyond its window.
    pub fn scrolls(&self) -> bool { self.scroll_end() > 0.0 }

    /// Move the list to `to` logical px, bounded by its content. True when it moved.
    pub fn scroll_to(&mut self, to: f64) -> bool {
        let to = to.clamp(0.0, self.scroll_end());
        std::mem::replace(&mut self.scroll, to) != to
    }

    /// The wheel over the list, one row a step (`steps` > 0: up). True when the list moved.
    pub fn scroll_by(&mut self, steps: f64) -> bool {
        self.scroll_to(self.scroll - steps * ROW_STEP)
    }

    /// The entries of the list, in order: a press and its release mean the same row only while this stays the same.
    pub fn row_ids(&self) -> Vec<Option<i32>> {
        self.rows.iter().map(|r| if let Row::Item(m) = r { Some(m.id) } else { None }).collect()
    }

    /// The row under the point `(x, y)` of the window: the one answer for the light, a press, its release and the wheel. A point outside the
    /// window (a held button is followed there) is over no row.
    pub fn row_at(&self, (x, y): (f64, f64)) -> Option<usize> {
        if x < 0.0 || self.window_width.is_some_and(|w| x >= f64::from(w)) || y < 0.0 || y >= f64::from(self.window_height()) {
            return None;
        }
        // a list that scrolls shows no row over its padding: what is scrolled away there cannot be clicked
        if self.scroll_end() > 0.0 && !(PAD..f64::from(self.window_height()) - PAD).contains(&y) {
            return None;
        }
        let y = y + self.scroll;
        let rows = self.rows();
        Self::row_boxes(rows).position(|(top, h)| y >= top && y < top + h + (ROW_STEP - ROW_H) / 2.0).filter(|i| !matches!(rows[*i], Row::Separator))
    }

    /// The lit row: the one a press at the pointer's place takes, when it can be lit. It is worked out from that place whenever it is
    /// asked for, so no change of the rows, of the scroll or of the limit leaves the light on another row.
    pub fn hover(&self) -> Option<usize> {
        self.row_at(self.pointer?).filter(|i| match &self.rows[*i] {
            Row::Item(m) => m.enabled,
            Row::Back(_) => true,
            Row::Separator => false,
        })
    }

    /// The pointer is at `at` of the window, or over no row of it (`None`: it left, or it drags the list). True when the lit row changed.
    pub fn point_at(&mut self, at: Option<(f64, f64)>) -> bool {
        let before = self.hover();
        self.pointer = at;
        self.hover() != before
    }

    /// Activate row `i` (a tap / click on it).
    pub fn pick(&mut self, i: usize) -> Pick {
        let rows = self.rows();
        match rows.get(i) {
            Some(Row::Back(_)) => {
                self.leave();
                self.rebuild_rows();
                Pick::Back
            }
            Some(Row::Item(m)) if m.enabled && m.submenu => {
                let id = m.id;
                self.stack.push(id);
                self.scroll = 0.0;
                self.rebuild_rows();
                Pick::Enter(id)
            }
            Some(Row::Item(m)) if m.enabled => Pick::Click(m.id),
            _ => Pick::Nothing,
        }
    }

    /// The submenu `parent` was entered and its rows are read by `request`.
    pub fn awaits(&mut self, parent: i32, request: u64) {
        self.awaited = Some((parent, request));
    }

    /// A reading of the node `parent` failed. A submenu that waits for that very reading and has nothing to show is left again (true);
    /// a reading of another node, or one asked for earlier, says nothing about the list on screen.
    pub fn read_failed(&mut self, parent: i32, request: Option<u64>) -> bool {
        if self.awaited.take_if(|(id, asked)| *id == parent && Some(*asked) == request).is_none() {
            return false;
        }
        let shown = self.current();
        shown.id == parent && shown.children.is_empty() && self.depth() > 0 && self.pick(0) == Pick::Back
    }

    /// Width of the list: the widest label plus the columns, clamped.
    pub fn width(&self, fonts: Option<&mut Fonts>) -> f64 {
        let rows = self.rows();
        let mut widest = 0.0f64;
        if let Some(f) = fonts {
            for r in rows {
                let label = match r {
                    Row::Back(t) => format!("‹  {t}"),
                    Row::Item(m) => m.label.clone(),
                    Row::Separator => continue,
                };
                widest = widest.max(f.measure(&label));
            }
        }
        (2.0 * PAD + LEFT + MARK_W + widest + ARROW_W + RIGHT).clamp(MIN_W, MAX_W)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// text
// ---------------------------------------------------------------------------------------------------------------

/// The font of the lists: the application font of the session (`kdeglobals [General] font=`, Inter 10 pt on the owner's machine,
/// which is what a QML `Text` without a family uses), loaded from the file fontconfig names.
pub struct Fonts {
    engine: TextEngine,
    family: String,
}

impl Fonts {
    /// `$SKY_TRAY_FONT` (a font file), else `family` through fontconfig.
    pub fn load(env: &dyn Fn(&str) -> Option<String>, family: &str) -> Result<Fonts, String> {
        let file = match env("SKY_TRAY_FONT").filter(|f| !f.is_empty()) {
            Some(f) => PathBuf::from(f),
            None => {
                let path = SystemFcMatch.file_of(family).map_err(|e| format!("fc-match {family}: {e:?}"))?;
                PathBuf::from(path)
            }
        };
        let engine = TextEngine::new(&[file.as_path()]).map_err(|e| format!("{}: {e}", file.display()))?;
        let family = engine.families().into_iter().next().ok_or_else(|| format!("{}: no family", file.display()))?;
        Ok(Fonts { engine, family })
    }

    fn style(&self, colour: [u8; 4], dpr: f64, opacity: f64) -> TextStyle {
        TextStyle { family: self.family.clone(), size_px: TEXT_PX, colour, tabular_figures: false, bold: false, dpr, opacity }
    }

    /// Logical width of a line.
    pub fn measure(&mut self, text: &str) -> f64 {
        let style = self.style([0, 0, 0, 255], 1.0, 1.0);
        self.engine.shape(text, &style).width
    }

    /// Elide to `max` logical px with an ellipsis (`Text.ElideRight`); the rule is [`elide_right`], shared with the dock.
    pub fn elide(&mut self, text: &str, max: f64) -> String {
        elide_right(text, max, |s| self.measure(s))
    }

    /// Draw one line with its top-left at the logical position (x, y), vertically centred in a row of `row_h`.
    pub fn draw_centered(&mut self, pm: &mut Pixmap, text: &str, colour: [u8; 4], dpr: f64, x: f64, row_top: f64, row_h: f64, opacity: f64) {
        let style = self.style(colour, dpr, opacity);
        let run = self.engine.shape(text, &style);
        let y = row_top + (row_h - run.height) / 2.0;
        self.engine.draw(pm, &run, &style, x, y, Raster::Freetype);
    }
}


// ---------------------------------------------------------------------------------------------------------------
// painting
// ---------------------------------------------------------------------------------------------------------------

fn fill_rect(pm: &mut Pixmap, x: f64, y: f64, w: f64, h: f64, rgb: (u8, u8, u8), alpha: f32) {
    let Some(rect) = SkRect::from_xywh(x as f32, y as f32, w as f32, h as f32) else { return };
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(rgb.0, rgb.1, rgb.2, (alpha * 255.0).round() as u8));
    paint.anti_alias = false;
    pm.fill_rect(rect, &paint, Transform::identity(), None);
}

/// A rounded rectangle (device px) filled with `rgb` at `alpha`.
pub fn fill_round(pm: &mut Pixmap, x: f64, y: f64, w: f64, h: f64, r: f64, rgb: (u8, u8, u8), alpha: f32) {
    fill_round_moved(pm, x, y, w, h, r, rgb, alpha, Transform::identity());
}

/// The same, moved by `by` after its outline is made.
fn fill_round_moved(pm: &mut Pixmap, x: f64, y: f64, w: f64, h: f64, r: f64, rgb: (u8, u8, u8), alpha: f32, by: Transform) {
    let (x, y, w, h) = (x as f32, y as f32, w as f32, h as f32);
    let r = (r as f32).min(w / 2.0).min(h / 2.0);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    let Some(path) = pb.finish() else { return };
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(rgb.0, rgb.1, rgb.2, (alpha * 255.0).round() as u8));
    paint.anti_alias = true;
    pm.fill_path(&path, &paint, FillRule::Winding, by, None);
}

fn stroke_path(pm: &mut Pixmap, path: &tiny_skia::Path, rgb: (u8, u8, u8), alpha: f32, width: f32, by: Transform) {
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(rgb.0, rgb.1, rgb.2, (alpha * 255.0).round() as u8));
    paint.anti_alias = true;
    let stroke = Stroke { width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
    pm.stroke_path(path, &paint, &stroke, by, None);
}

/// What a pixmap shows of the list.
#[derive(Clone, Debug, PartialEq)]
struct Part {
    rows: Range<usize>,
    /// the line of the list, device px, that is the first one of the pixmap
    top: f64,
    /// the same line in logical px
    text_top: f64,
    /// how many lines, device px
    height: u32,
}

impl MenuView {
    fn cache_labels(&mut self, width: f64, fonts: &mut Fonts) {
        if self.labels.as_ref().is_some_and(|(cached, _)| *cached == width.to_bits()) {
            return;
        }
        let inner_w = width - 2.0 * PAD;
        let labels = self.rows.iter().map(|row| match row {
            Row::Back(title) => Some(fonts.elide(title, inner_w - LEFT - MARK_W - RIGHT)),
            Row::Item(item) => {
                let room = inner_w - LEFT - MARK_W - RIGHT - if item.submenu { ARROW_W } else { 0.0 };
                Some(fonts.elide(&item.label, room))
            }
            Row::Separator => None,
        }).collect();
        self.labels = Some((width.to_bits(), labels));
    }

    /// The height of the whole list, device px.
    fn device_height(&self, dpr: f64) -> f64 {
        (Self::height(&self.rows) * dpr).ceil()
    }

    /// The rows that reach into a window `h` device px high between its paddings, each of them whole, and the lines they and that part
    /// of the window take. However long the list is, this is the window, the two rows it cuts and
    /// a few lines more at most.
    fn part_shown(&self, dpr: f64, h: f64) -> Part {
        let up = (self.scroll * dpr).round();
        let (from, to) = (up + PAD * dpr, up + h - PAD * dpr);
        // a row that touches the part by a fraction of a px has a line in it
        let above = Self::row_boxes(&self.rows).take_while(|(top, h)| (top + h) * dpr <= from - 1.0).count();
        let (mut end, mut top, mut bottom) = (above, from.floor(), to.ceil());
        for (row_top, row_h) in Self::row_boxes(&self.rows).skip(above).take_while(|(top, _)| top * dpr < to + 1.0) {
            end += 1;
            top = top.min((row_top * dpr).floor());
            bottom = bottom.max(((row_top + row_h) * dpr).ceil());
        }
        // the text is placed in logical px: the first line is one that is whole in them too, so that no letter falls on another fraction
        let whole = (1..=120).map(f64::from).find(|px| (px * dpr - (px * dpr).round()).abs() < 1e-6).unwrap_or(1.0);
        let steps = (top / (whole * dpr).round()).floor();
        let top = steps * (whole * dpr).round();
        Part { rows: above..end, top, text_top: steps * whole, height: (bottom - top).max(1.0) as u32 }
    }

    /// Paint the whole list into `pm` (device px; `size` is the logical size the popup has). Background, 1 device px border, rows.
    pub fn paint(&mut self, pm: &mut Pixmap, dpr: f64, size: (f64, f64), look: &Look, fonts: Option<&mut Fonts>) {
        let mut fonts = fonts;
        if let Some(f) = fonts.as_deref_mut() {
            self.cache_labels(size.0, f);
        }
        look.paint_frame(pm);
        if self.scroll_end() > 0.0 {
            // the rows the window shows go to a sheet; the window takes from it what is inside its padding, and a mark says where that is
            let (pad, h) = (PAD * dpr, f64::from(pm.height()));
            let shown = self.part_shown(dpr, h);
            let Some(mut sheet) = Pixmap::new(pm.width(), shown.height) else { return };
            self.paint_rows(&mut sheet, dpr, size, look, fonts, &shown);
            let up = (self.scroll * dpr).round();
            if let Some(part) = SkRect::from_xywh(0.0, pad as f32, pm.width() as f32, (h - 2.0 * pad) as f32) {
                let paint = Paint {
                    shader: tiny_skia::Pattern::new(sheet.as_ref(), tiny_skia::SpreadMode::Pad, tiny_skia::FilterQuality::Nearest, 1.0, Transform::from_translate(0.0, (shown.top - up) as f32)),
                    anti_alias: false,
                    ..Paint::default()
                };
                pm.fill_rect(part, &paint, Transform::identity(), None);
            }
            let track = h - 2.0 * pad;
            let mark = (track * h / self.device_height(dpr)).max(18.0 * dpr);
            let at = pad + (track - mark) * self.scroll / self.scroll_end();
            fill_round(pm, f64::from(pm.width()) - 5.0 * dpr, at, 3.0 * dpr, mark, 1.5 * dpr, (look.text.0, look.text.1, look.text.2), 0.4);
            return;
        }
        let whole = Part { rows: 0..self.rows.len(), top: 0.0, text_top: 0.0, height: pm.height() };
        self.paint_rows(pm, dpr, size, look, fonts, &whole);
    }

    /// Paint the rows of `part` into `pm`, whose first line is `part.top` of the list. An outline is made where the row stands in the list and
    /// moved by whole px afterwards: its edges fall on the same fractions of a px whatever the part is.
    fn paint_rows(&self, pm: &mut Pixmap, dpr: f64, size: (f64, f64), look: &Look, mut fonts: Option<&mut Fonts>, part: &Part) {
        let rows = self.rows();
        let by = Transform::from_translate(0.0, -part.top as f32);
        let labels = self.labels.as_ref().map(|(_, labels)| labels.as_slice());
        let d = |v: f64| v * dpr;
        let text = [look.text.0, look.text.1, look.text.2, 255];
        let light = (look.light.0, look.light.1, look.light.2);
        let ink = (look.text.0, look.text.1, look.text.2);
        let inner_w = size.0 - 2.0 * PAD;
        let lit = self.hover();
        if rows.is_empty() {
            return;
        }
        for (i, (row, (top, h))) in rows.iter().zip(Self::row_boxes(rows)).enumerate().take(part.rows.end).skip(part.rows.start) {
            let hovered = lit == Some(i);
            match row {
                Row::Separator => {
                    fill_rect(pm, d(PAD + 2.0), d(top + (h - 1.0) / 2.0).round() - part.top, d(inner_w - 4.0), (dpr).round().max(1.0), (look.border.0, look.border.1, look.border.2), 1.0);
                }
                Row::Back(_) => {
                    if hovered {
                        fill_round_moved(pm, d(PAD), d(top), d(inner_w), d(h), d(RADIUS), light, HOVER, by);
                    }
                    let mut p = PathBuilder::new();
                    let (cx, cy) = (d(PAD + LEFT + 4.0), d(top + h / 2.0));
                    p.move_to(cx as f32 + d(3.0) as f32, cy as f32 - d(5.0) as f32);
                    p.line_to(cx as f32 - d(2.0) as f32, cy as f32);
                    p.line_to(cx as f32 + d(3.0) as f32, cy as f32 + d(5.0) as f32);
                    if let Some(path) = p.finish() {
                        stroke_path(pm, &path, ink, 0.8, (1.6 * dpr) as f32, by);
                    }
                    if let Some(f) = fonts.as_deref_mut()
                        && let Some(label) = labels.and_then(|labels| labels[i].as_deref()) {
                        f.draw_centered(pm, label, text, dpr, PAD + LEFT + MARK_W, top - part.text_top, h, 0.8);
                    }
                }
                Row::Item(m) => {
                    if hovered {
                        fill_round_moved(pm, d(PAD), d(top), d(inner_w), d(h), d(RADIUS), light, HOVER, by);
                    }
                    let alpha = if m.enabled { 1.0 } else { 0.4 };
                    let (cx, cy) = (d(PAD + LEFT + MARK_W / 2.0 - 2.0), d(top + h / 2.0));
                    match m.toggle {
                        Toggle::Check(true) => {
                            let mut p = PathBuilder::new();
                            p.move_to(cx as f32 - d(4.5) as f32, cy as f32);
                            p.line_to(cx as f32 - d(1.5) as f32, cy as f32 + d(3.5) as f32);
                            p.line_to(cx as f32 + d(5.0) as f32, cy as f32 - d(4.0) as f32);
                            if let Some(path) = p.finish() {
                                stroke_path(pm, &path, ink, alpha, (1.8 * dpr) as f32, by);
                            }
                        }
                        Toggle::Radio(true) => {
                            if let Some(c) = tiny_skia::PathBuilder::from_circle(cx as f32, cy as f32, d(3.5) as f32) {
                                let mut paint = Paint::default();
                                paint.set_color(Color::from_rgba8(ink.0, ink.1, ink.2, (alpha * 255.0) as u8));
                                paint.anti_alias = true;
                                pm.fill_path(&c, &paint, FillRule::Winding, by, None);
                            }
                        }
                        _ => {}
                    }
                    if let Some(f) = fonts.as_deref_mut()
                        && let Some(label) = labels.and_then(|labels| labels[i].as_deref()) {
                        f.draw_centered(pm, label, text, dpr, PAD + LEFT + MARK_W, top - part.text_top, h, f64::from(alpha));
                    }
                    if m.submenu {
                        let (ax, ay) = (d(PAD + inner_w - RIGHT - 6.0), d(top + h / 2.0));
                        let mut p = PathBuilder::new();
                        p.move_to(ax as f32 - d(2.0) as f32, ay as f32 - d(5.0) as f32);
                        p.line_to(ax as f32 + d(3.0) as f32, ay as f32);
                        p.line_to(ax as f32 - d(2.0) as f32, ay as f32 + d(5.0) as f32);
                        if let Some(path) = p.finish() {
                            stroke_path(pm, &path, ink, 0.8 * alpha, (1.6 * dpr) as f32, by);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::elide::ELIDE_INPUT_MAX;

    #[test]
    fn scroll_to_clamps_and_reports_movement() {
        let children = (0..20).map(|id| MenuItem { id, label: format!("Item {id}"), enabled: true, visible: true, ..MenuItem::default() }).collect();
        let mut view = MenuView::new(MenuItem { children, ..MenuItem::default() });
        view.set_limit(150);
        assert!(view.scrolls());
        assert_eq!(view.scroll(), 0.0);
        assert!(!view.scroll_to(-20.0));
        assert!(view.scroll_to(40.0));
        assert_eq!(view.scroll(), 40.0);
        assert!(!view.scroll_to(40.0));
        assert!(view.scroll_to(f64::MAX));
        assert_eq!(view.scroll(), view.scroll_end());
        assert!(!view.scroll_to(f64::MAX));
    }

    // P4-3: the longest prefix that fits, found by halving; a label longer than any row is cut where it enters
    #[test]
    fn elide_keeps_the_longest_prefix_that_fits() {
        // the font of this machine's fontconfig (as the neighbouring test): without one there is nothing to measure
        let Ok(mut fonts) = Fonts::load(&|k| std::env::var(k).ok(), "Noto Sans") else { return };
        assert_eq!(fonts.elide("short", 1000.0), "short");
        let text = "The quick brown fox jumps over the lazy dog";
        let max = fonts.measure(text) * 0.5;
        let cut = fonts.elide(text, max);
        let kept = cut.chars().count() - 1;
        assert!(cut.ends_with('…') && text.starts_with(cut.trim_end_matches('…')), "{cut}");
        assert!(fonts.measure(&cut) <= max, "the result fits");
        let one_more: String = text.chars().take(kept + 1).collect::<String>() + "…";
        assert!(fonts.measure(&one_more) > max, "and one character more would not");
        assert_eq!(fonts.elide(text, 0.0), "…");
        let long = "w".repeat(100_000);
        let cut = fonts.elide(&long, 1.0e9);
        assert_eq!(cut.chars().count(), ELIDE_INPUT_MAX + 1, "a label is laid out up to the input bound, then the ellipsis");
    }
    use zbus::zvariant::Structure;

    fn leaf(id: i32, label: &str) -> MenuItem {
        MenuItem { id, label: label.into(), enabled: true, visible: true, ..MenuItem::default() }
    }

    fn sep(id: i32) -> MenuItem {
        MenuItem { id, separator: true, enabled: true, visible: true, ..MenuItem::default() }
    }

    fn sample() -> MenuItem {
        let sub = MenuItem { id: 10, label: "More".into(), enabled: true, visible: true, submenu: true, children: vec![leaf(11, "Inner A"), leaf(12, "Inner B")], ..MenuItem::default() };
        MenuItem { id: 0, enabled: true, visible: true, children: vec![sep(1), leaf(2, "Open"), sep(3), sep(4), sub, leaf(5, "Quit"), sep(6)], ..MenuItem::default() }
    }

    // the menu is read again because it changed, and meanwhile the person enters a submenu that has no rows yet
    #[test]
    fn only_the_reading_a_submenu_waits_for_leaves_it_when_it_fails() {
        let empty = |id: i32| MenuItem { id, label: "Later".into(), enabled: true, visible: true, submenu: true, ..MenuItem::default() };
        let mut view = MenuView::new(MenuItem { id: 0, enabled: true, visible: true, children: vec![leaf(2, "Open"), empty(10)], ..MenuItem::default() });
        assert_eq!(view.pick(1), Pick::Enter(10));
        view.awaits(10, 7);
        // the root's reading, a submenu entered before, an earlier reading of this one
        for (parent, request) in [(0, None), (10, None), (0, Some(6)), (11, Some(7)), (10, Some(6))] {
            assert!(!view.read_failed(parent, request), "{parent} {request:?}");
            assert_eq!((view.current().id, view.depth()), (10, 1));
        }
        assert!(view.read_failed(10, Some(7)));
        assert_eq!(view.depth(), 0);
        assert!(!view.read_failed(10, Some(7)), "told twice");

        // the rows came: a failure told after them is of no reading that is waited for
        assert_eq!(view.pick(1), Pick::Enter(10));
        view.awaits(10, 8);
        view.apply(10, MenuItem { children: vec![leaf(11, "Inner")], ..empty(10) });
        assert!(!view.read_failed(10, Some(8)));
        assert_eq!(view.current().children.len(), 1);

        // the person went back before it failed
        view.awaits(10, 9);
        assert_eq!(view.pick(0), Pick::Back);
        assert!(!view.read_failed(10, Some(9)));
        assert_eq!((view.current().id, view.depth()), (0, 0));
    }

    /// The wire form of a `GetLayout` reply, `(u(ia{sv}av))`, as dbusmenu-qt and libdbusmenu send it.
    #[test]
    fn a_get_layout_reply_of_the_wire_becomes_the_tree() {
        let child = |id: i32, label: &str| {
            let mut props: HashMap<String, OwnedValue> = HashMap::new();
            props.insert("label".into(), OwnedValue::try_from(Value::from(label)).expect("label"));
            OwnedValue::try_from(Value::Structure(Structure::from((id, props, Vec::<OwnedValue>::new())))).expect("child")
        };
        let body = (7u32, (0i32, HashMap::<String, OwnedValue>::new(), vec![child(1, "_Open"), child(2, "Quit")]));
        let msg = zbus::Message::signal("/Menu", "com.canonical.dbusmenu", "X").expect("signal").build(&body).expect("message");
        let tree = layout_from_body(&msg.body()).expect("understood");
        assert_eq!(tree.id, 0);
        assert_eq!(tree.children.iter().map(|c| (c.id, c.label.as_str())).collect::<Vec<_>>(), [(1, "Open"), (2, "Quit")]);
    }

    #[test]
    fn a_label_is_bounded_where_it_enters_the_menu() {
        let child = |id: i32, label: &str| {
            let mut props: HashMap<String, OwnedValue> = HashMap::new();
            props.insert("label".into(), OwnedValue::try_from(Value::from(label)).expect("label"));
            OwnedValue::try_from(Value::Structure(Structure::from((id, props, Vec::<OwnedValue>::new())))).expect("child")
        };
        let long = "w".repeat(100_000);
        let body = (7u32, (0i32, HashMap::<String, OwnedValue>::new(), vec![child(1, &long), child(2, "_Open")]));
        let msg = zbus::Message::signal("/Menu", "com.canonical.dbusmenu", "X").expect("signal").build(&body).expect("message");
        let tree = layout_from_body(&msg.body()).expect("understood");
        assert_eq!(tree.children[0].label.chars().count(), ELIDE_INPUT_MAX + 1);
        assert_eq!(tree.children[1].label, "Open");
    }

    #[test]
    fn mnemonics_are_stripped_and_double_underscore_is_literal() {
        assert_eq!(strip_mnemonic("_File"), "File");
        assert_eq!(strip_mnemonic("Save__As"), "Save_As");
        assert_eq!(strip_mnemonic("Plain"), "Plain");
        assert_eq!(strip_mnemonic("a_b_c"), "abc");
    }

    #[test]
    fn rows_hide_invisible_items_and_stray_separators() {
        let mut m = sample();
        m.children[1].visible = false; // Open
        let v = MenuView::new(m);
        let kinds: Vec<String> = v
            .rows()
            .iter()
            .map(|r| match r {
                Row::Item(i) => i.label.clone(),
                Row::Separator => "-".into(),
                Row::Back(_) => "<".into(),
            })
            .collect();
        // leading separator dropped, the two in a row collapse, the trailing one dropped
        assert_eq!(kinds, ["More", "Quit"]);
        let v = MenuView::new(sample());
        let kinds: Vec<String> = v.rows().iter().map(|r| if let Row::Item(i) = r { i.label.clone() } else { "-".into() }).collect();
        assert_eq!(kinds, ["Open", "-", "More", "Quit"]);
    }

    /// The middle of row `i`, where the window shows it.
    fn over(v: &MenuView, i: usize) -> Option<(f64, f64)> {
        let (top, h) = MenuView::row_boxes(v.rows()).nth(i)?;
        Some((20.0, top + h / 2.0 - v.scroll()))
    }

    fn long(n: i32) -> MenuItem {
        let mut m = sample();
        m.children = (1..=n).map(|id| leaf(id, &format!("Entry {id}"))).collect();
        m
    }

    #[test]
    fn a_long_menu_keeps_its_limit_and_scrolls() {
        let mut v = MenuView::new(long(30));
        let all = v.window_height();
        assert!(!v.scroll_by(-3.0), "without a limit there is nothing to scroll");
        v.set_limit(384);
        assert_eq!(v.window_height(), 384);
        assert_eq!(v.row_at((20.0, PAD + 1.0)), Some(0));
        assert!(v.scroll_by(-2.0));
        assert_eq!(v.row_at((20.0, PAD + 1.0)), Some(2), "two rows down");
        assert!(v.scroll_by(-100.0));
        assert_eq!(v.row_at((20.0, 384.0 - PAD - 2.0)), Some(29), "the last row is reached");
        assert!(!v.scroll_by(-1.0), "the end");
        v.apply(0, long(3));
        assert_eq!((v.window_height(), v.row_at((20.0, PAD + 1.0))), (MenuView::height(v.rows()).ceil() as u32, Some(0)), "a shorter menu is whole");
        v.set_limit(384);
        v.scroll_by(-2.0);
        assert_eq!((v.row_at((20.0, 3.0)), v.row_at((20.0, 384.0 - 3.0))), (None, None), "rows scrolled under the padding are not clicked");
        assert!(all > 384);
    }

    #[test]
    fn a_scrolled_menu_paints_the_rows_it_shows() {
        let look = Look::default();
        let paint = |hover: usize, steps: f64| {
            let mut v = MenuView::new(long(30));
            v.set_limit(384);
            v.scroll_by(steps);
            v.point_at(over(&v, hover));
            let mut pm = Pixmap::new(260, 384).expect("pixmap");
            v.paint(&mut pm, 1.0, (260.0, 384.0), &look, None);
            pm
        };
        assert!(paint(1, 0.0) != paint(29, 0.0), "the lit row is seen");
        assert!(paint(0, -5.0) == paint(29, -5.0), "neither row is in the window: the pictures are equal");
        assert!(paint(5, -5.0) != paint(29, -5.0));
    }

    /// The picture as it was made before only the shown rows were drawn: a sheet of the whole list, and the window's part of it.
    fn paint_whole(v: &mut MenuView, pm: &mut Pixmap, dpr: f64, size: (f64, f64), look: &Look, mut fonts: Option<&mut Fonts>) {
        if let Some(f) = fonts.as_deref_mut() {
            v.cache_labels(size.0, f);
        }
        look.paint_frame(pm);
        let whole = Part { rows: 0..v.rows.len(), top: 0.0, text_top: 0.0, height: (MenuView::height(&v.rows) * dpr).ceil() as u32 };
        let mut sheet = Pixmap::new(pm.width(), whole.height).expect("sheet");
        v.paint_rows(&mut sheet, dpr, size, look, fonts, &whole);
        let (pad, h) = (PAD * dpr, f64::from(pm.height()));
        let up = (v.scroll * dpr).round();
        let part = SkRect::from_xywh(0.0, pad as f32, pm.width() as f32, (h - 2.0 * pad) as f32).expect("part");
        let paint = Paint {
            shader: tiny_skia::Pattern::new(sheet.as_ref(), tiny_skia::SpreadMode::Pad, tiny_skia::FilterQuality::Nearest, 1.0, Transform::from_translate(0.0, -up as f32)),
            anti_alias: false,
            ..Paint::default()
        };
        pm.fill_rect(part, &paint, Transform::identity(), None);
        let track = h - 2.0 * pad;
        let mark = (track * h / f64::from(sheet.height())).max(18.0 * dpr);
        let at = pad + (track - mark) * v.scroll / v.scroll_end();
        fill_round(pm, f64::from(pm.width()) - 5.0 * dpr, at, 3.0 * dpr, mark, 1.5 * dpr, (look.text.0, look.text.1, look.text.2), 0.4);
    }

    /// 30 rows of every kind.
    fn mixed() -> Vec<MenuItem> {
        (1..=30)
            .map(|id| match id % 7 {
                1 => MenuItem { toggle: Toggle::Check(true), ..leaf(id, &format!("Check {id}")) },
                2 => MenuItem { toggle: Toggle::Radio(true), ..leaf(id, &format!("Radio {id}")) },
                3 => MenuItem { submenu: true, ..leaf(id, &format!("Submenu {id}")) },
                4 => MenuItem { enabled: false, ..leaf(id, &format!("Disabled {id}")) },
                5 if id == 12 => sep(id),
                _ => leaf(id, &format!("Entry {id} gjpqy")),
            })
            .collect()
    }

    #[test]
    fn the_shown_rows_alone_make_the_picture_the_whole_list_made() {
        let look = Look::default();
        let mut loaded: Vec<Option<Fonts>> = ["Noto Sans", "Inter"].map(|family| Fonts::load(&|k| std::env::var(k).ok(), family).ok()).into_iter().filter(Option::is_some).collect();
        loaded.push(None);
        let mut wrong = Vec::new();
        for dpr in [1.0, 1.4] {
            let size = (260.0, 384.0);
            let new = || Pixmap::new((size.0 * dpr) as u32, (size.1 * dpr) as u32).expect("pixmap");
            // a submenu: its Back row is one of the kinds
            let entry = MenuItem { submenu: true, children: mixed(), ..leaf(100, "More") };
            let mut v = MenuView::new(MenuItem { children: vec![entry], ..sample() });
            v.set_limit(384);
            assert_eq!(v.pick(0), Pick::Enter(100));
            for to in [0.0, 37.3, f64::MAX] {
                v.scroll_to(to);
                // the first row of the window, which is cut when the list is scrolled
                v.point_at(Some((20.0, 8.0)));
                assert!(v.hover().is_some());
                for fonts in &mut loaded {
                    let (mut now, mut before) = (new(), new());
                    v.paint(&mut now, dpr, size, &look, fonts.as_mut());
                    paint_whole(&mut v, &mut before, dpr, size, &look, fonts.as_mut());
                    let differ = now.pixels().iter().zip(before.pixels()).filter(|(a, b)| a != b).count();
                    if differ > 0 {
                        wrong.push(format!("dpr {dpr} scroll {} font {:?}: {differ} px", v.scroll(), fonts.as_ref().map(|f| &f.family)));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{} pictures differ:\n{}", wrong.len(), wrong.join("\n"));
    }

    // one px of a row in Inter was another one while the part began at a line that is no whole logical px
    #[test]
    fn a_row_is_drawn_the_same_in_every_part_of_the_list() {
        let (look, dpr, size) = (Look::default(), 1.4, (200.0, 384.0));
        for family in ["Inter", "Noto Sans"] {
            let Ok(mut fonts) = Fonts::load(&|k| std::env::var(k).ok(), family) else { continue };
            let mut v = MenuView::new(long(60));
            v.set_limit(384);
            v.cache_labels(size.0, &mut fonts);
            let mut draw = |v: &MenuView, part: &Part| {
                let mut pm = Pixmap::new((size.0 * dpr) as u32, part.height).expect("pixmap");
                v.paint_rows(&mut pm, dpr, size, &look, Some(&mut fonts), part);
                pm
            };
            let whole = draw(&v, &Part { rows: 0..60, top: 0.0, text_top: 0.0, height: v.device_height(dpr) as u32 });
            let line = whole.width() as usize * 4;
            for to in [0.0, 100.1, 500.3, 1500.0] {
                v.scroll_to(to);
                let part = v.part_shown(dpr, (size.1 * dpr).ceil());
                let pm = draw(&v, &part);
                for (i, (top, h)) in MenuView::row_boxes(v.rows()).enumerate().filter(|(i, _)| part.rows.contains(i)) {
                    let (from, to, up) = ((top * dpr).floor() as usize, ((top + h) * dpr).ceil() as usize, part.top as usize);
                    assert!(whole.data()[from * line..to * line] == pm.data()[(from - up) * line..(to - up) * line], "{family}, row {i} of the part {part:?}");
                }
            }
        }
    }

    #[test]
    fn a_window_draws_the_rows_it_can_hold_and_the_two_cut_ones() {
        let mut v = MenuView::new(long(2000));
        v.set_limit(384);
        let (dpr, h) = (1.4, (384.0f64 * 1.4).ceil());
        let holds = ((384.0 - 2.0 * PAD) / ROW_STEP).floor() as usize;
        for to in [0.0, 37.3, 36_000.0, 50_123.4, f64::MAX] {
            v.scroll_to(to);
            let part = v.part_shown(dpr, h);
            assert!(part.rows.len() <= holds + 2, "scroll {to}: {:?}", part.rows);
            assert!(f64::from(part.height) <= h + 2.0 * ROW_STEP * dpr, "scroll {to}: {} lines", part.height);
            // none is missed
            let (from, end) = (v.scroll() + PAD, v.scroll() + 384.0 - PAD);
            for (i, (top, rh)) in MenuView::row_boxes(v.rows()).enumerate() {
                assert!(part.rows.contains(&i) || top + rh <= from || top >= end, "scroll {to}: row {i} is not drawn");
            }
        }
        v.scroll_to(0.0);
        assert_eq!((v.device_height(dpr), v.part_shown(dpr, h)), (100_814.0, Part { rows: 0..11, top: 7.0, text_top: 5.0, height: 553 }));
    }

    #[test]
    fn a_menu_brings_no_more_entries_than_the_bound() {
        let leaf = |id: i32| Value::from((id, HashMap::<String, Value<'_>>::new(), Vec::<Value<'_>>::new()));
        let tree = Value::from((0i32, HashMap::<String, Value<'_>>::new(), (1..=50).map(leaf).collect::<Vec<_>>()));
        assert_eq!(node_from_value(&tree, &mut 11).expect("tree").children.len(), 10);
        assert_eq!(node_from_value(&tree, &mut MAX_ITEMS.clone()).expect("tree").children.len(), 50);
    }

    #[test]
    fn picks_click_enter_back_and_ignore_disabled() {
        let mut v = MenuView::new(sample());
        let root_rows = v.rows().to_vec();
        assert_eq!(v.pick(0), Pick::Click(2));
        assert_eq!(v.pick(1), Pick::Nothing, "a separator");
        assert_eq!(v.pick(2), Pick::Enter(10));
        assert_eq!(v.depth(), 1);
        let labels: Vec<String> = v.rows().iter().map(|r| match r { Row::Back(t) => format!("<{t}"), Row::Item(i) => i.label.clone(), Row::Separator => "-".into() }).collect();
        assert_eq!(labels, ["<More", "Inner A", "Inner B"]);
        assert_eq!(v.pick(2), Pick::Click(12));
        assert_eq!(v.pick(0), Pick::Back);
        assert_eq!(v.depth(), 0);
        assert_eq!(v.rows(), root_rows, "Back restores the root's filtered rows");
        let mut m = sample();
        m.children[1].enabled = false;
        let mut v = MenuView::new(m);
        assert_eq!(v.pick(0), Pick::Nothing, "disabled");
        assert!(!v.point_at(over(&v, 0)), "a disabled row does not light");
        assert!(v.point_at(over(&v, 2)));
        assert!(!v.point_at(over(&v, 2)));
        assert!(v.point_at(None));
    }

    #[test]
    fn geometry_follows_the_dock_list_rows() {
        let view = MenuView::new(sample());
        let boxes: Vec<(f64, f64)> = MenuView::row_boxes(view.rows()).collect();
        assert_eq!(boxes[0], (6.0, 34.0));
        assert_eq!(boxes[1], (42.0, 9.0), "a separator after a 36 px step");
        assert_eq!(boxes[2], (42.0 + 9.0 + 2.0, 34.0));
        // two item rows: 6 + 34 + 2 + 34 + 6 = 82 = the dock list's `max(34, 36 * n - 2) + 2 * pad`
        let two = vec![Row::Item(leaf(1, "a")), Row::Item(leaf(2, "b"))];
        assert_eq!(MenuView::height(&two), 82.0);
        let v = MenuView::new(sample());
        assert_eq!(v.row_at((20.0, 20.0)), Some(0));
        assert_eq!(v.row_at((20.0, 46.0)), None, "the separator is not a target");
        assert_eq!(v.row_at((20.0, 2.0)), None, "the top pad");
    }

    #[test]
    fn a_point_outside_the_window_is_over_no_row() {
        let mut v = MenuView::new(sample());
        assert_eq!(v.row_at((5000.0, 20.0)), Some(0), "no window yet");
        v.set_window_width(200);
        for (x, row) in [(-5.0, None), (-0.1, None), (0.0, Some(0)), (199.9, Some(0)), (200.0, None), (205.0, None)] {
            assert_eq!(v.row_at((x, 20.0)), row, "{x}");
        }
        for y in [-20.0, f64::from(v.window_height()) + 20.0] {
            assert_eq!(v.row_at((20.0, y)), None, "{y}");
        }
        // the light goes by the same answer: a held button is followed beside the window, and the window may become narrower
        assert!(v.point_at(Some((150.0, 20.0))));
        assert!(v.point_at(Some((205.0, 20.0))));
        assert_eq!(v.hover(), None);
        assert!(v.point_at(Some((150.0, 20.0))));
        v.set_window_width(140);
        assert_eq!(v.hover(), None);
    }

    #[test]
    fn a_layout_answer_replaces_its_subtree_and_leaves_submenus_that_vanished() {
        let mut v = MenuView::new(sample());
        v.pick(2); // enter More
        v.apply(10, MenuItem { id: 10, label: "More".into(), enabled: true, visible: true, children: vec![leaf(13, "Only")], ..MenuItem::default() });
        assert_eq!(v.depth(), 1, "still inside More");
        assert_eq!(v.rows(), [Row::Back("More".into()), Row::Item(leaf(13, "Only"))]);
        v.apply(0, MenuItem { id: 0, enabled: true, visible: true, children: vec![leaf(2, "Open")], ..MenuItem::default() });
        assert_eq!(v.depth(), 0, "the submenu is gone: back to the top");
        assert_eq!(v.rows(), [Row::Item(leaf(2, "Open"))]);
    }

    // Qt answers `GetLayout(id)` with a root that has the id and no properties; a broken program may name another id
    #[test]
    fn the_answer_for_a_submenu_brings_its_children_and_leaves_the_entry_as_it_is() {
        let answer = |id: i32| item_from(id, &HashMap::new(), vec![leaf(13, "Only")]);
        for id in [10, 0, 77] {
            let mut v = MenuView::new(sample());
            assert_eq!(v.pick(2), Pick::Enter(10));
            v.apply(10, answer(id));
            assert_eq!(v.rows(), [Row::Back("More".into()), Row::Item(leaf(13, "Only"))], "answered as {id}");
            assert_eq!((v.depth(), v.current().id), (1, 10), "answered as {id}");
            assert_eq!((v.pick(0), v.pick(2)), (Pick::Back, Pick::Enter(10)), "the entry is asked for by its own id");
        }
        let entry = MenuItem { enabled: false, toggle: Toggle::Check(true), icon_name: "folder".into(), ..leaf(10, "More") };
        let mut v = MenuView::new(MenuItem { children: vec![entry.clone()], ..sample() });
        v.apply(10, answer(10));
        assert_eq!(v.rows(), [Row::Item(MenuItem { submenu: true, children: vec![leaf(13, "Only")], ..entry.clone() })], "it has children now");
        v.apply(10, MenuItem { children: Vec::new(), ..answer(10) });
        assert_eq!(v.rows(), [Row::Item(MenuItem { submenu: true, ..entry })], "it was a submenu");
    }

    #[test]
    fn the_root_is_the_node_asked_for_with_0_whatever_its_answer_calls_it() {
        let mut v = MenuView::new(MenuItem { id: 5, ..sample() });
        assert_eq!(v.current().id, 0);
        v.apply(0, MenuItem { id: 7, children: vec![leaf(2, "Open")], ..sample() });
        assert_eq!((v.current().id, v.rows()), (0, &[Row::Item(leaf(2, "Open"))][..]));
    }

    #[test]
    fn a_row_that_cannot_be_lit_loses_the_light_when_the_menu_changes_under_it() {
        let menu = |children: Vec<MenuItem>| MenuItem { id: 0, enabled: true, visible: true, children, ..MenuItem::default() };
        let lit_at = |y: f64, children: Vec<MenuItem>| {
            let mut v = MenuView::new(menu(vec![leaf(1, "a"), leaf(2, "b"), leaf(3, "c")]));
            assert!(v.point_at(Some((20.0, y))));
            assert_eq!(v.hover(), Some(2));
            v.apply(0, menu(children));
            v.hover()
        };
        let lit_after = |children: Vec<MenuItem>| lit_at(100.0, children);
        assert_eq!(lit_after(vec![leaf(1, "a"), leaf(2, "b"), MenuItem { enabled: false, ..leaf(3, "c") }]), None, "disabled now");
        assert_eq!(lit_at(80.0, vec![leaf(1, "a"), leaf(2, "b"), sep(4), leaf(3, "c")]), None, "a separator now");
        assert_eq!(lit_after(vec![leaf(1, "a"), sep(4), leaf(2, "b"), leaf(3, "c")]), Some(3), "the row a press takes, not the one that has its number now");
        assert_eq!(lit_after(vec![leaf(1, "a"), leaf(2, "b"), sep(4), leaf(3, "c")]), Some(3), "the entry stands lower and is under the pointer still");
        assert_eq!(lit_after(vec![leaf(1, "a")]), None, "no such row now");
        assert_eq!(lit_after(vec![leaf(1, "a"), leaf(2, "b"), leaf(3, "renamed")]), Some(2), "still an entry");
    }

    #[test]
    fn the_lit_row_is_the_one_under_the_pointer_after_every_change_of_the_list() {
        let mut v = MenuView::new(long(30));
        v.set_limit(384);
        assert!(v.point_at(Some((20.0, 100.0))));
        assert_eq!(v.hover(), Some(2));
        assert!(v.scroll_to(72.0));
        assert_eq!(v.hover(), Some(4), "the list moved under the pointer");
        v.apply(0, long(11));
        assert_eq!((v.scroll(), v.hover()), (22.0, Some(3)), "a shorter list ends at the bottom of the window");
        v.set_limit(500);
        assert_eq!((v.scroll(), v.hover()), (0.0, Some(2)), "a higher window shows it whole");
        assert!(v.point_at(None));
        v.apply(0, long(30));
        assert_eq!(v.hover(), None, "no pointer, no light");

        // into a submenu and out of it: Open, a separator, More, Quit; then Back, Inner A, Inner B
        let mut v = MenuView::new(sample());
        assert!(v.point_at(Some((20.0, 70.0))));
        assert_eq!((v.hover(), v.pick(2)), (Some(2), Pick::Enter(10)));
        assert_eq!(v.hover(), Some(1));
        assert_eq!((v.pick(0), v.hover()), (Pick::Back, Some(2)));

        // out of a submenu that could not be read
        let later = MenuItem { submenu: true, ..leaf(10, "Later") };
        let mut v = MenuView::new(MenuItem { children: vec![leaf(2, "Open"), later], ..sample() });
        assert!(v.point_at(Some((20.0, 60.0))));
        assert_eq!((v.pick(1), v.hover()), (Pick::Enter(10), None), "below the Back row there is nothing");
        v.awaits(10, 7);
        assert!(v.read_failed(10, Some(7)));
        assert_eq!(v.hover(), Some(1));
    }

    #[test]
    fn a_submenu_that_vanished_is_left_as_by_its_back_row() {
        let rows = |from: i32| (from..from + 30).map(|id| leaf(id, "row")).collect::<Vec<MenuItem>>();
        let sub = |children: Vec<MenuItem>| MenuItem { id: 100, label: "More".into(), enabled: true, visible: true, submenu: true, children, ..MenuItem::default() };
        let root = |first: Option<MenuItem>| MenuItem { id: 0, enabled: true, visible: true, children: first.into_iter().chain(rows(1)).collect(), ..MenuItem::default() };
        let scrolled_in_the_submenu = || {
            let mut v = MenuView::new(root(Some(sub(rows(200)))));
            v.set_limit(384);
            assert_eq!(v.pick(0), Pick::Enter(100));
            assert!(v.scroll_by(-5.0) && v.point_at(over(&v, 7)));
            assert_eq!(v.hover(), Some(7));
            v
        };
        let mut back = scrolled_in_the_submenu();
        assert_eq!(back.pick(0), Pick::Back);
        let mut gone = scrolled_in_the_submenu();
        gone.apply(0, root(None));
        assert_eq!((gone.depth(), gone.scroll(), gone.hover()), (back.depth(), back.scroll(), back.hover()));
        assert_eq!((gone.depth(), gone.scroll(), gone.hover()), (0, 0.0, Some(2)), "the light is on the row the pointer rests on now");

        // the submenu is still there: the list stays where the person scrolled it
        let mut kept = scrolled_in_the_submenu();
        let at = kept.scroll();
        kept.apply(0, root(Some(sub(rows(200)))));
        assert_eq!((kept.depth(), kept.scroll(), kept.hover()), (1, at, Some(7)));
    }

    #[test]
    fn a_submenu_whose_entry_was_hidden_is_left_like_one_that_vanished() {
        let menu = |outer: bool, inner: bool| {
            let deep = MenuItem { submenu: true, visible: inner, children: vec![leaf(21, "Deep")], ..leaf(20, "Inner") };
            let more = MenuItem { submenu: true, visible: outer, children: vec![leaf(11, "First"), deep], ..leaf(10, "More") };
            MenuItem { children: vec![leaf(2, "Open"), more], ..sample() }
        };
        let after = |outer: bool, inner: bool| {
            let mut v = MenuView::new(menu(true, true));
            v.set_limit(60);
            assert_eq!((v.pick(1), v.pick(2)), (Pick::Enter(10), Pick::Enter(20)));
            assert!(v.scroll_to(10.0));
            v.apply(0, menu(outer, inner));
            (v.depth(), v.current().id, v.scroll(), v.row_ids())
        };
        assert_eq!(after(true, true), (2, 20, 10.0, vec![None, Some(21)]), "still shown: the list stays");
        assert_eq!(after(true, false), (1, 10, 0.0, vec![None, Some(11)]));
        assert_eq!(after(false, true), (0, 0, 0.0, vec![Some(2)]), "nothing leads to the inner one either");
    }

    #[test]
    fn hovering_keeps_the_same_rows() {
        let mut v = MenuView::new(sample());
        let rows = v.rows().as_ptr();
        assert!(v.point_at(over(&v, 0)));
        assert_eq!(v.rows().as_ptr(), rows);
        assert!(v.point_at(None));
        assert_eq!(v.rows().as_ptr(), rows);
    }

    fn dict(entries: Vec<(&str, Value<'static>)>) -> Value<'static> {
        let mut d = zbus::zvariant::Dict::new(&zbus::zvariant::Signature::Str, &zbus::zvariant::Signature::Variant);
        for (k, v) in entries {
            d.append(Value::from(k.to_string()), Value::Value(Box::new(v))).expect("dict");
        }
        Value::Dict(d)
    }

    fn node(id: i32, props: Vec<(&str, Value<'static>)>, children: Vec<Value<'static>>) -> Value<'static> {
        let kids: Vec<Value<'static>> = children.into_iter().map(|c| Value::Value(Box::new(c))).collect();
        let arr = zbus::zvariant::Array::from(kids);
        Value::Structure(Structure::from((id, dict(props), Value::Array(arr))))
    }

    #[test]
    fn the_wire_node_is_read_with_its_properties() {
        let tree = node(
            0,
            vec![],
            vec![
                node(1, vec![("label", Value::from("_Open".to_string()))], vec![]),
                node(2, vec![("type", Value::from("separator".to_string()))], vec![]),
                node(3, vec![("label", Value::from("Mute".to_string())), ("toggle-type", Value::from("checkmark".to_string())), ("toggle-state", Value::from(1i32)), ("enabled", Value::from(false))], vec![]),
                node(4, vec![("label", Value::from("Sub".to_string())), ("children-display", Value::from("submenu".to_string()))], vec![node(5, vec![("label", Value::from("Deep".to_string()))], vec![])]),
            ],
        );
        let m = node_from_value(&tree, &mut 100).expect("tree");
        assert_eq!(m.children.len(), 4);
        assert_eq!(m.children[0].label, "Open");
        assert!(m.children[1].separator);
        assert_eq!((m.children[2].toggle, m.children[2].enabled), (Toggle::Check(true), false));
        assert!(m.children[3].submenu);
        assert_eq!(m.children[3].children[0].label, "Deep");
        assert!(m.children[0].visible && m.children[0].enabled, "defaults: visible and enabled");
    }

    #[test]
    fn painting_draws_rows_and_the_hover_light() {
        let mut fonts = Fonts::load(&|k| std::env::var(k).ok(), "Noto Sans").ok();
        let look = Look::default();
        let mut v = MenuView::new(sample());
        let rows = v.rows();
        let size = (v.width(fonts.as_mut()), MenuView::height(rows));
        let dpr = 1.4;
        let mut pm = Pixmap::new((size.0 * dpr).ceil() as u32, (size.1 * dpr).ceil() as u32).expect("pixmap");
        v.paint(&mut pm, dpr, size, &look, fonts.as_mut());
        let cached_label = v.labels.as_ref().map(|(_, labels)| labels[0].as_ref().map(|s| s.as_ptr()));
        let plain: Vec<u8> = pm.data().to_vec();
        v.point_at(over(&v, 0));
        v.paint(&mut pm, dpr, size, &look, fonts.as_mut());
        assert_eq!(v.labels.as_ref().map(|(_, labels)| labels[0].as_ref().map(|s| s.as_ptr())), cached_label);
        assert_ne!(plain, pm.data(), "the hovered row is lit");
        // a row's centre inside the lit row is no longer the surface colour
        let at = pm.pixel((12.0 * dpr) as u32, (23.0 * dpr) as u32).expect("pixel");
        assert!(at.blue() > 0x1a, "lit with the accent: {at:?}");
    }
}
