//! The weather menu's picture: the sky with the weather of now, the strip of hours, the footer; and the page for the place.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use tiny_skia::{BlendMode, FillRule, FilterQuality, Paint, Pixmap, PixmapPaint, Transform};

use super::scene::{AREA, FADE, Hit, Scene, WIDTH};
use crate::data::weather_sky::{self, Kind, Now, Sky};
use crate::items::weather::Icon;
use crate::render::icons::rasterize_jpeg;
use crate::render::menu_icons::Glyph;
use crate::render::text::{Raster, TextEngine, TextStyle};
use crate::settings::SkyStyle;
use crate::wayland::kit::{self, Align, ButtonKind, Look, Plate, R, scale};
use crate::wayland::surfaces::{Ui, bold_font_file, light_font_file};
use crate::wayland::wifi_popup::Edit;

const ICON_THEME: Option<&str> = Some("Sky-Dark-Icons");
const WHITE: [u8; 3] = [255, 255, 255];
/// What the sky is darkened with where words stand on it.
const NIGHT: [f64; 3] = [6.0, 12.0, 22.0];
/// The radius of the sky's corners.
const AREA_RADIUS: f64 = 8.0;
/// From the sky's edge to its words.
const AREA_PAD: f64 = 16.0;
/// The width a remark is broken at: the right third of the sky keeps its sun, moon or lightning.
const REMARK_W: f64 = 286.0;
/// The families the large temperature is written in: the first one installed with a light and a bold file.
const NUMERALS: [&str; 2] = ["Open Sans", "Noto Sans"];

/// What the top of the menu says.
#[derive(Clone, Debug, PartialEq)]
pub enum Top { Now(Now), Message(String) }

/// The top as it is drawn: a change of any part of it is a new picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Area { pub style: SkyStyle, pub place: String, pub top: Top }

/// The pictures the menu keeps between paints.
#[derive(Default)]
pub struct Pictures {
    pub icons_dir: Option<PathBuf>,
    icons: HashMap<(String, u32), Option<Pixmap>>,
    /// the one sky that is shown, with its words
    area: Option<(Area, u32, Pixmap)>,
    /// the engine of the large temperature and its family; its own, so that no other file of the family is ever chosen
    numerals: Option<Option<(TextEngine, String)>>,
}

impl Pictures {
    /// The menu is closed: the sky is made again at the next opening.
    pub fn closed(&mut self) { self.area = None; }
}

/// What the pointer, the keyboard and the workers make of the controls now.
pub struct State<'a> {
    pub edit: &'a Edit, pub hover: Option<Hit>, pub pressed: Option<Hit>, pub focus: Option<Hit>, pub busy: bool,
    /// the scroll mark is held
    pub marking: bool,
}

fn square(name: &str, px: u32, dir: Option<&Path>) -> Option<Pixmap> {
    let icon = Icon::load(&dir?.join(name))?;
    let mut pm = Pixmap::new(px, px)?;
    let (x0, y0, x1, y1) = icon.ink;
    let (w, h) = (f64::from(x1 - x0), f64::from(y1 - y0));
    let factor = f64::from(px) / w.max(h);
    let tx = (f64::from(px) - w * factor) / 2.0 - f64::from(x0) * factor;
    let ty = (f64::from(px) - h * factor) / 2.0 - f64::from(y0) * factor;
    // the pictures have a transparent background: they go on the menu as they are, no square under them
    let paint = PixmapPaint { quality: FilterQuality::Bicubic, ..PixmapPaint::default() };
    pm.draw_pixmap(0, 0, icon.pixmap().as_ref(), &paint, Transform::from_row(factor as f32, 0.0, 0.0, factor as f32, tx as f32, ty as f32), None);
    Some(pm)
}

fn look(hit: Hit, selection: (Option<Hit>, Option<Hit>, Option<Hit>), enabled: bool) -> Look {
    let (hover, pressed, focus) = selection;
    Look { hover: hover == Some(hit), pressed: pressed == Some(hit), focus: focus == Some(hit), enabled }
}

