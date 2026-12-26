//! The widgets of the owner's Sky menus, drawn the way `popmenu.py` `STYLE` styles GTK's: a box with a 1 px border and a
//! radius, a button, a toggle (tab), a switch, an entry, a line of text. Every colour is a token of `theme.json` ([`Sky`]),
//! every size is in logical px and multiplied by `dpr` here.

use tiny_skia::{BlendMode, FillRule, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform};

use crate::render::icons::foreign::{self, Ask, Kind};
use crate::render::menu_icons;
use crate::render::text::{Raster, TextStyle};
use crate::wayland::surfaces::{Sky, Ui, qt_pixel_size};

/// `x, y, width, height` in logical px.
pub type R = (f64, f64, f64, f64);

pub fn inside(r: R, p: (f64, f64)) -> bool {
    p.0 >= r.0 && p.0 < r.0 + r.2 && p.1 >= r.1 && p.1 < r.1 + r.3
}

/// The light a control takes under the pointer and while it is pressed, over its own fill; all four are 1.5 times what they were
/// until 18.12 (owner: brighter under the pointer in every menu).
const HOVER: f64 = 0.15;
const PRESSED: f64 = 0.30;
/// The same for a control without a fill of its own (a row, an icon button).
const PAD_HOVER: f64 = 0.12;
const PAD_PRESSED: f64 = 0.24;

fn inset(r: R, d: f64) -> R {
    (r.0 + d, r.1 + d, (r.2 - 2.0 * d).max(0.0), (r.3 - 2.0 * d).max(0.0))
}

fn rounded(r: R, radius: f64, dpr: f64) -> Option<Path> {
    let (x0, y0, x1, y1) = ((r.0 * dpr) as f32, (r.1 * dpr) as f32, ((r.0 + r.2) * dpr) as f32, ((r.1 + r.3) * dpr) as f32);
    let rad = (radius.max(0.0) * dpr).min(f64::from(x1 - x0) / 2.0).min(f64::from(y1 - y0) / 2.0) as f32;
    let k = 0.552_284_8 * rad;
    let mut pb = PathBuilder::new();
    pb.move_to(x0 + rad, y0);
    pb.line_to(x1 - rad, y0);
    pb.cubic_to(x1 - rad + k, y0, x1, y0 + rad - k, x1, y0 + rad);
    pb.line_to(x1, y1 - rad);
    pb.cubic_to(x1, y1 - rad + k, x1 - rad + k, y1, x1 - rad, y1);
    pb.line_to(x0 + rad, y1);
    pb.cubic_to(x0 + rad - k, y1, x0, y1 - rad + k, x0, y1 - rad);
    pb.line_to(x0, y0 + rad);
    pb.cubic_to(x0, y0 + rad - k, x0 + rad - k, y0, x0 + rad, y0);
    pb.close();
    pb.finish()
}

/// Everything between the rectangle's bounds and its rounded shape (`FillRule::EvenOdd`): the corners.
pub fn around(r: R, radius: f64, dpr: f64) -> Option<Path> {
    let shape = rounded(r, radius, dpr)?;
    let bounds = tiny_skia::Rect::from_ltrb((r.0 * dpr) as f32, (r.1 * dpr) as f32, ((r.0 + r.2) * dpr) as f32, ((r.1 + r.3) * dpr) as f32)?;
    let mut pb = PathBuilder::new();
    pb.push_rect(bounds);
    pb.push_path(&shape);
    pb.finish()
}

/// A 1 px border inside a rounded rectangle.
pub fn outline(pm: &mut Pixmap, r: R, radius: f64, rgb: [u8; 3], dpr: f64) {
    if let Some(path) = rounded(inset(r, 0.5), radius - 0.5, dpr) {
        let stroke = Stroke { width: dpr as f32, ..Stroke::default() };
        pm.stroke_path(&path, &paint_of(rgb, 1.0, false), &stroke, Transform::identity(), None);
    }
}

fn paint_of(rgb: [u8; 3], alpha: f64, replace: bool) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(rgb[0], rgb[1], rgb[2], (alpha.clamp(0.0, 1.0) * 255.0).round() as u8);
    paint.anti_alias = true;
    if replace {
        // the inside of a bordered box REPLACES the border colour under it: a translucent background stays translucent
        paint.blend_mode = BlendMode::Source;
    }
    paint
}

/// A filled rounded rectangle.
pub fn fill(pm: &mut Pixmap, r: R, radius: f64, rgb: [u8; 3], alpha: f64, dpr: f64) {
    if let Some(path) = rounded(r, radius, dpr) {
        pm.fill_path(&path, &paint_of(rgb, alpha, false), FillRule::Winding, Transform::identity(), None);
    }
}

/// `background + border: 1px solid + border-radius`.
pub fn boxed(pm: &mut Pixmap, r: R, radius: f64, background: [u8; 3], alpha: f64, border: [u8; 3], dpr: f64) {
    if let Some(path) = rounded(r, radius, dpr) {
        pm.fill_path(&path, &paint_of(border, 1.0, false), FillRule::Winding, Transform::identity(), None);
    }
    if let Some(path) = rounded(inset(r, 1.0), radius - 1.0, dpr) {
        pm.fill_path(&path, &paint_of(background, alpha, true), FillRule::Winding, Transform::identity(), None);
    }
}

