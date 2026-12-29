//! What the items of Stage 2 are made of and fed with (step 2 integration).
//!
//! * [`Feed`]: one fact of a data source (`data::*`), delivered to the loop thread by a calloop channel or timer and handed to every
//!   item of every panel (`Item::feed`); an item takes only what concerns it.
//! * [`Live`]: the resources loaded ONCE at start (themes, fonts, masks, colours, `panel.json`'s looks), the last fact of every
//!   source (a scene that is built again, for a new size or scale or a changed natural picture, replays them into its new items),
//!   and the natural pictures the layout needs. A `Live::default()` has no resources: every Stage 2 item is then a placeholder, which
//!   is what the layout/hit-table unit tests want.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use tiny_skia::Pixmap;

use super::apple::{self, AppleItem};
use super::art::BarArt;
use super::audio::{AudioColors, AudioItem, AudioStyle, MuteMark};
use super::battery::{BatteryItem, BatteryTheme};
use super::clock::{ClockFace, ClockItem, ClockStyle, Placed};
use super::command::{self, CommandItem, CommandText, Natural};
use super::gap::GapItem;
use super::launcher::{self, LauncherItem};
use super::power::{self, PowerItem};
use super::cpu::CpuItem;
use super::date::{DateItem, DateRenderer, DateStyle};
use super::gpu::{self, GpuArt, GpuColors, GpuItem, GpuMask};
use super::layout::{BadgeTheme, Badges, LayoutItem};
use super::memory::MemoryItem;
use super::ping::{PingArt, PingItem};
use super::sysicons::{self, SysColors, SysIcons};
use super::telegram::{self, TelegramArt, TelegramItem};
use super::weather::{self, Colors as WeatherColors, Look as WeatherLook, WeatherArt, WeatherItem};
use super::wifi::{self, WifiItem};
use super::{Item, placeholder_picture};
use crate::data::clock::{self as dclock, Civil};
use crate::data::command::{Done, Hub, Spec};
use crate::data::date;
use crate::data::netq::{Art, Frame, NetColors};
use crate::data::proc::Sample;
use crate::data::pulse::AudioState;
use crate::data::sysfs::{NoBattery, Reading as BatteryReading};
use crate::data::weather::Snapshot;
use crate::layout::{Picture, Rect as LRect};
use crate::render::frame::IRect;
use crate::render::icons::IconThemes;
use crate::render::glyphs::Glyphs;
use crate::render::text::{TextEngine, TextStyle};
use crate::settings::pyvalue::{self, Value};
use crate::settings::{self, Config, EffItem, Env, LookOf, SystemFcMatch};

/// One fact of a data source.
#[derive(Clone, Debug, PartialEq)]
pub enum Feed {
    Gpu(crate::data::gpu::Reading),
    Proc(Sample),
    Battery(Result<BatteryReading, NoBattery>),
    /// the power profile in force (under Auto the one it picked); `None` while TLP has applied none
    PowerMode(Option<crate::data::power_menu::Mode>),
    Audio(AudioState),
    Weather(Snapshot),
    /// one pass of the net loop (wifi and ping share it)
    Net(Box<Frame>),
    /// `layoutsList[layout].shortName` of KWin's keyboard service; the layout item's input
    Layout(Option<String>),
    /// the telegram item's input: the unread count and whether Telegram runs (2.2g)
    Telegram(super::telegram::TelegramState),
    /// the result of a run of an own `command` item that differs from the last one (`data::command::Hub`)
    Command(Box<Done>),
    /// step 3.5: property `Json` of `org.sky.WindowMemory /org/sky/Genmon/desktops` (`None` = `desktopState === null`); the strip's input
    Desktops(crate::data::desktops::Feed),
    /// step 3.5 + 3.1: what the window model says about the desktops (cell count, occupied, urgent, current)
    StripWindows(crate::items::strip::StripWindows),
    /// step 3.2: the rows of every panel's dock model (`TasksModel` of the dock plasmoid), by output name
    Dock(Box<super::dock::DockFeed>),
    Unity(Box<crate::data::unity::State>),
    /// a fresh reading for the shown live tooltip of the cpu, memory or gpu item (0.5 s while it is up): the tooltip text only
    Tip(crate::data::proc::TipSample),
}

/// The last fact of every source.
#[derive(Default)]
struct Last {
    gpu: Option<crate::data::gpu::Reading>,
    proc_: Option<Sample>,
    battery: Option<Result<BatteryReading, NoBattery>>,
    power_mode: Option<crate::data::power_menu::Mode>,
    audio: Option<AudioState>,
    weather: Option<Snapshot>,
    net: Option<Frame>,
    short_name: Option<Option<String>>,
    telegram: Option<super::telegram::TelegramState>,
    /// by item key
    commands: BTreeMap<String, Done>,
    desktops: Option<crate::data::desktops::Feed>,
    strip_windows: Option<crate::items::strip::StripWindows>,
    dock: Option<super::dock::DockFeed>,
    unity: Option<crate::data::unity::State>,
}

/// The slots of the dock's row before its model answered: seven, as in the 0.5 oracle (`geom-owner`).
pub const DOCK_ROW_PLACEHOLDER: usize = 7;

/// The inputs of the layout that change with the data (a change lays the panel out again): the wifi picture exists (the phone has
/// none) and the layout badge has been measured (KWin answered).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dynamic {
    pub wifi_has_picture: bool,
    pub layout_answered: bool,
    /// cells of the workspace strip (`min(6, desktops)`); 6 until the window model answered
    pub strip_cells: usize,
    /// the machine has a battery: the stock battery tray then shows its icon (a slot of 26 like network and volume), else it is the
    /// empty tray of 4 (what the bench without UPower measured in 0.5). True until the first reading says otherwise.
    pub battery_present: bool,
    /// a power profile is known: the battery picture carries its mark and is wider by it
    pub power_mark: bool,
}

