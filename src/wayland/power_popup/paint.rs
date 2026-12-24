use tiny_skia::Pixmap;

use super::scene::{Draw, Hit, SLIDER_X, Scene, WIDTH};
use crate::render::text::{Raster, TextStyle};
use crate::wayland::kit::scale::{BODY_PT, CAPTION_PT, ICON, INSET, PAD, RADIUS, TITLE_PT, VALUE_PT};
use crate::wayland::kit::{self, Align, ButtonKind, Look};
use crate::wayland::surfaces::Ui;

/// One line whose baseline is at `baseline` (logical px from the top of the picture); returns its width.
fn on_baseline(ui: &mut Ui, pm: &mut Pixmap, text: &str, x: f64, baseline: f64, style: &TextStyle) -> f64 {
    let run = ui.shape(text, style);
    ui.engine.draw(pm, &run, style, x.round(), (baseline - run.baseline).round(), Raster::Freetype);
    run.width
}

pub fn render(ui: &mut Ui, scene: &Scene, hover: Option<&Hit>, pressed: Option<&Hit>, focus: Option<&Hit>, dragging: Option<&str>, dpr: f64) -> Option<Pixmap> {
    let mut pm = Pixmap::new((f64::from(WIDTH) * dpr).ceil() as u32, (f64::from(scene.height) * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    let secondary = kit::secondary(&sky);
    kit::boxed(&mut pm, (0.0, 0.0, f64::from(WIDTH), f64::from(scene.height)), 8.0, sky.background, 0.9, sky.border, dpr);
    for item in &scene.items {
        let r = item.rect;
        let look = Look { hover: item.hit.as_ref() == hover, pressed: item.hit.as_ref() == pressed, focus: item.hit.as_ref() == focus, enabled: item.hit.is_some() };
        match &item.draw {
            Draw::Header { value, caption, state_len, charging } => {
                // the value and its caption stand on one baseline, whatever their sizes
                let value_style = kit::style(ui, VALUE_PT, sky.foreground, dpr);
                let run = ui.shape(value, &value_style);
                let baseline = r.1 + (r.3 - run.height) / 2.0 + run.baseline;
                let width = on_baseline(ui, &mut pm, value, r.0, baseline, &value_style);
                let (state, health) = caption.split_at(*state_len);
                let state_style = kit::style(ui, BODY_PT, if *charging { sky.success } else { secondary }, dpr);
                let health_style = kit::style(ui, CAPTION_PT, secondary, dpr);
                let x = r.0 + width + 8.0;
                let state_width = on_baseline(ui, &mut pm, state, x, baseline, &state_style);
                on_baseline(ui, &mut pm, health, x + state_width, baseline, &health_style);
            }
            Draw::Title { text } => {
                let style = kit::style(ui, TITLE_PT, sky.foreground, dpr);
                kit::text(ui, &mut pm, text, r, Align::Left, &style);
            }
            Draw::Label { text, danger } => {
                let style = kit::style(ui, CAPTION_PT, if *danger { sky.danger } else { secondary }, dpr);
                kit::text(ui, &mut pm, text, r, Align::Left, &style);
            }
            Draw::BrightnessIcon(icon) => icon.paint(ui, &mut pm, r, dpr),
            Draw::Slider { level, steps } => {
                let is_dragging = matches!(&item.hit, Some(Hit::Slider(name)) if dragging == Some(name.as_str()));
                // the number is drawn here, in BODY and in cells of its own, in the last 40 px of the box (as the sound menu's)
                kit::slider(ui, &mut pm, r, f64::from(level.saturating_sub(1)) / f64::from(steps.saturating_sub(1).max(1)), "", look, is_dragging, None, dpr);
                let mut style = kit::style(ui, BODY_PT, sky.foreground, dpr);
                style.tabular_figures = true;
                kit::text(ui, &mut pm, &level.to_string(), (r.0 + r.2 - 40.0, r.1, 40.0, r.3), Align::Right, &style);
            }
            Draw::Mode { title, description, chosen, runs, enabled } => {
                if *chosen { kit::chosen_row(&mut pm, r, &sky, dpr); }
                kit::pad(&mut pm, r, RADIUS, look, &sky, dpr);
                let (title_colour, caption_colour) = if *enabled { (sky.foreground, secondary) } else { (sky.muted, sky.muted) };
                let x = r.0 + INSET;
                let width = r.2 - 2.0 * INSET;
                let title_style = kit::style(ui, TITLE_PT, title_colour, dpr);
                let description_style = kit::style(ui, CAPTION_PT, caption_colour, dpr);
                let (top, bottom) = ((r.1 + 6.0, 22.0), (r.1 + 6.0 + 22.0, 16.0));
                kit::text(ui, &mut pm, title, (x, top.0, width, top.1), Align::Left, &title_style);
                // on the Auto row: what runs now, "→ Eco", at the right end of the name line (the description is never cut for it)
                if let Some(name) = runs {
                    let suffix_style = kit::style(ui, CAPTION_PT, if *enabled { sky.light } else { sky.muted }, dpr);
                    let run = ui.shape(title, &title_style);
                    let baseline = top.0 + (top.1 - run.height) / 2.0 + run.baseline;
                    let suffix = format!("→ {name}");
                    let suffix_width = ui.shape(&suffix, &suffix_style).width;
                    on_baseline(ui, &mut pm, &suffix, x + width - suffix_width, baseline, &suffix_style);
                }
                kit::text(ui, &mut pm, description, (x, bottom.0, width, bottom.1), Align::Left, &description_style);
            }
            Draw::Switch { label, on, icon } => {
                kit::pad(&mut pm, r, RADIUS, look, &sky, dpr);
                // the picture stands at the first column, the text where the sliders' tracks start
                icon.paint(ui, &mut pm, (PAD, r.1, ICON, r.3), dpr);
                let style = kit::style(ui, BODY_PT, sky.foreground, dpr);
                let x = SLIDER_X + kit::scale::TROUGH_INSET;
                kit::text(ui, &mut pm, label, (x, r.1, r.0 + r.2 - INSET - 48.0 - x, r.3), Align::Left, &style);
                // the switch ends at the right column, width - PAD (the plate reaches INSET beyond it)
                kit::switch(ui, &mut pm, (r.0, r.1, r.2 - INSET, r.3), *on, true, dpr);
            }
            Draw::Button { label, danger } => kit::text_button(ui, &mut pm, r, label, if *danger { ButtonKind::Danger } else { ButtonKind::Ghost }, look, dpr),
            Draw::Gear => kit::icon_button(ui, &mut pm, r, Some("Sky-Dark-Icons"), "preferences-system-symbolic", look, dpr),
        }
    }
    Some(pm)
}