/// The text inside a search field starts this far from its border; the placeholder a little further, so that the caret in front
/// of it does not sit on its first letter.
const FIELD_INSET: f64 = 10.0;
const HINT_OFFSET: f64 = 4.0;
/// Between a city's name and its region and country.
const CITY_GAP: f64 = 8.0;

fn location(ui: &mut Ui, pm: &mut Pixmap, page: &super::scene::LocationScene,
    edit: &Edit, selection: (Option<Hit>, Option<Hit>, Option<Hit>), busy: bool, dpr: f64) {
    let (hover, _, focus) = selection;
    let sky = ui.sky.clone();
    kit::icon_button(ui, pm, page.back, ICON_THEME, "go-previous-symbolic", look(Hit::Back, selection, true), dpr);
    let title = kit::style(ui, scale::TITLE_PT, sky.foreground, dpr);
    kit::text(ui, pm, &page.title_text, page.title, Align::Left, &title);
    let r = page.entry;
    let entry_look = Look { hover: hover == Some(Hit::Search), focus: focus.is_none() || focus == Some(Hit::Search), ..Look::default() };
    kit::control(pm, r, scale::RADIUS, sky.surface, entry_look, &sky, dpr);
    let inner: kit::R = (r.0 + FIELD_INSET, r.1, r.2 - 2.0 * FIELD_INSET, r.3);
    if edit.value.is_empty() {
        let style = kit::style(ui, scale::BODY_PT, kit::secondary(&sky), dpr);
        kit::text(ui, pm, &page.placeholder, (inner.0 + HINT_OFFSET, inner.1, inner.2 - HINT_OFFSET, inner.3), Align::Left, &style);
    }
    let style = kit::style(ui, scale::BODY_PT, sky.foreground, dpr);
    // Keep the part of a long query before the caret visible inside the entry.
    let chars: Vec<char> = edit.value.chars().collect();
    let caret = edit.cursor.min(chars.len());
    let mut first = 0;
    while first < caret && ui.shape(&chars[first..caret].iter().collect::<String>(), &style).width > inner.2 - 2.0 {
        first += 1;
    }
    let visible: String = chars[first..].iter().collect();
    if !visible.is_empty() { kit::text(ui, pm, &visible, inner, Align::Left, &style); }
    let before: String = chars[first..caret].iter().collect();
    let x = inner.0 + ui.shape(&before, &style).width;
    kit::fill(pm, (x.min(inner.0 + inner.2), r.1 + 9.0, 1.0, r.3 - 18.0), 0.0, sky.light, 1.0, dpr);

    kit::text_button(ui, pm, page.update, &page.update_text, ButtonKind::Filled, look(Hit::WifiUpdate, selection, !busy), dpr);
    for (i, (city, rect)) in page.rows.iter().enumerate() {
        if page.chosen == Some(i) { kit::chosen_row(pm, *rect, &sky, dpr); }
        kit::pad(pm, *rect, scale::RADIUS, look(Hit::City(i), selection, !busy), &sky, dpr);
        let label = city.label();
        // the city is the line's name; the region and the country after it are a caption
        let (name, rest) = label.split_once(',').map_or((label.as_str(), None), |(name, rest)| (name, Some(rest.trim())));
        let title = kit::style(ui, scale::TITLE_PT, if busy { sky.muted } else { sky.foreground }, dpr);
        let text_w = rect.0 + rect.2 - scale::INSET - scale::PAD;
        let used = kit::text(ui, pm, name, (scale::PAD, rect.1, text_w, rect.3), Align::Left, &title);
        if let Some(rest) = rest {
            let caption = kit::style(ui, scale::CAPTION_PT, if busy { sky.muted } else { kit::secondary(&sky) }, dpr);
            let x = scale::PAD + used + CITY_GAP;
            kit::text(ui, pm, rest, (x, rect.1, (scale::PAD + text_w - x).max(0.0), rect.3), Align::Left, &caption);
        }
    }
    let small = kit::style(ui, scale::CAPTION_PT, kit::secondary(&sky), dpr);
    if let Some(r) = page.message { kit::text(ui, pm, &page.message_text, r, Align::Left, &small); }
    if let Some(r) = page.status { kit::text(ui, pm, &page.status_text, r, Align::Left, &small); }
}

