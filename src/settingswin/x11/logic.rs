//! The parts of the X11 runner that need no X server: the scale, the pointer buttons as the kit's events, where a popup goes, the
//! work area under the panels' struts, the XSETTINGS and `_XKB_RULES_NAMES` texts, the ICCCM property values. Unit-tested below.

use super::super::input::Ev;
use super::super::surface::{Place, Role};

/// `BTN_LEFT`, `BTN_RIGHT`, `BTN_MIDDLE`, `BTN_SIDE`, `BTN_EXTRA`: the evdev codes the kit's `Ev::Press` carries (Wayland's buttons).
pub const BTN_RIGHT: u32 = 0x111;
pub const BTN_MIDDLE: u32 = 0x112;
pub const BTN_SIDE: u32 = 0x113;
pub const BTN_EXTRA: u32 = 0x114;

/// The scale of the windows (device px per logical px): `SKY_SCALE` when it is a number, else the DPI the session publishes in
/// XSETTINGS (`Xft/DPI`, xfsettingsd), else the `Xft.dpi` X resource (`~/.Xresources`), each / 96; else 1. 144 dpi = 1.5. The
/// value is kept between 0.5 and 4 and rounded to 1/120 (the steps of Wayland's fractional scale).
pub fn scale_choice(sky_scale: Option<&str>, xsettings_dpi: Option<f64>, xft_dpi: Option<f64>) -> f64 {
    let from_env = sky_scale.and_then(|s| s.trim().parse::<f64>().ok()).filter(|s| s.is_finite() && *s > 0.0);
    let from_dpi = || xsettings_dpi.or(xft_dpi).filter(|d| d.is_finite() && *d > 0.0).map(|d| d / 96.0);
    let s = from_env.or_else(from_dpi).unwrap_or(1.0).clamp(0.5, 4.0);
    (s * 120.0).round() / 120.0
}

/// Logical px to the physical X window size at `scale` (1..=u16::MAX). This is the single size clamp shared by window,
/// pixmap, SHM segment and PutImage.
pub fn to_px(logical: u32, scale: f64) -> u32 {
    ((f64::from(logical) * scale).round() as u32).clamp(1, u32::from(u16::MAX))
}

/// Device px to logical px at `scale` (at least 1).
pub fn to_logical(px: u32, scale: f64) -> u32 {
    ((f64::from(px) / scale).round() as u32).max(1)
}

/// Select the current desktop's EWMH work area, falling back to desktop zero for invalid indices.
pub fn desktop_work_area(values: &[u32], desktop: u32) -> Option<[i32; 4]> {
    let first = values.get(0..4)?;
    let area = usize::try_from(desktop).ok().and_then(|n| n.checked_mul(4)).and_then(|n| values.get(n..n + 4)).unwrap_or(first);
    Some([area[0] as i32, area[1] as i32, area[2] as i32, area[3] as i32])
}

/// The `Xft/DPI` of an `_XSETTINGS_SETTINGS` property (the XSETTINGS manager's settings), in dots per inch (`None` when absent or
/// the data is not XSETTINGS). The value is an integer in 1/1024 dpi.
pub fn xsettings_dpi(data: &[u8]) -> Option<f64> {
    let big = match data.first()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    let u16_at = |at: usize| -> Option<u16> {
        let b: [u8; 2] = data.get(at..at + 2)?.try_into().ok()?;
        Some(if big { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) })
    };
    let u32_at = |at: usize| -> Option<u32> {
        let b: [u8; 4] = data.get(at..at + 4)?.try_into().ok()?;
        Some(if big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) })
    };
    let pad = |n: usize| n.div_ceil(4) * 4;
    let count = u32_at(8)?;
    let mut at = 12;
    for _ in 0..count {
        let kind = *data.get(at)?;
        let name_len = usize::from(u16_at(at + 2)?);
        let name = data.get(at + 4..at + 4 + name_len)?;
        at += 4 + pad(name_len) + 4;
        match kind {
            0 => {
                let value = u32_at(at)? as i32;
                if name == b"Xft/DPI" {
                    return (value > 0).then(|| f64::from(value) / 1024.0);
                }
                at += 4;
            }
            1 => {
                let len = u32_at(at)? as usize;
                at += 4 + pad(len);
            }
            2 => at += 8,
            _ => return None,
        }
    }
    None
}

