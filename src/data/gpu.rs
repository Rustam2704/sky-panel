//! The GPU item's data (step 2.2e): the Intel iGPU busy share from the i915 RC6 residency counter, translated from
//! `desktop-hosts/spectre/bin/panel-gpu` (inventory D2-064..D2-075, D2-080..D2-087).
//!
//! `/sys/class/drm/card*/gt/gt0/rc6_residency_ms` counts the milliseconds the GPU spent in RC6 (idle). Over an interval the
//! busy share is `100 * (1 - d(rc6_ms) / d(wall_ms))`. The original appended one sample per run to a state file and
//! computed the share over a window of about 2 s; here the samples live in the [`Sampler`] (the process is the state: no
//! state file, no spawn). The level keeps its band until the load is `HYSTERESIS` points beyond the band's edge.
//!
//! The source is polled by the panel every [`PERIOD_MS`] (genmond period 2000; once a second since 16.12, the owner's word;
//! not aligned to the wall clock).

use std::fs;
use std::ffi::{CString, c_void};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak, mpsc};
use std::time::Duration;

use serde_json::Value as J;

use crate::settings::pyvalue::{py_float_repr, round_half_even};

/// one sample per period (genmond `panel-gpu` had 2000, G1-252; the owner asked for 1 s on 16.12)
pub const PERIOD_MS: u64 = 1000;
/// busy share over about 2 s (the original's window, kept with the 1 s period: each poll shows the last 2 s)
pub const WINDOW_MS: f64 = 2000.0;
/// samples older than this are dropped
pub const KEEP_MS: f64 = 4000.0;
/// points beyond a band's edge before the level moves
pub const HYSTERESIS: i64 = 3;
/// the youngest reference sample must be at least this old (ms)
const MIN_SPAN_MS: f64 = 500.0;
/// a test (or another GPU) can point at its own gt directory (`SKY_GPU_GT`)
pub const DEFAULT_GT_GLOB: &str = "/sys/class/drm/card*/gt/gt0";
pub const DEFAULT_DGPU_PCI_ROOT: &str = "/sys/bus/pci/devices";

/// `level_for`: 1..4; 0 % still lights band 1; 1-25 -> 1, 26-50 -> 2, 51-75 -> 3, 76-100 -> 4.
pub fn level_for(percent: f64) -> i64 {
    let p = percent.clamp(0.0, 100.0);
    ((p / 25.0).ceil() as i64).clamp(1, 4)
}

/// `stable_level`: the level for `percent`, but the previous one while the load is within `HYSTERESIS` points of its band.
pub fn stable_level(percent: f64, previous: Option<i64>) -> i64 {
    if let Some(prev) = previous
        && (1..=4).contains(&prev)
        && (((prev - 1) * 25 - HYSTERESIS) as f64) < percent
        && percent <= (prev * 25 + HYSTERESIS) as f64
    {
        return prev;
    }
    level_for(percent)
}

/// `busy_percent`: `samples` are `(wall_ms, rc6_ms)`, oldest first, the newest last. The busy share in % over a window of
/// about `WINDOW_MS` (the youngest sample at least that old; before that the oldest one at least 500 ms old), or `None` when
/// it cannot be told: one sample, a counter that went back (suspend, GPU reset) or no wall time between the two.
pub fn busy_percent(samples: &[(f64, i64)]) -> Option<f64> {
    if samples.len() < 2 {
        return None;
    }
    let &(t1, r1) = samples.last()?;
    let older: Vec<&(f64, i64)> = samples[..samples.len() - 1].iter().filter(|s| t1 - s.0 >= MIN_SPAN_MS).collect();
    let first = older.first()?;
    let &&(t0, r0) = older.iter().rev().find(|s| t1 - s.0 >= WINDOW_MS).unwrap_or(first);
    let (wall, rc6) = (t1 - t0, r1 - r0);
    if wall <= 0.0 || rc6 < 0 {
        return None;
    }
    Some((100.0 * (1.0 - rc6 as f64 / wall)).clamp(0.0, 100.0))
}

/// What one poll found.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    /// 0 (unknown / no counter) or 1..4 lit bands
    pub level: i64,
    pub percent: Option<f64>,
    /// the counter could be read
    pub present: bool,
    pub dgpu: Dgpu,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Dgpu {
    None,
    Sleeping,
    /// awake, and the power policy would let it sleep: its load is not asked (an NVML call would keep it awake)
    Awake,
    NoData,
    Load { percent: f64, level: i64 },
}

impl Dgpu {
    pub fn picture_level(&self) -> Option<u8> {
        match self {
            Dgpu::None => None,
            Dgpu::Sleeping | Dgpu::NoData => Some(0),
            Dgpu::Awake => Some(1),
            Dgpu::Load { level, .. } => Some((*level).clamp(1, 4) as u8),
        }
    }
}

impl Reading {
    /// `(0, None, False)`: no gt directory or an unreadable counter.
    pub const ABSENT: Reading = Reading { level: 0, percent: None, present: false, dgpu: Dgpu::None };

    /// The tooltip (D2-085..087; English only, as the original): `GPU: n/a`, `GPU: measuring` or `GPU %d %%` (half to even),
    /// the legend after it unless the counter is absent.
    pub fn tooltip(&self) -> String {
        if self.dgpu != Dgpu::None {
            let igpu = if !self.present { "n/a".to_string() } else {
                self.percent.map_or_else(|| "measuring".to_string(), |p| format!("{} %", round_half_even(p) as i64))
            };
            let dgpu = match self.dgpu {
                Dgpu::None => unreachable!(),
                Dgpu::Sleeping => "sleeping".to_string(),
                Dgpu::Awake => AWAKE_UNMEASURED.to_string(),
                Dgpu::NoData => "n/a".to_string(),
                Dgpu::Load { percent, .. } => format!("{} %", round_half_even(percent) as i64),
            };
            return format!("iGPU {igpu} · dGPU {dgpu}");
        }
        if !self.present {
            return "GPU: n/a".to_string();
        }
        match self.percent {
            None => "GPU: measuring".to_string(),
            Some(p) => format!("GPU {} %", round_half_even(p) as i64),
        }
    }
}

