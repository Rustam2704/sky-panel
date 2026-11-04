//! Wire values of the panel surface (original: work/2026-11-04-panel-rust/10-research/R5-oracle-wire.md section 2.1, bench
//! trace of plasmashell 6.8.2 + Sky plasmoids) and the scale formulas.
//!
//! Everything here is pure so that unit tests can pin it; the Wayland side in `wayland/layer.rs` only maps these numbers
//! onto protocol objects.

/// `zwlr_layer_surface_v1.get_layer_surface` namespace (R5 2.1: "dock").
pub const NAMESPACE: &str = "dock";
/// Layer `top` (R5: layer 2).
pub const LAYER: u32 = 2;
/// Anchor top|left|right = 1|4|8 (R5: 13).
pub const ANCHOR: u32 = 1 | 4 | 8;
/// `set_size(0, 47)`: width 0 = stretch between the left and right anchors, height fixed.
pub const SIZE: (u32, u32) = (0, 47);
/// Panel height in logical pixels.
pub const HEIGHT: u32 = 47;
/// `set_exclusive_zone(47)`.
pub const EXCLUSIVE_ZONE: i32 = 47;
/// `set_exclusive_edge(1)`: top (R5: 1).
pub const EXCLUSIVE_EDGE: u32 = 1;
/// `set_margin(0, 0, 0, 0)`.
pub const MARGIN: (i32, i32, i32, i32) = (0, 0, 0, 0);
/// `set_keyboard_interactivity(0)`: none. OnDemand only after `cycle-panels` / while an own menu needs it (later steps).
pub const KEYBOARD_INTERACTIVITY: u32 = 0;

/// `org_kde_kwin_shadow` offsets (R5: left/top/right 0, bottom 10 as the final value; the original passes 40 -> 11 -> 10
/// while Qt resizes, a startup artefact the port does not copy because its first request is already final).
pub const SHADOW_OFFSETS: (f64, f64, f64, f64) = (0.0, 0.0, 0.0, 10.0);
/// Size of the shadow edge picture the original attaches with `attach_bottom` (shm buffer 32x16, stride 128;
/// oracle/probes/surface wire log, `wl_shm_pool.create_buffer(.., 32, 16, 128, 0)`).
pub const SHADOW_PICTURE: (u32, u32) = (32, 16);
/// `org_kde_kwin_slide.set_location(1)` (top) and `set_offset(-1)`.
pub const SLIDE_LOCATION: u32 = 1;
pub const SLIDE_OFFSET: i32 = -1;
/// `wp_cursor_shape_device_v1.set_shape(serial, 1)` = default (oracle/probes/surface).
pub const CURSOR_SHAPE_DEFAULT: u32 = 1;

/// `wp_fractional_scale_v1.preferred_scale` unit: the scale is `value / 120`.
pub const SCALE_DENOMINATOR: u32 = 120;

/// Size of the surface in logical pixels plus the preferred fractional scale (in 1/120).
///
/// The logical size is expressed only through `wp_viewport.set_destination`; the buffer is allocated at
/// `ceil(logical * scale)` (what Qt does in the original: 1029x47 at 168/120 -> 1441x66, R5 2.1). `set_buffer_scale` and
/// `set_source` are never used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    /// Logical size from `zwlr_layer_surface_v1.configure`.
    pub logical: (u32, u32),
    /// Preferred scale times 120 (120 = 1.0, 168 = 1.4); 120 until the compositor says otherwise.
    pub scale120: u32,
}

impl Placement {
    /// A placement at scale 1.0 (no `preferred_scale` event received; the original receives none at scale 1.0 either).
    pub fn new(logical: (u32, u32)) -> Self {
        Self { logical, scale120: SCALE_DENOMINATOR }
    }

    /// Buffer size in pixels: `ceil(logical * scale120 / 120)` per axis, integer arithmetic (no float rounding).
    pub fn buffer_size(&self) -> (u32, u32) {
        (ceil_scaled(self.logical.0, self.scale120), ceil_scaled(self.logical.1, self.scale120))
    }

