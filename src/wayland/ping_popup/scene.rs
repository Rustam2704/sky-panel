//! Text and geometry shared by painting and hit testing.

use crate::data::netq::{Frame, Tone};
use crate::data::ping::Summary;
use crate::data::strings::Strings;
use crate::wayland::kit::scale::{BUTTON, GAP, GROUP, PAD};
use crate::wayland::kit::{R, inside};

/// The verdict: the one thing the menu is opened for.
pub use crate::wayland::kit::scale::VALUE_PT as VERDICT_PT;
/// The table's labels and numbers.
pub use crate::wayland::kit::scale::BODY_PT;
/// The column headers and the last speed test.
pub use crate::wayland::kit::scale::CAPTION_PT;
/// The mark before the verdict: its diameter and the space after it.
pub const DOT: f64 = 8.0;
pub const DOT_GAP: f64 = 8.0;
/// Between two columns of the table.
pub const COLUMN_GAP: f64 = 16.0;
/// The boxes of the verdict, of the column headers, of a table row and of the caption line.
const VERDICT_H: f64 = 24.0;
const HEADER_H: f64 = 14.0;
const ROW_H: f64 = 20.0;
const CAPTION_H: f64 = 14.0;

/// What a measured row says: the three numbers of its columns, or one note (`no data`) in their place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Values { Cells([String; 3]), Note(String) }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row { pub label: String, pub values: Values }

/// The Internet and Router lines as a table: `headers` are the words of the columns, taken out of the translated line
/// (`{0}: {1} ms now · {2} ms median · {3}% loss`: what is left of each part without its number); `None` when the translation
/// does not split in three, and then every cell is its whole part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table { pub headers: Option<[String; 3]>, pub rows: [Row; 2] }

/// `verdict`: the text after its dot. `columns`: the widths of the label column and of the three number columns.
#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub verdict: String, pub verdict_rect: R,
    pub table: Table, pub label_rect: [R; 2], pub header_y: f64, pub columns: [f64; 4],
    pub speed: String, pub speed_rect: R,
    pub button: R, pub label: String, pub width: i32, pub height: i32, pub tone: Tone,
}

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
    /// The right edge of column `i` (0 = now, 1 = median, 2 = loss) and its width: the columns hug the right edge of the content.
    pub fn column(&self, i: usize) -> (f64, f64) {
        let right = f64::from(self.width) - PAD;
        let behind: f64 = self.columns[1 + i + 1..].iter().map(|w| w + COLUMN_GAP).sum();
        (right - behind, self.columns[1 + i])
    }
}

/// The numbers of a summary: now, median, loss.
fn cells(summary: &Summary) -> [String; 3] {
    let number = |value: Option<crate::data::ping::Num>| value.map_or_else(|| "—".to_string(), |n| format!("{:.0}", n.f64()));
    [number(summary.now), number(summary.median), summary.loss.to_string()]
}

/// The parts of the translated line after its name, each as it is written around its number.
fn parts(strings: &Strings) -> Option<[String; 3]> {
    let template = strings.t("net.ping.info").replace("{0}", "");
    let template = template.trim_start_matches([':', ' ']);
    let mut it = template.split(" · ");
    let found = [it.next()?, it.next()?, it.next()?];
    it.next().is_none().then(|| found.map(str::to_string))
}

