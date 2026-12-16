//! Text and geometry shared by painting and hit testing.

use crate::data::netq::{Frame, Tone};
use crate::data::ping::Summary;
use crate::data::strings::Strings;
use crate::wayland::kit::scale::{BUTTON, GROUP, PAD};
use crate::wayland::kit::{R, inside};

/// The verdict: the one thing the menu is opened for.
pub use crate::wayland::kit::scale::TITLE_PT as VERDICT_PT;
/// The Internet and Router lines, the button's label.
pub use crate::wayland::kit::scale::BODY_PT;
/// The last speed test.
pub use crate::wayland::kit::scale::CAPTION_PT;
/// The mark before the verdict: its diameter and the space after it.
pub const DOT: f64 = 8.0;
pub const DOT_GAP: f64 = 8.0;
/// A button is its label and this much on either side.
const BUTTON_PAD: f64 = 16.0;
/// The boxes of the verdict, of a measured line and of the caption line.
const VERDICT_H: f64 = 20.0;
const LINE_H: f64 = 18.0;
const CAPTION_H: f64 = 14.0;
const LINES_Y: f64 = PAD + VERDICT_H + 4.0;

/// `rows`: the verdict (after its dot), Internet, Router, the last speed test.
#[derive(Clone, Debug, PartialEq)]
pub struct Scene { pub rows: [R; 4], pub button: R, pub lines: [String; 4], pub label: String, pub width: i32, pub height: i32, pub tone: Tone }

/// The colour of the verdict's dot: `Accent` is "fine" (success), `Warn` slow, `Crit` no network, `Dim` nothing known yet.
pub fn tone(frame: Option<&Frame>) -> Tone {
    match frame.map(|f| f.verdict.as_str()) {
        Some("Connection is fine") => Tone::Accent,
        Some("No network connection") => Tone::Crit,
        Some(text) if text.starts_with("Slow") => Tone::Warn,
        _ => Tone::Dim,
    }
}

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

/// The last speed test line is there only when there is something to say: no empty strip stays in its place.
pub fn build(lines: [String; 4], label: String, content: f64, button_text: f64, tone: Tone) -> Scene {
    let verdict_x = PAD + DOT + DOT_GAP;
    let speed_h = if lines[3].is_empty() { 0.0 } else { CAPTION_H + 4.0 };
    let rows = [
        (verdict_x, PAD, content - DOT - DOT_GAP, VERDICT_H),
        (PAD, LINES_Y, content, LINE_H),
        (PAD, LINES_Y + LINE_H, content, LINE_H),
        (PAD, LINES_Y + 2.0 * LINE_H + 4.0, content, if speed_h > 0.0 { CAPTION_H } else { 0.0 }),
    ];
    let button_y = LINES_Y + 2.0 * LINE_H + speed_h + GROUP;
    let button = (PAD, button_y, (button_text + 2.0 * BUTTON_PAD).ceil(), BUTTON);
    Scene { rows, button, lines, label, width: content.ceil() as i32 + 2 * PAD as i32, height: (button_y + BUTTON + PAD) as i32, tone }
}
