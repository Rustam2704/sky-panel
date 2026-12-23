//! `/sys/class/power_supply` as the battery item reads it (step 2.2c): a translation of `main()` of
//! `desktop-hosts/spectre/bin/panel-battery-render` (D2-052..D2-058) and of the adapter snapshot of `desktop/bin/panel-battery`
//! (D2-003) / `adapter_signature()`.
//!
//! The original read these files once per genmon run (every 30 s, or at once when the adapter signature moved). Here they are
//! read when an event says something changed (`data::upower`, plan M1): the reading is a pure function of the directory, so the
//! same tree gives the same [`Reading`] whichever event woke the reader.
//!
//! Python behaviours kept on purpose: `read()` strips the file and answers its default on `OSError`; `glob` results are sorted
//! as strings; `int()` takes optional white space, a sign and underscores between digits; `//` floors.

use std::path::{Path, PathBuf};

/// The directory the kernel publishes power supplies in.
pub const POWER_SUPPLY: &str = "/sys/class/power_supply";

/// What one look at the tree tells (the arguments `render(pct, status, plugged, health, ac_state)` receives).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reading {
    /// `capacity` of the first `BAT*` (0 when unreadable or not a number)
    pub pct: i64,
    /// `status` of that battery, `"Unknown"` when unreadable
    pub status: String,
    /// the first `A[CD]*` adapter's `online == "1"`; without an adapter: `status != "Discharging"`
    pub plugged: bool,
    /// `100 * charge_full // charge_full_design` (or the `energy_*` pair); `None` when a file is missing, empty, not a number, or the
    /// design value is 0 (the original then prints no Health line)
    pub health: Option<i64>,
    /// `adapter_signature()`: `<dir>=<online>;` for every readable `*/online`, sorted
    pub ac_signature: String,
}

/// `raise SystemExit("no battery found")`: no directory named `BAT*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoBattery;

/// `read(path, default)`: the file's text with white space stripped; `default` on any I/O error.
pub fn read(path: &Path, default: &str) -> String {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).trim().to_string(),
        Err(_) => default.to_string(),
    }
}

