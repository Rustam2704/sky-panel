//! The drawing target of one panel surface (step 1.4): damage rectangles, the canonical picture, and the shm buffers that
//! carry it to the compositor.
//!
//! Design (M6: whole-surface commit with full damage in the original, P48, becomes a commit with the changed rectangle):
//! * `Canvas.pixmap` is the one truth of what the panel looks like (tiny-skia, premultiplied RGBA). Items draw into it.
//! * The compositor gets the picture in shm buffers (ARGB8888 = B G R A bytes). There are as many buffers as the compositor
//!   keeps busy (normally two); each remembers the rectangle that changed since it was last written (`stale`). A commit with
//!   damage `D` first brings the chosen buffer up to date for `stale | D`, then attaches it and sends `damage_buffer(D)`:
//!   the compositor's previous picture differs from the new one only inside `D`, so that is all it has to look at.
//! * Nothing here polls or sleeps: a buffer is used again when sctk saw its `release`, a new one is made when all are busy.

use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use tiny_skia::Pixmap;
use wayland_client::protocol::wl_shm;

/// A rectangle of device pixels, end exclusive. Empty when `x1 <= x0` or `y1 <= y0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl IRect {
    pub const fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> IRect {
        IRect { x0, y0, x1, y1 }
    }

    /// The whole picture of `size`.
    pub fn full(size: (u32, u32)) -> IRect {
        IRect::new(0, 0, i32::try_from(size.0).unwrap_or(i32::MAX), i32::try_from(size.1).unwrap_or(i32::MAX))
    }

    /// The device rectangle that covers the logical rectangle `(x, y, w, h)`: outward rounding (a pixel that is touched at all
    /// is part of it).
    pub fn covering(x: f64, y: f64, w: f64, h: f64, dpr: f64) -> IRect {
        IRect::new((x * dpr).floor() as i32, (y * dpr).floor() as i32, ((x + w) * dpr).ceil() as i32, ((y + h) * dpr).ceil() as i32)
    }

    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    pub fn width(&self) -> i32 {
        (self.x1 - self.x0).max(0)
    }

    pub fn height(&self) -> i32 {
        (self.y1 - self.y0).max(0)
    }

    /// The smallest rectangle that holds both (an empty one adds nothing).
    pub fn union(self, other: IRect) -> IRect {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        IRect::new(self.x0.min(other.x0), self.y0.min(other.y0), self.x1.max(other.x1), self.y1.max(other.y1))
    }

    pub fn intersect(self, other: IRect) -> IRect {
        IRect::new(self.x0.max(other.x0), self.y0.max(other.y0), self.x1.min(other.x1), self.y1.min(other.y1))
    }

    pub fn contains(&self, other: &IRect) -> bool {
        other.is_empty() || (self.x0 <= other.x0 && self.y0 <= other.y0 && self.x1 >= other.x1 && self.y1 >= other.y1)
    }

    /// Clip to a picture of `size`; the result is empty when nothing is left.
    pub fn clip_to(self, size: (u32, u32)) -> IRect {
        self.intersect(IRect::full(size))
    }
}

/// Union of two optional damage rectangles.
pub fn merge(a: Option<IRect>, b: Option<IRect>) -> Option<IRect> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.union(b)),
        (x, None) | (None, x) => x.filter(|r| !r.is_empty()),
    }
}

/// A set of damage rectangles: a rectangle that overlaps or touches another is merged into it, so two cells far apart stay two
/// small rectangles (the clock and the fire in one commit are not "half the panel"). More than `MAX_RECTS` collapse to their bounds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Damage {
    rects: Vec<IRect>,
}

const MAX_RECTS: usize = 8;

impl Damage {
    pub fn new() -> Damage {
        Damage::default()
    }

    pub fn of(r: IRect) -> Damage {
        let mut d = Damage::new();
        d.add(r);
        d
    }

