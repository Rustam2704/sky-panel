//! The two files the workspace strip publishes for others (step 3.5; contract.md rows `digits.<output>.json`, `panel-screen.json`).
//!
//! * `digits.<output>.json` in `$XDG_CACHE_HOME/sky-windows` (indicator `main.qml:453-469`, `publishDigits`): a JSON array of
//!   `{n, x, y, w, h}` per cell in GLOBAL logical px (`mapToGlobal(0,0)` rounded, width and height rounded), written with
//!   `mkdir -p && printf %s > file.tmp && mv`, only when the text differs from the last one written for that output. The KWin script
//!   `sky-windows` reads them through `memory-helper.py` (`Digits()`, the drop-target frames of `Drag(true)`); the helper deletes the
//!   file of an output that went away (`on_outputs_changed`, memory-helper.py:177-182).
//! * `panel-screen.json` in `$XDG_RUNTIME_DIR/sky-genmon` (`main.qml:437-448`, `publishPanelScreen`): `{name, x, y, width, height,
//!   scale, physical, reference}` of the MAIN panel's screen only (`!panelCopy`); read by `sky_screens.py` to place menus and the OSD.
//!   When no main panel exists (clamshell) nothing is written and the old file stays (the original's behaviour; contract.md notes it as stale).
//!
//! One writer per file: this module. `Start::prepare` removes both kinds of leftovers at start (`RuntimeDirs::reset_owned`), so no stale
//! "same as last" memory can survive a restart.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::layout::{js_round, Rect, REF};

/// One digit's rectangle in global logical px.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DigitRow {
    pub n: u32,
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

/// The rows of a strip whose cells are `cells` (panel-window logical px) in a window whose top-left corner is `origin` in the global
/// logical space (`Screen.virtualX/virtualY`; the panel's layer surface sits at the output's top-left corner). Numbers are 1-based
/// by position; the strip shows at most six (`Math.min(6, desktopIds.length)`).
pub fn rows(cells: &[Rect], origin: (i32, i32)) -> Vec<DigitRow> {
    cells
        .iter()
        .take(6)
        .enumerate()
        .map(|(i, c)| DigitRow {
            n: i as u32 + 1,
            x: js_round(f64::from(origin.0) + c.x) as i64,
            y: js_round(f64::from(origin.1) + c.y) as i64,
            w: js_round(c.w) as i64,
            h: js_round(c.h) as i64,
        })
        .collect()
}

/// `JSON.stringify(rows)`: no spaces, keys in the order `n, x, y, w, h`.
pub fn digits_json(rows: &[DigitRow]) -> String {
    let items: Vec<String> = rows.iter().map(|r| format!("{{\"n\":{},\"x\":{},\"y\":{},\"w\":{},\"h\":{}}}", r.n, r.x, r.y, r.w, r.h)).collect();
    format!("[{}]", items.join(","))
}

/// What `panelScreenJson` says about the main panel's screen.
#[derive(Clone, Debug, PartialEq)]
pub struct PanelScreen {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// `window.devicePixelRatio` (the fractional scale of the panel's surface)
    pub scale: f64,
}

/// A JS number printed by `JSON.stringify`: integers without a fraction, otherwise the shortest round-trip text (Rust's `{}`).
fn js_number(v: f64) -> String {
    format!("{v}")
}

/// `JSON.stringify({name, x, y, width, height, scale, physical, reference})` of `main.qml:439-442`.
pub fn panel_screen_json(s: &PanelScreen) -> String {
    let name = Value::String(s.name.clone()).to_string();
    format!(
        "{{\"name\":{name},\"x\":{},\"y\":{},\"width\":{},\"height\":{},\"scale\":{},\"physical\":{},\"reference\":{}}}",
        s.x,
        s.y,
        s.width,
        s.height,
        js_number(s.scale),
        js_number(s.scale),
        js_number(REF),
    )
}

/// `printf %s "$json" > file.tmp && mv file.tmp file`, after `mkdir -p`: no newline at the end.
pub fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// The single writer of both files; remembers the last text per file so an unchanged one is not written again.
#[derive(Debug)]
pub struct Publisher {
    windows_cache: Option<PathBuf>,
    genmon: Option<PathBuf>,
    last_digits: HashMap<String, String>,
    last_screen: Option<String>,
}

/// What a publish call did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrote {
    Yes,
    /// the same text as the last write of this file
    Unchanged,
    /// no directory is known (no `XDG_CACHE_HOME`/`HOME`, no `XDG_RUNTIME_DIR`)
    NoDir,
}

impl Publisher {
    pub fn new(dirs: &crate::start::RuntimeDirs) -> Publisher {
        Publisher { windows_cache: dirs.windows_cache.clone(), genmon: dirs.genmon.clone(), last_digits: HashMap::new(), last_screen: None }
    }

