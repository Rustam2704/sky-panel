//! The four-segment Nerd Font icons of the cpu and memory items (step 2.3b): the translation of
//! `desktop/share/sky-desktop/sysicons.py` (inventory D1-125..D1-132) and the picture half of `desktop/bin/sysqd`.
//!
//! The glyph outline is read once from `JetBrainsMonoNerdFontPropo-Regular.ttf`, scaled onto its canvas box and filled by
//! four hard-stop bands (lit colours below the level, muted above, 1.5 px transparent gaps). [`SysIcons::svg`] makes the
//! original's SVG TEXT (the 0.7 fixture `sysicons.json` compares it as a string); [`BandIcon`] rasterises the four levels once
//! (the original pre-rendered eight SVGs at start) and paints the one for the current level at the item's opacity.
//!
//! Rasterisation goes through ONE function, [`rasterise`]: it is the single place that changes when the shared vector module
//! of step 2.R replaces resvg.

use std::path::Path;
use std::rc::Rc;

use tiny_skia::Pixmap;

use super::art::{LevelArt, Motion, Show};
use super::clock::{picture_box, Placed, Raster};
use super::gpu::GpuColors;
use crate::layout::Picture;
use crate::render::frame::IRect;
use crate::render::glyphs::{OutlineFont, PathCmd, bounds, svg_path_commands_with};
use crate::settings::pyvalue::Value;

/// `FONT`
pub const FONT: &str = "/usr/share/fonts/TTF/JetBrainsMonoNerdFontPropo-Regular.ttf";
/// `HEIGHT`: the canvas is 44 px high.
pub const HEIGHT: f64 = 44.0;
/// A click on either item (`markup()` of `sysqd`, IND:323, INP-015): the floating btop window (rule `btopFloat` of `sky-windows`).
pub const CLICK_COMMAND: &str = "kitty --class btop-float -e btop";

/// Which of the two icons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Cpu,
    Memory,
}

impl Kind {
    /// The `GEOMETRY` key and the `THEME["icons"]` key.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Cpu => "cpu",
            Kind::Memory => "memory",
        }
    }

    /// `GEOMETRY`: (path width, painted height).
    fn geometry(self) -> (f64, f64) {
        match self {
            Kind::Cpu => (36.0, 36.0),
            Kind::Memory => (38.0, 24.0),
        }
    }

    /// `canvas_box`: the glyph's ink box on its canvas, `(x, y, w, h)` in the 44 px high picture.
    pub fn canvas_box(self) -> (f64, f64, f64, f64) {
        let (w, h) = self.geometry();
        (0.0, (HEIGHT - h) / 2.0, w, h)
    }

    /// The natural picture the layout gives the item (the SVG's own size, reference px): `width x 44`.
    pub fn natural(self) -> Picture {
        Picture { w: self.geometry().0, h: HEIGHT, svg: true }
    }

    /// The cpu bands fill bottom to top, the memory bars left to right.
    fn horizontal(self) -> bool {
        self != Kind::Memory
    }
}

/// `level`: `max(1, min(4, ceil(max(0, pct) / 25)))`.
pub fn level(pct: f64) -> u8 {
    ((pct.max(0.0) / 25.0).ceil() as i64).clamp(1, 4) as u8
}

/// The colours the picture uses: `light`, `success`, `warning`, `danger` (bands 1..4) and `muted`, as the theme prints them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SysColors {
    pub bands: [String; 4],
    pub muted: String,
}

impl SysColors {
    /// From `look("cpu")` / `look("memory")` of the settings (a `Value` object: the theme tokens with the look's `light` /
    /// `muted` overrides applied; an item `color` replaces `light`, as `sky_theme` does for the renderer, sky_theme.py:25-30).
    pub fn from_look(look: &Value) -> Option<SysColors> {
        let token = |k: &str| look.get(k).and_then(Value::as_str).map(str::to_string);
        let light = look.get("color").filter(|c| c.truthy()).and_then(Value::as_str).map(str::to_string).or_else(|| token("light"))?;
        Some(SysColors { bands: [light, token("success")?, token("warning")?, token("danger")?], muted: token("muted")? })
    }
}

