//! A PNG icon file read at a scaled size exactly like `KIconLoader::createIconImage` (kiconthemes 6.31.0) does it through Qt 6.12.0:
//!
//! ```text
//! QImageReader reader; reader.setFileName(path);          // png
//! reader.setScaledSize(finalSize);
//! QImage img = reader.read();                              // QPngHandler (no ScaledSize support) + QImage::scaled(Smooth)
//! QPixmap pix = QPixmap::fromImage(img);                   // raster platform pixmap: premultiplied, or RGB32 when opaque
//! QImage out = pix.toImage();                              // what the scene graph uploads
//! ```
//!
//! The caller decodes the PNG (8 bit RGBA, or 8 bit RGB) into straight-alpha bytes; this module reproduces everything Qt does
//! after `QPngHandler`: the scaling and the pixel format conversions, byte for byte, on the SIMD code paths Qt 6.12 selects on
//! an x86-64 CPU with SSE4.1 and AVX2 (the machine of the panel):
//!
//! * `Format_ARGB32` (PNG with alpha), same size: only `QPixmap::fromImage` (`convertARGB32ToARGB32PM_avx2` formula).
//! * `Format_ARGB32`, target more than 2x smaller on an axis (or >= 1<<20 pixels): `QImage::smoothScaled` (premultiply,
//!   `qimagescale.cpp` area averaging, SSE4.1 versions == C versions, `up_xy` with `interpolate_4_pixels`), then
//!   `convertToFormat(ARGB32)` (`convertARGBFromARGB32PM_sse4`: `rcpps` reciprocal), then `QPixmap::fromImage`.
//! * `Format_ARGB32`, otherwise: `QPainter` on an `ARGB32` destination with `Antialiasing | SmoothPixmapTransform`,
//!   `drawImage(QPoint(0,0), image)` under a scale matrix: `QRasterPaintEngine::drawImage` -> `QRasterizer::rasterizeLine` ->
//!   `qBlendTexture` -> `blend_src_generic_rgb64` (an ARGB32 destination uses the 64 bit pipeline on 64 bit CPUs) with
//!   `fetchTransformedBilinear64_uint32` (SSE2 `mulhi` interpolation, `convertARGB32ToRGBA64PM_avx2` per group of 8 texels),
//!   `comp_func_SourceOver_rgb64_avx2` and `destStore64ARGB32_sse4` (`convertARGBFromRGBA64PM_sse4`: groups of 4 pixels with the
//!   `rcpps` path, the remaining 1..3 pixels with `qConvertRgba64ToRgb32_sse4`), then `QPixmap::fromImage`.
//! * `Format_RGB32` (PNG without alpha): `QImage::transformed` always calls `smoothScaled` for it (any ratio), no pixmap change.
//!
//! `rcpps` (the hardware reciprocal estimate, refined by one Newton step in Qt's code) is called as the CPU's own instruction, as
//! Qt does; its table differs between CPU vendors, so the pixels are exact for the CPU model Qt ran on (Intel here).
//!
//! Not modelled (named errors, never a different picture): a CPU without SSE4.1 + the Haswell feature set (Qt would run other
//! code with other group sizes) or a non-x86-64 build, the slow-matrix texture path (a target more than ~250x larger than the file
//! on an axis), spans that overlap, an out of range read of Qt's area averaging.

// The paths into the sky-panel crate live here only.
use crate::render::vector::color::q_round;
use crate::render::vector::rasterizer::{self, IRect, Span};
use crate::render::vector::transform::{Transform, Tx, fuzzy_compare};

/// `Format_ARGB32_Premultiplied` pixels (`0xAARRGGBB`), or `Format_RGB32` (alpha `0xff`) for an opaque picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Png {
    pub width: i32,
    pub height: i32,
    pub data: Vec<u32>,
}

/// `BufferSize` of qdrawhelper.cpp.
const BUFFER_SIZE: usize = 2048;
/// Largest side accepted (Qt's `QImage` and the raster engine work on `int`; keep every product far from overflow): the side
/// limit of the decoder that feeds this module.
const MAX_SIDE: i32 = super::pngdec::MAX_SIDE as i32;

/// `QRgba64` as `[red, green, blue, alpha]`, 16 bits each (memory order of `QRgba64` on little endian).
type Rgba64 = [u16; 4];

// ---------------------------------------------------------------------------------------------------------------------------
// public entry
// ---------------------------------------------------------------------------------------------------------------------------

