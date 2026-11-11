//! Fire sprite sheets of the workspace strip: the `index.json` in the directory `/org/sky/Genmon/fire` names, and the PNG
//! sheets it describes (producer: genmond `FireDigits`, stays; the strip that draws them is step 3.5).
//!
//! Original (indicator `main.qml`): `readFireIndex()` (lines 57-64) reads `<fireDir>/index.json`, a JSON error gives `{}`;
//! uses: `sheets[<name>]` with `width height hole_x above digit_width digit_height`, `frames || 15` (line 684), `scale || 1`
//! (line 490), `family || "Diablo"` (line 669), `spin.size || 21` (lines 703-711). Sheet name `flame<(n-1)%6+1>-digit<n>.png`
//! (line 657), the ornament `spin.png` with 8 frames (line 702); a missing sheet hides the sprite (line 680). Qt's
//! `AnimatedSprite` takes frames left to right and wraps to the next row when the picture is full: the live sheets are one
//! frame wide (35x915 = 15 frames of 35x61, spin 26x208 = 8 of 26x26), so frame k sits at `(k % per_row * w, k / per_row * h)`.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use tiny_skia::Pixmap;

/// One entry of `sheets` (`cell.fire` in the QML).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sheet {
    pub width: f64,
    pub height: f64,
    pub hole_x: f64,
    pub above: f64,
    pub digit_width: f64,
    pub digit_height: f64,
}

pub const DEFAULT_FRAMES: u32 = 15;
pub const SPIN_FRAMES: u32 = 8;
pub const DEFAULT_SPIN_SIZE: f64 = 21.0;
pub const DEFAULT_FAMILY: &str = "Diablo";

#[derive(Clone, Debug, PartialEq)]
pub struct FireIndex {
    sheets: Vec<(String, Sheet)>,
    pub frames: u32,
    pub scale: f64,
    pub family: String,
    pub spin_size: f64,
}

impl Default for FireIndex {
    /// `{}`: no sheets (no fire, digits only), every other field at its fallback.
    fn default() -> FireIndex {
        FireIndex { sheets: Vec::new(), frames: DEFAULT_FRAMES, scale: 1.0, family: DEFAULT_FAMILY.into(), spin_size: DEFAULT_SPIN_SIZE }
    }
}

/// JavaScript `x || fallback` for a JSON number: 0, NaN and absent fall back.
fn number_or(v: Option<&Value>, fallback: f64) -> f64 {
    match v.and_then(Value::as_f64) {
        Some(f) if f != 0.0 && !f.is_nan() => f,
        _ => fallback,
    }
}

impl FireIndex {
    /// `JSON.parse(text || "{}")`; any error (or a value that is not an object) gives the empty index.
    pub fn parse(text: &str) -> FireIndex {
        let text = if text.is_empty() { "{}" } else { text };
        let Ok(Value::Object(root)) = serde_json::from_str::<Value>(text) else { return FireIndex::default() };
        let sheets = match root.get("sheets") {
            Some(Value::Object(map)) => map
                .iter()
                .filter_map(|(name, v)| {
                    let o = v.as_object()?;
                    let n = |k: &str| o.get(k).and_then(Value::as_f64);
                    Some((
                        name.clone(),
                        Sheet {
                            width: n("width")?,
                            height: n("height")?,
                            hole_x: n("hole_x")?,
                            above: n("above")?,
                            digit_width: n("digit_width")?,
                            digit_height: n("digit_height")?,
                        },
                    ))
                })
                .collect(),
            _ => Vec::new(),
        };
        let frames = number_or(root.get("frames"), f64::from(DEFAULT_FRAMES));
        let family = match root.get("family") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            _ => DEFAULT_FAMILY.to_string(),
        };
        let spin_size = number_or(root.get("spin").and_then(|s| s.get("size")), DEFAULT_SPIN_SIZE);
        FireIndex {
            sheets,
            // frame counts are positive whole numbers; anything else cannot index a sheet and falls back
            frames: if frames >= 1.0 && frames.fract() == 0.0 && frames < 1024.0 { frames as u32 } else { DEFAULT_FRAMES },
            scale: number_or(root.get("scale"), 1.0),
            family,
            spin_size,
        }
    }

    /// `!!fireIndex.sheets`: whether the strip has a fire at all (the 60 ms clock runs only then, IND:481).
    pub fn has_sheets(&self) -> bool {
        !self.sheets.is_empty()
    }

    pub fn sheet(&self, name: &str) -> Option<&Sheet> {
        self.sheets.iter().find(|(n, _)| n == name).map(|(_, s)| s)
    }
}