/// `_num`: `%.3f` with trailing zeros and the point cut off; `-0` is `0`.
pub fn num(value: f64) -> String {
    let text = format!("{value:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text.is_empty() || text == "-0" { "0".to_string() } else { text.to_string() }
}

/// What `outlines()` returns for one icon: the path in canvas coordinates and its ink box.
#[derive(Clone, Debug, PartialEq)]
pub struct Outline {
    pub path: String,
    /// `(xmin, ymin, xmax, ymax)` of the canvas box
    pub bounds: (f64, f64, f64, f64),
}

/// The two outlines, extracted once (`outlines()`: the font is opened at start, sampling never touches it).
#[derive(Clone, Debug)]
pub struct SysIcons {
    cpu: Outline,
    memory: Outline,
}

impl SysIcons {
    /// `outlines(font_path)`: `cpu` and `memory` are the glyphs `theme["icons"]` names. The glyph is scaled to the canvas box and
    /// flipped to SVG's y axis (`TransformPen((sx, 0, 0, -sy, x - xmin*sx, y + ymax*sy))`), then printed by the SVG pen with `_num`.
    pub fn open(font: &Path, cpu_char: char, memory_char: char) -> Result<SysIcons, String> {
        let mut f = OutlineFont::open(font).map_err(|e| format!("{}: {e}", font.display()))?;
        let mut one = |kind: Kind, ch: char| -> Result<Outline, String> {
            let glyph = f.glyph(ch).ok_or_else(|| format!("{}: no glyph for U+{:X} ({})", font.display(), ch as u32, kind.name()))?;
            let (xmin, ymin, xmax, ymax) = bounds(&glyph.path).ok_or_else(|| format!("U+{:X}: empty outline", ch as u32))?;
            let (x, y, w, h) = kind.canvas_box();
            let (sx, sy) = (w / (xmax - xmin), h / (ymax - ymin));
            let (dx, dy) = (x - xmin * sx, y + ymax * sy);
            // TransformPen: x' = xx*x + yx*y + dx, y' = xy*x + yy*y + dy with the matrix (sx, 0, 0, -sy, dx, dy)
            let t = |px: f64, py: f64| (sx * px + 0.0 * py + dx, 0.0 * px + -sy * py + dy);
            let placed: Vec<PathCmd> = glyph
                .path
                .iter()
                .map(|c| match *c {
                    PathCmd::Move(a, b) => {
                        let p = t(a, b);
                        PathCmd::Move(p.0, p.1)
                    }
                    PathCmd::Line(a, b) => {
                        let p = t(a, b);
                        PathCmd::Line(p.0, p.1)
                    }
                    PathCmd::Quad(a, b, c2, d) => {
                        let (p, q) = (t(a, b), t(c2, d));
                        PathCmd::Quad(p.0, p.1, q.0, q.1)
                    }
                    PathCmd::Cubic(a, b, c2, d, e, g) => {
                        let (p, q, r) = (t(a, b), t(c2, d), t(e, g));
                        PathCmd::Cubic(p.0, p.1, q.0, q.1, r.0, r.1)
                    }
                    PathCmd::Close => PathCmd::Close,
                })
                .collect();
            Ok(Outline { path: svg_path_commands_with(&placed, num), bounds: (x, y, x + w, y + h) })
        };
        Ok(SysIcons { cpu: one(Kind::Cpu, cpu_char)?, memory: one(Kind::Memory, memory_char)? })
    }

    /// The glyphs of `theme.json` `icons.cpu` / `icons.memory` (`U+F4BC`, `U+EFC5`): the theme prints them as the characters.
    pub fn from_theme(font: &Path, theme_json: &str) -> Result<SysIcons, String> {
        let v: serde_json::Value = serde_json::from_str(theme_json).map_err(|e| e.to_string())?;
        let glyph = |k: &str| {
            v.get("icons")
                .and_then(|i| i.get(k))
                .and_then(|s| s.as_str())
                .and_then(|s| s.chars().next())
                .ok_or_else(|| format!("theme.json: icons.{k} missing"))
        };
        SysIcons::open(font, glyph("cpu")?, glyph("memory")?)
    }

    pub fn outline(&self, kind: Kind) -> &Outline {
        match kind {
            Kind::Cpu => &self.cpu,
            Kind::Memory => &self.memory,
        }
    }

    /// `svg(name, pct, glyphs)`: the glyph filled by four hard-stop bands (muted and lit); every level has one canvas. The gap between
    /// bands is a run of transparent stops. The text is the original's, byte for byte.
    pub fn svg(&self, kind: Kind, pct: f64, colors: &SysColors) -> String {
        let (width, _) = kind.geometry();
        let (x, y, w, h) = kind.canvas_box();
        let count = usize::from(level(pct));
        let horizontal = kind.horizontal();
        let mut stops = String::new();
        for (i, colour) in colors.bands.iter().enumerate() {
            let fill = if i < count { colour } else { &colors.muted };
            let gap = if i < 3 { 1.5 } else { 0.0 };
            // offsets along the gradient: bottom to top for the stripes, left to right for the bars
            let start = i as f64 / 4.0;
            let end = ((i + 1) as f64 / 4.0) - gap / if horizontal { h } else { w };
            stops.push_str(&format!("<stop offset=\"{start:.5}\" stop-color=\"{fill}\"/><stop offset=\"{end:.5}\" stop-color=\"{fill}\"/>"));
            if gap != 0.0 {
                let next = (i + 1) as f64 / 4.0;
                stops.push_str(&format!(
                    "<stop offset=\"{end:.5}\" stop-color=\"{fill}\" stop-opacity=\"0\"/><stop offset=\"{next:.5}\" stop-color=\"{fill}\" stop-opacity=\"0\"/>"
                ));
            }
        }
        let vector = if horizontal {
            format!("x1=\"0\" y1=\"{:.3}\" x2=\"0\" y2=\"{:.3}\"", y + h, y)
        } else {
            format!("x1=\"{x:.3}\" y1=\"0\" x2=\"{:.3}\" y2=\"0\"", x + w)
        };
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width:.3}\" height=\"44\" viewBox=\"0 0 {width:.3} 44\">\
             <defs><linearGradient id=\"bands\" gradientUnits=\"userSpaceOnUse\" {vector}>{stops}</linearGradient></defs>\
             <path d=\"{}\" fill=\"url(#bands)\"/></svg>",
            self.outline(kind).path
        )
    }
}

