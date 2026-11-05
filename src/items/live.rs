//! What the items of Stage 2 are made of and fed with (step 2 integration).
//!
//! * [`Feed`]: one fact of a data source (`data::*`), delivered to the loop thread by a calloop channel or timer and handed to every
//!   item of every panel (`Item::feed`); an item takes only what concerns it.
//! * [`Live`]: the resources loaded ONCE at start (themes, fonts, masks, colours, `panel.json`'s looks), the last fact of every
//!   source (a scene that is built again, for a new size or scale or a changed natural picture, replays them into its new items),
//!   and the natural pictures the layout needs. A `Live::default()` has no resources: every Stage 2 item is then a placeholder, which
//!   is what the layout/hit-table unit tests want.

use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use super::audio::{AudioColors, AudioItem, AudioStyle, MuteMark};
use super::battery::{BatteryItem, BatteryTheme};
use super::clock::{ClockItem, Placed};
use super::cpu::CpuItem;
use super::date::{DateItem, DateStyle};
use super::gpu::{self, GpuArt, GpuColors, GpuItem, GpuMask};
use super::layout::{BadgeTheme, Badges, LayoutItem};
use super::memory::MemoryItem;
use super::ping::{PingArt, PingItem};
use super::sysicons::{self, SysColors, SysIcons};
use super::weather::{self, Colors as WeatherColors, Look as WeatherLook, WeatherArt, WeatherItem};
use super::wifi::{self, WifiItem};
use super::{Item, placeholder_picture};
use crate::data::clock::{self as dclock, Civil};
use crate::data::date;
use crate::data::netq::{Art, Frame, NetColors};
use crate::data::proc::Sample;
use crate::data::pulse::AudioState;
use crate::data::sysfs::{NoBattery, Reading as BatteryReading};
use crate::data::weather::Snapshot;
use crate::layout::Picture;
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
    Audio(AudioState),
    Weather(Snapshot),
    /// one pass of the net loop (wifi and ping share it)
    Net(Box<Frame>),
    /// `layoutsList[layout].shortName` of KWin's keyboard service; the layout item's input
    Layout(Option<String>),
}

/// The last fact of every source.
#[derive(Default)]
struct Last {
    gpu: Option<crate::data::gpu::Reading>,
    proc_: Option<Sample>,
    battery: Option<Result<BatteryReading, NoBattery>>,
    audio: Option<AudioState>,
    weather: Option<Snapshot>,
    net: Option<Frame>,
    short_name: Option<Option<String>>,
}

/// The inputs of the layout that change with the data (a change lays the panel out again): the wifi picture exists (the phone has
/// none) and the layout badge has been measured (KWin answered).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dynamic {
    pub wifi_has_picture: bool,
    pub layout_answered: bool,
}

#[derive(Default)]
pub struct Live {
    loaded: bool,
    env: Option<Env2>,
    theme_text: String,
    theme: Option<Value>,
    cfg: Option<Config>,
    dpi: f64,
    fonts: Option<(std::path::PathBuf, std::path::PathBuf)>,
    battery_theme: Option<BatteryTheme>,
    gpu_art: Option<Rc<GpuArt>>,
    sys_icons: Option<SysIcons>,
    net_colors: Option<NetColors>,
    ethernet: Option<String>,
    audio_style: Option<Rc<AudioStyle>>,
    badges: Option<Rc<Badges>>,
    weather_art: Option<Rc<WeatherArt>>,
    date_style: Option<DateStyle>,
    clock_natural: Option<Picture>,
    last: Last,
}

/// The process environment (a function pointer so that `Live` stays `Default`).
type Env2 = fn(&str) -> Option<String>;

fn warn(what: &str, error: &str) {
    crate::log::error("live-resource", &[("what", what), ("error", error)]);
}

