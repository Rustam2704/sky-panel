//! The audio item (step 2.2d, inventory ITM-014, D2-190..D2-209, INP-016): the speaker with three arcs, the red mute mark, the
//! always visible microphone, the tooltip, and the wheel that moves the volume. A translation of
//! `desktop/share/sky-desktop/osd/audio.py` (`svg_for_state`, `speaker_body`, `_mute_mark`, `render_markup`; the Python file was deleted
//! on 19.11.2026), of the look override of `AudioEvents.render` (GM:460-471) and of the indicator's audio wheel branch
//! (IND:626-633).
//!
//! * The SVG TEXT is made here byte for byte as the original's ([`svg_for_state`]: the 0.7 fixture `audio.json` is compared as
//!   strings, 57 cases) and rasterised by [`rasterise`] at the size the layout gives (`round(natural * item scale) / 1.4 * dpr`, the
//!   rule of `oracle/pictures`). [`rasterise`] is the ONE function through which SVG text becomes pixels; step 2.R replaces its body.
//! * The colours are the look's (`look("audio")`: `accent`, `light`, `muted`, `text` overrides, the item colour replaces `light`),
//!   read when the item is built, like the other items. The original cached the SVG by `(level, lit, available, muted, recording,
//!   mic_muted)` WITHOUT the colours (`lru_cache`, G1-105: a colour change did not show until genmond restarted); here the cache
//!   lives in the object that owns the colours, so a new look is a new [`AudioStyle`] and repaints (deviation M-2.2d-4).
//! * Data: `data::pulse` posts an [`AudioState`] on every change; [`AudioItem::apply`] answers with the device rectangle that looks
//!   different (a tooltip that changed alone is no damage).
//! * Wheel: [`VolumeKeys`] owns one session-bus connection on its own thread; one call `org.kde.kglobalaccel /component/kmix
//!   org.kde.kglobalaccel.Component.invokeShortcut("increase_volume" | "decrease_volume")` per wheel EVENT (`steps = angleDelta.y /
//!   120`, the number of notches is not used, 0 = nothing); a failure is a log line (the indicator's `console.warn`).
//! * The tooltip advertises the sound menu and volume wheel.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc::{self, Sender};
use std::thread;

use tiny_skia::{IntRect, Pixmap, PixmapPaint, Transform};
use zbus::blocking::Connection;

use super::art::{LevelArt, Motion, Show, sized, tinted};
use super::gpu::GpuColors;
use super::{Feed, Item};
use super::clock::{picture_box, Placed, Raster};
use crate::data::pulse::{AudioState, Recording};
use crate::log;
use crate::layout::Picture;
use crate::render::frame::{IRect, blit_over};
use crate::render::glyphs::Glyphs;
use crate::settings::pyvalue::{Value, round_half_even};

/// `DIM`: the opacity of an arc that is not lit.
const DIM: &str = ".14";
/// `MARK_INK`: the ink height of the mute mark.
const MARK_INK: f64 = 22.0;

/// `MUTE_MARK`: `"O"` is the default, `"cross"` the other variant of the original (a test, dead on the owner's machine).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MuteMark {
    Letter,
    Cross,
}

/// The theme tokens the picture uses (`sky_theme.THEME` as `AudioEvents.render` leaves it).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AudioColors {
    pub foreground: String,
    pub muted: String,
    pub light: String,
    pub success: String,
    pub warning: String,
    pub danger: String,
}

impl AudioColors {
    /// From `look("audio")` (`Value` object: the theme's `#rrggbb` tokens, with the look's `accent`/`light`/`muted`/`text` already
    /// applied). GM:463-469: a value that is not `None` replaces the token; a truthy item `color` replaces `light` last. The tokens
    /// go into the SVG text as they are (the original interpolates whatever string the look holds).
    pub fn from_look(look: &Value) -> Option<AudioColors> {
        let tok = |k: &str| look.get(k).filter(|v| !matches!(v, Value::Null)).map(Value::py_str);
        let light = look.get("color").filter(|c| c.truthy()).map(Value::py_str).or_else(|| tok("light"))?;
        Some(AudioColors { foreground: tok("foreground")?, muted: tok("muted")?, light, success: tok("success")?, warning: tok("warning")?, danger: tok("danger")? })
    }
}

/// The colours plus the mute mark: everything the SVG text needs besides the state.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AudioStyle {
    colors: AudioColors,
    mark: String,
}

