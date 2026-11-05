//! Starting the window from the panel's menu entry "Configure Sky Panel…": the same binary with the argument `settings`, as a child the panel
//! does not wait for (a thread sleeping in `waitpid` reaps it; no polling). A crash of the window cannot reach the panel: it is a process of
//! its own. Its stderr stays the panel's (the journal).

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
            let reaper = thread::Builder::new().name("reap-settings".into()).spawn(move || {
                let _ = child.wait();
            });
            if let Err(e) = reaper {
                log::warn("settings-reaper-failed", &[("error", &e.to_string())]);
            }
        }
        Err(e) => log::warn("settings-spawn-failed", &[("program", &exe.to_string_lossy()), ("error", &e.to_string())]),
    }
}
