//! The widget kit of the settings window: an immediate-mode toolkit on the panel's own renderer (tiny-skia shapes + the Qt-exact text engine
//! behind [`Ui`]). One *pass* = the page code runs top to bottom, calling widgets; a widget reads the pass's single event (`Gui::ev`),
//! returns what the user did, and paints when the pass paints. Widget state that must live between passes (focus, the pressed widget, the
//! cursor of a text field, scroll offsets) sits in [`GuiState`], keyed by the widget's id.
//!
//! This file: palette, state, the pass, drawing primitives, text and icons, label / button / check box / slider. Text fields, spin boxes and
//! the combo box are in `fields.rs`, the reorderable list in `list.rs`, the dialogs in `dialogs.rs`.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;

use super::geom::Rect;
use super::input::{Ev, Key, Mods};
use crate::render::text::Raster;
use crate::wayland::surfaces::Ui;

pub type Id = u64;

pub type Rgba = [u8; 4];

/// The colours of the window, from the Sky theme (`theme.json`): the surface the panel's own dialogs use, the black of the panel for input
/// fields, the accent for focus and selection.
#[derive(Clone, Debug)]
pub struct Pal {
    pub window: Rgba,
    pub raised: Rgba,
    pub field: Rgba,
    pub border: Rgba,
    pub fg: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
    pub danger: Rgba,
    /// the hover and focus edge and the caret of the `.sky-menu` widgets (`menu_kit.rs`, `Gui::sky_entry`); the settings window does not read it
    pub light: Rgba,
}

fn hex(v: &serde_json::Value, key: &str, default: Rgba) -> Rgba {
    v.get(key)
        .and_then(serde_json::Value::as_str)
        .and_then(|s| crate::theme::parse_hex(s).ok())
        .map_or(default, |c| [c.0, c.1, c.2, 255])
}

impl Pal {
    /// The palette of a theme.json text; a missing token takes the value the repo's theme has today.
    pub fn from_theme(text: &str) -> Pal {
        let v: serde_json::Value = serde_json::from_str(text).unwrap_or(serde_json::Value::Null);
        Pal {
            window: hex(&v, "surface", [0x12, 0x17, 0x1a, 255]),
            raised: hex(&v, "surface_raised", [0x1b, 0x23, 0x29, 255]),
            field: hex(&v, "background", [0, 0, 0, 255]),
            border: hex(&v, "dim", [0x3f, 0x4a, 0x52, 255]),
            fg: hex(&v, "foreground", [0xdf, 0xe8, 0xee, 255]),
            muted: hex(&v, "muted", [0x5b, 0x6b, 0x76, 255]),
            accent: hex(&v, "accent", [0x0d, 0x8e, 0xcb, 255]),
            danger: hex(&v, "danger", [0xff, 0x5f, 0x57, 255]),
            light: hex(&v, "light", [0x48, 0xda, 0xf9, 255]),
        }
    }

    /// The `.sky-menu` palette of the own menus (the date-and-time window): the window black, buttons and the enabled entry on the
    /// surface, every edge the theme's border, the light colour for hover and focus.
    pub fn sky_menu(text: &str) -> Pal {
        let v: serde_json::Value = serde_json::from_str(text).unwrap_or(serde_json::Value::Null);
        Pal {
            window: hex(&v, "background", [0, 0, 0, 255]),
            raised: hex(&v, "surface", [0x12, 0x17, 0x1a, 255]),
            field: hex(&v, "background", [0, 0, 0, 255]),
            border: hex(&v, "border", [0x1e, 0x26, 0x2c, 255]),
            fg: hex(&v, "foreground", [0xdf, 0xe8, 0xee, 255]),
            muted: hex(&v, "muted", [0x5b, 0x6b, 0x76, 255]),
            accent: hex(&v, "accent", [0x0d, 0x8e, 0xcb, 255]),
            danger: hex(&v, "danger", [0xff, 0x5f, 0x57, 255]),
            light: hex(&v, "light", [0x48, 0xda, 0xf9, 255]),
        }
    }
}

