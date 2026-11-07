//! Start state (step 1.8): everything the process decides before it connects to the compositor.
//!
//! * Explicit reset: no file left by an earlier run is trusted. The files the panel itself publishes for others
//!   (`panel-screen.json`, `digits.<output>.json`, contract 3.1) are removed at start and written again by their owners
//!   (steps 3.5 / 1.2 follow-ups); files other processes write are never read at start without being validated by the
//!   step that reads them. All in-memory state is built here fresh: there are no statics.
//! * Test hooks kept for oracle replays: `SKY_FIXED_TIME`, `SKY_FAKE_SCREEN_OFF`, `SKY_VIRTUAL_OUTPUT`,
//!   `SKY_FAKE_POWER_SAVER` (same meaning as in `sky-genmond`, G1-123/127/139/148) and one new seam,
//!   `SKY_FAKE_INTERNAL_OUTPUT` (bench outputs are named `Virtual-N`, never `eDP-*`; the variable lists connector names
//!   that get the `main` role; see `wayland::output::Role`).

use std::fmt;
use std::path::{Path, PathBuf};

use crate::geometry::Placement;
use crate::render;
use crate::theme::{self, Rgb};

/// Which outputs the fake DPMS hook reports as off (`SKY_FAKE_SCREEN_OFF`, genmond:559-567, 583-584).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum FakeScreenOff {
    /// default ("0" in the original: a name list holding "0", which matches nothing)
    #[default]
    Nothing,
    /// "1": every output is off
    All,
    /// comma list of connector names
    Names(Vec<String>),
}

impl FakeScreenOff {
    pub fn parse(raw: Option<&str>) -> FakeScreenOff {
        match raw {
            None | Some("") | Some("0") => FakeScreenOff::Nothing,
            Some("1") => FakeScreenOff::All,
            Some(list) => FakeScreenOff::Names(list.split(',').map(str::to_string).collect()),
        }
    }

    pub fn is_off(&self, output: &str) -> bool {
        match self {
            FakeScreenOff::Nothing => false,
            FakeScreenOff::All => true,
            FakeScreenOff::Names(names) => names.iter().any(|n| n == output),
        }
    }
}

