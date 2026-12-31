//! One settings page session over `sky-panel set` (SettingsSession.qml + SettingsRestorer.qml). The original runs the helper CLI as a child
//! process, one at a time, and keeps a preview until the answer arrives; here the same code path (`cli::run_set`: panel.lock,
//! temporary file + rename) is called in the process, so an answer is there at once and no preview or queue is needed.
//!
//! No `seq`: the original numbered its writes with the clock (`seq=<ms>`) because its child processes could arrive out of order, and
//! the helper drops a write whose number is below the one stored in `panel.seq`. Here every write is a synchronous call under
//! `panel.lock`, so their order is the order of the calls and there is nothing to number. A number taken from the clock also made the
//! window stop saving without a word after the clock went back (every write was "stale" and still answered with success, P8-1).
//!
//! Semantics kept (QML line numbers of SettingsSession.qml):
//! - `get` at the start; the first answer is the snapshot Cancel restores (:23-24, :80);
//! - `set k=v ...`, other verbs by `run`; every change marks the session dirty (:57-60, :63-68);
//! - `save` (OK / Apply) takes the state as the new snapshot (:71-76);
//! - a write the helper refused leaves the state as the file has it: one `get` asks for the truth (:25-27, :31-32);
//! - closing a dirty session undoes the trial edits (:81-86): `panel.json` goes back byte for byte from the copy kept below (or goes away
//!   when there was none) when nobody else wrote it meanwhile, otherwise field by field, then one `get` reads it. A file the panel
//!   cannot use stays the person's text, not the built-in settings shown for it. Only without that copy (it could not be written, or
//!   is not one) the effective state is sent back:
//!   `restore state=<base64 of the snapshot JSON>`, as the original does. The original detaches that command because its runner dies
//!   with the page; here all of it runs before the window exits (a restore that fails is logged).
//!
//! A window that is killed or crashes never reaches that close (P8-3). So the session keeps one file beside `panel.json`,
//! `panel.json.before-trial`: written when the session turns dirty (the first trial edit), removed when it turns clean again (`save`,
//! or a `close` whose restore went through). One that is there is not written over: after a restore that failed (a full disk) the next
//! page of the window begins with the edits still in `panel.json`, and they are undone by what it holds. Its first line is `M` and a
//! JSON journal of what the trial changed, the rest is `panel.json` as it was (`F` and its bytes, or `A` when there was none). The
//! whole file is replaced at once, so the two are never apart. A snapshot without the journal line (an older build's) is applied whole.
//!
//! Cancel is a three-way undo per JSON field, because somebody may write `panel.json` past the window (`sky-panel set`, an editor)
//! and that edit must stay while the trial's go. The journal keeps, for every field the trial changed (a JSON pointer), the value
//! `before` and the value the trial `wrote` last, "absent" included. It is updated under `panel.lock` before each
//! text of the trial replaces `panel.json`. While nobody else wrote the file, the kept bytes go back exactly. Otherwise a field that
//! still holds what the trial wrote gets its `before`, and every other field stays. A field somebody else wrote and a later trial edit
//! covered goes back to theirs. The journal also keeps the fields as they were before its last update and the fingerprints of the two
//! texts of that write, so a kill between the journal and `panel.json` is recognised. A `panel.json` that is gone or is not a JSON
//! object is somebody else's last word: it stays, with a line in the log.
//!
//! An array is one field, except a keyed list (`items`): every element is an object with an `id`, or else a `kind`, and no two have the
//! same. Its elements are fields by these keys (`/items/id:a/visible`, `/items/kind:clock`), and so is their order (`/items/order`,
//! the list of the keys). The order still holds what the trial wrote while the elements that both have stand as the trial left them.
//! [`restore_trial_backup`] is that undo; it is idempotent and is run by the window that closes a dirty session and by whoever sees that
//! no window is alive: the panel the moment the window ends (`settingswin::restore_when_the_window_ends`), the start of the next window,
//! the start of the panel (`settingswin::restore_after_dead_window`).

use std::borrow::Cow;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use rustix::fs::{FlockOperation, flock};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cli::{Ctx, Outcome};
use crate::settings::SystemFcMatch;
use crate::settings::pyvalue::{self, Value as Doc};

/// The snapshot "before the trial edits", beside `panel.json`.
const BACKUP_NAME: &str = "panel.json.before-trial";
/// First byte of the snapshot's journal line.
const TAG_JOURNAL: u8 = b'M';
/// First byte of the kept copy: the bytes of `panel.json` follow.
const TAG_FILE: u8 = b'F';
/// First (and only) byte of the kept copy when there was no `panel.json`.
const TAG_ABSENT: u8 = b'A';
/// The last key of the path of a keyed list's order; an element's key has a colon and cannot be it.
const ORDER: &str = "order";

/// `Send`: the Icons page runs `apps` on a worker thread with a runner of the same factory.
type RunFn = Box<dyn FnMut(&[String]) -> Outcome + Send>;

/// Runs one `sky-panel set` command line (the arguments after `set`); knows the config directory it writes into, where the snapshot
/// of the trial edits lives.
pub struct Runner {
    run: RunFn,
    config_dir: PathBuf,
}

impl Runner {
    pub fn new(config_dir: PathBuf, run: impl FnMut(&[String]) -> Outcome + Send + 'static) -> Runner {
        Runner { run: Box::new(run), config_dir }
    }

    pub(super) fn invoke(&mut self, args: &[String]) -> Outcome {
        (self.run)(args)
    }
}

/// The real thing: real environment, `fc-match`, working directory and pid.
pub fn system_runner() -> Runner {
    let config_dir = crate::settings::config_dir(|k| std::env::var(k).ok());
    let record_dir = config_dir.clone();
    Runner::new(config_dir, move |args: &[String]| {
        let env = |k: &str| std::env::var(k).ok();
        let ctx = Ctx { env: &env, fc: &SystemFcMatch, cwd: std::env::current_dir().unwrap_or_default(), pid: std::process::id() };
        crate::cli::run_trial(args, &ctx, &mut |text| record_trial_text(&record_dir, text))
    })
}

/// Keeps `panel.json` as it is now (or the fact that it is absent) before the first trial edit, with an empty journal. False when a
/// snapshot is there already: earlier trial edits are neither kept nor undone yet, and it stays theirs.
fn take_backup(dir: &Path) -> io::Result<bool> {
    fs::create_dir_all(dir)?;
    let _lock = lock_panel(dir)?;
    if read_if_there(&dir.join(BACKUP_NAME))?.is_some_and(|bytes| parse_snapshot(&bytes).is_some()) {
        return Ok(false);
    }
    let kept = match read_if_there(&dir.join("panel.json"))? {
        Some(bytes) => [&[TAG_FILE][..], &bytes].concat(),
        None => vec![TAG_ABSENT],
    };
    write_snapshot(dir, &Journal { alone: true, ..Journal::default() }, &kept).map(|()| true)
}

/// `panel.lock`, held until the file is dropped.
fn lock_panel(dir: &Path) -> io::Result<fs::File> {
    let lock = OpenOptions::new().write(true).create(true).truncate(true).open(dir.join("panel.lock"))?;
    flock(&lock, FlockOperation::LockExclusive).map_err(io::Error::from)?;
    Ok(lock)
}

fn read_if_there(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn remove_if_there(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// What the trial edits changed, field by field (the first line of the snapshot).
#[derive(Default, Serialize, Deserialize)]
struct Journal {
    /// every write of the trial found `panel.json` as the trial had left it (the first one: as kept), so nobody else wrote in between
    alone: bool,
    /// [`mark`] of what the last recorded write replaced
    from: String,
    /// [`mark`] of the text of the last recorded write; none before the first
    to: Option<String>,
    fields: Vec<Field>,
    /// `fields` as they were before the last recorded write
    was: Vec<Field>,
}

impl Journal {
    /// The last recorded write never reached the file (a kill or an error between the two): `was` holds for it.
    fn missed(&self, current: &str) -> bool {
        self.to.as_deref().is_some_and(|to| current != to && current == self.from)
    }
}

/// One field the trial changed. The values are compact JSON texts, none when the field is absent.
#[derive(Clone, Serialize, Deserialize)]
struct Field {
    /// JSON pointer (RFC 6901)
    path: String,
    /// what a cancel puts back
    before: Option<String>,
    /// what the trial wrote there last
    wrote: Option<String>,
}

struct Snapshot<'a> {
    /// none in an older build's snapshot
    journal: Option<Journal>,
    /// the kept copy, tag and bytes
    kept: &'a [u8],
    /// what `panel.json` was: its bytes, or none when there was none
    original: Option<&'a [u8]>,
}

/// `None`: not a snapshot.
fn parse_snapshot(bytes: &[u8]) -> Option<Snapshot<'_>> {
    let (journal, kept) = match bytes.split_first() {
        Some((&TAG_JOURNAL, rest)) => {
            let end = rest.iter().position(|&b| b == b'\n')?;
            (Some(serde_json::from_slice(&rest[..end]).ok()?), &rest[end + 1..])
        }
        _ => (None, bytes),
    };
    let original = match kept.split_first() {
        Some((&TAG_FILE, original)) => Some(original),
        Some((&TAG_ABSENT, [])) => None,
        _ => return None,
    };
    Some(Snapshot { journal, kept, original })
}

