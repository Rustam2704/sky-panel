//! One measured layout supplies both painting and hit testing.

use crate::data::session_menu::Action;
use crate::data::strings::Strings;
use crate::wayland::kit::scale::{GAP, ICON, PAD, ROW};
use crate::wayland::kit::{R, inside, row_plate};

/// The names of the actions.
pub use crate::wayland::kit::scale::TITLE_PT as ROW_PT;
/// Between a row's icon and its name.
const ROW_PAD: f64 = 12.0;
/// The narrowest the text column is drawn, so a short name does not leave a cramped menu.
const MIN_CONTENT: f64 = 120.0;
pub const HEIGHT: i32 = (2.0 * PAD + 4.0 * ROW + 3.0 * GAP) as i32;

#[derive(Clone, Debug, PartialEq)]
pub struct Item { pub rect: R, pub icon: R, pub label: R, pub action: Action, pub text: String }

#[derive(Clone, Debug, PartialEq)]
pub struct Scene { pub items: Vec<Item>, pub width: i32 }

impl Scene {
    pub fn hit(&self, pos: (f64, f64)) -> Option<Action> {
        self.items.iter().find(|item| inside(item.rect, pos)).map(|item| item.action)
    }
}

/// `label_width`: the widest name. The icons and names start at `PAD`, the plate of a row reaches `INSET` out of that column.
pub fn build(strings: &Strings, label_width: f64) -> Scene {
    let content = (ICON + ROW_PAD + label_width).ceil().max(MIN_CONTENT);
    let width = content + 2.0 * PAD;
    let items = Action::ALL.into_iter().enumerate().map(|(i, action)| {
        let y = PAD + i as f64 * (ROW + GAP);
        let label_x = PAD + ICON + ROW_PAD;
        Item {
            rect: row_plate(width, y, ROW),
            icon: (PAD, y + (ROW - ICON) / 2.0, ICON, ICON),
            label: (label_x, y, PAD + content - label_x, ROW),
            action,
            text: strings.t(&format!("menu.session.{}", action.name())).to_string(),
        }
    }).collect();
    Scene { items, width: width as i32 }
}
