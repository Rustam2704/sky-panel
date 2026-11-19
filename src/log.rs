//! Structured log lines for the journal (step 1.8): `sky-panel: event=<name> key=value ...` on stderr.
//!
//! Under systemd the unit sets `SyslogIdentifier=sky-panel` (step 5.5), which gives the journal tag; stderr lines are
//! read by journald, which understands the `<N>` priority prefix when `JOURNAL_STREAM` says stderr is the journal
//! (sd-daemon(3)). Outside the journal (bench, terminal) the prefix is left out. No journald crate, no socket: the log
//! has one writer, the process's own stderr - or, when `SKY_PANEL_LOG_FILE` names a file, that file (opened once, appended
//! to; the bench uses it to keep the log out of the `WAYLAND_DEBUG` trace, which libwayland writes to stderr, REGISTER P85).
//! Each line, newline included, is ONE write call, so a line of another writer of the same stream cannot land inside it.
//! A line of the log file starts with the stamp wayland-backend puts in front of each `WAYLAND_DEBUG` line ([`wire_stamp`]),
//! so the bench can put the two files back in one order without sharing a stream (REGISTER P85: wayland-backend prints the
//! stamp and the message in separate writes, and a log line written between them broke both lines).

use std::ffi::OsStr;
use std::fs::File;
use std::io::Write;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
}

impl Level {
    /// sd-daemon(3) priority prefix.
    fn prefix(self) -> &'static str {
        match self {
            Level::Error => "<3>",
            Level::Warn => "<4>",
            Level::Info => "<6>",
            Level::Debug => "<7>",
        }
    }
}

/// A value is printed bare when it is a plain token, else Debug-quoted (so a line always splits on single spaces).
fn value(v: &str) -> String {
    if !v.is_empty() && v.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:/@,+".contains(c)) {
        v.to_string()
    } else {
        format!("{v:?}")
    }
}

/// The text of one log line, without the trailing newline.
pub fn format_event(level: Level, journal: bool, event: &str, fields: &[(&str, &str)]) -> String {
    let mut line = String::new();
    if journal {
        line.push_str(level.prefix());
    }
    line.push_str("sky-panel: event=");
    line.push_str(event);
    for (k, v) in fields {
        line.push(' ');
        line.push_str(k);
        line.push('=');
        line.push_str(&value(v));
    }
    line
}

/// The stamp of wayland-backend 0.3 (`debug.rs` `print_timestamp`): the wall-clock microseconds since the epoch cut to
/// 32 bits (it wraps every 71.6 minutes), as `[ms.µs]` with the milliseconds right-aligned in 7 places.
fn wire_stamp(now: SystemTime) -> String {
    let t = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let micros = (t.as_secs() * 1_000_000 + u64::from(t.subsec_micros())) as u32;
    format!("[{:7}.{:03}]", micros / 1000, micros % 1000)
}

/// The file `SKY_PANEL_LOG_FILE` names (empty = none), opened for appending; `None` when it is not set or cannot be opened.
fn open_log_file(value: Option<&OsStr>) -> Option<File> {
    let path = value.filter(|v| !v.is_empty())?;
    match std::fs::OpenOptions::new().create(true).append(true).open(path) {
        Ok(file) => Some(file),
        Err(e) => {
            // said once, where the lines go instead
            let line = format_event(Level::Error, false, "log-file-failed", &[("path", &path.to_string_lossy()), ("error", &e.to_string())]);
            let _ = write_line(&mut std::io::stderr().lock(), &line);
            None
        }
    }
}

/// The log's file, decided at the first line of the process's life.
fn log_file() -> Option<&'static Mutex<File>> {
    static FILE: OnceLock<Option<Mutex<File>>> = OnceLock::new();
    FILE.get_or_init(|| open_log_file(std::env::var_os("SKY_PANEL_LOG_FILE").as_deref()).map(Mutex::new)).as_ref()
}

/// The line and its newline in one buffer, handed over in one call (stderr and a `File` are unbuffered: one `write(2)`).
fn write_line(out: &mut dyn Write, line: &str) -> std::io::Result<()> {
    let mut bytes = Vec::with_capacity(line.len() + 1);
    bytes.extend_from_slice(line.as_bytes());
    bytes.push(b'\n');
    out.write_all(&bytes)
}

/// Write one event to the log file, else to stderr.
pub fn event(level: Level, name: &str, fields: &[(&str, &str)]) {
    // a failed write of the log has nowhere to be reported
    match log_file() {
        Some(file) => {
            let line = format!("{} {}", wire_stamp(SystemTime::now()), format_event(level, false, name, fields));
            let _ = write_line(&mut *file.lock().unwrap_or_else(PoisonError::into_inner), &line);
        }
        None => {
            let line = format_event(level, std::env::var_os("JOURNAL_STREAM").is_some(), name, fields);
            let _ = write_line(&mut std::io::stderr().lock(), &line);
        }
    }
}

