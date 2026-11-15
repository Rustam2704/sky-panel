//! Connection quality for the panel (step 2.3a, D1): the translation of the measuring half of `desktop/bin/netqd`.
//!
//! The original loop (`main()`, one pass a second) is [`Engine::iterate`]: look at the default route every 5 s (lowest metric of
//! `/proc/net/route`) and retarget the two probes when it moved or a probe died, ask the link (`data::nm`), read the probes' summaries
//! and the interface counters, and from them make the verdict, the colour, the tooltip text and `netq.json`.
//!
//! What the panel draws and says is a [`Frame`]; the pictures themselves are made by the items (`items::wifi`, `items::ping`), the
//! text files of the original (`netq.txt`, `netq-wifi.txt`, the SVG files, the genmon refresh) have no reader left (D1: the panel is
//! the only drawer). `netq.json` is the one contract kept: [`Frame::json`] is the text of the original byte for byte, written by
//! [`write_state`] (atomic, only when it changed) until the menus block replaces `netmenu.py` / `osd` / `sky-menud`.

use std::path::{Path, PathBuf};

use super::nm::{Kind, LinkHandle, LinkState, escape, wired_speed_text};
use super::ping::{Num, Pinger, Probe, Summary, mono};
use crate::render::text::{Content, write_changed};
use crate::settings::pyvalue::round_half_even;

/// `INTERNET`
pub const INTERNET: &str = "1.1.1.1";
/// `WINDOW`: seconds for the median and the loss (internet).
pub const WINDOW: i64 = 10;
/// `ROUTER_WINDOW`: the router is pinged every 5 s: 6 samples.
pub const ROUTER_WINDOW: i64 = 30;
/// The loop's period (`time.sleep(max(0.2, 1 - elapsed))`).
pub const PERIOD_MS: u64 = 1000;
/// `STATE` file name below `$XDG_RUNTIME_DIR`.
pub const STATE_FILE: &str = "netq.json";
/// `SPEED` below `~/.cache`: written by the menu's speed test, read here.
pub const SPEED_FILE: &str = "netq-speed.json";
/// The text the original's click handlers were given; the panel's own clicks (2.4a) use `org.sky.Menu` names `wifi` and `info`.
pub const CLICK_TIP: &str = "Click: menu with speed test";
pub const WIFI_CLICK_TIP: &str = "Click: Wi-Fi networks";

/// `ACCENT, WARN, CRIT, DIM` and the rest of what the pictures need of the theme.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetColors {
    pub accent: String,
    pub warn: String,
    pub crit: String,
    pub dim: String,
    pub fan_dark: String,
    /// `THEME["font"]`: the family of the dBm number in the fan
    pub font: String,
}

impl NetColors {
    /// From the text of `theme.json` (`light`, `warning`, `danger`, `muted`, `fan_dark`, `font`), as `sky_theme.THEME`.
    pub fn from_theme(theme_json: &str) -> Result<NetColors, String> {
        let v: serde_json::Value = serde_json::from_str(theme_json).map_err(|e| e.to_string())?;
        let get = |k: &str| v.get(k).and_then(|s| s.as_str()).map(str::to_string).ok_or_else(|| format!("theme.json: {k} missing"));
        Ok(NetColors { accent: get("light")?, warn: get("warning")?, crit: get("danger")?, dim: get("muted")?, fan_dark: get("fan_dark")?, font: get("font")? })
    }

    pub fn hex(&self, tone: Tone) -> &str {
        match tone {
            Tone::Accent => &self.accent,
            Tone::Warn => &self.warn,
            Tone::Crit => &self.crit,
            Tone::Dim => &self.dim,
        }
    }
}

/// The result of `colour(ms, loss)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Accent,
    Warn,
    Crit,
    Dim,
}

/// `colour(ms, loss)`.
pub fn colour(ms: Option<f64>, loss: i64) -> Tone {
    match ms {
        None => Tone::Crit,
        Some(ms) if loss >= 30 || ms >= 500.0 => Tone::Crit,
        Some(ms) if loss >= 5 || ms >= 100.0 => Tone::Warn,
        Some(_) => Tone::Accent,
    }
}

/// `fmt(ms, panel)`: two digit positions in the panel, 100 and above display as `00`.
pub fn fmt(ms: Option<f64>, panel: bool) -> String {
    let Some(ms) = ms else { return "\u{2014}".to_string() };
    let rounded = round_half_even(ms) as i64;
    if panel && ms >= 100.0 {
        "00".to_string()
    } else if panel {
        rounded.min(99).to_string()
    } else {
        rounded.to_string()
    }
}

