//! What the clock and the date items read from the system (step 2.2a): local time, the screen DPI, the theme and the item's
//! `look`. The originals are `panel-clock` (`printf '%(%H%M %s %A %d %B %Y)T'`), `panel-date` (`%(%F)T`), `sky_text.dpi()` and
//! the `SKY_PANEL_KIND` override of `sky_theme.py` / `glyphs.py` / `clockface.py`; the pure parts are tested without the system.
//!
//! Local time is libc's (`localtime_r`, `strftime`): the same C library the bash `printf` and Python's `datetime` call, so the time
//! zone, DST and the locale of the weekday/month names are the original's by construction. `std` links libc already; the
//! functions are declared here and no crate is added.

use std::ffi::{CString, c_char, c_int, c_long};
use std::path::PathBuf;
use std::sync::Once;

use crate::render::text::{XrdbResult, dpi};
use crate::settings::pyvalue::{self, Value};
use crate::settings::{self, Config, LookOf};

/// glibc `struct tm` (x86_64 and aarch64 Linux).
#[repr(C)]
struct Tm {
    tm_sec: c_int,
    tm_min: c_int,
    tm_hour: c_int,
    tm_mday: c_int,
    tm_mon: c_int,
    tm_year: c_int,
    tm_wday: c_int,
    tm_yday: c_int,
    tm_isdst: c_int,
    tm_gmtoff: c_long,
    tm_zone: *const c_char,
}

unsafe extern "C" {
    fn localtime_r(t: *const i64, out: *mut Tm) -> *mut Tm;
    fn tzset();
    fn strftime(s: *mut c_char, max: usize, fmt: *const c_char, tm: *const Tm) -> usize;
    fn setlocale(category: c_int, locale: *const c_char) -> *const c_char;
}

/// glibc `LC_TIME`.
const LC_TIME: c_int = 2;

/// A calendar day (proleptic Gregorian), as Python's `datetime.date`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Civil {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

impl Civil {
    /// `datetime.date.fromisoformat("YYYY-MM-DD")`; the error text is Python's (`ValueError`).
    pub fn parse_iso(text: &str) -> Result<Civil, String> {
        let bad = || format!("Invalid isoformat string: '{text}'");
        let b = text.as_bytes();
        if b.len() != 10 || b[4] != b'-' || b[7] != b'-' || !text.is_ascii() {
            return Err(bad());
        }
        let num = |r: std::ops::Range<usize>| text[r].parse::<u32>().map_err(|_| bad());
        let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
        if year == 0 {
            return Err(format!("year {year} is out of range"));
        }
        if !(1..=12).contains(&month) {
            return Err(format!("month must be in 1..12, not {month}"));
        }
        let year = year as i32;
        let last = days_in_month(year, month);
        if day < 1 || day > last {
            return Err(format!("day {day} must be in range 1..{last}"));
        }
        Ok(Civil { year, month, day })
    }