/// The samples and the level of the last reading (what the original kept in `$XDG_RUNTIME_DIR/panel-gpu.state`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sampler {
    samples: Vec<(f64, i64)>,
    level: i64,
}

impl Sampler {
    pub fn new() -> Sampler {
        Sampler::default()
    }

    /// `measure` after the counter was read: drop samples that are not within `0..=KEEP_MS` before `now_ms`, append
    /// `(now_ms, rc6)`, work out the share and the level.
    pub fn push(&mut self, now_ms: f64, rc6: i64) -> Reading {
        self.samples.retain(|s| {
            let age = now_ms - s.0;
            (0.0..=KEEP_MS).contains(&age)
        });
        self.samples.push((now_ms, rc6));
        let percent = busy_percent(&self.samples);
        self.level = percent.map_or(0, |p| stable_level(p, Some(self.level)));
        Reading { level: self.level, percent, present: true, dgpu: Dgpu::None }
    }

    /// `load_state` of the original, for a state text (the fixtures' `pre_state`): any malformed text is a fresh start.
    pub fn from_state_text(text: &str) -> Sampler {
        let parse = || -> Option<Sampler> {
            let data: J = serde_json::from_str(text).ok()?;
            let mut samples = Vec::new();
            for s in data.get("samples")?.as_array()? {
                let pair = s.as_array().filter(|p| p.len() == 2)?;
                samples.push((py_float(&pair[0])?, py_int(&pair[1])?));
            }
            let level = match data.get("level") {
                None => 0,
                Some(l) => py_int(l)?,
            };
            Some(Sampler { samples, level })
        };
        parse().unwrap_or_default()
    }

    /// `save_state`: `json.dump({"samples": [[t, r], ...], "level": n})` (Python's default separators and float repr).
    pub fn state_text(&self) -> String {
        let rows: Vec<String> = self.samples.iter().map(|(t, r)| format!("[{}, {r}]", py_float_repr(*t))).collect();
        format!("{{\"samples\": [{}], \"level\": {}}}", rows.join(", "), self.level)
    }
}

/// Python `float(x)` of a JSON value (number, bool, numeric string).
fn py_float(v: &J) -> Option<f64> {
    match v {
        J::Number(n) => n.as_f64(),
        J::Bool(b) => Some(f64::from(u8::from(*b))),
        J::String(s) => s.trim().replace('_', "").parse::<f64>().ok().filter(|f| f.is_finite()),
        _ => None,
    }
}

/// Python `int(x)` of a JSON value (number truncated, bool, integer string).
fn py_int(v: &J) -> Option<i64> {
    match v {
        J::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
        J::Bool(b) => Some(i64::from(*b)),
        J::String(s) => parse_py_int(s),
        _ => None,
    }
}

/// Python `int(str)`: surrounding whitespace, an optional sign, ASCII digits with single underscores between digits.
pub fn parse_py_int(s: &str) -> Option<i64> {
    let t = s.trim();
    let digits = t.strip_prefix(['+', '-']).unwrap_or(t);
    let ok = !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit() || b == b'_')
        && !digits.starts_with('_')
        && !digits.ends_with('_')
        && !digits.contains("__");
    if !ok {
        return None;
    }
    let clean: String = t.chars().filter(|c| *c != '_').collect();
    clean.parse::<i64>().ok()
}

// ---- the sysfs side

/// Directories matching a glob of `*` / `?` wildcards in any path component, in sorted order (Python `sorted(glob(...))`;
/// like `glob`, a wildcard does not match a name that starts with a dot).
pub fn glob_dirs(pattern: &str) -> Vec<PathBuf> {
    let mut level: Vec<PathBuf> = vec![if pattern.starts_with('/') { PathBuf::from("/") } else { PathBuf::new() }];
    for comp in pattern.split('/').filter(|c| !c.is_empty()) {
        let mut next = Vec::new();
        for base in &level {
            if comp.contains(['*', '?']) {
                let dir = if base.as_os_str().is_empty() { Path::new(".") } else { base.as_path() };
                let Ok(rd) = fs::read_dir(dir) else { continue };
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    if (!name.starts_with('.') || comp.starts_with('.')) && wildcard_match(comp, &name) {
                        next.push(base.join(&name));
                    }
                }
            } else {
                let p = base.join(comp);
                if p.exists() {
                    next.push(p);
                }
            }
        }
        level = next;
    }
    level.sort();
    level
}

fn wildcard_match(pat: &str, name: &str) -> bool {
    fn go(p: &[char], n: &[char]) -> bool {
        match p.split_first() {
            None => n.is_empty(),
            Some(('*', rest)) => (0..=n.len()).any(|i| go(rest, &n[i..])),
            Some(('?', rest)) => n.split_first().is_some_and(|(_, tail)| go(rest, tail)),
            Some((c, rest)) => n.split_first().is_some_and(|(h, tail)| h == c && go(rest, tail)),
        }
    }
    let (p, n): (Vec<char>, Vec<char>) = (pat.chars().collect(), name.chars().collect());
    go(&p, &n)
}

/// `find_gt`: the first gt directory (sorted) whose `rc6_residency_ms` can be opened for reading.
pub fn find_gt(pattern: &str) -> Option<PathBuf> {
    glob_dirs(pattern).into_iter().find(|gt| fs::File::open(gt.join("rc6_residency_ms")).is_ok())
}

/// `read_rc6`: `int(file.read().strip())`; an unreadable file or text that is not an integer is `None`.
pub fn read_rc6(gt: &Path) -> Option<i64> {
    parse_py_int(&fs::read_to_string(gt.join("rc6_residency_ms")).ok()?)
}

