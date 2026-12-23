//! Starting the window from the panel's menu entry "Configure Sky Panel…": the same binary with the argument `settings`, as a child the panel
//! does not wait for (a thread sleeping in `waitpid` reaps it; no polling). A crash of the window cannot reach the panel: it is a process of
//! its own. Its stderr stays the panel's (the journal).
//!
//! The end of the child is the event "the window ended": a window that was killed leaves its snapshot of the trial edits (P8-3), and
//! the reaper puts `panel.json` back at once. A child that ended cleanly left no snapshot, and one that only found another window open
//! (it exits 0 at once) finds that window's lock taken: both calls change nothing.

use std::process::{Command, Stdio};
use std::thread;

use crate::log;

pub fn start_window() {
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => {
            log::warn("settings-spawn-failed", &[("error", &e.to_string())]);
            return;
        }
    };
    match Command::new(&exe).arg("settings").stdin(Stdio::null()).stdout(Stdio::null()).spawn() {
        Ok(mut child) => {
            // the thread waits for the word to start: without a thread the window goes at once, and it is collected here
            let (tx, rx) = std::sync::mpsc::channel::<std::process::Child>();
            let reaper = thread::Builder::new().name("reap-settings".into()).spawn(move || {
                if let Ok(mut child) = rx.recv() {
                    let _ = child.wait();
                    super::restore_after_dead_window(|k| std::env::var(k).ok());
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
