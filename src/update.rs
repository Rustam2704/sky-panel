//! Install, update, and go back through the shared update library.
//!
//! A build that was switched to is on trial until it has worked for [`TRIAL_TIME`]. That is written down before the switch
//! (`<root>/trial`, [`Mark`]), so it holds whatever becomes of the update that made it: `go_to` waits only for the start of the build,
//! and it may be killed before that. The build itself counts its starts there when the service makes them ([`begin`]), and a stop in good
//! order takes its own start off the count. [`BAD_STARTS`] starts with no such word are the sign of a build that does not work: the start
//! after them brings the previous build back. One is not: a session left right after the login and a second `restart` on the heels of the
//! first stop a good build before it is up, and from inside that looks like the unit's start timeout.
//!
//! Whether a build is known to work is a fact about the build and not about the switch that led to it, and the mark is its one keeper:
//! a build the person leaves during its trial keeps it, as one that was left ([`Mark::left`]), and going back to it is a trial again. Any
//! run of the build that has the panel's name for the trial time proves it, the service's or one by hand; its starts are counted, and it
//! is taken back, only where somebody starts it again by itself: in the service. Starts of the service that came to nothing are its word
//! about the build where it has to work, and a run by hand does not take that word back: only a run of the service ends such a trial.
use rustam_build::Build;
use rustam_update::app::App;
use rustam_update::command::{self, Back, Newer, NotHere};
use rustam_update::feed::{self, Check};
use rustam_update::fetch::{self, Stage};
use rustam_update::layout::{self, Dirs, Lock, Origin, Package, Step};
use rustam_update::net::Net;
use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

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

/// What the user manager says of a unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitState {
    Running,
    /// On its way up: a start that is not READY yet, or the pause before an automatic restart.
    Starting,
    Stopped,
    Failed,
}

impl UnitState {
    /// systemd's `ActiveState`. The pause before an automatic restart is `activating` (sub-state `auto-restart`), see
    /// `state_translation_table` in systemd's `service.c`. A unit that is `deactivating` was stopped by somebody, or it ended by itself
    /// and will be started again by itself: neither is a start to repeat.
    fn parse(active_state: &str) -> Option<UnitState> {
        match active_state {
            "active" | "reloading" | "refreshing" => Some(UnitState::Running),
            "activating" => Some(UnitState::Starting),
            "inactive" | "deactivating" | "maintenance" => Some(UnitState::Stopped),
            "failed" => Some(UnitState::Failed),
            _ => None,
        }
    }
}

pub trait Manager {
    fn daemon_reload(&mut self) -> Result<(), String>;
    fn state(&mut self, unit: &str) -> Result<UnitState, String>;
    fn restart(&mut self, unit: &str) -> Result<(), String>;
    fn enable(&mut self, unit: &str) -> Result<(), String>;
    fn inside(&self, unit: &str) -> bool;
}

pub struct Systemctl;

