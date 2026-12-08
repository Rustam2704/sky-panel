//! The pointer shapes the kit's widgets ask for ([`super::kit::Gui::set_cursor`]), named by what they mean and not by a window
//! system: `wl.rs` sends them as `wp_cursor_shape_v1` shapes, `x11.rs` as Xcursor theme cursors.

/// A pointer shape of a surface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Cursor {
    /// the arrow
    #[default]
    Default,
    /// the I-beam over text that can be edited or selected
    Text,
    /// the hand over a link
    Pointer,
}

impl Cursor {
    /// The cursor's names in an Xcursor theme, the CSS name first, then the names of the X core cursor font (`left_ptr`, `xterm`,
    /// `hand2`) that every theme and the core font itself have.
    pub fn xcursor_names(self) -> &'static [&'static str] {
        match self {
            Cursor::Default => &["default", "left_ptr"],
            Cursor::Text => &["text", "xterm"],
            Cursor::Pointer => &["pointer", "hand2"],
        }
    }

    /// The glyph of the shape in the X core cursor font (`cursorfont.h`: `XC_left_ptr` 68, `XC_xterm` 152, `XC_hand2` 60): the
    /// fallback of a server without the Xcursor theme files.
    pub fn core_glyph(self) -> u16 {
        match self {
            Cursor::Default => 68,
            Cursor::Text => 152,
            Cursor::Pointer => 60,
        }
    }
}