/// `time.monotonic() * 1000` (CLOCK_MONOTONIC, as Python on Linux).
pub fn monotonic_ms() -> f64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    (t.tv_sec as f64 + t.tv_nsec as f64 / 1e9) * 1000.0
}

/// `$SKY_DGPU_PCI_ROOT` or [`DEFAULT_DGPU_PCI_ROOT`].
pub fn dgpu_root(env: &impl Fn(&str) -> Option<String>) -> PathBuf {
    env("SKY_DGPU_PCI_ROOT").filter(|p| !p.is_empty()).map_or_else(|| PathBuf::from(DEFAULT_DGPU_PCI_ROOT), PathBuf::from)
}

/// The first NVIDIA display-class PCI device with the proprietary driver bound.
pub fn find_dgpu(root: &Path) -> Option<PathBuf> {
    let mut devices: Vec<PathBuf> = fs::read_dir(root).ok()?.flatten().map(|e| e.path()).collect();
    devices.sort();
    devices.into_iter().find(|path| {
        fs::read_to_string(path.join("class")).is_ok_and(|s| s.trim().starts_with("0x03"))
            && fs::read_to_string(path.join("vendor")).is_ok_and(|s| s.trim() == "0x10de")
            && fs::read_link(path.join("driver")).is_ok_and(|p| p.file_name().is_some_and(|n| n == "nvidia"))
    })
}

pub(crate) trait DgpuLoad {
    fn busy(&mut self, bus_id: &str) -> Option<u32>;
    /// The card is gone, asleep or may fall asleep: nothing of it is held any more.
    fn release(&mut self);
}

#[derive(Debug)]
struct DlHandle(*mut c_void);

impl Drop for DlHandle {
    fn drop(&mut self) {
        unsafe { libc::dlclose(self.0); }
    }
}

#[repr(C)]
struct NvmlUtilization {
    gpu: libc::c_uint,
    memory: libc::c_uint,
}

#[derive(Debug)]
struct NvmlLib {
    _handle: DlHandle,
    init: unsafe extern "C" fn() -> libc::c_int,
    shutdown: unsafe extern "C" fn() -> libc::c_int,
    device: unsafe extern "C" fn(*const libc::c_char, *mut *mut c_void) -> libc::c_int,
    utilization: unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> libc::c_int,
}