#[derive(Clone, Copy)]
pub struct Look { pub hover: bool, pub pressed: bool, pub focus: bool, pub enabled: bool }

impl Default for Look {
    fn default() -> Self { Self { hover: false, pressed: false, focus: false, enabled: true } }
}

/// A control's resting fill and border, with pointer and keyboard feedback.
pub fn control(pm: &mut Pixmap, r: R, radius: f64, background: [u8; 3], look: Look, sky: &Sky, dpr: f64) {
    let border = if look.enabled && (look.hover || look.pressed || look.focus) { sky.light } else { sky.border };
    let opacity = if look.enabled { 1.0 } else { 0.5 };
    if let Some(path) = rounded(r, radius, dpr) {
        pm.fill_path(&path, &paint_of(border, opacity, false), FillRule::Winding, Transform::identity(), None);
    }
    if let Some(path) = rounded(inset(r, 1.0), radius - 1.0, dpr) {
        pm.fill_path(&path, &paint_of(background, opacity, false), FillRule::Winding, Transform::identity(), None);
    }
    if look.enabled && (look.hover || look.pressed) {
        fill(pm, inset(r, 1.0), radius - 1.0, sky.light, if look.pressed { PRESSED } else { HOVER }, dpr);
    }
}

/// A borderless hit area, including its keyboard focus outline.
pub fn pad(pm: &mut Pixmap, r: R, radius: f64, look: Look, sky: &Sky, dpr: f64) {
    if !look.enabled { return; }
    if look.hover || look.pressed {
        fill(pm, r, radius, sky.light, if look.pressed { PAD_PRESSED } else { PAD_HOVER }, dpr);
    }
    if look.focus && let Some(path) = rounded(inset(r, 0.5), radius - 0.5, dpr) {
        let stroke = Stroke { width: dpr as f32, ..Stroke::default() };
        pm.stroke_path(&path, &paint_of(sky.light, 1.0, false), &stroke, Transform::identity(), None);
    }
}

/// A circle (the knob of a switch, the mark of the network in use).
pub fn disc(pm: &mut Pixmap, centre: (f64, f64), radius: f64, rgb: [u8; 3], dpr: f64) {
    fill(pm, (centre.0 - radius, centre.1 - radius, 2.0 * radius, 2.0 * radius), radius, rgb, 1.0, dpr);
}

pub fn down_arrow(pm: &mut Pixmap, centre: (f64, f64), rgb: [u8; 3], dpr: f64) {
    let x = (centre.0 * dpr) as f32;
    let y = (centre.1 * dpr) as f32;
    let mut pb = PathBuilder::new();
    pb.move_to(x - (4.0 * dpr) as f32, y - (2.0 * dpr) as f32);
    pb.line_to(x, y + (2.0 * dpr) as f32);
    pb.line_to(x + (4.0 * dpr) as f32, y - (2.0 * dpr) as f32);
    if let Some(path) = pb.finish() {
        let stroke = Stroke { width: (1.6 * dpr) as f32, line_cap: tiny_skia::LineCap::Round, line_join: tiny_skia::LineJoin::Round, ..Stroke::default() };
        pm.stroke_path(&path, &paint_of(rgb, 1.0, false), &stroke, Transform::identity(), None);
    }
}

/// The menu font at `pt` points in a theme colour.
pub fn style(ui: &Ui, pt: f64, rgb: [u8; 3], dpr: f64) -> TextStyle {
    TextStyle { family: ui.sky.font.clone(), size_px: qt_pixel_size(pt) as f32, colour: [rgb[0], rgb[1], rgb[2], 255], tabular_figures: false, bold: false, dpr, opacity: 1.0 }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Centre,
    Right,
}

/// `text` cut with `…` to `max` logical px (Pango `EllipsizeMode.END`).
pub fn fit(ui: &mut Ui, text: &str, style: &TextStyle, max: f64) -> String {
    if ui.shape(text, style).width <= max {
        return text.to_string();
    }
    let mut cut: String = text.to_string();
    while cut.pop().is_some() {
        let candidate = format!("{}…", cut.trim_end());
        if ui.shape(&candidate, style).width <= max {
            return candidate;
        }
    }
    String::new()
}

/// One line inside `r`, vertically centred; returns its width.
pub fn text(ui: &mut Ui, pm: &mut Pixmap, text: &str, r: R, align: Align, style: &TextStyle) -> f64 {
    let shown = fit(ui, text, style, r.2);
    let run = ui.shape(&shown, style);
    let x = match align {
        Align::Left => r.0,
        Align::Centre => r.0 + (r.2 - run.width) / 2.0,
        Align::Right => r.0 + r.2 - run.width,
    };
    ui.engine.draw(pm, &run, style, x.round(), (r.1 + (r.3 - run.height) / 2.0).round(), Raster::Freetype);
    run.width
}

