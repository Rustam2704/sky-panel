//! Weather rows are painted on a clipped viewport pixmap.

use std::collections::HashMap;
use std::path::Path;

use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

use super::scene::{Hit, RowBox, Scene, WIDTH};
use crate::items::weather::Icon;
use crate::wayland::kit::{self, Align, Look, scale};
use crate::wayland::surfaces::Ui;
use crate::wayland::wifi_popup::Edit;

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

/// A text button without a frame: the label in the light colour, a pad under the pointer.
fn ghost(ui: &mut Ui, pm: &mut Pixmap, rect: kit::R, label: &str, look: Look, dpr: f64) {
    let sky = ui.sky.clone();
    kit::pad(pm, rect, scale::RADIUS, look, &sky, dpr);
    let style = kit::style(ui, scale::BODY_PT, if look.enabled { sky.light } else { sky.muted }, dpr);
    kit::text(ui, pm, label, rect, Align::Centre, &style);
}

fn look(hit: Hit, selection: (Option<Hit>, Option<Hit>, Option<Hit>), enabled: bool) -> Look {
    let (hover, pressed, focus) = selection;
    Look { hover: hover == Some(hit), pressed: pressed == Some(hit), focus: focus == Some(hit), enabled }
}

fn location(ui: &mut Ui, pm: &mut Pixmap, page: &super::scene::LocationScene,
    edit: &Edit, selection: (Option<Hit>, Option<Hit>, Option<Hit>), busy: bool, dpr: f64) {
    let (hover, _, focus) = selection;
    let sky = ui.sky.clone();
    let title = kit::style(ui, scale::TITLE_PT, sky.foreground, dpr);
    kit::text(ui, pm, &page.title_text, page.title, Align::Left, &title);
    let r = page.entry;
    let entry_look = Look { hover: hover == Some(Hit::Search), focus: focus.is_none() || focus == Some(Hit::Search), ..Look::default() };
    kit::control(pm, r, scale::RADIUS, sky.surface, entry_look, &sky, dpr);
    let inner: kit::R = (r.0 + 12.0, r.1, r.2 - 24.0, r.3);
    if edit.value.is_empty() {
        let style = kit::style(ui, scale::BODY_PT, kit::secondary(&sky), dpr);
        kit::text(ui, pm, &page.placeholder, inner, Align::Left, &style);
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

    kit::control(pm, page.update, scale::RADIUS, sky.surface, look(Hit::WifiUpdate, selection, !busy), &sky, dpr);
    let update_style = kit::style(ui, scale::BODY_PT, if busy { sky.muted } else { sky.foreground }, dpr);
    kit::text(ui, pm, &page.update_text, page.update, Align::Centre, &update_style);
    for (i, (city, rect)) in page.rows.iter().enumerate() {
        let hit = Hit::City(i);
        let chosen = city.place() == page.current_place;
        if chosen { kit::chosen_row(pm, *rect, &sky, dpr); }
        kit::pad(pm, *rect, scale::RADIUS, look(hit, selection, !busy), &sky, dpr);
        let style = kit::style(ui, scale::TITLE_PT, if busy { sky.muted } else { sky.foreground }, dpr);
        let label_rect = (rect.0 + 12.0, rect.1, rect.2 - 24.0, rect.3);
        kit::text(ui, pm, &city.label(), label_rect, Align::Left, &style);
    }
    let small = kit::style(ui, scale::CAPTION_PT, kit::secondary(&sky), dpr);
    if let Some(r) = page.message { kit::text(ui, pm, &page.message_text, r, Align::Left, &small); }
    if let Some(r) = page.status { kit::text(ui, pm, &page.status_text, r, Align::Left, &small); }
    ghost(ui, pm, page.back, &page.back_text, look(Hit::Back, selection, true), dpr);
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
            pm.draw_pixmap(ox as i32, oy as i32, view.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        if let Some(slider) = scene.slider() {
            // a thin bar at the right edge of its strip; the pointer or a drag thickens it
            let active = hover == Some(Hit::Bar) || dragging_bar;
            let width = if active { 6.0 } else { 4.0 };
            let bar = (slider.0 + slider.2 - width - 1.0, slider.1, width, slider.3);
            kit::fill(&mut pm, bar, width / 2.0, if active { sky.light } else { kit::secondary(&sky) }, if active { 1.0 } else { 0.6 }, dpr);
        }
    }
    let selection = (hover, pressed, focus);
    if let Some(status) = scene.status { kit::text(ui, &mut pm, &scene.texts.status, status, Align::Left, &small); }
    kit::text(ui, &mut pm, &scene.texts.footer, scene.footer, Align::Left, &small);
    for (hit, rect, label) in [(Hit::Location, scene.update, scene.texts.update.as_str()),
        (Hit::More, scene.more, scene.texts.more.as_str())] {
        ghost(ui, &mut pm, rect, label, look(hit, selection, !(busy && hit == Hit::Location)), dpr);
    }
    Some(pm)
}