#[derive(Default)]
pub struct Live {
    loaded: bool,
    env: Option<Env2>,
    theme_text: String,
    theme: Option<Value>,
    cfg: Option<Config>,
    /// `panel.json` existed when `cfg` was read (F5a)
    cfg_present: bool,
    dpi: f64,
    fonts: Option<(std::path::PathBuf, std::path::PathBuf)>,
    glyphs: Option<Glyphs>,
    /// the letters of the items with a font of their own (`panel.json`)
    own_glyphs: HashMap<&'static str, Glyphs>,
    /// the family of the Wi-Fi item's number, when one is chosen
    wifi_family: Option<String>,
    battery_theme: Option<BatteryTheme>,
    gpu_art: Option<Rc<GpuArt>>,
    sys_icons: Option<SysIcons>,
    net_colors: Option<NetColors>,
    ethernet: Option<String>,
    audio_style: Option<Rc<AudioStyle>>,
    badges: Option<Rc<Badges>>,
    /// the person's own pictures in the place of drawn icons
    art: BarArt,
    weather_art: Option<Rc<WeatherArt>>,
    telegram_art: Option<Rc<TelegramArt>>,
    date_style: Option<DateStyle>,
    /// the clock's style of the accepted settings: the clock item and the clock menu are drawn from it
    clock_style: Option<ClockStyle>,
    clock_natural: Option<Picture>,
    /// step 2.1a: the theme SVGs of apple and power, the icon theme chain of the launchers, the own command items
    apple_svg: Option<String>,
    power_svg: Option<String>,
    icon_chain: Vec<String>,
    icon_themes: Option<RefCell<IconThemes>>,
    command_text: Option<Rc<CommandText>>,
    command_hub: Option<Hub>,
    command_specs: Vec<Spec>,
    /// step 3.2: icon lookup and colours of the dock
    dock_res: Option<Rc<super::dock::DockResources>>,
    last: Last,
}

/// `PanelLive.sync`: one spec per visible `command` item of `panel.json` that has an `exec` (the original indexed it directly and
/// `panel_settings` validates it; a row without one is skipped here, M-2.1a-5).
fn command_specs(cfg: &Config) -> Vec<Spec> {
    cfg.items
        .iter()
        .zip(settings::item_keys(cfg))
        .filter(|(i, _)| i.kind == settings::Kind::Command && i.visible)
        .filter_map(|(i, key)| {
            let exec = i.exec.clone()?;
            (!key.is_empty()).then(|| Spec { key, exec, period_ms: i.period.unwrap_or(1000).clamp(i64::from(crate::data::command::MIN_PERIOD_MS), i64::from(crate::data::command::MAX_PERIOD_MS)) as u32 })
        })
        .collect()
}

/// The process environment (a function pointer so that `Live` stays `Default`).
type Env2 = fn(&str) -> Option<String>;

fn warn(what: &str, error: &str) {
    crate::log::error("live-resource", &[("what", what), ("error", error)]);
}

/// The theme of the layout badge with the colours the person chose for the languages.
fn badge_theme(theme_text: &str, cfg: &Config) -> Option<BadgeTheme> {
    let mut theme = BadgeTheme::from_json(theme_text).ok()?;
    let chosen = cfg.items.iter().find(|i| i.kind.name() == "layout").map(|i| &i.layout_colors);
    for (code, colour) in chosen.into_iter().flatten().filter(|(_, c)| crate::theme::parse_hex(c).is_ok()) {
        theme.layouts.insert(code.clone(), colour.clone());
    }
    Some(theme)
}

impl Live {
    /// Load every resource the Stage 2 items need. A resource that fails is logged once and its items stay placeholders (the original's
    /// renderer raised and the indicator showed nothing).
    pub fn load(env: Env2, theme_text: &str, icon_theme: &str) -> Live {
        let mut live = Live { loaded: true, env: Some(env), theme_text: theme_text.to_string(), ..Live::default() };
        let loader = Env { fc: &SystemFcMatch, cwd: std::env::current_dir().unwrap_or_else(|_| "/".into()) };
        let panel = settings::default_config_path(env);
        let cfg = settings::load_file(&panel, &loader);
        live.theme = pyvalue::parse(theme_text).ok();
        live.dpi = dclock::system_dpi(&env, &mut |line| crate::log::warn("dpi", &[("detail", line)]));
        live.fonts = dclock::font_dir(&env).map(|d| (d.join("Diablo.ttf"), d.join("DiabloCyr.ttf")));
        live.glyphs = (|| {
            let (d, c) = live.fonts.as_ref()?;
            Glyphs::diablo(d, c).ok()
        })();
        live.apply_config(cfg, panel.is_file());
        live.sys_icons = match SysIcons::from_theme(Path::new(sysicons::FONT), theme_text) {
            Ok(i) => Some(i),
            Err(e) => {
                warn("sysicons-font", &e);
                None
            }
        };
        live.net_colors = match NetColors::from_theme(theme_text) {
            Ok(c) => Some(c),
            Err(e) => {
                warn("net-colours", &e);
                None
            }
        };
        live.ethernet = wifi::ethernet_path(env).and_then(|p| std::fs::read_to_string(p).ok());
        live.telegram_art = (|| {
            // telegram_panel.py: THEME["accent"] (sky-telegram-watch runs without SKY_PANEL_KIND: the theme file's own value), font "Consolas" bold
            let accent = crate::theme::parse_hex(serde_json::from_str::<serde_json::Value>(theme_text).ok()?.get("accent")?.as_str()?).ok()?;
            let fc = crate::render::text::fc::FontSettings::query(&crate::render::text::fc::FcConfig::current(), "Consolas", 11.0, None);
            TelegramArt::load(&telegram::icons_dir(&env)?, accent, telegram::bold_font(&env)?, telegram::Hint::from_fc(fc.hinting, fc.hint_style)).map(Rc::new)
        })();
        if live.telegram_art.is_none() {
            warn("telegram", "icons, font or accent");
        }
        live.apple_svg = std::fs::read_to_string(apple::SVG_FILE).map_err(|e| warn("apple-svg", &e.to_string())).ok();
        live.power_svg = std::fs::read_to_string(power::SVG_FILE).map_err(|e| warn("power-svg", &e.to_string())).ok();
        live.set_icon_theme(icon_theme);
        live
    }

    /// The colour of each layout's code, as the bar's badge has it; a value that is no colour is left out.
    pub fn layout_colours(&self) -> BTreeMap<String, [u8; 3]> {
        let theme = self.cfg.as_ref().map_or_else(|| BadgeTheme::from_json(&self.theme_text).ok(), |cfg| badge_theme(&self.theme_text, cfg));
        theme.into_iter().flat_map(|t| t.layouts).filter_map(|(code, c)| crate::theme::parse_hex(&c).ok().map(|c| (code, [c.0, c.1, c.2]))).collect()
    }

