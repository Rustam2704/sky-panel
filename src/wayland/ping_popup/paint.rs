use tiny_skia::Pixmap;

use super::scene::{BODY_PT, CAPTION_PT, DOT, Scene, VERDICT_PT, Values};
use crate::data::netq::Tone;
use crate::wayland::kit::scale::PAD;
use crate::wayland::kit::{self, Align, ButtonKind, Look};
use crate::wayland::surfaces::Ui;

pub fn render(ui: &mut Ui, scene: &Scene, hover: bool, focus: bool, dpr: f64) -> Option<Pixmap> {
    let mut pm = Pixmap::new((f64::from(scene.width) * dpr).ceil() as u32, (f64::from(scene.height) * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm, (0.0, 0.0, f64::from(scene.width), f64::from(scene.height)), 8.0, sky.background, 0.9, sky.border, dpr);
    let secondary = kit::secondary(&sky);
    let verdict = kit::style(ui, VERDICT_PT, sky.foreground, dpr);
    // the numbers of the table stand in columns whatever they say
    let mut number = kit::style(ui, BODY_PT, sky.foreground, dpr);
    number.tabular_figures = true;
    let name = kit::style(ui, BODY_PT, sky.foreground, dpr);
    let caption = kit::style(ui, CAPTION_PT, secondary, dpr);
    let dot = match scene.tone {
        Tone::Accent => sky.success,
        Tone::Warn => sky.warning,
        Tone::Crit => sky.danger,
        Tone::Dim => sky.muted,
    };
    let verdict_row = scene.verdict_rect;
    kit::disc(&mut pm, (PAD + DOT / 2.0, verdict_row.1 + verdict_row.3 / 2.0), DOT / 2.0, dot, dpr);
    kit::text(ui, &mut pm, &scene.verdict, verdict_row, Align::Left, &verdict);
    if let Some(headers) = &scene.table.headers {
        for (i, header) in headers.iter().enumerate() {
            let (right, width) = scene.column(i);
            kit::text(ui, &mut pm, header, (right - width, scene.header_y, width, 14.0), Align::Right, &caption);
        }
    }
    for (row, rect) in scene.table.rows.iter().zip(scene.label_rect) {
        kit::text(ui, &mut pm, &row.label, rect, Align::Left, &name);
        match &row.values {
            Values::Cells(cells) => for (i, cell) in cells.iter().enumerate() {
                if cell.is_empty() { continue; }
                let (right, width) = scene.column(i);
                kit::text(ui, &mut pm, cell, (right - width, rect.1, width, rect.3), Align::Right, &number);
            },
            Values::Note(note) => {
                let right = f64::from(scene.width) - PAD;
                kit::text(ui, &mut pm, note, (rect.0 + rect.2, rect.1, right - rect.0 - rect.2, rect.3), Align::Right, &caption);
            }
        }
    }
    // the line of the last speed test is always there (a dash before the first test), so the menu keeps its height
    kit::text(ui, &mut pm, if scene.speed.is_empty() { "—" } else { &scene.speed }, scene.speed_rect, Align::Left, &caption);
    kit::text_button(ui, &mut pm, scene.button, &scene.label, ButtonKind::Primary, Look { hover, focus, ..Look::default() }, dpr);
    Some(pm)
}
