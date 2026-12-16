//! Weather rows are painted on a clipped viewport pixmap.

use std::collections::HashMap;
use std::path::Path;

use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

use super::scene::{BAR_X, FADE, Hit, RowBox, Scene, WIDTH};
use crate::items::weather::Icon;
use crate::wayland::kit::{self, Align, ButtonKind, Look, scale};
use crate::wayland::surfaces::Ui;
use crate::wayland::wifi_popup::Edit;

const ICON_THEME: Option<&str> = Some("Sky-Dark-Icons");

fn square(name: &str, px: u32, dir: Option<&Path>) -> Option<Pixmap> {
    let icon = Icon::load(&dir?.join(name))?;
    let mut pm = Pixmap::new(px, px)?;
    let (x0, y0, x1, y1) = icon.ink;
    let (w, h) = (f64::from(x1 - x0), f64::from(y1 - y0));
    let factor = f64::from(px) / w.max(h);
    let tx = (f64::from(px) - w * factor) / 2.0 - f64::from(x0) * factor;
    let ty = (f64::from(px) - h * factor) / 2.0 - f64::from(y0) * factor;
    // the pictures have a transparent background: they go on the menu as they are, no square under them
    let paint = PixmapPaint { quality: FilterQuality::Bicubic, ..PixmapPaint::default() };
    pm.draw_pixmap(0, 0, icon.pixmap().as_ref(), &paint, Transform::from_row(factor as f32, 0.0, 0.0, factor as f32, tx as f32, ty as f32), None);
    Some(pm)
}

