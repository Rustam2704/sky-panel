//! 9-patch frames of the Plasma theme `sky` (step 1.6): `dialogs/background.svg` frames the dock's hover list (inventory
//! PJS-016, DIX-019); `widgets/panel-background.svg` is the flat panel bar (PJS-015, drawn by `render::paint_background`).
//!
//! The files are KSvg frames: elements `center`, `top`, `bottom`, `left`, `right`, `topleft`, `topright`, `bottomleft`,
//! `bottomright` (solid rectangles in the theme) and `hint-*-margin` (invisible rectangles whose size is the hint). KSvg's `FrameSvg::paintFrame` draws the
//! corners at their natural size, stretches the edges and the centre, and takes the fixed margins from the edge elements. The
//! installer replaces the `@COLOUR_*@` tokens of the source files with `theme.json` values (`desktop.py`, `sky_theme.tokens`);
//! [`substitute_tokens`] does the same for a file read from the repo.

use std::collections::HashMap;

use resvg::usvg::roxmltree;
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Transform};

use crate::settings::pyvalue::Value;

/// A solid element of the frame in SVG user units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Part {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub colour: [u8; 4],
}

/// The parsed frame.
#[derive(Clone, Debug, PartialEq)]
pub struct NinePatch {
    /// Natural size of the SVG.
    pub width: f32,
    pub height: f32,
    parts: HashMap<String, Part>,
}

/// Fixed margins `(left, top, right, bottom)` in logical px (`FrameSvg::fixedMargins`).
pub type Margins = (f32, f32, f32, f32);

impl NinePatch {
    /// Parse the SVG text (tokens already substituted). Only solid `<rect>` elements with an `id` are read: that is all the
    /// theme files contain; a frame with gradients or paths would need the full renderer and returns `None`.
    pub fn from_svg(text: &str) -> Option<Self> {
        let doc = roxmltree::Document::parse(text).ok()?;
        let root = doc.root_element();
        let width: f32 = root.attribute("width")?.parse().ok()?;
        let height: f32 = root.attribute("height")?.parse().ok()?;
        let mut parts = HashMap::new();
        for n in root.children().filter(roxmltree::Node::is_element) {
            if n.tag_name().name() != "rect" {
                return None;
            }
            let Some(id) = n.attribute("id") else { continue };
            let f = |k: &str| n.attribute(k).map_or(Some(0.0), |v| v.parse::<f32>().ok());
            let colour = n.attribute("fill").map_or(Some([0, 0, 0, 0]), parse_hex_colour)?;
            parts.insert(id.to_string(), Part { x: f("x")?, y: f("y")?, w: f("width")?, h: f("height")?, colour });
        }
        for id in ["center", "top", "bottom", "left", "right", "topleft", "topright", "bottomleft", "bottomright"] {
            parts.get(id)?;
        }
        Some(Self { width, height, parts })
    }

    pub fn part(&self, id: &str) -> Option<&Part> {
        self.parts.get(id)
    }

    /// `FrameSvg::fixedMargins`: widths of `left`/`right`, heights of `top`/`bottom`.
    pub fn fixed_margins(&self) -> Margins {
        let g = |id: &str| self.parts.get(id).copied();
        (
            g("left").map_or(0.0, |p| p.w),
            g("top").map_or(0.0, |p| p.h),
            g("right").map_or(0.0, |p| p.w),
            g("bottom").map_or(0.0, |p| p.h),
        )
    }

    /// `hint-left-margin` etc.: the content margins the theme asks for (4 in `sky`'s dialog frame, as in stock Plasma; 0 in its panel bar). Plasma's own dialogs use them; the panel's windows do not.
    pub fn content_margins(&self) -> Margins {
        let g = |id: &str, w: bool| self.parts.get(id).map_or(0.0, |p| if w { p.w } else { p.h });
        (g("hint-left-margin", true), g("hint-top-margin", false), g("hint-right-margin", true), g("hint-bottom-margin", false))
    }

    /// Paint the frame at `w` x `h` device pixels for a device pixel ratio `dpr`: corners at `margin * dpr` (at least 1 px for a
    /// non-zero margin), edges and centre stretched over what is left.
    pub fn render(&self, w: u32, h: u32, dpr: f32) -> Option<Pixmap> {
        let mut pm = Pixmap::new(w, h)?;
        let (ml, mt, mr, mb) = self.fixed_margins();
        let dev = |m: f32| if m <= 0.0 { 0.0 } else { (m * dpr).round().max(1.0) };
        let (l, t, r, b) = (dev(ml), dev(mt), dev(mr), dev(mb));
        let (wf, hf) = (w as f32, h as f32);
        let xs = [0.0, l, (wf - r).max(l), wf];
        let ys = [0.0, t, (hf - b).max(t), hf];
        let grid = [
            ("topleft", 0, 0),
            ("top", 1, 0),
            ("topright", 2, 0),
            ("left", 0, 1),
            ("center", 1, 1),
            ("right", 2, 1),
            ("bottomleft", 0, 2),
            ("bottom", 1, 2),
            ("bottomright", 2, 2),
        ];
        for (id, cx, cy) in grid {
            let part = self.parts.get(id)?;
            let (x0, x1, y0, y1) = (xs[cx], xs[cx + 1], ys[cy], ys[cy + 1]);
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            let Some(rect) = Rect::from_ltrb(x0, y0, x1, y1) else { continue };
            let mut paint = Paint::default();
            paint.set_color(Color::from_rgba8(part.colour[0], part.colour[1], part.colour[2], part.colour[3]));
            paint.anti_alias = false;
            let mut pb = PathBuilder::new();
            pb.push_rect(rect);
            let path = pb.finish()?;
            pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
        }
        Some(pm)
    }
}

