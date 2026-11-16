use tiny_skia::Pixmap;

use super::scene::{BASE_PT, HEIGHT, Scene};
use crate::wayland::kit::{self, Align};
use crate::wayland::surfaces::Ui;

pub fn render(ui: &mut Ui, scene: &Scene, hover: bool, focus: bool, dpr: f64) -> Option<Pixmap> {
    let mut pm = Pixmap::new((f64::from(scene.width) * dpr).ceil() as u32, (f64::from(HEIGHT) * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm, (0.0, 0.0, f64::from(scene.width), f64::from(HEIGHT)), 8.0, sky.background, 0.9, sky.border, dpr);
    let style = kit::style(ui, BASE_PT, sky.foreground, dpr);
    for (text, rect) in scene.lines.iter().zip(scene.rows) { kit::text(ui, &mut pm, text, rect, Align::Left, &style); }
    kit::boxed(&mut pm, scene.button, 8.0, sky.surface, 1.0, if hover || focus { sky.light } else { sky.border }, dpr);
    kit::text(ui, &mut pm, &scene.label, scene.button, Align::Centre, &style);
    Some(pm)
}