/// `rate(bps)`
pub fn rate(bps: f64) -> String {
    if bps >= f64::from(1u32 << 20) {
        format!("{:.1} MB/s", bps / f64::from(1u32 << 20))
    } else if bps >= 1024.0 {
        format!("{:.0} KB/s", bps / 1024.0)
    } else {
        format!("{bps:.0} B/s")
    }
}

/// `line(label, s)`
pub fn line(label: &str, s: Option<&Summary>) -> String {
    match s {
        None => format!("{label}: no data"),
        Some(s) => format!(
            "{label}: now {} ms, median {} ms, loss {}% (last {} s)",
            fmt(s.now.map(Num::f64), false),
            fmt(s.median.map(Num::f64), false),
            s.loss,
            s.window
        ),
    }
}

/// `route_from_text`: the gateway default route with the lowest metric of `/proc/net/route`: `(interface, gateway)`.
pub fn route_from_text(text: &str) -> (Option<String>, Option<String>) {
    let mut best: Option<(i64, String, String)> = None;
    for row in text.lines().skip(1) {
        let p: Vec<&str> = row.split_whitespace().collect();
        let Some(parsed) = (|| {
            if *p.get(1)? != "00000000" || i64::from_str_radix(p.get(3)?, 16).ok()? & 2 == 0 {
                return None;
            }
            let metric: i64 = p.get(6)?.parse().ok()?;
            let hex = *p.get(2)?;
            if hex.len() % 2 != 0 || !hex.is_ascii() {
                return None;
            }
            let bytes: Option<Vec<u8>> = (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()).collect();
            let gw = bytes?.iter().rev().map(u8::to_string).collect::<Vec<_>>().join(".");
            Some((metric, p[0].to_string(), gw))
        })() else {
            continue;
        };
        if best.as_ref().is_none_or(|b| parsed.0 < b.0) {
            best = Some(parsed);
        }
    }
    match best {
        Some((_, iface, gw)) => (Some(iface), Some(gw)),
        None => (None, None),
    }
}

/// `counters(iface)`: `(rx bytes, tx bytes)` of `/proc/net/dev`, `(0, 0)` when the interface or the file is missing.
pub fn counters_from_text(text: &str, iface: &str) -> (i64, i64) {
    for row in text.lines() {
        let (name, rest) = row.split_once(':').unwrap_or((row, ""));
        if name.trim() == iface {
            let v: Vec<&str> = rest.split_whitespace().collect();
            // `int(v[0]), int(v[8])`: a short or non-numeric row is an exception the original did not catch; (0, 0) here
            return match (v.first().and_then(|s| s.parse().ok()), v.get(8).and_then(|s| s.parse().ok())) {
                (Some(rx), Some(tx)) => (rx, tx),
                _ => (0, 0),
            };
        }
    }
    (0, 0)
}

/// `json.dumps` of a string (`ensure_ascii`).
pub fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (' '..='~').contains(&c) => out.push(c),
            c => {
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{u:04x}"));
                }
            }
        }
    }
    out.push('"');
    out
}

/// What the wifi item draws (`Link.markup` image / glyph).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Art {
    /// no interface or offline: the dark fan with "off" in it
    Off,
    /// the Wi-Fi fan with its strength and dBm
    Fan { signal: Option<i64>, dbm: Option<i64> },
    /// the cable
    Cable,
    /// a phone / USB tether / anything else: the indicator's fallback text (the glyph `TETHER`, `ACCENT`)
    Phone,
}

/// `TETHER`: nf-md-cellphone, drawn by the indicator's fallback `Text` as `size="140%"` of the panel font in `ACCENT`.
pub const TETHER: char = '\u{f011c}';
/// the family and the size of the tether span
pub const TETHER_FAMILY: &str = "JetBrainsMono Nerd Font Propo";
pub const TETHER_SIZE: f64 = 1.4;

