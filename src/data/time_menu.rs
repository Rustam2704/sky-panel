//! Data and workers for the clock menu and its date-and-time settings window (`timemenu.py`). The window is a separate consumer
//! of this module. The commands are the original's argv, run without a shell; nothing polls: the state is read once per `read()`
//! and once after each action.
//!
//! The zone shown is the system zone as `timedatectl` reports it; the digits and the UTC offset are the process's local time
//! (libc). The original looked the named zone up with `ZoneInfo`: the same instant and offset, because the name is the system
//! zone. Every worker calls [`clock::reload_zone`] before it hands its event over, so a changed zone is libc's zone too.

use std::ffi::c_long;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::data::clock::{self, Civil};
use crate::data::strings::Strings;

/// `timemenu.py:21-22`, same order.
pub const ZONES: [&str; 8] = ["Europe/Kyiv", "Europe/Warsaw", "Europe/Berlin", "Europe/London",
    "UTC", "Asia/Tbilisi", "Asia/Yerevan", "America/New_York"];

/// The timeout of the two `timedatectl show` reads (`timemenu.py:77`, `:325`).
pub const READ_TIMEOUT: Duration = Duration::from_secs(3);
/// The timeout of an action (`timemenu.py:215`, `:352`).
pub const JOB_TIMEOUT: Duration = Duration::from_secs(30);

/// `NTPSynchronized`: `yes` / `no` / anything else or missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Synced { Yes, No, Unknown }

/// One `timedatectl` snapshot. `zone` is `None` when the field was missing or empty, or the read failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State { pub zone: Option<String>, pub synced: Synced }

impl State {
    /// A failed read (`timemenu.py:81-82`: no fields).
    pub fn unknown() -> State { State { zone: None, synced: Synced::Unknown } }
}

fn words(list: &[&str]) -> Vec<String> { list.iter().map(|w| (*w).to_string()).collect() }

pub fn state_argv() -> Vec<String> {
    words(&["timedatectl", "show", "-p", "TimeUSec", "-p", "Timezone", "-p", "NTPSynchronized"])
}

/// `timemenu.py:80,89`: lines `KEY=VALUE` (split at the first `=`, the last line of a key wins); an empty `Timezone` is `None`.
pub fn parse_state(stdout: &str) -> State {
    let (mut zone, mut synced) = (None, None);
    for line in stdout.lines() {
        let Some((key, value)) = line.split_once('=') else { continue };
        match key {
            "Timezone" => zone = Some(value),
            "NTPSynchronized" => synced = Some(value),
            _ => {}
        }
    }
    let synced = match synced { Some("yes") => Synced::Yes, Some("no") => Synced::No, _ => Synced::Unknown };
    State { zone: zone.filter(|z| !z.is_empty()).map(str::to_string), synced }
}

/// The zone the menu shows: the system zone, or `clock.unknown_zone`.
pub fn zone_text(strings: &Strings, state: &State) -> String {
    state.zone.clone().unwrap_or_else(|| strings.t("clock.unknown_zone").to_string())
}

/// `format_zone_line` (`timemenu.py:42-52`): "Europe/Kyiv · UTC+2", "… · UTC+5:30", negative with U+2212: "… · UTC−5".
pub fn zone_line(zone: &str, offset_minutes: i32) -> String {
    let sign = if offset_minutes >= 0 { '+' } else { '−' };
    let minutes = offset_minutes.unsigned_abs();
    let (hours, rest) = (minutes / 60, minutes % 60);
    let suffix = if rest != 0 { format!(":{rest:02}") } else { String::new() };
    format!("{zone} · UTC{sign}{hours}{suffix}")
}

/// The local UTC offset of the instant in whole minutes (floor, as `total_seconds() // 60`); 0 when libc refuses
/// (`(offset or timedelta())`).
pub fn local_offset_minutes(secs: i64) -> i32 {
    clock::utc_offset(secs).map_or(0, |s: c_long| i32::try_from(s.div_euclid(60)).unwrap_or(0))
}

