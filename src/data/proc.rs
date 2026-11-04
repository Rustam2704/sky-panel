//! The cpu and memory items' data (step 2.3b): `/proc/stat` busy share and `/proc/meminfo` used share, translated from
//! `desktop/bin/sysqd` (inventory D1-115..D1-120). The panel takes over the daemon's 2 s loop: the sampler lives in the panel
//! (the process is the state), nothing is written to `$XDG_RUNTIME_DIR/sysq-*` (D-12).
//!
//! * cpu: the first line of `/proc/stat`, idle = field 3 + field 4 (idle + iowait), total = the sum of all fields; the percent is
//!   `round(100 * (dtotal - didle) / dtotal)` (Python's round: half to even) clamped to 0..100, 0 on the first pass and while
//!   no time passed (`dtotal <= 0`: counters that went back give 0).
//! * memory: `used = MemTotal - MemAvailable` (`MemFree` when the kernel has no `MemAvailable`), `round(100 * used / MemTotal)`,
//!   used and total in MiB (`// 1024`, floor) although the tooltip says MB.
//!
//! The source is sampled every [`PERIOD_MS`] (sysqd slept `max(0.1, 2 - elapsed)`, so one sample per 2 s from the start).

use std::fmt;
use std::path::{Path, PathBuf};

use crate::settings::pyvalue::round_half_even;

/// sysqd's loop period.
pub const PERIOD_MS: u64 = 2000;
/// A test (or the bench) can point at its own copy of `/proc` (`SKY_FAKE_PROC`).
pub const DEFAULT_ROOT: &str = "/proc";

/// What the original would have died of (an uncaught exception ends the daemon); the panel keeps its last values instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProcError {
    Io(String),
    /// the first line of `/proc/stat` has no five integer fields
    Stat(String),
    /// a `/proc/meminfo` line without a number, or no `MemTotal` / `MemFree`
    Meminfo(String),
    /// `MemTotal` is 0 (ZeroDivisionError in the original)
    NoMemory,
}

impl fmt::Display for ProcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProcError::Io(e) => write!(f, "io: {e}"),
            ProcError::Stat(e) => write!(f, "/proc/stat: {e}"),
            ProcError::Meminfo(e) => write!(f, "/proc/meminfo: {e}"),
            ProcError::NoMemory => write!(f, "/proc/meminfo: MemTotal is 0"),
        }
    }
}

impl std::error::Error for ProcError {}

/// `cpu_times()`: `(idle, total)` of the first line of `/proc/stat`.
pub fn cpu_times(stat: &str) -> Result<(i64, i64), ProcError> {
    let line = stat.lines().next().ok_or_else(|| ProcError::Stat("empty".into()))?;
    let mut parts = Vec::new();
    for field in line.split_whitespace().skip(1) {
        parts.push(field.parse::<i64>().map_err(|_| ProcError::Stat(format!("not an integer: {field}")))?);
    }
    if parts.len() < 5 {
        return Err(ProcError::Stat(format!("{} fields", parts.len())));
    }
    Ok((parts[3] + parts[4], parts.iter().sum()))
}

/// `cpu_percent(now, previous)`: 0 on the first pass; else the busy share since `previous`, clamped to 0..=100.
pub fn cpu_percent(now: (i64, i64), previous: Option<(i64, i64)>) -> i64 {
    let Some(previous) = previous else { return 0 };
    let total = now.1 - previous.1;
    let idle = now.0 - previous.0;
    if total > 0 { (round_half_even(100.0 * (total - idle) as f64 / total as f64) as i64).clamp(0, 100) } else { 0 }
}

/// One reading of `memory()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    pub pct: i64,
    /// MiB (`used // 1024`)
    pub used_mb: i64,
    pub total_mb: i64,
}

impl Memory {
    /// `Memory: 12695 of 15625 MB (81%)` (D1-120, English only, not localised).
    pub fn tooltip(&self) -> String {
        format!("Memory: {} of {} MB ({}%)", self.used_mb, self.total_mb, self.pct)
    }
}

/// `memory()` on the text of `/proc/meminfo`.
pub fn memory(meminfo: &str) -> Result<Memory, ProcError> {
    let (mut total, mut free, mut available) = (None, None, None);
    for line in meminfo.lines() {
        let (key, _, rest) = split_once_keep(line);
        let value = rest
            .split_whitespace()
            .next()
            .ok_or_else(|| ProcError::Meminfo(format!("no number: {line}")))?
            .parse::<i64>()
            .map_err(|_| ProcError::Meminfo(format!("not an integer: {line}")))?;
        match key {
            "MemTotal" => total = Some(value),
            "MemFree" => free = Some(value),
            "MemAvailable" => available = Some(value),
            _ => {}
        }
    }
    let total = total.ok_or_else(|| ProcError::Meminfo("no MemTotal".into()))?;
    // `info.get("MemAvailable", info["MemFree"])` evaluates MemFree eagerly
    let free = free.ok_or_else(|| ProcError::Meminfo("no MemFree".into()))?;
    if total == 0 {
        return Err(ProcError::NoMemory);
    }
    let used = total - available.unwrap_or(free);
    Ok(Memory { pct: round_half_even(100.0 * used as f64 / total as f64) as i64, used_mb: used.div_euclid(1024), total_mb: total.div_euclid(1024) })
}

/// `line.partition(":")`.
fn split_once_keep(line: &str) -> (&str, &str, &str) {
    match line.split_once(':') {
        Some((k, r)) => (k, ":", r),
        None => (line, "", ""),
    }
}

/// One pass of the daemon's loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub cpu: i64,
    pub memory: Memory,
}