impl NvmlLib {
    fn open() -> Option<NvmlLib> {
        let raw = unsafe { libc::dlopen(c"libnvidia-ml.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        // no library: nothing to close either (`dlclose(NULL)` crashes)
        if raw.is_null() { return None; }
        let handle = DlHandle(raw);
        let init_ptr = unsafe { libc::dlsym(handle.0, c"nvmlInit_v2".as_ptr()) };
        let shutdown_ptr = unsafe { libc::dlsym(handle.0, c"nvmlShutdown".as_ptr()) };
        let device_ptr = unsafe { libc::dlsym(handle.0, c"nvmlDeviceGetHandleByPciBusId_v2".as_ptr()) };
        let utilization_ptr = unsafe { libc::dlsym(handle.0, c"nvmlDeviceGetUtilizationRates".as_ptr()) };
        if [init_ptr, shutdown_ptr, device_ptr, utilization_ptr].iter().any(|p| p.is_null()) { return None; }
        let init: unsafe extern "C" fn() -> libc::c_int = unsafe { std::mem::transmute(init_ptr) };
        let shutdown: unsafe extern "C" fn() -> libc::c_int = unsafe { std::mem::transmute(shutdown_ptr) };
        let device: unsafe extern "C" fn(*const libc::c_char, *mut *mut c_void) -> libc::c_int = unsafe { std::mem::transmute(device_ptr) };
        let utilization: unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> libc::c_int = unsafe { std::mem::transmute(utilization_ptr) };
        Some(NvmlLib { _handle: handle, init, shutdown, device, utilization })
    }

    /// The card's busy percent, inside a session `init` opened.
    fn busy(&self, bus_id: &str) -> Option<u32> {
        let bus = CString::new(bus_id).ok()?;
        let mut device = std::ptr::null_mut();
        let mut rates = NvmlUtilization { gpu: 0, memory: 0 };
        let ok = unsafe { (self.device)(bus.as_ptr(), &mut device) } == 0 && !device.is_null()
            && unsafe { (self.utilization)(device, &mut rates) } == 0;
        ok.then_some(rates.gpu.min(100))
    }
}

/// The NVML library, loaded at the first measurement and kept loaded. Its session (`nvmlInit_v2` opens the NVIDIA device nodes, a
/// costly call) is kept from one measurement to the next while the card is held awake by others anyway; the sampler ends it
/// (`release`) at the first poll that finds a card which may sleep, and a failed measurement ends it too (a reloaded driver needs a
/// new one).
#[derive(Debug, Default)]
pub(crate) struct NvmlLoad { lib: Option<NvmlLib>, session: bool }

impl DgpuLoad for NvmlLoad {
    fn busy(&mut self, bus_id: &str) -> Option<u32> {
        if self.lib.is_none() { self.lib = NvmlLib::open(); }
        let lib = self.lib.as_ref()?;
        if !self.session {
            if unsafe { (lib.init)() } != 0 { return None; }
            self.session = true;
        }
        let busy = lib.busy(bus_id);
        if busy.is_none() { self.release(); }
        busy
    }

    fn release(&mut self) {
        if std::mem::take(&mut self.session) && let Some(lib) = &self.lib {
            unsafe { (lib.shutdown)(); }
        }
    }
}

impl Drop for NvmlLoad {
    fn drop(&mut self) { self.release(); }
}

/// The tooltip's dGPU part while the card is awake but may sleep.
pub const AWAKE_UNMEASURED: &str = "awake (load not measured in power saver)";

/// Whether the card is kept awake anyway, so asking NVML costs nothing: the kernel does no runtime PM on it (`unsupported`),
/// or its own or its upstream port's `power/control` is `on` (TLP's performance profile holds the root port on; in power
/// saver it writes `auto` and the card may sleep). A card that may sleep is never asked: each NVML session is GPU activity
/// that restarts the driver's idle timer, and polled every period it kept the card awake for good (owner 16.12, greenbook:
/// emulated power saver, card active for minutes with only Xorg and KWin holding it). Read from sysfs at every poll: the
/// power profile owns these files and can change them at any time.
fn held_awake(device: &Path) -> bool {
    let on = |dir: &Path| fs::read_to_string(dir.join("power/control")).is_ok_and(|s| s.trim() == "on");
    fs::read_to_string(device.join("power/runtime_status")).is_ok_and(|s| s.trim() == "unsupported")
        || on(device)
        || fs::canonicalize(device).ok().and_then(|d| d.parent().map(Path::to_path_buf)).is_some_and(|port| on(&port))
}

/// The card's power state as the kernel tells it, read before any NVML call: an NVML call wakes a suspended card.
fn awake(device: &Path) -> bool {
    fs::read_to_string(device.join("power/runtime_status")).is_ok_and(|s| matches!(s.trim(), "active" | "unsupported"))
}

/// The dGPU state for the panel. The load is measured on a thread of its own (NVML calls took 3-12 ms on the UX582, 40 ms the
/// first, longer while a card resumes: not on the panel's Wayland thread), once for each [`DgpuWatch::latest`]: nobody reads, nobody
/// measures, and the card is let go after [`QUIET`]. Presence and sleep are read from sysfs at each `latest`, so a card that went to
/// sleep or away shows at once. One watch per PCI root for the process: the bar item and its live tooltip read the same one. The
/// thread ends with the last holder.
type WatchEntry = (PathBuf, Weak<DgpuWatch>);

#[derive(Debug)]
pub struct DgpuWatch { root: PathBuf, measured: Mutex<Dgpu>, ask: mpsc::Sender<()> }

/// Without a reader for this long (the screens are off, the item is hidden) the spell of measuring ends: the NVML session ends (held, it would keep
/// the card from sleeping) and what was measured is forgotten.
const QUIET: Duration = Duration::from_millis(3 * PERIOD_MS);

impl DgpuWatch {
    fn new(root: &Path, measured: Dgpu) -> (DgpuWatch, mpsc::Receiver<()>) {
        let (ask, asked) = mpsc::channel();
        (DgpuWatch { root: root.to_path_buf(), measured: Mutex::new(measured), ask }, asked)
    }

    pub fn shared(root: &Path) -> Arc<DgpuWatch> {
        static WATCHES: OnceLock<Mutex<Vec<WatchEntry>>> = OnceLock::new();
        let mut list = WATCHES.get_or_init(Default::default).lock().unwrap_or_else(PoisonError::into_inner);
        list.retain(|(_, watch)| watch.strong_count() > 0);
        if let Some(watch) = list.iter().find(|(r, _)| r == root).and_then(|(_, watch)| watch.upgrade()) { return watch; }
        let (watch, asked) = DgpuWatch::new(root, Dgpu::NoData);
        let watch = Arc::new(watch);
        list.push((root.to_path_buf(), Arc::downgrade(&watch)));
        let weak = Arc::downgrade(&watch);
        let root = root.to_path_buf();
        let spawned = std::thread::Builder::new().name("dgpu".into()).spawn(move || {
            measure_when_asked(&asked, DgpuSampler::new(root, NvmlLoad::default()), QUIET, |state| {
                if let Some(watch) = weak.upgrade() { *watch.measured.lock().unwrap_or_else(PoisonError::into_inner) = state; }
            });
        });
        if let Err(error) = spawned { crate::log::warn("gpu", &[("what", "dgpu-thread"), ("error", &error.to_string())]); }
        watch
    }

    /// `None` without a card, `Sleeping` while it is not awake (both from sysfs now), else the thread's last measurement
    /// (`NoData` before the first one of this awake spell, and after [`QUIET`] without a reader).
    pub fn latest(&self) -> Dgpu {
        // the next reading is measured now, for the reader's next look
        let _ = self.ask.send(());
        let Some(device) = find_dgpu(&self.root) else { return Dgpu::None };
        if !awake(&device) { return Dgpu::Sleeping; }
        if !held_awake(&device) { return Dgpu::Awake; }
        match self.measured.lock().unwrap_or_else(PoisonError::into_inner).clone() {
            measured @ (Dgpu::Load { .. } | Dgpu::NoData) => measured,
            Dgpu::None | Dgpu::Sleeping | Dgpu::Awake => Dgpu::NoData,
        }
    }
}

/// The measuring thread: one measurement for the requests that came since the last one (the bar and a tooltip ask on their own), until
/// the last asker is gone. After `quiet` without a request it publishes `NoData`, so that the next reader is not shown a load of
/// long ago, and lets the card go.
fn measure_when_asked<L: DgpuLoad>(asked: &mpsc::Receiver<()>, mut sampler: DgpuSampler<L>, quiet: Duration, publish: impl Fn(Dgpu)) {
    loop {
        match asked.recv_timeout(quiet) {
            Ok(()) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {
                publish(Dgpu::NoData);
                sampler.let_go();
                if asked.recv().is_err() { return; }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        while asked.try_recv().is_ok() {}
        publish(sampler.poll());
    }
}

#[derive(Debug)]
pub(crate) struct DgpuSampler<L: DgpuLoad> {
    root: PathBuf,
    load: L,
    previous: Option<i64>,
    previous_bus: Option<String>,
}

impl<L: DgpuLoad> DgpuSampler<L> {
    pub(crate) fn new(root: PathBuf, load: L) -> Self {
        Self { root, load, previous: None, previous_bus: None }
    }

    /// Lets the card go and forgets the last level: the next measurement owes nothing to this one.
    fn let_go(&mut self) {
        self.load.release();
        self.previous = None;
    }

    pub(crate) fn poll(&mut self) -> Dgpu {
        let Some(device) = find_dgpu(&self.root) else {
            self.previous_bus = None;
            self.let_go();
            return Dgpu::None;
        };
        let Some(bus) = device.file_name().and_then(|s| s.to_str()) else { return Dgpu::NoData };
        if self.previous_bus.as_deref() != Some(bus) {
            self.previous = None;
            self.previous_bus = Some(bus.to_string());
        }
        let (awake, held) = (awake(&device), held_awake(&device));
        if !awake || !held {
            self.load.release();
            return if awake { Dgpu::Awake } else { Dgpu::Sleeping };
        }
        let Some(percent) = self.load.busy(bus) else { return Dgpu::NoData };
        let percent = f64::from(percent);
        let level = stable_level(percent, self.previous);
        self.previous = Some(level);
        Dgpu::Load { percent, level }
    }
}

/// The data source of the item: finds the counter anew at every poll (a card can appear or go), keeps the sampler.
pub struct GpuSource {
    pattern: String,
    sampler: Sampler,
    /// `None` for a source made by `new`/`with_sampler` (tests, the iGPU alone); `from_env` watches the dGPU
    dgpu: Option<Arc<DgpuWatch>>,
}

impl GpuSource {
    /// `pattern`: `$SKY_GPU_GT` or [`DEFAULT_GT_GLOB`].
    pub fn new(pattern: &str) -> GpuSource {
        GpuSource { pattern: pattern.to_string(), sampler: Sampler::new(), dgpu: None }
    }

    pub fn from_env(env: impl Fn(&str) -> Option<String>) -> GpuSource {
        let mut source = GpuSource::new(&env("SKY_GPU_GT").filter(|p| !p.is_empty()).unwrap_or_else(|| DEFAULT_GT_GLOB.to_string()));
        source.dgpu = Some(DgpuWatch::shared(&dgpu_root(&env)));
        source
    }

    pub fn with_sampler(pattern: &str, sampler: Sampler) -> GpuSource {
        GpuSource { pattern: pattern.to_string(), sampler, dgpu: None }
    }

    pub fn sampler(&self) -> &Sampler {
        &self.sampler
    }

    /// One run of `measure()` at `now_ms`. No counter: the samples stay as they were (the original saved nothing then).
    pub fn poll_at(&mut self, now_ms: f64) -> Reading {
        let Some(rc6) = find_gt(&self.pattern).and_then(|gt| read_rc6(&gt)) else { return Reading::ABSENT };
        self.sampler.push(now_ms, rc6)
    }

    /// One run at the monotonic clock.
    pub fn poll(&mut self) -> Reading {
        let mut reading = self.poll_at(monotonic_ms());
        reading.dgpu = self.dgpu.as_ref().map_or(Dgpu::None, |watch| watch.latest());
        reading
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn pci_device(root: &Path, bus: &str, class: &str, vendor: &str, driver: &str, status: &str) -> PathBuf {
        let path = root.join(bus);
        fs::create_dir_all(path.join("power")).expect("power dir");
        fs::write(path.join("class"), class).expect("class");
        fs::write(path.join("vendor"), vendor).expect("vendor");
        fs::write(path.join("power/runtime_status"), status).expect("status");
        // held on, as TLP's performance profile does (on the real machine through the upstream port)
        fs::write(path.join("power/control"), "on").expect("control");
        symlink(format!("/drivers/{driver}"), path.join("driver")).expect("driver");
        path
    }

    #[derive(Debug)]
    struct FakeLoad { values: Vec<Option<u32>>, calls: usize, released: usize }

    impl DgpuLoad for FakeLoad {
        fn busy(&mut self, _: &str) -> Option<u32> {
            let value = self.values.get(self.calls).copied().flatten();
            self.calls += 1;
            value
        }

        fn release(&mut self) { self.released += 1; }
    }

    #[test]
    fn dgpu_discovery_filters_pci_class_vendor_and_driver() {
        let dir = crate::scratch::ScratchDir::new("gpu-pci-discovery");
        assert_eq!(find_dgpu(dir.path()), None);
        pci_device(dir.path(), "0000:00:01.0", "0x030000", "0x8086", "i915", "active");
        pci_device(dir.path(), "0000:00:02.0", "0x020000", "0x10de", "nvidia", "active");
        pci_device(dir.path(), "0000:00:03.0", "0x030000", "0x10de", "nouveau", "active");
        assert_eq!(find_dgpu(dir.path()), None);
        let found = pci_device(dir.path(), "0000:01:00.0", "0x030000", "0x10de", "nvidia", "active");
        assert_eq!(find_dgpu(dir.path()), Some(found));
    }

    #[test]
    fn dgpu_power_gate_never_queries_a_non_awake_device() {
        let dir = crate::scratch::ScratchDir::new("gpu-pci-power");
        let path = pci_device(dir.path(), "0000:01:00.0", "0x030000", "0x10de", "nvidia", "suspended");
        let mut sampler = DgpuSampler::new(dir.path().to_path_buf(), FakeLoad { values: vec![Some(40), None], calls: 0, released: 0 });
        for status in ["suspended", "suspending", "resuming", "error"] {
            fs::write(path.join("power/runtime_status"), status).expect("status");
            assert_eq!(sampler.poll(), Dgpu::Sleeping);
            assert_eq!(sampler.load.calls, 0, "NVML called for {status}");
        }
        fs::write(path.join("power/runtime_status"), "active").expect("status");
        assert_eq!(sampler.poll(), Dgpu::Load { percent: 40.0, level: 2 });
        assert_eq!(sampler.load.calls, 1);
        fs::write(path.join("power/runtime_status"), "unsupported").expect("status");
        assert_eq!(sampler.poll(), Dgpu::NoData);
        assert_eq!(sampler.load.calls, 2);
    }

    // the watch reads presence and sleep from sysfs at each read; the measurement comes from its thread (never NVML for a
    // card that is not awake: the fixture's card stays suspended until the thread's state is set by hand)
    #[test]
    fn dgpu_watch_shows_sleep_and_absence_at_once_and_the_measurement_while_awake() {
        let dir = crate::scratch::ScratchDir::new("gpu-pci-watch");
        let card = pci_device(dir.path(), "0000:77:00.0", "0x030000", "0x10de", "nvidia", "suspended");
        // the thread of `shared` measures only while the fixture card is suspended: no NVML call
        let shared = DgpuWatch::shared(dir.path());
        assert!(Arc::ptr_eq(&shared, &DgpuWatch::shared(dir.path())), "one watch per root");
        assert_eq!(shared.latest(), Dgpu::Sleeping);
        drop(shared);
        // the reading rules on a watch without a thread (its thread would call the real NVML for an awake fixture card)
        let (watch, _asked) = DgpuWatch::new(dir.path(), Dgpu::NoData);
        assert_eq!(watch.latest(), Dgpu::Sleeping);
        *watch.measured.lock().unwrap() = Dgpu::Load { percent: 40.0, level: 2 };
        assert_eq!(watch.latest(), Dgpu::Sleeping, "a sleeping card is shown asleep whatever was measured before");
        fs::write(card.join("power/runtime_status"), "active").expect("status");
        assert_eq!(watch.latest(), Dgpu::Load { percent: 40.0, level: 2 });
        *watch.measured.lock().unwrap() = Dgpu::Sleeping;
        assert_eq!(watch.latest(), Dgpu::NoData, "awake, not measured yet in this spell");
        fs::write(card.join("power/runtime_status"), "suspended").expect("status");
        fs::remove_dir_all(&card).expect("remove card");
        assert_eq!(watch.latest(), Dgpu::None);
    }

    #[test]
    fn dgpu_uses_igpu_bands_and_hysteresis() {
        let dir = crate::scratch::ScratchDir::new("gpu-pci-level");
        pci_device(dir.path(), "0000:01:00.0", "0x030000", "0x10de", "nvidia", "active");
        let mut sampler = DgpuSampler::new(dir.path().to_path_buf(), FakeLoad { values: vec![Some(0), Some(26), Some(29), Some(25), Some(21), Some(100)], calls: 0, released: 0 });
        for level in [1, 1, 2, 2, 1, 4] {
            assert_eq!(sampler.poll().picture_level(), Some(level));
        }
        assert_eq!(sampler.load.calls, 6);
    }

    // screens off: nobody reads, so nothing is measured and the session that would keep the card awake ends
    #[test]
    fn the_load_is_measured_for_a_reader_and_the_card_is_let_go_without_one() {
        #[derive(Debug)]
        struct Told(mpsc::Sender<&'static str>);
        impl DgpuLoad for Told {
            fn busy(&mut self, _: &str) -> Option<u32> { let _ = self.0.send("busy"); Some(50) }
            fn release(&mut self) { let _ = self.0.send("release"); }
        }
        let dir = crate::scratch::ScratchDir::new("gpu-pci-asked");
        pci_device(dir.path(), "0000:01:00.0", "0x030000", "0x10de", "nvidia", "active");
        let (watch, asked) = DgpuWatch::new(dir.path(), Dgpu::NoData);
        let (tell, told) = mpsc::channel();
        let sampler = DgpuSampler::new(dir.path().to_path_buf(), Told(tell));
        let thread = std::thread::spawn(move || measure_when_asked(&asked, sampler, Duration::from_millis(20), |_| {}));
        let next = || told.recv_timeout(Duration::from_secs(20)).expect("the thread's next step");
        assert_eq!(next(), "release", "nobody has asked yet");
        for _ in 0..2 {
            watch.latest();
            assert_eq!((next(), next()), ("busy", "release"), "one look, one measurement, then the card is let go");
        }
        assert!(told.recv_timeout(Duration::from_millis(100)).is_err(), "and nothing more on its own");
        drop(watch);
        thread.join().expect("the thread ends with the last holder");
    }

    // screens on again: the first look must not show what was measured before they went off
    #[test]
    fn what_was_measured_is_forgotten_when_nobody_reads() {
        #[derive(Debug)]
        struct Told(mpsc::Sender<&'static str>);
        impl DgpuLoad for Told {
            fn busy(&mut self, _: &str) -> Option<u32> { let _ = self.0.send("busy"); Some(50) }
            fn release(&mut self) { let _ = self.0.send("release"); }
        }
        let dir = crate::scratch::ScratchDir::new("gpu-pci-forgotten");
        pci_device(dir.path(), "0000:01:00.0", "0x030000", "0x10de", "nvidia", "active");
        let (watch, asked) = DgpuWatch::new(dir.path(), Dgpu::NoData);
        let watch = Arc::new(watch);
        let weak = Arc::downgrade(&watch);
        let (tell, told) = mpsc::channel();
        let (note, published) = mpsc::channel();
        let sampler = DgpuSampler::new(dir.path().to_path_buf(), Told(tell));
        let thread = std::thread::spawn(move || {
            measure_when_asked(&asked, sampler, Duration::from_millis(20), |state| {
                let _ = note.send(state.clone());
                if let Some(watch) = weak.upgrade() { *watch.measured.lock().unwrap_or_else(PoisonError::into_inner) = state; }
            });
        });
        let next = || told.recv_timeout(Duration::from_secs(20)).expect("the thread's next step");
        assert_eq!(next(), "release", "nobody has asked yet");
        watch.latest();
        assert_eq!((next(), next()), ("busy", "release"));
        // the field, not `latest`: that would ask for a new measurement
        assert_eq!(*watch.measured.lock().unwrap(), Dgpu::NoData);
        assert!(published.try_iter().any(|state| state == Dgpu::Load { percent: 50.0, level: 2 }), "it was measured before");
        drop(watch);
        thread.join().expect("the thread ends with the last holder");
    }

    // power saver: the card and its port are `auto`, so the card may sleep and NVML is never asked (each call would keep it
    // awake); the port held `on` (performance) lets the load be measured again
    #[test]
    fn a_card_that_may_sleep_is_not_asked_for_its_load() {
        let dir = crate::scratch::ScratchDir::new("gpu-pci-saver");
        let port = dir.path().join("0000:00:01.0");
        fs::create_dir_all(port.join("power")).expect("port");
        let device = pci_device(&port, "0000:01:00.0", "0x030000", "0x10de", "nvidia", "active");
        fs::write(device.join("power/control"), "auto").expect("control");
        fs::write(port.join("power/control"), "auto").expect("port control");
        let mut sampler = DgpuSampler::new(port.clone(), FakeLoad { values: vec![Some(50)], calls: 0, released: 0 });
        assert_eq!(sampler.poll(), Dgpu::Awake);
        assert_eq!((sampler.load.calls, sampler.load.released), (0, 1), "no NVML call, no session held while the card may sleep");
        assert_eq!(Dgpu::Awake.picture_level(), Some(1));
        let (watch, _asked) = DgpuWatch::new(&port, Dgpu::Load { percent: 50.0, level: 2 });
        assert_eq!(watch.latest(), Dgpu::Awake, "a switch to power saver shows at once");
        fs::write(port.join("power/control"), "on").expect("port control");
        assert_eq!(sampler.poll(), Dgpu::Load { percent: 50.0, level: 2 });
        assert_eq!((sampler.load.calls, sampler.load.released), (1, 1), "the session is kept between measurements");
        fs::write(device.join("power/runtime_status"), "unsupported").expect("status");
        fs::write(port.join("power/control"), "auto").expect("port control");
        assert!(held_awake(&device), "no runtime PM: the card never sleeps, measuring costs nothing");
    }

    #[test]
    fn dgpu_tooltips_cover_missing_measuring_sleeping_and_load() {
        assert_eq!(Reading::ABSENT.tooltip(), "GPU: n/a");
        let mut r = Reading { present: true, ..Reading::ABSENT };
        assert_eq!(r.tooltip(), "GPU: measuring");
        r.percent = Some(12.0);
        assert_eq!(r.tooltip(), "GPU 12 %");
        r.dgpu = Dgpu::Sleeping;
        assert_eq!(r.tooltip(), "iGPU 12 % · dGPU sleeping");
        r.dgpu = Dgpu::NoData;
        assert_eq!(r.tooltip(), "iGPU 12 % · dGPU n/a");
        r.dgpu = Dgpu::Awake;
        assert_eq!(r.tooltip(), "iGPU 12 % · dGPU awake (load not measured in power saver)");
        r.dgpu = Dgpu::Load { percent: 39.5, level: 2 };
        assert_eq!(r.tooltip(), "iGPU 12 % · dGPU 40 %");
        r.percent = None;
        assert_eq!(r.tooltip(), "iGPU measuring · dGPU 40 %");
        r.present = false;
        assert_eq!(r.tooltip(), "iGPU n/a · dGPU 40 %");
    }

    #[test]
    fn python_int_forms() {
        assert_eq!(parse_py_int(" 7 \n"), Some(7));
        assert_eq!(parse_py_int("-5"), Some(-5));
        assert_eq!(parse_py_int("+5"), Some(5));
        assert_eq!(parse_py_int("1_0"), Some(10));
        for bad in ["", "abc", "12.5", "1__0", "_1", "1_", "- 5", "+", "0x10"] {
            assert_eq!(parse_py_int(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn wildcards() {
        assert!(wildcard_match("card*", "card0"));
        assert!(wildcard_match("card*", "card1-eDP-1"));
        assert!(!wildcard_match("card?", "card10"));
        assert!(wildcard_match("c?rd*", "card"));
        assert!(!wildcard_match("gt0", "gt1"));
    }

    const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/gpu.json");

    fn cases() -> Vec<J> {
        let v: J = serde_json::from_str(&fs::read_to_string(FIXTURE).expect("fixture")).expect("json");
        v["cases"].as_array().expect("cases").clone()
    }

    fn case(name: &str) -> J {
        cases().into_iter().find(|c| c["name"] == name).unwrap_or_else(|| panic!("no case {name}"))
    }

    fn num(v: &J) -> f64 {
        v.as_f64().expect("number")
    }

    #[test]
    fn fixture_level_for() {
        let c = case("pure/level_for");
        let (inp, exp) = (c["input"]["percent"].as_array().expect("in"), c["expected"]["level"].as_array().expect("out"));
        assert_eq!(inp.len(), exp.len());
        for (p, l) in inp.iter().zip(exp) {
            assert_eq!(level_for(num(p)), l.as_i64().expect("level"), "percent {p}");
        }
    }

    #[test]
    fn fixture_stable_level() {
        let c = case("pure/stable_level");
        assert_eq!(c["input"]["HYSTERESIS"].as_i64(), Some(HYSTERESIS));
        let inp = c["input"]["percent"].as_array().expect("in");
        let by_prev = c["expected"]["level_by_previous"].as_object().expect("map");
        assert_eq!(by_prev.len(), 8);
        for (prev, levels) in by_prev {
            let previous = if prev == "None" { None } else { Some(prev.parse::<i64>().expect("int")) };
            for (p, l) in inp.iter().zip(levels.as_array().expect("levels")) {
                assert_eq!(stable_level(num(p), previous), l.as_i64().expect("level"), "previous {prev} percent {p}");
            }
        }
    }

    #[test]
    fn fixture_busy_percent() {
        let c = case("pure/busy_percent");
        let want = c["expected"]["percent"].as_object().expect("expected");
        let mut n = 0;
        for (name, rows) in c["input"]["scenarios"].as_object().expect("scenarios") {
            let samples: Vec<(f64, i64)> = rows.as_array().expect("rows").iter().map(|r| (num(&r[0]), r[1].as_i64().expect("rc6"))).collect();
            let got = busy_percent(&samples);
            match (&want[name], got) {
                (J::Null, None) => {}
                (w, Some(g)) if w.is_number() => assert!((num(w) - g).abs() < 1e-9, "{name}: {g} vs {w}"),
                (w, g) => panic!("{name}: {g:?} vs {w}"),
            }
            n += 1;
        }
        assert_eq!(n, want.len());
    }

    #[test]
    fn fixture_tooltip() {
        let c = case("pure/tooltip");
        let (calls, text) = (c["input"]["calls"].as_array().expect("calls"), c["expected"]["text"].as_array().expect("text"));
        assert_eq!(calls.len(), text.len());
        for (call, want) in calls.iter().zip(text) {
            let present = call[2].as_bool().expect("present");
            let percent = call[1].as_f64();
            let level = call[0].as_i64().expect("level");
            assert_eq!(Reading { level, percent, present, dgpu: Dgpu::None }.tooltip(), want.as_str().expect("text"), "{call}");
        }
    }

    /// The sequences run the real file reads on a fake gt directory (`SKY_GPU_GT` pointing into a sandbox): rc6 file text,
    /// state text after each run, level, tooltip. The pictures and the size are checked in `items::gpu`.
    #[test]
    fn fixture_sequences() {
        let mut ran = 0;
        for c in cases() {
            let name = c["name"].as_str().expect("name").to_string();
            if !(name.starts_with("sequence/") || name.starts_with("look/")) {
                continue;
            }
            let root = crate::scratch::ScratchDir::new("src-data-gpu-381");
            let gt = |card: &str| root.join(card).join("gt/gt0");
            if let Some(extra) = c["input"]["extra_gt_card_without_rc6"].as_str() {
                fs::create_dir_all(gt(extra)).expect("mkdir");
            }
            let card = c["input"]["gt_card"].as_str().expect("card");
            fs::create_dir_all(gt(card)).expect("mkdir");
            let rc6_file = gt(card).join("rc6_residency_ms");
            let pre = c["input"]["pre_state"].as_str();
            let mut src = GpuSource::with_sampler(&format!("{}/card*/gt/gt0", root.display()), pre.map_or_else(Sampler::new, Sampler::from_state_text));
            // the state file of the original: the pre-state, then the text of every run that saved
            let mut file: Option<String> = pre.map(str::to_string);
            let (steps, want) = (c["input"]["steps"].as_array().expect("steps"), c["expected"]["steps"].as_array().expect("want"));
            assert_eq!(steps.len(), want.len());
            for (step, w) in steps.iter().zip(want) {
                match step["rc6_residency_ms"].as_str() {
                    Some(t) => fs::write(&rc6_file, t).expect("write"),
                    None => {
                        let _ = fs::remove_file(&rc6_file);
                    }
                }
                let r = src.poll_at(num(&step["t_ms"]));
                if r.present {
                    file = Some(src.sampler().state_text());
                }
                let stdout = w["stdout"].as_str().expect("stdout");
                let want_level: i64 = stdout.split("-L").nth(1).and_then(|s| s[..1].parse().ok()).expect("level in <img>");
                let want_tool = stdout.split("<tool>").nth(1).and_then(|s| s.split("</tool>").next()).expect("tool");
                assert_eq!(r.level, want_level, "{name} t={}", step["t_ms"]);
                assert_eq!(r.tooltip(), want_tool, "{name} t={}", step["t_ms"]);
                assert_eq!(file.as_deref(), w["state_file"].as_str(), "{name} t={}", step["t_ms"]);
            }
            ran += 1;
        }
        assert!(ran >= 22, "{ran} sequences");
    }

    #[test]
    fn first_card_with_a_readable_counter_wins() {
        let root = crate::scratch::ScratchDir::new("src-data-gpu-422");
        for card in ["card0", "card1", "card1-eDP-1"] {
            fs::create_dir_all(root.join(card).join("gt/gt0")).expect("mkdir");
        }
        fs::write(root.join("card1/gt/gt0/rc6_residency_ms"), "5\n").expect("write");
        let pat = format!("{}/card*/gt/gt0", root.display());
        assert_eq!(find_gt(&pat), Some(root.join("card1/gt/gt0")));
        assert_eq!(read_rc6(&root.join("card1/gt/gt0")), Some(5));
        fs::remove_dir_all(root.path()).expect("remove cards");
        assert_eq!(find_gt(&pat), None);
    }

    #[test]
    fn a_missing_counter_keeps_the_samples() {
        let mut s = GpuSource::new("/nonexistent/card*/gt/gt0");
        assert_eq!(s.poll_at(1.0), Reading::ABSENT);
        assert_eq!(s.sampler().state_text(), "{\"samples\": [], \"level\": 0}");
    }

    #[test]
    fn tooltip_rounds_half_to_even() {
        let r = |p| Reading { level: 1, percent: Some(p), present: true, dgpu: Dgpu::None }.tooltip();
        assert_eq!(r(38.5), "GPU 38 %");
        assert_eq!(r(39.5), "GPU 40 %");
        assert_eq!(Reading::ABSENT.tooltip(), "GPU: n/a");
        assert_eq!(Reading { level: 0, percent: None, present: true, dgpu: Dgpu::None }.tooltip(), "GPU: measuring");
    }
}