/// A theme icon centred in `r`; `theme` is asked before the session's icon theme.
pub fn icon(ui: &mut Ui, pm: &mut Pixmap, theme: Option<&str>, name: &str, r: R, size: u32, dpr: f64) {
    icon_faded(ui, pm, theme, name, r, size, 1.0, dpr);
}

/// As [`icon`] at `opacity` (a control that cannot be used now is drawn faint).
#[allow(clippy::too_many_arguments)]
pub fn icon_faded(ui: &mut Ui, pm: &mut Pixmap, theme: Option<&str>, name: &str, r: R, size: u32, opacity: f32, dpr: f64) {
    if let Some(picture) = ui.icon_from(theme, name, size, dpr) {
        let x = (r.0 + (r.2 - f64::from(size)) / 2.0) * dpr;
        let y = (r.1 + (r.3 - f64::from(size)) / 2.0) * dpr;
        pm.draw_pixmap(x.round() as i32, y.round() as i32, picture.as_ref(), &PixmapPaint { opacity, ..PixmapPaint::default() }, Transform::identity(), None);
    }
}

/// The lock of a secured network: a body and a shackle, 10 x 12 logical px around `centre`.
pub fn lock(pm: &mut Pixmap, centre: (f64, f64), rgb: [u8; 3], dpr: f64) {
    fill(pm, (centre.0 - 5.0, centre.1 - 1.0, 10.0, 7.0), 1.5, rgb, 1.0, dpr);
    let (cx, top, bottom, half) = ((centre.0 * dpr) as f32, ((centre.1 - 5.5) * dpr) as f32, ((centre.1 - 0.5) * dpr) as f32, (3.0 * dpr) as f32);
    let mut pb = PathBuilder::new();
    pb.move_to(cx - half, bottom);
    pb.line_to(cx - half, top + half);
    pb.cubic_to(cx - half, top - half * 0.35, cx + half, top - half * 0.35, cx + half, top + half);
    pb.line_to(cx + half, bottom);
    if let Some(path) = pb.finish() {
        let stroke = Stroke { width: (1.5 * dpr) as f32, ..Stroke::default() };
        pm.stroke_path(&path, &paint_of(rgb, 1.0, false), &stroke, Transform::identity(), None);
    }
}

/// A switch 40 x 22 at the right edge of `r`, vertically centred in it (owner 16.12, wave 3: the 50 x 26 one with I/O marks
/// outweighed its label, and off it melted into the menu). On: accent track, foreground knob. Off: a visible light-tinted
/// track with a secondary outline and a secondary knob, so the two states differ by more than the track colour.
pub fn switch(ui: &Ui, pm: &mut Pixmap, r: R, on: bool, enabled: bool, dpr: f64) {
    let sky = ui.sky.clone();
    let (w, h) = (40.0_f64.min(r.2), 22.0_f64.min(r.3));
    let t = (r.0 + r.2 - w, r.1 + (r.3 - h) / 2.0, w, h);
    let radius = h / 2.0;
    let alpha = if enabled { 1.0 } else { 0.5 };
    if on {
        fill(pm, t, radius, sky.accent, alpha, dpr);
    } else {
        fill(pm, t, radius, sky.light, 0.10 * alpha, dpr);
        if let Some(path) = rounded(inset(t, 0.5), radius - 0.5, dpr) {
            let stroke = Stroke { width: dpr as f32, ..Stroke::default() };
            pm.stroke_path(&path, &paint_of(secondary(&sky), 0.55 * alpha, false), &stroke, Transform::identity(), None);
        }
    }
    let knob = radius - 3.0;
    let cx = if on { t.0 + t.2 - radius } else { t.0 + radius };
    let colour = if !enabled { sky.muted } else if on { sky.foreground } else { secondary(&sky) };
    disc(pm, (cx, t.1 + radius), knob, colour, dpr);
}

/// `.sky-menu scale`: the trough, the part left of the thumb in the light colour, the thumb; the value is written in the last
/// 40 px of the box (`value_pos RIGHT`). The thumb's centre runs from `r.0 + SLIDER_LEFT` over `r.2 - SLIDER_TRAVEL_LESS`.
pub const SLIDER_LEFT: f64 = 15.0;
pub const SLIDER_TRAVEL_LESS: f64 = 75.0;

/// The trough of a slider in `r` and where its thumb's centre is at `fraction`: the one geometry of every menu's slider.
pub fn slider_trough(r: R, fraction: f64) -> (R, f64) {
    let trough = (r.0 + scale::TROUGH_INSET, r.1 + (r.3 - scale::TROUGH) / 2.0, (r.2 - 67.0).max(1.0), scale::TROUGH);
    (trough, r.0 + SLIDER_LEFT + (r.2 - SLIDER_TRAVEL_LESS) * fraction.clamp(0.0, 1.0))
}

