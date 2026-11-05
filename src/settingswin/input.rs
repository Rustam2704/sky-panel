//! The events the widget kit consumes. The Wayland side (`shell.rs`) translates pointer, touch and `wl_keyboard` (xkbcommon through
//! smithay-client-toolkit) into these; tests feed them directly.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Backspace,
    Delete,
    Enter,
    Escape,
    Tab,
    ShiftTab,
    Space,
    /// a letter key pressed with Ctrl (Ctrl+A): lower case
    Char(char),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Ev {
    /// pointer (or the first touch point) moved, logical px
    Move(f64, f64),
    Down(f64, f64),
    Up(f64, f64),
    /// wheel steps, positive = content moves up (scroll down)
    Wheel(f64),
    /// the pointer left the window (or the touch was cancelled)
    Leave,
    Key(Key, Mods),
    /// typed text (after xkb composition)
    Text(String),
}
