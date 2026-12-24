//! F5a (review R-2): the running panel follows `panel.json`.
//!
//! The original: `sky-genmond` watched `PANEL_JSON` with a GIO file monitor on the directory (sky-genmond:1093-1119) and on `CHANGES_DONE_HINT`
//! / `CREATED` / `MOVED_IN` / `RENAMED` (an atomic replace) re-rendered everything and called `PanelLive.changed()`, which restarts a 300 ms
//! timer (sky-genmond:907-910) whose firing re-reads the file once (`PanelLive.sync`, sky-genmond:912-926: the own command items, the
//! signature of the declared panel). A `DELETED` of the file was the way back to the built-in panel (sky-genmond:1096-1109).
//!
//! Here: ONE inotify watch on the directory of the file (so a rename over it is seen; an event, not a poll) is a source of the calloop loop;
//! every event that concerns the file name restarts the one 300 ms timer; its firing reads the file once ([`read`]) and the caller applies the
//! result through ONE path ([`apply`]): the effective item list, every look, the command set, the action targets, then the scenes are laid
//! out again. A file that fails to read, parse or validate changes nothing: the last good state stays and the rejection is logged (the
//! original's `load()` would have shown the built-in panel; the owner's launch rule for this step keeps the last good one). A missing file
//! is the built-in panel, as in the original.
//!
//! The pieces that need the Wayland state are in `wayland::settings_live`; everything here works on plain values so that it is tested
//! without a compositor.

use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

use calloop::generic::Generic;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{Interest, LoopHandle, Mode, PostAction, RegistrationToken};
use rustix::fs::inotify;

use super::pyvalue::{self, Value};
use super::{Config, DesktopDirs, EffItem, Env};
use crate::items::scene::SceneInputs;
use crate::log;

/// `GLib.timeout_add(300, self.fire)` of `PanelLive.changed` (sky-genmond:910).
pub const DEBOUNCE_MS: u64 = 300;

/// What one reading of `panel.json` gives: the validated configuration, whether the file exists, the effective rows.
#[derive(Clone, Debug, PartialEq)]
pub struct Loaded {
    pub cfg: Config,
    pub present: bool,
    pub items: Vec<EffItem>,
}

