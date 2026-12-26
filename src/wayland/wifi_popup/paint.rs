//! The picture of a [`Scene`]: the window of `popmenu.py` (`.sky-menu`: the background at 90 %, a 1 px border, radius 8) and
//! its items with the kit's widgets. The list is painted on its own pixmap of the list's size, so a row scrolled half out is cut
//! at the list's edge.

use tiny_skia::{Pixmap, PixmapPaint, Transform};

use super::kit::scale::{BODY_PT, CAPTION_PT, ICON, INSET, RADIUS, TITLE_PT, VALUE_PT};
use super::kit::{self, Align, ButtonKind, Lit, Look, Plate, R};
use super::scene::{Draw, Hit, Item, Scene, Side, TEXT, Tone, WIDTH};
use crate::render::menu_icons;
use crate::render::text::TextStyle;
use crate::wayland::surfaces::Ui;

/// The column a row's state (connecting, failed) is written in, right-aligned, so the locks of all rows line up.
const SIGNAL_COLUMN: f64 = 36.0;
/// A row cut by the list's edge (only when the list is scrolled to a part of a row) fades out over this much.
const FADE: f64 = 12.0;
/// The theme that has the menu's icons.
const ICONS: Option<&str> = Some("Sky-Dark-Icons");

fn tone(ui: &Ui, tone: Tone) -> [u8; 3] {
    match tone {
        Tone::Normal => ui.sky.foreground,
        Tone::Secondary => kit::secondary(&ui.sky),
        Tone::Muted => ui.sky.muted,
        Tone::Light => ui.sky.light,
        Tone::Danger => ui.sky.danger,
    }
}

/// A title over a caption, and a third line under them, in `r` (a row of `ROW2`, or `ROW3` with a third line): the lines are
/// centred as a block; the caption may be empty (the title is then centred).
fn lines(ui: &mut Ui, pm: &mut Pixmap, r: R, title: (&str, &TextStyle), caption: (&str, &TextStyle), third: Option<(&str, &TextStyle)>) {
    if caption.0.is_empty() {
        kit::text(ui, pm, title.0, r, Align::Left, title.1);
        return;
    }
    kit::text(ui, pm, title.0, (r.0, r.1 + 6.0, r.2, 20.0), Align::Left, title.1);
    kit::text(ui, pm, caption.0, (r.0, r.1 + 26.0, r.2, 16.0), Align::Left, caption.1);
    if let Some((text, style)) = third.filter(|(text, _)| !text.is_empty()) {
        kit::text(ui, pm, text, (r.0, r.1 + 42.0, r.2, 16.0), Align::Left, style);
    }
}

/// The first character of a long line that is seen: the end of the line stays in view, so it is the first one from which the text up
/// to the caret fits `room`. `width(from)` shapes the text from `from` to the caret; it only shrinks as `from` grows, so half of
/// what is left is ruled out by each shaping.
fn first_seen(caret: usize, room: f64, mut width: impl FnMut(usize) -> f64) -> usize {
    let (mut low, mut high) = (0, caret);
    let mut at = 0;
    while low < high {
        if width(at) > room { low = at + 1 } else { high = at }
        at = (low + high) / 2;
    }
    low
}

