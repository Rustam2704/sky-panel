//! `QGradient` stops and the colour table of `QGradientCache::generateGradientColorTable`
//! (qpaintengine_raster.cpp 4207-4430) with `QGradient::ComponentInterpolation` or `ColorInterpolation`.

use super::color::{q_round, Color};

pub const GRADIENT_STOPTABLE_SIZE: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spread {
    Pad,
    Reflect,
    Repeat,
}

#[derive(Clone, Debug)]
pub struct LinearGradient {
    pub start: (f64, f64),
    pub final_stop: (f64, f64),
    pub stops: Vec<(f64, Color)>,
    pub spread: Spread,
    /// `QGradient::ColorInterpolation` (premultiply first) when true, `ComponentInterpolation` (QtSvg's choice) when false.
    pub color_interpolation: bool,
    /// `QGradient::ObjectMode` (QtSvg sets it for `gradientUnits="objectBoundingBox"`)
    pub object_mode: bool,
}

impl LinearGradient {
    #[must_use]
    pub fn new(x1: f64, y1: f64, x2: f64, y2: f64) -> LinearGradient {
        LinearGradient {
            start: (x1, y1),
            final_stop: (x2, y2),
            stops: Vec::new(),
            spread: Spread::Pad,
            color_interpolation: false,
            object_mode: false,
        }
    }

    /// `QGradient::setColorAt`.
    pub fn set_color_at(&mut self, pos: f64, color: Color) {
        if !(0.0..=1.0).contains(&pos) {
            return;
        }
        let mut index = 0;
        while index < self.stops.len() && self.stops[index].0 < pos {
            index += 1;
        }
        if index < self.stops.len() && self.stops[index].0 == pos {
            self.stops[index].1 = color;
        } else {
            self.stops.insert(index, (pos, color));
        }
    }
}

fn multiply_alpha256(c: Color, a: u32) -> [u32; 4] {
    [(u32::from(c.r) * a) >> 8, (u32::from(c.g) * a) >> 8, (u32::from(c.b) * a) >> 8, (u32::from(c.a) * a) >> 8]
}

/// `interpolate256(x, alpha1, y, alpha2)`
fn interpolate256(x: Color, a1: u32, y: Color, a2: u32) -> Color {
    let p = multiply_alpha256(x, a1);
    let q = multiply_alpha256(y, a2);
    Color { r: (p[0] + q[0]) as u16, g: (p[1] + q[1]) as u16, b: (p[2] + q[2]) as u16, a: (p[3] + q[3]) as u16 }
}

/// The 32-bit colour table (`buffer32`) of the gradient for `opacity` = `intOpacity` (256 = opaque).
#[must_use]
pub fn color_table32(gradient: &LinearGradient, opacity: i32) -> Vec<u32> {
    let t64 = generate_table64(gradient, opacity as u32);
    t64.iter().map(|c| c.to_argb32()).collect()
}