/// `sync_label` (`timemenu.py:55-56`).
pub fn sync_label(strings: &Strings, synced: Synced) -> &str {
    match synced {
        Synced::Yes => strings.t("clock.state.synchronized"),
        Synced::No => strings.t("clock.state.not_synchronized"),
        Synced::Unknown => strings.t("clock.state.unknown"),
    }
}

/// The line under the date (`timemenu.py:153`): zone, offset, sync state.
pub fn zone_status_line(strings: &Strings, state: &State, offset_minutes: i32) -> String {
    format!("{} · {}", zone_line(&zone_text(strings, state), offset_minutes), sync_label(strings, state.synced))
}

/// `format_date` (`timemenu.py:36-39`): the names from the strings, not `LC_TIME`; upper-cased (Unicode).
pub fn full_date(strings: &Strings, day: &Civil) -> String {
    let week = format!("date.week.{}", day.iso_weekday());
    let month = format!("date.month.{}", day.month);
    let (number, year) = (day.day.to_string(), day.year.to_string());
    strings.tn("clock.full_date", &[strings.t(&week), &number, strings.t(&month), &year]).to_uppercase()
}

/// `zone_rows` (`timemenu.py:68-70`): every zone of [`ZONES`], marked when it is the current one.
pub fn zone_rows(current: Option<&str>) -> Vec<(&'static str, bool)> {
    ZONES.iter().map(|zone| (*zone, Some(*zone) == current)).collect()
}

/// An action of the menu (`SyncNow`, `SetZone`) or of the settings window (`SetNtp`, `SetTime`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job { SyncNow, SetZone(String), SetNtp(bool), SetTime { date: String, time: String } }

impl Job {
    /// `timemenu.py:236`, `:239`, `:376`, `:65`.
    pub fn argv(&self) -> Vec<String> {
        match self {
            Job::SyncNow => words(&["sudo", "-n", "systemctl", "restart", "systemd-timesyncd"]),
            Job::SetZone(zone) => words(&["sudo", "-n", "timedatectl", "set-timezone", zone]),
            Job::SetNtp(on) => words(&["sudo", "-n", "timedatectl", "set-ntp", if *on { "true" } else { "false" }]),
            Job::SetTime { date, time } => {
                let mut argv = words(&["sudo", "-n", "timedatectl", "set-time"]);
                argv.push(format!("{date} {time}"));
                argv
            }
        }
    }
}

fn all_digits(bytes: &[u8]) -> bool { bytes.iter().all(u8::is_ascii_digit) }

/// `set_time_command` (`timemenu.py:59-65`): `None` unless the date is exactly `YYYY-MM-DD` of a real day (0001-9999) and the time
/// exactly `HH:MM:SS` (00-23, 00-59, 00-59); nothing is trimmed. `None` shows `clock.invalid_datetime`.
pub fn set_time_job(date_text: &str, time_text: &str) -> Option<Job> {
    let d = date_text.as_bytes();
    let date_ok = d.len() == 10 && d[4] == b'-' && d[7] == b'-' && all_digits(&d[0..4]) && all_digits(&d[5..7]) && all_digits(&d[8..10])
        && Civil::parse_iso(date_text).is_ok();
    let t = time_text.as_bytes();
    let time_ok = t.len() == 8 && t[2] == b':' && t[5] == b':' && all_digits(&t[0..2]) && all_digits(&t[3..5]) && all_digits(&t[6..8])
        && (t[0], t[1]) <= (b'2', b'3') && t[3] <= b'5' && t[6] <= b'5';
    (date_ok && time_ok).then(|| Job::SetTime { date: date_text.to_string(), time: time_text.to_string() })
}

/// "Other zone…" (`timemenu.py:264-269`): `tzselect` in a held kitty, `LC_ALL=C` put in through `env`.
pub fn other_zone_argv() -> Vec<String> {
    words(&["env", "LC_ALL=C", "kitty", "--hold", "-e", "bash", "-c",
        "zone=$(tzselect) || exit; sudo -n timedatectl set-timezone \"$zone\"; timedatectl show -p Timezone"])
}

