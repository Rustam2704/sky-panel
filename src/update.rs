//! Install, update, and go back through the shared update library.
use rustam_build::Build;
use rustam_update::app::App;
use rustam_update::command::{self, Back, Newer, NotHere};
use rustam_update::feed::{self, Check};
use rustam_update::fetch::{self, Stage};
use rustam_update::layout::{self, Dirs, Lock, Package, Step};
use rustam_update::net::Net;
use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const UNIT_FILE: &str = "share/systemd/user/sky-panel.service";
pub const UNIT: &str = "sky-panel.service";
pub const APP: App = App {
    name: "sky-panel",
    binaries: &["sky-panel"],
    window: "sky-panel",
    answers: "sky-panel",
    feed: "https://github.com/Rustam2704/sky-panel/releases/latest/download/update.json",
    feed_variable: "SKY_PANEL_UPDATE_FEED",
    keys: include_str!("update-keys.txt"),
    desktop: false,
    icons: false,
    files: &[UNIT_FILE],
    may_hold: (
        "expected the program sky-panel or its unit under share/",
        "expected the program sky-panel or share/systemd/user/sky-panel.service",
    ),
};

pub fn own() -> Build { rustam_build::own!() }
pub fn version_line() -> String { own().line("sky-panel") }

pub trait Manager {
    fn daemon_reload(&mut self) -> Result<(), String>;
    fn is_active(&mut self, unit: &str) -> bool;
    fn restart(&mut self, unit: &str) -> Result<(), String>;
    fn enable(&mut self, unit: &str) -> Result<(), String>;
    fn inside(&self, unit: &str) -> bool;
}

pub struct Systemctl;

fn systemctl(args: &[&str]) -> Result<(), String> {
    let output = Command::new("systemctl").arg("--user").args(args)
        .stdin(Stdio::null()).output()
        .map_err(|error| format!("systemctl --user {}: {error}", args.join(" ")))?;
    if output.status.success() { return Ok(()); }
    let start = output.stderr.len().saturating_sub(300);
    let detail = String::from_utf8_lossy(&output.stderr[start..]);
    let detail = detail.trim();
    if detail.is_empty() {
        Err(format!("systemctl --user {}: {}", args.join(" "), output.status))
    } else {
        Err(format!("systemctl --user {}: {detail}", args.join(" ")))
    }
}

impl Manager for Systemctl {
    fn daemon_reload(&mut self) -> Result<(), String> { systemctl(&["daemon-reload"]) }
    fn is_active(&mut self, unit: &str) -> bool { systemctl(&["is-active", "--quiet", unit]).is_ok() }
    fn restart(&mut self, unit: &str) -> Result<(), String> { systemctl(&["restart", unit]) }
    fn enable(&mut self, unit: &str) -> Result<(), String> { systemctl(&["reenable", unit]) }
    fn inside(&self, unit: &str) -> bool {
        fs::read_to_string("/proc/self/cgroup").is_ok_and(|text| cgroup_names(&text, unit))
    }
}

fn cgroup_names(text: &str, unit: &str) -> bool {
    let segment = format!("/{unit}");
    text.lines().filter_map(|line| line.splitn(3, ':').nth(2))
        .any(|path| path.ends_with(&segment) || path.contains(&format!("{segment}/")))
}

pub fn package(dir: &Path) -> Result<String, String> {
    Package::seal(&APP, dir, &own()).map(|package| package.id).map_err(|error| error.to_string())
}

