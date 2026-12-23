//! `QColor` (16-bit RGB spec), `QRgba64` arithmetic and the 8-bit compositing helpers of qdrawhelper_p.h.

/// `qRound(double)` of Qt 6.12 on x86-64: `trunc(d + copysign(0.5, d))` converted to int.
#[must_use]
pub fn q_round(d: f64) -> i32 {
    (d + 0.5f64.copysign(d)) as i32
}

/// `qRound(float)`.
#[must_use]
pub fn q_round_f32(f: f32) -> i32 {
    (f + 0.5f32.copysign(f)) as i32
}

/// `QColor` in the `Rgb` spec: 16 bits per channel, NOT premultiplied unless produced by `premultiplied()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u16,
    pub g: u16,
    pub b: u16,
    pub a: u16,
}

impl Color {
    pub const TRANSPARENT: Color = Color { r: 0, g: 0, b: 0, a: 0 };

    /// `QColor(int r, int g, int b)` / `setRgba` (alpha 255).
    #[must_use]
    pub fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color { r: u16::from(r) * 0x101, g: u16::from(g) * 0x101, b: u16::from(b) * 0x101, a: 0xffff }
    }

    #[must_use]
    pub fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
        Color { r: u16::from(r) * 0x101, g: u16::from(g) * 0x101, b: u16::from(b) * 0x101, a: u16::from(a) * 0x101 }
    }

    /// `QColor::setAlphaF(float)`: `float tmp = alpha * USHRT_MAX; alpha16 = qRound(tmp)` (alpha clamped to 0..1).
    pub fn set_alpha_f(&mut self, alpha: f64) {
        let a = (alpha as f32).clamp(0.0, 1.0);
        let tmp = a * 65535.0f32;
        self.a = q_round_f32(tmp) as u16;
    }

    #[must_use]
    pub fn alpha_f(self) -> f32 {
        f32::from(self.a) / 65535.0
    }

    /// `QColor::rgba()`: ARGB32 with `qt_div_257` per channel.
    #[must_use]
    pub fn to_argb32(self) -> u32 {
        (div_257(self.a) << 24) | (div_257(self.r) << 16) | (div_257(self.g) << 8) | div_257(self.b)
    }

    /// `QRgba64::premultiplied()`.
    #[must_use]
    pub fn premultiplied(self) -> Color {
        if self.a == 0xffff {
            return self;
        }
        if self.a == 0 {
            return Color::TRANSPARENT;
        }
        let a = u32::from(self.a);
        let pm = |c: u16| -> u16 {
            let v = u32::from(c) * a;
            ((v + (v >> 16) + 0x8000) >> 16) as u16
        };
        Color { r: pm(self.r), g: pm(self.g), b: pm(self.b), a: self.a }
    }

    /// `combineAlpha256`.
    #[must_use]
    pub fn combine_alpha256(self, alpha256: u32) -> Color {
        Color { r: self.r, g: self.g, b: self.b, a: ((u32::from(self.a) * alpha256) >> 8) as u16 }
    }

    /// `QRgba64::toArgb32()` (used for the gradient colour table).
    #[must_use]
    pub fn rgba64_to_argb32(self) -> u32 {
        self.to_argb32_div()
    }

    fn to_argb32_div(self) -> u32 {
        // toArgb32: (v + 0x80 - ((v + 0x80) >> 8)) >> 8 on the 16 bit values == qt_div_257
        self.to_argb32()
    }
}

/// `qt_div_257(x)`.
#[must_use]
pub fn div_257(x: u16) -> u32 {
    let x = u32::from(x) + 128;
    (x - (x >> 8)) >> 8
}

/// `qPremultiplyWithExtraAlpha(QColor, int alpha256)` (the span colour of a solid brush): premultiplied 16-bit colour.
#[must_use]
pub fn premultiply_with_extra_alpha(c: Color, alpha256: i32) -> Color {
    if alpha256 == 0 {
        return Color::TRANSPARENT;
    }
    c.combine_alpha256(alpha256 as u32).premultiplied()
}