    /// `date.isoweekday()`: Monday 1 ... Sunday 7.
    pub fn iso_weekday(&self) -> u32 {
        // 1970-01-01 was a Thursday (4)
        let days = days_from_civil(self.year, self.month, self.day);
        ((days + 3).rem_euclid(7) + 1) as u32
    }
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        _ => 28,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (i64::from(month) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The local wall time of one instant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    pub date: Civil,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl Local {
    /// `%H%M`, the text `panel-clock` compares with `panel-clock.min`.
    pub fn hhmm(&self) -> String {
        format!("{:02}{:02}", self.hour, self.minute)
    }

    /// `%F`, the day of `panel-date`'s cache key.
    pub fn iso_date(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.date.year, self.date.month, self.date.day)
    }
}

/// `localtime(secs)` in the process's time zone (`TZ`, else `/etc/localtime`), re-read at every call like a fresh `bash`/`python`
/// process would: a time zone changed while the panel runs shows at the next tick.
pub fn local(secs: i64) -> Option<Local> {
    let mut tm = Tm { tm_sec: 0, tm_min: 0, tm_hour: 0, tm_mday: 0, tm_mon: 0, tm_year: 0, tm_wday: 0, tm_yday: 0, tm_isdst: 0, tm_gmtoff: 0, tm_zone: std::ptr::null() };
    // SAFETY: `tm` is a valid, writable `struct tm`; `secs` outlives the call; `tzset` takes no arguments.
    let ok = unsafe {
        tzset();
        !localtime_r(&secs, &mut tm).is_null()
    };
    if !ok {
        return None;
    }
    Some(Local {
        date: Civil { year: tm.tm_year + 1900, month: u32::try_from(tm.tm_mon + 1).ok()?, day: u32::try_from(tm.tm_mday).ok()? },
        hour: u32::try_from(tm.tm_hour).ok()?,
        minute: u32::try_from(tm.tm_min).ok()?,
        second: u32::try_from(tm.tm_sec).ok()?,
    })
}

/// Re-reads the process's time zone (`TZ`, else `/etc/localtime`): `localtime_r` alone keeps the zone libc loaded last, so a
/// zone changed with `timedatectl set-timezone` shows only after this call.
pub fn reload_zone() {
    // SAFETY: `tzset` takes no arguments.
    unsafe {
        tzset();
    }
}

/// The UTC offset in seconds of the instant in local time (`tm_gmtoff`: DST included). `None` when libc refuses.
pub fn utc_offset(secs: i64) -> Option<c_long> {
    let mut tm = Tm { tm_sec: 0, tm_min: 0, tm_hour: 0, tm_mday: 0, tm_mon: 0, tm_year: 0, tm_wday: 0, tm_yday: 0, tm_isdst: 0, tm_gmtoff: 0, tm_zone: std::ptr::null() };
    // SAFETY: `tm` is a valid, writable `struct tm`; `secs` outlives the call; `tzset` takes no arguments.
    let ok = unsafe {
        tzset();
        !localtime_r(&secs, &mut tm).is_null()
    };
    ok.then_some(tm.tm_gmtoff)
}

/// `strftime(format)` of the instant in local time, names in the locale of `LC_TIME` (set from the environment once, like bash
/// does at start). `None` when libc refuses.
pub fn strftime_local(secs: i64, format: &str) -> Option<String> {
    static LOCALE: Once = Once::new();
    LOCALE.call_once(|| {
        // SAFETY: an empty locale name selects the environment's; the returned pointer is not used.
        unsafe {
            setlocale(LC_TIME, c"".as_ptr());
        }
    });
    let fmt = CString::new(format).ok()?;
    let mut tm = Tm { tm_sec: 0, tm_min: 0, tm_hour: 0, tm_mday: 0, tm_mon: 0, tm_year: 0, tm_wday: 0, tm_yday: 0, tm_isdst: 0, tm_gmtoff: 0, tm_zone: std::ptr::null() };
    let mut buf = vec![0u8; 256];
    // SAFETY: valid `tm`; `buf` is writable for `buf.len()` bytes; `fmt` is NUL-terminated.
    let n = unsafe {
        tzset();
        if localtime_r(&secs, &mut tm).is_null() {
            return None;
        }
        strftime(buf.as_mut_ptr().cast::<c_char>(), buf.len(), fmt.as_ptr(), &tm)
    };
    if n == 0 {
        return None;
    }
    buf.truncate(n);
    String::from_utf8(buf).ok()
}

/// The clock's tooltip (`panel-clock`: `%A %d %B %Y` printed as four words, so a single space between them): "Wednesday 04
/// November 2026". Not the date item's tooltip (that one has a comma and no zero padding, `data::date::tooltip`).
pub fn clock_tooltip(secs: i64) -> Option<String> {
    strftime_local(secs, "%A %d %B %Y").map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// `sky_text.dpi()`: `xrdb -query`, else `~/.Xresources`, else 96. The panel does not ask `xrdb`: genmond, the original's only
/// caller, ran without `DISPLAY`, so `xrdb -query` always failed there and the file was the effective source (the file is also what
/// `sky-panel-apply` loads into the X server); one source, no process to spawn (deviation recorded in deviations.md).
pub fn system_dpi(env: &dyn Fn(&str) -> Option<String>, log: &mut dyn FnMut(&str)) -> f64 {
    let path = PathBuf::from(env("HOME").unwrap_or_default()).join(".Xresources");
    let shown = path.display().to_string();
    dpi(&mut || XrdbResult::Ran(1, String::new()), &mut || std::fs::read_to_string(&path), &shown, log)
}

/// The theme and the item's look as `sky_theme.THEME` sees them in a renderer started with `SKY_PANEL_KIND=<kind>`: the theme
/// tokens; with a `panel.json` present, `accent light muted text` from `look(kind)` and the item's `color` over `light`.
#[derive(Clone, Debug)]
pub struct Look {
    theme: Value,
    item: Option<Value>,
}

impl Look {
    /// Pure form: `cfg` is the validated `panel.json` when the file exists (`default_config_path().is_file()`), else `None`.
    /// A `look()` that raises leaves the plain theme (the originals catch every exception there).
    pub fn from_parts(kind: &str, theme: Value, cfg: Option<&Config>) -> Look {
        let item = cfg.and_then(|c| settings::look(LookOf::Name(kind), c, &theme).ok());
        Look { theme, item }
    }

    /// Reads `theme.json` (`theme::theme_path`) of this system; `cfg` is the `panel.json` the caller has already read (`Some` only
    /// when the file exists), so that one reading of the settings shows every item the same file.
    pub fn load_system_with(kind: &str, env: &dyn Fn(&str) -> Option<String>, cfg: Option<&Config>) -> Result<Look, String> {
        let path = crate::theme::theme_path(env).ok_or("neither SKY_THEME, XDG_DATA_HOME nor HOME is set")?;
        let text = std::fs::read_to_string(&path).map_err(|e| format!("theme {}: {e}", path.display()))?;
        let theme = pyvalue::parse(&text).map_err(|e| format!("theme {}: {}", path.display(), e.0))?;
        Ok(Look::from_parts(kind, theme, cfg))
    }

    /// A theme token (`THEME[name]`) with the per-item override; `None` when the theme lacks it (Python: `KeyError`).
    pub fn token(&self, name: &str) -> Option<String> {
        let from = |v: Option<&Value>| v.filter(|v| !matches!(v, Value::Null)).and_then(Value::as_str).map(str::to_string);
        if let Some(item) = &self.item {
            if name == "light"
                && let Some(c) = item.get("color").filter(|c| c.truthy()).and_then(Value::as_str)
            {
                return Some(c.to_string());
            }
            if matches!(name, "accent" | "light" | "muted" | "text")
                && let Some(v) = from(item.get(name))
            {
                return Some(v);
            }
        }
        from(self.theme.get(name))
    }

    /// A string token of `theme.json` that no look overrides (`panel_font`).
    pub fn theme_str(&self, name: &str) -> Option<String> {
        self.theme.get(name).and_then(Value::as_str).map(str::to_string)
    }

    /// An integer token of `theme.json` (`panel_gap`).
    pub fn theme_int(&self, name: &str) -> Option<i64> {
        self.theme.get(name).and_then(|v| v.to_int().ok())
    }

    /// The item's font file when `panel.json` names one that is a file (`look("clock").get("font")` + `Path.is_file()`).
    pub fn font_file(&self) -> Option<PathBuf> {
        let v = self.item.as_ref()?.get("font")?;
        let p = PathBuf::from(v.as_str().filter(|s| !s.is_empty())?);
        p.is_file().then_some(p)
    }

    /// `look.text_scale` (1.0 without a `panel.json`).
    pub fn text_scale(&self) -> f64 {
        self.item.as_ref().and_then(|i| i.get("text_scale")).and_then(|v| v.to_float().ok()).unwrap_or(1.0)
    }
}

/// The directory of the Diablo faces: `$SKY_FONT_DIR`, else `~/.local/share/fonts` (where `tools/desktop.py` installs them).
pub fn font_dir(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    env("SKY_FONT_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| env("HOME").filter(|h| !h.is_empty()).map(|h| PathBuf::from(h).join(".local/share/fonts")))
}

/// The `sky-desktop` share directory (translations): `$SKY_DESKTOP_SHARE`, else `$XDG_DATA_HOME|~/.local/share` + `/sky-desktop`.
pub fn share_dir(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if let Some(d) = env("SKY_DESKTOP_SHARE").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(d));
    }
    let data = match env("XDG_DATA_HOME").filter(|d| !d.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => PathBuf::from(env("HOME").filter(|h| !h.is_empty())?).join(".local/share"),
    };
    Some(data.join("sky-desktop"))
}

/// The panel's own share directory, `$XDG_DATA_HOME|~/.local/share` + `/sky-panel` (the update engine keeps the builds in it, under
/// `versions/`): what belongs to the panel alone and is no part of the program, i.e. the person's pictures. [`share_dir`] is the folder
/// of the whole desktop (project setup), which other programs read as well.
pub fn own_share_dir(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let data = match env("XDG_DATA_HOME").map(PathBuf::from).filter(|d| d.is_absolute()) {
        Some(d) => d,
        None => PathBuf::from(env("HOME").filter(|h| !h.is_empty())?).join(".local/share"),
    };
    Some(data.join("sky-panel"))
}

/// The real environment.
pub fn process_env(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Env, FcMatch};