/// `Link.markup(iface, online, ...)` without the picture: the art and the tooltip line.
pub fn link_markup(link: &LinkState, iface: Option<&str>, online: bool, speed_file: Option<&str>) -> (Art, String) {
    let Some(iface) = iface.filter(|i| !i.is_empty() && online) else { return (Art::Off, "No link".to_string()) };
    match link.kind {
        Some(Kind::Wifi) => {
            let where_ = link.ssid.clone().unwrap_or_else(|| "Wi-Fi".to_string());
            let tip = match (link.signal, link.dbm) {
                (Some(signal), Some(dbm)) => format!("{where_} ({dbm} dBm, {signal}%)"),
                _ => where_,
            };
            (Art::Fan { signal: link.signal, dbm: link.dbm }, tip)
        }
        Some(Kind::Wired) => (Art::Cable, format!("Wired connection ({}{})", escape(iface), wired_speed_text(speed_file))),
        _ => (Art::Phone, format!("Phone or USB ({})", escape(iface))),
    }
}

/// What the ping item draws (`reading_svg` / `word_svg`).
#[derive(Clone, Debug, PartialEq)]
pub enum PingView {
    /// no interface: the word "off" in `DIM`
    Off,
    /// no fresh sample: three dots in `DIM`
    Measuring,
    /// the current internet RTT, `None` = the last probe failed (a red dash)
    Reading(Option<f64>),
}

/// One pass of the loop, as the items and the writers use it.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub art: Art,
    /// the link line of the tooltip (`Link.markup` tooltip)
    pub link_tip: String,
    /// the colour of the fan's lit part and of the cable (`colour(now, 0)` of a fresh internet sample, else `ACCENT`)
    pub ping_tone: Tone,
    pub ping: PingView,
    pub verdict: String,
    /// the ping item's tooltip (`<tool>` of `netq.txt`)
    pub tooltip: String,
    /// the wifi item's tooltip (`<tool>` of `netq-wifi.txt`)
    pub wifi_tooltip: String,
    /// `netq.json`
    pub json: String,
    pub iface: Option<String>,
    pub gateway: Option<String>,
    pub internet: Option<Summary>,
    pub router: Option<Summary>,
}

/// `STATE` writer: atomic (`netq.json.tmp`, rename), only when the text changed.
pub fn write_state(path: &Path, json: &str) -> std::io::Result<bool> {
    write_changed(path, &Content::Text(json))
}

/// `$XDG_RUNTIME_DIR/netq.json` (`/tmp` without the variable, as `RUN` of the original).
pub fn state_path(env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    PathBuf::from(env("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".to_string())).join(STATE_FILE)
}

/// `~/.cache/netq-speed.json`
pub fn speed_path(env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    PathBuf::from(env("HOME").unwrap_or_default()).join(".cache").join(SPEED_FILE)
}