/// Replaces the snapshot, journal and kept copy together.
fn write_snapshot(dir: &Path, journal: &Journal, kept: &[u8]) -> io::Result<()> {
    let mut bytes = vec![TAG_JOURNAL];
    bytes.extend(serde_json::to_vec(journal)?);
    bytes.push(b'\n');
    bytes.extend_from_slice(kept);
    crate::atomic::replace(&dir.join(BACKUP_NAME), &bytes)
}

/// FNV-1a 64 and the length. Written here because another build may read the journal, and `DefaultHasher` may change between releases.
fn fingerprint(bytes: &[u8]) -> String {
    let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3));
    format!("{hash:016x} {}", bytes.len())
}

/// The [`fingerprint`] of `panel.json`, or the word for its absence.
fn mark(file: Option<&[u8]>) -> String {
    file.map_or_else(|| "absent".to_string(), fingerprint)
}

fn parse_object(bytes: &[u8]) -> Option<Doc> {
    std::str::from_utf8(bytes).ok().and_then(|text| pyvalue::parse(text).ok()).filter(Doc::is_object)
}

/// What a text of `panel.json` says as a document. A file that is absent or that the panel cannot use says nothing: the CLI writes the
/// built-in document with the edit over it (the person's text goes to `panel.json.broken`), and none of its values is put back.
fn document(file: Option<&[u8]>) -> Doc {
    let env = crate::settings::Env { fc: &SystemFcMatch, cwd: std::env::current_dir().unwrap_or_default() };
    file.and_then(parse_object)
        .filter(|doc| crate::settings::validate(doc, false, &env).is_ok())
        .unwrap_or_else(|| Doc::Object(Vec::new()))
}

fn compact(value: Option<&Doc>) -> Option<String> {
    value.map(Doc::dumps_compact)
}

/// The keys of a JSON pointer.
fn keys(path: &str) -> Vec<String> {
    path.split('/').skip(1).map(|key| key.replace("~1", "/").replace("~0", "~")).collect()
}

/// What names an element of a list: its `id`, or else its `kind`.
fn element_key(element: &Doc) -> Option<String> {
    let text = |key: &str| element.get(key).and_then(Doc::as_str);
    text("id").map(|id| format!("id:{id}")).or_else(|| text("kind").map(|kind| format!("kind:{kind}")))
}

/// The keys of a list's elements in their order; none when the list is not keyed (an element without a key, two with one key).
fn list_keys(list: &[Doc]) -> Option<Vec<String>> {
    let mut found = Vec::with_capacity(list.len());
    for element in list {
        let key = element_key(element)?;
        if found.contains(&key) {
            return None;
        }
        found.push(key);
    }
    Some(found)
}

/// The value at `keys`. In a keyed list a key names an element, and [`ORDER`] the list of the elements' keys.
fn at<'a>(doc: &'a Doc, keys: &[String]) -> Option<Cow<'a, Doc>> {
    let mut value = doc;
    for (i, key) in keys.iter().enumerate() {
        value = match value {
            Doc::List(list) => {
                let found = list_keys(list)?;
                if key == ORDER {
                    return (i + 1 == keys.len()).then(|| Cow::Owned(Doc::List(found.into_iter().map(Doc::Str).collect())));
                }
                &list[found.iter().position(|k| k == key)?]
            }
            _ => value.get(key)?,
        };
    }
    Some(Cow::Borrowed(value))
}

/// Sets (or with `None` removes) the value at `keys`. Missing objects on the way are made; a value that is neither an object nor a
/// keyed list is not written over.
fn put(doc: &mut Doc, keys: &[String], value: Option<Doc>) {
    let Some((key, rest)) = keys.split_first() else { return };
    let object = match doc {
        Doc::Object(object) => object,
        Doc::List(list) => return put_in_list(list, key, rest, value),
        _ => return,
    };
    let found = object.iter().position(|(k, _)| k == key);
    if !rest.is_empty() {
        if let Some(i) = found {
            put(&mut object[i].1, rest, value);
        } else if value.is_some() {
            let mut inner = Doc::Object(Vec::new());
            put(&mut inner, rest, value);
            object.push((key.clone(), inner));
        }
        return;
    }
    match (found, value) {
        (Some(i), Some(value)) => object[i].1 = value,
        (Some(i), None) => {
            object.remove(i);
        }
        (None, Some(value)) => object.push((key.clone(), value)),
        (None, None) => {}
    }
}

/// [`put`] into a keyed list. An element that is not there is added at the end. A new order moves the elements it names among the
/// places they have now; one it does not name (somebody else's) stays where it stands.
fn put_in_list(list: &mut Vec<Doc>, key: &str, rest: &[String], value: Option<Doc>) {
    let Some(found) = list_keys(list) else { return };
    if key == ORDER {
        let Some(Doc::List(order)) = value else { return };
        let mut named: Vec<usize> = Vec::new();
        for name in order.iter().filter_map(Doc::as_str) {
            if let Some(i) = found.iter().position(|k| k == name).filter(|i| !named.contains(i)) {
                named.push(i);
            }
        }
        let elements: Vec<Doc> = named.iter().map(|&i| list[i].clone()).collect();
        named.sort_unstable();
        for (place, element) in named.into_iter().zip(elements) {
            list[place] = element;
        }
        return;
    }
    match (found.iter().position(|k| k == key), value) {
        (Some(i), value) if !rest.is_empty() => put(&mut list[i], rest, value),
        (None, _) if !rest.is_empty() => {}
        (Some(i), Some(value)) => list[i] = value,
        (Some(i), None) => {
            list.remove(i);
        }
        (None, Some(value)) => list.push(value),
        (None, None) => {}
    }
}

/// The paths at which two documents differ. Objects are compared key by key (so is a non-empty object with an absent one), keyed lists
/// element by element and by their order (an element on one side only is one path); any other array, a
/// scalar, an empty object against nothing and an object against another kind of value are one value.
fn differences(path: &str, old: Option<&Doc>, new: Option<&Doc>, out: &mut Vec<String>) {
    let below = |key: &str| format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"));
    match (old, new) {
        (Some(Doc::Object(a)), Some(Doc::Object(b))) => {
            for (key, value) in b {
                differences(&below(key), old.and_then(|doc| doc.get(key)), Some(value), out);
            }
            for (key, value) in a.iter().filter(|(key, _)| new.and_then(|doc| doc.get(key)).is_none()) {
                differences(&below(key), Some(value), None, out);
            }
        }
        (Some(Doc::List(a)), Some(Doc::List(b))) => match (list_keys(a), list_keys(b)) {
            (Some(in_a), Some(in_b)) => {
                for (key, value) in in_b.iter().zip(b) {
                    match in_a.iter().position(|k| k == key) {
                        Some(i) => differences(&below(key), Some(&a[i]), Some(value), out),
                        None => out.push(below(key)),
                    }
                }
                out.extend(in_a.iter().filter(|key| !in_b.contains(key)).map(|key| below(key)));
                if in_a != in_b {
                    out.push(below(ORDER));
                }
            }
            _ => {
                if compact(old) != compact(new) {
                    out.push(path.to_string());
                }
            }
        },
        (None, Some(Doc::Object(object))) | (Some(Doc::Object(object)), None) if !object.is_empty() => {
            for (key, value) in object {
                let value = Some(value);
                differences(&below(key), old.and(value), new.and(value), out);
            }
        }
        _ => {
            if compact(old) != compact(new) {
                out.push(path.to_string());
            }
        }
    }
}

