//! The settings window "Configure Sky Panel…" (step 4.2): `sky-panel settings`, a separate process of the same binary with its own Wayland
//! connection, drawn with the panel's own renderer and a small widget kit (`kit.rs`, `fields.rs`, `list.rs`, `dialogs.rs`, `composite.rs`).
//! Every change goes through `cli::run_set` (the code path of `sky-panel set`); the running panel follows `panel.json` by its own watch.
//!
//! One instance at a time: an exclusive `flock` on `$XDG_RUNTIME_DIR/sky-panel-settings.lock` (the primitive `panel.lock` uses). A second
//! start finds the lock taken and exits 0 after logging `settings-already-open`; raising the first window needs an xdg-activation token of
//! the first window's client and is not done (see the done file).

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

use rustix::fs::{FlockOperation, flock};
use rustix::io::Errno;

use crate::log;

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

/// `sky-panel settings`: returns the process exit code.
pub fn settings_main() -> i32 {
    let Some(path) = lock_path(|k| std::env::var(k).ok()) else {
        log::error("settings-start", &[("error", "XDG_RUNTIME_DIR is not set")]);
        return 1;
    };
    let _lock = match acquire(&path) {
        Ok(Some(f)) => f,
        Ok(None) => {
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
    match wl::run(|waker| Box::new(shell::Shell::with_waker(Box::new(session::system_runner), waker))) {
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
    fn a_second_start_finds_the_lock_taken() {
        let dir = std::env::temp_dir().join(format!("sky-settings-lock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap_or_default();
        let path = dir.join("sky-panel-settings.lock");
        let first = acquire(&path);
        assert!(matches!(first, Ok(Some(_))));
        assert!(matches!(acquire(&path), Ok(None)));
        drop(first);
        assert!(matches!(acquire(&path), Ok(Some(_))));
        std::fs::remove_dir_all(&dir).unwrap_or_default();
    }

    #[test]
    fn the_lock_lives_in_the_runtime_dir() {
        let p = lock_path(|k| (k == "XDG_RUNTIME_DIR").then(|| "/run/user/1000".to_string()));
        assert_eq!(p, Some(PathBuf::from("/run/user/1000/sky-panel-settings.lock")));
        assert_eq!(lock_path(|_| None), None);
    }

    #[test]
    fn a_dead_windows_trial_edits_are_undone_but_a_living_windows_are_not() {
        let dir = std::env::temp_dir().join(format!("sky-settings-dead-{}", std::process::id()));
        let cfg = dir.join("config/sky-desktop");
        std::fs::create_dir_all(&cfg).unwrap_or_default();
        std::fs::create_dir_all(dir.join("run")).unwrap_or_default();
        std::fs::write(cfg.join("panel.json"), "trial\n").unwrap_or_default();
        std::fs::write(cfg.join("panel.json.before-trial"), b"Foriginal\n").unwrap_or_default();
        let root = dir.clone();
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
        std::fs::remove_dir_all(&dir).unwrap_or_default();
    }
}
