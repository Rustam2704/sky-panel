use tiny_skia::Pixmap;

use super::scene::{BASE_PT, HEIGHT, Scene};
use crate::data::session_menu::Action;
use crate::wayland::kit::{self, Align};
use crate::wayland::surfaces::Ui;

const THEME: Option<&str> = Some("Sky-Dark-Icons");

pub fn render(ui: &mut Ui, scene: &Scene, hover: Option<Action>, focus: Option<Action>, dpr: f64) -> Option<Pixmap> {
    let mut pm = Pixmap::new((f64::from(scene.width) * dpr).ceil() as u32, (f64::from(HEIGHT) * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm, (0.0, 0.0, f64::from(scene.width), f64::from(HEIGHT)), 8.0, sky.background, 0.9, sky.border, dpr);
    let style = kit::style(ui, BASE_PT, sky.foreground, dpr);
    for item in &scene.items {
        let edge = if hover == Some(item.action) || focus == Some(item.action) { sky.light } else { sky.border };
        kit::boxed(&mut pm, item.rect, 8.0, sky.surface, 1.0, edge, dpr);
        let (icon, fallback) = item.action.icons();
        // the owner's icon theme first, as in the other own menus (the old GTK menu drew these from it: Sky-Dark-Icons -> Papirus-Dark)
        let shown = if ui.icon_from(THEME, icon, 32, dpr).is_some() { icon } else { fallback };
        kit::icon(ui, &mut pm, THEME, shown, item.icon, 32, dpr);
        kit::text(ui, &mut pm, &item.text, item.label, Align::Left, &style);
    }
    Some(pm)
}