    pub fn set_icon_theme(&mut self, icon_theme: &str) {
        let Some(env) = self.env else { return; };
        self.icon_chain = vec![icon_theme.to_string()];
        self.icon_themes = Some(RefCell::new(IconThemes::from_env(env)));
        self.dock_res = Some(Rc::new(super::dock::DockResources::new(
            IconThemes::from_env(env),
            self.icon_chain.clone(),
            super::dock::DockColours::from_theme(&self.theme_text),
            self.telegram_art.clone(),
        )));
    }

    /// Theme art for an application indicator while its SNI record is absent.
    pub fn application_icon(&self, desktop_id: &str, px: u32) -> Option<tiny_skia::Pixmap> {
        let chain: Vec<&str> = self.icon_chain.iter().map(String::as_str).collect();
        let path = self.icon_themes.as_ref()?.borrow_mut().launcher_icon(&chain, desktop_id, px as i32, 1)?;
        crate::render::icons::icon_pixmap(&path, px, px)
    }

    /// The panel's own drawn icon of an item, as it comes without any settings, in a usual state: its preview in the settings window.
    pub fn drawn_icon(kind: &str) -> Option<Pixmap> {
        /// The person's environment without their settings.
        fn bare(name: &str) -> Option<String> {
            match name {
                "XDG_CONFIG_HOME" => Some("/nonexistent".into()),
                _ => std::env::var(name).ok(),
            }
        }
        const H: f64 = 96.0;
        let theme = crate::theme::BUILT_IN;
        let live = Live::load(bare, theme, "");
        let sys = |kind: sysicons::Kind| {
            let colors = SysColors::from_look(&settings::look(LookOf::Name(kind.name()), live.cfg.as_ref()?, live.theme.as_ref()?).ok()?)?;
            Some((live.sys_icons.as_ref()?.svg(kind, 75.0, &colors), kind.natural().w / kind.natural().h))
        };
        let (svg, shape) = match kind {
            "apple" => (live.apple_svg.clone()?, 1.0),
            "battery" => {
                let reading = BatteryReading { pct: 78, status: "Discharging".into(), plugged: false, health: None, ac_signature: String::new() };
                let drawn = super::battery::render(&reading, live.battery_theme.as_ref()?, &mut live.glyphs_of(kind)?, live.dpi);
                (drawn.steady, drawn.width / 44.0)
            }
            "wifi" => {
                let colors = live.net_colors.as_ref()?;
                (wifi::wifi_svg(colors, Some(72), Some(-54), true, &colors.accent), 52.0 / 30.0)
            }
            "cpu" => sys(sysicons::Kind::Cpu)?,
            "memory" => sys(sysicons::Kind::Memory)?,
            "gpu" => return Some(live.gpu_art.as_ref()?.picture_split(H as u32, 3, None)?.as_ref().clone()),
            "audio" => {
                let state = AudioState { available: true, source_available: true, volume: 80, recording: crate::data::pulse::Recording::No, ..AudioState::unavailable() };
                (super::audio::svg_for_state(live.audio_style.as_ref()?, &state), 85.5 / 38.0)
            }
            "layout" => (live.badges.as_ref()?.svg("EN")?.to_string(), live.badges.as_ref()?.width() / 44.0),
            "power" => (super::power::sign(serde_json::from_str::<serde_json::Value>(theme).ok()?.get("foreground")?.as_str()?), 1.0),
            _ => return None,
        };
        crate::render::vector::render_svg(svg.as_bytes(), ((H * shape).round() as u32, H as u32)).ok()
    }

    /// The accepted settings of a built-in item.
    fn item_cfg(&self, kind: &str) -> Option<&settings::Item> {
        self.cfg.as_ref()?.items.iter().find(|i| i.kind.name() == kind)
    }

    /// The letters of an item: of its own font, else the panel's.
    fn glyphs_of(&self, kind: &str) -> Option<Glyphs> {
        self.own_glyphs.get(kind).or(self.glyphs.as_ref()).cloned()
    }

    fn ping_art(&self) -> Option<PingArt> { self.ping_art_of("ping") }

    /// The ping's reading in the letters of the item `kind` (the Wi-Fi item writes it inside its picture).
    fn ping_art_of(&self, kind: &str) -> Option<PingArt> {
        let theme = self.theme.as_ref()?;
        PingArt::new(self.glyphs_of(kind)?, self.net_colors.clone()?, theme.get("panel_font")?.as_str()?, self.dpi)
    }

    /// The Wi-Fi item's picture for the last pass of the network loop.
    fn wifi_picture(&self) -> Option<Picture> {
        wifi::picture_of(self.last.net.as_ref().map_or(&Art::Off, |f| &f.art), self.art.level("wifi").as_deref())
    }

    /// The battery's picture without the mark of a power mode: with the panel's letters its known size, else as wide as the digits need.
    fn battery_picture(&self) -> Option<Picture> {
        let place = self.art.level("battery").as_deref().map(super::battery::ArtPlace::of);
        let known = placeholder_picture("battery")?;
        let w = match (self.own_glyphs.get("battery"), &self.battery_theme) {
            (Some(glyphs), Some(theme)) => {
                let theme = BatteryTheme { place, ..theme.clone() };
                super::battery::natural_width(&theme, &mut glyphs.clone(), self.dpi).ceil()
            }
            _ => place.map_or(known.w, |p| p.w + if p.inside { 0.0 } else { known.w - super::battery::CASE_W }),
        };
        Some(Picture { w, h: place.map_or(known.h, |p| p.h.max(known.h)), ..known })
    }

    /// The clock's style of the accepted settings (`None` for a bare `Live` or when it could not be made).
    pub fn clock_style(&self) -> Option<&ClockStyle> {
        self.clock_style.as_ref()
    }

    /// The clock's outlines in the kept style.
    fn clock_face(&self) -> Option<ClockFace> {
        let face = ClockFace::load(self.clock_style.as_ref()?);
        face.map_err(|e| crate::log::error("clock-face", &[("error", &e)])).ok()
    }