pub fn retire_old_unit(config_home: &Path, dirs: &Dirs) -> io::Result<bool> {
    let new = dirs.data.join("systemd/user").join(UNIT);
    let old = config_home.join("systemd/user").join(UNIT);
    if !new.is_file() { return Ok(false); }
    match fs::symlink_metadata(&old) {
        Ok(metadata) if metadata.file_type().is_file() => {
            fs::remove_file(old)?;
            Ok(true)
        }
        Ok(_) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Placed { label: String, fresh: bool },
    Current { label: String, changed: bool },
    File { path: PathBuf, changed: bool },
    OldUnitRemoved(PathBuf),
    Reloaded,
    Enabled,
    NotRunning,
    Restarting,
    Restarted { label: String },
    CameBack { label: String, why: String },
    StillDown { why: String },
    Checking,
    UpToDate { label: String },
    Available { version: String },
    Stage(String),
    NoBuild { version: String },
    Note(String),
}

impl Event {
    pub fn text(&self) -> String {
        match self {
            Self::Placed { label, fresh: true } => format!("placed {label}"),
            Self::Placed { label, fresh: false } => format!("already placed {label}"),
            Self::Current { label, changed: true } => format!("current build is {label}"),
            Self::Current { label, changed: false } => format!("current build remains {label}"),
            Self::File { path, changed: true } => format!("installed {}", path.display()),
            Self::File { path, changed: false } => format!("unchanged {}", path.display()),
            Self::OldUnitRemoved(path) => format!("removed old unit {}", path.display()),
            Self::Reloaded => "reloaded systemd user units".into(),
            Self::Enabled => format!("enabled {UNIT}"),
            Self::NotRunning => "the panel is not running: nothing restarted".into(),
            Self::Restarting => format!("restarting {UNIT}"),
            Self::Restarted { label } => format!("running sky-panel {label}"),
            Self::CameBack { label, why } => format!("the new build did not come up; the panel is back on {label}: {why}"),
            Self::StillDown { why } => format!("the panel is still down: {why}"),
            Self::Checking => "checking for updates".into(),
            Self::UpToDate { label } => format!("sky-panel {label} is up to date"),
            Self::Available { version } => format!("sky-panel {version} is available"),
            Self::Stage(text) | Self::Note(text) => text.clone(),
            Self::NoBuild { version } => format!("no build for this platform in {version}"),
        }
    }
}

fn unit_changed(steps: &[Step]) -> bool {
    steps.iter().any(|step| step.changed && step.path.ends_with("systemd/user/sky-panel.service"))
}

/// The unit's files as they were before a build was made current. "The unit is enabled" is told by them alone: a unit file that is
/// the build's own already is one an earlier install has loaded and enabled. So an install that could not do both puts them back.
struct UnitFiles(Vec<(PathBuf, Option<Vec<u8>>)>);

impl UnitFiles {
    fn read(dirs: &Dirs, config_home: Option<&Path>) -> io::Result<UnitFiles> {
        let copy = dirs.data.join("systemd/user").join(UNIT);
        // the old place, when `retire_old_unit` may empty it
        let old = config_home.map(|home| home.join("systemd/user").join(UNIT)).filter(|path| fs::symlink_metadata(path).is_ok_and(|m| m.is_file()));
        let mut files = Vec::new();
        for path in [Some(copy), old].into_iter().flatten() {
            let bytes = match fs::read(&path) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            files.push((path, bytes));
        }
        Ok(UnitFiles(files))
    }

    /// Whether anything had to be put back.
    fn put_back(&self) -> io::Result<bool> {
        let mut changed = false;
        for (path, was) in &self.0 {
            let now = match fs::read(path) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            if now == *was { continue; }
            match was {
                Some(bytes) => crate::atomic::replace_with_mode(path, bytes, 0o644)?,
                None => fs::remove_file(path)?,
            }
            changed = true;
        }
        Ok(changed)
    }
}

fn enable_unit(
    dirs: &Dirs, config_home: &Path, steps: &[Step],
    manager: &mut dyn Manager, tell: &mut dyn FnMut(Event),
) -> Result<(), String> {
    let old = config_home.join("systemd/user").join(UNIT);
    let removed = retire_old_unit(config_home, dirs).map_err(|error| error.to_string())?;
    if removed { tell(Event::OldUnitRemoved(old)); }
    if removed || unit_changed(steps) {
        manager.daemon_reload()?;
        tell(Event::Reloaded);
        manager.enable(UNIT)?;
        tell(Event::Enabled);
    }
    Ok(())
}

/// Makes `id` the current build and its unit the loaded and enabled one. When that fails the unit's files are what they were, so the
/// next install does the whole step again; the links are the caller's to take back.
fn make_installed(
    dirs: &Dirs, config_home: Option<&Path>, lock: &Lock, id: &str,
    manager: &mut dyn Manager, tell: &mut dyn FnMut(Event),
) -> Result<(), String> {
    let before = UnitFiles::read(dirs, config_home).map_err(|error| error.to_string())?;
    let mut install = || {
        let current = command::make_current(dirs, lock, id).map_err(|error| error.to_string())?;
        tell(Event::Current { label: label(dirs, id), changed: current.changed });
        for step in &current.steps {
            tell(Event::File { path: step.path.clone(), changed: step.changed });
        }
        config_home.map_or(Ok(()), |home| enable_unit(dirs, home, &current.steps, manager, tell))
    };
    let Err(why) = install() else { return Ok(()) };
    match before.put_back() {
        Ok(false) => Err(why),
        Ok(true) => {
            // what the manager has loaded follows the files again, if it answers at all
            if config_home.is_some() { let _ = manager.daemon_reload(); }
            Err(why)
        }
        Err(error) => Err(format!("{why}; the unit file could not be put back: {error}")),
    }
}

fn label(dirs: &Dirs, id: &str) -> String {
    layout::build_of(dirs, id).map_or_else(|| id.to_owned(), |build| build.label())
}

pub fn install(
    dirs: &Dirs, config_home: Option<&Path>, dir: &Path,
    manager: &mut dyn Manager, tell: &mut dyn FnMut(Event),
) -> Result<(), String> {
    let lock = Lock::take(dirs).map_err(|error| error.to_string())?;
    let placed = command::place(dirs, &lock, dir).map_err(|error| error.to_string())?;
    tell(Event::Placed { label: placed.label.clone(), fresh: placed.fresh });
    make_installed(dirs, config_home, &lock, &placed.id, manager, tell)?;
    if config_home.is_some() && manager.is_active(UNIT) {
        tell(Event::Note("the running panel is the old one until: systemctl --user restart sky-panel.service".into()));
    }
    Ok(())
}

/// The links go back to the build before `id`, and what is copied out of a build follows them. `failed`: `id` is remembered as the
/// build that did not work.
fn undo_switch(dirs: &Dirs, lock: &Lock, id: &str, failed: bool, manager: &mut dyn Manager, tell: &mut dyn FnMut(Event)) -> Result<(), String> {
    let _undone = layout::undo_switch(dirs, lock, id).map_err(|error| error.to_string())?;
    if failed { layout::mark_failed(dirs, lock, id).map_err(|error| error.to_string())?; }
    let steps = layout::make_true(dirs, lock).map_err(|error| error.to_string())?;
    if unit_changed(&steps) {
        manager.daemon_reload()?;
        tell(Event::Reloaded);
    }
    Ok(())
}

/// Makes `id` the installed build and the running panel; a build that does not come up is taken back.
pub fn go_to(
    dirs: &Dirs, config_home: Option<&Path>, id: &str,
    manager: &mut dyn Manager, tell: &mut dyn FnMut(Event),
) -> Result<(), String> {
    let lock = Lock::take(dirs).map_err(|error| error.to_string())?;
    let was = layout::current(dirs);
    let new_label = label(dirs, id);
    if let Err(why) = make_installed(dirs, config_home, &lock, id, manager, tell) {
        // nothing was started: the build is as good as it was, only not installed
        if was.as_deref() != Some(id) && let Err(second) = undo_switch(dirs, &lock, id, false, manager, tell) {
            return Err(format!("{why}; the previous build could not be put back: {second}"));
        }
        return Err(why);
    }
    if !manager.is_active(UNIT) {
        tell(Event::NotRunning);
        layout::clear_failed(dirs, &lock).map_err(|error| error.to_string())?;
        return Ok(());
    }
    tell(Event::Restarting);
    match manager.restart(UNIT) {
        Ok(()) => {
            layout::clear_failed(dirs, &lock).map_err(|error| error.to_string())?;
            tell(Event::Restarted { label: new_label });
            Ok(())
        }
        Err(why) => {
            undo_switch(dirs, &lock, id, true, manager, tell)?;
            match manager.restart(UNIT) {
                Ok(()) => {
                    let old_label = was.as_deref().map_or_else(|| "unknown".into(), |old| label(dirs, old));
                    tell(Event::CameBack { label: old_label, why: why.clone() });
                    Err(format!("sky-panel {new_label} did not come up: {why}"))
                }
                Err(second) => {
                    tell(Event::StillDown { why: second.clone() });
                    Err(format!("sky-panel {new_label} did not come up: {why}; restart of previous build failed: {second}"))
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode { Update, Check, Back }

fn config_home(env: &dyn Fn(&str) -> Option<OsString>) -> Result<PathBuf, String> {
    if let Some(path) = env("XDG_CONFIG_HOME").map(PathBuf::from).filter(|path| path.is_absolute()) {
        return Ok(path);
    }
    env("HOME").map(PathBuf::from).map(|path| path.join(".config"))
        .ok_or_else(|| "HOME is not set".into())
}

pub fn update(
    mode: Mode, env: &dyn Fn(&str) -> Option<OsString>, exe: &Path,
    manager: &mut dyn Manager, tell: &mut dyn FnMut(Event),
) -> Result<(), String> {
    if mode != Mode::Check && manager.inside(UNIT) {
        return Err("this command restarts the panel, so it cannot run inside sky-panel.service; run it from a terminal or as a unit of its own".into());
    }
    let dirs = Dirs::from_env(&APP, env).map_err(|error| error.to_string())?;
    let cache = fetch::cache_dir(&APP, env).map_err(|error| error.to_string())?;
    let origin = layout::origin(&dirs, exe);
    let net = Net::new(&APP.user_agent(&own()));
    let check = || feed::check(&net, &feed::address(&APP, env), &APP.keys(), &own(), feed::platform());
    match mode {
        Mode::Check => {
            tell(Event::Checking);
            match check() {
                Check::UpToDate => tell(Event::UpToDate { label: own().label() }),
                Check::Available(release) => tell(Event::Available { version: release.version }),
                Check::NoBuildForThisPlatform { version } => tell(Event::NoBuild { version }),
                Check::Failed(why) => return Err(why.text(&APP)),
            }
            Ok(())
        }
        Mode::Update => {
            let events = RefCell::new(tell);
            let last_percent = Cell::new(None);
            let mut available = |release: &feed::Release| {
                (events.borrow_mut())(Event::Available { version: release.version.clone() });
            };
            let mut progress = |stage: Stage| {
                let text = match stage {
                    Stage::Downloading { done, total } => {
                        let percent = done.saturating_mul(100).checked_div(total).unwrap_or(0);
                        if last_percent.replace(Some(percent)) == Some(percent) { return; }
                        format!("downloading {percent} %")
                    }
                    Stage::Checking => "checking".into(),
                    Stage::Unpacking => "unpacking".into(),
                    Stage::Adding => "installing".into(),
                };
                (events.borrow_mut())(Event::Stage(text));
            };
            let result = command::newer(&dirs, &cache, &origin, &check, &net, &mut available, &mut progress);
            let tell = events.into_inner();
            match result {
                Newer::NotHere(NotHere::Developer) => Err("this is a developer build: it is replaced by 'make install', not by an update".into()),
                Newer::NotHere(NotHere::Outside) => Err("this sky-panel does not run from its install folder (~/.local/share/sky-panel/versions): install a release first".into()),
                Newer::Busy => Err("another update is running".into()),
                Newer::NoLock(why) => Err(why),
                Newer::UpToDate => { tell(Event::UpToDate { label: own().label() }); Ok(()) }
                Newer::NoBuildForThisPlatform { version } => { tell(Event::NoBuild { version }); Ok(()) }
                Newer::CheckFailed(why) => Err(why.text(&APP)),
                Newer::FetchFailed(why) => Err(why.text()),
                Newer::Fetched { fetched, one: _one, .. } => {
                    go_to(&dirs, Some(&config_home(env)?), &fetched.id, manager, tell)
                }
            }
        }
        Mode::Back => match command::back(&dirs, &cache) {
            Back::Busy => Err("another update is running".into()),
            Back::NoLock(why) => Err(why),
            Back::NoPrevious => Err("there is no previous build to go back to".into()),
            Back::Previous { id, one: _one } => go_to(&dirs, Some(&config_home(env)?), &id, manager, tell),
        },
    }
}

/// One line of a message. A reader that is gone (`sky-panel update | head -1`) is nobody left to tell: the failed write is
/// ignored, and the install or the switch of builds goes on to its end.
fn say(mut to: impl io::Write, line: &str) {
    let _ = writeln!(to, "{line}");
}

fn usage() -> i32 {
    say(io::stderr(), "usage: sky-panel --version | platform | package <dir> | install <dir> [--prefix <P>] | update [--check|--back] [--reopen-settings]");
    2
}

fn result_note(mode: Mode, events: &[Event], result: &Result<(), String>) -> String {
    if let Err(error) = result {
        let one_line = error.split_whitespace().collect::<Vec<_>>().join(" ");
        return format!("Update failed: {}", one_line.chars().take(200).collect::<String>());
    }
    if events.iter().any(|event| matches!(event, Event::UpToDate { .. })) {
        return "Already up to date".into();
    }
    if let Some(version) = events.iter().find_map(|event| match event {
        Event::NoBuild { version } => Some(version),
        _ => None,
    }) {
        return format!("Update failed: no build for this platform in {version}");
    }
    if let Some(label) = events.iter().rev().find_map(|event| match event {
        Event::Current { label, .. } => Some(label),
        _ => None,
    }) {
        let version = label.split_whitespace().next().unwrap_or(label);
        return format!("{} {version}", if mode == Mode::Back { "Back to" } else { "Updated to" });
    }
    "Update failed: no result was reported".into()
}

fn reopen_settings(env: &dyn Fn(&str) -> Option<OsString>, note: &str) -> Result<(), String> {
    // the window that started the update may still be closing: the new one waits for its lock (`settings --note`), no polling here
    // The link installed in ~/.local/bin follows the current build, including after a rollback.
    let home = env("HOME").ok_or_else(|| "HOME is not set".to_owned())?;
    let program = PathBuf::from(home).join(".local/bin/sky-panel");
    let output = Command::new("systemd-run")
        .args(["--user", "--collect", "--quiet", "--unit=sky-panel-settings-reopen"])
        .arg(program).args(["settings", "--page", "updates", "--note", note])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped())
        .output().map_err(|error| error.to_string())?;
    if output.status.success() { return Ok(()); }
    let detail = String::from_utf8_lossy(&output.stderr);
    let detail = detail.trim();
    Err(if detail.is_empty() { output.status.to_string() } else { detail.to_owned() })
}

fn run(args: &[String]) -> Result<(), String> {
    let mut manager = Systemctl;
    let mut tell = |event: Event| say(io::stdout(), &event.text());
    let env = |name: &str| std::env::var_os(name);
    match args.first().map(String::as_str) {
        Some("--version" | "-V") if args.len() == 1 => {
            say(io::stdout(), &version_line());
            Ok(())
        }
        Some("platform") if args.len() == 1 => {
            say(io::stdout(), feed::platform());
            Ok(())
        }
        Some("package") if args.len() == 2 => {
            say(io::stdout(), &package(Path::new(&args[1]))?);
            Ok(())
        }
        Some("install") => {
            let mut dir = None;
            let mut prefix = None;
            let mut i = 1;
            while i < args.len() {
                if args[i] == "--prefix" {
                    if prefix.is_some() || i + 1 >= args.len() { return Err("usage".into()); }
                    prefix = Some(PathBuf::from(&args[i + 1]));
                    i += 2;
                } else if dir.is_none() && !args[i].starts_with('-') {
                    dir = Some(PathBuf::from(&args[i]));
                    i += 1;
                } else {
                    return Err("usage".into());
                }
            }
            let Some(dir) = dir else { return Err("usage".into()) };
            if let Some(prefix) = prefix {
                let prefix = if prefix.is_absolute() { prefix } else {
                    std::env::current_dir().map_err(|error| error.to_string())?.join(prefix)
                };
                install(&Dirs::under(&APP, &prefix), None, &dir, &mut manager, &mut tell)
            } else {
                let dirs = Dirs::from_env(&APP, &env).map_err(|error| error.to_string())?;
                install(&dirs, Some(&config_home(&env)?), &dir, &mut manager, &mut tell)
            }
        }
        Some("update") => {
            let mut mode = Mode::Update;
            let mut reopen = false;
            for arg in &args[1..] {
                match arg.as_str() {
                    "--check" if mode == Mode::Update => mode = Mode::Check,
                    "--back" if mode == Mode::Update => mode = Mode::Back,
                    "--reopen-settings" if !reopen => reopen = true,
                    _ => return Err("usage".into()),
                }
            }
            if mode == Mode::Check && reopen { return Err("usage".into()); }
            let mut events = Vec::new();
            let result = std::env::current_exe().map_err(|error| error.to_string()).and_then(|exe| {
                update(mode, &env, &exe, &mut manager, &mut |event| {
                    say(io::stdout(), &event.text());
                    events.push(event);
                })
            });
            if reopen {
                let note = result_note(mode, &events, &result);
                if let Err(error) = reopen_settings(&env, &note) {
                    crate::log::warn("update-reopen", &[("error", &error)]);
                }
            }
            result
        }
        _ => Err("usage".into()),
    }
}

pub fn main(args: &[String]) -> Option<i32> {
    let word = args.first()?.as_str();
    if !matches!(word, "--version" | "-V" | "platform" | "package" | "install" | "update") {
        return None;
    }
    if matches!(word, "--version" | "-V" | "platform") && args.len() != 1 { return Some(usage()); }
    if word == "package" && args.len() != 2 { return Some(usage()); }
    match run(args) {
        Ok(()) => Some(0),
        Err(error) if error == "usage" => Some(usage()),
        Err(error) => {
            say(io::stderr(), &format!("sky-panel: {error}"));
            Some(1)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn result_notes_cover_update_back_current_and_failure() {
        let current = Event::Current { label: "0.1.2 (abc123, 2026-12-02)".into(), changed: true };
        assert_eq!(result_note(Mode::Update, &[current], &Ok(())), "Updated to 0.1.2");
        let previous = Event::Current { label: "0.1.1 (def456, 2026-12-01)".into(), changed: true };
        assert_eq!(result_note(Mode::Back, &[previous], &Ok(())), "Back to 0.1.1");
        assert_eq!(result_note(Mode::Update, &[Event::UpToDate { label: "0.1.2".into() }], &Ok(())), "Already up to date");
        assert_eq!(result_note(Mode::Update, &[Event::NoBuild { version: "0.1.3".into() }], &Ok(())), "Update failed: no build for this platform in 0.1.3");
        assert_eq!(result_note(Mode::Update, &[], &Err("network\nfailed".into())), "Update failed: network failed");
        let long = "é".repeat(210);
        assert_eq!(result_note(Mode::Update, &[], &Err(long)), format!("Update failed: {}", "é".repeat(200)));
    }

    struct Temp(crate::scratch::ScratchDir);
    impl Temp {
        fn new(name: &str) -> Self {
            Self(crate::scratch::ScratchDir::new(name))
        }
        fn path(&self) -> &Path { &self.0 }
    }

    #[derive(Default)]
    struct Fake {
        calls: Vec<String>,
        active: bool,
        inside: bool,
        restarts: VecDeque<Result<(), String>>,
        /// the calls that are answered with an error
        refused: Vec<&'static str>,
    }
    impl Fake {
        fn answer(&mut self, call: &'static str) -> Result<(), String> {
            self.calls.push(call.into());
            if self.refused.contains(&call) { Err(format!("{call} refused")) } else { Ok(()) }
        }
    }
    impl Manager for Fake {
        fn daemon_reload(&mut self) -> Result<(), String> { self.answer("daemon_reload") }
        fn is_active(&mut self, _unit: &str) -> bool {
            self.calls.push("is_active".into());
            self.active
        }
        fn restart(&mut self, _unit: &str) -> Result<(), String> {
            self.calls.push("restart".into());
            self.restarts.pop_front().unwrap_or(Ok(()))
        }
        fn enable(&mut self, _unit: &str) -> Result<(), String> { self.answer("enable") }
        fn inside(&self, _unit: &str) -> bool { self.inside }
    }

    fn sealed(parent: &Path, name: &str, version: &str) -> Package {
        let dir = parent.join(name);
        fs::create_dir_all(dir.join("share/systemd/user")).unwrap();
        fs::write(dir.join("sky-panel"), name).unwrap();
        fs::set_permissions(dir.join("sky-panel"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(dir.join(UNIT_FILE), format!("[Unit]\nDescription={name}\n")).unwrap();
        Package::seal(&APP, &dir, &Build {
            version: version.into(), release: true, commit: None, commit_time: None, dirty: false,
        }).unwrap()
    }

    fn add(dirs: &Dirs, package: &Package) {
        let lock = Lock::take(dirs).unwrap();
        let _placed = command::place(dirs, &lock, &package.dir).unwrap();
    }

    #[test]
    fn prefix_install_never_calls_manager() {
        let temp = Temp::new("prefix-install");
        let dirs = Dirs::under(&APP, &temp.path().join("prefix"));
        let package = sealed(temp.path(), "one", "1.0");
        let mut fake = Fake::default();
        install(&dirs, None, &package.dir, &mut fake, &mut |_| {}).unwrap();
        assert_eq!(layout::current(&dirs).as_deref(), Some(package.id.as_str()));
        assert!(fs::symlink_metadata(temp.path().join("prefix/bin/sky-panel")).unwrap().file_type().is_symlink());
        assert!(temp.path().join("prefix/share/systemd/user/sky-panel.service").is_file());
        assert!(fake.calls.is_empty());
    }

    #[test]
    fn old_unit_is_retired_once() {
        let temp = Temp::new("old-unit");
        let dirs = Dirs::under(&APP, &temp.path().join("prefix"));
        let package = sealed(temp.path(), "one", "1.0");
        let config = temp.path().join("config");
        fs::create_dir_all(config.join("systemd/user")).unwrap();
        let old = config.join("systemd/user").join(UNIT);
        fs::write(&old, "old").unwrap();
        let mut fake = Fake { active: true, ..Fake::default() };
        install(&dirs, Some(&config), &package.dir, &mut fake, &mut |_| {}).unwrap();
        assert!(!old.exists());
        assert_eq!(fake.calls, ["daemon_reload", "enable", "is_active"]);
        fake.calls.clear();
        install(&dirs, Some(&config), &package.dir, &mut fake, &mut |_| {}).unwrap();
        assert_eq!(fake.calls, ["is_active"]);
    }

    #[test]
    fn go_to_restarts_new_build() {
        let temp = Temp::new("restart-ok");
        let dirs = Dirs::under(&APP, &temp.path().join("prefix"));
        let old = sealed(temp.path(), "old", "1.0");
        let new = sealed(temp.path(), "new", "2.0");
        install(&dirs, None, &old.dir, &mut Fake::default(), &mut |_| {}).unwrap();
        add(&dirs, &new);
        let mut fake = Fake { active: true, ..Fake::default() };
        go_to(&dirs, Some(&temp.path().join("config")), &new.id, &mut fake, &mut |_| {}).unwrap();
        assert_eq!(layout::current(&dirs).as_deref(), Some(new.id.as_str()));
        assert_eq!(layout::previous(&dirs).as_deref(), Some(old.id.as_str()));
        assert_eq!(fake.calls.last().map(String::as_str), Some("restart"));
        assert!(layout::failed(&dirs).is_none());
    }

    #[test]
    fn failed_restart_restores_previous_build() {
        let temp = Temp::new("restart-rollback");
        let dirs = Dirs::under(&APP, &temp.path().join("prefix"));
        let old = sealed(temp.path(), "old", "1.0");
        let new = sealed(temp.path(), "new", "2.0");
        install(&dirs, None, &old.dir, &mut Fake::default(), &mut |_| {}).unwrap();
        add(&dirs, &new);
        let mut fake = Fake { active: true, restarts: VecDeque::from([Err("not READY".into()), Ok(())]), ..Fake::default() };
        let mut events = Vec::new();
        let result = go_to(&dirs, Some(&temp.path().join("config")), &new.id, &mut fake, &mut |event| events.push(event));
        assert!(result.is_err());
        assert_eq!(layout::current(&dirs).as_deref(), Some(old.id.as_str()));
        assert_eq!(layout::failed(&dirs).map(|failed| failed.id), Some(new.id));
        assert_eq!(fake.calls.iter().filter(|call| call.as_str() == "restart").count(), 2);
        assert!(events.iter().any(|event| matches!(event, Event::CameBack { .. })));
    }

    #[test]
    fn stopped_panel_is_not_restarted() {
        let temp = Temp::new("stopped");
        let dirs = Dirs::under(&APP, &temp.path().join("prefix"));
        let old = sealed(temp.path(), "old", "1.0");
        let new = sealed(temp.path(), "new", "2.0");
        install(&dirs, None, &old.dir, &mut Fake::default(), &mut |_| {}).unwrap();
        add(&dirs, &new);
        let mut fake = Fake::default();
        go_to(&dirs, Some(&temp.path().join("config")), &new.id, &mut fake, &mut |_| {}).unwrap();
        assert_eq!(layout::current(&dirs).as_deref(), Some(new.id.as_str()));
        assert!(!fake.calls.contains(&"restart".into()));
    }

    #[test]
    fn an_install_that_could_not_enable_the_unit_does_it_the_next_time() {
        for refused in ["daemon_reload", "enable"] {
            let temp = Temp::new("enable-refused");
            let dirs = Dirs::under(&APP, &temp.path().join("prefix"));
            let config = temp.path().join("config");
            let package = sealed(temp.path(), "one", "1.0");
            // the unit of before the packages, in its old place
            let old = config.join("systemd/user").join(UNIT);
            fs::create_dir_all(old.parent().unwrap()).unwrap();
            fs::write(&old, "old").unwrap();
            let mut fake = Fake { refused: vec![refused], ..Fake::default() };
            assert_eq!(install(&dirs, Some(&config), &package.dir, &mut fake, &mut |_| {}), Err(format!("{refused} refused")));
            assert!(!dirs.data.join("systemd/user").join(UNIT).exists(), "{refused}");
            assert_eq!(fs::read_to_string(&old).unwrap(), "old");
            let mut fake = Fake::default();
            install(&dirs, Some(&config), &package.dir, &mut fake, &mut |_| {}).unwrap();
            assert_eq!(fake.calls, ["daemon_reload", "enable", "is_active"], "{refused}");
            assert!(!old.exists());
        }
    }

    #[test]
    fn a_switch_whose_unit_could_not_be_made_ready_is_taken_back() {
        for refused in ["daemon_reload", "enable"] {
            let temp = Temp::new("unit-refused");
            let dirs = Dirs::under(&APP, &temp.path().join("prefix"));
            let config = temp.path().join("config");
            let old = sealed(temp.path(), "old", "1.0");
            let new = sealed(temp.path(), "new", "2.0");
            install(&dirs, Some(&config), &old.dir, &mut Fake::default(), &mut |_| {}).unwrap();
            add(&dirs, &new);
            let mut fake = Fake { active: true, refused: vec![refused], ..Fake::default() };
            let why = go_to(&dirs, Some(&config), &new.id, &mut fake, &mut |_| {}).unwrap_err();
            assert!(why.contains("refused"), "{why}");
            assert!(!fake.calls.contains(&"restart".into()), "{refused}");
            assert_eq!(layout::current(&dirs), Some(old.id), "{refused}");
            assert_eq!(fs::read_to_string(dirs.data.join("systemd/user").join(UNIT)).unwrap(), "[Unit]\nDescription=old\n", "{refused}");
            assert!(layout::failed(&dirs).is_none(), "the build was not tried: {refused}");
        }
    }

    #[test]
    fn inside_unit_stops_before_creating_directories() {
        let temp = Temp::new("inside");
        let home = temp.path().join("home");
        let data = temp.path().join("data");
        let cache = temp.path().join("cache");
        let config = temp.path().join("config");
        let env = |key: &str| match key {
            "HOME" => Some(home.as_os_str().to_os_string()),
            "XDG_DATA_HOME" => Some(data.as_os_str().to_os_string()),
            "XDG_CACHE_HOME" => Some(cache.as_os_str().to_os_string()),
            "XDG_CONFIG_HOME" => Some(config.as_os_str().to_os_string()),
            _ => None,
        };
        let mut fake = Fake { inside: true, ..Fake::default() };
        assert!(update(Mode::Update, &env, Path::new("/nonexistent"), &mut fake, &mut |_| {}).is_err());
        assert!(!home.exists() && !data.exists() && !cache.exists() && !config.exists());
    }

    #[test]
    fn retirement_keeps_links_and_requires_new_unit() {
        let temp = Temp::new("retire");
        let dirs = Dirs::under(&APP, &temp.path().join("prefix"));
        let config = temp.path().join("config");
        fs::create_dir_all(config.join("systemd/user")).unwrap();
        let old = config.join("systemd/user").join(UNIT);
        let target = temp.path().join("target");
        fs::write(&target, "old").unwrap();
        symlink(&target, &old).unwrap();
        assert!(!retire_old_unit(&config, &dirs).unwrap());
        fs::create_dir_all(dirs.data.join("systemd/user")).unwrap();
        fs::write(dirs.data.join("systemd/user").join(UNIT), "new").unwrap();
        assert!(!retire_old_unit(&config, &dirs).unwrap());
        assert!(fs::symlink_metadata(old).unwrap().file_type().is_symlink());
    }

    #[test]
    fn app_and_cgroup_description() {
        assert_eq!(APP.check(), Ok(()));
        assert!(cgroup_names("0::/user.slice/user-1000.slice/user@1000.service/session.slice/sky-panel.service", UNIT));
        assert!(!cgroup_names("0::/user.slice/app.slice/app-kitty-123.scope", UNIT));
        assert!(cgroup_names("0::/sky-panel.service/child", UNIT));
    }

    #[test]
    fn command_line_forms() {
        let words = |args: &[&str]| args.iter().map(|word| (*word).into()).collect::<Vec<String>>();
        assert_eq!(main(&[]), None);
        assert_eq!(main(&words(&["set", "get"])), None);
        assert_eq!(main(&words(&["update", "--check", "--back"])), Some(2));
        assert_eq!(main(&words(&["install"])), Some(2));
        assert_eq!(main(&words(&["platform", "x"])), Some(2));
    }
}