/// `QImageReader::read()` of a PNG with `setScaledSize(scaled)` followed by `QPixmap::fromImage(..).toImage()`.
///
/// `rgba_straight` holds `width * height * 4` bytes `R, G, B, A` (straight alpha). `has_alpha == false` means the file was an
/// 8 bit RGB PNG (Qt reads it as `Format_RGB32`; the `A` bytes are ignored). `scaled` equal to the file size means no scaling.
///
/// # Errors
/// The input is not what the module models (wrong byte count, a non-x86-64 build, ...) or needs a Qt code path this port does
/// not have; the message names the case.
pub fn read_scaled(width: i32, height: i32, has_alpha: bool, rgba_straight: &[u8], scaled: (i32, i32)) -> Result<Png, String> {
    if !qt_takes_haswell_paths() {
        return Err("qpng: this module models Qt's SSE4.1 + AVX2 (Haswell) code paths of an x86-64 CPU; this CPU would take others".to_string());
    }
    if width < 1 || height < 1 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(format!("qpng: unsupported source size {width}x{height}"));
    }
    let (dw, dh) = scaled;
    if dw < 1 || dh < 1 || dw > MAX_SIDE || dh > MAX_SIDE {
        return Err(format!("qpng: unsupported scaled size {dw}x{dh}"));
    }
    let (w, h) = (width as usize, height as usize);
    if rgba_straight.len() != w * h * 4 {
        return Err(format!("qpng: {} bytes for a {width}x{height} RGBA picture", rgba_straight.len()));
    }
    // QPngHandler: RGBA8 -> Format_ARGB32 (straight), RGB8 -> Format_RGB32 (filler 0xff)
    let src: Vec<u32> = rgba_straight
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| {
            let a = if has_alpha { u32::from(p[3]) } else { 0xff };
            (a << 24) | (u32::from(p[0]) << 16) | (u32::from(p[1]) << 8) | u32::from(p[2])
        })
        .collect();

    let image: Vec<u32>;
    let (ow, oh);
    if (dw, dh) == (width, height) {
        // QImage::scaled: `newSize == size()` returns the image itself
        image = src;
        (ow, oh) = (width, height);
    } else {
        // QImage::scaled -> transformed(QTransform::fromScale(dw / w, dh / h), SmoothTransformation)
        let m11 = f64::from(dw) / f64::from(width);
        let m22 = f64::from(dh) / f64::from(height);
        let wd = q_round(m11.abs() * f64::from(width));
        let hd = q_round(m22.abs() * f64::from(height));
        if wd != dw || hd != dh {
            return Err(format!("qpng: transformed() would produce {wd}x{hd} for {dw}x{dh}"));
        }
        // "The paint-based scaling is only bilinear, and has problems with scaling smoothly more than 2x down."
        let nonpaintable = hd * 2 < height || wd * 2 < width;
        let large = i64::from(width) * i64::from(height) >= (1 << 20);
        image = if !has_alpha {
            // Format_RGB32 is one of the formats smoothScaled() takes without conversion
            let mut oob = false;
            let out = smooth_scale(&src, width, height, wd, hd, false, &mut oob);
            if oob {
                return Err("qpng: Qt's area averaging reads outside the image here".to_string());
            }
            out
        } else if nonpaintable || large {
            let pm: Vec<u32> = src.iter().map(|&p| premultiply8(p)).collect();
            let mut oob = false;
            let mut out = smooth_scale(&pm, width, height, wd, hd, true, &mut oob);
            if oob {
                return Err("qpng: Qt's area averaging reads outside the image here".to_string());
            }
            // scaledImage.convertToFormat(ARGB32): convert_generic, one store call per row
            for row in out.chunks_mut(wd as usize) {
                unpremultiply_row(row);
            }
            out
        } else {
            paint_scale(&src, width, height, wd, hd)?
        };
        (ow, oh) = (wd, hd);
    }

    // QPixmap::fromImage: a picture without alpha channel (or only opaque pixels) becomes RGB32, otherwise ARGB32_Premultiplied
    let data = if has_alpha && image.iter().any(|&p| p >> 24 != 0xff) {
        image.iter().map(|&p| premultiply8(p)).collect()
    } else {
        image
    };
    Ok(Png { width: ow, height: oh, data })
}

/// `qCpuHasFeature(SSE4_1)` and `qCpuHasFeature(ArchHaswell)` (AVX2, F16C, FMA, BMI1/2, LZCNT, MOVBE): the condition under which
/// `qInitDrawhelperFunctions()` installs the SSE4.1 and AVX2 versions this module reproduces.
fn qt_takes_haswell_paths() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        is_x86_feature_detected!("sse4.1")
            && is_x86_feature_detected!("avx2")
            && is_x86_feature_detected!("f16c")
            && is_x86_feature_detected!("fma")
            && is_x86_feature_detected!("bmi1")
            && is_x86_feature_detected!("bmi2")
            && is_x86_feature_detected!("lzcnt")
            && is_x86_feature_detected!("movbe")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

// ---------------------------------------------------------------------------------------------------------------------------
// 8 bit conversions (qdrawhelper_avx2.cpp / qdrawhelper_sse4.cpp)
// ---------------------------------------------------------------------------------------------------------------------------

/// `convertARGBToARGB32PM_avx2<false>`, per pixel: `(c * a + (c * a >> 8) + 0x80) >> 8` (the group tests change nothing: an
/// opaque pixel maps to itself and a transparent one to 0).
fn premultiply8(p: u32) -> u32 {
    let a = p >> 24;
    let f = |c: u32| {
        let t = c * a;
        (t + (t >> 8) + 0x80) >> 8
    };
    (a << 24) | (f((p >> 16) & 0xff) << 16) | (f((p >> 8) & 0xff) << 8) | f(p & 0xff)
}

/// `_mm_rcp_ss`: the CPU's reciprocal estimate (12 bit), the same instruction Qt executes.
#[cfg(target_arch = "x86_64")]
fn rcp(x: f32) -> f32 {
    use std::arch::x86_64::{_mm_cvtss_f32, _mm_rcp_ss, _mm_set_ss};
    // SAFETY: SSE is part of the x86-64 baseline, so `rcpss` exists on every CPU this function is compiled for; the intrinsics
    // only need the feature listed in `#[target_feature]` to be callable safely, which a plain function cannot declare.
    unsafe { _mm_cvtss_f32(_mm_rcp_ss(_mm_set_ss(x))) }
}

#[cfg(not(target_arch = "x86_64"))]
fn rcp(x: f32) -> f32 {
    // unreachable: read_scaled() refuses non-x86-64 builds (qt_takes_haswell_paths)
    1.0 / x
}