impl AudioStyle {
    /// `_mute_mark()`: the red Diablo `O` centred on x 45, y 32 of the speaker group (22 px of ink), or the red cross.
    pub fn new(colors: AudioColors, mark: MuteMark, glyphs: &mut Glyphs) -> AudioStyle {
        let mark = match mark {
            MuteMark::Cross => format!("<path fill=\"none\" stroke=\"{}\" stroke-width=\"4\" d=\"m36 24 16 16m0-16L36 40\"/>", colors.danger),
            MuteMark::Letter => {
                let g = glyphs.glyph('O');
                let scale = MARK_INK / glyphs.cap();
                let x = 45.0 - (g.xmin + g.xmax) / 2.0 * scale;
                let y = 32.0 + MARK_INK / 2.0 + glyphs.base() * scale;
                format!("<path fill=\"{}\" d=\"{}\" transform=\"translate({x:.3} {y:.3}) scale({scale:.6} {:.6})\"/>", colors.danger, g.svg_path(), -scale)
            }
        };
        AudioStyle { colors, mark }
    }

    pub fn colors(&self) -> &AudioColors {
        &self.colors
    }

    /// `speaker_body(lit, available, muted)`: horn, arcs, mute mark, in the speaker's own 7..59 x 12..52 coordinates.
    fn speaker_body(&self, lit: usize, available: bool, muted: bool) -> String {
        let c = &self.colors;
        let arcs = [("M34 26q6 6 0 12", &c.warning), ("M41 20q12 12 0 24", &c.success), ("M48 14q18 18 0 36", &c.light)];
        let horn = if muted || !available { &c.muted } else { &c.foreground };
        let mut body = format!("<path fill=\"none\" stroke=\"{horn}\" stroke-width=\"2.6\" d=\"M7 24h9l12-10v36L16 40H7z\"/>");
        for (i, (d, colour)) in arcs.iter().enumerate() {
            let extra = if i < lit { String::new() } else { format!(" opacity=\"{DIM}\"") };
            body.push_str(&format!("<path fill=\"none\" stroke=\"{colour}\" stroke-width=\"4\" d=\"{d}\"{extra}/>"));
        }
        if muted {
            body.push_str(&self.mark);
        }
        body
    }

    /// `speaker_svg(volume, muted, available, size)`: the speaker alone, `size` px high, for the sound menu.
    pub fn speaker_svg(&self, volume: u32, muted: bool, available: bool, size: u32) -> String {
        let lit = lit_arcs(volume, muted, available);
        let width = round_half_even(f64::from(size) * 56.0 / 42.0) as i64;
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{size}\" viewBox=\"5 11 56 42\"><g stroke-linecap=\"round\" stroke-linejoin=\"round\">{}</g></svg>",
            self.speaker_body(lit, available, muted)
        )
    }
}

/// How many arcs are lit: none when muted or unavailable; else 1 up to 33 %, 2 up to 66 %, else 3 (volume 0 not muted still lights one).
pub fn lit_arcs(volume: u32, muted: bool, available: bool) -> usize {
    if muted || !available {
        0
    } else if volume <= 33 {
        1
    } else if volume <= 66 {
        2
    } else {
        3
    }
}

/// The microphone in the speaker group's coordinates (ink 19.7..44.3 x 12.7..49), moved by `transform`. One drawing for the
/// panel item and for the sound menu, from one state (owner 14.11.2026): white when idle, red while a program records, grey and
/// struck through when the source is muted (a muted microphone records nothing, so mute wins over recording). An unknown
/// recording state takes the look this item already gives a lost source: the speaker's muted ink (`!available`).
pub fn mic_group(c: &AudioColors, recording: Recording, mic_muted: bool, transform: &str) -> String {
    let colour = match (mic_muted, recording) {
        (true, _) | (false, Recording::Unknown) => &c.muted,
        (false, Recording::Yes) => &c.danger,
        (false, Recording::No) => &c.foreground,
    };
    let strike = if mic_muted { "<path d=\"M20 46 44 15\" stroke-width=\"4\"/>" } else { "" };
    format!(
        "<g fill=\"none\" stroke=\"{colour}\" stroke-linecap=\"round\" stroke-linejoin=\"round\" transform=\"{transform}\">\
         <rect x=\"26\" y=\"14\" width=\"12\" height=\"22\" rx=\"6\" stroke-width=\"2.6\"/>\
         <path d=\"M21 29v1a11 11 0 0 0 22 0v-1\" stroke-width=\"4\"/><path d=\"M32 41v6M25 47h14\" stroke-width=\"4\"/>{strike}</g>"
    )
}

