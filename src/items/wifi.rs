//! The wifi item (step 2.3a, inventory ITM-005..: the link picture of the net block, D1): the Wi-Fi fan with the dBm level, the
//! cable, the dark "off" fan, and the phone glyph.
//!
//! Translation of `write_wifi_icon`, `ethernet_svg` and the picture half of `Link.markup` of `desktop/bin/netqd`. The SVG TEXT is
//! made here ([`wifi_svg`], [`ethernet_svg`]: equal to the originals' for every fixture case), rasterised through the Qt Quick `Image` path of `render::vector` ([`Raster`], `sourceSize` =
//! `round(logical * dpr)`) and painted over the static layer at the item's opacity (0.62, lit 1.0).
//!
//! * The fan carries a `<text>` (the dBm number, `font-family="Consolas"`, bold): `render::vector::svgtext` draws it as QtSvg does
//!   (the face fontconfig names for the family).
//! * The phone state (`kind` other than wired / Wi-Fi) is not a picture: the original's genmon printed `<txt>` markup and the
//!   indicator drew it as its fallback `Text` (LAY-009). [`WifiItem::fallback`] says what that text is; the layout / scene own its
//!   drawing and width, and [`WifiItem::picture`] is `None` then, so the layout reserves the text's width instead of 52 x 30.

use std::rc::Rc;

use tiny_skia::Pixmap;

use super::art::{self, LevelArt, Motion, Show, Wire};
use super::gpu::GpuColors;
use super::{Feed, Item, StaticCx};
use super::clock::{faded, picture_box, Placed, Raster};
use super::ping::PingArt;
use crate::data::netq::{Art, Frame, NetColors, PingView, TETHER, TETHER_FAMILY, TETHER_SIZE, Tone};
use crate::layout::{Picture, Rect as LRect};
use crate::render::frame::{IRect, blit_over};

/// `ETHERNET_SOURCE` below the sky-desktop share.
pub const ETHERNET_FILE: &str = "ethernet.svg";

/// Where `ethernet.svg` lives (D1-004): `$SKY_DESKTOP_SHARE`, else the installed copy `~/.local/share/sky-desktop`.
pub fn ethernet_path(env: impl Fn(&str) -> Option<String>) -> Option<std::path::PathBuf> {
    let share = match env("SKY_DESKTOP_SHARE").filter(|s| !s.is_empty()) {
        Some(s) => std::path::PathBuf::from(s),
        None => std::path::PathBuf::from(env("HOME").filter(|h| !h.is_empty())?).join(".local/share/sky-desktop"),
    };
    Some(share.join(ETHERNET_FILE))
}

/// `write_wifi_icon(signal, dbm, online, ping_colour)`: the fan as an SVG text. Python's `round` is half to even.
pub fn wifi_svg(colors: &NetColors, signal: Option<i64>, dbm: Option<i64>, online: bool, ping_colour: &str) -> String {
    let label = if online { dbm.map_or_else(|| "---".to_string(), |d| d.to_string()) } else { "off".to_string() };
    fan_svg(colors, signal, &label, online, ping_colour)
}

/// The fan with `label` over it (empty: none).
fn fan_svg(colors: &NetColors, signal: Option<i64>, label: &str, online: bool, ping_colour: &str) -> String {
    let signal = signal.map_or(0, |s| s.clamp(0, 100));
    let steps = 8i64;
    let lit = if online { (crate::settings::pyvalue::round_half_even(signal as f64 * steps as f64 / 100.0) as i64).clamp(1, steps) } else { 0 };
    // the canvas is the fan's own bounding box (x 2..54, y 3..33): the panel gap is measured from its ink
    let (cx, cy, radius) = (28.0f64, 33.0f64, 30.0f64);
    let (half, drop) = (0.866f64, 0.5f64);
    let sector = |r: f64, colour: &str| {
        let (x0, y0, x1) = (cx - half * r, cy - drop * r, cx + half * r);
        format!("<path d=\"M{} {} L{x0:.1} {y0:.1} A{r:.1} {r:.1} 0 0 1 {x1:.1} {y0:.1} Z\" fill=\"{colour}\"/>", fl(cx), fl(cy))
    };
    let divider = |r: f64| {
        let (x0, y0, x1) = (cx - half * r, cy - drop * r, cx + half * r);
        format!("<path d=\"M{x0:.1} {y0:.1} A{r:.1} {r:.1} 0 0 1 {x1:.1} {y0:.1}\" fill=\"none\" stroke=\"black\" stroke-width=\"0.7\"/>")
    };
    let lit_radius = radius * lit as f64 / steps as f64;
    let mut body = sector(radius, &colors.fan_dark);
    if lit > 0 {
        body.push_str(&sector(lit_radius, ping_colour));
    }
    for k in 1..steps {
        body.push_str(&divider(radius * k as f64 / steps as f64));
    }
    let text = format!("<text x=\"{}\" y=\"14\" text-anchor=\"middle\" font-family=\"{}\" font-size=\"13\" font-weight=\"700\" letter-spacing=\"0.1\"", fl(cx), colors.font);
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"52\" height=\"30\" viewBox=\"2 3 52 30\">\n  <mask id=\"unlit\" maskUnits=\"userSpaceOnUse\" x=\"0\" y=\"0\" width=\"56\" height=\"35\">\n    <rect width=\"56\" height=\"35\" fill=\"white\"/>{}\n  </mask>\n  {body}\n  {text} fill=\"black\">{label}</text>\n  {text} fill=\"{ping_colour}\" mask=\"url(#unlit)\">{label}</text>\n</svg>",
        sector(lit_radius, "black")
    )
}

/// Python's `str(float)` for the values that are whole numbers here (`28.0`).
fn fl(v: f64) -> String {
    format!("{v:?}")
}