impl Live {
    /// Load every resource the Stage 2 items need. A resource that fails is logged once and its items stay placeholders (the original's
    /// renderer raised and the indicator showed nothing).
    pub fn load(env: Env2, theme_text: &str) -> Live {
        let mut live = Live { loaded: true, env: Some(env), theme_text: theme_text.to_string(), ..Live::default() };
        let loader = Env { fc: &SystemFcMatch, cwd: std::env::current_dir().unwrap_or_else(|_| "/".into()) };
        let cfg = settings::load_file(&settings::default_config_path(env), &loader);
        live.theme = pyvalue::parse(theme_text).ok();
        live.dpi = dclock::system_dpi(&env, &mut |line| crate::log::warn("dpi", &[("detail", line)]));
        live.fonts = dclock::font_dir(&env).map(|d| (d.join("Diablo.ttf"), d.join("DiabloCyr.ttf")));
        let look = |name: &str, theme: &Option<Value>| theme.as_ref().and_then(|t| settings::look(LookOf::Name(name), &cfg, t).ok());
        let theme = &live.theme;

        let item_light = |name: &str| look(name, theme).and_then(|l| l.get("color").filter(|c| c.truthy()).and_then(Value::as_str).map(str::to_string));
        live.battery_theme = match BatteryTheme::from_json(theme_text) {
            Ok(t) => Some(t.with_light(item_light("battery").as_deref())),
            Err(e) => {
                warn("battery-theme", &e);
                None
            }
        };
        live.gpu_art = (|| {
            let mask = GpuMask::load(&gpu::mask_path(env)?)?;
            Some(Rc::new(GpuArt::new(mask, GpuColors::from_look(&look("gpu", theme)?)?)))
        })();
        if live.gpu_art.is_none() {
            warn("gpu", "mask or colours");
        }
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
        live.audio_style = (|| {
            let (d, c) = live.fonts.as_ref()?;
            let mut glyphs = Glyphs::diablo(d, c).ok()?;
            let colors = AudioColors::from_look(&look("audio", theme)?)?;
            Some(Rc::new(AudioStyle::new(colors, MuteMark::Letter, &mut glyphs)))
        })();
        live.badges = (|| {
            let (d, c) = live.fonts.as_ref()?;
            let mut glyphs = Glyphs::diablo(d, c).ok()?;
            let badge_theme = BadgeTheme::from_json(theme_text).ok()?;
            Some(Rc::new(Badges::render(&badge_theme, &mut glyphs, live.dpi)))
        })();
        live.weather_art = (|| {
            let look = look("weather", theme)?;
            let gap_inner = serde_json::from_str::<serde_json::Value>(theme_text).ok()?.get("panel_gap_inner")?.as_i64()?;
            WeatherArt::new(&WeatherLook::from_look(&look), WeatherColors::from_look(&look)?, gap_inner, &weather::icons_dir(&env)?, &weather::number_font(&env)?).map(Rc::new)
        })();
        live.date_style = DateStyle::load_system(&env, &SystemFcMatch).ok();
        live.clock_natural = super::clock::ClockStyle::load_system(&env, &SystemFcMatch).and_then(|s| super::clock::natural_picture(&s)).ok();
        live.cfg = Some(cfg);
        live
    }

    /// Remember a fact; a scene built later replays it.
    pub fn remember(&mut self, feed: &Feed) {
        match feed {
            Feed::Gpu(r) => self.last.gpu = Some(r.clone()),
            Feed::Proc(s) => self.last.proc_ = Some(*s),
            Feed::Battery(b) => self.last.battery = Some(b.clone()),
            Feed::Audio(a) => self.last.audio = Some(*a),
            Feed::Weather(w) => self.last.weather = Some(w.clone()),
            Feed::Net(f) => self.last.net = Some((**f).clone()),
            Feed::Layout(n) => self.last.short_name = Some(n.clone()),
        }
    }

