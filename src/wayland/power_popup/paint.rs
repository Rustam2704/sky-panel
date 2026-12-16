use tiny_skia::Pixmap;

use super::scene::{Draw, Hit, Scene, WIDTH};
use crate::wayland::kit::scale::{BODY_PT, CAPTION_PT, ICON, RADIUS, TITLE_PT, VALUE_PT};
use crate::wayland::kit::{self, Align, Look};
use crate::wayland::surfaces::Ui;

/// The dot that marks the mode which runs while Auto is chosen: it sits in the gutter left of the title.
const NOW_DOT_RADIUS: f64 = 2.5;

pub fn render(ui: &mut Ui, scene: &Scene, hover: Option<&Hit>, pressed: Option<&Hit>, focus: Option<&Hit>, dragging: Option<usize>, dpr: f64) -> Option<Pixmap> {
    let mut pm = Pixmap::new((f64::from(WIDTH) * dpr).ceil() as u32, (f64::from(scene.height) * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    let secondary = kit::secondary(&sky);
    kit::boxed(&mut pm, (0.0, 0.0, f64::from(WIDTH), f64::from(scene.height)), 8.0, sky.background, 0.9, sky.border, dpr);
    for item in &scene.items {
        let r = item.rect;
        let look = Look { hover: item.hit.as_ref() == hover, pressed: item.hit.as_ref() == pressed, focus: item.hit.as_ref() == focus, enabled: item.hit.is_some() };
        match &item.draw {
            Draw::Header { value, caption } => {
                let value_style = kit::style(ui, VALUE_PT, sky.foreground, dpr);
                let width = kit::text(ui, &mut pm, value, r, Align::Left, &value_style);
                let caption_style = kit::style(ui, CAPTION_PT, secondary, dpr);
                let x = r.0 + width + 8.0;
                kit::text(ui, &mut pm, caption, (x, r.1, (r.0 + r.2 - x).max(0.0), r.3), Align::Left, &caption_style);
            }
            Draw::Label { text, danger } => {
                let style = kit::style(ui, CAPTION_PT, if *danger { sky.danger } else { secondary }, dpr);
                kit::text(ui, &mut pm, text, r, Align::Left, &style);
            }
            Draw::BrightnessIcon => kit::icon(ui, &mut pm, Some("Sky-Dark-Icons"), "display-brightness-symbolic", r, ICON as u32, dpr),
            Draw::Slider { percent } => {
                let is_dragging = matches!(item.hit,Some(Hit::Slider(index)) if dragging == Some(index));
                kit::slider(ui, &mut pm, r, f64::from(percent.saturating_sub(1)) / 99.0, &percent.to_string(), look, is_dragging, None, dpr);
            }
            Draw::Mode { title, description, chosen, now, enabled } => {
                if *chosen { kit::chosen_row(&mut pm, r, &sky, dpr); }
                kit::pad(&mut pm, r, RADIUS, look, &sky, dpr);
                let (title_colour, caption_colour) = if *enabled { (sky.foreground, secondary) } else { (sky.muted, sky.muted) };
                let x = r.0 + super::scene::BLEED;
                let width = r.2 - 2.0 * super::scene::BLEED;
                let title_style = kit::style(ui, TITLE_PT, title_colour, dpr);
                let description_style = kit::style(ui, CAPTION_PT, caption_colour, dpr);
                let (top, bottom) = ((r.1 + 6.0, 22.0), (r.1 + 6.0 + 22.0, 16.0));
                kit::text(ui, &mut pm, title, (x, top.0, width, top.1), Align::Left, &title_style);
                kit::text(ui, &mut pm, description, (x, bottom.0, width, bottom.1), Align::Left, &description_style);
                if *now { kit::disc(&mut pm, (x - super::scene::BLEED / 2.0 - 0.5, top.0 + top.1 / 2.0), NOW_DOT_RADIUS, sky.light, dpr); }
            }
            Draw::Switch { label, on } => {
                kit::pad(&mut pm, r, RADIUS, look, &sky, dpr);
                let style = kit::style(ui, BODY_PT, sky.foreground, dpr);
                kit::text(ui, &mut pm, label, kit::switch_label_rect(r), Align::Left, &style);
                kit::switch(ui, &mut pm, (r.0 + r.2 - 62.0, r.1 + (r.3 - 26.0) / 2.0, 50.0, 26.0), *on, true, dpr);
            }
            Draw::Button { label } => {
                kit::control(&mut pm, r, RADIUS, sky.surface_raised, look, &sky, dpr);
                let style = kit::style(ui, BODY_PT, sky.foreground, dpr);
                kit::text(ui, &mut pm, label, (r.0 + 12.0, r.1, r.2 - 24.0, r.3), Align::Centre, &style);
            }
            Draw::Gear => {
                kit::pad(&mut pm, r, RADIUS, look, &sky, dpr);
                kit::icon(ui, &mut pm, Some("Sky-Dark-Icons"), "preferences-system-symbolic", r, ICON as u32, dpr);
            }
        }
    }
    Some(pm)
}