fn item(ui: &mut Ui, pm: &mut Pixmap, it: &Item, hovered: bool, dpr: f64) {
    let r = it.rect;
    let sky = ui.sky.clone();
    let look = Look { hover: hovered && it.hit.is_some(), ..Look::default() };
    match &it.draw {
        Draw::Page { label, checked } => {
            let style = kit::style(ui, BODY_PT, if *checked { sky.foreground } else { kit::secondary(&sky) }, dpr);
            kit::pad(pm, r, RADIUS, look, &sky, dpr);
            kit::text(ui, pm, label, r, Align::Centre, &style);
            if *checked {
                kit::fill(pm, (r.0 + INSET, r.1 + r.3 - 5.0, r.2 - 2.0 * INSET, 2.0), 1.0, sky.light, 1.0, dpr);
            }
        }
        Draw::Tab { label, checked, align } => {
            // no fill: the chosen one is foreground text with a 2 px light line under it, the others are secondary text; the
            // hover pad hugs the text, INSET on each side, so the text stands in its middle (owner 17.12), as the ghost buttons' pads do
            let style = kit::style(ui, BODY_PT, if *checked { sky.foreground } else { kit::secondary(&sky) }, dpr);
            let width = ui.shape(label, &style).width.min(r.2);
            let x = match align { Side::Centre => r.0 + (r.2 - width) / 2.0, Side::Right => r.0 + r.2 - width };
            kit::pad(pm, (x - INSET, r.1, width + 2.0 * INSET, r.3), RADIUS, look, &sky, dpr);
            kit::text(ui, pm, label, (x, r.1, width, r.3), Align::Left, &style);
            if *checked {
                kit::fill(pm, (x, r.1 + r.3 - 5.0, width, 2.0), 1.0, sky.light, 1.0, dpr);
            }
        }
        Draw::IconButton { icon, enabled } => kit::icon_button(ui, pm, r, ICONS, icon, Look { enabled: *enabled, ..look }, dpr),
        Draw::Label { text, tone: t, small } => {
            let style = kit::style(ui, if *small { CAPTION_PT } else { BODY_PT }, tone(ui, *t), dpr);
            kit::text(ui, pm, text, r, Align::Left, &style);
        }
        Draw::Warning { text, word } => {
            let plain = kit::style(ui, CAPTION_PT, tone(ui, Tone::Secondary), dpr);
            let red = kit::style(ui, CAPTION_PT, tone(ui, Tone::Danger), dpr);
            let mut x = r.0;
            for (part, style) in marked(text, word).into_iter().zip([&plain, &red, &plain]) {
                if !part.is_empty() {
                    x += kit::text(ui, pm, part, (x, r.1, (r.0 + r.2 - x).max(0.0), r.3), Align::Left, style);
                }
            }
        }
        Draw::Switch { on, enabled } => kit::switch(ui, pm, r, *on, *enabled, dpr),
        Draw::Button { label, kind, enabled, align } => {
            let look = Look { enabled: *enabled, ..look };
            // a ghost button on a column's edge is as wide as its text: the pad lights only what it is, the text on the column
            let wide = kit::text_button_width(ui, label).min(r.2);
            let r = match align {
                Side::Right if *kind == ButtonKind::Ghost => (r.0 + r.2 - wide, r.1, wide, r.3),
                _ => r,
            };
            kit::text_button(ui, pm, r, label, *kind, look, dpr);
        }
        Draw::Code { caption, value } => {
            let caption_style = kit::style(ui, CAPTION_PT, kit::secondary(&sky), dpr);
            let value_style = kit::style(ui, VALUE_PT, sky.foreground, dpr);
            kit::text(ui, pm, caption, (r.0, r.1, r.2, 16.0), Align::Left, &caption_style);
            kit::text(ui, pm, value, (r.0, r.1 + 16.0, r.2, 24.0), Align::Left, &value_style);
        }
        Draw::State { icon, on, enabled } => {
            kit::plate(pm, r, if *on { Plate::On } else { Plate::Off }, Look { enabled: *enabled, ..look }, &sky, dpr);
            kit::state_picture(ui, pm, r, icon, if *on { Lit::On } else { Lit::Dim }, if *enabled { 1.0 } else { 0.5 }, dpr);
        }
        Draw::Net { name, caption, caption_tone, third, chosen, right, tone: t, lock, reserve, top, bars } => {
            if *chosen {
                kit::chosen_row(pm, r, &sky, dpr);
            }
            kit::pad(pm, r, RADIUS, look, &sky, dpr);
            // the plate reaches INSET out of the text column on both sides
            let mut right_edge = r.0 + r.2 - INSET - reserve;
            if !right.is_empty() {
                let mut style = kit::style(ui, CAPTION_PT, tone(ui, *t), dpr);
                style.tabular_figures = true;
                let width = kit::text(ui, pm, right, (right_edge - 140.0, r.1, 140.0, *top), Align::Right, &style);
                right_edge -= width.max(SIGNAL_COLUMN);
            }
            if *lock {
                kit::lock(pm, (right_edge - 8.0 - 5.0, r.1 + top / 2.0), kit::secondary(&sky), dpr);
                right_edge -= 8.0 + 10.0;
            }
            // the signal in the icon column, lit in the accent for the network in use; the name after it, on the page's text column
            let lit = if *chosen { sky.light } else { sky.foreground };
            let side = (ICON * dpr).round() as u32;
            if let Some(glyph) = menu_icons::wifi_signal(*bars, lit, &kit::menu_palette(&sky), side) {
                let (x, y) = ((r.0 + INSET) * dpr, (r.1 + (top - ICON) / 2.0) * dpr);
                pm.draw_pixmap(x.round() as i32, y.round() as i32, glyph.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            }
            let x = r.0 + INSET + TEXT;
            let rect = (x, r.1, (right_edge - 12.0 - x).max(0.0), *top);
            let title_style = kit::style(ui, TITLE_PT, sky.foreground, dpr);
            let caption_style = kit::style(ui, CAPTION_PT, tone(ui, *caption_tone), dpr);
            let third_style = kit::style(ui, CAPTION_PT, kit::secondary(&sky), dpr);
            lines(ui, pm, rect, (name, &title_style), (caption, &caption_style), Some((third, &third_style)));
        }
        Draw::Device { icon, name, state, tone: t, connected, reserve } => {
            if *connected {
                kit::chosen_row(pm, r, &sky, dpr);
            }
            kit::pad(pm, r, RADIUS, look, &sky, dpr);
            // BlueZ names the full-colour icon; the menu shows the symbolic one when the theme has it
            let symbolic = format!("{icon}-symbolic");
            let found = [symbolic.as_str(), icon.as_str(), "bluetooth-symbolic"].into_iter().find(|n| ui.icon_from(ICONS, n, ICON as u32, dpr).is_some());
            if let Some(found) = found {
                kit::icon(ui, pm, ICONS, found, (r.0 + INSET, r.1, ICON, r.3), ICON as u32, dpr);
            }
            // the text of a row stands PAD + 28 from the menu's left edge, after the icon column
            let x = r.0 + INSET + TEXT;
            let rect = (x, r.1, (r.0 + r.2 - INSET - reserve - x).max(0.0), r.3);
            let title_style = kit::style(ui, TITLE_PT, sky.foreground, dpr);
            let state_style = kit::style(ui, CAPTION_PT, tone(ui, *t), dpr);
            lines(ui, pm, rect, (name, &title_style), (state, &state_style), None);
        }
        Draw::Entry { shown, placeholder, caret } => {
            kit::boxed(pm, r, RADIUS, sky.surface, 1.0, sky.light, dpr);
            let inner: R = (r.0 + 10.0, r.1, r.2 - 20.0, r.3);
            if shown.is_empty() {
                let style = kit::style(ui, BODY_PT, kit::secondary(&sky), dpr);
                kit::text(ui, pm, placeholder, inner, Align::Left, &style);
            }
            let style = kit::style(ui, BODY_PT, sky.foreground, dpr);
            let chars: Vec<char> = shown.chars().collect();
            let caret = (*caret).min(chars.len());
            let first = first_seen(caret, inner.2 - 2.0, |from| ui.shape(&chars[from..caret].iter().collect::<String>(), &style).width);
            let visible: String = chars[first..].iter().collect();
            if !visible.is_empty() {
                kit::text(ui, pm, &visible, inner, Align::Left, &style);
            }
            let before: String = chars[first..caret].iter().collect();
            let x = inner.0 + ui.shape(&before, &style).width;
            kit::fill(pm, (x.min(inner.0 + inner.2), r.1 + 8.0, 1.0, r.3 - 16.0), 0.0, sky.light, 1.0, dpr);
        }
    }
}

/// The list's picture fades to nothing over [`FADE`] at an edge that has more rows behind it (premultiplied pixels: every
/// channel is scaled).
fn fade(view: &mut Pixmap, top: bool, bottom: bool, dpr: f64) {
    let (width, height) = (view.width() as usize, view.height() as usize);
    let band = ((FADE * dpr).round() as usize).min(height / 2);
    let stride = width * 4;
    let data = view.data_mut();
    for line in 0..band {
        let keep = (line as f32 + 0.5) / band as f32;
        let mut scale = |y: usize| data[y * stride..(y + 1) * stride].iter_mut().for_each(|c| *c = (f32::from(*c) * keep).round() as u8);
        if top {
            scale(line);
        }
        if bottom {
            scale(height - 1 - line);
        }
    }
}

/// The menu's picture at `dpr` (device size `WIDTH x scene.height` times `dpr`, rounded up).
/// A line in three parts: before its marked `word`, the word, after it. A line without the word is one part.
pub(super) fn marked<'a>(text: &'a str, word: &str) -> [&'a str; 3] {
    match text.find(word).filter(|_| !word.is_empty()) {
        Some(at) => [&text[..at], &text[at..at + word.len()], &text[at + word.len()..]],
        None => [text, "", ""],
    }
}