/// The trough with its filled part up to `centre` in `lit`, outlined in `edge`.
pub fn slider_track(pm: &mut Pixmap, trough: R, centre: f64, lit: [u8; 3], edge: [u8; 3], sky: &Sky, dpr: f64) {
    boxed(pm, trough, trough.3 / 2.0, sky.surface, 1.0, edge, dpr);
    fill(pm, (trough.0 + 1.0, trough.1 + 1.0, (centre - trough.0 - 1.0).max(0.0), trough.3 - 2.0), (trough.3 - 2.0) / 2.0, lit, 1.0, dpr);
}

/// The thumb at `centre` of the slider in `r`: bigger under the pointer and in a drag, with a halo in a drag.
#[allow(clippy::too_many_arguments)]
pub fn slider_thumb(pm: &mut Pixmap, r: R, centre: f64, held: bool, dragging: bool, colour: [u8; 3], sky: &Sky, dpr: f64) {
    let middle = r.1 + r.3 / 2.0;
    let halo = scale::THUMB_HALO;
    if dragging { fill(pm, (centre - halo, middle - halo, 2.0 * halo, 2.0 * halo), halo, sky.light, 0.20, dpr); }
    disc(pm, (centre, middle), if held || dragging { scale::THUMB_HELD } else { scale::THUMB }, colour, dpr);
}

/// Hover and keyboard focus light the trough; hover and a drag grow the thumb, a drag adds a halo under it.
#[allow(clippy::too_many_arguments)]
pub fn slider(ui: &mut Ui, pm: &mut Pixmap, r: R, fraction: f64, value_text: &str, look: Look, dragging: bool, mark: Option<f64>, dpr: f64) {
    let sky = ui.sky.clone();
    let (trough, centre) = slider_trough(r, fraction);
    slider_track(pm, trough, centre, sky.light, if look.hover || look.focus || dragging { sky.light } else { sky.border }, &sky, dpr);
    if let Some(mark) = mark {
        let (_, x) = slider_trough(r, mark);
        fill(pm, (x - 1.0, trough.1 + trough.3 + 3.0, 2.0, 5.0), 1.0, sky.muted, 1.0, dpr);
    }
    slider_thumb(pm, r, centre, look.hover, dragging, sky.foreground, &sky, dpr);
    let style = style(ui, 10.0, sky.foreground, dpr);
    text(ui, pm, value_text, (r.0 + r.2 - 40.0, r.1, 40.0, r.3), Align::Right, &style);
}

/// One scale for every dropdown menu (owner 16.12: important text was small, unimportant text big, every menu sized on its
/// own). Text sizes in points by rank, spacing in logical px; a menu takes its sizes from here, never its own numbers.
pub mod scale {
    /// The one value the menu is opened for (battery level, the clock menu's date line, the current temperature).
    pub const VALUE_PT: f64 = 15.0;
    /// A row's name: a network, a device, a mode, an action.
    pub const TITLE_PT: f64 = 11.0;
    /// The visible track of a slider starts this far into its box (the knob's room): the column the rows' labels share
    /// with the tracks and the sound menu's device fields.
    pub const TROUGH_INSET: f64 = 11.0;
    /// Labels of switches, buttons, numbers beside a slider.
    pub const BODY_PT: f64 = 10.0;
    /// What explains a row: descriptions, states, section names, footers.
    pub const CAPTION_PT: f64 = 9.0;
    /// The inside edge of a menu: every first column starts here, every last column ends here.
    pub const PAD: f64 = 16.0;
    /// Between rows of one list.
    pub const GAP: f64 = 4.0;
    /// Between groups (header, list, switches, footer).
    pub const GROUP: f64 = 14.0;
    /// A one-line row (switch, action, network, device).
    pub const ROW: f64 = 36.0;
    /// A two-line row (title over a caption).
    pub const ROW2: f64 = 48.0;
    /// A button's height; a square icon button is `BUTTON x BUTTON`.
    pub const BUTTON: f64 = 32.0;
    /// A picture button with two states (a touch surface, the airplane) or one of several (the power modes), and its picture.
    pub const STATE_BUTTON: f64 = 40.0;
    pub const STATE_ICON: f64 = 28.0;
    /// A slider: the height of its trough, the radius of its thumb at rest and under the pointer or in a drag, the radius of a
    /// drag's halo (the mockup of 18.12: a trough of 6 px under a thumb of about 18).
    pub const TROUGH: f64 = 6.0;
    pub const THUMB: f64 = 9.0;
    pub const THUMB_HELD: f64 = 10.0;
    pub const THUMB_HALO: f64 = 15.0;
    /// An icon inside a row or a button.
    pub const ICON: f64 = 20.0;
    /// Corner radius of rows, buttons and fields.
    pub const RADIUS: f64 = 6.0;
    /// How far a row's plate (hover, chosen) reaches out of the text column on each side: text of a plain line and text
    /// inside a plate start at the same x = PAD, the plate at PAD - INSET.
    pub const INSET: f64 = 8.0;
    /// A text button's text starts this far inside its box: a button whose TEXT must sit on the column edge starts at
    /// `PAD - BUTTON_TEXT_INSET` (Ghost buttons especially, whose box is invisible at rest).
    pub const BUTTON_TEXT_INSET: f64 = 14.0;
    /// An ICON-sized glyph sits this far inside a BUTTON box: an icon button whose GLYPH must end on the right column edge
    /// (`width - PAD`) has its box at `width - PAD + OPTICAL - BUTTON` (optical alignment, wave 3).
    pub const OPTICAL: f64 = (BUTTON - ICON) / 2.0;
    /// The fill of a chosen row: the accent this strong over the menu.
    pub const CHOSEN_ALPHA: f64 = 0.22;
}