/// `svg_for_state(state)`: the panel picture, 85.5 x 38 reference px (the microphone slot on the left is always reserved).
pub fn svg_for_state(style: &AudioStyle, s: &AudioState) -> String {
    let c = &style.colors;
    let body = style.speaker_body(lit_arcs(s.volume, s.muted, s.available), s.available, s.muted);
    let mic = mic_group(c, s.recording, s.mic_muted, "translate(-19 -12)");
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"85.5\" height=\"38\" viewBox=\"0 0 85.5 38\">{mic}<g stroke-linecap=\"round\" stroke-linejoin=\"round\" transform=\"translate(26.5 -12)\">{body}</g></svg>"
    )
}

/// The room of the microphone beside a picture of the collection, and the height of the drawn one, reference px.
const MIC_ROOM: f64 = 26.0;
const MIC_H: f64 = 38.0;
const MIC_GAP: f64 = 4.0;

/// The natural picture with the collection's picture in the place of the speaker: the microphone keeps its slot on the left.
pub fn picture_with(art: &LevelArt) -> Picture {
    let p = art.natural();
    Picture { w: (mic_room(art) + MIC_GAP + p.w).round(), h: p.h.max(MIC_H), svg: true }
}

fn mic_room(art: &LevelArt) -> f64 {
    art.mic.as_ref().map_or(MIC_ROOM, |[mic, _]| (art.natural().h * f64::from(mic.width()) / f64::from(mic.height())).round())
}

/// Does a program record through a microphone that is on?
fn records(s: &AudioState) -> bool {
    s.recording == Recording::Yes && !s.mic_muted
}

/// The microphone (of the same style when the collection has one) and the picture beside it, `w` × `h` device px, each in its frame.
fn with_art(style: &AudioStyle, art: &LevelArt, s: &AudioState, (frame, mic_frame): (usize, usize), (w, h): (u32, u32)) -> Option<Pixmap> {
    let c = &style.colors;
    // from the quiet to the loud, as the arcs of the speaker; red is kept for "the sound is off" and for a recording
    let colours = GpuColors::of([&c.warning, &c.success, &c.light, &c.foreground], &c.muted)?;
    let danger = crate::theme::parse_hex(&c.danger).ok()?;
    let (whole, own, room) = (picture_with(art), art.natural(), mic_room(art));
    let px = f64::from(h) / whole.h;
    let at = |v: f64| (v * px).round();
    let mut svg = String::new();
    if art.mic.is_none() {
        svg.push_str(&mic_group(c, s.recording, s.mic_muted, &format!("translate(-19 {:.3})", (whole.h - MIC_H) / 2.0 - 12.0)));
    }
    if s.muted && !art.has_mute() {
        // the picture has none of its own: the red mark of the speaker over its middle
        svg.push_str(&format!("<g transform=\"translate({:.3} {:.3})\">{}</g>", room + MIC_GAP + own.w / 2.0 - 45.0, whole.h / 2.0 - 32.0, style.mark));
    }
    let marks = rasterise(&format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\" viewBox=\"0 0 {} {}\">{svg}</svg>", whole.w, whole.h, whole.w, whole.h), w, h)?;
    let top = |height: f64| at((whole.h - height) / 2.0) as i32;
    let picture = art.drawn(show(s), frame, &colours, at(own.w) as u32, at(own.h) as u32)?;
    let mut out = Pixmap::new(w, h)?;
    let clip = IRect::new(0, 0, w as i32, h as i32);
    blit_over(&mut out, &picture, w as i32 - picture.width() as i32, top(own.h), clip);
    if let Some([mic, muted]) = &art.mic {
        let (live, size) = (art.mic_live.as_ref().filter(|_| records(s)), (at(room) as u32, at(own.h) as u32));
        let picture = live.map_or(if s.mic_muted { muted } else { mic }, |live| live.at(mic_frame));
        let mic = sized(picture, size.0, size.1)?;
        // (a set without a picture of its own for a recording: the microphone in red)
        let mic = if records(s) && live.is_none() { tinted(&mic, [danger.0, danger.1, danger.2]) } else { mic };
        blit_over(&mut out, &mic, 0, top(own.h), clip);
    }
    blit_over(&mut out, &marks, 0, 0, clip);
    Some(out)
}

/// What a picture of the collection has to show. A volume of 0 that is not muted still lights the lowest part, as on the speaker.
fn show(s: &AudioState) -> Show {
    match s {
        AudioState { available: false, .. } => Show::None,
        AudioState { muted: true, .. } => Show::Muted,
        _ => Show::Level((f64::from(s.volume) / 100.0).max(0.01)),
    }
}