/// `reciprocal_mul_ps` / `reciprocal_mul_ss`: `ia = rcp(a); ia = (ia + ia) - ia * (ia * a); ia * mul`.
fn recip_mul(a: f32, mul: f32) -> f32 {
    let ia = rcp(a);
    ((ia + ia) - (ia * (ia * a))) * mul
}

/// `_mm_cvtps_epi32` (round to nearest even) followed by `_mm_packus_epi32`: clamp to 0..=65535.
fn cvt_pack_u32(v: f32) -> u16 {
    (v.round_ties_even() as i32).clamp(0, 65535) as u16
}

/// `_mm_packus_epi16` of a 16 bit lane (read as signed): clamp to 0..=255.
fn pack_u8(v: u16) -> u32 {
    i32::from(v as i16).clamp(0, 255) as u32
}

/// `qt_div_257`-style rounding of a 16 bit value to 8 bit (`toArgb32`).
fn div_257(v: u32) -> u32 {
    let v = v + 128;
    (v - (v >> 8)) >> 8
}

/// The float branch of `convertARGBFromARGB32PM_sse4` / `qUnpremultiply_sse4` for one pixel with `0 < alpha`.
fn unpremultiply8_float(p: u32) -> u32 {
    let a = p >> 24;
    let ia = recip_mul(a as f32, 255.0);
    let ch = |c: u32| pack_u8(cvt_pack_u32(c as f32 * ia));
    (a << 24) | (ch((p >> 16) & 0xff) << 16) | (ch((p >> 8) & 0xff) << 8) | ch(p & 0xff)
}

/// `storeARGB32FromARGB32PM_sse4` = `convertARGBFromARGB32PM_sse4<false, false>` over one row: groups of 4 pixels (all
/// transparent -> 0, all opaque -> unchanged, otherwise the float path for every non-transparent pixel), the last 1..3 pixels
/// through `qUnpremultiply_sse4`.
fn unpremultiply_row(row: &mut [u32]) {
    let n = row.len();
    let mut i = 0;
    while i + 4 <= n {
        let g = &mut row[i..i + 4];
        let all_zero = g.iter().all(|&p| p >> 24 == 0);
        let all_opaque = g.iter().all(|&p| p >> 24 == 0xff);
        if all_zero {
            g.fill(0);
        } else if !all_opaque {
            for p in g.iter_mut() {
                *p = if *p >> 24 == 0 { 0 } else { unpremultiply8_float(*p) };
            }
        }
        i += 4;
    }
    for p in &mut row[i..] {
        let a = *p >> 24;
        *p = match a {
            0xff => *p,
            0 => 0,
            _ => unpremultiply8_float(*p),
        };
    }
}

// ---------------------------------------------------------------------------------------------------------------------------
// QImage::smoothScaled (qimagescale.cpp)
// ---------------------------------------------------------------------------------------------------------------------------

struct ScaleInfo {
    xpoints: Vec<usize>,
    /// first pixel index of the source row of every destination row (`ypoints[y] = src + row * sw`)
    ypoints: Vec<usize>,
    xapoints: Vec<i32>,
    yapoints: Vec<i32>,
    xup_yup: i32,
}

/// `qimageCalcXPoints(sw, dw)` (`up` selects the offset).
fn calc_points(s: i32, d: i32) -> Vec<i64> {
    let up = d >= s;
    let mut val: i64 = if up { i64::from(0x8000 * s / d - 0x8000) } else { 0 };
    let inc = (i64::from(s) << 16) / i64::from(d);
    (0..d)
        .map(|_| {
            let p = (val >> 16).max(0);
            val += inc;
            p
        })
        .collect()
}

/// `qimageCalcApoints(s, d, up)`.
fn calc_apoints(s: i32, d: i32, up: bool) -> Vec<i32> {
    let mut p = Vec::with_capacity(d as usize);
    if up {
        let mut val: i64 = i64::from(0x8000 * s / d - 0x8000);
        let inc = (i64::from(s) << 16) / i64::from(d);
        for _ in 0..d {
            let pos = (val >> 16) as i32;
            p.push(if pos < 0 || pos >= s - 1 { 0 } else { ((val >> 8) - ((val >> 8) & 0xffff_ff00)) as i32 });
            val += inc;
        }
    } else {
        let mut val: i64 = 0;
        let inc = (i64::from(s) << 16) / i64::from(d);
        let cp = ((d << 14) + s - 1) / s;
        for _ in 0..d {
            let ap = ((0x10000 - (val & 0xffff) as i32) * cp) >> 16;
            p.push(ap | (cp << 16));
            val += inc;
        }
    }
    p
}

fn calc_scale_info(sw: i32, sh: i32, dw: i32, dh: i32) -> ScaleInfo {
    ScaleInfo {
        xpoints: calc_points(sw, dw).into_iter().map(|v| v as usize).collect(),
        ypoints: calc_points(sh, dh).into_iter().map(|v| v as usize * sw as usize).collect(),
        xapoints: calc_apoints(sw, dw, dw >= sw),
        yapoints: calc_apoints(sh, dh, dh >= sh),
        xup_yup: i32::from(dw >= sw) + (i32::from(dh >= sh) << 1),
    }
}

