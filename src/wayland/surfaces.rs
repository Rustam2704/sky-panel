//! The panel's own small windows (plan 2.5a tooltip, 2.5b right-click menu): the shared pieces and the glue to the application.
//!
//! * [`Ui`]: the font the original's Qt text uses (`kdeglobals [General] font=`, else Noto Sans 10 pt, the Qt default of the bench), the
//!   colours of the Sky theme (`theme.json`: `surface`, `border`, `foreground`; the frame is the theme's `dialogs/background.svg`
//!   nine-patch with the installer's token substitution) and the icon theme chain (`kdeglobals [Icons] Theme=`, default `breeze`).
//! * [`ShadowSet`]: the eight `org_kde_kwin_shadow` pictures of a window (blurred, generated here: the original's come from the Plasma
//!   theme's shadow code, `KSvg` `FrameSvg::shadowMargins` / `Plasma::DialogShadows`, which has no counterpart without Qt).
//! * [`Surfaces`]: the state of both windows and the loop timers (the tooltip's 700 ms and 200 ms), driven by the effects of the input
//!   model (`Panel::input`): `Hover` -> tooltip, a press of any button -> tooltip dismiss, a right press on a button the area does not
//!   accept -> the menu. The `impl App` blocks at the end are the protocol dispatchers (xdg_surface configure,
//!   xdg_popup configure / popup_done; the xdg_wm_base ping is answered by the tray's `WmBaseData`, the one binding of the global).

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_uchar, c_void};
use std::path::PathBuf;

use calloop::timer::{TimeoutAction, Timer};
use calloop::{LoopHandle, RegistrationToken};
use smithay_client_toolkit::compositor::CompositorState;
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use tiny_skia::Pixmap;
use wayland_client::protocol::{wl_seat::WlSeat, wl_shm, wl_surface::WlSurface};
use wayland_client::{Connection, QueueHandle};
use wayland_protocols::xdg::shell::client::xdg_popup::{self, XdgPopup};
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};

use super::app::{App, Globals, Plain};
use super::popup::{self, Menu};
use super::protocols::shadow::client::org_kde_kwin_shadow::OrgKdeKwinShadow;
use super::protocols::shadow::client::org_kde_kwin_shadow_manager::OrgKdeKwinShadowManager;
use super::tooltip::{self, Act, Follow, IRectQ, LiveAct, LiveRefresh, Owner, TipModel, TipWindow};
use crate::data::proc::{LiveKind, TipSample, TipSampler};
use crate::layout::Rect;
use crate::log;
use crate::render::icons::{IconThemes, foreign};
use crate::render::ninepatch::{self, NinePatch};
use crate::render::text::{Run, TextEngine, TextStyle};
use crate::settings::pyvalue;
use crate::tray::ctl::TipChange;

/// Which own window an xdg object belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Tooltip,
    Menu,
}

/// User data of the `xdg_surface` of a tooltip or a menu.
pub struct SurfaceData {
    pub kind: Kind,
}

impl Dispatch2<XdgSurface, App> for SurfaceData {
    fn event(&self, app: &mut App, proxy: &XdgSurface, event: xdg_surface::Event, _: &Connection, _: &QueueHandle<App>) {
        if let xdg_surface::Event::Configure { serial } = event {
            proxy.ack_configure(serial);
            app.own_surface_configured(self.kind);
        }
    }
}

/// User data of the `xdg_popup` of the menu: which opening it belongs to (a late event of a closed menu is ignored).
pub struct PopupData {
    pub generation: u32,
}

impl Dispatch2<XdgPopup, App> for PopupData {
    fn event(&self, app: &mut App, _: &XdgPopup, event: xdg_popup::Event, _: &Connection, _: &QueueHandle<App>) {
        match event {
            xdg_popup::Event::Configure { x, y, width, height } => app.menu_popup_configure(self.generation, (x, y, width, height)),
            xdg_popup::Event::PopupDone => app.menu_popup_done(self.generation),
            xdg_popup::Event::Repositioned { .. } => {}
            _ => {}
        }
    }
}

// ----------------------------------------------------------------------------------------------------------------------------------
// fonts, colours, frame

pub use crate::data::sessionconfig::{
    SessionConfig, data_dirs, delay_from_plasmarc, font_from_kdeglobals, icon_theme_from_kdeglobals, theme_from_plasmarc,
};

/// The pixel size Qt gives a font set by point size: `QFontDatabasePrivate::load` (`qfontdatabase.cpp:2867`) turns `pointSize * dpi / 72`
/// (logical dpi 96) into a whole number of pixels (`std::floor(x * 100 + 0.5) / 100`, then `qRound`), so 11.5 pt is 15 px and 10 pt is 13 px,
/// not 15.33 and 13.33.
pub fn qt_pixel_size(point_size: f64) -> f64 {
    let px = (point_size * 96.0 / 72.0 * 100.0 + 0.5).floor() / 100.0;
    px.round()
}

type FcBool = c_int;

#[link(name = "fontconfig")]
unsafe extern "C" {
    fn FcPatternCreate() -> *mut c_void;
    fn FcPatternDestroy(p: *mut c_void);
    fn FcPatternAddString(p: *mut c_void, object: *const c_char, s: *const c_uchar) -> FcBool;
    fn FcPatternGetString(p: *const c_void, object: *const c_char, n: c_int, s: *mut *mut c_uchar) -> c_int;
    fn FcPatternAddInteger(p: *mut c_void, object: *const c_char, i: c_int) -> FcBool;
    fn FcPatternGetInteger(p: *const c_void, object: *const c_char, n: c_int, i: *mut c_int) -> c_int;
    fn FcConfigSubstitute(config: *mut c_void, p: *mut c_void, kind: c_int) -> FcBool;
    fn FcDefaultSubstitute(p: *mut c_void);
    fn FcFontMatch(config: *mut c_void, p: *mut c_void, result: *mut c_int) -> *mut c_void;
}

/// `FC_WEIGHT_BOLD`: fontconfig's weight of a bold style (`QFont::Bold` = 700 maps to it).
const FC_WEIGHT_BOLD: c_int = 200;

/// What `FcFontMatch` answers for `family` (with `weight` when given): the file, the family it names first and its weight.
struct FcMatch {
    file: PathBuf,
    family: String,
    weight: c_int,
}

fn fc_match(family: &str, weight: Option<c_int>) -> Option<FcMatch> {
    let name = CString::new(family).ok()?;
    // SAFETY: plain fontconfig calls on a pattern created here and destroyed here; the strings are copied before the pattern goes.
    unsafe {
        let pattern = FcPatternCreate();
        if pattern.is_null() {
            return None;
        }
        FcPatternAddString(pattern, c"family".as_ptr(), name.as_ptr().cast());
        if let Some(w) = weight {
            FcPatternAddInteger(pattern, c"weight".as_ptr(), w);
        }
        FcConfigSubstitute(std::ptr::null_mut(), pattern, 0);
        FcDefaultSubstitute(pattern);
        let mut result = 0;
        let found = FcFontMatch(std::ptr::null_mut(), pattern, &mut result);
        let mut answer = None;
        if !found.is_null() {
            let string = |object: &CStr| {
                let mut s: *mut c_uchar = std::ptr::null_mut();
                (FcPatternGetString(found, object.as_ptr(), 0, &mut s) == 0 && !s.is_null())
                    .then(|| CStr::from_ptr(s.cast()).to_string_lossy().into_owned())
            };
            let mut w: c_int = 0;
            let w = if FcPatternGetInteger(found, c"weight".as_ptr(), 0, &mut w) == 0 { w } else { 0 };
            if let Some(file) = string(c"file") {
                answer = Some(FcMatch { file: PathBuf::from(file), family: string(c"family").unwrap_or_default(), weight: w });
            }
            FcPatternDestroy(found);
        }
        FcPatternDestroy(pattern);
        answer
    }
}

/// The file fontconfig matches for `family` (what Qt's font database resolves the default font to).
pub fn font_file(family: &str) -> Option<PathBuf> {
    fc_match(family, None).map(|m| m.file)
}

/// The bold file of `family` (`family:weight=bold`, what fontconfig gives Qt and Pango for a bold run): accepted only when
/// fontconfig answers with the same family at a bold weight, so a family without a bold style gives `None` (not a substitute,
/// not the regular file).
pub fn bold_font_file(family: &str) -> Option<PathBuf> {
    fc_match(family, Some(FC_WEIGHT_BOLD))
        .filter(|m| m.family.eq_ignore_ascii_case(family) && m.weight >= FC_WEIGHT_BOLD)
        .map(|m| m.file)
}

