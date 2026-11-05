//! The colour field and the font field (SkyColorField.qml, SkyFontField.qml): a value with a "Default" reset. Both only report what the user
//! asked for; the page opens the matching dialog and makes the `set` call.

use super::dialogs::hex_of;
use super::geom::Rect;
use super::kit::{Align, Gui, T, with_alpha};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    None,
    /// the swatch / the family button was activated: open the chooser
    Open,
    /// the Default button: `picked` cleared (`reset()`)
    Reset,
}

/// Width of a font button: `gridUnit * 11` (SkyFontField.qml:14).
pub const FONT_BUTTON_W: f64 = 198.0;
/// Width of the colour text: `gridUnit * 5` (SkyColorField.qml:34).
pub const COLOUR_TEXT_W: f64 = 90.0;
pub const FIELD_H: f64 = 30.0;
const DEFAULT_W: f64 = 92.0;

impl Gui<'_> {
    /// `[swatch] [#rrggbb or Default] [Default button]` at `(x, y)`; every part keeps its place and size whatever the value is
    /// (SkyColorField.qml:9-10). `value` is `#rrggbb` or empty; `shown_default` is the swatch of an unset colour, drawn dimmed (:15, :29).
    pub fn colour_field(&mut self, id: &str, x: f64, y: f64, value: &str, shown_default: [u8; 3], enabled: bool) -> Act {
        let mut act = Act::None;
        let set = !value.is_empty();
        let sw = Rect::new(x, y, 48.0, FIELD_H);
        if self.button(&format!("{id}.swatch"), sw, None, "", enabled) {
            act = Act::Open;
        }
        let rgb = super::dialogs::parse_hex_input(value).unwrap_or(shown_default);
        let o = if !enabled { 0.4 } else if set { 1.0 } else { 0.45 };
        self.fill(sw.inset(5.0), 2.0, with_alpha([rgb[0], rgb[1], rgb[2], 255], o));
        let t = if set { T::NORMAL } else { T::NORMAL.dim(0.6) }.disabled(enabled);
        self.text_in(Rect::new(x + 48.0 + 8.0, y, COLOUR_TEXT_W, FIELD_H), if set { value } else { "Default" }, t, Align::Left);
        let db = Rect::new(x + 48.0 + 8.0 + COLOUR_TEXT_W + 8.0, y, DEFAULT_W, FIELD_H);
        if self.button(&format!("{id}.default"), db, Some("edit-undo"), "Default", enabled && set) {
            act = Act::Reset;
        }
        act
    }

    /// `[family button] [Default button]` (SkyFontField.qml): the button shows the family, or `Default`.
    pub fn font_field(&mut self, id: &str, x: f64, y: f64, family: &str, enabled: bool) -> Act {
        let mut act = Act::None;
        let label = if family.is_empty() { "Default" } else { family };
        if self.button(&format!("{id}.family"), Rect::new(x, y, FONT_BUTTON_W, FIELD_H), Some("preferences-desktop-font"), label, enabled) {
            act = Act::Open;
        }
        if self.button(&format!("{id}.default"), Rect::new(x + FONT_BUTTON_W + 8.0, y, DEFAULT_W, FIELD_H), Some("edit-undo"), "Default", enabled && !family.is_empty()) {
            act = Act::Reset;
        }
        act
    }
}

/// The swatch colour a dialog starts from (`color: value !== "" ? value : shownDefault`, SkyColorField.qml:29).
pub fn dialog_start(value: &str, shown_default: [u8; 3]) -> String {
    if value.is_empty() { hex_of(shown_default) } else { value.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dialog_starts_from_the_default_when_unset() {
        assert_eq!(dialog_start("", [0x80, 0x80, 0x80]), "#808080");
        assert_eq!(dialog_start("#0d8ecb", [0x80, 0x80, 0x80]), "#0d8ecb");
    }
}
