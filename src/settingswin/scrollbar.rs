//! The scrollbar of the window kit (written by task K3): a vertical bar at the right edge of a scrolled region, as GTK 3's
//! `GtkScrollbar` inside a `GtkScrolledWindow`. Dragging the thumb scrolls; a press on the track puts the thumb's centre under the
//! pointer and drags on from there (GTK 3's `gtk-primary-button-warps-slider`, true by default [from memory]); the wheel over the
//! region scrolls by `page ^ (2/3)` px per step (GTK 3's wheel delta of a scrolled window [from memory]).
//!
//! Input and paint are two calls, because a scrolled region's widgets sit between them: [`Gui::scrollbar_input`] goes BEFORE the
//! region's widgets (a press on the bar is consumed and does not reach them), [`Gui::paint_scrollbar`] AFTER them (the bar is on top).
//! The offset is the caller's; the kit keeps only the drag (the pressed widget `GuiState::active` and the grab point).
//! Not translated: the fading of GTK's overlay indicator (it needs an idle timer) and the arrows / page steps of a classic bar.

use super::geom::Rect;
use super::input::Ev;
use super::kit::{Gui, Id, Pal, Rgba, with_alpha};

/// How a scrollbar is painted and where it sits.
#[derive(Clone, Copy, Debug)]
pub struct ScrollLook {
    /// the width of the track; the thumb fills it, its ends are round
    pub width: f64,
    /// the gap between the track and the region's right, top and bottom edges (the press area grows by it)
    pub margin: f64,
    /// the shortest thumb
    pub min_thumb: f64,
    pub thumb: Rgba,
    /// the thumb under the pointer or being dragged
    pub thumb_hot: Rgba,
    /// the track behind the thumb; `None` = no track (an overlay indicator, as GTK's)
    pub track: Option<Rgba>,
}

impl ScrollLook {
    /// The Sky look: a 6 px round thumb of the text colour at 0.35, the light colour while hovered or dragged, no track.
    /// (A first look, not taken from a picture: the light-year dialog sets its own from the pictures.)
    pub fn sky(pal: &Pal) -> ScrollLook {
        ScrollLook { width: 6.0, margin: 2.0, min_thumb: 20.0, thumb: with_alpha(pal.fg, 0.35), thumb_hot: with_alpha(pal.light, 0.8), track: None }
    }

    /// The track of a bar at the right edge of `region`.
    pub fn track(&self, region: Rect) -> Rect {
        Rect::new(region.right() - self.margin - self.width, region.y + self.margin, self.width, (region.h - 2.0 * self.margin).max(0.0))
    }
}

/// The largest offset of `content` px shown in `view` px.
pub fn max_offset(content: f64, view: f64) -> f64 {
    (content - view).max(0.0)
}

/// Px scrolled by one wheel step over a region `view` px tall (GTK 3: `pow(page_size, 2/3)`).
pub fn wheel_step(view: f64) -> f64 {
    view.max(0.0).powf(2.0 / 3.0)
}

fn thumb_h(track: Rect, content: f64, view: f64, min_thumb: f64) -> f64 {
    (track.h * view / content).clamp(min_thumb.min(track.h), track.h)
}

/// The thumb inside `track` at `offset`; `None` when the content fits the view (no bar is shown).
pub fn thumb_rect(track: Rect, content: f64, view: f64, offset: f64, min_thumb: f64) -> Option<Rect> {
    let max = max_offset(content, view);
    if max <= 0.0 || track.h <= 0.0 {
        return None;
    }
    let h = thumb_h(track, content, view, min_thumb);
    let y = track.y + (track.h - h) * (offset.clamp(0.0, max) / max);
    Some(Rect::new(track.x, y, track.w, h))
}

/// The offset at which the thumb's top is at `top` (clamped to the track).
pub fn offset_at_thumb_top(track: Rect, content: f64, view: f64, top: f64, min_thumb: f64) -> f64 {
    let max = max_offset(content, view);
    let travel = track.h - thumb_h(track, content, view, min_thumb);
    if max <= 0.0 || travel <= 0.0 {
        return 0.0;
    }
    ((top - track.y) / travel).clamp(0.0, 1.0) * max
}

/// The key of a bar's grab point in `GuiState::scroll`.
fn grab_id(id: Id) -> Id {
    id ^ 0x0006_7a0b
}

