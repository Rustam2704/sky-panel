//! The widgets of the owner's Sky menus, drawn the way `popmenu.py` `STYLE` styles GTK's: a box with a 1 px border and a
//! radius, a button, a toggle (tab), a switch, an entry, a line of text. Every colour is a token of `theme.json` ([`Sky`]),
//! every size is in logical px and multiplied by `dpr` here.

use tiny_skia::{BlendMode, FillRule, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform};

use crate::render::text::{Raster, TextStyle};
use crate::wayland::surfaces::{Sky, Ui, qt_pixel_size};

/// `x, y, width, height` in logical px.
pub type R = (f64, f64, f64, f64);

pub fn inside(r: R, p: (f64, f64)) -> bool {
    p.0 >= r.0 && p.0 < r.0 + r.2 && p.1 >= r.1 && p.1 < r.1 + r.3
}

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
        fill(pm, inset(r, 1.0), radius - 1.0, sky.light, if look.pressed { 0.20 } else { 0.10 }, dpr);
    }
}

/// A borderless hit area, including its keyboard focus outline.
pub fn pad(pm: &mut Pixmap, r: R, radius: f64, look: Look, sky: &Sky, dpr: f64) {
    if !look.enabled { return; }
    if look.hover || look.pressed {
        fill(pm, r, radius, sky.light, if look.pressed { 0.16 } else { 0.08 }, dpr);
    }
    if look.focus && let Some(path) = rounded(inset(r, 0.5), radius - 0.5, dpr) {
        let stroke = Stroke { width: dpr as f32, ..Stroke::default() };
        pm.stroke_path(&path, &paint_of(sky.light, 1.0, false), &stroke, Transform::identity(), None);
    }
}

/// Content space for a switch row: 12 px on the left, 12 px around its switch on the right.
pub fn switch_label_rect(r: R) -> R { (r.0 + 12.0, r.1, r.2 - 86.0, r.3) }

