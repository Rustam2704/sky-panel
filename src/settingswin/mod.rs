//! The settings window "Configure Sky Panel…" (step 4.2): `sky-panel settings`, a separate process of the same binary with its own Wayland
//! connection, drawn with the panel's own renderer and a small widget kit (`kit.rs`, `fields.rs`, `list.rs`, `dialogs.rs`, `composite.rs`).
//! Every change goes through `cli::run_set` (the code path of `sky-panel set`); the running panel follows `panel.json` by its own watch.
//!
//! One instance at a time: an exclusive `flock` on `$XDG_RUNTIME_DIR/sky-panel-settings.lock` (the primitive `panel.lock` uses). A second
//! start finds the lock taken, sends its activation token to the first process over the session bus, and exits.

pub mod composite;
pub mod datetime;
pub mod dialogs;
pub mod fields;
pub mod geom;
#[cfg(test)]
mod harness;
pub mod input;
pub mod kit;
pub mod keys;
pub mod launch;
pub mod list;
pub mod bar_icons;
pub mod menu_icons;
pub mod menu_kit;
pub mod models;
pub mod pages;
pub mod popover;
pub mod popup_wl;
pub mod scrollbar;
pub mod session;
pub mod shell;
pub mod textarea;
pub mod textedit;
#[cfg(feature = "update")]
mod updates;
pub mod wl;

use std::fs::{File, OpenOptions};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use zbus::blocking::Connection;
use zbus::fdo::RequestNameFlags;

use rustix::fs::{FlockOperation, flock};
use rustix::io::Errno;

use crate::log;

const NAME: &str = "org.sky.PanelSettings";
const PATH: &str = "/org/sky/PanelSettings";
const IFACE: &str = "org.sky.PanelSettings";

struct ActivationEndpoint {
    tx: mpsc::Sender<String>,
    wake: Arc<Mutex<Option<wl::Waker>>>,
}

#[zbus::interface(name = "org.sky.PanelSettings")]
impl ActivationEndpoint {
    fn activate(&self, token: &str) {
        if token.is_empty() { return; }
        let _ = self.tx.send(token.to_string());
        if let Ok(wake) = self.wake.lock() && let Some(wake) = wake.as_ref() { wake(); }
    }
}

fn send_activation(token: &str) -> Result<(), zbus::Error> {
    let conn = Connection::session()?;
    conn.call_method(Some(NAME), PATH, Some(IFACE), "Activate", &(token,))?;
    Ok(())
}

fn serve_activation(tx: mpsc::Sender<String>, wake: Arc<Mutex<Option<wl::Waker>>>) -> Result<Connection, zbus::Error> {
    let conn = Connection::session()?;
    conn.object_server().at(PATH, ActivationEndpoint { tx, wake })?;
    conn.request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into())?;
    Ok(conn)
}

/// The lock file of the single instance.
pub fn lock_path(env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    lock_path_named(env, "sky-panel-settings.lock")
}

/// The lock file `file` in the runtime directory (one window process of each kind at a time).
pub fn lock_path_named(env: impl Fn(&str) -> Option<String>, file: &str) -> Option<PathBuf> {
    let dir = env("XDG_RUNTIME_DIR").filter(|s| !s.is_empty())?;
    Some(PathBuf::from(dir).join(file))
}