/// `BYTE_MUL(x, a)` of qdrawhelper_p.h: every channel `(c * a + ((c * a) >> 8) + 0x80) >> 8`.
#[must_use]
pub fn byte_mul(x: u32, a: u32) -> u32 {
    let mut t = (x & 0x00ff_00ff).wrapping_mul(a);
    t = (t.wrapping_add((t >> 8) & 0x00ff_00ff).wrapping_add(0x0080_0080)) >> 8;
    t &= 0x00ff_00ff;
    let mut y = ((x >> 8) & 0x00ff_00ff).wrapping_mul(a);
    y = y.wrapping_add((y >> 8) & 0x00ff_00ff).wrapping_add(0x0080_0080);
    y &= 0xff00_ff00;
    y | t
}

/// `qt_div_255(x)`.
#[must_use]
pub fn div_255(x: u32) -> u32 {
    (x + (x >> 8) + 0x80) >> 8
}

/// The named colours of SVG 1.1 (what `QColor` knows by name), sorted for the search.
const NAMED: [(&str, u32); 147] = [
    ("aliceblue", 0xf0f8ff), ("antiquewhite", 0xfaebd7), ("aqua", 0x00ffff), ("aquamarine", 0x7fffd4), ("azure", 0xf0ffff),
    ("beige", 0xf5f5dc), ("bisque", 0xffe4c4), ("black", 0x000000), ("blanchedalmond", 0xffebcd), ("blue", 0x0000ff),
    ("blueviolet", 0x8a2be2), ("brown", 0xa52a2a), ("burlywood", 0xdeb887), ("cadetblue", 0x5f9ea0), ("chartreuse", 0x7fff00),
    ("chocolate", 0xd2691e), ("coral", 0xff7f50), ("cornflowerblue", 0x6495ed), ("cornsilk", 0xfff8dc), ("crimson", 0xdc143c),
    ("cyan", 0x00ffff), ("darkblue", 0x00008b), ("darkcyan", 0x008b8b), ("darkgoldenrod", 0xb8860b), ("darkgray", 0xa9a9a9),
    ("darkgreen", 0x006400), ("darkgrey", 0xa9a9a9), ("darkkhaki", 0xbdb76b), ("darkmagenta", 0x8b008b),
    ("darkolivegreen", 0x556b2f), ("darkorange", 0xff8c00), ("darkorchid", 0x9932cc), ("darkred", 0x8b0000),
    ("darksalmon", 0xe9967a), ("darkseagreen", 0x8fbc8f), ("darkslateblue", 0x483d8b), ("darkslategray", 0x2f4f4f),
    ("darkslategrey", 0x2f4f4f), ("darkturquoise", 0x00ced1), ("darkviolet", 0x9400d3), ("deeppink", 0xff1493),
    ("deepskyblue", 0x00bfff), ("dimgray", 0x696969), ("dimgrey", 0x696969), ("dodgerblue", 0x1e90ff),
    ("firebrick", 0xb22222), ("floralwhite", 0xfffaf0), ("forestgreen", 0x228b22), ("fuchsia", 0xff00ff),
    ("gainsboro", 0xdcdcdc), ("ghostwhite", 0xf8f8ff), ("gold", 0xffd700), ("goldenrod", 0xdaa520), ("gray", 0x808080),
    ("green", 0x008000), ("greenyellow", 0xadff2f), ("grey", 0x808080), ("honeydew", 0xf0fff0), ("hotpink", 0xff69b4),
    ("indianred", 0xcd5c5c), ("indigo", 0x4b0082), ("ivory", 0xfffff0), ("khaki", 0xf0e68c), ("lavender", 0xe6e6fa),
    ("lavenderblush", 0xfff0f5), ("lawngreen", 0x7cfc00), ("lemonchiffon", 0xfffacd), ("lightblue", 0xadd8e6),
    ("lightcoral", 0xf08080), ("lightcyan", 0xe0ffff), ("lightgoldenrodyellow", 0xfafad2), ("lightgray", 0xd3d3d3),
    ("lightgreen", 0x90ee90), ("lightgrey", 0xd3d3d3), ("lightpink", 0xffb6c1), ("lightsalmon", 0xffa07a),
    ("lightseagreen", 0x20b2aa), ("lightskyblue", 0x87cefa), ("lightslategray", 0x778899), ("lightslategrey", 0x778899),
    ("lightsteelblue", 0xb0c4de), ("lightyellow", 0xffffe0), ("lime", 0x00ff00), ("limegreen", 0x32cd32), ("linen", 0xfaf0e6),
    ("magenta", 0xff00ff), ("maroon", 0x800000), ("mediumaquamarine", 0x66cdaa), ("mediumblue", 0x0000cd),
    ("mediumorchid", 0xba55d3), ("mediumpurple", 0x9370db), ("mediumseagreen", 0x3cb371), ("mediumslateblue", 0x7b68ee),
    ("mediumspringgreen", 0x00fa9a), ("mediumturquoise", 0x48d1cc), ("mediumvioletred", 0xc71585), ("midnightblue", 0x191970),
    ("mintcream", 0xf5fffa), ("mistyrose", 0xffe4e1), ("moccasin", 0xffe4b5), ("navajowhite", 0xffdead), ("navy", 0x000080),
    ("oldlace", 0xfdf5e6), ("olive", 0x808000), ("olivedrab", 0x6b8e23), ("orange", 0xffa500), ("orangered", 0xff4500),
    ("orchid", 0xda70d6), ("palegoldenrod", 0xeee8aa), ("palegreen", 0x98fb98), ("paleturquoise", 0xafeeee),
    ("palevioletred", 0xdb7093), ("papayawhip", 0xffefd5), ("peachpuff", 0xffdab9), ("peru", 0xcd853f), ("pink", 0xffc0cb),
    ("plum", 0xdda0dd), ("powderblue", 0xb0e0e6), ("purple", 0x800080), ("red", 0xff0000), ("rosybrown", 0xbc8f8f),
    ("royalblue", 0x4169e1), ("saddlebrown", 0x8b4513), ("salmon", 0xfa8072), ("sandybrown", 0xf4a460),
    ("seagreen", 0x2e8b57), ("seashell", 0xfff5ee), ("sienna", 0xa0522d), ("silver", 0xc0c0c0), ("skyblue", 0x87ceeb),
    ("slateblue", 0x6a5acd), ("slategray", 0x708090), ("slategrey", 0x708090), ("snow", 0xfffafa), ("springgreen", 0x00ff7f),
    ("steelblue", 0x4682b4), ("tan", 0xd2b48c), ("teal", 0x008080), ("thistle", 0xd8bfd8), ("tomato", 0xff6347),
    ("turquoise", 0x40e0d0), ("violet", 0xee82ee), ("wheat", 0xf5deb3), ("white", 0xffffff), ("whitesmoke", 0xf5f5f5),
    ("yellow", 0xffff00), ("yellowgreen", 0x9acd32),
];

