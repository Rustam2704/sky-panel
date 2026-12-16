use tiny_skia::Pixmap;

use super::scene::{BODY_PT, CAPTION_PT, DOT, Scene, VERDICT_PT};
use crate::data::netq::Tone;
use crate::wayland::kit::scale::{PAD, RADIUS};
use crate::wayland::kit::{self, Align, Look};
use crate::wayland::surfaces::Ui;

pub fn render(ui: &mut Ui, scene: &Scene, hover: bool, focus: bool, dpr: f64) -> Option<Pixmap> {
    let mut pm = Pixmap::new((f64::from(scene.width) * dpr).ceil() as u32, (f64::from(scene.height) * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm, (0.0, 0.0, f64::from(scene.width), f64::from(scene.height)), 8.0, sky.background, 0.9, sky.border, dpr);
    let secondary = kit::secondary(&sky);
    let verdict = kit::style(ui, VERDICT_PT, sky.foreground, dpr);
    // the numbers of the two measured lines stand in columns whatever they say
    let mut measured = kit::style(ui, BODY_PT, secondary, dpr);
    measured.tabular_figures = true;
    let caption = kit::style(ui, CAPTION_PT, secondary, dpr);
    let dot = match scene.tone {
        Tone::Accent => sky.success,
        Tone::Warn => sky.warning,
        Tone::Crit => sky.danger,
        Tone::Dim => sky.muted,
    };
    let verdict_row = scene.rows[0];
    kit::disc(&mut pm, (PAD + DOT / 2.0, verdict_row.1 + verdict_row.3 / 2.0), DOT / 2.0, dot, dpr);
    for (i, (text, rect)) in scene.lines.iter().zip(scene.rows).enumerate() {
        let style = match i { 0 => &verdict, 3 => &caption, _ => &measured };
        kit::text(ui, &mut pm, text, rect, Align::Left, style);
    }
    kit::control(&mut pm, scene.button, RADIUS, sky.surface, Look { hover, focus, ..Look::default() }, &sky, dpr);
    let label = kit::style(ui, BODY_PT, sky.foreground, dpr);
    kit::text(ui, &mut pm, &scene.label, scene.button, Align::Centre, &label);
    Some(pm)
}
