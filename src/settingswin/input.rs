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
    /// the function key F`n` (1..=24); only clients of `wl::run_app` whose `App::wants` takes it get it (`wl::run` never gave F keys)
    F(u8),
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
    /// a pointer button other than the left one pressed (`button` = the evdev code: `BTN_RIGHT` 0x111, `BTN_MIDDLE` 0x112, ...),
    /// logical px of its surface; the left button stays `Down`. Not preceded by a `Move` (the pointer is where the last `Move` put it)
    Press { button: u32, x: f64, y: f64 },
    /// the release of a button other than the left one (the left button stays `Up`)
    Release { button: u32, x: f64, y: f64 },
    /// one pointer frame of scrolling in GDK 3's units: `smooth` (touchpad, continuous source) = the axis px / 10 (GDK's
    /// `delta / 10`); else wheel steps (`value120` / 120, else the discrete count). Positive `dy` = down, positive `dx` = right.
    /// `stop` = the finger left the touchpad on that axis (`wl_pointer.axis_stop`, GDK's `is_stop`; the deltas may be 0 then).
    /// A vertical wheel step still comes as `Wheel` too, before it
    Scroll { dx: f64, dy: f64, smooth: bool, stop: bool },
    /// the surface got the keyboard focus (`wl_keyboard.enter`)
    FocusIn,
}