    /// The date's renderer and strings in the kept style.
    fn date_rendering(&self) -> Option<(DateRenderer, date::Strings)> {
        let style = self.date_style.as_ref()?;
        let rendering = DateRenderer::new(style).map(|r| (r, date::Strings::new(&style.strings)));
        rendering.map_err(|e| crate::log::error("date-face", &[("error", &e)])).ok()
    }

    pub fn theme_text(&self) -> &str {
        &self.theme_text
    }

    /// The part of the load that depends on `panel.json` (looks, colours, the own command items): at start, and again at every change
    /// of the file (F5a; one path for both). `present` = the file exists (the date and clock styles take its look only then, as the
    /// original's renderers did). Facts, the command hub and the theme-only resources are untouched.
    pub fn apply_config(&mut self, cfg: Config, present: bool) {
        let Some(env) = self.env else {
            // a bare `Live` (unit tests) has no resources to rebuild: the settings are still remembered
            self.command_specs = command_specs(&cfg);
            self.cfg = Some(cfg);
            self.cfg_present = present;
            return;
        };
        let theme_text = self.theme_text.clone();
        let theme_text = theme_text.as_str();
        let look = |name: &str, theme: &Option<Value>| theme.as_ref().and_then(|t| settings::look(LookOf::Name(name), &cfg, t).ok());
        let theme = &self.theme;

        // the font chosen for an item, else for the whole panel; without one the letters are the panel's Diablo
        let font = |kind: &str, what: &str| look(kind, theme).and_then(|l| l.get(what).and_then(Value::as_str).filter(|f| !f.is_empty()).map(str::to_string));
        self.own_glyphs = ["battery", "layout", "ping", "audio"]
            .into_iter()
            .filter_map(|kind| {
                let file = font(kind, "font_file")?;
                Glyphs::with_override(Path::new(&file), 1.0).map_err(|e| warn("item-font", &format!("{kind}: {e}"))).ok().map(|g| (kind, g))
            })
            .collect();
        self.wifi_family = font("wifi", "font_family");
        // the digits of the Telegram counter: the font chosen for the item or for the panel, else the bold Consolas of `load`
        // (the dock's own badge keeps the art it was given)
        let digits = font("telegram", "font_file").map(PathBuf::from).or_else(|| telegram::bold_font(&env));
        if let Some((art, file)) = self.telegram_art.as_ref().zip(digits).filter(|(art, file)| art.font() != file) {
            match art.with_font(file.clone()) {
                Some(art) => self.telegram_art = Some(Rc::new(art)),
                None => warn("item-font", &format!("telegram: {} is not a font", file.display())),
            }
        }
        self.art = super::art::dir(&env).map_or_else(BarArt::default, |dir| BarArt::load(&dir, |kind| cfg.items.iter().find(|i| i.kind.name() == kind).and_then(|i| i.picture.clone())));
        let item_light = |name: &str| look(name, theme).and_then(|l| l.get("color").filter(|c| c.truthy()).and_then(Value::as_str).map(str::to_string));
        self.battery_theme = match BatteryTheme::from_json(theme_text) {
            Ok(t) => Some(t.with_light(item_light("battery").as_deref())),
            Err(e) => {
                warn("battery-theme", &e);
                None
            }
        };
        self.badges = (|| {
            let mut glyphs = self.glyphs_of("layout")?;
            let theme = badge_theme(theme_text, &cfg)?;
            Some(Rc::new(match &self.art.codes {
                Some(art) => Badges::with_art(&theme, &mut glyphs, self.dpi, art),
                None => Badges::render(&theme, &mut glyphs, self.dpi),
            }))
        })();
        self.gpu_art = (|| {
            let mask = self.art.mask.clone().or_else(|| GpuMask::load(&gpu::mask_path(env)?))?;
            Some(Rc::new(GpuArt::new(mask, GpuColors::from_look(&look("gpu", theme)?)?)))
        })();
        if self.gpu_art.is_none() {
            warn("gpu", "mask or colours");
        }
        self.audio_style = (|| {
            let mut glyphs = self.glyphs_of("audio")?;
            let colors = AudioColors::from_look(&look("audio", theme)?)?;
            Some(Rc::new(AudioStyle::new(colors, MuteMark::Letter, &mut glyphs)))
        })();
        self.weather_art = (|| {
            let look = look("weather", theme)?;
            let gap_inner = serde_json::from_str::<serde_json::Value>(theme_text).ok()?.get("panel_gap_inner")?.as_i64()?;
            WeatherArt::new(&WeatherLook::from_look(&look), WeatherColors::from_look(&look)?, gap_inner, &weather::icons_dir(&env)?, &weather::number_font(&env)?).map(Rc::new)
        })();
        if self.weather_art.is_none() {
            warn("weather", "colours or a font with digits");
        }
        let file_cfg = present.then_some(&cfg);
        // of the theme this run was started with, like every other look here: `theme.json` is not read again
        let file_look = |kind: &str| theme.clone().map(|t| dclock::Look::from_parts(kind, t, file_cfg)).ok_or_else(|| "the theme is not readable".to_string());
        self.date_style = file_look("date").and_then(|l| DateStyle::from_look(l, &env)).map_err(|e| warn("date-style", &e)).ok();
        let face = self.item_cfg("clock").map_or(settings::FaceStyle::Segments, |item| item.face);
        self.clock_style = file_look("clock").and_then(|l| ClockStyle::of_look_face(&l, &env, &SystemFcMatch, face)).map_err(|e| warn("clock-style", &e)).ok();
        self.clock_natural = self.clock_style.as_ref().and_then(|s| super::clock::natural_picture(s).ok());
        self.command_specs = command_specs(&cfg);
        // the text engine is made once, when the first command item shows up (at start or by a later change of the file)
        if !self.command_specs.is_empty() && self.command_text.is_none() {
            self.command_text = (|| {
                let engine = super::scene::load_text_engine(&env).map_err(|e| warn("command-text", &e)).ok()?;
                let light = self.theme.as_ref()?.get("light")?.as_str()?;
                let crate::theme::Rgb(r, g, b) = crate::theme::parse_hex(light).ok()?;
                Some(Rc::new(CommandText::new(engine, [r, g, b, 255])))
            })();
        }
        // the font chosen for a command item, or for the panel: every item's, at every change of the file
        if let Some(text) = &self.command_text {
            let chosen: Vec<(String, PathBuf)> = self.command_specs.iter().filter_map(|spec| Some((spec.key.clone(), PathBuf::from(font(&spec.key, "font_file")?)))).collect();
            for file in text.set_fonts(&chosen) {
                warn("item-font", &format!("command: {} is not a font", file.display()));
            }
        }
        self.cfg = Some(cfg);
        self.cfg_present = present;
    }