/// Secondary text: a caption must stay readable (about 5:1 on the menu), `muted` alone is only for what is disabled.
pub fn secondary(sky: &Sky) -> [u8; 3] {
    let mix = |a: u8, b: u8| ((f64::from(a) * 0.6 + f64::from(b) * 0.4).round()) as u8;
    [mix(sky.muted[0], sky.text[0]), mix(sky.muted[1], sky.text[1]), mix(sky.muted[2], sky.text[2])]
}

/// A chosen row: an accent tint and a 3 px accent bar at its left edge, so the text keeps its own colours.
pub fn chosen_row(pm: &mut Pixmap, r: R, sky: &Sky, dpr: f64) {
    tinted_row(pm, r, sky.accent, scale::CHOSEN_ALPHA, sky.light, dpr);
}

/// A chosen row in colours of its own: the tint and the mark at its left edge.
pub fn tinted_row(pm: &mut Pixmap, r: R, tint: [u8; 3], alpha: f64, mark: [u8; 3], dpr: f64) {
    fill(pm, r, scale::RADIUS, tint, alpha, dpr);
    fill(pm, (r.0, r.1 + 6.0, 3.0, (r.3 - 12.0).max(0.0)), 1.5, mark, 1.0, dpr);
}

/// The plate of a list row in a menu `menu_width` wide: from `PAD - INSET` to `menu_width - PAD + INSET`, so the text inside it
/// starts at PAD like every other line of the menu (the one left edge of every menu, owner 16.12).
pub fn row_plate(menu_width: f64, y: f64, height: f64) -> R {
    let left = scale::PAD - scale::INSET;
    (left, y, menu_width - 2.0 * left, height)
}

/// The three buttons of the menus; nothing else is a button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    /// The one main action of a view: accent fill, foreground text (Confirm, Connect).
    Primary,
    /// A visible light tone (light at 12 %), no border, foreground text: an action of its own beside others (Audio mixer…).
    Filled,
    /// A danger tone at rest (16 %), `danger` text, stronger under the pointer: an action that ends or removes something.
    Danger,
    /// No fill: `light` text, the hover plate only (Forget, Location).
    Ghost,
}

/// A text button: BODY text centred in `r` (height [`scale::BUTTON`]); focus draws the light outline of [`pad`].
pub fn text_button(ui: &mut Ui, pm: &mut Pixmap, r: R, label: &str, kind: ButtonKind, look: Look, dpr: f64) {
    let sky = ui.sky.clone();
    let opacity = if look.enabled { 1.0 } else { 0.5 };
    let (rest, tint, rest_alpha) = match kind {
        ButtonKind::Primary => (Some(sky.accent), sky.foreground, 1.0),
        ButtonKind::Filled => (Some(sky.light), sky.light, 0.12),
        ButtonKind::Danger => (Some(sky.danger), sky.danger, 0.16),
        ButtonKind::Ghost => (None, sky.light, 0.0),
    };
    if let Some(rgb) = rest {
        fill(pm, r, scale::RADIUS, rgb, rest_alpha * opacity, dpr);
    }
    if look.enabled && (look.hover || look.pressed) {
        fill(pm, r, scale::RADIUS, tint, if look.pressed { PRESSED } else { HOVER }, dpr);
    }
    pad(pm, r, scale::RADIUS, Look { hover: false, pressed: false, ..look }, &sky, dpr);
    let colour = match kind {
        ButtonKind::Primary | ButtonKind::Filled => sky.foreground,
        ButtonKind::Danger => sky.danger,
        ButtonKind::Ghost => sky.light,
    };
    let mut style = style(ui, scale::BODY_PT, if look.enabled { colour } else { sky.muted }, dpr);
    style.opacity = opacity;
    text(ui, pm, label, r, Align::Centre, &style);
}

/// The width a text button needs for `label`: the text and 14 px on each side.
pub fn text_button_width(ui: &mut Ui, label: &str) -> f64 {
    let style = style(ui, scale::BODY_PT, ui.sky.foreground, 1.0);
    (ui.shape(label, &style).width + 2.0 * scale::BUTTON_TEXT_INSET).ceil()
}

/// An icon button: [`scale::ICON`] icon centred in a borderless `r` (32 x 32), the hover plate and focus outline of [`pad`].
pub fn icon_button(ui: &mut Ui, pm: &mut Pixmap, r: R, theme: Option<&str>, name: &str, look: Look, dpr: f64) {
    let sky = ui.sky.clone();
    pad(pm, r, scale::RADIUS, look, &sky, dpr);
    icon_faded(ui, pm, theme, name, r, scale::ICON as u32, if look.enabled { 1.0 } else { 0.5 }, dpr);
}

