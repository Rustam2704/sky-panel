//! Starting the window from the panel's menu entry "Configure Sky Panel…": the same binary with the argument `settings`, as a child the panel
//! does not wait for (a thread sleeping in `waitpid` reaps it; no polling). A crash of the window cannot reach the panel: it is a process of
//! its own. Its stderr stays the panel's (the journal).
//!
//! The trial edits a killed window leaves in `panel.json` (P8-3) are put back by `settingswin::restore_when_the_window_ends`, which does not
//! ask who started the window.

use std::process::{Command, Stdio};
use std::thread;

use crate::log;

pub fn start_window(token: Option<String>) {
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => {
            log::warn("settings-spawn-failed", &[("error", &e.to_string())]);
            return;
        }
    };
    let mut command = Command::new(&exe);
    command.arg("settings").stdin(Stdio::null()).stdout(Stdio::null());
    if let Some(token) = token.filter(|t| !t.is_empty()) {
        for (key, value) in crate::wayland::plasma_window::launch_env(&token) { command.env(key, value); }
    } else {
        command.env_remove("XDG_ACTIVATION_TOKEN");
        command.env_remove("DESKTOP_STARTUP_ID");
        log::info("settings-activation", &[("state", "no-token")]);
    }
    match command.spawn() {
        Ok(mut child) => {
            // the thread waits for the word to start: without a thread the window goes at once, and it is collected here
            let (tx, rx) = std::sync::mpsc::channel::<std::process::Child>();
            let reaper = thread::Builder::new().name("reap-settings".into()).spawn(move || {
                if let Ok(mut child) = rx.recv() {
                    let _ = child.wait();
                }
            });
            if let Err(e) = reaper {
                log::warn("settings-reaper-failed", &[("error", &e.to_string())]);
                let _ = child.kill();
                let _ = child.wait();
            } else {
                let _ = tx.send(child);
            }
        }
        Err(e) => log::warn("settings-spawn-failed", &[("program", &exe.to_string_lossy()), ("error", &e.to_string())]),
    }
}