/// `re.sub(r'\s(?:xmlns|viewBox|width|height)="[^"]*"', "", attrs)`
fn strip_attrs(attrs: &str) -> String {
    let bytes = attrs.as_bytes();
    let (mut out, mut i) = (String::new(), 0);
    'scan: while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            for name in ["xmlns", "viewBox", "width", "height"] {
                let rest = &attrs[i + 1..];
                if let Some(after) = rest.strip_prefix(name).and_then(|r| r.strip_prefix("=\""))
                    && let Some(close) = after.find('"')
                {
                    i += 1 + name.len() + 2 + close + 1;
                    continue 'scan;
                }
            }
        }
        let ch = attrs[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// `ethernet_svg(ping_colour)`: the 44 x 44 source inside the fan's 52 x 30 canvas. The source's own `<svg>` becomes a `<g>` carrying the
/// viewport as a transform (QtSvg drew nothing for an `<svg>` nested in an `<svg>`); `source` is the content of `ethernet.svg`.
pub fn ethernet_svg(source: &str, ping_colour: &str) -> Option<String> {
    // the root `color` attribute: the first ` color="..."` of the text
    let mut source = source.to_string();
    if let Some(at) = source.find(" color=\"") {
        let value_start = at + " color=\"".len();
        let close = source[value_start..].find('"')? + value_start;
        source.replace_range(at..=close, &format!(" color=\"{ping_colour}\""));
    }
    let start = source.find("<svg").filter(|s| source[s + 4..].starts_with(|c: char| !c.is_alphanumeric() && c != '_'))?;
    let end = start + source[start..].find('>')? + 1;
    let attrs = strip_attrs(&source[start + 4..end - 1]);
    let scale = 30.0 / 44.0;
    let tail = source.rfind("</svg>")?;
    let inner = source.get(end..tail)?;
    let group = format!("{}<g transform=\"translate(11 0) scale({scale:.6})\"{attrs}>{inner}</g>", &source[..start]);
    Some(format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"52\" height=\"30\" viewBox=\"0 0 52 30\">{group}</svg>"))
}

/// The picture an [`Art`] is, as SVG text (`None` for the phone: no picture; or when the cable's source file is missing).
pub fn art_svg(colors: &NetColors, art: &Art, tone: Tone, ethernet_source: Option<&str>) -> Option<String> {
    let ping = colors.hex(tone);
    match art {
        // `write_wifi_icon(None, None, online=False)`: the default `ping_colour` is ACCENT
        Art::Off => Some(wifi_svg(colors, None, None, false, &colors.accent)),
        Art::Fan { signal, dbm } => Some(wifi_svg(colors, *signal, *dbm, true, ping)),
        Art::Cable => ethernet_source.and_then(|s| ethernet_svg(s, ping)),
        Art::Phone => None,
    }
}

// ---------------------------------------------------------------------------------------------------------------
// rasterising
// ---------------------------------------------------------------------------------------------------------------

/// SVG text to premultiplied pixels of exactly `w` x `h` device px (the picture at device pixel ratio 1, `render::vector`: QtSvg
/// and QPainter's raster engine translated, the dBm number drawn from fontconfig's face for the family like QtSvg does). The panel
/// itself draws through [`Raster`], the Qt Quick `Image` path; this one is for callers that have only a device size.
pub fn rasterise(svg: &str, w: u32, h: u32) -> Option<Pixmap> {
    crate::render::vector::render_svg(svg.as_bytes(), (w, h)).ok()
}

// ---------------------------------------------------------------------------------------------------------------
// the item
// ---------------------------------------------------------------------------------------------------------------

/// The indicator's fallback `Text` (`<txt>` markup of the original): what the phone state shows instead of a picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Fallback {
    pub text: String,
    /// family of the span (`font_family`)
    pub family: &'static str,
    /// size of the span relative to the indicator's font (`size="140%"`)
    pub size: f64,
    /// `ACCENT`
    pub colour: String,
}

pub struct WifiItem {
    colors: NetColors,
    ethernet: Option<String>,
    bounds: IRect,
    raster_of: Raster,
    /// the logical rectangle the item was given: of the picture, in the phone state of its fallback text (`Slot.glyph`), which is drawn
    /// at its left edge
    slot: LRect,
    dpr: f64,
    art: Option<Art>,
    svg: Option<String>,
    raster: Option<Pixmap>,
    ready: Option<(bool, Pixmap)>,
    tooltip: String,
    lit: bool,
    natural: Option<Picture>,
    /// natural size the layout was made for
    laid_out: Option<Picture>,
    /// a picture of the collection in the place of the fan
    worn: Option<(Rc<LevelArt>, GpuColors)>,
    /// what it shows (`None`: the cable or the phone stands in its place), the text over it, and how it moves
    show: Option<Show>,
    label: Option<Pixmap>,
    hover: bool,
    motion: Motion,
    /// the strength of the signal is written on the icon
    dbm: bool,
    /// the ping is written on the icon in place of dBm
    ping: bool,
    /// the ping item's outlines for that
    digits: Option<PingArt>,
    /// how many times the picture was rasterised
    pub renders: u32,
}

impl WifiItem {
    /// `picture`: the logical rectangle of the picture (layout `Slot.picture`; natural size [`natural_picture`] = 52 x 30) or of the
    /// phone's glyph (`Slot.glyph`).
    /// `ethernet_source`: the content of `ethernet.svg` (`None`: the cable is not drawn).
    pub fn new(picture: impl Into<Placed>, dpr: f64, colors: NetColors, ethernet_source: Option<String>) -> WifiItem {
        let art: Placed = picture.into();
        let picture = art.picture;
        let (bounds, _) = picture_box(art, dpr);
        WifiItem { colors, ethernet: ethernet_source, bounds, raster_of: Raster::new(&art, dpr), slot: picture, dpr, art: None, svg: None, raster: None, ready: None, tooltip: String::new(), lit: false, natural: None, laid_out: None, worn: None, show: None, label: None, hover: false, motion: Motion::default(), dbm: true, ping: false, digits: None, renders: 0 }
    }

