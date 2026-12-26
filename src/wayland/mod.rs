//! Wayland side of the panel.

pub mod app;
pub mod input;
pub mod layer;
pub mod output;
pub mod output_devices;
pub mod dock_dnd;
pub mod dock_host;
pub mod dock_ui;
pub mod dock_win;
#[cfg(test)] pub(crate) mod gallery;
pub mod plasma_window;
pub mod popup;
pub mod wifi_popup;
/// The widget kit of the own menus; the file lies with the first menu that used it (`wifi_popup/kit.rs`).
pub(crate) use wifi_popup::kit;
pub mod menu_keyboard;
pub(crate) mod drag;
pub(crate) mod scrollbar;
pub mod menu_view;
pub mod own_menu;
pub mod osd;
pub mod power_popup;
pub mod audio_popup;
pub mod session_popup;
pub mod ping_popup;
pub mod weather_popup;
pub mod calendar_popup;
pub mod time_popup;
pub mod language_popup;
pub mod protocols;
pub mod seat;
pub mod seat_tablet;
pub mod settings_live;
pub mod sources;
pub mod surfaces;
pub mod text_input;
pub mod tooltip;