/// Read `path` once. A missing file is the built-in panel (`present = false`); anything else that is wrong (unreadable, not UTF-8, not JSON,
/// not an object, a rule of `validate()`, a theme without a token the looks need) is an `Err` with the reason: the caller keeps what it has.
pub fn read(path: &Path, theme: &Value, desktop: &DesktopDirs, env: &Env) -> Result<Loaded, String> {
    let (cfg, present) = match std::fs::read(path) {
        Ok(bytes) => {
            let text = String::from_utf8(bytes).map_err(|_| "not UTF-8".to_string())?;
            let raw = pyvalue::parse(&text).map_err(|e| e.0)?;
            if !raw.is_object() {
                return Err("not a JSON object".to_string());
            }
            (super::validate(&raw, false, env).map_err(|e| e.to_string())?, true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (Config::defaults(), false),
        Err(e) => return Err(e.to_string()),
    };
    let items = super::effective(&cfg, theme, desktop).map_err(|e| e.to_string())?;
    Ok(Loaded { cfg, present, items })
}

/// What [`apply`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Applied {
    /// the effective rows (order, visibility, gaps, scales, ids, targets) differ from the ones in use
    pub items_changed: bool,
    /// the looks (colours, fonts, text scale) or the file's presence differ
    pub looks_changed: bool,
}

impl Applied {
    pub fn any(self) -> bool {
        self.items_changed || self.looks_changed
    }
}

/// The one path of a settings change into the scene inputs: the item list and every resource that is made from the looks. Facts, the
/// command hub and the theme-only resources stay. Nothing is changed when `loaded` equals what is in use.
pub fn apply(inputs: &mut SceneInputs, loaded: Loaded) -> Applied {
    let items_changed = inputs.items != loaded.items;
    let looks_changed = inputs.live.config() != Some(&loaded.cfg) || inputs.live.config_present() != loaded.present;
    if items_changed {
        inputs.items = loaded.items;
    }
    if looks_changed || items_changed {
        inputs.live.apply_config(loaded.cfg, loaded.present);
    }
    Applied { items_changed, looks_changed }
}

/// The restartable timer of the loop's data type `D` (a field of it; see `wayland::sources::Sources`).
#[derive(Default)]
pub struct Debounce {
    pending: Option<RegistrationToken>,
}

enum Filter {
    Name(String),
    Suffix(&'static str),
    /// any of these whole file names (the layout OSD's files: one filter for every watched directory, sky-osd:119,123)
    Names(&'static [&'static str]),
}

impl Filter {
    fn matches(&self, name: &str) -> bool {
        match self {
            Filter::Name(n) => name == n,
            Filter::Suffix(s) => name.ends_with(s),
            Filter::Names(ns) => ns.contains(&name),
        }
    }
}

/// The inotify descriptor of the watched directories, registered with the loop; only events matching `filter` count.
struct DirWatch {
    fd: OwnedFd,
    filter: Filter,
    /// by path: what stands there may change ([`follow`])
    dirs: Vec<PathBuf>,
}

impl AsFd for DirWatch {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

/// The events of the original's monitor (a finished write, a creation, a rename into the directory, a deletion) and the end of the
/// directory itself.
const EVENTS: inotify::WatchFlags = inotify::WatchFlags::CLOSE_WRITE
    .union(inotify::WatchFlags::CREATE)
    .union(inotify::WatchFlags::MOVED_TO)
    .union(inotify::WatchFlags::MOVED_FROM)
    .union(inotify::WatchFlags::DELETE)
    .union(inotify::WatchFlags::DELETE_SELF)
    .union(inotify::WatchFlags::MOVE_SELF);

/// Watch what stands at `dir` now; false while nothing does. A watch holds the inode it was put on: once the directory is removed or
/// moved away, the one that takes its place has to be watched anew. Until it comes the parent is watched, and tells of it (the caller
/// asks [`replaced`] of every event, and calls again). The directory is not made here: whoever moved it away may be about to put another
/// in its place, and `mv` and `cp -r` into a directory that exists go inside it. `parent_watched`: the descriptor watches the parent for
/// itself, with `CREATE` and `MOVED_TO` among its events.
pub(crate) fn follow(ino: &OwnedFd, dir: &Path, events: inotify::WatchFlags, parent_watched: bool) -> io::Result<bool> {
    let parent = dir.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    // the parent first: a directory that comes between the two calls is not missed
    let up = if parent_watched { None } else { Some(inotify::add_watch(ino, parent, inotify::WatchFlags::CREATE | inotify::WatchFlags::MOVED_TO)?) };
    match inotify::add_watch(ino, dir, events) {
        Ok(_) => {
            if let Some(up) = up {
                inotify::remove_watch(ino, up)?;
            }
            Ok(true)
        }
        Err(rustix::io::Errno::NOENT) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// The event says that another directory may stand at `dir` now, or that events were lost: watch it again and read what it holds.
pub(crate) fn replaced(event: &inotify::Event<'_>, dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let flags = event.events();
    flags.intersects(inotify::ReadFlags::DELETE_SELF | inotify::ReadFlags::MOVE_SELF | inotify::ReadFlags::QUEUE_OVERFLOW)
        || (flags.intersects(inotify::ReadFlags::CREATE | inotify::ReadFlags::MOVED_TO)
            && event.file_name().map(std::ffi::CStr::to_bytes) == dir.file_name().map(OsStrExt::as_bytes))
}

impl DirWatch {
    fn new(filter: Filter, dirs: Vec<PathBuf>) -> io::Result<DirWatch> {
        let fd = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
        Ok(DirWatch { fd, filter, dirs })
    }

    /// The watch is on the DIRECTORY: `sky-panel set` (and any editor) replaces the file by a rename, which a watch on the file's inode
    /// would not follow.
    fn open_file(path: &Path) -> io::Result<DirWatch> {
        let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        // P101(3): the directory is the panel's own (`sky-panel set` writes the file there), so at the start it is made when missing
        std::fs::create_dir_all(dir)?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the settings path has no file name"))?
            .to_string();
        let watch = DirWatch::new(Filter::Name(name), vec![dir.to_path_buf()])?;
        inotify::add_watch(&watch.fd, dir, EVENTS)?;
        Ok(watch)
    }

    /// The directories of `dirs` that are there, and the coming of those that are not. A missing one whose parent is missing too is left out.
    fn open_dirs(dirs: &[PathBuf], suffix: &'static str) -> io::Result<DirWatch> {
        let mut watch = DirWatch::new(Filter::Suffix(suffix), dirs.to_vec())?;
        let mut watched = Vec::new();
        for dir in dirs {
            match watch.arm(dir) {
                Ok(there) => {
                    if !there {
                        log::info("watch-dir-awaited", &[("dir", &dir.display().to_string())]);
                    }
                    watched.push(dir.clone());
                }
                Err(e) => log::info("watch-dir-skipped", &[("dir", &dir.display().to_string()), ("reason", &e.to_string())]),
            }
        }
        if watched.is_empty() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "no directories could be watched"));
        }
        watch.dirs = watched;
        Ok(watch)
    }

    /// One inotify descriptor on every directory of `dirs` (each made first, as `os.makedirs` of sky-osd:120 and [`DirWatch::open_file`]
    /// do), the same events as the other watches; only the whole file names of `names` count.
    fn open_names(dirs: &[PathBuf], names: &'static [&'static str]) -> io::Result<DirWatch> {
        let watch = DirWatch::new(Filter::Names(names), dirs.to_vec())?;
        for dir in dirs {
            std::fs::create_dir_all(dir)?;
            inotify::add_watch(&watch.fd, dir, EVENTS)?;
        }
        Ok(watch)
    }

    /// [`follow`] for one of `self.dirs`.
    fn arm(&self, dir: &Path) -> io::Result<bool> {
        follow(&self.fd, dir, EVENTS, self.dirs.iter().any(|d| Some(d.as_path()) == dir.parent()))
    }

    /// Read everything queued; true when an event concerned a matching file.
    fn drain(&self) -> bool {
        !self.drain_names().is_empty()
    }

    /// Read everything queued; the name of every event that concerned a matching file, in the queue's order (a name twice when two
    /// events concern it). A directory that was replaced concerns every file.
    fn drain_names(&self) -> Vec<String> {
        let mut hits = Vec::new();
        let mut again: Vec<&PathBuf> = Vec::new();
        let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
        let mut reader = inotify::Reader::new(&self.fd, &mut buf);
        while let Ok(ev) = reader.next() {
            for dir in &self.dirs {
                if !again.contains(&dir) && replaced(&ev, dir) {
                    again.push(dir);
                }
            }
            if let Some(name) = ev.file_name().and_then(|n| n.to_str().ok())
                && self.filter.matches(name)
            {
                hits.push(name.to_string());
            }
        }
        for dir in &again {
            if let Err(e) = self.arm(dir) {
                log::error("source-failed", &[("source", "watch-dir"), ("dir", &dir.display().to_string()), ("error", &e.to_string())]);
            }
        }
        if !again.is_empty() {
            match &self.filter {
                Filter::Name(name) => hits.push(name.clone()),
                Filter::Suffix(suffix) => hits.push((*suffix).to_string()),
                Filter::Names(names) => hits.extend(names.iter().map(|n| (*n).to_string())),
            }
        }
        hits
    }
}