    /// A picture of the collection in the place of the fan, as full as the signal is strong (`None`: the fan). The cable and the phone
    /// stay as they are. `laid_out`: the picture the layout made room for.
    pub fn with_art(mut self, art: Option<Rc<LevelArt>>, laid_out: Option<Picture>) -> WifiItem {
        let c = &self.colors;
        let colours = GpuColors::of([&c.crit, &c.warn, &c.accent, &c.accent], &c.fan_dark);
        self.worn = art.zip(colours);
        self.laid_out = laid_out;
        self
    }

    /// Is the strength of the signal written on the icon (it is by default)?
    pub fn with_dbm(mut self, dbm: bool) -> WifiItem {
        self.dbm = dbm;
        self
    }

    /// Write the ping on the Wi-Fi icon in place of dBm (off by default).
    pub fn with_ping(mut self, ping: bool) -> WifiItem {
        self.ping = ping;
        self
    }

    /// The outlines the ping is written with inside a picture of the collection (the ping item's own, [`PingArt::inside`]); without
    /// them no ping is written there.
    pub fn with_digits(mut self, digits: Option<PingArt>) -> WifiItem {
        self.digits = digits;
        self
    }

    /// The ping inside the picture of the collection: its middle on the part `at` of the picture.
    fn ping_label(&mut self, view: &PingView, colour: &str, picture: Picture, at: (f64, f64)) -> Option<String> {
        let Picture { w, h, .. } = picture;
        let Some(digits) = self.digits.as_mut() else { return Some(String::new()) };
        let body = digits.inside(view, colour, (w * at.0, h * at.1), w);
        Some(format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\">{body}</svg>"))
    }

    fn number(&self, dbm: Option<i64>, ping: &PingView) -> String {
        if self.ping {
            match ping {
                PingView::Off => "off".to_string(),
                PingView::Measuring => "...".to_string(),
                PingView::Reading(now) => crate::data::netq::fmt(*now, true),
            }
        } else {
            dbm.map_or_else(|| "---".to_string(), |d| d.to_string())
        }
    }

    fn worn(&self) -> Option<&LevelArt> {
        self.worn.as_ref().map(|(art, _)| &**art)
    }

    /// A new pass of the loop: the device rectangle that looks different now (`None` when the picture is the same: the original
    /// wrote the SVG file only when its text changed, `write_changed`).
    pub fn apply(&mut self, frame: &Frame) -> Option<IRect> {
        self.tooltip = frame.wifi_tooltip.clone();
        let level = signal_level(&frame.art).filter(|_| self.worn.is_some());
        // no network at all is an empty picture, the weakest one is not
        let show = match &frame.art {
            Art::Cable => self.worn().and_then(LevelArt::cable).map(|_| {
                let wire = if frame.ping == PingView::Reading(None) {
                    Wire::Down
                } else {
                    match frame.ping_tone {
                        Tone::Warn => Wire::Slow,
                        Tone::Crit => Wire::Bad,
                        Tone::Accent | Tone::Dim => Wire::Good,
                    }
                };
                Show::Cable(wire)
            }),
            Art::Off => level.map(|_| Show::None),
            _ => level.map(|level| Show::Level(level.max(0.01))),
        };
        let svg = match (&frame.art, level) {
            _ if matches!(show, Some(Show::Cable(_))) => {
                let cable_number = self.worn().and_then(|art| art.cable_number.zip(art.cable()));
                match (self.ping, show, cable_number) {
                    (true, Some(Show::Cable(wire)), Some((at, picture))) if wire != Wire::Down => {
                        let colour = self.colors.hex(frame.ping_tone).to_string();
                        self.ping_label(&frame.ping, &colour, picture, at)
                    }
                    _ => Some(String::new()),
                }
            }
            (_, Some(_)) if !self.dbm && !self.ping => Some(String::new()),
            // the ping is written with the ping item's own digits, the strength stays the small text it was
            (Art::Fan { .. }, Some(_)) if self.ping => {
                let colour = self.colors.hex(frame.ping_tone).to_string();
                self.worn().map(LevelArt::natural).and_then(|natural| self.ping_label(&frame.ping, &colour, natural, (0.5, 0.5)))
            }
            (_, Some(_)) if self.ping => {
                let colour = self.colors.accent.clone();
                self.worn().map(LevelArt::natural).and_then(|natural| self.ping_label(&PingView::Off, &colour, natural, (0.5, 0.5)))
            }
            (Art::Fan { dbm, .. }, Some(_)) => self.worn().and_then(|art| self.label(&self.number(*dbm, &frame.ping), self.colors.hex(frame.ping_tone), art.natural(), (0.5, 0.5))),
            (_, Some(_)) => self.worn().and_then(|art| self.label("off", &self.colors.accent, art.natural(), (0.5, 0.5))),
            (Art::Fan { signal, dbm }, None) if self.ping => Some(fan_svg(&self.colors, *signal, &self.number(*dbm, &frame.ping), true, self.colors.hex(frame.ping_tone))),
            (Art::Fan { signal, .. }, None) if !self.dbm => Some(fan_svg(&self.colors, *signal, "", true, self.colors.hex(frame.ping_tone))),
            (Art::Off, None) if !self.dbm => Some(fan_svg(&self.colors, None, "", false, &self.colors.accent)),
            _ => art_svg(&self.colors, &frame.art, frame.ping_tone, self.ethernet.as_deref()),
        };
        self.natural = picture_of(&frame.art, self.worn());
        if self.laid_out.is_none() {
            self.laid_out = self.natural;
        }
        let unchanged = self.art.is_some() && show == self.show && svg == self.svg;
        self.art = Some(frame.art.clone());
        if unchanged {
            return None;
        }
        self.label = svg.as_deref().filter(|s| !s.is_empty()).and_then(|s| self.raster_of.svg(s));
        self.show = show;
        self.turn();
        let raster = self.compose();
        let changed = raster.is_some() || self.raster.is_some();
        self.svg = svg;
        self.raster = raster;
        self.ready = None;
        self.renders += 1;
        changed.then_some(self.bounds)
    }

    /// The picture on screen: the drawn one, or the frame of the collection's that is seen now under its text.
    fn compose(&self) -> Option<Pixmap> {
        let Some(((art, colours), show)) = self.worn.as_ref().zip(self.show) else { return self.label.clone() };
        let picture = art.drawn(show, self.motion.frame(), colours, self.bounds.width() as u32, self.bounds.height() as u32);
        match &self.label {
            Some(label) => picture.and_then(|p| art::under(label, &p, (0, 0))),
            None => picture,
        }
    }

    /// The movement of the picture for what it shows now; is another frame of it seen than before?
    fn turn(&mut self) -> bool {
        let moves = self.worn.as_ref().zip(self.show).and_then(|((art, _), show)| art.moves(show, self.hover));
        self.motion.set(moves)
    }

    fn redrawn(&mut self) -> Option<IRect> {
        self.raster = self.compose();
        self.ready = None;
        Some(self.bounds)
    }

    /// The strength in dBm over the picture, in the colour of the ping as on the fan, with a dark edge.
    fn label(&self, label: &str, colour: &str, picture: Picture, at: (f64, f64)) -> Option<String> {
        let Picture { w, h, .. } = picture;
        let text = |dx: f64, dy: f64, fill: &str| {
            format!("<text x=\"{:?}\" y=\"{:?}\" text-anchor=\"middle\" font-family=\"{}\" font-size=\"15\" font-weight=\"700\" fill=\"{fill}\">{label}</text>", w * at.0 + dx, h * at.1 + 5.0 + dy, self.colors.font)
        };
        let edge: String = [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)].iter().map(|(dx, dy)| text(*dx, *dy, "black")).collect();
        Some(format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\">{edge}{}</svg>", text(0.0, 0.0, colour)))
    }

    /// `<tool>` of `netq-wifi.txt`: the link line and `Click: Wi-Fi networks`; empty until the first pass.
    pub fn tooltip(&self) -> &str {
        &self.tooltip
    }

    /// The natural picture of the state on screen (`None` for the phone and before the first pass).
    pub fn picture(&self) -> Option<Picture> {
        self.natural
    }

    /// The state changed the picture's natural size since the layout was made (the phone has none): the scene lays the panel out again
    /// and builds a new item from the last frame (the slot keeps its rectangle until then).
    pub fn needs_relayout(&self) -> bool {
        self.art.is_some() && self.natural != self.laid_out
    }

    /// The indicator's fallback text while the state is the phone.
    pub fn fallback(&self) -> Option<Fallback> {
        (self.art == Some(Art::Phone)).then(|| Fallback { text: TETHER.to_string(), family: TETHER_FAMILY, size: TETHER_SIZE, colour: self.colors.accent.clone() })
    }

    /// The SVG text on screen (tests and the bench compare it with the original's `panel-wifi.svg` / `panel-ethernet.svg`).
    pub fn svg(&self) -> Option<&str> {
        self.svg.as_deref()
    }

    /// The picture on screen (premultiplied RGBA, before the item's opacity).
    pub fn drawn(&self) -> Option<&Pixmap> {
        self.raster.as_ref()
    }
}

