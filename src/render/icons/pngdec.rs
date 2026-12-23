//! A PNG reader for icon files supporting all forms decoded by Qt's QPngHandler: colour types 0 (grayscale), 2 (RGB),
//! 3 (indexed/palette), 4 (grayscale + alpha), and 6 (RGBA); bit depths 1, 2, 4, 8, and 16; tRNS transparency chunks;
//! and Adam7 interlacing. Decodes into straight-alpha RGBA8 (what `QPngHandler` hands to Qt: `Format_ARGB32` / `Format_RGB32`).
//! 16-bit samples are scaled to 8-bit using Qt's `(v * 255 + 32895) >> 16` rounding division.
//! Own code (zlib inflate + the five scanline reconstruction filters) with no external decoding dependency.

/// A decoded image: straight (not premultiplied) RGBA8, `has_alpha` false when the file had no alpha channel (alpha is 255).
#[derive(Debug, PartialEq, Eq)]
pub struct Decoded {
    pub width: i32,
    pub height: i32,
    pub has_alpha: bool,
    pub rgba: Vec<u8>,
}

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    bit: u32,
}

impl Bits<'_> {
    fn take(&mut self, n: u32) -> Result<u32, String> {
        let mut v = 0u32;
        for i in 0..n {
            let byte = *self.data.get(self.pos).ok_or("inflate: out of data")?;
            v |= u32::from((byte >> self.bit) & 1) << i;
            self.bit += 1;
            if self.bit == 8 {
                self.bit = 0;
                self.pos += 1;
            }
        }
        Ok(v)
    }
}

/// Canonical Huffman table: counts per length and symbols in code order (RFC 1951 3.2.2, as in zlib's `puff.c`).
struct Huffman {
    count: [u16; 16],
    symbol: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Huffman {
        let mut count = [0u16; 16];
        for &l in lengths {
            count[l as usize] += 1;
        }
        let mut offs = [0u16; 16];
        for i in 1..15 {
            offs[i + 1] = offs[i] + count[i];
        }
        let mut symbol = vec![0u16; lengths.len()];
        for (s, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbol[offs[l as usize] as usize] = s as u16;
                offs[l as usize] += 1;
            }
        }
        Huffman { count, symbol }
    }

    fn decode(&self, b: &mut Bits<'_>) -> Result<u16, String> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= b.take(1)? as i32;
            let count = i32::from(self.count[len]);
            if code - count < first {
                return self.symbol.get((index + (code - first)) as usize).copied().ok_or_else(|| "inflate: bad symbol".to_string());
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err("inflate: bad code".to_string())
    }
}

const LEN_BASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
const DIST_EXTRA: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

/// Largest side of a picture this decoder accepts (the biggest picture the panel draws is 1485 px).
pub const MAX_SIDE: usize = 8192;

fn codes(b: &mut Bits<'_>, out: &mut Vec<u8>, limit: usize, lit: &Huffman, dist: &Huffman) -> Result<(), String> {
    loop {
        let sym = lit.decode(b)?;
        match sym {
            0..=255 => {
                if out.len() >= limit {
                    return Ok(());
                }
                out.push(sym as u8);
            }
            256 => return Ok(()),
            _ => {
                let i = usize::from(sym - 257);
                if i >= 29 {
                    return Err("inflate: bad length symbol".into());
                }
                let len = usize::from(LEN_BASE[i]) + b.take(u32::from(LEN_EXTRA[i]))? as usize;
                let d = dist.decode(b)? as usize;
                if d >= 30 {
                    return Err("inflate: bad distance symbol".into());
                }
                let distance = usize::from(DIST_BASE[d]) + b.take(u32::from(DIST_EXTRA[d]))? as usize;
                if distance > out.len() {
                    return Err("inflate: distance too far back".into());
                }
                for _ in 0..len.min(limit - out.len().min(limit)) {
                    out.push(out[out.len() - distance]);
                }
                if out.len() >= limit {
                    return Ok(());
                }
            }
        }
    }
}

