//! Text and geometry shared by painting and hit testing.

use crate::data::netq::Frame;
use crate::data::ping::Summary;
use crate::data::strings::Strings;
use crate::wayland::kit::{R, inside};

pub const BASE_PT: f64 = 10.0;
pub const HEIGHT: i32 = 174;

#[derive(Clone, Debug, PartialEq)]
pub struct Scene { pub rows: [R; 4], pub button: R, pub lines: [String; 4], pub label: String, pub width: i32 }

impl Scene {
    pub fn hit(&self, pos: (f64, f64)) -> bool { inside(self.button, pos) }
}

fn info(strings: &Strings, label: &str, summary: Option<&Summary>) -> String {
    let Some(summary) = summary else { return format!("{label}: {}", strings.t("net.no_data")) };
    let number = |value: Option<crate::data::ping::Num>| value.map_or_else(|| "—".to_string(), |n| format!("{:.0}", n.f64()));
    strings.t("net.ping.info").replace("{0}", label).replace("{1}", &number(summary.now))
        .replace("{2}", &number(summary.median)).replace("{3}", &summary.loss.to_string())
}

fn router_label(strings: &Strings, gateway: Option<&str>) -> String {
    strings.t1("net.router", gateway.unwrap_or("")).trim().to_string()
}

pub fn stable_lines(strings: &Strings, gateway: Option<&str>) -> [String; 2] {
    let stable = |label: &str| strings.t("net.ping.info").replace("{0}", label).replace("{1}", "888")
        .replace("{2}", "888").replace("{3}", "100");
    [stable(strings.t("net.internet")), stable(&router_label(strings, gateway))]
}

pub fn lines(strings: &Strings, frame: Option<&Frame>) -> [String; 4] {
    let verdict = frame.map(|f| f.verdict.as_str()).filter(|s| !s.is_empty()).map_or_else(|| strings.t("net.no_data_yet").to_string(), |text| {
        match text {
            "No network connection" => strings.t("net.verdict.off").to_string(),
            "Measuring…" => strings.t("net.verdict.measuring").to_string(),
            "Slow: provider / internet" => strings.t("net.verdict.provider").to_string(),
            "Connection is fine" => strings.t("net.verdict.ok").to_string(),
            _ => text.strip_prefix("Slow: ").and_then(|middle| middle.strip_suffix(" / router"))
                .map_or_else(|| text.to_string(), |middle| strings.t1("net.verdict.router", middle)),
        }
    });
    let internet = info(strings, strings.t("net.internet"), frame.and_then(|f| f.internet.as_ref()));
    let router = info(strings, &router_label(strings, frame.and_then(|f| f.gateway.as_deref())), frame.and_then(|f| f.router.as_ref()));
    let speed = frame.and_then(|f| f.speed.as_deref()).and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        .and_then(|value| {
            let when = value.get("when")?;
            let down = value.get("down")?.as_f64()?;
            let up = value.get("up")?.as_f64()?;
            let when = when.as_str().map_or_else(|| when.to_string(), str::to_string);
            Some(strings.t("net.speed_last").replace("{0}", &when).replace("{1}", &format!("{down:.1}"))
                .replace("{2}", &format!("{up:.1}")))
        }).unwrap_or_default();
    [verdict, internet, router, speed]
}

pub fn build(lines: [String; 4], label: String, content: f64) -> Scene {
    let rows = std::array::from_fn(|i| (16.0, 16.0 + i as f64 * 26.0, content, 14.0));
    let button = (16.0, 120.0, content, 38.0);
    Scene { rows, button, lines, label, width: content.ceil() as i32 + 32 }
}
