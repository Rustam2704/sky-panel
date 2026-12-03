use tiny_skia::Pixmap;

use super::scene::{Draw, Hit, Scene, WIDTH};
use crate::wayland::kit::{self, Align, Look};
use crate::wayland::surfaces::Ui;

pub fn render(ui: &mut Ui, scene: &Scene, hover: Option<&Hit>, pressed: Option<&Hit>, focus: Option<&Hit>, dragging: Option<usize>, dpr: f64) -> Option<Pixmap> {
    let mut pm = Pixmap::new((f64::from(WIDTH) * dpr).ceil() as u32, (f64::from(scene.height) * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm, (0.0, 0.0, f64::from(WIDTH), f64::from(scene.height)), 8.0, sky.background, 0.9, sky.border, dpr);
    for item in &scene.items {
        let r = item.rect;
        let look = Look { hover: item.hit.as_ref() == hover, pressed: item.hit.as_ref() == pressed, focus: item.hit.as_ref() == focus, enabled: item.hit.is_some() };
        match &item.draw {
            Draw::Label { text, pt, danger } => {
                let style = kit::style(ui, *pt, if *danger { sky.danger } else { sky.muted }, dpr);
                kit::text(ui, &mut pm, text, r, Align::Left, &style);
            }
            Draw::BrightnessIcon => kit::icon(ui, &mut pm, Some("Sky-Dark-Icons"), "display-brightness-symbolic", r, 48, dpr),
            Draw::Slider { percent } => {
                let is_dragging = matches!(item.hit,Some(Hit::Slider(index)) if dragging == Some(index));
                kit::slider(ui, &mut pm, r, f64::from(percent.saturating_sub(1)) / 99.0, &percent.to_string(), look, is_dragging, None, dpr);
            }
            Draw::Mode { title, description, chosen, enabled } => {
                if *chosen {
                    let colour = if *enabled && look.hover { std::array::from_fn(|i| (f64::from(sky.accent[i]) * 0.88 + f64::from(sky.foreground[i]) * 0.12).round() as u8) } else { sky.accent };
                    kit::fill(&mut pm, r, 8.0, colour, if *enabled { 1.0 } else { 0.5 }, dpr);
                }
                else if *enabled { kit::control(&mut pm, r, 8.0, sky.surface, look, &sky, dpr); }
                else { kit::boxed(&mut pm, r, 8.0, sky.surface, 0.5, sky.border, dpr); }
                let title_style = kit::style(ui, super::scene::MODE_PT, if *chosen { sky.background } else if *enabled { sky.foreground } else { sky.muted }, dpr);
                let desc_style = kit::style(ui, 9.0, if *chosen { sky.background } else { sky.muted }, dpr);
                kit::text(ui, &mut pm, title, (r.0 + 12.0, r.1 + 3.0, r.2 - 24.0, 25.0), Align::Left, &title_style);
                kit::text(ui, &mut pm, description, (r.0 + 12.0, r.1 + 27.0, r.2 - 24.0, 17.0), Align::Left, &desc_style);
            }
            Draw::Switch { label, on } => {
                kit::pad(&mut pm, r, 8.0, look, &sky, dpr);
                let style = kit::style(ui, super::scene::BASE_PT, sky.foreground, dpr);
                kit::text(ui, &mut pm, label, kit::switch_label_rect(r), Align::Left, &style);
                kit::switch(ui, &mut pm, (r.0 + r.2 - 62.0, r.1 + 6.0, 50.0, 26.0), *on, true, dpr);
            }
            Draw::Button { label } => {
                kit::control(&mut pm, r, 8.0, sky.surface_raised, look, &sky, dpr);
                let style = kit::style(ui, super::scene::BASE_PT, sky.foreground, dpr);
                kit::text(ui, &mut pm, label, (r.0 + 12.0, r.1, r.2 - 24.0, r.3), Align::Centre, &style);
            }
            Draw::Gear => {
                kit::control(&mut pm, r, 6.0, sky.surface, look, &sky, dpr);
                kit::icon(ui, &mut pm, Some("Sky-Dark-Icons"), "preferences-system-symbolic", r, 22, dpr);
            }
        }
    }
    Some(pm)
}
