//! The cpu and memory items' data (step 2.3b): `/proc/stat` busy share and `/proc/meminfo` used share, translated from
//! `desktop/bin/sysqd` (inventory D1-115..D1-120). The panel takes over the daemon's 2 s loop: the sampler lives in the panel
//! (the process is the state), nothing is written to `$XDG_RUNTIME_DIR/sysq-*` (D-12).
//!
//! * cpu: the first line of `/proc/stat`, idle = field 3 + field 4 (idle + iowait), total = the sum of all fields; the percent is
//!   `round(100 * (dtotal - didle) / dtotal)` (Python's round: half to even) clamped to 0..100, 0 while no time passed
//!   (`dtotal <= 0`: counters that went back give 0). The first pass has nothing to compare with: it is not measured (`None`; the
//!   original printed 0, which is a wrong number to show after every screen wake).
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

/// `cpu_percent(now, previous)`: `None` without previous counters; else the busy share since `previous`, clamped to 0..=100.
pub fn cpu_percent(now: (i64, i64), previous: Option<(i64, i64)>) -> Option<i64> {
    let previous = previous?;
    let total = now.1 - previous.1;
    let idle = now.0 - previous.0;
    Some(if total > 0 { (round_half_even(100.0 * (total - idle) as f64 / total as f64) as i64).clamp(0, 100) } else { 0 })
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
        // the other lines are not ours: one the kernel writes in another way is no reason to lose the numbers
        if !matches!(key, "MemTotal" | "MemFree" | "MemAvailable") {
            continue;
        }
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
    /// `None` = not measured yet (the sampler's first pass)
    pub cpu: Option<i64>,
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

/// The cpu item's `<tool>` text for a percent (`CPU: N%`).
pub fn cpu_tooltip(pct: i64) -> String {
    format!("CPU: {pct}%")
}

/// Which item a live tooltip refreshes (owner 25.11: the cpu, gpu and memory tooltips follow the load every 0.5 s while shown).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveKind {
    Cpu,
    Memory,
    Gpu,
}

impl LiveKind {
    /// The item kind of an area (`AreaInfo::kind`), when its tooltip is a live one.
    pub fn of(kind: &str) -> Option<LiveKind> {
        match kind {
            "cpu" => Some(LiveKind::Cpu),
            "memory" => Some(LiveKind::Memory),
            "gpu" => Some(LiveKind::Gpu),
            _ => None,
        }
    }
}

/// One fresh reading for a shown live tooltip: it updates the item's tooltip text only (the strip's picture keeps its 2 s pass).
#[derive(Clone, Debug, PartialEq)]
pub enum TipSample {
    /// `None` = the first read of a show: there is no window yet
    Cpu(Option<i64>),
    Memory(Memory),
    Gpu(super::gpu::Reading),
}

impl TipSample {
    /// The widest text this tooltip can show while it stays up (its width is reserved: the window does not jump when a value
    /// gains a digit): the percent at 100, the used memory at the total.
    pub fn reserve(&self) -> String {
        match self {
            TipSample::Cpu(_) => cpu_tooltip(100),
            TipSample::Memory(m) => Memory { pct: 100, used_mb: m.total_mb, ..*m }.tooltip(),
            TipSample::Gpu(r) if r.dgpu != super::gpu::Dgpu::None => {
                let unmeasured = format!("iGPU 100 % · dGPU {}", super::gpu::AWAKE_UNMEASURED);
                let loaded = "iGPU 100 % · dGPU 100 %".to_string();
                if unmeasured.chars().count() >= loaded.chars().count() { unmeasured } else { loaded }
            }
            TipSample::Gpu(r) if !r.present => r.tooltip(),
            // `GPU: measuring` (a counter that went back) is a moment's text: its width is not kept for the whole show
            TipSample::Gpu(_) => super::gpu::Reading { level: 4, percent: Some(100.0), present: true, dgpu: super::gpu::Dgpu::None }.tooltip(),
        }
    }
}

