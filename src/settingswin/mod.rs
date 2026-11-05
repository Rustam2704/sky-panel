//! The settings window "Configure Sky Panel…" (step 4.2): `sky-panel settings`, a separate process of the same binary with its own Wayland
//! connection, drawn with the panel's own renderer and a small widget kit (`kit.rs`, `fields.rs`, `list.rs`, `dialogs.rs`, `composite.rs`).
//! Every change goes through `cli::run_set` (the code path of `sky-panel set`); the running panel follows `panel.json` by its own watch.
//!
//! One instance at a time: an exclusive `flock` on `$XDG_RUNTIME_DIR/sky-panel-settings.lock` (the primitive `panel.lock` uses). A second
//! start finds the lock taken and exits 0 after logging `settings-already-open`; raising the first window needs an xdg-activation token of
//! the first window's client and is not done (see the done file).

pub mod composite;
pub mod dialogs;
pub mod fields;
pub mod geom;
#[cfg(test)]
mod harness;
pub mod input;
pub mod kit;
pub mod launch;
pub mod list;
pub mod models;
pub mod pages;
pub mod session;
pub mod shell;
pub mod textedit;
pub mod wl;

use std::fs::{File, OpenOptions};
use std::path::PathBuf;

use rustix::fs::{FlockOperation, flock};
use rustix::io::Errno;

use crate::log;

/// The lock file of the single instance.
pub fn lock_path(env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let dir = env("XDG_RUNTIME_DIR").filter(|s| !s.is_empty())?;
    Some(PathBuf::from(dir).join("sky-panel-settings.lock"))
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
    match wl::run() {
        Ok(()) => 0,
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
}
