//! P64: the GPU picture oracle. `oracle/gpu/<item>.{json,svg,rgb}` (made on 05.11 by a script, since removed with the original panel, from the ORIGINAL
//! plasmashell panel of a `pixels` bench run: its own SVG, its scene graph node origin read from the item tree, the crop of its screenshot)
//! must be what `render::vector::gpu` makes of that SVG at that origin, byte for byte, nine items: no data had to be forced identical.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;

use serde_json::Value;
use sky_panel::render::vector::gpu::{View, render};

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../setup/work/2026-11-04-panel-rust/oracle/gpu");

fn f2(v: &Value) -> (f64, f64) {
    (v[0].as_f64().expect("a"), v[1].as_f64().expect("b"))
}

// parity: ITM-001..ITM-017 (P64: the pictures sit at the node's real device origin on the GPU scene graph)
#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
fn the_gpu_model_makes_the_original_panels_pixels() {
    let mut names = Vec::new();
    for e in std::fs::read_dir(DIR).expect("oracle/gpu") {
        let p = e.expect("entry").path();
        if p.extension().is_some_and(|x| x == "json") {
            names.push(p.file_stem().expect("stem").to_string_lossy().into_owned());
        }
    }
    names.sort();
    assert!(names.len() >= 9, "{names:?}");
    for name in &names {
        let meta: Value = serde_json::from_str(&std::fs::read_to_string(PathBuf::from(DIR).join(format!("{name}.json"))).expect("json")).expect("parse");
        let svg = std::fs::read(PathBuf::from(DIR).join(meta["svg"].as_str().expect("svg"))).expect("svg file");
        let rgb = std::fs::read(PathBuf::from(DIR).join(format!("{name}.rgb"))).expect("rgb");
        let win = &meta["window"];
        let (lw, lh) = f2(&win["logical"]);
        let (dw, dh) = f2(&win["device"]);
        let view = View::window((lw as u32, lh as u32), (dw as u32, dh as u32));
        let source = (meta["source_size"][0].as_i64().expect("sw") as i32, meta["source_size"][1].as_i64().expect("sh") as i32);
        let (cut, unsupported) = render(&svg, source, f2(&meta["size"]), f2(&meta["origin"]), meta["dpr"].as_f64().expect("dpr"), &view, meta["opacity"].as_f64().expect("op")).expect("renders");
        assert!(unsupported.is_empty(), "{name}: {unsupported:?}");
        let ((x0, y0, x1, y1), img) = cut.expect("drawn");
        let rect: Vec<i64> = meta["rect"].as_array().expect("rect").iter().map(|v| v.as_i64().expect("n")).collect();
        let (rx0, ry0, rx1, ry1) = (rect[0] as i32, rect[1] as i32, rect[2] as i32, rect[3] as i32);
        let masks: Vec<Vec<i64>> = meta["mask"].as_array().expect("mask").iter().map(|m| m.as_array().expect("m").iter().map(|v| v.as_i64().expect("n")).collect()).collect();
        let (cw, ch) = ((rx1 - rx0) as usize, (ry1 - ry0) as usize);
        assert_eq!(rgb.len(), cw * ch * 3, "{name}: crop size");
        // the covered rectangle may be narrower than the scene rectangle (the original draws nothing outside it: black)
        let (mut compared, mut bad) = (0usize, 0usize);
        for y in ry0..ry1 {
            for x in rx0..rx1 {
                if masks.iter().any(|m| (x as i64) >= m[0] && (x as i64) < m[2] && (y as i64) >= m[1] && (y as i64) < m[3]) {
                    continue;
                }
                let want = &rgb[((y - ry0) as usize * cw + (x - rx0) as usize) * 3..][..3];
                let got = if x >= x0 && x < x1 && y >= y0 && y < y1 {
                    let p = img.data[(y - y0) as usize * img.width as usize + (x - x0) as usize];
                    [(p >> 16) as u8, (p >> 8) as u8, p as u8]
                } else {
                    [0, 0, 0]
                };
                compared += 1;
                bad += usize::from(got != *want);
            }
        }
        println!("GPU-ORACLE {name}: {compared} pixels compared, {bad} differ");
        assert!(compared * 4 > ch * cw, "{name}: too much masked");
        assert_eq!(bad, 0, "{name}");
        assert_eq!((x0, y0, x1, y1), (rx0, ry0, rx1, ry1), "{name}: the scene rectangle is the covered rectangle");
    }
}