/// What a pointer button press is for the kit (`x`, `y` = logical px of the window): button 1 a move and `Down`; 4 / 5 a wheel step
/// up / down (`Wheel` and `Scroll` in wheel steps, positive = down, as `wl.rs` gives them); 6 / 7 a horizontal step (`Scroll` only);
/// 2, 3, 8, 9 an `Ev::Press` with the evdev code of that button. Other buttons are nothing.
pub fn press_events(button: u8, x: f64, y: f64) -> Vec<Ev> {
    let scroll = |dx: f64, dy: f64| Ev::Scroll { dx, dy, smooth: false, stop: false };
    match button {
        1 => vec![Ev::Move(x, y), Ev::Down(x, y)],
        4 => vec![Ev::Move(x, y), Ev::Wheel(-1.0), scroll(0.0, -1.0)],
        5 => vec![Ev::Move(x, y), Ev::Wheel(1.0), scroll(0.0, 1.0)],
        6 => vec![scroll(-1.0, 0.0)],
        7 => vec![scroll(1.0, 0.0)],
        _ => evdev_button(button).map(|button| vec![Ev::Press { button, x, y }]).unwrap_or_default(),
    }
}

/// What the release of a button is: `Up` for button 1, `Release` for the buttons [`press_events`] presses, nothing for the wheel.
pub fn release_event(button: u8, x: f64, y: f64) -> Option<Ev> {
    match button {
        1 => Some(Ev::Up(x, y)),
        _ => evdev_button(button).map(|button| Ev::Release { button, x, y }),
    }
}

fn evdev_button(button: u8) -> Option<u32> {
    match button {
        2 => Some(BTN_MIDDLE),
        3 => Some(BTN_RIGHT),
        8 => Some(BTN_SIDE),
        9 => Some(BTN_EXTRA),
        _ => None,
    }
}

/// Where a popup or tooltip of `size` device px goes on the root window: `parent` = the parent window's top-left on the root, the
/// role's anchor is in the parent's logical px (`scale`), `monitor` = `[x, y, w, h]` of the monitor the anchor is on. The rules are
/// the ones `wl.rs` gives the compositor: Below = top-left at the anchor's bottom-left, Over = at the anchor's top-left moved by
/// `dy`, both slid inside the monitor on both axes (never flipped); a tooltip is centred under the anchor, flipped above it when it
/// would leave the monitor's bottom, slid sideways. `None` for a toplevel.
pub fn popup_origin(role: &Role, size: (u32, u32), parent: (i32, i32), scale: f64, monitor: [i32; 4]) -> Option<(i32, i32)> {
    let px = |v: i32| (f64::from(v) * scale).round() as i32;
    let (w, h) = (size.0 as i32, size.1 as i32);
    let slide_x = |x: i32| x.min(monitor[0] + monitor[2] - w).max(monitor[0]);
    let slide_y = |y: i32| y.min(monitor[1] + monitor[3] - h).max(monitor[1]);
    match *role {
        Role::Toplevel { .. } => None,
        Role::Popup { anchor, place, .. } => {
            let x = parent.0 + px(anchor[0]);
            let y = match place {
                Place::Below => parent.1 + px(anchor[1] + anchor[3].max(1)),
                Place::Over { dy } => parent.1 + px(anchor[1] + dy),
            };
            Some((slide_x(x), slide_y(y)))
        }
        Role::Tooltip { anchor, .. } => {
            let cx = parent.0 + px(anchor[0]) + px(anchor[2].max(1)) / 2;
            let below = parent.1 + px(anchor[1] + anchor[3].max(1));
            let above = parent.1 + px(anchor[1]) - h;
            let y = if below + h > monitor[1] + monitor[3] && above >= monitor[1] { above } else { below };
            Some((slide_x(cx - w / 2), y))
        }
    }
}

/// Where to ask for a toplevel of `px` device px so that it and its window-manager frame (`[left, right, top, bottom]`) are
/// centred in the work area `area`: the frame's top-left (with NorthWest gravity the position asked for is the frame's, ICCCM
/// 4.1.2.3), never left of or above the area.
pub fn frame_origin(area: [i32; 4], px: (u32, u32), frame: [i32; 4]) -> (i32, i32) {
    let (w, h) = (px.0 as i32 + frame[0] + frame[1], px.1 as i32 + frame[2] + frame[3]);
    (area[0] + (area[2] - w).max(0) / 2, area[1] + (area[3] - h).max(0) / 2)
}

