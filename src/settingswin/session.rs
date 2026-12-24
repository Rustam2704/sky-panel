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
//!   when there was none), then one `get` reads it. A file the panel cannot use stays the person's text, not the built-in settings
//!   shown for it. Only without that copy (it could not be written, or is not one) the effective state is sent back:
//!   `restore state=<base64 of the snapshot JSON>`, as the original does. The original detaches that command because its runner dies
//!   with the page; here all of it runs before the window exits (a restore that fails is logged).
//!
//! A window that is killed or crashes never reaches that close (P8-3). So the session keeps the file's state "before the trial edits"
//! beside `panel.json` (`panel.json.before-trial`): written when the session turns dirty (the first trial edit), removed when it turns
//! clean again (`save`, or a `close` whose restore went through). One that is there is not written over while it still counts: after a
//! restore that failed (a full disk) the next page of the window begins with the edits still in `panel.json`, and what they are undone
//! to is the older state the snapshot holds.
//!
//! It counts only while `panel.json` still holds a text the trial wrote. Somebody may write the file past the window (`sky-panel set`
//! after a failed restore), and that edit must not be undone. So beside the snapshot lies `panel.json.trial-texts`: a fingerprint of
//! every text the trial wrote, added before the text replaces `panel.json` (a list, so that a kill between the two writes leaves the
//! earlier text recognised). A `panel.json` with any other text makes the snapshot outdated: it is removed, with a line in the log, and
//! the file stays. A snapshot without the list (an older build's) is applied as it is.
//! [`restore_trial_backup`] puts it back; it is idempotent and is run by the window that closes a dirty session and by whoever sees that
//! no window is alive: the panel the moment the window ends (`settingswin::restore_when_the_window_ends`), the start of the next window,
//! the start of the panel (`settingswin::restore_after_dead_window`).

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use rustix::fs::{FlockOperation, flock};
use serde_json::Value;

use crate::cli::{Ctx, Outcome};
use crate::settings::SystemFcMatch;

/// The snapshot "before the trial edits", beside `panel.json`.
const BACKUP_NAME: &str = "panel.json.before-trial";
/// First byte of the snapshot: the bytes of `panel.json` follow.
const TAG_FILE: u8 = b'F';
/// First (and only) byte of the snapshot when there was no `panel.json`.
const TAG_ABSENT: u8 = b'A';
/// Beside the snapshot: one line per text the trial wrote into `panel.json` (its [`fingerprint`]).
const RECORD_NAME: &str = "panel.json.trial-texts";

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

/// Keeps `panel.json` as it is now (or the fact that it is absent) before the first trial edit. False when a snapshot is there already
/// and still counts: earlier trial edits are neither kept nor undone yet, and it stays theirs. An outdated one gives way to a new one.
fn take_backup(dir: &Path) -> io::Result<bool> {
    fs::create_dir_all(dir)?;
    let _lock = lock_panel(dir)?;
    let cfg = dir.join("panel.json");
    if let Some(snapshot) = read_if_there(&dir.join(BACKUP_NAME))? {
        let outdated = match original_of(&snapshot) {
            Some(original) => {
                let current = read_if_there(&cfg)?;
                current.as_deref() != original && !trial_wrote(dir, current.as_deref())?
            }
            // not a snapshot: the restore says so and drops it
            None => false,
        };
        if !outdated {
            return Ok(false);
        }
        remove_backup(dir)?;
        log_outdated(dir);
    }
    // The list goes first and starts empty: a snapshot of this build is never without one, and a list left from another snapshot does not
    // vouch for this one.
    crate::atomic::replace(&dir.join(RECORD_NAME), b"")?;
    let snapshot = match read_if_there(&cfg)? {
        Some(bytes) => [&[TAG_FILE][..], &bytes].concat(),
        None => vec![TAG_ABSENT],
    };
    crate::atomic::replace(&dir.join(BACKUP_NAME), &snapshot).map(|()| true)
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

/// What `panel.json` was according to a snapshot: its bytes, or `Some(None)` for "there was none"; `None` when it is not a snapshot.
fn original_of(snapshot: &[u8]) -> Option<Option<&[u8]>> {
    match snapshot.split_first() {
        Some((&TAG_FILE, original)) => Some(Some(original)),
        Some((&TAG_ABSENT, [])) => Some(None),
        _ => None,
    }
}

/// FNV-1a 64 and the length. Written here because another build may read the list, and `DefaultHasher` may change between releases.
fn fingerprint(bytes: &[u8]) -> String {
    let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3));
    format!("{hash:016x} {}", bytes.len())
}