/// What a picture button says at rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plate {
    Off,
    /// Switched on, or the chosen one of several: the accent tint and a lamp at the bottom.
    On,
    /// Not chosen, but what runs now (the mode Auto picked): a dashed ring.
    Runs,
}

/// The plate of a picture button; the picture goes over it ([`state_picture`]).
pub fn plate(pm: &mut Pixmap, r: R, plate: Plate, look: Look, sky: &Sky, dpr: f64) {
    let opacity = if look.enabled { 1.0 } else { 0.5 };
    if plate == Plate::On {
        fill(pm, r, scale::RADIUS, sky.accent, scale::CHOSEN_ALPHA * opacity, dpr);
        outline_faded(pm, r, scale::RADIUS, sky.accent, 0.7 * opacity, None, dpr);
    } else {
        fill(pm, r, scale::RADIUS, sky.light, 0.03, dpr);
        outline_faded(pm, r, scale::RADIUS, sky.border, opacity, None, dpr);
    }
    if plate == Plate::Runs {
        outline_faded(pm, inset(r, 2.0), scale::RADIUS - 2.0, sky.light, 0.8 * opacity, Some([3.0, 3.0]), dpr);
    }
    pad(pm, r, scale::RADIUS, look, sky, dpr);
}

fn outline_faded(pm: &mut Pixmap, r: R, radius: f64, rgb: [u8; 3], opacity: f64, dash: Option<[f64; 2]>, dpr: f64) {
    if let Some(path) = rounded(inset(r, 0.5), radius - 0.5, dpr) {
        let dash = dash.and_then(|d| tiny_skia::StrokeDash::new(d.map(|v| (v * dpr) as f32).to_vec(), 0.0));
        let stroke = Stroke { width: dpr as f32, dash, ..Stroke::default() };
        pm.stroke_path(&path, &paint_of(rgb, opacity, false), &stroke, Transform::identity(), None);
    }
}

/// How a picture stands on its [`plate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lit {
    /// In its own colours.
    On,
    /// In the secondary colour: one of several that is not chosen, or a switch that is off. Nothing strikes a picture through
    /// (owner 26.12): what is not lit is off, what is lit is on.
    Dim,
}

/// A row's picture at [`scale::STATE_ICON`] px, the middle of its ink in the middle of `r`.
pub fn state_picture(ui: &mut Ui, pm: &mut Pixmap, r: R, icon: &RowIcon, lit: Lit, opacity: f32, dpr: f64) {
    let pal = menu_palette(&ui.sky);
    let size = scale::STATE_ICON;
    let Some((mut picture, glyph)) = resolve_picture(ui, (icon.chosen.as_deref(), false), icon.auto, size as u32, dpr) else { return };
    // the drawing is centred before its badge is put on: a badge sits in a corner and is no part of the drawing's middle
    let off = ink_offset(&picture);
    if let Some(badge) = icon.badge { picture = menu_icons::with_badge(picture, badge, glyph, &pal); }
    if lit != Lit::On {
        // a painted picture keeps its shapes and colours, dimmed, where a drawing becomes one flat colour
        if glyph.is_some_and(menu_icons::Glyph::is_painted) { faded(&mut picture); } else { recolour(&mut picture, pal.secondary); }
    }
    let x = (r.0 + (r.2 - size) / 2.0) * dpr - off.0;
    let y = (r.1 + (r.3 - size) / 2.0) * dpr - off.1;
    pm.draw_pixmap(x.round() as i32, y.round() as i32, picture.as_ref(), &PixmapPaint { opacity, ..PixmapPaint::default() }, Transform::identity(), None);
}

/// How far the middle of a picture's ink is from the middle of its square, in its own px: a drawing that does not fill its
/// square evenly (a microphone with waves at one side) still stands in the middle of its button.
fn ink_offset(picture: &Pixmap) -> (f64, f64) {
    let (w, h) = (picture.width() as usize, picture.height() as usize);
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
    for (i, px) in picture.data().as_chunks::<4>().0.iter().enumerate() {
        // the faint edge of a soft shadow is no ink
        if px[3] > 32 {
            let (x, y) = (i % w, i / w);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
        }
    }
    if x0 >= x1 || y0 >= y1 { return (0.0, 0.0); }
    ((x0 + x1) as f64 / 2.0 - w as f64 / 2.0, (y0 + y1) as f64 / 2.0 - h as f64 / 2.0)
}

/// The picture at half of its strength, colours kept: what a painted picture looks like while it is not the chosen one (its
/// colours say which one it is: the red rocket, the green leaf).
fn faded(picture: &mut Pixmap) {
    for channel in picture.data_mut() {
        *channel = (u16::from(*channel) * 128 / 255) as u8;
    }
}

/// The picture's shape in one colour.
fn recolour(picture: &mut Pixmap, rgb: [u8; 3]) {
    for px in picture.data_mut().as_chunks_mut::<4>().0.iter_mut() {
        let alpha = u16::from(px[3]);
        for (channel, value) in px.iter_mut().zip(rgb) {
            *channel = (u16::from(value) * alpha / 255) as u8;
        }
    }
}