/// The monitor (`[x, y, w, h]`) of `monitors` that holds the point `at`, else the one nearest to it, else the whole `screen`.
pub fn monitor_at(monitors: &[[i32; 4]], at: (i32, i32), screen: [i32; 4]) -> [i32; 4] {
    let inside = |m: &[i32; 4]| at.0 >= m[0] && at.0 < m[0] + m[2] && at.1 >= m[1] && at.1 < m[1] + m[3];
    let distance = |m: &[i32; 4]| {
        let dx = (m[0] - at.0).max(at.0 - (m[0] + m[2] - 1)).max(0);
        let dy = (m[1] - at.1).max(at.1 - (m[1] + m[3] - 1)).max(0);
        i64::from(dx) * i64::from(dx) + i64::from(dy) * i64::from(dy)
    };
    monitors.iter().find(|m| inside(m)).or_else(|| monitors.iter().min_by_key(|m| distance(m))).copied().unwrap_or(screen)
}

/// A window's reservation of a screen edge: `_NET_WM_STRUT_PARTIAL` (12 values) or `_NET_WM_STRUT` (4, the whole edge).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Strut {
    pub left: u32,
    pub right: u32,
    pub top: u32,
    pub bottom: u32,
    /// left_start_y, left_end_y, right_start_y, right_end_y, top_start_x, top_end_x, bottom_start_x, bottom_end_x
    pub ranges: [u32; 8],
}

impl Strut {
    /// From the CARDINALs of `_NET_WM_STRUT_PARTIAL` or `_NET_WM_STRUT` (`None` for any other length).
    pub fn from_values(v: &[u32]) -> Option<Strut> {
        match v.len() {
            12 => Some(Strut { left: v[0], right: v[1], top: v[2], bottom: v[3], ranges: v[4..12].try_into().ok()? }),
            4 => Some(Strut { left: v[0], right: v[1], top: v[2], bottom: v[3], ranges: [0, u32::MAX, 0, u32::MAX, 0, u32::MAX, 0, u32::MAX] }),
            _ => None,
        }
    }
}

/// The part of `monitor` the struts leave (device px; struts are measured from the edges of the `screen` = root size, EWMH): a
/// top strut whose x range meets the monitor and which reaches below the monitor's top moves its top down, and so on for the other
/// edges. A strut that would leave nothing is ignored.
pub fn work_area(monitor: [i32; 4], screen: (u32, u32), struts: &[Strut]) -> [i32; 4] {
    let (x0, y0, x1, y1) = (monitor[0], monitor[1], monitor[0] + monitor[2], monitor[1] + monitor[3]);
    let (mut l, mut t, mut r, mut b) = (x0, y0, x1, y1);
    let meets = |start: u32, end: u32, lo: i32, hi: i32| i64::from(start) < i64::from(hi) && i64::from(end) >= i64::from(lo);
    let (sw, sh) = (i64::from(screen.0), i64::from(screen.1));
    let clamp = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    for s in struts {
        let q = s.ranges;
        if s.top > 0 && meets(q[4], q[5], x0, x1) {
            t = t.max(clamp(i64::from(s.top)));
        }
        if s.bottom > 0 && meets(q[6], q[7], x0, x1) {
            b = b.min(clamp(sh - i64::from(s.bottom)));
        }
        if s.left > 0 && meets(q[0], q[1], y0, y1) {
            l = l.max(clamp(i64::from(s.left)));
        }
        if s.right > 0 && meets(q[2], q[3], y0, y1) {
            r = r.min(clamp(sw - i64::from(s.right)));
        }
    }
    if r - l < 1 || b - t < 1 {
        return monitor;
    }
    [l, t, r - l, b - t]
}

/// The rules, model, layout, variant and options of an `_XKB_RULES_NAMES` property (five NUL-terminated strings); an empty rules
/// or model takes the X server's defaults (`evdev`, `pc105`), an empty layout `us`.
pub fn rmlvo(data: &[u8]) -> [String; 5] {
    let mut parts = data.split(|b| *b == 0).map(|p| String::from_utf8_lossy(p).into_owned());
    let mut out: [String; 5] = Default::default();
    for slot in &mut out {
        *slot = parts.next().unwrap_or_default();
    }
    for (slot, default) in out.iter_mut().zip(["evdev", "pc105", "us"]) {
        if slot.is_empty() {
            *slot = default.to_string();
        }
    }
    out
}