fn same(a: &Doc, b: &Doc) -> bool {
    let mut out = Vec::new();
    differences("", Some(a), Some(b), &mut out);
    out.is_empty()
}

/// The value at `keys` is still the one the trial wrote. For the order of a keyed list: the elements that both the list and the
/// trial's order have stand in the trial's order; one added or removed since says nothing about the order.
fn holds(doc: &Doc, keys: &[String], wrote: Option<&str>) -> bool {
    let now = at(doc, keys);
    let order = keys.split_last().filter(|(last, outer)| *last == ORDER && matches!(at(doc, outer).as_deref(), Some(Doc::List(_))));
    if order.is_some()
        && let (Some(Doc::List(now)), Some(Ok(Doc::List(wrote)))) = (now.as_deref(), wrote.map(pyvalue::parse))
    {
        return now.iter().filter(|key| wrote.contains(key)).eq(wrote.iter().filter(|key| now.contains(key)));
    }
    compact(now.as_deref()).as_deref() == wrote
}

/// Puts the field's `before` back into `doc` when the value there is still the one the trial wrote. An object that a removal leaves
/// empty and that `base` does not have goes too.
fn revert(doc: &mut Doc, field: &Field, base: &Doc) {
    let keys = keys(&field.path);
    if !holds(doc, &keys, field.wrote.as_deref()) {
        return;
    }
    let before = field.before.as_deref().and_then(|text| pyvalue::parse(text).ok());
    if before.is_some() != field.before.is_some() {
        return;
    }
    // a list that somebody took away whole is theirs: what was in it is not put back, and no object is made in its place
    let list_gone = |end: usize| at(doc, &keys[..end]).is_none() && matches!(at(base, &keys[..end]).as_deref(), Some(Doc::List(_)));
    if (1..keys.len()).any(list_gone) {
        return;
    }
    let removes = before.is_none();
    put(doc, &keys, before);
    if !removes {
        return;
    }
    for end in (1..keys.len()).rev() {
        let outer = &keys[..end];
        if !matches!(at(doc, outer).as_deref(), Some(Doc::Object(object)) if object.is_empty()) || at(base, outer).is_some() {
            break;
        }
        put(doc, outer, None);
    }
}

/// [`revert`] of every field, the orders last: an element that another field brings back is then there to be put in its place.
fn revert_all<'a>(doc: &mut Doc, fields: impl Iterator<Item = &'a Field>, base: &Doc) {
    let mut fields: Vec<&Field> = fields.collect();
    fields.sort_by_key(|field| keys(&field.path).last().is_some_and(|key| key == ORDER));
    for field in fields {
        revert(doc, field, base);
    }
}

fn lies_below(path: &str, outer: &str) -> bool {
    path.strip_prefix(outer).is_some_and(|rest| rest.starts_with('/'))
}

/// Takes into `fields` one path at which the trial's new document `next` differs from `now`, the one in the file.
///
/// No two entries lie one below the other. When an entry is above `path` (a value that became an object, or the other way) and the file
/// still holds what the trial wrote there, that entry takes the new value; when somebody else wrote there since, it is dropped. When
/// entries are below `path`, which now changes as a whole, their `before` go into the `before` of `path` and they are dropped.
fn fold(fields: &mut Vec<Field>, path: String, now: &Doc, next: &Doc, base: &Doc) {
    if let Some(i) = fields.iter().position(|field| lies_below(&path, &field.path)) {
        let outer = keys(&fields[i].path);
        let new = compact(at(next, &outer).as_deref());
        // the second condition: another path of this same write brought the entry up to date already
        if holds(now, &outer, fields[i].wrote.as_deref()) || fields[i].wrote == new {
            fields[i].wrote = new;
            return;
        }
        fields.remove(i);
    }
    let here = keys(&path);
    let mut earlier = now.clone();
    revert_all(&mut earlier, fields.iter().filter(|field| lies_below(&field.path, &path)), base);
    fields.retain(|field| !lies_below(&field.path, &path));
    let wrote = compact(at(next, &here).as_deref());
    match fields.iter_mut().find(|field| field.path == path) {
        Some(field) => {
            if !holds(now, &here, field.wrote.as_deref()) {
                field.before = compact(at(&earlier, &here).as_deref());
            }
            field.wrote = wrote;
        }
        None => fields.push(Field { before: compact(at(&earlier, &here).as_deref()), path, wrote }),
    }
}

/// Called under `panel.lock` before `text` replaces `panel.json`: while there is a snapshot, what the text changes is noted in its
/// journal. An error refuses the edit: unnoted, it could not be undone.
fn record_trial_text(dir: &Path, text: &[u8]) -> io::Result<()> {
    let Some(bytes) = read_if_there(&dir.join(BACKUP_NAME))? else { return Ok(()) };
    // not a snapshot, or an older build's that is applied whole: there is no journal to write in
    let Some(Snapshot { journal: Some(journal), kept, original }) = parse_snapshot(&bytes) else { return Ok(()) };
    let current = read_if_there(&dir.join("panel.json"))?;
    let found = mark(current.as_deref());
    let missed = journal.missed(&found);
    let as_left = match &journal.to {
        None => current.as_deref() == original,
        Some(to) => missed || *to == found,
    };
    let was = if missed { journal.was } else { journal.fields };
    let mut fields = was.clone();
    let (base, now, next) = (document(original), document(current.as_deref()), document(Some(text)));
    let mut changed = Vec::new();
    differences("", Some(&now), Some(&next), &mut changed);
    for path in changed {
        fold(&mut fields, path, &now, &next, &base);
    }
    let journal = Journal { alone: journal.alone && as_left, from: found, to: Some(fingerprint(text)), fields, was };
    write_snapshot(dir, &journal, kept)
}

fn remove_backup(dir: &Path) -> io::Result<()> {
    remove_if_there(&dir.join(BACKUP_NAME))
}

/// The trial edits are settled (kept or rolled back): the snapshot has no meaning any more.
fn drop_backup(dir: &Path) {
    if let Err(e) = remove_backup(dir) {
        crate::log::warn("settings-backup-remove-failed", &[("error", &e.to_string())]);
    }
}

fn log_outdated(dir: &Path) {
    crate::log::warn("settings-trial-snapshot-outdated", &[("dir", &dir.display().to_string())]);
}

/// Trial edits may be in `panel.json` now: the snapshot is there.
pub fn has_trial_backup(dir: &Path) -> bool {
    dir.join(BACKUP_NAME).exists()
}

/// What became of a snapshot.
enum Settled {
    /// there was none
    None,
    /// the trial edits are undone
    Restored,
    /// there was nothing of the trial to take out of `panel.json`, or it is not a document any more: it stays, the snapshot is gone
    Left,
}

/// Undoes the trial edits by the snapshot and removes the snapshot; `Ok(false)` when nothing was put back: there is no snapshot, or
/// nothing of the trial is in the file. Idempotent: an interruption between the two steps is finished by the next call. The caller is
/// the settings window itself or holds the window's single-instance lock (no window is alive).
pub fn restore_trial_backup(dir: &Path) -> io::Result<bool> {
    settle_trial_backup(dir).map(|settled| matches!(settled, Settled::Restored))
}

/// The verdict on a snapshot, under `panel.lock` like every write of the file. The file is written first, the snapshot removed after.
fn settle_trial_backup(dir: &Path) -> io::Result<Settled> {
    if !has_trial_backup(dir) {
        return Ok(Settled::None);
    }
    let _lock = lock_panel(dir)?;
    let snapshot_path = dir.join(BACKUP_NAME);
    let Some(bytes) = read_if_there(&snapshot_path)? else { return Ok(Settled::None) };
    let Some(Snapshot { journal, original, .. }) = parse_snapshot(&bytes) else {
        // not ours: panel.json stays as it is, and the unreadable snapshot does not come back at every start
        remove_backup(dir)?;
        return Err(io::Error::new(ErrorKind::InvalidData, format!("{} is not a snapshot", snapshot_path.display())));
    };
    let cfg = dir.join("panel.json");
    let current = read_if_there(&cfg)?;
    let settled = match journal {
        None => {
            put_back(&cfg, current.as_deref(), original)?;
            Settled::Restored
        }
        Some(journal) if journal.to.is_none() => Settled::Left,
        Some(journal) => {
            let found = mark(current.as_deref());
            let missed = journal.missed(&found);
            if journal.alone && (missed || journal.to.as_ref() == Some(&found)) {
                put_back(&cfg, current.as_deref(), original)?;
                Settled::Restored
            } else {
                // somebody may have written after a last write that never landed: the file then holds the values of the write before
                let fields: &[Field] = if missed { &[] } else { &journal.fields };
                undo_fields(dir, current.as_deref(), original, [fields, &journal.was])?
            }
        }
    };
    remove_backup(dir)?;
    Ok(settled)
}