/// `qt_qimageScaleAARGBA_helper` (SSE4 version = C version): the 4 channel weighted sum along `step`.
fn aa_helper(src: &[u32], mut pos: usize, xyap: u32, cxy: i32, step: usize, oob: &mut bool) -> [u32; 4] {
    let mut px = |pos: usize, w: u32, acc: &mut [u32; 4]| {
        let p = match src.get(pos) {
            Some(&p) => p,
            None => {
                if w != 0 {
                    *oob = true;
                }
                0
            }
        };
        acc[0] = acc[0].wrapping_add(((p >> 16) & 0xff).wrapping_mul(w));
        acc[1] = acc[1].wrapping_add(((p >> 8) & 0xff).wrapping_mul(w));
        acc[2] = acc[2].wrapping_add((p & 0xff).wrapping_mul(w));
        acc[3] = acc[3].wrapping_add((p >> 24).wrapping_mul(w));
    };
    let mut acc = [0u32; 4];
    px(pos, xyap, &mut acc);
    let mut j = (1i32 << 14) - xyap as i32;
    while j > cxy {
        pos += step;
        px(pos, cxy as u32, &mut acc);
        j -= cxy;
    }
    pos += step;
    px(pos, j as u32, &mut acc);
    acc
}

fn pack_rgba(c: [u32; 4], shift: u32, rgb: bool) -> u32 {
    let b = |v: u32| (v >> shift).min(255);
    let a = if rgb { 0xff } else { b(c[3]) };
    (a << 24) | (b(c[0]) << 16) | (b(c[1]) << 8) | b(c[2])
}

/// `qSmoothScaleImage` for `Format_ARGB32_Premultiplied` (`alpha`) or `Format_RGB32`, 32 bit pixels without padding.
fn smooth_scale(src: &[u32], sw: i32, sh: i32, dw: i32, dh: i32, alpha: bool, oob: &mut bool) -> Vec<u32> {
    let isi = calc_scale_info(sw, sh, dw, dh);
    let sow = sw as usize;
    let rgb = !alpha;
    let mut out = vec![0u32; (dw as usize) * (dh as usize)];
    for y in 0..dh as usize {
        for x in 0..dw as usize {
            let v = match isi.xup_yup {
                3 => aa_up_xy(src, &isi, x, y, sow),
                1 => {
                    // up_x_down_y
                    let cy = isi.yapoints[y] >> 16;
                    let yap = (isi.yapoints[y] & 0xffff) as u32;
                    let sptr = isi.ypoints[y] + isi.xpoints[x];
                    let mut c = aa_helper(src, sptr, yap, cy, sow, oob);
                    let xap = isi.xapoints[x] as u32;
                    if xap > 0 {
                        let r = aa_helper(src, sptr + 1, yap, cy, sow, oob);
                        for k in 0..4 {
                            c[k] = c[k].wrapping_mul(256 - xap).wrapping_add(r[k].wrapping_mul(xap)) >> 8;
                        }
                    }
                    pack_rgba(c, 14, rgb)
                }
                2 => {
                    // down_x_up_y
                    let cx = isi.xapoints[x] >> 16;
                    let xap = (isi.xapoints[x] & 0xffff) as u32;
                    let sptr = isi.ypoints[y] + isi.xpoints[x];
                    let mut c = aa_helper(src, sptr, xap, cx, 1, oob);
                    let yap = isi.yapoints[y] as u32;
                    if yap > 0 {
                        let r = aa_helper(src, sptr + sow, xap, cx, 1, oob);
                        for k in 0..4 {
                            c[k] = c[k].wrapping_mul(256 - yap).wrapping_add(r[k].wrapping_mul(yap)) >> 8;
                        }
                    }
                    pack_rgba(c, 14, rgb)
                }
                _ => {
                    // down_xy
                    let cy = isi.yapoints[y] >> 16;
                    let yap = (isi.yapoints[y] & 0xffff) as u32;
                    let cx = isi.xapoints[x] >> 16;
                    let xap = (isi.xapoints[x] & 0xffff) as u32;
                    let mut sptr = isi.ypoints[y] + isi.xpoints[x];
                    let mut acc = [0u32; 4];
                    let v = aa_helper(src, sptr, xap, cx, 1, oob);
                    for k in 0..4 {
                        acc[k] = (v[k] >> 4).wrapping_mul(yap);
                    }
                    let mut j = (1i32 << 14) - yap as i32;
                    while j > cy {
                        sptr += sow;
                        let v = aa_helper(src, sptr, xap, cx, 1, oob);
                        for k in 0..4 {
                            acc[k] = acc[k].wrapping_add((v[k] >> 4).wrapping_mul(cy as u32));
                        }
                        j -= cy;
                    }
                    sptr += sow;
                    let v = aa_helper(src, sptr, xap, cx, 1, oob);
                    for k in 0..4 {
                        acc[k] = acc[k].wrapping_add((v[k] >> 4).wrapping_mul(j as u32));
                    }
                    pack_rgba(acc, 24, rgb)
                }
            };
            out[y * dw as usize + x] = v;
        }
    }
    out
}