/// The settings window's NTP read (`timemenu.py:324`).
pub fn ntp_argv() -> Vec<String> { words(&["timedatectl", "show", "-p", "NTP", "--value"]) }

/// A finished action and the state read after it. `ok` = exit code 0. The raw pieces of a failure are kept because the menu
/// shows the last line of stderr and the settings window the whole of it: `stderr` is the trimmed stderr of the run, `failure`
/// the text of a spawn or timeout failure (then `stderr` is empty).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finished { pub job: Job, pub ok: bool, pub stderr: String, pub failure: Option<String>, pub state: State }

impl Finished {
    /// The menu's failure text (`timemenu.py:217-219`): the spawn/timeout text, else the last line of stderr, else
    /// `clock.command_failed`.
    pub fn menu_error(&self, strings: &Strings) -> String {
        match &self.failure {
            Some(text) => text.clone(),
            None => self.stderr.lines().last().filter(|_| !self.stderr.is_empty()).map_or_else(
                || strings.t("clock.command_failed").to_string(), str::to_string),
        }
    }

    /// The settings window's failure text (`timemenu.py:353-356`): the spawn/timeout text, else the whole stderr, else
    /// `clock.command_failed`.
    pub fn settings_error(&self, strings: &Strings) -> String {
        match &self.failure {
            Some(text) => text.clone(),
            None if self.stderr.is_empty() => strings.t("clock.command_failed").to_string(),
            None => self.stderr.clone(),
        }
    }
}

/// The text a job shows when it succeeded (`timemenu.py:236`, `:239`, `:377`, `:385`).
pub fn success_text(strings: &Strings, job: &Job) -> String {
    match job {
        Job::SyncNow => strings.t("clock.sync.requested").to_string(),
        Job::SetZone(zone) => strings.t1("clock.tz.changed", zone),
        Job::SetNtp(true) => strings.t("clock.ntp_enabled").to_string(),
        Job::SetNtp(false) => strings.t("clock.ntp_disabled").to_string(),
        Job::SetTime { .. } => strings.t("clock.time_set").to_string(),
    }
}

/// The menu's status line after "Auto" was switched on.
pub fn auto_status(strings: &Strings, followed: &crate::data::zone_auto::Followed) -> String {
    use crate::data::zone_auto::Followed;
    match followed {
        Followed::Set(zone) | Followed::Same(zone) => strings.t1("clock.tz.auto", zone),
        Followed::NoZone => strings.t("clock.tz.auto_no_place").to_string(),
        Followed::Failed(text) => text.clone(),
        Followed::Off => String::new(),
    }
}

/// The menu's status line after a job (`timemenu.py:226`): a sync is "Last sync: …" with the success or the error; any other
/// job its success text or the error.
pub fn menu_status(strings: &Strings, done: &Finished) -> String {
    let text = if done.ok { success_text(strings, &done.job) } else { done.menu_error(strings) };
    if done.job == Job::SyncNow { strings.t1("clock.last_sync", &text) } else { text }
}