/// The `<tool>` text of `render_markup(state)`.
pub fn tooltip(s: &AudioState) -> String {
    let mut tip = if !s.available {
        "Audio unavailable".to_string()
    } else {
        let vol = if s.muted { "muted".to_string() } else { format!("{}%", s.volume) };
        let mic = if s.mic_muted { "muted".to_string() } else { format!("{}%", s.mic) };
        format!("Volume: {vol}\nMicrophone: {mic}")
    };
    match s.recording {
        Recording::Yes => tip.push_str("\nRecording now"),
        Recording::No => {}
        Recording::Unknown => tip.push_str("\nRecording: unknown"),
    }
    tip.push_str("\nClick: sound menu \u{b7} scroll: volume");
    tip
}

/// SVG text to pixels at exactly `w` x `h` device px (`render::vector`, the picture at device pixel ratio 1). The panel draws
/// through [`Raster`] (the Qt Quick `Image` path); this one is for callers that have only a device size.
pub fn rasterise(svg: &str, w: u32, h: u32) -> Option<Pixmap> {
    crate::render::vector::render_svg(svg.as_bytes(), (w, h)).ok()
}

/// What decides the picture (the `lru_cache` key of the original without `level`, which only bucketed the cache): two states with the
/// same key draw the same pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Key {
    /// arcs; with a picture of the collection the percent it shows
    lit: usize,
    available: bool,
    muted: bool,
    recording: Recording,
    mic_muted: bool,
    /// the frames of the picture and of the microphone
    frames: (usize, usize),
}

fn key_of(s: &AudioState, art: Option<&LevelArt>, frames: (usize, usize)) -> Key {
    let lit = match art.map(|a| a.seen(show(s))) {
        Some(Show::Level(part)) => (part * 100.0).round() as usize,
        Some(_) => 0,
        None => lit_arcs(s.volume, s.muted, s.available),
    };
    Key { lit, available: s.available, muted: s.muted, recording: s.recording, mic_muted: s.mic_muted, frames }
}

pub struct AudioItem {
    bounds: IRect,
    raster_of: Raster,
    style: Rc<AudioStyle>,
    state: Option<AudioState>,
    shown_key: Option<(Key, Rc<AudioStyle>)>,
    /// Rasterised pictures are keyed by both state and the colours used to paint them.
    cache: HashMap<(Key, Rc<AudioStyle>), Option<Pixmap>>,
    tooltip: String,
    lit: bool,
    art: Option<Rc<LevelArt>>,
    hover: bool,
    /// of the picture of the collection and of its microphone
    motion: [Motion; 2],
}

impl AudioItem {
    /// `picture`: the logical rectangle of the picture in the panel (layout `Slot.picture`).
    pub fn new(picture: impl Into<Placed>, dpr: f64, style: Rc<AudioStyle>) -> AudioItem {
        let art: Placed = picture.into();
        let (bounds, _) = picture_box(art, dpr);
        AudioItem { bounds, raster_of: Raster::new(&art, dpr), style, state: None, shown_key: None, cache: HashMap::new(), tooltip: String::new(), lit: false, art: None, hover: false, motion: Default::default() }
    }

    /// A picture of the collection in the place of the speaker (`None`: the speaker).
    pub fn with_art(mut self, art: Option<Rc<LevelArt>>) -> AudioItem {
        self.art = art;
        self
    }

    /// A new state from `data::pulse` (or the start). Answers with the device rectangle that looks different now.
    pub fn apply(&mut self, state: AudioState) -> Option<IRect> {
        if self.state == Some(state) {
            return None;
        }
        self.state = Some(state);
        self.tooltip = tooltip(&state);
        self.turn();
        self.redraw()
    }

    /// The movement of the pictures of the collection for the state of now.
    fn turn(&mut self) {
        let of = self.art.as_ref().zip(self.state);
        self.motion[0].set(of.and_then(|(art, s)| art.moves(show(&s), self.hover)));
        self.motion[1].set(of.filter(|(_, s)| records(s)).and_then(|(art, _)| art.mic_live.as_ref()?.moves()));
    }