fn watch_with<D: 'static>(
    handle: &LoopHandle<'static, D>,
    watch: DirWatch,
    debounce_ms: u64,
    debounce: fn(&mut D) -> &mut Debounce,
    fire: fn(&mut D),
) -> io::Result<()> {
    let timers = handle.clone();
    handle
        .insert_source(Generic::new(watch, Interest::READ, Mode::Level), move |_, watch, data: &mut D| {
            if watch.drain() {
                restart(&timers, debounce_ms, debounce, fire, data);
            }
            Ok(PostAction::Continue)
        })
        .map_err(|e| io::Error::other(e.to_string()))?;
    Ok(())
}

/// Watch `path` in the loop: every event of the file restarts the [`DEBOUNCE_MS`] timer (`debounce` finds it in the loop data) and its
/// firing calls `fire`. Errors only when the directory cannot be watched or the source cannot be inserted.
pub fn watch<D: 'static>(
    handle: &LoopHandle<'static, D>,
    path: &Path,
    debounce: fn(&mut D) -> &mut Debounce,
    fire: fn(&mut D),
) -> io::Result<()> {
    watch_with(handle, DirWatch::open_file(path)?, DEBOUNCE_MS, debounce, fire)
}

pub fn watch_dirs<D: 'static>(
    handle: &LoopHandle<'static, D>,
    dirs: &[PathBuf],
    suffix: &'static str,
    debounce_ms: u64,
    debounce: fn(&mut D) -> &mut Debounce,
    fire: fn(&mut D),
) -> io::Result<()> {
    watch_with(handle, DirWatch::open_dirs(dirs, suffix)?, debounce_ms, debounce, fire)
}

