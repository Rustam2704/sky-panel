//! `on_draw` / `draw_year` of the old window: the box, then the view's scene in its order, shifted by the margin.

use tiny_skia::Pixmap;

use super::{MARGIN, PANGO_ASCENT, PANGO_LINE_HEIGHT};
use crate::data::calendar::{self, Colour, Paint};
use crate::render::text::{Raster, TextStyle};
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

pub fn render(ui: &mut Ui, size: (i32, i32), scene: &[Paint], dpr: f64) -> Option<Pixmap> {
    let (w, h) = (f64::from(size.0), f64::from(size.1));
    let mut pm = Pixmap::new((w * dpr).ceil() as u32, (h * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    // opaque, unlike the other own menus' 0.9: the old calendar window filled its background in full
    kit::boxed(&mut pm, (0.0, 0.0, w, h), 8.0, sky.background, 1.0, sky.border, dpr);
    for item in scene {
        match item {
            Paint::Plate { rect, colour, alpha } => kit::fill(&mut pm, shift(*rect), calendar::RADIUS, rgb(&sky, *colour), *alpha, dpr),
            Paint::Text { rect, text, colour, bold, align } => {
                let mut style = kit::style(ui, calendar::FONT_PT, rgb(&sky, *colour), dpr);
                style.bold = *bold;
                let align = match align { calendar::Align::Center => Align::Centre, calendar::Align::Left => Align::Left };
                self::text(ui, &mut pm, text, shift(*rect), align, &style);
            }
            Paint::Caret { rect } => kit::fill(&mut pm, shift(*rect), 0.0, sky.light, 1.0, dpr),
        }
    }
    Some(pm)
}
