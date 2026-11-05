//! A minimal PNG reader for icon files: 8-bit RGB / RGBA, not interlaced, into straight-alpha RGBA8 (what `QPngHandler` hands to
//! Qt: `Format_ARGB32` / `Format_RGB32`, gAMA/cHRM only set a colour space and change no pixel, see `qpng.rs`). Own code (zlib inflate +
//! the five scanline filters) so the panel crate needs no new dependency; the test below compares it with the `png` crate (dev dependency)
//! on the real icons and on generated files. Anything else (16 bit, palette, gray, interlaced) is an `Err` naming the case.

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

fn codes(b: &mut Bits<'_>, out: &mut Vec<u8>, lit: &Huffman, dist: &Huffman) -> Result<(), String> {
    loop {
        let sym = lit.decode(b)?;
        match sym {
            0..=255 => out.push(sym as u8),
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
                for _ in 0..len {
                    out.push(out[out.len() - distance]);
                }
            }
        }
    }
}

/// zlib stream (2 byte header, deflate blocks, adler32 ignored) -> bytes.
fn inflate(data: &[u8]) -> Result<Vec<u8>, String> {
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
                out.extend_from_slice(data.get(b.pos..b.pos + len).ok_or("inflate: stored data")?);
                b.pos += len;
            }
            1 => {
                let mut l = [8u8; 288];
                l[144..256].fill(9);
                l[256..280].fill(7);
                codes(&mut b, &mut out, &Huffman::new(&l), &Huffman::new(&[5u8; 30]))?;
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
                codes(&mut b, &mut out, &Huffman::new(&lengths[..nlen]), &Huffman::new(&lengths[nlen..]))?;
            }
            _ => return Err("inflate: bad block type".into()),
        }
        if last == 1 {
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

/// Decode a PNG file.
///
/// # Errors
/// Not a PNG, or a kind this reader does not handle (named in the message).
pub fn decode(file: &[u8]) -> Result<Decoded, String> {
    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if file.get(..8) != Some(&SIG) {
        return Err("not a PNG".into());
    }
    let (mut pos, mut header, mut idat) = (8usize, None, Vec::new());
    while pos + 8 <= file.len() {
        let len = u32::from_be_bytes([file[pos], file[pos + 1], file[pos + 2], file[pos + 3]]) as usize;
        let kind = &file[pos + 4..pos + 8];
        let body = file.get(pos + 8..pos + 8 + len).ok_or("PNG: truncated chunk")?;
        match kind {
            b"IHDR" if len >= 13 => header = Some((u32::from_be_bytes([body[0], body[1], body[2], body[3]]), u32::from_be_bytes([body[4], body[5], body[6], body[7]]), body[8], body[9], body[12])),
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        pos += 12 + len;
    }
    let (w, h, depth, color, interlace) = header.ok_or("PNG: no IHDR")?;
    if depth != 8 || !matches!(color, 2 | 6) || interlace != 0 {
        return Err(format!("PNG: only 8-bit RGB/RGBA, not interlaced, is translated (depth {depth}, colour type {color}, interlace {interlace})"));
    }
    let (w, h) = (w as usize, h as usize);
    let bpp = if color == 6 { 4 } else { 3 };
    let raw = inflate(&idat)?;
    let stride = w * bpp;
    if raw.len() < (stride + 1) * h {
        return Err("PNG: not enough image data".into());
    }
    let mut cur = vec![0u8; stride * h];
    for y in 0..h {
        let filter = raw[y * (stride + 1)];
        let line = &raw[y * (stride + 1) + 1..(y + 1) * (stride + 1)];
        for x in 0..stride {
            let a = if x >= bpp { cur[y * stride + x - bpp] } else { 0 };
            let b = if y > 0 { cur[(y - 1) * stride + x] } else { 0 };
            let c = if y > 0 && x >= bpp { cur[(y - 1) * stride + x - bpp] } else { 0 };
            let add = match filter {
                0 => 0,
                1 => a,
                2 => b,
                3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
                4 => paeth(a, b, c),
                _ => return Err("PNG: bad filter".into()),
            };
            cur[y * stride + x] = line[x].wrapping_add(add);
        }
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for px in cur.chunks(bpp) {
        rgba.extend_from_slice(&[px[0], px[1], px[2], if bpp == 4 { px[3] } else { 255 }]);
    }
    Ok(Decoded { width: w as i32, height: h as i32, has_alpha: bpp == 4, rgba })
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn unsupported_kinds_are_errors() {
        assert!(decode(b"not a png").is_err());
        let mut file = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut file, 2, 2);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().expect("header").write_image_data(&[1, 2, 3, 4]).expect("data");
        }
        assert!(decode(&file).is_err());
    }
}