/// Watch the file names `names` in every directory of `dirs` (each made when missing) with ONE inotify descriptor, and call
/// `fire(data, name)` at once for every event of a matching name, in the queue's order: no debounce (the layout OSD's files,
/// sky-osd:118-123, whose Gio monitors fired per event). Errors when a directory cannot be made or watched, or the source cannot be
/// inserted.
pub fn watch_names<D: 'static>(
    handle: &LoopHandle<'static, D>,
    dirs: &[PathBuf],
    names: &'static [&'static str],
    fire: fn(&mut D, &str),
) -> io::Result<()> {
    let watch = DirWatch::open_names(dirs, names)?;
    handle
        .insert_source(Generic::new(watch, Interest::READ, Mode::Level), move |_, watch, data: &mut D| {
            for name in watch.drain_names() {
                fire(data, &name);
            }
            Ok(PostAction::Continue)
        })
        .map_err(|e| io::Error::other(e.to_string()))?;
    Ok(())
}

/// `PanelLive.changed`: `GLib.source_remove(timer)` then `timeout_add(debounce_ms, fire)`.
fn restart<D: 'static>(
    handle: &LoopHandle<'static, D>,
    debounce_ms: u64,
    debounce: fn(&mut D) -> &mut Debounce,
    fire: fn(&mut D),
    data: &mut D,
) {
    if let Some(old) = debounce(data).pending.take() {
        handle.remove(old);
    }
    let token = handle.insert_source(Timer::from_duration(Duration::from_millis(debounce_ms)), move |_, _, data: &mut D| {
        debounce(data).pending = None;
        fire(data);
        TimeoutAction::Drop
    });
    match token {
        Ok(t) => debounce(data).pending = Some(t),
        Err(e) => log::error("source-failed", &[("source", "settings-debounce"), ("error", &e.to_string())]),
    }
}

#[cfg(test)]
mod tests {
    fn hits(watch: &DirWatch) -> Vec<String> {
        let mut fds = [rustix::event::PollFd::new(&watch.fd, rustix::event::PollFlags::IN)];
        let wait = rustix::time::Timespec { tv_sec: 20, tv_nsec: 0 };
        assert_ne!(rustix::event::poll(&mut fds, Some(&wait)), Ok(0), "no event came");
        watch.drain_names()
    }

    #[test]
    fn a_folder_that_is_replaced_is_watched_again() {
        let base = crate::scratch::ScratchDir::new("watch-replaced");
        let folder = base.join("sky-desktop");
        let watch = DirWatch::open_file(&folder.join("panel.json")).expect("watch");
        // moved away: the file is gone from its path, and the folder is not made again under the hands of whoever moves it
        std::fs::rename(&folder, base.join("sky-desktop.bak")).expect("mv");
        assert_eq!(hits(&watch), ["panel.json"]);
        assert!(!folder.exists());
        // something else in the parent says nothing
        std::fs::write(base.join("other"), "").expect("other");
        assert!(hits(&watch).is_empty());
        // another folder takes its place, with a file in it already
        std::fs::create_dir(base.join("new")).expect("new");
        std::fs::write(base.join("new/panel.json"), "{}").expect("file");
        std::fs::rename(base.join("new"), &folder).expect("mv back");
        assert!(hits(&watch).contains(&"panel.json".to_string()));
        assert!(watch.drain_names().is_empty(), "the parent is not listened to any more, and its end is no event");
        std::fs::write(folder.join("panel.json"), "{ }").expect("write");
        assert!(hits(&watch).contains(&"panel.json".to_string()), "the new folder is watched");
        // removed and made again
        std::fs::remove_dir_all(&folder).expect("rm -r");
        assert!(hits(&watch).contains(&"panel.json".to_string()));
        std::fs::create_dir(&folder).expect("mkdir");
        assert!(hits(&watch).contains(&"panel.json".to_string()));
        std::fs::write(folder.join("panel.json"), "{}").expect("write");
        assert!(hits(&watch).contains(&"panel.json".to_string()));
    }

    // the settings kept in a folder of dotfiles: the write happens there, the panel watches the folder of the link
    #[test]
    fn a_write_behind_a_link_is_heard_in_the_folder_of_the_link() {
        let base = crate::scratch::ScratchDir::new("watch-link");
        for folder in ["sky-desktop", "dotfiles"] {
            std::fs::create_dir(base.join(folder)).expect("folder");
        }
        std::fs::write(base.join("dotfiles/panel.json"), "{}").expect("file");
        let link = base.join("sky-desktop/panel.json");
        std::os::unix::fs::symlink("../dotfiles/panel.json", &link).expect("link");
        let watch = DirWatch::open_file(&link).expect("watch");
        crate::atomic::replace(&link, b"{ }").expect("replace");
        assert!(hits(&watch).contains(&"panel.json".to_string()));
        crate::atomic::remove(&link).expect("remove");
        assert!(hits(&watch).contains(&"panel.json".to_string()));
    }