    /// The picture of the state and the frames of now, when it is another one than on screen.
    fn redraw(&mut self) -> Option<IRect> {
        let state = self.state?;
        let frames = (self.motion[0].frame(), self.motion[1].frame());
        let key = (key_of(&state, self.art.as_deref(), frames), Rc::clone(&self.style));
        if self.shown_key.as_ref() == Some(&key) {
            return None;
        }
        self.shown_key = Some(key.clone());
        if !self.cache.contains_key(&key) {
            // a picture that shows every percent has a hundred of them: the few seen last are enough, with all frames of what moves
            let room = if self.motion.iter().any(|m| m.period_ms().is_some()) { 64 } else { 16 };
            if self.cache.len() >= room {
                self.cache.clear();
            }
            let picture = match &self.art {
                Some(art) => with_art(&self.style, art, &state, frames, (self.bounds.width() as u32, self.bounds.height() as u32)),
                None => self.raster_of.svg(&svg_for_state(&self.style, &state)),
            };
            self.cache.insert(key, picture);
        }
        Some(self.bounds)
    }

    /// The tooltip (`<tool>`); empty until the first state.
    pub fn tooltip(&self) -> &str {
        &self.tooltip
    }

    pub fn state(&self) -> Option<AudioState> {
        self.state
    }

    /// The SVG text on screen now (tests and the bench compare it with the original's `panel-audio.svg`).
    pub fn svg(&self) -> Option<String> {
        self.state.map(|s| svg_for_state(&self.style, &s))
    }

    /// The pixels on screen now at full opacity.
    pub fn picture(&self) -> Option<&Pixmap> {
        self.shown_key.as_ref().and_then(|k| self.cache.get(k)).and_then(Option::as_ref)
    }
}

impl Item for AudioItem {
    fn tooltip(&self, now: f64) -> Option<String> {
        let _ = now;
        Some(self.tooltip.clone()).filter(|t| !t.is_empty())
    }

    fn feed(&mut self, feed: &Feed, _now_ms: i64) -> Option<IRect> {
        match feed {
            Feed::Audio(state) => self.apply(*state),
            _ => None,
        }
    }

    fn set_hover(&mut self, hover: bool) -> Option<IRect> {
        self.hover = hover;
        self.turn();
        self.redraw()
    }

    fn tick_period_ms(&self) -> Option<u32> {
        self.motion.iter().filter_map(Motion::period_ms).min()
    }

    fn on_tick(&mut self, now_ms: i64) -> Option<IRect> {
        let moved = self.motion.each_mut().map(|m| m.tick(now_ms));
        if moved.contains(&true) { self.redraw() } else { None }
    }

    fn kind(&self) -> &str {
        "audio"
    }

    fn bounds(&self) -> IRect {
        self.bounds
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("audio", self.bounds)]
    }

    fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        if self.lit == lit {
            return None;
        }
        self.lit = lit;
        self.picture().is_some().then_some(self.bounds)
    }

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        let area = self.bounds.intersect(clip).clip_to((canvas.width(), canvas.height()));
        if area.is_empty() {
            return;
        }
        let Some(pm) = self.picture() else { return };
        let local = IntRect::from_xywh(area.x0 - self.bounds.x0, area.y0 - self.bounds.y0, area.width() as u32, area.height() as u32);
        let Some(part) = local.and_then(|r| pm.clone_rect(r)) else { return };
        // the GPU scene graph multiplies the texel by qt_Opacity per 8-bit channel (`vector::fade`), tiny-skia's opacity rounds otherwise
        // a muted picture is dimmed at rest like every item of the bar, so that the pointer over it is seen (owner 31.12: no exception)
        let part = crate::render::vector::fade(&part, crate::wayland::input::opacity(self.lit));
        let paint = PixmapPaint::default();
        canvas.draw_pixmap(area.x0, area.y0, part.as_ref(), &paint, Transform::identity(), None);
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// the wheel (IND:626-633)
// ---------------------------------------------------------------------------------------------------------------------

pub const KGLOBALACCEL: &str = "org.kde.kglobalaccel";
pub const KMIX_PATH: &str = "/component/kmix";
pub const COMPONENT_IFACE: &str = "org.kde.kglobalaccel.Component";

/// `steps = wheel.angleDelta.y / 120`: `if (steps)` then `steps > 0 ? "increase_volume" : "decrease_volume"`. 0 (and NaN) does nothing.
pub fn shortcut_for(steps: f64) -> Option<&'static str> {
    if steps.is_nan() || steps == 0.0 {
        None
    } else if steps > 0.0 {
        Some("increase_volume")
    } else {
        Some("decrease_volume")
    }
}

/// The call of one wheel event over `conn`; the reply (a method return) is awaited, an error is returned.
pub fn invoke_on(conn: &Connection, shortcut: &str) -> zbus::Result<()> {
    conn.call_method(Some(KGLOBALACCEL), KMIX_PATH, Some(COMPONENT_IFACE), "invokeShortcut", &(shortcut,))?;
    Ok(())
}