    /// `wp_viewport.set_destination` arguments: the logical size, as signed protocol integers.
    pub fn viewport_destination(&self) -> (i32, i32) {
        (to_i32(self.logical.0), to_i32(self.logical.1))
    }

    /// The rectangle of the input and blur regions: the whole surface in logical coordinates (R5 2.1).
    pub fn region_rect(&self) -> (i32, i32, i32, i32) {
        let (w, h) = self.viewport_destination();
        (0, 0, w, h)
    }
}

/// `ceil(value * scale120 / 120)` in u64 so that no intermediate overflows.
pub fn ceil_scaled(value: u32, scale120: u32) -> u32 {
    let den = u64::from(SCALE_DENOMINATOR);
    let px = (u64::from(value) * u64::from(scale120)).div_ceil(den);
    u32::try_from(px).unwrap_or(u32::MAX)
}

fn to_i32(v: u32) -> i32 {
    i32::try_from(v).unwrap_or(i32::MAX)
}

/// The edge-picture of the bottom shadow: ARGB premultiplied, `SHADOW_PICTURE` pixels, darkest next to the panel (row 0)
/// fading to transparent at the last row. The original's picture comes from the Plasma theme's shadow element; its pixels
/// are not part of step 1.1 («не проверено», shape/offset/attach request are parity, pixels are not).
pub fn shadow_pixels() -> Vec<u8> {
    let (w, h) = SHADOW_PICTURE;
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let t = 1.0 - (y as f32 + 0.5) / h as f32;
        let alpha = (0.55 * t * t * 255.0).round() as u8;
        for _ in 0..w {
            // premultiplied black: colour channels 0, alpha only; little-endian ARGB8888 byte order B G R A
            out.extend_from_slice(&[0, 0, 0, alpha]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r5_buffer_sizes_at_both_scales() {
        // R5 2.1: Virtual-0 scale 1: buffer 1440x47; Virtual-1 scale 1.4 (168/120): logical 1029x47 -> buffer 1441x66.
        assert_eq!(Placement::new((1440, 47)).buffer_size(), (1440, 47));
        let p = Placement { logical: (1029, 47), scale120: 168 };
        assert_eq!(p.buffer_size(), (1441, 66));
        assert_eq!(p.viewport_destination(), (1029, 47));
        assert_eq!(p.region_rect(), (0, 0, 1029, 47));
    }

    #[test]
    fn exact_products_do_not_round_up() {
        assert_eq!(ceil_scaled(1200, 121), 1210);
        assert_eq!(ceil_scaled(120, 180), 180);
        assert_eq!(ceil_scaled(47, 120), 47);
        assert_eq!(ceil_scaled(1441, 120), 1441);
    }

    #[test]
    fn ceil_up_on_fraction() {
        assert_eq!(ceil_scaled(1029, 168), 1441); // 1440.6
        assert_eq!(ceil_scaled(47, 168), 66); // 65.8
        assert_eq!(ceil_scaled(1, 121), 2); // 1.008
        assert_eq!(ceil_scaled(1000, 121), 1009); // 1008.33: ceil, round() would give 1008
    }

    #[test]
    fn large_values_do_not_overflow() {
        assert_eq!(ceil_scaled(u32::MAX, 240), u32::MAX);
    }

    #[test]
    fn viewport_destination_independent_of_scale() {
        for s in [120, 144, 168, 180, 240] {
            let p = Placement { logical: (2057, 47), scale120: s };
            assert_eq!(p.viewport_destination(), (2057, 47));
            let (bw, bh) = p.buffer_size();
            assert!(bw >= 2057 && bh >= 47);
        }
    }

    #[test]
    fn shadow_picture_has_expected_size_and_fade() {
        let px = shadow_pixels();
        assert_eq!(px.len(), (SHADOW_PICTURE.0 * SHADOW_PICTURE.1 * 4) as usize);
        let row = (SHADOW_PICTURE.0 * 4) as usize;
        assert!(px[3] > px[px.len() - 1], "darkest next to the panel");
        assert_eq!(px[row * 2 + 3], px[row * 2 + 7], "constant along a row");
    }
}
