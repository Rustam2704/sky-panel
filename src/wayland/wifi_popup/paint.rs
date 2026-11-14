//! The picture of a [`Scene`]: the window of `popmenu.py` (`.sky-menu`: the background at 90 %, a 1 px border, radius 8) and
//! its items with the kit's widgets. The list is painted on its own pixmap of the list's size, so a row scrolled half out is cut
//! at the list's edge.

use tiny_skia::{Pixmap, PixmapPaint, Transform};

use super::kit::{self, Align, R};
use super::scene::{Draw, HEIGHT, Hit, ICON_CONNECT, ICON_DISCONNECT, Item, Scene, Tone, WIDTH};
use crate::wayland::surfaces::Ui;

const PT: f64 = 10.0;
const SMALL_PT: f64 = 9.0;

fn tone(ui: &Ui, tone: Tone) -> [u8; 3] {
    match tone {
        Tone::Normal => ui.sky.foreground,
        Tone::Muted => ui.sky.muted,
        Tone::Light => ui.sky.light,
        Tone::Danger => ui.sky.danger,
    }
}

fn item(ui: &mut Ui, pm: &mut Pixmap, it: &Item, hovered: bool, dpr: f64) {
    let r = it.rect;
    let sky = ui.sky.clone();
    let edge = if hovered && it.hit.is_some() { sky.light } else { sky.border };
    match &it.draw {
        Draw::Tab { label, checked } => {
            if *checked {
                kit::fill(pm, r, 8.0, sky.accent, 1.0, dpr);
            } else {
                kit::boxed(pm, r, 8.0, sky.surface, 1.0, edge, dpr);
            }
            let style = kit::style(ui, PT, if *checked { sky.background } else { sky.foreground }, dpr);
            kit::text(ui, pm, label, r, Align::Centre, &style);
        }
        Draw::Gear => {
            kit::boxed(pm, r, 6.0, sky.surface, 1.0, edge, dpr);
            kit::icon(ui, pm, Some("Sky-Dark-Icons"), "preferences-system-symbolic", r, 22, dpr);
        }
        Draw::Label { text, tone: t, small } => {
            let style = kit::style(ui, if *small { SMALL_PT } else { PT }, tone(ui, *t), dpr);
            kit::text(ui, pm, text, r, Align::Left, &style);
        }
        Draw::Switch { on, enabled } => kit::switch(ui, pm, r, *on, *enabled, dpr),
        Draw::Button { label, raised, icon, enabled } => {
            let background = if *raised { sky.surface_raised } else { sky.surface };
            kit::boxed(pm, r, 8.0, background, 1.0, edge, dpr);
            let faint = if *enabled { 1.0 } else { 0.35 };
            match *icon {
                // disconnect is the connect icon with a cross through its centre
                Some(ICON_DISCONNECT) => {
                    kit::icon_faded(ui, pm, Some("Sky-Dark-Icons"), ICON_CONNECT, r, 22, faint, dpr);
                    kit::cross(pm, r, 3.5, sky.danger, background, dpr);
                }
                Some(name) => kit::icon_faded(ui, pm, Some("Sky-Dark-Icons"), name, r, if name == ICON_CONNECT { 22 } else if name == "view-refresh-symbolic" { 16 } else { 18 }, faint, dpr),
                None => {}
            }
            if !label.is_empty() {
                let style = kit::style(ui, PT, if *enabled { sky.foreground } else { sky.muted }, dpr);
                kit::text(ui, pm, label, (r.0 + 12.0, r.1, r.2 - 24.0, r.3), Align::Centre, &style);
            }
        }
        Draw::Net { name, active, right, tone: t, lock } => {
            kit::boxed(pm, r, 8.0, sky.surface, 1.0, edge, dpr);
            let mut right_edge = r.0 + r.2 - 12.0;
            if *lock {
                kit::lock(pm, (right_edge - 5.0, r.1 + r.3 / 2.0), sky.muted, dpr);
                right_edge -= 10.0 + 8.0;
            }
            let style = kit::style(ui, PT, tone(ui, *t), dpr);
            let width = kit::text(ui, pm, right, (r.0 + r.2 / 2.0, r.1, right_edge - r.0 - r.2 / 2.0, r.3), Align::Right, &style);
            right_edge -= width + 12.0;
            let mut left = r.0 + 12.0;
            if *active {
                kit::disc(pm, (left + 4.0, r.1 + r.3 / 2.0), 4.0, sky.light, dpr);
                left += 8.0 + 8.0;
            }
            let style = kit::style(ui, PT, sky.foreground, dpr);
            kit::text(ui, pm, name, (left, r.1, (right_edge - left).max(0.0), r.3), Align::Left, &style);
        }
        Draw::Icon { name } => {
            // BlueZ names the full-colour icon; the menu shows the symbolic one when the theme has it
            let symbolic = format!("{name}-symbolic");
            let theme = Some("Sky-Dark-Icons");
            let found = [symbolic.as_str(), name.as_str(), "bluetooth-symbolic"].into_iter().find(|n| ui.icon_from(theme, n, 16, dpr).is_some());
            if let Some(found) = found {
                // the icon stands at the left edge of its rectangle; the rest of the rectangle is the gap to the text (and takes clicks)
                kit::icon(ui, pm, theme, found, (r.0, r.1, 16.0, r.3), 16, dpr);
            }
        }
        Draw::Entry { shown, placeholder, caret } => {
            kit::boxed(pm, r, 6.0, sky.surface, 1.0, sky.light, dpr);
            let inner: R = (r.0 + 10.0, r.1, r.2 - 20.0, r.3);
            if shown.is_empty() {
                let style = kit::style(ui, PT, sky.muted, dpr);
                kit::text(ui, pm, placeholder, inner, Align::Left, &style);
            }
            let style = kit::style(ui, PT, sky.foreground, dpr);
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
            kit::fill(pm, (x.min(inner.0 + inner.2), r.1 + 9.0, 1.0, r.3 - 18.0), 0.0, sky.light, 1.0, dpr);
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