/// The name of the control under the pointer, and what it does: a picture button has no words of its own.
#[derive(Clone, Debug, PartialEq)]
pub struct Hint { pub rect: R, pub title: String, pub note: String }

/// The hint of the control at `r` in a menu `window` wide and high: over the control, or under it where the room over it is
/// too small; it never leaves the menu.
pub fn hint(ui: &mut Ui, pm: &mut Pixmap, window: (f64, f64), r: R, title: &str, note: &str, dpr: f64) {
    const EDGE: f64 = 6.0;
    const SIDE: f64 = 12.0;
    const TOP: f64 = 7.0;
    const AWAY: f64 = 8.0;
    let sky = ui.sky.clone();
    let title_style = style(ui, scale::BODY_PT, sky.foreground, dpr);
    let note_style = style(ui, scale::CAPTION_PT, secondary(&sky), dpr);
    let most = window.0 - 2.0 * (EDGE + SIDE);
    let mut lines = vec![(fit(ui, title, &title_style, most), true)];
    lines.extend(wrap(ui, note, &note_style, most).into_iter().map(|l| (l, false)));
    let (mut width, mut height) = (0.0_f64, 2.0 * TOP);
    for (line, first) in &lines {
        width = width.max(ui.shape(line, if *first { &title_style } else { &note_style }).width);
        height += if *first { 18.0 } else { 15.0 };
    }
    let width = width.ceil() + 2.0 * SIDE;
    let x = (r.0 + (r.2 - width) / 2.0).clamp(EDGE, (window.0 - EDGE - width).max(EDGE));
    let over = r.1 - AWAY - height;
    let under = r.1 + r.3 + AWAY;
    let above = over >= EDGE || under + height > window.1 - EDGE && over > window.1 - under - height;
    let y = if above { over } else { under }.clamp(EDGE, (window.1 - EDGE - height).max(EDGE));
    boxed(pm, (x, y, width, height), scale::RADIUS, sky.surface_raised, 1.0, sky.muted, dpr);
    let mut line_y = y + TOP;
    for (line, first) in &lines {
        let h = if *first { 18.0 } else { 15.0 };
        text(ui, pm, line, (x + SIDE, line_y, width - 2.0 * SIDE + 1.0, h), Align::Left, if *first { &title_style } else { &note_style });
        line_y += h;
    }
}

/// `text` in lines of at most `max` logical px, broken between words.
fn wrap(ui: &mut Ui, text: &str, style: &TextStyle, max: f64) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let longer = lines.last().map(|line| format!("{line} {word}"));
        match longer.filter(|l| ui.shape(l, style).width <= max) {
            Some(longer) => { lines.pop(); lines.push(longer); }
            None => { let word = fit(ui, word, style, max); lines.push(word); }
        }
    }
    lines
}

/// A theme icon in one colour `rgb` (its own shape, its alpha), [`scale::ICON`] px centred in `r`: an icon whose own colours
/// would say the wrong thing (the muted speaker of the owner's set is red at rest; the shut-down icon is tinted danger).
#[allow(clippy::too_many_arguments)]
pub fn tinted_icon(ui: &mut Ui, pm: &mut Pixmap, theme: Option<&str>, name: &str, r: R, rgb: [u8; 3], opacity: f32, dpr: f64) {
    tinted_icon_sized(ui, pm, theme, name, r, scale::ICON, rgb, opacity, dpr);
}

/// As [`tinted_icon`] in a `size` px box: an icon that stands beside a picture of its own set drawn bigger (the sound menu's
/// mute buttons beside the speaker and the microphone) takes that picture's size.
#[allow(clippy::too_many_arguments)]
pub fn tinted_icon_sized(ui: &mut Ui, pm: &mut Pixmap, theme: Option<&str>, name: &str, r: R, size: f64, rgb: [u8; 3], opacity: f32, dpr: f64) {
    let Some(mut picture) = ui.icon_from(theme, name, size as u32, dpr) else { return };
    recolour(&mut picture, rgb);
    let x = (r.0 + (r.2 - size) / 2.0) * dpr;
    let y = (r.1 + (r.3 - size) / 2.0) * dpr;
    pm.draw_pixmap(x.round() as i32, y.round() as i32, picture.as_ref(), &PixmapPaint { opacity, ..PixmapPaint::default() }, Transform::identity(), None);
}

/// What a menu row's picture is made of: the stored choice, the glyph that stands when there is none, the row's badge. The
/// scenes hold it, [`RowIcon::paint`] draws it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowIcon {
    pub chosen: Option<String>,
    pub auto: menu_icons::Glyph,
    pub badge: Option<menu_icons::Badge>,
    /// The row's switch is off: the glyph's state parts are an outline, lit only when it is on.
    pub off: bool,
}