/// `INTERPOLATE_PIXEL_256`: per channel `(x * a + y * b) >> 8`.
fn interpolate_256(x: u32, a: u32, y: u32, b: u32) -> u32 {
    let ch = |s: u32| ((((x >> s) & 0xff) * a + ((y >> s) & 0xff) * b) >> 8) & 0xff;
    (ch(24) << 24) | (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// `qt_qimageScaleAARGBA_up_xy`: bilinear with 8 bit weights (`interpolate_4_pixels_sse2`).
fn aa_up_xy(src: &[u32], isi: &ScaleInfo, x: usize, y: usize, sow: usize) -> u32 {
    let at = |i: usize| src.get(i).copied().unwrap_or(0);
    let pix = isi.ypoints[y] + isi.xpoints[x];
    let yap = isi.yapoints[y] as u32;
    let xap = isi.xapoints[x] as u32;
    if yap > 0 {
        if xap > 0 {
            let ch = |s: u32| {
                let l = ((((at(pix) >> s) & 0xff) * (256 - yap)) + (((at(pix + sow) >> s) & 0xff) * yap)) >> 8;
                let r = ((((at(pix + 1) >> s) & 0xff) * (256 - yap)) + (((at(pix + sow + 1) >> s) & 0xff) * yap)) >> 8;
                ((l * (256 - xap) + r * xap) >> 8) & 0xff
            };
            (ch(24) << 24) | (ch(16) << 16) | (ch(8) << 8) | ch(0)
        } else {
            interpolate_256(at(pix), 256 - yap, at(pix + sow), yap)
        }
    } else if xap > 0 {
        interpolate_256(at(pix), 256 - xap, at(pix + 1), xap)
    } else {
        at(pix)
    }
}

// ---------------------------------------------------------------------------------------------------------------------------
// QPainter::drawImage under a scale matrix onto an ARGB32 image (the SmoothTransformation branch of QImage::transformed)
// ---------------------------------------------------------------------------------------------------------------------------

/// `convertARGBToRGBA64PM_avx2<false>` over `src`: groups of 8 texels; an all transparent group is 0, an all opaque group
/// is just widened (`c * 257`), any other group is premultiplied with `mulhi(c16, a16) + (that >> 15)`.
fn convert_argb32_to_rgba64pm(src: &[u32]) -> Vec<Rgba64> {
    let mut out = Vec::with_capacity(src.len());
    for group in src.chunks(8) {
        let all_zero = group.iter().all(|&p| p >> 24 == 0);
        let all_opaque = group.iter().all(|&p| p >> 24 == 0xff);
        for &p in group {
            let widen = |c: u32| (c * 257) as u16;
            let (r, g, b, a) = (widen((p >> 16) & 0xff), widen((p >> 8) & 0xff), widen(p & 0xff), widen(p >> 24));
            out.push(if all_zero {
                [0; 4]
            } else if all_opaque {
                [r, g, b, a]
            } else {
                let pm = |c: u16| {
                    let m = ((u32::from(c) * u32::from(a)) >> 16) as u16;
                    m.wrapping_add(m >> 15)
                };
                [pm(r), pm(g), pm(b), a]
            });
        }
    }
    out
}

/// `_mm_mulhi_epu16`.
fn mulhi(a: u16, b: u16) -> u16 {
    ((u32::from(a) * u32::from(b)) >> 16) as u16
}

/// `multiplyAlpha65535(rgba64, alpha65535)` / `BYTE_MUL_RGB64_AVX2`: `(v + (v >> 16) + 0x8000) >> 16` of `c * alpha`.
fn multiply_alpha65535(p: Rgba64, alpha: u32) -> Rgba64 {
    let f = |c: u16| {
        let v = u32::from(c) * alpha;
        ((v + (v >> 16) + 0x8000) >> 16) as u16
    };
    [f(p[0]), f(p[1]), f(p[2]), f(p[3])]
}

/// `destStore64ARGB32_sse4` = `convertARGBFromRGBA64PM_sse4<false>` for one store call (a run of pixels).
fn store_argb32_from_rgba64pm(src: &[Rgba64]) -> Vec<u32> {
    let n = src.len();
    let mut out = vec![0u32; n];
    let argb = |r: u32, g: u32, b: u32, a: u32| (a << 24) | (r << 16) | (g << 8) | b;
    let mut i = 0;
    while i + 4 <= n {
        let g = &src[i..i + 4];
        let all_zero = g.iter().all(|p| p[3] == 0);
        let all_opaque = g.iter().all(|p| p[3] == 0xffff);
        if !all_zero {
            for (k, p) in g.iter().enumerate() {
                out[i + k] = if all_opaque {
                    argb(div_257(u32::from(p[0])), div_257(u32::from(p[1])), div_257(u32::from(p[2])), div_257(u32::from(p[3])))
                } else if p[3] == 0 {
                    0
                } else {
                    let ia = recip_mul(f32::from(p[3]), 255.0);
                    let ch = |c: u16| pack_u8(cvt_pack_u32(f32::from(c) * ia));
                    argb(ch(p[0]), ch(p[1]), ch(p[2]), div_257(u32::from(p[3])))
                };
            }
        }
        i += 4;
    }
    for (k, p) in src[i..].iter().enumerate() {
        // qConvertRgba64ToRgb32_sse4<PixelOrderBGR>
        out[i + k] = if p[3] == 0 {
            0
        } else if p[3] == 0xffff {
            argb(div_257(u32::from(p[0])), div_257(u32::from(p[1])), div_257(u32::from(p[2])), 255)
        } else {
            let ia = recip_mul(f32::from(p[3]), 65535.0);
            let ch = |c: u16| div_257(u32::from(cvt_pack_u32(f32::from(c) * ia))).min(255);
            argb(ch(p[0]), ch(p[1]), ch(p[2]), div_257(u32::from(p[3])))
        };
    }
    out
}

/// The `QSpanData` of `image_filler_xform` after `initTexture` / `setupMatrix(.., bilinear = true)`.
struct Texture<'a> {
    pixels: &'a [u32],
    width: i32,
    height: i32,
    m11: f64,
    m12: f64,
    m21: f64,
    m22: f64,
    dx: f64,
    dy: f64,
    fast_matrix: bool,
}

/// `fetchTransformedBilinear_pixelBounds<BlendTransformedBilinear>`.
fn pixel_bounds(l1: i32, l2: i32, v1: i32) -> (i32, i32) {
    if v1 < l1 {
        (l1, l1)
    } else if v1 >= l2 {
        (l2, l2)
    } else {
        (v1, v1 + 1)
    }
}

impl Texture<'_> {
    /// `canUseFastMatrixPath`.
    fn can_use_fast_matrix(&self, cx: f64, cy: f64, length: usize) -> bool {
        if !self.fast_matrix {
            return false;
        }
        let mut fx = (self.m21 * cy + self.m11 * cx + self.dx) * 65536.0;
        let mut fy = (self.m22 * cy + self.m12 * cx + self.dy) * 65536.0;
        let mut minc = fx.min(fy);
        let mut maxc = fx.max(fy);
        fx += (self.m11 * 65536.0).trunc() * length as f64;
        fy += (self.m12 * 65536.0).trunc() * length as f64;
        minc = minc.min(fx.min(fy));
        maxc = maxc.max(fx.max(fy));
        minc >= f64::from(i32::MIN) && maxc <= f64::from(i32::MAX)
    }

    fn texel(&self, row: i32, col: i32, oob: &mut bool) -> u32 {
        if row < 0 || col < 0 || row >= self.height || col >= self.width {
            *oob = true;
            return 0;
        }
        self.pixels[row as usize * self.width as usize + col as usize]
    }

    /// `fetchTransformedBilinear_fetcher<BlendTransformedBilinear, BPP32, uint>` for `fdy == 0`: the left/right texel pairs of
    /// the upper and lower row for `len` pixels.
    fn fetch_pairs(&self, len: usize, fx: i32, fy: i32, fdx: i32, oob: &mut bool) -> (Vec<u32>, Vec<u32>) {
        let (y1, y2) = pixel_bounds(0, self.height - 1, fy >> 16);
        let mut buf1 = vec![0u32; len * 2];
        let mut buf2 = vec![0u32; len * 2];
        let mut fx = fx;
        let mut i = 0usize;
        while i < len {
            let (x1, x2) = pixel_bounds(0, self.width - 1, fx >> 16);
            if x1 != x2 {
                break;
            }
            let (a, b) = (self.texel(y1, x1, oob), self.texel(y2, x1, oob));
            buf1[i * 2] = a;
            buf1[i * 2 + 1] = a;
            buf2[i * 2] = b;
            buf2[i * 2 + 1] = b;
            fx = fx.wrapping_add(fdx);
            i += 1;
        }
        let mut fast_len = len as i32;
        if fdx > 0 {
            fast_len = fast_len.min(((i64::from(self.width - 1) * 65536 - i64::from(fx)) / i64::from(fdx)) as i32);
        } else if fdx < 0 {
            fast_len = fast_len.min(((-i64::from(fx)) / i64::from(fdx)) as i32);
        }
        while (i as i32) < fast_len {
            let x = fx >> 16;
            buf1[i * 2] = self.texel(y1, x, oob);
            buf1[i * 2 + 1] = self.texel(y1, x + 1, oob);
            buf2[i * 2] = self.texel(y2, x, oob);
            buf2[i * 2 + 1] = self.texel(y2, x + 1, oob);
            fx = fx.wrapping_add(fdx);
            i += 1;
        }
        while i < len {
            let (x1, x2) = pixel_bounds(0, self.width - 1, fx >> 16);
            buf1[i * 2] = self.texel(y1, x1, oob);
            buf1[i * 2 + 1] = self.texel(y1, x2, oob);
            buf2[i * 2] = self.texel(y2, x1, oob);
            buf2[i * 2 + 1] = self.texel(y2, x2, oob);
            fx = fx.wrapping_add(fdx);
            i += 1;
        }
        (buf1, buf2)
    }

    /// `fetchTransformedBilinear64_uint32<BlendTransformedBilinear>` (fast matrix, `fdy == 0`, SSE2 interpolation) for the
    /// pixels `x .. x + length` of row `y`.
    fn fetch_bilinear64(&self, y: i32, x: i32, length: usize) -> Result<Vec<Rgba64>, String> {
        let cx = f64::from(x) + 0.5;
        let cy = f64::from(y) + 0.5;
        if !self.can_use_fast_matrix(cx, cy, length) {
            return Err("qpng: the texture matrix is outside the fast path (target far larger than the file)".to_string());
        }
        let fdx = (self.m11 * 65536.0) as i32;
        let fdy = (self.m12 * 65536.0) as i32;
        let mut fx = ((self.m21 * cy + self.m11 * cx + self.dx) * 65536.0) as i32;
        let mut fy = ((self.m22 * cy + self.m12 * cx + self.dy) * 65536.0) as i32;
        fx = fx.wrapping_sub(1 << 15);
        fy = fy.wrapping_sub(1 << 15);
        if fdy != 0 {
            return Err("qpng: rotated/sheared texture fetch is not modelled".to_string());
        }
        let mut out = Vec::with_capacity(length);
        let mut oob = false;
        let mut remaining = length;
        while remaining > 0 {
            let len = remaining.min(BUFFER_SIZE / 2);
            let disty = (fy & 0xffff) as u32;
            let (s1, s2) = self.fetch_pairs(len, fx, fy, fdx, &mut oob);
            let buf1 = convert_argb32_to_rgba64pm(&s1);
            let buf2 = if disty != 0 { convert_argb32_to_rgba64pm(&s2) } else { Vec::new() };
            for i in 0..len {
                let distx = (fx & 0xffff) as u32;
                let mut vt = [buf1[i * 2], buf1[i * 2 + 1]];
                if disty != 0 {
                    let (vidy, vdy) = ((0x10000 - disty) as u16, disty as u16);
                    for (k, t) in vt.iter_mut().enumerate() {
                        let b = buf2[i * 2 + k];
                        for c in 0..4 {
                            t[c] = mulhi(t[c], vidy).wrapping_add(mulhi(b[c], vdy));
                        }
                    }
                }
                let px = if distx != 0 {
                    let (vidx, vdx) = ((0x10000 - distx) as u16, distx as u16);
                    let mut r = [0u16; 4];
                    for (c, v) in r.iter_mut().enumerate() {
                        *v = mulhi(vt[0][c], vidx).wrapping_add(mulhi(vt[1][c], vdx));
                    }
                    r
                } else {
                    vt[0]
                };
                out.push(px);
                fx = fx.wrapping_add(fdx);
            }
            remaining -= len;
        }
        if oob {
            return Err("qpng: the bilinear fetch left the image (internal inconsistency)".to_string());
        }
        Ok(out)
    }
}