    #[test]
    fn iso_dates_parse_like_python() {
        assert_eq!(Civil::parse_iso("2026-11-04"), Ok(Civil { year: 2026, month: 11, day: 4 }));
        assert_eq!(Civil::parse_iso("2026-13-45"), Err("month must be in 1..12, not 13".to_string()));
        assert_eq!(Civil::parse_iso("2026-02-29"), Err("day 29 must be in range 1..28".to_string()));
        assert!(Civil::parse_iso("2024-02-29").is_ok());
        assert!(Civil::parse_iso("26-11-04").is_err());
    }

    /// The panel's own folder follows the data home alone: the folder of the desktop does not move it.
    #[test]
    fn the_panels_own_share_is_not_the_desktops() {
        let of = |vars: &'static [(&str, &str)]| own_share_dir(&move |k| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string()));
        assert_eq!(of(&[("HOME", "/h"), ("SKY_DESKTOP_SHARE", "/desk")]), Some("/h/.local/share/sky-panel".into()));
        assert_eq!(of(&[("HOME", "/h"), ("XDG_DATA_HOME", "/d")]), Some("/d/sky-panel".into()));
        assert_eq!(of(&[("HOME", "/h"), ("XDG_DATA_HOME", "relative")]), Some("/h/.local/share/sky-panel".into()));
        assert_eq!(of(&[]), None);
    }