fn listed(record: &[u8], text: &[u8]) -> bool {
    let line = fingerprint(text);
    record.split(|&b| b == b'\n').any(|l| l == line.as_bytes())
}

/// Called under `panel.lock` before `text` replaces `panel.json`: while there is a snapshot, the text is noted as the trial's. An error
/// refuses the edit: unnoted, it would later be taken for somebody else's.
fn record_trial_text(dir: &Path, text: &[u8]) -> io::Result<()> {
    if !has_trial_backup(dir) {
        return Ok(());
    }
    let path = dir.join(RECORD_NAME);
    let mut record = read_if_there(&path)?.unwrap_or_default();
    if listed(&record, text) {
        return Ok(());
    }
    record.extend_from_slice(fingerprint(text).as_bytes());
    record.push(b'\n');
    crate::atomic::replace(&path, &record)
}

/// Whether `panel.json` (`None`: absent) is still the trial's. Without a list (an older build's snapshot) it counts as the trial's.
fn trial_wrote(dir: &Path, current: Option<&[u8]>) -> io::Result<bool> {
    Ok(read_if_there(&dir.join(RECORD_NAME))?.is_none_or(|record| current.is_some_and(|text| listed(&record, text))))
}

/// The snapshot first, then its list: a list is never gone while its snapshot stays.
fn remove_backup(dir: &Path) -> io::Result<()> {
    remove_if_there(&dir.join(BACKUP_NAME))?;
    if let Err(e) = remove_if_there(&dir.join(RECORD_NAME)) {
        crate::log::warn("settings-backup-remove-failed", &[("error", &e.to_string())]);
    }
    Ok(())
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
    /// `panel.json` is what it was before the trial edits
    Restored,
    /// somebody edited `panel.json` after the trial: it stays, the snapshot is gone
    Outdated,
}

/// Puts `panel.json` back from the snapshot and removes the snapshot; `Ok(false)` when nothing was put back: there is no snapshot, or
/// the file was edited after the trial. Idempotent: an interruption between the two steps is finished by the next call. The caller is
/// the settings window itself or holds the window's single-instance lock (no window is alive).
pub fn restore_trial_backup(dir: &Path) -> io::Result<bool> {
    settle_trial_backup(dir).map(|settled| matches!(settled, Settled::Restored))
}

/// The verdict on a snapshot, under `panel.lock` like every write of the file.
fn settle_trial_backup(dir: &Path) -> io::Result<Settled> {
    if !has_trial_backup(dir) {
        return Ok(Settled::None);
    }
    let _lock = lock_panel(dir)?;
    let snapshot_path = dir.join(BACKUP_NAME);
    let Some(snapshot) = read_if_there(&snapshot_path)? else { return Ok(Settled::None) };
    let Some(original) = original_of(&snapshot) else {
        // not ours: panel.json stays as it is, and the unreadable snapshot does not come back at every start
        remove_backup(dir)?;
        return Err(io::Error::new(ErrorKind::InvalidData, format!("{} is not a snapshot", snapshot_path.display())));
    };
    let cfg = dir.join("panel.json");
    let current = read_if_there(&cfg)?;
    if current.as_deref() != original {
        if !trial_wrote(dir, current.as_deref())? {
            remove_backup(dir)?;
            log_outdated(dir);
            return Ok(Settled::Outdated);
        }
        match original {
            Some(bytes) => crate::atomic::replace(&cfg, bytes)?,
            None => match crate::atomic::remove(&cfg) {
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
                _ => {}
            },
        }
    }
    remove_backup(dir)?;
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
}