/// The sampler of a shown live tooltip: its own counters, so the window of a tick is the time since the previous tick (0.5 s),
/// apart from the strip's 2 s sampler. `prime` at show takes the starting counters; `sample` at each tick reads them again.
#[derive(Debug)]
pub struct TipSampler {
    proc_root: PathBuf,
    gpu_pattern: String,
    dgpu: std::sync::Arc<super::gpu::DgpuWatch>,
    cpu: Option<(i64, i64)>,
    /// `(monotonic ms, rc6 ms)` of the previous read
    gpu: Option<(f64, i64)>,
}

impl TipSampler {
    pub fn from_env(env: &dyn Fn(&str) -> Option<String>) -> TipSampler {
        let gpu_pattern = env("SKY_GPU_GT").filter(|p| !p.is_empty()).unwrap_or_else(|| super::gpu::DEFAULT_GT_GLOB.to_string());
        let dgpu = super::gpu::DgpuWatch::shared(&super::gpu::dgpu_root(&env));
        TipSampler { proc_root: root_from_env(env), gpu_pattern, dgpu, cpu: None, gpu: None }
    }

    /// A new live tooltip of `kind` is up: the previous counters are forgotten and read anew. The reading returned holds what the
    /// reserved width needs (the memory total, whether a GPU counter exists).
    pub fn prime(&mut self, kind: LiveKind) -> Option<TipSample> {
        self.cpu = None;
        self.gpu = None;
        self.sample(kind)
    }

    /// One tick: the share since the previous read (`None` = the file could not be read: the tooltip keeps its text).
    pub fn sample(&mut self, kind: LiveKind) -> Option<TipSample> {
        match kind {
            LiveKind::Cpu => {
                let stat = std::fs::read_to_string(self.proc_root.join("stat")).ok()?;
                let now = cpu_times(&stat).ok()?;
                let pct = cpu_percent(now, self.cpu);
                self.cpu = Some(now);
                Some(TipSample::Cpu(pct))
            }
            LiveKind::Memory => {
                let text = std::fs::read_to_string(self.proc_root.join("meminfo")).ok()?;
                memory(&text).ok().map(TipSample::Memory)
            }
            LiveKind::Gpu => {
                let dgpu = self.dgpu.latest();
                let Some(rc6) = super::gpu::find_gt(&self.gpu_pattern).and_then(|gt| super::gpu::read_rc6(&gt)) else {
                    self.gpu = None;
                    return Some(TipSample::Gpu(super::gpu::Reading { dgpu, ..super::gpu::Reading::ABSENT }));
                };
                let mut reading = self.gpu_reading(super::gpu::monotonic_ms(), rc6);
                reading.dgpu = dgpu;
                Some(TipSample::Gpu(reading))
            }
        }
    }