fn parse_hex_colour(s: &str) -> Option<[u8; 4]> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let c = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some([c(0)?, c(2)?, c(4)?, 255])
}

/// The six digits of a theme colour string: exactly `#` and six ASCII hexadecimal digits, anything else is not a colour.
fn colour_digits(s: &str) -> Option<&str> {
    let h = s.strip_prefix('#')?;
    (h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit())).then_some(h)
}

/// `sky_theme.tokens()` + the colour tokens of `sky_theme.substitute`: every `#rrggbb` string of the theme (nested keys joined
/// with `_`, keys starting with `_` skipped) becomes `@COLOUR_<KEY>@`, `@HEX_<KEY>@` (no `#`) and `@RGB_<KEY>@` ("r, g, b").
pub fn substitute_tokens(text: &str, theme: &Value) -> String {
    let mut pairs: Vec<(String, String)> = Vec::new();
    collect(theme, "", &mut pairs);
    let mut out = text.to_string();
    for (key, value) in pairs {
        let up = key.to_uppercase();
        let Some(hex) = colour_digits(&value) else { continue };
        let rgb = (0..3).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_or_else(|_| "0".to_string(), |v| v.to_string())).collect::<Vec<_>>().join(", ");
        out = out.replace(&format!("@COLOUR_{up}@"), &value).replace(&format!("@HEX_{up}@"), hex).replace(&format!("@RGB_{up}@"), &rgb);
    }
    out
}

fn collect(v: &Value, prefix: &str, out: &mut Vec<(String, String)>) {
    if let Value::Object(entries) = v {
        for (k, val) in entries {
            if k.starts_with('_') {
                continue;
            }
            let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}_{k}") };
            match val {
                Value::Str(s) if colour_digits(s).is_some() => out.push((key, s.clone())),
                Value::Object(_) => collect(val, &key, out),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="30" height="30" viewBox="0 0 30 30">
<rect id="center" x="1" y="1" width="28" height="28" fill="#12171a"/>
<rect id="top" x="1" y="0" width="28" height="1" fill="#1e262c"/>
<rect id="bottom" x="1" y="29" width="28" height="1" fill="#1e262c"/>
<rect id="left" x="0" y="1" width="1" height="28" fill="#1e262c"/>
<rect id="right" x="29" y="1" width="1" height="28" fill="#1e262c"/>
<rect id="topleft" x="0" y="0" width="1" height="1" fill="#1e262c"/>
<rect id="topright" x="29" y="0" width="1" height="1" fill="#1e262c"/>
<rect id="bottomleft" x="0" y="29" width="1" height="1" fill="#1e262c"/>
<rect id="bottomright" x="29" y="29" width="1" height="1" fill="#1e262c"/>
<rect id="hint-top-margin" width="0" height="0"/>
</svg>"##;

    #[test]
    fn margins_and_render() {
        let np = NinePatch::from_svg(FRAME).expect("frame");
        assert_eq!(np.fixed_margins(), (1.0, 1.0, 1.0, 1.0));
        let pm = np.render(100, 40, 1.0).expect("render");
        let px = |x: u32, y: u32| {
            let p = pm.pixel(x, y).expect("pixel");
            (p.red(), p.green(), p.blue(), p.alpha())
        };
        assert_eq!(px(0, 0), (0x1e, 0x26, 0x2c, 255));
        assert_eq!(px(50, 0), (0x1e, 0x26, 0x2c, 255));
        assert_eq!(px(99, 39), (0x1e, 0x26, 0x2c, 255));
        assert_eq!(px(50, 20), (0x12, 0x17, 0x1a, 255));
        assert_eq!(px(1, 1), (0x12, 0x17, 0x1a, 255));
    }

    #[test]
    fn border_is_one_device_pixel_at_scale_1_4() {
        let np = NinePatch::from_svg(FRAME).expect("frame");
        let pm = np.render(70, 70, 1.4).expect("render");
        assert_eq!(pm.pixel(0, 35).expect("p").red(), 0x1e);
        assert_eq!(pm.pixel(1, 35).expect("p").red(), 0x12);
    }

    #[test]
    fn tokens() {
        let theme = crate::settings::pyvalue::parse(r##"{"border":"#1e262c","_x":"#000000","layouts":{"EN":"#3b7ddd"},"font":"Consolas"}"##).expect("theme");
        let out = substitute_tokens("@COLOUR_BORDER@ @HEX_BORDER@ @RGB_BORDER@ @COLOUR_LAYOUTS_EN@ @COLOUR__X@", &theme);
        assert_eq!(out, "#1e262c 1e262c 30, 38, 44 #3b7ddd @COLOUR__X@");
    }

    #[test]
    fn p9_2_a_theme_string_that_is_not_a_colour_is_left_alone_without_a_panic() {
        let theme = crate::settings::pyvalue::parse(r####"{"a":"###2171a","b":"#12é45","c":"##12171","d":"#zzzzzz","e":"#12171a"}"####).expect("theme");
        let text = "@COLOUR_A@ @HEX_A@ @RGB_A@ @COLOUR_B@ @RGB_B@ @RGB_C@ @RGB_D@ @RGB_E@";
        let out = substitute_tokens(text, &theme);
        assert_eq!(out, "@COLOUR_A@ @HEX_A@ @RGB_A@ @COLOUR_B@ @RGB_B@ @RGB_C@ @RGB_D@ 18, 23, 26");
    }
}

// ---- parity ids proven by this file (step 1.3a/1.6; the reviewer greps `parity: <ID>`) ----
// parity: G2-178
// parity: G2-185
// parity: G2-189