    #[test]
    fn a_folder_inside_a_watched_one_comes_later() {
        let base = crate::scratch::ScratchDir::new("watch-nested");
        let (outer, inner) = (base.join("share"), base.join("share/applications"));
        std::fs::create_dir(&outer).expect("share");
        let watch = DirWatch::open_dirs(&[outer.clone(), inner.clone()], ".desktop").expect("watch");
        std::fs::create_dir(&inner).expect("applications");
        assert!(!hits(&watch).is_empty());
        std::fs::write(inner.join("a.desktop"), "").expect("a");
        assert!(hits(&watch).contains(&"a.desktop".to_string()));
        std::fs::write(outer.join("b.desktop"), "").expect("b");
        assert!(hits(&watch).contains(&"b.desktop".to_string()), "the outer folder's own watch is still there");
    }

    #[test]
    fn two_dirs_watched_and_debounced() {
        let base = crate::scratch::ScratchDir::new("watch-two-dirs");

        let dir1 = base.join("dir1");
        let dir2 = base.join("dir2");
        std::fs::create_dir(&dir1).unwrap();
        std::fs::create_dir(&dir2).unwrap();

        struct Data {
            debounce: Debounce,
            fires: usize,
        }
        let mut data = Data { debounce: Debounce::default(), fires: 0 };
        let mut event_loop = calloop::EventLoop::<Data>::try_new().unwrap();
        let handle = event_loop.handle();

        watch_dirs(
            &handle,
            &[dir1.clone(), dir2.clone()],
            ".desktop",
            100,
            |d| &mut d.debounce,
            |d| d.fires += 1,
        )
        .unwrap();

        // a file named x.txt fires nothing
        std::fs::write(dir1.join("x.txt"), b"some text").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_millis(150);
        while std::time::Instant::now() < deadline {
            event_loop.dispatch(Some(Duration::from_millis(20)), &mut data).unwrap();
        }
        assert_eq!(data.fires, 0);

        // a *.desktop created in each within 50 ms
        std::fs::write(dir1.join("app1.desktop"), b"[Desktop Entry]").unwrap();
        event_loop.dispatch(Some(Duration::from_millis(10)), &mut data).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(dir2.join("app2.desktop"), b"[Desktop Entry]").unwrap();
        event_loop.dispatch(Some(Duration::from_millis(10)), &mut data).unwrap();

        // still within 100 ms debounce after second file: fires is 0
        assert_eq!(data.fires, 0);

        // fire ONCE after 100 ms
        let deadline = std::time::Instant::now() + Duration::from_millis(300);
        while data.fires == 0 && std::time::Instant::now() < deadline {
            event_loop.dispatch(Some(Duration::from_millis(20)), &mut data).unwrap();
        }
        assert_eq!(data.fires, 1);

        // verify it does not fire again
        let deadline = std::time::Instant::now() + Duration::from_millis(150);
        while std::time::Instant::now() < deadline {
            event_loop.dispatch(Some(Duration::from_millis(20)), &mut data).unwrap();
        }
        assert_eq!(data.fires, 1);
    }
    use super::*;
    use crate::settings::SystemFcMatch;
    use std::time::Instant;

    const THEME: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop/theme.json");

    struct Scratch(crate::scratch::ScratchDir);
    impl Scratch {
        fn new() -> Scratch { Scratch(crate::scratch::ScratchDir::new("watch")) }
        fn file(&self) -> std::path::PathBuf {
            self.0.join("panel.json")
        }
        /// what `sky-panel set` does: a temporary file in the directory, then a rename over the file
        fn replace(&self, text: &str) {
            let tmp = self.0.join("panel.json.tmp");
            std::fs::write(&tmp, text).expect("write");
            std::fs::rename(&tmp, self.file()).expect("rename");
        }
    }

    fn theme() -> Value {
        pyvalue::parse(&std::fs::read_to_string(THEME).expect("theme")).expect("theme json")
    }

    fn load(path: &Path) -> Result<Loaded, String> {
        read(path, &theme(), &DesktopDirs { dirs: vec![] }, &Env { fc: &SystemFcMatch, cwd: "/".into() })
    }

    fn kinds(l: &Loaded) -> Vec<(&str, bool)> {
        l.items.iter().map(|i| (i.kind.as_str(), i.visible)).collect()
    }

    #[test]
    fn a_missing_settings_directory_is_created_so_the_watch_holds() {
        let base = crate::scratch::ScratchDir::new("watch-missing");
        let path = base.join("missing/deep/panel.json");
        let w = DirWatch::open_file(&path).expect("the watch is armed on a directory that did not exist");
        assert!(path.parent().expect("parent").is_dir(), "the directory was made");
        std::fs::write(&path, "{}").expect("write");
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(w.drain(), "the file appearing in the new directory is an event");
    }