/// Fades both edges of a strip that is cut between two hours over [`FADE`] px (half an hour is never shown as it is).
fn fade(view: &mut Pixmap, dpr: f64) {
    let w = view.width() as usize;
    let span = ((FADE * dpr).round() as usize).clamp(1, (w / 2).max(1));
    for row in view.data_mut().chunks_exact_mut(w * 4) {
        for x in 0..span {
            let k = x as f32 / span as f32;
            for byte in row[x * 4..x * 4 + 4].iter_mut() { *byte = (f32::from(*byte) * k).round() as u8; }
            for byte in row[(w - 1 - x) * 4..(w - x) * 4].iter_mut() { *byte = (f32::from(*byte) * k).round() as u8; }
        }
    }
}

fn numerals() -> Option<(TextEngine, String)> {
    NUMERALS.iter().find_map(|family| {
        let (light, bold) = (light_font_file(family)?, bold_font_file(family)?);
        let engine = TextEngine::new(&[&light, &bold]).ok()?;
        let name = engine.families().into_iter().next()?;
        Some((engine, name))
    })
}

/// How much the sky is darkened under white words: as much as its brightest parts there need for a contrast of 4.5, and a trace.
fn shade_of(sky: &Pixmap) -> f64 {
    let w = sky.width() as usize;
    let mut levels = [0_u32; 256];
    for row in sky.data().chunks_exact(w * 4) {
        for px in row[..w * 6 / 10 * 4].as_chunks::<4>().0 {
            let level = (u32::from(px[0]) * 54 + u32::from(px[1]) * 183 + u32::from(px[2]) * 19) / 256;
            levels[level.min(255) as usize] += 1;
        }
    }
    let most = levels.iter().sum::<u32>() / 100 * 95;
    let mut seen = 0;
    let bright = levels.iter().position(|n| { seen += n; seen >= most }).unwrap_or(255) as f64 / 255.0;
    (1.0 - 0.46 / bright.max(0.01)).clamp(0.12, 0.70)
}