/// Test hooks read from the environment once at start.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Hooks {
    /// `SKY_FIXED_TIME`: seconds since the epoch that replace the wall clock (original: 0 / unset = real time)
    pub fixed_time: Option<f64>,
    /// `SKY_VIRTUAL_OUTPUT == "1"`: the screen-off input comes from `fake_screen_off`, not from sysfs
    pub virtual_output: bool,
    pub fake_screen_off: FakeScreenOff,
    /// `SKY_FAKE_POWER_SAVER == "1"`
    pub fake_power_saver: bool,
    /// `SKY_FAKE_INTERNAL_OUTPUT`: connector names that are `main` besides `eDP-*`
    pub internal_outputs: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum StartError {
    /// a hook variable holds a value that cannot be used; the original dies later in a thread (G1-148), the port refuses to start
    Hook { name: &'static str, value: String },
    Theme(String),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StartError::Hook { name, value } => write!(f, "{name}={value:?} is not a usable value"),
            StartError::Theme(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for StartError {}

impl Hooks {
    pub fn from_env(env: &dyn Fn(&str) -> Option<String>) -> Result<Hooks, StartError> {
        let fixed_time = match env("SKY_FIXED_TIME").filter(|v| !v.is_empty()) {
            None => None,
            Some(v) => match v.trim().parse::<f64>() {
                // original: `float(env or 0)`; 0 means "not fixed"
                Ok(t) if t.is_finite() => (t != 0.0).then_some(t),
                _ => return Err(StartError::Hook { name: "SKY_FIXED_TIME", value: v }),
            },
        };
        Ok(Hooks {
            fixed_time,
            virtual_output: env("SKY_VIRTUAL_OUTPUT").as_deref() == Some("1"),
            fake_screen_off: FakeScreenOff::parse(env("SKY_FAKE_SCREEN_OFF").as_deref()),
            fake_power_saver: env("SKY_FAKE_POWER_SAVER").as_deref() == Some("1"),
            internal_outputs: env("SKY_FAKE_INTERNAL_OUTPUT")
                .map(|v| v.split(',').filter(|n| !n.is_empty()).map(str::to_string).collect())
                .unwrap_or_default(),
        })
    }

    /// The names of the hooks that are active, for the start log line.
    pub fn active(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.fixed_time.is_some() {
            v.push("SKY_FIXED_TIME");
        }
        if self.virtual_output {
            v.push("SKY_VIRTUAL_OUTPUT");
        }
        if self.fake_screen_off != FakeScreenOff::Nothing {
            v.push("SKY_FAKE_SCREEN_OFF");
        }
        if self.fake_power_saver {
            v.push("SKY_FAKE_POWER_SAVER");
        }
        if !self.internal_outputs.is_empty() {
            v.push("SKY_FAKE_INTERNAL_OUTPUT");
        }
        v
    }
}

/// Directories that hold the files the panel publishes (contract 3.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeDirs {
    /// `$XDG_RUNTIME_DIR/sky-genmon`: `panel-screen.json`
    pub genmon: Option<PathBuf>,
    /// `$XDG_CACHE_HOME/sky-windows` (else `~/.cache/sky-windows`): `digits.<output>.json`
    pub windows_cache: Option<PathBuf>,
}

impl RuntimeDirs {
    pub fn from_env(env: &dyn Fn(&str) -> Option<String>) -> RuntimeDirs {
        let set = |k: &str| env(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let genmon = set("XDG_RUNTIME_DIR").map(|d| d.join("sky-genmon"));
        let cache = set("XDG_CACHE_HOME").or_else(|| set("HOME").map(|h| h.join(".cache")));
        RuntimeDirs { genmon, windows_cache: cache.map(|c| c.join("sky-windows")) }
    }

    /// Remove the files this panel is the single writer of; returns what was removed. A missing directory or file is the
    /// clean state, not an error; any other failure is reported to the caller, which logs it and goes on (the file is
    /// then rewritten by its owner when the panel publishes).
    pub fn reset_owned(&self) -> (Vec<PathBuf>, Vec<(PathBuf, std::io::Error)>) {
        let mut removed = Vec::new();
        let mut failed = Vec::new();
        let mut take = |path: PathBuf| match std::fs::remove_file(&path) {
            Ok(()) => removed.push(path),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => failed.push((path, e)),
        };
        if let Some(dir) = &self.genmon {
            take(dir.join("panel-screen.json"));
        }
        if let Some(dir) = &self.windows_cache
            && let Ok(entries) = std::fs::read_dir(dir)
        {
            let mut digit_files: Vec<PathBuf> = entries
                .flatten()
                .filter(|e| is_digits_file(&e.file_name().to_string_lossy()))
                .map(|e| e.path())
                .collect();
            digit_files.sort();
            digit_files.into_iter().for_each(&mut take);
        }
        (removed, failed)
    }
}

/// `digits.<output>.json` with a non-empty output name.
fn is_digits_file(name: &str) -> bool {
    name.strip_prefix("digits.").and_then(|r| r.strip_suffix(".json")).is_some_and(|o| !o.is_empty())
}

/// What the process starts from.
#[derive(Clone, Debug)]
pub struct Start {
    pub background: Rgb,
    /// background + the tokens the strip digits and the clock use (step 1.4)
    pub palette: theme::Palette,
    /// the theme.json text (the settings `look()` rules read its tokens)
    pub theme_text: String,
    pub hooks: Hooks,
    pub dirs: RuntimeDirs,
    pub session: crate::data::sessionconfig::SessionConfig,
}

/// What `prepare` did to the leftovers of an earlier run.
#[derive(Debug, Default)]
pub struct ResetReport {
    pub removed: Vec<PathBuf>,
    pub failed: Vec<(PathBuf, std::io::Error)>,
}

impl Start {
    /// Read hooks and theme, reset the published files. Everything is derived from `env` and the theme file, never from
    /// a leftover of an earlier run.
    pub fn prepare(env: &dyn Fn(&str) -> Option<String>) -> Result<(Start, ResetReport), StartError> {
        let hooks = Hooks::from_env(env)?;
        let theme_file = theme::theme_path(env)
            .ok_or_else(|| StartError::Theme("neither SKY_THEME, XDG_DATA_HOME nor HOME is set".into()))?;
        let text = std::fs::read_to_string(&theme_file)
            .map_err(|e| StartError::Theme(format!("cannot read theme {}: {e}", Path::new(&theme_file).display())))?;
        let palette = theme::palette_from_json(&text).map_err(|e| StartError::Theme(e.to_string()))?;
        let background = palette.background;
        let dirs = RuntimeDirs::from_env(env);
        let (removed, failed) = dirs.reset_owned();
        let session = crate::data::sessionconfig::SessionConfig::read(env);
        Ok((Start { background, palette, theme_text: text, hooks, dirs, session }, ResetReport { removed, failed }))
    }

    /// The first frame of a panel of this placement: the bytes of the buffer the first `configure` produces.
    pub fn first_frame(&self, placement: &Placement) -> Option<Vec<u8>> {
        let (w, h) = placement.buffer_size();
        let stride = w as usize * 4;
        let mut canvas = vec![0u8; stride * h as usize];
        render::paint_background(&mut canvas, w, h, stride, self.background).then_some(canvas)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A fresh directory under the test temp dir, removed on drop.
    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Scratch {
            static N: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!("sky-panel-start-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
            std::fs::create_dir_all(&dir).expect("scratch dir");
            Scratch(dir)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn env_of(pairs: &[(&str, String)]) -> impl Fn(&str) -> Option<String> + use<> {
        let map: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        move |k| map.get(k).cloned()
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, text).expect("write");
    }

    #[test]
    fn hooks_follow_the_genmond_semantics() {
        let none = Hooks::from_env(&env_of(&[])).expect("defaults");
        assert_eq!(none, Hooks::default());
        assert!(none.active().is_empty());

        let all = Hooks::from_env(&env_of(&[
            ("SKY_FIXED_TIME", "1700000000.5".into()),
            ("SKY_VIRTUAL_OUTPUT", "1".into()),
            ("SKY_FAKE_SCREEN_OFF", "DP-1,Virtual-1".into()),
            ("SKY_FAKE_POWER_SAVER", "1".into()),
            ("SKY_FAKE_INTERNAL_OUTPUT", "Virtual-0".into()),
        ]))
        .expect("hooks");
        assert_eq!(all.fixed_time, Some(1_700_000_000.5));
        assert!(all.virtual_output && all.fake_power_saver);
        assert!(all.fake_screen_off.is_off("Virtual-1") && !all.fake_screen_off.is_off("Virtual-0"));
        assert_eq!(all.internal_outputs, vec!["Virtual-0".to_string()]);
        assert_eq!(all.active().len(), 5);

        assert!(FakeScreenOff::parse(Some("1")).is_off("anything"));
        assert!(!FakeScreenOff::parse(Some("0")).is_off("0"));
        assert!(!FakeScreenOff::parse(None).is_off("DP-1"));
    }

    #[test]
    fn fixed_time_zero_means_real_time_and_junk_refuses_to_start() {
        assert_eq!(Hooks::from_env(&env_of(&[("SKY_FIXED_TIME", "0".into())])).expect("zero").fixed_time, None);
        for bad in ["abc", "nan", "inf", "1e999"] {
            let err = Hooks::from_env(&env_of(&[("SKY_FIXED_TIME", bad.into())])).expect_err(bad);
            assert_eq!(err, StartError::Hook { name: "SKY_FIXED_TIME", value: bad.into() });
        }
    }

    #[test]
    fn digits_file_names() {
        assert!(is_digits_file("digits.Virtual-0.json"));
        assert!(is_digits_file("digits.eDP-1.json"));
        for no in ["digits..json", "digits.json", "digits.DP-1.json.tmp", "other.DP-1.json", "digits.DP-1"] {
            assert!(!is_digits_file(no), "{no}");
        }
    }

    /// Start twice on a runtime dir that holds the debris of an earlier run (stale digits of vanished outputs, a stale
    /// `panel-screen.json`, a stale telegram count and popup centre): the first frame is identical to a clean start, the
    /// published files are gone, files of other owners are untouched. parity: OUT-007, LIF-001, LIF-003 (1.8)
    #[test]
    fn start_twice_with_a_dirty_runtime_dir_gives_the_same_first_frame() {
        let clean = Scratch::new();
        let dirty = Scratch::new();
        let theme = clean.0.join("theme.json");
        write(&theme, r##"{"background": "#12171a"}"##);

        let env_for = |root: &Path| {
            env_of(&[
                ("XDG_RUNTIME_DIR", root.join("run").display().to_string()),
                ("XDG_CACHE_HOME", root.join("cache").display().to_string()),
                ("SKY_THEME", theme.display().to_string()),
            ])
        };

        // debris of an earlier run
        let run = dirty.0.join("run/sky-genmon");
        let cache = dirty.0.join("cache/sky-windows");
        write(&run.join("panel-screen.json"), r#"{"name":"GONE-9","x":9999}"#);
        write(&cache.join("digits.GONE-9.json"), r#"[{"n":1,"x":1,"y":1,"w":1,"h":1}]"#);
        write(&cache.join("digits.Virtual-0.json"), "[]");
        write(&run.join("telegram-count"), "17\n");
        write(&run.join("popup.json"), r#"{"centre": 1234.5}"#);
        write(&cache.join("layout-memory.json"), "{}");

        let placement = Placement::new((1440, 47));
        let (first, report) = Start::prepare(&env_for(&dirty.0)).expect("dirty start");
        let (again, report2) = Start::prepare(&env_for(&dirty.0)).expect("second start");
        let (fresh, report3) = Start::prepare(&env_for(&clean.0)).expect("clean start");

        assert_eq!(report.removed.len(), 3, "{:?}", report.removed);
        assert!(report.failed.is_empty() && report2.removed.is_empty() && report3.removed.is_empty());
        assert!(!run.join("panel-screen.json").exists());
        assert!(!cache.join("digits.GONE-9.json").exists() && !cache.join("digits.Virtual-0.json").exists());
        // files of other owners: left as they are, never trusted and never deleted
        assert!(run.join("telegram-count").exists() && run.join("popup.json").exists() && cache.join("layout-memory.json").exists());

        let frame = first.first_frame(&placement).expect("frame");
        assert_eq!(frame.len(), 1440 * 47 * 4);
        assert_eq!(Some(&frame), again.first_frame(&placement).as_ref());
        assert_eq!(Some(&frame), fresh.first_frame(&placement).as_ref());
        assert_eq!(first.hooks, fresh.hooks);
    }

    #[test]
    fn missing_theme_or_dirs_are_start_errors_or_a_clean_state() {
        let scratch = Scratch::new();
        let err = Start::prepare(&env_of(&[("SKY_THEME", scratch.0.join("nope.json").display().to_string())])).expect_err("no theme");
        assert!(matches!(err, StartError::Theme(_)));
        // no runtime or cache dir at all: nothing to reset
        let theme = scratch.0.join("t.json");
        write(&theme, r##"{"background": "#000000"}"##);
        let (start, report) = Start::prepare(&env_of(&[("SKY_THEME", theme.display().to_string())])).expect("start");
        assert!(report.removed.is_empty() && start.dirs.genmon.is_none() && start.dirs.windows_cache.is_none());
    }
}