    pub fn add(&mut self, rect: IRect) {
        if rect.is_empty() {
            return;
        }
        let mut merged = rect;
        // absorb everything that overlaps or touches the growing rectangle (a merge can reach more neighbours)
        loop {
            let before = self.rects.len();
            let mut kept = Vec::with_capacity(before);
            for r in self.rects.drain(..) {
                let touch = r.x0 <= merged.x1 && merged.x0 <= r.x1 && r.y0 <= merged.y1 && merged.y0 <= r.y1;
                if touch {
                    merged = merged.union(r);
                } else {
                    kept.push(r);
                }
            }
            self.rects = kept;
            if self.rects.len() == before {
                break;
            }
        }
        self.rects.push(merged);
        if self.rects.len() > MAX_RECTS {
            let all = self.rects.iter().copied().fold(IRect::new(0, 0, 0, 0), IRect::union);
            self.rects = vec![all];
        }
    }

    pub fn add_all(&mut self, other: &Damage) {
        for r in &other.rects {
            self.add(*r);
        }
    }

    pub fn rects(&self) -> &[IRect] {
        &self.rects
    }

    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    pub fn clear(&mut self) {
        self.rects.clear();
    }

    /// Sum of the rectangle areas in pixels.
    pub fn area(&self) -> i64 {
        self.rects.iter().map(|r| i64::from(r.width()) * i64::from(r.height())).sum()
    }

    /// Every rectangle clipped to a picture of `size`; rectangles that are left empty are dropped.
    pub fn clipped(&self, size: (u32, u32)) -> Damage {
        let mut d = Damage::new();
        for r in &self.rects {
            d.add(r.clip_to(size));
        }
        d
    }

    /// The bounds of all rectangles.
    pub fn bounds(&self) -> IRect {
        self.rects.iter().copied().fold(IRect::new(0, 0, 0, 0), IRect::union)
    }
}

/// Copy the rectangle `rect` of `src` (premultiplied RGBA) over the same rectangle of `dst` (same size).
pub fn copy_rect(dst: &mut Pixmap, src: &Pixmap, rect: IRect) {
    debug_assert_eq!((dst.width(), dst.height()), (src.width(), src.height()));
    let rect = rect.clip_to((dst.width(), dst.height()));
    if rect.is_empty() {
        return;
    }
    let stride = dst.width() as usize * 4;
    let (a, b) = (rect.x0 as usize * 4, rect.x1 as usize * 4);
    let src = src.data();
    let dst = dst.data_mut();
    for y in rect.y0 as usize..rect.y1 as usize {
        dst[y * stride + a..y * stride + b].copy_from_slice(&src[y * stride + a..y * stride + b]);
    }
}

/// Source-over of `src` (premultiplied RGBA, drawn at device position `(x, y)`) onto `dst`, limited to `clip`.
/// `d = s + d * (255 - sa) / 255`, rounded to nearest, per channel.
pub fn blit_over(dst: &mut Pixmap, src: &Pixmap, x: i32, y: i32, clip: IRect) {
    let area = IRect::new(x, y, x + src.width() as i32, y + src.height() as i32).intersect(clip).clip_to((dst.width(), dst.height()));
    if area.is_empty() {
        return;
    }
    let (dst_stride, src_stride) = (dst.width() as usize * 4, src.width() as usize * 4);
    let sdata = src.data();
    let ddata = dst.data_mut();
    for py in area.y0..area.y1 {
        for px in area.x0..area.x1 {
            let s = ((py - y) as usize) * src_stride + ((px - x) as usize) * 4;
            let d = py as usize * dst_stride + px as usize * 4;
            let sa = u32::from(sdata[s + 3]);
            if sa == 0 {
                continue;
            }
            if sa == 255 {
                ddata[d..d + 4].copy_from_slice(&sdata[s..s + 4]);
                continue;
            }
            for c in 0..4 {
                let v = u32::from(sdata[s + c]) + (u32::from(ddata[d + c]) * (255 - sa) + 127) / 255;
                ddata[d + c] = v.min(255) as u8;
            }
        }
    }
}

/// One shm buffer and what it still lacks.
struct Slot {
    buffer: Buffer,
    /// What changed since this buffer was last written; empty = it equals the canvas.
    stale: Damage,
}

/// More buffers than this are never made: the compositor holds at most the one being shown, the one it will show next and one
/// in flight. If they are all busy the commit is dropped (the damage stays pending and the next commit carries it).
const MAX_BUFFERS: usize = 6;