    pub fn audio_style(&self) -> Option<Rc<AudioStyle>> { self.audio_style.clone() }
    pub fn audio_state(&self) -> Option<crate::data::pulse::AudioState> { self.last.audio }
    pub fn power_mode(&self) -> Option<crate::data::power_menu::Mode> { self.last.power_mode }
    pub fn net_frame(&self) -> Option<&Frame> { self.last.net.as_ref() }

    /// Remember a fact; a scene built later replays it.
    pub fn remember(&mut self, feed: &Feed) {
        match feed {
            Feed::Gpu(r) => self.last.gpu = Some(r.clone()),
            Feed::Proc(s) => self.last.proc_ = Some(*s),
            Feed::Battery(b) => self.last.battery = Some(b.clone()),
            Feed::PowerMode(m) => self.last.power_mode = *m,
            Feed::Audio(a) => self.last.audio = Some(*a),
            Feed::Weather(w) => self.last.weather = Some(w.clone()),
            Feed::Net(f) => self.last.net = Some((**f).clone()),
            Feed::Layout(n) => self.last.short_name = Some(n.clone()),
            Feed::Telegram(t) => self.last.telegram = Some(*t),
            Feed::Command(d) => {
                self.last.commands.insert(d.key.clone(), (**d).clone());
            }
            Feed::Desktops(d) => self.last.desktops = Some(d.clone()),
            Feed::StripWindows(w) => self.last.strip_windows = Some(w.clone()),
            Feed::Dock(d) => self.last.dock = Some((**d).clone()),
            Feed::Unity(u) => self.last.unity = Some((**u).clone()),
            // not replayed: it belongs to one show of the tooltip; a rebuilt item starts from the strip's last pass
            Feed::Tip(_) => {}
        }
    }

    /// The last facts, oldest source first (what a new scene's items are brought to).
    pub fn replay(&self) -> Vec<Feed> {
        let l = &self.last;
        let mut out = Vec::new();
        out.extend(l.gpu.clone().map(Feed::Gpu));
        out.extend(l.proc_.map(Feed::Proc));
        out.extend(l.power_mode.map(|m| Feed::PowerMode(Some(m))));
        out.extend(l.battery.clone().map(Feed::Battery));
        out.extend(l.audio.map(Feed::Audio));
        out.extend(l.weather.clone().map(Feed::Weather));
        out.extend(l.net.clone().map(|f| Feed::Net(Box::new(f))));
        out.extend(l.short_name.clone().map(Feed::Layout));
        out.extend(l.telegram.map(Feed::Telegram));
        out.extend(l.commands.values().cloned().map(|d| Feed::Command(Box::new(d))));
        out.extend(l.desktops.clone().map(Feed::Desktops));
        out.extend(l.strip_windows.clone().map(Feed::StripWindows));
        out.extend(l.dock.clone().map(|d| Feed::Dock(Box::new(d))));
        out.extend(l.unity.clone().map(|u| Feed::Unity(Box::new(u))));
        out
    }

    /// Step 3.2: the dock's row for the panel of `output`: the shown slots once the dock model has answered, else the 0.5 oracle's seven
    /// (`DOCK_ROW_PLACEHOLDER`).
    pub fn dock_row(&self, output: Option<&str>, settings: &super::dock::Settings) -> crate::layout::DockRow {
        settings.row(match (self.last.dock.as_ref(), output) {
            (Some(feed), Some(o)) => feed.views.get(o).map_or(0, |rows| super::dock::shown_count(rows, settings)),
            _ => DOCK_ROW_PLACEHOLDER,
        })
    }

    /// The rows (keys) in the dock's shown slots on the panel of `output`, left to right: the row paints from its right edge leftwards.
    pub fn dock_slots(&self, output: Option<&str>, items: &[EffItem]) -> Vec<String> {
        let Some(rows) = self.last.dock.as_ref().zip(output).and_then(|(feed, o)| feed.views.get(o)) else { return Vec::new() };
        let states = super::dock::slot_states(rows, &super::dock::Settings::for_items(1.0, items));
        states.iter().rev().filter(|s| s.shown).filter_map(|s| rows.iter().find(|r| r.index == s.row)).map(|r| r.key.clone()).collect()
    }

    /// Step 3.2: the dock item of a laid-out dock slot (`None` before `load`). `laid_out` = how many slots the layout reserved.
    pub fn make_dock(&self, slot: &LRect, settings: super::dock::Settings, view: crate::render::vector::gpu::View, dpr: f64, size: (u32, u32), output: Option<&str>) -> Option<Box<dyn Item>> {
        let res = self.dock_res.clone()?;
        let laid_out = self.dock_row(output, &settings).count;
        let mut item = super::dock::DockItem::new(super::dock::Geometry { dock: *slot, view, dpr, size }, settings, res, output.map(String::from), laid_out);
        if let Some(feed) = self.last.dock.as_ref() {
            item.feed(&Feed::Dock(Box::new(feed.clone())), 0);
        }
        if let Some(unity) = self.last.unity.as_ref() {
            item.feed(&Feed::Unity(Box::new(unity.clone())), 0);
        }
        Some(Box::new(item))
    }

    /// The layout inputs that follow the data.
    pub fn dynamic(&self) -> Dynamic {
        let phone = matches!(self.last.net.as_ref().map(|f| &f.art), Some(Art::Phone));
        Dynamic { wifi_has_picture: !phone, layout_answered: self.last.short_name.is_some(), strip_cells: self.last.strip_windows.as_ref().map_or(6, |w| w.count), battery_present: !matches!(self.last.battery, Some(Err(_))), power_mark: self.last.power_mode.is_some() }
    }

    fn wall_day(&self, now: f64) -> Option<Civil> {
        let local = dclock::local(now.floor() as i64)?;
        Civil::parse_iso(&local.iso_date()).ok()
    }

