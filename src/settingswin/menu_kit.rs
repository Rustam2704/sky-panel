//! The `.sky-menu` widgets of the date-and-time window (`timemenu.py` `DateTimeSettings`, the own menus' look): the button with an
//! 8 px radius on the surface colour and a light edge on hover or focus, and the own menus' switch. The click logic is the kit's
//! (`Gui::clickable`), the switch's paint the own menus' (`wayland::wifi_popup::kit::switch`); the entry is `Gui::sky_entry` (fields.rs).

use super::geom::Rect;
use super::kit::{Align, Gui, T};

impl Gui<'_> {
    /// A `.sky-menu` button: the label centred, the same when disabled (only the click is off, as measured in the old window).
    pub fn sky_button(&mut self, id: &str, r: Rect, label: &str, enabled: bool) -> bool {
        let id = self.id(id);
        let (clicked, hit) = self.clickable(id, r, enabled);
        if self.paint {
            let edge = if hit || self.focused(id) { self.pal.light } else { self.pal.border };
            self.fill(r, 8.0, self.pal.raised);
            self.stroke(r, 8.0, edge, 1.0);
            self.text_in(r, label, T::NORMAL, Align::Centre);
        }
        clicked
    }

    /// A `.sky-menu` switch in the clickable area `r`: 48 x 24 at the right end of `r`, centred vertically. `Some(new value)` when
    /// toggled. Drawn in the window's coordinates: not to be called inside `clipped`.
    pub fn sky_switch(&mut self, id: &str, r: Rect, on: bool, enabled: bool) -> Option<bool> {
        let id = self.id(id);
        let (toggled, _) = self.clickable(id, r, enabled);
        if self.paint {
            let s = Rect::new(r.right() - 49.0, r.y + ((r.h - 24.0) / 2.0).trunc(), 48.0, 24.0);
            crate::wayland::wifi_popup::kit::switch(self.ui, self.pm, (s.x, s.y, s.w, s.h), on, enabled, self.dpr);
            if self.focused(id) {
                self.stroke(s.inset(-1.0), 13.0, self.pal.light, 1.0);
            }
        }
        toggled.then_some(!on)
    }
}