/// The destination `QImage` of `QImage::transformed`: `Format_ARGB32`, zero filled.
struct Dest {
    pixels: Vec<u32>,
    written: Vec<bool>,
    width: usize,
}

/// `handleSpans<BlendSrcGenericRGB64>` over `spans[c_start..c_end]` (one thread segment of `QT_THREAD_PARALLEL_FILLS`).
fn handle_spans(spans: &[Span], c_start: usize, c_end: usize, tex: &Texture<'_>, dest: &mut Dest) -> Result<(), String> {
    let mut coverage: u32 = 0;
    let mut c = c_start;
    while c < c_end {
        if spans[c].len == 0 {
            c += 1;
            continue;
        }
        let mut x = spans[c].x;
        let y = spans[c].y;
        let mut right = x + spans[c].len as i32;
        // compute length of adjacent spans
        let mut i = c + 1;
        while i < c_end && spans[i].y == y && spans[i].x == right {
            right += spans[i].len as i32;
            i += 1;
        }
        let mut length = (right - x) as usize;
        while length > 0 {
            let chunk = BUFFER_SIZE.min(length);
            length -= chunk;
            let process_x = x;
            let src = tex.fetch_bilinear64(y, process_x, chunk)?;
            // destination fetch: every destination pixel is still 0 (the spans of one rectangle never overlap), so SourceOver
            // leaves just the coverage-scaled source
            let mut dst: Vec<Rgba64> = vec![[0; 4]; chunk];
            let mut l = chunk as i32;
            let mut offset = 0usize;
            while l > 0 {
                if x == spans[c].x {
                    coverage = (u32::from(spans[c].coverage) * 256) >> 8; // const_alpha = 256 (opacity 1.0)
                }
                let right_s = spans[c].x + spans[c].len as i32;
                let len = l.min(right_s - x);
                for k in 0..len as usize {
                    let s = src[offset + k];
                    dst[offset + k] = if coverage == 255 { s } else { multiply_alpha65535(s, coverage * 257) };
                }
                l -= len;
                x += len;
                offset += len as usize;
                if x == right_s {
                    c += 1;
                }
            }
            let stored = store_argb32_from_rgba64pm(&dst);
            for (k, v) in stored.into_iter().enumerate() {
                let idx = y as usize * dest.width + process_x as usize + k;
                if dest.written[idx] {
                    return Err("qpng: overlapping spans (the compositing of non-empty destination pixels is not modelled)".to_string());
                }
                dest.written[idx] = true;
                dest.pixels[idx] = v;
            }
        }
    }
    Ok(())
}

