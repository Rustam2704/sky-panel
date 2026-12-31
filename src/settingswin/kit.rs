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

/// Device-pixel rectangle, half-open (`x0..x1`, `y0..y1`), in the window's device pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DevRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl DevRect {
    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    /// The smallest rectangle holding both (an empty one adds nothing).
    pub fn union(&self, o: &DevRect) -> DevRect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        DevRect { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }

    pub fn intersect(&self, o: &DevRect) -> Option<DevRect> {
        let r = DevRect { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) };
        (!r.is_empty()).then_some(r)
    }

    pub fn area(&self) -> i64 {
        if self.is_empty() { 0 } else { i64::from(self.x1 - self.x0) * i64::from(self.y1 - self.y0) }
    }

    fn grow(&self, d: i32) -> DevRect {
        DevRect { x0: self.x0.saturating_sub(d), y0: self.y0.saturating_sub(d), x1: self.x1.saturating_add(d), y1: self.y1.saturating_add(d) }
    }
}

/// How a painting pass treats the pixels ([`Gui::set_mode`]).
///
/// A frame drawn with partial repaint: a `Record` pass (logic as usual, no pixel touched), then [`GuiState::take_damage`]; `None` =
/// draw everything, `Some(rects)` = one `Within(rect)` pass per rectangle into a cleared (transparent) picture of that rectangle's size,
/// put on the window picture at the rectangle's top-left with `BlendMode::Source`. `Record` and `Within` passes whose `pm` is not the
/// whole window picture must call [`Gui::set_window`] with the window's device size (the clip, the pointer hits and the damage bounds
/// are the window's).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    /// rasterise everything onto `pm` (the behaviour before partial repaint; the default)
    #[default]
    Full,
    /// `paint` stays true for the app's logic, but no pixel is touched: every primitive appends its device bounding box (clipped to the
    /// current clip) and a 64-bit hash of everything that decides its pixels to the log of this pass
    Record,
    /// rasterise only the part of the window inside this device rectangle: `pm` is a picture exactly that big whose top-left is the
    /// rectangle's top-left; primitives whose box misses the rectangle are skipped
    Within(DevRect),
}

/// One logged primitive: its device box in the window and the hash of what decides its pixels.
type Op = (DevRect, u64);

/// The op log of one drawn frame.
struct Frame {
    ops: Vec<Op>,
    /// the window's device size and the scale the frame was drawn at: a frame of another size or scale is not comparable
    win: (u32, u32),
    dpr: u64,
    /// the largest device extent of a curved or slanted piece of outline in the frame (rounded corners, slanted polyline segments):
    /// a `Within` pass draws into a picture this much (+ 2 px) bigger than its rectangle on every side, so that no such piece that
    /// reaches the rectangle is cut by the picture's edge (tiny-skia splits a curve or a slanted line at the picture's edge and the
    /// split piece rasterises a little differently)
    curve: i32,
}

/// The damage tracking of a window ([`Mode::Record`], [`GuiState::take_damage`]).
#[derive(Default)]
struct Damage {
    /// set by the first `Record` pass: from then on every painting `Full` pass logs too, and its log becomes the frame on screen
    tracking: bool,
    /// the log of the pass in progress and its `Frame::curve`
    now: Vec<Op>,
    now_curve: i32,
    /// the log of the last finished `Record` pass, waiting for `take_damage`
    done: Option<Frame>,
    /// the log of the frame on screen
    prev: Option<Frame>,
}

/// A fast, non-cryptographic hash of a picture's bytes (8 bytes per step).
fn fast_hash(b: &[u8]) -> u64 {
    const K: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut h = (b.len() as u64).wrapping_mul(K);
    let (chunks, rest) = b.as_chunks::<8>();
    for c in chunks {
        h = (h ^ u64::from_le_bytes(*c)).wrapping_mul(K).rotate_left(29);
    }
    for &v in rest {
        h = (h ^ u64::from(v)).wrapping_mul(K).rotate_left(29);
    }
    h
}

/// Puts `src` on `dst` with `opacity`: premultiplied source-over in integer math, only inside `area` (`dst`'s pixels; cut to both
/// pictures). `at` = where `src`'s top-left falls in `dst`. Every layer is put on the window by this one loop, in a whole repaint and
/// in a partial one alike, so both give the same bytes.
fn composite(dst: &mut Pixmap, at: (i32, i32), src: &Pixmap, area: DevRect, opacity: f64) {
    let k = (opacity.clamp(0.0, 1.0) * 256.0).round() as u32;
    let (dw, dh) = (i32::try_from(dst.width()).unwrap_or(i32::MAX), i32::try_from(dst.height()).unwrap_or(i32::MAX));
    let (sw, sh) = (i32::try_from(src.width()).unwrap_or(i32::MAX), i32::try_from(src.height()).unwrap_or(i32::MAX));
    let pics = DevRect { x0: at.0, y0: at.1, x1: at.0.saturating_add(sw), y1: at.1.saturating_add(sh) };
    let Some(a) = area.intersect(&DevRect { x0: 0, y0: 0, x1: dw, y1: dh }).and_then(|a| a.intersect(&pics)) else { return };
    if k == 0 {
        return;
    }
    // each channel times `k / 256`, two channels per multiply (premultiplied: a channel never exceeds its alpha, so neither does it scaled)
    let scale = |p: u32, k: u32| ((((p & 0x00FF_00FF) * k) >> 8) & 0x00FF_00FF) | ((((p >> 8) & 0x00FF_00FF) * k) & 0xFF00_FF00);
    let n = (a.x1 - a.x0) as usize * 4;
    let src_data = src.data();
    let dst_data = dst.data_mut();
    for y in a.y0..a.y1 {
        let so = ((y - at.1) as usize * sw as usize + (a.x0 - at.0) as usize) * 4;
        let d0 = (y as usize * dw as usize + a.x0 as usize) * 4;
        let (s_row, d_row) = (&src_data[so..so + n], &mut dst_data[d0..d0 + n]);
        for (s, d) in s_row.as_chunks::<4>().0.iter().zip(d_row.as_chunks_mut::<4>().0.iter_mut()) {
            let mut sp = u32::from_le_bytes(*s);
            if k < 256 {
                sp = scale(sp, k);
            }
            let sa = sp >> 24;
            if sa == 0 {
                continue;
            }
            if sa == 255 {
                *d = sp.to_le_bytes();
                continue;
            }
            // what shows through: the destination times (255 - sa) / 255, as `* (inv + inv / 128) / 256`
            let inv = 255 - sa;
            let dp = u32::from_le_bytes(*d);
            *d = (sp + scale(dp, inv + (inv >> 7))).to_le_bytes();
        }
    }
}

/// Longest strictly increasing subsequence of `v`: `true` for the members.
fn lis(v: &[usize]) -> Vec<bool> {
    // tails[k] = index in v of the smallest tail of an increasing run of length k + 1
    let mut tails: Vec<usize> = Vec::new();
    let mut prev = vec![usize::MAX; v.len()];
    for (i, &x) in v.iter().enumerate() {
        let k = tails.partition_point(|&t| v[t] < x);
        if k > 0 {
            prev[i] = tails[k - 1];
        }
        if k == tails.len() {
            tails.push(i);
        } else {
            tails[k] = i;
        }
    }
    let mut keep = vec![false; v.len()];
    let mut at = tails.last().copied().unwrap_or(usize::MAX);
    while at != usize::MAX {
        keep[at] = true;
        at = prev[at];
    }
    keep
}

/// The boxes of the ops that differ between two logs: an op present in both (same box and hash) and in the same relative order to the
/// other matched ops is unchanged; every other op of either log adds its box.
fn diff_ops(old: &[Op], new: &[Op]) -> Vec<DevRect> {
    let mut by_key: HashMap<Op, std::collections::VecDeque<usize>> = HashMap::new();
    for (i, o) in old.iter().enumerate() {
        by_key.entry(*o).or_default().push_back(i);
    }
    let pairs: Vec<(usize, usize)> =
        new.iter().enumerate().filter_map(|(j, n)| by_key.get_mut(n).and_then(std::collections::VecDeque::pop_front).map(|i| (j, i))).collect();
    let keep = lis(&pairs.iter().map(|p| p.1).collect::<Vec<_>>());
    let mut old_kept = vec![false; old.len()];
    let mut new_kept = vec![false; new.len()];
    for (&(j, i), &k) in pairs.iter().zip(&keep) {
        if k {
            old_kept[i] = true;
            new_kept[j] = true;
        }
    }
    let gone = old.iter().zip(&old_kept).filter(|(_, k)| !**k).map(|(o, _)| o.0);
    let came = new.iter().zip(&new_kept).filter(|(_, k)| !**k).map(|(o, _)| o.0);
    gone.chain(came).collect()
}

