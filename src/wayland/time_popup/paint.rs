//! The clock menu's picture: the box, the seven-segment face, the date in the panel font, the zone line, the rows, the status.

use tiny_skia::{Pixmap, PixmapPaint, Transform};

use super::scene::{Action, DATE_PT, Page, ROW_PT, Scene, SMALL_PT};
use crate::wayland::kit::scale::{ICON, RADIUS, TITLE_PT};
use crate::wayland::kit::{self, Align, Look};
use crate::wayland::surfaces::Ui;

const THEME: Option<&str> = Some("Sky-Dark-Icons");

/// `time`: the zones page's header line (`14:35:07`).
pub struct Texts<'a> { pub date: &'a str, pub zone: &'a str, pub status: &'a str, pub time: &'a str }

/// `face`: the rasterised face and its device position; `date_family`: the panel font's family when the engine has it.
#[allow(clippy::too_many_arguments)]
pub fn render(ui: &mut Ui, scene: &Scene, texts: &Texts<'_>, face: Option<(&Pixmap, (i32, i32))>, hover: Option<usize>,
    focus: Option<usize>, busy: bool, date_family: Option<&str>, dpr: f64) -> Option<Pixmap> {
    let width = f64::from(scene.width);
    let mut pm = Pixmap::new((width * dpr).ceil() as u32, (f64::from(scene.height) * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm, (0.0, 0.0, width, f64::from(scene.height)), 8.0, sky.background, 0.9, sky.border, dpr);
    let small = kit::style(ui, SMALL_PT, kit::secondary(&sky), dpr);
    match (scene.page, scene.head) {
        (Page::Main, _) => {
            if let Some((picture, (x, y))) = face {
                pm.draw_pixmap(x, y, picture.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            }
            let mut date = kit::style(ui, DATE_PT, sky.foreground, dpr);
            if let Some(family) = date_family { date.family = family.to_string(); }
            kit::text(ui, &mut pm, texts.date, scene.date, Align::Left, &date);
            kit::text(ui, &mut pm, texts.zone, scene.zone, Align::Left, &small);
        }
        (Page::Zones, Some(head)) => {
            // one line: the time, and the date after it as a caption
            let mut time = kit::style(ui, TITLE_PT, sky.foreground, dpr);
            time.tabular_figures = true;
            let used = kit::text(ui, &mut pm, texts.time, head, Align::Left, &time);
            let rest = (head.0 + used + 10.0, head.1, (head.2 - used - 10.0).max(0.0), head.3);
            kit::text(ui, &mut pm, texts.date, rest, Align::Left, &small);
        }
        (Page::Zones, None) => {}
    }
    for (i, row) in scene.rows.iter().enumerate() {
        // while busy GTK drew the insensitive rows unchanged (old time-main-busy.png): only hover and focus are gone
        let live = !busy;
        let look = Look { hover: live && hover == Some(i), focus: live && focus == Some(i), ..Look::default() };
        if row.action == Action::Back {
            kit::icon_button(ui, &mut pm, row.rect, THEME, row.icon_name, look, dpr);
            continue;
        }
        if row.marked { kit::chosen_row(&mut pm, row.rect, &sky, dpr); }
        kit::pad(&mut pm, row.rect, RADIUS, look, &sky, dpr);
        kit::icon(ui, &mut pm, THEME, row.icon_name, row.icon, ICON as u32, dpr);
        let label = kit::style(ui, ROW_PT, sky.foreground, dpr);
        kit::text(ui, &mut pm, &row.text, row.label, Align::Left, &label);
    }
    kit::text(ui, &mut pm, texts.status, scene.status, Align::Left, &small);
    Some(pm)
}