/// The picture and its buffers for one placement (buffer size). Replaced as a whole when the size changes.
pub struct Canvas {
    pub pixmap: Pixmap,
    size: (u32, u32),
    slots: Vec<Slot>,
}

/// Why a buffer could not be handed out.
#[derive(Debug)]
pub enum BufferError {
    Create(String),
    /// every buffer is still held by the compositor
    Busy,
}

impl Canvas {
    pub fn new(size: (u32, u32)) -> Option<Canvas> {
        Some(Canvas { pixmap: Pixmap::new(size.0, size.1)?, size, slots: Vec::new() })
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Number of shm buffers made so far (a measure of how often the compositor held them all).
    pub fn buffers(&self) -> usize {
        self.slots.len()
    }

    /// Hand out a buffer that shows the canvas as of now: everything that changed since it was last written is written into it
    /// first. `damage` is what changed since the last commit. Returns the index of the buffer.
    pub fn take(&mut self, pool: &mut SlotPool, damage: &Damage) -> Result<usize, BufferError> {
        for s in &mut self.slots {
            s.stale.add_all(damage);
        }
        let free = self.slots.iter().position(|s| s.buffer.canvas(pool).is_some());
        let index = match free {
            Some(i) => i,
            None => {
                if self.slots.len() >= MAX_BUFFERS {
                    return Err(BufferError::Busy);
                }
                let (w, h) = self.size;
                let (wi, hi) = (i32::try_from(w).unwrap_or(i32::MAX), i32::try_from(h).unwrap_or(i32::MAX));
                let (buffer, _) = pool
                    .create_buffer(wi, hi, wi.saturating_mul(4), wl_shm::Format::Argb8888)
                    .map_err(|e| BufferError::Create(e.to_string()))?;
                self.slots.push(Slot { buffer, stale: Damage::of(IRect::full(self.size)) });
                self.slots.len() - 1
            }
        };
        let stale = std::mem::take(&mut self.slots[index].stale).clipped(self.size);
        if let Some(bytes) = self.slots[index].buffer.canvas(pool) {
            for rect in stale.rects() {
                write_bgra(bytes, self.size.0 as usize * 4, self.pixmap.data(), *rect);
            }
        }
        Ok(index)
    }

    pub fn buffer(&self, index: usize) -> &Buffer {
        &self.slots[index].buffer
    }
}

/// Rows of `rect` from the premultiplied RGBA picture into the shm bytes as ARGB8888 (little endian: B G R A).
fn write_bgra(dst: &mut [u8], stride: usize, src: &[u8], rect: IRect) {
    if rect.is_empty() {
        return;
    }
    let (a, b) = (rect.x0 as usize * 4, rect.x1 as usize * 4);
    for y in rect.y0 as usize..rect.y1 as usize {
        let (srow, drow) = (&src[y * stride + a..y * stride + b], &mut dst[y * stride + a..y * stride + b]);
        let (spx, _) = srow.as_chunks::<4>();
        let (dpx, _) = drow.as_chunks_mut::<4>();
        for (s, d) in spx.iter().zip(dpx) {
            *d = [s[2], s[1], s[0], s[3]];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rectangles_union_intersect_and_clip() {
        let a = IRect::new(2, 3, 10, 8);
        let b = IRect::new(8, 1, 20, 5);
        assert_eq!(a.union(b), IRect::new(2, 1, 20, 8));
        assert_eq!(a.intersect(b), IRect::new(8, 3, 10, 5));
        assert!(a.intersect(IRect::new(11, 0, 12, 1)).is_empty());
        assert_eq!(a.union(IRect::new(5, 5, 5, 9)), a, "an empty rectangle adds nothing");
        assert_eq!(IRect::new(-5, -5, 100, 100).clip_to((10, 6)), IRect::new(0, 0, 10, 6));
        assert!(IRect::full((10, 10)).contains(&a));
        assert!(!a.contains(&b));
    }

    #[test]
    fn covering_rounds_outward() {
        assert_eq!(IRect::covering(1.2, 0.0, 2.0, 47.0, 1.4), IRect::new(1, 0, 5, 66));
        assert_eq!(IRect::covering(3.0, 4.0, 5.0, 6.0, 1.0), IRect::new(3, 4, 8, 10));
    }

    #[test]
    fn damage_keeps_distant_rectangles_apart_and_merges_neighbours() {
        let mut d = Damage::new();
        d.add(IRect::new(0, 0, 10, 10));
        d.add(IRect::new(100, 0, 110, 10));
        assert_eq!(d.rects().len(), 2, "two far cells stay two rectangles");
        assert_eq!(d.area(), 200);
        d.add(IRect::new(10, 0, 100, 10));
        assert_eq!(d.rects(), &[IRect::new(0, 0, 110, 10)], "a rectangle that touches both joins them");
        d.add(IRect::new(5, 5, 5, 9));
        assert_eq!(d.rects().len(), 1, "empty adds nothing");
        let mut many = Damage::new();
        for i in 0..20 {
            many.add(IRect::new(i * 20, 0, i * 20 + 5, 5));
        }
        assert!(many.rects().len() <= 8, "never more than eight rectangles");
        assert_eq!(many.bounds(), IRect::new(0, 0, 385, 5));
        assert!(Damage::of(IRect::new(-5, -5, 3, 3)).clipped((10, 10)).rects() == [IRect::new(0, 0, 3, 3)]);
        assert!(Damage::of(IRect::new(20, 20, 30, 30)).clipped((10, 10)).is_empty());
    }

    #[test]
    fn merge_ignores_empty_and_none() {
        let r = IRect::new(0, 0, 4, 4);
        assert_eq!(merge(None, None), None);
        assert_eq!(merge(Some(r), None), Some(r));
        assert_eq!(merge(Some(IRect::new(3, 3, 3, 3)), None), None);
        assert_eq!(merge(Some(r), Some(IRect::new(2, 2, 9, 9))), Some(IRect::new(0, 0, 9, 9)));
    }

    #[test]
    fn copy_rect_touches_only_the_rectangle() {
        let mut dst = Pixmap::new(6, 4).expect("pixmap");
        let mut src = Pixmap::new(6, 4).expect("pixmap");
        src.fill(tiny_skia::Color::from_rgba8(10, 20, 30, 255));
        copy_rect(&mut dst, &src, IRect::new(1, 1, 3, 3));
        for y in 0..4usize {
            for x in 0..6usize {
                let inside = (1..3).contains(&x) && (1..3).contains(&y);
                let p = &dst.data()[y * 24 + x * 4..][..4];
                assert_eq!(p, if inside { &[10, 20, 30, 255][..] } else { &[0, 0, 0, 0][..] }, "({x},{y})");
            }
        }
    }

    #[test]
    fn blit_over_is_source_over_and_clipped() {
        let mut dst = Pixmap::new(4, 2).expect("pixmap");
        dst.fill(tiny_skia::Color::from_rgba8(0, 0, 0, 255));
        let mut src = Pixmap::new(2, 1).expect("pixmap");
        // premultiplied half-transparent white, then opaque red
        src.data_mut().copy_from_slice(&[128, 128, 128, 128, 255, 0, 0, 255]);
        blit_over(&mut dst, &src, 1, 0, IRect::full((4, 2)));
        assert_eq!(&dst.data()[4..8], &[128, 128, 128, 255], "half white over black");
        assert_eq!(&dst.data()[8..12], &[255, 0, 0, 255], "opaque replaces");
        // clipped: the second source pixel lies outside the clip
        let mut dst2 = Pixmap::new(4, 2).expect("pixmap");
        blit_over(&mut dst2, &src, 1, 0, IRect::new(0, 0, 2, 2));
        assert_eq!(&dst2.data()[4..8], &[128, 128, 128, 128]);
        assert_eq!(&dst2.data()[8..12], &[0, 0, 0, 0]);
    }

    #[test]
    fn bgra_rows_follow_the_rectangle_only() {
        let (w, h) = (3usize, 2usize);
        let src: Vec<u8> = (0..w * h * 4).map(|i| i as u8).collect();
        let mut dst = vec![0xEEu8; w * h * 4];
        write_bgra(&mut dst, w * 4, &src, IRect::new(1, 0, 3, 1));
        assert_eq!(&dst[4..8], &[6, 5, 4, 7]);
        assert_eq!(&dst[0..4], &[0xEE; 4]);
        assert_eq!(&dst[12..], &[0xEE; 12], "row 1 untouched");
    }
}