    /// The last facts, oldest source first (what a new scene's items are brought to).
    pub fn replay(&self) -> Vec<Feed> {
        let l = &self.last;
        let mut out = Vec::new();
        out.extend(l.gpu.clone().map(Feed::Gpu));
        out.extend(l.proc_.map(Feed::Proc));
        out.extend(l.battery.clone().map(Feed::Battery));
        out.extend(l.audio.map(Feed::Audio));
        out.extend(l.weather.clone().map(Feed::Weather));
        out.extend(l.net.clone().map(|f| Feed::Net(Box::new(f))));
        out.extend(l.short_name.clone().map(Feed::Layout));
        out
    }

    /// The layout inputs that follow the data.
    pub fn dynamic(&self) -> Dynamic {
        let phone = matches!(self.last.net.as_ref().map(|f| &f.art), Some(Art::Phone));
        Dynamic { wifi_has_picture: !phone, layout_answered: self.last.short_name.is_some() }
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
                "gpu" => {
                    out.insert(key, self.gpu_art.as_ref().map(|_| gpu::natural_picture(item.scale)));
                }
                "weather" => {
                    out.insert(key, self.weather_art.as_ref().map(|a| a.metrics().picture()));
                }
                "wifi" => {
                    out.insert(key, dynamic.wifi_has_picture.then(wifi::natural_picture));
                }
                "layout" => {
                    out.insert(key, self.badges.as_ref().filter(|_| dynamic.layout_answered).map(|b| b.natural_picture()));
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

    /// Build the real item of `kind` for a slot, `None` when this kind has no Stage 2 item or its resources are missing (the scene
    /// keeps a placeholder). `picture` is the layout's picture rectangle, else the slot rectangle (the phone fallback).
    pub fn make_item(&self, kind: &str, placed: Placed, dpr: f64, scale: f64) -> Option<Box<dyn Item>> {
        if !self.loaded {
            return None;
        }
        let env = self.env?;
        let picture = placed.picture;
        let fonts = || {
            let (d, c) = self.fonts.as_ref()?;
            Glyphs::diablo(d, c).ok()
        };
        let look = |name: &str| self.theme.as_ref().zip(self.cfg.as_ref()).and_then(|(t, c)| settings::look(LookOf::Name(name), c, t).ok());
        let item: Box<dyn Item> = match kind {
            "clock" => Box::new(ClockItem::new(placed, dpr, crate::theme::Rgb(0, 0, 0))),
            "date" => Box::new(DateItem::new(placed, dpr, crate::theme::Rgb(0, 0, 0))),
            "battery" => Box::new(BatteryItem::new(placed, dpr, self.battery_theme.clone()?, fonts()?, self.dpi)),
            "gpu" => Box::new(GpuItem::new(picture, dpr, scale, self.gpu_art.clone())),
            "cpu" | "memory" => {
                let icons = self.sys_icons.as_ref()?;
                let colors = SysColors::from_look(&look(kind)?)?;
                if kind == "cpu" { Box::new(CpuItem::new(icons, &colors, placed, dpr)) } else { Box::new(MemoryItem::new(icons, &colors, placed, dpr)) }
            }
            "audio" => Box::new(AudioItem::new(placed, dpr, self.audio_style.clone()?)),
            "layout" => Box::new(LayoutItem::new(placed, dpr, self.badges.as_ref()?)),
            "weather" => Box::new(WeatherItem::new(placed, dpr, self.weather_art.clone())),
            "wifi" => Box::new(WifiItem::new(placed, dpr, self.net_colors.clone()?, self.ethernet.clone())),
            "ping" => {
                let panel_font = serde_json::from_str::<serde_json::Value>(&self.theme_text).ok()?.get("panel_font")?.as_str()?.to_string();
                let art = PingArt::new(fonts()?, self.net_colors.clone()?, &panel_font, self.dpi)?;
                Box::new(PingItem::new(art, placed, dpr))
            }
            _ => return None,
        };
        let _ = env;
        Some(item)
    }
}