/// SVG text to premultiplied pixels of exactly `w` x `h` device px (`render::vector`, the picture at device pixel ratio 1). The
/// panel draws through the Qt Quick `Image` path ([`BandIcon::new`]); this one is for callers that have only a device size.
pub fn rasterise(svg: &str, w: u32, h: u32) -> Option<Pixmap> {
    crate::render::vector::render_svg(svg.as_bytes(), (w, h)).ok()
}

/// A picture of the collection in the place of a drawn one.
struct Worn {
    art: Rc<LevelArt>,
    colours: GpuColors,
    show: Show,
    hover: bool,
    motion: Motion,
    /// device px
    size: (u32, u32),
    drawn: Option<Pixmap>,
}

impl Worn {
    /// It shows `show` now, with or without the pointer over it; is it another picture?
    fn turn_to(&mut self, show: Show, hover: bool) -> bool {
        let other = std::mem::replace(&mut self.show, show) != show;
        self.hover = hover;
        let moved = self.motion.set(self.art.moves(show, hover));
        if other || moved {
            self.draw();
        }
        other || moved
    }

    fn draw(&mut self) {
        self.drawn = self.art.drawn(self.show, self.motion.frame(), &self.colours, self.size.0, self.size.1);
    }
}

/// One band icon in the panel: the four level pictures at device size, the level on screen, the item's light.
pub struct BandIcon {
    bounds: IRect,
    /// pictures of level 1..=4
    pictures: Vec<Option<Pixmap>>,
    level: u8,
    lit: bool,
    worn: Option<Worn>,
}

impl BandIcon {
    /// `picture`: the logical rectangle of the picture in the panel (layout `Slot.picture`); the picture is stretched to
    /// `round(logical * dpr)` device px (`sourceSize`, `fillMode: Stretch`, the 0.6 rule). The first level shown is 1 (`level(0)`).
    pub fn new(kind: Kind, icons: &SysIcons, colors: &SysColors, picture: impl Into<Placed>, dpr: f64) -> BandIcon {
        let art: Placed = picture.into();
        let (bounds, _) = picture_box(art, dpr);
        let raster = Raster::new(&art, dpr);
        let pictures = (1..=4u32).map(|n| raster.svg(&icons.svg(kind, f64::from(n * 25), colors))).collect();
        BandIcon { bounds, pictures, level: 1, lit: false, worn: None }
    }

    /// A picture of the collection (`None`: the drawn one).
    pub fn with_art(mut self, art: Option<Rc<LevelArt>>, colors: &SysColors) -> BandIcon {
        let colours = GpuColors::of(colors.bands.each_ref().map(String::as_str), &colors.muted);
        let size = (self.bounds.width() as u32, self.bounds.height() as u32);
        self.worn = art.zip(colours).map(|(art, colours)| Worn { show: Show::None, hover: false, motion: Motion::default(), size, drawn: None, art, colours });
        self.wear(0.0);
        self
    }

    /// The worn picture shows `pct` now; is it another picture?
    fn wear(&mut self, pct: f64) -> bool {
        let Some(worn) = &mut self.worn else { return false };
        // (like the drawn icons: the first band is never dark)
        let show = worn.art.seen(Show::Level((pct / 100.0).max(0.01)));
        worn.turn_to(show, worn.hover)
    }

    pub fn bounds(&self) -> IRect {
        self.bounds
    }

    pub fn level(&self) -> u8 {
        self.level
    }