/// A small stroked check mark centred at `centre`.
pub fn check(pm: &mut Pixmap, centre: (f64, f64), rgb: [u8; 3], dpr: f64) {
    let (x, y) = ((centre.0 * dpr) as f32, (centre.1 * dpr) as f32);
    let mut pb = PathBuilder::new();
    pb.move_to(x - (5.0 * dpr) as f32, y);
    pb.line_to(x - (1.0 * dpr) as f32, y + (4.0 * dpr) as f32);
    pb.line_to(x + (5.0 * dpr) as f32, y - (4.0 * dpr) as f32);
    if let Some(path) = pb.finish() {
        let stroke = Stroke { width: (1.8 * dpr) as f32, line_cap: tiny_skia::LineCap::Round, line_join: tiny_skia::LineJoin::Round, ..Stroke::default() };
        pm.stroke_path(&path, &paint_of(rgb, 1.0, false), &stroke, Transform::identity(), None);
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

/// A cross through the centre of `r` (the "not" of an icon: disconnect = the connect icon crossed): `rgb` strokes over a
/// wider outline in `outline`, so it reads on the icon under it.
pub fn cross(pm: &mut Pixmap, r: R, half: f64, rgb: [u8; 3], outline: [u8; 3], dpr: f64) {
    let (cx, cy, h) = (((r.0 + r.2 / 2.0) * dpr) as f32, ((r.1 + r.3 / 2.0) * dpr) as f32, (half * dpr) as f32);
    let mut pb = PathBuilder::new();
    pb.move_to(cx - h, cy - h);
    pb.line_to(cx + h, cy + h);
    pb.move_to(cx + h, cy - h);
    pb.line_to(cx - h, cy + h);
    let Some(path) = pb.finish() else { return };
    for (colour, width) in [(outline, 3.6), (rgb, 1.8)] {
        let stroke = Stroke { width: (width * dpr) as f32, line_cap: tiny_skia::LineCap::Round, ..Stroke::default() };
        pm.stroke_path(&path, &paint_of(colour, 1.0, false), &stroke, Transform::identity(), None);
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

/// `.sky-menu switch`: 50 x 26, the track in the accent colour when on, the knob in the foreground colour.
pub fn switch(ui: &Ui, pm: &mut Pixmap, r: R, on: bool, enabled: bool, dpr: f64) {
    let sky = ui.sky.clone();
    let radius = r.3 / 2.0;
    if on {
        fill(pm, r, radius, sky.accent, if enabled { 1.0 } else { 0.5 }, dpr);
    } else {
        boxed(pm, r, radius, sky.surface, 1.0, sky.border, dpr);
    }
    let knob = radius - 3.0;
    let cx = if on { r.0 + r.2 - radius } else { r.0 + radius };
    disc(pm, (cx, r.1 + radius), knob, if enabled { sky.foreground } else { sky.muted }, dpr);
    let mark = if enabled { sky.foreground } else { sky.muted };
    if on {
        fill(pm, (r.0 + radius - 0.75, r.1 + radius - 4.0, 1.5, 8.0), 0.0, mark, 1.0, dpr);
    } else if let Some(path) = rounded((r.0 + r.2 - radius - 3.5, r.1 + radius - 3.5, 7.0, 7.0), 3.5, dpr) {
        let stroke = Stroke { width: (1.5 * dpr) as f32, ..Stroke::default() };
        pm.stroke_path(&path, &paint_of(mark, 1.0, false), &stroke, Transform::identity(), None);
    }
}

/// `.sky-menu scale`: the trough, the part left of the thumb in the light colour, the 22 px thumb; the value is written in
/// the last 40 px of the box (`value_pos RIGHT`). The thumb's centre runs from `r.0 + SLIDER_LEFT` over `r.2 - SLIDER_TRAVEL_LESS`.
pub const SLIDER_LEFT: f64 = 15.0;
pub const SLIDER_TRAVEL_LESS: f64 = 75.0;
/// Hover and keyboard focus light the trough; hover and a drag grow the thumb to 24 px, a drag adds a halo under it.
#[allow(clippy::too_many_arguments)]
pub fn slider(ui: &mut Ui, pm: &mut Pixmap, r: R, fraction: f64, value_text: &str, look: Look, dragging: bool, mark: Option<f64>, dpr: f64) {
    let sky = ui.sky.clone();
    let trough = (r.0 + 11.0, r.1 + (r.3 - 8.0) / 2.0, (r.2 - 67.0).max(1.0), 8.0);
    boxed(pm, trough, 4.0, sky.surface, 1.0, if look.hover || look.focus || dragging { sky.light } else { sky.border }, dpr);
    if let Some(mark) = mark {
        let x = trough.0 + 4.0 + (trough.2 - 8.0) * mark.clamp(0.0, 1.0);
        fill(pm, (x - 1.0, trough.1 + trough.3 + 3.0, 2.0, 5.0), 1.0, sky.muted, 1.0, dpr);
    }
    let centre = trough.0 + 4.0 + (trough.2 - 8.0) * fraction.clamp(0.0, 1.0);
    fill(pm, (trough.0 + 1.0, trough.1 + 1.0, (centre - trough.0 - 1.0).max(0.0), 6.0), 3.0, sky.light, 1.0, dpr);
    if dragging { fill(pm, (centre - 17.0, r.1 + r.3 / 2.0 - 17.0, 34.0, 34.0), 17.0, sky.light, 0.20, dpr); }
    disc(pm, (centre, r.1 + r.3 / 2.0), if look.hover || dragging { 12.0 } else { 11.0 }, sky.foreground, dpr);
    let style = style(ui, 10.0, sky.foreground, dpr);
    text(ui, pm, value_text, (r.0 + r.2 - 40.0, r.1, 40.0, r.3), Align::Right, &style);
}

/// One scale for every dropdown menu (owner 16.12: important text was small, unimportant text big, every menu sized on its
/// own). Text sizes in points by rank, spacing in logical px; a menu takes its sizes from here, never its own numbers.
#[allow(dead_code)] // a few ranks are not used by every build of the menus yet
pub mod scale {
    /// The one value the menu is opened for (battery level, the clock menu's date line, the current temperature).
    pub const VALUE_PT: f64 = 15.0;
    /// A row's name: a network, a device, a mode, an action.
    pub const TITLE_PT: f64 = 11.0;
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
    /// An icon inside a row or a button.
    pub const ICON: f64 = 20.0;
    /// Corner radius of rows, buttons and fields.
    pub const RADIUS: f64 = 6.0;
    /// How far a row's plate (hover, chosen) reaches out of the text column on each side: text of a plain line and text
    /// inside a plate start at the same x = PAD, the plate at PAD - INSET.
    pub const INSET: f64 = 8.0;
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
    fill(pm, r, scale::RADIUS, sky.accent, scale::CHOSEN_ALPHA, dpr);
    fill(pm, (r.0, r.1 + 6.0, 3.0, (r.3 - 12.0).max(0.0)), 1.5, sky.light, 1.0, dpr);
}

#[allow(dead_code)] // taken up by the menus in wave 2 (16.12); removed when they use it
/// The plate of a list row in a menu `menu_width` wide: from `PAD - INSET` to `menu_width - PAD + INSET`, so the text inside it
/// starts at PAD like every other line of the menu (the one left edge of every menu, owner 16.12).
pub fn row_plate(menu_width: f64, y: f64, height: f64) -> R {
    let left = scale::PAD - scale::INSET;
    (left, y, menu_width - 2.0 * left, height)
}

#[allow(dead_code)] // taken up by the menus in wave 2 (16.12); removed when they use it
/// The three buttons of the menus; nothing else is a button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    /// A raised fill (`surface_raised`), no border, foreground text: an action of its own (Audio mixer…, Run speed test).
    Filled,
    /// The same with the text in `danger`, and a danger tint under the pointer: an action that ends or removes something.
    Danger,
    /// No fill: `light` text, the hover plate only (Other network…, Forget, Location).
    Ghost,
}

#[allow(dead_code)] // taken up by the menus in wave 2 (16.12); removed when they use it
/// A text button: BODY text centred in `r` (height [`scale::BUTTON`]); focus draws the light outline of [`pad`].
pub fn text_button(ui: &mut Ui, pm: &mut Pixmap, r: R, label: &str, kind: ButtonKind, look: Look, dpr: f64) {
    let sky = ui.sky.clone();
    let opacity = if look.enabled { 1.0 } else { 0.5 };
    if kind != ButtonKind::Ghost {
        fill(pm, r, scale::RADIUS, sky.surface_raised, opacity, dpr);
    }
    if look.enabled && (look.hover || look.pressed) {
        let tint = if kind == ButtonKind::Danger { sky.danger } else { sky.light };
        fill(pm, r, scale::RADIUS, tint, if look.pressed { 0.20 } else { 0.10 }, dpr);
    }
    pad(pm, r, scale::RADIUS, Look { hover: false, pressed: false, ..look }, &sky, dpr);
    let colour = match kind {
        ButtonKind::Filled => sky.foreground,
        ButtonKind::Danger => sky.danger,
        ButtonKind::Ghost => sky.light,
    };
    let mut style = style(ui, scale::BODY_PT, if look.enabled { colour } else { sky.muted }, dpr);
    style.opacity = opacity;
    text(ui, pm, label, r, Align::Centre, &style);
}

#[allow(dead_code)] // taken up by the menus in wave 2 (16.12); removed when they use it
/// The width a text button needs for `label`: the text and 14 px on each side.
pub fn text_button_width(ui: &mut Ui, label: &str) -> f64 {
    let style = style(ui, scale::BODY_PT, ui.sky.foreground, 1.0);
    (ui.shape(label, &style).width + 28.0).ceil()
}

#[allow(dead_code)] // taken up by the menus in wave 2 (16.12); removed when they use it
/// An icon button: [`scale::ICON`] icon centred in a borderless `r` (32 x 32), the hover plate and focus outline of [`pad`].
pub fn icon_button(ui: &mut Ui, pm: &mut Pixmap, r: R, theme: Option<&str>, name: &str, look: Look, dpr: f64) {
    let sky = ui.sky.clone();
    pad(pm, r, scale::RADIUS, look, &sky, dpr);
    icon_faded(ui, pm, theme, name, r, scale::ICON as u32, if look.enabled { 1.0 } else { 0.5 }, dpr);
}
