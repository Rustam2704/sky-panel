//! The pictures of the power and sound menus' rows: the panel's own glyphs (screens, touchpad, key sounds, echo cancellation),
//! the badges that go over a corner of a picture (the sun of the backlight, the finger of the touch screen), and the stored
//! choice of a picture per slot (`sky:<id>`, a theme icon name or a file). The power modes have two pictures each: the stained glass
//! of the sketch sheet of 18.12 (the rocket, the 67 shield, the leaf, the robot: painted pictures, shown as they are) and the line glyph.

use std::path::PathBuf;

use tiny_skia::{Pixmap, PixmapPaint, Transform};

use crate::data::power_menu::Mode;
use crate::render::icons::foreign::{self, Ask, Kind};
use crate::render::icons::rasterize_svg;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    Upper,
    Lower,
    Laptop,
    Monitor,
    InputLock,
    Touchpad,
    KeySounds,
    EchoCancel,
    Airplane,
    Hotspot,
    Turbo,
    Balance,
    Eco,
    Auto,
    Mixer,
    Place,
    Browser,
    SkyStyle,
    Sync,
    Globe,
    Calendar,
    GlassTurbo,
    GlassBalance,
    GlassEco,
    GlassAuto,
}

/// What a glyph is drawn from: a drawing in the menu's colours or a painted picture.
enum Art {
    Svg(&'static str),
    Png(&'static [u8]),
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

    pub const ALL: [Glyph; 25] = [Glyph::Upper, Glyph::Lower, Glyph::Laptop, Glyph::Monitor, Glyph::InputLock, Glyph::Touchpad, Glyph::KeySounds, Glyph::EchoCancel, Glyph::Airplane, Glyph::Hotspot, Glyph::Turbo, Glyph::Balance, Glyph::Eco, Glyph::Auto, Glyph::Mixer, Glyph::Place, Glyph::Browser, Glyph::SkyStyle, Glyph::Sync, Glyph::Globe, Glyph::Calendar, Glyph::GlassTurbo, Glyph::GlassBalance, Glyph::GlassEco, Glyph::GlassAuto];

    pub fn id(self) -> &'static str {
        match self {
            Glyph::Upper => "upper",
            Glyph::Lower => "lower",
            Glyph::Laptop => "laptop",
            Glyph::Monitor => "monitor",
            Glyph::InputLock => "input-lock",
            Glyph::Touchpad => "touchpad",
            Glyph::KeySounds => "key-sounds",
            Glyph::EchoCancel => "echo-cancel",
            Glyph::Airplane => "airplane",
            Glyph::Hotspot => "hotspot",
            Glyph::Turbo => "mode-turbo",
            Glyph::Balance => "mode-balance",
            Glyph::Eco => "mode-eco",
            Glyph::Auto => "mode-auto",
            Glyph::Mixer => "mixer",
            Glyph::Place => "place",
            Glyph::Browser => "browser",
            Glyph::SkyStyle => "sky-style",
            Glyph::Sync => "sync",
            Glyph::Globe => "globe",
            Glyph::Calendar => "calendar",
            Glyph::GlassTurbo => "glass-turbo",
            Glyph::GlassBalance => "glass-balance",
            Glyph::GlassEco => "glass-eco",
            Glyph::GlassAuto => "glass-auto",
        }
    }

    /// The two pictures of a power mode: the stained glass (what its button shows while nothing is chosen) and the line glyph.
    pub fn of_mode(mode: Mode) -> [Glyph; 2] {
        match mode {
            Mode::Performance => [Glyph::GlassTurbo, Glyph::Turbo],
            Mode::Balanced => [Glyph::GlassBalance, Glyph::Balance],
            Mode::PowerSaver => [Glyph::GlassEco, Glyph::Eco],
            Mode::Auto => [Glyph::GlassAuto, Glyph::Auto],
        }
    }

    /// A painted picture with colours of its own: it is never recoloured, a state dims it instead.
    pub fn is_painted(self) -> bool {
        matches!(self, Glyph::GlassTurbo | Glyph::GlassBalance | Glyph::GlassEco | Glyph::GlassAuto)
    }

    /// The glyphs offered for a slot: a screen's row the screens, a power mode its two pictures, any other row the pictures of
    /// the rows that are no screen. The others (the mixer, the weather's buttons, the clock menu's rows) name an action of their
    /// own menu and are no choice for another row.
    pub fn choices(slot: &Slot) -> Vec<Glyph> {
        const ROWS: [Glyph; 10] = [Glyph::Upper, Glyph::Lower, Glyph::Laptop, Glyph::Monitor, Glyph::InputLock, Glyph::Touchpad, Glyph::KeySounds, Glyph::EchoCancel, Glyph::Airplane, Glyph::Hotspot];
        match slot {
            Slot::Mode(mode) => Glyph::of_mode(*mode).to_vec(),
            Slot::Screen(_) => ROWS.into_iter().filter(|g| g.is_screen()).collect(),
            _ => ROWS.into_iter().filter(|g| !g.is_screen()).collect(),
        }
    }

    pub fn from_id(id: &str) -> Option<Glyph> {
        Glyph::ALL.into_iter().find(|g| g.id() == id)
    }

    fn art(self) -> Art {
        Art::Svg(match self {
            Glyph::GlassTurbo => return Art::Png(include_bytes!("menu_icons/glass/mode-turbo.png")),
            Glyph::GlassBalance => return Art::Png(include_bytes!("menu_icons/glass/mode-balance.png")),
            Glyph::GlassEco => return Art::Png(include_bytes!("menu_icons/glass/mode-eco.png")),
            Glyph::GlassAuto => return Art::Png(include_bytes!("menu_icons/glass/mode-auto.png")),
            Glyph::Upper => include_str!("menu_icons/upper.svg"),
            Glyph::Lower => include_str!("menu_icons/lower.svg"),
            Glyph::Laptop => include_str!("menu_icons/laptop.svg"),
            Glyph::Monitor => include_str!("menu_icons/monitor.svg"),
            Glyph::InputLock => include_str!("menu_icons/input-lock.svg"),
            Glyph::Touchpad => include_str!("menu_icons/touchpad.svg"),
            Glyph::KeySounds => include_str!("menu_icons/key-sounds.svg"),
            Glyph::EchoCancel => include_str!("menu_icons/echo-cancel.svg"),
            Glyph::Airplane => include_str!("menu_icons/airplane.svg"),
            Glyph::Hotspot => include_str!("menu_icons/hotspot.svg"),
            Glyph::Turbo => include_str!("menu_icons/mode-turbo.svg"),
            Glyph::Balance => include_str!("menu_icons/mode-balance.svg"),
            Glyph::Eco => include_str!("menu_icons/mode-eco.svg"),
            Glyph::Auto => include_str!("menu_icons/mode-auto.svg"),
            Glyph::Mixer => include_str!("menu_icons/mixer.svg"),
            Glyph::Place => include_str!("menu_icons/place.svg"),
            Glyph::Browser => include_str!("menu_icons/browser.svg"),
            Glyph::SkyStyle => include_str!("menu_icons/sky-style.svg"),
            Glyph::Sync => include_str!("menu_icons/sync.svg"),
            Glyph::Globe => include_str!("menu_icons/globe.svg"),
            Glyph::Calendar => include_str!("menu_icons/calendar.svg"),
        })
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

/// `off`: the glyph of a switch that is off — its state parts (`@STATE@` strokes, `@STATE_FILL@` fills: the airplane, the
/// hotspot's waves) are a foreground outline instead of the lit accent (owner 17.12: lit only when on, so an off airplane does
/// not read like the network in use).
fn tokens_in(svg: &str, pal: &Palette, off: bool) -> String {
    let (state, fill) = if off { (hex(pal.foreground), "none".to_string()) } else { (hex(pal.light), hex(pal.light)) };
    tokens(&svg.replace("@STATE_FILL@", &fill).replace("@STATE@", &state), pal)
}

fn tokens(svg: &str, pal: &Palette) -> String {
    svg.replace("@LIGHT@", &hex(pal.light)).replace("@SECONDARY@", &hex(pal.secondary)).replace("@FOREGROUND@", &hex(pal.foreground)).replace("@WARNING@", &hex(pal.warning))
}

/// The glyph in the palette's colours, `px` x `px`.
pub fn builtin(glyph: Glyph, pal: &Palette, px: u32) -> Option<Pixmap> {
    builtin_in(glyph, pal, px, false)
}

/// [`builtin`] for a switch's row: `off` draws the state parts as an outline (see [`tokens_in`]).
pub fn builtin_in(glyph: Glyph, pal: &Palette, px: u32, off: bool) -> Option<Pixmap> {
    match glyph.art() {
        Art::Svg(svg) => rasterize_svg(tokens_in(svg, pal, off).as_bytes(), px, px),
        // a painted picture has its own colours and no state parts: scaled as it is
        Art::Png(bytes) => foreign::draw(&Ask { kind: Kind::Png, size: (px, px), bytes }),
    }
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

/// How many of the three arcs of a network's signal glyph are lit: NetworkManager's strength in percent, a quarter per step
/// (below 25 only the dot).
pub fn signal_bars(percent: u8) -> u8 {
    (percent / 25).min(3)
}

/// A network's signal: the dot and three arcs over it, the first `bars` arcs (and the dot) in `lit`, the rest faint
/// secondary; `px` x `px`.
pub fn wifi_signal(bars: u8, lit: [u8; 3], pal: &Palette, px: u32) -> Option<Pixmap> {
    const ARCS: [&str; 3] = ["M22.1 40.1A14 14 0 0 1 41.9 40.1", "M13.62 31.62A26 26 0 0 1 50.38 31.62", "M5.13 23.13A38 38 0 0 1 58.87 23.13"];
    let (on, off) = (hex(lit), hex(pal.secondary));
    let arcs: String = ARCS
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let (colour, opacity) = if (i as u8) < bars { (&on, 1.0) } else { (&off, 0.35) };
            format!("<path fill=\"none\" stroke=\"{colour}\" stroke-opacity=\"{opacity}\" d=\"{d}\"/>")
        })
        .collect();
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"64\" height=\"64\" viewBox=\"0 0 64 64\"><g stroke-linecap=\"round\" stroke-width=\"6\">{arcs}<circle fill=\"{on}\" cx=\"32\" cy=\"50\" r=\"5\"/></g></svg>"
    );
    rasterize_svg(svg.as_bytes(), px, px)
}

/// What a row's icon can be chosen for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Slot {
    Screen(String),
    InputLock,
    Touchpad,
    KeySounds,
    EchoCancel,
    Airplane,
    Hotspot,
    /// The button of a power mode.
    Mode(Mode),
}

