use tiny_skia::Pixmap;

use super::scene::{Draw, Hit, Scene, WIDTH};
use crate::render::text::{Raster, TextStyle};
use crate::wayland::kit::scale::{BODY_PT, CAPTION_PT, STATE_ICON, TITLE_PT, VALUE_PT};
use crate::wayland::kit::{self, Align, ButtonKind, Lit, Look, Plate, RowIcon};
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
            Draw::Mode { icon, plate, runs, enabled } => {
                kit::plate(&mut pm, r, *plate, Look { enabled: *enabled, ..look }, &sky, dpr);
                let lit = if *plate == Plate::On { Lit::On } else { Lit::Dim };
                let opacity = if *enabled { 1.0 } else { 0.5 };
                match runs {
                    // the robot, an arrow, the mode it picked
                    Some(glyph) => {
                        let picked = RowIcon { chosen: None, auto: *glyph, badge: None, off: false };
                        let half = STATE_ICON / 2.0 + 10.0;
                        let centre = r.0 + r.2 / 2.0;
                        kit::state_picture(ui, &mut pm, (centre - 2.0 * half, r.1, 2.0 * half - 8.0, r.3), icon, lit, opacity, dpr);
                        kit::state_picture(ui, &mut pm, (centre + 8.0, r.1, 2.0 * half - 8.0, r.3), &picked, lit, opacity, dpr);
                        let style = kit::style(ui, BODY_PT, sky.light, dpr);
                        kit::text(ui, &mut pm, "→", (centre - 8.0, r.1, 16.0, r.3), Align::Centre, &style);
                    }
                    None => kit::state_picture(ui, &mut pm, r, icon, lit, opacity, dpr),
                }
            }
            Draw::Switch { on, icon } => {
                kit::plate(&mut pm, r, if *on { Plate::On } else { Plate::Off }, look, &sky, dpr);
                kit::state_picture(ui, &mut pm, r, icon, if *on { Lit::On } else { Lit::Struck }, 1.0, dpr);
            }
            Draw::Button { label, danger } => kit::text_button(ui, &mut pm, r, label, if *danger { ButtonKind::Danger } else { ButtonKind::Ghost }, look, dpr),
            Draw::Gear => kit::icon_button(ui, &mut pm, r, Some("Sky-Dark-Icons"), "preferences-system-symbolic", look, dpr),
        }
    }
    Some(pm)
}
