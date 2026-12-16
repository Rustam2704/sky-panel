//! `on_draw` / `draw_year` of the old window: the box, then the view's scene in its order, shifted by the margin.

use tiny_skia::Pixmap;

use super::{MARGIN, PANGO_ASCENT, PANGO_LINE_HEIGHT};
use crate::data::calendar::{self, Colour, Grid, Paint};
use crate::render::text::{Raster, TextStyle};
use crate::wayland::kit::scale::CAPTION_PT;
use crate::wayland::kit::{self, Align, R};
use crate::wayland::surfaces::{Sky, Ui};

fn rgb(sky: &Sky, colour: Colour) -> [u8; 3] {
    match colour {
        Colour::Light => sky.light,
        Colour::Foreground => sky.foreground,
        Colour::Background => sky.background,
        Colour::Muted => sky.muted,
        Colour::Dim => sky.dim,
    }
}

fn shift(r: calendar::R) -> R { (r.0 + MARGIN, r.1 + MARGIN, r.2, r.3) }

/// One line in `r` the way the old window drew it: Pango's 23 px line box centred in the rect (`y + (h - 23) / 2`), the
/// baseline 17 px below the box's top; horizontally as `kit::text`. The engine's `draw` puts the baseline at `y +
/// run.baseline` (rounded to a whole device pixel there), so `y` is the baseline less the run's ascent.
fn text(ui: &mut Ui, pm: &mut Pixmap, text: &str, r: R, align: Align, style: &TextStyle) {
    let shown = kit::fit(ui, text, style, r.2);
    let run = ui.shape(&shown, style);
    let x = match align {
        Align::Left => r.0,
        Align::Centre => r.0 + (r.2 - run.width) / 2.0,
        Align::Right => r.0 + r.2 - run.width,
    };
    let baseline = r.1 + (r.3 - PANGO_LINE_HEIGHT) / 2.0 + PANGO_ASCENT;
    ui.engine.draw(pm, &run, style, x.round(), baseline - run.baseline, Raster::Freetype);
}

/// What the days face writes small: the names of the weekdays (row under the title, in the muted colour) and the week
/// numbers (the first column, in the dim colour). Told apart from the days by where the view puts them (`View::scene`).
fn is_caption(grid: &Grid, days: bool, rect: calendar::R, colour: Colour) -> bool {
    let (pad, cw, ch) = (grid.pad as f64, grid.cw as f64, grid.ch as f64);
    days && match colour {
        Colour::Muted => rect.1 == pad + ch && rect.0 >= pad + cw,
        Colour::Dim => rect.0 == pad && rect.2 == cw,
        _ => false,
    }
}

/// `days`: the days face (the weekday names and the week numbers are captions there).
pub fn render(ui: &mut Ui, size: (i32, i32), grid: &Grid, days: bool, scene: &[Paint], dpr: f64) -> Option<Pixmap> {
    let (w, h) = (f64::from(size.0), f64::from(size.1));
    let mut pm = Pixmap::new((w * dpr).ceil() as u32, (h * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    // the menus' common background (the old calendar window filled it in full)
    kit::boxed(&mut pm, (0.0, 0.0, w, h), 8.0, sky.background, 0.9, sky.border, dpr);
    for (i, item) in scene.iter().enumerate() {
        match item {
            // the chosen day (today, the chosen era): a tint and an outline in the light colour, the text in it too
            Paint::Plate { rect, colour: Colour::Light, alpha } if *alpha >= 1.0 => {
                let r = shift(*rect);
                kit::boxed(&mut pm, r, calendar::RADIUS, sky.background, 1.0, sky.light, dpr);
                kit::fill(&mut pm, r, calendar::RADIUS, sky.accent, kit::scale::CHOSEN_ALPHA, dpr);
            }
            Paint::Plate { rect, colour, alpha } => kit::fill(&mut pm, shift(*rect), calendar::RADIUS, rgb(&sky, *colour), *alpha, dpr),
            Paint::Text { rect, text, colour, bold, align } => {
                let align = match align { calendar::Align::Center => Align::Centre, calendar::Align::Left => Align::Left };
                if is_caption(grid, days, *rect, *colour) {
                    // weekday names are read next to the days; week numbers stay quieter than both
                    let tone = if *colour == Colour::Muted { kit::secondary(&sky) } else { sky.muted };
                    let style = kit::style(ui, CAPTION_PT, tone, dpr);
                    kit::text(ui, &mut pm, text, shift(*rect), align, &style);
                    continue;
                }
                let on_chosen = *colour == Colour::Background && matches!(i.checked_sub(1).map(|j| &scene[j]), Some(Paint::Plate { colour: Colour::Light, .. }));
                let colour = if on_chosen { sky.light } else if *colour == Colour::Muted { kit::secondary(&sky) } else { rgb(&sky, *colour) };
                let mut style = kit::style(ui, calendar::FONT_PT, colour, dpr);
                style.bold = *bold;
                self::text(ui, &mut pm, text, shift(*rect), align, &style);
            }
            Paint::Caret { rect } => kit::fill(&mut pm, shift(*rect), 0.0, sky.light, 1.0, dpr),
        }
    }
    Some(pm)
}