pub fn info(name: &str, fields: &[(&str, &str)]) {
    event(Level::Info, name, fields);
}

/// `SKY_PANEL_DEBUG` set to anything but nothing or `0`: the debug lines are wanted.
fn debug_wanted(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| !v.is_empty() && v != "0")
}

/// A line for an investigation, not for every day: the pointer lines (`hover`, `light`) were half of the panel's journal
/// (night test 15.11, C-17). Written only when the panel was started with `SKY_PANEL_DEBUG=1` (the bench does that; on the
/// desktop: a drop-in of sky-panel.service with `Environment=SKY_PANEL_DEBUG=1`). The switch is here and not in the unit's
/// `LogLevelMax=`: journald applies that setting to system units only, a user unit's debug lines were stored all the same
/// (seen 15.11 after the install).
pub fn debug(name: &str, fields: &[(&str, &str)]) {
    static WANTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *WANTED.get_or_init(|| debug_wanted(std::env::var_os("SKY_PANEL_DEBUG").as_deref())) {
        event(Level::Debug, name, fields);
    }
}

pub fn warn(name: &str, fields: &[(&str, &str)]) {
    event(Level::Warn, name, fields);
}

pub fn error(name: &str, fields: &[(&str, &str)]) {
    event(Level::Error, name, fields);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_values_are_bare_and_odd_ones_quoted() {
        let line = format_event(Level::Info, false, "panel-add", &[("output", "Virtual-0"), ("note", "a b"), ("empty", "")]);
        assert_eq!(line, r#"sky-panel: event=panel-add output=Virtual-0 note="a b" empty="""#);
    }

    #[test]
    fn journal_prefix_follows_the_level() {
        assert!(format_event(Level::Error, true, "x", &[]).starts_with("<3>sky-panel: event=x"));
        assert!(format_event(Level::Warn, true, "x", &[]).starts_with("<4>"));
        assert!(format_event(Level::Info, true, "x", &[]).starts_with("<6>"));
        assert!(format_event(Level::Info, false, "x", &[]).starts_with("sky-panel:"));
    }

    #[test]
    fn debug_has_journald_priority_seven_and_plain_terminal_output() {
        assert_eq!(format_event(Level::Debug, true, "hover", &[("item", "a")]), "<7>sky-panel: event=hover item=a");
        assert_eq!(format_event(Level::Debug, false, "light", &[]), "sky-panel: event=light");
        use std::ffi::OsStr;
        assert!(!debug_wanted(None) && !debug_wanted(Some(OsStr::new(""))) && !debug_wanted(Some(OsStr::new("0"))));
        assert!(debug_wanted(Some(OsStr::new("1"))));
    }

    /// A writer that keeps every call apart, as a pipe shared with libwayland would see them.
    struct Calls(Vec<Vec<u8>>);
    impl Write for Calls {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.push(buf.to_vec());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }

    #[test]
    fn a_line_and_its_newline_are_one_write() {
        let mut out = Calls(Vec::new());
        write_line(&mut out, "sky-panel: event=x a=b").expect("write");
        assert_eq!(out.0, [b"sky-panel: event=x a=b\n".to_vec()]);
    }

    #[test]
    fn the_file_stamp_is_wayland_backends() {
        use std::time::Duration;
        // 1 763 560 000.123456 s -> micros mod 2^32 = 1 763 560 000 123 456 mod 4 294 967 296
        let at = UNIX_EPOCH + Duration::from_micros(1_763_560_000_123_456);
        let micros = (1_763_560_000_123_456_u64 % (1 << 32)) as u32;
        assert_eq!(wire_stamp(at), format!("[{:7}.{:03}]", micros / 1000, micros % 1000));
        assert_eq!(wire_stamp(UNIX_EPOCH + Duration::from_micros(1_234_567)), "[   1234.567]");
    }

    #[test]
    fn the_log_file_is_appended_to_and_unset_or_empty_means_stderr() {
        assert!(open_log_file(None).is_none());
        assert!(open_log_file(Some(OsStr::new(""))).is_none());
        let dir = std::env::temp_dir().join(format!("sky-panel-log-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("panel.log");
        std::fs::write(&path, "earlier\n").expect("earlier line");
        let mut file = open_log_file(Some(path.as_os_str())).expect("log file opens");
        write_line(&mut file, "sky-panel: event=one").expect("first");
        write_line(&mut file, "sky-panel: event=two").expect("second");
        assert_eq!(std::fs::read_to_string(&path).expect("log text"), "earlier\nsky-panel: event=one\nsky-panel: event=two\n");
        assert!(open_log_file(Some(dir.join("missing/panel.log").as_os_str())).is_none(), "a file that cannot be opened is stderr");
        std::fs::remove_dir_all(&dir).expect("temp dir removed");
    }
}
