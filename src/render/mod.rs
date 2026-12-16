//! Drawing (tiny-skia is the renderer). `frame` is the picture + shm buffers + damage of one surface (step 1.4), `frameloop` the
//! timers of the single calloop loop, `crate::items` the items. `paint_background` is the first frame of step 1.1.

use tiny_skia::{Color, Pixmap};

use crate::theme::Rgb;

/// Fill `canvas` (little-endian ARGB8888, premultiplied: bytes B G R A, `stride` bytes per row) with an opaque colour on a
/// `width` x `height` pixmap drawn by tiny-skia. Returns false when the canvas is too small or the size is empty.
pub fn paint_background(canvas: &mut [u8], width: u32, height: u32, stride: usize, colour: Rgb) -> bool {
    let Some(mut pixmap) = Pixmap::new(width, height) else { return false };
    pixmap.fill(Color::from_rgba8(colour.0, colour.1, colour.2, 255));
    let row = width as usize * 4;
    if stride < row || canvas.len() < stride * height as usize {
        return false;
    }
    for (src, dst) in pixmap.data().chunks_exact(row).zip(canvas.chunks_exact_mut(stride)) {
        let (src_px, _) = src.as_chunks::<4>();
        let (dst_px, _) = dst.as_chunks_mut::<4>();
        for (s, d) in src_px.iter().zip(dst_px) {
            // tiny-skia stores premultiplied RGBA; wl_shm ARGB8888 on little-endian is B G R A
            *d = [s[2], s[1], s[0], s[3]];
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_every_pixel_and_respects_stride() {
        let (w, h, stride) = (5u32, 3u32, 24usize);
        let mut canvas = vec![0xEEu8; stride * h as usize];
        assert!(paint_background(&mut canvas, w, h, stride, Rgb(0x12, 0x17, 0x1a)));
        for y in 0..h as usize {
            for x in 0..w as usize {
                let p = &canvas[y * stride + x * 4..][..4];
                assert_eq!(p, &[0x1a, 0x17, 0x12, 0xff]);
            }
            // padding bytes of the row stay untouched
            assert!(canvas[y * stride + 20..(y + 1) * stride].iter().all(|b| *b == 0xEE));
        }
    }

    #[test]
    fn rejects_short_canvas_and_empty_size() {
        let mut small = vec![0u8; 10];
        assert!(!paint_background(&mut small, 5, 3, 20, Rgb(0, 0, 0)));
        assert!(!paint_background(&mut small, 0, 3, 20, Rgb(0, 0, 0)));
    }
}

// Step 1.4 (render loop and damage): the drawing target with damage tracking, and the timers of the loop.
pub mod elide;
pub mod frame;
pub mod frameloop;

// Step 1.6 (text, fonts, icons, 9-patch): modules owned by the 1.6 delegate.
pub mod glyphs;
pub mod icons;
pub mod menu_icons;
pub mod ninepatch;
pub mod text;

// Step 2.R (vector pictures exactly like Qt's QSvgRenderer + raster engine).
pub mod vector;