/// `FC_WEIGHT_LIGHT`: fontconfig's weight of a light style (300).
const FC_WEIGHT_LIGHT: c_int = 50;

/// The light file of `family`, accepted only when fontconfig answers with that family at a light weight.
pub fn light_font_file(family: &str) -> Option<PathBuf> {
    fc_match(family, Some(FC_WEIGHT_LIGHT))
        .filter(|m| m.family.eq_ignore_ascii_case(family) && m.weight <= FC_WEIGHT_LIGHT)
        .map(|m| m.file)
}

/// `dialogs/background.svg` of the Sky Plasma theme (tokens `@COLOUR_SURFACE@`, `@COLOUR_BORDER@`); the installer substitutes them from
/// `theme.json`, here they are substituted the same way from the text the panel already read.
const FRAME_SVG: &str = include_str!("../../vendor/setup/desktop-hosts/spectre/share/plasma/desktoptheme/sky/dialogs/background.svg");

/// Resolve the dialog frame SVG from installed Plasma themes: `<data dir>/plasma/desktoptheme/<theme_name>/dialogs/background.svg`,
/// falling back to the `"default"` theme. Returns the path and SVG file contents.
/// If only a `.svgz` is found for a candidate, logs `frame-svgz-unsupported` and continues.
fn frame_svg(env: &dyn Fn(&str) -> Option<String>, theme_name: &str) -> Option<(PathBuf, String)> {
    let dirs = data_dirs(env);
    let themes: Vec<&str> = if theme_name.is_empty() || theme_name == "default" {
        vec!["default"]
    } else {
        vec![theme_name, "default"]
    };

    for theme in themes {
        for dir in &dirs {
            let base = dir.join("plasma").join("desktoptheme").join(theme).join("dialogs");
            let svg = base.join("background.svg");
            let svgz = base.join("background.svgz");
            if svg.is_file() {
                if let Ok(text) = std::fs::read_to_string(&svg) {
                    return Some((svg, text));
                }
            } else if svgz.is_file() {
                log::warn("frame-svgz-unsupported", &[("path", &svgz.display().to_string())]);
            }
        }
    }
    None
}

/// The Sky look of the owner's drop-down menus (`desktop/share/sky-desktop/popmenu.py` `STYLE`): the tokens of `theme.json`
/// the menus use and the menu font. One source: the theme file; the defaults are the repo's values of today.
#[derive(Clone, Debug, PartialEq)]
pub struct Sky {
    pub background: [u8; 3],
    pub surface: [u8; 3],
    pub surface_raised: [u8; 3],
    pub border: [u8; 3],
    pub foreground: [u8; 3],
    pub text: [u8; 3],
    pub warning: [u8; 3],
    /// The state that is fine (the ping menu's dot).
    pub success: [u8; 3],
    pub muted: [u8; 3],
    pub accent: [u8; 3],
    pub light: [u8; 3],
    pub danger: [u8; 3],
    /// The calendar's week numbers and the days of the neighbouring months.
    pub dim: [u8; 3],
    /// `@FONT@` (Consolas), loaded into the engine when its file is found; else the windows' own family.
    pub font: String,
}

impl Sky {
    fn from_theme(theme: &pyvalue::Value, font: String) -> Sky {
        let pick = |key: &str, default: [u8; 3]| theme.get(key).and_then(pyvalue::Value::as_str).and_then(|h| crate::theme::parse_hex(h).ok()).map_or(default, |c| [c.0, c.1, c.2]);
        Sky {
            background: pick("background", [0, 0, 0]),
            surface: pick("surface", [0x12, 0x17, 0x1a]),
            surface_raised: pick("surface_raised", [0x1b, 0x23, 0x29]),
            border: pick("border", [0x1e, 0x26, 0x2c]),
            foreground: pick("foreground", [0xdf, 0xe8, 0xee]),
            text: pick("text", [0xc6, 0xd0, 0xd9]),
            warning: pick("warning", [0xfe, 0xbc, 0x2e]),
            success: pick("success", [0x28, 0xc8, 0x40]),
            muted: pick("muted", [0x5b, 0x6b, 0x76]),
            accent: pick("accent", [0x0d, 0x8e, 0xcb]),
            light: pick("light", [0x48, 0xda, 0xf9]),
            danger: pick("danger", [0xff, 0x5f, 0x57]),
            dim: pick("dim", [0x3f, 0x4a, 0x52]),
            font,
        }
    }
}

/// Fonts, colours, frame and icons of the own windows.
pub struct Ui {
    pub engine: TextEngine,
    pub sky: Sky,
    family: String,
    pt: f64,
    pub fg: [u8; 4],
    frame: NinePatch,
    icons: IconThemes,
    icon_theme: String,
    icon_cache: HashMap<String, HashMap<(u32, u32), Option<Pixmap>>>,
}

impl Ui {
    /// `None` when no font can be loaded or the theme text is not a theme (the windows are then not shown; the log says why).
    pub fn load(env: &dyn Fn(&str) -> Option<String>, theme_text: &str, session: &SessionConfig) -> Option<Ui> {
        let family = &session.font_family;
        let pt = session.font_pt;
        let file = font_file(family)?;
        let theme = pyvalue::Value::from_serde(&serde_json::from_str::<serde_json::Value>(theme_text).ok()?);
        // the menus' font (`@FONT@`): fontconfig answers with a substitute for an unknown family, so the loaded face is asked for its name
        let sky_name = theme.get("font").and_then(pyvalue::Value::as_str).unwrap_or("Consolas").to_string();
        let sky_file = font_file(&sky_name).filter(|f| *f != file);
        // the Sky font's bold file beside the regular one: the calendar's bold texts are drawn with it, as GTK drew them
        let sky_bold = bold_font_file(&sky_name).filter(|f| *f != file && Some(f) != sky_file.as_ref());
        // the panel's faces (Diablo, Diablo Cyr) from where the bar takes them: the clock menu writes its date in the panel font
        let panel_faces: Vec<PathBuf> = crate::data::clock::font_dir(env).map_or_else(Vec::new, |dir| {
            ["Diablo.ttf", "DiabloCyr.ttf"].into_iter().map(|name| dir.join(name)).filter(|p| p.is_file()).collect()
        });
        let mut files = vec![file.as_path()];
        files.extend(sky_file.as_deref());
        files.extend(sky_bold.as_deref());
        files.extend(panel_faces.iter().map(PathBuf::as_path));
        let engine = TextEngine::new(&files).ok()?;
        let family = engine.families().into_iter().find(|f| f.eq_ignore_ascii_case(family)).or_else(|| engine.families().into_iter().next())?;
        let sky_font = engine.families().into_iter().find(|f| f.eq_ignore_ascii_case(&sky_name)).unwrap_or_else(|| family.clone());
        let sky = Sky::from_theme(&theme, sky_font);
        let fg = theme.get("foreground").and_then(pyvalue::Value::as_str).and_then(|h| crate::theme::parse_hex(h).ok()).map_or([223, 232, 238, 255], |c| [c.0, c.1, c.2, 255]);
        let frame = match frame_svg(env, &session.theme_name) {
            Some((path, text)) => {
                let substituted = ninepatch::substitute_tokens(&text, &theme);
                match NinePatch::from_svg(&substituted) {
                    Some(f) => {
                        log::info("frame-source", &[("source", "file"), ("path", &path.display().to_string())]);
                        f
                    }
                    None => {
                        log::info("frame-source", &[("source", "built-in"), ("reason", "invalid-svg")]);
                        NinePatch::from_svg(&ninepatch::substitute_tokens(FRAME_SVG, &theme))?
                    }
                }
            }
            None => {
                log::info("frame-source", &[("source", "built-in"), ("reason", "not-found")]);
                NinePatch::from_svg(&ninepatch::substitute_tokens(FRAME_SVG, &theme))?
            }
        };
        Some(Ui {
            engine,
            sky,
            family,
            pt,
            fg,
            frame,
            icons: IconThemes::from_env(env),
            icon_theme: session.icon_theme.clone(),
            icon_cache: HashMap::new(),
        })
    }

    /// The text style of a line of `factor` times the default font (the tooltip heading is 1.15, the menu 1.0) at `dpr`.
    pub fn style(&self, factor: f64, dpr: f64) -> TextStyle {
        TextStyle {
            family: self.family.clone(),
            size_px: qt_pixel_size(self.pt * factor) as f32,
            colour: self.fg,
            tabular_figures: false,
            bold: false,
            dpr,
            opacity: 1.0,
        }
    }

    pub fn shape(&mut self, text: &str, style: &TextStyle) -> Run {
        self.engine.shape(text, style)
    }

