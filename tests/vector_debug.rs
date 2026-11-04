#![allow(clippy::expect_used, clippy::unwrap_used)]
use std::path::PathBuf;
use sky_panel::render::vector::svg::SvgDocument;
const ORACLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../work/2026-11-04-panel-rust/oracle");
#[test]
fn dbg() {
    let id = std::env::var("VID").unwrap_or_default();
    if id.is_empty() { return; }
    let (w, h): (i32, i32) = (std::env::var("VW").unwrap().parse().unwrap(), std::env::var("VH").unwrap().parse().unwrap());
    let data = std::fs::read(PathBuf::from(ORACLE).join("svg").join(format!("{id}.svg"))).unwrap();
    let doc = SvgDocument::parse(&data).unwrap();
    let (img, _) = doc.render_scaled(w, h);
    let f = std::fs::File::open(PathBuf::from(ORACLE).join("pictures/dpr1.0").join(format!("{id}.png"))).unwrap();
    let mut dec = png::Decoder::new(std::io::BufReader::new(f));
    dec.set_transformations(png::Transformations::EXPAND);
    let mut r = dec.read_info().unwrap();
    let mut buf = vec![0; r.output_buffer_size().unwrap()];
    r.next_frame(&mut buf).unwrap();
    let mut n = 0;
    for y in 0..h { for x in 0..w {
        let p = img.data[(y * w + x) as usize];
        let (a, rr, g, b) = (p >> 24, (p >> 16) & 255, (p >> 8) & 255, p & 255);
        let i = ((y * w + x) * 4) as usize;
        let want = &buf[i..i + 4];
        let inv = if a > 0 && a < 255 { 0x00ff00ffu32 / a } else { 0 };
        let un = |c: u32| if a == 255 { c } else if a == 0 { 0 } else { (c * inv + 0x8000) >> 16 };
        let got = [un(rr), un(g), un(b), a];
        if got.iter().zip(want).any(|(a, b)| *a != u32::from(*b)) && n < 12 {
            // premultiplied value of the reference
            let wa = u32::from(want[3]);
            let pm = |c: u8| (u32::from(c) * wa + 127) / 255;
            println!("({x},{y}) got unpremul {got:?} premul rgba ({rr},{g},{b},{a}) want {want:?} want premul ({},{},{})", pm(want[0]), pm(want[1]), pm(want[2]));
            n += 1;
        }
    }}
}