/// `Last speed test (...)` line of the tooltip from the content of `netq-speed.json`: empty for a missing file, bad JSON or a missing key.
pub fn speed_line(content: Option<&str>) -> String {
    let Some(text) = content else { return String::new() };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else { return String::new() };
    let (Some(when), Some(down), Some(up)) = (v.get("when"), v.get("down").and_then(serde_json::Value::as_f64), v.get("up").and_then(serde_json::Value::as_f64)) else {
        return String::new();
    };
    let when = match when {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    format!("\nLast speed test ({when}): \u{2193} {down:.1} Mbit/s, \u{2191} {up:.1} Mbit/s")
}

/// The files the loop reads. In the panel the real ones ([`FsSources`]); the fixtures script them.
pub trait Sources {
    /// `default_route()`
    fn route(&mut self) -> (Option<String>, Option<String>);
    /// `counters(iface)`
    fn counters(&mut self, iface: &str) -> (i64, i64);
    /// content of `~/.cache/netq-speed.json`
    fn speed_file(&mut self) -> Option<String>;
    /// content of `/sys/class/net/<iface>/speed`
    fn wired_speed_file(&mut self, iface: &str) -> Option<String>;
}

/// What the loop asks of the link: [`LinkHandle`] in the panel, a scripted [`super::nm::Link`] in the fixtures.
pub trait LinkSource {
    fn refresh(&mut self, iface: Option<&str>, now: f64);
    fn state(&self) -> LinkState;
}

impl LinkSource for LinkHandle {
    fn refresh(&mut self, iface: Option<&str>, now: f64) {
        LinkHandle::refresh(self, iface, now);
    }

    fn state(&self) -> LinkState {
        LinkHandle::state(self)
    }
}

/// The real files. `proc_root` is `/proc` (the bench seam `SKY_FAKE_PROC`), `sys_root` is `/sys` (`SKY_FAKE_SYS`).
pub struct FsSources {
    pub proc_root: PathBuf,
    pub sys_root: PathBuf,
    pub speed: PathBuf,
}

impl FsSources {
    pub fn from_env(env: &dyn Fn(&str) -> Option<String>) -> FsSources {
        FsSources {
            proc_root: PathBuf::from(env("SKY_FAKE_PROC").filter(|s| !s.is_empty()).unwrap_or_else(|| "/proc".to_string())),
            sys_root: PathBuf::from(env("SKY_FAKE_SYS").filter(|s| !s.is_empty()).unwrap_or_else(|| "/sys".to_string())),
            speed: speed_path(env),
        }
    }
}

impl Sources for FsSources {
    fn route(&mut self) -> (Option<String>, Option<String>) {
        match std::fs::read_to_string(self.proc_root.join("net/route")) {
            Ok(text) => route_from_text(&text),
            Err(_) => (None, None),
        }
    }

    fn counters(&mut self, iface: &str) -> (i64, i64) {
        std::fs::read_to_string(self.proc_root.join("net/dev")).map(|t| counters_from_text(&t, iface)).unwrap_or((0, 0))
    }

    fn speed_file(&mut self) -> Option<String> {
        std::fs::read_to_string(&self.speed).ok()
    }

    fn wired_speed_file(&mut self, iface: &str) -> Option<String> {
        std::fs::read_to_string(self.sys_root.join("class/net").join(iface).join("speed")).ok()
    }
}

/// `max(0, x)` of Python: `x` when positive, else the INTEGER 0 (so `netq.json` says `0`, not `0.0`, after the first pass).
fn clamp_rate(x: f64) -> Num {
    if x > 0.0 { Num::Float(x) } else { Num::Int(0) }
}

/// `main()` of the original without the sleeping and the writing.
pub struct Engine<P: Probe, L: LinkSource, S: Sources> {
    pub router: P,
    pub internet: P,
    pub link: L,
    pub io: S,
    iface: Option<String>,
    gw: Option<String>,
    /// `(iface, t0, rx, tx)` of the last pass that had an interface
    prev: Option<(String, f64, i64, i64)>,
    /// `last_route_check`; `None` = never (the original's `0.0` against a monotonic clock that is hours old)
    last_route_check: Option<f64>,
}

fn internet_target(iface: Option<&str>) -> Option<&'static str> {
    iface.map(|_| INTERNET)
}

#[cfg(test)]
mod startup_probe_tests {
    use super::internet_target;

    #[test]
    fn internet_probe_needs_an_interface() {
        assert_eq!(internet_target(None), None);
        assert_eq!(internet_target(Some("wlan0")), Some(super::INTERNET));
    }
}

impl<P: Probe, L: LinkSource, S: Sources> Engine<P, L, S> {
    /// The start: no Internet probe until a route supplies an interface.
    pub fn new(router: P, mut internet: P, link: L, io: S) -> Engine<P, L, S> {
        internet.retarget(internet_target(None), 1, false);
        Engine { router, internet, link, io, iface: None, gw: None, prev: None, last_route_check: None }
    }

    pub fn iface(&self) -> Option<&str> {
        self.iface.as_deref()
    }