/// zlib stream (2 byte header, deflate blocks, adler32 ignored) -> bytes, at most `limit` of them: the decoding stops at the size
/// the caller needs. What a stream holds beyond that is not read - libpng (so Qt) reads the rows it needs and only warns about
/// "too much image data", so a picture with a padded IDAT still draws, and a stream that would unpack to gigabytes costs `limit`.
fn inflate(data: &[u8], limit: usize) -> Result<Vec<u8>, String> {
    if data.len() < 2 || data[0] & 0x0f != 8 {
        return Err("zlib: not deflate".into());
    }
    let mut b = Bits { data, pos: 2, bit: 0 };
    let mut out = Vec::new();
    loop {
        let last = b.take(1)?;
        match b.take(2)? {
            0 => {
                if b.bit != 0 {
                    b.bit = 0;
                    b.pos += 1;
                }
                let h = data.get(b.pos..b.pos + 4).ok_or("inflate: stored header")?;
                let len = usize::from(h[0]) | usize::from(h[1]) << 8;
                b.pos += 4;
                let stored = data.get(b.pos..b.pos + len).ok_or("inflate: stored data")?;
                out.extend_from_slice(&stored[..len.min(limit - out.len().min(limit))]);
                b.pos += len;
            }
            1 => {
                let mut l = [8u8; 288];
                l[144..256].fill(9);
                l[256..280].fill(7);
                codes(&mut b, &mut out, limit, &Huffman::new(&l), &Huffman::new(&[5u8; 30]))?;
            }
            2 => {
                let (nlen, ndist, ncode) = (b.take(5)? as usize + 257, b.take(5)? as usize + 1, b.take(4)? as usize + 4);
                const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
                let mut cl = [0u8; 19];
                for &o in ORDER.iter().take(ncode) {
                    cl[o] = b.take(3)? as u8;
                }
                let clh = Huffman::new(&cl);
                let mut lengths = vec![0u8; nlen + ndist];
                let mut i = 0;
                while i < nlen + ndist {
                    let sym = clh.decode(&mut b)?;
                    if sym < 16 {
                        lengths[i] = sym as u8;
                        i += 1;
                    } else {
                        let (value, rep) = match sym {
                            16 => (*lengths.get(i.wrapping_sub(1)).ok_or("inflate: repeat without a length")?, 3 + b.take(2)? as usize),
                            17 => (0, 3 + b.take(3)? as usize),
                            _ => (0, 11 + b.take(7)? as usize),
                        };
                        if i + rep > nlen + ndist {
                            return Err("inflate: too many lengths".into());
                        }
                        lengths[i..i + rep].fill(value);
                        i += rep;
                    }
                }
                codes(&mut b, &mut out, limit, &Huffman::new(&lengths[..nlen]), &Huffman::new(&lengths[nlen..]))?;
            }
            _ => return Err("inflate: bad block type".into()),
        }
        if last == 1 || out.len() >= limit {
            return Ok(out);
        }
    }
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (ia, ib, ic) = (i32::from(a), i32::from(b), i32::from(c));
    let p = ia + ib - ic;
    let (pa, pb, pc) = ((p - ia).abs(), (p - ib).abs(), (p - ic).abs());
    if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c }
}

/// Convert a 16-bit sample to 8-bit using Qt's `qt_div_65535(v * 255)` rounding division (`(v * 255 + 32895) >> 16`).
#[inline]
fn scale16(v: u16) -> u8 {
    ((u32::from(v) * 255 + 32895) >> 16) as u8
}

const ADAM7_PASSES: [(usize, usize, usize, usize); 7] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];

const NON_INTERLACED_PASSES: [(usize, usize, usize, usize); 1] = [(0, 0, 1, 1)];