/// The settings window's status after a job (`timemenu.py:353`): the success text or the whole error.
pub fn settings_status(strings: &Strings, done: &Finished) -> String {
    if done.ok { success_text(strings, &done.job) } else { done.settings_error(strings) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    State(State),
    Finished(Finished),
    /// `timemenu.py:322-329`: `Ok(stdout == "yes")` on exit 0; `Err(trimmed stderr, possibly empty)` on another exit, or the
    /// spawn/timeout text.
    Ntp(Result<bool, String>),
    /// "Auto" was switched on and the zone followed the weather place; then a state read.
    Auto(crate::data::zone_auto::Followed, State),
}

/// What one command gave: the exit code (-1 when a signal ended it), stdout and stderr (lossy UTF-8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output { pub code: i32, pub stdout: String, pub stderr: String }

pub trait Runner: Send + Sync {
    /// Runs `argv` without a shell; `Err` is the text of a spawn or timeout failure.
    fn run(&self, argv: &[String], timeout: Duration) -> Result<Output, String>;
    /// The target of the link `/etc/localtime`, which names the system zone (`localtime(5)`): the zone without a program. `None`: not
    /// known this way, `timedatectl` is asked.
    fn localtime(&self) -> Option<PathBuf> { None }
}

/// `std::process`, stdin null, stdout and stderr read to the end; killed and reaped at the timeout.
pub struct SystemRunner;

impl Runner for SystemRunner {
    fn localtime(&self) -> Option<PathBuf> { std::fs::read_link("/etc/localtime").ok() }

    fn run(&self, argv: &[String], timeout: Duration) -> Result<Output, String> {
        let deadline = Instant::now() + timeout;
        let (program, args) = argv.split_first().ok_or("empty command")?;
        let mut child = Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())
            .spawn().map_err(|e| format!("{e}: '{program}'"))?;
        let pipes: [Option<Box<dyn Read + Send>>; 2] = [child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>),
            child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>)];
        let (sender, receiver) = mpsc::channel();
        for (index, pipe) in pipes.into_iter().enumerate() {
            let sender = sender.clone();
            let spawned = std::thread::Builder::new().name("time-menu-pipe".into()).spawn(move || {
                let mut bytes = Vec::new();
                if let Some(mut pipe) = pipe { let _ = pipe.read_to_end(&mut bytes); }
                let _ = sender.send((index, bytes));
            });
            if let Err(e) = spawned {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string());
            }
        }
        drop(sender);
        let mut out = [Vec::new(), Vec::new()];
        for _ in 0..2 {
            match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok((index, bytes)) => out[index] = bytes,
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("Command '{}' timed out after {} seconds", argv.join(" "), timeout.as_secs_f64()));
                }
            }
        }
        // Both pipes are closed: the child has exited (or closed them on purpose, then `wait` follows it to its end).
        let status = child.wait().map_err(|e| e.to_string())?;
        let [stdout, stderr] = out;
        Ok(Output { code: status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned() })
    }
}

/// `read_state` (`timemenu.py:73-89`) without the date: a failed read is [`State::unknown`].
pub fn read_state(runner: &dyn Runner) -> State {
    match runner.run(&state_argv(), READ_TIMEOUT) {
        Ok(out) if out.code == 0 => parse_state(&out.stdout),
        _ => State::unknown(),
    }
}

/// The job (`timemenu.py:213-220`, `:350-356`), then a state read.
pub fn run_job(runner: &dyn Runner, job: Job) -> Finished {
    let (ok, stderr, failure) = match runner.run(&job.argv(), JOB_TIMEOUT) {
        Ok(out) => (out.code == 0, out.stderr.trim().to_string(), None),
        Err(text) => (false, String::new(), Some(text)),
    };
    Finished { job, ok, stderr, failure, state: read_state(runner) }
}

/// `load_ntp` (`timemenu.py:322-329`).
pub fn read_ntp(runner: &dyn Runner) -> Result<bool, String> {
    match runner.run(&ntp_argv(), READ_TIMEOUT) {
        Ok(out) if out.code == 0 => Ok(out.stdout.trim() == "yes"),
        Ok(out) => Err(out.stderr.trim().to_string()),
        Err(text) => Err(text),
    }
}

