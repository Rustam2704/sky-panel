//! The GPU item's data (step 2.2e): the Intel iGPU busy share from the i915 RC6 residency counter, translated from
//! `desktop-hosts/spectre/bin/panel-gpu` (inventory D2-064..D2-075, D2-080..D2-087).
//!
//! `/sys/class/drm/card*/gt/gt0/rc6_residency_ms` counts the milliseconds the GPU spent in RC6 (idle). Over an interval the
//! busy share is `100 * (1 - d(rc6_ms) / d(wall_ms))`. The original appended one sample per run to a state file and
//! computed the share over a window of about 2 s; here the samples live in the [`Sampler`] (the process is the state: no
//! state file, no spawn). The level keeps its band until the load is `HYSTERESIS` points beyond the band's edge.
//!
//! The source is polled by the panel every [`PERIOD_MS`] (genmond period 2000, not aligned to the wall clock).

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value as J;

use crate::settings::pyvalue::{py_float_repr, round_half_even};

/// genmond period of `panel-gpu` (G1-252): one sample per period.
pub const PERIOD_MS: u64 = 2000;
/// busy share over about 2 s
pub const WINDOW_MS: f64 = 2000.0;
/// samples older than this are dropped
pub const KEEP_MS: f64 = 4000.0;
/// points beyond a band's edge before the level moves
pub const HYSTERESIS: i64 = 3;
/// the youngest reference sample must be at least this old (ms)
const MIN_SPAN_MS: f64 = 500.0;
/// a test (or another GPU) can point at its own gt directory (`SKY_GPU_GT`)
pub const DEFAULT_GT_GLOB: &str = "/sys/class/drm/card*/gt/gt0";
const LEGEND: &str = "1-25 %  cyan\n26-50 %  green\n51-75 %  amber\n76-100 %  red";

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
}

impl Reading {
    /// `(0, None, False)`: no gt directory or an unreadable counter.
    pub const ABSENT: Reading = Reading { level: 0, percent: None, present: false };

    /// The tooltip (D2-085..087; English only, as the original): `GPU: n/a`, `GPU: measuring` or `GPU %d %%` (half to even),
    /// the legend after it unless the counter is absent.
    pub fn tooltip(&self) -> String {
        if !self.present {
            return "GPU: n/a".to_string();
        }
        let head = match self.percent {
            None => "GPU: measuring".to_string(),
            Some(p) => format!("GPU {} %", round_half_even(p) as i64),
        };
        format!("{head}\n{LEGEND}")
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
        Reading { level: self.level, percent, present: true }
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

/// The data source of the item: finds the counter anew at every poll (a card can appear or go), keeps the sampler.
pub struct GpuSource {
    pattern: String,
    sampler: Sampler,
}

impl GpuSource {
    /// `pattern`: `$SKY_GPU_GT` or [`DEFAULT_GT_GLOB`].
    pub fn new(pattern: &str) -> GpuSource {
        GpuSource { pattern: pattern.to_string(), sampler: Sampler::new() }
    }

    pub fn from_env(env: impl Fn(&str) -> Option<String>) -> GpuSource {
        GpuSource::new(&env("SKY_GPU_GT").filter(|p| !p.is_empty()).unwrap_or_else(|| DEFAULT_GT_GLOB.to_string()))
    }

    pub fn with_sampler(pattern: &str, sampler: Sampler) -> GpuSource {
        GpuSource { pattern: pattern.to_string(), sampler }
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
        self.poll_at(monotonic_ms())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            assert_eq!(Reading { level, percent, present }.tooltip(), want.as_str().expect("text"), "{call}");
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
            let root = std::env::temp_dir().join(format!("sky-gpu-test-{}-{}", std::process::id(), name.replace('/', "_")));
            let _ = fs::remove_dir_all(&root);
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
            let _ = fs::remove_dir_all(&root);
            ran += 1;
        }
        assert!(ran >= 22, "{ran} sequences");
    }

    #[test]
    fn first_card_with_a_readable_counter_wins() {
        let root = std::env::temp_dir().join(format!("sky-gpu-test-cards-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for card in ["card0", "card1", "card1-eDP-1"] {
            fs::create_dir_all(root.join(card).join("gt/gt0")).expect("mkdir");
        }
        fs::write(root.join("card1/gt/gt0/rc6_residency_ms"), "5\n").expect("write");
        let pat = format!("{}/card*/gt/gt0", root.display());
        assert_eq!(find_gt(&pat), Some(root.join("card1/gt/gt0")));
        assert_eq!(read_rc6(&root.join("card1/gt/gt0")), Some(5));
        let _ = fs::remove_dir_all(&root);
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
        let r = |p| Reading { level: 1, percent: Some(p), present: true }.tooltip();
        assert!(r(38.5).starts_with("GPU 38 %\n"));
        assert!(r(39.5).starts_with("GPU 40 %\n"));
        assert_eq!(Reading::ABSENT.tooltip(), "GPU: n/a");
        assert!(Reading { level: 0, percent: None, present: true }.tooltip().starts_with("GPU: measuring\n1-25 %  cyan"));
    }
}
