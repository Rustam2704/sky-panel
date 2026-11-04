//! The wifi item (step 2.3a, inventory ITM-005..: the link picture of the net block, D1): the Wi-Fi fan with the dBm level, the
//! cable, the dark "off" fan, and the phone glyph.
//!
//! Translation of `write_wifi_icon`, `ethernet_svg` and the picture half of `Link.markup` of `desktop/bin/netqd`. The SVG TEXT is
//! made here ([`wifi_svg`], [`ethernet_svg`]: equal to the originals' for every fixture case), rasterised by [`rasterise`] at the
//! device size of the plasmoid's `Image { sourceSize }` and painted over the static layer at the item's opacity (0.62, lit 1.0).
//!
//! * The fan carries a `<text>` (the dBm number, `font-family="Consolas"`, bold): usvg draws text only from a font database, so
//!   [`rasterise`] gives resvg one that holds the face fontconfig names for the family. Step 2.R swaps the body of that ONE function.
//! * The phone state (`kind` other than wired / Wi-Fi) is not a picture: the original's genmon printed `<txt>` markup and the
//!   indicator drew it as its fallback `Text` (LAY-009). [`WifiItem::fallback`] says what that text is; the layout / scene own its
//!   drawing and width, and [`WifiItem::picture`] is `None` then, so the layout reserves the text's width instead of 52 x 30.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use tiny_skia::Pixmap;

use super::Item;
use super::clock::{faded, picture_box};
use crate::data::netq::{Art, Frame, NetColors, TETHER, TETHER_FAMILY, TETHER_SIZE, Tone};
use crate::layout::{Picture, Rect as LRect};
use crate::render::frame::{IRect, blit_over};
use crate::settings::{FcMatch, SystemFcMatch};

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
    let label = if !online {
        "off".to_string()
    } else {
        dbm.map_or_else(|| "---".to_string(), |d| d.to_string())
    };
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

/// Font databases per family (fontconfig is asked once per family: `fc-match` for the regular and the bold face).
fn font_db(family: &str) -> Arc<resvg::usvg::fontdb::Database> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<resvg::usvg::fontdb::Database>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let Ok(mut map) = cache.lock() else { return Arc::new(resvg::usvg::fontdb::Database::new()) };
    map.entry(family.to_string())
        .or_insert_with(|| {
            let mut db = resvg::usvg::fontdb::Database::new();
            for pattern in [family.to_string(), format!("{family}:bold")] {
                match SystemFcMatch.file_of(&pattern) {
                    Ok(file) if !file.is_empty() => {
                        if let Err(e) = db.load_font_file(&file) {
                            crate::log::error("net-font", &[("file", &file), ("error", &e.to_string())]);
                        }
                    }
                    other => crate::log::error("net-font", &[("pattern", &pattern), ("error", &format!("{other:?}"))]),
                }
            }
            Arc::new(db)
        })
        .clone()
}

/// The `font-family="..."` of the first `<text>` of an SVG text.
fn text_family(svg: &str) -> Option<&str> {
    let at = svg.find("<text")?;
    let rest = &svg[at..];
    let from = rest.find("font-family=\"")? + "font-family=\"".len();
    rest[from..].split('"').next()
}

/// SVG text to premultiplied pixels of exactly `w` x `h` device px. The ONE place the rasteriser is named for the net block: step 2.R's
/// shared vector module replaces the body (`items::ping` calls this too).
pub fn rasterise(svg: &str, w: u32, h: u32) -> Option<Pixmap> {
    let mut options = resvg::usvg::Options::default();
    if let Some(family) = text_family(svg) {
        options.fontdb = font_db(family);
    }
    let tree = resvg::usvg::Tree::from_data(svg.as_bytes(), &options).ok()?;
    let size = tree.size();
    let mut pm = Pixmap::new(w, h)?;
    let transform = tiny_skia::Transform::from_scale(w as f32 / size.width(), h as f32 / size.height());
    resvg::render(&tree, transform, &mut pm.as_mut());
    Some(pm)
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
    size: (u32, u32),
    art: Option<Art>,
    svg: Option<String>,
    raster: Option<Pixmap>,
    ready: Option<(bool, Pixmap)>,
    tooltip: String,
    lit: bool,
    natural: Option<Picture>,
    /// natural size the layout was made for
    laid_out: Option<Picture>,
    /// how many times the picture was rasterised
    pub renders: u32,
}

impl WifiItem {
    /// `picture`: the logical rectangle of the picture (layout `Slot.picture`; natural size [`natural_picture`] = 52 x 30).
    /// `ethernet_source`: the content of `ethernet.svg` (`None`: the cable is not drawn).
    pub fn new(picture: LRect, dpr: f64, colors: NetColors, ethernet_source: Option<String>) -> WifiItem {
        let (bounds, size) = picture_box(picture, dpr);
        WifiItem { colors, ethernet: ethernet_source, bounds, size, art: None, svg: None, raster: None, ready: None, tooltip: String::new(), lit: false, natural: None, laid_out: None, renders: 0 }
    }

    /// A new pass of the loop: the device rectangle that looks different now (`None` when the picture is the same: the original
    /// wrote the SVG file only when its text changed, `write_changed`).
    pub fn apply(&mut self, frame: &Frame) -> Option<IRect> {
        self.tooltip = frame.wifi_tooltip.clone();
        let svg = art_svg(&self.colors, &frame.art, frame.ping_tone, self.ethernet.as_deref());
        self.natural = match &frame.art {
            Art::Phone => None,
            _ => Some(natural_picture()),
        };
        if self.laid_out.is_none() {
            self.laid_out = self.natural;
        }
        let unchanged = self.art.is_some() && svg == self.svg;
        self.art = Some(frame.art.clone());
        if unchanged {
            return None;
        }
        let raster = svg.as_deref().and_then(|s| rasterise(s, self.size.0, self.size.1));
        let changed = raster.is_some() || self.raster.is_some();
        self.svg = svg;
        self.raster = raster;
        self.ready = None;
        self.renders += 1;
        changed.then_some(self.bounds)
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

/// The natural picture of the fan and the cable: `ceil(svg width, height)` = 52 x 30 reference px.
pub fn natural_picture() -> Picture {
    Picture { w: 52.0, h: 30.0, svg: true }
}

impl Item for WifiItem {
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
mod tests {
    use super::*;

    const THEME: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../desktop/share/sky-desktop/theme.json");

    fn colors() -> NetColors {
        NetColors::from_theme(&std::fs::read_to_string(THEME).expect("theme")).expect("colours")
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
    fn the_phone_has_no_picture_and_a_fallback_text() {
        let c = colors();
        let mut item = WifiItem::new(LRect { x: 100.0, y: 4.0, w: 52.0 / 1.4, h: 30.0 / 1.4 }, 1.4, c.clone(), None);
        assert!(!item.needs_relayout() && item.fallback().is_none());
        let frame = |art: Art| Frame {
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
        };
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