/// `flame<(number-1)%6+1>-digit<number>.png` for workspace `number` (1-based).
pub fn sheet_name(number: u32) -> String {
    format!("flame{}-digit{}.png", (number.saturating_sub(1)) % 6 + 1, number)
}

/// `<fireDir>/index.json`, read once per directory (IND:57-64): a missing or unreadable file is the empty index.
pub fn read_index(dir: &Path) -> FireIndex {
    FireIndex::parse(&fs::read_to_string(dir.join("index.json")).unwrap_or_default())
}

/// A sprite sheet: `frames` frames of `frame_width` x `frame_height`, row by row.
pub struct SpriteSheet {
    pub pixmap: Pixmap,
    pub frames: u32,
    pub frame_width: u32,
    pub frame_height: u32,
}

#[derive(Debug)]
pub enum SheetError {
    Missing(PathBuf),
    Decode(PathBuf, String),
    /// the picture cannot hold `frames` frames of the stated size
    TooSmall { path: PathBuf, have: (u32, u32), need: (u32, u32) },
}

impl std::fmt::Display for SheetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SheetError::Missing(p) => write!(f, "sheet {} is missing", p.display()),
            SheetError::Decode(p, e) => write!(f, "sheet {}: {e}", p.display()),
            SheetError::TooSmall { path, have, need } => {
                write!(f, "sheet {} is {}x{}, the index needs {}x{}", path.display(), have.0, have.1, need.0, need.1)
            }
        }
    }
}

/// A sheet is the owner's own picture (tens of kilobytes, a few hundred pixels), but the directory it is read from is named by
/// another process and it is read on the main thread: what a file may cost is bounded here (P6-12).
const SHEET_BYTES_MAX: u64 = 16 * 1024 * 1024;
const SHEET_SIDE_MAX: u32 = 8192;

impl SpriteSheet {
    /// Load `<dir>/<file>` as `frames` frames of `frame_width` x `frame_height` (AnimatedSprite's contract: the picture must
    /// hold them; a missing or short sheet hides the sprite, IND:680).
    pub fn load(dir: &Path, file: &str, frames: u32, frame_width: u32, frame_height: u32) -> Result<SpriteSheet, SheetError> {
        let path = dir.join(file);
        // bounded where the file enters: before it is read, and its declared size before it is decoded
        let size = fs::metadata(&path).map_err(|_| SheetError::Missing(path.clone()))?.len();
        if size > SHEET_BYTES_MAX {
            return Err(SheetError::Decode(path, format!("{size} bytes, a sheet may be {SHEET_BYTES_MAX}")));
        }
        let bytes = fs::read(&path).map_err(|_| SheetError::Missing(path.clone()))?;
        // IHDR: the width and the height are the two big-endian numbers after the 8-byte signature and the 8-byte chunk header
        if let Some(&[w0, w1, w2, w3, h0, h1, h2, h3]) = bytes.get(16..24) {
            let (w, h) = (u32::from_be_bytes([w0, w1, w2, w3]), u32::from_be_bytes([h0, h1, h2, h3]));
            if w > SHEET_SIDE_MAX || h > SHEET_SIDE_MAX {
                return Err(SheetError::Decode(path, format!("{w}x{h}, a sheet's side may be {SHEET_SIDE_MAX}")));
            }
        }
        let pixmap = Pixmap::decode_png(&bytes).map_err(|e| SheetError::Decode(path.clone(), e.to_string()))?;
        if frame_width == 0 || frame_height == 0 || frames == 0 {
            return Err(SheetError::TooSmall { path, have: (pixmap.width(), pixmap.height()), need: (frame_width, frame_height) });
        }
        let per_row = pixmap.width() / frame_width;
        let rows = if per_row == 0 { u32::MAX } else { frames.div_ceil(per_row) };
        if per_row == 0 || pixmap.height() < rows.saturating_mul(frame_height) {
            let need = (frame_width, rows.saturating_mul(frame_height));
            return Err(SheetError::TooSmall { path, have: (pixmap.width(), pixmap.height()), need });
        }
        Ok(SpriteSheet { pixmap, frames, frame_width, frame_height })
    }