impl Gui<'_> {
    /// The input of the scrollbar `id` in `track` (see [`ScrollLook::track`]) over `content` px shown in `view` px at `offset`:
    /// a press on the thumb drags it, a press on the track puts the thumb's centre under the pointer and drags on. Consumes the press,
    /// the moves of its drag and its release. Returns the new offset, clamped (equal to `offset` when nothing happened). The scrollbar
    /// takes no keyboard focus, as GTK's.
    pub fn scrollbar_input(&mut self, id: Id, track: Rect, content: f64, view: f64, offset: f64, look: &ScrollLook) -> f64 {
        let max = max_offset(content, view);
        let grab_key = grab_id(id);
        let Some(thumb) = thumb_rect(track, content, view, offset, look.min_thumb) else {
            // the content shrank to fit while the bar was held: the drag has nothing left to move
            if self.st.active == Some(id) {
                self.st.active = None;
            }
            self.st.scroll.remove(&grab_key);
            return offset.clamp(0.0, max);
        };
        let mut off = offset;
        match self.ev.clone() {
            Some(Ev::Down(_, y)) if self.hit(track.inset(-look.margin)) => {
                let grab = if y >= thumb.y && y < thumb.bottom() { y - thumb.y } else { thumb.h / 2.0 };
                self.st.active = Some(id);
                self.st.scroll.insert(grab_key, grab);
                off = offset_at_thumb_top(track, content, view, y - grab, look.min_thumb);
                self.consume();
            }
            Some(Ev::Move(_, y)) if self.st.active == Some(id) && self.st.down => {
                let grab = self.st.scroll.get(&grab_key).copied().unwrap_or(thumb.h / 2.0);
                off = offset_at_thumb_top(track, content, view, y - grab, look.min_thumb);
                self.consume();
            }
            Some(Ev::Up(..)) if self.st.active == Some(id) => {
                // `Gui::finish` ends the press; the grab point is the bar's own
                self.st.scroll.remove(&grab_key);
                self.consume();
            }
            Some(Ev::Leave) => {
                self.st.scroll.remove(&grab_key);
            }
            _ => {}
        }
        off.clamp(0.0, max)
    }

    /// Paints the scrollbar `id` (call after the region's content). Nothing when the content fits the view.
    pub fn paint_scrollbar(&mut self, id: Id, track: Rect, content: f64, view: f64, offset: f64, look: &ScrollLook) {
        if !self.paint {
            return;
        }
        let Some(thumb) = thumb_rect(track, content, view, offset, look.min_thumb) else {
            return;
        };
        if let Some(c) = look.track {
            self.fill(track, track.w / 2.0, c);
        }
        let hot = self.st.active == Some(id) || self.hit(track.inset(-look.margin));
        self.fill(thumb, thumb.w / 2.0, if hot { look.thumb_hot } else { look.thumb });
    }

    /// The wheel over `region` (`region.h` = the view) scrolls `content` by [`wheel_step`] px per step. The wheel is consumed only
    /// when there is something to scroll (a region that fits lets it reach the widget below, as GTK propagates it). Returns the new
    /// offset, clamped.
    pub fn wheel_scroll(&mut self, region: Rect, content: f64, offset: f64) -> f64 {
        let max = max_offset(content, region.h);
        if let Some(Ev::Wheel(w)) = self.ev
            && max > 0.0
            && self.hit(region)
        {
            self.consume();
            return (offset + w * wheel_step(region.h)).clamp(0.0, max);
        }
        offset.clamp(0.0, max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thumb_is_the_view_share_of_the_track_and_moves_with_the_offset() {
        let track = Rect::new(0.0, 10.0, 6.0, 100.0);
        assert!(thumb_rect(track, 100.0, 100.0, 0.0, 20.0).is_none());
        let t = thumb_rect(track, 400.0, 100.0, 0.0, 20.0).expect("thumb");
        assert_eq!((t.y, t.h), (10.0, 25.0));
        let t = thumb_rect(track, 400.0, 100.0, 300.0, 20.0).expect("thumb");
        assert_eq!((t.y, t.h), (85.0, 25.0));
        // a long content keeps the shortest thumb
        let t = thumb_rect(track, 10_000.0, 100.0, 0.0, 20.0).expect("thumb");
        assert_eq!(t.h, 20.0);
    }

    #[test]
    fn the_thumb_top_gives_back_the_offset() {
        let track = Rect::new(0.0, 10.0, 6.0, 100.0);
        assert_eq!(offset_at_thumb_top(track, 400.0, 100.0, 10.0, 20.0), 0.0);
        assert_eq!(offset_at_thumb_top(track, 400.0, 100.0, 85.0, 20.0), 300.0);
        assert_eq!(offset_at_thumb_top(track, 400.0, 100.0, 47.5, 20.0), 150.0);
        assert_eq!(offset_at_thumb_top(track, 400.0, 100.0, 500.0, 20.0), 300.0);
        assert_eq!(offset_at_thumb_top(track, 100.0, 100.0, 50.0, 20.0), 0.0);
    }

    #[test]
    fn a_wheel_step_is_the_page_to_two_thirds() {
        assert!((wheel_step(90.0) - 20.08).abs() < 0.01);
        assert!((wheel_step(1000.0) - 100.0).abs() < 1e-9);
        assert_eq!(max_offset(50.0, 90.0), 0.0);
    }

    #[test]
    fn the_track_is_at_the_right_edge_inside_the_margin() {
        let look = ScrollLook { width: 6.0, margin: 2.0, min_thumb: 20.0, thumb: [0; 4], thumb_hot: [0; 4], track: None };
        let t = look.track(Rect::new(10.0, 20.0, 100.0, 50.0));
        assert_eq!((t.x, t.y, t.w, t.h), (102.0, 22.0, 6.0, 46.0));
    }
}