    /// Greedy wrap of one paragraph at `max` logical px (Qt `Text.Wrap`: at spaces, anywhere when one word is wider than the line).
    pub fn wrap(&mut self, paragraph: &str, style: &TextStyle, max: f64) -> Vec<String> {
        if paragraph.is_empty() {
            return vec![String::new()];
        }
        let mut lines: Vec<String> = Vec::new();
        let mut line = String::new();
        for word in paragraph.split(' ') {
            let candidate = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if self.engine.shape(&candidate, style).width <= max {
                line = candidate;
                continue;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            // the word alone: break it anywhere when it does not fit
            let mut piece = String::new();
            for ch in word.chars() {
                let mut next = piece.clone();
                next.push(ch);
                if !piece.is_empty() && self.engine.shape(&next, style).width > max {
                    lines.push(std::mem::take(&mut piece));
                }
                piece.push(ch);
            }
            line = piece;
        }
        if !line.is_empty() {
            lines.push(line);
        }
        lines
    }

    /// The dialog frame at `w` x `h` device px.
    pub fn frame(&self, w: u32, h: u32, dpr: f64) -> Option<Pixmap> {
        self.frame.render(w, h, dpr as f32)
    }

    /// The icon `name` of the current theme at `box_logical` x `box_logical` logical px.
    pub fn icon(&mut self, name: &str, box_logical: u32, dpr: f64) -> Option<Pixmap> {
        self.icon_from(None, name, box_logical, dpr)
    }

    /// As [`Ui::icon`], asking `first` before the session's theme (the Sky menus take their gear from `Sky-Dark-Icons` whatever
    /// the session's icon theme is: `popmenu.settings_button`).
    pub fn icon_from(&mut self, first: Option<&str>, name: &str, box_logical: u32, dpr: f64) -> Option<Pixmap> {
        let cache_key = first.map_or_else(|| name.to_string(), |theme| format!("{theme}/{name}"));
        self.icon_cached(cache_key, first, name, box_logical, dpr, false)
    }

    /// A program's icon, found by the dock's rule ([`IconThemes::launcher_icon`]): a name the themes do not know gets the
    /// fallback icon.
    pub(super) fn program_icon(&mut self, name: &str, box_logical: u32, dpr: f64) -> Option<Pixmap> {
        // no icon name holds a NUL: the fallback of a program's name is never the answer to a plain lookup of it
        self.icon_cached(format!("\0{name}"), None, name, box_logical, dpr, true)
    }

    fn icon_cached(&mut self, cache_key: String, first: Option<&str>, name: &str, box_logical: u32, dpr: f64, program: bool) -> Option<Pixmap> {
        let px = (f64::from(box_logical) * dpr).round() as u32;
        if let Some(cached) = self.icon_cache.get(&cache_key).and_then(|sizes| sizes.get(&(box_logical, px))) {
            return cached.clone();
        }
        let chain: Vec<&str> = first.into_iter().chain([self.icon_theme.as_str(), "breeze"]).collect();
        let size = box_logical as i32;
        let path = if program { self.icons.launcher_icon(&chain, name, size, 1) } else { self.icons.lookup(&chain, name, size, 1) };
        let result = match path {
            Some(ref path) if path.extension().and_then(|e| e.to_str()) == Some("svg") => {
                crate::render::icons::read_svg(path).ok().and_then(|data| String::from_utf8(data).ok()).and_then(|text| {
                    let hex = format!("#{:02x}{:02x}{:02x}", self.fg[0], self.fg[1], self.fg[2]);
                    // Breeze's symbolic status icons declare ColorScheme-Text as #31363b.
                    // Recolour that palette entry exactly as the panel's other text icons.
                    let svg = scheme_text_colour(&text, &hex).replace("#232629", &hex).replace("#dfdfdf", &hex).replace("#31363b", &hex);
                    foreign::picture(&foreign::Ask { kind: foreign::Kind::SvgStretch, size: (px, px), bytes: svg.as_bytes() }, path)
                })
            }
            Some(ref path) => crate::render::icons::icon_pixmap(path, px, px),
            None => None,
        };
        self.icon_cache.entry(cache_key).or_default().insert((box_logical, px), result.clone());
        result
    }
}

/// A symbolic icon's own stylesheet (`<style id="current-color-scheme">`) names its text colour as `.ColorScheme-Text { color:#…; }`
/// and draws with `currentColor`: the toolkits put the widget's text colour there (KIconLoader, GTK). This does the same for
/// `hex`; an icon without that rule is returned as it is.
fn scheme_text_colour(svg: &str, hex: &str) -> String {
    let Some(rule) = svg.find(".ColorScheme-Text") else { return svg.to_string() };
    let Some(colour) = svg[rule..].find("color:").map(|at| rule + at + "color:".len()) else { return svg.to_string() };
    let Some(end) = svg[colour..].find([';', '}']).map(|at| colour + at) else { return svg.to_string() };
    format!("{}{hex}{}", &svg[..colour], &svg[end..])
}

// ----------------------------------------------------------------------------------------------------------------------------------
// shadows and buffers

/// Premultiplied RGBA bytes `src` written into `dst` as wl_shm ARGB8888 (little endian: B, G, R, A): red and blue swap places
/// in each pixel. Whole words, no allocation: this runs over the whole window on every frame (3375 × 2363 px at scale 2.25).
pub fn write_argb(src: &[u8], dst: &mut [u8]) {
    let (src, _) = src.as_chunks::<4>();
    let (dst, _) = dst.as_chunks_mut::<4>();
    for (s, d) in src.iter().zip(dst.iter_mut()) {
        let v = u32::from_le_bytes(*s);
        let swapped = (v & 0xFF00_FF00) | ((v & 0xFF) << 16) | ((v >> 16) & 0xFF);
        *d = swapped.to_le_bytes();
    }
}

/// A wl_shm buffer holding `pm`.
pub fn buffer_of(pool: &mut SlotPool, pm: &Pixmap) -> Option<Buffer> {
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    let (buffer, canvas) = pool.create_buffer(w, h, w * 4, wl_shm::Format::Argb8888).ok()?;
    // the pool may hand out a slot rounded up to its alignment: the picture fills the first `w * h * 4` bytes
    let src = pm.data();
    write_argb(src, canvas.get_mut(..src.len())?);
    Some(buffer)
}

/// One blurred shadow: the eight pieces of `org_kde_kwin_shadow` for the offsets `(left, top, right, bottom)`.
pub struct ShadowSet {
    pub offsets: (u32, u32, u32, u32),
    /// left, top-left, top, top-right, right, bottom-right, bottom, bottom-left
    pieces: Vec<Buffer>,
}

/// A box blur of the alpha channel in two directions (three passes approximate a Gaussian).
fn blur_alpha(alpha: &mut [f32], w: usize, h: usize, radius: usize) {
    if radius == 0 {
        return;
    }
    let mut tmp = vec![0.0f32; alpha.len()];
    for _ in 0..3 {
        for y in 0..h {
            for x in 0..w {
                let (a, b) = (x.saturating_sub(radius), (x + radius).min(w - 1));
                let sum: f32 = (a..=b).map(|i| alpha[y * w + i]).sum();
                tmp[y * w + x] = sum / (2 * radius + 1) as f32;
            }
        }
        for x in 0..w {
            for y in 0..h {
                let (a, b) = (y.saturating_sub(radius), (y + radius).min(h - 1));
                let sum: f32 = (a..=b).map(|i| tmp[i * w + x]).sum();
                alpha[y * w + x] = sum / (2 * radius + 1) as f32;
            }
        }
    }
}

/// The picture of the shadow of a body: `strength` is the peak alpha of a black shadow, the body is a `core` px square in the middle.
pub fn shadow_picture(offsets: (u32, u32, u32, u32), strength: f32) -> (Pixmap, u32) {
    let core = 6u32;
    let (l, t, r, b) = offsets;
    let (w, h) = ((l + core + r) as usize, (t + core + b) as usize);
    let mut alpha = vec![0.0f32; w * h];
    // the body starts half the offset in from the window edge: the shadow is dense under the window and fades to its outer edge
    for y in (t as usize)..(t + core) as usize {
        for x in (l as usize)..(l + core) as usize {
            alpha[y * w + x] = strength;
        }
    }
    let radius = ((l.max(r).max(t).max(b)) as usize / 3).max(1);
    blur_alpha(&mut alpha, w, h, radius);
    let mut pm = Pixmap::new(w as u32, h as u32).unwrap_or_else(unreachable_pixmap);
    for (i, px) in pm.pixels_mut().iter_mut().enumerate() {
        let a = (alpha[i] * 255.0).round().clamp(0.0, 255.0) as u8;
        *px = tiny_skia::PremultipliedColorU8::from_rgba(0, 0, 0, a).unwrap_or(tiny_skia::PremultipliedColorU8::TRANSPARENT);
    }
    (pm, core)
}

/// A 1 x 1 picture for the case `Pixmap::new` failed (out of memory); the shadow is then one transparent pixel.
fn unreachable_pixmap() -> Pixmap {
    Pixmap::new(1, 1).unwrap_or_else(|| std::process::abort())
}

impl ShadowSet {
    pub fn new(pool: &mut SlotPool, offsets: (u32, u32, u32, u32), strength: f32) -> Option<ShadowSet> {
        let (l, t, r, b) = offsets;
        let (pic, core) = shadow_picture(offsets, strength);
        let mut sub = |x: u32, y: u32, w: u32, h: u32| -> Option<Buffer> {
            let rect = tiny_skia::IntRect::from_xywh(x as i32, y as i32, w.max(1), h.max(1))?;
            let part = pic.clone_rect(rect)?;
            buffer_of(pool, &part)
        };
        let pieces = vec![
            sub(0, t, l, core)?,
            sub(0, 0, l, t)?,
            sub(l, 0, core, t)?,
            sub(l + core, 0, r, t)?,
            sub(l + core, t, r, core)?,
            sub(l + core, t + core, r, b)?,
            sub(l, t + core, core, b)?,
            sub(0, t + core, l, b)?,
        ];
        Some(ShadowSet { offsets, pieces })
    }