impl Slot {
    pub fn key(&self) -> String {
        match self {
            Slot::Screen(connector) => format!("screen:{connector}"),
            Slot::InputLock => "input_lock".into(),
            Slot::Touchpad => "touchpad".into(),
            Slot::KeySounds => "key_sounds".into(),
            Slot::EchoCancel => "echo_cancel".into(),
            Slot::Airplane => "airplane".into(),
            Slot::Hotspot => "hotspot".into(),
            Slot::Mode(mode) => format!("mode:{}", mode.word()),
        }
    }

    pub fn from_key(key: &str) -> Option<Slot> {
        match key {
            "input_lock" => Some(Slot::InputLock),
            "touchpad" => Some(Slot::Touchpad),
            "key_sounds" => Some(Slot::KeySounds),
            "echo_cancel" => Some(Slot::EchoCancel),
            "airplane" => Some(Slot::Airplane),
            "hotspot" => Some(Slot::Hotspot),
            _ => match key.strip_prefix("mode:") {
                Some(word) => Mode::from_word(word).map(Slot::Mode),
                None => key.strip_prefix("screen:").filter(|c| !c.is_empty()).map(|c| Slot::Screen(c.to_string())),
            },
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
            for off in [false, true] {
                if let Art::Svg(svg) = g.art() {
                    assert!(!tokens_in(svg, &PAL, off).contains('@'), "{}", g.id());
                }
            }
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
        for s in [Slot::Screen("eDP-1".into()), Slot::InputLock, Slot::Touchpad, Slot::KeySounds, Slot::EchoCancel, Slot::Airplane, Slot::Hotspot] {
            assert_eq!(Slot::from_key(&s.key()), Some(s));
        }
        assert_eq!(Slot::from_key("screen:"), None);
        assert_eq!(Slot::from_key("nope"), None);
    }

    #[test]
    fn the_signal_lights_a_quarter_per_arc() {
        assert_eq!([0, 24, 25, 49, 50, 74, 75, 100].map(signal_bars), [0, 0, 1, 1, 2, 2, 3, 3]);
        let lit = [0xff, 0x00, 0x00];
        // the outer arc's top (32, 12 of the 64 grid) at 64 px: lit at three bars, faint secondary at two; the dot is always lit
        let full = wifi_signal(3, lit, &PAL, 64).expect("signal");
        let two = wifi_signal(2, lit, &PAL, 64).expect("signal");
        let top = |pm: &Pixmap| pm.pixel(32, 12).expect("pixel");
        assert_eq!((top(&full).red(), top(&full).alpha()), (255, 255));
        assert!(top(&two).alpha() < 128 && top(&two).red() < 128);
        assert_eq!(two.pixel(32, 50).expect("dot").red(), 255);
    }

    #[test]
    fn an_airplane_that_is_off_is_an_outline() {
        // the middle of the fuselage (32, 30 of the 64 grid): filled when on, empty inside the outline when off
        let on = builtin_in(Glyph::Airplane, &PAL, 64, false).expect("on");
        let off = builtin_in(Glyph::Airplane, &PAL, 64, true).expect("off");
        assert_eq!(alpha_at(&on, 32, 30), 255);
        assert_eq!(alpha_at(&off, 32, 30), 0);
        // the outline is still drawn (the left wing's tip edge)
        assert!(alpha_at(&off, 5, 39) > 0);
    }
}