/// `QColor::fromString`: the names, `#rgb`, `#rrggbb` and `#aarrggbb` as Qt reads them.
#[must_use]
pub fn color_from_name(name: &str) -> Option<Color> {
    let s = name.trim();
    if let Some(hex) = s.strip_prefix('#') {
        let v: Vec<u32> = hex.chars().map(|c| c.to_digit(16)).collect::<Option<Vec<_>>>()?.into_iter().collect();
        return match v.len() {
            3 => Some(Color::rgb((v[0] * 17) as u8, (v[1] * 17) as u8, (v[2] * 17) as u8)),
            6 => Some(Color::rgb((v[0] * 16 + v[1]) as u8, (v[2] * 16 + v[3]) as u8, (v[4] * 16 + v[5]) as u8)),
            8 => Some(Color::rgba(
                (v[2] * 16 + v[3]) as u8,
                (v[4] * 16 + v[5]) as u8,
                (v[6] * 16 + v[7]) as u8,
                (v[0] * 16 + v[1]) as u8,
            )),
            _ => None,
        };
    }
    let lower = s.to_ascii_lowercase();
    if lower == "transparent" {
        return Some(Color::TRANSPARENT);
    }
    let [_, r, g, b] = NAMED[NAMED.binary_search_by_key(&lower.as_str(), |(name, _)| name).ok()?].1.to_be_bytes();
    Some(Color::rgb(r, g, b))
}
