use tiny_skia::Pixmap;

use super::scene::{HEIGHT, ROW_PT, Scene};
use crate::data::session_menu::Action;
use crate::wayland::kit::scale::{ICON, RADIUS};
use crate::wayland::kit::{self, Align, Look};
use crate::wayland::surfaces::Ui;

const THEME: Option<&str> = Some("Sky-Dark-Icons");

/// The tint of the row that ends the session, under the pointer or the keyboard focus.
const DANGER_ALPHA: f64 = 0.18;

pub fn render(ui: &mut Ui, scene: &Scene, hover: Option<Action>, focus: Option<Action>, dpr: f64) -> Option<Pixmap> {
    let mut pm = Pixmap::new((f64::from(scene.width) * dpr).ceil() as u32, (f64::from(HEIGHT) * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm, (0.0, 0.0, f64::from(scene.width), f64::from(HEIGHT)), 8.0, sky.background, 0.9, sky.border, dpr);
    let style = kit::style(ui, ROW_PT, sky.foreground, dpr);
    for item in &scene.items {
        let (hot, focused) = (hover == Some(item.action), focus == Some(item.action));
        if item.action == Action::Shutdown && (hot || focused) {
            kit::fill(&mut pm, item.rect, RADIUS, sky.danger, DANGER_ALPHA, dpr);
            kit::pad(&mut pm, item.rect, RADIUS, Look { focus: focused, ..Look::default() }, &sky, dpr);
        } else {
            kit::pad(&mut pm, item.rect, RADIUS, Look { hover: hot, focus: focused, ..Look::default() }, &sky, dpr);
        }
        let (icon, fallback) = item.action.icons();
        // the owner's icon theme first, as in the other own menus (the old GTK menu drew these from it: Sky-Dark-Icons -> Papirus-Dark)
        let size = ICON as u32;
        let shown = if ui.icon_from(THEME, icon, size, dpr).is_some() { icon } else { fallback };
        // the action that ends everything turns red under the pointer or the focus only (owner 18.12: no red at rest)
        if item.action == Action::Shutdown {
            let ink = if hot || focused { sky.danger } else { sky.foreground };
            kit::tinted_icon(ui, &mut pm, THEME, shown, item.icon, ink, 1.0, dpr);
        } else {
            kit::icon(ui, &mut pm, THEME, shown, item.icon, size, dpr);
        }
        kit::text(ui, &mut pm, &item.text, item.label, Align::Left, &style);
    }
    Some(pm)
}

