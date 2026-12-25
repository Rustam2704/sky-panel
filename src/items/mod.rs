//! The panel's items as the render loop sees them (step 1.4): one object per laid-out slot, with a clear seam:
//!
//! * `paint_static` draws what only changes when the item's content changes (the digits of the workspace strip, later the
//!   pictures of Stage 2). It runs when the scene is built and is kept in the scene's static layer.
//! * `paint_dynamic` draws what changes by itself in time (the fire and the spinners of the strip, the colon of the clock) on top
//!   of the static layer, limited to a clip rectangle.
//! * `on_second` / `on_fire_tick` are the only two time inputs (the wall-second tick and the 60 ms fire tick); each answers with
//!   the device rectangle that changed, or `None`. That rectangle is the damage of the commit.
//!
//! Stage 2 items (apple, wifi, battery, ...) are [`Placeholder`]s until their own steps land: they occupy their slot (the layout
//! stays right, the natural picture sizes of the 0.5 oracle are used) and draw nothing. A real item replaces its placeholder in
//! [`scene::Scene::build`] and keeps the same trait.

pub mod apple;
pub mod art;
pub mod audio;
pub mod battery;
pub mod clock;
pub mod command;
pub mod cpu;
pub mod date;
pub mod dock;
pub mod dock_click;
pub mod dock_drag;
pub mod dock_list;
pub mod gap;
pub mod gpu;
pub mod launcher;
pub mod layout;
pub mod memory;
pub mod ping;
pub mod power;
pub mod scene;
pub mod strip;
pub mod sysicons;
pub mod telegram;
pub mod tray;
pub mod weather;
pub mod wifi;

use tiny_skia::Pixmap;

use crate::layout::Picture;
use crate::render::frame::IRect;
use crate::render::text::TextEngine;

pub mod live;

pub use live::{Feed, Live};
pub use scene::{FireAssets, Scene, SceneInputs};

/// What a static paint may use.
pub struct StaticCx<'a> {
    /// The static layer (device px, premultiplied RGBA), already filled with the background.
    pub layer: &'a mut Pixmap,
    pub dpr: f64,
    pub text: Option<&'a mut TextEngine>,
}

/// One item of the scene.
pub trait Item {
    fn kind(&self) -> &str;

    /// Device rectangle the item may paint into (static and dynamic), clipped to the picture.
    fn bounds(&self) -> IRect;