/// The current hour is the one the menu is for: a chosen row, a larger condition and the temperature as the menu's value.
fn row(ui: &mut Ui, pm: &mut Pixmap, row: &RowBox, scroll: f64, dpr: f64, dir: Option<&Path>,
    icons: &mut HashMap<(String, u32), Option<Pixmap>>) {
    let sky = ui.sky.clone();
    let shift = |r: kit::R| (r.0, r.1 - scroll, r.2, r.3);
    let now = row.data.current;
    if now { kit::chosen_row(pm, shift(row.rect), &sky, dpr); }
    let mut time = kit::style(ui, scale::BODY_PT, if now { sky.light } else { kit::secondary(&sky) }, dpr);
    time.tabular_figures = true;
    kit::text(ui, pm, &row.data.time, shift(row.time), Align::Left, &time);
    let px = (row.icon.2 * dpr).round().max(1.0) as u32;
    let key = (row.data.icon.clone(), px);
    let icon = icons.entry(key).or_insert_with(|| square(&row.data.icon, px, dir));
    if let Some(icon) = icon {
        pm.draw_pixmap((row.icon.0 * dpr).round() as i32, ((row.icon.1 - scroll) * dpr).round() as i32,
            icon.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    }
    let condition = kit::style(ui, if now { scale::TITLE_PT } else { scale::BODY_PT }, if now { sky.foreground } else { sky.text }, dpr);
    kit::text(ui, pm, &row.data.condition, shift(row.condition), Align::Left, &condition);
    let temp_colour = match row.data.sign { 1 => sky.warning, -1 => sky.light, _ => sky.text };
    let mut temp = kit::style(ui, if now { scale::VALUE_PT } else { scale::TITLE_PT }, temp_colour, dpr);
    temp.tabular_figures = true;
    kit::text(ui, pm, &row.data.temperature, shift(row.temperature), Align::Right, &temp);
}

fn look(hit: Hit, selection: (Option<Hit>, Option<Hit>, Option<Hit>), enabled: bool) -> Look {
    let (hover, pressed, focus) = selection;
    Look { hover: hover == Some(hit), pressed: pressed == Some(hit), focus: focus == Some(hit), enabled }
}

/// The text inside a search field starts this far from its border; the placeholder a little further, so that the caret in front
/// of it does not sit on its first letter.
const FIELD_INSET: f64 = 10.0;
const HINT_OFFSET: f64 = 4.0;
/// Between a city's name and its region and country.
const CITY_GAP: f64 = 8.0;

fn location(ui: &mut Ui, pm: &mut Pixmap, page: &super::scene::LocationScene,
    edit: &Edit, selection: (Option<Hit>, Option<Hit>, Option<Hit>), busy: bool, dpr: f64) {
    let (hover, _, focus) = selection;
    let sky = ui.sky.clone();
    kit::icon_button(ui, pm, page.back, ICON_THEME, "go-previous-symbolic", look(Hit::Back, selection, true), dpr);
    let title = kit::style(ui, scale::TITLE_PT, sky.foreground, dpr);
    kit::text(ui, pm, &page.title_text, page.title, Align::Left, &title);
    let r = page.entry;
    let entry_look = Look { hover: hover == Some(Hit::Search), focus: focus.is_none() || focus == Some(Hit::Search), ..Look::default() };
    kit::control(pm, r, scale::RADIUS, sky.surface, entry_look, &sky, dpr);
    let inner: kit::R = (r.0 + FIELD_INSET, r.1, r.2 - 2.0 * FIELD_INSET, r.3);
    if edit.value.is_empty() {
        let style = kit::style(ui, scale::BODY_PT, kit::secondary(&sky), dpr);
        kit::text(ui, pm, &page.placeholder, (inner.0 + HINT_OFFSET, inner.1, inner.2 - HINT_OFFSET, inner.3), Align::Left, &style);
    }
    let style = kit::style(ui, scale::BODY_PT, sky.foreground, dpr);
    // Keep the part of a long query before the caret visible inside the entry.
    let chars: Vec<char> = edit.value.chars().collect();
    let caret = edit.cursor.min(chars.len());
    let mut first = 0;
    while first < caret && ui.shape(&chars[first..caret].iter().collect::<String>(), &style).width > inner.2 - 2.0 {
        first += 1;
    }
    let visible: String = chars[first..].iter().collect();
    if !visible.is_empty() { kit::text(ui, pm, &visible, inner, Align::Left, &style); }
    let before: String = chars[first..caret].iter().collect();
    let x = inner.0 + ui.shape(&before, &style).width;
    kit::fill(pm, (x.min(inner.0 + inner.2), r.1 + 9.0, 1.0, r.3 - 18.0), 0.0, sky.light, 1.0, dpr);

    kit::text_button(ui, pm, page.update, &page.update_text, ButtonKind::Filled, look(Hit::WifiUpdate, selection, !busy), dpr);
    for (i, (city, rect)) in page.rows.iter().enumerate() {
        if page.chosen == Some(i) { kit::chosen_row(pm, *rect, &sky, dpr); }
        kit::pad(pm, *rect, scale::RADIUS, look(Hit::City(i), selection, !busy), &sky, dpr);
        let label = city.label();
        // the city is the line's name; the region and the country after it are a caption
        let (name, rest) = label.split_once(',').map_or((label.as_str(), None), |(name, rest)| (name, Some(rest.trim())));
        let title = kit::style(ui, scale::TITLE_PT, if busy { sky.muted } else { sky.foreground }, dpr);
        let text_w = rect.0 + rect.2 - scale::INSET - scale::PAD;
        let used = kit::text(ui, pm, name, (scale::PAD, rect.1, text_w, rect.3), Align::Left, &title);
        if let Some(rest) = rest {
            let caption = kit::style(ui, scale::CAPTION_PT, if busy { sky.muted } else { kit::secondary(&sky) }, dpr);
            let x = scale::PAD + used + CITY_GAP;
            kit::text(ui, pm, rest, (x, rect.1, (scale::PAD + text_w - x).max(0.0), rect.3), Align::Left, &caption);
        }
    }
    let small = kit::style(ui, scale::CAPTION_PT, kit::secondary(&sky), dpr);
    if let Some(r) = page.message { kit::text(ui, pm, &page.message_text, r, Align::Left, &small); }
    if let Some(r) = page.status { kit::text(ui, pm, &page.status_text, r, Align::Left, &small); }
}

/// Fades the cut edges of a scrolled list over [`FADE`] px (a half row is never shown as it is).
fn fade(view: &mut Pixmap, dpr: f64, top: bool, bottom: bool) {
    let (w, h) = (view.width() as usize, view.height() as usize);
    let span = ((FADE * dpr).round() as usize).min(h / 2).max(1);
    let data = view.data_mut();
    for y in 0..h {
        let k = if top && y < span { y as f32 / span as f32 } else if bottom && y + span >= h { (h - 1 - y) as f32 / span as f32 } else { continue };
        for byte in &mut data[y * w * 4..(y + 1) * w * 4] { *byte = (f32::from(*byte) * k).round() as u8; }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render(ui: &mut Ui, scene: &Scene, edit: &Edit, hover: Option<Hit>, pressed: Option<Hit>, focus: Option<Hit>, busy: bool, dragging_bar: bool, dpr: f64,
    dir: Option<&Path>, icons: &mut HashMap<(String, u32), Option<Pixmap>>) -> Option<Pixmap> {
    let mut pm = Pixmap::new((f64::from(WIDTH) * dpr).ceil() as u32, (f64::from(scene.height) * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm, (0.0, 0.0, f64::from(WIDTH), f64::from(scene.height)), 8.0, sky.background, 0.9, sky.border, dpr);
    if let Some(page) = &scene.location {
        location(ui, &mut pm, page, edit, (hover, pressed, focus), busy, dpr);
        return Some(pm);
    }
    let title = kit::style(ui, scale::TITLE_PT, sky.foreground, dpr);
    kit::text(ui, &mut pm, &scene.texts.title, scene.title, Align::Left, &title);
    let small = kit::style(ui, scale::CAPTION_PT, kit::secondary(&sky), dpr);
    kit::text(ui, &mut pm, &scene.texts.caption, scene.caption, Align::Left, &small);
    if let Some(fetching) = scene.fetching {
        let style = kit::style(ui, scale::BODY_PT, kit::secondary(&sky), dpr);
        kit::text(ui, &mut pm, &scene.texts.fetching, fetching, Align::Left, &style);
    }
    if let Some(viewport) = scene.viewport {
        let (ox, oy) = ((viewport.0 * dpr).round(), (viewport.1 * dpr).round());
        if let Some(mut view) = Pixmap::new((viewport.2 * dpr).ceil() as u32, (viewport.3 * dpr).floor().max(1.0) as u32) {
            for item in &scene.rows {
                if item.rect.1 + item.rect.3 <= scene.scroll || item.rect.1 >= scene.scroll + viewport.3 { continue; }
                row(ui, &mut view, item, scene.scroll, dpr, dir, icons);
            }
            fade(&mut view, dpr, scene.cut_top(), scene.cut_bottom());
            pm.draw_pixmap(ox as i32, oy as i32, view.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        if let Some(slider) = scene.slider() {
            // a thin bar at the right edge of its strip; the pointer or a drag thickens it
            let active = hover == Some(Hit::Bar) || dragging_bar;
            let width = if active { 6.0 } else { 4.0 };
            // in the field right of the row plates, 8 px after the numbers (which end at WIDTH - PAD)
            let bar = (BAR_X, slider.1, width, slider.3);
            kit::fill(&mut pm, bar, width / 2.0, if active { sky.light } else { kit::secondary(&sky) }, if active { 1.0 } else { 0.6 }, dpr);
        }
    }
    let selection = (hover, pressed, focus);
    kit::text(ui, &mut pm, &scene.texts.footer, scene.footer, Align::Left, &small);
    for (hit, rect, label) in [(Hit::Location, scene.update, scene.texts.update.as_str()),
        (Hit::More, scene.more, scene.texts.more.as_str())] {
        kit::text_button(ui, &mut pm, rect, label, ButtonKind::Ghost, look(hit, selection, !(busy && hit == Hit::Location)), dpr);
    }
    Some(pm)
}
