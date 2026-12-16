//! The picture of a [`Scene`]: the window of `popmenu.py` (`.sky-menu`: the background at 90 %, a 1 px border, radius 8) and
//! its items with the kit's widgets. The list is painted on its own pixmap of the list's size, so a row scrolled half out is cut
//! at the list's edge.

use tiny_skia::{Pixmap, PixmapPaint, Transform};

use super::kit::scale::{BODY_PT, CAPTION_PT, ICON, RADIUS, TITLE_PT};
use super::kit::{self, Align, Look, R};
use super::scene::{Draw, HEIGHT, Hit, ICON_CONNECT, ICON_DISCONNECT, Item, Scene, Tone, WIDTH};
use crate::render::text::TextStyle;
use crate::wayland::surfaces::Ui;

/// The inside of a row (the same as the scene's): text starts and last controls end this far from the row's edge.
const INSET: f64 = 12.0;
/// The column the signal strength is written in, right-aligned, so the numbers of all rows line up.
const SIGNAL_COLUMN: f64 = 36.0;

fn tone(ui: &Ui, tone: Tone) -> [u8; 3] {
    match tone {
        Tone::Normal => ui.sky.foreground,
        Tone::Secondary => kit::secondary(&ui.sky),
        Tone::Muted => ui.sky.muted,
        Tone::Light => ui.sky.light,
        Tone::Danger => ui.sky.danger,
    }
}

/// A title over a caption in `r` (a row of `ROW2`): the pair is centred; the caption may be empty (the title is then centred).
fn two_lines(ui: &mut Ui, pm: &mut Pixmap, r: R, title: (&str, &TextStyle), caption: (&str, &TextStyle)) {
    if caption.0.is_empty() {
        kit::text(ui, pm, title.0, r, Align::Left, title.1);
        return;
    }
    kit::text(ui, pm, title.0, (r.0, r.1 + 6.0, r.2, 20.0), Align::Left, title.1);
    kit::text(ui, pm, caption.0, (r.0, r.1 + 26.0, r.2, 16.0), Align::Left, caption.1);
}