/// Grows every rectangle by 1 px, cuts it to the window, and merges to at most `max` rectangles: the pair whose union adds the least
/// area first; pairs whose union adds nothing (one holds the other, overlaps that fill their union) are merged whatever the count.
fn merge_damage(rects: Vec<DevRect>, max: usize, win: (u32, u32)) -> Vec<DevRect> {
    let max = max.max(1);
    let bounds = DevRect { x0: 0, y0: 0, x1: i32::try_from(win.0).unwrap_or(i32::MAX), y1: i32::try_from(win.1).unwrap_or(i32::MAX) };
    let mut v: Vec<DevRect> = rects.iter().filter_map(|r| r.grow(1).intersect(&bounds)).collect();
    v.sort_by_key(|r| (r.y0, r.x0, r.y1, r.x1));
    v.dedup();
    // many rectangles (a scrolled list): halve by neighbours in reading order first, so the pairwise search below stays small
    while v.len() > 64 {
        v = v.chunks(2).map(|c| c.iter().fold(c[0], |a, b| a.union(b))).collect();
    }
    loop {
        let mut best: Option<(i64, usize, usize)> = None;
        for i in 0..v.len() {
            for j in i + 1..v.len() {
                let cost = v[i].union(&v[j]).area() - v[i].area() - v[j].area() + v[i].intersect(&v[j]).map_or(0, |x| x.area());
                if best.is_none_or(|b| cost < b.0) {
                    best = Some((cost, i, j));
                }
            }
        }
        match best {
            Some((cost, i, j)) if v.len() > max || cost <= 0 => {
                v[i] = v[i].union(&v[j]);
                v.swap_remove(j);
            }
            _ => break,
        }
    }
    v
}

/// At most this many pictures kept for nested `clipped` regions ([`GuiState`]).
const POOL: usize = 64;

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
    /// more pictures for `clipped`, by size: the regions inside a region (a month sliding in is one region holding every day's
    /// and every event bar's own) took a new picture each, every frame; at most [`POOL`] are kept
    pool: Vec<Pixmap>,
    /// the pointer shape the widgets of the last pass asked for ([`Gui::set_cursor`]; `None` = the default arrow). Every pass
    /// starts it at `None`; `wl.rs` sends it when it differs from the shape on screen and the pointer is over this surface
    pub cursor: Option<Shape>,
    /// the clipboard request of the last pass (Ctrl+C / Ctrl+X / Ctrl+V in a text field, [`super::textedit::Clip`]): every pass starts
    /// it at `None`; `wl.rs` takes it after the pass and carries it out
    pub clip: Option<super::textedit::Clip>,
    /// whether the client of this surface carries out [`clip`](Self::clip) requests (`wl.rs` with a `wl_data_device_manager` sets it
    /// when it makes the surface); `false` (the panel's own menus): Ctrl+C / Ctrl+X / Ctrl+V stay what they were in a field
    pub clipboard: bool,
    /// the op logs of partial repaint ([`Mode::Record`], [`take_damage`](Self::take_damage))
    dmg: Damage,
    /// the kept pictures of [`Gui::layer`], by id; a painting pass that does not draw a layer drops its picture
    layers: HashMap<Id, Layer>,
}

/// The kept picture of one [`Gui::layer`].
struct Layer {
    /// `None` until a pass draws it (a `Record` pass only logs)
    pm: Option<Pixmap>,
    /// the hash of what the picture holds: the record of the layer's drawing, its device rectangle and the scale
    key: u64,
    /// a painting pass of this frame drew (or recorded) the layer
    used: bool,
}

impl GuiState {
    /// After a [`Mode::Record`] pass (and its `finish`): the device rectangles whose pixels differ from the previously recorded frame,
    /// merged to at most `max` rectangles (the pair whose union adds the least area first), each grown by 1 px for anti-aliasing and
    /// cut to the window; the new log becomes the previous one. `None` = no previous frame (the first `Record`, [`forget_frame`]
    /// was called, the window's size or scale changed) or no `Record` pass since the last call: the caller repaints everything.
    ///
    /// The previous frame is also replaced by every painting [`Mode::Full`] pass once a `Record` pass was made: a full repaint is
    /// the frame on screen.
    ///
    /// [`forget_frame`]: Self::forget_frame
    pub fn take_damage(&mut self, max: usize) -> Option<Vec<DevRect>> {
        let new = self.dmg.done.take()?;
        let out = match &self.dmg.prev {
            Some(p) if p.win == new.win && p.dpr == new.dpr => Some(merge_damage(diff_ops(&p.ops, &new.ops), max, new.win)),
            _ => None,
        };
        self.dmg.prev = Some(new);
        out
    }