    #[test]
    fn the_iso_weekday_of_known_days() {
        let wd = |s: &str| Civil::parse_iso(s).map(|c| c.iso_weekday());
        assert_eq!(wd("2026-11-04"), Ok(3), "Wednesday");
        assert_eq!(wd("2026-11-01"), Ok(7), "Sunday");
        assert_eq!(wd("2026-11-02"), Ok(1), "Monday");
        assert_eq!(wd("1970-01-01"), Ok(4), "Thursday");
        assert_eq!(wd("2000-02-29"), Ok(2), "Tuesday");
        assert_eq!(wd("2026-01-31"), Ok(6), "Saturday");
    }

    /// `localtime` is the system's: it must equal what `date` prints for the same instant in the same zone.
    #[test]
    fn local_time_is_what_date_prints() {
        for secs in [1_793_786_400_i64, 1_700_000_000, 1_711_846_800, 0] {
            let out = std::process::Command::new("date").args(["-d", &format!("@{secs}"), "+%H%M %F"]).output().expect("date");
            let want = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let got = local(secs).expect("local");
            assert_eq!(format!("{} {}", got.hhmm(), got.iso_date()), want, "epoch {secs}");
        }
    }

    /// The offset is the system's: it must equal what `date +%z` prints for the same instant.
    #[test]
    fn utc_offset_is_what_date_prints() {
        reload_zone();
        for secs in [1_793_786_400_i64, 1_711_846_800, 1_720_000_000] {
            let out = std::process::Command::new("date").args(["-d", &format!("@{secs}"), "+%z"]).output().expect("date");
            let z = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let (sign, digits) = z.split_at(1);
            let minutes = digits[..2].parse::<c_long>().expect("hours") * 60 + digits[2..].parse::<c_long>().expect("minutes");
            let want = if sign == "-" { -minutes * 60 } else { minutes * 60 };
            assert_eq!(utc_offset(secs), Some(want), "epoch {secs}");
        }
    }