pub struct Service {
    runner: Arc<dyn Runner>,
    inbox: Arc<Mutex<Vec<Event>>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Service {
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Service { Service::with(Arc::new(SystemRunner), wake) }

    pub fn with(runner: Arc<dyn Runner>, wake: Arc<dyn Fn() + Send + Sync>) -> Service {
        Service { runner, inbox: Arc::new(Mutex::new(Vec::new())), wake }
    }

    /// One worker: its commands, then libc re-reads the zone, then the event goes to the inbox and the window is woken.
    fn spawn(&self, name: &str, work: impl FnOnce(&dyn Runner) -> Event + Send + 'static) {
        let (runner, inbox, wake) = (Arc::clone(&self.runner), Arc::clone(&self.inbox), Arc::clone(&self.wake));
        if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(move || {
            let event = work(runner.as_ref());
            clock::reload_zone();
            inbox.lock().unwrap_or_else(PoisonError::into_inner).push(event);
            wake();
        }) { crate::log::warn("time-menu-thread-failed", &[("error", &e.to_string())]); }
    }

    /// A state read -> [`Event::State`].
    pub fn read(&self) { self.spawn("time-menu-read", |runner| Event::State(read_state(runner))); }

    /// The job, then a state read -> [`Event::Finished`].
    pub fn start(&self, job: Job) { self.spawn("time-menu-job", move |runner| Event::Finished(run_job(runner, job))); }

    /// "Auto" on: the flag file, then the weather worker is asked to follow its place
    /// ([`weather::follow_zone`](crate::data::weather::follow_zone)) and answers with the outcome, then a state read ->
    /// [`Event::Auto`]. A failed flag write, or no worker to answer, is
    /// [`Followed::Failed`](crate::data::zone_auto::Followed::Failed).
    pub fn auto_on(&self, paths: crate::data::weather::Paths) {
        use crate::data::weather;
        use crate::data::zone_auto::{self, Followed};
        self.spawn("time-menu-auto", move |runner| {
            let followed = match zone_auto::set(&paths, true) {
                Ok(()) => weather::follow_zone(&paths).and_then(|answer| answer.recv().ok())
                    .unwrap_or_else(|| Followed::Failed("the weather is not running".into())),
                Err(e) => Followed::Failed(e.to_string()),
            };
            Event::Auto(followed, read_state(runner))
        });
    }

    /// The NTP read of the settings window -> [`Event::Ntp`].
    pub fn read_ntp(&self) { self.spawn("time-menu-ntp", |runner| Event::Ntp(read_ntp(runner))); }

    pub fn take(&self) -> Vec<Event> { std::mem::take(&mut *self.inbox.lock().unwrap_or_else(PoisonError::into_inner)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = "TimeUSec=Wed 2026-11-18 22:44:43 EET\nTimezone=Europe/Kyiv\nNTPSynchronized=yes\n";

    #[test]
    fn state_parsing() {
        assert_eq!(parse_state(FULL), State { zone: Some("Europe/Kyiv".into()), synced: Synced::Yes });
        assert_eq!(parse_state("Timezone=\nNTPSynchronized=no\n"), State { zone: None, synced: Synced::No });
        assert_eq!(parse_state(""), State::unknown());
        assert_eq!(parse_state("Timezone=UTC\nNTPSynchronized=maybe"), State { zone: Some("UTC".into()), synced: Synced::Unknown });
        assert_eq!(parse_state("garbage\nTimezone=A=B\n"), State { zone: Some("A=B".into()), synced: Synced::Unknown });
        assert_eq!(state_argv(), ["timedatectl", "show", "-p", "TimeUSec", "-p", "Timezone", "-p", "NTPSynchronized"]);
    }

    #[test]
    fn zone_lines() {
        assert_eq!(zone_line("Europe/Kyiv", 120), "Europe/Kyiv · UTC+2");
        assert_eq!(zone_line("Europe/Kyiv", 180), "Europe/Kyiv · UTC+3");
        assert_eq!(zone_line("UTC", 0), "UTC · UTC+0");
        assert_eq!(zone_line("Asia/Kolkata", 330), "Asia/Kolkata · UTC+5:30");
        assert_eq!(zone_line("America/New_York", -300), "America/New_York · UTC\u{2212}5");
        assert_eq!(zone_line("America/St_Johns", -210), "America/St_Johns · UTC\u{2212}3:30");
        let strings = Strings::english();
        assert_eq!(zone_status_line(&strings, &parse_state(FULL), 120), "Europe/Kyiv · UTC+2 · synchronized");
        assert_eq!(zone_status_line(&strings, &State::unknown(), -300), "Unknown time zone · UTC\u{2212}5 · sync state unknown");
        assert_eq!(sync_label(&strings, Synced::No), "not synchronized");
        assert_eq!(zone_text(&strings, &State { zone: Some("UTC".into()), synced: Synced::No }), "UTC");
        let secs = 1_793_786_400;
        assert_eq!(local_offset_minutes(secs) * 60, i32::try_from(clock::utc_offset(secs).expect("offset")).expect("i32"));
    }

    #[test]
    fn full_dates() {
        let strings = Strings::english();
        assert_eq!(full_date(&strings, &Civil { year: 2026, month: 11, day: 18 }), "WEDNESDAY, 18 NOVEMBER 2026");
        assert_eq!(full_date(&strings, &Civil { year: 2026, month: 11, day: 1 }), "SUNDAY, 1 NOVEMBER 2026");
    }

    #[test]
    fn zone_row_marks() {
        let rows = zone_rows(Some("Asia/Tbilisi"));
        assert_eq!(rows.len(), 8);
        assert_eq!(rows.iter().filter(|(_, marked)| *marked).collect::<Vec<_>>(), [&("Asia/Tbilisi", true)]);
        assert_eq!(rows.iter().map(|(zone, _)| *zone).collect::<Vec<_>>(), ZONES);
        assert!(zone_rows(Some("Europe/Paris")).iter().all(|(_, marked)| !marked));
        assert!(zone_rows(None).iter().all(|(_, marked)| !marked));
    }

    #[test]
    fn set_time_validation() {
        let job = set_time_job("2026-11-18", "22:44:43").expect("valid");
        assert_eq!(job.argv(), ["sudo", "-n", "timedatectl", "set-time", "2026-11-18 22:44:43"]);
        assert!(set_time_job("2024-02-29", "00:00:00").is_some());
        assert!(set_time_job("0001-01-01", "23:59:59").is_some());
        for date in ["2026-02-30", "2026-2-3", "20261118", " 2026-11-18", "2026-11-18 ", "0000-01-01", "+026-11-18", ""] {
            assert_eq!(set_time_job(date, "22:44:43"), None, "{date:?}");
        }
        for time in ["24:00:00", "22:44", "22:44:60", "22:60:00", "22:44:43.5", " 22:44:43", "2:44:43", ""] {
            assert_eq!(set_time_job("2026-11-18", time), None, "{time:?}");
        }
    }

    #[test]
    fn argv_lists() {
        assert_eq!(Job::SyncNow.argv(), ["sudo", "-n", "systemctl", "restart", "systemd-timesyncd"]);
        assert_eq!(Job::SetZone("Asia/Yerevan".into()).argv(), ["sudo", "-n", "timedatectl", "set-timezone", "Asia/Yerevan"]);
        assert_eq!(Job::SetNtp(true).argv(), ["sudo", "-n", "timedatectl", "set-ntp", "true"]);
        assert_eq!(Job::SetNtp(false).argv(), ["sudo", "-n", "timedatectl", "set-ntp", "false"]);
        assert_eq!(other_zone_argv(), ["env", "LC_ALL=C", "kitty", "--hold", "-e", "bash", "-c",
            "zone=$(tzselect) || exit; sudo -n timedatectl set-timezone \"$zone\"; timedatectl show -p Timezone"]);
        assert_eq!(ntp_argv(), ["timedatectl", "show", "-p", "NTP", "--value"]);
    }

    fn done(job: Job, ok: bool, stderr: &str, failure: Option<&str>) -> Finished {
        Finished { job, ok, stderr: stderr.into(), failure: failure.map(str::to_string), state: State::unknown() }
    }

    #[test]
    fn status_texts() {
        let s = Strings::english();
        let several = "sudo: a terminal is required\nsudo: a password is required";
        assert_eq!(menu_status(&s, &done(Job::SyncNow, true, "", None)), "Last sync: Sync requested");
        assert_eq!(menu_status(&s, &done(Job::SyncNow, false, several, None)), "Last sync: sudo: a password is required");
        assert_eq!(menu_status(&s, &done(Job::SyncNow, false, "", None)), "Last sync: Command failed");
        assert_eq!(menu_status(&s, &done(Job::SyncNow, false, "", Some("timed out"))), "Last sync: timed out");
        let zone = Job::SetZone("UTC".into());
        assert_eq!(menu_status(&s, &done(zone.clone(), true, "warning", None)), "Time zone: UTC");
        assert_eq!(menu_status(&s, &done(zone.clone(), false, several, None)), "sudo: a password is required");
        assert_eq!(menu_status(&s, &done(zone, false, "", None)), "Command failed");
        assert_eq!(settings_status(&s, &done(Job::SetNtp(true), true, "", None)), "Automatic time enabled");
        assert_eq!(settings_status(&s, &done(Job::SetNtp(false), true, "", None)), "Automatic time disabled");
        assert_eq!(settings_status(&s, &done(Job::SetNtp(false), false, several, None)), several);
        assert_eq!(settings_status(&s, &done(Job::SetNtp(true), false, "", None)), "Command failed");
        let time = set_time_job("2026-11-18", "22:44:43").expect("valid");
        assert_eq!(settings_status(&s, &done(time.clone(), true, "", None)), "Date and time set");
        assert_eq!(settings_status(&s, &done(time.clone(), false, several, None)), several);
        assert_eq!(settings_status(&s, &done(time.clone(), false, "", None)), "Command failed");
        assert_eq!(settings_status(&s, &done(time, false, "", Some("No such file or directory (os error 2): 'sudo'"))),
            "No such file or directory (os error 2): 'sudo'");
    }

    /// Records every argv it is given and answers from a table; an argv not in the table is an `Err`.
    struct Fake { answers: Vec<(Vec<String>, Result<Output, String>)>, seen: Mutex<Vec<Vec<String>>> }

    impl Fake {
        fn new(answers: Vec<(Vec<String>, Result<Output, String>)>) -> Arc<Fake> { Arc::new(Fake { answers, seen: Mutex::new(Vec::new()) }) }
        fn seen(&self) -> Vec<Vec<String>> { self.seen.lock().expect("seen lock").clone() }
    }

    impl Runner for Fake {
        fn run(&self, argv: &[String], _: Duration) -> Result<Output, String> {
            self.seen.lock().expect("seen lock").push(argv.to_vec());
            self.answers.iter().find(|(a, _)| a == argv).map_or_else(|| Err("not in the table".into()), |(_, r)| r.clone())
        }
    }

    fn output(code: i32, stdout: &str, stderr: &str) -> Result<Output, String> {
        Ok(Output { code, stdout: stdout.into(), stderr: stderr.into() })
    }

    /// The service over `fake`, and the event it delivered after exactly one wake.
    fn one_event(fake: Arc<Fake>, act: impl FnOnce(&Service)) -> Event {
        let (sender, receiver) = mpsc::channel();
        let service = Service::with(fake, Arc::new(move || { let _ = sender.send(()); }));
        act(&service);
        receiver.recv_timeout(Duration::from_secs(5)).expect("worker wake");
        let mut events = service.take();
        assert!(receiver.recv_timeout(Duration::from_millis(50)).is_err(), "one wake only");
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(service.take().is_empty());
        events.remove(0)
    }

    #[test]
    fn service_reads_the_state() {
        let fake = Fake::new(vec![(state_argv(), output(0, FULL, ""))]);
        assert_eq!(one_event(Arc::clone(&fake), Service::read), Event::State(parse_state(FULL)));
        assert_eq!(fake.seen(), [state_argv()]);
        let failed = Fake::new(vec![(state_argv(), output(1, FULL, "boom"))]);
        assert_eq!(one_event(failed, Service::read), Event::State(State::unknown()));
    }

    #[test]
    fn auto_on_leaves_following_to_the_weather_worker() {
        use crate::data::weather::Paths;
        use crate::data::zone_auto::{self, Followed};
        let dir = crate::scratch::ScratchDir::new("src-data-time-menu-auto");
        let paths = Paths::new(dir.join("cache/panel-weather.json"), dir.join("config/weather"));
        std::fs::create_dir_all(dir.join("cache")).expect("dir");
        // a forecast with a zone, another than the system's: whoever follows it here would run `sudo`
        std::fs::write(&paths.cache, r#"{"timezone":"Europe/Warsaw","fetched":1.0,"current":{"weather_code":3,"temperature_2m":1.0,"apparent_temperature":0.0},"daily":{"temperature_2m_min":[0.0],"temperature_2m_max":[2.0]}}"#).expect("cache");
        let fake = Fake::new(vec![(state_argv(), output(0, FULL, ""))]);
        let event = one_event(Arc::clone(&fake), |s| s.auto_on(paths.clone()));
        assert_eq!(event, Event::Auto(Followed::Failed("the weather is not running".into()), parse_state(FULL)));
        assert_eq!(fake.seen(), [state_argv()]);
        assert!(zone_auto::is_on(&paths));
    }

    #[test]
    fn service_runs_a_job_then_reads_the_state() {
        let job = Job::SetZone("Asia/Tbilisi".into());
        let after = "Timezone=Asia/Tbilisi\nNTPSynchronized=yes\n";
        let fake = Fake::new(vec![(job.argv(), output(0, "", "")), (state_argv(), output(0, after, ""))]);
        let event = one_event(Arc::clone(&fake), |s| s.start(job.clone()));
        assert_eq!(fake.seen(), [job.argv(), state_argv()]);
        assert_eq!(event, Event::Finished(Finished { job: job.clone(), ok: true, stderr: String::new(), failure: None,
            state: State { zone: Some("Asia/Tbilisi".into()), synced: Synced::Yes } }));

        let fake = Fake::new(vec![(job.argv(), Err("Command 'x' timed out after 30 seconds".into())), (state_argv(), output(0, FULL, ""))]);
        let Event::Finished(done) = one_event(Arc::clone(&fake), |s| s.start(job.clone())) else { panic!("not Finished") };
        assert!(!done.ok);
        assert_eq!(done.menu_error(&Strings::english()), "Command 'x' timed out after 30 seconds");
        assert_eq!(done.state, parse_state(FULL));
        assert_eq!(fake.seen(), [job.argv(), state_argv()]);

        let fake = Fake::new(vec![(Job::SyncNow.argv(), output(1, "", "  line one\nline two\n")), (state_argv(), output(0, FULL, ""))]);
        let Event::Finished(done) = one_event(fake, |s| s.start(Job::SyncNow)) else { panic!("not Finished") };
        assert_eq!((done.ok, done.stderr.as_str()), (false, "line one\nline two"));
    }

    #[test]
    fn service_reads_ntp() {
        let ntp = |answer: Result<Output, String>| one_event(Fake::new(vec![(ntp_argv(), answer)]), Service::read_ntp);
        assert_eq!(ntp(output(0, "yes\n", "")), Event::Ntp(Ok(true)));
        assert_eq!(ntp(output(0, "no\n", "")), Event::Ntp(Ok(false)));
        assert_eq!(ntp(output(1, "", " Failed to query \n")), Event::Ntp(Err("Failed to query".into())));
        assert_eq!(ntp(output(1, "yes\n", "")), Event::Ntp(Err(String::new())));
        assert_eq!(ntp(Err("spawn".into())), Event::Ntp(Err("spawn".into())));
    }

    fn argv(list: &[&str]) -> Vec<String> { words(list) }

    #[test]
    fn system_runner_on_harmless_commands() {
        let second = Duration::from_secs(5);
        assert_eq!(SystemRunner.run(&argv(&["true"]), second), output(0, "", ""));
        assert_eq!(SystemRunner.run(&argv(&["sh", "-c", "echo out; echo err >&2; exit 3"]), second), output(3, "out\n", "err\n"));
        let missing = SystemRunner.run(&argv(&["sky-no-such-program-for-a-test"]), second).expect_err("missing program");
        assert!(missing.contains("No such file or directory") && missing.contains("sky-no-such-program-for-a-test"), "{missing}");
        let started = Instant::now();
        let slow = SystemRunner.run(&argv(&["sleep", "5"]), Duration::from_millis(200)).expect_err("timeout");
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        assert_eq!(slow, "Command 'sleep 5' timed out after 0.2 seconds");
        let children = std::fs::read_to_string("/proc/thread-self/children").expect("children of this thread");
        assert_eq!(children.trim(), "", "no child left behind");
    }
}