    /// One pass at monotonic time `t0`.
    pub fn iterate(&mut self, t0: f64) -> Frame {
        if self.last_route_check.is_none_or(|last| t0 - last > 5.0) {
            self.last_route_check = Some(t0);
            let (new_iface, new_gw) = self.io.route();
            // ping dies when there is no route yet (right after boot): start it again
            if new_gw != self.gw || (new_gw.is_some() && !self.router.alive()) {
                self.router.retarget(new_gw.as_deref(), 5, true);
            }
            if new_iface.is_none() != self.iface.is_none() || (new_iface.is_some() && !self.internet.alive()) {
                self.internet.retarget(internet_target(new_iface.as_deref()), 1, true);
            }
            self.iface = new_iface;
            self.gw = new_gw;
        }

        self.link.refresh(self.iface.as_deref(), t0);
        let (r, i) = (self.router.summary(t0), self.internet.summary(t0));
        let (mut down, mut up) = (Num::Float(0.0), Num::Float(0.0));
        if let Some(iface) = self.iface.clone() {
            let (rx, tx) = self.io.counters(&iface);
            if let Some((piface, pt, prx, ptx)) = &self.prev
                && *piface == iface
            {
                let span = t0 - pt;
                down = clamp_rate((rx - prx) as f64 / span);
                up = clamp_rate((tx - ptx) as f64 / span);
            }
            self.prev = Some((iface, t0, rx, tx));
        }

        let link = self.link.state();
        let fresh_now = i.filter(|s| s.fresh).map(|s| s.now.map(Num::f64));
        let ping_tone = match fresh_now {
            Some(now) => colour(now, 0),
            None => Tone::Accent,
        };
        let iface = self.iface.clone();
        let wired = match (link.kind, iface.as_deref()) {
            (Some(Kind::Wired), Some(n)) => self.io.wired_speed_file(n),
            _ => None,
        };
        let (art, link_tip) = link_markup(&link, iface.as_deref(), iface.is_some(), wired.as_deref());
        let (ping, verdict) = if iface.is_none() {
            (PingView::Off, "No network connection".to_string())
        } else if let (Some(now), Some(i)) = (fresh_now, i.as_ref()) {
            // two lost pings in ROUTER_WINDOW, not a percentage of a short window
            let router_bad = r.as_ref().is_some_and(|r| r.median.is_none_or(|m| m.f64() > 40.0) || r.lost >= 2);
            let net_bad = i.median.is_none_or(|m| m.f64() > 100.0) || i.loss >= 5;
            let local = match link.kind {
                Some(Kind::Wired) => "Ethernet",
                Some(Kind::Wifi) => "Wi-Fi",
                _ => "link",
            };
            let verdict = if router_bad {
                format!("Slow: {local} / router")
            } else if net_bad {
                "Slow: provider / internet".to_string()
            } else {
                "Connection is fine".to_string()
            };
            (PingView::Reading(now), verdict)
        } else {
            (PingView::Measuring, "Measuring\u{2026}".to_string())
        };

        let speed = speed_line(self.io.speed_file().as_deref());
        let gw_text = escape(self.gw.as_deref().unwrap_or("none"));
        let iface_text = escape(iface.as_deref().unwrap_or("none"));
        let tooltip = [
            link_tip.clone(),
            verdict.clone(),
            String::new(),
            line(&format!("Internet ({INTERNET})"), i.as_ref()),
            line(&format!("Router ({gw_text})"), r.as_ref()),
            format!("Interface: {iface_text}   \u{2193} {}   \u{2191} {}", rate(down.f64()), rate(up.f64())),
        ]
        .join("\n")
            + &speed
            + &format!("\n\n{CLICK_TIP}");
        let wifi_tooltip = format!("{link_tip}\n{WIFI_CLICK_TIP}");
        let opt = |s: &Option<Summary>| s.as_ref().map_or_else(|| "null".to_string(), Summary::json);
        let text = |s: &Option<String>| s.as_deref().map_or_else(|| "null".to_string(), json_string);
        let json = format!(
            "{{\"verdict\": {}, \"internet\": {}, \"router\": {}, \"gateway\": {}, \"iface\": {}, \"down\": {}, \"up\": {}}}",
            json_string(&verdict),
            opt(&i),
            opt(&r),
            text(&self.gw),
            text(&iface),
            down.json(),
            up.json()
        );
        Frame { art, link_tip, ping_tone, ping, verdict, tooltip, wifi_tooltip, json, iface, gateway: self.gw.clone(), internet: i, router: r }
    }
}

/// The panel's engine: the real probes, the link on its own thread, the real files.
pub type System = Engine<Pinger, LinkHandle, FsSources>;

/// Build the panel's engine: two ICMP probes (`ROUTER_WINDOW`, `WINDOW`), the link thread on the system bus, the real files.
/// `proc_root`/`sys_root` come from the bench seams (see [`FsSources::from_env`]).
pub fn system(env: &dyn Fn(&str) -> Option<String>) -> std::io::Result<System> {
    let io = FsSources::from_env(env);
    let proc_root = io.proc_root.clone();
    let link = LinkHandle::spawn(move || Box::new(super::nm::SystemProbe::new(super::nm::NmBus::system(), proc_root)))?;
    Ok(Engine::new(Pinger::new(ROUTER_WINDOW), Pinger::new(WINDOW), link, io))
}

/// The monotonic time the engine is driven with.
pub fn now() -> f64 {
    mono()
}

#[cfg(test)]
mod tests {
    use super::*;