    /// Attach the pieces to a new `org_kde_kwin_shadow` of `surface` (`attach_*`, the four offsets, `commit`).
    pub fn attach_to(&self, manager: &OrgKdeKwinShadowManager, surface: &WlSurface, qh: &QueueHandle<App>) -> OrgKdeKwinShadow {
        let s = manager.create(surface, qh, Plain);
        let p = &self.pieces;
        s.attach_left(p[0].wl_buffer());
        s.attach_top_left(p[1].wl_buffer());
        s.attach_top(p[2].wl_buffer());
        s.attach_top_right(p[3].wl_buffer());
        s.attach_right(p[4].wl_buffer());
        s.attach_bottom_right(p[5].wl_buffer());
        s.attach_bottom(p[6].wl_buffer());
        s.attach_bottom_left(p[7].wl_buffer());
        let (l, t, r, b) = self.offsets;
        s.set_left_offset(f64::from(l));
        s.set_top_offset(f64::from(t));
        s.set_right_offset(f64::from(r));
        s.set_bottom_offset(f64::from(b));
        s.commit();
        s
    }
}

// ----------------------------------------------------------------------------------------------------------------------------------
// the glue

/// What the windows need from the application for one call.
pub struct Env<'a> {
    pub globals: &'a Globals,
    pub compositor: &'a CompositorState,
    pub pool: &'a mut SlotPool,
    pub qh: &'a QueueHandle<App>,
    pub tip_shadow: Option<&'a ShadowSet>,
    pub menu_shadow: Option<&'a ShadowSet>,
}

/// What a panel tells about one of its areas (built by `Panel::area_info`).
#[derive(Clone, Debug, PartialEq)]
pub struct AreaInfo {
    pub key: String,
    pub kind: String,
    /// the item's rectangle in the panel window, logical px
    pub slot: Rect,
    /// the `<tool>` text; `None` or empty = no tooltip
    pub tooltip: Option<String>,
}

/// Where a panel is, in global logical px (from the output's xdg_output) and how it is scaled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelGeom {
    pub window: IRectQ,
    pub screen: IRectQ,
    pub scale120: u32,
}

impl PanelGeom {
    pub fn dpr(&self) -> f64 {
        f64::from(self.scale120) / 120.0
    }
}

/// What the loop timers call back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerKind {
    Show,
    Hide,
}

pub struct Surfaces {
    ui: Option<Ui>,
    handle: Option<LoopHandle<'static, App>>,
    model: TipModel,
    tip: TipWindow,
    pub(crate) menu: Menu,
    tip_shadow: Option<ShadowSet>,
    menu_shadow: Option<ShadowSet>,
    shadows_built: bool,
    show_timer: Option<RegistrationToken>,
    hide_timer: Option<RegistrationToken>,
    /// the area the pointer is on (the show timer shows this one's tooltip)
    hover: Option<Owner>,
    /// the tray grid's cells under the pointer: anchor (global logical px) and text, by owner (`tray/<key>`); the panels' hit tables
    /// know nothing of the popup, so these facts come with the grid's `TipChange`s
    tray_tips: HashMap<Owner, TrayTip>,
    /// the live tooltip (cpu, memory, gpu) on screen, if any: its 0.5 s timer exists exactly while it is shown
    live: LiveRefresh,
    live_timer: Option<RegistrationToken>,
    /// the live tooltip's own counters (a 0.5 s window) and the widest text of the show (its reserved width)
    tip_sampler: TipSampler,
    live_reserve: Option<String>,
}

impl Surfaces {
    pub fn new(env: &dyn Fn(&str) -> Option<String>, theme_text: &str, session: &SessionConfig) -> Surfaces {
        let ui = Ui::load(env, theme_text, session);
        if ui.is_none() {
            log::warn("surfaces-no-ui", &[("effect", "no tooltips and no right-click menu (font or theme not loadable)")]);
        }
        Surfaces {
            ui,
            handle: None,
            model: TipModel::new(session.tooltip_delay_ms),
            tip: TipWindow::new(),
            menu: Menu::default(),
            tip_shadow: None,
            menu_shadow: None,
            shadows_built: false,
            show_timer: None,
            hide_timer: None,
            hover: None,
            tray_tips: HashMap::new(),
            live: LiveRefresh::default(),
            live_timer: None,
            tip_sampler: TipSampler::from_env(env),
            live_reserve: None,
        }
    }

    pub fn reload_ui(&mut self, env: &dyn Fn(&str) -> Option<String>, theme_text: &str, session: &SessionConfig) {
        self.ui = Ui::load(env, theme_text, session);
        if self.ui.is_none() {
            log::warn("surfaces-no-ui", &[("effect", "no tooltips and no right-click menu (font or theme not loadable)")]);
        }
    }

    pub fn set_tooltip_delay(&mut self, ms: u32) {
        self.model.set_delay(ms);
    }

    /// The loop handle the one-shot timers are registered on.
    pub fn set_loop(&mut self, handle: LoopHandle<'static, App>) {
        self.handle = Some(handle);
    }

    pub fn menu_surface(&self) -> Option<&WlSurface> {
        self.menu.surface()
    }

    pub fn tooltip_surface(&self) -> Option<&WlSurface> {
        self.tip.surface()
    }

    fn arm(&mut self, kind: TimerKind, ms: u32) {
        self.cancel(kind);
        let Some(handle) = &self.handle else { return };
        let token = handle.insert_source(Timer::from_duration(std::time::Duration::from_millis(u64::from(ms))), move |_, _, app: &mut App| {
            app.tooltip_timer(kind);
            TimeoutAction::Drop
        });
        match (token, kind) {
            (Ok(t), TimerKind::Show) => self.show_timer = Some(t),
            (Ok(t), TimerKind::Hide) => self.hide_timer = Some(t),
            (Err(e), _) => log::error("timer-failed", &[("timer", "tooltip"), ("error", &e.to_string())]),
        }
    }

    fn cancel(&mut self, kind: TimerKind) {
        let slot = match kind {
            TimerKind::Show => &mut self.show_timer,
            TimerKind::Hide => &mut self.hide_timer,
        };
        if let (Some(token), Some(handle)) = (slot.take(), &self.handle) {
            handle.remove(token);
        }
    }

    /// A timer fired: its token is spent.
    fn spent(&mut self, kind: TimerKind) {
        match kind {
            TimerKind::Show => self.show_timer = None,
            TimerKind::Hide => self.hide_timer = None,
        }
    }

    pub fn build_shadows(&mut self, pool: &mut SlotPool) {
        if self.shadows_built {
            return;
        }
        self.shadows_built = true;
        self.tip_shadow = ShadowSet::new(pool, tooltip::SHADOW, 0.35);
        self.menu_shadow = ShadowSet::new(pool, popup::SHADOW, 0.4);
    }