/// `qBlendTexture` -> `blend_src_generic_rgb64` for one batch from the rasterizer, including `QT_THREAD_PARALLEL_FILLS`.
fn blend_texture(spans: &[Span], tex: &Texture<'_>, dest: &mut Dest) -> Result<(), String> {
    let count = spans.len() as i32;
    let segments = (count + 32) / 64;
    if segments > 1 {
        let mut c = 0;
        for i in 0..segments {
            let cn = (count - c) / (segments - i);
            handle_spans(spans, c as usize, (c + cn) as usize, tex, dest)?;
            c += cn;
        }
        Ok(())
    } else {
        handle_spans(spans, 0, count as usize, tex, dest)
    }
}

/// `QImage::scaled(dw x dh, IgnoreAspectRatio, SmoothTransformation)` of a `Format_ARGB32` image through the painter branch.
fn paint_scale(src: &[u32], sw: i32, sh: i32, dw: i32, dh: i32) -> Result<Vec<u32>, String> {
    let mat = Transform::from_scale(f64::from(dw) / f64::from(sw), f64::from(dh) / f64::from(sh));
    if mat.tx_type() > Tx::Scale {
        return Err("qpng: unexpected transform type".to_string());
    }
    // QSpanData::setupMatrix(copy, bilinear): "make sure we round off correctly in qdrawhelper.cpp"
    let mut delta = Transform::new();
    delta.translate(1.0 / 65536.0, 1.0 / 65536.0);
    let (inv, invertible) = delta.mul(&mat).inverted();
    if !invertible {
        return Err("qpng: singular transform".to_string());
    }
    let f1 = inv.m11() * inv.m11() + inv.m21() * inv.m21();
    let f2 = inv.m12() * inv.m12() + inv.m22() * inv.m22();
    let fast_matrix = inv.is_affine()
        && f1 < 1e4
        && f2 < 1e4
        && f1 > (1.0 / 65536.0)
        && f2 > (1.0 / 65536.0)
        && inv.dx().abs() < 1e4
        && inv.dy().abs() < 1e4;
    if inv.tx_type() <= Tx::Translate {
        return Err("qpng: untransformed blend is not part of the scaling branch".to_string());
    }
    let tex = Texture {
        pixels: src,
        width: sw,
        height: sh,
        m11: inv.m11(),
        m12: inv.m12(),
        m21: inv.m21(),
        m22: inv.m22(),
        dx: inv.dx(),
        dy: inv.dy(),
        fast_matrix,
    };
    let mut dest = Dest { pixels: vec![0; dw as usize * dh as usize], written: vec![false; dw as usize * dh as usize], width: dw as usize };

    // QRasterPaintEngine::drawImage(QRectF r = (0, 0, sw, sh), image, sr = r): the QT_FAST_SPANS branch with tx_noshear
    let (w, h) = (f64::from(sw), f64::from(sh));
    let (ax, ay) = mat.map((0.0 + 0.0) * 0.5, (0.0 + (0.0 + h)) * 0.5);
    let (bx, by) = mat.map(((0.0 + w) + (0.0 + w)) * 0.5, (0.0 + (0.0 + h)) * 0.5);
    let mut batches: Vec<Vec<Span>> = Vec::new();
    // `s->flags.tx_noshear = qt_scaleForTransform(..)`: for a pure scale it means "the same scale on both axes"
    let tx_noshear = fuzzy_compare(mat.m11().abs(), mat.m22().abs());
    let width = if tx_noshear { h / w } else { ((mat.m22() * h) / (mat.m11() * w)).abs() };
    rasterizer::rasterize_line((ax, ay), (bx, by), width, false, true, IRect { x: 0, y: 0, w: dw, h: dh }, &mut |spans: &[Span]| {
        batches.push(spans.to_vec());
    });
    for batch in &batches {
        blend_texture(batch, &tex, &mut dest)?;
    }
    Ok(dest.pixels)
}