/// `panel.json` becomes byte for byte what it was (`None`: it goes away).
fn put_back(cfg: &Path, current: Option<&[u8]>, original: Option<&[u8]>) -> io::Result<()> {
    if current == original {
        return Ok(());
    }
    match original {
        Some(bytes) => crate::atomic::replace(cfg, bytes),
        None => match crate::atomic::remove(cfg) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    }
}

/// Somebody else wrote `panel.json` during the trial: only the fields that still hold the trial's values go back.
fn undo_fields(dir: &Path, current: Option<&[u8]>, original: Option<&[u8]>, lists: [&[Field]; 2]) -> io::Result<Settled> {
    let Some(now) = current.and_then(parse_object) else {
        log_outdated(dir);
        return Ok(Settled::Left);
    };
    let base = document(original);
    let mut result = now.clone();
    for fields in lists {
        revert_all(&mut result, fields.iter(), &base);
    }
    if same(&now, &result) {
        return Ok(Settled::Left);
    }
    let cfg = dir.join("panel.json");
    if same(&base, &result) {
        put_back(&cfg, current, original)?;
    } else {
        // the text `sky-panel set` would write
        crate::atomic::replace(&cfg, format!("{}\n", result.dumps_indent(2)).as_bytes())?;
    }
    Ok(Settled::Restored)
}

/// `btoa(JSON.stringify(...))`: standard base64 with padding (the text `restore` decodes).
pub fn b64_encode(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(chunk.get(1).copied().unwrap_or(0)) << 8) | u32::from(chunk.get(2).copied().unwrap_or(0));
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { A[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { A[n as usize & 63] as char } else { '=' });
    }
    out
}

pub struct Session {
    runner: Runner,
    /// where `panel.json` and the snapshot of the trial edits are
    config_dir: PathBuf,
    /// what the page shows: the effective state the helper last printed (`{items, look}`)
    pub state: Value,
    saved: Option<Value>,
    /// unsaved changes since the snapshot
    pub dirty: bool,
    /// the last refused write's message (the original shows nothing and asks for the truth again)
    pub error: Option<String>,
    /// how many changes the page made (the shell's Apply button follows it)
    pub runs: u32,
    /// how many changes of the page were refused (the shell's OK stays with the page that has a new one); a failed read is not one
    pub(crate) refusals: u32,
}

impl Session {
    /// Opens the session: one `get`.
    pub fn open(runner: Runner) -> Session {
        let config_dir = runner.config_dir.clone();
        let mut s = Session { runner, config_dir, state: Value::Null, saved: None, dirty: false, error: None, runs: 0, refusals: 0 };
        s.exec(&["get".to_string()]);
        if s.saved.is_none() {
            s.saved = Some(s.state.clone());
        }
        s
    }

    pub fn ready(&self) -> bool {
        self.state.is_object()
    }

    /// Runs a command; true when the helper answered with a state.
    fn exec(&mut self, args: &[String]) -> bool {
        let out = self.runner.invoke(args);
        match (out.code, serde_json::from_str::<Value>(out.stdout.trim())) {
            (0, Ok(v)) if v.is_object() => {
                self.state = v;
                true
            }
            (code, parsed) => {
                let msg = out.stderr.trim();
                let msg = if msg.is_empty() { format!("exit {code}{}", if parsed.is_err() { ", no state" } else { "" }) } else { msg.to_string() };
                crate::log::warn("settings-set", &[("error", &msg)]);
                self.error = Some(msg);
                false
            }
        }
    }

    /// A command outside the session's bookkeeping (`apps`).
    pub fn run_raw(&mut self, args: &[String]) -> Outcome {
        self.runner.invoke(args)
    }

    /// `session.run(verb, args)` (QML:63-68): the verb with the page's arguments; the answer replaces the state, a refusal is followed by one
    /// `get`.
    pub fn run(&mut self, verb: &str, args: &[String]) {
        // this very edit made the snapshot
        let mut kept = false;
        if !self.dirty {
            // what a cancel goes back to is the state before the first edit, not that of the window's opening: another program may have
            // changed the file since
            if self.exec(&["get".to_string()]) {
                self.saved = Some(self.state.clone());
            }
            // the first trial edit since the snapshot: keep the file as it is before it changes (a refused snapshot is no reason to
            // refuse the person's edit: the window still rolls back by itself on every clean way out)
            match take_backup(&self.config_dir) {
                Ok(new) => kept = new,
                Err(e) => crate::log::error("settings-backup-failed", &[("error", &e.to_string())]),
            }
        }
        let mut cmd = vec![verb.to_string()];
        cmd.extend(args.iter().cloned());
        self.error = None;
        if self.exec(&cmd) {
            self.dirty = true;
            self.runs += 1;
        } else {
            self.refusals += 1;
            if kept {
                drop_backup(&self.config_dir);
            }
            let keep = self.error.take();
            self.exec(&["get".to_string()]);
            self.error = keep;
        }
    }

    /// `session.set({path: value})`: a `null` value is the word `null`.
    pub fn set(&mut self, pairs: &[(String, Option<String>)]) {
        let args: Vec<String> = pairs.iter().map(|(k, v)| format!("{k}={}", v.as_deref().unwrap_or("null"))).collect();
        self.run("set", &args);
    }

    /// OK / Apply: what is shown becomes the snapshot.
    pub fn save(&mut self) {
        if self.dirty {
            drop_backup(&self.config_dir);
        }
        self.dirty = false;
        self.saved = Some(self.state.clone());
    }

    /// The end of the session (Component.onDestruction): unsaved changes are undone, `panel.json` is again what it was before them.
    pub fn close(&mut self) {
        if !self.dirty {
            return;
        }
        match settle_trial_backup(&self.config_dir) {
            // left: the file holds somebody else's edit, which the saved state must not be written over
            Ok(Settled::Restored | Settled::Left) => {
                self.dirty = false;
                self.exec(&["get".to_string()]);
            }
            // the first trial edit could not keep the file
            Ok(Settled::None) => self.restore_saved(),
            Err(e) => {
                crate::log::error("settings-restore", &[("error", &e.to_string())]);
                // what was there was no copy of the file and is gone; a copy that stayed is put back by the next window or panel start
                if e.kind() == ErrorKind::InvalidData {
                    self.restore_saved();
                }
            }
        }
    }

    /// The way back without a copy of the file: the effective state of before the trial edits is written.
    fn restore_saved(&mut self) {
        let Some(saved) = &self.saved else { return };
        let json = serde_json::to_string(saved).unwrap_or_default();
        let cmd = vec!["restore".to_string(), format!("state={}", b64_encode(json.as_bytes()))];
        if self.exec(&cmd) {
            self.dirty = false;
            drop_backup(&self.config_dir);
        } else {
            crate::log::error("settings-restore", &[("error", self.error.as_deref().unwrap_or(""))]);
        }
    }

    // ---- reading the state --------------------------------------------------------------------------------------------------------

    pub fn look(&self) -> &Value {
        &self.state["look"]
    }

