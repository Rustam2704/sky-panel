//! Who has the keyboard while an own menu of the panel is open, and who gets it back.
//!
//! The panel takes the keyboard only for its own menus (a network key is typed in one, arrows and Escape work in all): KWin makes the
//! panel the active window when its keyboard interactivity stops being none. Taking the interactivity back does not make another window
//! active, so the panel gives the keyboard to the window the user worked in last (`Model::last_used`); without that no key reached
//! any window until a click on one. The same when KWin hands the keyboard to the panel by itself: the panel is still its active window
//! when the screen was locked (or Alt+Tab begun and cancelled) over an open menu.
use smithay_client_toolkit::dispatch2::Dispatch2;
use wayland_client::protocol::{wl_callback, wl_surface::WlSurface};
use wayland_client::{Connection, Proxy, QueueHandle};

use super::app::App;
use super::layer::Panel;

/// `zwlr_layer_surface_v1.keyboard_interactivity`: on demand while a menu is open, none otherwise.
pub fn interactivity(open: bool) -> u32 {
    if open { 2 } else { crate::geometry::KEYBOARD_INTERACTIVITY }
}

/// The panel that asked for the keyboard and was not told since that it lost it.
#[derive(Debug, Default)]
pub struct MenuKeyboard {
    panel: Option<u32>,
    /// The `wl_display.sync` sent behind the last request: the compositor has not read that request before it answers, so a keyboard
    /// leave that comes earlier speaks of the time before it (a menu closed and the next one opened at once).
    asked: Option<u32>,
    serial: u32,
}

/// What a keyboard leave means for the open menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leave {
    /// it is about another panel, or older than the menu: the menu stays
    NotOurs,
    /// the user turned to another window: the menu closes, and the keyboard is where the user put it
    Lost,
}

impl MenuKeyboard {
    fn take(&mut self, panel: u32) -> u32 {
        self.serial = self.serial.wrapping_add(1);
        (self.panel, self.asked) = (Some(panel), Some(self.serial));
        self.serial
    }
    fn answered(&mut self, serial: u32) {
        if self.asked == Some(serial) { self.asked = None; }
    }
    /// The keyboard came to panel `to`. Asked for by nobody, it is the panel's to give back. An enter that comes before the answer to
    /// the last request is that request's, however soon its menu was closed.
    fn came(&mut self, to: u32) {
        if self.asked.is_none() { self.panel = Some(to); }
    }
    /// `from`: the panel whose surface was left; none when the keyboard itself is gone.
    fn left(&mut self, from: Option<u32>) -> Leave {
        if from.is_some() && (self.asked.is_some() || (self.panel.is_some() && self.panel != from)) { return Leave::NotOurs; }
        (self.panel, self.asked) = (None, None);
        Leave::Lost
    }
}

/// The answer to the `wl_display.sync` number `.0`.
pub struct Asked(u32);

impl Dispatch2<wl_callback::WlCallback, App> for Asked {
    fn event(&self, app: &mut App, _: &wl_callback::WlCallback, event: wl_callback::Event, _: &Connection, _: &QueueHandle<App>) {
        if let wl_callback::Event::Done { .. } = event { app.menu_keyboard.answered(self.0); }
    }
}

impl App {
    /// The keyboard goes to panel `at`: a menu opens on it.
    pub(crate) fn take_keyboard(&mut self, at: usize) {
        let Some(panel) = self.panels.get(at) else { return };
        let id = panel.id;
        set(panel, true);
        // an activation asked for before this menu says nothing about what follows it
        if let Some(c) = &self.windows { c.take_activation_asked(); }
        let serial = self.menu_keyboard.take(id);
        if let Some(display) = panel.surface().backend().upgrade().map(|b| Connection::from_backend(b).display()) {
            display.sync(&self.qh, Asked(serial));
        }
    }

    /// The menu of panel `id` is closed: the panel wants no more keys. The keyboard itself goes back in [`App::return_keyboard`].
    pub(crate) fn drop_keyboard(&mut self, id: u32) {
        if let Some(panel) = self.panels.iter().find(|p| p.id == id) { set(panel, false); }
    }

