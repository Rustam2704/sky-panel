//! The date item (ITM-016, step 2.2a): `NOV 4 WED` as one picture, drawn from the Diablo outlines.
//!
//! Translation of `panel-date` (the cache key: the picture is made again only when the day or the language file text changes),
//! `panel-date-render` and `dateicon.py` (the drawing: month in its season colour, the day number in the foreground colour inside a slot
//! of two tabular cells, the weekday in its rainbow colour; the gaps between the three are `PANEL_GAP` of ink). As for the clock,
//! the SVG text is made in process ([`DateRenderer::svg`], equal to `dateicon.svg` for every fixture case), rasterised at the device
//! size of the plasmoid's `Image { sourceSize }` and drawn over the static layer at the compact opacity (0.62, lit 1.0).
//!
//! The picture's width is the natural width of the SVG (it changes with the month and weekday names): a day that changes the
//! natural size sets [`DateItem::needs_relayout`], the scene lays the panel out again (the plasmoid's `artWidth` binding). The slot
//! keeps its old rectangle (the picture is stretched into it, `Image.Stretch`) until then.

use tiny_skia::Pixmap;

use super::Item;
use super::clock::{faded, picture_box, Placed, Raster};
use crate::data::clock::{self, Civil, Local, Look};
use crate::data::date::{self, Strings};
use crate::layout::Picture;
use crate::render::frame::{IRect, blit_over};
use crate::render::glyphs::{DIGIT_GAP, Glyphs, PlacedPath, TabularAt};
use crate::theme::Rgb;

/// Height of the picture in px (same as the sysqd icons: centred in the 66 px panel).
pub const HEIGHT: i32 = 44;
/// Larger day digits fit on the same canvas and share the words' baseline.
pub const DAY_SCALE: f64 = 1.25;

/// `SEASON`: the token of the month word.
fn season(month: u32) -> &'static str {
    match month {
        12 | 1 | 2 => "light",
        3..=5 => "success",
        6..=8 => "danger",
        _ => "warning",
    }
}

/// `WEEKDAY_COLOUR` through `WEEKDAYS`: rainbow backwards through the week, whatever the language.
fn weekday_colour(iso_weekday: u32) -> &'static str {
    match iso_weekday {
        1 => "violet",
        2 => "terminal_blue",
        3 => "light",
        4 => "success",
        5 => "warning",
        6 => "orange",
        _ => "danger",
    }
}

/// Everything the drawing depends on besides the day and the language.
pub struct DateStyle {
    pub look: Look,
    pub dpi: f64,
    /// `Diablo.ttf` and `DiabloCyr.ttf`
    pub diablo: (std::path::PathBuf, std::path::PathBuf),
    /// the `translations` directory (`strings/`)
    pub strings: std::path::PathBuf,
}

impl DateStyle {
    /// This system: theme, `panel.json`, `~/.Xresources`, the installed fonts and strings.
    pub fn load_system(env: &dyn Fn(&str) -> Option<String>, fc: &dyn crate::settings::FcMatch) -> Result<DateStyle, String> {
        Self::from_look(Look::load_system("date", env, fc)?, env)
    }

    /// F5a: the style with the `panel.json` already read (`Some` only when the file exists).
    pub fn load_system_with(env: &dyn Fn(&str) -> Option<String>, cfg: Option<&crate::settings::Config>) -> Result<DateStyle, String> {
        Self::from_look(Look::load_system_with("date", env, cfg)?, env)
    }

    fn from_look(look: Look, env: &dyn Fn(&str) -> Option<String>) -> Result<DateStyle, String> {
        let fonts = clock::font_dir(env).ok_or("neither SKY_FONT_DIR nor HOME is set")?;
        let share = clock::share_dir(env).ok_or("no sky-desktop share directory")?;
        let dpi = clock::system_dpi(env, &mut |line| crate::log::warn("dpi", &[("detail", line)]));
        Ok(DateStyle { look, dpi, diablo: (fonts.join("Diablo.ttf"), fonts.join("DiabloCyr.ttf")), strings: share.join("strings") })
    }
}