fn generate_table64(gradient: &LinearGradient, opacity: u32) -> Vec<Color> {
    let size = GRADIENT_STOPTABLE_SIZE;
    let stops = &gradient.stops;
    let stop_count = stops.len();
    let mut table = vec![Color::TRANSPARENT; size];
    let color_interpolation = gradient.color_interpolation;
    if stop_count == 0 {
        return table;
    }

    if stop_count == 2 {
        let mut first_color = stops[0].1.combine_alpha256(opacity);
        let mut second_color = stops[1].1.combine_alpha256(opacity);
        let mut first_stop = stops[0].0;
        let mut second_stop = stops[1].0;
        if second_stop < first_stop {
            std::mem::swap(&mut first_color, &mut second_color);
            std::mem::swap(&mut first_stop, &mut second_stop);
        }
        if color_interpolation {
            first_color = first_color.premultiplied();
            second_color = second_color.premultiplied();
        }
        let first_index = q_round(first_stop * (size as f64 - 1.0));
        let second_index = q_round(second_stop * (size as f64 - 1.0));

        let mut red_first = u32::from(first_color.r) << 16;
        let mut green_first = u32::from(first_color.g) << 16;
        let mut blue_first = u32::from(first_color.b) << 16;
        let mut alpha_first = u32::from(first_color.a) << 16;
        let red_second = u32::from(second_color.r) << 16;
        let green_second = u32::from(second_color.g) << 16;
        let blue_second = u32::from(second_color.b) << 16;
        let alpha_second = u32::from(second_color.a) << 16;

        let mut i: i32 = 0;
        let table_end = size as i32;
        while i <= table_end.min(first_index) {
            table[i as usize] = if color_interpolation { first_color } else { first_color.premultiplied() };
            i += 1;
        }
        if i < second_index {
            let reciprocal = 1.0 / f64::from(second_index - first_index);
            let red_delta = q_round((f64::from(red_second) - f64::from(red_first)) * reciprocal);
            let green_delta = q_round((f64::from(green_second) - f64::from(green_first)) * reciprocal);
            let blue_delta = q_round((f64::from(blue_second) - f64::from(blue_first)) * reciprocal);
            let alpha_delta = q_round((f64::from(alpha_second) - f64::from(alpha_first)) * reciprocal);
            red_first = red_first.wrapping_add(1 << 15);
            green_first = green_first.wrapping_add(1 << 15);
            blue_first = blue_first.wrapping_add(1 << 15);
            alpha_first = alpha_first.wrapping_add(1 << 15);
            while i < table_end.min(second_index) {
                red_first = red_first.wrapping_add(red_delta as u32);
                green_first = green_first.wrapping_add(green_delta as u32);
                blue_first = blue_first.wrapping_add(blue_delta as u32);
                alpha_first = alpha_first.wrapping_add(alpha_delta as u32);
                let color = Color {
                    r: (red_first >> 16) as u16,
                    g: (green_first >> 16) as u16,
                    b: (blue_first >> 16) as u16,
                    a: (alpha_first >> 16) as u16,
                };
                table[i as usize] = if color_interpolation { color } else { color.premultiplied() };
                i += 1;
            }
        }
        while i < table_end {
            table[i as usize] = if color_interpolation { second_color } else { second_color.premultiplied() };
            i += 1;
        }
        return table;
    }

    let mut current_color = stops[0].1.combine_alpha256(opacity);
    if stop_count == 1 {
        let c = current_color.premultiplied();
        for t in &mut table {
            *t = c;
        }
        return table;
    }

    let begin_pos = stops[0].0;
    let end_pos = stops[stop_count - 1].0;
    let mut pos = 0usize;
    let mut next_color = Color::TRANSPARENT;
    let incr = 1.0 / size as f64;
    let mut dpos = 1.5 * incr;

    table[pos] = current_color.premultiplied();
    pos += 1;
    while dpos <= begin_pos {
        table[pos] = table[pos - 1];
        pos += 1;
        dpos += incr;
    }

    let mut current_stop = 0usize;
    if dpos < end_pos {
        while dpos > stops[current_stop + 1].0 {
            current_stop += 1;
        }
        if current_stop != 0 {
            current_color = stops[current_stop].1.combine_alpha256(opacity);
        }
        next_color = stops[current_stop + 1].1.combine_alpha256(opacity);
        if color_interpolation {
            current_color = current_color.premultiplied();
            next_color = next_color.premultiplied();
        }
        let diff = stops[current_stop + 1].0 - stops[current_stop].0;
        let c = if diff == 0.0 { 0.0 } else { 256.0 / diff };
        let mut t = (dpos - stops[current_stop].0) * c;
        let mut t_delta = incr * c;

        loop {
            let dist = q_round(t);
            let idist = 256 - dist;
            let v = interpolate256(current_color, idist as u32, next_color, dist as u32);
            table[pos] = if color_interpolation { v } else { v.premultiplied() };
            pos += 1;
            dpos += incr;
            if dpos >= end_pos {
                break;
            }
            t += t_delta;
            let mut skip = 0usize;
            while dpos > stops[current_stop + skip + 1].0 {
                skip += 1;
            }
            if skip != 0 {
                current_stop += skip;
                if skip == 1 {
                    current_color = next_color;
                } else {
                    current_color = stops[current_stop].1.combine_alpha256(opacity);
                }
                next_color = stops[current_stop + 1].1.combine_alpha256(opacity);
                if color_interpolation {
                    if skip != 1 {
                        current_color = current_color.premultiplied();
                    }
                    next_color = next_color.premultiplied();
                }
                let diff = stops[current_stop + 1].0 - stops[current_stop].0;
                let c = if diff == 0.0 { 0.0 } else { 256.0 / diff };
                t = (dpos - stops[current_stop].0) * c;
                t_delta = incr * c;
            }
        }
    }

    current_color = stops[stop_count - 1].1.combine_alpha256(opacity).premultiplied();
    while pos < size - 1 {
        table[pos] = current_color;
        pos += 1;
    }
    table[size - 1] = current_color;
    table
}

/// `qt_gradient_clamp`
#[must_use]
pub fn gradient_clamp(spread: Spread, ipos: i32) -> usize {
    let size = GRADIENT_STOPTABLE_SIZE as i32;
    let mut ipos = ipos;
    if ipos < 0 || ipos >= size {
        match spread {
            Spread::Repeat => {
                ipos %= size;
                ipos = if ipos < 0 { size + ipos } else { ipos };
            }
            Spread::Reflect => {
                let limit = size * 2;
                ipos %= limit;
                ipos = if ipos < 0 { limit + ipos } else { ipos };
                ipos = if ipos >= size { limit - 1 - ipos } else { ipos };
            }
            Spread::Pad => {
                if ipos < 0 {
                    ipos = 0;
                } else if ipos >= size {
                    ipos = size - 1;
                }
            }
        }
    }
    ipos as usize
}