    /// Execute what the model decided.
    fn run(&mut self, acts: Vec<Act>, cx: &mut Cx<'_, '_>) {
        for act in acts {
            match act {
                Act::ArmShow(ms) => self.arm(TimerKind::Show, ms),
                Act::CancelShow => self.cancel(TimerKind::Show),
                Act::ArmHide(ms) => self.arm(TimerKind::Hide, ms),
                Act::CancelHide => self.cancel(TimerKind::Hide),
                Act::Show(owner) => self.show(&owner, cx),
                Act::Hide => {
                    if self.tip.is_mapped() {
                        log::info("tooltip", &[("state", "hide")]);
                    }
                    self.tip.hide();
                    let live = self.live.hidden();
                    self.live_act(live);
                }
            }
        }
    }

    /// `Act::Show`: make (or move) the window; when no window can be made the model is told so (review R-25: `visible` is only
    /// set by `shown()` after the window exists; a failed show leaves no owner and no armed state behind).
    fn show(&mut self, owner: &Owner, cx: &mut Cx<'_, '_>) {
        if let Err(why) = self.try_show(owner, cx, false) {
            log::warn("tooltip", &[("state", "show-failed"), ("item", &owner.key), ("why", why)]);
            let acts = self.model.show_failed();
            self.run(acts, cx);
        }
    }

    /// An error = nothing could be shown, and why (the caller resets the model); the empty-text case is handled by the model inside and is
    /// `Ok`. A first show is `Ok` before its picture is out: that goes with the configure (`tooltip_configured`).
    /// `refresh` = a tick of the live tooltip redraws its new numbers (not logged: it is not a show).
    fn try_show(&mut self, owner: &Owner, cx: &mut Cx<'_, '_>, refresh: bool) -> Result<(), &'static str> {
        // a tray cell's text and anchor came with its `TipChange`; a panel item's are asked from the panel's hit table
        let (text, cell, live) = match self.tray_tips.get(owner) {
            Some(tip) => (tip.text.clone(), Some(tip.anchor), None),
            None => {
                let info = cx.area_info(owner).ok_or("no-item")?;
                (info.tooltip.clone().unwrap_or_default(), None, LiveKind::of(&info.kind))
            }
        };
        let slot = cell.is_none().then(|| cx.area_info(owner).map(|i| (i.slot.x, i.slot.y, i.slot.w, i.slot.h))).flatten();
        if text.is_empty() {
            // the text went away: `setMainText("")` of the owner hides at once
            let acts = self.model.text_emptied(owner);
            self.run(acts, cx);
            return Ok(());
        }
        let geom = cx.geom(owner.panel).ok_or("no-panel")?;
        let reserve = live.and_then(|k| self.live_reserve(owner, k));
        let ui = self.ui.as_mut().ok_or("no-font")?;
        let dpr = geom.dpr();
        let lay = tooltip::layout_reserving(ui, &text, reserve.as_deref(), dpr);
        let pm = tooltip::paint(ui, &lay, dpr).ok_or("no-picture")?;
        let (x, y) = match (cell, slot) {
            (Some(c), _) => tooltip::place_under(IRectQ { x: geom.window.x + c.0, y: geom.window.y + c.1, w: c.2, h: c.3 }, geom.window, geom.screen, lay.size),
            (None, Some(slot)) => tooltip::place(slot, geom.window, geom.screen, lay.size),
            (None, None) => return Err("no-place"),
        };
        self.build_shadows(cx.env.pool);
        let mut env = Env {
            globals: cx.env.globals,
            compositor: cx.env.compositor,
            pool: &mut *cx.env.pool,
            qh: cx.env.qh,
            tip_shadow: self.tip_shadow.as_ref(),
            menu_shadow: self.menu_shadow.as_ref(),
        };
        if !refresh {
            log::info("tooltip", &[("state", "show"), ("item", &owner.key), ("x", &x.to_string()), ("y", &y.to_string()), ("size", &format!("{}x{}", lay.size.0, lay.size.1))]);
        }
        self.tip.show(&mut env, owner.clone(), &text, (pm, lay.size), (x, y)).map_err(tooltip::Unsent::word)?;
        self.model.shown();
        let act = self.live.shown(owner, live);
        self.live_act(act);
        Ok(())
    }

    /// The reserved width's text of a live tooltip: kept while the same item's tooltip stays up; a new one reads its counters anew.
    fn live_reserve(&mut self, owner: &Owner, kind: LiveKind) -> Option<String> {
        if !self.live.is(owner, kind) {
            self.live_reserve = self.tip_sampler.prime(kind).map(|s| s.reserve());
        }
        self.live_reserve.clone()
    }

    /// Execute what the live refresh decided: the one repeating timer of the loop goes in or out.
    fn live_act(&mut self, act: LiveAct) {
        match act {
            LiveAct::Nothing => {}
            LiveAct::Disarm => {
                if let (Some(token), Some(handle)) = (self.live_timer.take(), &self.handle) {
                    handle.remove(token);
                }
            }
            LiveAct::Arm => {
                let Some(handle) = &self.handle else { return };
                let step = std::time::Duration::from_millis(tooltip::LIVE_MS);
                match handle.insert_source(Timer::from_duration(step), move |_, _, app: &mut App| {
                    if app.tooltip_live_tick() { TimeoutAction::ToDuration(step) } else { TimeoutAction::Drop }
                }) {
                    Ok(t) => self.live_timer = Some(t),
                    Err(e) => log::error("timer-failed", &[("timer", "tooltip-live"), ("error", &e.to_string())]),
                }
            }
        }
    }

    /// A tick of the live refresh: the fresh reading of the shown live item (`None` when none is shown or the file was unreadable).
    fn live_sample(&mut self) -> Option<TipSample> {
        let (_, kind) = self.live.current()?;
        self.tip_sampler.sample(kind)
    }

    /// After the items took the tick's reading: the shown live tooltip is drawn again when its text changed.
    fn live_refresh(&mut self, cx: &mut Cx<'_, '_>) {
        if self.live.current().is_some() {
            self.follow(cx);
        }
    }

    /// The items' data changed (a fact of a source, a wall second, a tray fact): the tooltip on screen follows its item's text — drawn
    /// again at the item's anchor when the text differs, hidden when it went empty, untouched otherwise (`ToolTipArea` on
    /// `mainTextChanged`). The one path for every item; the live items' 0.5 s tick ends here too.
    pub fn follow(&mut self, cx: &mut Cx<'_, '_>) {
        let Some(owner) = self.tip.shown().map(|(o, _)| o.clone()) else { return };
        let text = match self.tray_tips.get(&owner) {
            Some(tip) => tip.text.clone(),
            None => cx.area_info(&owner).and_then(|i| i.tooltip).unwrap_or_default(),
        };
        match tooltip::follow(self.tip.shown(), &text) {
            Follow::Keep => {}
            Follow::Empty(owner) => {
                let acts = self.model.text_emptied(&owner);
                self.run(acts, cx);
            }
            Follow::Redraw(owner) => {
                if let Err(why) = self.try_show(&owner, cx, true) {
                    log::warn("tooltip", &[("state", "refresh-failed"), ("item", &owner.key), ("why", why)]);
                    let acts = self.model.show_failed();
                    self.run(acts, cx);
                }
            }
        }
    }

    /// The item under a still pointer changed with a new layout (review R-15): the leave is known by the item's key only.
    pub fn hover_left(&mut self, panel: u32, key: &str, cx: &mut Cx<'_, '_>) {
        let who = Owner { panel, key: key.to_string() };
        if self.hover.as_ref() == Some(&who) {
            self.hover = None;
        }
        let acts = self.model.leave(&who);
        self.run(acts, cx);
    }

    /// One effect of the input model of a panel.
    pub fn effect(&mut self, panel: u32, effect: &super::input::Effect, cx: &mut Cx<'_, '_>) {
        use super::input::{Button, Effect};
        match effect {
            Effect::Hover { area, enter, .. } => {
                let Some(info) = cx.area_at(panel, *area) else { return };
                let who = Owner { panel, key: info.key.clone() };
                if *enter {
                    self.hover = Some(who.clone());
                    let has_text = info.tooltip.as_deref().is_some_and(|t| !t.is_empty());
                    let acts = self.model.enter(who, has_text);
                    self.run(acts, cx);
                } else {
                    if self.hover.as_ref() == Some(&who) {
                        self.hover = None;
                    }
                    let acts = self.model.leave(&who);
                    self.run(acts, cx);
                }
            }
            Effect::Press { .. } => {
                let acts = self.model.press();
                self.run(acts, cx);
            }
            Effect::Unaccepted { button, .. } | Effect::Background { button, .. } => {
                let acts = self.model.press();
                self.run(acts, cx);
                if *button == Button::Right {
                    cx.open_menu = true;
                }
            }
            _ => {}
        }
    }

    /// A tooltip fact of the tray grid (`tray::ctl::TipChange`): the cells are tooltip areas like the panel's items, with the same
    /// model (delay, hide on press, one dialog) — `AbstractItem.qml`'s `ToolTipArea` in the hidden-items view.
    pub fn tray_tip(&mut self, change: TipChange, cx: &mut Cx<'_, '_>) {
        match change {
            TipChange::Enter { panel, key, anchor, text } => {
                let who = Owner { panel, key: tray_owner_key(&key) };
                let has_text = !text.is_empty();
                self.tray_tips.insert(who.clone(), TrayTip { anchor, text });
                self.hover = Some(who.clone());
                self.prune_tray_tips();
                let acts = self.model.enter(who, has_text);
                self.run(acts, cx);
            }
            TipChange::Text { panel, key, text } => {
                // the timers are left alone: a tooltip on the screen is drawn again or hidden, one that waits shows this text when it fires
                if let Some(tip) = self.tray_tips.get_mut(&Owner { panel, key: tray_owner_key(&key) }) {
                    tip.text = text;
                    self.follow(cx);
                }
            }
            TipChange::Leave { panel, key } => {
                let who = Owner { panel, key: tray_owner_key(&key) };
                if self.hover.as_ref() == Some(&who) {
                    self.hover = None;
                }
                self.prune_tray_tips();
                let acts = self.model.leave(&who);
                self.run(acts, cx);
            }
            TipChange::Press => {
                let acts = self.model.press();
                self.run(acts, cx);
            }
        }
    }

    /// The facts of a cell are kept while the pointer is on it or its tooltip is on the screen: a cell just left still shows its text
    /// until the hide timer fires, and a fact that comes meanwhile must find it.
    fn prune_tray_tips(&mut self) {
        let shown = self.tip.shown().map(|(o, _)| o.clone());
        let hover = self.hover.clone();
        self.tray_tips.retain(|o, _| Some(o) == shown.as_ref() || Some(o) == hover.as_ref());
    }

    /// The panel went away: its tooltip and menu go with it.
    pub fn panel_gone(&mut self, panel: u32, cx: &mut Cx<'_, '_>) {
        let acts = self.model.panel_gone(panel);
        self.run(acts, cx);
        if self.hover.as_ref().is_some_and(|h| h.panel == panel) {
            self.hover = None;
        }
        self.tray_tips.retain(|o, _| o.panel != panel);
        self.menu.close_if_panel(panel);
    }

    pub fn timer_fired(&mut self, kind: TimerKind, cx: &mut Cx<'_, '_>) {
        self.spent(kind);
        match kind {
            TimerKind::Show => {
                let Some(who) = self.hover.clone() else { return };
                let acts = self.model.show_fired(who);
                self.run(acts, cx);
            }
            TimerKind::Hide => {
                let acts = self.model.hide_fired();
                self.run(acts, cx);
                self.prune_tray_tips();
            }
        }
    }

    /// `xdg_surface.configure` of the tooltip: the picture goes out. One that cannot is a failed show, as in `show`: the window goes.
    pub fn tooltip_configured(&mut self, env: &mut Env<'_>) {
        let item = self.tip.shown().map(|(o, _)| o.key.clone()).unwrap_or_default();
        if let Err(why) = self.tip.configured(env) {
            log::warn("tooltip", &[("state", "show-failed"), ("item", &item), ("why", why.word())]);
            let acts = self.model.show_failed();
            // the acts of a failure stop a timer and hide: they ask nothing of an item or a panel
            let areas = |_: u32, _: AreaRef<'_>| -> Option<AreaInfo> { None };
            let geoms = |_: u32| -> Option<PanelGeom> { None };
            self.run(acts, &mut Cx { env, areas: &areas, geoms: &geoms, open_menu: false });
        }
    }

    /// Open the menu of an item (right click).
    #[allow(clippy::too_many_arguments)]
    pub fn open_menu(&mut self, panel: u32, layer: &super::protocols::layer_shell::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, pos: (f64, f64), geom: PanelGeom, seat: &WlSeat, serial: u32, cx: &mut Cx<'_, '_>) {
        if self.ui.is_none() {
            return;
        }
        self.build_shadows(cx.env.pool);
        let mut env = Env {
            globals: cx.env.globals,
            compositor: cx.env.compositor,
            pool: &mut *cx.env.pool,
            qh: cx.env.qh,
            tip_shadow: self.tip_shadow.as_ref(),
            menu_shadow: self.menu_shadow.as_ref(),
        };
        if let Some(ui) = self.ui.as_mut() {
            self.menu.open(&mut env, ui, panel, layer, pos, geom, seat, serial);
        }
    }

    pub fn menu_mut(&mut self) -> (&mut Menu, Option<&mut Ui>) {
        (&mut self.menu, self.ui.as_mut())
    }

    /// The own windows' fonts (the layout badge measures and draws with their engine).
    pub fn ui_mut(&mut self) -> Option<&mut Ui> {
        self.ui.as_mut()
    }
}