    #[test]
    fn a_missing_file_is_the_built_in_panel() {
        let dir = Scratch::new();
        let l = load(&dir.file()).expect("defaults");
        assert!(!l.present);
        assert_eq!(l.cfg, Config::defaults());
        assert!(l.items.iter().any(|i| i.kind == "clock" && i.visible));
    }

    #[test]
    fn a_bad_file_is_rejected_with_a_reason() {
        let dir = Scratch::new();
        for (text, what) in [("{", "broken json"), ("[1]", "not an object"), (r#"{"look": {"text_scale": "wide"}}"#, "a rule of validate()")] {
            std::fs::write(dir.file(), text).expect("write");
            assert!(load(&dir.file()).is_err(), "{what}");
        }
        std::fs::write(dir.file(), [0xff, 0xfe, 0x00]).expect("write");
        assert_eq!(load(&dir.file()), Err("not UTF-8".to_string()));
    }

    #[test]
    fn a_change_of_the_file_changes_the_effective_rows() {
        let dir = Scratch::new();
        let base = load(&dir.file()).expect("defaults");
        // hide the clock
        let at = base.cfg.items.iter().position(|i| i.kind.name() == "clock").expect("clock");
        assert!(base.cfg.items[at].visible);
        let mut hidden = base.cfg.clone();
        hidden.items[at].visible = false;
        dir.replace(&hidden.to_value().dumps());
        let changed = load(&dir.file()).expect("valid");
        assert!(changed.present);
        assert!(kinds(&changed).contains(&("clock", false)), "{:?}", kinds(&changed));
        assert_ne!(kinds(&base), kinds(&changed));
    }

    // ---- one rebuild path: settings change -> items, looks, command set, scene -----------------------------------------------------

    fn inputs() -> SceneInputs {
        let text = std::fs::read_to_string(THEME).expect("theme");
        let items = super::super::effective(&Config::defaults(), &theme(), &DesktopDirs { dirs: vec![] }).expect("effective");
        let palette = crate::theme::palette_from_json(&text).expect("palette");
        SceneInputs { items, palette, text: None, fire: Default::default(), fixed_time: None, live: crate::items::live::Live::default(), build_output: None }
    }

    fn scene_kinds(inputs: &mut SceneInputs) -> Vec<String> {
        let scene = crate::items::scene::Scene::build(inputs, (2057, 47), (2057, 47), 1.0).expect("scene");
        let mut kinds: Vec<String> = scene.hit_table().areas.iter().map(|a| a.key.clone()).collect();
        kinds.dedup();
        kinds
    }

    fn doc(items: &str, look: &str) -> String {
        format!(r#"{{"items": [{items}], "look": {look}}}"#)
    }

    #[test]
    fn a_settings_change_gives_a_new_item_list_layout_and_command_set() {
        let dir = Scratch::new();
        let mut inp = inputs();
        let first = load(&dir.file()).expect("defaults");
        assert!(apply(&mut inp, first).any(), "the first reading replaces the empty config");
        let before = scene_kinds(&mut inp);
        assert!(before.contains(&"clock".to_string()) && before.contains(&"wifi".to_string()), "{before:?}");
        assert!(inp.live.command_specs().is_empty());

        // hide the clock, move wifi in front of the apple, add an own command item
        let text = doc(
            r#"{"kind":"wifi"},{"kind":"apple"},{"kind":"clock","visible":false},{"kind":"command","id":"up time","exec":"echo hi","period":2000,"click":"true"}"#,
            "{}",
        );
        dir.replace(&text);
        let loaded = load(&dir.file()).expect("valid");
        let applied = apply(&mut inp, loaded);
        assert!(applied.items_changed && applied.looks_changed, "{applied:?}");
        let after = scene_kinds(&mut inp);
        assert!(!after.contains(&"clock".to_string()), "hidden: {after:?}");
        let (w, a) = (after.iter().position(|k| k == "wifi"), after.iter().position(|k| k == "apple"));
        assert!(w.is_some() && a.is_some() && w < a, "reordered: {after:?}");
        assert!(after.contains(&"up_time".to_string()), "the command item has its own area: {after:?}");
        let specs = inp.live.command_specs();
        assert_eq!(specs.len(), 1);
        assert_eq!((specs[0].key.as_str(), specs[0].exec.as_str(), specs[0].period_ms), ("up_time", "echo hi", 2000));
        let row = inp.items.iter().find(|i| i.key == "up_time").expect("row");
        assert_eq!(row.click.as_deref(), Some("true"), "the click target of the actions comes from this row");
    }

    #[test]
    fn a_look_change_alone_is_a_looks_change_and_the_same_file_changes_nothing() {
        let dir = Scratch::new();
        let mut inp = inputs();
        dir.replace(&doc(r#"{"kind":"clock"},{"kind":"apple"}"#, "{}"));
        assert!(apply(&mut inp, load(&dir.file()).expect("valid")).any());
        assert_eq!(apply(&mut inp, load(&dir.file()).expect("valid")), Applied { items_changed: false, looks_changed: false });
        dir.replace(&doc(r#"{"kind":"clock"},{"kind":"apple"}"#, r##"{"text_scale": 1.25, "accent": "#ff0000"}"##));
        let applied = apply(&mut inp, load(&dir.file()).expect("valid"));
        assert!(applied.looks_changed && !applied.items_changed, "{applied:?}");
        assert_eq!(inp.live.config().map(|c| c.look.text_scale), Some(1.25));
        assert_eq!(inp.live.config().and_then(|c| c.look.accent.clone()).as_deref(), Some("#ff0000"));
    }

    #[test]
    fn an_invalid_file_is_rejected_and_the_state_in_use_is_untouched() {
        let dir = Scratch::new();
        let mut inp = inputs();
        dir.replace(&doc(r#"{"kind":"clock"},{"kind":"apple"},{"kind":"command","id":"a","exec":"echo a"}"#, "{}"));
        apply(&mut inp, load(&dir.file()).expect("valid"));
        let (items, specs, cfg) = (inp.items.clone(), inp.live.command_specs(), inp.live.config().cloned());
        // the caller applies only an Ok reading (`App::settings_changed`): an Err changes nothing
        for bad in ["{", "[]", "", r#"{"look": {"text_scale": "wide"}}"#] {
            dir.replace(bad);
            assert!(load(&dir.file()).is_err(), "{bad}");
        }
        assert_eq!((inp.items, inp.live.command_specs(), inp.live.config().cloned()), (items, specs, cfg));
    }

    /// The loop data of the watch tests: how many times the timer fired.
    #[derive(Default)]
    struct Probe {
        debounce: Debounce,
        fired: u32,
    }

    fn run_for(event_loop: &mut calloop::EventLoop<'static, Probe>, probe: &mut Probe, ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            event_loop.dispatch(Some(Duration::from_millis(20)), probe).expect("dispatch");
        }
    }

    #[test]
    fn a_rename_over_the_file_fires_once_after_the_debounce() {
        let dir = Scratch::new();
        dir.replace("{}");
        let mut event_loop: calloop::EventLoop<'static, Probe> = calloop::EventLoop::try_new().expect("loop");
        watch(&event_loop.handle(), &dir.file(), |p| &mut p.debounce, |p| p.fired += 1).expect("watch");
        let mut probe = Probe::default();
        // a burst of three replacements inside the window is ONE firing, and not before the window has passed
        for _ in 0..3 {
            dir.replace("{}");
            run_for(&mut event_loop, &mut probe, 50);
        }
        assert_eq!(probe.fired, 0, "the timer restarts with every event");
        run_for(&mut event_loop, &mut probe, DEBOUNCE_MS + 400);
        assert_eq!(probe.fired, 1);
        // a deletion is an event too (the way back to the built-in panel)
        std::fs::remove_file(dir.file()).expect("rm");
        run_for(&mut event_loop, &mut probe, DEBOUNCE_MS + 400);
        assert_eq!(probe.fired, 2);
    }

    #[test]
    fn moving_the_file_away_fires_after_the_debounce() {
        let dir = Scratch::new();
        dir.replace("{}");
        let mut event_loop: calloop::EventLoop<'static, Probe> = calloop::EventLoop::try_new().expect("loop");
        watch(&event_loop.handle(), &dir.file(), |p| &mut p.debounce, |p| p.fired += 1).expect("watch");
        let mut probe = Probe::default();
        run_for(&mut event_loop, &mut probe, DEBOUNCE_MS + 100);
        assert_eq!(probe.fired, 0);

        // moving panel.json away (mv panel.json panel.json.bak)
        let bak = dir.0.join("panel.json.bak");
        std::fs::rename(dir.file(), &bak).expect("rename away");
        run_for(&mut event_loop, &mut probe, DEBOUNCE_MS + 400);
        assert_eq!(probe.fired, 1, "moving the file away must fire an event");
    }

    #[test]
    fn other_files_of_the_directory_do_not_fire() {
        let dir = Scratch::new();
        let mut event_loop: calloop::EventLoop<'static, Probe> = calloop::EventLoop::try_new().expect("loop");
        watch(&event_loop.handle(), &dir.file(), |p| &mut p.debounce, |p| p.fired += 1).expect("watch");
        let mut probe = Probe::default();
        std::fs::write(dir.0.join("panel.seq"), "1").expect("write");
        std::fs::write(dir.0.join("launchers.json"), "[]").expect("write");
        run_for(&mut event_loop, &mut probe, DEBOUNCE_MS + 300);
        assert_eq!(probe.fired, 0);
    }

    #[test]
    fn a_directory_that_cannot_be_made_is_an_error_not_a_panic() {
        let dir = Scratch::new();
        let event_loop: calloop::EventLoop<'static, Probe> = calloop::EventLoop::try_new().expect("loop");
        // a missing directory is made (P101(3)); a path under a regular FILE cannot be, and that is an error, not a panic
        std::fs::write(dir.0.join("afile"), b"x").expect("file");
        assert!(watch(&event_loop.handle(), &dir.0.join("afile/panel.json"), |p| &mut p.debounce, |p| p.fired += 1).is_err());
        assert!(watch(&event_loop.handle(), &dir.0.join("nope/panel.json"), |p| &mut p.debounce, |p| p.fired += 1).is_ok());
    }

    // ---- the layout OSD's files: one descriptor, two directories, whole names, no debounce ------------------------------------------

    const OSD_NAMES: &[&str] = &["sky-layout-input", "sky-layout", "active-screen"];

    fn rename_in(dir: &Path, name: &str, text: &str) {
        let tmp = dir.join(format!("{name}.tmp"));
        std::fs::write(&tmp, text).expect("write");
        std::fs::rename(&tmp, dir.join(name)).expect("rename");
    }

    #[test]
    fn watch_names_fires_at_once_for_a_rename_into_either_directory() {
        let dir = Scratch::new();
        let (run, genmon) = (dir.0.join("run"), dir.0.join("run/sky-genmon"));
        std::fs::create_dir_all(&genmon).expect("dirs");
        let mut event_loop: calloop::EventLoop<'static, Vec<String>> = calloop::EventLoop::try_new().expect("loop");
        watch_names(&event_loop.handle(), &[run.clone(), genmon.clone()], OSD_NAMES, |seen, name| seen.push(name.to_string())).expect("watch");
        let mut seen = Vec::new();
        let start = Instant::now();
        std::fs::write(run.join("x.tmp"), "1\nRU\n").expect("write");
        std::fs::rename(run.join("x.tmp"), run.join("sky-layout")).expect("rename");
        event_loop.dispatch(Some(Duration::from_millis(200)), &mut seen).expect("dispatch");
        assert_eq!(seen, vec!["sky-layout".to_string()], "one dispatch, no debounce");
        assert!(start.elapsed() < Duration::from_millis(DEBOUNCE_MS), "{:?}", start.elapsed());
        rename_in(&genmon, "active-screen", "DP-1\n");
        event_loop.dispatch(Some(Duration::from_millis(200)), &mut seen).expect("dispatch");
        assert_eq!(seen, vec!["sky-layout".to_string(), "active-screen".to_string()]);
    }

    #[test]
    fn watch_names_ignores_other_names_and_makes_missing_directories() {
        let dir = Scratch::new();
        let (run, genmon) = (dir.0.join("run"), dir.0.join("run/missing/sky-genmon"));
        std::fs::create_dir_all(&run).expect("dir");
        let mut event_loop: calloop::EventLoop<'static, Vec<String>> = calloop::EventLoop::try_new().expect("loop");
        watch_names(&event_loop.handle(), &[run.clone(), genmon.clone()], OSD_NAMES, |seen, name| seen.push(name.to_string())).expect("watch");
        assert!(genmon.is_dir(), "the missing directory was made");
        let mut seen = Vec::new();
        std::fs::write(run.join("sky-layout.tmp"), "1\nRU\n").expect("write");
        std::fs::write(genmon.join("active-screen.old"), "x").expect("write");
        let end = Instant::now() + Duration::from_millis(150);
        while Instant::now() < end {
            event_loop.dispatch(Some(Duration::from_millis(20)), &mut seen).expect("dispatch");
        }
        assert!(seen.is_empty(), "{seen:?}");
        rename_in(&genmon, "active-screen", "HDMI-A-1\n");
        event_loop.dispatch(Some(Duration::from_millis(200)), &mut seen).expect("dispatch");
        assert_eq!(seen, vec!["active-screen".to_string()], "the made directory is watched");
    }
}