    /// The picture on screen is no longer the last recorded frame (a new buffer, a theme or font change): the next `take_damage`
    /// gives `None`.
    pub fn forget_frame(&mut self) {
        self.dmg.prev = None;
    }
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
    /// inside a [`layer`](Self::layer) `GuiState::pointer` is moved into what the layer holds; this is the pointer in the window, where
    /// the popups are (`None` = outside every layer: `GuiState::pointer` itself)
    window_pointer: Option<(f64, f64)>,
    /// the pointer is beside what the layer in progress (or one around it) shows: nothing in the layer is hit
    beside_layer: bool,
    consumed: bool,
    /// popups queued by this pass, drawn by `draw_popups` after everything else
    pub popups: Vec<super::fields::PopupDraw>,
    /// for a pass of a key (`Ev::Key`, `Ev::Text`): the key's character in the first layout (xkb layout 0, level 0), whatever layout
    /// is active - T, R, Z by the physical key on the Cyrillic layout, as GTK matches accelerators. `None` for other passes and for
    /// keys without a character; set by `wl.rs` (`wl::phys_table`) after `Gui::new`
    pub phys: Option<char>,
    /// the instant of the drawn frame: animations read it, not `Instant::now()`, so that the `Record` and `Within` passes of one frame
    /// see one time. `Gui::new` sets `Instant::now()`; the window loop overwrites it for the passes of one frame
    pub now: std::time::Instant,
    /// how this pass treats the pixels ([`set_mode`](Self::set_mode))
    mode: Mode,
    /// device offset of `pm` in the window: the top-left of `Mode::Within`'s rectangle at the top level, (0, 0) inside `clipped`
    dev: (i32, i32),
    /// the window's device size (`pm`'s, or [`set_window`](Self::set_window)'s)
    win_px: (u32, u32),
    /// this pass appends its primitives to the damage log (`Record`, or a painting `Full` pass of a tracked window)
    logging: bool,
    /// a `Within` pass has started drawing ([`enter_within`](Self::enter_within))
    entered: bool,
    /// the caller's picture of a `Within` pass while `pm` is the bigger picture the pass draws into (`finish` copies and swaps back)
    out: Option<Pixmap>,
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
            Some(Ev::Leave) => {
                // a held button keeps the pointer on its surface: one that leaves (a cancelled touch, a device that is gone) sends no
                // `Up` any more, so the press ends here; the widget that holds it (`active`) lets go in `finish`, as after an `Up`
                st.pointer_in = false;
                st.down = false;
                st.combo_press = None;
            }
            _ => {}
        }
        let clip = Rect::new(0.0, 0.0, f64::from(pm.width()) / dpr, f64::from(pm.height()) / dpr);
        st.cursor = None;
        st.clip = None;
        let win_px = (pm.width(), pm.height());
        let logging = st.dmg.tracking && paint;
        if logging {
            st.dmg.now.clear();
            st.dmg.now_curve = 0;
        }
        Gui {
            ui,
            pm,
            st,
            pal,
            dpr,
            ev,
            mods,
            paint,
            blocked: false,
            face: None,
            origin: (0.0, 0.0),
            clip,
            window_pointer: None,
            beside_layer: false,
            consumed: false,
            popups: Vec::new(),
            phys: None,
            now: std::time::Instant::now(),
            mode: Mode::Full,
            dev: (0, 0),
            win_px,
            logging,
            entered: false,
            out: None,
        }
    }

    /// How this pass treats the pixels; called right after `Gui::new`, before any widget. See [`Mode`].
    pub fn set_mode(&mut self, m: Mode) {
        self.mode = m;
        self.dev = match m {
            Mode::Within(d) => (d.x0, d.y0),
            Mode::Full | Mode::Record => (0, 0),
        };
        self.entered = false;
        self.logging = match m {
            Mode::Record => {
                self.st.dmg.tracking = true;
                self.paint
            }
            Mode::Full => self.st.dmg.tracking && self.paint,
            Mode::Within(_) => false,
        };
        self.st.dmg.now.clear();
        self.st.dmg.now_curve = 0;
    }

    /// The window's device size for a pass whose `pm` is not the window picture (a `Mode::Within` pass draws into a picture of its
    /// rectangle; a `Record` pass may get any picture): the clip of the pass becomes the window's, as `Gui::new` makes it from a
    /// window-sized `pm`. Called right after `Gui::new`.
    pub fn set_window(&mut self, w_px: u32, h_px: u32) {
        self.win_px = (w_px, h_px);
        self.clip = Rect::new(0.0, 0.0, f64::from(w_px) / self.dpr, f64::from(h_px) / self.dpr);
    }

    /// Asks for the pointer shape `shape` in this pass (an I-beam over a field, ...): a widget calls it while the pointer is over it
    /// (`hit`); the last call of the pass wins, a pass without a call means the default arrow (`GuiState::cursor`).
    pub fn set_cursor(&mut self, shape: Shape) {
        self.st.cursor = Some(shape);
    }

    /// Ends the pass: Tab moves the focus when no widget took the key, a released pointer ends every press, the popups of this pass become
    /// the ones the next pass keeps the pointer away from. Returns whether a widget consumed the event.
    pub fn finish(mut self) -> bool {
        if let (Some(mut out), Mode::Within(d)) = (self.out.take(), self.mode) {
            // the rectangle's part of the bigger picture this pass drew into goes into the caller's picture, and the caller gets it back
            let paint = PixmapPaint { blend_mode: tiny_skia::BlendMode::Source, ..PixmapPaint::default() };
            out.draw_pixmap(self.dev.0 - d.x0, self.dev.1 - d.y0, self.pm.as_ref(), &paint, Transform::identity(), None);
            std::mem::swap(self.pm, &mut out);
        }
        let st = self.st;
        if self.paint {
            // a layer this painting pass did not draw is over: its picture goes
            st.layers.retain(|_, l| std::mem::replace(&mut l.used, false));
        }
        if self.logging {
            let frame = Frame { ops: std::mem::take(&mut st.dmg.now), win: self.win_px, dpr: self.dpr.to_bits(), curve: st.dmg.now_curve };
            if self.mode == Mode::Record {
                st.dmg.done = Some(frame);
            } else {
                // a full repaint is the frame on screen
                st.dmg.done = None;
                st.dmg.prev = Some(frame);
            }
        }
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

    /// The pointer is inside `r` (clipped, and cut as the [`layer`](Self::layer) around it is) and nothing above the widget takes it.
    pub fn hit(&self, r: Rect) -> bool {
        let in_window = self.pointer_in_window();
        !self.blocked
            && self.st.pointer_in
            && !self.beside_layer
            && r.intersect(&self.clip).contains(self.st.pointer)
            && !self.st.captures.iter().any(|c| c.contains(in_window))
    }

    /// As [`hit`](Self::hit) for the popup itself: `r` is where the popup is in the window, inside a layer too (popups are drawn after
    /// everything else, no layer moves or cuts them).
    pub fn hit_popup(&self, r: Rect) -> bool {
        !self.blocked && self.st.pointer_in && r.contains(self.pointer_in_window())
    }

    /// The pointer in window coordinates, inside a [`layer`](Self::layer) too.
    pub(super) fn pointer_in_window(&self) -> (f64, f64) {
        self.window_pointer.unwrap_or(self.st.pointer)
    }

    pub fn pressed(&self, id: Id) -> bool {
        self.st.active == Some(id) && self.st.down
    }

    // ---- drawing -----------------------------------------------------------------------------------------------------------------

    fn tf(&self) -> Transform {
        let d = self.dpr as f32;
        // `dev` is (0, 0) except at the top level of a `Within` pass, where `origin` is (0, 0): the translation is then the exact integer
        let tx = -self.origin.0 * self.dpr - f64::from(self.dev.0);
        let ty = -self.origin.1 * self.dpr - f64::from(self.dev.1);
        Transform::from_row(d, 0.0, 0.0, d, tx as f32, ty as f32)
    }

    // ---- partial repaint: every pixel-touching primitive asks `op` whether to draw --------------------------------------------------

    /// Whether this pass needs the boxes and hashes of its primitives (a plain `Full` pass of an untracked window does not).
    fn tracks(&self) -> bool {
        self.logging || self.mode != Mode::Full
    }

    /// The current clip in window device px, one pixel wider on each side than its exact scaled bounds (the picture of `clipped` sits
    /// at the rounded position of its rectangle).
    fn clip_dev(&self) -> DevRect {
        let c = self.clip;
        let d = self.dpr;
        DevRect {
            x0: (c.x * d).floor() as i32 - 1,
            y0: (c.y * d).floor() as i32 - 1,
            x1: (c.right() * d).ceil() as i32 + 1,
            y1: (c.bottom() * d).ceil() as i32 + 1,
        }
    }

    /// The window device box of the logical rectangle `(x0, y0)..(x1, y1)`, 2 px wider on each side (anti-aliasing, and the half pixel
    /// a `clipped` picture's content may sit off the window grid).
    fn dev_box(&self, x0: f64, y0: f64, x1: f64, y1: f64) -> DevRect {
        let d = self.dpr;
        DevRect { x0: (x0 * d).floor() as i32 - 2, y0: (y0 * d).floor() as i32 - 2, x1: (x1 * d).ceil() as i32 + 2, y1: (y1 * d).ceil() as i32 + 2 }
    }

    /// A hasher already fed with what every primitive's pixels depend on besides its own parameters: the kind, the scale, the clip
    /// and the origin of the picture it draws into.
    fn hasher(&self, kind: u8) -> DefaultHasher {
        let mut h = DefaultHasher::new();
        kind.hash(&mut h);
        self.dpr.to_bits().hash(&mut h);
        for v in [self.clip.x, self.clip.y, self.clip.w, self.clip.h, self.origin.0, self.origin.1] {
            v.to_bits().hash(&mut h);
        }
        h
    }

    /// Appends `(bx ∩ clip, hash)` to the log when this pass logs.
    fn log(&mut self, bx: DevRect, hash: u64) {
        if self.logging
            && let Some(b) = bx.intersect(&self.clip_dev())
        {
            self.st.dmg.now.push((b, hash));
        }
    }

    /// Notes a curved or slanted piece of outline `ext` logical px long (see `Frame::curve`).
    fn curve(&mut self, ext: f64) {
        if self.logging {
            let px = (ext.abs() * self.dpr).ceil() as i32;
            self.st.dmg.now_curve = self.st.dmg.now_curve.max(px);
        }
    }

    /// The first drawing of a `Within(d)` pass: from here on `pm` is a picture of `d` grown by the recorded frame's `curve` + 2 px
    /// (cut to the window), whose top-left becomes `dev`; `finish` copies `d`'s part into the caller's picture. Without a recorded
    /// frame the picture is the whole window. Does nothing in other modes or when already done.
    fn enter_within(&mut self) {
        let Mode::Within(d) = self.mode else { return };
        if self.entered {
            return;
        }
        self.entered = true;
        let win = DevRect { x0: 0, y0: 0, x1: i32::try_from(self.win_px.0).unwrap_or(i32::MAX), y1: i32::try_from(self.win_px.1).unwrap_or(i32::MAX) };
        let margin = self.st.dmg.prev.as_ref().map_or(i32::MAX / 4, |f| f.curve.saturating_add(2));
        let e = d.grow(margin).intersect(&win).map_or(d, |e| e.union(&d));
        if e == d {
            return;
        }
        if let Some(mut big) = Pixmap::new((e.x1 - e.x0) as u32, (e.y1 - e.y0) as u32) {
            std::mem::swap(self.pm, &mut big);
            self.out = Some(big);
            self.dev = (e.x0, e.y0);
        }
    }

    /// The seam of every pixel-touching primitive (`bx` = its window device box, `hash` = everything that decides its pixels):
    /// `Full` draws (and logs when tracked), `Record` logs and does not draw, `Within(d)` draws only when the clipped box meets `d`.
    fn op(&mut self, bx: DevRect, hash: u64) -> bool {
        match self.mode {
            Mode::Full => {
                self.log(bx, hash);
                true
            }
            Mode::Record => {
                self.log(bx, hash);
                false
            }
            Mode::Within(d) => {
                let draws = bx.intersect(&self.clip_dev()).is_some_and(|b| b.intersect(&d).is_some());
                if draws {
                    self.enter_within();
                }
                draws
            }
        }
    }

    pub fn fill(&mut self, r: Rect, rad: f64, c: Rgba) {
        if !self.paint || c[3] == 0 {
            return;
        }
        if self.tracks() {
            let mut h = self.hasher(1);
            for v in [r.x, r.y, r.w, r.h, rad] {
                v.to_bits().hash(&mut h);
            }
            c.hash(&mut h);
            self.curve(rad.min(r.w / 2.0).min(r.h / 2.0).max(0.0));
            if !self.op(self.dev_box(r.x, r.y, r.right(), r.bottom()), h.finish()) {
                return;
            }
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
        if self.tracks() {
            let mut h = self.hasher(2);
            for v in [r.x, r.y, r.w, r.h, rad, width] {
                v.to_bits().hash(&mut h);
            }
            c.hash(&mut h);
            let m = width.abs();
            let inner = r.inset(width / 2.0);
            self.curve(rad.min(inner.w / 2.0).min(inner.h / 2.0).max(0.0) + m);
            if !self.op(self.dev_box(r.x - m, r.y - m, r.right() + m, r.bottom() + m), h.finish()) {
                return;
            }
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
        if self.tracks() {
            let mut h = self.hasher(3);
            let (mut x0, mut y0, mut x1, mut y1) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
            for p in pts {
                p.0.to_bits().hash(&mut h);
                p.1.to_bits().hash(&mut h);
                (x0, y0, x1, y1) = (x0.min(p.0), y0.min(p.1), x1.max(p.0), y1.max(p.1));
            }
            width.to_bits().hash(&mut h);
            c.hash(&mut h);
            let m = width.abs();
            // round caps and joins are curves of the width; a slanted segment counts whole
            let slanted = pts.windows(2).filter(|s| s[0].0 != s[1].0 && s[0].1 != s[1].1);
            let longest = slanted.map(|s| (s[1].0 - s[0].0).abs().max((s[1].1 - s[0].1).abs())).fold(0.0, f64::max);
            self.curve(longest + m);
            if !self.op(self.dev_box(x0 - m, y0 - m, x1 + m, y1 + m), h.finish()) {
                return;
            }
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
        // partial repaint: the region opens and closes with a mark in the log (box = the region), so that a region that appears,
        // disappears or moves damages its whole area. `Record` only narrows the clip; `Within(d)` draws the region's own picture,
        // exactly as `Full` does, only when the region meets `d`, and puts it at its window position minus `d`'s top-left
        let mark = self.tracks().then(|| {
            let mut h = self.hasher(10);
            for v in [r.x, r.y, r.w, r.h] {
                v.to_bits().hash(&mut h);
            }
            (self.clip_dev(), h.finish())
        });
        if let Some((bx, h)) = mark {
            self.log(bx, h);
        }
        let draws = match self.mode {
            Mode::Full => true,
            Mode::Record => false,
            Mode::Within(d) => self.clip_dev().intersect(&d).is_some(),
        };
        if self.paint && draws {
            self.enter_within();
        }
        let saved_dev = self.dev;
        let tmp = if self.paint && draws {
            let existing = self.st.scratch.take();
            match existing {
                Some(mut p) if p.width() == w && p.height() == h => {
                    p.fill(Color::TRANSPARENT);
                    Some(p)
                }
                other => {
                    self.st.scratch = other;
                    // a region inside a region (the scratch is the outer one's), or another size: a kept picture of this size
                    match self.st.pool.iter().position(|p| p.width() == w && p.height() == h) {
                        Some(at) => {
                            let mut p = self.st.pool.swap_remove(at);
                            p.fill(Color::TRANSPARENT);
                            Some(p)
                        }
                        None => Pixmap::new(w, h),
                    }
                }
            }
        } else {
            None
        };
        let out = if let Some(mut tmp) = tmp {
            self.origin = (r.x, r.y);
            self.dev = (0, 0);
            std::mem::swap(self.pm, &mut tmp);
            let out = f(self);
            std::mem::swap(self.pm, &mut tmp);
            self.origin = saved_origin;
            self.dev = saved_dev;
            let dx = ((r.x - saved_origin.0) * self.dpr).round() as i32 - saved_dev.0;
            let dy = ((r.y - saved_origin.1) * self.dpr).round() as i32 - saved_dev.1;
            self.pm.draw_pixmap(dx, dy, tmp.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            let is_match = self.st.scratch.as_ref().is_some_and(|p| p.width() == w && p.height() == h);
            if self.st.scratch.is_none() || (!is_match && self.st.scratch.as_ref().is_some_and(|p| tmp.width() * tmp.height() > p.width() * p.height())) {
                self.st.scratch = Some(tmp);
            } else if !is_match {
                if self.st.pool.len() >= POOL {
                    self.st.pool.remove(0);
                }
                self.st.pool.push(tmp);
            }
            out
        } else if mark.is_some() {
            // nothing of the region is drawn in this pass, but its primitives hash the origin they have when it is drawn
            self.origin = (r.x, r.y);
            self.dev = (0, 0);
            let out = f(self);
            self.origin = saved_origin;
            self.dev = saved_dev;
            out
        } else {
            f(self)
        };
        if let Some((bx, h)) = mark {
            self.log(bx, h ^ 1);
        }
        self.clip = saved_clip;
        out
    }

    /// A kept picture ("layer"): `f` draws in window coordinates, cut at `r`, into a picture of `r` kept under `id` between passes;
    /// the picture is put on the window at `r` moved by `offset` (rounded to whole device px) with `opacity`, cut at `r` (what moves
    /// out of `r` is cut, what it uncovers shows what was drawn under the layer). For a short motion of something costly to draw (a
    /// month sliding in): each frame only moves and fades the picture. `f` is `FnMut`: a changed picture runs it a second time.
    ///
    /// Every pass runs `f` for its logic, with the pointer moved by `-offset` so that hits match what shows; with the pointer beside
    /// what the layer shows (outside `r`, or cut by what is around the layer) nothing in it is hit. A painting pass first
    /// runs `f` recording only (no pixel, into the layer's own log) and compares the record's hash with the kept picture's: the
    /// same → the picture is reused; otherwise (or another size or scale) `f` runs again, as a plain repaint (no event; what it
    /// adds to the Tab order, the popups and the captures is dropped), into the picture. For partial repaint the layer is one op of
    /// the frame (its rectangle; the hash of its content, its offset in device px and its opacity); a `Within(d)` pass puts only
    /// its part in `d`. A layer that a painting pass does not draw loses its picture (no memory is kept after the motion).
    pub fn layer<R>(&mut self, id: Id, r: Rect, offset: (f64, f64), opacity: f64, mut f: impl FnMut(&mut Gui) -> R) -> R {
        let dpr = self.dpr;
        let dr = DevRect {
            x0: (r.x * dpr).floor() as i32,
            y0: (r.y * dpr).floor() as i32,
            x1: (r.right() * dpr).ceil() as i32,
            y1: (r.bottom() * dpr).ceil() as i32,
        };
        let off = ((offset.0 * dpr).round() as i32, (offset.1 * dpr).round() as i32);
        let (saved_clip, saved_origin, saved_dev) = (self.clip, self.origin, self.dev);
        let (pointer, saved_window_pointer, saved_beside) = (self.st.pointer, self.window_pointer, self.beside_layer);
        self.window_pointer = Some(self.pointer_in_window());
        self.beside_layer |= !r.intersect(&saved_clip).contains(pointer);
        self.st.pointer = (pointer.0 - offset.0, pointer.1 - offset.1);
        self.clip = r.intersect(&saved_clip);
        if !self.paint || dr.is_empty() {
            let out = f(self);
            (self.st.pointer, self.window_pointer, self.beside_layer) = (pointer, saved_window_pointer, saved_beside);
            self.clip = saved_clip;
            return out;
        }
        // the picture's pixel (0, 0) is the window's device pixel (dr.x0, dr.y0): drawn into it exactly as onto the window
        self.origin = (0.0, 0.0);
        self.dev = (dr.x0, dr.y0);
        // 1. the record: the logic runs, every primitive goes into the layer's own log
        let (saved_mode, saved_logging) = (self.mode, self.logging);
        let outer_now = std::mem::take(&mut self.st.dmg.now);
        let outer_curve = self.st.dmg.now_curve;
        self.mode = Mode::Record;
        self.logging = true;
        let out = f(self);
        let ops = std::mem::replace(&mut self.st.dmg.now, outer_now);
        self.st.dmg.now_curve = outer_curve;
        self.mode = saved_mode;
        self.logging = saved_logging;
        let mut h = DefaultHasher::new();
        ops.hash(&mut h);
        (dr, dpr.to_bits()).hash(&mut h);
        for v in [self.clip.x, self.clip.y, self.clip.w, self.clip.h] {
            v.to_bits().hash(&mut h);
        }
        let key = h.finish();
        self.clip = saved_clip;
        self.origin = saved_origin;
        self.dev = saved_dev;
        // 2. the layer's one op in the frame
        let mut h = self.hasher(11);
        key.hash(&mut h);
        off.hash(&mut h);
        opacity.to_bits().hash(&mut h);
        let shown = DevRect { x0: dr.x0 + off.0, y0: dr.y0 + off.1, x1: dr.x1 + off.0, y1: dr.y1 + off.1 }.intersect(&dr);
        let draws = self.op(dr, h.finish()) && shown.is_some();
        let mut kept = self.st.layers.remove(&id).unwrap_or(Layer { pm: None, key: 0, used: false });
        kept.used = true;
        if draws {
            // 3. the picture: kept, or drawn again as a plain repaint
            let (w, hh) = ((dr.x1 - dr.x0) as u32, (dr.y1 - dr.y0) as u32);
            if kept.pm.is_none() || kept.key != key {
                let mut pic = match kept.pm.take() {
                    Some(mut p) if p.width() == w && p.height() == hh => {
                        p.fill(Color::TRANSPARENT);
                        Some(p)
                    }
                    _ => Pixmap::new(w, hh),
                };
                if let Some(pic) = &mut pic {
                    let ev = self.ev.take();
                    let lens = (self.st.order_now.len(), self.st.captures_now.len(), self.popups.len());
                    self.clip = r.intersect(&saved_clip);
                    self.origin = (0.0, 0.0);
                    self.dev = (dr.x0, dr.y0);
                    self.mode = Mode::Full;
                    self.logging = false;
                    std::mem::swap(self.pm, pic);
                    let _ = f(self);
                    std::mem::swap(self.pm, pic);
                    self.st.order_now.truncate(lens.0);
                    self.st.captures_now.truncate(lens.1);
                    self.popups.truncate(lens.2);
                    (self.mode, self.logging, self.ev) = (saved_mode, saved_logging, ev);
                    (self.clip, self.origin, self.dev) = (saved_clip, saved_origin, saved_dev);
                }
                kept.pm = pic;
                kept.key = key;
            }
            // 4. onto the window: `pm`'s pixel (0, 0) is the window's device pixel `base`
            if let Some(pic) = &kept.pm {
                let base = ((self.origin.0 * dpr).round() as i32 + self.dev.0, (self.origin.1 * dpr).round() as i32 + self.dev.1);
                let mut area = shown.unwrap_or(dr);
                if let Mode::Within(d) = self.mode {
                    area = area.intersect(&d).unwrap_or(DevRect { x0: 0, y0: 0, x1: 0, y1: 0 });
                }
                let area = DevRect { x0: area.x0 - base.0, y0: area.y0 - base.1, x1: area.x1 - base.0, y1: area.y1 - base.1 };
                composite(self.pm, (dr.x0 + off.0 - base.0, dr.y0 + off.1 - base.1), pic, area, opacity);
            }
        }
        self.st.layers.insert(id, kept);
        (self.st.pointer, self.window_pointer, self.beside_layer) = (pointer, saved_window_pointer, saved_beside);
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
        if self.tracks() {
            let mut h = self.hasher(4);
            s.hash(&mut h);
            for v in [x, y, t.factor, t.opacity, st.opacity] {
                v.to_bits().hash(&mut h);
            }
            st.family.hash(&mut h);
            st.size_px.to_bits().hash(&mut h);
            st.bold.hash(&mut h);
            st.colour.hash(&mut h);
            // the run's box widened by half the line height on each side (overhangs of italics, accents, descenders)
            let m = run.height / 2.0;
            if !self.op(self.dev_box(x - m, y - m, x + run.width + m, y + run.height + m), h.finish()) {
                return;
            }
        }
        // `dev` is (0, 0) except at the top level of a `Within` pass: there the glyphs are placed in window device pixels exactly as
        // a whole-window paint places them and then shifted by whole pixels (`draw_freetype_at`); subtracting `dev / dpr` from the
        // logical position instead moved a glyph by a pixel where the 26.6 position fell on a rounding edge ("+11 more" at 2.25)
        let dev = (i64::from(self.dev.0), i64::from(self.dev.1));
        self.ui.engine.draw_freetype_at(self.pm, &run, &st, x - self.origin.0, y - self.origin.1, dev);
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
        if self.tracks() {
            let Some((w, ht)) = self.st.icons.get(&key).and_then(Option::as_ref).map(|p| (p.width(), p.height())) else {
                return;
            };
            let mut h = self.hasher(5);
            name.hash(&mut h);
            size.hash(&mut h);
            (w, ht).hash(&mut h);
            for v in [x, y, opacity] {
                v.to_bits().hash(&mut h);
            }
            let (ww, hh) = (f64::from(w) / self.dpr, f64::from(ht) / self.dpr);
            if !self.op(self.dev_box(x, y, x + ww, y + hh), h.finish()) {
                return;
            }
        }
        if let Some(Some(pm)) = self.st.icons.get(&key) {
            let dx = ((x - self.origin.0) * self.dpr).round() as i32 - self.dev.0;
            let dy = ((y - self.origin.1) * self.dpr).round() as i32 - self.dev.1;
            let paint = PixmapPaint { opacity: opacity as f32, ..PixmapPaint::default() };
            self.pm.draw_pixmap(dx, dy, pm.as_ref(), &paint, Transform::identity(), None);
        }
    }

    /// A ready picture (`dpr` pixels per logical px) with its top-left corner at (`x`, `y`).
    pub fn picture(&mut self, pm: &Pixmap, x: f64, y: f64) {
        if !self.paint {
            return;
        }
        if self.tracks() {
            let mut h = self.hasher(6);
            fast_hash(pm.data()).hash(&mut h);
            (pm.width(), pm.height()).hash(&mut h);
            x.to_bits().hash(&mut h);
            y.to_bits().hash(&mut h);
            let (ww, hh) = (f64::from(pm.width()) / self.dpr, f64::from(pm.height()) / self.dpr);
            if !self.op(self.dev_box(x, y, x + ww, y + hh), h.finish()) {
                return;
            }
        }
        let dx = ((x - self.origin.0) * self.dpr).round() as i32 - self.dev.0;
        let dy = ((y - self.origin.1) * self.dpr).round() as i32 - self.dev.1;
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

    /// A horizontal slider; `Some(v)` while the user changes the value (pointer drag, Left / Right by `step`). A dialog that opens over
    /// the window ends the drag: with the button still held when it closes, the slider moves again only from a new press.
    pub fn slider(&mut self, id: &str, r: Rect, value: f64, min: f64, max: f64, step: f64) -> Option<f64> {
        let id = self.id(id);
        self.focusable(id, true);
        if self.blocked && self.st.active == Some(id) {
            self.st.active = None;
        }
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
        // each of these colours of the repo's theme equals its fallback: what tells a theme that was read from the fallbacks is a
        // theme of other colours
        let o = Pal::from_theme(
            r##"{"surface": "#010203", "surface_raised": "#040506", "background": "#070809", "dim": "#0a0b0c",
                "foreground": "#0d0e0f", "muted": "#101112", "accent": "#131415", "danger": "#161718", "light": "#191a1b"}"##,
        );
        assert_eq!(
            [o.window, o.raised, o.field, o.border, o.fg, o.muted, o.accent, o.danger, o.light],
            [
                [1, 2, 3, 255],
                [4, 5, 6, 255],
                [7, 8, 9, 255],
                [10, 11, 12, 255],
                [13, 14, 15, 255],
                [16, 17, 18, 255],
                [19, 20, 21, 255],
                [22, 23, 24, 255],
                [25, 26, 27, 255],
            ],
        );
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
        // the kept picture stays in place also when the pass draws into a new one and drops it: what it holds tells which was drawn into
        let kept = gst.scratch.as_ref().unwrap().pixel(25, 25).expect("a pixel of the region");
        assert_eq!([kept.red(), kept.green(), kept.blue(), kept.alpha()], [0, 255, 0, 255], "the second pass did not draw into the kept picture");
    }

    // ---- partial repaint -----------------------------------------------------------------------------------------------------------

    /// The state of the fake app frame of the partial repaint tests.
    #[derive(Clone)]
    struct App {
        hover: usize,
        labels: Vec<String>,
        /// one chip drawn off its cell by this logical offset
        moved: (usize, f64, f64),
        inner: String,
        scroll: f64,
        tick: (f64, f64),
        /// a layer's (offset x, offset y, opacity), its text, and how many times its drawing ran
        layer: Option<(f64, f64, f64)>,
        layer_text: String,
        calls: std::cell::Cell<usize>,
    }

    impl App {
        fn new() -> App {
            App {
                hover: 0,
                labels: (0..30).map(|i| format!("Chip {i}")).collect(),
                moved: (12, 0.0, 0.0),
                inner: "Inside the clipped region".into(),
                scroll: 0.0,
                tick: (300.0, 362.0),
                layer: None,
                layer_text: "A layer".into(),
                calls: std::cell::Cell::new(0),
            }
        }
    }

    const WIN: (f64, f64) = (420.0, 400.0);

    fn frame(g: &mut Gui, a: &App) {
        let pal = g.pal.clone();
        g.fill(Rect::new(0.0, 0.0, WIN.0, WIN.1), 0.0, pal.window);
        g.text(12.0, 8.0, "Partial repaint", T::BOLD);
        for i in 0..30 {
            let (col, row) = (i % 3, i / 3);
            let mut r = Rect::new(10.5 + col as f64 * 133.0, 32.0 + row as f64 * 27.5, 124.0, 24.0);
            if i == a.moved.0 {
                r = r.moved(a.moved.1, a.moved.2);
            }
            let c = if i == a.hover { pal.accent } else { pal.raised };
            g.fill(r, 7.0, c);
            if i % 4 == 0 {
                g.stroke(r, 7.0, pal.border, 1.0);
            }
            g.text_in(r.inset(4.0), &a.labels[i], T::NORMAL, Align::Centre);
        }
        let clip = Rect::new(15.25, 312.0, 250.0, 70.0);
        g.stroke(clip.inset(-2.0), 4.0, pal.border, 1.5);
        g.clipped(clip, |g| {
            let y = clip.y + 4.0 - a.scroll;
            for k in 0..4 {
                let yy = y + f64::from(k) * 22.0;
                g.fill(Rect::new(clip.x + 6.0, yy, 220.0, 18.0), 4.0, pal.raised);
                g.text(clip.x + 10.0, yy, &format!("{} {k}", a.inner), T::SMALL);
            }
        });
        g.polyline(&[(a.tick.0, a.tick.1), (a.tick.0 + 8.0, a.tick.1 + 8.0), (a.tick.0 + 24.0, a.tick.1 - 10.0)], pal.fg, 2.0);
        g.icon("go-next", 16, 380.25, 340.5, 0.8);
        g.disc(395.0, 380.0, 6.5, pal.danger);
        if let Some((dx, dy, op)) = a.layer {
            // over the clipped region, the tick, the icon and the disc: what the layer uncovers shows them
            let r = Rect::new(140.25, 296.5, 262.0, 92.0);
            g.layer(id_of("test.layer"), r, (dx, dy), op, |g| {
                a.calls.set(a.calls.get() + 1);
                g.fill(r.inset(3.0), 9.0, pal.raised);
                g.stroke(r.inset(3.0), 9.0, pal.border, 1.25);
                g.text(r.x + 14.0, r.y + 12.0, &a.layer_text, T::BOLD);
                g.fill(Rect::new(r.x + 14.5, r.y + 40.0, 90.0, 22.0), 6.0, with_alpha(pal.accent, 0.6));
                g.polyline(&[(r.x + 130.0, r.y + 60.0), (r.x + 140.0, r.y + 70.0), (r.x + 160.0, r.y + 45.0)], pal.fg, 2.0);
                g.clipped(Rect::new(r.x + 180.0, r.y + 20.0, 60.0, 40.0), |g| {
                    g.text(r.x + 176.0, r.y + 28.0, "cut text inside", T::NORMAL);
                });
            });
        }
    }

    struct Rig {
        ui: Ui,
        pal: Pal,
    }

    fn rig() -> Rig {
        let text = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let env = |k: &str| std::env::var(k).ok();
        let session = crate::data::sessionconfig::SessionConfig::read(&env);
        Rig { ui: Ui::load(&env, text, &session).expect("ui"), pal: Pal::from_theme(text) }
    }

    fn win_px(dpr: f64) -> (u32, u32) {
        ((WIN.0 * dpr).ceil() as u32, (WIN.1 * dpr).ceil() as u32)
    }

    fn pass(rig: &mut Rig, pm: &mut Pixmap, gst: &mut GuiState, dpr: f64, mode: Mode, a: &App) {
        pass_sized(rig, pm, gst, win_px(dpr), dpr, mode, a);
    }

    /// A pass of a window of `w` x `h` device px, whatever its scale.
    fn pass_sized(rig: &mut Rig, pm: &mut Pixmap, gst: &mut GuiState, (w, h): (u32, u32), dpr: f64, mode: Mode, a: &App) {
        let mut g = Gui::new(&mut rig.ui, pm, gst, &rig.pal, Pass { dpr, ev: None, mods: Mods::default(), paint: true });
        g.set_window(w, h);
        g.set_mode(mode);
        frame(&mut g, a);
        g.finish();
    }

    fn full_render(rig: &mut Rig, dpr: f64, a: &App) -> Pixmap {
        let (w, h) = win_px(dpr);
        let mut pm = Pixmap::new(w, h).expect("pixmap");
        pass(rig, &mut pm, &mut GuiState::default(), dpr, Mode::Full, a);
        pm
    }

    /// Record, take the damage, draw each rectangle in its own `Within` pass and put it on `pm`. Returns the rectangles.
    fn partial(rig: &mut Rig, pm: &mut Pixmap, gst: &mut GuiState, dpr: f64, a: &App) -> Vec<DevRect> {
        let before = pm.data().to_vec();
        pass(rig, pm, gst, dpr, Mode::Record, a);
        assert!(pm.data() == before.as_slice(), "a Record pass touched a pixel");
        let rects = gst.take_damage(4).expect("a previous frame");
        assert!(rects.len() <= 4);
        for d in &rects {
            let mut tmp = Pixmap::new((d.x1 - d.x0) as u32, (d.y1 - d.y0) as u32).expect("scratch");
            pass(rig, &mut tmp, gst, dpr, Mode::Within(*d), a);
            let paint = PixmapPaint { blend_mode: tiny_skia::BlendMode::Source, ..PixmapPaint::default() };
            pm.draw_pixmap(d.x0, d.y0, tmp.as_ref(), &paint, Transform::identity(), None);
        }
        rects
    }

    fn differing(a: &Pixmap, b: &Pixmap) -> usize {
        let w = a.width() as usize;
        let bad: Vec<(usize, usize)> =
            a.data().chunks(4).zip(b.data().chunks(4)).enumerate().filter(|(_, (x, y))| x != y).map(|(i, _)| (i % w, i / w)).collect();
        if !bad.is_empty() {
            eprintln!("differing pixels (x, y): {:?}", &bad[..bad.len().min(40)]);
        }
        bad.len()
    }

    /// A named change of the fake app's state.
    type Step = (&'static str, Box<dyn Fn(&mut App)>);

    #[test]
    fn partial_repaint_equals_full_repaint() {
        let mut rig = rig();
        for dpr in [1.0, 2.25] {
            let (w, h) = win_px(dpr);
            let mut gst = GuiState::default();
            let mut pm = Pixmap::new(w, h).expect("pixmap");
            let mut a = App::new();
            // the window loop's first frame: Record gives None, so everything is drawn
            pass(&mut rig, &mut pm, &mut gst, dpr, Mode::Record, &a);
            assert!(gst.take_damage(4).is_none());
            pass(&mut rig, &mut pm, &mut gst, dpr, Mode::Full, &a);
            let steps: Vec<Step> = vec![
                ("hover moves", Box::new(|a: &mut App| a.hover = 5)),
                ("a label changes", Box::new(|a: &mut App| a.labels[7] = "A much longer label".into())),
                ("a chip moves", Box::new(|a: &mut App| a.moved = (12, 3.5, 1.25))),
                ("the clipped region scrolls and changes", Box::new(|a: &mut App| {
                    a.scroll = 7.5;
                    a.inner = "Changed inside".into();
                })),
                ("nothing changes", Box::new(|_: &mut App| {})),
                ("several things at once", Box::new(|a: &mut App| {
                    a.hover = 29;
                    a.tick = (310.5, 355.25);
                    a.labels[0] = "Zero".into();
                    a.moved = (12, -2.0, 0.0);
                })),
                ("hover leaves the chips", Box::new(|a: &mut App| a.hover = 99)),
            ];
            for (what, change) in &steps {
                change(&mut a);
                let rects = partial(&mut rig, &mut pm, &mut gst, dpr, &a);
                if *what == "nothing changes" {
                    assert!(rects.is_empty(), "dpr {dpr}: an unchanged frame gave damage {rects:?}");
                } else {
                    assert!(!rects.is_empty(), "dpr {dpr}, {what}: no damage");
                    let area: i64 = rects.iter().map(DevRect::area).sum();
                    assert!(area < i64::from(w) * i64::from(h) / 2, "dpr {dpr}, {what}: damage {rects:?} is half the window");
                }
                let full = full_render(&mut rig, dpr, &a);
                let n = differing(&pm, &full);
                assert!(n == 0, "dpr {dpr}, {what}: {n} pixels differ from a full repaint (damage {rects:?})");
                assert!(pm.data() == full.data());
            }
        }
    }

    #[test]
    fn a_kept_layer_gives_the_bytes_of_a_redrawn_one_and_changed_content_redraws() {
        let mut rig = rig();
        for dpr in [1.0, 2.25] {
            let (w, h) = win_px(dpr);
            let mut gst = GuiState::default();
            let mut pm = Pixmap::new(w, h).expect("pixmap");
            let mut a = App::new();
            a.layer = Some((0.0, 0.0, 1.0));
            pass(&mut rig, &mut pm, &mut gst, dpr, Mode::Full, &a);
            assert_eq!(a.calls.replace(0), 2, "the first pass records and draws");
            let steps: Vec<Step> = vec![
                ("nothing changes", Box::new(|_: &mut App| {})),
                ("the layer moves", Box::new(|a: &mut App| a.layer = Some((7.3, -2.6, 1.0)))),
                ("the layer fades", Box::new(|a: &mut App| a.layer = Some((-11.0, 0.0, 0.43)))),
                ("what is under it changes", Box::new(|a: &mut App| a.inner = "Changed under the layer".into())),
            ];
            for (what, change) in &steps {
                change(&mut a);
                pass(&mut rig, &mut pm, &mut gst, dpr, Mode::Full, &a);
                assert_eq!(a.calls.replace(0), 1, "dpr {dpr}, {what}: the kept picture is reused");
                let full = full_render(&mut rig, dpr, &a);
                a.calls.set(0);
                assert_eq!(differing(&pm, &full), 0, "dpr {dpr}, {what}: a kept picture differs from a redrawn one");
            }
            a.layer_text = "Another text".into();
            pass(&mut rig, &mut pm, &mut gst, dpr, Mode::Full, &a);
            assert_eq!(a.calls.replace(0), 2, "dpr {dpr}: changed content draws the picture again");
            let full = full_render(&mut rig, dpr, &a);
            assert_eq!(differing(&pm, &full), 0, "dpr {dpr}: the redrawn picture differs");
            assert_eq!(gst.layers.len(), 1);
            a.layer = None;
            pass(&mut rig, &mut pm, &mut gst, dpr, Mode::Full, &a);
            assert!(gst.layers.is_empty(), "a layer not drawn in a painting pass keeps no picture");
        }
    }

    #[test]
    fn partial_repaint_with_a_moving_layer_equals_full_repaint() {
        let mut rig = rig();
        for dpr in [1.0, 2.25] {
            let (w, h) = win_px(dpr);
            let mut gst = GuiState::default();
            let mut pm = Pixmap::new(w, h).expect("pixmap");
            let mut a = App::new();
            pass(&mut rig, &mut pm, &mut gst, dpr, Mode::Record, &a);
            assert!(gst.take_damage(4).is_none());
            pass(&mut rig, &mut pm, &mut gst, dpr, Mode::Full, &a);
            let steps: Vec<Step> = vec![
                ("the layer appears", Box::new(|a: &mut App| a.layer = Some((24.0, 0.0, 0.1)))),
                ("it moves and shows more", Box::new(|a: &mut App| a.layer = Some((13.7, 0.0, 0.55)))),
                ("nothing changes", Box::new(|_: &mut App| {})),
                ("it moves up and left", Box::new(|a: &mut App| a.layer = Some((-6.2, -3.4, 0.8)))),
                ("its content changes", Box::new(|a: &mut App| a.layer_text = "Changed in the layer".into())),
                ("a chip outside it lights", Box::new(|a: &mut App| a.hover = 4)),
                ("it rests", Box::new(|a: &mut App| a.layer = Some((0.0, 0.0, 1.0)))),
                ("it goes", Box::new(|a: &mut App| a.layer = None)),
            ];
            for (what, change) in &steps {
                change(&mut a);
                let rects = partial(&mut rig, &mut pm, &mut gst, dpr, &a);
                if *what == "nothing changes" {
                    assert!(rects.is_empty(), "dpr {dpr}: an unchanged frame gave damage {rects:?}");
                } else {
                    assert!(!rects.is_empty(), "dpr {dpr}, {what}: no damage");
                }
                let full = full_render(&mut rig, dpr, &a);
                let n = differing(&pm, &full);
                assert!(n == 0, "dpr {dpr}, {what}: {n} pixels differ from a full repaint (damage {rects:?})");
            }
        }
    }

    #[test]
    fn inside_a_layer_the_pointer_hits_what_shows() {
        let mut rig = rig();
        let mut pm = Pixmap::new(200, 100).expect("pixmap");
        let mut gst = GuiState { pointer: (60.0, 30.0), pointer_in: true, ..GuiState::default() };
        let mut g = Gui::new(&mut rig.ui, &mut pm, &mut gst, &rig.pal, Pass { dpr: 1.0, ev: None, mods: Mods::default(), paint: false });
        // the layer is moved 40 px right: what shows at x = 60 is what it holds at x = 20
        let hits = g.layer(1, Rect::new(0.0, 0.0, 200.0, 100.0), (40.0, 0.0), 1.0, |g| {
            (g.hit(Rect::new(10.0, 20.0, 20.0, 20.0)), g.hit(Rect::new(50.0, 20.0, 20.0, 20.0)))
        });
        assert_eq!(hits, (true, false));
        assert!(g.hit(Rect::new(50.0, 20.0, 20.0, 20.0)), "outside the layer the pointer is where it is");
        g.finish();
    }

    #[test]
    fn beside_what_a_layer_shows_nothing_of_it_is_hit() {
        let mut rig = rig();
        let mut pm = Pixmap::new(200, 100).expect("pixmap");
        let r = Rect::new(0.0, 0.0, 100.0, 100.0);
        let mut hit_at = |x: f64, widget: Rect| {
            let mut gst = GuiState { pointer: (x, 30.0), pointer_in: true, ..GuiState::default() };
            let mut g = Gui::new(&mut rig.ui, &mut pm, &mut gst, &rig.pal, Pass { dpr: 1.0, ev: None, mods: Mods::default(), paint: false });
            let hit = g.layer(1, r, (40.0, 0.0), 1.0, |g| g.hit(widget));
            assert!(g.hit(Rect::new(x - 5.0, 20.0, 10.0, 20.0)), "after the layer the pointer is where it is, and nothing cuts it");
            g.finish();
            hit
        };
        // moved 40 px right, the widget would show at 110..130; the layer is cut at x = 100
        assert!(!hit_at(120.0, Rect::new(70.0, 20.0, 20.0, 20.0)), "a point beside the layer hit a widget that is cut away");
        // a widget across the cut takes the part that shows and no more
        assert!(hit_at(95.0, Rect::new(50.0, 20.0, 20.0, 20.0)));
        assert!(!hit_at(105.0, Rect::new(50.0, 20.0, 20.0, 20.0)));
        assert!(hit_at(60.0, Rect::new(10.0, 20.0, 20.0, 20.0)), "inside the shown part the moved widget is hit");
        // what the moved layer uncovers belongs to what is under it
        assert!(!hit_at(20.0, Rect::new(-30.0, 20.0, 20.0, 20.0)));
    }

    #[test]
    fn a_painted_layer_hits_as_an_unpainted_one_and_gives_the_pointer_back() {
        let mut rig = rig();
        let mut pm = Pixmap::new(200, 100).expect("pixmap");
        for (x, shown) in [(60.0, true), (120.0, false)] {
            let mut gst = GuiState { pointer: (x, 30.0), pointer_in: true, ..GuiState::default() };
            let mut g = Gui::new(&mut rig.ui, &mut pm, &mut gst, &rig.pal, Pass { dpr: 1.0, ev: None, mods: Mods::default(), paint: true });
            let widget = Rect::new(x - 50.0, 20.0, 20.0, 20.0);
            let mut runs = Vec::new();
            g.layer(1, Rect::new(0.0, 0.0, 100.0, 100.0), (40.0, 0.0), 1.0, |g| {
                runs.push(g.hit(widget));
                g.fill(widget, 0.0, [255, 0, 0, 255]);
            });
            assert_eq!(runs, [shown, shown], "x = {x}: the record and the drawing see one pointer");
            assert!(g.hit(Rect::new(x - 5.0, 20.0, 10.0, 20.0)), "x = {x}: after the layer the pointer is where it is");
            g.finish();
            assert_eq!(gst.pointer, (x, 30.0));
        }
    }

    #[test]
    fn a_layer_in_a_layer_is_not_hit_where_the_outer_one_is_cut() {
        let mut rig = rig();
        let mut pm = Pixmap::new(200, 100).expect("pixmap");
        let r = Rect::new(0.0, 0.0, 100.0, 100.0);
        let mut hit_at = |x: f64| {
            let mut gst = GuiState { pointer: (x, 30.0), pointer_in: true, ..GuiState::default() };
            let mut g = Gui::new(&mut rig.ui, &mut pm, &mut gst, &rig.pal, Pass { dpr: 1.0, ev: None, mods: Mods::default(), paint: false });
            // 40 px and 30 px right: the widget at 0..20 shows at 70..90, the one at 40..60 would show at 110..130
            let hits = g.layer(1, r, (40.0, 0.0), 1.0, |g| {
                g.layer(2, r, (30.0, 0.0), 1.0, |g| (g.hit(Rect::new(0.0, 20.0, 20.0, 20.0)), g.hit(Rect::new(40.0, 20.0, 20.0, 20.0))))
            });
            g.finish();
            hits
        };
        assert_eq!(hit_at(80.0), (true, false));
        assert_eq!(hit_at(120.0), (false, false));
    }

    #[test]
    fn inside_a_layer_a_popup_covers_what_is_under_it_in_the_window() {
        let mut rig = rig();
        let mut pm = Pixmap::new(200, 100).expect("pixmap");
        // the pointer is at x = 60 of the window; the layer, moved 40 px right, shows there what it holds at x = 20
        let mut hits_under = |popup: Rect| {
            let mut gst = GuiState { pointer: (60.0, 30.0), pointer_in: true, captures: vec![popup], ..GuiState::default() };
            let mut g = Gui::new(&mut rig.ui, &mut pm, &mut gst, &rig.pal, Pass { dpr: 1.0, ev: None, mods: Mods::default(), paint: false });
            let hits = g.layer(1, Rect::new(0.0, 0.0, 200.0, 100.0), (40.0, 0.0), 1.0, |g| (g.hit(Rect::new(10.0, 20.0, 20.0, 20.0)), g.hit_popup(popup)));
            g.finish();
            hits
        };
        assert_eq!(hits_under(Rect::new(50.0, 20.0, 20.0, 20.0)), (false, true), "the popup is over the point: it takes it, the widget does not");
        assert_eq!(hits_under(Rect::new(10.0, 20.0, 20.0, 20.0)), (true, false), "the popup is elsewhere in the window");
    }

    #[test]
    fn a_pointer_that_leaves_ends_the_press() {
        let mut rig = rig();
        let mut pm = Pixmap::new(200, 100).expect("pixmap");
        let (button, slider) = (Rect::new(10.0, 10.0, 100.0, 30.0), Rect::new(10.0, 50.0, 116.0, 20.0));
        let mut pass = |gst: &mut GuiState, ev: Ev| {
            let mut g = Gui::new(&mut rig.ui, &mut pm, gst, &rig.pal, Pass { dpr: 1.0, ev: Some(ev), mods: Mods::default(), paint: true });
            g.button("b", button, None, "OK", true);
            let moved = g.slider("s", slider, 0.0, 0.0, 100.0, 1.0);
            g.finish();
            // a point of the button beside its label
            let p = pm.pixel(18, 18).expect("a pixel of the button").demultiply();
            (moved, [p.red(), p.green(), p.blue(), p.alpha()])
        };
        let hovered = pass(&mut GuiState::default(), Ev::Move(60.0, 25.0)).1;
        let idle = pass(&mut GuiState::default(), Ev::Move(150.0, 90.0)).1;
        assert_ne!(hovered, idle);

        // a press beside the widgets, and one that holds the slider; no release comes, the device is gone
        for x in [150.0, 68.0] {
            let mut gst = GuiState::default();
            let held = pass(&mut gst, Ev::Down(x, 60.0)).0;
            assert_eq!((held, gst.active), if x == 68.0 { (Some(50.0), Some(id_of("s"))) } else { (None, None) });
            gst.combo_press = Some((id_of("c"), 2));
            pass(&mut gst, Ev::Leave);
            assert!(!gst.down, "press at {x}: the pointer left and the press goes on");
            assert_eq!(gst.active, None, "press at {x}: a widget still holds the press");
            assert_eq!(gst.combo_press, None, "press at {x}: a row of a combo list still holds the press");
            assert_eq!(pass(&mut gst, Ev::Move(88.0, 60.0)).0, None, "press at {x}: the slider follows a pointer that presses nothing");
            assert_eq!(pass(&mut gst, Ev::Move(60.0, 25.0)).1, hovered, "press at {x}: the button under the pointer shows no hover");
        }
    }

    #[test]
    fn a_dialog_over_the_window_ends_the_drag_of_a_slider() {
        let mut rig = rig();
        let mut pm = Pixmap::new(200, 100).expect("pixmap");
        // the track is 100 px long: x = 18 is 0, x = 118 is 100
        let mut pass = |gst: &mut GuiState, ev: Option<Ev>, blocked: bool| {
            let paint = ev.is_none();
            let mut g = Gui::new(&mut rig.ui, &mut pm, gst, &rig.pal, Pass { dpr: 1.0, ev, mods: Mods::default(), paint });
            g.blocked = blocked;
            let moved = g.slider("s", Rect::new(10.0, 50.0, 116.0, 20.0), 50.0, 0.0, 100.0, 1.0);
            (moved, g.finish())
        };
        let mut gst = GuiState::default();
        assert_eq!(pass(&mut gst, Some(Ev::Down(68.0, 60.0)), false), (Some(50.0), true));
        assert_eq!(pass(&mut gst, Some(Ev::Move(78.0, 60.0)), false), (Some(60.0), true), "the drag is in progress");
        assert_eq!(pass(&mut gst, Some(Ev::Move(88.0, 60.0)), true), (None, false), "the slider follows the pointer under the dialog");
        assert_eq!(pass(&mut gst, Some(Ev::Move(98.0, 60.0)), false), (None, false), "the dialog closed and the drag came back by itself");
        pass(&mut gst, Some(Ev::Up(98.0, 60.0)), false);
        assert_eq!(pass(&mut gst, Some(Ev::Down(98.0, 60.0)), false), (Some(80.0), true), "a new press drags again");
        // the pointer rests while the dialog is there: the frame that shows it ends the drag
        pass(&mut gst, None, true);
        assert_eq!(pass(&mut gst, Some(Ev::Move(108.0, 60.0)), false), (None, false), "the drag outlived a dialog the pointer did not move under");
    }

    #[test]
    fn unchanged_frame_has_no_damage_and_first_record_has_none() {
        let mut rig = rig();
        let dpr = 2.25;
        let (w, h) = win_px(dpr);
        let mut gst = GuiState::default();
        let mut pm = Pixmap::new(w, h).expect("pixmap");
        let a = App::new();
        assert!(gst.take_damage(4).is_none(), "no Record pass yet");
        pass(&mut rig, &mut pm, &mut gst, dpr, Mode::Record, &a);
        assert!(gst.take_damage(4).is_none(), "the first Record has no previous frame");
        pass(&mut rig, &mut pm, &mut gst, dpr, Mode::Record, &a);
        assert_eq!(gst.take_damage(4), Some(Vec::new()));
        gst.forget_frame();
        pass(&mut rig, &mut pm, &mut gst, dpr, Mode::Record, &a);
        assert!(gst.take_damage(4).is_none(), "forget_frame drops the previous frame");
        // another scale is not comparable: the window keeps its size in device px, so the scale alone differs from the previous frame
        pass_sized(&mut rig, &mut pm, &mut gst, (w, h), 1.0, Mode::Record, &a);
        assert!(gst.take_damage(4).is_none(), "a frame of another scale was compared with the previous one");
    }

    #[test]
    fn damage_merges_to_max_by_least_added_area() {
        let r = |x0, y0, x1, y1| DevRect { x0, y0, x1, y1 };
        // two near boxes and one far: the near pair merges first
        let v = merge_damage(vec![r(0, 0, 10, 10), r(12, 0, 20, 10), r(200, 200, 210, 210)], 2, (1000, 1000));
        assert_eq!(v.len(), 2);
        assert!(v.contains(&r(0, 0, 21, 11)), "{v:?}");
        // a box inside another merges whatever the count; everything is cut to the window
        let v = merge_damage(vec![r(-5, -5, 50, 50), r(10, 10, 20, 20)], 8, (40, 40));
        assert_eq!(v, vec![r(0, 0, 40, 40)]);
        // swapped overlapping ops are damage, an identical log is not
        let a = (r(0, 0, 10, 10), 1);
        let b = (r(5, 5, 15, 15), 2);
        assert!(diff_ops(&[a, b], &[a, b]).is_empty());
        assert_eq!(diff_ops(&[a, b], &[b, a]).len(), 2);
    }
}