    /// The natural pictures of the items whose size is not the 0.5 oracle's placeholder (`None` value = the item has no picture now).
    /// Empty before `load` (every item keeps its placeholder size).
    pub fn naturals(&self, items: &[EffItem], now: f64) -> HashMap<String, Option<Picture>> {
        let mut out = HashMap::new();
        if !self.loaded {
            return out;
        }
        let Some(env) = self.env else { return out };
        let dynamic = self.dynamic();
        for item in items {
            let key = item.key.clone();
            match item.kind.as_str() {
                "clock" => {
                    if let Some(p) = self.clock_natural {
                        out.insert(key, Some(p));
                    }
                }
                "date" => {
                    if let (Some(style), Some(day)) = (&self.date_style, self.wall_day(now)) {
                        let lang = date::lang_of(date::read_lang(&env).as_deref());
                        if let Ok(p) = super::date::natural_picture(style, lang, day) {
                            out.insert(key, Some(p));
                        }
                    }
                }
                "cpu" | "memory" => {
                    if let Some(art) = self.art.level(&key) {
                        out.insert(key, Some(art.natural()));
                    }
                }
                "audio" => {
                    if let Some(art) = self.art.level("audio") {
                        out.insert(key, Some(super::audio::picture_with(&art)));
                    }
                }
                "gpu" if self.art.level("gpu").is_some() => {
                    out.insert(key, self.art.level("gpu").map(|a| a.natural()));
                }
                "gpu" => {
                    out.insert(key, self.gpu_art.as_ref().map(|_| gpu::natural_picture(item.scale)));
                }
                "weather" => {
                    out.insert(key, self.weather_art.as_ref().map(|a| a.metrics().picture()));
                }
                "battery" => {
                    let mark = if dynamic.power_mark { super::battery::MARK_ROOM } else { 0.0 };
                    out.insert(key, self.battery_picture().map(|p| Picture { w: p.w + mark, ..p }));
                }
                "ping" if self.own_glyphs.contains_key("ping") => {
                    out.insert(key, self.ping_art().map(|mut art| art.natural()));
                }
                "wifi" => {
                    out.insert(key, self.wifi_picture());
                }
                "layout" => {
                    out.insert(key, self.badges.as_ref().filter(|_| dynamic.layout_answered).map(|b| b.natural_picture()));
                }
                "command" => {
                    let natural = Natural::of(self.last.commands.get(&key), self.command_text.as_deref(), 1.0);
                    out.insert(key, if let Natural::Picture(p) = natural { Some(p) } else { None });
                }
                _ => {}
            }
        }
        out
    }

    /// Natural picture for a kind: the live one when `naturals` has it, else the placeholder size.
    pub fn picture_of(naturals: &HashMap<String, Option<Picture>>, key: &str) -> Option<Picture> {
        match naturals.get(key) {
            Some(p) => *p,
            None => placeholder_picture(key),
        }
    }

    /// The Nerd Font glyph of the phone state: its style at the panel font (`size="140%"` of Diablo 18).
    pub fn fallback_style(dpr: f64, colour: [u8; 4]) -> TextStyle {
        TextStyle {
            family: crate::data::netq::TETHER_FAMILY.to_string(),
            size_px: (18.0 * crate::data::netq::TETHER_SIZE * 96.0 / 72.0) as f32,
            colour,
            tabular_figures: false,
            bold: false,
            dpr,
            opacity: 0.62,
        }
    }

    /// Implicit width (logical px) of the indicator's fallback text: only the wifi item in the phone state has one.
    pub fn fallback_width(&self, key: &str, text: &mut Option<TextEngine>, dpr: f64) -> f64 {
        if key != "wifi" || self.dynamic().wifi_has_picture || !self.loaded {
            return 0.0;
        }
        let Some(engine) = text.as_mut() else { return 0.0 };
        engine.shape(&crate::data::netq::TETHER.to_string(), &Live::fallback_style(dpr, [0, 0, 0, 255])).width
    }

    /// F5a: the configuration in use and whether its file existed.
    pub fn config(&self) -> Option<&Config> {
        self.cfg.as_ref()
    }

    pub fn config_present(&self) -> bool {
        self.cfg_present
    }

    /// F5a: the theme of this run (the input of `settings::effective`); `None` for a bare `Live`.
    pub fn theme(&self) -> Option<&Value> {
        self.theme.as_ref()
    }

    /// F5a: the last result of the command items that are gone (`PanelLive.sync` stopped their panels).
    pub fn forget_commands(&mut self, keys: &[String]) {
        for key in keys {
            self.last.commands.remove(key);
        }
    }

    /// The visible own command items of `panel.json` (`PanelLive.sync`'s wanted set).
    pub fn command_specs(&self) -> Vec<Spec> {
        self.command_specs.clone()
    }

    /// The runner of the command items (started by `wayland::sources` with its channel); items made afterwards tick and poll it.
    pub fn set_command_hub(&mut self, hub: Hub) {
        self.command_hub = Some(hub);
    }

    pub fn command_hub(&self) -> Option<&Hub> {
        self.command_hub.as_ref()
    }

    /// `Text.implicitWidth` of the fallback text of every command item that shows text (logical px, the layout's `fallback_width`).
    pub fn command_widths(&self, items: &[EffItem], dpr: f64) -> HashMap<String, f64> {
        let mut out = HashMap::new();
        for item in items.iter().filter(|i| i.kind == "command") {
            if let Natural::Text(w) = Natural::of(self.last.commands.get(&item.key), self.command_text.as_deref(), dpr) {
                out.insert(item.key.clone(), w);
            }
        }
        out
    }