/// How strong the signal is in this state (0…1), `None` for what is no Wi-Fi.
fn signal_level(art: &Art) -> Option<f64> {
    match art {
        Art::Off => Some(0.0),
        Art::Fan { signal, .. } => Some(signal.map_or(0, |s| s.clamp(0, 100)) as f64 / 100.0),
        Art::Cable | Art::Phone => None,
    }
}

/// The natural picture of a state, `None` for the phone; `worn`: the set in the place of the fan and, when it has one, of the cable.
pub fn picture_of(art: &Art, worn: Option<&LevelArt>) -> Option<Picture> {
    match (art, worn) {
        (Art::Phone, _) => None,
        (Art::Off | Art::Fan { .. }, Some(worn)) => Some(worn.natural()),
        (Art::Cable, Some(worn)) => Some(worn.cable().unwrap_or_else(natural_picture)),
        _ => Some(natural_picture()),
    }
}

/// The natural picture of the fan and the cable: `ceil(svg width, height)` = 52 x 30 reference px.
pub fn natural_picture() -> Picture {
    Picture { w: 52.0, h: 30.0, svg: true }
}

impl Item for WifiItem {
    fn tooltip(&self, now: f64) -> Option<String> {
        let _ = now;
        Some(self.tooltip().to_string()).filter(|t| !t.is_empty())
    }

    /// The phone state has no picture: the indicator's fallback `Text` (U+F011C of the Nerd Font at 140 % of the panel font, accent) is
    /// drawn into the static layer, vertically centred in the item band. The scene is built again whenever the state changes between
    /// the fan and the phone, so the static layer is always the right one. (Deviation M-int-3: it keeps its 0.62 opacity under the pointer.)
    fn paint_static(&mut self, cx: &mut StaticCx<'_>) {
        let Some(fb) = self.fallback() else { return };
        let Some(engine) = cx.text.as_deref_mut() else { return };
        let colour = crate::theme::parse_hex(&fb.colour).map_or([0, 0, 0, 255], |c| [c.0, c.1, c.2, 255]);
        let style = super::live::Live::fallback_style(self.dpr, colour);
        let run = engine.shape(&fb.text, &style);
        let y = crate::layout::SLOT_Y + (crate::layout::SLOT_H - run.height) / 2.0;
        engine.draw(cx.layer, &run, &style, self.slot.x, y, crate::render::text::Raster::Freetype);
    }