fn item(ui: &mut Ui, pm: &mut Pixmap, it: &Item, hovered: bool, dpr: f64) {
    let r = it.rect;
    let sky = ui.sky.clone();
    let look = Look { hover: hovered && it.hit.is_some(), ..Look::default() };
    match &it.draw {
        Draw::Tab { label, checked } => {
            if *checked {
                kit::fill(pm, r, RADIUS, sky.accent, 1.0, dpr);
            } else {
                kit::pad(pm, r, RADIUS, look, &sky, dpr);
            }
            let style = kit::style(ui, BODY_PT, if *checked { sky.foreground } else { kit::secondary(&sky) }, dpr);
            kit::text(ui, pm, label, r, Align::Centre, &style);
        }
        Draw::Gear => {
            kit::pad(pm, r, RADIUS, look, &sky, dpr);
            kit::icon(ui, pm, Some("Sky-Dark-Icons"), "preferences-system-symbolic", r, ICON as u32, dpr);
        }
        Draw::Label { text, tone: t, small } => {
            let style = kit::style(ui, if *small { CAPTION_PT } else { BODY_PT }, tone(ui, *t), dpr);
            kit::text(ui, pm, text, r, Align::Left, &style);
        }
        Draw::Head { title, caption, big } => {
            let title_style = kit::style(ui, if *big { TITLE_PT } else { BODY_PT }, sky.foreground, dpr);
            let caption_style = kit::style(ui, CAPTION_PT, kit::secondary(&sky), dpr);
            two_lines(ui, pm, r, (title, &title_style), (caption, &caption_style));
        }
        Draw::Switch { on, enabled } => kit::switch(ui, pm, r, *on, *enabled, dpr),
        Draw::Button { label, raised, icon, enabled, left } => {
            let look = Look { enabled: *enabled, ..look };
            let background = if *raised { sky.surface_raised } else { sky.background };
            if *raised {
                kit::control(pm, r, RADIUS, sky.surface_raised, look, &sky, dpr);
            } else {
                kit::pad(pm, r, RADIUS, look, &sky, dpr);
            }
            let faint = if *enabled { 1.0 } else { 0.35 };
            let size = |name: &str| if name == ICON_CONNECT { ICON as u32 } else { 18 };
            match *icon {
                // disconnect is the connect icon with a cross through its centre
                Some(ICON_DISCONNECT) => {
                    kit::icon_faded(ui, pm, Some("Sky-Dark-Icons"), ICON_CONNECT, r, ICON as u32, faint, dpr);
                    kit::cross(pm, r, 3.0, sky.danger, background, dpr);
                }
                Some(name) => kit::icon_faded(ui, pm, Some("Sky-Dark-Icons"), name, r, size(name), faint, dpr),
                None => {}
            }
            if !label.is_empty() {
                let colour = if !*enabled {
                    sky.muted
                } else if *raised {
                    sky.foreground
                } else if look.hover && matches!(it.hit, Some(Hit::BtForget(_))) {
                    // forgetting a device is the one destructive button of the menu
                    sky.danger
                } else {
                    sky.light
                };
                let style = kit::style(ui, BODY_PT, colour, dpr);
                if *left {
                    kit::text(ui, pm, label, (r.0 + INSET, r.1, r.2 - 2.0 * INSET, r.3), Align::Left, &style);
                } else {
                    kit::text(ui, pm, label, (r.0 + 8.0, r.1, r.2 - 16.0, r.3), Align::Centre, &style);
                }
            }
        }
        Draw::Net { name, caption, active, right, tone: t, lock } => {
            if *active {
                kit::chosen_row(pm, r, &sky, dpr);
            }
            kit::pad(pm, r, RADIUS, look, &sky, dpr);
            let mut right_edge = r.0 + r.2 - INSET;
            let mut style = kit::style(ui, CAPTION_PT, tone(ui, *t), dpr);
            style.tabular_figures = true;
            let width = kit::text(ui, pm, right, (right_edge - 140.0, r.1, 140.0, r.3), Align::Right, &style);
            right_edge -= width.max(SIGNAL_COLUMN);
            if *lock {
                kit::lock(pm, (right_edge - 8.0 - 5.0, r.1 + r.3 / 2.0), kit::secondary(&sky), dpr);
                right_edge -= 8.0 + 10.0;
            }
            let rect = (r.0 + INSET, r.1, (right_edge - 12.0 - r.0 - INSET).max(0.0), r.3);
            let title_style = kit::style(ui, TITLE_PT, if *active { sky.foreground } else { sky.text }, dpr);
            let caption_style = kit::style(ui, CAPTION_PT, sky.light, dpr);
            two_lines(ui, pm, rect, (name, &title_style), (caption, &caption_style));
        }
        Draw::Device { icon, name, state, tone: t, reserve } => {
            kit::pad(pm, r, RADIUS, look, &sky, dpr);
            // BlueZ names the full-colour icon; the menu shows the symbolic one when the theme has it
            let symbolic = format!("{icon}-symbolic");
            let theme = Some("Sky-Dark-Icons");
            let found = [symbolic.as_str(), icon.as_str(), "bluetooth-symbolic"].into_iter().find(|n| ui.icon_from(theme, n, ICON as u32, dpr).is_some());
            if let Some(found) = found {
                kit::icon(ui, pm, theme, found, (r.0 + INSET, r.1, ICON, r.3), ICON as u32, dpr);
            }
            let x = r.0 + INSET + ICON + INSET;
            let rect = (x, r.1, (r.0 + r.2 - INSET - reserve - x).max(0.0), r.3);
            let title_style = kit::style(ui, TITLE_PT, sky.text, dpr);
            let state_style = kit::style(ui, CAPTION_PT, tone(ui, *t), dpr);
            two_lines(ui, pm, rect, (name, &title_style), (state, &state_style));
        }
        Draw::Entry { shown, placeholder, caret } => {
            kit::boxed(pm, r, RADIUS, sky.surface, 1.0, sky.light, dpr);
            let inner: R = (r.0 + 10.0, r.1, r.2 - 20.0, r.3);
            if shown.is_empty() {
                let style = kit::style(ui, BODY_PT, kit::secondary(&sky), dpr);
                kit::text(ui, pm, placeholder, inner, Align::Left, &style);
            }
            let style = kit::style(ui, BODY_PT, sky.foreground, dpr);
            // the end of a long key stays in view: the text is shown from the character that keeps the caret inside
            let chars: Vec<char> = shown.chars().collect();
            let mut first = 0;
            while first < *caret && ui.shape(&chars[first..*caret].iter().collect::<String>(), &style).width > inner.2 - 2.0 {
                first += 1;
            }
            let visible: String = chars[first..].iter().collect();
            if !visible.is_empty() {
                kit::text(ui, pm, &visible, inner, Align::Left, &style);
            }
            let before: String = chars[first..(*caret).min(chars.len())].iter().collect();
            let x = inner.0 + ui.shape(&before, &style).width;
            kit::fill(pm, (x.min(inner.0 + inner.2), r.1 + 8.0, 1.0, r.3 - 16.0), 0.0, sky.light, 1.0, dpr);
        }
    }
}

/// The menu's picture at `dpr` (device size `WIDTH x HEIGHT` times `dpr`, rounded up).
pub fn render(ui: &mut Ui, scene: &Scene, hover: Option<&Hit>, dpr: f64) -> Option<Pixmap> {
    let mut pm = Pixmap::new((f64::from(WIDTH) * dpr).ceil() as u32, (f64::from(HEIGHT) * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm, (0.0, 0.0, f64::from(WIDTH), f64::from(HEIGHT)), 8.0, sky.background, 0.9, sky.border, dpr);
    for it in &scene.fixed {
        item(ui, &mut pm, it, it.hit.is_some() && it.hit.as_ref() == hover, dpr);
    }
    let list = scene.list;
    if list.2 > 0.0 && list.3 > 0.0 && !scene.rows.is_empty() {
        // the list's device origin is rounded once, and its rows are laid out from that origin
        let (ox, oy) = ((list.0 * dpr).round(), (list.1 * dpr).round());
        if let Some(mut view) = Pixmap::new((list.2 * dpr).ceil() as u32, (list.3 * dpr).floor().max(1.0) as u32) {
            for it in &scene.rows {
                let rect = (it.rect.0, it.rect.1 - scene.scroll, it.rect.2, it.rect.3);
                if rect.1 + rect.3 <= 0.0 || rect.1 >= list.3 {
                    continue;
                }
                let moved = Item { rect, draw: it.draw.clone(), hit: it.hit.clone() };
                item(ui, &mut view, &moved, it.hit.is_some() && it.hit.as_ref() == hover, dpr);
            }
            pm.draw_pixmap(ox as i32, oy as i32, view.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        if scene.max_scroll() > 0.0 {
            let bar = (list.3 * list.3 / scene.content).max(24.0);
            let y = list.1 + (list.3 - bar) * scene.scroll / scene.max_scroll();
            kit::fill(&mut pm, (list.0 + list.2 + 4.0, y, 3.0, bar), 1.5, sky.muted, 1.0, dpr);
        }
    }
    Some(pm)
}