/// Cursor and text buffer of a field between passes.
#[derive(Debug, Default)]
pub struct EditState {
    pub te: super::textedit::TextEdit,
    /// the text a spin box shows while it has the focus (`None` = the formatted value)
    pub buf: Option<String>,
    /// fractional wheel notches held by this spin box
    pub wheel: f64,
    pub had_focus: bool,
    pub scroll_x: f64,
}

/// The text style of one draw: size factor against the default font, weight, colour (default: the foreground) and opacity.
#[derive(Clone, Copy, Debug)]
pub struct T {
    pub factor: f64,
    pub bold: bool,
    pub colour: Option<Rgba>,
    pub opacity: f64,
}

impl T {
    pub const NORMAL: T = T { factor: 1.0, bold: false, colour: None, opacity: 1.0 };
    pub const BOLD: T = T { factor: 1.0, bold: true, colour: None, opacity: 1.0 };
    /// `Kirigami.Theme.smallFont` at 0.65 opacity (the detail line of a list row).
    pub const SMALL: T = T { factor: 0.85, bold: false, colour: None, opacity: 0.65 };

    pub fn dim(self, opacity: f64) -> T {
        T { opacity: self.opacity * opacity, ..self }
    }

    pub fn disabled(self, enabled: bool) -> T {
        if enabled { self } else { self.dim(0.4) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Centre,
    Right,
}

/// What lives between passes.
#[derive(Default)]
pub struct GuiState {
    pub pointer: (f64, f64),
    pub pointer_in: bool,
    pub down: bool,
    pub active: Option<Id>,
    pub focus: Option<Id>,
    /// focusable widgets of the last finished pass, in call order (Tab walks them)
    pub order: Vec<Id>,
    order_now: Vec<Id>,
    pub edits: HashMap<Id, EditState>,
    pub scroll: HashMap<Id, f64>,
    pub icons: HashMap<(String, u32, u64), Option<Pixmap>>,
    /// popups drawn in the last pass: pointer events inside them do not reach the widgets below
    pub captures: Vec<Rect>,
    captures_now: Vec<Rect>,
    pub list: super::list::ListState,
    /// the combo box whose list is open
    pub combo_open: Option<Id>,
    /// combo popup row where the current pointer press began
    pub combo_press: Option<(Id, usize)>,
    /// scratch pixmap reused by `clipped` to avoid heap allocations on every paint pass
    pub scratch: Option<Pixmap>,
    /// the pointer shape the widgets of the last pass asked for ([`Gui::set_cursor`]; `None` = the default arrow). Every pass
    /// starts it at `None`; `wl.rs` sends it when it differs from the shape on screen and the pointer is over this surface
    pub cursor: Option<Shape>,
    /// the clipboard request of the last pass (Ctrl+C / Ctrl+X / Ctrl+V in a text field, [`super::textedit::Clip`]): every pass starts
    /// it at `None`; `wl.rs` takes it after the pass and carries it out
    pub clip: Option<super::textedit::Clip>,
    /// whether the client of this surface carries out [`clip`](Self::clip) requests (`wl.rs` with a `wl_data_device_manager` sets it
    /// when it makes the surface); `false` (the panel's own menus): Ctrl+C / Ctrl+X / Ctrl+V stay what they were in a field
    pub clipboard: bool,
}

/// What a pass is: the scale, the event (`None` = a plain repaint), the modifier state, whether it paints.
pub struct Pass {
    pub dpr: f64,
    pub ev: Option<Ev>,
    pub mods: Mods,
    pub paint: bool,
}

/// One pass over the window.
pub struct Gui<'a> {
    pub ui: &'a mut Ui,
    pub pm: &'a mut Pixmap,
    pub st: &'a mut GuiState,
    pub pal: &'a Pal,
    pub dpr: f64,
    /// the event of this pass (`None` = a plain repaint)
    pub ev: Option<Ev>,
    pub mods: Mods,
    /// false: run the logic only (events are applied in passes that do not paint; one painting pass follows the batch)
    pub paint: bool,
    /// while true the widgets ignore pointer and key events (a modal dialog is on top)
    pub blocked: bool,
    /// the text face of the date-and-time window: its family and logical px replace the default font's (`None` = the default font)
    pub face: Option<(String, f64)>,
    origin: (f64, f64),
    clip: Rect,
    consumed: bool,
    /// popups queued by this pass, drawn by `draw_popups` after everything else
    pub popups: Vec<super::fields::PopupDraw>,
    /// for a pass of a key (`Ev::Key`, `Ev::Text`): the key's character in the first layout (xkb layout 0, level 0), whatever layout
    /// is active - T, R, Z by the physical key on the Cyrillic layout, as GTK matches accelerators. `None` for other passes and for
    /// keys without a character; set by `wl.rs` (`wl::phys_table`) after `Gui::new`
    pub phys: Option<char>,
}

pub fn id_of(name: &str) -> Id {
    let mut h = DefaultHasher::new();
    name.hash(&mut h);
    h.finish()
}

fn colour(c: Rgba, opacity: f64) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c[0], c[1], c[2], (f64::from(c[3]) * opacity).round().clamp(0.0, 255.0) as u8);
    p.anti_alias = true;
    p
}