    /// The GPU busy share between the previous read and `(now_ms, rc6)`: `measuring` on the first read, after a counter that went
    /// back (suspend, GPU reset) or when no time passed.
    fn gpu_reading(&mut self, now_ms: f64, rc6: i64) -> super::gpu::Reading {
        let percent = self.gpu.and_then(|(t0, r0)| {
            let (wall, idle) = (now_ms - t0, rc6 - r0);
            (wall > 0.0 && idle >= 0).then(|| (100.0 * (1.0 - idle as f64 / wall)).clamp(0.0, 100.0))
        });
        self.gpu = Some((now_ms, rc6));
        super::gpu::Reading { level: percent.map_or(0, super::gpu::level_for), percent, present: true, dgpu: super::gpu::Dgpu::None }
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
        let got: Vec<Option<i64>> = [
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
        let measured = [0, 50, 0, 0, 0, 95, 0, 67, 100, 100].map(Some);
        assert_eq!(got[0], None, "nothing to compare with");
        assert_eq!(got[1..], measured);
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
        assert!(memory("MemTotal: 1 kB\nBuffers: kB\n").is_err(), "no MemFree");
        assert!(memory("MemTotal: kB\nMemFree: 1 kB\n").is_err());
        assert_eq!(memory("Odd line\nMemTotal: 100 kB\nMemFree: 50 kB\nBuffers: kB\n").map(|m| m.pct), Ok(50), "a line of another kind");
    }

    // parity: D1-120
    #[test]
    fn tooltip_text() {
        assert_eq!(Memory { pct: 81, used_mb: 12695, total_mb: 15625 }.tooltip(), "Memory: 12695 of 15625 MB (81%)");
    }

    // parity: D1-116, D1-121 (counters that go back)
    #[test]
    fn the_sampler_remembers_the_previous_counters() {
        let meminfo = "MemTotal: 1000 kB\nMemFree: 500 kB\nMemAvailable: 500 kB\n";
        let mut s = Sampler::new();
        let pass = |s: &mut Sampler, stat: &str| s.pass(stat, meminfo).map(|x| x.cpu);
        assert_eq!(pass(&mut s, "cpu 500 0 0 500 0\n"), Ok(None), "the first pass measures nothing");
        assert_eq!(pass(&mut s, "cpu 1 0 0 1 0\n"), Ok(Some(0)), "went back");
        assert_eq!(pass(&mut s, "cpu 1 0 0 1 0\n"), Ok(Some(0)), "no time passed");
        assert_eq!(pass(&mut s, "cpu 11 0 0 11 0\n"), Ok(Some(50)));
    }

    #[test]
    fn gpu_tip_reserves_the_widest_text_for_each_device_layout() {
        use crate::data::gpu::{Dgpu, Reading};
        assert_eq!(TipSample::Gpu(Reading::ABSENT).reserve(), "GPU: n/a");
        let mut reading = Reading { present: true, ..Reading::ABSENT };
        assert_eq!(TipSample::Gpu(reading.clone()).reserve(), "GPU 100 %");
        reading.dgpu = Dgpu::Sleeping;
        assert_eq!(TipSample::Gpu(reading.clone()).reserve(), "iGPU 100 % · dGPU awake (load not measured in power saver)");
        reading.dgpu = Dgpu::Load { percent: 100.0, level: 4 };
        assert_eq!(TipSample::Gpu(reading).reserve(), "iGPU 100 % · dGPU awake (load not measured in power saver)");
    }

    #[test]
    fn live_gpu_tip_reports_a_sleeping_card_without_an_igpu_counter() {
        use crate::data::gpu::{Dgpu, Reading};
        let root = crate::scratch::ScratchDir::new("proc-gpu-dgpu-tip");
        let pci = root.join("pci");
        let card = pci.join("0000:01:00.0");
        std::fs::create_dir_all(card.join("power")).expect("power dir");
        std::fs::write(card.join("class"), "0x030000\n").expect("class");
        std::fs::write(card.join("vendor"), "0x10de\n").expect("vendor");
        std::fs::write(card.join("power/runtime_status"), "suspended\n").expect("status");
        std::os::unix::fs::symlink("/drivers/nvidia", card.join("driver")).expect("driver");
        let mut tip = TipSampler::from_env(&|key| match key {
            "SKY_GPU_GT" => Some(root.join("no-igpu").to_string_lossy().into_owned()),
            "SKY_DGPU_PCI_ROOT" => Some(pci.to_string_lossy().into_owned()),
            _ => None,
        });
        assert_eq!(tip.prime(LiveKind::Gpu), Some(TipSample::Gpu(Reading { dgpu: Dgpu::Sleeping, ..Reading::ABSENT })));
        std::fs::remove_dir_all(card).expect("remove card");
        assert_eq!(tip.sample(LiveKind::Gpu), Some(TipSample::Gpu(Reading::ABSENT)));
    }

    #[test]
    fn the_live_tip_sampler_reads_the_share_since_its_previous_tick() {
        let dir = crate::scratch::ScratchDir::new("proc-343");
        std::fs::write(dir.join("meminfo"), "MemTotal: 16000000 kB\nMemFree: 8000000 kB\nMemAvailable: 12000000 kB\n").expect("meminfo");
        std::fs::write(dir.join("stat"), "cpu 100 0 0 100 0\n").expect("stat");
        let root = dir.to_string_lossy().to_string();
        let env = |k: &str| match k {
            "SKY_FAKE_PROC" => Some(root.clone()),
            "SKY_GPU_GT" => Some(format!("{root}/no-gpu")),
            "SKY_DGPU_PCI_ROOT" => Some(format!("{root}/no-pci")),
            _ => None,
        };
        let mut s = TipSampler::from_env(&env);
        assert_eq!(s.prime(LiveKind::Cpu), Some(TipSample::Cpu(None)), "the first read has no window");
        std::fs::write(dir.join("stat"), "cpu 175 0 0 125 0\n").expect("stat");
        assert_eq!(s.sample(LiveKind::Cpu), Some(TipSample::Cpu(Some(75))));
        std::fs::write(dir.join("stat"), "cpu 180 0 0 220 0\n").expect("stat");
        assert_eq!(s.sample(LiveKind::Cpu), Some(TipSample::Cpu(Some(5))), "the window is the last tick only");
        assert_eq!(s.prime(LiveKind::Cpu), Some(TipSample::Cpu(None)), "a new show starts over");
        let mem = s.sample(LiveKind::Memory);
        assert_eq!(mem, Some(TipSample::Memory(Memory { pct: 25, used_mb: 3906, total_mb: 15625 })));
        assert_eq!(mem.map(|m| m.reserve()).as_deref(), Some("Memory: 15625 of 15625 MB (100%)"));
        assert_eq!(s.sample(LiveKind::Gpu), Some(TipSample::Gpu(crate::data::gpu::Reading::ABSENT)));
    }

    #[test]
    fn the_live_gpu_share_is_the_rc6_residency_over_the_tick() {
        let mut s = TipSampler::from_env(&|key| (key == "SKY_DGPU_PCI_ROOT").then(|| "/nonexistent/pci".to_string()));
        assert_eq!(s.gpu_reading(1000.0, 400).percent, None, "first read: measuring");
        let r = s.gpu_reading(1500.0, 525);
        assert_eq!((r.percent, r.level), (Some(75.0), 3));
        assert_eq!(s.gpu_reading(2000.0, 100).percent, None, "the counter went back");
        assert_eq!(TipSample::Cpu(None).reserve(), "CPU: 100%");
        assert_eq!(TipSample::Gpu(r).reserve(), "GPU 100 %");
        assert_eq!(LiveKind::of("memory"), Some(LiveKind::Memory));
        assert_eq!(LiveKind::of("clock"), None);
    }

    #[test]
    fn dgpu_tip_reserves_the_longer_split_text() {
        use crate::data::gpu::{Dgpu, Reading};
        let mut reading = Reading { level: 4, percent: Some(100.0), present: true, dgpu: Dgpu::Sleeping };
        assert_eq!(TipSample::Gpu(reading.clone()).reserve(), "iGPU 100 % · dGPU awake (load not measured in power saver)");
        reading.dgpu = Dgpu::Load { percent: 100.0, level: 4 };
        assert_eq!(TipSample::Gpu(reading.clone()).reserve(), "iGPU 100 % · dGPU awake (load not measured in power saver)");
        reading.dgpu = Dgpu::None;
        assert_eq!(TipSample::Gpu(reading).reserve(), "GPU 100 %");
        assert_eq!(TipSample::Gpu(Reading::ABSENT).reserve(), "GPU: n/a");
    }

    #[test]
    fn root_defaults_to_proc() {
        assert_eq!(root_from_env(|_| None), PathBuf::from("/proc"));
        assert_eq!(root_from_env(|k| (k == "SKY_FAKE_PROC").then(|| "/x".to_string())), PathBuf::from("/x"));
    }
}