    /// The picture on screen (device px, premultiplied, before the opacity).
    pub fn picture(&self) -> Option<&Pixmap> {
        if let Some(worn) = &self.worn {
            return worn.drawn.as_ref();
        }
        self.pictures.get(usize::from(self.level) - 1)?.as_ref()
    }

    /// A new percentage: the device rectangle that looks different now (`None` while the band count is the same: the original
    /// only rewrote the SVG when the level changed, D1-121).
    pub fn set_pct(&mut self, pct: f64) -> Option<IRect> {
        let new = level(pct);
        let moved = new != self.level;
        self.level = new;
        if !(if self.worn.is_some() { self.wear(pct) } else { moved }) {
            return None;
        }
        Some(self.bounds)
    }

    /// The pointer came or went: a picture of the collection can move under it.
    pub fn set_hover(&mut self, hover: bool) -> Option<IRect> {
        let worn = self.worn.as_mut()?;
        worn.turn_to(worn.show, hover).then_some(self.bounds)
    }

    pub fn tick_period_ms(&self) -> Option<u32> {
        self.worn.as_ref()?.motion.period_ms()
    }

    pub fn on_tick(&mut self, now_ms: i64) -> Option<IRect> {
        let worn = self.worn.as_mut()?;
        let moved = worn.motion.tick(now_ms);
        if moved {
            worn.draw();
        }
        moved.then_some(self.bounds)
    }

    pub fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        if self.lit == lit {
            return None;
        }
        self.lit = lit;
        Some(self.bounds)
    }

    /// Paint the current picture into `canvas`, limited to `clip`, at the item's opacity (LAY-012; Qt's own blend, `render::vector::fade`).
    pub fn paint(&self, canvas: &mut Pixmap, clip: IRect) {
        let Some(pm) = self.picture() else { return };
        let area = self.bounds.intersect(clip).clip_to((canvas.width(), canvas.height()));
        if area.is_empty() {
            return;
        }
        let shown = crate::render::vector::fade(pm, crate::wayland::input::opacity(self.lit));
        crate::render::frame::blit_over(canvas, &shown, self.bounds.x0, self.bounds.y0, clip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // parity: D1-129
    #[test]
    fn level_is_ceil_of_quarters_and_at_least_one() {
        let got: Vec<u8> = [-5.0, 0.0, 1.0, 24.0, 25.0, 25.5, 26.0, 49.0, 50.0, 51.0, 74.0, 75.0, 76.0, 99.0, 100.0, 150.0].iter().map(|p| level(*p)).collect();
        assert_eq!(got, [1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 4, 4]);
    }

    // parity: D1-127
    #[test]
    fn num_trims_like_the_original() {
        let got: Vec<String> = [0.0, -0.0, 1.5, 36.0, 12.3456, 12.34, 0.0004, -0.0004, 100.1, 17.5005].iter().map(|v| num(*v)).collect();
        assert_eq!(got, ["0", "0", "1.5", "36", "12.346", "12.34", "0", "0", "100.1", "17.5"]);
    }

    // parity: D1-125
    #[test]
    fn canvas_boxes() {
        assert_eq!(Kind::Cpu.canvas_box(), (0.0, 4.0, 36.0, 36.0));
        assert_eq!(Kind::Memory.canvas_box(), (0.0, 10.0, 38.0, 24.0));
        assert_eq!((Kind::Cpu.natural().w, Kind::Memory.natural().w, Kind::Cpu.natural().h), (36.0, 38.0, 44.0));
    }

    #[test]
    fn a_picture_of_the_collection_shows_every_percent_of_a_fill() {
        let outline = || Outline { path: "M0 0H10V10H0Z".into(), bounds: (0.0, 0.0, 10.0, 10.0) };
        let icons = SysIcons { cpu: outline(), memory: outline() };
        let colors = SysColors { bands: ["#0000c8", "#00c800", "#c8c800", "#c80000"].map(str::to_string), muted: "#404040".into() };
        let art = LevelArt::plain(r#"{"how":"fill","height":40}"#, [200, 0, 0]);
        let place = crate::layout::Rect { x: 0.0, y: 0.0, w: 40.0, h: 40.0 };
        let mut icon = BandIcon::new(Kind::Cpu, &icons, &colors, place, 1.0).with_art(Some(art), &colors);
        let red = |icon: &BandIcon| icon.picture().expect("picture").pixels().iter().filter(|p| p.red() == 200).count() / 40;
        assert_eq!((icon.set_pct(50.0), red(&icon)), (Some(icon.bounds()), 20));
        assert_eq!(icon.set_pct(50.0), None);
        assert_eq!((icon.set_pct(55.0), red(&icon)), (Some(icon.bounds()), 22));
    }
}