/// Stage oracles against the real Qt (fixtures/store-*.bin, pm-*.bin, unpm-*.bin made by fixtures/harness/qstore.cpp through
/// `QImage::convertToFormat`, which runs the very SIMD templates the painter branch and `QPixmap::fromImage` use): the 64 bit store
/// (`store_argb32_from_rgba64pm`), the 8 bit premultiply and the 8 bit unpremultiply, rows of 1..11 pixels. They run only when the
/// environment variable `QPNG_STAGE_FIXTURES` names the directory holding the files.
#[cfg(test)]
mod stage_oracles {
    use super::*;

    const ROWS_PER_WIDTH: usize = 15_000;

    fn words(dir: &std::path::Path, name: &str) -> Vec<u32> {
        let raw = std::fs::read(dir.join(name)).unwrap_or_default();
        raw.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect()
    }

    fn fixtures_dir() -> Option<std::path::PathBuf> {
        let dir = std::env::var_os("QPNG_STAGE_FIXTURES");
        if dir.is_none() {
            println!("stage oracles skipped: QPNG_STAGE_FIXTURES is not set");
        }
        dir.map(std::path::PathBuf::from)
    }

    /// Calls `f(input row, qt row)` for every row; returns (rows, pixels, rows different).
    fn each_row(input: &[u32], expected: &[u32], mut f: impl FnMut(&[u32], &[u32]) -> bool) -> (usize, usize, usize) {
        assert!(!input.is_empty() && input.len() == expected.len(), "fixtures missing or inconsistent");
        let (mut pos, mut rows, mut wrong) = (0usize, 0usize, 0usize);
        for w in 1..=11usize {
            for _ in 0..ROWS_PER_WIDTH {
                if !f(&input[pos..pos + w], &expected[pos..pos + w]) {
                    wrong += 1;
                }
                pos += w;
                rows += 1;
            }
        }
        (rows, pos, wrong)
    }

    #[test]
    fn rgba64pm_to_argb32_store_equals_qt() {
        let Some(dir) = fixtures_dir() else { return };
        let input = std::fs::read(dir.join("store-in.bin")).unwrap_or_default();
        let px_in: Vec<Rgba64> = input
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| [u16::from_le_bytes([c[0], c[1]]), u16::from_le_bytes([c[2], c[3]]), u16::from_le_bytes([c[4], c[5]]), u16::from_le_bytes([c[6], c[7]])])
            .collect();
        let expected = words(&dir, "store-out.bin");
        assert!(!px_in.is_empty() && px_in.len() == expected.len(), "fixtures missing or inconsistent");
        let (mut pos, mut rows, mut wrong) = (0usize, 0usize, 0usize);
        for w in 1..=11usize {
            for _ in 0..ROWS_PER_WIDTH {
                if store_argb32_from_rgba64pm(&px_in[pos..pos + w]) != expected[pos..pos + w] {
                    wrong += 1;
                }
                pos += w;
                rows += 1;
            }
        }
        println!("stage oracle RGBA64PM->ARGB32 store: rows {rows}, pixels {pos}, rows different {wrong}");
        assert_eq!(wrong, 0);
    }

    #[test]
    fn argb32_premultiply_equals_qt() {
        let Some(dir) = fixtures_dir() else { return };
        let (rows, pixels, wrong) = each_row(&words(&dir, "pm-in.bin"), &words(&dir, "pm-out.bin"), |row, qt| {
            row.iter().map(|&p| premultiply8(p)).collect::<Vec<_>>() == qt
        });
        println!("stage oracle ARGB32->ARGB32PM: rows {rows}, pixels {pixels}, rows different {wrong}");
        assert_eq!(wrong, 0);
    }

    #[test]
    fn argb32pm_unpremultiply_equals_qt() {
        let Some(dir) = fixtures_dir() else { return };
        let (rows, pixels, wrong) = each_row(&words(&dir, "unpm-in.bin"), &words(&dir, "unpm-out.bin"), |row, qt| {
            let mut r = row.to_vec();
            unpremultiply_row(&mut r);
            r == qt
        });
        println!("stage oracle ARGB32PM->ARGB32: rows {rows}, pixels {pixels}, rows different {wrong}");
        assert_eq!(wrong, 0);
    }
}
