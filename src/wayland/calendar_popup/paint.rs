//! `on_draw` / `draw_year` of the old window: the box, then the view's scene in its order.

use tiny_skia::Pixmap;

use super::{PANGO_ASCENT, PANGO_LINE_HEIGHT};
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

/// What the days face writes small: the names of the weekdays (row under the title) and the week numbers (the first column).
/// Both are captions in the secondary tone. Told apart from the days by where the view puts them (`View::scene`).
fn is_caption(grid: &Grid, days: bool, rect: calendar::R, colour: Colour) -> bool {
    let (pad, ch) = (grid.pad as f64, grid.ch as f64);
    days && match colour {
        Colour::Muted => rect.1 == pad + ch,
        Colour::Dim => grid.wcol > 0 && rect.0 == pad && rect.2 == grid.wcol as f64,
        _ => false,
    }
}

/// The arrow glyphs of the month switch: the symbolic icons of the theme, like the other menus' icon buttons.
const ICONS: Option<&str> = Some("Sky-Dark-Icons");

fn arrow_icon(step: i64) -> &'static str { if step < 0 { "go-previous-symbolic" } else { "go-next-symbolic" } }

/// `days`: the days face (the weekday names and the week numbers are captions there).
pub fn render(ui: &mut Ui, size: (i32, i32), grid: &Grid, days: bool, scene: &[Paint], dpr: f64) -> Option<Pixmap> {
    let (w, h) = (f64::from(size.0), f64::from(size.1));
    let mut pm = Pixmap::new((w * dpr).ceil() as u32, (h * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    // the menus' common background (the old calendar window filled it in full)
    kit::boxed(&mut pm, (0.0, 0.0, w, h), 8.0, sky.background, 0.9, sky.border, dpr);
    for (i, item) in scene.iter().enumerate() {
        match item {
            // the chosen day (today, the chosen era): the accent tint of a chosen row, no outline, the text in the light colour
            Paint::Plate { rect, colour: Colour::Light, alpha } if *alpha >= 1.0 => {
                kit::fill(&mut pm, *rect, calendar::RADIUS, sky.accent, kit::scale::CHOSEN_ALPHA, dpr);
            }
            Paint::Arrow { rect, step, hot } => {
                kit::icon_button(ui, &mut pm, *rect, ICONS, arrow_icon(*step), kit::Look { hover: *hot, ..kit::Look::default() }, dpr);
            }
            Paint::Plate { rect, colour, alpha } => kit::fill(&mut pm, *rect, calendar::RADIUS, rgb(&sky, *colour), *alpha, dpr),
            Paint::Text { rect, text, colour, bold, align } => {
                let align = match align { calendar::Align::Center => Align::Centre, calendar::Align::Left => Align::Left };
                if is_caption(grid, days, *rect, *colour) {
                    // weekday names are read next to the days; week numbers stay quieter than both
                    let tone = kit::secondary(&sky);
                    let style = kit::style(ui, CAPTION_PT, tone, dpr);
                    kit::text(ui, &mut pm, text, *rect, align, &style);
                    continue;
                }
                let on_chosen = *colour == Colour::Background && matches!(i.checked_sub(1).map(|j| &scene[j]), Some(Paint::Plate { colour: Colour::Light, .. }));
                // the days of the neighbouring months: muted (about 3:1), where `dim` all but vanished
                let colour = match colour {
                    _ if on_chosen => sky.light,
                    Colour::Muted => kit::secondary(&sky),
                    Colour::Dim => sky.muted,
                    other => rgb(&sky, *other),
                };
                let mut style = kit::style(ui, calendar::FONT_PT, colour, dpr);
                style.bold = *bold;
                self::text(ui, &mut pm, text, *rect, align, &style);
            }
            Paint::Caret { rect } => kit::fill(&mut pm, *rect, 0.0, sky.light, 1.0, dpr),
        }
    }
    Some(pm)
}
