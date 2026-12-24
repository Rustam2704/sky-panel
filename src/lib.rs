//! sky-panel: the Sky desktop's top panel in Rust (work/2026-11-04-panel-rust).
//!
//! Step 1.1: one layer surface per output with the exact values of the original panel, fractional scale + viewport by
//! formula, blur region, shadow, slide, cursor shape, and a plain background drawn from `theme.json`.

pub mod actions;
pub mod atomic;
pub mod cli;
pub mod data;
pub mod dbus;
pub(crate) mod ending;
pub mod geometry;
pub mod instance;
pub mod items;
pub mod layout;
pub mod log;
pub mod notches;
pub mod notify;
pub mod render;
#[cfg(test)] pub(crate) mod scratch;
pub mod settings;
pub mod settingswin;
pub mod start;
#[cfg(feature = "telegram")] pub mod telegram;
pub mod theme;
pub mod tray;
pub mod wayland;
#[cfg(feature = "update")] pub mod update;
