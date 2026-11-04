//! sky-panel: the Sky desktop's top panel in Rust (work/2026-11-04-panel-rust).
//!
//! Step 1.1: one layer surface per output with the exact values of the original panel, fractional scale + viewport by
//! formula, blur region, shadow, slide, cursor shape, and a plain background drawn from `theme.json`.

pub mod geometry;
pub mod render;
pub mod theme;
pub mod wayland;
