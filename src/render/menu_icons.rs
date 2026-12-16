//! The pictures of the power and sound menus' rows: the panel's own glyphs (screens, touchpad, key sounds, echo cancellation),
//! the badges that go over a corner of a picture (the sun of the backlight, the finger of the touch screen), and the stored
//! choice of a picture per slot (`sky:<id>`, a theme icon name or a file).

use std::path::PathBuf;

use tiny_skia::{Pixmap, PixmapPaint, Transform};

use crate::render::icons::rasterize_svg;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    Upper,
    Lower,
    Laptop,
    Monitor,
    Touchpad,
    KeySounds,
    EchoCancel,
}

impl Glyph {
    /// How far a badge (drawn in the bottom-right corner) moves up to stand on the part of the glyph its row is about: the
    /// big screen of the upper/laptop/monitor glyphs (top-right, the lower bar and the stand stay whole); the lower screen's
    /// bar and the other glyphs keep it at the bottom.
    pub fn is_screen(self) -> bool {
        matches!(self, Glyph::Upper | Glyph::Lower | Glyph::Laptop | Glyph::Monitor)
    }

    pub fn badge_lift(self) -> i32 {
        match self { Glyph::Upper | Glyph::Laptop | Glyph::Monitor => 28, _ => 0 }
    }

    pub const ALL: [Glyph; 7] = [Glyph::Upper, Glyph::Lower, Glyph::Laptop, Glyph::Monitor, Glyph::Touchpad, Glyph::KeySounds, Glyph::EchoCancel];

    pub fn id(self) -> &'static str {
        match self {
            Glyph::Upper => "upper",
            Glyph::Lower => "lower",
            Glyph::Laptop => "laptop",
            Glyph::Monitor => "monitor",
            Glyph::Touchpad => "touchpad",
            Glyph::KeySounds => "key-sounds",
            Glyph::EchoCancel => "echo-cancel",
        }
    }

    pub fn from_id(id: &str) -> Option<Glyph> {
        Glyph::ALL.into_iter().find(|g| g.id() == id)
    }

    fn svg(self) -> &'static str {
        match self {
            Glyph::Upper => include_str!("menu_icons/upper.svg"),
            Glyph::Lower => include_str!("menu_icons/lower.svg"),
            Glyph::Laptop => include_str!("menu_icons/laptop.svg"),
            Glyph::Monitor => include_str!("menu_icons/monitor.svg"),
            Glyph::Touchpad => include_str!("menu_icons/touchpad.svg"),
            Glyph::KeySounds => include_str!("menu_icons/key-sounds.svg"),
            Glyph::EchoCancel => include_str!("menu_icons/echo-cancel.svg"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Badge {
    Sun,
    Touch,
}

impl Badge {
    fn svg(self) -> &'static str {
        match self {
            Badge::Sun => include_str!("menu_icons/badge-sun.svg"),
            Badge::Touch => include_str!("menu_icons/badge-touch.svg"),
        }
    }

    /// Black shapes: the area of the picture to cut out under the badge.
    fn halo(self) -> &'static str {
        match self {
            Badge::Sun => include_str!("menu_icons/badge-sun-halo.svg"),
            Badge::Touch => include_str!("menu_icons/badge-touch-halo.svg"),
        }
    }
}

/// The colours the glyphs take from the menu's theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub light: [u8; 3],
    pub secondary: [u8; 3],
    pub foreground: [u8; 3],
    pub warning: [u8; 3],
}

/// Where a chosen picture comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Builtin(Glyph),
    Theme(String),
    File(PathBuf),
}

/// The stored value of a slot: `sky:<id>` is a glyph of the panel, a path (`/…`, `~/…`) a file, anything else a theme icon name.
pub fn parse(value: &str) -> Option<Source> {
    if value.is_empty() {
        return None;
    }
    if let Some(id) = value.strip_prefix("sky:") {
        return Glyph::from_id(id).map(Source::Builtin);
    }
    if value.starts_with('/') {
        return Some(Source::File(PathBuf::from(value)));
    }
    if let Some(rest) = value.strip_prefix("~/") {
        let home = std::env::var_os("HOME")?;
        return Some(Source::File(PathBuf::from(home).join(rest)));
    }
    Some(Source::Theme(value.to_string()))
}

pub fn value_of(glyph: Glyph) -> String {
    format!("sky:{}", glyph.id())
}

fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn tokens(svg: &str, pal: &Palette) -> String {
    svg.replace("@LIGHT@", &hex(pal.light)).replace("@SECONDARY@", &hex(pal.secondary)).replace("@FOREGROUND@", &hex(pal.foreground)).replace("@WARNING@", &hex(pal.warning))
}

/// The glyph in the palette's colours, `px` x `px`.
pub fn builtin(glyph: Glyph, pal: &Palette, px: u32) -> Option<Pixmap> {
    rasterize_svg(tokens(glyph.svg(), pal).as_bytes(), px, px)
}

/// A badge's SVG moved up by `lift` units of the 64 grid (its own drawing sits in the bottom-right corner).
fn lifted(svg: &str, lift: i32) -> String {
    if lift == 0 { return svg.to_string() }
    let open_end = svg.find('>').map_or(0, |i| i + 1);
    let close = svg.rfind("</svg>").unwrap_or(svg.len());
    format!("{}<g transform=\"translate(0 -{lift})\">{}</g>{}", &svg[..open_end], &svg[open_end..close], &svg[close..])
}

