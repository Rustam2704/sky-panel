//! One settings page session over `sky-panel set` (SettingsSession.qml + SettingsRestorer.qml). The original runs the helper CLI as a child
//! process, one at a time, and keeps a preview until the answer arrives; here the same code path (`cli::run_set`: panel.lock, stale-seq rule,
//! temporary file + rename, panel.seq) is called in the process, so an answer is there at once and no preview or queue is needed.
//!
//! Semantics kept (QML line numbers of SettingsSession.qml):
//! - `get` at the start; the first answer is the snapshot Cancel restores (:23-24, :80);
//! - `set seq=<ms> k=v ...`, other verbs by `run`; every change marks the session dirty (:57-60, :63-68);
//! - `save` (OK / Apply) takes the state as the new snapshot (:71-76);
//! - a write the helper refused leaves the state as the file has it: one `get` asks for the truth (:25-27, :31-32);
//! - closing a dirty session restores the snapshot: `restore seq=<ms> state=<base64 of the snapshot JSON>` (:81-86); its seq is the newest, so
//!   nothing in flight can undo it. The original detaches that command because its runner dies with the page; here it runs before the window
//!   exits (a restore the file refuses is logged).

use serde_json::Value;

use crate::cli::{Ctx, Outcome};
use crate::settings::SystemFcMatch;

/// Runs one `sky-panel set` command line (the arguments after `set`).
pub type Runner = Box<dyn FnMut(&[String]) -> Outcome>;

/// The real thing: real environment, `fc-match`, working directory and pid.
pub fn system_runner() -> Runner {
    Box::new(|args: &[String]| {
        let env = |k: &str| std::env::var(k).ok();
        let ctx = Ctx { env: &env, fc: &SystemFcMatch, cwd: std::env::current_dir().unwrap_or_default(), pid: std::process::id() };
        crate::cli::run_set(args, &ctx)
    })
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

fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis())
}

pub struct Session {
    runner: Runner,
    /// what the page shows: the effective state the helper last printed (`{items, look}`)
    pub state: Value,
    saved: Option<Value>,
    /// unsaved changes since the snapshot
    pub dirty: bool,
    /// the last refused write's message (the original shows nothing and asks for the truth again)
    pub error: Option<String>,
    last_seq: u128,
    /// how many changes the page made (the shell's Apply button follows it)
    pub runs: u32,
}

impl Session {
    /// Opens the session: one `get`.
    pub fn open(runner: Runner) -> Session {
        let mut s = Session { runner, state: Value::Null, saved: None, dirty: false, error: None, last_seq: 0, runs: 0 };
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
        let out = (self.runner)(args);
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
        (self.runner)(args)
    }

    fn seq(&mut self) -> String {
        let n = now_ms().max(self.last_seq + 1);
        self.last_seq = n;
        format!("seq={n}")
    }

    /// `session.run(verb, args)` (QML:63-68): the verb with the page's arguments; the answer replaces the state, a refusal is followed by one
    /// `get`.
    pub fn run(&mut self, verb: &str, args: &[String]) {
        self.dirty = true;
        self.runs += 1;
        let mut cmd = vec![verb.to_string(), self.seq()];
        cmd.extend(args.iter().cloned());
        self.error = None;
        if !self.exec(&cmd) {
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
        self.dirty = false;
        self.saved = Some(self.state.clone());
    }

    /// The end of the session (Component.onDestruction): unsaved changes are restored from the snapshot.
    pub fn close(&mut self) {
        if !self.dirty {
            return;
        }
        let Some(saved) = self.saved.clone() else { return };
        let json = serde_json::to_string(&saved).unwrap_or_default();
        let cmd = vec!["restore".to_string(), self.seq(), format!("state={}", b64_encode(json.as_bytes()))];
        if self.exec(&cmd) {
            self.dirty = false;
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
    use std::sync::atomic::{AtomicU32, Ordering};

    static N: AtomicU32 = AtomicU32::new(0);

    /// A session over a private config directory (the real `run_set`, real files).
    pub fn temp_session(initial: Option<&str>) -> (Session, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("sky-settingswin-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        let cfg = dir.join("sky-desktop");
        std::fs::create_dir_all(&cfg).unwrap_or_default();
        if let Some(text) = initial {
            std::fs::write(cfg.join("panel.json"), text).unwrap_or_default();
        }
        let root = dir.clone();
        let runner: Runner = Box::new(move |args: &[String]| {
            let home = root.to_string_lossy().into_owned();
            let env = move |k: &str| match k {
                "XDG_CONFIG_HOME" | "HOME" => Some(home.clone()),
                _ => None,
            };
            let ctx = Ctx { env: &env, fc: &SystemFcMatch, cwd: root.clone(), pid: std::process::id() };
            crate::cli::run_set(args, &ctx)
        });
        (Session::open(runner), dir)
    }

    /// A factory of runners over one private config directory (the shell opens a session per page).
    pub fn temp_factory(initial: Option<&str>) -> (Box<dyn Fn() -> Runner>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("sky-settingswin-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        let cfg = dir.join("sky-desktop");
        std::fs::create_dir_all(&cfg).unwrap_or_default();
        if let Some(text) = initial {
            std::fs::write(cfg.join("panel.json"), text).unwrap_or_default();
        }
        let root = dir.clone();
        let factory = move || -> Runner {
            let root = root.clone();
            Box::new(move |args: &[String]| {
                let home = root.to_string_lossy().into_owned();
                let env = move |k: &str| match k {
                    "XDG_CONFIG_HOME" | "HOME" => Some(home.clone()),
                    _ => None,
                };
                let ctx = Ctx { env: &env, fc: &SystemFcMatch, cwd: root.clone(), pid: std::process::id() };
                crate::cli::run_set(args, &ctx)
            })
        };
        (Box::new(factory), dir)
    }

    fn read_json(dir: &std::path::Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(dir.join("sky-desktop/panel.json")).unwrap_or_default()).unwrap_or(Value::Null)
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
        std::fs::remove_dir_all(&dir).unwrap_or_default();
    }

    #[test]
    fn closing_a_dirty_session_restores_the_snapshot() {
        let (mut s, dir) = temp_session(None);
        s.set(&[("look.accent".into(), Some("#112233".into()))]);
        assert_eq!(read_json(&dir)["look"]["accent"], serde_json::json!("#112233"));
        s.close();
        assert_eq!(read_json(&dir)["look"]["accent"], Value::Null);
        std::fs::remove_dir_all(&dir).unwrap_or_default();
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
        std::fs::remove_dir_all(&dir).unwrap_or_default();
    }

    #[test]
    fn a_refused_write_keeps_the_file_state_and_reports() {
        let (mut s, dir) = temp_session(None);
        s.set(&[("look.accent".into(), Some("red".into()))]);
        assert!(s.error.as_deref().is_some_and(|e| e.contains("invalid colour")));
        assert!(s.look()["accent"].is_null());
        std::fs::remove_dir_all(&dir).unwrap_or_default();
    }

    #[test]
    fn a_clean_session_does_not_touch_the_file() {
        let (mut s, dir) = temp_session(None);
        let before = std::fs::metadata(dir.join("sky-desktop/panel.json")).is_ok();
        s.close();
        assert_eq!(std::fs::metadata(dir.join("sky-desktop/panel.json")).is_ok(), before);
        std::fs::remove_dir_all(&dir).unwrap_or_default();
    }
}
