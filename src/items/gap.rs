//! The gap item (step 2.1a, inventory ITM-021, LAY-020, IND:518,609): a blank slot of `slotWidth / 1.4` logical px (plus the gap terms,
//! all in the layout). Nothing is drawn, the `MouseArea` is disabled (`enabled: kind !== "gap" && kind !== "workspace"`), so the layout
//! gives it no hit rectangle (`Slot.hit` is `None`) and it is never lit.

use super::Item;
use crate::render::frame::IRect;

pub struct GapItem {
    bounds: IRect,
}

impl GapItem {
    /// `bounds`: the device rectangle of the slot (reported only so that the scene's rectangle bookkeeping has one).
    pub fn new(bounds: IRect) -> GapItem {
        GapItem { bounds }
    }
}

impl Item for GapItem {
    fn kind(&self) -> &str {
        "gap"
    }

    fn bounds(&self) -> IRect {
        self.bounds
    }
}