    pub fn digits_path(&self, output: &str) -> Option<PathBuf> {
        self.windows_cache.as_ref().map(|d| d.join(format!("digits.{output}.json")))
    }

    pub fn panel_screen_path(&self) -> Option<PathBuf> {
        self.genmon.as_ref().map(|d| d.join("panel-screen.json"))
    }

    /// `publishDigits`: write `digits.<output>.json` when the text differs from the last write for this output. An empty row list is
    /// not published (the QML warns "has no cells yet" and returns).
    pub fn publish_digits(&mut self, output: &str, rows: &[DigitRow]) -> io::Result<Wrote> {
        let name = if output.is_empty() { "screen" } else { output };
        let Some(path) = self.digits_path(name) else { return Ok(Wrote::NoDir) };
        if rows.is_empty() {
            return Ok(Wrote::Unchanged);
        }
        let text = digits_json(rows);
        if self.last_digits.get(name) == Some(&text) {
            return Ok(Wrote::Unchanged);
        }
        write_atomic(&path, &text)?;
        self.last_digits.insert(name.to_string(), text);
        Ok(Wrote::Yes)
    }

    /// `publishPanelScreen`: the main panel only; same text as last time is skipped.
    pub fn publish_panel_screen(&mut self, screen: &PanelScreen) -> io::Result<Wrote> {
        let Some(path) = self.panel_screen_path() else { return Ok(Wrote::NoDir) };
        let text = panel_screen_json(screen);
        if self.last_screen.as_ref() == Some(&text) {
            return Ok(Wrote::Unchanged);
        }
        write_atomic(&path, &text)?;
        self.last_screen = Some(text);
        Ok(Wrote::Yes)
    }

    /// The panel of `output` is gone (or its surface was rebuilt from nothing): the next publish writes again (`lastDigits = ""` on
    /// `Window.onWindowChanged` / `Screen.onNameChanged`). The file itself is the helper's to delete (memory-helper.py:177-182).
    pub fn forget(&mut self, output: &str) {
        self.last_digits.remove(if output.is_empty() { "screen" } else { output });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::start::RuntimeDirs;

    fn cells() -> Vec<Rect> {
        let mut x = 927.0;
        [82.0f64, 82.0, 82.0, 82.0, 82.0, 62.0]
            .iter()
            .map(|c| {
                let r = Rect { x, y: 4.0, w: c / 1.4, h: 39.0 };
                x += c / 1.4;
                r
            })
            .collect()
    }

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sky-panel-strip-files-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("dir");
        d
    }

    // parity: STR-013
    #[test]
    fn rows_are_global_rounded_and_numbered_from_one() {
        let r = rows(&cells(), (2057, 0));
        assert_eq!(r.len(), 6);
        assert_eq!(r[0], DigitRow { n: 1, x: 2984, y: 4, w: 59, h: 39 });
        // 927 + 82/1.4 = 985.571... -> + 2057 = 3042.57 -> 3043; width 58.57 -> 59
        assert_eq!(r[1], DigitRow { n: 2, x: 3043, y: 4, w: 59, h: 39 });
        assert_eq!(r[5].n, 6);
        assert_eq!(r[5].w, 44, "the last cell is 62 ref px");
        // JS Math.round: halves go up, also for negative origins
        let half = [Rect { x: 0.5, y: -0.5, w: 1.5, h: 2.5 }];
        assert_eq!(rows(&half, (0, 0))[0], DigitRow { n: 1, x: 1, y: 0, w: 2, h: 3 });
        assert_eq!(rows(&half, (-3, 0))[0].x, -2);
        // never more than six
        let many: Vec<Rect> = (0..9).map(|i| Rect { x: f64::from(i) * 10.0, y: 0.0, w: 10.0, h: 10.0 }).collect();
        assert_eq!(rows(&many, (0, 0)).len(), 6);
    }