    fn feed(&mut self, feed: &Feed, _now_ms: i64) -> Option<IRect> {
        match feed {
            Feed::Net(frame) => self.apply(frame),
            _ => None,
        }
    }

    /// The vessel and the cable have different sizes; the phone, which has no picture, is a fact of the scene (`Dynamic`).
    fn needs_relayout(&self) -> bool {
        self.worn.is_some() && self.natural.is_some() && WifiItem::needs_relayout(self)
    }

    fn kind(&self) -> &str {
        "wifi"
    }

    fn bounds(&self) -> IRect {
        self.bounds
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("wifi", self.bounds)]
    }

    fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        if self.lit == lit {
            return None;
        }
        self.lit = lit;
        self.ready = None;
        Some(self.bounds)
    }

    fn set_hover(&mut self, hover: bool) -> Option<IRect> {
        self.hover = hover;
        if self.turn() { self.redrawn() } else { None }
    }

    fn tick_period_ms(&self) -> Option<u32> {
        self.motion.period_ms()
    }

    fn on_tick(&mut self, now_ms: i64) -> Option<IRect> {
        if self.motion.tick(now_ms) { self.redrawn() } else { None }
    }

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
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
pub(super) mod tests {
    use super::*;

    const THEME: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop/theme.json");

    pub(in crate::items) fn frame(art: Art) -> Frame {
        Frame {
            art,
            link_tip: String::new(),
            ping_tone: Tone::Accent,
            ping: crate::data::netq::PingView::Off,
            verdict: String::new(),
            tooltip: String::new(),
            wifi_tooltip: "x\nClick: Wi-Fi networks".into(),
            json: String::new(),
            iface: None,
            gateway: None,
            internet: None,
            router: None,
            speed: None,
        }
    }

    fn colors() -> NetColors {
        NetColors::from_theme(&std::fs::read_to_string(THEME).expect("theme")).expect("colours")
    }

    /// The ping item's outlines at the panel's size (`Diablo 18` at 96 dpi).
    fn digits() -> Option<PingArt> {
        let fonts = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/");
        let glyphs = crate::render::glyphs::Glyphs::diablo(std::path::Path::new(&format!("{fonts}Diablo.ttf")), std::path::Path::new(&format!("{fonts}DiabloCyr.ttf"))).expect("fonts");
        Some(PingArt::new(glyphs, colors(), "Diablo 18", 96.0).expect("digits"))
    }

    #[test]
    fn the_ping_inside_a_picture_has_the_size_and_the_letters_of_the_ping_item() {
        let mut art = digits().expect("digits");
        let item_cap = art.reading_svg(Some(5.0));
        // a sphere 60 px wide has room for two cells: the item's own scale
        let wide = art.inside(&PingView::Reading(Some(56.0)), "#48daf9", (30.0, 30.0), 60.0);
        let scale_of = |svg: &str| svg.split("scale(").nth(1).and_then(|s| s.split(' ').next()).map(str::to_string).expect("scale");
        assert_eq!(scale_of(&wide), scale_of(&item_cap), "the same size as on the ping item");
        assert!(wide.contains("stroke=\"#0c0806\"") && wide.contains("fill=\"#48daf9\""), "a dark edge under the ping's colour: {wide}");
        // two digits stand with their middle on the place
        let xs: Vec<f64> = wide.split("translate(").skip(1).filter_map(|s| s.split(' ').next()?.parse().ok()).collect();
        assert_eq!(xs.len(), 4, "two digits, each in the edge and in the colour");
        assert!(xs[0] < 30.0 && xs[1] > xs[0], "{xs:?}");
        // a staff 14 px wide has not: the digits shrink to 66 % of its width
        let narrow = art.inside(&PingView::Reading(Some(56.0)), "#48daf9", (7.0, 30.0), 14.0);
        assert!(scale_of(&narrow).parse::<f64>().expect("number") < scale_of(&wide).parse::<f64>().expect("number"));
        // a lost probe is the dash, measuring the three dots, off the word
        assert_eq!(art.inside(&PingView::Reading(None), "#ff5f57", (30.0, 30.0), 60.0).matches("<rect").count(), 2);
        assert_eq!(art.inside(&PingView::Measuring, "#5b6b76", (30.0, 30.0), 60.0).matches("<circle").count(), 6);
        assert_eq!(art.inside(&PingView::Off, "#5b6b76", (30.0, 30.0), 60.0).matches("<path").count(), 6, "o, f, f twice");
    }

    #[test]
    fn the_fan_lights_one_step_at_least_and_none_when_offline() {
        let c = colors();
        let on = wifi_svg(&c, None, Some(-90), true, &c.accent);
        assert!(on.contains("fill=\"#48daf9\"/>") && on.contains("L24.8 31.1"), "lit 1 of 8 for signal None: {on}");
        let off = wifi_svg(&c, Some(80), Some(-40), false, &c.accent);
        assert!(off.contains(">off</text>") && !off.contains("fill=\"#48daf9\"/><path"), "{off}");
        assert!(wifi_svg(&c, Some(50), None, true, &c.accent).contains(">---</text>"));
    }