impl RowIcon {
    pub fn paint(&self, ui: &mut Ui, pm: &mut Pixmap, r: R, dpr: f64) {
        row_icon(ui, pm, r, (self.chosen.as_deref(), self.off), self.auto, self.badge, dpr);
    }
}

/// The picture of a menu row, [`scale::ICON`] px centred in `r`: the stored choice `chosen` (a glyph of the panel, a theme
/// icon or a file, see [`menu_icons::parse`]) or, when there is none or it cannot be made, the `auto` glyph; then the badge
/// of the row, if any, over a corner cut out of the picture.
#[allow(clippy::too_many_arguments)]
/// The picture of a menu row at `box_logical` px: the user's choice (`sky:<glyph>`, a theme icon name, a file), or the `auto`
/// glyph when there is none or it cannot be made. One source for the menus and the settings window's previews.
pub fn row_picture(ui: &mut Ui, chosen: Option<&str>, auto: menu_icons::Glyph, box_logical: u32, dpr: f64) -> Option<Pixmap> {
    resolve_picture(ui, (chosen, false), auto, box_logical, dpr).map(|(picture, _)| picture)
}

/// [`row_picture`] and the panel glyph it is (`None` for a theme icon or a file).
fn resolve_picture(ui: &mut Ui, (chosen, off): (Option<&str>, bool), auto: menu_icons::Glyph, box_logical: u32, dpr: f64) -> Option<(Pixmap, Option<menu_icons::Glyph>)> {
    let pal = menu_palette(&ui.sky);
    let side = (f64::from(box_logical) * dpr).round() as u32;
    let picked = match chosen.and_then(menu_icons::parse) {
        Some(menu_icons::Source::Builtin(glyph)) => menu_icons::builtin_in(glyph, &pal, side, off).map(|p| (p, Some(glyph))),
        Some(menu_icons::Source::Theme(name)) => ui.icon_from(None, &name, box_logical, dpr).map(|p| (p, None)),
        // an SVG whatever its name is, else what its name says
        Some(menu_icons::Source::File(path)) => crate::render::icons::read_svg(&path)
            .ok()
            .and_then(|bytes| foreign::picture(&Ask { kind: Kind::SvgStretch, size: (side, side), bytes: &bytes }, &path))
            .or_else(|| crate::render::icons::icon_pixmap(&path, side, side))
            .map(|p| (p, None)),
        None => None,
    };
    picked.or_else(|| menu_icons::builtin_in(auto, &pal, side, off).map(|p| (p, Some(auto))))
}

/// The glyphs' colours from the menus' palette.
pub fn menu_palette(sky: &Sky) -> menu_icons::Palette {
    menu_icons::Palette { light: sky.light, secondary: secondary(sky), foreground: sky.foreground, warning: sky.warning }
}

pub fn row_icon(ui: &mut Ui, pm: &mut Pixmap, r: R, chosen: (Option<&str>, bool), auto: menu_icons::Glyph, badge: Option<menu_icons::Badge>, dpr: f64) {
    let pal = menu_palette(&ui.sky);
    let Some((mut picture, glyph)) = resolve_picture(ui, chosen, auto, scale::ICON as u32, dpr) else { return };
    if let Some(badge) = badge {
        picture = menu_icons::with_badge(picture, badge, glyph, &pal);
    }
    let x = (r.0 + (r.2 - scale::ICON) / 2.0) * dpr;
    let y = (r.1 + (r.3 - scale::ICON) / 2.0) * dpr;
    pm.draw_pixmap(x.round() as i32, y.round() as i32, picture.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::sessionconfig::SessionConfig;

    #[test]
    fn a_file_chosen_for_a_row_is_drawn_and_one_that_is_no_picture_leaves_the_glyph() {
        let theme = include_str!("../../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let mut ui = Ui::load(&|key| std::env::var(key).ok(), theme, &SessionConfig::default()).expect("theme and font");
        let dir = crate::scratch::ScratchDir::new("row-picture");
        let mut row = |name: &str| row_picture(&mut ui, dir.join(name).to_str(), menu_icons::Glyph::Monitor, 16, 1.0).expect("a row has a picture");
        let glyph = row("there-is-none.svg");
        let green = |picture: &Pixmap| picture.pixel(8, 8).is_some_and(|p| (p.red(), p.green(), p.alpha()) == (0, 255, 255));
        assert!(!green(&glyph));
        // an SVG by any name
        for name in ["row.svg", "row.picture"] {
            std::fs::write(dir.join(name), "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'><rect width='9' height='9' fill='#00ff00'/></svg>").expect("written");
            assert!(green(&row(name)), "{name}");
        }
        let mut png = Pixmap::new(4, 4).expect("a pixmap");
        png.fill(tiny_skia::Color::from_rgba8(0, 255, 0, 255));
        png.save_png(dir.join("only.png")).expect("saved");
        assert!(green(&row("only.png")));
        // reading from a pipe nobody writes to would never end
        rustix::fs::mknodat(rustix::fs::CWD, dir.join("pipe.svg"), rustix::fs::FileType::Fifo, rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR, 0).expect("a pipe");
        assert!(row("pipe.svg") == glyph);
    }
}