    /// Top-left corner of frame `tick % frames` in the picture (`currentFrame: fireTick % frameCount`, IND:683).
    pub fn frame_origin(&self, tick: u32) -> (u32, u32) {
        let per_row = self.pixmap.width() / self.frame_width;
        let k = tick % self.frames;
        ((k % per_row) * self.frame_width, (k / per_row) * self.frame_height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INDEX: &str = r#"{"font":"Diablo 22.5","dpi":144.0,"frames":15,"sheets":{
        "flame1-digit1.png":{"flame":1,"digit":1,"width":35,"height":61,"above":30,"hole_x":10,"digit_width":10,"digit_height":28},
        "flame2-digit2.png":{"width":48,"height":73,"above":42,"hole_x":11,"digit_width":20,"digit_height":28}}}"#;

    // parity: STR-008
    #[test]
    fn the_index_of_the_live_shape_parses() {
        let i = FireIndex::parse(INDEX);
        assert!(i.has_sheets());
        assert_eq!(i.frames, 15);
        assert_eq!(i.scale, 1.0);
        assert_eq!(i.family, "Diablo");
        assert_eq!(i.spin_size, 21.0);
        let s = i.sheet("flame1-digit1.png").expect("sheet");
        assert_eq!((s.width, s.height, s.above, s.hole_x, s.digit_width, s.digit_height), (35.0, 61.0, 30.0, 10.0, 10.0, 28.0));
        assert!(i.sheet("flame3-digit3.png").is_none());
    }