    pub fn items(&self) -> &[Value] {
        self.state["items"].as_array().map_or(&[], Vec::as_slice)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    /// A session over a private config directory (the real `run_set`, real files).
    pub(crate) fn temp_session(initial: Option<&str>) -> (Session, crate::scratch::ScratchDir) {
        let dir = crate::scratch::ScratchDir::new("settingswin");
        let cfg = dir.join("sky-desktop");
        std::fs::create_dir_all(&cfg).unwrap_or_default();
        if let Some(text) = initial {
            std::fs::write(cfg.join("panel.json"), text).unwrap_or_default();
        }
        let root = dir.path().to_path_buf();
        let record_dir = cfg.clone();
        let runner = Runner::new(cfg.clone(), move |args: &[String]| {
            let home = root.to_string_lossy().into_owned();
            let env = move |k: &str| match k {
                "XDG_CONFIG_HOME" | "HOME" => Some(home.clone()),
                _ => None,
            };
            let ctx = Ctx { env: &env, fc: &SystemFcMatch, cwd: root.clone(), pid: std::process::id() };
            crate::cli::run_trial(args, &ctx, &mut |text| record_trial_text(&record_dir, text))
        });
        (Session::open(runner), dir)
    }

    /// A factory of runners over one private config directory (the shell opens a session per page).
    pub(crate) fn temp_factory(initial: Option<&str>) -> (Box<dyn Fn() -> Runner>, crate::scratch::ScratchDir) {
        let dir = crate::scratch::ScratchDir::new("settingswin");
        let cfg = dir.join("sky-desktop");
        std::fs::create_dir_all(&cfg).unwrap_or_default();
        if let Some(text) = initial {
            std::fs::write(cfg.join("panel.json"), text).unwrap_or_default();
        }
        let root = dir.path().to_path_buf();
        let factory = move || -> Runner {
            let root = root.clone();
            let record_dir = root.join("sky-desktop");
            Runner::new(root.join("sky-desktop"), move |args: &[String]| {
                let home = root.to_string_lossy().into_owned();
                let env = move |k: &str| match k {
                    "XDG_CONFIG_HOME" | "HOME" => Some(home.clone()),
                    _ => None,
                };
                let ctx = Ctx { env: &env, fc: &SystemFcMatch, cwd: root.clone(), pid: std::process::id() };
                crate::cli::run_trial(args, &ctx, &mut |text| record_trial_text(&record_dir, text))
            })
        };
        (Box::new(factory), dir)
    }

    fn read_json(dir: &std::path::Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(dir.join("sky-desktop/panel.json")).unwrap_or_default()).unwrap_or(Value::Null)
    }

    // P8-1: the clock went back after a write was numbered with it (`panel.seq` holds a number from the "future")
    #[test]
    fn a_number_from_the_future_in_panel_seq_does_not_stop_the_window_saving() {
        let (mut s, dir) = temp_session(None);
        std::fs::create_dir_all(dir.join("sky-desktop")).unwrap_or_default();
        std::fs::write(dir.join("sky-desktop/panel.seq"), "99999999999999999\n").unwrap_or_default();
        s.set(&[("look.text_scale".into(), Some("1.15".into()))]);
        assert_eq!(s.error, None);
        assert_eq!(read_json(&dir)["look"]["text_scale"], serde_json::json!(1.15));
        s.close();
        assert!(!dir.join("sky-desktop/panel.json").exists(), "the close restores too: there was no file, there is none again");
    }

    // P8-4: one value of the wrong type makes the whole file the built-in panel; the first write keeps the person's file beside
    #[test]
    fn a_panel_json_that_cannot_be_used_is_kept_beside_before_the_first_write() {
        let broken = r#"{"items": [], "look": {"text_scale": "big"}}"#;
        let (mut s, dir) = temp_session(Some(broken));
        let kept = dir.join("sky-desktop/panel.json.broken");
        assert!(!kept.exists(), "reading alone keeps nothing");
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        assert_eq!(s.error, None);
        assert_eq!(std::fs::read_to_string(&kept).unwrap_or_default(), broken);
        assert_eq!(read_json(&dir)["look"]["accent"], serde_json::json!("#112233"));
    }