/// The word of a column: its part without the number.
fn header_of(part: &str, n: usize) -> String {
    part.replace(&format!("{{{n}}}"), " ").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn row(strings: &Strings, label: String, summary: Option<&Summary>, split: bool) -> Row {
    let Some(summary) = summary else { return Row { label, values: Values::Note(strings.t("net.no_data").to_string()) } };
    let numbers = cells(summary);
    let values = if split { numbers } else {
        // a translation that does not split in three: the whole line is one cell
        let full = strings.t("net.ping.info").replace("{0}", &label).replace("{1}", &numbers[0]).replace("{2}", &numbers[1]).replace("{3}", &numbers[2]);
        [full, String::new(), String::new()]
    };
    Row { label, values: Values::Cells(values) }
}

fn router_label(strings: &Strings, gateway: Option<&str>) -> String {
    strings.t1("net.router", gateway.unwrap_or("")).trim().to_string()
}

/// The table: both rows and, when the translation allows, the headers.
pub fn table(strings: &Strings, frame: Option<&Frame>) -> Table {
    let headers = parts(strings).map(|p| [header_of(&p[0], 1), header_of(&p[1], 2), header_of(&p[2], 3)]);
    let split = headers.is_some();
    Table {
        headers,
        rows: [
            row(strings, strings.t("net.internet").to_string(), frame.and_then(|f| f.internet.as_ref()), split),
            row(strings, router_label(strings, frame.and_then(|f| f.gateway.as_deref())), frame.and_then(|f| f.router.as_ref()), split),
        ],
    }
}

/// The widest texts the table can show (888 ms, 100 % lost), for a width that does not change with the readings.
pub fn stable_table(strings: &Strings, gateway: Option<&str>) -> Table {
    let widest = Summary { now: Some(crate::data::ping::Num::Float(888.0)), median: Some(crate::data::ping::Num::Float(888.0)), loss: 100, lost: 0, fresh: true, window: 10 };
    let split = parts(strings).is_some();
    Table {
        headers: parts(strings).map(|p| [header_of(&p[0], 1), header_of(&p[1], 2), header_of(&p[2], 3)]),
        rows: [row(strings, strings.t("net.internet").to_string(), Some(&widest), split), row(strings, router_label(strings, gateway), Some(&widest), split)],
    }
}

/// The verdict's text and the last speed test's line (empty when there is none).
pub fn lines(strings: &Strings, frame: Option<&Frame>) -> [String; 2] {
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
    let speed = frame.and_then(|f| f.speed.as_deref()).and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        .and_then(|value| {
            let when = value.get("when")?;
            let down = value.get("down")?.as_f64()?;
            let up = value.get("up")?.as_f64()?;
            let when = when.as_str().map_or_else(|| when.to_string(), str::to_string);
            Some(strings.t("net.speed_last").replace("{0}", &when).replace("{1}", &format!("{down:.1}"))
                .replace("{2}", &format!("{up:.1}")))
        }).unwrap_or_default();
    [verdict, speed]
}

/// `columns`: the widths of the label column and of the three number columns; `content` the width between the paddings;
/// `button` the button's width. The last speed test line's place is always there.
#[allow(clippy::too_many_arguments)]
pub fn build(lines: &[String; 2], table: Table, label: String, columns: [f64; 4], content: f64, button: f64, tone: Tone) -> Scene {
    let [verdict, speed] = lines.clone();
    let header_h = if table.headers.is_some() { HEADER_H + GAP } else { 0.0 };
    let header_y = PAD + VERDICT_H + GROUP;
    let rows_y = header_y + header_h;
    let label_rect = [(PAD, rows_y, columns[0], ROW_H), (PAD, rows_y + ROW_H, columns[0], ROW_H)];
    let rows_end = rows_y + 2.0 * ROW_H;
    // the line of the last speed test is reserved even when empty: the menu's height does not jump with the first result
    let (speed_y, speed_h) = (rows_end + GAP, CAPTION_H);
    let button_y = speed_y + speed_h + GROUP;
    Scene {
        verdict, verdict_rect: (PAD + DOT + DOT_GAP, PAD, content - DOT - DOT_GAP, VERDICT_H),
        table, label_rect, header_y, columns,
        speed, speed_rect: (PAD, speed_y, content, speed_h),
        button: (PAD, button_y, button, BUTTON), label, width: content.ceil() as i32 + 2 * PAD as i32,
        height: (button_y + BUTTON + PAD) as i32, tone,
    }
}