/// The volume keys: a thread with one session-bus connection (opened by the first wheel event, dropped after a failure, so the next
/// event reconnects). The event loop only queues the shortcut name; it never waits for the bus. One call per wheel event, in order.
pub struct VolumeKeys {
    tx: Sender<&'static str>,
}

impl VolumeKeys {
    pub fn start() -> VolumeKeys {
        VolumeKeys::start_with(crate::dbus::connect_session)
    }

    pub fn start_with(connect: impl Fn() -> zbus::Result<Connection> + Send + 'static) -> VolumeKeys {
        let (tx, rx) = mpsc::channel::<&'static str>();
        let started = thread::Builder::new().name("volume-keys".into()).spawn(move || {
            let mut conn: Option<Connection> = None;
            while let Ok(shortcut) = rx.recv() {
                let result = match conn.take() {
                    Some(c) => Ok(c),
                    None => connect(),
                }
                .and_then(|c| invoke_on(&c, shortcut).map(|()| c));
                match result {
                    Ok(c) => conn = Some(c),
                    Err(e) => log::warn("volume-action-unavailable", &[("shortcut", shortcut), ("error", &e.to_string())]),
                }
            }
        });
        if let Err(e) = started {
            log::warn("volume-action-unavailable", &[("error", &e.to_string())]);
        }
        VolumeKeys { tx }
    }