/// The geometry of one date block (`widths`, `layout`, `day_air`), px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    /// `(month, day slot, weekday, canvas)`
    pub widths: (f64, f64, f64, f64),
    /// `(gap, x of the month, x of the day slot, x of the weekday)`
    pub layout: (f64, f64, f64, f64),
}

/// `dateicon.py` with its font and colours.
pub struct DateRenderer {
    glyphs: Glyphs,
    /// `float(THEME["panel_font"].rsplit(" ", 1)[1])`: the size in pt
    points: f64,
    text_scale: f64,
    word_gap: f64,
    look: Look,
    pub dpi: f64,
}

impl DateRenderer {
    pub fn new(style: &DateStyle) -> Result<DateRenderer, String> {
        let text_scale = style.look.text_scale();
        // `glyphs.py` under SKY_PANEL_KIND: the item's font file replaces Diablo (and serves as its own Cyrillic companion)
        let glyphs = match style.look.font_file() {
            Some(f) => Glyphs::with_override(&f, text_scale),
            None => Glyphs::diablo(&style.diablo.0, &style.diablo.1),
        }
        .map_err(|e| format!("fonts: {e}"))?;
        let panel_font = style.look.theme_str("panel_font").ok_or("KeyError: 'panel_font' (theme.json)")?;
        let points = panel_font.rsplit_once(' ').and_then(|(_, n)| n.parse::<f64>().ok()).ok_or_else(|| format!("panel_font {panel_font:?} has no size"))?;
        let word_gap = style.look.theme_int("panel_gap").ok_or("KeyError: 'panel_gap' (theme.json)")? as f64;
        Ok(DateRenderer { glyphs, points, text_scale, word_gap, look: style.look.clone(), dpi: style.dpi })
    }

    /// `em_px(dpi)`: pixels per em of the panel font at the screen DPI.
    pub fn em_px(&self, dpi: f64) -> f64 {
        self.points * dpi / 72.0 * self.text_scale
    }

    fn em(&self) -> f64 {
        f64::from(self.glyphs.em())
    }

    /// `day_slot(s)`: two tabular cells and the gap between them; the same for every date.
    pub fn day_slot(&mut self, s: f64) -> f64 {
        2.0 * self.glyphs.digit_cell(s) + DIGIT_GAP
    }

    /// `day_x(text, x, s)`: where the digits start inside the slot that begins at `x` (a one digit day sits in the middle).
    pub fn day_x(&mut self, text: &str, x: f64, s: f64) -> f64 {
        x + (2.0 - text.chars().count() as f64) * (self.glyphs.digit_cell(s) + DIGIT_GAP) / 2.0
    }

    /// `day_air(date, dpi)`: px of empty slot between the slot's edges and the ink of the day digits.
    pub fn day_air(&mut self, date: Civil, dpi: f64) -> (f64, f64) {
        let s = self.em_px(dpi) / self.em() * DAY_SCALE;
        let text = date.day.to_string();
        let cell = self.glyphs.digit_cell(s);
        let (first, last) = (self.glyphs.glyph(text.chars().next().unwrap_or('0')), self.glyphs.glyph(text.chars().last().unwrap_or('0')));
        let x = self.day_x(&text, 0.0, s);
        let left = x + (cell - (first.xmax - first.xmin) * s) / 2.0;
        let right = x + (text.chars().count() as f64 - 1.0) * (cell + DIGIT_GAP) + (cell + (last.xmax - last.xmin) * s) / 2.0;
        (left, self.day_slot(s) - right)
    }