/// A rounded rectangle path (quadratic corners).
fn rr_path(r: Rect, rad: f64) -> Option<tiny_skia::Path> {
    let rad = rad.min(r.w / 2.0).min(r.h / 2.0).max(0.0) as f32;
    let (x, y, w, h) = (r.x as f32, r.y as f32, r.w as f32, r.h as f32);
    let mut pb = PathBuilder::new();
    if rad <= 0.0 {
        pb.push_rect(tiny_skia::Rect::from_xywh(x, y, w, h)?);
    } else {
        pb.move_to(x + rad, y);
        pb.line_to(x + w - rad, y);
        pb.quad_to(x + w, y, x + w, y + rad);
        pb.line_to(x + w, y + h - rad);
        pb.quad_to(x + w, y + h, x + w - rad, y + h);
        pb.line_to(x + rad, y + h);
        pb.quad_to(x, y + h, x, y + h - rad);
        pb.line_to(x, y + rad);
        pb.quad_to(x, y, x + rad, y);
        pb.close();
    }
    pb.finish()
}

impl<'a> Gui<'a> {
    pub fn new(ui: &'a mut Ui, pm: &'a mut Pixmap, st: &'a mut GuiState, pal: &'a Pal, pass: Pass) -> Gui<'a> {
        let Pass { dpr, ev, mods, paint } = pass;
        match &ev {
            Some(Ev::Move(x, y)) => {
                st.pointer = (*x, *y);
                st.pointer_in = true;
            }
            Some(Ev::Down(x, y)) => {
                st.pointer = (*x, *y);
                st.pointer_in = true;
                st.down = true;
            }
            Some(Ev::Up(x, y)) => {
                st.pointer = (*x, *y);
                st.pointer_in = true;
                st.down = false;
            }
            Some(Ev::Leave) => st.pointer_in = false,
            _ => {}
        }
        let clip = Rect::new(0.0, 0.0, f64::from(pm.width()) / dpr, f64::from(pm.height()) / dpr);
        st.cursor = None;
        st.clip = None;
        Gui { ui, pm, st, pal, dpr, ev, mods, paint, blocked: false, face: None, origin: (0.0, 0.0), clip, consumed: false, popups: Vec::new(), phys: None }
    }

    /// Asks for the pointer shape `shape` in this pass (an I-beam over a field, ...): a widget calls it while the pointer is over it
    /// (`hit`); the last call of the pass wins, a pass without a call means the default arrow (`GuiState::cursor`).
    pub fn set_cursor(&mut self, shape: Shape) {
        self.st.cursor = Some(shape);
    }

    /// Ends the pass: Tab moves the focus when no widget took the key, a released pointer ends every press, the popups of this pass become
    /// the ones the next pass keeps the pointer away from. Returns whether a widget consumed the event.
    pub fn finish(self) -> bool {
        let st = self.st;
        if let Some(Ev::Key(k @ (Key::Tab | Key::ShiftTab), _)) = self.ev
            && !self.consumed
            && !st.order_now.is_empty()
        {
            let n = st.order_now.len();
            let at = st.focus.and_then(|f| st.order_now.iter().position(|i| *i == f));
            let to = match (k, at) {
                (Key::Tab, Some(i)) => (i + 1) % n,
                (Key::Tab, None) => 0,
                (_, Some(i)) => (i + n - 1) % n,
                (_, None) => n - 1,
            };
            st.focus = Some(st.order_now[to]);
        }
        if matches!(self.ev, Some(Ev::Up(..) | Ev::Leave)) {
            st.active = None;
        }
        st.order = std::mem::take(&mut st.order_now);
        st.captures = std::mem::take(&mut st.captures_now);
        self.consumed
    }

    pub fn id(&self, name: &str) -> Id {
        id_of(name)
    }

    pub fn consume(&mut self) {
        self.consumed = true;
    }

    /// A widget already took this pass's event.
    pub fn consumed_already(&self) -> bool {
        self.consumed
    }

    /// The family of the application's default font (`Qt.application.font.family`).
    pub fn default_family(&self) -> String {
        self.ui.style(1.0, 1.0).family
    }

    /// Greedy wrap of one paragraph at `max` logical px.
    pub fn wrap(&mut self, paragraph: &str, t: T, max: f64) -> Vec<String> {
        let st = self.style(t);
        self.ui.wrap(paragraph, &st, max)
    }

    /// Registers a widget the Tab key can reach.
    pub fn focusable(&mut self, id: Id, enabled: bool) {
        if self.blocked {
            return;
        }
        if enabled {
            self.st.order_now.push(id);
        } else if self.st.focus == Some(id) {
            self.st.focus = None;
        }
    }

    pub fn focused(&self, id: Id) -> bool {
        self.st.focus == Some(id) && !self.blocked
    }

    /// A popup (combo list) occupies `r` in this pass.
    pub fn capture(&mut self, r: Rect) {
        self.st.captures_now.push(r);
    }

    /// The pointer is inside `r` (clipped) and nothing above the widget takes it.
    pub fn hit(&self, r: Rect) -> bool {
        !self.blocked
            && self.st.pointer_in
            && r.intersect(&self.clip).contains(self.st.pointer)
            && !self.st.captures.iter().any(|c| c.contains(self.st.pointer))
    }

    /// As [`hit`](Self::hit) for the popup itself.
    pub fn hit_popup(&self, r: Rect) -> bool {
        !self.blocked && self.st.pointer_in && r.contains(self.st.pointer)
    }

    pub fn pressed(&self, id: Id) -> bool {
        self.st.active == Some(id) && self.st.down
    }

    // ---- drawing -----------------------------------------------------------------------------------------------------------------

    fn tf(&self) -> Transform {
        let d = self.dpr as f32;
        Transform::from_row(d, 0.0, 0.0, d, (-self.origin.0 * self.dpr) as f32, (-self.origin.1 * self.dpr) as f32)
    }

    pub fn fill(&mut self, r: Rect, rad: f64, c: Rgba) {
        if !self.paint || c[3] == 0 {
            return;
        }
        if let Some(path) = rr_path(r, rad) {
            let tf = self.tf();
            self.pm.fill_path(&path, &colour(c, 1.0), FillRule::Winding, tf, None);
        }
    }

    pub fn stroke(&mut self, r: Rect, rad: f64, c: Rgba, width: f64) {
        if !self.paint {
            return;
        }
        if let Some(path) = rr_path(r.inset(width / 2.0), rad) {
            let tf = self.tf();
            let s = Stroke { width: width as f32, ..Stroke::default() };
            self.pm.stroke_path(&path, &colour(c, 1.0), &s, tf, None);
        }
    }

    /// A polyline (check mark, arrows).
    pub fn polyline(&mut self, pts: &[(f64, f64)], c: Rgba, width: f64) {
        if !self.paint || pts.len() < 2 {
            return;
        }
        let mut pb = PathBuilder::new();
        pb.move_to(pts[0].0 as f32, pts[0].1 as f32);
        for p in &pts[1..] {
            pb.line_to(p.0 as f32, p.1 as f32);
        }
        if let Some(path) = pb.finish() {
            let tf = self.tf();
            let s = Stroke { width: width as f32, line_cap: tiny_skia::LineCap::Round, line_join: tiny_skia::LineJoin::Round, ..Stroke::default() };
            self.pm.stroke_path(&path, &colour(c, 1.0), &s, tf, None);
        }
    }

    pub fn disc(&mut self, cx: f64, cy: f64, radius: f64, c: Rgba) {
        self.fill(Rect::new(cx - radius, cy - radius, 2.0 * radius, 2.0 * radius), radius, c);
    }

    /// Draws `f` into its own picture of `r` and puts it on the window: everything inside is cut at `r`, and pointer hits outside `r` do not
    /// count. Coordinates stay the window's.
    pub fn clipped<R>(&mut self, r: Rect, f: impl FnOnce(&mut Gui) -> R) -> R {
        let (w, h) = ((r.w * self.dpr).ceil().max(1.0) as u32, (r.h * self.dpr).ceil().max(1.0) as u32);
        let saved_clip = self.clip;
        let saved_origin = self.origin;
        self.clip = r.intersect(&saved_clip);
        let tmp = if self.paint {
            let existing = self.st.scratch.take();
            match existing {
                Some(mut p) if p.width() == w && p.height() == h => {
                    p.fill(Color::TRANSPARENT);
                    Some(p)
                }
                other => {
                    self.st.scratch = other;
                    Pixmap::new(w, h)
                }
            }
        } else {
            None
        };
        let out = if let Some(mut tmp) = tmp {
            self.origin = (r.x, r.y);
            std::mem::swap(self.pm, &mut tmp);
            let out = f(self);
            std::mem::swap(self.pm, &mut tmp);
            self.origin = saved_origin;
            let dx = ((r.x - saved_origin.0) * self.dpr).round() as i32;
            let dy = ((r.y - saved_origin.1) * self.dpr).round() as i32;
            self.pm.draw_pixmap(dx, dy, tmp.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            let is_match = self.st.scratch.as_ref().is_some_and(|p| p.width() == w && p.height() == h);
            if self.st.scratch.is_none() || (!is_match && self.st.scratch.as_ref().is_some_and(|p| tmp.width() * tmp.height() > p.width() * p.height())) {
                self.st.scratch = Some(tmp);
            }
            out
        } else {
            f(self)
        };
        self.clip = saved_clip;
        out
    }

    /// The focus ring of a keyboard-reachable widget.
    pub fn focus_ring(&mut self, r: Rect, rad: f64) {
        let c = self.pal.accent;
        self.stroke(r.inset(-1.0), rad + 1.0, c, 2.0);
    }

    // ---- text and icons ------------------------------------------------------------------------------------------------------------

    fn style(&self, t: T) -> crate::render::text::TextStyle {
        let mut s = self.ui.style(t.factor, self.dpr);
        if let Some((family, px)) = &self.face {
            s.family = family.clone();
            s.size_px = (px * t.factor) as f32;
        }
        s.bold = t.bold;
        s.colour = t.colour.unwrap_or(self.pal.fg);
        s.opacity = t.opacity;
        s
    }

    pub fn text_w(&mut self, s: &str, t: T) -> f64 {
        let st = self.style(t);
        self.ui.shape(s, &st).width
    }

    /// Height of a line of this style.
    pub fn text_h(&mut self, t: T) -> f64 {
        let st = self.style(t);
        self.ui.shape("Ag", &st).height
    }

    /// `s` with `…` at the end so that it is at most `max` wide (Text.ElideRight).
    pub fn elide(&mut self, s: &str, t: T, max: f64) -> String {
        if self.text_w(s, t) <= max {
            return s.to_string();
        }
        let chars: Vec<char> = s.chars().collect();
        let (mut lo, mut hi) = (0usize, chars.len());
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let cand: String = chars[..mid].iter().collect::<String>() + "…";
            if self.text_w(&cand, t) <= max {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        chars[..lo].iter().collect::<String>() + "…"
    }

    /// One line at the top-left `(x, y)`.
    pub fn text(&mut self, x: f64, y: f64, s: &str, t: T) {
        if !self.paint || s.is_empty() {
            return;
        }
        let st = self.style(t);
        let run = self.ui.shape(s, &st);
        self.ui.engine.draw(self.pm, &run, &st, x - self.origin.0, y - self.origin.1, Raster::Freetype);
    }

    /// One line inside `r`, centred vertically, elided to the width, aligned.
    pub fn text_in(&mut self, r: Rect, s: &str, t: T, align: Align) {
        if !self.paint || s.is_empty() {
            return;
        }
        let s = self.elide(s, t, r.w);
        let w = self.text_w(&s, t);
        let h = self.text_h(t);
        let x = match align {
            Align::Left => r.x,
            Align::Centre => r.x + ((r.w - w) / 2.0).trunc(),
            Align::Right => r.right() - w,
        };
        self.text(x, r.y + ((r.h - h) / 2.0).trunc(), &s, t);
    }

    /// The icon `name` of the current theme at `size` logical px (cached per size and scale).
    pub fn icon(&mut self, name: &str, size: u32, x: f64, y: f64, opacity: f64) {
        if !self.paint {
            return;
        }
        let key = (name.to_string(), size, self.dpr.to_bits());
        if !self.st.icons.contains_key(&key) {
            let pm = self.ui.icon(name, size, self.dpr);
            self.st.icons.insert(key.clone(), pm);
        }
        if let Some(Some(pm)) = self.st.icons.get(&key) {
            let dx = ((x - self.origin.0) * self.dpr).round() as i32;
            let dy = ((y - self.origin.1) * self.dpr).round() as i32;
            let paint = PixmapPaint { opacity: opacity as f32, ..PixmapPaint::default() };
            self.pm.draw_pixmap(dx, dy, pm.as_ref(), &paint, Transform::identity(), None);
        }
    }

    /// A ready picture (`dpr` pixels per logical px) with its top-left corner at (`x`, `y`).
    pub fn picture(&mut self, pm: &Pixmap, x: f64, y: f64) {
        if !self.paint {
            return;
        }
        let dx = ((x - self.origin.0) * self.dpr).round() as i32;
        let dy = ((y - self.origin.1) * self.dpr).round() as i32;
        self.pm.draw_pixmap(dx, dy, pm.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    }

    // ---- widgets -------------------------------------------------------------------------------------------------------------------

    pub fn label(&mut self, r: Rect, s: &str, t: T) {
        self.text_in(r, s, t, Align::Left);
    }

    /// The click logic of a button-like widget in `r`: Tab reaches it while enabled; pressed and released inside, or Space while
    /// focused, is a click. Returns `(clicked, hit)`, `hit` = the pointer is over the enabled widget.
    pub fn clickable(&mut self, id: Id, r: Rect, enabled: bool) -> (bool, bool) {
        self.focusable(id, enabled);
        let hit = enabled && self.hit(r);
        let mut clicked = false;
        match &self.ev {
            Some(Ev::Down(..)) if hit => {
                self.st.active = Some(id);
                self.st.focus = Some(id);
                self.consumed = true;
            }
            Some(Ev::Up(..)) if self.st.active == Some(id) => {
                clicked = hit;
                self.consumed = true;
            }
            // QQC2 buttons click on Space; Return belongs to the dialog's default action
            Some(Ev::Key(Key::Space, _)) if self.focused(id) && enabled => {
                clicked = true;
                self.consumed = true;
            }
            _ => {}
        }
        (clicked, hit)
    }

    /// A push button with an optional icon. True when it was activated (pressed and released inside, or Space while focused).
    pub fn button(&mut self, id: &str, r: Rect, icon: Option<&str>, label: &str, enabled: bool) -> bool {
        let id = self.id(id);
        let (clicked, hit) = self.clickable(id, r, enabled);
        if self.paint {
            let hovered = hit && !self.st.down;
            let pressed = self.pressed(id) && hit;
            let base = if pressed { self.pal.accent } else if hovered { mix(self.pal.raised, self.pal.accent, 0.25) } else { self.pal.raised };
            self.fill(r, 4.0, base);
            self.stroke(r, 4.0, self.pal.border, 1.0);
            if self.focused(id) {
                self.focus_ring(r, 4.0);
            }
            let t = T::NORMAL.disabled(enabled);
            let tw = self.text_w(label, t);
            let iw = if icon.is_some() { 16.0 + 6.0 } else { 0.0 };
            let x0 = r.x + ((r.w - tw - iw) / 2.0).max(6.0).trunc();
            if let Some(name) = icon {
                self.icon(name, 16, x0, r.y + ((r.h - 16.0) / 2.0).trunc(), if enabled { 1.0 } else { 0.4 });
            }
            self.text_in(Rect::new(x0 + iw, r.y, (r.right() - x0 - iw - 4.0).max(0.0), r.h), label, t, Align::Left);
        }
        clicked
    }

    /// A check box in a clickable area `r`; the box sits at its left. `Some(new value)` when toggled.
    pub fn checkbox(&mut self, id: &str, r: Rect, checked: bool, enabled: bool) -> Option<bool> {
        let id = self.id(id);
        let (toggled, hit) = self.clickable(id, r, enabled);
        if self.paint {
            let b = Rect::new(r.x, r.y + ((r.h - 18.0) / 2.0).trunc(), 18.0, 18.0);
            let opacity = if enabled { 1.0 } else { 0.4 };
            let fill = if checked { self.pal.accent } else { self.pal.field };
            self.fill(b, 3.0, with_alpha(fill, opacity));
            let edge = if hit { self.pal.accent } else { self.pal.border };
            self.stroke(b, 3.0, with_alpha(edge, opacity), 1.0);
            if checked {
                let fg = with_alpha(self.pal.fg, opacity);
                self.polyline(&[(b.x + 4.5, b.y + 9.5), (b.x + 7.5, b.y + 12.5), (b.x + 13.5, b.y + 5.5)], fg, 2.0);
            }
            if self.focused(id) {
                self.focus_ring(b, 3.0);
            }
        }
        toggled.then_some(!checked)
    }

    /// A horizontal slider; `Some(v)` while the user changes the value (pointer drag, Left / Right by `step`).
    pub fn slider(&mut self, id: &str, r: Rect, value: f64, min: f64, max: f64, step: f64) -> Option<f64> {
        let id = self.id(id);
        self.focusable(id, true);
        let hit = self.hit(r);
        let track = Rect::new(r.x + 8.0, r.y, (r.w - 16.0).max(1.0), r.h);
        let at = |x: f64| min + ((x - track.x) / track.w).clamp(0.0, 1.0) * (max - min);
        let mut out = None;
        match self.ev.clone() {
            Some(Ev::Down(x, _)) if hit => {
                self.st.active = Some(id);
                self.st.focus = Some(id);
                self.consumed = true;
                out = Some(at(x));
            }
            Some(Ev::Move(x, _)) if self.st.active == Some(id) && self.st.down => {
                self.consumed = true;
                out = Some(at(x));
            }
            Some(Ev::Key(Key::Left | Key::Down, _)) if self.focused(id) => {
                self.consumed = true;
                out = Some((value - step).max(min));
            }
            Some(Ev::Key(Key::Right | Key::Up, _)) if self.focused(id) => {
                self.consumed = true;
                out = Some((value + step).min(max));
            }
            _ => {}
        }
        if self.paint {
            let frac = if max > min { ((value - min) / (max - min)).clamp(0.0, 1.0) } else { 0.0 };
            let ty = r.y + (r.h / 2.0).trunc();
            self.fill(Rect::new(track.x, ty - 2.0, track.w, 4.0), 2.0, self.pal.border);
            self.fill(Rect::new(track.x, ty - 2.0, track.w * frac, 4.0), 2.0, self.pal.accent);
            let hx = track.x + track.w * frac;
            self.disc(hx, ty, 8.0, if self.pressed(id) { self.pal.accent } else { self.pal.fg });
            if self.focused(id) {
                self.stroke(Rect::new(hx - 9.0, ty - 9.0, 18.0, 18.0), 9.0, self.pal.accent, 2.0);
            }
        }
        out
    }
}

pub fn with_alpha(c: Rgba, opacity: f64) -> Rgba {
    [c[0], c[1], c[2], (f64::from(c[3]) * opacity).round().clamp(0.0, 255.0) as u8]
}

/// `a` towards `b` by `t` (0..1).
pub fn mix(a: Rgba, b: Rgba, t: f64) -> Rgba {
    let m = |x: u8, y: u8| (f64::from(x) + (f64::from(y) - f64::from(x)) * t).round().clamp(0.0, 255.0) as u8;
    [m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2]), 255]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_reads_the_repo_theme() {
        let text = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let p = Pal::from_theme(text);
        assert_eq!(p.window, [0x12, 0x17, 0x1a, 255]);
        assert_eq!(p.accent, [0x0d, 0x8e, 0xcb, 255]);
        let q = Pal::from_theme("not json");
        assert_eq!(q.field, [0, 0, 0, 255]);
    }

    #[test]
    fn mix_is_linear() {
        assert_eq!(mix([0, 0, 0, 255], [100, 200, 50, 255], 0.5), [50, 100, 25, 255]);
    }

    #[test]
    fn clipped_scratch_pixmap_is_reused_across_passes() {
        let text = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let pal = Pal::from_theme(text);
        let mut gst = GuiState::default();
        let mut pm = Pixmap::new(200, 200).expect("pixmap");
        let env = |k: &str| std::env::var(k).ok();
        let session = crate::data::sessionconfig::SessionConfig::read(&env);
        let mut ui = Ui::load(&env, text, &session).expect("ui");

        assert!(gst.scratch.is_none());

        // First pass: paints inside a clipped region
        let r = Rect::new(10.0, 10.0, 50.0, 50.0);
        {
            let mut g = Gui::new(&mut ui, &mut pm, &mut gst, &pal, Pass { dpr: 1.0, ev: None, mods: Mods::default(), paint: true });
            g.clipped(r, |g| {
                g.fill(r, 0.0, [255, 0, 0, 255]);
            });
            g.finish();
        }

        // Scratch pixmap was saved in GuiState
        assert!(gst.scratch.is_some());
        let (sw, sh) = {
            let s = gst.scratch.as_ref().unwrap();
            (s.width(), s.height())
        };
        assert_eq!((sw, sh), (50, 50));

        let ptr_before = gst.scratch.as_ref().unwrap().data().as_ptr();

        // Second pass: paints same clipped region
        {
            let mut g = Gui::new(&mut ui, &mut pm, &mut gst, &pal, Pass { dpr: 1.0, ev: None, mods: Mods::default(), paint: true });
            g.clipped(r, |g| {
                g.fill(r, 0.0, [0, 255, 0, 255]);
            });
            g.finish();
        }

        // Scratch Pixmap buffer was reused without reallocation
        assert!(gst.scratch.is_some());
        let ptr_after = gst.scratch.as_ref().unwrap().data().as_ptr();
        assert_eq!(ptr_before, ptr_after, "scratch Pixmap buffer must be reused without reallocation");
    }
}