    // parity: STR-008
    #[test]
    fn fallbacks_follow_the_javascript_or() {
        let i = FireIndex::parse(r#"{"frames":0,"scale":0,"family":"","spin":{"size":0},"sheets":{}}"#);
        assert_eq!((i.frames, i.scale, i.family.as_str(), i.spin_size), (15, 1.0, "Diablo", 21.0));
        assert!(!i.has_sheets());
        let j = FireIndex::parse(r#"{"frames":9,"scale":2.5,"family":"Foo","spin":{"size":30}}"#);
        assert_eq!((j.frames, j.scale, j.family.as_str(), j.spin_size), (9, 2.5, "Foo", 30.0));
    }

    #[test]
    fn errors_and_empty_text_give_the_empty_index() {
        for t in ["", "{}", "{", "null", "[]", "5", "\"x\"", r#"{"sheets":5}"#] {
            assert_eq!(FireIndex::parse(t), FireIndex::default(), "{t:?}");
        }
    }

    // parity: STR-010
    #[test]
    fn sheet_names_cycle_through_six_flames() {
        assert_eq!(sheet_name(1), "flame1-digit1.png");
        assert_eq!(sheet_name(6), "flame6-digit6.png");
        assert_eq!(sheet_name(7), "flame1-digit7.png");
        assert_eq!(sheet_name(9), "flame3-digit9.png");
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sky-panel-fire-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).expect("dir");
        d
    }

    #[test]
    fn index_is_read_from_the_directory_and_a_missing_one_is_empty() {
        let d = scratch("idx");
        assert_eq!(read_index(&d), FireIndex::default());
        fs::write(d.join("index.json"), INDEX).expect("write");
        assert!(read_index(&d).has_sheets());
        fs::remove_dir_all(&d).expect("rm");
    }

    // parity: STR-010 parity: STR-011
    #[test]
    fn a_sheet_loads_with_its_frames_and_short_or_missing_ones_are_errors() {
        let d = scratch("sheet");
        let save = |name: &str, w: u32, h: u32| {
            let mut pm = Pixmap::new(w, h).expect("pixmap");
            pm.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
            fs::write(d.join(name), pm.encode_png().expect("png")).expect("write");
        };
        // three frames side by side
        save("wide.png", 30, 4);
        let s = SpriteSheet::load(&d, "wide.png", 3, 10, 4).expect("load");
        assert_eq!([0, 1, 2, 3, 5].map(|t| s.frame_origin(t)), [(0, 0), (10, 0), (20, 0), (0, 0), (20, 0)]);
        // the live shape: one frame wide, frames stacked
        save("tall.png", 10, 12);
        let t = SpriteSheet::load(&d, "tall.png", 3, 10, 4).expect("load");
        assert_eq!([0, 1, 2, 4].map(|k| t.frame_origin(k)), [(0, 0), (0, 4), (0, 8), (0, 4)]);
        // two per row, wrapping
        save("wrap.png", 20, 8);
        let w = SpriteSheet::load(&d, "wrap.png", 4, 10, 4).expect("load");
        assert_eq!([0, 1, 2, 3].map(|k| w.frame_origin(k)), [(0, 0), (10, 0), (0, 4), (10, 4)]);
        assert!(matches!(SpriteSheet::load(&d, "wide.png", 4, 10, 4), Err(SheetError::TooSmall { .. })));
        assert!(matches!(SpriteSheet::load(&d, "wide.png", 3, 10, 5), Err(SheetError::TooSmall { .. })));
        assert!(matches!(SpriteSheet::load(&d, "wide.png", 1, 31, 4), Err(SheetError::TooSmall { .. })));
        assert!(matches!(SpriteSheet::load(&d, "wide.png", 1, 0, 4), Err(SheetError::TooSmall { .. })));
        assert!(matches!(SpriteSheet::load(&d, "nope.png", 3, 10, 4), Err(SheetError::Missing(_))));
        // P6-12: a header that declares a picture larger than a sheet may be is refused before anything is decoded
        let mut huge = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        huge.extend_from_slice(&20000u32.to_be_bytes());
        huge.extend_from_slice(&20000u32.to_be_bytes());
        huge.extend_from_slice(&[8, 6, 0, 0, 0]);
        std::fs::write(d.join("huge.png"), &huge).unwrap();
        assert!(matches!(SpriteSheet::load(&d, "huge.png", 1, 10, 4), Err(SheetError::Decode(_, why)) if why.contains("20000x20000")));
        fs::write(d.join("bad.png"), b"not a png").expect("write");
        assert!(matches!(SpriteSheet::load(&d, "bad.png", 1, 1, 1), Err(SheetError::Decode(..))));
        fs::remove_dir_all(&d).expect("rm");
    }

    #[test]
    fn the_live_index_has_every_sheet_the_strip_asks_for() {
        let i = FireIndex::parse(include_str!("../../tests/fixtures/fire-index.json"));
        assert_eq!((i.frames, i.spin_size, i.family.as_str(), i.scale), (15, 26.0, "Diablo", 1.0));
        // workspaces 1..9: every `flame<k>-digit<n>.png` exists (the strip has six cells, genmond writes nine)
        for n in 1..=9 {
            let s = i.sheet(&sheet_name(n)).unwrap_or_else(|| panic!("sheet for {n}"));
            assert!(s.width > 0.0 && s.height > 0.0 && s.digit_width > 0.0);
        }
        assert_eq!(i.sheet("flame1-digit1.png").map(|s| (s.width, s.height, s.above, s.hole_x)), Some((35.0, 61.0, 30.0, 10.0)));
    }

    /// The real sheets of this machine (skipped where genmond has not written them): the index and the pictures agree.
    #[test]
    fn the_real_sheets_hold_the_frames_the_index_promises() {
        let Some(home) = std::env::var_os("HOME") else { return };
        let dir = PathBuf::from(home).join(".local/share/sky-desktop/fire");
        let index = read_index(&dir);
        if !index.has_sheets() {
            eprintln!("SKIP: no fire index in {}", dir.display());
            return;
        }
        for n in 1..=9 {
            let s = *index.sheet(&sheet_name(n)).expect("sheet entry");
            let sheet = SpriteSheet::load(&dir, &sheet_name(n), index.frames, s.width as u32, s.height as u32).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(sheet.frame_origin(index.frames), (0, 0));
        }
        let size = index.spin_size as u32;
        SpriteSheet::load(&dir, "spin.png", SPIN_FRAMES, size, size).unwrap_or_else(|e| panic!("{e}"));
    }
}