    // parity: D1-072
    #[test]
    fn rates_print_like_the_original() {
        let got: Vec<String> = [0.0, 1.0, 1023.0, 1024.0, 1025.0, 2047.0, 1_048_575.0, 1_048_576.0, 1_572_864.0, 5_242_880.0, 123_456_789.5, -5.0].iter().map(|b| rate(*b)).collect();
        assert_eq!(got, ["0 B/s", "1 B/s", "1023 B/s", "1 KB/s", "1 KB/s", "2 KB/s", "1024 KB/s", "1.0 MB/s", "1.5 MB/s", "5.0 MB/s", "117.7 MB/s", "-5 B/s"]);
    }

    // parity: D1-073, D1-074
    #[test]
    fn colour_and_fmt() {
        assert_eq!(colour(None, 0), Tone::Crit);
        assert_eq!((colour(Some(50.0), 4), colour(Some(50.0), 5), colour(Some(50.0), 29), colour(Some(50.0), 30)), (Tone::Accent, Tone::Warn, Tone::Warn, Tone::Crit));
        assert_eq!((colour(Some(99.0), 0), colour(Some(100.0), 0), colour(Some(499.0), 0), colour(Some(500.0), 0)), (Tone::Accent, Tone::Warn, Tone::Warn, Tone::Crit));
        assert_eq!(fmt(Some(99.5), true), "99");
        assert_eq!(fmt(Some(99.5), false), "100");
        assert_eq!(fmt(Some(100.0), true), "00");
        assert_eq!(fmt(Some(-1.0), true), "-1");
        assert_eq!(fmt(None, true), "\u{2014}");
    }

    // parity: D1-001, D1-002, D1-059, D1-108, D1-111
    #[test]
    fn the_state_file_is_written_atomically_and_only_when_it_changed_and_missing_files_are_empty_readings() {
        let dir = std::env::temp_dir().join(format!("sky-netq-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let env = |k: &str| match k {
            "XDG_RUNTIME_DIR" => Some(dir.display().to_string()),
            "HOME" => Some("/home/x".to_string()),
            _ => None,
        };
        let path = state_path(&env);
        assert_eq!((path.file_name().and_then(|n| n.to_str()), path.parent()), (Some("netq.json"), Some(dir.as_path())));
        assert_eq!(speed_path(&env), PathBuf::from("/home/x/.cache/netq-speed.json"));
        assert_eq!(state_path(&|_: &str| None), PathBuf::from("/tmp/netq.json"));
        assert!(write_state(&path, "{\"a\": 1}").expect("write"), "new file");
        assert!(!write_state(&path, "{\"a\": 1}").expect("write"), "same text: not written");
        assert!(write_state(&path, "{\"a\": 2}").expect("write"));
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "{\"a\": 2}");
        assert!(!dir.join("netq.json.tmp").exists(), "no tmp file left");
        let mut io = FsSources { proc_root: dir.join("nothing-here"), sys_root: dir.join("nothing-here"), speed: dir.join("none.json") };
        assert_eq!((io.route(), io.counters("wlan0"), io.speed_file(), io.wired_speed_file("enp1s0")), ((None, None), (0, 0), None, None));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_colours_come_from_the_theme() {
        let c = NetColors::from_theme("{\"light\": \"#1\", \"warning\": \"#2\", \"danger\": \"#3\", \"muted\": \"#4\", \"fan_dark\": \"#5\", \"font\": \"F\"}").expect("colours");
        assert_eq!([c.hex(Tone::Accent), c.hex(Tone::Warn), c.hex(Tone::Crit), c.hex(Tone::Dim)], ["#1", "#2", "#3", "#4"]);
        assert!(NetColors::from_theme("{}").is_err());
    }

    #[test]
    fn json_strings_are_ascii_like_pythons() {
        assert_eq!(json_string("a\"b\\c\né\u{1f600}"), "\"a\\\"b\\\\c\\n\\u00e9\\ud83d\\ude00\"");
    }

    #[test]
    fn speed_line_needs_all_three_keys() {
        assert_eq!(speed_line(Some("{\"down\": 93.456, \"up\": 11.04, \"when\": \"2026-11-03 21:14\"}")), "\nLast speed test (2026-11-03 21:14): \u{2193} 93.5 Mbit/s, \u{2191} 11.0 Mbit/s");
        assert_eq!(speed_line(Some("{bad")), "");
        assert_eq!(speed_line(Some("{\"down\": 1.0, \"when\": \"x\"}")), "");
        assert_eq!(speed_line(None), "");
    }
}