/// The application's side of one call: the borrowed environment and the lookups into the panels.
pub struct Cx<'a, 'b> {
    pub env: &'a mut Env<'b>,
    /// the panels' answers, filled by the application before the call
    pub areas: &'a dyn Fn(u32, AreaRef<'_>) -> Option<AreaInfo>,
    pub geoms: &'a dyn Fn(u32) -> Option<PanelGeom>,
    pub open_menu: bool,
}

/// What a tray cell's tooltip needs: the cell's rectangle in the panel window's logical px and the lines.
struct TrayTip {
    anchor: (i32, i32, i32, i32),
    text: String,
}

/// The tooltip owner key of a tray cell: never collides with a panel item's key (those are item names, no `/`).
fn tray_owner_key(key: &str) -> String {
    format!("tray/{key}")
}

/// Which area of a panel: by index of the hit table or by item key.
#[derive(Clone, Copy)]
pub enum AreaRef<'a> {
    Index(usize),
    Key(&'a str),
}

impl Cx<'_, '_> {
    fn area_at(&self, panel: u32, area: usize) -> Option<AreaInfo> {
        (self.areas)(panel, AreaRef::Index(area))
    }

    fn area_info(&self, owner: &Owner) -> Option<AreaInfo> {
        (self.areas)(owner.panel, AreaRef::Key(&owner.key))
    }

    fn geom(&self, panel: u32) -> Option<PanelGeom> {
        (self.geoms)(panel)
    }
}

// ----------------------------------------------------------------------------------------------------------------------------------
// the application's side

impl App {
    /// Global geometry of a panel: its window (the output's logical position, the layer surface's size) and the output.
    fn panel_geom(&self, id: u32) -> Option<PanelGeom> {
        let panel = self.panels.iter().find(|p| p.id == id)?;
        let placement = panel.placement()?;
        let info = self.output_state.info(&panel.output)?;
        let (x, y) = info.logical_position?;
        let (sw, sh) = info.logical_size?;
        let (w, h) = placement.logical;
        Some(PanelGeom {
            window: IRectQ { x, y, w: w as i32, h: h as i32 },
            screen: IRectQ { x, y, w: sw, h: sh },
            scale120: placement.scale120,
        })
    }

    /// The effects of one input event of panel `id` reach the tooltip and the menu.
    pub(crate) fn surfaces_effects(&mut self, id: u32, fx: &[super::input::Effect], ev: super::input::Ev) {
        use super::input::Effect;
        if fx.iter().all(|e| !matches!(e, Effect::Hover { .. } | Effect::Press { .. } | Effect::Unaccepted { .. } | Effect::Background { .. })) {
            return;
        }
        // an item under the pointer may move from now on, one the pointer left may stand
        if fx.iter().any(|e| matches!(e, Effect::Hover { .. })) {
            self.sync_timers();
        }
        let now = self.inputs.now();
        let mut open_menu = false;
        {
            let panels = &self.panels;
            let areas = |p: u32, r: AreaRef<'_>| panels.iter().find(|x| x.id == p).and_then(|x| x.area_info(r, now));
            let geoms: Vec<(u32, Option<PanelGeom>)> = self.panels.iter().map(|p| (p.id, self.panel_geom(p.id))).collect();
            let geom_of = |p: u32| geoms.iter().find(|(k, _)| *k == p).and_then(|(_, g)| *g);
            let mut env = Env { globals: &self.globals, compositor: &self.compositor, pool: &mut self.pool, qh: &self.qh, tip_shadow: None, menu_shadow: None };
            let mut cx = Cx { env: &mut env, areas: &areas, geoms: &geom_of, open_menu: false };
            for e in fx {
                self.surfaces.effect(id, e, &mut cx);
            }
            open_menu |= cx.open_menu;
        }
        if open_menu {
            self.open_menu_at(id, ev);
        }
    }

