//! The clock menu's picture: the box, the seven-segment face, the date in the panel font, the zone line, the rows, the status.

use tiny_skia::{Pixmap, PixmapPaint, Transform};

use super::scene::{Action, DATE_PT, Page, Picture, ROW_PT, Scene, SMALL_PT};
use crate::wayland::kit::scale::{RADIUS, TITLE_PT};
use crate::wayland::kit::{self, Align, Look};
use crate::wayland::surfaces::Ui;

const THEME: Option<&str> = Some("Sky-Dark-Icons");
/// The least space between a name and the status on its line.
const STATUS_GAP: f64 = 12.0;

/// `title`: the zones page's header; `status`: what the last action says, empty when the page has nothing to say (the sync row's
/// on the main page, the zone change's on the zones page).
pub struct Texts<'a> { pub date: &'a str, pub zone: &'a str, pub status: &'a str, pub title: &'a str }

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
            // one line: the title after the back glyph, the zone change's status at the right edge
            let title = kit::style(ui, TITLE_PT, sky.foreground, dpr);
            let used = kit::text(ui, &mut pm, texts.title, head, Align::Left, &title);
            if !texts.status.is_empty() {
                let rest = (head.0 + used + STATUS_GAP, head.1, (head.2 - used - STATUS_GAP).max(0.0), head.3);
                kit::text(ui, &mut pm, texts.status, rest, Align::Right, &small);
            }
        }
        (Page::Zones, None) => {}
    }
    for (i, row) in scene.rows.iter().enumerate() {
        // while busy GTK drew the insensitive rows unchanged (old time-main-busy.png): only hover and focus are gone
        let live = !busy;
        let look = Look { hover: live && hover == Some(i), focus: live && focus == Some(i), ..Look::default() };
        if row.action.is_button() {
            if let Some(Picture::Theme(name)) = row.picture { kit::icon_button(ui, &mut pm, row.rect, THEME, name, look, dpr); }
            continue;
        }
        if row.marked { kit::chosen_row(&mut pm, row.rect, &sky, dpr); }
        kit::pad(&mut pm, row.rect, RADIUS, look, &sky, dpr);
        if let Some(Picture::Own(glyph)) = row.picture { kit::row_icon(ui, &mut pm, row.icon, (None, false), glyph, None, dpr); }
        let label = kit::style(ui, ROW_PT, sky.foreground, dpr);
        let used = kit::text(ui, &mut pm, &row.text, row.label, Align::Left, &label);
        // the main page's status stands in the row of "Sync now", at the right edge of the column
        if scene.page == Page::Main && row.action == Action::SyncNow && !texts.status.is_empty() {
            let rest = (row.label.0 + used + STATUS_GAP, row.label.1, (row.label.2 - used - STATUS_GAP).max(0.0), row.label.3);
            kit::text(ui, &mut pm, texts.status, rest, Align::Right, &small);
        }
    }
    Some(pm)
}