    // parity: D1-004
    #[test]
    fn the_cable_source_is_found_like_the_original_finds_its_share() {
        let env = |share: Option<&'static str>| move |k: &str| match k {
            "SKY_DESKTOP_SHARE" => share.map(str::to_string),
            "HOME" => Some("/home/x".to_string()),
            _ => None,
        };
        assert_eq!(ethernet_path(env(Some("/s"))), Some("/s/ethernet.svg".into()));
        assert_eq!(ethernet_path(env(None)), Some("/home/x/.local/share/sky-desktop/ethernet.svg".into()));
    }

    #[test]
    fn strip_attrs_removes_xmlns_viewbox_width_height_only() {
        assert_eq!(strip_attrs(" xmlns=\"a\" viewBox=\"0 0 1 1\" width=\"44\" height=\"44\" fill=\"none\" xmlns:x=\"b\""), " fill=\"none\" xmlns:x=\"b\"");
    }

    #[test]
    fn a_set_with_a_cable_shows_it_and_the_level_comes_back_after_it() {
        let set = LevelArt::plain_with_cable(r#"{"how":"fill","height":20}"#, [0, 0, 200], [200, 0, 0]);
        assert_eq!(picture_of(&Art::Cable, Some(&set)).map(|p| (p.w, p.h)), Some((8.0, 20.0)));
        assert_eq!(picture_of(&Art::Cable, Some(&LevelArt::plain(r#"{"how":"fill"}"#, [0; 3]))), Some(natural_picture()), "the drawn cable");
        let slot = picture_of(&Art::Off, Some(&set)).expect("set");
        // nothing is written on the icon: the text does not tell the states apart
        let mut item = WifiItem::new(LRect { x: 0.0, y: 0.0, w: slot.w, h: slot.h }, 1.0, colors(), None).with_art(Some(set), Some(slot)).with_dbm(false);
        let fan = frame(Art::Fan { signal: Some(100), dbm: None });
        let red = |item: &WifiItem| item.drawn().map(|p| p.data()[0]);
        assert!(item.apply(&fan).is_some() && red(&item) == Some(0));
        assert!(item.apply(&frame(Art::Cable)).is_some() && red(&item) == Some(200));
        assert_eq!(item.apply(&frame(Art::Cable)), None);
        assert!(Item::needs_relayout(&item), "it has a width of its own");
        assert!(item.apply(&fan).is_some() && red(&item) == Some(0));
    }

    #[test]
    fn the_cable_shows_the_probe_and_places_its_number() {
        let mut set = LevelArt::plain_with_cable(r#"{"how":"fill","height":20}"#, [0, 0, 200], [200, 0, 0]);
        Rc::get_mut(&mut set).expect("one owner").cable_number = Some((0.3, 0.8));
        let natural = picture_of(&Art::Cable, Some(&set)).expect("cable");
        let slot = LRect { x: 0.0, y: 0.0, w: natural.w, h: natural.h };
        let mut item = WifiItem::new(slot, 1.0, colors(), None).with_art(Some(set.clone()), Some(natural)).with_ping(true).with_digits(digits());
        let mut f = frame(Art::Cable);
        f.ping = PingView::Reading(Some(5.0));
        assert!(item.apply(&f).is_some());
        let good = item.drawn().expect("good cable").data().to_vec();
        let svg = item.svg().expect("number");
        // the ping item's own digits with their middle on the place the set names, never a small text
        let inside = digits().expect("digits").inside(&f.ping, &colors().accent, (natural.w * 0.3, natural.h * 0.8), natural.w);
        assert!(svg.contains(&inside) && !svg.contains("<text"), "{svg}");
        let unwritten = WifiItem::new(slot, 1.0, colors(), None).with_art(Some(set.clone()), Some(natural)).with_ping(true);
        let mut unwritten = unwritten;
        unwritten.apply(&f);
        assert_eq!(unwritten.svg(), Some(""), "without the outlines nothing is written: no other letters stand in for them");
        f.ping_tone = Tone::Warn;
        assert_eq!(item.apply(&f), Some(item.bounds), "the wire state changes");
        f.ping_tone = Tone::Crit;
        assert_eq!(item.apply(&f), Some(item.bounds), "the wire state changes again");
        f.ping = PingView::Reading(None);
        assert!(item.apply(&f).is_some());
        assert_ne!(item.drawn().expect("down cable").data(), good);
        assert_eq!(item.svg(), Some(""), "a failed probe has no number");

        let mut no_ping = WifiItem::new(slot, 1.0, colors(), None).with_art(Some(set), Some(natural));
        no_ping.apply(&frame(Art::Cable));
        assert_eq!(no_ping.svg(), Some(""));
        let bare = LevelArt::plain_with_cable(r#"{"how":"fill","height":20}"#, [0, 0, 200], [200, 0, 0]);
        let mut no_place = WifiItem::new(slot, 1.0, colors(), None).with_art(Some(bare), Some(natural)).with_ping(true);
        no_place.apply(&frame(Art::Cable));
        assert_eq!(no_place.svg(), Some(""));
    }

    #[test]
    fn the_vessel_shows_the_signal_and_gives_its_place_to_the_cable() {
        let vessel = LevelArt::plain(r#"{"how":"fill","height":52.5}"#, [0, 0, 200]);
        let slot = picture_of(&Art::Off, Some(&vessel)).expect("vessel");
        let mut item = WifiItem::new(LRect { x: 0.0, y: 0.0, w: slot.w, h: slot.h }, 1.0, colors(), None).with_art(Some(vessel), Some(slot));
        assert!(!Item::needs_relayout(&item), "nothing is known yet");
        let fan = |signal| frame(Art::Fan { signal: Some(signal), dbm: Some(-52) });
        // the column at the left edge, away from the number
        let blue = |item: &WifiItem| {
            let art = item.raster.as_ref().expect("picture");
            (0..art.height()).filter(|y| art.pixel(1, *y).is_some_and(|p| p.blue() > 150)).count()
        };
        assert!(item.apply(&fan(100)).is_some());
        let full = blue(&item);
        assert!(item.apply(&fan(50)).is_some(), "the same number over less mana is another picture");
        assert!(full >= 50 && blue(&item).abs_diff(full / 2) <= 1, "{full} {}", blue(&item));
        assert!(item.apply(&fan(50)).is_none(), "nothing changed");
        assert!(!Item::needs_relayout(&item));
        item.apply(&frame(Art::Off));
        assert_eq!((blue(&item), Item::needs_relayout(&item)), (0, false));
        item.apply(&frame(Art::Cable));
        assert!(Item::needs_relayout(&item), "the cable is wider than the vessel");
    }

    #[test]
    fn without_the_number_a_change_of_dbm_alone_draws_nothing() {
        let place = LRect { x: 0.0, y: 0.0, w: 52.0, h: 30.0 };
        let fan = |dbm| frame(Art::Fan { signal: Some(70), dbm: Some(dbm) });
        for art in [None, Some(LevelArt::plain(r#"{"how":"fill","height":30}"#, [0, 0, 200]))] {
            let natural = picture_of(&Art::Off, art.as_deref());
            let mut plain = WifiItem::new(place, 1.0, colors(), None).with_art(art.clone(), natural).with_dbm(false);
            assert!(plain.apply(&fan(-52)).is_some());
            assert!(!plain.svg().unwrap_or("").contains("-52"), "no number");
            assert!(plain.apply(&fan(-61)).is_none(), "nothing to see");
            let mut numbered = WifiItem::new(place, 1.0, colors(), None).with_art(art, natural);
            numbered.apply(&fan(-52));
            assert!(numbered.svg().unwrap_or("").contains("-52") && numbered.apply(&fan(-61)).is_some());
        }
    }

    #[test]
    fn ping_takes_the_place_of_dbm_on_the_fan_and_collection_picture() {
        let picture = LevelArt::plain(r#"{"how":"fill","height":30}"#, [0, 0, 200]);
        for art in [None, Some(picture)] {
            let natural = picture_of(&Art::Off, art.as_deref());
            let slot = natural.expect("Wi-Fi picture");
            let place = LRect { x: 0.0, y: 0.0, w: slot.w, h: slot.h };
            let worn = art.is_some();
            let mut item = WifiItem::new(place, 1.0, colors(), None).with_art(art, natural).with_ping(true).with_dbm(false).with_digits(digits());
            for (ping, label) in [
                (PingView::Reading(Some(23.4)), "23"),
                (PingView::Reading(Some(250.0)), "00"),
                (PingView::Measuring, "..."),
                (PingView::Off, "off"),
                (PingView::Reading(None), "—"),
            ] {
                let mut f = frame(Art::Fan { signal: Some(70), dbm: Some(-52) });
                f.ping = ping;
                assert_eq!(item.apply(&f), Some(item.bounds), "{label} changes the fan");
                let svg = item.svg().expect("label SVG");
                assert!(!svg.contains(">-52</text>"), "ping wins over dBm");
                if worn {
                    // on a picture of the collection: the ping item's own digits in the middle, in the colour of the ping
                    let inside = digits().expect("digits").inside(&f.ping, colors().hex(f.ping_tone), (slot.w / 2.0, slot.h / 2.0), slot.w);
                    assert!(svg.contains(&inside) && !svg.contains("<text"), "{label}: {svg}");
                } else {
                    assert!(svg.contains(&format!(">{label}</text>")), "{label}: {svg}");
                }
            }
        }
    }

    #[test]
    fn ping_text_controls_damage_and_rasterisation() {
        let picture = LevelArt::plain(r#"{"how":"fill","height":30}"#, [0, 0, 200]);
        for art in [None, Some(picture)] {
            let natural = picture_of(&Art::Off, art.as_deref());
            let slot = natural.expect("Wi-Fi picture");
            let mut item = WifiItem::new(LRect { x: 0.0, y: 0.0, w: slot.w, h: slot.h }, 1.0, colors(), None).with_art(art, natural).with_ping(true).with_digits(digits());
            let mut f = frame(Art::Fan { signal: Some(70), dbm: Some(-52) });
            f.ping = PingView::Reading(Some(23.4));
            assert_eq!(item.apply(&f), Some(item.bounds));
            let renders = item.renders;
            f.art = Art::Fan { signal: Some(70), dbm: Some(-61) };
            assert_eq!(item.apply(&f), None, "dBm alone does not change the label");
            assert_eq!(item.renders, renders);
            f.ping = PingView::Reading(Some(24.0));
            assert_eq!(item.apply(&f), Some(item.bounds));
            assert_eq!(item.renders, renders + 1);
        }
    }

    #[test]
    #[ignore = "gallery"]
    fn gallery_ping() {
        use crate::wayland::gallery;
        let dpr = gallery::DPR;
        let picture = LevelArt::plain(r#"{"how":"fill","height":30}"#, [0, 0, 200]);
        let mut canvas = Pixmap::new((660.0 * dpr) as u32, (50.0 * dpr) as u32).expect("canvas");
        canvas.fill(tiny_skia::Color::from_rgba8(5, 8, 11, 255));
        let whole = IRect::new(0, 0, canvas.width() as i32, canvas.height() as i32);
        for (i, art) in [None, Some(picture)].into_iter().enumerate() {
            for (j, ping) in [
                None,
                Some(PingView::Reading(Some(23.4))),
                Some(PingView::Reading(Some(250.0))),
                Some(PingView::Measuring),
            ].into_iter().enumerate() {
                let natural = picture_of(&Art::Off, art.as_deref()).expect("Wi-Fi picture");
                let slot = LRect { x: 10.0 + 80.0 * (i * 4 + j) as f64, y: (50.0 - natural.h) / 2.0, w: natural.w, h: natural.h };
                let mut item = WifiItem::new(slot, dpr, colors(), None).with_art(art.clone(), Some(natural)).with_ping(ping.is_some()).with_digits(digits());
                let mut f = frame(Art::Fan { signal: Some(70), dbm: Some(-52) });
                if let Some(ping) = ping { f.ping = ping; }
                item.apply(&f);
                let svg = item.svg().expect("gallery SVG");
                let (w, h) = (item.bounds.width() as u32, item.bounds.height() as u32);
                let label = rasterise(svg, w, h).expect("gallery label");
                let raster = if let Some((art, colours)) = &item.worn {
                    let picture = art.drawn(Show::Level(0.7), 0, colours, w, h).expect("gallery picture");
                    art::under(&label, &picture, (0, 0)).expect("gallery composite")
                } else {
                    label
                };
                blit_over(&mut canvas, &raster, item.bounds.x0, item.bounds.y0, whole);
            }
        }
        gallery::save(Some(canvas), "bar", "wifi-ping");
        if let Some(path) = std::env::var_os("GALLERY_WIFI_SET") {
            let path = std::path::PathBuf::from(path);
            let id = path.file_name().and_then(|n| n.to_str()).expect("set id");
            let kind = path.parent().expect("wifi folder");
            assert_eq!(kind.file_name().and_then(|n| n.to_str()), Some("wifi"));
            let root = kind.parent().expect("bar folder");
            art::set::Folder::at(path.clone(), "wifi").open().expect("wifi set");
            let art = art::BarArt::load(root, |kind| (kind == "wifi").then(|| id.to_string())).level("wifi").expect("cable set");
            let natural = art.cable().expect("cable picture");
            let cable_dpr = 2.25;
            let gap = 24.0;
            let level = art.natural();
            let cell = natural.w.max(level.w);
            let logical_w = 16.0 * cell + 17.0 * gap;
            let logical_h = natural.h.max(level.h) + 2.0 * gap;
            let mut cable = Pixmap::new((logical_w * cable_dpr).round() as u32, (logical_h * cable_dpr).round() as u32).expect("canvas");
            cable.fill(tiny_skia::Color::from_rgba8(5, 8, 11, 255));
            let whole = IRect::new(0, 0, cable.width() as i32, cable.height() as i32);
            let air = Art::Fan { signal: Some(70), dbm: Some(-52) };
            for (i, (shown, tone, ping, numbered, second)) in [
                (Art::Cable, Tone::Accent, PingView::Reading(Some(23.0)), false, false),
                (Art::Cable, Tone::Warn, PingView::Reading(Some(250.0)), false, false),
                (Art::Cable, Tone::Crit, PingView::Reading(Some(900.0)), false, false),
                (Art::Cable, Tone::Dim, PingView::Reading(None), false, false),
                (Art::Cable, Tone::Dim, PingView::Reading(None), false, true),
                (Art::Cable, Tone::Accent, PingView::Reading(Some(5.0)), true, false),
                (Art::Cable, Tone::Accent, PingView::Reading(Some(23.0)), true, false),
                (Art::Cable, Tone::Warn, PingView::Reading(Some(87.0)), true, false),
                (Art::Cable, Tone::Crit, PingView::Reading(Some(250.0)), true, false),
                (air.clone(), Tone::Accent, PingView::Reading(Some(6.0)), true, false),
                (air.clone(), Tone::Accent, PingView::Reading(Some(23.0)), true, false),
                (air.clone(), Tone::Warn, PingView::Reading(Some(87.0)), true, false),
                (air.clone(), Tone::Crit, PingView::Reading(Some(250.0)), true, false),
                (air.clone(), Tone::Crit, PingView::Reading(None), true, false),
                (air.clone(), Tone::Dim, PingView::Measuring, true, false),
                (Art::Off, Tone::Dim, PingView::Off, true, false),
            ].into_iter().enumerate() {
                let natural = if shown == Art::Cable { natural } else { level };
                let slot = LRect { x: gap + i as f64 * (cell + gap), y: gap, w: natural.w, h: natural.h };
                let mut item = WifiItem::new(slot, cable_dpr, colors(), None).with_art(Some(art.clone()), Some(natural)).with_ping(numbered).with_dbm(false).with_digits(digits());
                let mut f = frame(shown);
                f.ping_tone = tone;
                f.ping = ping;
                item.apply(&f);
                if second && let Some(ms) = Item::tick_period_ms(&item) {
                    Item::on_tick(&mut item, i64::from(ms));
                }
                // (the item's own rasteriser of the number draws only inside a window: here the number is laid over by hand, as above)
                let frame = item.drawn().expect("cable frame").clone();
                let frame = match item.svg().filter(|svg| !svg.is_empty()) {
                    Some(svg) => art::under(&rasterise(svg, frame.width(), frame.height()).expect("number"), &frame, (0, 0)).expect("numbered cable"),
                    None => frame,
                };
                blit_over(&mut cable, &frame, item.bounds.x0, item.bounds.y0, whole);
            }
            gallery::save(Some(cable), "bar", "wifi-cable");
        }
    }

    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
    fn the_phone_has_no_picture_and_a_fallback_text() {
        let c = colors();
        let mut item = WifiItem::new(LRect { x: 100.0, y: 4.0, w: 52.0 / 1.4, h: 30.0 / 1.4 }, 1.4, c.clone(), None);
        assert!(!item.needs_relayout() && item.fallback().is_none());
        assert!(item.apply(&frame(Art::Fan { signal: Some(70), dbm: Some(-52) })).is_some());
        assert_eq!(item.picture(), Some(natural_picture()));
        assert!(item.apply(&frame(Art::Fan { signal: Some(70), dbm: Some(-52) })).is_none(), "same text, no damage");
        assert!(item.apply(&frame(Art::Phone)).is_some(), "the fan disappears");
        assert!(item.needs_relayout() && item.picture().is_none());
        assert_eq!(item.fallback().map(|f| f.text), Some(TETHER.to_string()));
        assert!(item.apply(&frame(Art::Phone)).is_none());
        assert!(item.apply(&frame(Art::Fan { signal: Some(70), dbm: Some(-52) })).is_some());
        assert!(!item.needs_relayout());
        assert_eq!(item.tooltip(), "x\nClick: Wi-Fi networks");
    }
}
