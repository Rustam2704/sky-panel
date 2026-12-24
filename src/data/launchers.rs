//! `~/.config/sky-desktop/launchers.json`: the pinned-launcher list of the dock, and its single writer (step 3.6, inventory DCK-002,
//! DCK-003, PJS-010, PJS-014 and the retiring G1-192..G1-205 of `sky-genmond:947-1034`).
//!
//! **Original.** Every dock keeps its list in `Plasmoid.configuration.launchers` (DOCK:74-75: `launcherList` of the TasksModel is
//! copied into the configuration when it changes); the list is a string list of libtaskmanager launcher URLs
//! (`launchertasksmodel.cpp:378-398`: `applications:<id>.desktop`, or `[<activity>,<activity>]\n<url>` for a launcher that belongs to
//! some activities only). `sky-genmond` read the docks' lists out of `plasma-org.kde.plasma.desktop-appletsrc`, mirrored the one that
//! changed into `launchers.json` (compact JSON array + `\n`, `os.replace` of `launchers.json.tmp`, directory 0700, NO lock, the file
//! read once and cached) and ran `sky-panel-apply --reconcile`, which injected the list into every dock (`sky-panel.js` 136-141).
//!
//! **Here.** The panel's dock owns the list; this module is the file: the format (byte-equal to what the Python writer produced), the
//! libtaskmanager list operations the dock needs (add / remove with activities, reorder; ported from the source at the 6.8.2 tag),
//! and the file protocol of the one writer:
//!
//! * a write is `flock(LOCK_EX)` on `launchers.json.lock`, read of the current file, the change, `launchers.json.tmp-sky-panel`
//!   written and `fsync`ed, `rename` over the target. A reader never sees a half file; two Rust writers never interleave;
//! * **the rule for the interim (two writers are possible until step 5.2 stops the genmond mirror):** the file is never overwritten
//!   from a stale picture. [`Store::update`] applies the change to what the file holds NOW (under the lock) and reports `external`
//!   when that differs from what the caller last saw; [`Store::set_if_unchanged`] writes a whole list only when the file still equals
//!   what the caller last saw, else it returns the newer content and writes nothing. genmond's own writer takes no lock and uses the
//!   other temporary name `launchers.json.tmp`, so its `os.replace` can still land between our read and our rename: the window is
//!   microseconds wide, and the end of it is step 5.2 (the mirror stops), not a lock the old code does not take;
//! * a file that is not a JSON array of strings is NOT overwritten and NOT left in the way either (owner 11.11, P3-7; the original
//!   raised `ValueError` and left it alone, so the dock stayed empty with no way to mend it): the store renames it to
//!   `launchers.json.broken` (one generation kept) and goes on with [`DEFAULT_LAUNCHERS`], see [`Store::settle`];
//! * the file is watched with inotify on its directory (no poll): an edit by anyone else is delivered as an [`Update`].
//!
//! Not copied from the original: the appletsrc parse (G1-192..G1-197) and "adopt the dock that changed" (G1-203): after the flip there
//! is no second copy of the list to reconcile.

use std::collections::{BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use rustix::event::{EventfdFlags, PollFd, PollFlags, eventfd, poll};
use rustix::fs::{FlockOperation, flock, inotify};
use serde_json::Value;

use crate::log;
use crate::settings::watch;

/// `NULL_UUID` (`launchertasksmodel_p.h:17`): "all activities".
pub const NULL_UUID: &str = "00000000-0000-0000-0000-000000000000";
/// The built-in list `sky-panel.js` passes to a dock that has none (`PJS:54`, `DCK-003`).
pub const DEFAULT_LAUNCHERS: [&str; 4] = [
    "applications:kitty.desktop",
    "applications:firefox-developer-edition.desktop",
    "applications:org.kde.dolphin.desktop",
    "applications:rustdesk.desktop",
];
/// The environment variable of the bench seam: operations applied once after the import (see [`parse_ops`]).
pub const OPS_ENV: &str = "SKY_BENCH_LAUNCHERS_OPS";

// ---------------------------------------------------------------------------------------------------------------
// Format: Python's `json.dump(list, separators=(",", ":"))` + "\n" (ensure_ascii), and `json.load` + the list-of-str check
// ---------------------------------------------------------------------------------------------------------------

fn push_py_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            // Python's ESCAPE_ASCII: everything outside ' '..='~' is \uXXXX (lower-case hex), above the BMP as a surrogate pair
            ' '..='~' => out.push(c),
            _ => {
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{u:04x}"));
                }
            }
        }
    }
    out.push('"');
}

/// The file text for a list: `json.dump(list, separators=(",", ":"))` then `"\n"` (`sky-genmond:1026-1028`).
pub fn dumps(list: &[String]) -> String {
    let mut out = String::from("[");
    for (i, s) in list.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_py_string(&mut out, s);
    }
    out.push_str("]\n");
    out
}

/// What the file holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// `FileNotFoundError`: no file (the original seeds it)
    Absent,
    /// not a JSON array of strings (`ValueError("invalid shared launcher list")` in the original); the text says why. The store
    /// hands this out only for a file it could not set aside (owner 11.11, P3-7), or for an unfinished write that is not yet a state.
    Invalid(String),
    List(Vec<String>),
}

impl State {
    /// The list, `[]` for a file that is absent or invalid (a dock then has nothing from the file).
    pub fn list(&self) -> &[String] {
        match self {
            State::List(l) => l,
            _ => &[],
        }
    }
}

/// `json.load(...)` and `isinstance(shared, list) and all(isinstance(item, str) ...)` of `sky-genmond:1001-1005`.
pub fn loads(bytes: &[u8]) -> State {
    let value: Value = match serde_json::from_slice(bytes) {
        Ok(v) => v,
        Err(e) => return State::Invalid(format!("json: {e}")),
    };
    let Value::Array(items) = value else { return State::Invalid("not a list".into()) };
    let mut list = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Value::String(s) => list.push(s),
            _ => return State::Invalid("an item is not a string".into()),
        }
    }
    State::List(list)
}

// ---------------------------------------------------------------------------------------------------------------
// One launcher entry and the list operations of libtaskmanager (launchertasksmodel.cpp / launchertasksmodel_p.h at the 6.8.2 tag)
// ---------------------------------------------------------------------------------------------------------------

/// `isOnAllActivities`: an empty set or one that contains the null UUID.
pub fn on_all(activities: &[String]) -> bool {
    activities.is_empty() || activities.iter().any(|a| a == NULL_UUID)
}

/// `isValidLauncherUrl` (`launchertasksmodel_p.h:19-34`) for the schemes the dock uses: `applications:`, `preferred:` and `file:`.
/// Not ported: `preferred:` is valid only when `defaultApplication()` resolves (KService), here it is accepted.
pub fn valid_url(url: &str) -> bool {
    !url.is_empty() && (url.starts_with("applications:") || url.starts_with("preferred:") || url.starts_with("file:"))
}

/// `QUrl::adjusted(RemoveQuery)` as text (the fragment stays): the key of `launcherUrlsMatch(a, b, IgnoreQueryItems)`.
/// Not ported: `launcherUrlsMatch` also resolves a local `.desktop` file to its `applications:` id through KService; here two
/// URLs match when they are the same text apart from the query.
pub fn without_query(url: &str) -> String {
    match url.find('?') {
        None => url.to_string(),
        Some(q) => match url[q..].find('#') {
            Some(h) => format!("{}{}", &url[..q], &url[q + h..]),
            None => url[..q].to_string(),
        },
    }
}

/// One serialised launcher: `<url>` (all activities) or `[<activity>,...]\n<url>` (`deserializeLauncher`, `launcherList`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub url: String,
    /// empty = all activities (a stored null UUID is the same)
    pub activities: Vec<String>,
}