    /// `widths(date, dpi)` and `layout(date, dpi)`; `month` and `week` are the abbreviations already translated, upper-cased here.
    pub fn geometry(&mut self, month: &str, week: &str, dpi: f64) -> Geometry {
        let s = self.em_px(dpi) / self.em();
        let month_w = self.glyphs.text_width(&month.to_uppercase(), s);
        let day_w = self.day_slot(s * DAY_SCALE);
        let week_w = self.glyphs.text_width(&week.to_uppercase(), s);
        let canvas = month_w + day_w + week_w + 2.0 * self.word_gap;
        Geometry { widths: (month_w, day_w, week_w, canvas), layout: (self.word_gap, 0.0, month_w + self.word_gap, canvas - week_w) }
    }

    fn colour(&self, token: &str) -> Result<String, String> {
        self.look.token(token).ok_or_else(|| format!("KeyError: '{token}' (theme.json)"))
    }

    /// `svg(date, dpi)` with the month and weekday abbreviations of the language (`date.month_abbr.M`, `date.week_abbr.W`).
    pub fn svg(&mut self, day: Civil, month: &str, week: &str, dpi: f64) -> Result<String, String> {
        let geo = self.geometry(month, week, dpi);
        let (_, x_month, x_day, x_week) = geo.layout;
        let canvas = geo.widths.3;
        let s = self.em_px(dpi) / self.em();
        let baseline = (f64::from(HEIGHT) + self.glyphs.cap() * s) / 2.0;
        let day_text = day.day.to_string();
        let join = |paths: Vec<PlacedPath>| paths.iter().map(PlacedPath::svg).collect::<String>();
        let day_start = self.day_x(&day_text, x_day, s * DAY_SCALE);
        let month_paths = join(self.glyphs.text_paths(&month.to_uppercase(), x_month, baseline, s));
        let day_paths = join(self.glyphs.tabular_paths(&day_text, TabularAt { x: day_start, baseline, gap: DIGIT_GAP, cells: None, align_right: true }, s * DAY_SCALE));
        let week_paths = join(self.glyphs.text_paths(&week.to_uppercase(), x_week, baseline, s));
        let parts = format!(
            "<g fill=\"{}\">{month_paths}</g><g fill=\"{}\">{day_paths}</g><g fill=\"{}\">{week_paths}</g>",
            self.colour(season(day.month))?,
            self.colour("foreground")?,
            self.colour(weekday_colour(day.iso_weekday()))?,
        );
        Ok(format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{canvas:.3}\" height=\"{HEIGHT}\" viewBox=\"0 0 {canvas:.3} {HEIGHT}\">{parts}</svg>"))
    }
}

/// What `panel-date-render` makes of one day in one language: the picture and the tooltip.
pub struct DayPicture {
    pub svg: String,
    pub tooltip: String,
    /// `ceil(width), ceil(height)` of the SVG (`picture_size`)
    pub natural: Picture,
}

/// `panel-date-render <svg> [YYYY-MM-DD]` for one day.
pub fn render_day(renderer: &mut DateRenderer, strings: &mut Strings, lang: &str, day: Civil) -> Result<DayPicture, String> {
    let month = strings.t(lang, &format!("date.month_abbr.{}", day.month), &[]);
    let week = strings.t(lang, &format!("date.week_abbr.{}", day.iso_weekday()), &[]);
    let dpi = renderer.dpi;
    let svg = renderer.svg(day, &month, &week, dpi)?;
    let canvas = renderer.geometry(&month, &week, dpi).widths.3;
    Ok(DayPicture { svg, tooltip: date::tooltip(strings, lang, day), natural: Picture { w: canvas.ceil(), h: f64::from(HEIGHT), svg: true } })
}

/// How the item reads its environment (the language file's directory): injected so tests use their own.
pub type EnvFn = Box<dyn Fn(&str) -> Option<String>>;