/// Takes the lock; `Ok(None)` when another window holds it.
pub fn acquire(path: &std::path::Path) -> std::io::Result<Option<File>> {
    let file = OpenOptions::new().write(true).create(true).truncate(false).open(path)?;
    match flock(&file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(Some(file)),
        Err(Errno::WOULDBLOCK) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Takes the lock, waiting while another window holds it: a window opened with the result of an update waits for the window that
/// started the update to finish closing (the kernel wakes it when that lock goes).
pub fn acquire_waiting(path: &std::path::Path) -> std::io::Result<File> {
    let file = OpenOptions::new().write(true).create(true).truncate(false).open(path)?;
    flock(&file, FlockOperation::LockExclusive)?;
    Ok(file)
}

/// Restores `panel.json` from the snapshot of a settings window that did not end cleanly (`session::restore_trial_backup`), and says so.
fn restore_logged(dir: &std::path::Path) {
    match session::restore_trial_backup(dir) {
        Ok(true) => log::warn("settings-trial-edits-undone", &[("dir", &dir.display().to_string())]),
        Ok(false) => {}
        Err(e) => log::error("settings-trial-restore-failed", &[("error", &e.to_string())]),
    }
}

/// The event "a settings window is not alive": whoever sees it (the panel at its start) calls this. The window's single-instance
/// lock is the proof of life: while it is held the window is there and still owns its trial edits, nothing is touched; when it can
/// be taken, there is no window, and a snapshot left by a window that was killed puts `panel.json` back. Idempotent.
pub fn restore_after_dead_window(env: impl Fn(&str) -> Option<String>) {
    let Some(path) = lock_path(&env) else { return };
    match acquire(&path) {
        Ok(Some(_lock)) => restore_logged(&crate::settings::config_dir(&env)),
        Ok(None) => {}
        Err(e) => log::warn("settings-restore-lock", &[("error", &e.to_string())]),
    }
}

/// Called by the running panel after every change of `panel.json`. While the snapshot of trial edits is there a window is making them:
/// a thread waits for the end of that window (its lock comes free, however it ended) and puts the file back when the snapshot is still
/// there. It does not matter who started the window: the panel, a terminal, the unit that opens it again after an update. Left for the
/// next start of the panel, the snapshot of a window killed today would be put over settings made days later.
pub fn restore_when_the_window_ends(env: impl Fn(&str) -> Option<String>) {
    static WAITING: AtomicBool = AtomicBool::new(false);
    let dir = crate::settings::config_dir(&env);
    let Some(lock) = lock_path(&env) else { return };
    if !session::has_trial_backup(&dir) || WAITING.swap(true, Ordering::SeqCst) { return; }
    let spawned = std::thread::Builder::new().name("settings-trial".into()).spawn(move || {
        let ended = acquire_waiting(&lock);
        // before the lock is given back: the next window's first edit starts the next wait
        WAITING.store(false, Ordering::SeqCst);
        match ended {
            Ok(_lock) => restore_logged(&dir),
            Err(e) => log::warn("settings-restore-lock", &[("error", &e.to_string())]),
        }
    });
    if let Err(e) = spawned {
        WAITING.store(false, Ordering::SeqCst);
        log::warn("settings-restore-lock", &[("error", &e.to_string())]);
    }
}

struct SettingsArgs {
    page: shell::PageId,
    note: Option<String>,
}

fn parse_settings_args(args: &[String]) -> Result<SettingsArgs, String> {
    let mut parsed = SettingsArgs { page: shell::PageId::Icons, note: None };
    let mut page_seen = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--page" if !page_seen && i + 1 < args.len() => {
                parsed.page = match args[i + 1].as_str() {
                    "icons" => shell::PageId::Icons,
                    "look" => shell::PageId::Look,
                    #[cfg(feature = "update")]
                    "updates" => shell::PageId::Updates,
                    _ => return Err("unknown settings page".into()),
                };
                page_seen = true;
            }
            "--note" if parsed.note.is_none() && i + 1 < args.len() => {
                parsed.note = Some(args[i + 1].clone());
            }
            _ => return Err("usage: sky-panel settings [--page icons|look|updates] [--note <text>]".into()),
        }
        i += 2;
    }
    Ok(parsed)
}