    /// Called at the end of every turn of the event loop. With no menu open any more the window the user worked in last gets the
    /// keyboard. While a button is held on the panel nothing is decided: the click may open the next menu or activate a window itself.
    pub(crate) fn return_keyboard(&mut self) {
        let Some(id) = self.menu_keyboard.panel else { return };
        if self.wifi_popup.is_open() || self.own_menus.is_open() || self.popup_grabbed() || self.panels.iter().any(Panel::pressed) { return; }
        self.menu_keyboard.panel = None;
        let Some(client) = &self.windows else { return };
        if client.take_activation_asked() { return; }
        let screens = super::plasma_window::WindowsHost::screens(self);
        let to = client.model.last_used(&screens).map(str::to_string);
        if let Some(uuid) = &to { client.activate(uuid); }
        crate::log::info("keyboard-returned", &[("panel", &id.to_string()), ("window", to.as_deref().unwrap_or("none"))]);
    }

    /// The keyboard came to `surface`: with no menu open it goes on to the window used last ([`App::return_keyboard`]).
    pub(crate) fn menu_keyboard_came(&mut self, surface: &WlSurface) {
        if let Some(panel) = self.panels.iter().find(|p| p.surface() == surface) { self.menu_keyboard.came(panel.id); }
    }

    /// The keyboard left `surface` (none: the keyboard is gone): the open menu closes when it was the menu's.
    pub(crate) fn menu_keyboard_left(&mut self, surface: Option<&WlSurface>) {
        let from = surface.map(|s| self.panels.iter().find(|p| p.surface() == s).map_or(u32::MAX, |p| p.id));
        if self.menu_keyboard.left(from) == Leave::NotOurs { return; }
        self.close_wifi();
        self.close_own_menu();
    }
}

fn set(panel: &Panel, open: bool) {
    panel.layer().set_keyboard_interactivity(interactivity(open));
    panel.surface().commit();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_wants_keys_only_while_a_menu_is_open() {
        assert_eq!((interactivity(true), interactivity(false)), (2, 0));
    }

    #[test]
    fn only_the_menus_own_panel_losing_the_keyboard_closes_it() {
        let mut k = MenuKeyboard::default();
        let first = k.take(1);
        k.answered(first);
        // the menu moved from panel 1 to panel 2: the leave of panel 1 is not the end of it, before the answer or after
        let second = k.take(2);
        assert_eq!(k.left(Some(1)), Leave::NotOurs);
        k.answered(second);
        assert_eq!(k.left(Some(1)), Leave::NotOurs);
        assert_eq!(k.left(Some(2)), Leave::Lost);
        assert_eq!(k.panel, None, "the user gave the keyboard to a window: nothing to return");
    }

    #[test]
    fn a_keyboard_nobody_asked_for_is_the_panels_to_give_back() {
        let mut k = MenuKeyboard::default();
        let serial = k.take(1);
        k.answered(serial);
        // the screen is locked over the open menu: the menu closes, and KWin still has the panel as its active window
        assert_eq!(k.left(Some(1)), Leave::Lost);
        assert_eq!(k.panel, None);
        k.came(1);
        assert_eq!(k.panel, Some(1), "unlocked: the keyboard goes on to a window");
        // a menu closed before the compositor read its request: the enter that follows is that request's, the keyboard is given back already
        k.take(2);
        k.panel = None;
        k.came(2);
        assert_eq!(k.panel, None);
    }

    #[test]
    fn a_leave_older_than_the_menu_does_not_close_it() {
        let mut k = MenuKeyboard::default();
        let old = k.take(1);
        let new = k.take(1);
        k.answered(old);
        assert_eq!(k.left(Some(1)), Leave::NotOurs, "the answer to the older request says nothing about the newer");
        k.answered(new);
        assert_eq!(k.left(Some(1)), Leave::Lost);
        // a keyboard that was unplugged is no question of order
        k.take(1);
        assert_eq!(k.left(None), Leave::Lost);
    }
}