/// The date block's natural picture for `day` in `lang` (what the layout reserves before the item exists): it changes with the
/// month and weekday names, 184..237 px at 144 dpi.
pub fn natural_picture(style: &DateStyle, lang: &str, day: Civil) -> Result<Picture, String> {
    let mut renderer = DateRenderer::new(style)?;
    let mut strings = Strings::new(&style.strings);
    let month = strings.t(lang, &format!("date.month_abbr.{}", day.month), &[]);
    let week = strings.t(lang, &format!("date.week_abbr.{}", day.iso_weekday()), &[]);
    Ok(Picture { w: renderer.geometry(&month, &week, style.dpi).widths.3.ceil(), h: f64::from(HEIGHT), svg: true })
}

pub struct DateItem {
    bounds: IRect,
    raster_of: Raster,
    rendering: Option<(DateRenderer, Strings)>,
    env: EnvFn,
    /// the cache key of the picture on screen (`YYYY-MM-DD:<language file text>`)
    key: Option<String>,
    /// the epoch minute the key was last looked at: the original asks once per genmond period (60 s)
    checked: Option<i64>,
    raster: Option<Pixmap>,
    tooltip: String,
    natural: Option<Picture>,
    /// natural size the layout was made for
    laid_out: Option<Picture>,
    ready: Option<(bool, Pixmap)>,
    lit: bool,
    /// how many times the picture was made (SVG text + raster): once per key change
    pub renders: u32,
    pub paints: u32,
}

impl DateItem {
    /// `picture`: the logical rectangle of the date's picture (layout `Slot.picture`). Style and fonts are this system's.
    pub fn new(picture: impl Into<Placed>, dpr: f64, _colour: Rgb) -> DateItem {
        let style = DateStyle::load_system(&clock::process_env, &crate::settings::SystemFcMatch);
        let rendering = style.and_then(|s| DateRenderer::new(&s).map(|r| (r, Strings::new(&s.strings))));
        if let Err(e) = &rendering {
            crate::log::error("date-face", &[("error", e)]);
        }
        DateItem::with_renderer(picture, dpr, rendering.ok(), Box::new(clock::process_env))
    }

    pub fn with_renderer(picture: impl Into<Placed>, dpr: f64, rendering: Option<(DateRenderer, Strings)>, env: EnvFn) -> DateItem {
        let art: Placed = picture.into();
        let (bounds, _) = picture_box(art, dpr);
        DateItem { bounds, raster_of: Raster::new(&art, dpr), rendering, env, key: None, checked: None, raster: None, tooltip: String::new(), natural: None, laid_out: None, ready: None, lit: false, renders: 0, paints: 0 }
    }

    /// The tooltip text (`panel-date.tool`): the full date in the language; empty until the first picture.
    pub fn tooltip(&self) -> &str {
        &self.tooltip
    }

    /// The cache key of the picture on screen (`YYYY-MM-DD:<language file text>`).
    pub fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }

    /// The natural picture size of the day on screen (`None` before the first picture or without fonts).
    pub fn picture(&self) -> Option<Picture> {
        self.natural
    }

    /// The day changed the picture's natural size since the layout was made: the scene should lay the panel out again with
    /// [`DateItem::picture`] and build a new item (the slot keeps the old rectangle until then).
    pub fn needs_relayout(&self) -> bool {
        matches!((self.natural, self.laid_out), (Some(n), Some(l)) if n != l)
    }

    /// `panel-date`: one look at the key (`today:language`); the picture is made again when it changed. Returns true when it did.
    fn refresh(&mut self, local: &Local) -> bool {
        let lang_text = date::read_lang(&*self.env);
        let key = date::cache_key(&local.iso_date(), lang_text.as_deref());
        if self.key.as_deref() == Some(key.as_str()) && self.raster.is_some() {
            return false;
        }
        let lang = date::lang_of(lang_text.as_deref());
        let Some((renderer, strings)) = self.rendering.as_mut() else { return false };
        let made = render_day(renderer, strings, lang, local.date).and_then(|p| {
            self.raster_of.svg(&p.svg).map(|r| (p, r)).ok_or_else(|| "the picture could not be rasterised".to_string())
        });
        match made {
            Ok((p, raster)) => {
                self.renders += 1;
                self.key = Some(key);
                self.raster = Some(raster);
                self.tooltip = p.tooltip;
                self.natural = Some(p.natural);
                self.laid_out.get_or_insert(p.natural);
                self.ready = None;
                true
            }
            // the original keeps the old picture and retries at the next run (the key is written only after a successful render)
            Err(e) => {
                crate::log::error("date-render", &[("error", &e)]);
                false
            }
        }
    }
}

