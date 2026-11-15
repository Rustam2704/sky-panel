//! Structured log lines for the journal (step 1.8): `sky-panel: event=<name> key=value ...` on stderr.
//!
//! Under systemd the unit sets `SyslogIdentifier=sky-panel` (step 5.5), which gives the journal tag; stderr lines are
//! read by journald, which understands the `<N>` priority prefix when `JOURNAL_STREAM` says stderr is the journal
//! (sd-daemon(3)). Outside the journal (bench, terminal) the prefix is left out. No journald crate, no socket: the log
//! has one writer, the process's own stderr.

use std::io::Write;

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

/// Write one event to stderr.
pub fn event(level: Level, name: &str, fields: &[(&str, &str)]) {
    let line = format_event(level, std::env::var_os("JOURNAL_STREAM").is_some(), name, fields);
    // a failed write to stderr has nowhere to be reported
    let _ = writeln!(std::io::stderr().lock(), "{line}");
}

pub fn info(name: &str, fields: &[(&str, &str)]) {
    event(Level::Info, name, fields);
}

pub fn debug(name: &str, fields: &[(&str, &str)]) {
    event(Level::Debug, name, fields);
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
    }
}