    /// After an event that replaced a panel's hit table: the hover that moved with it reaches the tooltip model (review R-15) and the
    /// dock's lists.
    pub(crate) fn deliver_rehover(&mut self) {
        use super::input::Effect;
        let moves: Vec<(u32, Vec<super::input::HoverMove>)> =
            self.panels.iter_mut().map(|p| (p.id, p.take_rehover())).filter(|(_, m)| !m.is_empty()).collect();
        if moves.is_empty() {
            return;
        }
        let now = self.inputs.now();
        let panels = &self.panels;
        let areas = |p: u32, r: AreaRef<'_>| panels.iter().find(|x| x.id == p).and_then(|x| x.area_info(r, now));
        let geoms: Vec<(u32, Option<PanelGeom>)> = self.panels.iter().map(|p| (p.id, self.panel_geom(p.id))).collect();
        let geom_of = |p: u32| geoms.iter().find(|(k, _)| *k == p).and_then(|(_, g)| *g);
        let mut env = Env { globals: &self.globals, compositor: &self.compositor, pool: &mut self.pool, qh: &self.qh, tip_shadow: None, menu_shadow: None };
        let mut cx = Cx { env: &mut env, areas: &areas, geoms: &geom_of, open_menu: false };
        for (id, list) in &moves {
            for m in list {
                if let Some(key) = &m.left {
                    self.surfaces.hover_left(*id, key, &mut cx);
                }
                // the move names the area; its index is the one of the table that stands now
                if let Some(area) = m.entered.as_deref().and_then(|at| panels.iter().find(|p| p.id == *id)?.area_of(at)) {
                    self.surfaces.effect(*id, &Effect::Hover { area, enter: true, source: m.source }, &mut cx);
                }
            }
        }
        for (id, list) in &moves {
            for m in list { self.dock_rehover(*id, m); }
        }
    }

    /// Tooltip facts of the tray grid (a cell entered or left, a press): the same dialog, model and timers as the panel's items.
    pub(crate) fn surfaces_tray_tips(&mut self, changes: Vec<TipChange>) {
        if changes.is_empty() {
            return;
        }
        let now = self.inputs.now();
        let panels = &self.panels;
        let areas = |p: u32, r: AreaRef<'_>| panels.iter().find(|x| x.id == p).and_then(|x| x.area_info(r, now));
        let geoms: Vec<(u32, Option<PanelGeom>)> = self.panels.iter().map(|p| (p.id, self.panel_geom(p.id))).collect();
        let geom_of = |p: u32| geoms.iter().find(|(k, _)| *k == p).and_then(|(_, g)| *g);
        let mut env = Env { globals: &self.globals, compositor: &self.compositor, pool: &mut self.pool, qh: &self.qh, tip_shadow: None, menu_shadow: None };
        let mut cx = Cx { env: &mut env, areas: &areas, geoms: &geom_of, open_menu: false };
        for c in changes {
            self.surfaces.tray_tip(c, &mut cx);
        }
    }

    fn open_menu_at(&mut self, id: u32, ev: super::input::Ev) {
        let super::input::Ev::Button { pos, .. } = ev else { return };
        let Some(geom) = self.panel_geom(id) else { return };
        let Some(seat) = self.seat.press_seat().cloned() else { return };
        let serial = self.seat.press_serial;
        let Some(panel) = self.panels.iter().find(|p| p.id == id) else { return };
        let layer = panel.layer().clone();
        let mut env = Env { globals: &self.globals, compositor: &self.compositor, pool: &mut self.pool, qh: &self.qh, tip_shadow: None, menu_shadow: None };
        let panels = &self.panels;
        let areas = |_: u32, _: AreaRef<'_>| -> Option<AreaInfo> { None };
        let geoms = |_: u32| -> Option<PanelGeom> { None };
        let _ = panels;
        let mut cx = Cx { env: &mut env, areas: &areas, geoms: &geoms, open_menu: false };
        self.surfaces.open_menu(id, &layer, pos, geom, &seat, serial, &mut cx);
    }

    /// A pointer event on the menu surface.
    pub(crate) fn menu_input(&mut self, ev: super::input::Ev) {
        let mut env = Env { globals: &self.globals, compositor: &self.compositor, pool: &mut self.pool, qh: &self.qh, tip_shadow: None, menu_shadow: None };
        let (menu, ui) = self.surfaces.menu_mut();
        let menu_panel = menu.panel();
        let mut start_settings = false;
        match menu.input(&mut env, ui, ev) {
            popup::Outcome::Activate(i) => {
                let Some(entry) = popup::ENTRIES.get(i) else { return };
                // the action of "Configure Sky Panel…" starts `sky-panel settings` (step 4.2); the event is what the bench asserts
                log::info("settings-open", &[("source", "context-menu"), ("entry", entry.id)]);
                start_settings = true;
                log::info("menu", &[("state", "closed"), ("reason", "entry")]);
                menu.close();
            }
            popup::Outcome::Nothing | popup::Outcome::Redraw => {}
        }
        if start_settings {
            let serial = self.seat.interaction_serial;
            let seat = self.seat.interaction_seat().cloned();
            let surface = menu_panel.and_then(|id| self.panels.iter().find(|p| p.id == id).map(|p| p.surface().clone()));
            match self.windows.as_mut() {
                Some(client) => client.launch_token(&self.qh, Some("sky-panel-settings"), seat.as_ref().filter(|_| serial != 0).map(|s| (serial, s)), surface.as_ref(), Box::new(crate::settingswin::launch::start_window)),
                None => crate::settingswin::launch::start_window(None),
            }
        }
    }

    pub(crate) fn surfaces_panel_gone(&mut self, id: u32) {
        let areas = |_: u32, _: AreaRef<'_>| -> Option<AreaInfo> { None };
        let geoms = |_: u32| -> Option<PanelGeom> { None };
        let mut env = Env { globals: &self.globals, compositor: &self.compositor, pool: &mut self.pool, qh: &self.qh, tip_shadow: None, menu_shadow: None };
        let mut cx = Cx { env: &mut env, areas: &areas, geoms: &geoms, open_menu: false };
        self.surfaces.panel_gone(id, &mut cx);
    }

    /// `xdg_surface.configure` (acknowledged) of a tooltip or the menu: the contents go out.
    pub(crate) fn own_surface_configured(&mut self, kind: Kind) {
        let mut env = Env { globals: &self.globals, compositor: &self.compositor, pool: &mut self.pool, qh: &self.qh, tip_shadow: None, menu_shadow: None };
        match kind {
            Kind::Tooltip => self.surfaces.tooltip_configured(&mut env),
            Kind::Menu => self.surfaces.menu.configured(&mut env),
        }
    }

    pub(crate) fn menu_popup_configure(&mut self, generation: u32, rect: (i32, i32, i32, i32)) {
        self.surfaces.menu.popup_configure(generation, rect);
    }

    pub(crate) fn menu_popup_done(&mut self, generation: u32) {
        self.surfaces.menu.popup_done(generation);
    }

    /// The live tooltip's 0.5 s timer fired: its item reads fresh numbers (the tooltip text only; the strip's picture keeps its own
    /// 2 s pass) and the tooltip is drawn again when the text changed. `false` = no live tooltip is up any more: the timer drops.
    pub(crate) fn tooltip_live_tick(&mut self) -> bool {
        // this timer's token is held here while it runs: a hide inside the tick ends the timer through the return value
        let token = self.surfaces.live_timer.take();
        if let Some(sample) = self.surfaces.live_sample() {
            let feed = crate::items::Feed::Tip(sample);
            let now_ms = (self.inputs.now() * 1000.0) as i64;
            self.each_panel(|p, env| p.feed(&feed, now_ms, env));
        }
        let now = self.inputs.now();
        let panels = &self.panels;
        let areas = |p: u32, r: AreaRef<'_>| panels.iter().find(|x| x.id == p).and_then(|x| x.area_info(r, now));
        let geoms: Vec<(u32, Option<PanelGeom>)> = self.panels.iter().map(|p| (p.id, self.panel_geom(p.id))).collect();
        let geom_of = |p: u32| geoms.iter().find(|(k, _)| *k == p).and_then(|(_, g)| *g);
        let mut env = Env { globals: &self.globals, compositor: &self.compositor, pool: &mut self.pool, qh: &self.qh, tip_shadow: None, menu_shadow: None };
        let mut cx = Cx { env: &mut env, areas: &areas, geoms: &geom_of, open_menu: false };
        self.surfaces.live_refresh(&mut cx);
        let keep = self.surfaces.live.current().is_some();
        if keep {
            self.surfaces.live_timer = token;
        }
        keep
    }

