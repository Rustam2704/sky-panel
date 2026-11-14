use tiny_skia::Pixmap;

use super::scene::{Draw, Hit, Scene, WIDTH};
use crate::wayland::kit::{self, Align};
use crate::wayland::surfaces::Ui;

pub fn render(ui: &mut Ui, scene: &Scene, hover: Option<&Hit>, focus: Option<&Hit>, dpr: f64) -> Option<Pixmap> {
    let mut pm = Pixmap::new((f64::from(WIDTH) * dpr).ceil() as u32, (f64::from(scene.height) * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm, (0.0, 0.0, f64::from(WIDTH), f64::from(scene.height)), 8.0, sky.background, 0.9, sky.border, dpr);
    for item in &scene.items {
        let r = item.rect;
        let active = item.hit.as_ref().is_some_and(|hit| Some(hit) == hover || Some(hit) == focus);
        let edge = if active { sky.light } else { sky.border };
        match &item.draw {
            Draw::Label { text, pt, danger } => {
                let style = kit::style(ui, *pt, if *danger { sky.danger } else { sky.muted }, dpr);
                kit::text(ui, &mut pm, text, r, Align::Left, &style);
            }
            Draw::BrightnessIcon => kit::icon(ui, &mut pm, Some("Sky-Dark-Icons"), "display-brightness-symbolic", r, 48, dpr),
            Draw::Slider { percent } => kit::slider(ui, &mut pm, r, f64::from(percent.saturating_sub(1)) / 99.0, &percent.to_string(), active, None, dpr),
            Draw::Mode { title, description, chosen, enabled } => {
                if *chosen { kit::fill(&mut pm, r, 8.0, sky.accent, if *enabled { 1.0 } else { 0.5 }, dpr); }
                else { kit::boxed(&mut pm, r, 8.0, sky.surface, if *enabled { 1.0 } else { 0.5 }, edge, dpr); }
                let title_style = kit::style(ui, super::scene::MODE_PT, if *chosen { sky.background } else if *enabled { sky.foreground } else { sky.muted }, dpr);
                let desc_style = kit::style(ui, 9.0, if *chosen { sky.background } else { sky.muted }, dpr);
                kit::text(ui, &mut pm, title, (r.0 + 12.0, r.1 + 3.0, r.2 - 24.0, 25.0), Align::Left, &title_style);
                kit::text(ui, &mut pm, description, (r.0 + 12.0, r.1 + 27.0, r.2 - 24.0, 17.0), Align::Left, &desc_style);
            }
            Draw::Switch { label, on } => {
                if active { kit::boxed(&mut pm, r, 6.0, sky.background, 0.9, sky.light, dpr); }
                let style = kit::style(ui, super::scene::BASE_PT, sky.foreground, dpr);
                kit::text(ui, &mut pm, label, (r.0 + 12.0, r.1, r.2 - 74.0, r.3), Align::Left, &style);
                kit::switch(ui, &mut pm, (r.0 + r.2 - 50.0, r.1 + 6.0, 50.0, 26.0), *on, true, dpr);
            }
            Draw::Button { label } => {
                kit::boxed(&mut pm, r, 8.0, sky.surface_raised, 1.0, edge, dpr);
                let style = kit::style(ui, super::scene::BASE_PT, sky.foreground, dpr);
                kit::text(ui, &mut pm, label, r, Align::Centre, &style);
            }
            Draw::Gear => {
                kit::boxed(&mut pm, r, 6.0, sky.surface, 1.0, edge, dpr);
                kit::icon(ui, &mut pm, Some("Sky-Dark-Icons"), "preferences-system-symbolic", r, 22, dpr);
            }
        }
    }
    Some(pm)
}