impl Entry {
    /// `deserializeLauncher`: a leading `[` with a `]\n` after a NON-EMPTY activity list; anything else is a plain URL
    /// (the "old format": the whole text is the URL).
    pub fn parse(s: &str) -> Entry {
        if let Some(rest) = s.strip_prefix('[')
            && let Some(end) = rest.find("]\n")
        {
            let activities: Vec<String> = rest[..end].split(',').filter(|a| !a.is_empty()).map(String::from).collect();
            if !activities.is_empty() {
                return Entry { url: rest[end + 2..].to_string(), activities };
            }
        }
        Entry { url: s.to_string(), activities: Vec::new() }
    }

    /// `LauncherTasksModel::launcherList`: the plain URL when on all activities, else `[a,b]\n<url>`.
    pub fn serialise(&self) -> String {
        if on_all(&self.activities) { self.url.clone() } else { format!("[{}]\n{}", self.activities.join(","), self.url) }
    }

    /// The activity set as `Private` stores it: `{NULL}` for "all".
    fn set(&self) -> BTreeSet<String> {
        if on_all(&self.activities) { BTreeSet::from([NULL_UUID.to_string()]) } else { self.activities.iter().cloned().collect() }
    }
}

/// `Private::setActivitiesForLauncher`: a set as big as the list of known activities means "all".
fn collapse(set: BTreeSet<String>, known: &[String]) -> Vec<String> {
    if set.len() == known.len() { vec![NULL_UUID.to_string()] } else { set.into_iter().collect() }
}

fn position(list: &[String], url: &str) -> Option<usize> {
    let key = without_query(url);
    list.iter().position(|s| without_query(&Entry::parse(s).url) == key)
}

/// `requestAddLauncherToActivities(url, activities)` (`launchertasksmodel.cpp:~172-226`) on the serialised list. `activities` =
/// `[NULL_UUID]` is `requestAddLauncher`. `known` = the activities that exist (KActivities); pass `&[]` when unknown. True when the
/// list changed.
pub fn add(list: &mut Vec<String>, url: &str, activities: &[&str], known: &[String]) -> bool {
    if !valid_url(url) {
        return false;
    }
    let wanted: Vec<String> = activities.iter().map(|a| a.to_string()).collect();
    if let Some(row) = position(list, url) {
        let existing = Entry::parse(&list[row]);
        let now: BTreeSet<String> = if on_all(&wanted) {
            BTreeSet::from([NULL_UUID.to_string()])
        } else if on_all(&existing.activities) {
            wanted.iter().cloned().collect()
        } else {
            wanted.iter().cloned().chain(existing.activities.iter().cloned()).collect()
        };
        if now == existing.set() {
            return false;
        }
        list[row] = Entry { url: existing.url, activities: collapse(now, known) }.serialise();
        return true;
    }
    let set: BTreeSet<String> = if on_all(&wanted) { BTreeSet::from([NULL_UUID.to_string()]) } else { wanted.into_iter().collect() };
    list.push(Entry { url: url.to_string(), activities: collapse(set, known) }.serialise());
    true
}

/// `requestRemoveLauncherFromActivities(url, activities)` (`launchertasksmodel.cpp:~228-298`). `[NULL_UUID]` is
/// `requestRemoveLauncher`. Removing one activity from a launcher that is on all of them needs `known` (the original asks
/// KActivities); with `known` empty that branch changes nothing, like a machine with no activities.
pub fn remove(list: &mut Vec<String>, url: &str, activities: &[&str], known: &[String]) -> bool {
    let wanted: Vec<String> = activities.iter().map(|a| a.to_string()).collect();
    let key = without_query(url);
    for row in 0..list.len() {
        let entry = Entry::parse(&list[row]);
        if without_query(&entry.url) != key {
            continue;
        }
        let mut now = BTreeSet::new();
        let (mut gone, mut update) = (false, false);
        if on_all(&entry.activities) {
            if on_all(&wanted) {
                gone = true;
            } else {
                for activity in known {
                    if wanted.contains(activity) {
                        update = true;
                    } else {
                        now.insert(activity.clone());
                    }
                }
            }
        } else if on_all(&wanted) {
            gone = true;
        } else {
            for activity in &entry.activities {
                if !wanted.contains(activity) {
                    now.insert(activity.clone());
                }
            }
            if now.is_empty() {
                gone = true;
            } else {
                update = true;
            }
        }
        if gone {
            list.remove(row);
            return true;
        }
        if update {
            list[row] = Entry { url: entry.url, activities: collapse(now, known) }.serialise();
            return true;
        }
    }
    false
}

/// A reorder: `QList::move(from, to)` (`to` is the index in the resulting list). False for equal or out-of-range indices.
pub fn move_to(list: &mut Vec<String>, from: usize, to: usize) -> bool {
    if from == to || from >= list.len() || to >= list.len() {
        return false;
    }
    let item = list.remove(from);
    list.insert(to, item);
    true
}

/// `setLauncherList` (`launchertasksmodel.cpp:403-470`) on a stored list: launchers with an invalid URL are dropped, duplicates
/// (same URL apart from the query) are merged with the union of their activities (all wins), activities that do not exist are
/// removed and a launcher left with none is dropped. `known = None`: the activities are not known, the activity lists are kept
/// as they are. The file itself keeps its entries untouched; this is the picture the dock shows.
pub fn load_list(list: &[String], known: Option<&[String]>) -> Vec<Entry> {
    let mut order: Vec<Entry> = Vec::new();
    for text in list {
        let parsed = Entry::parse(text);
        if !valid_url(&parsed.url) {
            continue;
        }
        let activities: Vec<String> = if on_all(&parsed.activities) {
            vec![NULL_UUID.to_string()]
        } else if let Some(known) = known {
            let valid: Vec<String> = parsed.activities.iter().filter(|a| known.contains(a)).cloned().collect();
            if valid.is_empty() {
                continue;
            }
            valid
        } else {
            parsed.activities.clone()
        };
        let key = without_query(&parsed.url);
        match order.iter_mut().find(|e| without_query(&e.url) == key) {
            None => order.push(Entry { url: parsed.url, activities }),
            Some(e) => {
                if e.activities == [NULL_UUID] {
                } else if activities == [NULL_UUID] {
                    e.activities = activities;
                } else {
                    for a in activities {
                        if !e.activities.contains(&a) {
                            e.activities.push(a);
                        }
                    }
                }
            }
        }
    }
    order
}

// ---------------------------------------------------------------------------------------------------------------
// The file and its single writer
// ---------------------------------------------------------------------------------------------------------------

/// The files of the item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    /// `${XDG_CONFIG_HOME or ~/.config}/sky-desktop/launchers.json` (genmond:46: an EMPTY `XDG_CONFIG_HOME` falls back too)
    pub file: PathBuf,
}

impl Paths {
    pub fn from_env(env: &dyn Fn(&str) -> Option<String>) -> Paths {
        let home = env("HOME").filter(|h| !h.is_empty()).map_or_else(|| PathBuf::from("/"), PathBuf::from);
        let config = env("XDG_CONFIG_HOME").filter(|c| !c.is_empty()).map_or_else(|| home.join(".config"), PathBuf::from);
        Paths { file: config.join("sky-desktop").join("launchers.json") }
    }

    pub fn new(file: PathBuf) -> Paths {
        Paths { file }
    }

    fn dir(&self) -> &Path {
        self.file.parent().unwrap_or_else(|| Path::new("."))
    }

    fn sibling(&self, suffix: &str) -> PathBuf {
        let mut s: OsString = self.file.clone().into_os_string();
        s.push(suffix);
        PathBuf::from(s)
    }

