use std::collections::BTreeMap;

use tiny_skia::Pixmap;

use super::scene::{Hit, ROW_PT, Scene};
use crate::render::text::TextStyle;
use crate::wayland::kit::scale::{CAPTION_PT, RADIUS};
use crate::wayland::kit::{self, Align, Look};
use crate::wayland::surfaces::Ui;

const THEME: Option<&str> = Some("Sky-Dark-Icons");
/// The face of the bar's badge.
const CODE_FAMILY: &str = "Diablo";
const CODE_PT: f64 = 12.0;
/// The Diablo letters carry their spacing on the right: half of it back, so that their ink stands in the middle of the frame.
const CODE_SHIFT: f64 = 1.4;
/// The row of the layout in force: its own colour this strong.
const CURRENT_ALPHA: f64 = 0.20;

pub struct State<'a> { pub current: usize, pub hover: Option<Hit>, pub focus: Option<Hit>, pub colours: &'a BTreeMap<String, [u8; 3]> }

pub fn code_style(ui: &Ui, rgb: [u8; 3], dpr: f64) -> TextStyle {
    let mut style = kit::style(ui, CODE_PT, rgb, dpr);
    // without the bar's face the codes are written in the menu's own
    if let Some(family) = ui.engine.families().into_iter().find(|f| f.eq_ignore_ascii_case(CODE_FAMILY)) { style.family = family; }
    style
}

pub fn render(ui: &mut Ui, scene: &Scene, caption: &str, state: &State<'_>, dpr: f64) -> Option<Pixmap> {
    let (w, h) = (f64::from(scene.width), f64::from(scene.height));
    let mut pm = Pixmap::new((w * dpr).ceil() as u32, (h * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm, (0.0, 0.0, w, h), 8.0, sky.background, 0.9, sky.border, dpr);
    let look = |hit: Hit| Look { hover: state.hover == Some(hit), focus: state.focus == Some(hit), ..Look::default() };
    let small = kit::style(ui, CAPTION_PT, kit::secondary(&sky), dpr);
    kit::text(ui, &mut pm, caption, scene.caption, Align::Left, &small);
    kit::icon_button(ui, &mut pm, scene.gear, THEME, "preferences-system-symbolic", look(Hit::Gear), dpr);
    let name = kit::style(ui, ROW_PT, sky.foreground, dpr);
    for (i, row) in scene.rows.iter().enumerate() {
        let colour = state.colours.get(&row.code).copied().unwrap_or_else(|| kit::secondary(&sky));
        if i == state.current { kit::tinted_row(&mut pm, row.rect, colour, CURRENT_ALPHA, colour, dpr); }
        kit::pad(&mut pm, row.rect, RADIUS, look(Hit::Layout(i)), &sky, dpr);
        kit::outline(&mut pm, row.badge, 4.0, colour, dpr);
        let letters = code_style(ui, colour, dpr);
        kit::text(ui, &mut pm, &row.code, (row.badge.0 + CODE_SHIFT, row.badge.1, row.badge.2, row.badge.3), Align::Centre, &letters);
        kit::text(ui, &mut pm, &row.name, row.label, Align::Left, &name);
    }
    Some(pm)
}