/// `WM_CLASS`: the instance and the class, each NUL-terminated; both are the app id (i3's `class` and `instance` criteria and the
/// .desktop file's `StartupWMClass` match it as it is).
pub fn wm_class(app_id: &str) -> Vec<u8> {
    let mut v = Vec::with_capacity(app_id.len() * 2 + 2);
    for _ in 0..2 {
        v.extend_from_slice(app_id.as_bytes());
        v.push(0);
    }
    v
}

/// `WM_NORMAL_HINTS` (`WM_SIZE_HINTS`, 18 CARDINALs) with a minimum size in device px (`PMinSize`) and the window gravity
/// (`PWinGravity`, NorthWest); without a minimum only the gravity.
pub fn size_hints(min: Option<(u32, u32)>) -> [u32; 18] {
    const P_MIN_SIZE: u32 = 1 << 4;
    const P_WIN_GRAVITY: u32 = 1 << 9;
    let mut h = [0u32; 18];
    h[0] = P_WIN_GRAVITY;
    if let Some((w, hh)) = min {
        h[0] |= P_MIN_SIZE;
        h[5] = w;
        h[6] = hh;
    }
    // win_gravity NorthWest = 1
    h[17] = 1;
    h
}

/// A title as Latin-1 for the old `WM_NAME` (`STRING`): characters outside Latin-1 become `?` (`_NET_WM_NAME` has the real title).
pub fn latin1(title: &str) -> Vec<u8> {
    title.chars().map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?')).collect()
}

