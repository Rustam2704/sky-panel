//! The clock menu's picture: the box, the seven-segment face, the date in the panel font, the zone line, the rows, the status.

use tiny_skia::{Pixmap, PixmapPaint, Transform};

use super::scene::{BASE_PT, DATE, DATE_PT, Scene, SMALL_PT, WIDTH, ZONE};
use crate::wayland::kit::{self, Align};
use crate::wayland::surfaces::Ui;

const THEME: Option<&str> = Some("Sky-Dark-Icons");

pub struct Texts<'a> { pub date: &'a str, pub zone: &'a str, pub status: &'a str }

/// `face`: the rasterised face and its device position; `date_family`: the panel font's family when the engine has it.
#[allow(clippy::too_many_arguments)]
pub fn render(ui: &mut Ui, scene: &Scene, texts: &Texts<'_>, face: Option<(&Pixmap, (i32, i32))>, hover: Option<usize>,
    focus: Option<usize>, busy: bool, date_family: Option<&str>, dpr: f64) -> Option<Pixmap> {
    let mut pm = Pixmap::new((f64::from(WIDTH) * dpr).ceil() as u32, (f64::from(scene.height) * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm, (0.0, 0.0, f64::from(WIDTH), f64::from(scene.height)), 8.0, sky.background, 0.9, sky.border, dpr);
    if let Some((picture, (x, y))) = face {
        pm.draw_pixmap(x, y, picture.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    }
    let mut date = kit::style(ui, DATE_PT, sky.foreground, dpr);
    if let Some(family) = date_family { date.family = family.to_string(); }
    kit::text(ui, &mut pm, texts.date, DATE, Align::Left, &date);
    let small = kit::style(ui, SMALL_PT, sky.muted, dpr);
    kit::text(ui, &mut pm, texts.zone, ZONE, Align::Left, &small);
    for (i, row) in scene.rows.iter().enumerate() {
        let edge = if !busy && (hover == Some(i) || focus == Some(i)) { sky.light } else { sky.border };
        kit::boxed(&mut pm, row.rect, 8.0, sky.surface, 1.0, edge, dpr);
        // while busy GTK drew the insensitive rows unchanged (old time-main-busy.png): only hover and focus are gone
        kit::icon(ui, &mut pm, THEME, row.icon_name, row.icon, 24, dpr);
        let label = kit::style(ui, BASE_PT, if row.marked { sky.light } else { sky.foreground }, dpr);
        kit::text(ui, &mut pm, &row.text, row.label, Align::Left, &label);
    }
    kit::text(ui, &mut pm, texts.status, scene.status, Align::Left, &small);
    Some(pm)
}