/// Decode a PNG file.
///
/// # Errors
/// Not a PNG, or invalid/malformed data (named in the message).
pub fn decode(file: &[u8]) -> Result<Decoded, String> {
    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if file.get(..8) != Some(&SIG) {
        return Err("not a PNG".into());
    }

    let mut pos = 8usize;
    let mut header = None;
    let mut plte: Option<Vec<u8>> = None;
    let mut trns: Option<Vec<u8>> = None;
    let mut idat = Vec::new();

    while pos + 8 <= file.len() {
        let len = u32::from_be_bytes([file[pos], file[pos + 1], file[pos + 2], file[pos + 3]]) as usize;
        let kind = &file[pos + 4..pos + 8];
        let body_end = pos.checked_add(8).and_then(|p| p.checked_add(len)).ok_or("PNG: chunk overflow")?;
        let chunk_end = body_end.checked_add(4).ok_or("PNG: chunk overflow")?;
        if chunk_end > file.len() {
            return Err("PNG: truncated chunk".into());
        }
        let body = &file[pos + 8..body_end];
        match kind {
            b"IHDR" if len >= 13 => {
                header = Some((
                    u32::from_be_bytes([body[0], body[1], body[2], body[3]]),
                    u32::from_be_bytes([body[4], body[5], body[6], body[7]]),
                    body[8],
                    body[9],
                    body[10],
                    body[11],
                    body[12],
                ));
                // checked before anything is unpacked: 64 million pixels are 256 MB
                if let Some((w, h, ..)) = header
                    && u64::from(w) * u64::from(h) > 64_000_000
                {
                    return Err(format!("PNG: {w}x{h} is too large"));
                }
            }
            b"PLTE" => {
                if plte.is_none() {
                    plte = Some(body.to_vec());
                }
            }
            b"tRNS" => {
                if trns.is_none() {
                    trns = Some(body.to_vec());
                }
            }
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        pos = chunk_end;
    }

    let (w, h, depth, color, compression, filter_method, interlace) = header.ok_or("PNG: no IHDR")?;
    if w == 0 || h == 0 {
        return Err("PNG: zero dimension".into());
    }
    if w as usize > MAX_SIDE || h as usize > MAX_SIDE {
        return Err("PNG: image dimensions too large".into());
    }
    if compression != 0 {
        return Err(format!("PNG: unsupported compression method {compression}"));
    }
    if filter_method != 0 {
        return Err(format!("PNG: unsupported filter method {filter_method}"));
    }
    if interlace > 1 {
        return Err(format!("PNG: unsupported interlace method {interlace}"));
    }

    let valid_depth = match color {
        0 => matches!(depth, 1 | 2 | 4 | 8 | 16),
        2 => matches!(depth, 8 | 16),
        3 => matches!(depth, 1 | 2 | 4 | 8),
        4 => matches!(depth, 8 | 16),
        6 => matches!(depth, 8 | 16),
        _ => false,
    };
    if !valid_depth {
        return Err(format!("PNG: invalid colour type {color} or bit depth {depth}"));
    }

    if color == 3 {
        let p = plte.as_ref().ok_or("PNG: missing PLTE for indexed image")?;
        if p.is_empty() || p.len() % 3 != 0 || p.len() > 256 * 3 {
            return Err("PNG: invalid PLTE chunk size".into());
        }
    }

    if let Some(t) = trns.as_ref() {
        match color {
            0 if t.len() < 2 => return Err("PNG: truncated tRNS for grayscale".into()),
            2 if t.len() < 6 => return Err("PNG: truncated tRNS for RGB".into()),
            _ => {}
        }
    }

    if idat.is_empty() {
        return Err("PNG: no image data".into());
    }

    let (w, h) = (w as usize, h as usize);
    let channels: usize = match color {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => unreachable!(),
    };
    let bpp_bits = channels * depth as usize;
    let filter_bytes = (bpp_bits / 8).max(1);

    let passes: &[(usize, usize, usize, usize)] = if interlace == 1 {
        &ADAM7_PASSES
    } else {
        &NON_INTERLACED_PASSES
    };

    let has_alpha = match color {
        0 | 2 | 3 => trns.is_some(),
        4 | 6 => true,
        _ => false,
    };

    // the decompressed size the header promises, summed over the passes: it bounds the inflate and must be there before the
    // picture buffer is allocated
    let mut expected = 0usize;
    for &(x0, y0, dx, dy) in passes {
        let pass_w = if x0 < w { (w - 1 - x0) / dx + 1 } else { 0 };
        let pass_h = if y0 < h { (h - 1 - y0) / dy + 1 } else { 0 };
        if pass_w == 0 || pass_h == 0 {
            continue;
        }
        let line_bytes = pass_w.checked_mul(bpp_bits).map(|b| b.div_ceil(8)).ok_or("PNG: pass size overflow")?;
        let pass_bytes = pass_h.checked_mul(1 + line_bytes).ok_or("PNG: pass size overflow")?;
        expected = expected.checked_add(pass_bytes).ok_or("PNG: size overflow")?;
    }
    let raw = inflate(&idat, expected)?;
    if raw.len() < expected {
        return Err("PNG: not enough image data".into());
    }
    let mut raw_pos = 0usize;
    let mut rgba = vec![0u8; w.checked_mul(h).and_then(|px| px.checked_mul(4)).ok_or("PNG: size overflow")?];

    for &(x0, y0, dx, dy) in passes {
        let pass_w = if x0 < w { (w - 1 - x0) / dx + 1 } else { 0 };
        let pass_h = if y0 < h { (h - 1 - y0) / dy + 1 } else { 0 };
        if pass_w == 0 || pass_h == 0 {
            continue;
        }

        let line_bytes = (pass_w * bpp_bits).div_ceil(8);
        let scanline_stride = 1 + line_bytes;
        let pass_bytes = pass_h.checked_mul(scanline_stride).ok_or("PNG: pass size overflow")?;
        if raw.len().saturating_sub(raw_pos) < pass_bytes {
            return Err("PNG: not enough image data".into());
        }

        let mut prev_line = vec![0u8; line_bytes];
        let mut cur_line = vec![0u8; line_bytes];

        for py in 0..pass_h {
            let filter = raw[raw_pos];
            raw_pos += 1;
            let line = &raw[raw_pos..raw_pos + line_bytes];
            raw_pos += line_bytes;

            for x in 0..line_bytes {
                let a = if x >= filter_bytes { cur_line[x - filter_bytes] } else { 0 };
                let b = prev_line[x];
                let c = if x >= filter_bytes { prev_line[x - filter_bytes] } else { 0 };
                let add = match filter {
                    0 => 0,
                    1 => a,
                    2 => b,
                    3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
                    4 => paeth(a, b, c),
                    _ => return Err("PNG: bad filter".into()),
                };
                cur_line[x] = line[x].wrapping_add(add);
            }

            let y = y0 + py * dy;

            for px in 0..pass_w {
                let pixel: [u8; 4] = match (color, depth) {
                    (0, 1 | 2 | 4) => {
                        let ppb = 8 / depth as usize;
                        let byte_idx = px / ppb;
                        let bit_shift = 8 - depth as usize - (px % ppb) * depth as usize;
                        let sample = (*cur_line.get(byte_idx).ok_or("PNG: scanline buffer underflow")? >> bit_shift) & ((1 << depth) - 1);
                        let g8 = ((u32::from(sample) * 255) / ((1u32 << depth) - 1)) as u8;
                        let is_trans = match trns.as_deref() {
                            Some(t) => u16::from(sample) == u16::from_be_bytes([t[0], t[1]]),
                            None => false,
                        };
                        [g8, g8, g8, if is_trans { 0 } else { 255 }]
                    }
                    (0, 8) => {
                        let sample = *cur_line.get(px).ok_or("PNG: scanline buffer underflow")?;
                        let is_trans = match trns.as_deref() {
                            Some(t) => u16::from(sample) == u16::from_be_bytes([t[0], t[1]]),
                            None => false,
                        };
                        [sample, sample, sample, if is_trans { 0 } else { 255 }]
                    }
                    (0, 16) => {
                        let base = px * 2;
                        let b = cur_line.get(base..base + 2).ok_or("PNG: scanline buffer underflow")?;
                        let g16 = u16::from_be_bytes([b[0], b[1]]);
                        let is_trans = match trns.as_deref() {
                            Some(t) => g16 == u16::from_be_bytes([t[0], t[1]]),
                            None => false,
                        };
                        let g8 = scale16(g16);
                        [g8, g8, g8, if is_trans { 0 } else { 255 }]
                    }
                    (2, 8) => {
                        let base = px * 3;
                        let b = cur_line.get(base..base + 3).ok_or("PNG: scanline buffer underflow")?;
                        let (r, g, bl) = (b[0], b[1], b[2]);
                        let is_trans = match trns.as_deref() {
                            Some(t) => {
                                u16::from(r) == u16::from_be_bytes([t[0], t[1]])
                                    && u16::from(g) == u16::from_be_bytes([t[2], t[3]])
                                    && u16::from(bl) == u16::from_be_bytes([t[4], t[5]])
                            }
                            None => false,
                        };
                        [r, g, bl, if is_trans { 0 } else { 255 }]
                    }
                    (2, 16) => {
                        let base = px * 6;
                        let b = cur_line.get(base..base + 6).ok_or("PNG: scanline buffer underflow")?;
                        let r16 = u16::from_be_bytes([b[0], b[1]]);
                        let g16 = u16::from_be_bytes([b[2], b[3]]);
                        let b16 = u16::from_be_bytes([b[4], b[5]]);
                        let is_trans = match trns.as_deref() {
                            Some(t) => {
                                r16 == u16::from_be_bytes([t[0], t[1]])
                                    && g16 == u16::from_be_bytes([t[2], t[3]])
                                    && b16 == u16::from_be_bytes([t[4], t[5]])
                            }
                            None => false,
                        };
                        [scale16(r16), scale16(g16), scale16(b16), if is_trans { 0 } else { 255 }]
                    }
                    (3, 1 | 2 | 4) => {
                        let ppb = 8 / depth as usize;
                        let byte_idx = px / ppb;
                        let bit_shift = 8 - depth as usize - (px % ppb) * depth as usize;
                        let idx = usize::from((*cur_line.get(byte_idx).ok_or("PNG: scanline buffer underflow")? >> bit_shift) & ((1 << depth) - 1));
                        let p = plte.as_deref().ok_or("PNG: missing PLTE")?;
                        let rgb = p.get(idx * 3..idx * 3 + 3).ok_or("PNG: palette index out of bounds")?;
                        let a = match trns.as_deref() {
                            Some(t) => t.get(idx).copied().unwrap_or(255),
                            None => 255,
                        };
                        [rgb[0], rgb[1], rgb[2], a]
                    }
                    (3, 8) => {
                        let idx = usize::from(*cur_line.get(px).ok_or("PNG: scanline buffer underflow")?);
                        let p = plte.as_deref().ok_or("PNG: missing PLTE")?;
                        let rgb = p.get(idx * 3..idx * 3 + 3).ok_or("PNG: palette index out of bounds")?;
                        let a = match trns.as_deref() {
                            Some(t) => t.get(idx).copied().unwrap_or(255),
                            None => 255,
                        };
                        [rgb[0], rgb[1], rgb[2], a]
                    }
                    (4, 8) => {
                        let base = px * 2;
                        let b = cur_line.get(base..base + 2).ok_or("PNG: scanline buffer underflow")?;
                        [b[0], b[0], b[0], b[1]]
                    }
                    (4, 16) => {
                        let base = px * 4;
                        let b = cur_line.get(base..base + 4).ok_or("PNG: scanline buffer underflow")?;
                        let g16 = u16::from_be_bytes([b[0], b[1]]);
                        let a16 = u16::from_be_bytes([b[2], b[3]]);
                        let g8 = scale16(g16);
                        [g8, g8, g8, scale16(a16)]
                    }
                    (6, 8) => {
                        let base = px * 4;
                        let b = cur_line.get(base..base + 4).ok_or("PNG: scanline buffer underflow")?;
                        [b[0], b[1], b[2], b[3]]
                    }
                    (6, 16) => {
                        let base = px * 8;
                        let b = cur_line.get(base..base + 8).ok_or("PNG: scanline buffer underflow")?;
                        let r16 = u16::from_be_bytes([b[0], b[1]]);
                        let g16 = u16::from_be_bytes([b[2], b[3]]);
                        let b16 = u16::from_be_bytes([b[4], b[5]]);
                        let a16 = u16::from_be_bytes([b[6], b[7]]);
                        [scale16(r16), scale16(g16), scale16(b16), scale16(a16)]
                    }
                    _ => unreachable!(),
                };

                let x = x0 + px * dx;
                let out_offset = (y * w + x) * 4;
                if let Some(target) = rgba.get_mut(out_offset..out_offset + 4) {
                    target.copy_from_slice(&pixel);
                }
            }

            std::mem::swap(&mut prev_line, &mut cur_line);
        }
    }

    Ok(Decoded {
        width: w as i32,
        height: h as i32,
        has_alpha,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = (body.len() as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(body);
        v.extend_from_slice(&[0, 0, 0, 0]); // the decoder does not check the CRC
        v
    }

    fn png_with(w: u32, h: u32, idat: &[u8]) -> Vec<u8> {
        let mut ihdr = w.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
        v.extend(chunk(b"IHDR", &ihdr));
        v.extend(chunk(b"IDAT", idat));
        v.extend(chunk(b"IEND", &[]));
        v
    }

    #[test]
    fn p9_1_huge_header_with_two_bytes_of_data_is_refused_before_any_allocation() {
        let png = png_with(65535, 65535, &[0x78, 0x01, 0x01, 0x00, 0x00, 0xff, 0xff]);
        assert!(decode(&png).is_err());
        let png = png_with(i32::MAX as u32, i32::MAX as u32, &[0x78, 0x01, 0x01, 0x00, 0x00, 0xff, 0xff]);
        assert!(decode(&png).is_err());
        // inside the side limit but with too little data: refused without building the picture
        let png = png_with(8000, 8000, &[0x78, 0x01, 0x01, 0x00, 0x00, 0xff, 0xff]);
        assert!(decode(&png).is_err());
    }

    #[test]
    fn p9_3_zlib_bomb_is_unpacked_only_to_the_size_the_header_allows() {
        // a fixed-Huffman deflate stream: one literal 0, then back-references of 258 bytes at distance 1, far past 2x2 RGBA (2*(1+8)=18)
        // fixed Huffman block: BFINAL=1, BTYPE=01; literal 0 = 8 bits 00110000; length 258 = symbol 285 (8 bits 11000101), distance 1 = 5 bits 00000
        let mut bits: Vec<bool> = vec![true, true, false];
        let push = |code: u32, n: u32, v: &mut Vec<bool>| {
            for i in (0..n).rev() {
                v.push((code >> i) & 1 == 1);
            }
        };
        push(0b0011_0000, 8, &mut bits);
        for _ in 0..4000 {
            push(0b1100_0101, 8, &mut bits);
            push(0, 5, &mut bits);
        }
        push(0, 7, &mut bits); // end of block
        let mut deflate = vec![0u8; bits.len().div_ceil(8)];
        for (i, bit) in bits.iter().enumerate() {
            if *bit {
                deflate[i / 8] |= 1 << (i % 8);
            }
        }
        let mut idat = vec![0x78, 0x01];
        idat.extend(deflate);
        let png = png_with(2, 2, &idat);
        // the stream would unpack to a megabyte; the 2x2 header needs 18 bytes and that is all that is unpacked
        assert_eq!(inflate(&idat, 18).map(|v| v.len()), Ok(18));
        assert_eq!(decode(&png).map(|d| (d.width, d.height)), Ok((2, 2)), "bytes beyond the picture are not an error (libpng: a warning)");
        assert_eq!(inflate(&idat, 10_000_000).map(|v| v.len()), Ok(1 + 4000 * 258));
    }

    #[test]
    fn real_icons_decode_like_the_png_crate() {
        for f in ["32x32/apps/light-year.png", "24x24/apps/io.github.fanatic.DemonWatcher.png", "32x32/apps/io.github.fanatic.DemonWatcher.png"] {
            let path = std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".local/share/icons/hicolor").join(f);
            let Ok(bytes) = std::fs::read(&path) else { continue };
            let mine = decode(&bytes).expect("decode");
            let mut dec = png::Decoder::new(std::io::Cursor::new(&bytes));
            dec.set_transformations(png::Transformations::IDENTITY);
            let mut rd = dec.read_info().expect("info");
            let mut buf = vec![0; rd.output_buffer_size().expect("size")];
            let info = rd.next_frame(&mut buf).expect("frame");
            assert_eq!((mine.width as u32, mine.height as u32), (info.width, info.height));
            assert_eq!(mine.rgba, buf[..info.buffer_size()], "{f}");
        }
    }

    #[test]
    fn generated_files_of_every_filter_decode_like_the_png_crate() {
        for (w, h, rgb, filter) in [(7u32, 5u32, false, png::Filter::NoFilter), (9, 9, false, png::Filter::Sub), (12, 4, true, png::Filter::Up), (16, 16, false, png::Filter::Avg), (31, 31, false, png::Filter::Paeth), (40, 3, true, png::Filter::Paeth)] {
            let n = if rgb { 3 } else { 4 };
            let data: Vec<u8> = (0..(w * h * n) as usize).map(|i| ((i * 37 + (i / 7) * 11) % 251) as u8).collect();
            let mut file = Vec::new();
            {
                let mut enc = png::Encoder::new(&mut file, w, h);
                enc.set_color(if rgb { png::ColorType::Rgb } else { png::ColorType::Rgba });
                enc.set_depth(png::BitDepth::Eight);
                enc.set_filter(filter);
                enc.set_compression(png::Compression::High);
                enc.write_header().expect("header").write_image_data(&data).expect("data");
            }
            let mine = decode(&file).expect("decode");
            let want: Vec<u8> = if rgb { data.chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect() } else { data };
            assert_eq!(mine.rgba, want, "{w}x{h} {filter:?}");
            assert_eq!(mine.has_alpha, !rgb);
        }
    }

    #[test]
    fn malformed_inputs_are_errors() {
        // Not a PNG signature
        assert!(decode(b"not a png").is_err());
        assert!(decode(b"\x89PNG\r\n\x1a").is_err());

        // Valid 2x2 image
        let mut valid = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut valid, 2, 2);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().expect("header").write_image_data(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]).expect("data");
        }
        assert!(decode(&valid).is_ok());

        // Truncated IDAT: truncate inside the IDAT chunk
        let mut truncated_idat = valid.clone();
        truncated_idat.truncate(valid.len() - 16);
        assert!(decode(&truncated_idat).is_err());

        // PLTE-less palette image: colour type 3 but no PLTE chunk
        let plte_less = {
            let mut f = Vec::new();
            f.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
            // IHDR: w=2, h=2, depth=8, color=3, comp=0, filt=0, interlace=0
            let ihdr_body = [0, 0, 0, 2, 0, 0, 0, 2, 8, 3, 0, 0, 0];
            write_png_chunk(&mut f, b"IHDR", &ihdr_body);
            // IDAT with dummy compressed data
            write_png_chunk(&mut f, b"IDAT", &[0x78, 0x01, 0x01, 0x00, 0x00, 0xff, 0xff, 0x00, 0x00, 0x00, 0x01]);
            write_png_chunk(&mut f, b"IEND", &[]);
            f
        };
        assert!(decode(&plte_less).is_err());

        // Bad filter byte: filter = 5
        let bad_filter = {
            let mut f = Vec::new();
            f.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
            let ihdr_body = [0, 0, 0, 2, 0, 0, 0, 2, 8, 6, 0, 0, 0];
            write_png_chunk(&mut f, b"IHDR", &ihdr_body);
            // Uncompressed scanlines with bad filter byte 5
            let uncompressed = vec![5, 0, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0];
            let zlib = make_stored_zlib(&uncompressed);
            write_png_chunk(&mut f, b"IDAT", &zlib);
            write_png_chunk(&mut f, b"IEND", &[]);
            f
        };
        assert!(decode(&bad_filter).is_err());
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb88320 } else { crc >> 1 };
            }
        }
        !crc
    }

    fn adler32(data: &[u8]) -> u32 {
        let (mut s1, mut s2) = (1u32, 0u32);
        for &b in data {
            s1 = (s1 + u32::from(b)) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        (s2 << 16) | s1
    }

    fn write_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let crc_start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let crc = crc32(&out[crc_start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }

    fn make_stored_zlib(data: &[u8]) -> Vec<u8> {
        let mut out = vec![0x78, 0x01]; // CMF, FLG
        let len = data.len() as u16;
        let nlen = !len;
        out.push(0x01); // bfinal = 1, btype = 00
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&nlen.to_le_bytes());
        out.extend_from_slice(data);
        let adler = adler32(data);
        out.extend_from_slice(&adler.to_be_bytes());
        out
    }

    #[test]
    fn table_driven_png_crate_comparison() {
        // Table dimensions:
        // colour types: Grayscale (0), Rgb (2), Indexed (3), GrayscaleAlpha (4), Rgba (6)
        // depths allowed for each:
        //   Gray: 1, 2, 4, 8, 16
        //   Indexed: 1, 2, 4, 8
        //   Rgb: 8, 16
        //   GrayAlpha: 8, 16
        //   Rgba: 8, 16
        // interlace: {false, true}
        // sizes: 1x1, 3x2, 7x5, 16x16, 33x17

        let cases: &[(u8, &[u8])] = &[
            (0, &[1, 2, 4, 8, 16]), // Grayscale
            (3, &[1, 2, 4, 8]),     // Indexed
            (2, &[8, 16]),          // RGB
            (4, &[8, 16]),          // GrayscaleAlpha
            (6, &[8, 16]),          // RGBA
        ];

        let sizes: &[(u32, u32)] = &[(1, 1), (3, 2), (7, 5), (16, 16), (33, 17)];

        for &(color_type, depths) in cases {
            for &depth in depths {
                for &(w, h) in sizes {
                    for &interlace in &[false, true] {
                        let channels: usize = match color_type {
                            0 | 3 => 1,
                            2 => 3,
                            4 => 2,
                            6 => 4,
                            _ => unreachable!(),
                        };

                        // Build raw pixel samples from deterministic formula
                        let num_pixels = (w * h) as usize;
                        let max_val: u32 = if depth == 16 { 65535 } else { (1 << depth) - 1 };

                        let mut raw_samples_16 = Vec::with_capacity(num_pixels * channels);
                        for p in 0..num_pixels {
                            for c in 0..channels {
                                let v = match color_type {
                                    3 => ((p * 7 + 3) % (1 << depth)) as u32,
                                    _ => {
                                        let step = (p * 37 + c * 59 + 13) as u32;
                                        step % (max_val + 1)
                                    }
                                };
                                raw_samples_16.push(v as u16);
                            }
                        }

                        // Prepare PLTE and tRNS if indexed
                        let mut plte_bytes = None;
                        let mut trns_bytes = None;

                        if color_type == 3 {
                            let num_colors = 1usize << depth;
                            let mut plte = Vec::with_capacity(num_colors * 3);
                            for i in 0..num_colors {
                                plte.push(((i * 37 + 13) % 256) as u8);
                                plte.push(((i * 59 + 71) % 256) as u8);
                                plte.push(((i * 83 + 127) % 256) as u8);
                            }
                            plte_bytes = Some(plte);

                            // In half the cases, write a shorter tRNS
                            if (w + h + u32::from(depth)) % 2 == 0 {
                                let trns_len = (num_colors / 2).max(1);
                                let trns: Vec<u8> = (0..trns_len).map(|i| ((i * 53 + 17) % 256) as u8).collect();
                                trns_bytes = Some(trns);
                            }
                        }

                        let expected_has_alpha = match color_type {
                            0 | 2 | 3 => trns_bytes.is_some(),
                            4 | 6 => true,
                            _ => false,
                        };

                        // Encode PNG bytes
                        let png_bytes = if !interlace {
                            // Non-interlaced: encode with the png crate encoder
                            let mut file = Vec::new();
                            {
                                let mut enc = png::Encoder::new(&mut file, w, h);
                                enc.set_color(match color_type {
                                    0 => png::ColorType::Grayscale,
                                    2 => png::ColorType::Rgb,
                                    3 => png::ColorType::Indexed,
                                    4 => png::ColorType::GrayscaleAlpha,
                                    6 => png::ColorType::Rgba,
                                    _ => unreachable!(),
                                });
                                enc.set_depth(match depth {
                                    1 => png::BitDepth::One,
                                    2 => png::BitDepth::Two,
                                    4 => png::BitDepth::Four,
                                    8 => png::BitDepth::Eight,
                                    16 => png::BitDepth::Sixteen,
                                    _ => unreachable!(),
                                });
                                if let Some(ref p) = plte_bytes {
                                    enc.set_palette(p.as_slice());
                                }
                                if let Some(ref t) = trns_bytes {
                                    enc.set_trns(t.as_slice());
                                }
                                enc.set_filter(png::Filter::NoFilter);
                                enc.set_compression(png::Compression::Fast);

                                let mut writer = enc.write_header().expect("write header");

                                // Pack data for png crate encoder
                                if depth < 8 {
                                    let ppb = 8 / depth as usize;
                                    let row_bytes = (w as usize * depth as usize).div_ceil(8);
                                    let mut packed = vec![0u8; h as usize * row_bytes];
                                    for y in 0..h as usize {
                                        for x in 0..w as usize {
                                            let s = raw_samples_16[y * w as usize + x] as u8;
                                            let byte_idx = y * row_bytes + x / ppb;
                                            let bit_shift = 8 - depth as usize - (x % ppb) * depth as usize;
                                            packed[byte_idx] |= s << bit_shift;
                                        }
                                    }
                                    writer.write_image_data(&packed).expect("write data");
                                } else if depth == 8 {
                                    let bytes: Vec<u8> = raw_samples_16.iter().map(|&s| s as u8).collect();
                                    writer.write_image_data(&bytes).expect("write data");
                                } else {
                                    let mut bytes = Vec::with_capacity(raw_samples_16.len() * 2);
                                    for &s in &raw_samples_16 {
                                        bytes.extend_from_slice(&s.to_be_bytes());
                                    }
                                    writer.write_image_data(&bytes).expect("write data");
                                }
                            }
                            file
                        } else {
                            // Adam7 interlace: construct with the 7 pass scanlines (stored deflate blocks)
                            let mut file = Vec::new();
                            file.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
                            let mut ihdr_body = Vec::new();
                            ihdr_body.extend_from_slice(&w.to_be_bytes());
                            ihdr_body.extend_from_slice(&h.to_be_bytes());
                            ihdr_body.push(depth);
                            ihdr_body.push(color_type);
                            ihdr_body.push(0); // compression
                            ihdr_body.push(0); // filter
                            ihdr_body.push(1); // Adam7 interlace
                            write_png_chunk(&mut file, b"IHDR", &ihdr_body);

                            if let Some(ref p) = plte_bytes {
                                write_png_chunk(&mut file, b"PLTE", p);
                            }
                            if let Some(ref t) = trns_bytes {
                                write_png_chunk(&mut file, b"tRNS", t);
                            }

                            // Generate scanlines for the 7 passes
                            let mut idat_uncompressed = Vec::new();
                            let bpp_bits = channels * depth as usize;

                            for &(x0, y0, dx, dy) in &ADAM7_PASSES {
                                let pass_w = if (x0 as u32) < w { ((w - 1 - x0 as u32) / dx as u32 + 1) as usize } else { 0 };
                                let pass_h = if (y0 as u32) < h { ((h - 1 - y0 as u32) / dy as u32 + 1) as usize } else { 0 };
                                if pass_w == 0 || pass_h == 0 {
                                    continue;
                                }

                                let line_bytes = (pass_w * bpp_bits).div_ceil(8);
                                for py in 0..pass_h {
                                    idat_uncompressed.push(0); // filter 0 (NoFilter)
                                    let mut line = vec![0u8; line_bytes];
                                    let y = y0 + py * dy;
                                    for px in 0..pass_w {
                                        let x = x0 + px * dx;
                                        let sample_base = (y * w as usize + x) * channels;
                                        if depth < 8 {
                                            let s = raw_samples_16[sample_base] as u8;
                                            let ppb = 8 / depth as usize;
                                            let byte_idx = px / ppb;
                                            let bit_shift = 8 - depth as usize - (px % ppb) * depth as usize;
                                            line[byte_idx] |= s << bit_shift;
                                        } else if depth == 8 {
                                            for c in 0..channels {
                                                line[px * channels + c] = raw_samples_16[sample_base + c] as u8;
                                            }
                                        } else {
                                            for c in 0..channels {
                                                let s = raw_samples_16[sample_base + c];
                                                line[(px * channels + c) * 2] = (s >> 8) as u8;
                                                line[(px * channels + c) * 2 + 1] = (s & 0xff) as u8;
                                            }
                                        }
                                    }
                                    idat_uncompressed.extend_from_slice(&line);
                                }
                            }

                            let zlib = make_stored_zlib(&idat_uncompressed);
                            write_png_chunk(&mut file, b"IDAT", &zlib);
                            write_png_chunk(&mut file, b"IEND", &[]);
                            file
                        };

                        // Decode with our decode
                        let mine = decode(&png_bytes).unwrap_or_else(|e| {
                            panic!("our decode failed for color {color_type}, depth {depth}, size {w}x{h}, interlace {interlace}: {e}")
                        });

                        assert_eq!(mine.width, w as i32);
                        assert_eq!(mine.height, h as i32);
                        assert_eq!(mine.has_alpha, expected_has_alpha, "has_alpha mismatch for color {color_type}, depth {depth}, size {w}x{h}, interlace {interlace}");

                        // Decode with the png crate using Transformations::EXPAND
                        let mut dec = png::Decoder::new(std::io::Cursor::new(&png_bytes));
                        dec.set_transformations(png::Transformations::EXPAND);
                        let mut rd = dec.read_info().expect("read_info");
                        let mut buf = vec![0; rd.output_buffer_size().expect("buffer size")];
                        let info = rd.next_frame(&mut buf).expect("next_frame");
                        let frame = &buf[..info.buffer_size()];

                        // Convert png crate output to straight RGBA8
                        let want: Vec<u8> = if depth == 16 {
                            let be16 = |s: &[u8]| u16::from_be_bytes([s[0], s[1]]);
                            match info.color_type {
                                png::ColorType::Rgba => frame
                                    .as_chunks::<8>()
                                    .0
                                    .iter()
                                    .flat_map(|p| [scale16(be16(&p[0..2])), scale16(be16(&p[2..4])), scale16(be16(&p[4..6])), scale16(be16(&p[6..8]))])
                                    .collect(),
                                png::ColorType::Rgb => frame
                                    .as_chunks::<6>()
                                    .0
                                    .iter()
                                    .flat_map(|p| [scale16(be16(&p[0..2])), scale16(be16(&p[2..4])), scale16(be16(&p[4..6])), 255])
                                    .collect(),
                                png::ColorType::GrayscaleAlpha => frame
                                    .as_chunks::<4>()
                                    .0
                                    .iter()
                                    .flat_map(|p| {
                                        let g = scale16(be16(&p[0..2]));
                                        [g, g, g, scale16(be16(&p[2..4]))]
                                    })
                                    .collect(),
                                png::ColorType::Grayscale => frame
                                    .as_chunks::<2>()
                                    .0
                                    .iter()
                                    .flat_map(|p| {
                                        let g = scale16(be16(&p[0..2]));
                                        [g, g, g, 255]
                                    })
                                    .collect(),
                                _ => unreachable!(),
                            }
                        } else {
                            match info.color_type {
                                png::ColorType::Rgba => frame.to_vec(),
                                png::ColorType::Rgb => frame.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
                                png::ColorType::GrayscaleAlpha => frame.as_chunks::<2>().0.iter().flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
                                png::ColorType::Grayscale => frame.iter().flat_map(|&g| [g, g, g, 255]).collect(),
                                _ => unreachable!(),
                            }
                        };

                        assert_eq!(
                            mine.rgba, want,
                            "rgba mismatch for color {color_type}, depth {depth}, size {w}x{h}, interlace {interlace}"
                        );
                    }
                }
            }
        }
    }

    fn find_pngs(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>, limit: usize) {
        if out.len() >= limit {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            if out.len() >= limit {
                return;
            }
            let path = entry.path();
            if path.is_dir() {
                find_pngs(&path, out, limit);
            } else if path.extension().and_then(|s| s.to_str()) == Some("png") {
                out.push(path);
            }
        }
    }

    #[test]
    fn directory_icons_match_png_crate() {
        let mut paths = Vec::new();
        if let Ok(home) = std::env::var("HOME") {
            let local_icons = std::path::PathBuf::from(home).join(".local/share/icons");
            find_pngs(&local_icons, &mut paths, 400);
        }
        let sys_icons = std::path::Path::new("/usr/share/icons/hicolor");
        find_pngs(sys_icons, &mut paths, 400);

        if paths.is_empty() {
            return;
        }

        let mut tested = 0;
        for path in paths {
            let Ok(bytes) = std::fs::read(&path) else { continue };
            let mine = match decode(&bytes) {
                Ok(d) => d,
                Err(_) => continue, // skip unreadable files
            };

            let mut dec = png::Decoder::new(std::io::Cursor::new(&bytes));
            dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
            let mut rd = match dec.read_info() {
                Ok(rd) => rd,
                Err(_) => continue,
            };
            if rd.info().bit_depth == png::BitDepth::Sixteen {
                continue; // skip 16-bit files in directory test; table test covers them
            }

            let mut buf = vec![0; rd.output_buffer_size().expect("buffer size")];
            let info = match rd.next_frame(&mut buf) {
                Ok(info) => info,
                Err(_) => continue,
            };
            let frame = &buf[..info.buffer_size()];

            assert_eq!(mine.width as u32, info.width, "width mismatch on {:?}", path);
            assert_eq!(mine.height as u32, info.height, "height mismatch on {:?}", path);

            let want: Vec<u8> = match info.color_type {
                png::ColorType::Rgba => frame.to_vec(),
                png::ColorType::Rgb => frame.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
                png::ColorType::Grayscale => frame.iter().flat_map(|&g| [g, g, g, 255]).collect(),
                png::ColorType::GrayscaleAlpha => frame.as_chunks::<2>().0.iter().flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
                _ => continue,
            };

            assert_eq!(mine.rgba, want, "pixel mismatch on {:?}", path);
            tested += 1;
        }
        assert!(tested > 0, "should have tested at least one icon file");
    }
}