/// `bar_hot`: the slider of the list's bar is under the pointer.
pub fn render(ui: &mut Ui, scene: &Scene, hover: Option<&Hit>, bar_look: (&super::super::scrollbar::Shown, bool, bool), now: std::time::Instant, dpr: f64) -> Option<Pixmap> {
    let height = f64::from(scene.height);
    let mut pm = Pixmap::new((f64::from(WIDTH) * dpr).ceil() as u32, (height * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm, (0.0, 0.0, f64::from(WIDTH), height), 8.0, sky.background, 0.9, sky.border, dpr);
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
            let (top, bottom) = scene.cuts();
            fade(&mut view, top, bottom, dpr);
            pm.draw_pixmap(ox as i32, oy as i32, view.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        if let Some(bar) = scene.bar(scene.scroll) {
            bar_look.0.paint(&mut pm, &bar, bar_look.1, bar_look.2, now, dpr);
        }
    }
    Some(pm)
}

#[cfg(test)]
mod tests {
    use super::first_seen;

    #[test]
    fn the_seen_part_of_the_longest_key_takes_a_few_shapings() {
        for caret in 0..=64_usize {
            for room in [0.0, 6.0, 95.0, 100.0, 1000.0] {
                let mut shaped = 0;
                let first = first_seen(caret, room, |from| { shaped += 1; (caret - from) as f64 * 10.0 });
                let one_by_one = (0..=caret).find(|from| (caret - from) as f64 * 10.0 <= room).unwrap();
                assert_eq!(first, one_by_one, "caret {caret}, room {room}");
                assert!(shaped <= 8, "{shaped} shapings");
                assert!(shaped <= 1 || caret as f64 * 10.0 > room, "a line that fits is shaped once");
            }
        }
    }
}