impl Item for DateItem {
    fn tooltip(&self, now: f64) -> Option<String> {
        let _ = now;
        Some(self.tooltip().to_string()).filter(|t| !t.is_empty())
    }

    fn needs_relayout(&self) -> bool {
        DateItem::needs_relayout(self)
    }

    fn kind(&self) -> &str {
        "date"
    }

    fn bounds(&self) -> IRect {
        self.bounds
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("date", self.bounds)]
    }

    fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        if self.lit == lit {
            return None;
        }
        self.lit = lit;
        Some(self.bounds)
    }

    /// The date needs the wall clock to notice midnight and a language change (once a minute, like genmond's 60 s period).
    fn wants_clock(&self) -> bool {
        true
    }

    fn on_second(&mut self, unix_secs: f64) -> Option<IRect> {
        let secs = unix_secs.floor() as i64;
        let minute = secs.div_euclid(60);
        if self.checked == Some(minute) && self.raster.is_some() {
            return None;
        }
        self.checked = Some(minute);
        let local = clock::local(secs)?;
        self.refresh(&local).then_some(self.bounds)
    }

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        self.paints += 1;
        let Some(raster) = &self.raster else { return };
        if self.ready.as_ref().map(|r| r.0) != Some(self.lit) {
            self.ready = Some((self.lit, faded(raster, crate::wayland::input::opacity(self.lit))));
        }
        if let Some((_, pic)) = &self.ready {
            blit_over(canvas, pic, self.bounds.x0, self.bounds.y0, clip);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use super::*;
    use crate::layout::Rect as LRect;

    const DIABLO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/Diablo.ttf");
    const CYR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/DiabloCyr.ttf");
    const SHARE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop");

    fn theme() -> Look {
        let text = std::fs::read_to_string(format!("{SHARE}/theme.json")).expect("theme");
        Look::from_parts("date", crate::settings::pyvalue::parse(&text).expect("json"), None)
    }

    fn theme_json() -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(format!("{SHARE}/theme.json")).expect("theme")).expect("json")
    }

    fn rendering() -> (DateRenderer, Strings) {
        let style = DateStyle { look: theme(), dpi: 144.0, diablo: (DIABLO.into(), CYR.into()), strings: format!("{SHARE}/strings").into() };
        (DateRenderer::new(&style).expect("renderer"), Strings::new(&style.strings))
    }

    fn item_in(home: &Path) -> DateItem {
        let home = home.display().to_string();
        let env = move |k: &str| match k {
            "XDG_CONFIG_HOME" => Some(format!("{home}/config")),
            _ => None,
        };
        DateItem::with_renderer(LRect { x: 1500.0, y: 8.0, w: 167.5, h: 31.43 }, 1.4, Some(rendering()), Box::new(env))
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("sky-date-{name}-{}", std::process::id()));
        std::fs::create_dir_all(d.join("config/sky-desktop")).expect("dir");
        d
    }

    #[test]
    fn the_picture_of_a_day_has_the_original_width_and_tooltip() {
        let (mut r, mut s) = rendering();
        let p = render_day(&mut r, &mut s, "en", Civil::parse_iso("2026-11-04").expect("day")).expect("render");
        assert!(p.svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"234.600\" height=\"44\""), "{}", &p.svg[..120]);
        assert_eq!(p.natural, Picture { w: 235.0, h: 44.0, svg: true });
        assert_eq!(p.tooltip, "Wednesday, 4 November 2026");
        let ru = render_day(&mut r, &mut s, "ru", Civil::parse_iso("2026-11-04").expect("day")).expect("render");
        assert!(ru.svg.contains("width=\"203.400\""), "RU Nov 4 = 203.4 px");
    }

    // parity: D2-181
    #[test]
    fn the_day_slot_is_constant_and_a_short_day_is_centred() {
        let (mut r, _) = rendering();
        let s = r.em_px(144.0) / r.em() * DAY_SCALE;
        assert_eq!(r.day_slot(s), 57.0);
        assert_eq!(r.day_x("4", 0.0, s), 15.0, "offset 15 px at 144 dpi");
        assert_eq!(r.day_x("23", 0.0, s), 0.0);
    }

    // parity: ITM-016 parity: G2-150
    #[test]
    fn the_picture_is_made_once_per_key_and_again_when_the_language_changes() {
        let home = temp("key");
        let lang = home.join("config/sky-desktop/lang");
        std::fs::write(&lang, "en\n").expect("lang");
        let mut item = item_in(&home);
        let noon = 1_793_786_400.0; // 2026-11-04 10:00 UTC
        assert_eq!(item.on_second(noon), Some(item.bounds()), "cold start renders");
        assert_eq!(item.on_second(noon + 1.0), None, "same minute: no look at the key");
        assert_eq!(item.on_second(noon + 60.0), None, "a minute later: same key, no render");
        assert_eq!(item.renders, 1);
        assert_eq!(item.tooltip(), "Wednesday, 4 November 2026");
        std::fs::write(&lang, "ru\n").expect("lang");
        assert_eq!(item.on_second(noon + 120.0), Some(item.bounds()), "language change renders again");
        assert_eq!(item.tooltip(), "среда, 4 ноября 2026");
        assert_eq!(item.on_second(noon + 180.0), None, "same ru key");
        std::fs::remove_file(&lang).expect("rm");
        assert!(item.on_second(noon + 240.0).is_some(), "lang file deleted: the key loses its language, English is drawn");
        assert_eq!(item.tooltip(), "Wednesday, 4 November 2026");
        assert_eq!(item.on_second(noon + 300.0), None, "still missing: cached");
        let next_day = noon + 86_400.0;
        assert!(item.on_second(next_day).is_some(), "next day renders");
        assert_eq!(item.tooltip(), "Thursday, 5 November 2026");
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn the_natural_picture_before_the_item_exists_is_the_one_the_item_makes() {
        let style = DateStyle { look: theme(), dpi: 144.0, diablo: (DIABLO.into(), CYR.into()), strings: format!("{SHARE}/strings").into() };
        let day = Civil::parse_iso("2026-11-04").expect("day");
        assert_eq!(natural_picture(&style, "en", day), Ok(Picture { w: 235.0, h: 44.0, svg: true }));
        let (mut r, mut s) = rendering();
        assert_eq!(natural_picture(&style, "ru", day), render_day(&mut r, &mut s, "ru", day).map(|p| p.natural));
    }

    // parity: G2-151
    #[test]
    fn a_render_that_fails_keeps_the_old_picture_and_is_tried_again_at_the_next_minute() {
        let home = temp("fail");
        let mut item = item_in(&home);
        item.on_second(1_793_786_400.0);
        let key = item.key().map(str::to_string);
        assert!(key.is_some());
        // a theme that lost a colour token: the next day cannot be drawn
        let bad = Look::from_parts("date", crate::settings::pyvalue::parse(r##"{"panel_font": "Diablo 18", "panel_gap": 12, "light": "#48daf9"}"##).expect("json"), None);
        let style = DateStyle { look: bad, dpi: 144.0, diablo: (DIABLO.into(), CYR.into()), strings: format!("{SHARE}/strings").into() };
        item.rendering = Some((DateRenderer::new(&style).expect("renderer"), Strings::new(&style.strings)));
        assert_eq!(item.on_second(1_793_786_400.0 + 86_400.0), None, "no new picture, no damage");
        assert_eq!(item.key().map(str::to_string), key, "the key of the picture on screen stays");
        assert_eq!(item.renders, 1);
        assert_eq!(item.tooltip(), "Wednesday, 4 November 2026");
        std::fs::remove_dir_all(&home).ok();
    }

    // parity: G2-153
    #[test]
    fn text_scale_scales_the_whole_block() {
        let plain = rendering().0;
        let theme = theme();
        let cfg = crate::settings::load_text(Some(r#"{"items": [], "look": {"text_scale": 1.5}}"#), &crate::settings::Env { fc: &crate::settings::SystemFcMatch, cwd: "/".into() });
        let look = Look::from_parts("date", crate::settings::pyvalue::parse(&serde_json::to_string(&theme_json()).expect("json")).expect("v"), Some(&cfg));
        let style = DateStyle { look, dpi: 144.0, diablo: (DIABLO.into(), CYR.into()), strings: format!("{SHARE}/strings").into() };
        let big = DateRenderer::new(&style).expect("renderer");
        assert_eq!(big.em_px(144.0), plain.em_px(144.0) * 1.5);
        let _ = theme;
    }

    #[test]
    fn a_new_natural_width_asks_for_a_new_layout() {
        let home = temp("relayout");
        let mut item = item_in(&home);
        assert!(!item.needs_relayout(), "nothing yet");
        item.on_second(1_793_786_400.0); // Nov 4 Wed: 235
        assert_eq!(item.picture().map(|p| p.w), Some(235.0));
        assert!(!item.needs_relayout());
        item.on_second(1_793_786_400.0 + 86_400.0 * 29.0); // Dec 3 Thu
        assert!(item.needs_relayout(), "{:?}", item.picture());
        std::fs::remove_dir_all(&home).ok();
    }

    // parity: LAY-012
    #[test]
    fn the_date_is_dim_until_lit_and_draws_inside_its_bounds() {
        let home = temp("light");
        let mut item = item_in(&home);
        item.on_second(1_793_786_400.0);
        let alpha = |c: &mut DateItem| {
            let mut pm = Pixmap::new(3000, 66).expect("pixmap");
            c.paint_dynamic(&mut pm, IRect::full((3000, 66)));
            let b = c.bounds();
            assert!(pm.pixels().iter().enumerate().all(|(i, p)| p.alpha() == 0 || b.contains(&IRect::new((i % 3000) as i32, (i / 3000) as i32, (i % 3000) as i32 + 1, (i / 3000) as i32 + 1))));
            pm.pixels().iter().map(|p| p.alpha()).max().unwrap_or(0)
        };
        assert_eq!(alpha(&mut item), 158, "GPU scene graph: round(255 * 0.62), mul_opacity");
        assert_eq!(item.set_lit(true), Some(item.bounds()));
        assert_eq!(item.set_lit(true), None);
        assert_eq!(alpha(&mut item), 255);
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn without_fonts_the_slot_is_kept_and_nothing_is_drawn() {
        let mut item = DateItem::with_renderer(LRect { x: 100.0, y: 8.0, w: 167.5, h: 31.43 }, 1.4, None, Box::new(|_| None));
        assert_eq!(item.on_second(1_793_786_400.0), None);
        let mut pm = Pixmap::new(400, 66).expect("pixmap");
        item.paint_dynamic(&mut pm, IRect::full((400, 66)));
        assert!(pm.pixels().iter().all(|p| p.alpha() == 0));
        assert_eq!(item.picture(), None);
    }

    #[test]
    fn the_season_and_weekday_colours_follow_the_tables() {
        assert_eq!([season(12), season(1), season(4), season(7), season(10)], ["light", "light", "success", "danger", "warning"]);
        let rainbow: BTreeMap<u32, &str> = (1..=7).map(|d| (d, weekday_colour(d))).collect();
        assert_eq!(rainbow[&1], "violet");
        assert_eq!(rainbow[&6], "orange");
        assert_eq!(rainbow[&7], "danger");
    }
}