    // parity: STR-013
    #[test]
    fn digits_json_is_json_stringify_of_the_rows() {
        let r = vec![DigitRow { n: 1, x: 927, y: 4, w: 59, h: 39 }, DigitRow { n: 2, x: -5, y: 0, w: 1, h: 2 }];
        let text = digits_json(&r);
        assert_eq!(text, r#"[{"n":1,"x":927,"y":4,"w":59,"h":39},{"n":2,"x":-5,"y":0,"w":1,"h":2}]"#);
        // what memory-helper.py read_digits() accepts: numbers in all five keys
        let back: Vec<serde_json::Value> = serde_json::from_str(&text).expect("json");
        assert!(back.iter().all(|o| ["n", "x", "y", "w", "h"].iter().all(|k| o[k].is_number())));
        assert_eq!(digits_json(&[]), "[]");
    }

    // parity: STR-014
    #[test]
    fn panel_screen_json_has_the_keys_and_js_numbers() {
        let s = PanelScreen { name: "eDP-1".into(), x: 0, y: 0, width: 2057, height: 1286, scale: 1.4 };
        assert_eq!(panel_screen_json(&s), r#"{"name":"eDP-1","x":0,"y":0,"width":2057,"height":1286,"scale":1.4,"physical":1.4,"reference":1.4}"#);
        let one = PanelScreen { scale: 1.0, ..s.clone() };
        assert!(panel_screen_json(&one).contains(r#""scale":1,"physical":1,"reference":1.4"#), "{}", panel_screen_json(&one));
        let q = PanelScreen { name: "we\"ird".into(), ..s };
        let v: serde_json::Value = serde_json::from_str(&panel_screen_json(&q)).expect("json");
        assert_eq!(v["name"], "we\"ird");
    }

    // parity: STR-013
    #[test]
    fn a_file_is_written_once_per_change_with_no_newline_and_no_tmp_left() {
        let d = scratch("once");
        let dirs = RuntimeDirs { genmon: Some(d.join("run/sky-genmon")), windows_cache: Some(d.join("cache/sky-windows")) };
        let mut p = Publisher::new(&dirs);
        let r = rows(&cells(), (0, 0));
        assert_eq!(p.publish_digits("Virtual-0", &r).expect("write"), Wrote::Yes);
        let file = d.join("cache/sky-windows/digits.Virtual-0.json");
        assert_eq!(std::fs::read_to_string(&file).expect("read"), digits_json(&r));
        assert!(!d.join("cache/sky-windows/digits.Virtual-0.json.tmp").exists());
        assert_eq!(p.publish_digits("Virtual-0", &r).expect("again"), Wrote::Unchanged);
        let mtime = std::fs::metadata(&file).expect("meta").modified().expect("mtime");
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(p.publish_digits("Virtual-0", &r).expect("again"), Wrote::Unchanged);
        assert_eq!(std::fs::metadata(&file).expect("meta").modified().expect("mtime"), mtime, "an unchanged text is not written again");
        // another output has its own file and its own memory
        assert_eq!(p.publish_digits("Virtual-1", &r).expect("write"), Wrote::Yes);
        assert!(d.join("cache/sky-windows/digits.Virtual-1.json").is_file());
        // a changed strip rewrites
        let moved = rows(&cells(), (10, 0));
        assert_eq!(p.publish_digits("Virtual-0", &moved).expect("write"), Wrote::Yes);
        // the helper deleted the file of a vanished output; a returning output is written again after `forget`
        std::fs::remove_file(&file).expect("rm");
        p.forget("Virtual-0");
        assert_eq!(p.publish_digits("Virtual-0", &moved).expect("write"), Wrote::Yes);
        assert!(file.is_file());
        // no rows (no cells yet): nothing
        assert_eq!(p.publish_digits("Virtual-2", &[]).expect("empty"), Wrote::Unchanged);
        assert!(!d.join("cache/sky-windows/digits.Virtual-2.json").exists());
        // an unnamed screen uses the QML's "screen" fallback
        assert_eq!(p.publish_digits("", &r).expect("write"), Wrote::Yes);
        assert!(d.join("cache/sky-windows/digits.screen.json").is_file());
        let _ = std::fs::remove_dir_all(&d);
    }

    // parity: STR-014
    #[test]
    fn the_panel_screen_file_is_written_on_change_only() {
        let d = scratch("screen");
        let dirs = RuntimeDirs { genmon: Some(d.join("run/sky-genmon")), windows_cache: None };
        let mut p = Publisher::new(&dirs);
        let s = PanelScreen { name: "eDP-1".into(), x: 0, y: 0, width: 2057, height: 1286, scale: 1.4 };
        assert_eq!(p.publish_panel_screen(&s).expect("w"), Wrote::Yes);
        assert_eq!(p.publish_panel_screen(&s).expect("w"), Wrote::Unchanged);
        assert_eq!(std::fs::read_to_string(d.join("run/sky-genmon/panel-screen.json")).expect("r"), panel_screen_json(&s));
        let t = PanelScreen { x: 5, ..s };
        assert_eq!(p.publish_panel_screen(&t).expect("w"), Wrote::Yes);
        assert_eq!(p.publish_digits("x", &rows(&cells(), (0, 0))).expect("w"), Wrote::NoDir);
        let none = Publisher::new(&RuntimeDirs { genmon: None, windows_cache: None });
        assert_eq!(none.panel_screen_path(), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