    /// Draw the unchanging part into the static layer. Bounds of different items must not overlap (a later change of one item
    /// repaints only its own bounds).
    fn paint_static(&mut self, _cx: &mut StaticCx<'_>) {}

    /// Named device rectangles worth reporting (the bench checks every damage rectangle against them): `clock`, `cells`, `fire`.
    fn rects(&self) -> Vec<(&'static str, IRect)> {
        Vec::new()
    }

    /// How many times `paint_static` ran (the counter that proves a tick does not re-rasterise anything).
    fn static_paints(&self) -> u32 {
        0
    }

    /// Draw the time-dependent part into `canvas`, limited to `clip`.
    fn paint_dynamic(&mut self, _canvas: &mut Pixmap, _clip: IRect) {}

    /// Step 3.5: the connector name of the output this panel is on (`None` while the compositor has not said it). The workspace strip
    /// looks up its own desktop by it.
    fn set_output(&mut self, _name: Option<&str>) -> Option<IRect> {
        None
    }

    /// Step 3.5: the static layer needs part of this item drawn again (the digits of the strip whose look changed): clear and draw
    /// them in `cx.layer`; answers with the device rectangle that changed.
    fn repaint_static(&mut self, _cx: &mut StaticCx<'_>) -> Option<IRect> {
        None
    }

    /// Step 3.5: the light of ONE sub-area of the item (a cell of the strip, `HoverHandler` per cell); the rectangle that looks different now.
    fn set_lit_cell(&mut self, _cell: usize, _lit: bool) -> Option<IRect> {
        None
    }

    /// Step 3.5: the cells of the workspace strip in panel-window logical px (none for every other item).
    fn cells(&self) -> Option<&[crate::layout::Rect]> {
        None
    }

    /// The item's light changed (step 1.5): lit = the pointer is over it or its popup is open (opacity 1.0), else 0.62 (LAY-012). Answers
    /// with the device rectangle that looks different now. Placeholders draw nothing, so nothing changes for them.
    fn set_lit(&mut self, _lit: bool) -> Option<IRect> {
        None
    }

    /// The pointer came over the item or left it (`Effect::Hover`; unlike the light, an open popup of the item does not count): for an
    /// item with a look of its own under the pointer. Answers with the device rectangle that looks different now.
    fn set_hover(&mut self, _hover: bool) -> Option<IRect> {
        None
    }

    /// The item shows the wall clock and wants the second tick.
    fn wants_clock(&self) -> bool {
        false
    }

    /// A wall second passed (`unix_secs` is the displayed time: the fixed test time or the real one). Returns the changed device
    /// rectangle.
    fn on_second(&mut self, _unix_secs: f64) -> Option<IRect> {
        None
    }

    /// The item has an animation that needs the 60 ms fire clock right now.
    fn fire_running(&self) -> bool {
        false
    }

    /// One 60 ms step of the fire clock.
    fn on_fire_tick(&mut self) -> Option<IRect> {
        None
    }

    /// A fact from a data source (`live::Feed`): the item takes what concerns it and answers with the device rectangle that looks
    /// different now. `now_ms` is the displayed wall clock in milliseconds.
    fn feed(&mut self, _feed: &Feed, _now_ms: i64) -> Option<IRect> {
        None
    }

    /// How often the item wants [`Item::on_tick`] right now (ms, aligned to the wall clock like genmond's `Panel.tick`); `None` = never.
    fn tick_period_ms(&self) -> Option<u32> {
        None
    }

    /// One tick of the item's own timer (`now_ms` = displayed wall clock).
    fn on_tick(&mut self, _now_ms: i64) -> Option<IRect> {
        None
    }

    /// The item's `<tool>` text for the tooltip (step 2.5a, `toolTipMainText: tag("tool")`); `None` or empty = no tooltip. `now` is the
    /// displayed wall clock (epoch seconds).
    fn tooltip(&self, _now: f64) -> Option<String> {
        None
    }

    /// The item's natural picture changed since the layout was made: the scene is laid out again.
    fn needs_relayout(&self) -> bool {
        false
    }

    /// The fire verdict of step 1.7 for this panel (`fireVisible`).
    fn set_fire_visible(&mut self, _visible: bool) {}

    /// New fire index / directory (`readFireIndex`); the item loads what it needs and answers with the device rectangle that
    /// looks different now (what the old sprites covered and the new ones cover).
    fn set_fire(&mut self, _assets: &FireAssets, _dpr: f64) -> Option<IRect> {
        None
    }
}

/// An item whose step has not landed: its slot is laid out, nothing is drawn.
pub struct Placeholder {
    kind: String,
    bounds: IRect,
}

impl Placeholder {
    pub fn new(kind: &str, bounds: IRect) -> Placeholder {
        Placeholder { kind: kind.to_string(), bounds }
    }
}

impl Item for Placeholder {
    fn kind(&self) -> &str {
        &self.kind
    }

    fn bounds(&self) -> IRect {
        self.bounds
    }
}

/// Natural picture of an indicator, reference px, as the 0.5 oracle measured it on the owner's panel (`sourceSize` of the
/// Image: `oracle/geom-owner`). Stage 2 replaces each with the size of the picture its item really draws. Without a size the
/// slot would collapse to its gap and every later slot would sit in the wrong place.
pub fn placeholder_picture(kind: &str) -> Option<Picture> {
    let (w, h, svg) = match kind {
        "telegram" => (45.0, 37.0, false),
        "cpu" => (36.0, 44.0, true),
        "memory" => (38.0, 44.0, true),
        "gpu" => (40.0, 40.0, false),
        "wifi" => (52.0, 30.0, true),
        "ping" => (47.0, 44.0, true),
        "weather" => (92.0, 56.0, false),
        "battery" => (86.0, 44.0, true),
        "audio" => (86.0, 38.0, true),
        "layout" => (67.0, 44.0, true),
        "date" => (235.0, 44.0, true),
        "clock" => (121.0, 44.0, true),
        _ => return None,
    };
    Some(Picture { w, h, svg })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_art_kind_of_the_owner_panel_has_a_natural_size() {
        for k in ["telegram", "cpu", "memory", "gpu", "wifi", "ping", "weather", "battery", "audio", "layout", "date", "clock"] {
            assert!(placeholder_picture(k).is_some(), "{k}");
        }
        assert!(placeholder_picture("apple").is_none());
        assert!(placeholder_picture("workspace").is_none());
    }

    #[test]
    fn a_placeholder_draws_nothing_and_asks_for_nothing() {
        let mut p = Placeholder::new("wifi", IRect::new(1, 2, 3, 4));
        assert_eq!((p.kind(), p.bounds()), ("wifi", IRect::new(1, 2, 3, 4)));
        assert!(!p.wants_clock() && !p.fire_running());
        assert_eq!(p.on_second(1.0), None);
        assert_eq!(p.on_fire_tick(), None);
    }
}