/// The sampler: remembers the previous `/proc/stat` counters.
#[derive(Debug, Default)]
pub struct Sampler {
    previous: Option<(i64, i64)>,
}

impl Sampler {
    pub fn new() -> Sampler {
        Sampler::default()
    }

    /// One pass on the texts of the two files (the order of `main()`: the counters are remembered before memory is read).
    pub fn pass(&mut self, stat: &str, meminfo: &str) -> Result<Sample, ProcError> {
        let current = cpu_times(stat)?;
        let cpu = cpu_percent(current, self.previous);
        self.previous = Some(current);
        Ok(Sample { cpu, memory: memory(meminfo)? })
    }

    /// One pass on the files of `root` (`/proc`).
    pub fn poll(&mut self, root: &Path) -> Result<Sample, ProcError> {
        let read = |name: &str| std::fs::read_to_string(root.join(name)).map_err(|e| ProcError::Io(format!("{name}: {e}")));
        let (stat, meminfo) = (read("stat")?, read("meminfo")?);
        self.pass(&stat, &meminfo)
    }
}

/// `$SKY_FAKE_PROC`, else `/proc`.
pub fn root_from_env(env: impl Fn(&str) -> Option<String>) -> PathBuf {
    env("SKY_FAKE_PROC").filter(|s| !s.is_empty()).map_or_else(|| PathBuf::from(DEFAULT_ROOT), PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    // parity: D1-115
    #[test]
    fn idle_is_idle_plus_iowait_and_total_is_the_sum_of_every_field() {
        assert_eq!(cpu_times("cpu  100 10 50 800 40 0 0 0 0 0\ncpu0 1 2 3 4 5 6 7 8 9 10\n"), Ok((840, 1000)));
        assert_eq!(cpu_times("cpu  1 2 3 4 5 0 0 0 0 0\n"), Ok((9, 15)));
        assert!(cpu_times("cpu 1 2 3\n").is_err());
        assert!(cpu_times("cpu 1 2 x 4 5\n").is_err());
    }

    // parity: D1-116
    #[test]
    fn busy_share_between_two_passes() {
        let got: Vec<i64> = [
            (None, (10, 20)),
            (Some((0, 0)), (0, 0)),
            (Some((100, 200)), (150, 300)),
            (Some((100, 200)), (100, 200)),
            (Some((100, 200)), (90, 190)),
            (Some((100, 200)), (300, 400)),
            (Some((100, 200)), (110, 400)),
            (Some((100, 200)), (200, 300)),
            (Some((0, 0)), (1, 3)),
            (Some((0, 10)), (0, 10010)),
            (Some((5, 5)), (2, 10)),
        ]
        .iter()
        .map(|(p, n)| cpu_percent(*n, *p))
        .collect();
        assert_eq!(got, [0, 0, 50, 0, 0, 0, 95, 0, 67, 100, 100]);
    }

    // parity: D1-117
    #[test]
    fn memory_used_is_total_minus_available() {
        let m = |t: &str, f: &str, a: Option<&str>| {
            let mut s = format!("MemTotal:       {t} kB\nMemFree:        {f} kB\n");
            if let Some(a) = a {
                s.push_str(&format!("MemAvailable:   {a} kB\n"));
            }
            s.push_str("Buffers:   100 kB\n");
            memory(&s)
        };
        assert_eq!(m("16000000", "8000000", Some("12000000")), Ok(Memory { pct: 25, used_mb: 3906, total_mb: 15625 }));
        assert_eq!(m("16000000", "8000000", None), Ok(Memory { pct: 50, used_mb: 7812, total_mb: 15625 }));
        assert_eq!(m("7999999", "1", Some("1")), Ok(Memory { pct: 100, used_mb: 7812, total_mb: 7812 }));
        assert_eq!(m("1000", "0", Some("1000")), Ok(Memory { pct: 0, used_mb: 0, total_mb: 0 }));
        assert_eq!(m("3", "1", Some("1")), Ok(Memory { pct: 67, used_mb: 0, total_mb: 0 }));
        assert_eq!(m("0", "0", Some("0")), Err(ProcError::NoMemory));
        assert!(memory("MemTotal: 1 kB\nBuffers: kB\n").is_err());
    }

    // parity: D1-120
    #[test]
    fn tooltip_text() {
        assert_eq!(Memory { pct: 81, used_mb: 12695, total_mb: 15625 }.tooltip(), "Memory: 12695 of 15625 MB (81%)");
    }

    // parity: D1-116 (first pass 0), D1-121 (counters that go back)
    #[test]
    fn the_sampler_remembers_the_previous_counters() {
        let meminfo = "MemTotal: 1000 kB\nMemFree: 500 kB\nMemAvailable: 500 kB\n";
        let mut s = Sampler::new();
        let pass = |s: &mut Sampler, stat: &str| s.pass(stat, meminfo).map(|x| x.cpu);
        assert_eq!(pass(&mut s, "cpu 500 0 0 500 0\n"), Ok(0));
        assert_eq!(pass(&mut s, "cpu 1 0 0 1 0\n"), Ok(0), "went back");
        assert_eq!(pass(&mut s, "cpu 1 0 0 1 0\n"), Ok(0), "no time passed");
        assert_eq!(pass(&mut s, "cpu 11 0 0 11 0\n"), Ok(50));
    }

    #[test]
    fn root_defaults_to_proc() {
        assert_eq!(root_from_env(|_| None), PathBuf::from("/proc"));
        assert_eq!(root_from_env(|k| (k == "SKY_FAKE_PROC").then(|| "/x".to_string())), PathBuf::from("/x"));
    }
}
