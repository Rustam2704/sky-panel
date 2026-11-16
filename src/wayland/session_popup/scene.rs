//! One measured layout supplies both painting and hit testing.

use crate::data::session_menu::Action;
use crate::data::strings::Strings;
use crate::wayland::kit::{R, inside};

pub const BASE_PT: f64 = 10.0;
pub const HEIGHT: i32 = 252;

#[derive(Clone, Debug, PartialEq)]
pub struct Item { pub rect: R, pub icon: R, pub label: R, pub action: Action, pub text: String }

#[derive(Clone, Debug, PartialEq)]
pub struct Scene { pub items: Vec<Item>, pub width: i32 }

impl Scene {
    pub fn hit(&self, pos: (f64, f64)) -> Option<Action> {
        self.items.iter().find(|item| inside(item.rect, pos)).map(|item| item.action)
    }
}

pub fn build(strings: &Strings, label_width: f64) -> Scene {
    let button_width = (70.0 + label_width).ceil();
    let items = Action::ALL.into_iter().enumerate().map(|(i, action)| {
        let y = 16.0 + i as f64 * 58.0;
        Item {
            rect: (16.0, y, button_width, 46.0),
            icon: (29.0, y + 7.0, 32.0, 32.0),
            label: (73.0, y, label_width, 46.0),
            action,
            text: strings.t(&format!("menu.session.{}", action.name())).to_string(),
        }
    }).collect();
    Scene { items, width: button_width as i32 + 32 }
}