fn systemctl(args: &[&str]) -> Result<String, String> {
    let output = Command::new("systemctl").arg("--user").args(args)
        .stdin(Stdio::null()).output()
        .map_err(|error| format!("systemctl --user {}: {error}", args.join(" ")))?;
    if output.status.success() { return Ok(String::from_utf8_lossy(&output.stdout).into_owned()); }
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
    fn daemon_reload(&mut self) -> Result<(), String> { systemctl(&["daemon-reload"]).map(|_| ()) }
    fn state(&mut self, unit: &str) -> Result<UnitState, String> {
        let told = systemctl(&["show", "--property=ActiveState", "--value", unit])?;
        UnitState::parse(told.trim()).ok_or_else(|| format!("systemctl --user show {unit}: unknown state {:?}", told.trim()))
    }
    fn restart(&mut self, unit: &str) -> Result<(), String> { systemctl(&["restart", unit]).map(|_| ()) }
    fn enable(&mut self, unit: &str) -> Result<(), String> { systemctl(&["reenable", unit]).map(|_| ()) }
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
    UnitFailed,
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
            Self::UnitFailed => format!("{UNIT} has failed: nothing restarted; to start it: systemctl --user restart {UNIT}"),
            Self::Restarting => format!("restarting {UNIT}"),
            Self::Restarted { label } => format!("running sky-panel {label}"),
            Self::CameBack { label, why } => format!("the build did not come up; the panel is back on {label}: {why}"),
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

/// `<root>/enabling`, an empty file: the service has been given its unit file, or is about to be, and the manager has not enabled it
/// yet. It is written before the first of these steps and removed after the last, so a step that was refused or cut short anywhere in
/// between (a kill, a `reenable` that disabled the unit and could not enable it again) is made again by the next install or update. The
/// unit file itself does not tell: it is the build's own already when it is copied.
const ENABLING: &str = "enabling";

fn enabling_unfinished(dirs: &Dirs) -> bool { dirs.root().join(ENABLING).exists() }

fn enabling_begins(dirs: &Dirs) -> Result<(), String> {
    crate::atomic::replace_with_mode(&dirs.root().join(ENABLING), b"", 0o644).map_err(|error| error.to_string())
}

/// One that stays although all is done costs the next install or update one more `reenable`.
fn enabling_done(dirs: &Dirs) {
    if let Err(error) = fs::remove_file(dirs.root().join(ENABLING)) && error.kind() != io::ErrorKind::NotFound {
        crate::log::error("update-enabling", &[("error", &error.to_string())]);
    }
}

/// The manager reads the unit files as they are now and enables the service.
fn enable(dirs: &Dirs, manager: &mut dyn Manager, tell: &mut dyn FnMut(Event)) -> Result<(), String> {
    manager.daemon_reload()?;
    tell(Event::Reloaded);
    manager.enable(UNIT)?;
    tell(Event::Enabled);
    enabling_done(dirs);
    Ok(())
}

fn not_enabled(why: &str) -> Event {
    Event::Note(format!("{UNIT} is not enabled yet, the next install or update tries it again: {why}"))
}

/// What an earlier install or update left undone is done for the build that is current now, also when there turns out to be no newer build
/// or none to go back to. A refusal is told and stays to be done; it is no reason to give up what is asked for. While somebody else holds
/// the layout, that one is at work on it.
fn finish_enabling(dirs: &Dirs, config_home: &Path, manager: &mut dyn Manager, tell: &mut dyn FnMut(Event)) {
    if enabling_unfinished(dirs)
        && let Ok(Some(lock)) = Lock::try_take(dirs)
        && let Some(id) = layout::current(dirs)
        && let Err(why) = make_installed(dirs, Some(config_home), &lock, &id, manager, tell)
    {
        tell(not_enabled(&why));
    }
}

/// The unit's files as they were before a build was made current. An install that could not load and enable the new ones puts them back,
/// so that what was enabled before still finds the file it names.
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

    /// Whether `unit` is another file than the installed one, or the old place still holds one: the service has to be enabled with it then.
    fn differ_from(&self, unit: &Path) -> bool {
        let unit = fs::read(unit).ok();
        self.0.len() > 1 || self.0.iter().any(|(_, was)| *was != unit)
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

/// `due`: this build brings another unit file ([`UnitFiles::differ_from`]). Without that a service that is enabled, or was disabled by the
/// person, stays so, and only what an earlier install left undone is made up for: a refusal of it is told and does not stop this one.
fn enable_unit(
    dirs: &Dirs, config_home: &Path, due: bool,
    manager: &mut dyn Manager, tell: &mut dyn FnMut(Event),
) -> Result<(), String> {
    let old = config_home.join("systemd/user").join(UNIT);
    let removed = retire_old_unit(config_home, dirs).map_err(|error| error.to_string())?;
    if removed { tell(Event::OldUnitRemoved(old)); }
    if due { return enable(dirs, manager, tell); }
    if enabling_unfinished(dirs) && let Err(why) = enable(dirs, manager, tell) { tell(not_enabled(&why)); }
    Ok(())
}

/// Makes `id` the current build and its unit the loaded and enabled one. When that fails the unit's files are what they were, and the
/// next install or update enables the service ([`ENABLING`]); the links are the caller's to take back.
fn make_installed(
    dirs: &Dirs, config_home: Option<&Path>, lock: &Lock, id: &str,
    manager: &mut dyn Manager, tell: &mut dyn FnMut(Event),
) -> Result<(), String> {
    let before = UnitFiles::read(dirs, config_home).map_err(|error| error.to_string())?;
    let due = config_home.is_some() && before.differ_from(&dirs.version(id).join(UNIT_FILE));
    let begins = due && !enabling_unfinished(dirs);
    if begins { enabling_begins(dirs)?; }
    let mut install = || {
        let current = command::make_current(dirs, lock, id).map_err(|error| error.to_string())?;
        tell(Event::Current { label: label(dirs, id), changed: current.changed });
        for step in &current.steps {
            tell(Event::File { path: step.path.clone(), changed: step.changed });
        }
        config_home.map_or(Ok(()), |home| enable_unit(dirs, home, due, manager, tell))
    };
    let Err(why) = install() else { return Ok(()) };
    match before.put_back() {
        Ok(false) => {
            // it did not come to the unit: the service is what it was
            if begins { enabling_done(dirs); }
            Err(why)
        }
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
    let was = layout::current(dirs);
    let installed = make_installed(dirs, config_home, &lock, &placed.id, manager, tell);
    if layout::current(dirs) != was { leave_trial(dirs); }
    installed?;
    if config_home.is_some() && matches!(manager.state(UNIT), Ok(UnitState::Running | UnitState::Starting)) {
        tell(Event::Note("the running panel is the old one until: systemctl --user restart sky-panel.service".into()));
    }
    Ok(())
}

// ---- the trial of a build ----

/// `<root>/trial`, beside the links it speaks of; the update library neither reads nor removes it.
const TRIAL: &str = "trial";

/// What in `<root>` says which build is installed and what is known of it: whoever shows that follows these names there.
pub(crate) const LAYOUT_FILES: &[&str] = &["current", "previous", "failed", TRIAL];

/// How long a started build has to work to count as good. This is the length of the trial itself, one deadline that the build on trial
/// sets for itself when its loop begins ([`Trial::passed`]); nobody watches anybody else's state by it.
pub const TRIAL_TIME: Duration = Duration::from_secs(60);

/// After how many starts that came to nothing the build on trial is taken back.
const BAD_STARTS: u32 = 2;

/// A build that was switched to and is not known to work yet. While it is the current one it is on trial. When it is not, either a switch
/// is under way or was cut short, or the build was left ([`Mark::left`]).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Mark {
    id: String,
    /// the build to go back to
    back: String,
    /// Its starts, without those that were stopped in good order.
    starts: u32,
    /// Another build was made current before this one had proved itself, and nothing is left to do about that. This one is the previous
    /// build now: whoever goes back to it puts it on trial again.
    #[serde(default)]
    left: bool,
    /// The build whose mark this one took the place of, as a left one. The switch to this build makes yet another one the previous build;
    /// until then, and when it is never made, that one is still there to go back to and still unproven.
    #[serde(default)]
    over: Option<String>,
}

impl Mark {
    fn new(id: &str, back: String) -> Mark { Mark { id: id.to_owned(), back, starts: 0, left: false, over: None } }

    /// Whether the mark says of `id` that it has not proved itself.
    fn speaks_of(&self, id: &str) -> bool { self.id == id || self.over.as_deref() == Some(id) }
}

fn mark(dirs: &Dirs) -> Option<Mark> {
    serde_json::from_slice(&fs::read(dirs.root().join(TRIAL)).ok()?).ok()
}

/// The one way the mark is written: `change` gets it as it is now (`None`: there is none, or it does not read) and says what it becomes.
/// The lock is the folder's own, held for this step only: an update holds the layout lock through the whole restart, and the build it
/// has started writes here meanwhile.
fn change_mark(dirs: &Dirs, change: impl FnOnce(Option<Mark>) -> Option<Mark>) -> io::Result<()> {
    let root = dirs.root();
    let folder = fs::File::open(&root)?;
    folder.lock()?;
    let path = root.join(TRIAL);
    let was = mark(dirs);
    let done = match change(was.clone()) {
        Some(mark) if was.as_ref() == Some(&mark) => Ok(()),
        Some(mark) => serde_json::to_vec(&mark).map_err(io::Error::other).and_then(|bytes| crate::atomic::replace_with_mode(&path, &bytes, 0o644)),
        None => match fs::remove_file(&path) {
            // a mark that came back after a power cut would take a good build back
            Ok(()) => folder.sync_all(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        },
    };
    // said, not left to the closing of the file: a program started on another thread holds a copy of it for a moment
    let _ = folder.unlock();
    done
}

/// The build that is current and on trial. There is one trial at a time: until it is over no update goes past this build
/// ([`Way::Forward`]), so neither its mark nor the build it is tried against is lost to another one that comes to nothing.
pub(crate) fn on_trial(dirs: &Dirs) -> Option<String> {
    let id = mark(dirs)?.id;
    (layout::current(dirs).as_ref() == Some(&id)).then_some(id)
}

fn still_on_trial(dirs: &Dirs, id: &str) -> String {
    let starts = mark(dirs).filter(|mark| mark.id == id).map_or(0, |mark| mark.starts);
    // a run by hand does not end such a trial, and the person has to know whose run does
    let whose = if starts > 0 { format!(" in {UNIT}, where {starts} of its starts came to nothing so far") } else { String::new() };
    format!(
        "sky-panel {} is still on trial: the next update waits until the panel has worked on it for {} seconds{whose}; to leave this build now: sky-panel update --back",
        label(dirs, id), TRIAL_TIME.as_secs(),
    )
}

/// The mark of `id` is gone; one of another build stays.
fn end_trial(dirs: &Dirs, id: &str) {
    if let Err(error) = change_mark(dirs, |mark| mark.filter(|mark| mark.id != id)) {
        crate::log::error("update-trial-mark", &[("build", id), ("error", &error.to_string())]);
    }
}

/// The previous build, when it has not proved itself by `mark`.
fn left_unproven(dirs: &Dirs, mark: Option<&Mark>) -> Option<String> {
    let mark = mark?;
    layout::previous(dirs).filter(|id| mark.speaks_of(id))
}

/// The build that is current now is not on trial. The one there is to go back to stays known as unproven, if it is; what the mark says of
/// any other build has no meaning any more, no way leads to it.
fn leave_trial(dirs: &Dirs) {
    let left = |mark: Option<Mark>| {
        left_unproven(dirs, mark.as_ref()).zip(layout::current(dirs)).map(|(id, current)| Mark { left: true, ..Mark::new(&id, current) })
    };
    if let Err(error) = change_mark(dirs, left) {
        // it says of a build that is not the current one what is still true: that it has not proved itself
        crate::log::error("update-trial-mark", &[("state", "left"), ("error", &error.to_string())]);
    }
}

/// The count of the starts of `id` goes from `from` to `to`; a count that is another one by now stays.
fn count_starts(dirs: &Dirs, id: &str, from: u32, to: u32) {
    let change = |mark: Option<Mark>| mark.map(|mark| if mark.id == id && mark.starts == from { Mark { starts: to, ..mark } } else { mark });
    if let Err(error) = change_mark(dirs, change) {
        crate::log::error("update-trial-mark", &[("build", id), ("error", &error.to_string())]);
    }
}

/// This run of the panel is the trial of its build.
#[derive(Debug)]
pub struct Trial {
    dirs: Dirs,
    id: String,
    /// the count of starts with this one in it and without it; one number when this start is not counted
    start: u32,
    before: u32,
    /// the service made this start
    service: bool,
}

impl crate::wayland::app::Proving for Trial {
    fn time(&self) -> Duration { TRIAL_TIME }

    fn passed(&self) {
        let goes_on = Cell::new(false);
        let proved = |mark: Option<Mark>| {
            mark.filter(|mark| {
                goes_on.set(mark.id == self.id && !self.service && mark.starts > 0);
                mark.id != self.id || goes_on.get()
            })
        };
        if let Err(error) = change_mark(&self.dirs, proved) {
            crate::log::error("update-trial-mark", &[("build", &self.id), ("error", &error.to_string())]);
        }
        let state = if goes_on.get() { "passed by hand, the trial goes on: starts of the service came to nothing" } else { "passed" };
        crate::log::info("update-trial", &[("build", &self.id), ("state", state)]);
    }

    fn stopped(&self) { count_starts(&self.dirs, &self.id, self.start, self.before); }
}

/// What a start of the panel is for its build.
#[derive(Debug)]
pub enum Start {
    Plain,
    OnTrial(Trial),
    /// The build had its starts and did not prove itself. The previous one is current again: this process ends with a failure, and the
    /// service manager starts that one.
    TakenBack,
}

/// The first thing a start of the panel does. Only the starts by the service are counted and lead back: it starts a build that ended
/// again by itself. A panel started by hand is watched by the person, but it can prove its build like any other.
pub fn begin(dirs: &Dirs, exe: &Path, manager: &mut dyn Manager) -> Start {
    let Some(mut mark) = mark(dirs) else { return Start::Plain };
    let own = matches!(layout::origin(dirs, exe), Origin::Managed { id, .. } if id == mark.id);
    let service = manager.inside(UNIT);
    if !own {
        // Somebody has made another build current since. While the layout is locked an update is at work, and the mark is of the build
        // it is about to switch to, or leaves.
        if service && !mark.left && let Ok(Some(lock)) = Lock::try_take(dirs) {
            // The build to go back to runs, and the mark says nothing of its being left: the switch or the way back was cut short (the
            // power, a kill) somewhere between its steps. What was left undone is done here. The files do not tell whether the manager
            // has read them since, so it is asked to in any case; when it refuses, the next start does this again.
            if layout::current(dirs).as_ref() == Some(&mark.back) {
                // a build that is taken back is not one to go back to: the one that is was left by the person
                let taken_back = layout::previous(dirs).as_ref() != Some(&mark.id);
                let failed = (taken_back && mark.starts > 0).then_some(mark.id.as_str());
                if let Err(why) = files_follow_links(dirs, &lock, failed).and_then(|_changed| manager.daemon_reload()) {
                    crate::log::error("update-taken-back", &[("build", &mark.id), ("error", &why)]);
                    return Start::Plain;
                }
            }
            leave_trial(dirs);
        }
        return Start::Plain;
    }
    if service && mark.left {
        // an older build, which knows no trials, went back to this one
        let anew = Mark { left: false, ..mark.clone() };
        if let Err(error) = change_mark(dirs, |now| if now.as_ref() == Some(&mark) { Some(anew.clone()) } else { now }) {
            crate::log::error("update-trial-mark", &[("build", &mark.id), ("error", &error.to_string())]);
        }
        mark = anew;
    }
    let trial = |start: u32, before: u32| Start::OnTrial(Trial { dirs: dirs.clone(), id: mark.id.clone(), start, before, service });
    if !service { return trial(mark.starts, mark.starts); }
    if mark.starts < BAD_STARTS {
        let start = mark.starts + 1;
        count_starts(dirs, &mark.id, mark.starts, start);
        crate::log::info("update-trial", &[("build", &mark.id), ("state", "started"), ("start", &start.to_string()), ("back", &mark.back)]);
        return trial(start, mark.starts);
    }
    let taken = match Lock::try_take(dirs) {
        // the update that made the switch still waits for this build, and takes it back itself; to wait for it here would hold up both
        Ok(None) => return trial(mark.starts, mark.starts),
        Ok(Some(lock)) => take_back(dirs, &lock, &mark, manager),
        Err(error) => Err(error.to_string()),
    };
    match taken {
        Ok(()) => {
            crate::log::error("update-taken-back", &[("build", &mark.id), ("back", &mark.back), ("why", &format!("it was started {} times and did not work for its trial time", mark.starts))]);
            Start::TakenBack
        }
        Err(why) => {
            // tried once: this build goes on, there is no other
            crate::log::error("update-not-taken-back", &[("build", &mark.id), ("back", &mark.back), ("error", &why)]);
            end_trial(dirs, &mark.id);
            Start::Plain
        }
    }
}

/// [`begin`] of this process.
pub fn panel_starts() -> Start {
    let mut manager = Systemctl;
    let found = Dirs::from_env(&APP, &|name| std::env::var_os(name)).and_then(|dirs| Ok((dirs, std::env::current_exe()?)));
    match found {
        Ok((dirs, exe)) => begin(&dirs, &exe, &mut manager),
        Err(error) => {
            crate::log::warn("update-trial-unknown", &[("error", &error.to_string())]);
            Start::Plain
        }
    }
}

fn take_back(dirs: &Dirs, lock: &Lock, mark: &Mark, manager: &mut dyn Manager) -> Result<(), String> {
    if layout::current(dirs).as_deref() == Some(mark.id.as_str()) && layout::previous(dirs).as_deref() != Some(mark.back.as_str()) {
        // The link to it is lost when a way back is killed between the two links it writes (the one to the build it leaves is the first);
        // the mark knows the build all the same.
        layout::switch(dirs, lock, &mark.back).map_err(|error| format!("build {} is not there to go back to: {error}", mark.back))?;
    } else {
        undo_switch(dirs, lock, &mark.id)?;
    }
    // The links name the previous build already: what is left undone here does not keep it from starting, and its start finds the mark
    // and does it.
    match follow_links(dirs, lock, Some(mark.id.as_str()), manager, &mut |_| {}) {
        Ok(()) => leave_trial(dirs),
        Err(why) => crate::log::error("update-taken-back", &[("build", &mark.id), ("error", &why)]),
    }
    Ok(())
}

/// The links go back to the build before `id`. Its mark goes last, when all the rest is done.
fn undo_switch(dirs: &Dirs, lock: &Lock, id: &str) -> Result<(), String> {
    layout::undo_switch(dirs, lock, id).map(|_undone| ()).map_err(|error| error.to_string())
}

/// After the links went back: `failed` is remembered as the build that did not work, and what is copied out of a build is the current
/// one's again. True: the unit file is another one than before.
fn files_follow_links(dirs: &Dirs, lock: &Lock, failed: Option<&str>) -> Result<bool, String> {
    if let Some(id) = failed { layout::mark_failed(dirs, lock, id).map_err(|error| error.to_string())?; }
    layout::make_true(dirs, lock).map(|steps| unit_changed(&steps)).map_err(|error| error.to_string())
}

/// [`files_follow_links`], and the manager reads the unit file that changed.
fn follow_links(dirs: &Dirs, lock: &Lock, failed: Option<&str>, manager: &mut dyn Manager, tell: &mut dyn FnMut(Event)) -> Result<(), String> {
    if files_follow_links(dirs, lock, failed)? {
        manager.daemon_reload()?;
        tell(Event::Reloaded);
    }
    Ok(())
}

/// Why a build is switched to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// It is new here and has to prove itself.
    Forward,
    /// The person wants the previous build back. One that has worked here before is not put on trial: the one build there would be to
    /// return to is the one the person has just left. One that was left before it had proved itself (it has a [`Mark`]) goes on trial like
    /// a new one.
    Back,
}

/// Makes `id` the installed build and the running panel; a build that does not come up is taken back. A way back that came to nothing
/// leaves the links and the trial of the build it led away from as they were.
pub fn go_to(
    way: Way, dirs: &Dirs, config_home: Option<&Path>, id: &str,
    manager: &mut dyn Manager, tell: &mut dyn FnMut(Event),
) -> Result<(), String> {
    let lock = Lock::take(dirs).map_err(|error| error.to_string())?;
    let was = layout::current(dirs);
    let new_label = label(dirs, id);
    let tried = on_trial(dirs);
    // the update that was cut short after its switch, made again: its trial goes on with the starts it has
    let goes_on = tried.as_deref() == Some(id);
    let to_prove = way == Way::Forward || mark(dirs).is_some_and(|mark| mark.speaks_of(id));
    if to_prove && !goes_on {
        if let Some(tried) = tried { return Err(still_on_trial(dirs, &tried)); }
        // Before anything is switched: from here on every start of the build is a trial, with this process or without it. With no build to
        // go back to there is nothing to try it against.
        let back = was.clone().filter(|was| was != id).or_else(|| layout::previous(dirs));
        let new = |mark: Option<Mark>| {
            let over = left_unproven(dirs, mark.as_ref()).filter(|left| left != id);
            back.map(|back| Mark { over, ..Mark::new(id, back) })
        };
        change_mark(dirs, new).map_err(|error| error.to_string())?;
    }
    // the way back of a way back: the build that is left is current again, and the one to go back to is still that
    let return_to = |was: &str| layout::switch(dirs, &lock, was).map(|_switched| ()).map_err(|error| error.to_string());
    let state = match make_installed(dirs, config_home, &lock, id, manager, tell).and_then(|()| manager.state(UNIT)) {
        Ok(state) => state,
        Err(why) => {
            // nothing was started: the build is as good as it was, only not installed
            let undone = if was.as_deref() == Some(id) {
                Ok(())
            } else {
                let links = match (way, &was) {
                    (Way::Back, Some(was)) => return_to(was),
                    _ => undo_switch(dirs, &lock, id),
                };
                links.and_then(|()| follow_links(dirs, &lock, None, manager, tell))
            };
            // the service had its place in the session under the build that is back, and a `reenable` that broke off half way took it
            if undone.is_ok() && enabling_unfinished(dirs) && let Err(still) = enable(dirs, manager, tell) {
                tell(not_enabled(&still));
            }
            return Err(match undone {
                Ok(()) => {
                    if to_prove && !goes_on { leave_trial(dirs); }
                    why
                }
                Err(second) => format!("{why}; the previous build could not be put back: {second}"),
            });
        }
    };
    match state {
        UnitState::Running | UnitState::Starting => {}
        UnitState::Stopped | UnitState::Failed => {
            if !to_prove { leave_trial(dirs); }
            tell(if state == UnitState::Failed { Event::UnitFailed } else { Event::NotRunning });
            layout::clear_failed(dirs, &lock).map_err(|error| error.to_string())?;
            return Ok(());
        }
    }
    tell(Event::Restarting);
    match manager.restart(UNIT) {
        Ok(()) => {
            // Not before: until the build is up the way back may come to nothing, and one that is cut short is finished by the build it
            // leads to, which finds the mark of the one that is left.
            if !to_prove { leave_trial(dirs); }
            layout::clear_failed(dirs, &lock).map_err(|error| error.to_string())?;
            tell(Event::Restarted { label: new_label });
            Ok(())
        }
        Err(why) => {
            // A build that has worked here before is no failed one for this, and the build that was left takes up its trial, if it was on
            // one, where it stood: nobody has touched its mark.
            let failed = match &was {
                Some(was) if !to_prove => return_to(was).map(|()| None),
                _ => undo_switch(dirs, &lock, id).map(|()| Some(id)),
            };
            let failed = failed.map_err(|second| format!("sky-panel {new_label} did not come up: {why}; the build before it could not be put back: {second}"))?;
            match follow_links(dirs, &lock, failed, manager, tell) {
                Ok(()) if to_prove => end_trial(dirs, id),
                Ok(()) => {}
                Err(why) => tell(Event::Note(why)),
            }
            match manager.restart(UNIT) {
                Ok(()) => {
                    let old_label = layout::current(dirs).map_or_else(|| "unknown".into(), |old| label(dirs, &old));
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
    if mode != Mode::Check { finish_enabling(&dirs, &config_home(env)?, manager, tell); }
    // Whatever the build on trial finds is a third build: `go_to` would refuse it, so nothing is downloaded. An older build that runs this
    // may be making the switch to the build on trial again; there `go_to` decides.
    if mode == Mode::Update
        && let Some(tried) = on_trial(&dirs)
        && matches!(&origin, layout::Origin::Managed { id, .. } if *id == tried)
    {
        return Err(still_on_trial(&dirs, &tried));
    }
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
                    go_to(Way::Forward, &dirs, Some(&config_home(env)?), &fetched.id, manager, tell)
                }
            }
        }
        Mode::Back => match command::back(&dirs, &cache) {
            Back::Busy => Err("another update is running".into()),
            Back::NoLock(why) => Err(why),
            Back::NoPrevious => Err("there is no previous build to go back to".into()),
            Back::Previous { id, one: _one } => go_to(Way::Back, &dirs, Some(&config_home(env)?), &id, manager, tell),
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

/// The beginnings of the notes that name a version as installed.
const UPDATED_TO: &str = "Updated to ";
const BACK_TO: &str = "Back to ";

/// Whether `note` of [`result_note`] is still so with `installed` (a build's label) installed: a note that names a version is not
/// once another one is there, every other note tells what happened and stays so.
pub(crate) fn note_holds(note: &str, installed: &str) -> bool {
    note.strip_prefix(UPDATED_TO).or_else(|| note.strip_prefix(BACK_TO))
        .is_none_or(|version| installed.split_whitespace().next() == Some(version))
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
        return format!("{}{version}", if mode == Mode::Back { BACK_TO } else { UPDATED_TO });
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
pub(crate) mod tests {
    use super::*;
    use crate::wayland::app::Proving;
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

    #[test]
    fn a_note_holds_while_the_version_it_names_is_installed() {
        let note = |mode, label: &str| result_note(mode, &[Event::Current { label: label.into(), changed: true }], &Ok(()));
        let updated = note(Mode::Update, "0.1.2 (abc123, 2026-12-02)");
        let back = note(Mode::Back, "0.1.1 (def456, 2026-12-01)");
        let current = result_note(Mode::Update, &[Event::UpToDate { label: "0.1.2".into() }], &Ok(()));
        let failed = result_note(Mode::Update, &[], &Err("network".into()));
        for (note, installed, holds) in [
            (&updated, "0.1.2 (abc123, 2026-12-02)", true),
            (&updated, "0.1.1 (def456, 2026-12-01)", false),
            (&updated, "0.1.20", false),
            (&back, "0.1.1", true),
            (&back, "0.1.2", false),
            (&current, "0.1.1", true),
            (&failed, "0.1.1", true),
        ] {
            assert_eq!(note_holds(note, installed), holds, "{note} with {installed}");
        }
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
        /// `None`: stopped
        state: Option<UnitState>,
        inside: bool,
        restarts: VecDeque<Result<(), String>>,
        /// the calls that are answered with an error
        refused: Vec<&'static str>,
        /// the same, each of them once
        refused_once: Vec<&'static str>,
        /// the program is killed in this call
        killed_in: Option<&'static str>,
    }
    impl Fake {
        fn running() -> Self { Self { state: Some(UnitState::Running), ..Self::default() } }
        /// The manager as the panel itself sees it.
        fn service() -> Self { Self { inside: true, ..Self::default() } }
        fn answer(&mut self, call: &'static str) -> Result<(), String> {
            self.calls.push(call.into());
            if self.killed_in == Some(call) { std::panic::resume_unwind(Box::new("killed")); }
            if let Some(at) = self.refused_once.iter().position(|once| *once == call) {
                self.refused_once.remove(at);
                return Err(format!("{call} refused"));
            }
            if self.refused.contains(&call) { Err(format!("{call} refused")) } else { Ok(()) }
        }
    }
    impl Manager for Fake {
        fn daemon_reload(&mut self) -> Result<(), String> { self.answer("daemon_reload") }
        fn state(&mut self, _unit: &str) -> Result<UnitState, String> {
            self.answer("state").map(|()| self.state.unwrap_or(UnitState::Stopped))
        }
        fn restart(&mut self, _unit: &str) -> Result<(), String> {
            let answer = self.answer("restart");
            self.restarts.pop_front().unwrap_or(answer)
        }
        fn enable(&mut self, _unit: &str) -> Result<(), String> { self.answer("enable") }
        fn inside(&self, _unit: &str) -> bool { self.inside }
    }

    pub(crate) fn sealed(parent: &Path, name: &str, version: &str) -> Package {
        let dir = parent.join(name);
        fs::create_dir_all(dir.join("share/systemd/user")).unwrap();
        fs::write(dir.join("sky-panel"), name).unwrap();
        fs::set_permissions(dir.join("sky-panel"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(dir.join(UNIT_FILE), format!("[Unit]\nDescription={name}\n")).unwrap();
        Package::seal(&APP, &dir, &Build {
            version: version.into(), release: true, commit: None, commit_time: None, dirty: false,
        }).unwrap()
    }

    /// The mark of a trial of `id`, as a switch from `back` leaves it.
    pub(crate) fn tried(dirs: &Dirs, id: &str, back: &str) {
        change_mark(dirs, |_| Some(Mark { starts: 1, ..Mark::new(id, back.into()) })).unwrap();
    }

    pub(crate) fn add(dirs: &Dirs, package: &Package) {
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
        let mut fake = Fake::running();
        install(&dirs, Some(&config), &package.dir, &mut fake, &mut |_| {}).unwrap();
        assert!(!old.exists());
        assert_eq!(fake.calls, ["daemon_reload", "enable", "state"]);
        fake.calls.clear();
        install(&dirs, Some(&config), &package.dir, &mut fake, &mut |_| {}).unwrap();
        assert_eq!(fake.calls, ["state"]);
    }

    #[test]
    fn go_to_restarts_new_build() {
        let temp = Temp::new("restart-ok");
        let dirs = Dirs::under(&APP, &temp.path().join("prefix"));
        let old = sealed(temp.path(), "old", "1.0");
        let new = sealed(temp.path(), "new", "2.0");
        install(&dirs, None, &old.dir, &mut Fake::default(), &mut |_| {}).unwrap();
        add(&dirs, &new);
        let mut fake = Fake::running();
        go_to(Way::Forward, &dirs, Some(&temp.path().join("config")), &new.id, &mut fake, &mut |_| {}).unwrap();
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
        let mut fake = Fake { restarts: VecDeque::from([Err("not READY".into()), Ok(())]), ..Fake::running() };
        let mut events = Vec::new();
        let result = go_to(Way::Forward, &dirs, Some(&temp.path().join("config")), &new.id, &mut fake, &mut |event| events.push(event));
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
        go_to(Way::Forward, &dirs, Some(&temp.path().join("config")), &new.id, &mut fake, &mut |_| {}).unwrap();
        assert_eq!(layout::current(&dirs).as_deref(), Some(new.id.as_str()));
        assert!(!fake.calls.contains(&"restart".into()));
    }

    /// Two builds, `old` installed, and the service's config folder.
    struct Two { temp: Temp, dirs: Dirs, config: PathBuf, old: String, new: String }
    impl Two {
        fn new(name: &str) -> Self {
            let temp = Temp::new(name);
            let dirs = Dirs::under(&APP, &temp.path().join("prefix"));
            let config = temp.path().join("config");
            let old = sealed(temp.path(), "old", "1.0");
            let new = sealed(temp.path(), "new", "2.0");
            install(&dirs, Some(&config), &old.dir, &mut Fake::default(), &mut |_| {}).unwrap();
            add(&dirs, &new);
            Self { dirs, config, old: old.id, new: new.id, temp }
        }
        /// A third build, with the unit file of `old`.
        fn same_unit(&self) -> String {
            let dir = self.temp.path().join("same");
            let _sealed = sealed(self.temp.path(), "same", "3.0");
            fs::copy(self.dirs.version(&self.old).join(UNIT_FILE), dir.join(UNIT_FILE)).unwrap();
            let package = Package::seal(&APP, &dir, &Build { version: "3.0".into(), release: true, commit: None, commit_time: None, dirty: false }).unwrap();
            add(&self.dirs, &package);
            package.id
        }
        fn go(&self, id: &str, fake: &mut Fake) -> Result<(), String> { go_to(Way::Forward, &self.dirs, Some(&self.config), id, fake, &mut |_| {}) }
        /// `update --back`
        fn back(&self, fake: &mut Fake) -> Result<(), String> {
            go_to(Way::Back, &self.dirs, Some(&self.config), &layout::previous(&self.dirs).unwrap(), fake, &mut |_| {})
        }
        /// The service starts the panel of build `id`.
        fn start(&self, id: &str) -> Start { begin(&self.dirs, &self.dirs.version(id).join("sky-panel"), &mut Fake::service()) }
        fn current(&self) -> String { layout::current(&self.dirs).unwrap() }
        fn unit(&self) -> String { fs::read_to_string(self.dirs.data.join("systemd/user").join(UNIT)).unwrap() }
        fn marked(&self, id: &str, back: &str, starts: u32) {
            assert_eq!(mark(&self.dirs), Some(Mark { starts, ..Mark::new(id, back.into()) }));
        }
        /// `new` was left for `old` before it had proved itself.
        fn left(&self) {
            let mark = mark(&self.dirs).unwrap();
            assert_eq!((mark.id, mark.back, mark.left), (self.new.clone(), self.old.clone(), true));
        }
        /// A panel of build `id` that no service started.
        fn by_hand(&self, id: &str) -> Start { begin(&self.dirs, &self.dirs.version(id).join("sky-panel"), &mut Fake::default()) }
        /// `new` had all the starts it has and proved itself in none.
        fn failed_starts(&self) {
            for nth in 1..=BAD_STARTS {
                drop(on_trial(self.start(&self.new)));
                self.marked(&self.new, &self.old, nth);
            }
        }
        fn unmarked(&self) { assert!(!self.dirs.root().join(TRIAL).exists()); }
    }

    fn on_trial(start: Start) -> Trial {
        match start {
            Start::OnTrial(trial) => trial,
            other => panic!("expected a trial, got {other:?}"),
        }
    }

    #[test]
    fn unit_states_are_read_from_systemd_words() {
        let states = [("active", UnitState::Running), ("reloading", UnitState::Running), ("activating", UnitState::Starting),
            ("inactive", UnitState::Stopped), ("deactivating", UnitState::Stopped), ("failed", UnitState::Failed)];
        for (word, state) in states { assert_eq!(UnitState::parse(word), Some(state), "{word}"); }
        assert_eq!(UnitState::parse(""), None);
    }

    #[test]
    fn a_panel_on_its_way_up_is_restarted_like_a_running_one() {
        for (state, restarted) in [(UnitState::Running, true), (UnitState::Starting, true), (UnitState::Stopped, false), (UnitState::Failed, false)] {
            let two = Two::new("states");
            let mut fake = Fake { state: Some(state), ..Fake::default() };
            two.go(&two.new, &mut fake).unwrap();
            assert_eq!(fake.calls.contains(&"restart".into()), restarted, "{state:?}");
            assert_eq!(two.current(), two.new);
            two.marked(&two.new, &two.old, 0);
        }
    }

    #[test]
    fn a_build_that_dies_after_ready_is_taken_back_after_its_second_start() {
        let two = Two::new("trial-dies");
        two.go(&two.new, &mut Fake::running()).unwrap();
        assert_eq!(two.unit(), "[Unit]\nDescription=new\n");
        two.failed_starts();
        let mut fake = Fake::service();
        let exe = two.dirs.version(&two.new).join("sky-panel");
        assert!(matches!(begin(&two.dirs, &exe, &mut fake), Start::TakenBack));
        assert_eq!(two.current(), two.old);
        assert_eq!(layout::failed(&two.dirs).map(|failed| failed.id), Some(two.new.clone()));
        assert_eq!(two.unit(), "[Unit]\nDescription=old\n");
        assert_eq!(fake.calls, ["daemon_reload"], "the old unit is loaded again");
        two.unmarked();
        assert!(matches!(two.start(&two.old), Start::Plain), "the previous build has nothing to prove");
    }

    // the update was killed after the switch, or the panel was not running: nobody waits for the new build's start
    #[test]
    fn a_build_started_without_its_update_is_on_trial_too() {
        let two = Two::new("trial-alone");
        two.go(&two.new, &mut Fake::default()).unwrap();
        two.failed_starts();
        assert!(matches!(two.start(&two.new), Start::TakenBack));
        assert_eq!(two.current(), two.old);
    }

    #[test]
    fn a_build_that_worked_for_its_trial_time_stays() {
        let two = Two::new("trial-passed");
        two.go(&two.new, &mut Fake::running()).unwrap();
        on_trial(two.start(&two.new)).passed();
        two.unmarked();
        assert!(matches!(two.start(&two.new), Start::Plain));
        assert_eq!(two.current(), two.new);
    }

    #[test]
    fn a_stop_in_good_order_during_the_trial_is_no_failed_start() {
        let two = Two::new("trial-stopped");
        two.go(&two.new, &mut Fake::running()).unwrap();
        for _ in 0..=BAD_STARTS {
            on_trial(two.start(&two.new)).stopped();
            two.marked(&two.new, &two.old, 0);
        }
        // it speaks of its own start alone, and once
        drop(on_trial(two.start(&two.new)));
        let second = on_trial(two.start(&two.new));
        two.marked(&two.new, &two.old, 2);
        second.stopped();
        second.stopped();
        two.marked(&two.new, &two.old, 1);
        assert_eq!(two.current(), two.new);
    }

    // the session is left right after the login, or `restart` is asked for twice: the panel is told to stop before it is up
    #[test]
    fn one_start_that_was_cut_short_does_not_take_a_good_build_back() {
        let two = Two::new("trial-cut-start");
        two.go(&two.new, &mut Fake::default()).unwrap();
        drop(on_trial(two.start(&two.new)));
        on_trial(two.start(&two.new)).passed();
        two.unmarked();
        assert!(matches!(two.start(&two.new), Start::Plain));
        assert_eq!(two.current(), two.new);
        assert!(layout::failed(&two.dirs).is_none());
    }

    // what a build says at its end is about itself, not about the build whose mark lies there by then
    #[test]
    fn a_build_on_trial_does_not_touch_the_mark_of_the_next_one() {
        let two = Two::new("trial-next");
        two.go(&two.new, &mut Fake::running()).unwrap();
        let first = on_trial(two.start(&two.new));
        end_trial(&two.dirs, &two.new);
        two.go(&two.old, &mut Fake::running()).unwrap();
        first.stopped();
        first.passed();
        two.marked(&two.old, &two.new, 0);
    }

    #[test]
    fn a_mark_of_another_build_is_removed_and_nothing_is_switched() {
        let two = Two::new("trial-foreign");
        tried(&two.dirs, &two.new, &two.old);
        {
            let _update = Lock::take(&two.dirs).unwrap();
            assert!(matches!(two.start(&two.old), Start::Plain));
            two.marked(&two.new, &two.old, 1);
        }
        assert!(matches!(two.start(&two.old), Start::Plain));
        two.unmarked();
        assert_eq!(two.current(), two.old);
    }

    // the power went after the links had gone back and before the rest followed them
    #[test]
    fn a_way_back_that_was_cut_short_is_finished_by_the_build_it_led_to() {
        let two = Two::new("trial-cut-short");
        two.go(&two.new, &mut Fake::running()).unwrap();
        drop(on_trial(two.start(&two.new)));
        assert!(layout::undo_switch(&two.dirs, &Lock::take(&two.dirs).unwrap(), &two.new).unwrap());
        assert_eq!(two.unit(), "[Unit]\nDescription=new\n");
        let mut fake = Fake::service();
        let exe = two.dirs.version(&two.old).join("sky-panel");
        assert!(matches!(begin(&two.dirs, &exe, &mut fake), Start::Plain));
        assert_eq!(two.unit(), "[Unit]\nDescription=old\n");
        assert_eq!(fake.calls, ["daemon_reload"]);
        assert_eq!(layout::failed(&two.dirs).map(|failed| failed.id), Some(two.new.clone()));
        two.unmarked();
    }

    // the manager did not answer on the way back: the unit file is the old build's already, and nobody has read it
    #[test]
    fn a_unit_nobody_read_on_the_way_back_is_read_at_the_next_start() {
        let two = Two::new("trial-not-reloaded");
        two.go(&two.new, &mut Fake::running()).unwrap();
        two.failed_starts();
        let exe = |id: &str| two.dirs.version(id).join("sky-panel");
        let mut silent = Fake { refused: vec!["daemon_reload"], ..Fake::service() };
        assert!(matches!(begin(&two.dirs, &exe(&two.new), &mut silent), Start::TakenBack));
        assert_eq!((two.current(), two.unit()), (two.old.clone(), "[Unit]\nDescription=old\n".to_string()));
        assert!(matches!(begin(&two.dirs, &exe(&two.old), &mut silent), Start::Plain));
        two.marked(&two.new, &two.old, BAD_STARTS);
        let mut fake = Fake::service();
        assert!(matches!(begin(&two.dirs, &exe(&two.old), &mut fake), Start::Plain));
        assert_eq!(fake.calls, ["daemon_reload"]);
        two.unmarked();
    }

    // what an update left behind is no judgement on a build that is installed by hand afterwards
    #[test]
    fn an_install_drops_the_mark_of_an_earlier_switch() {
        let two = Two::new("trial-installed-over");
        tried(&two.dirs, &two.new, &two.old);
        install(&two.dirs, Some(&two.config), &two.temp.path().join("new"), &mut Fake::default(), &mut |_| {}).unwrap();
        assert_eq!(two.current(), two.new);
        two.unmarked();
        assert!(matches!(two.start(&two.new), Start::Plain));
        assert_eq!(two.current(), two.new);
    }

    // the panel has not started on it yet, or not worked for its minute: the way back from it is all that is known to be good
    #[test]
    fn no_update_goes_past_a_build_on_trial() {
        for starts in 0..=1 {
            let two = Two::new("trial-not-passed");
            two.go(&two.new, &mut Fake::default()).unwrap();
            for _ in 0..starts { drop(on_trial(two.start(&two.new))); }
            let next = sealed(two.temp.path(), "next", "3.0");
            add(&two.dirs, &next);
            // one that would be refused by the manager too: nothing of the trial is lost to it
            let mut fake = Fake { refused: vec!["enable"], ..Fake::running() };
            let why = two.go(&next.id, &mut fake).unwrap_err();
            assert!(why.contains("2.0") && why.contains("still on trial") && why.contains("--back"), "{why}");
            assert!(fake.calls.is_empty());
            assert_eq!((two.current(), layout::previous(&two.dirs)), (two.new.clone(), Some(two.old.clone())));
            two.marked(&two.new, &two.old, starts);
            // asked of the build on trial itself, it is refused before anything is asked of the net
            let prefix = two.temp.path().join("prefix");
            let env = |key: &str| match key {
                "HOME" => Some(prefix.as_os_str().to_os_string()),
                "XDG_DATA_HOME" => Some(prefix.join("share").into_os_string()),
                "XDG_BIN_HOME" => Some(prefix.join("bin").into_os_string()),
                "XDG_CACHE_HOME" => Some(prefix.join("cache").into_os_string()),
                _ => None,
            };
            let mut told = Vec::new();
            let exe = two.dirs.version(&two.new).join("sky-panel");
            assert_eq!(update(Mode::Update, &env, &exe, &mut fake, &mut |event| told.push(event)), Err(why));
            assert!(told.is_empty() && fake.calls.is_empty());

            on_trial(two.start(&two.new)).passed();
            two.go(&next.id, &mut Fake::running()).unwrap();
            two.marked(&next.id, &two.new, 0);
        }
    }

    // the update was killed before its restart and is made again
    #[test]
    fn the_same_update_made_again_goes_on_with_its_trial() {
        let two = Two::new("trial-again");
        two.go(&two.new, &mut Fake::default()).unwrap();
        drop(on_trial(two.start(&two.new)));
        assert!(two.go(&two.new, &mut Fake { refused: vec!["state"], ..Fake::default() }).is_err());
        two.marked(&two.new, &two.old, 1);
        let mut fake = Fake::running();
        two.go(&two.new, &mut fake).unwrap();
        assert!(fake.calls.contains(&"restart".into()));
        two.marked(&two.new, &two.old, 1);
    }

    // the update was killed between the mark and the switch: that build is not the one that runs, and nothing waits for it
    #[test]
    fn a_mark_of_a_build_that_is_not_current_holds_no_update_up() {
        let two = Two::new("trial-elsewhere");
        change_mark(&two.dirs, |_| Some(Mark::new("gone", two.old.clone()))).unwrap();
        two.go(&two.new, &mut Fake::running()).unwrap();
        two.marked(&two.new, &two.old, 0);
    }

    // the person leaves a build that is bad now and then: what comes back has worked here, and nothing leads away from it again
    #[test]
    fn a_build_the_person_went_back_to_is_not_on_trial() {
        for state in [Some(UnitState::Running), None] {
            for proven in [true, false] {
                let two = Two::new("back-no-trial");
                two.go(&two.new, &mut Fake::running()).unwrap();
                let first = on_trial(two.start(&two.new));
                if proven { first.passed(); }
                two.back(&mut Fake { state, ..Fake::default() }).unwrap();
                if proven { two.unmarked(); } else { two.left(); }
                // starts that come to nothing, as many as it takes
                for _ in 0..=BAD_STARTS { assert!(matches!(two.start(&two.old), Start::Plain)); }
                assert_eq!(two.current(), two.old);
                assert_eq!(layout::previous(&two.dirs), Some(two.new.clone()), "the way forward again is there");
                assert!(layout::failed(&two.dirs).is_none());
            }
        }
    }

    #[test]
    fn a_way_back_that_could_not_be_made_leaves_everything_as_it_was() {
        for refused in ["daemon_reload", "enable", "state"] {
            let two = Two::new("back-refused");
            two.go(&two.new, &mut Fake::running()).unwrap();
            drop(on_trial(two.start(&two.new)));
            assert!(two.back(&mut Fake { refused: vec![refused], ..Fake::running() }).is_err());
            assert_eq!((two.current(), layout::previous(&two.dirs)), (two.new.clone(), Some(two.old.clone())), "{refused}");
            assert_eq!(two.unit(), "[Unit]\nDescription=new\n", "{refused}");
            two.marked(&two.new, &two.old, 1);
        }
    }

    // the build that is gone back to does not come up: a disk that is busy, one failed start
    #[test]
    fn a_way_back_whose_build_did_not_come_up_leaves_everything_as_it_was() {
        for proven in [true, false] {
            let two = Two::new("back-not-ready");
            two.go(&two.new, &mut Fake::running()).unwrap();
            let run = on_trial(two.start(&two.new));
            if proven { run.passed(); }
            let mut fake = Fake { restarts: VecDeque::from([Err("not READY".into()), Ok(())]), ..Fake::running() };
            let mut told = Vec::new();
            let why = go_to(Way::Back, &two.dirs, Some(&two.config), &two.old, &mut fake, &mut |event| told.push(event)).unwrap_err();
            assert!(why.contains("1.0") && why.contains("not READY"), "{why}");
            assert!(told.iter().any(|event| matches!(event, Event::CameBack { label, .. } if label.starts_with("2.0"))), "{told:?}");
            assert_eq!(fake.calls.iter().filter(|call| *call == "restart").count(), 2);
            assert_eq!((two.current(), layout::previous(&two.dirs)), (two.new.clone(), Some(two.old.clone())), "both links");
            assert_eq!(two.unit(), "[Unit]\nDescription=new\n");
            assert!(layout::failed(&two.dirs).is_none(), "it has worked here before");
            if proven { two.unmarked(); } else { two.marked(&two.new, &two.old, 1); }
            // the way back is still there, and the build it did not lead away from is taken back by itself if it goes on failing
            if proven {
                two.back(&mut Fake::running()).unwrap();
            } else {
                drop(on_trial(two.start(&two.new)));
                assert!(matches!(two.start(&two.new), Start::TakenBack));
            }
            assert_eq!(two.current(), two.old);
        }
    }

    // "Go back" pressed twice: the second time it leads to the build that was left on trial
    #[test]
    fn a_build_that_was_left_unproven_is_on_trial_again_when_the_person_goes_back_to_it() {
        let two = Two::new("back-and-forth");
        two.go(&two.new, &mut Fake::running()).unwrap();
        two.failed_starts();
        two.back(&mut Fake::running()).unwrap();
        two.left();
        two.back(&mut Fake::running()).unwrap();
        assert_eq!((two.current(), layout::previous(&two.dirs)), (two.new.clone(), Some(two.old.clone())));
        two.marked(&two.new, &two.old, 0);
        two.failed_starts();
        assert!(matches!(two.start(&two.new), Start::TakenBack));
        assert_eq!(two.current(), two.old);
        two.unmarked();
    }

    #[test]
    fn a_build_that_had_proved_itself_before_it_was_left_is_not_on_trial_again() {
        let two = Two::new("back-and-forth-proven");
        two.go(&two.new, &mut Fake::running()).unwrap();
        on_trial(two.start(&two.new)).passed();
        for id in [&two.old, &two.new] {
            two.back(&mut Fake::running()).unwrap();
            assert_eq!(&two.current(), id);
            two.unmarked();
            assert!(matches!(two.start(id), Start::Plain));
        }
    }

    #[test]
    fn a_way_back_to_an_unproven_build_that_came_to_nothing_keeps_what_was_known() {
        for refused in ["daemon_reload", "enable", "state"] {
            let two = Two::new("back-to-left-refused");
            two.go(&two.new, &mut Fake::running()).unwrap();
            two.back(&mut Fake::running()).unwrap();
            assert!(two.back(&mut Fake { refused: vec![refused], ..Fake::running() }).is_err());
            assert_eq!((two.current(), layout::previous(&two.dirs)), (two.old.clone(), Some(two.new.clone())), "{refused}");
            two.left();
        }
        // started, and not up: that is a build that failed
        let two = Two::new("back-to-left-fails");
        two.go(&two.new, &mut Fake::running()).unwrap();
        two.back(&mut Fake::running()).unwrap();
        assert!(two.back(&mut Fake { restarts: VecDeque::from([Err("not READY".into())]), ..Fake::running() }).is_err());
        assert_eq!((two.current(), layout::previous(&two.dirs)), (two.old.clone(), None));
        assert_eq!(layout::failed(&two.dirs).map(|failed| failed.id), Some(two.new.clone()));
        two.unmarked();
    }

    // what the person installs over a build on trial leaves it unproven too
    #[test]
    fn a_build_on_trial_that_was_installed_over_is_on_trial_again_after_the_way_back() {
        let two = Two::new("trial-left-by-install");
        two.go(&two.new, &mut Fake::running()).unwrap();
        let next = sealed(two.temp.path(), "next", "3.0");
        install(&two.dirs, Some(&two.config), &next.dir, &mut Fake::default(), &mut |_| {}).unwrap();
        assert!(matches!(two.start(&next.id), Start::Plain));
        two.back(&mut Fake::running()).unwrap();
        two.marked(&two.new, &next.id, 0);
    }

    // killed between the two links that a way back writes, the first of which leads to the build that is left
    #[test]
    fn a_build_on_trial_is_taken_back_although_the_link_to_the_previous_one_is_lost() {
        let two = Two::new("back-half-linked");
        two.go(&two.new, &mut Fake::running()).unwrap();
        let link = two.dirs.root().join("previous");
        fs::remove_file(&link).unwrap();
        symlink(Path::new("versions").join(&two.new), &link).unwrap();
        two.failed_starts();
        assert!(matches!(two.start(&two.new), Start::TakenBack));
        assert_eq!((two.current(), two.unit()), (two.old.clone(), "[Unit]\nDescription=old\n".to_string()));
        assert_eq!(layout::failed(&two.dirs).map(|failed| failed.id), Some(two.new.clone()));
        two.left();
    }

    // an update that is refused or killed before its switch takes the place of what was known of the build to go back to
    #[test]
    fn an_update_that_was_not_made_leaves_the_build_that_was_left_unproven() {
        for killed in [false, true] {
            let two = Two::new("left-under-update");
            two.go(&two.new, &mut Fake::running()).unwrap();
            two.back(&mut Fake::running()).unwrap();
            let next = sealed(two.temp.path(), "next", "3.0");
            add(&two.dirs, &next);
            if killed {
                change_mark(&two.dirs, |_| Some(Mark { over: Some(two.new.clone()), ..Mark::new(&next.id, two.old.clone()) })).unwrap();
                assert!(matches!(two.start(&two.old), Start::Plain));
            } else {
                fs::remove_dir_all(two.dirs.version(&next.id)).unwrap();
                assert!(two.go(&next.id, &mut Fake::running()).is_err());
            }
            assert_eq!((two.current(), layout::previous(&two.dirs)), (two.old.clone(), Some(two.new.clone())));
            two.left();
        }
    }

    // the build that was gone back to is an older one, whose "Go back" writes no mark
    #[test]
    fn an_unproven_build_an_older_one_switched_to_puts_itself_on_trial() {
        let two = Two::new("back-by-older");
        two.go(&two.new, &mut Fake::running()).unwrap();
        two.failed_starts();
        two.back(&mut Fake::running()).unwrap();
        let _switched = layout::switch(&two.dirs, &Lock::take(&two.dirs).unwrap(), &two.new).unwrap();
        two.failed_starts();
        assert!(matches!(two.start(&two.new), Start::TakenBack));
        assert_eq!(two.current(), two.old);
    }

    // killed in any of its calls to the manager: the build it led to finds the mark of the one that was left, which is not a build that failed
    #[test]
    fn a_way_back_by_the_person_that_was_cut_short_is_finished_too() {
        for call in ["daemon_reload", "enable", "state", "restart"] {
            let two = Two::new("back-cut-short");
            two.go(&two.new, &mut Fake::running()).unwrap();
            let _left = on_trial(two.start(&two.new));
            let mut fake = Fake { killed_in: Some(call), ..Fake::running() };
            assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| two.back(&mut fake))).is_err());
            two.marked(&two.new, &two.old, 1);
            assert_eq!(two.current(), two.old, "{call}");
            let mut fake = Fake::service();
            let exe = two.dirs.version(&two.old).join("sky-panel");
            assert!(matches!(begin(&two.dirs, &exe, &mut fake), Start::Plain));
            assert_eq!(fake.calls, ["daemon_reload"], "{call}");
            assert_eq!((two.current(), two.unit()), (two.old.clone(), "[Unit]\nDescription=old\n".to_string()), "{call}");
            assert!(layout::failed(&two.dirs).is_none(), "{call}");
            two.left();
            // once
            let mut fake = Fake::service();
            assert!(matches!(begin(&two.dirs, &exe, &mut fake), Start::Plain));
            assert!(fake.calls.is_empty(), "{call}");
            two.left();
        }
    }

    // the update was killed between the mark and the switch
    #[test]
    fn a_switch_that_was_never_made_leaves_nothing_behind() {
        let two = Two::new("trial-never-switched");
        change_mark(&two.dirs, |_| Some(Mark::new(&two.new, two.old.clone()))).unwrap();
        assert!(matches!(two.start(&two.old), Start::Plain));
        assert!(layout::failed(&two.dirs).is_none());
        assert_eq!(two.current(), two.old);
        two.unmarked();
    }

    #[test]
    fn a_build_with_nothing_to_go_back_to_goes_on() {
        let two = Two::new("trial-no-way-back");
        two.go(&two.new, &mut Fake::running()).unwrap();
        two.failed_starts();
        fs::remove_dir_all(two.dirs.version(&two.old)).unwrap();
        assert!(matches!(two.start(&two.new), Start::Plain));
        assert_eq!(two.current(), two.new);
        two.unmarked();
    }

    // the unit starts a build that failed again at once, while the update that waits for it is taking it back
    #[test]
    fn a_start_too_many_leaves_the_way_back_to_an_update_at_work() {
        let two = Two::new("trial-update-at-work");
        two.go(&two.new, &mut Fake::running()).unwrap();
        two.failed_starts();
        let _update = Lock::take(&two.dirs).unwrap();
        on_trial(two.start(&two.new)).stopped();
        assert_eq!(two.current(), two.new);
        two.marked(&two.new, &two.old, BAD_STARTS);
    }

    // the service is off, and the person starts the panel some other way
    #[test]
    fn a_panel_started_by_hand_proves_its_build_and_none_of_its_starts_is_counted() {
        let two = Two::new("trial-by-hand");
        two.go(&two.new, &mut Fake::default()).unwrap();
        // ended by the person, a crash, or because another panel has the name already: nothing is counted, nothing is taken back
        for _ in 0..=BAD_STARTS {
            drop(on_trial(two.by_hand(&two.new)));
            on_trial(two.by_hand(&two.new)).stopped();
            two.marked(&two.new, &two.old, 0);
        }
        assert!(matches!(two.by_hand(&two.old), Start::Plain), "another build says nothing about this one");
        two.marked(&two.new, &two.old, 0);
        on_trial(two.by_hand(&two.new)).passed();
        two.unmarked();
        let next = sealed(two.temp.path(), "next", "3.0");
        add(&two.dirs, &next);
        two.go(&next.id, &mut Fake::default()).unwrap();
        two.marked(&next.id, &two.new, 0);
    }

    // beside the starts of the service: they stay counted until the service's own run has proved the build
    #[test]
    fn a_run_by_hand_leaves_the_count_of_the_service_alone() {
        let two = Two::new("trial-by-hand-beside");
        two.go(&two.new, &mut Fake::running()).unwrap();
        two.failed_starts();
        let run = on_trial(two.by_hand(&two.new));
        run.stopped();
        two.marked(&two.new, &two.old, BAD_STARTS);
        run.passed();
        two.marked(&two.new, &two.old, BAD_STARTS);
        assert!(still_on_trial(&two.dirs, &two.new).contains(&format!("in {UNIT}, where {BAD_STARTS} of its starts came to nothing")));
        assert!(matches!(two.start(&two.new), Start::TakenBack), "the build that works by hand and not in the service is taken back there");
        assert_eq!(two.current(), two.old);
    }

    #[test]
    fn a_run_of_the_service_proves_a_build_whose_earlier_start_came_to_nothing() {
        let two = Two::new("trial-service-after-failure");
        two.go(&two.new, &mut Fake::running()).unwrap();
        drop(on_trial(two.start(&two.new)));
        two.marked(&two.new, &two.old, 1);
        on_trial(two.by_hand(&two.new)).passed();
        two.marked(&two.new, &two.old, 1);
        on_trial(two.start(&two.new)).passed();
        two.unmarked();
    }

    #[test]
    fn a_mark_of_another_form_is_none_and_one_without_the_word_left_is_a_trial() {
        let two = Two::new("trial-forms");
        let path = two.dirs.root().join(TRIAL);
        fs::write(&path, format!(r#"{{"id":"{}","back":"{}","started":1}}"#, two.new, two.old)).unwrap();
        assert_eq!(mark(&two.dirs), None);
        fs::write(&path, format!(r#"{{"id":"{}","back":"{}","starts":1}}"#, two.new, two.old)).unwrap();
        two.marked(&two.new, &two.old, 1);
    }

    #[test]
    fn a_failed_restart_ends_the_trial_with_the_switch() {
        let two = Two::new("trial-restart-failed");
        let mut fake = Fake { restarts: VecDeque::from([Err("not READY".into())]), ..Fake::running() };
        assert!(two.go(&two.new, &mut fake).is_err());
        assert_eq!(two.current(), two.old);
        two.unmarked();
    }

    #[test]
    fn nothing_is_switched_before_the_trial_is_written_down() {
        let two = Two::new("trial-unwritable");
        fs::create_dir_all(two.dirs.root().join(TRIAL).join("in the way")).unwrap();
        let mut fake = Fake::running();
        assert!(two.go(&two.new, &mut fake).is_err());
        assert_eq!(two.current(), two.old);
        assert!(fake.calls.is_empty());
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
            assert_eq!(fake.calls, ["daemon_reload", "enable", "state"], "{refused}");
            assert!(!old.exists());
        }
    }

    /// The first install, killed in one of its calls to the manager; the unit file is in its place and nobody has enabled it.
    fn killed_install(name: &str, call: &'static str) -> (Temp, Dirs, PathBuf, Package) {
        let temp = Temp::new(name);
        let dirs = Dirs::under(&APP, &temp.path().join("prefix"));
        let config = temp.path().join("config");
        let package = sealed(temp.path(), "one", "1.0");
        let mut fake = Fake { killed_in: Some(call), ..Fake::default() };
        let run = std::panic::AssertUnwindSafe(|| install(&dirs, Some(&config), &package.dir, &mut fake, &mut |_| {}));
        assert!(std::panic::catch_unwind(run).is_err());
        assert!(dirs.data.join("systemd/user").join(UNIT).is_file());
        (temp, dirs, config, package)
    }

    #[test]
    fn an_install_killed_before_the_unit_was_enabled_is_finished_by_the_next() {
        for call in ["daemon_reload", "enable"] {
            let (_temp, dirs, config, package) = killed_install("enable-killed", call);
            let mut fake = Fake::default();
            install(&dirs, Some(&config), &package.dir, &mut fake, &mut |_| {}).unwrap();
            assert_eq!(fake.calls, ["daemon_reload", "enable", "state"], "{call}");
            // and once is enough: a service the person disables after it stays disabled
            let mut fake = Fake::default();
            install(&dirs, Some(&config), &package.dir, &mut fake, &mut |_| {}).unwrap();
            assert_eq!(fake.calls, ["state"], "{call}");
        }
    }

    #[test]
    fn an_install_killed_before_the_unit_was_enabled_is_finished_by_an_update_that_finds_nothing() {
        let (temp, dirs, config, package) = killed_install("enable-killed-update", "enable");
        let prefix = temp.path().join("prefix");
        let env = |key: &str| match key {
            "HOME" => Some(prefix.as_os_str().to_os_string()),
            "XDG_DATA_HOME" => Some(prefix.join("share").into_os_string()),
            "XDG_BIN_HOME" => Some(prefix.join("bin").into_os_string()),
            "XDG_CACHE_HOME" => Some(prefix.join("cache").into_os_string()),
            "XDG_CONFIG_HOME" => Some(config.as_os_str().to_os_string()),
            _ => None,
        };
        let exe = dirs.version(&package.id).join("sky-panel");
        // there is no build to go back to
        let mut fake = Fake { refused_once: vec!["enable"], ..Fake::default() };
        let mut told = Vec::new();
        assert!(update(Mode::Back, &env, &exe, &mut fake, &mut |event| told.push(event.text())).is_err());
        assert!(told.iter().any(|line| line.contains("not enabled yet")), "{told:?}");
        assert!(enabling_unfinished(&dirs));
        let mut fake = Fake::default();
        assert!(update(Mode::Back, &env, &exe, &mut fake, &mut |_| {}).is_err());
        assert_eq!(fake.calls, ["daemon_reload", "enable"]);
        assert!(!enabling_unfinished(&dirs));
        assert!(dirs.data.join("systemd/user").join(UNIT).is_file());
    }

    // the person has disabled the service, and an update fails before it comes to the unit
    #[test]
    fn an_update_that_does_not_come_to_the_unit_enables_nothing() {
        for id in ["new", "same"] {
            let two = Two::new("enable-not-due");
            let id = if id == "new" { two.new.clone() } else { two.same_unit() };
            // no program's link can be made here
            let link = two.dirs.bin.join("sky-panel");
            fs::remove_file(&link).unwrap();
            fs::create_dir(&link).unwrap();
            let mut fake = Fake::running();
            assert!(two.go(&id, &mut fake).is_err());
            assert!(!fake.calls.contains(&"enable".into()), "{:?}", fake.calls);
            assert!(!enabling_unfinished(&two.dirs));
        }
    }

    // the service was masked after an install that could not enable it: the updates go on, each says what is still to be done
    #[test]
    fn an_old_enabling_that_is_refused_again_stops_no_update() {
        let two = Two::new("enable-masked");
        let same = two.same_unit();
        enabling_begins(&two.dirs).unwrap();
        let mut fake = Fake { refused: vec!["enable"], ..Fake::running() };
        let mut told = Vec::new();
        go_to(Way::Forward, &two.dirs, Some(&two.config), &same, &mut fake, &mut |event| told.push(event.text())).unwrap();
        assert_eq!(two.current(), same);
        assert!(told.iter().any(|line| line.contains("not enabled yet")), "{told:?}");
        assert!(enabling_unfinished(&two.dirs));
    }

    // `reenable` takes the unit out of the session and puts it back in: the unit of the new build could not be put in
    #[test]
    fn an_update_that_broke_off_in_enabling_enables_the_previous_unit_again() {
        let two = Two::new("enable-half");
        let mut fake = Fake { refused_once: vec!["enable"], ..Fake::running() };
        assert_eq!(two.go(&two.new, &mut fake), Err("enable refused".into()));
        assert_eq!(fake.calls.last().map(String::as_str), Some("enable"));
        assert_eq!((two.current(), two.unit()), (two.old.clone(), "[Unit]\nDescription=old\n".to_string()));
        assert!(!enabling_unfinished(&two.dirs));

        // it is refused then too: the next one does it
        let mut fake = Fake { refused: vec!["enable"], ..Fake::running() };
        assert_eq!(two.go(&two.new, &mut fake), Err("enable refused".into()));
        assert!(enabling_unfinished(&two.dirs));
        let mut fake = Fake::default();
        install(&two.dirs, Some(&two.config), &two.temp.path().join("old"), &mut fake, &mut |_| {}).unwrap();
        assert_eq!(fake.calls, ["daemon_reload", "enable", "state"]);
        assert!(!enabling_unfinished(&two.dirs));
    }

    #[test]
    fn a_switch_whose_unit_could_not_be_made_ready_is_taken_back() {
        for refused in ["daemon_reload", "enable", "state"] {
            let two = Two::new("unit-refused");
            let mut fake = Fake { refused: vec![refused], ..Fake::running() };
            let why = two.go(&two.new, &mut fake).unwrap_err();
            assert!(why.contains("refused"), "{why}");
            assert!(!fake.calls.contains(&"restart".into()), "{refused}");
            assert_eq!(two.current(), two.old, "{refused}");
            assert_eq!(two.unit(), "[Unit]\nDescription=old\n", "{refused}");
            assert!(layout::failed(&two.dirs).is_none(), "the build was not tried: {refused}");
            two.unmarked();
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