    /// The writers' lock (flock). Not one of genmond's files.
    pub fn lock(&self) -> PathBuf {
        self.sibling(".lock")
    }

    /// Our temporary file. genmond writes `launchers.json.tmp`; the two never share a name.
    pub fn tmp(&self) -> PathBuf {
        self.sibling(".tmp-sky-panel")
    }
}

/// Why a write did not happen.
#[derive(Debug)]
pub enum WriteError {
    /// the file is not a JSON array of strings and could not be renamed to `launchers.json.broken`: left in place (the text says why)
    Invalid(String),
    /// [`Store::set_if_unchanged`]: the file is not what the caller saw; this is what it holds now; nothing was written
    Conflict(State),
    Io(io::Error),
}

impl From<io::Error> for WriteError {
    fn from(e: io::Error) -> WriteError {
        WriteError::Io(e)
    }
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WriteError::Invalid(why) => write!(f, "launchers.json is not a list of strings ({why}) and could not be set aside; left in place"),
            WriteError::Conflict(_) => write!(f, "launchers.json changed under us; nothing written"),
            WriteError::Io(e) => write!(f, "{e}"),
        }
    }
}

/// The result of a write that went through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Committed {
    /// the list the file holds now
    pub list: Vec<String>,
    /// false when the change was a no-op on the current file (nothing was written)
    pub wrote: bool,
    /// the file differed from what the caller had seen before this write (somebody else wrote it): the change was applied on top
    /// of THEIR content
    pub external: bool,
}

fn lock_ignore_poison<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The file with its lock and the memory of what its consumer last saw (`delivered`): the base of the stale-write check.
#[derive(Debug)]
pub struct Store {
    paths: Paths,
    delivered: Mutex<Option<State>>,
}

