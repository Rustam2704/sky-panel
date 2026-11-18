//! The desktops the workspace strip shows (step 3.5): what `org.sky.WindowMemory /org/sky/Genmon/desktops` property `Json` says.
//!
//! Original (indicator `main.qml`, `IND`): `setDesktops(text)` (lines 78-80) is `desktopState = text ? JSON.parse(text) : null`, a text
//! that does not parse also gives `null`; the producer is the KWin script `sky-windows` (`publishScreens`, `main.js:16-33`:
//! `{active, current: {<output>: <desktop number>}, geometry}`) through the daemon `sky-window-memory` (`Desktops`, `publish_desktops` of the original memory-helper.py).
//! The only field the strip reads is `current[Screen.name]` (lines 652-654):
//!
//! ```text
//! active = desktopState && desktopState.current && desktopState.current[Screen.name] !== undefined
//!     ? desktopState.current[Screen.name] === number          // number = index + 1
//!     : did === String(workspaceModels.item ? workspaceModels.item.currentDesktop : "")
//! ```
//!
//! The second branch is `VirtualDesktopInfo.currentDesktop` (a Plasma task-manager model, step 3.1's business). Until 3.1 exists the
//! strip takes desktop 1 there (the placeholder of step 1.4): [`FALLBACK_CURRENT`], a NAMED SEAM, not a measured fact. The same model
//! also gives the desktop count (`Repeater.model = min(6, desktopIds.length)`) and, with an ungrouped `TasksModel`, occupied/urgent
//! per desktop: none of this is in the Json (3.5 found it by reading `main.qml:377-429`; the done file says so).

use serde_json::{Map, Value};

/// The desktop (0-based index) the strip treats as current when the Json has no entry for its output: `VirtualDesktopInfo.currentDesktop`
/// of the original, a seam until the window model of step 3.1 exists.
pub const FALLBACK_CURRENT: usize = 0;

/// The parsed `Json` property: `current` is the map `{<output>: <desktop number>}` (`None` when the document has no object there).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Desktops {
    current: Option<Map<String, Value>>,
}

/// What the strip is told: a document, or `null` (empty text, invalid JSON, no helper yet).
pub type Feed = Option<Desktops>;

impl Desktops {
    /// `text ? JSON.parse(text) : null`; a text that does not parse is `null` too (the QML's try/catch, line 79).
    pub fn parse(text: &str) -> Feed {
        if text.is_empty() {
            return None;
        }
        let value: Value = serde_json::from_str(text).ok()?;
        // JSON `null` is a document that has no `current`; `desktopState && ...` is falsy for it, same as no document
        let current = match value {
            Value::Object(mut o) => match o.remove("current") {
                Some(Value::Object(c)) => Some(c),
                _ => None,
            },
            _ => None,
        };
        Some(Desktops { current })
    }

    /// The desktop number the helper says is current on `output` (`current[Screen.name]`), if the key is there at all. The value of a
    /// key that is present is returned as it is (`!== undefined` only asks for presence): a non-number never equals a cell number.
    pub fn entry(&self, output: &str) -> Option<&Value> {
        self.current.as_ref()?.get(output)
    }
}

/// Which of `cells` cells is active on `output` (0-based), the whole `active:` expression of the QML. `fallback` is
/// `VirtualDesktopInfo.currentDesktop` as a cell index (a seam, [`FALLBACK_CURRENT`]).
pub fn active_cell(desktops: &Feed, output: &str, cells: usize, fallback: Option<usize>) -> Option<usize> {
    let entry = desktops.as_ref().and_then(|d| d.entry(output));
    match entry {
        // present: active iff it equals the cell's number (`=== number`, a JS number comparison)
        Some(value) => {
            let n = value.as_f64()?;
            (1..=cells).find(|k| *k as f64 == n).map(|k| k - 1)
        }
        None => fallback.filter(|f| *f < cells),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = r#"{"active":"Virtual-0","current":{"Virtual-0":3,"Virtual-1":1},"geometry":{"Virtual-0":{"x":0,"y":0,"width":2057,"height":1286}}}"#;

    // parity: STR-005
    #[test]
    fn the_entry_of_the_real_output_name_decides() {
        let d = Desktops::parse(DOC);
        assert_eq!(active_cell(&d, "Virtual-0", 6, Some(0)), Some(2));
        assert_eq!(active_cell(&d, "Virtual-1", 6, Some(0)), Some(0));
    }

    // parity: STR-005 parity: STR-006
    #[test]
    fn an_output_the_json_does_not_know_falls_back_to_the_seam() {
        // `current[Screen.name] === undefined` -> `did === currentDesktop` (VirtualDesktopInfo: the seam)
        let d = Desktops::parse(DOC);
        assert_eq!(active_cell(&d, "DP-9", 6, Some(0)), Some(0));
        assert_eq!(active_cell(&d, "DP-9", 6, None), None, "no current desktop known: no active cell");
        // the P50 case: the applet's Screen.name was "Virtual-0" for every panel; the real name of a panel is what is looked up
        assert_eq!(active_cell(&d, "", 6, Some(0)), Some(0));
    }

    // parity: STR-005
    #[test]
    fn no_document_is_the_fallback_branch() {
        for text in ["", "not json", "null", "5", "[1,2]", r#"{"active":"x"}"#, r#"{"current":5}"#, r#"{"current":null}"#, r#"{"current":[3]}"#] {
            let d = Desktops::parse(text);
            assert_eq!(active_cell(&d, "Virtual-0", 6, Some(0)), Some(0), "{text:?}");
        }
        assert_eq!(Desktops::parse(""), None);
        assert_eq!(Desktops::parse("not json"), None);
    }

    // parity: STR-003
    #[test]
    fn a_desktop_beyond_the_shown_cells_lights_none() {
        let d = Desktops::parse(r#"{"current":{"Virtual-0":7}}"#);
        assert_eq!(active_cell(&d, "Virtual-0", 6, Some(0)), None, "desktop 7 has no digit; the entry is present so the fallback is not used");
        let d = Desktops::parse(r#"{"current":{"Virtual-0":"3","Virtual-1":2.5,"Virtual-2":null}}"#);
        for o in ["Virtual-0", "Virtual-1", "Virtual-2"] {
            assert_eq!(active_cell(&d, o, 6, Some(0)), None, "{o}: `=== number` is strict");
        }
    }

    #[test]
    fn six_cells_at_most_one_active() {
        for n in 1..=6 {
            let d = Desktops::parse(&format!(r#"{{"current":{{"o":{n}}}}}"#));
            let active: Vec<usize> = (0..6).filter(|c| active_cell(&d, "o", 6, Some(0)) == Some(*c)).collect();
            assert_eq!(active, vec![n - 1]);
        }
        // fewer cells than the helper's number
        let d = Desktops::parse(r#"{"current":{"o":5}}"#);
        assert_eq!(active_cell(&d, "o", 4, Some(0)), None);
    }
}