/// Rows of an image per core `PutImage` request: as many as fit in `max_bytes` with the request header, at least one.
pub fn rows_per_request(width: u32, max_bytes: usize) -> u32 {
    let stride = (width as usize * 4).max(1);
    (max_bytes.saturating_sub(64) / stride).clamp(1, u16::MAX as usize) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_window_size_fits_the_x_protocol() {
        assert_eq!(to_px(0, 1.0), 1);
        assert_eq!(to_px(640, 1.5), 960);
        assert_eq!(to_px(u32::MAX, 4.0), u32::from(u16::MAX));
    }

    #[test]
    fn work_area_uses_the_current_desktop_and_bounds_checks_it() {
        let values = [0, 20, 100, 80, 0, 30, 100, 70];
        assert_eq!(desktop_work_area(&values, 1), Some([0, 30, 100, 70]));
        assert_eq!(desktop_work_area(&values, 2), Some([0, 20, 100, 80]));
        assert_eq!(desktop_work_area(&values, u32::MAX), Some([0, 20, 100, 80]));
        assert_eq!(desktop_work_area(&[], 0), None);
    }

    #[test]
    fn the_scale_comes_from_sky_scale_then_xsettings_then_xft_dpi() {
        assert_eq!(scale_choice(None, None, Some(144.0)), 1.5);
        assert_eq!(scale_choice(None, Some(192.0), Some(144.0)), 2.0);
        assert_eq!(scale_choice(Some("1.25"), Some(192.0), Some(144.0)), 1.25);
        assert_eq!(scale_choice(Some("nonsense"), None, Some(96.0)), 1.0);
        assert_eq!(scale_choice(None, None, None), 1.0);
        assert_eq!(scale_choice(Some("0"), None, None), 1.0, "a zero scale is ignored");
        assert_eq!(scale_choice(Some("9"), None, None), 4.0);
        // 120 dpi = 1.25 exactly; 100 dpi rounds to 1/120 steps
        assert_eq!(scale_choice(None, None, Some(120.0)), 1.25);
        assert_eq!(scale_choice(None, None, Some(100.0)), (100.0f64 / 96.0 * 120.0).round() / 120.0);
        assert_eq!((to_px(1500, 1.5), to_px(1050, 1.5), to_logical(2250, 1.5), to_logical(1, 1.5)), (2250, 1575, 1500, 1));
    }

    fn xsettings(big: bool, entries: &[(u8, &str, Vec<u8>)]) -> Vec<u8> {
        let u16b = |v: u16| if big { v.to_be_bytes().to_vec() } else { v.to_le_bytes().to_vec() };
        let u32b = |v: u32| if big { v.to_be_bytes().to_vec() } else { v.to_le_bytes().to_vec() };
        let mut d = vec![u8::from(big), 0, 0, 0];
        d.extend(u32b(7));
        d.extend(u32b(entries.len() as u32));
        for (kind, name, value) in entries {
            d.extend([*kind, 0]);
            d.extend(u16b(name.len() as u16));
            d.extend(name.as_bytes());
            d.resize(d.len().div_ceil(4) * 4, 0);
            d.extend(u32b(0));
            d.extend(value);
        }
        d
    }

    #[test]
    fn the_dpi_is_read_from_xsettings_in_either_byte_order() {
        for big in [false, true] {
            let u32b = |v: u32| if big { v.to_be_bytes().to_vec() } else { v.to_le_bytes().to_vec() };
            let mut theme = u32b(5);
            theme.extend(b"Adwai\0\0\0");
            let data = xsettings(big, &[(1, "Net/ThemeName", theme), (2, "Gtk/Colour", vec![0; 8]), (0, "Xft/DPI", u32b(144 * 1024))]);
            assert_eq!(xsettings_dpi(&data), Some(144.0), "big endian {big}");
            let none = xsettings(big, &[(0, "Xft/Antialias", u32b(1))]);
            assert_eq!(xsettings_dpi(&none), None);
        }
        assert_eq!(xsettings_dpi(&[]), None);
        assert_eq!(xsettings_dpi(&[0, 0, 0, 0, 1, 0, 0, 0, 5, 0, 0, 0]), None, "a cut property");
    }

    #[test]
    fn buttons_are_the_kits_events() {
        assert_eq!(press_events(1, 3.0, 4.0), vec![Ev::Move(3.0, 4.0), Ev::Down(3.0, 4.0)]);
        assert_eq!(release_event(1, 3.0, 4.0), Some(Ev::Up(3.0, 4.0)));
        assert_eq!(press_events(3, 1.0, 2.0), vec![Ev::Press { button: BTN_RIGHT, x: 1.0, y: 2.0 }]);
        assert_eq!(release_event(2, 1.0, 2.0), Some(Ev::Release { button: BTN_MIDDLE, x: 1.0, y: 2.0 }));
        assert_eq!(press_events(8, 0.0, 0.0), vec![Ev::Press { button: BTN_SIDE, x: 0.0, y: 0.0 }]);
        // the wheel: up = negative, down = positive, as `wl.rs` gives a mouse wheel; its release is nothing
        assert_eq!(press_events(5, 1.0, 1.0), vec![Ev::Move(1.0, 1.0), Ev::Wheel(1.0), Ev::Scroll { dx: 0.0, dy: 1.0, smooth: false, stop: false }]);
        assert_eq!(press_events(4, 1.0, 1.0)[1], Ev::Wheel(-1.0));
        assert_eq!(press_events(6, 1.0, 1.0), vec![Ev::Scroll { dx: -1.0, dy: 0.0, smooth: false, stop: false }]);
        assert_eq!(release_event(5, 1.0, 1.0), None);
        assert!(press_events(12, 0.0, 0.0).is_empty());
    }

    const MON: [i32; 4] = [0, 0, 1920, 1080];

    #[test]
    fn a_popup_hangs_below_its_anchor_and_slides_inside_the_monitor() {
        // the cases of wl.rs's positioner test, at scale 1: the same places
        let below = Role::Popup { parent: 1, anchor: [463, 300, 97, 34], place: Place::Below, grab: true };
        assert_eq!(popup_origin(&below, (110, 280), (600, 200), 1.0, MON), Some((600 + 463, 200 + 334)));
        assert_eq!(popup_origin(&below, (110, 280), (1400, 200), 1.0, MON).map(|p| p.0), Some(1920 - 110));
        assert_eq!(popup_origin(&below, (110, 280), (600, 900), 1.0, MON).map(|p| p.1), Some(1080 - 280));
        let over = Role::Popup { parent: 1, anchor: [20, 400, 200, 34], place: Place::Over { dy: -56 }, grab: true };
        assert_eq!(popup_origin(&over, (200, 86), (100, 100), 1.0, MON), Some((120, 100 + 400 - 56)));
        let tip = Role::Tooltip { parent: 0, anchor: [488, 488, 24, 24] };
        assert_eq!(popup_origin(&tip, (200, 30), (0, 0), 1.0, MON), Some((400, 512)));
        let low = Role::Tooltip { parent: 0, anchor: [488, 1060, 24, 24] };
        assert_eq!(popup_origin(&low, (200, 30), (0, 0), 1.0, MON), Some((400, 1030)));
        assert_eq!(popup_origin(&Role::Toplevel { parent: None }, (1, 1), (0, 0), 1.0, MON), None);
    }

    #[test]
    fn the_anchor_is_scaled_and_the_second_monitor_clamps() {
        // the gear at 1.5: anchor in logical px, the parent's origin and the size in device px
        let gear = Role::Popup { parent: 0, anchor: [1400, 10, 34, 40], place: Place::Below, grab: true };
        assert_eq!(popup_origin(&gear, (510, 246), (100, 120), 1.5, [0, 0, 2560, 1600]), Some((2560 - 510, 120 + 75)));
        // a parent on a monitor right of the first: clamped to that monitor, not the first
        let right = [2560, 0, 1920, 1080];
        assert_eq!(popup_origin(&gear, (510, 246), (2560 + 1000, 0), 1.0, right).map(|p| p.0), Some(2560 + 1920 - 510));
        assert_eq!(monitor_at(&[[0, 0, 2560, 1600], right], (3000, 50), [0, 0, 4480, 1600]), right);
        assert_eq!(monitor_at(&[[0, 0, 2560, 1600], right], (3000, 1500), [0, 0, 4480, 1600]), right, "below it: the nearest");
        assert_eq!(monitor_at(&[], (5, 5), [0, 0, 800, 600]), [0, 0, 800, 600]);
    }

    #[test]
    fn the_work_area_is_the_monitor_without_the_panels_struts() {
        // the laptop: a 66 px panel along the top of a 2560 x 1600 screen
        let panel = Strut::from_values(&[0, 0, 66, 0, 0, 0, 0, 0, 0, 2559, 0, 0]).expect("partial");
        assert_eq!(work_area([0, 0, 2560, 1600], (2560, 1600), &[panel]), [0, 66, 2560, 1534]);
        // a second monitor beside it is not touched by that panel's x range
        assert_eq!(work_area([2560, 0, 1920, 1080], (4480, 1600), &[panel]), [2560, 0, 1920, 1080]);
        // the old 4-value strut covers its whole edge; a bottom strut is from the screen's bottom
        let old = Strut::from_values(&[0, 0, 0, 40]).expect("strut");
        assert_eq!(work_area([0, 0, 2560, 1600], (2560, 1600), &[panel, old]), [0, 66, 2560, 1494]);
        assert_eq!(Strut::from_values(&[1, 2, 3]), None);
        // a strut that eats everything is ignored
        let huge = Strut::from_values(&[0, 0, 5000, 0]).expect("strut");
        assert_eq!(work_area([0, 0, 800, 600], (800, 600), &[huge]), [0, 0, 800, 600]);
    }

    #[test]
    fn the_frame_is_centred_in_the_work_area() {
        // the laptop under a 66 px panel, i3's frame 3, 3, 32, 3: a 2250 x 1462 window and its frame fill the height exactly
        assert_eq!(frame_origin([0, 66, 2560, 1534], (2250, 1499), [3, 3, 32, 3]), (152, 66));
        assert_eq!(frame_origin([0, 66, 2560, 1534], (960, 600), [3, 3, 32, 3]), (797, 66 + (1534 - 635) / 2));
        // larger than the area: at its top-left
        assert_eq!(frame_origin([0, 66, 800, 600], (2000, 2000), [0; 4]), (0, 66));
    }

    #[test]
    fn property_texts() {
        assert_eq!(rmlvo(b"evdev\0pc105\0us,ru\0\0grp:alt_shift_toggle\0"), ["evdev", "pc105", "us,ru", "", "grp:alt_shift_toggle"].map(String::from));
        assert_eq!(rmlvo(b""), ["evdev", "pc105", "us", "", ""].map(String::from));
        assert_eq!(wm_class("light-year"), b"light-year\0light-year\0".to_vec());
        let h = size_hints(Some((900, 700)));
        assert_eq!((h[0], h[5], h[6], h[17]), (16 | 512, 900, 700, 1));
        assert_eq!(size_hints(None)[0], 512);
        assert_eq!(latin1("Edit événement — x"), b"Edit \xe9v\xe9nement ? x".to_vec());
        assert_eq!(rows_per_request(2250, 262_140), (262_140 - 64) / 9000);
        assert_eq!(rows_per_request(100_000, 100), 1);
    }
}