impl Session {
    /// Opens the session: one `get`.
    pub fn open(runner: Runner) -> Session {
        let config_dir = runner.config_dir.clone();
        let mut s = Session { runner, config_dir, state: Value::Null, saved: None, dirty: false, error: None, runs: 0 };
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
            // outdated: the file holds a later edit, which the saved state must not be written over
            Ok(Settled::Restored | Settled::Outdated) => {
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
        let kept = std::fs::read(backup_file(&dir)).unwrap_or_default();
        assert_eq!(kept.get(1..), Some(original.as_bytes()), "the second edit does not replace the snapshot");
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
        let kept = std::fs::read(backup_file(&dir)).unwrap_or_default();
        assert!(String::from_utf8_lossy(&kept).contains("#112233"), "the new snapshot is the applied state");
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
        assert_eq!(kept.get(1..), Some(original.as_bytes()));

        let mut second = Session::open(factory());
        // a refused first edit does not drop it either
        second.set(&[("look.accent".into(), Some("red".into()))]);
        assert!(second.error.is_some());
        assert_eq!(std::fs::read(backup_file(&dir)).unwrap_or_default(), kept);
        second.set(&[("look.light".into(), Some("#445566".into()))]);
        assert_eq!(std::fs::read(backup_file(&dir)).unwrap_or_default(), kept);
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

    #[test]
    fn a_persons_edit_after_a_failed_restore_is_not_undone() {
        let (factory, dir) = temp_factory(Some(ORIGINAL));
        leave_a_snapshot_behind(&*factory, &dir);
        person_sets(&dir, "look.light=#445566");
        let edited = std::fs::read(dir.join("sky-desktop/panel.json")).unwrap_or_default();
        assert_eq!(restore_trial_backup(&dir.join("sky-desktop")).ok(), Some(false));
        assert_eq!(std::fs::read(dir.join("sky-desktop/panel.json")).unwrap_or_default(), edited);
        assert!(!backup_file(&dir).exists());
        assert!(!dir.join("sky-desktop").join(RECORD_NAME).exists());
    }

    #[test]
    fn a_leftover_snapshot_nobody_wrote_past_is_applied() {
        let (factory, dir) = temp_factory(Some(ORIGINAL));
        leave_a_snapshot_behind(&*factory, &dir);
        assert!(dir.join("sky-desktop").join(RECORD_NAME).exists());
        assert_eq!(restore_trial_backup(&dir.join("sky-desktop")).ok(), Some(true));
        assert_eq!(std::fs::read_to_string(dir.join("sky-desktop/panel.json")).unwrap_or_default(), ORIGINAL);
        assert!(!backup_file(&dir).exists());
        assert!(!dir.join("sky-desktop").join(RECORD_NAME).exists());
    }

    #[test]
    fn a_kill_between_the_record_and_the_write_still_restores() {
        let (mut s, dir) = temp_session(Some(ORIGINAL));
        let cfg = dir.join("sky-desktop");
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        std::mem::forget(s);
        assert!(record_trial_text(&cfg, b"recorded, never written").is_ok());
        let record = std::fs::read_to_string(cfg.join(RECORD_NAME)).unwrap_or_default();
        assert_eq!(record.lines().count(), 2);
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
        let edited = std::fs::read(dir.join("sky-desktop/panel.json")).unwrap_or_default();
        s.close();
        assert!(!s.dirty);
        assert_eq!(s.look()["light"], serde_json::json!("#445566"), "the state is read again");
        assert_eq!(std::fs::read(dir.join("sky-desktop/panel.json")).unwrap_or_default(), edited);
        assert!(!backup_file(&dir).exists());
    }

    #[test]
    fn the_next_page_replaces_an_outdated_snapshot() {
        let (factory, dir) = temp_factory(Some(ORIGINAL));
        leave_a_snapshot_behind(&*factory, &dir);
        person_sets(&dir, "look.light=#445566");
        let edited = std::fs::read(dir.join("sky-desktop/panel.json")).unwrap_or_default();
        let mut next = Session::open(factory());
        next.set(&[("look.accent".into(), Some("#778899".into()))]);
        assert_eq!(std::fs::read(backup_file(&dir)).unwrap_or_default().get(1..), Some(edited.as_slice()));
        next.close();
        assert!(!next.dirty);
        assert_eq!(std::fs::read(dir.join("sky-desktop/panel.json")).unwrap_or_default(), edited);
    }

    #[test]
    fn an_edit_that_cannot_be_recorded_is_refused() {
        let (mut s, dir) = temp_session(Some(ORIGINAL));
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        let before = std::fs::read(dir.join("sky-desktop/panel.json")).unwrap_or_default();
        let record = dir.join("sky-desktop").join(RECORD_NAME);
        std::fs::remove_file(&record).unwrap_or_default();
        std::fs::create_dir(&record).unwrap_or_default();
        s.set(&[("look.light".into(), Some("#445566".into()))]);
        assert!(s.error.is_some());
        assert_eq!(std::fs::read(dir.join("sky-desktop/panel.json")).unwrap_or_default(), before);
    }
}