    /// The items of step 2.1a (apple, power, gap, launcher, command): `placed` is the layout's glyph / picture rectangle, else the slot's
    /// own; `slot` the slot rectangle. `None` before `load` or for another kind.
    pub fn make_own_item(&self, eff: &EffItem, placed: Placed, slot: &LRect, dpr: f64) -> Option<Box<dyn Item>> {
        if !self.loaded {
            return None;
        }
        let item: Box<dyn Item> = match eff.kind.as_str() {
            "apple" => match self.art.button("apple") {
                // a picture of the collection is as high as the bar's other ones and stands in the middle of the slot
                Some(art) => {
                    let side = (60.0 / crate::layout::REF * eff.scale).min(slot.h);
                    let room = IRect::covering(slot.x + (slot.w - side) / 2.0, slot.y + (slot.h - side) / 2.0, side, side, dpr);
                    Box::new(PowerItem::worn("apple", room, art))
                }
                None => Box::new(AppleItem::new(placed, slot, dpr, self.apple_svg.as_deref())),
            },
            "power" => {
                let theme = serde_json::from_str::<serde_json::Value>(&self.theme_text).ok()?;
                Box::new(PowerItem::new(placed, dpr, self.power_svg.as_deref(), theme.get("foreground")?.as_str()?).with_art(self.art.button("power")))
            }
            "gap" => Box::new(GapItem::new(IRect::covering(slot.x, slot.y, slot.w, slot.h, dpr))),
            "launcher" => {
                let icon = self.icon_themes.as_ref().and_then(|t| launcher::icon_picture(&mut t.borrow_mut(), &self.icon_chain, eff.icon.as_deref().unwrap_or(""), &placed, dpr));
                Box::new(LauncherItem::new(placed, dpr, icon, eff.app.as_deref().unwrap_or("")))
            }
            "command" => {
                let laid_out = Natural::of(self.last.commands.get(&eff.key), self.command_text.as_deref(), dpr);
                // `(effectiveGap - trayComp) / (2 * 1.4)` of the fallback text (a command item has no tray slot)
                let effective_gap = (eff.gap - 7).max(0) as f64;
                let centre_off = (effective_gap - eff.tray.unwrap_or(0) as f64) / (2.0 * crate::layout::REF);
                let setup = command::Setup { key: eff.key.clone(), period_ms: eff.period.unwrap_or(1000).clamp(i64::from(crate::data::command::MIN_PERIOD_MS), i64::from(crate::data::command::MAX_PERIOD_MS)) as u32, click: eff.click.clone().unwrap_or_default(), centre_off };
                Box::new(CommandItem::new(setup, placed, *slot, dpr, self.command_text.clone(), self.command_hub.clone(), laid_out))
            }
            _ => return None,
        };
        Some(item)
    }