    /// One wheel event over the audio item (`Effect::Wheel`).
    pub fn wheel(&self, steps: f64) {
        if let Some(shortcut) = shortcut_for(steps) {
            let _ = self.tx.send(shortcut);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Rect as LRect;
    use crate::settings::pyvalue;

    fn theme() -> Value {
        pyvalue::parse(include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json")).expect("theme")
    }

    fn glyphs() -> Glyphs {
        Glyphs::diablo(
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/Diablo.ttf")),
            std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/DiabloCyr.ttf")),
        )
        .expect("fonts")
    }

    fn style() -> Rc<AudioStyle> {
        Rc::new(AudioStyle::new(AudioColors::from_look(&theme()).expect("colours"), MuteMark::Letter, &mut glyphs()))
    }

    fn state(volume: u32, muted: bool) -> AudioState {
        AudioState { available: true, source_available: true, volume, muted, mic: 50, mic_muted: false, recording: Recording::No, devices: 0, connection: 0 }
    }

    // parity: D2-193 D2-194 (arcs lit: <=33 one, <=66 two, else three; muted or unavailable none; volume 0 still one)
    #[test]
    fn arcs_are_lit_by_the_two_cutoffs() {
        let got: Vec<usize> = [0, 1, 33, 34, 66, 67, 100, 150].iter().map(|v| lit_arcs(*v, false, true)).collect();
        assert_eq!(got, [1, 1, 1, 2, 2, 3, 3, 3]);
        assert_eq!(lit_arcs(80, true, true), 0);
        assert_eq!(lit_arcs(80, false, false), 0);
    }

    // parity: D2-203..D2-206 (the tooltip describes available actions)
    #[test]
    fn the_tooltip_has_the_four_lines() {
        let tail = "Click: sound menu \u{b7} scroll: volume";
        assert_eq!(tooltip(&state(65, false)), format!("Volume: 65%\nMicrophone: 50%\n{tail}"));
        assert_eq!(tooltip(&AudioState { mic_muted: true, muted: true, recording: Recording::Yes, ..state(65, true) }), format!("Volume: muted\nMicrophone: muted\nRecording now\n{tail}"));
        assert_eq!(tooltip(&AudioState { recording: Recording::No, ..AudioState::unavailable() }), format!("Audio unavailable\n{tail}"));
        assert_eq!(tooltip(&AudioState::unavailable()), format!("Audio unavailable\nRecording: unknown\n{tail}"));
        assert_eq!(tooltip(&AudioState { recording: Recording::Unknown, ..state(65, false) }), format!("Volume: 65%\nMicrophone: 50%\nRecording: unknown\n{tail}"));
        assert_eq!(tooltip(&AudioState { recording: Recording::Yes, ..AudioState::unavailable() }), format!("Audio unavailable\nRecording now\n{tail}"));
    }

    // parity: G1-102 G1-103 (accent/light/muted/text of the look replace the tokens; a truthy item colour replaces `light` last)
    #[test]
    fn the_look_overrides_the_theme_tokens() {
        let plain = AudioColors::from_look(&theme()).expect("plain");
        assert_eq!((plain.foreground.as_str(), plain.muted.as_str(), plain.light.as_str()), ("#dfe8ee", "#5b6b76", "#48daf9"));
        let mut v = theme();
        if let Value::Object(entries) = &mut v {
            entries.push(("color".into(), Value::Str("#ff00ff".into())));
            for (k, val) in entries.iter_mut() {
                if k == "muted" {
                    *val = Value::Str("#445566".into());
                }
            }
        }
        let c = AudioColors::from_look(&v).expect("coloured");
        assert_eq!((c.light.as_str(), c.muted.as_str()), ("#ff00ff", "#445566"));
        assert_eq!(c.danger, "#ff5f57");
    }

    // parity: G1-105 (the cache is not blind to the colours: a new style paints the new colour)
    #[test]
    fn a_new_look_is_a_new_picture() {
        let s = state(80, false);
        let a = svg_for_state(&style(), &s);
        let mut colors = style().colors().clone();
        colors.light = "#ff00ff".into();
        let b = svg_for_state(&AudioStyle::new(colors, MuteMark::Letter, &mut glyphs()), &s);
        assert!(a.contains("#48daf9") && !a.contains("#ff00ff"));
        assert!(b.contains("#ff00ff") && !b.contains("#48daf9"));
    }

    #[test]
    fn microphone_is_always_visible_white_idle_red_recording_grey_and_struck_when_muted() {
        let style = style();
        let idle = svg_for_state(&style, &state(50, false));
        let active = svg_for_state(&style, &AudioState { recording: Recording::Yes, ..state(50, false) });
        let muted = svg_for_state(&style, &AudioState { recording: Recording::Yes, mic_muted: true, ..state(50, false) });
        assert!(idle.contains(&format!("stroke=\"{}\"", style.colors().foreground)));
        assert!(active.contains(&format!("stroke=\"{}\"", style.colors().danger)));
        assert!(muted.contains(&format!("<g fill=\"none\" stroke=\"{}\"", style.colors().muted)), "mute wins over recording");
        assert!(muted.contains("M20 46 44 15") && !active.contains("M20 46 44 15") && !idle.contains("M20 46 44 15"));
        let mut item = item();
        item.apply(state(50, false));
        let width = item.bounds().width();
        item.apply(AudioState { recording: Recording::Yes, ..state(50, false) });
        assert_eq!(item.bounds().width(), width);
    }

    // B4: "unknown" is drawn as the item's lost-source ink (muted), neither as idle (foreground) nor as recording (danger)
    #[test]
    fn an_unknown_recording_state_is_not_drawn_as_idle() {
        let style = style();
        let idle = svg_for_state(&style, &state(50, false));
        let unknown = svg_for_state(&style, &AudioState { recording: Recording::Unknown, ..state(50, false) });
        assert_ne!(idle, unknown);
        assert!(unknown.contains(&format!("stroke=\"{}\" stroke-linecap", style.colors().muted)));
        assert!(!unknown.contains(&style.colors().danger));
        assert_ne!(key_of(&state(50, false), None, (0, 0)), key_of(&AudioState { recording: Recording::Unknown, ..state(50, false) }, None, (0, 0)));
        let mut it = item();
        it.apply(state(50, false));
        assert!(it.apply(AudioState { recording: Recording::Unknown, ..state(50, false) }).is_some(), "the change repaints");
    }

    fn item() -> AudioItem {
        AudioItem::new(LRect { x: 100.0, y: 8.0, w: 86.0 / 1.4, h: 38.0 / 1.4 }, 1.4, style())
    }

    // parity: ITM-014 LAY-012 (the picture sits at its layout rectangle, compact opacity 0.62, lit 1.0; clip respected)
    #[test]
    fn the_picture_is_painted_at_its_rectangle_with_the_item_opacity() {
        let mut it = item();
        assert_eq!(it.bounds(), IRect::new(140, 11, 226, 49), "a node at x = 100 covers 140..226 (centres inside, GPU scene graph)");
        let mut empty = Pixmap::new(300, 70).expect("pixmap");
        it.paint_dynamic(&mut empty, IRect::new(0, 0, 300, 70));
        assert!(empty.data().iter().all(|b| *b == 0), "nothing before the first state");
        assert_eq!(it.apply(state(80, false)), Some(it.bounds()));
        let mut dim = Pixmap::new(300, 70).expect("pixmap");
        it.paint_dynamic(&mut dim, IRect::new(0, 0, 300, 70));
        let a = dim.data().chunks(4).map(|p| u32::from(p[3])).max().expect("pixels");
        assert!((150..=160).contains(&a), "0.62 of 255 is 158, got {a}");
        assert!(dim.data().chunks(4).enumerate().all(|(i, p)| p[3] == 0 || it.bounds().contains(&IRect::new((i % 300) as i32, (i / 300) as i32, (i % 300) as i32 + 1, (i / 300) as i32 + 1))));
        assert_eq!(it.set_lit(true), Some(it.bounds()));
        assert_eq!(it.set_lit(true), None);
        let mut lit = Pixmap::new(300, 70).expect("pixmap");
        it.paint_dynamic(&mut lit, IRect::new(0, 0, 300, 70));
        assert_eq!(lit.data().chunks(4).map(|p| u32::from(p[3])).max(), Some(255));
        let mut half = Pixmap::new(300, 70).expect("pixmap");
        it.paint_dynamic(&mut half, IRect::new(183, 0, 300, 70));
        assert!(half.data().chunks(4).enumerate().all(|(i, p)| p[3] == 0 || (i % 300) >= 183));
    }

    // parity: G1-106 D2-195 (no repaint for a state that draws the same: tooltip alone, volume inside one arc bucket, mic mute)
    #[test]
    fn only_a_visible_change_is_damage() {
        let mut it = item();
        assert!(it.apply(state(40, false)).is_some());
        assert_eq!(it.apply(state(40, false)), None, "same state");
        assert_eq!(it.apply(state(50, false)), None, "34..66: still two arcs; the number is in the tooltip only");
        assert!(it.tooltip().contains("Volume: 50%"));
        assert!(it.apply(AudioState { mic_muted: true, ..state(50, false) }).is_some(), "the muted microphone is struck through");
        assert!(it.apply(state(70, false)).is_some(), "third arc");
        assert!(it.apply(state(70, true)).is_some(), "mute mark");
        assert!(it.apply(AudioState { recording: Recording::Yes, ..state(70, true) }).is_some(), "microphone");
        assert!(it.apply(AudioState { recording: Recording::Yes, mic_muted: true, ..state(70, true) }).is_some(), "muted while recording: grey");
        assert!(it.apply(AudioState::unavailable()).is_some());
        assert_eq!(it.state(), Some(AudioState::unavailable()));
    }

    // parity: INP-016 (steps = angleDelta.y / 120: >0 up, <0 down, 0 nothing; one call per event, not per notch)
    #[test]
    fn the_wheel_picks_the_shortcut_by_sign() {
        assert_eq!(shortcut_for(1.0), Some("increase_volume"));
        assert_eq!(shortcut_for(3.0), Some("increase_volume"));
        assert_eq!(shortcut_for(0.5), Some("increase_volume"));
        assert_eq!(shortcut_for(-1.0), Some("decrease_volume"));
        assert_eq!(shortcut_for(-2.5), Some("decrease_volume"));
        assert_eq!(shortcut_for(0.0), None);
        assert_eq!(shortcut_for(f64::NAN), None);
    }

    #[test]
    fn a_muted_picture_of_the_collection_is_lit_by_the_pointer_like_any_item() {
        let art = LevelArt::plain(r#"{"how":"fill","height":44}"#, [0, 0, 200]);
        let whole = picture_with(&art);
        assert_eq!((whole.w, whole.h), (74.0, 44.0));
        let place = crate::layout::Rect { x: 0.0, y: 0.0, w: whole.w, h: whole.h };
        let mut item = AudioItem::new(place, 1.0, style()).with_art(Some(art));
        let brightest = |item: &mut AudioItem| {
            let mut canvas = Pixmap::new(74, 44).expect("canvas");
            item.paint_dynamic(&mut canvas, IRect::new(0, 0, 74, 44));
            canvas.pixel(60, 40).map(|p| (p.red(), p.blue()))
        };
        assert!(item.apply(state(50, false)).is_some());
        let on = brightest(&mut item);
        assert!(on.is_some_and(|(r, b)| r == 0 && b < 140), "{on:?}: at rest it is dimmed");
        assert!(item.apply(state(50, true)).is_some());
        let rest = brightest(&mut item);
        assert!(rest.is_some_and(|(r, b)| r == b && (1..255).contains(&r)), "{rest:?}: muted, at rest it is dimmed like any item");
        assert_eq!(item.set_lit(true), Some(item.bounds()));
        assert_eq!(brightest(&mut item), Some((255, 255)), "under the pointer it is at full brightness");
        assert_eq!(item.set_lit(false), Some(item.bounds()));
        assert_eq!(brightest(&mut item), rest, "the pointer gone, it is dimmed again");
        assert!(item.apply(state(70, true)).is_none(), "muted is muted");
    }
}