    // P8-2: a tray item's id has dots of its own; the property is the last segment of the path
    #[test]
    fn an_item_whose_id_has_dots_is_set_by_its_whole_id() {
        let (mut s, dir) = temp_session(Some(r#"{"items": [{"kind": "sni", "id": "org.example.Dotted.Item"}]}"#));
        s.set(&[("item.org.example.Dotted.Item.visible".into(), Some("false".into()))]);
        assert_eq!(s.error, None);
        let items = read_json(&dir)["items"].as_array().cloned().unwrap_or_default();
        let item = items.iter().find(|it| it["id"] == serde_json::json!("org.example.Dotted.Item"));
        assert_eq!(item.map(|it| it["visible"].clone()), Some(serde_json::json!(false)));
    }

    #[test]
    fn base64_matches_btoa() {
        assert_eq!(b64_encode(b""), "");
        assert_eq!(b64_encode(b"f"), "Zg==");
        assert_eq!(b64_encode(b"fo"), "Zm8=");
        assert_eq!(b64_encode(b"foo"), "Zm9v");
        assert_eq!(b64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn a_set_changes_panel_json_and_the_state() {
        let (mut s, dir) = temp_session(None);
        assert!(s.ready());
        s.set(&[("look.text_scale".into(), Some("1.15".into()))]);
        assert_eq!(s.look()["text_scale"], serde_json::json!(1.15));
        assert!(s.dirty);
        assert_eq!(read_json(&dir)["look"]["text_scale"], serde_json::json!(1.15));
    }

    #[test]
    fn closing_a_dirty_session_restores_the_snapshot() {
        let (mut s, dir) = temp_session(None);
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        assert_eq!(read_json(&dir)["look"]["accent"], serde_json::json!("#112233"));
        s.close();
        assert_eq!(read_json(&dir)["look"]["accent"], Value::Null);
    }

    #[test]
    fn apply_keeps_the_change_over_a_later_close() {
        let (mut s, dir) = temp_session(None);
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        s.save();
        assert!(!s.dirty);
        s.set(&[("look.light".into(), Some("#445566".into()))]);
        s.close();
        let j = read_json(&dir);
        assert_eq!(j["look"]["accent"], serde_json::json!("#112233"));
        assert_eq!(j["look"]["light"], Value::Null);
    }

    #[test]
    fn a_refused_write_keeps_the_file_state_and_reports() {
        let (mut s, _dir) = temp_session(None);
        s.set(&[("look.accent".into(), Some("red".into()))]);
        assert!(s.error.as_deref().is_some_and(|e| e.contains("invalid colour")));
        assert!(s.look()["accent"].is_null());
    }

    #[test]
    fn a_refused_write_keeps_the_session_clean_and_removes_its_backup() {
        let (mut s, dir) = temp_session(None);
        let runs = s.runs;
        s.set(&[("look.accent".into(), Some("red".into()))]);
        assert!(s.error.is_some());
        assert!(!s.dirty);
        assert_eq!(s.runs, runs);
        assert!(!backup_file(&dir).exists());
    }

    #[test]
    fn a_clean_session_does_not_touch_the_file() {
        let (mut s, dir) = temp_session(None);
        let before = std::fs::metadata(dir.join("sky-desktop/panel.json")).is_ok();
        s.close();
        assert_eq!(std::fs::metadata(dir.join("sky-desktop/panel.json")).is_ok(), before);
    }

    fn backup_file(dir: &std::path::Path) -> std::path::PathBuf {
        dir.join("sky-desktop").join(BACKUP_NAME)
    }

    /// The snapshot without its journal line: the kept copy.
    fn kept_copy(dir: &std::path::Path) -> Vec<u8> {
        let bytes = std::fs::read(backup_file(dir)).unwrap_or_default();
        parse_snapshot(&bytes).map(|snapshot| snapshot.kept.to_vec()).unwrap_or_default()
    }

    // P8-3: the first trial edit keeps the file as it was; a window that is killed (no close) is undone by the restore
    #[test]
    fn the_first_trial_edit_keeps_the_snapshot_and_the_restore_brings_the_original_bytes_back() {
        let original = "{\"items\": [],   \"look\": {\"accent\": \"#abcdef\"}}\n";
        let (mut s, dir) = temp_session(Some(original));
        let cfg = dir.join("sky-desktop/panel.json");
        assert!(!backup_file(&dir).exists(), "opening and reading keeps nothing");
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        assert!(backup_file(&dir).exists());
        assert_ne!(std::fs::read_to_string(&cfg).unwrap_or_default(), original);
        s.set(&[("look.light".into(), Some("#445566".into()))]);
        assert_eq!(kept_copy(&dir).get(1..), Some(original.as_bytes()), "the second edit does not replace the kept copy");
        // the window dies here: no close()
        std::mem::forget(s);
        assert_eq!(restore_trial_backup(&dir.join("sky-desktop")).ok(), Some(true));
        assert_eq!(std::fs::read_to_string(&cfg).unwrap_or_default(), original);
        assert!(!backup_file(&dir).exists());
        assert_eq!(restore_trial_backup(&dir.join("sky-desktop")).ok(), Some(false), "a second restore does nothing");
        assert_eq!(std::fs::read_to_string(&cfg).unwrap_or_default(), original);
    }

    #[test]
    fn a_panel_json_that_was_absent_is_absent_again_after_the_restore() {
        let (mut s, dir) = temp_session(None);
        let cfg = dir.join("sky-desktop/panel.json");
        assert!(!cfg.exists());
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        assert!(cfg.exists());
        std::mem::forget(s);
        assert_eq!(restore_trial_backup(&dir.join("sky-desktop")).ok(), Some(true));
        assert!(!cfg.exists());
        assert!(!backup_file(&dir).exists());
    }

    // settings kept in a folder of dotfiles, the file there or not yet
    #[test]
    fn a_panel_json_that_is_a_link_is_one_after_the_restore_too() {
        for original in [Some("{\"items\": [],   \"look\": {}}\n"), None] {
            let (factory, dir) = temp_factory(None);
            let (cfg, file) = (dir.join("sky-desktop/panel.json"), dir.join("dotfile.json"));
            if let Some(text) = original {
                std::fs::write(&file, text).unwrap_or_default();
            }
            assert!(std::os::unix::fs::symlink("../dotfile.json", &cfg).is_ok());
            let mut s = Session::open(factory());
            s.set(&[("look.accent".into(), Some("#112233".into()))]);
            assert_eq!(read_json(&dir)["look"]["accent"], serde_json::json!("#112233"));
            assert!(std::fs::read_to_string(&file).unwrap_or_default().contains("#112233"), "the file behind the link");
            s.close();
            assert!(!s.dirty);
            assert_eq!(std::fs::read_link(&cfg).ok().as_deref(), Some(Path::new("../dotfile.json")));
            assert_eq!(std::fs::read_to_string(&file).ok().as_deref(), original);
        }
    }

    #[test]
    fn a_restore_without_a_snapshot_changes_nothing() {
        let (s, dir) = temp_session(Some("{\"items\": []}\n"));
        let before = std::fs::read(dir.join("sky-desktop/panel.json")).unwrap_or_default();
        assert_eq!(restore_trial_backup(&dir.join("sky-desktop")).ok(), Some(false));
        assert_eq!(std::fs::read(dir.join("sky-desktop/panel.json")).unwrap_or_default(), before);
        drop(s);
    }

    #[test]
    fn a_clean_end_removes_the_snapshot_by_apply_and_by_close() {
        let (mut s, dir) = temp_session(None);
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        assert!(backup_file(&dir).exists());
        s.save();
        assert!(!backup_file(&dir).exists(), "Apply settles the edits");
        s.set(&[("look.light".into(), Some("#445566".into()))]);
        assert!(String::from_utf8_lossy(&kept_copy(&dir)).contains("#112233"), "the new snapshot is the applied state");
        s.close();
        assert!(!backup_file(&dir).exists(), "Cancel settles the edits");
        assert_eq!(read_json(&dir)["look"]["accent"], serde_json::json!("#112233"));
    }

    #[test]
    fn closing_after_a_trial_edit_leaves_an_unusable_panel_json_as_the_person_wrote_it() {
        for broken in [r#"{"items": [], "look": {"text_scale": "big"}}"#, "{ not json"] {
            let (mut s, dir) = temp_session(Some(broken));
            s.set(&[("look.accent".into(), Some("#112233".into()))]);
            assert_eq!(s.error, None);
            assert!(s.dirty);
            s.close();
            assert!(!s.dirty);
            assert_eq!(std::fs::read_to_string(dir.join("sky-desktop/panel.json")).unwrap_or_default(), broken);
            assert!(!backup_file(&dir).exists());
        }
    }

    #[test]
    fn closing_after_a_trial_edit_without_a_panel_json_leaves_none() {
        let (mut s, dir) = temp_session(None);
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        assert!(dir.join("sky-desktop/panel.json").exists());
        s.close();
        assert!(!s.dirty);
        assert!(s.look()["accent"].is_null(), "the state is read again");
        assert!(!dir.join("sky-desktop/panel.json").exists());
    }

    // the copy of the file is missing or is not one: the state of before the edits is written back instead
    #[test]
    fn closing_without_a_usable_snapshot_still_rolls_the_edit_back() {
        for garbage in [None, Some("garbage")] {
            let (mut s, dir) = temp_session(Some(r##"{"items": [], "look": {"accent": "#abcdef"}}"##));
            s.set(&[("look.accent".into(), Some("#112233".into()))]);
            match garbage {
                Some(text) => std::fs::write(backup_file(&dir), text).unwrap_or_default(),
                None => std::fs::remove_file(backup_file(&dir)).unwrap_or_default(),
            }
            s.close();
            assert!(!s.dirty);
            assert_eq!(read_json(&dir)["look"]["accent"], serde_json::json!("#abcdef"));
            assert!(!backup_file(&dir).exists());
        }
    }

    #[test]
    fn closing_after_apply_and_a_second_edit_brings_the_applied_bytes_back() {
        let (mut s, dir) = temp_session(None);
        let cfg = dir.join("sky-desktop/panel.json");
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        s.save();
        let applied = std::fs::read(&cfg).unwrap_or_default();
        assert!(!applied.is_empty());
        s.set(&[("look.light".into(), Some("#445566".into()))]);
        s.close();
        assert_eq!(std::fs::read(&cfg).unwrap_or_default(), applied);
    }

    // the page is left with a restore that failed (a disk error); the next page's edits do not write over what it goes back to
    #[test]
    fn a_snapshot_that_could_not_be_restored_outlives_the_next_edits() {
        let original = "{\"items\": [],   \"look\": {\"accent\": \"#abcdef\"}}\n";
        let (factory, dir) = temp_factory(Some(original));
        let lock = dir.join("sky-desktop/panel.lock");
        let mut first = Session::open(factory());
        first.set(&[("look.accent".into(), Some("#112233".into()))]);
        // the restore fails before it writes
        std::fs::remove_file(&lock).unwrap_or_default();
        std::fs::create_dir(&lock).unwrap_or_default();
        first.close();
        assert!(first.dirty);
        std::fs::remove_dir(&lock).unwrap_or_default();
        let kept = std::fs::read(backup_file(&dir)).unwrap_or_default();
        assert_eq!(kept_copy(&dir).get(1..), Some(original.as_bytes()));

        let mut second = Session::open(factory());
        // a refused first edit does not drop it either
        second.set(&[("look.accent".into(), Some("red".into()))]);
        assert!(second.error.is_some());
        assert_eq!(std::fs::read(backup_file(&dir)).unwrap_or_default(), kept);
        second.set(&[("look.light".into(), Some("#445566".into()))]);
        assert_eq!(kept_copy(&dir).get(1..), Some(original.as_bytes()));
        second.close();
        assert!(!second.dirty);
        assert_eq!(std::fs::read_to_string(dir.join("sky-desktop/panel.json")).unwrap_or_default(), original);
        assert!(!backup_file(&dir).exists());
    }

    #[test]
    fn a_snapshot_that_is_not_ours_is_dropped_and_panel_json_is_left_alone() {
        let (s, dir) = temp_session(Some("{\"items\": []}\n"));
        let before = std::fs::read(dir.join("sky-desktop/panel.json")).unwrap_or_default();
        std::fs::write(backup_file(&dir), "garbage").unwrap_or_default();
        assert!(restore_trial_backup(&dir.join("sky-desktop")).is_err());
        assert!(!backup_file(&dir).exists());
        assert_eq!(std::fs::read(dir.join("sky-desktop/panel.json")).unwrap_or_default(), before);
        drop(s);
    }

    /// `sky-panel set <arg>` of a person: past the window, over the same config directory.
    fn person_sets(dir: &crate::scratch::ScratchDir, arg: &str) {
        let home = dir.path().to_string_lossy().into_owned();
        let env = move |k: &str| match k {
            "XDG_CONFIG_HOME" | "HOME" => Some(home.clone()),
            _ => None,
        };
        let ctx = Ctx { env: &env, fc: &SystemFcMatch, cwd: dir.path().to_path_buf(), pid: std::process::id() };
        let out = crate::cli::run_set(&["set".to_string(), arg.to_string()], &ctx);
        assert_eq!(out.code, 0, "{}", out.stderr);
    }

    /// A page makes a trial edit and its restore fails: the snapshot stays, with no window left to own it.
    fn leave_a_snapshot_behind(factory: &dyn Fn() -> Runner, dir: &crate::scratch::ScratchDir) {
        let lock = dir.join("sky-desktop/panel.lock");
        let mut page = Session::open(factory());
        page.set(&[("look.accent".into(), Some("#112233".into()))]);
        std::fs::remove_file(&lock).unwrap_or_default();
        std::fs::create_dir(&lock).unwrap_or_default();
        page.close();
        assert!(page.dirty);
        std::fs::remove_dir(&lock).unwrap_or_default();
        assert!(dir.join("sky-desktop").join(BACKUP_NAME).exists());
    }

    const ORIGINAL: &str = "{\"items\": [],   \"look\": {\"accent\": \"#abcdef\"}}\n";

    /// The trial's accent is undone and the person's light stays.
    fn assert_accent_back_light_kept(dir: &crate::scratch::ScratchDir) {
        let j = read_json(dir);
        assert_eq!(j["look"]["accent"], serde_json::json!("#abcdef"));
        assert_eq!(j["look"]["light"], serde_json::json!("#445566"));
    }

    #[test]
    fn a_persons_edit_after_a_failed_restore_stays_and_the_trial_edit_is_undone() {
        let (factory, dir) = temp_factory(Some(ORIGINAL));
        leave_a_snapshot_behind(&*factory, &dir);
        person_sets(&dir, "look.light=#445566");
        assert_eq!(restore_trial_backup(&dir.join("sky-desktop")).ok(), Some(true));
        assert_accent_back_light_kept(&dir);
        assert!(!backup_file(&dir).exists());
    }

    #[test]
    fn a_leftover_snapshot_nobody_wrote_past_is_applied() {
        let (factory, dir) = temp_factory(Some(ORIGINAL));
        leave_a_snapshot_behind(&*factory, &dir);
        assert_eq!(restore_trial_backup(&dir.join("sky-desktop")).ok(), Some(true));
        assert_eq!(std::fs::read_to_string(dir.join("sky-desktop/panel.json")).unwrap_or_default(), ORIGINAL);
        assert!(!backup_file(&dir).exists());
    }

    #[test]
    fn a_kill_between_the_record_and_the_write_still_restores() {
        let (mut s, dir) = temp_session(Some(ORIGINAL));
        let cfg = dir.join("sky-desktop");
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        std::mem::forget(s);
        assert!(record_trial_text(&cfg, b"recorded, never written").is_ok());
        let bytes = std::fs::read(backup_file(&dir)).unwrap_or_default();
        let journal = parse_snapshot(&bytes).and_then(|snapshot| snapshot.journal);
        assert_eq!(journal.and_then(|journal| journal.to), Some(fingerprint(b"recorded, never written")));
        assert_eq!(restore_trial_backup(&cfg).ok(), Some(true));
        assert_eq!(std::fs::read_to_string(cfg.join("panel.json")).unwrap_or_default(), ORIGINAL);
    }

    // the window died before its first write: nothing in the file is the trial's
    #[test]
    fn a_snapshot_of_a_trial_that_wrote_nothing_undoes_nothing() {
        let (s, dir) = temp_session(Some(ORIGINAL));
        let cfg = dir.join("sky-desktop");
        std::mem::forget(s);
        assert_eq!(take_backup(&cfg).ok(), Some(true));
        person_sets(&dir, "look.light=#445566");
        let edited = std::fs::read(cfg.join("panel.json")).unwrap_or_default();
        assert_eq!(restore_trial_backup(&cfg).ok(), Some(false));
        assert_eq!(std::fs::read(cfg.join("panel.json")).unwrap_or_default(), edited);
        assert!(!backup_file(&dir).exists());
    }

    #[test]
    fn cancel_after_an_edit_from_outside_leaves_that_edit() {
        let (mut s, dir) = temp_session(Some(ORIGINAL));
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        person_sets(&dir, "look.light=#445566");
        s.close();
        assert!(!s.dirty);
        assert_eq!(s.look()["light"], serde_json::json!("#445566"), "the state is read again");
        assert_accent_back_light_kept(&dir);
        assert!(!backup_file(&dir).exists());
    }

    /// A trial edit, an edit from outside, another trial edit.
    fn trial_outside_trial() -> (Session, crate::scratch::ScratchDir) {
        let (mut s, dir) = temp_session(Some(ORIGINAL));
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        person_sets(&dir, "look.light=#445566");
        s.set(&[("look.muted".into(), Some("#778899".into()))]);
        assert_eq!(s.error, None);
        (s, dir)
    }

    #[test]
    fn an_outside_edit_between_two_trial_edits_stays_after_cancel() {
        let (mut s, dir) = trial_outside_trial();
        s.close();
        assert!(!s.dirty);
        assert_accent_back_light_kept(&dir);
        assert_eq!(read_json(&dir)["look"]["muted"], Value::Null);
    }

    #[test]
    fn a_field_changed_from_outside_after_the_trial_keeps_the_outside_value() {
        let (mut s, dir) = temp_session(Some(ORIGINAL));
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        s.set(&[("look.light".into(), Some("#445566".into()))]);
        person_sets(&dir, "look.accent=#999999");
        s.close();
        assert_eq!(read_json(&dir)["look"]["accent"], serde_json::json!("#999999"));
        assert_eq!(read_json(&dir)["look"]["light"], Value::Null);
    }

    #[test]
    fn an_outside_value_that_a_later_trial_edit_covered_comes_back() {
        let (mut s, dir) = temp_session(Some(ORIGINAL));
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        person_sets(&dir, "look.accent=#999999");
        s.set(&[("look.accent".into(), Some("#333333".into()))]);
        s.close();
        assert_eq!(read_json(&dir)["look"]["accent"], serde_json::json!("#999999"));
    }

    #[test]
    fn a_killed_windows_trial_edits_are_undone_around_an_outside_edit() {
        let (s, dir) = trial_outside_trial();
        std::mem::forget(s);
        assert_eq!(restore_trial_backup(&dir.join("sky-desktop")).ok(), Some(true));
        assert_accent_back_light_kept(&dir);
        assert_eq!(read_json(&dir)["look"]["muted"], Value::Null);
        assert!(!backup_file(&dir).exists());
    }

    #[test]
    fn keys_the_trial_brought_go_and_an_outside_key_beside_them_stays() {
        let (mut s, dir) = temp_session(Some(r#"{"items": []}"#));
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        person_sets(&dir, "look.light=#445566");
        s.close();
        assert_eq!(read_json(&dir), serde_json::json!({"items": [], "look": {"light": "#445566"}}));
    }

    fn item_of<'a>(panel: &'a Value, id: &str) -> Option<&'a Value> {
        panel["items"].as_array()?.iter().find(|it| it["id"] == serde_json::json!(id))
    }

    #[test]
    fn items_changed_by_both_are_undone_one_by_one() {
        // two items of a kind there may be many of (of `sni`, as of a built-in kind, panel.json keeps the first only)
        let initial = r##"{"items": [{"kind": "command", "id": "a", "exec": "true"}, {"kind": "command", "id": "b", "exec": "true"}], "look": {"accent": "#abcdef"}}"##;
        let (mut s, dir) = temp_session(Some(initial));
        s.set(&[("item.a.visible".into(), Some("false".into()))]);
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        person_sets(&dir, "item.b.visible=false");
        s.close();
        let j = read_json(&dir);
        assert_eq!(j["look"]["accent"], serde_json::json!("#abcdef"));
        assert_ne!(item_of(&j, "a").map(|it| it["visible"].clone()), Some(serde_json::json!(false)));
        assert_eq!(item_of(&j, "b").map(|it| it["visible"].clone()), Some(serde_json::json!(false)));
    }

    /// A `panel.json` of command items, each an id, its command and whether it is shown.
    fn commands(items: &[(&str, &str, bool)]) -> String {
        let items: Vec<Value> =
            items.iter().map(|&(id, exec, visible)| serde_json::json!({"kind": "command", "id": id, "exec": exec, "visible": visible})).collect();
        serde_json::json!({"items": items}).to_string()
    }

    /// Cancel after the trial wrote `trials` one by one and somebody else then wrote `theirs`, against what is `expected`.
    fn assert_cancel(original: &str, trials: &[&str], theirs: &str, expected: &str) {
        let (s, dir) = temp_session(Some(original));
        std::mem::forget(s);
        let cfg = dir.join("sky-desktop");
        assert_eq!(take_backup(&cfg).ok(), Some(true));
        for trial in trials {
            assert!(record_trial_text(&cfg, trial.as_bytes()).is_ok());
            std::fs::write(cfg.join("panel.json"), trial).unwrap_or_default();
        }
        std::fs::write(cfg.join("panel.json"), theirs).unwrap_or_default();
        assert!(restore_trial_backup(&cfg).is_ok());
        assert_eq!(read_json(&dir), serde_json::from_str::<Value>(expected).unwrap_or_default());
    }

    #[test]
    fn another_field_of_the_item_the_trial_changed_stays_as_somebody_else_left_it() {
        assert_cancel(
            &commands(&[("a", "true", true)]),
            &[&commands(&[("a", "true", false)])],
            &commands(&[("a", "date", false)]),
            &commands(&[("a", "date", true)]),
        );
    }

    #[test]
    fn a_field_of_an_item_that_somebody_else_wrote_last_stays_theirs() {
        let theirs = commands(&[("a", "date", true)]);
        assert_cancel(&commands(&[("a", "true", true)]), &[&commands(&[("a", "false", true)])], &theirs, &theirs);
    }

    #[test]
    fn the_trials_order_goes_back_and_somebody_elses_field_of_an_item_stays() {
        assert_cancel(
            &commands(&[("a", "true", true), ("b", "true", true), ("c", "true", true)]),
            &[&commands(&[("c", "true", true), ("a", "true", true), ("b", "true", true)])],
            &commands(&[("c", "true", true), ("a", "date", true), ("b", "true", true)]),
            &commands(&[("a", "date", true), ("b", "true", true), ("c", "true", true)]),
        );
    }

    #[test]
    fn an_item_the_trial_removed_is_back_at_its_place() {
        let original = commands(&[("a", "true", true), ("b", "true", true), ("c", "true", true)]);
        let theirs = commands(&[("a", "true", true), ("c", "true", false)]);
        let expected = commands(&[("a", "true", true), ("b", "true", true), ("c", "true", false)]);
        assert_cancel(&original, &[&commands(&[("a", "true", true), ("c", "true", true)])], &theirs, &expected);
        // the order was in the journal before the removal
        let reordered = commands(&[("c", "true", true), ("a", "true", true), ("b", "true", true)]);
        let removed = commands(&[("c", "true", true), ("a", "true", true)]);
        let theirs = commands(&[("c", "true", false), ("a", "true", true)]);
        assert_cancel(&original, &[&reordered, &removed], &theirs, &expected);
    }

    #[test]
    fn an_item_the_trial_added_goes_and_somebody_elses_order_stays() {
        assert_cancel(
            &commands(&[("a", "true", true), ("b", "true", true)]),
            &[&commands(&[("a", "true", true), ("b", "true", true), ("x", "true", true)])],
            &commands(&[("b", "true", true), ("a", "true", true), ("x", "true", true)]),
            &commands(&[("b", "true", true), ("a", "true", true)]),
        );
    }

    #[test]
    fn an_item_somebody_else_added_stays_where_they_put_it_when_the_trials_order_goes_back() {
        assert_cancel(
            &commands(&[("a", "true", true), ("b", "true", true), ("c", "true", true)]),
            &[&commands(&[("b", "true", true), ("c", "true", true)])],
            &commands(&[("x", "true", true), ("b", "true", true), ("c", "true", true)]),
            &commands(&[("x", "true", true), ("a", "true", true), ("b", "true", true), ("c", "true", true)]),
        );
    }

    #[test]
    fn items_that_somebody_else_took_away_whole_stay_away() {
        let theirs = r##"{"look": {"accent": "#445566"}}"##;
        assert_cancel(&commands(&[("a", "true", true), ("b", "true", true)]), &[&commands(&[("b", "true", true)])], theirs, theirs);
    }

    #[test]
    fn a_list_with_two_equal_keys_and_a_list_of_strings_are_one_value() {
        for (old, new) in [
            (r#"{"l": [{"id": "a"}, {"id": "a"}]}"#, r#"{"l": [{"id": "a", "n": 1}, {"id": "a"}]}"#),
            (r#"{"l": ["a", "b"]}"#, r#"{"l": ["b", "a"]}"#),
        ] {
            let (old, new) = (pyvalue::parse(old), pyvalue::parse(new));
            assert!(old.is_ok() && new.is_ok());
            let mut changed = Vec::new();
            differences("", old.as_ref().ok(), new.as_ref().ok(), &mut changed);
            assert_eq!(changed, ["/l"]);
        }
    }

    #[test]
    fn a_panel_json_made_garbage_from_outside_is_left_alone_by_cancel() {
        let (mut s, dir) = temp_session(Some(ORIGINAL));
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        std::fs::write(dir.join("sky-desktop/panel.json"), "{ not json").unwrap_or_default();
        s.close();
        assert!(!s.dirty);
        assert_eq!(std::fs::read_to_string(dir.join("sky-desktop/panel.json")).unwrap_or_default(), "{ not json");
        assert!(!backup_file(&dir).exists());
    }

    // the journal holds the new value of a field, the file still the trial's earlier one
    #[test]
    fn a_kill_between_the_journal_and_the_file_undoes_the_earlier_trial_value() {
        let (s, dir) = trial_outside_trial();
        std::mem::forget(s);
        let cfg = dir.join("sky-desktop");
        let never_written = std::fs::read_to_string(cfg.join("panel.json")).unwrap_or_default().replace("#112233", "#333333");
        assert!(record_trial_text(&cfg, never_written.as_bytes()).is_ok());
        assert_eq!(restore_trial_backup(&cfg).ok(), Some(true));
        assert_accent_back_light_kept(&dir);
    }

    #[test]
    fn an_edit_from_outside_after_a_write_that_never_landed_stays_and_the_earlier_trial_value_goes() {
        let (mut s, dir) = temp_session(Some(ORIGINAL));
        let cfg = dir.join("sky-desktop");
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        std::mem::forget(s);
        let never_written = std::fs::read_to_string(cfg.join("panel.json")).unwrap_or_default().replace("#112233", "#333333");
        assert!(record_trial_text(&cfg, never_written.as_bytes()).is_ok());
        person_sets(&dir, "look.light=#445566");
        assert_eq!(restore_trial_backup(&cfg).ok(), Some(true));
        assert_accent_back_light_kept(&dir);
    }

    #[test]
    fn a_kill_between_putting_the_file_back_and_dropping_the_snapshot_is_harmless() {
        for outside in [false, true] {
            let (mut s, dir) = temp_session(Some(ORIGINAL));
            s.set(&[("look.accent".into(), Some("#112233".into()))]);
            if outside {
                person_sets(&dir, "look.light=#445566");
            }
            s.set(&[("look.muted".into(), Some("#778899".into()))]);
            std::mem::forget(s);
            let cfg = dir.join("sky-desktop");
            let snapshot = std::fs::read(backup_file(&dir)).unwrap_or_default();
            assert_eq!(restore_trial_backup(&cfg).ok(), Some(true));
            let undone = std::fs::read(cfg.join("panel.json")).unwrap_or_default();
            std::fs::write(backup_file(&dir), &snapshot).unwrap_or_default();
            assert!(restore_trial_backup(&cfg).is_ok());
            assert_eq!(std::fs::read(cfg.join("panel.json")).unwrap_or_default(), undone, "outside edit: {outside}");
            assert!(!backup_file(&dir).exists());
        }
    }

    #[test]
    fn the_next_page_keeps_the_leftover_snapshot_and_undoes_its_edits_too() {
        let (factory, dir) = temp_factory(Some(ORIGINAL));
        leave_a_snapshot_behind(&*factory, &dir);
        person_sets(&dir, "look.light=#445566");
        let mut next = Session::open(factory());
        next.set(&[("look.accent".into(), Some("#778899".into()))]);
        assert_eq!(kept_copy(&dir).get(1..), Some(ORIGINAL.as_bytes()));
        next.close();
        assert!(!next.dirty);
        assert_accent_back_light_kept(&dir);
    }

    #[test]
    fn an_edit_that_cannot_be_recorded_is_refused() {
        let (mut s, dir) = temp_session(Some(ORIGINAL));
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        let before = std::fs::read(dir.join("sky-desktop/panel.json")).unwrap_or_default();
        std::fs::remove_file(backup_file(&dir)).unwrap_or_default();
        std::fs::create_dir(backup_file(&dir)).unwrap_or_default();
        s.set(&[("look.light".into(), Some("#445566".into()))]);
        assert!(s.error.is_some());
        assert_eq!(std::fs::read(dir.join("sky-desktop/panel.json")).unwrap_or_default(), before);
    }
}