    /// Build the real item of `kind` for a slot, `None` when this kind has no Stage 2 item or its resources are missing (the scene
    /// keeps a placeholder). `picture` is the layout's picture rectangle, else the slot rectangle (the phone fallback).
    pub fn make_item(&self, kind: &str, placed: Placed, dpr: f64, scale: f64) -> Option<Box<dyn Item>> {
        if !self.loaded {
            return None;
        }
        let env = self.env?;
        let picture = placed.picture;
        let look = |name: &str| self.theme.as_ref().zip(self.cfg.as_ref()).and_then(|(t, c)| settings::look(LookOf::Name(name), c, t).ok());
        let item: Box<dyn Item> = match kind {
            "clock" => Box::new(ClockItem::with_face(placed, dpr, self.clock_face())),
            "date" => Box::new(DateItem::with_renderer(placed, dpr, self.date_rendering(), Box::new(env))),
            "battery" => Box::new(BatteryItem::new(placed, dpr, self.battery_theme.clone()?, self.glyphs_of(kind)?, self.dpi).with_art(self.art.level(kind))),
            "gpu" => Box::new({
                let split = self.item_cfg(kind).is_none_or(|i| i.split);
                let art = self.art.level(kind).zip(look(kind).as_ref().and_then(GpuColors::from_look));
                GpuItem::new(picture, dpr, scale, self.gpu_art.clone()).split(split).with_art(art)
            }),
            "cpu" | "memory" => {
                let icons = self.sys_icons.as_ref()?;
                let colors = SysColors::from_look(&look(kind)?)?;
                if kind == "cpu" { Box::new(CpuItem::new(icons, &colors, placed, dpr).with_art(self.art.level(kind), &colors)) } else { Box::new(MemoryItem::new(icons, &colors, placed, dpr).with_art(self.art.level(kind), &colors)) }
            }
            "audio" => Box::new(AudioItem::new(placed, dpr, self.audio_style.clone()?).with_art(self.art.level(kind))),
            "layout" => Box::new(LayoutItem::new(placed, dpr, self.badges.as_ref()?)),
            "weather" => Box::new(WeatherItem::new(placed, dpr, self.weather_art.clone())),
            "telegram" => Box::new(TelegramItem::new(placed, dpr, self.telegram_art.clone())),
            "wifi" => {
                let mut colors = self.net_colors.clone()?;
                if let Some(family) = &self.wifi_family {
                    colors.font.clone_from(family);
                }
                Box::new(WifiItem::new(placed, dpr, colors, self.ethernet.clone()).with_art(self.art.level(kind), self.wifi_picture()).with_dbm(self.item_cfg(kind).is_none_or(|i| i.dbm)).with_ping(self.item_cfg(kind).is_some_and(|i| i.ping)).with_digits(self.ping_art_of(kind)))
            }
            "ping" => {
                Box::new(PingItem::new(self.ping_art()?, placed, dpr))
            }
            _ => return None,
        };
        Some(item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_set_icon_theme_rebuilds_chain() {
        let env: Env2 = |_| None;
        let mut live = Live::load(env, "{}", "breeze");
        assert_eq!(live.icon_chain, vec!["breeze".to_string()]);
        live.set_icon_theme("hicolor");
        assert_eq!(live.icon_chain, vec!["hicolor".to_string()]);
    }

    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
    fn live_make_item_reuses_parsed_glyphs() {
        let env: Env2 = |k| match k {
            "SKY_FONT_DIR" => Some(concat!(env!("CARGO_MANIFEST_DIR"), "/../setup/desktop/share/fonts").into()),
            _ => None,
        };
        let theme_text = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let live = Live::load(env, theme_text, "breeze");
        assert!(live.glyphs.is_some(), "Live must cache parsed Glyphs");

        let rect = crate::layout::Rect { x: 0.0, y: 0.0, w: 50.0, h: 30.0 };
        let placed = Placed::from(rect);
        let b1 = live.make_item("battery", placed, 1.0, 1.0);
        let b2 = live.make_item("battery", placed, 1.0, 1.0);
        assert!(b1.is_some() && b2.is_some());
    }

    /// A font chosen for the panel or for one item reaches every item that writes letters, and the bar makes room for them.
    #[test]
    fn a_chosen_font_is_the_font_of_the_battery_the_ping_the_layout_and_the_wifi() {
        let env: Env2 = |k| match k {
            "SKY_DESKTOP_SHARE" => Some(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop").into()),
            "SKY_FONT_DIR" => Some(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts").into()),
            "XDG_CONFIG_HOME" => Some(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/no-config").into()),
            _ => None,
        };
        let theme_text = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let mut live = Live::load(env, theme_text, "breeze");
        // the Cyrillic companion stands for a font of the person's own: its letters are its own, its digits have another width
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/DiabloCyr.ttf");
        let font = format!(r#"{{"file": "{file}", "family": "Diablo Cyr"}}"#);
        let load = |text: String| settings::load_text(Some(&text), &Env { fc: &SystemFcMatch, cwd: "/".into() });
        assert!(live.own_glyphs.is_empty() && live.wifi_family.is_none());

        live.apply_config(load(format!(r#"{{"items": [{{"kind": "battery", "font": {font}}}]}}"#)), true);
        assert_eq!(live.own_glyphs.keys().copied().collect::<Vec<_>>(), ["battery"], "one item's font is that item's only");
        assert!(live.wifi_family.is_none());

        live.apply_config(load(format!(r#"{{"look": {{"font": {font}}}}}"#)), true);
        let mut kinds: Vec<_> = live.own_glyphs.keys().copied().collect();
        kinds.sort_unstable();
        assert_eq!(kinds, ["audio", "battery", "layout", "ping"]);
        assert_eq!(live.wifi_family.as_deref(), Some("Diablo Cyr"));
        assert!(live.battery_picture().is_some_and(|p| p.w > 30.0));

        live.apply_config(load("{}".into()), true);
        assert!(live.own_glyphs.is_empty() && live.wifi_family.is_none(), "the panel's own again");
        assert_eq!(live.battery_picture().map(|p| p.w), placeholder_picture("battery").map(|p| p.w));
    }

    /// The font chosen for a command item is that item's; another command keeps the panel's, and so does the first one again when
    /// its font is taken out of the settings.
    #[test]
    fn a_chosen_font_is_the_font_of_a_command_item() {
        let env: Env2 = |k| match k {
            "SKY_DESKTOP_SHARE" => Some(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop").into()),
            "SKY_FONT_DIR" => Some(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts").into()),
            "XDG_CONFIG_HOME" => Some(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/no-config").into()),
            _ => None,
        };
        let mut live = Live::load(env, include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json"), "breeze");
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/DiabloCyr.ttf");
        let font = format!(r#"{{"file": "{file}", "family": "Diablo Cyr"}}"#);
        let load = |text: String| settings::load_text(Some(&text), &Env { fc: &SystemFcMatch, cwd: "/".into() });

        live.apply_config(load(format!(r#"{{"items": [{{"kind": "command", "id": "one", "exec": "true", "font": {font}}}, {{"kind": "command", "id": "two", "exec": "true"}}]}}"#)), true);
        let keys: Vec<String> = live.command_specs.iter().map(|s| s.key.clone()).collect();
        let text = live.command_text.clone().expect("the text of the command items");
        assert_eq!((text.family_of(&keys[0]).as_str(), text.family_of(&keys[1]).as_str()), ("Diablo Cyr", command::FAMILY));

        live.apply_config(load(r#"{"items": [{"kind": "command", "id": "one", "exec": "true"}, {"kind": "command", "id": "two", "exec": "true"}]}"#.into()), true);
        assert_eq!(text.family_of(&keys[0]), command::FAMILY, "the panel's own again");
    }

    // a file that was refused (or is gone) says nothing to an item: a scene built again draws in the accepted look
    #[test]
    fn clock_and_date_items_are_made_from_the_accepted_look_and_not_from_the_file() {
        let env: Env2 = |k| match k {
            // no theme there either: it was read once, at the start
            "SKY_THEME" => Some(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/no-config/theme.json").into()),
            "SKY_DESKTOP_SHARE" => Some(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop").into()),
            "SKY_FONT_DIR" => Some(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts").into()),
            // no `panel.json` there
            "XDG_CONFIG_HOME" => Some(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/no-config").into()),
            _ => None,
        };
        let theme_text = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let mut live = Live::load(env, theme_text, "breeze");
        let accepted = r##"{"items": [{"kind": "clock", "color": "#123456"}, {"kind": "date", "color": "#654321"}]}"##;
        let cfg = settings::load_text(Some(accepted), &Env { fc: &SystemFcMatch, cwd: "/".into() });
        live.apply_config(cfg, true);

        assert_eq!(live.clock_style().map(|s| s.light.as_str()), Some("#123456"));
        assert_eq!(live.date_style.as_ref().and_then(|s| s.look.token("light")).as_deref(), Some("#654321"));

        // what `make_item` hands the items; the date's fonts are vendored, the clock's DSEG7 may be absent on this machine
        assert_eq!(live.date_rendering().and_then(|(r, _)| r.light()).as_deref(), Some("#654321"));
        if let Some(face) = live.clock_face() {
            assert_eq!(face.style().light, "#123456");
        }
        let placed = Placed::from(crate::layout::Rect { x: 0.0, y: 0.0, w: 50.0, h: 30.0 });
        assert!(live.make_item("clock", placed, 1.0, 1.0).is_some());
        assert!(live.make_item("date", placed, 1.0, 1.0).is_some());
    }

    /// The command of an item runs under the key the panel looks its output up by, also when two ids give one key.
    #[test]
    fn a_command_runs_under_the_key_of_its_item() {
        let loader = Env { fc: &SystemFcMatch, cwd: "/".into() };
        let raw = pyvalue::parse(r#"{"items": [{"kind": "command", "id": "c a", "exec": "one"}, {"kind": "command", "id": "c+a", "exec": "two"}, {"kind": "command", "id": "cpu", "exec": "three"}]}"#).expect("json");
        let cfg = settings::validate(&raw, false, &loader).expect("valid");
        let rows = settings::effective(&cfg, &Value::Object(Vec::new()), &settings::DesktopDirs { dirs: Vec::new() }).expect("effective");
        let specs = command_specs(&cfg);
        assert_eq!(specs.iter().map(|s| s.exec.as_str()).collect::<Vec<_>>(), ["one", "two", "three"]);
        assert_eq!(specs.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(), rows.iter().filter(|r| r.kind == "command").map(|r| r.key.as_str()).collect::<Vec<_>>());
        assert!(specs.iter().enumerate().all(|(n, s)| specs[..n].iter().all(|other| other.key != s.key)));
    }
}