    #[test]
    fn strftime_formats_with_libc() {
        assert_eq!(strftime_local(1_793_786_400, "%Y").as_deref(), Some("2026"));
        assert!(strftime_local(1_793_786_400, "").is_none(), "empty output is no output");
    }

    // parity: ITX-010 parity: G2-142
    #[test]
    fn the_clock_tooltip_is_weekday_zero_padded_day_month_year() {
        let words: Vec<String> = clock_tooltip(1_793_786_400).expect("tooltip").split(' ').map(str::to_string).collect();
        assert_eq!(words.len(), 4, "{words:?}");
        assert_eq!(words[1], "04", "the day is zero padded (the date item's tooltip is not)");
        assert_eq!(words[3], "2026");
        // under the C and English locales the names are English; elsewhere they are libc's, as bash's printf gave them
        if std::env::var("LC_ALL").or_else(|_| std::env::var("LANG")).is_ok_and(|l| l.starts_with("en") || l.starts_with("C")) {
            assert_eq!((words[0].as_str(), words[2].as_str()), ("Wednesday", "November"));
        }
    }

    #[test]
    fn dpi_is_the_xresources_value_else_96() {
        let dir = crate::scratch::ScratchDir::new("clock-378");
        std::fs::write(dir.join(".Xresources"), "Xft.dpi: 144\n").expect("write");
        let home = dir.display().to_string();
        let env = move |k: &str| (k == "HOME").then(|| home.clone());
        let mut lines = Vec::new();
        assert_eq!(system_dpi(&env, &mut |l| lines.push(l.to_string())), 144.0);
        assert!(lines.is_empty(), "{lines:?}");
        std::fs::remove_file(dir.join(".Xresources")).expect("rm");
        let mut lines = Vec::new();
        assert_eq!(system_dpi(&env, &mut |l| lines.push(l.to_string())), 96.0);
        assert_eq!(lines.len(), 1, "one line says why: {lines:?}");
    }

    /// `panel.json` through the real loader: the item's font file and `text_scale` reach the drawing rules.
    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
    fn the_look_takes_the_font_file_and_text_scale_from_panel_json() {
        struct Fc;
        impl FcMatch for Fc {
            fn file_of(&self, _: &str) -> Result<String, settings::FcFailure> {
                Ok("/usr/share/fonts/TTF/DSEG7Classic-Bold.ttf".to_string())
            }
        }
        let theme = pyvalue::parse(r##"{"foreground": "#dfe8ee", "light": "#48daf9"}"##).expect("theme");
        let env = Env { fc: &Fc, cwd: PathBuf::from("/") };
        let cfg = settings::load_text(Some(r#"{"items": [], "look": {"font": "DSEG7 Classic", "text_scale": 1.5}}"#), &env);
        let look = Look::from_parts("clock", theme.clone(), Some(&cfg));
        assert_eq!(look.text_scale(), 1.5);
        assert_eq!(look.font_file(), Some(PathBuf::from("/usr/share/fonts/TTF/DSEG7Classic-Bold.ttf")));
        let none = Look::from_parts("clock", theme, None);
        assert_eq!((none.text_scale(), none.font_file()), (1.0, None), "without panel.json: the defaults");
    }

    #[test]
    fn the_look_overrides_four_tokens_and_the_item_colour_wins_over_light() {
        let theme = pyvalue::parse(r##"{"foreground": "#dfe8ee", "light": "#48daf9", "text": "#c6d0d9", "accent": "#0d8ecb", "muted": "#888888", "panel_gap": 12, "panel_font": "Diablo 18"}"##).expect("theme");
        let plain = Look::from_parts("clock", theme.clone(), None);
        assert_eq!(plain.token("light").as_deref(), Some("#48daf9"));
        assert_eq!(plain.token("nope"), None);
        assert_eq!(plain.theme_int("panel_gap"), Some(12));
        assert_eq!(plain.text_scale(), 1.0);
        let cfg = Config::defaults();
        let with = Look::from_parts("clock", theme, Some(&cfg));
        assert_eq!(with.token("foreground").as_deref(), Some("#dfe8ee"));
        assert_eq!(with.token("light").as_deref(), Some("#48daf9"), "no panel.json colour: the theme's light");
    }
}
