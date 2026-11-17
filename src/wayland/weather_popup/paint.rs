//! Weather rows are painted on a clipped viewport pixmap.

use std::collections::HashMap;
use std::path::Path;

use tiny_skia::{Pixmap, PixmapPaint, Transform};

use super::scene::{BASE_PT, Hit, RowBox, Scene, WIDTH};
use crate::items::weather::{self, Icon};
use crate::wayland::kit::{self, Align};
use crate::wayland::surfaces::Ui;

fn square(name: &str, px: u32, dir: Option<&Path>) -> Option<Pixmap> {
    let icon = Icon::load(&dir?.join(name))?;
    let mut pm = Pixmap::new(px, px)?;
    kit::fill(&mut pm, (0.0, 0.0, f64::from(px), f64::from(px)), 0.0, [0, 0, 0], 1.0, 1.0);
    let (x0, y0, x1, y1) = icon.ink;
    let (w, h) = (f64::from(x1 - x0), f64::from(y1 - y0));
    let factor = f64::from(px) / w.max(h);
    let tx = (f64::from(px) - w * factor) / 2.0 - f64::from(x0) * factor;
    let ty = (f64::from(px) - h * factor) / 2.0 - f64::from(y0) * factor;
    weather::draw_icon(&mut pm, icon.pixmap(), factor, tx, ty, 1.0);
    Some(pm)
}

fn row(ui: &mut Ui, pm: &mut Pixmap, row: &RowBox, scroll: f64, dpr: f64, dir: Option<&Path>,
    icons: &mut HashMap<(String, u32), Option<Pixmap>>) {
    let sky = ui.sky.clone();
    let shift = |r: kit::R| (r.0, r.1 - scroll, r.2, r.3);
    let time_colour = if row.data.current { sky.light } else { sky.text };
    let mut time = kit::style(ui, BASE_PT, time_colour, dpr);
    if row.data.night && !row.data.current { time.opacity = 0.6; }
    kit::text(ui, pm, &row.data.time, shift(row.time), Align::Left, &time);
    let px = (row.icon.2 * dpr).round().max(1.0) as u32;
    let key = (row.data.icon.clone(), px);
    let icon = icons.entry(key).or_insert_with(|| square(&row.data.icon, px, dir));
    if let Some(icon) = icon {
        pm.draw_pixmap((row.icon.0 * dpr).round() as i32, ((row.icon.1 - scroll) * dpr).round() as i32,
            icon.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    }
    let mut condition = kit::style(ui, BASE_PT, sky.text, dpr);
    if row.data.night { condition.opacity = 0.6; }
    kit::text(ui, pm, &row.data.condition, shift(row.condition), Align::Left, &condition);
    let temp_colour = match row.data.sign { 1 => sky.warning, -1 => sky.light, _ => sky.text };
    let temp = kit::style(ui, 30.0, temp_colour, dpr);
    kit::text(ui, pm, &row.data.temperature, shift(row.temperature), Align::Right, &temp);
}

#[allow(clippy::too_many_arguments)]
pub fn render(ui: &mut Ui, scene: &Scene, hover: Option<Hit>, focus: Option<Hit>, busy: bool, dragging_bar: bool, dpr: f64,
    dir: Option<&Path>, icons: &mut HashMap<(String, u32), Option<Pixmap>>) -> Option<Pixmap> {
    let mut pm = Pixmap::new((f64::from(WIDTH) * dpr).ceil() as u32, (f64::from(scene.height) * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm, (0.0, 0.0, f64::from(WIDTH), f64::from(scene.height)), 8.0, sky.background, 0.9, sky.border, dpr);
    let normal = kit::style(ui, BASE_PT, sky.foreground, dpr);
    kit::text(ui, &mut pm, &scene.texts.title, scene.title, Align::Left, &normal);
    if let Some(fetching) = scene.fetching {
        kit::text(ui, &mut pm, &scene.texts.fetching, fetching, Align::Left, &normal);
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
        kit::fill(&mut pm, (viewport.0 + viewport.2, viewport.1, 1.0, viewport.3), 0.0, sky.border, 1.0, dpr);
        if let Some(slider) = scene.slider() {
            kit::fill(&mut pm, slider, 4.0, if hover == Some(Hit::Bar) || dragging_bar { sky.light } else { sky.border }, 1.0, dpr);
        }
    }
    let small = kit::style(ui, 9.0, sky.muted, dpr);
    kit::text(ui, &mut pm, &scene.texts.footer, scene.footer, Align::Left, &small);
    if let Some(status) = scene.status { kit::text(ui, &mut pm, &scene.texts.status, status, Align::Left, &small); }
    for (hit, rect, label) in [(Hit::Update, scene.update, scene.texts.update.as_str()),
        (Hit::More, scene.more, scene.texts.more.as_str())] {
        let active = !(busy && hit == Hit::Update);
        let edge = if active && (hover == Some(hit) || focus == Some(hit)) { sky.light } else { sky.border };
        kit::boxed(&mut pm, rect, 8.0, sky.surface, 1.0, edge, dpr);
        let style = kit::style(ui, BASE_PT, if active { sky.foreground } else { sky.muted }, dpr);
        kit::text(ui, &mut pm, label, rect, Align::Centre, &style);
    }
    Some(pm)
}