/// The sky itself: the painting, the shade the words need, round corners. A photograph is shaded from the left, softly; a drawing is
/// made of level bands with the sun, the moon and the clouds at its top, so it gets deeper downwards, to the remark, and they keep
/// their colours. A message dims the whole sky.
fn painted(style: SkyStyle, sky: Sky, whole: bool, dpr: f64) -> Option<Pixmap> {
    let (w, h) = ((AREA.2 * dpr).round() as u32, (AREA.3 * dpr).round() as u32);
    let mut pm = rasterize_jpeg(weather_sky::picture(style, sky), w, h)?;
    let shade = if whole { 0.6 } else { shade_of(&pm) };
    let soft = |at: usize, of: u32, from: f64, to: f64| {
        let t = ((at as f64 / f64::from(of) - from) / (to - from)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let strength = |x: usize, y: usize| match style {
        _ if whole => shade,
        SkyStyle::Epic => shade * (1.0 - soft(x, w, 0.45, 0.90)),
        SkyStyle::Flat => shade * soft(y, h, 0.15, 0.55),
    };
    let dark = if style == SkyStyle::Flat && !whole { [0.0; 3] } else { NIGHT };
    for (y, row) in pm.data_mut().chunks_exact_mut(w as usize * 4).enumerate() {
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let k = strength(x, y);
            for (channel, dark) in px.iter_mut().zip(dark) { *channel = (f64::from(*channel) * (1.0 - k) + dark * k).round() as u8; }
        }
    }
    let clear = Paint { blend_mode: BlendMode::Clear, anti_alias: true, ..Paint::default() };
    if let Some(outside) = kit::around((0.0, 0.0, AREA.2, AREA.3), AREA_RADIUS, dpr) {
        pm.fill_path(&outside, &clear, FillRule::EvenOdd, Transform::identity(), None);
    }
    Some(pm)
}

/// The alpha of `words` spread over `radius` px, as a black picture: their faint shadow.
fn shadow_of(words: &Pixmap, radius: usize) -> Option<Pixmap> {
    let (w, h) = (words.width() as usize, words.height() as usize);
    let mut alpha: Vec<u32> = words.data().as_chunks::<4>().0.iter().map(|px| u32::from(px[3])).collect();
    let window = 2 * radius as u32 + 1;
    let mut line = Vec::new();
    // two box passes along each axis are close to a soft round spread
    for (count, length, step, stride) in [(h, w, 1, w), (w, h, w, 1), (h, w, 1, w), (w, h, w, 1)] {
        for n in 0..count {
            line.clear();
            line.extend((0..length).map(|i| alpha[n * stride + i * step]));
            let mut sum: u32 = line.iter().take(radius).sum();
            for i in 0..length {
                sum += line.get(i + radius).copied().unwrap_or(0);
                if i > radius { sum -= line[i - radius - 1]; }
                alpha[n * stride + i * step] = sum / window;
            }
        }
    }
    let mut shadow = Pixmap::new(w as u32, h as u32)?;
    for (px, a) in shadow.data_mut().as_chunks_mut::<4>().0.iter_mut().zip(alpha) { px[3] = a.min(255) as u8; }
    Some(shadow)
}

/// The large temperature, thin on a photograph and bold on a drawing, with its left edge at `x` and its digits standing on `baseline`.
fn numeral(ui: &mut Ui, pm: &mut Pixmap, own: Option<&mut (TextEngine, String)>, text: &str, (x, baseline): (f64, f64), look: SkyStyle, dpr: f64) {
    let (px, bold) = match look { SkyStyle::Epic => (56.0_f32, false), SkyStyle::Flat => (50.0, true) };
    let style = TextStyle { size_px: px, bold, ..kit::style(ui, scale::VALUE_PT, WHITE, dpr) };
    let (engine, style) = match own {
        Some((engine, family)) => (engine, TextStyle { family: family.clone(), ..style }),
        None => (&mut ui.engine, style),
    };
    let run = engine.shape(text, &style);
    engine.draw(pm, &run, &style, x, (baseline - run.baseline).round(), Raster::Freetype);
}

/// The words of the top, in the area's own coordinates.
fn words(ui: &mut Ui, pm: &mut Pixmap, own: Option<&mut (TextEngine, String)>, area: &Area, dpr: f64) {
    let wide = AREA.2 - 2.0 * AREA_PAD;
    let white = |ui: &Ui, pt: f64, opacity: f64| TextStyle { opacity, ..kit::style(ui, pt, WHITE, dpr) };
    let line = |ui: &mut Ui, pm: &mut Pixmap, text: &str, y: f64, h: f64, style: &TextStyle| { kit::text(ui, pm, text, (AREA_PAD, y, wide, h), Align::Left, style); };
    match (&area.top, area.style) {
        (Top::Message(message), _) => {
            let (place, body) = (white(ui, scale::TITLE_PT, 1.0), white(ui, scale::BODY_PT, 0.9));
            line(ui, pm, &area.place, 14.0, 18.0, &place);
            line(ui, pm, message, (AREA.3 - 18.0) / 2.0, 18.0, &body);
        }
        (Top::Now(now), SkyStyle::Epic) => {
            let (place, condition, day) = (white(ui, scale::TITLE_PT, 1.0), white(ui, scale::TITLE_PT, 1.0), white(ui, scale::BODY_PT, 0.88));
            line(ui, pm, &area.place, 14.0, 18.0, &place);
            numeral(ui, pm, own, &now.temperature, (AREA_PAD - 2.0, 91.0), area.style, dpr);
            line(ui, pm, &now.condition, 111.0, 18.0, &condition);
            line(ui, pm, &now.day, 133.0, 18.0, &day);
        }
        (Top::Now(now), SkyStyle::Flat) => {
            let (place, body) = (white(ui, scale::CAPTION_PT, 0.9), white(ui, scale::BODY_PT, 1.0));
            line(ui, pm, &area.place, 14.0, 16.0, &place);
            numeral(ui, pm, own, &now.temperature, (AREA_PAD - 1.0, 81.0), area.style, dpr);
            for (i, text) in balanced(ui, &now.remark, &body).iter().enumerate() {
                line(ui, pm, text, 101.0 + 20.0 * i as f64, 18.0, &body);
            }
        }
    }
}

/// A remark in one line, or in two of nearly the same length: rather broken after a sentence or a comma than anywhere, and not
/// after a short word that belongs to the next one.
fn balanced(ui: &mut Ui, text: &str, style: &TextStyle) -> Vec<String> {
    if ui.shape(text, style).width <= REMARK_W { return vec![text.to_string()]; }
    let words: Vec<&str> = text.split_whitespace().collect();
    let halves = (1..words.len()).map(|n| [words[..n].join(" "), words[n..].join(" ")]);
    let cost = |ui: &mut Ui, pair: &[String; 2]| {
        let width = pair.iter().map(|l| ui.shape(l, style).width).fold(0.0, f64::max);
        let last = pair[0].split_whitespace().last().unwrap_or("");
        let place = if width > REMARK_W { 1000.0 } else if last.ends_with(['.', '?', '!', ':']) { -80.0 } else if last.ends_with(',') { -30.0 }
            else if last.chars().count() <= 3 { 80.0 } else { 0.0 };
        width + place
    };
    let mut best: Option<([String; 2], f64)> = None;
    for pair in halves {
        let cost = cost(ui, &pair);
        if best.as_ref().is_none_or(|b| cost < b.1) { best = Some((pair, cost)); }
    }
    best.map_or_else(|| vec![text.to_string()], |(pair, _)| pair.to_vec())
}

/// The top of the menu, made once for what it says.
fn area_picture(ui: &mut Ui, own: Option<&mut (TextEngine, String)>, area: &Area, dpr: f64) -> Option<Pixmap> {
    let (sky, whole) = match &area.top { Top::Now(now) => (now.sky, false), Top::Message(_) => (Sky::Day(Kind::Overcast), true) };
    let mut pm = painted(area.style, sky, whole, dpr)?;
    let mut layer = Pixmap::new(pm.width(), pm.height())?;
    let mut own = own;
    words(ui, &mut layer, own.as_deref_mut(), area, dpr);
    if let Some(shadow) = shadow_of(&layer, dpr.ceil() as usize) {
        let faint = PixmapPaint { opacity: 0.55, blend_mode: BlendMode::SourceAtop, ..PixmapPaint::default() };
        pm.draw_pixmap(0, dpr.round() as i32, shadow.as_ref(), &faint, Transform::identity(), None);
    }
    words(ui, &mut pm, own, area, dpr);
    Some(pm)
}

/// The strip of hours: the hour above, the weather's picture, the temperature; the current hour is the chosen one.
fn hours(ui: &mut Ui, pm: &mut Pixmap, scene: &Scene, strip: R, hover: Option<Hit>, dpr: f64, pictures: &mut Pictures) {
    let sky = ui.sky.clone();
    let Some(mut view) = Pixmap::new((strip.2 * dpr).round() as u32, (strip.3 * dpr).round() as u32) else { return };
    let at = |r: R| (r.0 - strip.0, r.1 - strip.1, r.2, r.3);
    for (i, hour) in scene.hours.iter().enumerate() {
        let parts = scene.hour(i);
        if parts.plate.0 + parts.plate.2 <= strip.0 || parts.plate.0 >= strip.0 + strip.2 { continue; }
        let look = Look { hover: hover == Some(Hit::Hour(i)), enabled: true, ..Look::default() };
        if hour.current { kit::plate(&mut view, at(parts.plate), Plate::On, look, &sky, dpr); }
        else { kit::pad(&mut view, at(parts.plate), scale::RADIUS, look, &sky, dpr); }
        let mut time = kit::style(ui, scale::CAPTION_PT, if hour.current { sky.light } else { kit::secondary(&sky) }, dpr);
        time.tabular_figures = true;
        kit::text(ui, &mut view, &hour.time, at(parts.time), Align::Centre, &time);
        let px = (parts.icon.2 * dpr).round().max(1.0) as u32;
        let dir = pictures.icons_dir.as_deref();
        let icon = pictures.icons.entry((hour.icon.clone(), px)).or_insert_with(|| square(&hour.icon, px, dir));
        if let Some(icon) = icon {
            let r = at(parts.icon);
            view.draw_pixmap((r.0 * dpr).round() as i32, (r.1 * dpr).round() as i32, icon.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        let colour = match hour.sign { 1 => sky.warning, -1 => sky.light, _ => sky.text };
        let mut temperature = kit::style(ui, scale::TITLE_PT, colour, dpr);
        temperature.tabular_figures = true;
        // the degree sign hangs to the right: the digits stand in the middle
        let r = at(parts.temperature);
        kit::text(ui, &mut view, &hour.temperature, r, Align::Centre, &temperature);
    }
    if scene.cut() { fade(&mut view, dpr); }
    pm.draw_pixmap((strip.0 * dpr).round() as i32, (strip.1 * dpr).round() as i32, view.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
}

pub fn render(ui: &mut Ui, scene: &Scene, area: &Area, state: &State, dpr: f64, pictures: &mut Pictures) -> Option<Pixmap> {
    let mut pm = Pixmap::new((f64::from(WIDTH) * dpr).ceil() as u32, (f64::from(scene.height) * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm, (0.0, 0.0, f64::from(WIDTH), f64::from(scene.height)), 8.0, sky.background, 0.9, sky.border, dpr);
    let selection = (state.hover, state.pressed, state.focus);
    if let Some(page) = &scene.location {
        location(ui, &mut pm, page, state.edit, selection, state.busy, dpr);
        return Some(pm);
    }
    let scale_key = (dpr * 120.0).round() as u32;
    if !pictures.area.as_ref().is_some_and(|(kept, scale, _)| kept == area && *scale == scale_key) {
        let own = pictures.numerals.get_or_insert_with(numerals).as_mut();
        pictures.area = area_picture(ui, own, area, dpr).map(|made| (area.clone(), scale_key, made));
    }
    if let Some((_, _, top)) = &pictures.area {
        pm.draw_pixmap((AREA.0 * dpr).round() as i32, (AREA.1 * dpr).round() as i32, top.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    }
    if let Some(strip) = scene.strip { hours(ui, &mut pm, scene, strip, state.hover, dpr, pictures); }
    if let (Some(track), Some(mark)) = (scene.track(), scene.mark()) {
        let active = state.marking || state.hover == Some(Hit::Mark);
        kit::fill(&mut pm, track, track.3 / 2.0, sky.light, 0.08, dpr);
        kit::fill(&mut pm, mark, mark.3 / 2.0, if active { sky.light } else { kit::secondary(&sky) }, if active { 1.0 } else { 0.6 }, dpr);
    }
    let small = kit::style(ui, scale::CAPTION_PT, kit::secondary(&sky), dpr);
    kit::text(ui, &mut pm, &scene.footer_text, scene.footer, Align::Left, &small);
    for (hit, rect, glyph) in [(Hit::Location, scene.place, Glyph::Place), (Hit::More, scene.more, Glyph::Browser), (Hit::Style, scene.style, Glyph::SkyStyle)] {
        kit::pad(&mut pm, rect, scale::RADIUS, look(hit, selection, !(state.busy && hit == Hit::Location)), &sky, dpr);
        kit::row_icon(ui, &mut pm, rect, (None, false), glyph, None, dpr);
    }
    Some(pm)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remark_breaks_where_it_is_read() {
        let mut ui = crate::wayland::gallery::ui();
        let style = kit::style(&ui, scale::BODY_PT, WHITE, 1.0);
        let mut lines = |text: &str| balanced(&mut ui, text, &style);
        assert_eq!(lines("Short."), ["Short."]);
        assert_eq!(lines("Видимість нульова. Як і ваша пунктуальність."), ["Видимість нульова.", "Як і ваша пунктуальність."]);
        assert_eq!(lines("Солнце взяло отгул. В отличие от вас, заслуженно."), ["Солнце взяло отгул.", "В отличие от вас, заслуженно."]);
    }
}