/// `sky-panel settings`: returns the process exit code.
pub fn settings_main(args: &[String]) -> i32 {
    let parsed = match parse_settings_args(args) {
        Ok(parsed) => parsed,
        Err(error) => { eprintln!("sky-panel: {error}"); return 2; }
    };
    let Some(path) = lock_path(|k| std::env::var(k).ok()) else {
        log::error("settings-start", &[("error", "XDG_RUNTIME_DIR is not set")]);
        return 1;
    };
    let taken = if parsed.note.is_some() { acquire_waiting(&path).map(Some) } else { acquire(&path) };
    let _lock = match taken {
        Ok(Some(f)) => f,
        Ok(None) => {
            let token = std::env::var("XDG_ACTIVATION_TOKEN").unwrap_or_default();
            if token.is_empty() { log::info("settings-activation", &[("state", "no-token")]); }
            if let Err(e) = send_activation(&token) { log::warn("settings-activation", &[("error", &e.to_string())]); }
            log::info("settings-already-open", &[]);
            return 0;
        }
        Err(e) => {
            log::error("settings-start", &[("error", &e.to_string())]);
            return 1;
        }
    };
    // the window before this one may have been killed with trial edits in `panel.json`; this process holds the lock, so it is the only one
    restore_logged(&crate::settings::config_dir(|k| std::env::var(k).ok()));
    let (tx, rx) = mpsc::channel();
    let wake = Arc::new(Mutex::new(None));
    let _bus = match serve_activation(tx.clone(), wake.clone()) {
        Ok(conn) => Some(conn),
        Err(e) => { log::warn("settings-activation", &[("error", &e.to_string())]); None }
    };
    if let Ok(token) = std::env::var("XDG_ACTIVATION_TOKEN") && !token.is_empty() { let _ = tx.send(token); }
    match wl::run_activated(|waker| {
        if let Ok(mut slot) = wake.lock() { *slot = Some(waker.clone()); }
        Box::new(shell::Shell::with_options(Box::new(session::system_runner), waker, parsed.page, parsed.note.clone()).with_art(crate::items::art::dir(&|name| std::env::var(name).ok())))
    }, Some(rx)) {
        Ok(code) => code,
        Err(e) => {
            log::error("settings-start", &[("error", &e.to_string())]);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activation_endpoint_forwards_token_and_wakes_window() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (tx, rx) = mpsc::channel();
        let called = Arc::new(AtomicUsize::new(0));
        let count = called.clone();
        let wake: wl::Waker = Arc::new(move || { count.fetch_add(1, Ordering::SeqCst); });
        let endpoint = ActivationEndpoint { tx, wake: Arc::new(Mutex::new(Some(wake))) };
        endpoint.activate("token-1");
        assert_eq!(rx.try_recv().unwrap(), "token-1");
        assert_eq!(called.load(Ordering::SeqCst), 1);
        endpoint.activate("");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn settings_arguments_select_page_and_note() {
        let args = |items: &[&str]| items.iter().map(|item| (*item).to_owned()).collect::<Vec<_>>();
        let plain = parse_settings_args(&[]).unwrap();
        assert_eq!(plain.page, shell::PageId::Icons);
        assert!(plain.note.is_none());
        let look = parse_settings_args(&args(&["--page", "look"])).unwrap();
        assert_eq!(look.page, shell::PageId::Look);
        #[cfg(feature = "update")]
        {
            let updates = parse_settings_args(&args(&["--note", "Updated to 0.1.2", "--page", "updates"])).unwrap();
            assert_eq!(updates.page, shell::PageId::Updates);
            assert_eq!(updates.note.as_deref(), Some("Updated to 0.1.2"));
        }
        assert!(parse_settings_args(&args(&["--page", "other"])).is_err());
        assert!(parse_settings_args(&args(&["--note"])).is_err());
        assert!(parse_settings_args(&args(&["--page", "icons", "--page", "look"])).is_err());
        assert!(parse_settings_args(&args(&["unexpected"])).is_err());
    }

    #[test]
    fn a_second_start_finds_the_lock_taken() {
        let dir = crate::scratch::ScratchDir::new("mod-119");
        let path = dir.join("sky-panel-settings.lock");
        let first = acquire(&path);
        assert!(matches!(first, Ok(Some(_))));
        assert!(matches!(acquire(&path), Ok(None)));
        drop(first);
        assert!(matches!(acquire(&path), Ok(Some(_))));
    }

    #[test]
    fn the_lock_lives_in_the_runtime_dir() {
        let p = lock_path(|k| (k == "XDG_RUNTIME_DIR").then(|| "/run/user/1000".to_string()));
        assert_eq!(p, Some(PathBuf::from("/run/user/1000/sky-panel-settings.lock")));
        assert_eq!(lock_path(|_| None), None);
    }

    #[test]
    fn a_dead_windows_trial_edits_are_undone_but_a_living_windows_are_not() {
        let dir = crate::scratch::ScratchDir::new("mod-139");
        let cfg = dir.join("config/sky-desktop");
        std::fs::create_dir_all(&cfg).unwrap_or_default();
        std::fs::create_dir_all(dir.join("run")).unwrap_or_default();
        std::fs::write(cfg.join("panel.json"), "trial\n").unwrap_or_default();
        std::fs::write(cfg.join("panel.json.before-trial"), b"Foriginal\n").unwrap_or_default();
        let root = dir.path().to_path_buf();
        let env = move |k: &str| match k {
            "XDG_RUNTIME_DIR" => Some(root.join("run").to_string_lossy().into_owned()),
            "XDG_CONFIG_HOME" => Some(root.join("config").to_string_lossy().into_owned()),
            _ => None,
        };
        let alive = acquire(&dir.join("run/sky-panel-settings.lock"));
        assert!(matches!(alive, Ok(Some(_))));
        restore_after_dead_window(&env);
        assert_eq!(std::fs::read_to_string(cfg.join("panel.json")).unwrap_or_default(), "trial\n", "a window is alive");
        drop(alive);
        restore_after_dead_window(&env);
        assert_eq!(std::fs::read_to_string(cfg.join("panel.json")).unwrap_or_default(), "original\n");
        assert!(!cfg.join("panel.json.before-trial").exists());

        // the running panel does not leave it to its next start: the file is put back when the window is gone, whoever started it
        std::fs::write(cfg.join("panel.json"), "trial\n").unwrap_or_default();
        restore_when_the_window_ends(&env);
        assert_eq!(std::fs::read_to_string(cfg.join("panel.json")).unwrap_or_default(), "trial\n", "no snapshot: these are the person's settings");
        std::fs::write(cfg.join("panel.json.before-trial"), b"Foriginal\n").unwrap_or_default();
        let alive = acquire(&dir.join("run/sky-panel-settings.lock"));
        assert!(matches!(alive, Ok(Some(_))));
        restore_when_the_window_ends(&env);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(std::fs::read_to_string(cfg.join("panel.json")).unwrap_or_default(), "trial\n", "the window is alive");
        drop(alive);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while cfg.join("panel.json.before-trial").exists() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(std::fs::read_to_string(cfg.join("panel.json")).unwrap_or_default(), "original\n");
    }
}