/// Python's `int(text)` for what the files can hold: strip, optional sign, digits with single underscores between them.
pub fn py_int(text: &str) -> Option<i64> {
    let t = text.trim();
    let (neg, digits) = match t.as_bytes().first()? {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
    let bytes = digits.as_bytes();
    if bytes.is_empty() || bytes[0] == b'_' || bytes[bytes.len() - 1] == b'_' || digits.contains("__") {
        return None;
    }
    let mut value: i64 = 0;
    for b in digits.bytes().filter(|b| *b != b'_') {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(i64::from(b - b'0'))?;
    }
    Some(if neg { -value } else { value })
}

/// Python's `a // b` (rounds toward minus infinity) for `b != 0`.
pub fn floor_div(a: i64, b: i64) -> i64 {
    let q = a / b;
    if (a % b != 0) && ((a < 0) != (b < 0)) { q - 1 } else { q }
}

pub fn battery_health(now: i64, design: i64) -> Option<i64> {
    (design != 0).then_some(())?;
    Some(floor_div(now.checked_mul(100)?, design))
}

/// Entries of `root` whose name passes `keep`, sorted as strings (`sorted(glob.glob(...))`).
fn names(root: &Path, keep: impl Fn(&str) -> bool) -> Vec<String> {
    let mut out: Vec<String> = match std::fs::read_dir(root) {
        Ok(rd) => rd.filter_map(|e| e.ok()).filter_map(|e| e.file_name().into_string().ok()).filter(|n| keep(n)).collect(),
        Err(_) => Vec::new(),
    };
    out.sort();
    out
}

/// `adapter_signature()`: `"{dir}={online};"` for each readable `*/online` file (glob `*` skips names starting with `.`).
pub fn adapter_signature(root: &Path) -> String {
    let mut out = String::new();
    for name in names(root, |n| !n.starts_with('.')) {
        let path = root.join(&name).join("online");
        if std::fs::File::open(&path).is_ok() {
            out.push_str(&format!("{}={};", root.join(&name).display(), read(&path, "")));
        }
    }
    out
}

/// The first adapter file: sorted `A[CD]*/online` that exists.
fn adapter_file(root: &Path) -> Option<PathBuf> {
    names(root, |n| n.starts_with("AC") || n.starts_with("AD")).into_iter().map(|n| root.join(n).join("online")).find(|p| p.exists())
}

/// `charge_full_design` or, when that reads empty, `energy_full_design`; likewise `*_full`.
fn pair(bat: &Path, a: &str, b: &str) -> Option<i64> {
    let first = read(&bat.join(a), "");
    let text = if first.is_empty() { read(&bat.join(b), "") } else { first };
    py_int(&text)
}

/// One look for the panel: `None` while the battery is there but its files cannot be read (the kernel answers ENODEV or EIO around a
/// suspend and while a charger is being negotiated). The picture then stays as it was: an unread battery is not an empty one.
pub fn look(root: &Path) -> Option<Result<Reading, NoBattery>> {
    if let Some(bat) = names(root, |n| n.starts_with("BAT")).into_iter().next().map(|n| root.join(n)) {
        let unread = py_int(&read(&bat.join("capacity"), "")).is_none() || (adapter_file(root).is_none() && read(&bat.join("status"), "").is_empty());
        if unread {
            crate::log::warn("battery-unread", &[]);
            return None;
        }
    }
    Some(read_reading(root))
}

/// `main()` of the renderer, over the tree under `root` (`/sys/class/power_supply`, or a fake one).
pub fn read_reading(root: &Path) -> Result<Reading, NoBattery> {
    let bat = names(root, |n| n.starts_with("BAT")).into_iter().next().map(|n| root.join(n)).ok_or(NoBattery)?;
    let status = read(&bat.join("status"), "Unknown");
    let pct = py_int(&read(&bat.join("capacity"), "0")).unwrap_or(0);
    let plugged = match adapter_file(root) {
        Some(adapter) => read(&adapter, "") == "1",
        None => status != "Discharging",
    };
    let health = (|| {
        let design = pair(&bat, "charge_full_design", "energy_full_design")?;
        let now = pair(&bat, "charge_full", "energy_full")?;
        battery_health(now, design)
    })();
    Ok(Reading { pct, status, plugged, health, ac_signature: adapter_signature(root) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_battery_that_cannot_be_read_is_not_an_empty_one() {
        let root = std::env::temp_dir().join(format!("sky-panel-sysfs-look-{}", std::process::id()));
        let bat = root.join("BAT0");
        std::fs::create_dir_all(&bat).expect("tree");
        std::fs::write(bat.join("status"), "Discharging\n").expect("status");
        assert_eq!(look(&root), None, "no capacity");
        std::fs::write(bat.join("capacity"), "57\n").expect("capacity");
        assert_eq!(look(&root).and_then(Result::ok).map(|r| (r.pct, r.plugged)), Some((57, false)));
        std::fs::write(bat.join("status"), "").expect("status");
        assert_eq!(look(&root), None, "no status and no adapter to ask");
        std::fs::remove_dir_all(&bat).expect("battery out");
        assert_eq!(look(&root), Some(Err(NoBattery)));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn python_int_accepts_what_python_accepts() {
        for (s, v) in [("50", Some(50)), (" 7\n", Some(7)), ("-5", Some(-5)), ("+5", Some(5)), ("1_0", Some(10)), ("0", Some(0))] {
            assert_eq!(py_int(s), v, "{s:?}");
        }
        for s in ["", "-", "_1", "1_", "1__0", "5.0", "abc", "1 2", "--1"] {
            assert_eq!(py_int(s), None, "{s:?}");
        }
    }

    #[test]
    fn floor_division_rounds_down_like_python() {
        assert_eq!(floor_div(9500, 100), 95);
        assert_eq!(floor_div(-1, 100), -1);
        assert_eq!(floor_div(1, -100), -1);
        assert_eq!(floor_div(-100, 100), -1);
    }
}