fn read_state(path: &Path) -> io::Result<State> {
    match fs::read(path) {
        Ok(bytes) => Ok(loads(&bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(State::Absent),
        Err(e) => Err(e),
    }
}

impl Store {
    pub fn new(paths: Paths) -> Store {
        Store { paths, delivered: Mutex::new(None) }
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    /// The import at start (G1-201): the file as it is; remembered as what the consumer has seen. A file that is not a list of strings
    /// (a read error too) is set aside and the default set comes instead (owner 11.11, P3-7, [`Store::settle`]).
    pub fn import(&self) -> State {
        let state = read_state(&self.paths.file).unwrap_or_else(|e| State::Invalid(format!("read: {e}")));
        let state = self.settle(state);
        *lock_ignore_poison(&self.delivered) = Some(state.clone());
        state
    }

    /// Read the file again; `Some` when it differs from what the consumer last saw (then it counts as seen).
    ///
    /// `writer_done` = the event that woke us was a `CLOSE_WRITE` of the file. A 0-byte file read after any OTHER event is an in-place
    /// writer caught between its `O_TRUNC` open and its first `write` (P116, strace: 11 µs window after a `MOVED_TO`); its `CLOSE_WRITE`
    /// follows and brings the content, so that read is not a state of the file and is left to it. A 0-byte file at `CLOSE_WRITE` is what
    /// the writer meant: a broken file like any other (owner 11.11, P3-7). A file that is not a list of strings is set aside only when
    /// `writer_done`, and the default set is what is delivered; at any other event it is reported as `Invalid` as it was found (an
    /// unfinished write is not a broken file) and the `CLOSE_WRITE` that follows decides.
    pub fn refresh(&self, writer_done: bool) -> Option<State> {
        self.read_now(writer_done).and_then(|state| self.accept(state, writer_done))
    }

    /// The first half of [`Store::refresh`]: the file as read now, nothing settled or delivered; `None` for the 0-byte read of a
    /// writer in progress. The worker checks that no write raced the read before it calls [`Store::accept`].
    fn read_now(&self, writer_done: bool) -> Option<State> {
        match fs::read(&self.paths.file) {
            Ok(b) if b.is_empty() && !writer_done => None,
            Ok(b) => Some(loads(&b)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Some(State::Absent),
            Err(e) => Some(State::Invalid(format!("read: {e}"))),
        }
    }

    /// The second half of [`Store::refresh`]: a final `Invalid` is settled when `writer_done`, then the state is delivered if new.
    fn accept(&self, state: State, writer_done: bool) -> Option<State> {
        let state = if writer_done { self.settle(state) } else { state };
        self.deliver(state)
    }

    /// `Some(state)` when it differs from what the consumer last saw (then it counts as seen).
    fn deliver(&self, state: State) -> Option<State> {
        let mut delivered = lock_ignore_poison(&self.delivered);
        if delivered.as_ref() == Some(&state) {
            return None;
        }
        *delivered = Some(state.clone());
        Some(state)
    }

    /// What the consumer last saw.
    pub fn seen(&self) -> Option<State> {
        lock_ignore_poison(&self.delivered).clone()
    }

    fn lock_file(&self) -> io::Result<File> {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(self.paths.dir())?;
        let file = OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(self.paths.lock())?;
        flock(&file, FlockOperation::LockExclusive)?;
        Ok(file)
    }

    /// The temporary file, `fsync`ed, then the rename. With `announce`, `delivered` is set BEFORE the rename so that the watcher, which
    /// wakes on the rename, finds the file equal to what the consumer has been given and says nothing about our own write. Without it
    /// (the default set written by [`Store::settle`]) the consumer has been given nothing yet and the caller delivers the state.
    fn replace(&self, list: &[String], announce: bool) -> io::Result<()> {
        let tmp = self.paths.tmp();
        let text = dumps(list);
        let mut out = OpenOptions::new().create(true).truncate(true).write(true).mode(0o644).open(&tmp)?;
        out.write_all(text.as_bytes())?;
        out.sync_all()?;
        drop(out);
        let previous = announce.then(|| lock_ignore_poison(&self.delivered).replace(State::List(list.to_vec())));
        if let Err(e) = fs::rename(&tmp, &self.paths.file) {
            if let Some(previous) = previous {
                *lock_ignore_poison(&self.delivered) = previous;
            }
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(())
    }

    /// The built-in list a dock shows when the file has none (`DCK-003`).
    fn defaults() -> Vec<String> {
        DEFAULT_LAUNCHERS.iter().map(|s| s.to_string()).collect()
    }

    /// The place of the broken file: `launchers.json.broken`, one generation (an older one is replaced).
    fn broken(&self) -> PathBuf {
        self.paths.sibling(".broken")
    }

    /// Owner 11.11, P3-7: move the file that is not a list of strings out of the way. The CALLER HOLDS THE FILE LOCK. True when it
    /// is gone from its place; false (the file stays, nothing is deleted) when the rename failed, with the reason in the journal.
    fn set_aside(&self, why: &str) -> bool {
        let kept = self.broken();
        match fs::rename(&self.paths.file, &kept) {
            Ok(()) => {
                log::error("launchers-set-aside", &[("kept", &kept.display().to_string()), ("why", why)]);
                true
            }
            Err(e) => {
                log::error("launchers-set-aside-failed", &[("kept", &kept.display().to_string()), ("why", why), ("error", &e.to_string())]);
                false
            }
        }
    }

    /// The file as it is NOW; the CALLER HOLDS THE FILE LOCK. This is the one place where a file that is not a list of strings stops
    /// being one (owner 11.11, P3-7): it is set aside and the default set is written in its place, so the file "was absent and got the
    /// default set" and the state is `List(defaults)`. Not set aside (the rename failed): still `Invalid`. Set aside but the default
    /// set could not be written: `Absent`, which is true (the consumer's own `ensure` path then seeds it).
    fn read_settled(&self) -> State {
        let state = read_state(&self.paths.file).unwrap_or_else(|e| State::Invalid(format!("read: {e}")));
        let State::Invalid(why) = &state else { return state };
        if !self.set_aside(why) {
            return state;
        }
        let defaults = Store::defaults();
        match self.replace(&defaults, false) {
            Ok(()) => State::List(defaults),
            Err(e) => {
                log::error("launchers-seed-failed", &[("error", &e.to_string())]);
                State::Absent
            }
        }
    }

    /// `state` was read without the lock. When it is a final `Invalid`, take the lock and settle the file as it is now (it may have
    /// been rewritten in between); any other state is returned as it is.
    fn settle(&self, state: State) -> State {
        if !matches!(state, State::Invalid(_)) {
            return state;
        }
        match self.lock_file() {
            Ok(_lock) => self.read_settled(),
            Err(e) => {
                log::error("launchers-set-aside-failed", &[("error", &e.to_string())]);
                state
            }
        }
    }

    /// `G1-202` / `G1-204`: the file is created from `seed` when it is absent, and written even when nothing differs. An existing
    /// file is not touched here (a broken one is set aside by the reads, [`Store::settle`], owner 11.11, P3-7). True when this call
    /// created it.
    pub fn ensure(&self, seed: &[String]) -> Result<bool, WriteError> {
        let _lock = self.lock_file()?;
        match read_state(&self.paths.file)? {
            State::Absent => {
                self.replace(seed, true)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Change the list the file holds NOW: `change` gets it and says whether it changed it. A file that is absent counts as
    /// the default set, which is what the dock shows then (and is created when `change` changes it). `external` tells that the file was not what the caller had seen. A file that is
    /// not a list of strings is set aside first and `change` works on the default set (owner 11.11, P3-7); `Invalid` only when it
    /// could not be set aside.
    pub fn update(&self, change: impl FnOnce(&mut Vec<String>) -> bool) -> Result<Committed, WriteError> {
        let _lock = self.lock_file()?;
        let current = self.read_settled();
        if let State::Invalid(why) = &current {
            return Err(WriteError::Invalid(why.clone()));
        }
        let external = self.seen().as_ref() != Some(&current);
        // no file yet: the dock shows the built-in list, and that is the list the change is made to
        let mut list = if matches!(current, State::Absent) { Store::defaults() } else { current.list().to_vec() };
        if !change(&mut list) {
            return Ok(Committed { list, wrote: false, external });
        }
        self.replace(&list, true)?;
        Ok(Committed { list, wrote: true, external })
    }

    /// Write a whole list (what a drag-reorder or the TasksModel's `launcherList` produces) only if the file still equals what the
    /// consumer last saw. Otherwise nothing is written and the newer content comes back as `Conflict`. A file that is not a list of
    /// strings is set aside first and counts as the default set it was replaced with (owner 11.11, P3-7): a caller that saw the broken
    /// file gets `Conflict(List(defaults))`.
    pub fn set_if_unchanged(&self, new: &[String]) -> Result<Committed, WriteError> {
        let _lock = self.lock_file()?;
        let current = self.read_settled();
        if self.seen().as_ref() != Some(&current) {
            return Err(WriteError::Conflict(current));
        }
        match &current {
            State::Invalid(why) => return Err(WriteError::Invalid(why.clone())),
            State::List(l) if l == new => return Ok(Committed { list: new.to_vec(), wrote: false, external: false }),
            _ => {}
        }
        self.replace(new, true)?;
        Ok(Committed { list: new.to_vec(), wrote: true, external: false })
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The watcher: import at start, then every edit by somebody else, with no poll
// ---------------------------------------------------------------------------------------------------------------

/// Where an [`Update`] came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// the import at start
    Start,
    /// somebody else wrote the file (genmond's mirror until 5.2, the owner's editor, `sky-panel-apply`)
    External,
    /// a dock write completed on the launcher worker
    Own { op: &'static str },
}

impl Origin {
    pub fn name(&self) -> &'static str {
        match self {
            Origin::Start => "start",
            Origin::External => "external",
            Origin::Own { .. } => "own",
        }
    }
}

/// A fact for the dock: the file holds this now.
#[derive(Debug)]
pub struct Update {
    pub origin: Origin,
    pub state: State,
    /// Present for a queued dock write, including conflicts and write errors.
    pub result: Option<Result<Committed, WriteError>>,
}

enum Request {
    Pin(String),
    Unpin(String),
    Reorder(Vec<String>),
}

/// The worker: one thread asleep in `poll(2)` on an inotify descriptor of the file's directory and an eventfd.
pub struct Handle {
    store: Arc<Store>,
    requests: Arc<Mutex<VecDeque<Request>>>,
    wake: Arc<OwnedFd>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Handle {
    fn enqueue(&self, request: Request) {
        lock_ignore_poison(&self.requests).push_back(request);
        let _ = rustix::io::write(&*self.wake, &1u64.to_ne_bytes());
    }

    /// Queue a dock pin without waiting for the file lock or its write.
    pub fn queue_pin(&self, url: &str) {
        self.enqueue(Request::Pin(url.to_string()));
    }

    /// Queue a dock unpin without waiting for the file lock or its write.
    pub fn queue_unpin(&self, url: &str) {
        self.enqueue(Request::Unpin(url.to_string()));
    }

    /// Queue a dock reorder, preserving the store's stale-list conflict rule.
    pub fn queue_reorder(&self, list: Vec<String>) {
        self.enqueue(Request::Reorder(list));
    }

    /// The file protocol (the dock's writes go through it).
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Pin: `add(url, [NULL])`.
    pub fn add(&self, url: &str, known: &[String]) -> Result<Committed, WriteError> {
        self.store.update(|l| add(l, url, &[NULL_UUID], known))
    }

    /// Pin for some activities only.
    pub fn add_to(&self, url: &str, activities: &[&str], known: &[String]) -> Result<Committed, WriteError> {
        self.store.update(|l| add(l, url, activities, known))
    }

    /// Unpin: `remove(url, [NULL])`.
    pub fn remove(&self, url: &str, known: &[String]) -> Result<Committed, WriteError> {
        self.store.update(|l| remove(l, url, &[NULL_UUID], known))
    }

    /// Unpin from some activities only.
    pub fn remove_from(&self, url: &str, activities: &[&str], known: &[String]) -> Result<Committed, WriteError> {
        self.store.update(|l| remove(l, url, activities, known))
    }

    /// Reorder.
    pub fn move_to(&self, from: usize, to: usize) -> Result<Committed, WriteError> {
        self.store.update(|l| move_to(l, from, to))
    }

    /// End the thread and wait for it.
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = rustix::io::write(&*self.wake, &1u64.to_ne_bytes());
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = rustix::io::write(&*self.wake, &1u64.to_ne_bytes());
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// What the drained events said about the list file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Hit {
    /// an event named the file
    any: bool,
    /// one of them was `CLOSE_WRITE`: a writer that had the file open for writing is done with it
    closed: bool,
    /// the last of them was a `MODIFY`: an in-place writer has truncated or written the file and not closed it yet, so the file is
    /// not a state of anybody's; its `CLOSE_WRITE` follows and is read instead (P256: a read between the writer's `write` and its
    /// `close` gave `Invalid` for a list that was settled into the default set a moment later)
    writing: bool,
    /// another directory may stand at the watched path now ([`watch::replaced`])
    replaced: bool,
}

/// Drain the inotify descriptor; which events concerned the list file `name` or its directory.
fn drain_inotify(fd: &OwnedFd, dir: &Path, name: &str) -> Hit {
    let mut hit = Hit::default();
    let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
    let mut reader = inotify::Reader::new(fd, &mut buf);
    while let Ok(ev) = reader.next() {
        hit.replaced |= watch::replaced(&ev, dir);
        if ev.file_name().and_then(|n| n.to_str().ok()).is_some_and(|n| n == name) {
            hit.any = true;
            let flags = ev.events();
            if flags.contains(inotify::ReadFlags::CLOSE_WRITE) {
                hit.closed = true;
            }
            // a MODIFY opens a write; the writer's close, or a rename / delete that puts another file (or none) at the name, ends it
            hit.writing = flags.contains(inotify::ReadFlags::MODIFY);
        }
    }
    hit
}

/// What the worker watches in the file's directory. Not CREATE: an in-place writer opens (empty file), writes, closes; MODIFY says
/// such a writer is at work (its truncate and its writes), and the list is read at its CLOSE_WRITE, never in between. A write by
/// rename arrives as MOVED_TO.
const WATCH: inotify::WatchFlags = inotify::WatchFlags::CLOSE_WRITE
    .union(inotify::WatchFlags::MODIFY)
    .union(inotify::WatchFlags::MOVED_TO)
    .union(inotify::WatchFlags::DELETE)
    .union(inotify::WatchFlags::MOVED_FROM)
    .union(inotify::WatchFlags::DELETE_SELF)
    .union(inotify::WatchFlags::MOVE_SELF);

/// Make the directory (0700, like the original's `makedirs`) and watch it.
fn watch_dir(ino: &OwnedFd, dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    inotify::add_watch(ino, dir, WATCH)?;
    Ok(())
}

/// Start the worker. `notify` gets the import at once (`Origin::Start`) and then every change by somebody else. The directory is
/// created (0700, like the original's `makedirs`) and watched BEFORE the first read, so a write cannot fall between.
pub fn spawn(paths: Paths, notify: Box<dyn Fn(Update) + Send>) -> io::Result<Handle> {
    let ino = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
    watch_dir(&ino, paths.dir())?;
    let wake = Arc::new(eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?);
    let stop = Arc::new(AtomicBool::new(false));
    let store = Arc::new(Store::new(paths));
    let requests = Arc::new(Mutex::new(VecDeque::new()));
    let (s, q, w, st) = (Arc::clone(&store), Arc::clone(&requests), Arc::clone(&wake), Arc::clone(&stop));
    let join = std::thread::Builder::new().name("launchers".into()).spawn(move || run(&s, &q, notify, &ino, &w, &st))?;
    Ok(Handle { store, requests, wake, stop, join: Some(join) })
}

/// Events wait on the inotify descriptor: something happened in the directory after the last drain.
fn pending(ino: &OwnedFd) -> bool {
    let mut fds = [PollFd::new(ino, PollFlags::IN)];
    matches!(poll(&mut fds, Some(&rustix::time::Timespec { tv_sec: 0, tv_nsec: 0 })), Ok(n) if n > 0)
}

fn run(store: &Store, requests: &Mutex<VecDeque<Request>>, notify: Box<dyn Fn(Update) + Send>, ino: &OwnedFd, wake: &OwnedFd, stop: &AtomicBool) {
    let name = file_name(&store.paths.file);
    notify(Update { origin: Origin::Start, state: store.import(), result: None });
    // a read that a newer event raced: the next drain reads again even when its events name other files (the event of the write
    // that raced the read may have been the last one for the list file); `closed` of the raced batch is carried with it
    let mut reread: Option<bool> = None;
    while !stop.load(Ordering::SeqCst) {
        let mut fds = [PollFd::new(ino, PollFlags::IN), PollFd::new(wake, PollFlags::IN)];
        match poll(&mut fds, None) {
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => {
                log::error("source-failed", &[("source", "launchers"), ("error", &e.to_string())]);
                return;
            }
        }
        if fds[1].revents().contains(PollFlags::IN) {
            let mut buf = [0u8; 8];
            let _ = rustix::io::read(wake, &mut buf);
        }
        // The queue's lock is taken only to pop: in `while let` the guard of the condition would live through the body, and a
        // request waits for `launchers.json.lock` there, so a pin queued meanwhile (the event loop) blocked behind a lock that
        // another process held (seen as the test `queued_requests_execute_in_order` hanging).
        loop {
            let next = lock_ignore_poison(requests).pop_front();
            let Some(request) = next else { break };
            let (op, result) = match request {
                Request::Pin(url) => ("pin", store.update(|list| add(list, &url, &[NULL_UUID], &[]))),
                Request::Unpin(url) => ("unpin", store.update(|list| remove(list, &url, &[NULL_UUID], &[]))),
                Request::Reorder(list) => ("reorder", store.set_if_unchanged(&list)),
            };
            let state = match &result {
                Ok(committed) => State::List(committed.list.clone()),
                Err(WriteError::Conflict(newer)) => newer.clone(),
                Err(_) => store.seen().unwrap_or(State::Absent),
            };
            if result.is_ok() || matches!(result, Err(WriteError::Conflict(_))) {
                store.deliver(state.clone());
            }
            notify(Update { origin: Origin::Own { op }, state, result: Some(result) });
        }
        if fds[0].revents().contains(PollFlags::IN) {
            let mut hit = drain_inotify(ino, store.paths.dir(), &name);
            if hit.replaced {
                // the directory at the path is another one now (or none): that one is watched, and what it holds is read
                if let Err(e) = watch::follow(ino, store.paths.dir(), WATCH, false) {
                    log::error("source-failed", &[("source", "launchers"), ("error", &e.to_string())]);
                }
                (hit.any, hit.closed, hit.writing) = (true, true, false);
            }
            if hit.writing {
                // the writer's CLOSE_WRITE brings the content
                reread = None;
                continue;
            }
            let closed = hit.closed || reread.unwrap_or(false);
            if !hit.any && reread.is_none() {
                continue;
            }
            reread = None;
            let Some(state) = store.read_now(closed) else { continue };
            if pending(ino) {
                // a write (or another event) came while the file was read: the read may be half of it
                reread = Some(closed);
                continue;
            }
            if let Some(state) = store.accept(state, closed) {
                notify(Update { origin: Origin::External, state, result: None });
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Log lines (the bench reads them) and the bench seam
// ---------------------------------------------------------------------------------------------------------------

/// `event=launchers-model origin=<start|external> state=<list|absent|invalid> count=<n> entries=<a|b|...>`
pub fn log_update(update: &Update) {
    let (state, why) = match &update.state {
        State::Absent => ("absent", String::new()),
        State::Invalid(why) => ("invalid", why.clone()),
        State::List(_) => ("list", String::new()),
    };
    let list = update.state.list();
    log::event(
        if matches!(update.state, State::Invalid(_)) { log::Level::Warn } else { log::Level::Info },
        "launchers-model",
        &[
            ("origin", update.origin.name()),
            ("state", state),
            ("count", &list.len().to_string()),
            ("entries", &list.join("|").replace('\n', "\\n")),
            ("why", &why),
        ],
    );
}

/// `event=launchers-write op=<..> wrote=<bool> external=<bool> count=<n>` or `event=launchers-write-failed`.
pub fn log_write(op: &str, result: &Result<Committed, WriteError>) {
    match result {
        Ok(c) => log::event(
            log::Level::Info,
            "launchers-write",
            &[
                ("op", op),
                ("wrote", &c.wrote.to_string()),
                ("external", &c.external.to_string()),
                ("count", &c.list.len().to_string()),
                ("entries", &c.list.join("|").replace('\n', "\\n")),
            ],
        ),
        Err(e) => log::event(log::Level::Warn, "launchers-write-failed", &[("op", op), ("error", &e.to_string())]),
    }
}

/// One operation of the bench seam.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    /// `known:<a>,<b>`: the activities that exist for the operations after it
    Known(Vec<String>),
    Add(String),
    AddTo(Vec<String>, String),
    Remove(String),
    RemoveFrom(Vec<String>, String),
    Move(usize, usize),
}

/// The bench seam `SKY_BENCH_LAUNCHERS_OPS`: `;`-separated `add:<url>`, `addto:<a,b>:<url>`, `remove:<url>`, `removefrom:<a,b>:<url>`,
/// `move:<from>:<to>`, `known:<a,b,c>`. Nothing in the product sets it; the bench uses it to make the panel write (the dock that
/// will do it is step 3.2).
pub fn parse_ops(text: &str) -> Result<Vec<Op>, String> {
    let acts = |s: &str| s.split(',').filter(|a| !a.is_empty()).map(String::from).collect::<Vec<_>>();
    let mut ops = Vec::new();
    for part in text.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let (name, rest) = part.split_once(':').ok_or_else(|| format!("no ':' in {part:?}"))?;
        let op = match name {
            "known" => Op::Known(acts(rest)),
            "add" => Op::Add(rest.to_string()),
            "remove" => Op::Remove(rest.to_string()),
            "addto" | "removefrom" => {
                let (a, url) = rest.split_once(':').ok_or_else(|| format!("{name}: need <activities>:<url>"))?;
                if name == "addto" { Op::AddTo(acts(a), url.to_string()) } else { Op::RemoveFrom(acts(a), url.to_string()) }
            }
            "move" => {
                let (a, b) = rest.split_once(':').ok_or_else(|| "move: need <from>:<to>".to_string())?;
                Op::Move(a.parse().map_err(|_| format!("move: bad index {a:?}"))?, b.parse().map_err(|_| format!("move: bad index {b:?}"))?)
            }
            other => return Err(format!("unknown operation {other:?}")),
        };
        ops.push(op);
    }
    Ok(ops)
}

/// Run parsed operations in order against the store; one `launchers-write` line each. Returns the number that failed.
pub fn run_ops(handle: &Handle, ops: &[Op]) -> usize {
    let mut known: Vec<String> = Vec::new();
    let mut failed = 0;
    for op in ops {
        let (label, result) = match op {
            Op::Known(k) => {
                known.clone_from(k);
                continue;
            }
            Op::Add(u) => (format!("add:{u}"), handle.add(u, &known)),
            Op::AddTo(a, u) => (format!("addto:{}:{u}", a.join(",")), handle.add_to(u, &a.iter().map(String::as_str).collect::<Vec<_>>(), &known)),
            Op::Remove(u) => (format!("remove:{u}"), handle.remove(u, &known)),
            Op::RemoveFrom(a, u) => (format!("removefrom:{}:{u}", a.join(",")), handle.remove_from(u, &a.iter().map(String::as_str).collect::<Vec<_>>(), &known)),
            Op::Move(a, b) => (format!("move:{a}:{b}"), handle.move_to(*a, *b)),
        };
        if result.is_err() {
            failed += 1;
        }
        log_write(&label, &result);
    }
    failed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{self, Receiver};
    use std::time::Duration;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|i| i.to_string()).collect()
    }

    const A: &str = "11111111-2222-3333-4444-555555555555";
    const B: &str = "66666666-7777-8888-9999-aaaaaaaaaaaa";
    const C: &str = "cccccccc-dddd-eeee-ffff-000000000000";

    fn worker(name: &str, initial: &[String]) -> (crate::scratch::ScratchDir, Handle, Receiver<Update>) {
        let dir = crate::scratch::ScratchDir::new(name);
        let paths = Paths::new(dir.join("launchers.json"));
        fs::write(&paths.file, dumps(initial)).expect("seed");
        let (tx, rx) = mpsc::channel();
        let handle = spawn(paths, Box::new(move |update| tx.send(update).expect("receiver"))).expect("worker");
        let start = rx.recv_timeout(Duration::from_secs(5)).expect("start");
        assert!(matches!(start.origin, Origin::Start));
        assert_eq!(start.state, State::List(initial.to_vec()));
        (dir, handle, rx)
    }

    fn own(rx: &Receiver<Update>, op: &str) -> Update {
        let update = rx.recv_timeout(Duration::from_secs(5)).expect("write outcome");
        assert!(matches!(&update.origin, Origin::Own { op: actual, .. } if *actual == op), "{update:?}");
        update
    }

    #[test]
    fn queued_pin_is_written_and_reports_the_committed_list() {
        let initial = s(&["applications:a.desktop"]);
        let (dir, handle, rx) = worker("queued-pin", &initial);
        handle.queue_pin("applications:b.desktop");
        let update = own(&rx, "pin");
        let expected = s(&["applications:a.desktop", "applications:b.desktop"]);
        assert_eq!(update.state, State::List(expected.clone()));
        assert!(matches!(update.result, Some(Ok(Committed { wrote: true, .. }))));
        assert_eq!(fs::read_to_string(dir.join("launchers.json")).expect("file"), dumps(&expected));
        handle.stop();
    }

    #[test]
    fn queued_reorder_reports_a_newer_file_as_conflict() {
        let initial = s(&["applications:a.desktop", "applications:b.desktop"]);
        let (dir, handle, rx) = worker("queued-reorder-conflict", &initial);
        let lock = OpenOptions::new().create(true).truncate(false).write(true).open(handle.store().paths().lock()).expect("lock file");
        flock(&lock, FlockOperation::LockExclusive).expect("hold lock");
        handle.queue_reorder(s(&["applications:b.desktop", "applications:a.desktop"]));
        let newer = s(&["applications:a.desktop", "applications:c.desktop"]);
        fs::write(dir.join("launchers.json"), dumps(&newer)).expect("external write");
        drop(lock);
        let update = own(&rx, "reorder");
        assert_eq!(update.state, State::List(newer.clone()));
        assert!(matches!(update.result, Some(Err(WriteError::Conflict(State::List(list)))) if list == newer));
        assert_eq!(fs::read_to_string(dir.join("launchers.json")).expect("file"), dumps(&newer));
        handle.stop();
    }

    #[test]
    fn queued_requests_execute_in_order() {
        let (dir, handle, rx) = worker("queued-order", &[]);
        let lock = OpenOptions::new().create(true).truncate(false).write(true).open(handle.store().paths().lock()).expect("lock file");
        flock(&lock, FlockOperation::LockExclusive).expect("hold lock");
        handle.queue_pin("applications:a.desktop");
        handle.queue_pin("applications:b.desktop");
        handle.queue_unpin("applications:a.desktop");
        drop(lock);
        assert_eq!(own(&rx, "pin").state, State::List(s(&["applications:a.desktop"])));
        assert_eq!(own(&rx, "pin").state, State::List(s(&["applications:a.desktop", "applications:b.desktop"])));
        assert_eq!(own(&rx, "unpin").state, State::List(s(&["applications:b.desktop"])));
        assert_eq!(fs::read_to_string(dir.join("launchers.json")).expect("file"), dumps(&s(&["applications:b.desktop"])));
        handle.stop();
    }

    #[test]
    fn dumps_is_compact_ascii_json_with_a_newline() {
        assert_eq!(dumps(&[]), "[]\n");
        assert_eq!(dumps(&s(&["a", "é"])), "[\"a\",\"\\u00e9\"]\n");
        assert_eq!(dumps(&s(&["\u{1F600}"])), "[\"\\ud83d\\ude00\"]\n");
        assert_eq!(dumps(&s(&["a\nb\t\"\\\u{7f}\u{1f}"])), "[\"a\\nb\\t\\\"\\\\\\u007f\\u001f\"]\n");
    }

    #[test]
    fn a_writer_that_has_not_closed_the_file_is_at_work_and_its_close_ends_it() {
        let (dir, store) = broken_dir("writing");
        let ino = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK).expect("inotify");
        inotify::add_watch(&ino, dir.as_path(), WATCH).expect("watch");
        let name = file_name(&store.paths().file);
        // P256: the in-place writer of `[1,2]` between its write and its close
        let mut w = File::create(&store.paths().file).expect("open");
        w.write_all(b"[1,2]").expect("write");
        assert!(pending(&ino));
        let hit = drain_inotify(&ino, &dir, &name);
        assert!(hit.any && hit.writing && !hit.closed, "{hit:?}");
        assert!(!pending(&ino));
        drop(w);
        // CLOSE_WRITE comes with the last reference to the open file, not with this close: a test running in parallel that forks a
        // child (`date` in `clock::tests`) gives the child a copy of `w` until its exec closes it (O_CLOEXEC), so the event can follow
        // the close. The drain waits for it on the inotify descriptor, as the watcher's `run` does (`poll` without a timeout)
        wait_event(&ino);
        let hit = drain_inotify(&ino, &dir, &name);
        assert_eq!(hit, Hit { any: true, closed: true, writing: false, replaced: false });
        // a rename puts a finished file at the name: no writer at work, even after a MODIFY of the old one in the same batch
        let mut w = File::create(&store.paths().file).expect("open again");
        w.write_all(b"[").expect("half");
        fs::write(dir.join("launchers.json.tmp"), b"[]\n").expect("tmp");
        fs::rename(dir.join("launchers.json.tmp"), &store.paths().file).expect("rename");
        let hit = drain_inotify(&ino, &dir, &name);
        assert!(hit.any && !hit.writing, "{hit:?}");
        drop(w);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_file_is_a_writer_in_progress_unless_its_close_write_said_so() {
        let dir = crate::scratch::ScratchDir::new("src-data-launchers-1001");
        let store = Store::new(Paths { file: dir.join("launchers.json") });
        fs::write(store.paths().file.as_path(), b"[\"applications:a.desktop\"]\n").expect("seed");
        assert!(matches!(store.import(), State::List(_)));
        fs::write(store.paths().file.as_path(), b"").expect("truncate");
        assert_eq!(store.refresh(false), None, "0 bytes after a MOVED_TO/other event: the writer is still at it");
        // owner 11.11, P3-7: 0 bytes at CLOSE_WRITE is what the writer meant: a broken file, set aside, the default set delivered
        assert_eq!(store.refresh(true), Some(State::List(Store::defaults())), "0 bytes at CLOSE_WRITE is what the writer meant");
        assert_eq!(fs::read(dir.join("launchers.json.broken")).expect("kept"), b"");
        assert_eq!(store.refresh(true), None, "and it was delivered once");
    }

    /// Block until the inotify descriptor has an event; the bound only turns a missing event into a failure instead of a hang.
    fn wait_event(ino: &OwnedFd) {
        let mut fds = [PollFd::new(ino, PollFlags::IN)];
        let ready = poll(&mut fds, Some(&rustix::time::Timespec { tv_sec: 30, tv_nsec: 0 }));
        assert!(matches!(ready, Ok(n) if n > 0), "no inotify event within 30 s: {ready:?}");
    }

    fn broken_dir(name: &str) -> (crate::scratch::ScratchDir, Store) {
        let dir = crate::scratch::ScratchDir::new(name);
        let store = Store::new(Paths { file: dir.join("launchers.json") });
        (dir, store)
    }

    const JUNK: &[u8] = b"[\"applications:a.desktop\", oops";

    #[test]
    fn a_broken_file_at_start_is_set_aside_and_the_default_set_comes() {
        let (dir, store) = broken_dir("start");
        fs::write(dir.join("launchers.json.broken"), b"older generation").expect("old");
        fs::write(&store.paths().file, JUNK).expect("junk");
        assert_eq!(store.import(), State::List(Store::defaults()));
        assert_eq!(fs::read(dir.join("launchers.json.broken")).expect("kept"), JUNK, "the former .broken is replaced");
        assert_eq!(fs::read_to_string(&store.paths().file).expect("seeded"), dumps(&Store::defaults()));
        assert_eq!(store.seen(), Some(State::List(Store::defaults())));
    }

    #[test]
    fn a_file_that_became_broken_is_set_aside_at_close_write_only() {
        let (dir, store) = broken_dir("running");
        fs::write(&store.paths().file, b"[\"applications:a.desktop\"]\n").expect("seed");
        assert!(matches!(store.import(), State::List(_)));
        fs::write(&store.paths().file, JUNK).expect("junk");
        // an event that is not a CLOSE_WRITE: reported as found, nothing moved
        assert!(matches!(store.refresh(false), Some(State::Invalid(_))));
        assert!(!dir.join("launchers.json.broken").exists());
        assert_eq!(fs::read(&store.paths().file).expect("untouched"), JUNK);
        // the CLOSE_WRITE: set aside, the default set delivered
        assert_eq!(store.refresh(true), Some(State::List(Store::defaults())));
        assert_eq!(fs::read(dir.join("launchers.json.broken")).expect("kept"), JUNK);
        assert_eq!(fs::read_to_string(&store.paths().file).expect("seeded"), dumps(&Store::defaults()));
        assert_eq!(store.refresh(true), None);
    }

    /// Without a file the dock shows the default set: a change is made to that, not to an empty list.
    #[test]
    fn update_without_a_file_works_from_the_default_set() {
        let (_dir, store) = broken_dir("absent");
        let _ = fs::remove_file(&store.paths().file);
        let first = Store::defaults()[0].clone();
        let got = store.update(|l| remove(l, &first, &[NULL_UUID], &[])).expect("unpinned");
        assert_eq!((got.list.clone(), got.wrote), (Store::defaults()[1..].to_vec(), true));
        assert_eq!(fs::read_to_string(&store.paths().file).expect("file"), dumps(&got.list));
    }

    #[test]
    fn update_on_a_broken_file_works_from_the_default_set() {
        let (dir, store) = broken_dir("update");
        fs::write(&store.paths().file, JUNK).expect("junk");
        let got = store.update(|l| add(l, "applications:new.desktop", &[NULL_UUID], &[])).expect("pinned");
        let mut want = Store::defaults();
        want.push("applications:new.desktop".into());
        assert_eq!((got.list.clone(), got.wrote), (want.clone(), true));
        assert_eq!(fs::read_to_string(&store.paths().file).expect("file"), dumps(&want));
        assert_eq!(fs::read(dir.join("launchers.json.broken")).expect("kept"), JUNK);
    }

    #[test]
    fn set_if_unchanged_on_a_broken_file_answers_with_the_default_set() {
        let (dir, store) = broken_dir("setif");
        fs::write(&store.paths().file, JUNK).expect("junk");
        store.refresh(false);
        assert!(matches!(store.set_if_unchanged(&s(&["x"])), Err(WriteError::Conflict(State::List(l))) if l == Store::defaults()));
        assert_eq!(fs::read_to_string(&store.paths().file).expect("file"), dumps(&Store::defaults()));
        assert_eq!(fs::read(dir.join("launchers.json.broken")).expect("kept"), JUNK);
    }

    #[test]
    fn a_file_that_cannot_be_set_aside_stays_and_is_invalid() {
        let (dir, store) = broken_dir("stuck");
        // a non-empty directory in the place of .broken: the rename cannot succeed
        fs::create_dir_all(dir.join("launchers.json.broken")).expect("dir");
        fs::write(dir.join("launchers.json.broken").join("x"), b"x").expect("x");
        fs::write(&store.paths().file, JUNK).expect("junk");
        assert!(matches!(store.import(), State::Invalid(_)));
        assert!(matches!(store.update(|l| add(l, "applications:new.desktop", &[NULL_UUID], &[])), Err(WriteError::Invalid(_))));
        assert_eq!(fs::read(&store.paths().file).expect("untouched"), JUNK);
    }

    #[test]
    fn loads_accepts_only_a_list_of_strings() {
        assert_eq!(loads(b"[\"a\",\"b\"]\n"), State::List(s(&["a", "b"])));
        assert_eq!(loads(b"[]"), State::List(vec![]));
        assert!(matches!(loads(b"{}"), State::Invalid(_)));
        assert!(matches!(loads(b"[1]"), State::Invalid(_)));
        assert!(matches!(loads(b"[\"a\", null]"), State::Invalid(_)));
        assert!(matches!(loads(b""), State::Invalid(_)));
        assert!(matches!(loads(b"[\"a\""), State::Invalid(_)));
    }

    #[test]
    fn an_entry_round_trips_through_the_prefix_format() {
        let e = Entry::parse(&format!("[{A},{B}]\napplications:x.desktop"));
        assert_eq!(e, Entry { url: "applications:x.desktop".into(), activities: s(&[A, B]) });
        assert_eq!(e.serialise(), format!("[{A},{B}]\napplications:x.desktop"));
        // "old format" and the empty list: the whole text is the URL
        assert_eq!(Entry::parse("applications:x.desktop").activities, Vec::<String>::new());
        assert_eq!(Entry::parse("[]\napplications:x.desktop").url, "[]\napplications:x.desktop");
        assert_eq!(Entry::parse("[a,b]applications:x.desktop").url, "[a,b]applications:x.desktop");
        // the null UUID is "all": written without a prefix
        assert_eq!(Entry::parse(&format!("[{NULL_UUID}]\napplications:x.desktop")).serialise(), "applications:x.desktop");
    }

    #[test]
    fn add_pins_once_and_merges_activities() {
        let mut l = s(&["applications:a.desktop"]);
        assert!(add(&mut l, "applications:b.desktop", &[NULL_UUID], &[]));
        assert_eq!(l, s(&["applications:a.desktop", "applications:b.desktop"]));
        // already there on all activities: nothing
        assert!(!add(&mut l, "applications:b.desktop", &[NULL_UUID], &[]));
        assert!(!add(&mut l, "applications:b.desktop?iconData=x", &[NULL_UUID], &[]));
        // an invalid URL is refused
        assert!(!add(&mut l, "", &[NULL_UUID], &[]));
        assert!(!add(&mut l, "http://x", &[NULL_UUID], &[]));
        // a launcher on all activities asked for one: it becomes exactly that one
        let known = s(&[A, B, C]);
        assert!(add(&mut l, "applications:b.desktop", &[A], &known));
        assert_eq!(l[1], format!("[{A}]\napplications:b.desktop"));
        // a second one is added to the set (stored sorted: Qt's QSet order is unspecified)
        assert!(add(&mut l, "applications:b.desktop", &[B], &known));
        assert_eq!(Entry::parse(&l[1]).activities, s(&[A, B]));
        // all three known activities collapse to "all"
        assert!(add(&mut l, "applications:b.desktop", &[C], &known));
        assert_eq!(l[1], "applications:b.desktop");
        // a new launcher for one activity
        assert!(add(&mut l, "applications:c.desktop", &[A], &known));
        assert_eq!(l[2], format!("[{A}]\napplications:c.desktop"));
        // asked for all: becomes all
        assert!(add(&mut l, "applications:c.desktop", &[NULL_UUID], &known));
        assert_eq!(l[2], "applications:c.desktop");
    }

    #[test]
    fn remove_follows_the_four_branches() {
        let known = s(&[A, B, C]);
        // on all, remove all: gone
        let mut l = s(&["applications:a.desktop", "applications:b.desktop"]);
        assert!(remove(&mut l, "applications:a.desktop", &[NULL_UUID], &known));
        assert_eq!(l, s(&["applications:b.desktop"]));
        assert!(!remove(&mut l, "applications:zzz.desktop", &[NULL_UUID], &known));
        // on all, remove one activity: the others stay
        assert!(remove(&mut l, "applications:b.desktop", &[A], &known));
        assert_eq!(Entry::parse(&l[0]).activities, s(&[B, C]));
        // on some, remove one: the rest
        assert!(remove(&mut l, "applications:b.desktop", &[B], &known));
        assert_eq!(l[0], format!("[{C}]\napplications:b.desktop"));
        // on some, remove all: gone
        let mut m = vec![format!("[{A}]\napplications:x.desktop")];
        assert!(remove(&mut m, "applications:x.desktop", &[NULL_UUID], &known));
        assert!(m.is_empty());
        // on some, remove the last one: gone
        let mut m = vec![format!("[{A}]\napplications:x.desktop")];
        assert!(remove(&mut m, "applications:x.desktop", &[A], &known));
        assert!(m.is_empty());
        // on all, remove an activity while no activity is known: nothing changes (the original asks KActivities)
        let mut m = s(&["applications:x.desktop"]);
        assert!(!remove(&mut m, "applications:x.desktop", &[A], &[]));
        assert_eq!(m, s(&["applications:x.desktop"]));
    }

    #[test]
    fn move_is_qlist_move() {
        let mut l = s(&["a", "b", "c", "d"]);
        assert!(move_to(&mut l, 0, 2));
        assert_eq!(l, s(&["b", "c", "a", "d"]));
        assert!(move_to(&mut l, 3, 0));
        assert_eq!(l, s(&["d", "b", "c", "a"]));
        assert!(!move_to(&mut l, 1, 1));
        assert!(!move_to(&mut l, 4, 0));
        assert!(!move_to(&mut l, 0, 4));
    }

    #[test]
    fn load_list_is_set_launcher_list() {
        let known = s(&[A, B]);
        let list = vec![
            "applications:a.desktop".to_string(),
            "garbage".to_string(),
            format!("[{A}]\napplications:b.desktop"),
            format!("[{B}]\napplications:b.desktop?iconData=1"),
            format!("[{C}]\napplications:gone.desktop"),
            "applications:a.desktop".to_string(),
        ];
        let got = load_list(&list, Some(&known));
        assert_eq!(
            got,
            vec![
                Entry { url: "applications:a.desktop".into(), activities: s(&[NULL_UUID]) },
                Entry { url: "applications:b.desktop".into(), activities: s(&[A, B]) },
            ]
        );
        // unknown activities: lists are kept, the unknown-activity launcher stays
        assert_eq!(load_list(&list, None).len(), 3);
    }

    #[test]
    fn ops_text_parses() {
        let ops = parse_ops("known:a,b; add:applications:x.desktop;addto:a,b:applications:y.desktop;remove:applications:z.desktop;move:0:2;removefrom:a:applications:y.desktop").unwrap_or_default();
        assert_eq!(ops.len(), 6);
        assert_eq!(ops[2], Op::AddTo(s(&["a", "b"]), "applications:y.desktop".into()));
        assert_eq!(ops[4], Op::Move(0, 2));
        assert!(parse_ops("bogus:1").is_err());
        assert!(parse_ops("move:x:2").is_err());
    }

    #[test]
    fn paths_follow_the_genmond_rule() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
        };
        assert_eq!(Paths::from_env(&env(&[("HOME", "/h")])).file, PathBuf::from("/h/.config/sky-desktop/launchers.json"));
        assert_eq!(Paths::from_env(&env(&[("HOME", "/h"), ("XDG_CONFIG_HOME", "")])).file, PathBuf::from("/h/.config/sky-desktop/launchers.json"));
        let p = Paths::from_env(&env(&[("HOME", "/h"), ("XDG_CONFIG_HOME", "/c")]));
        assert_eq!(p.file, PathBuf::from("/c/sky-desktop/launchers.json"));
        assert_eq!(p.lock(), PathBuf::from("/c/sky-desktop/launchers.json.lock"));
        assert_eq!(p.tmp(), PathBuf::from("/c/sky-desktop/launchers.json.tmp-sky-panel"));
    }
}