    /// The items took a change of their data (`App::feed`, the wall second, a tray fact): the tooltip on screen follows its item.
    /// Nothing is read or drawn while no tooltip is up.
    pub(crate) fn tooltip_follow(&mut self) {
        if self.surfaces.tip.shown().is_none() {
            return;
        }
        let now = self.inputs.now();
        let panels = &self.panels;
        let areas = |p: u32, r: AreaRef<'_>| panels.iter().find(|x| x.id == p).and_then(|x| x.area_info(r, now));
        let geoms: Vec<(u32, Option<PanelGeom>)> = self.panels.iter().map(|p| (p.id, self.panel_geom(p.id))).collect();
        let geom_of = |p: u32| geoms.iter().find(|(k, _)| *k == p).and_then(|(_, g)| *g);
        let mut env = Env { globals: &self.globals, compositor: &self.compositor, pool: &mut self.pool, qh: &self.qh, tip_shadow: None, menu_shadow: None };
        let mut cx = Cx { env: &mut env, areas: &areas, geoms: &geom_of, open_menu: false };
        self.surfaces.follow(&mut cx);
    }

    /// A tooltip timer of the loop fired (the show delay or the 200 ms hide).
    pub(crate) fn tooltip_timer(&mut self, kind: TimerKind) {
        let now = self.inputs.now();
        let panels = &self.panels;
        let areas = |p: u32, r: AreaRef<'_>| panels.iter().find(|x| x.id == p).and_then(|x| x.area_info(r, now));
        let geoms: Vec<(u32, Option<PanelGeom>)> = self.panels.iter().map(|p| (p.id, self.panel_geom(p.id))).collect();
        let geom_of = |p: u32| geoms.iter().find(|(k, _)| *k == p).and_then(|(_, g)| *g);
        let mut env = Env { globals: &self.globals, compositor: &self.compositor, pool: &mut self.pool, qh: &self.qh, tip_shadow: None, menu_shadow: None };
        let mut cx = Cx { env: &mut env, areas: &areas, geoms: &geom_of, open_menu: false };
        self.surfaces.timer_fired(kind, &mut cx);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_shm_bytes_are_each_pixel_with_red_and_blue_swapped() {
        let src = [1u8, 2, 3, 4, 0xff, 0x80, 0x00, 0xff];
        let mut dst = [0u8; 8];
        super::write_argb(&src, &mut dst);
        assert_eq!(dst, [3, 2, 1, 4, 0x00, 0x80, 0xff, 0xff]);
    }

    #[test]
    fn a_symbolic_icon_takes_the_text_colour_through_its_own_stylesheet_rule() {
        let svg = r#"<svg><style id="current-color-scheme">.ColorScheme-Text { color:#444444; } .ColorScheme-Highlight { color:#4285f4; }</style><path style="fill:currentColor" class="ColorScheme-Text"/></svg>"#;
        let out = super::scheme_text_colour(svg, "#dfe8ee");
        assert!(out.contains(".ColorScheme-Text { color:#dfe8ee; }") && out.contains("color:#4285f4"), "{out}");
        assert_eq!(super::scheme_text_colour("<svg><path fill=\"#fff\"/></svg>", "#dfe8ee"), "<svg><path fill=\"#fff\"/></svg>");
    }

    use super::*;

    const THEME: &str = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");

    fn ui() -> Ui {
        let session = SessionConfig {
            font_family: "Noto Sans".to_string(),
            font_pt: 10.0,
            icon_theme: "breeze".to_string(),
            theme_name: "default".to_string(),
            tooltip_delay_ms: 700,
            startup: Default::default(),
        };
        Ui::load(&|_| None, THEME, &session).expect("a font and a theme")
    }

    // The widths Qt 6.12 measures (QML `Text.contentWidth`, `qml6` offscreen, Noto Sans, `pixelSize` as Qt rounds it): kerning included.
    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
    fn the_text_widths_equal_qts_to_the_26_6_unit() {
        let mut ui = ui();
        for (text, factor, width) in [
            ("Wednesday 04 November 2026", 1.15, 218.703125),
            ("76-100 %  red", 1.15, 95.40625),
            ("51-75 %  amber", 1.15, 109.546875),
            ("Configure Sky Panel…", 1.0, 131.90625),
        ] {
            let style = ui.style(factor, 1.0);
            assert_eq!(ui.shape(text, &style).width, width, "{text}");
        }
        // Qt rounds the pixel size of a point size: 11.5 pt -> 15 px, 10 pt -> 13 px
        assert_eq!(qt_pixel_size(11.5), 15.0);
        assert_eq!(qt_pixel_size(10.0), 13.0);
        assert_eq!(qt_pixel_size(9.0), 12.0);
    }

    // `QFontEngine::ascent() / descent()` of Qt 6.12 = the font's hhea / OS/2 values, line height = their sum rounded up (QML FontMetrics
    // and `Text.contentHeight` of Noto Sans, offscreen): 13 px -> 13.890625 + 3.796875, content 18; 15 px -> 16.03125 + 4.390625, 21.
    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
    fn the_line_metrics_are_the_fonts_tables_not_freetypes_rounding() {
        let mut ui = ui();
        for (size, ascent, height) in [(1.0, 13.890625, 18.0), (1.15, 16.03125, 21.0)] {
            let style = ui.style(size, 1.0);
            let run = ui.shape("Wednesday", &style);
            assert_eq!((run.baseline, run.height), (ascent, height));
        }
    }


    // parity: TIP-002 (S1 section 3 / probes/tooltip: clock 243x45, gpu 134x129 at scale 1.0)
    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
    fn the_tooltip_sizes_equal_the_originals() {
        let mut ui = ui();
        let clock = tooltip::layout(&mut ui, "Wednesday 04 November 2026", 1.0);
        assert_eq!(clock.size, (243, 45), "{clock:?}");
        let gpu = tooltip::layout(&mut ui, "GPU 87 %\n1-25 %  cyan\n26-50 %  green\n51-75 %  amber\n76-100 %  red", 1.0);
        assert_eq!(gpu.size, (134, 129), "{gpu:?}");
    }

    // parity: CTX-002 (S1 section 4: the locked menu 192x37)
    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
    fn the_locked_menu_is_192_by_37() {
        let mut ui = ui();
        let lay = popup::layout(&mut ui, 1.0);
        assert_eq!(lay.size, (192, 37), "{lay:?}");
    }

    #[test]
    fn a_long_tooltip_wraps_at_360_px() {
        let mut ui = ui();
        let text = "Router (192.168.1.254): now 0 ms, median 1 ms, loss 0% (last 30 s) and then some more words to make it long";
        let lay = tooltip::layout(&mut ui, text, 1.0);
        assert!(lay.lines.len() >= 2, "{lay:?}");
        assert!(lay.size.0 <= 360 + 24, "{lay:?}");
    }

    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
    fn ui_icon_caches_rasterized_icons_and_missing_icons() {
        let mut ui = ui();
        assert!(ui.icon_cache.is_empty());

        let icon1 = ui.icon("configure", 16, 1.0);
        assert!(icon1.is_some());
        assert!(ui.icon_cache.contains_key("configure"));
        assert!(ui.icon_cache["configure"].contains_key(&(16, 16)));

        let icon2 = ui.icon("configure", 16, 1.0);
        assert!(icon2.is_some());
        assert_eq!(icon1.as_ref().map(|p| p.data()), icon2.as_ref().map(|p| p.data()));

        let missing = ui.icon("no-such-icon-exists-xyz", 16, 1.0);
        assert!(missing.is_none());
        assert!(ui.icon_cache.contains_key("no-such-icon-exists-xyz"));
        assert_eq!(ui.icon_cache["no-such-icon-exists-xyz"].get(&(16, 16)), Some(&None));

        let missing2 = ui.icon("no-such-icon-exists-xyz", 16, 1.0);
        assert!(missing2.is_none());
    }

    #[test]
    fn shadow_pictures_pregenerate_expected_dimensions() {
        let (tip_pic, tip_core) = shadow_picture(tooltip::SHADOW, 0.35);
        assert_eq!(tip_core, 6);
        let (l, t, r, b) = tooltip::SHADOW;
        assert_eq!(tip_pic.width(), l + tip_core + r);
        assert_eq!(tip_pic.height(), t + tip_core + b);

        let (menu_pic, menu_core) = shadow_picture(popup::SHADOW, 0.4);
        assert_eq!(menu_core, 6);
        let (ml, mt, mr, mb) = popup::SHADOW;
        assert_eq!(menu_pic.width(), ml + menu_core + mr);
        assert_eq!(menu_pic.height(), mt + menu_core + mb);
    }
}