/// The picture with the badge on the part the row is about (`Glyph::badge_lift`; a picture that is not one of the panel's
/// glyphs gets it at its bottom-right corner): the picture is first cut out under the badge's halo, so the badge reads
/// against the menu and not against the picture.
pub fn with_badge(mut picture: Pixmap, badge: Badge, glyph: Option<Glyph>, pal: &Palette) -> Pixmap {
    let (w, h) = (picture.width(), picture.height());
    let lift = glyph.map_or(0, Glyph::badge_lift);
    if let Some(halo) = rasterize_svg(lifted(badge.halo(), lift).as_bytes(), w, h) {
        for (px, cut) in picture.data_mut().as_chunks_mut::<4>().0.iter_mut().zip(halo.data().as_chunks::<4>().0) {
            let keep = 255 - u16::from(cut[3]);
            for channel in px.iter_mut() {
                *channel = (u16::from(*channel) * keep / 255) as u8;
            }
        }
    }
    if let Some(over) = rasterize_svg(tokens(&lifted(badge.svg(), lift), pal).as_bytes(), w, h) {
        picture.draw_pixmap(0, 0, over.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    }
    picture
}

/// What a row's icon can be chosen for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Slot {
    Screen(String),
    Touchpad,
    KeySounds,
    EchoCancel,
}

impl Slot {
    pub fn key(&self) -> String {
        match self {
            Slot::Screen(connector) => format!("screen:{connector}"),
            Slot::Touchpad => "touchpad".into(),
            Slot::KeySounds => "key_sounds".into(),
            Slot::EchoCancel => "echo_cancel".into(),
        }
    }

    pub fn from_key(key: &str) -> Option<Slot> {
        match key {
            "touchpad" => Some(Slot::Touchpad),
            "key_sounds" => Some(Slot::KeySounds),
            "echo_cancel" => Some(Slot::EchoCancel),
            _ => key.strip_prefix("screen:").filter(|c| !c.is_empty()).map(|c| Slot::Screen(c.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAL: Palette = Palette { light: [0x9d, 0xc8, 0xe8], secondary: [0x8a, 0x98, 0xa2], foreground: [0xdf, 0xe8, 0xee], warning: [0xfe, 0xbc, 0x2e] };

    fn alpha_at(pm: &Pixmap, x: u32, y: u32) -> u8 {
        pm.pixel(x, y).map_or(0, |p| p.alpha())
    }

    #[test]
    fn every_glyph_rasterizes_with_opaque_pixels() {
        for g in Glyph::ALL {
            let pm = builtin(g, &PAL, 45).unwrap_or_else(|| panic!("{} rasterizes", g.id()));
            assert_eq!((pm.width(), pm.height()), (45, 45));
            assert!(pm.data().as_chunks::<4>().0.iter().any(|p| p[3] == 255), "{} has opaque pixels", g.id());
            assert_eq!(Glyph::from_id(g.id()), Some(g));
        }
    }

    #[test]
    fn all_tokens_are_replaced() {
        for g in Glyph::ALL {
            assert!(!tokens(g.svg(), &PAL).contains('@'), "{}", g.id());
        }
        for b in [Badge::Sun, Badge::Touch] {
            assert!(!tokens(b.svg(), &PAL).contains('@'));
            assert!(!tokens(b.halo(), &PAL).contains('@'));
        }
    }

    #[test]
    fn parse_cases() {
        assert_eq!(parse("sky:lower"), Some(Source::Builtin(Glyph::Lower)));
        assert_eq!(parse("sky:key-sounds"), Some(Source::Builtin(Glyph::KeySounds)));
        assert_eq!(parse("sky:nope"), None);
        assert_eq!(parse(""), None);
        assert_eq!(parse("/usr/share/a.svg"), Some(Source::File(PathBuf::from("/usr/share/a.svg"))));
        assert_eq!(parse("video-display"), Some(Source::Theme("video-display".into())));
        if let Some(home) = std::env::var_os("HOME") {
            assert_eq!(parse("~/pics/a.png"), Some(Source::File(PathBuf::from(home).join("pics/a.png"))));
        }
        for g in Glyph::ALL {
            assert_eq!(parse(&value_of(g)), Some(Source::Builtin(g)));
        }
    }

    #[test]
    fn the_badge_cuts_a_ring_out_of_the_picture() {
        let plain = builtin(Glyph::Laptop, &PAL, 45).expect("laptop");
        // (43.4, 37.7) of the 64 grid: inside the sun's halo (radius 19 around 48,48), between its rays, on the laptop's fill
        let (x, y) = (30, 26);
        assert_eq!(alpha_at(&plain, x, y), 255);
        let badged = with_badge(plain.clone(), Badge::Sun, None, &PAL);
        assert_eq!(alpha_at(&badged, x, y), 0);
        // far from the badge nothing changes
        assert_eq!(alpha_at(&badged, 10, 10), alpha_at(&plain, 10, 10));
        // the sun itself is drawn
        assert_eq!(alpha_at(&badged, 36, 36), 255);
        let touched = with_badge(plain, Badge::Touch, None, &PAL);
        assert_eq!(alpha_at(&touched, 10, 10), 255);
    }

    #[test]
    fn slots_round_trip() {
        for s in [Slot::Screen("eDP-1".into()), Slot::Touchpad, Slot::KeySounds, Slot::EchoCancel] {
            assert_eq!(Slot::from_key(&s.key()), Some(s));
        }
        assert_eq!(Slot::from_key("screen:"), None);
        assert_eq!(Slot::from_key("nope"), None);
    }
}
