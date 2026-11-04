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

/// `QColor::fromString` for the names SVG pictures of the panel use (CSS/SVG named colours subset) and `#rgb`, `#rrggbb`,
/// `#aarrggbb` as Qt reads them.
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
    let rgb = |r, g, b| Some(Color::rgb(r, g, b));
    match lower.as_str() {
        "black" => rgb(0, 0, 0),
        "white" => rgb(255, 255, 255),
        "red" => rgb(255, 0, 0),
        "green" => rgb(0, 128, 0),
        "blue" => rgb(0, 0, 255),
        "yellow" => rgb(255, 255, 0),
        "gray" | "grey" => rgb(128, 128, 128),
        "transparent" => Some(Color::TRANSPARENT),
        _ => None,
    }
}
