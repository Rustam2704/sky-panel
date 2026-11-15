//! The owner's menu service `org.sky.Menu` (`/Menu`, interface `org.sky.Menu`; served by `sky-menud` until the menus block): the panel
//! opens and closes its menus through it (step 2.4a; inventory IND-021, IND-025, INP-011..INP-014; menus-gate.md section 1).
//!
//! Interface (sky-menud:`MENU_XML`): `Toggle(s name, d x)`, `ToggleAt(s name, d x, d y)`, `Close()`. `x` = the clicked item's centre and
//! `y` = the bottom of the panel, both in global logical px, rounded to integers (`popupAnchor`, IND:298-301). A second call with the
//! same name closes the menu, another name switches: the daemon toggles, the panel only calls.
//!
//! Every call is `asyncCall`: sent at once through [`Calls`], never waited for; only `ToggleAt`'s error (any: an error reply, the
//! libdbus 25 s no-reply, no bus) has a reaction, the fifo fallback below; `Close`'s reply is ignored (IND:217-220). A peer that never
//! answers therefore delays nothing (review R-11).
//!
//! Fifo fallback (D-13, IND:251-255): when `ToggleAt` fails the indicator ran `sky-menu <name> <x> <y>` (a shell script):
//!
//! ```sh
//! [ -p "$fifo" ] || { systemctl --user start sky-menud.service; sleep 1; }
//! printf 'menu %s %s %s\n' "$1" "${2:-}" "${3:-}" > "$fifo"          # fifo = ${XDG_RUNTIME_DIR:-/tmp}/sky-menu.fifo
//! ```
//!
//! `sky-menud` reads the fifo on its own thread (`reader`, sky-menud:131-143) that is started BEFORE the daemon asks for its bus name,
//! so the fifo does not depend on D-Bus: the fallback is kept. Translation, branch by branch:
//! * the line is `menu <name> <x> <y>\n`, integers as the shell printed them;
//! * not a fifo (daemon never started): `systemctl --user start sky-menud.service`, then the write is tried once. The script slept 1 s
//!   and then wrote into a fresh REGULAR file at the fifo path when the daemon was still not up (the daemon deletes it at its start):
//!   the click was lost. Here no sleep and no regular file: the write is tried once and its failure is a log line (deviation M-2a-2);
//! * a fifo with no reader (stale after the daemon died): the non-blocking open returns `ENXIO`; start the daemon and retry the line.

use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use super::calls::{Calls, Reply};
use crate::log;

pub const NAME: &str = "org.sky.Menu";
pub const PATH: &str = "/Menu";
pub const IFACE: &str = "org.sky.Menu";
pub const FIFO_NAME: &str = "sky-menu.fifo";
pub const SERVICE: &str = "sky-menud.service";

/// `closeOwnMenu()` (IND:217-220): `Close()` is sent and its reply ignored (`() => {}, () => {}`).
pub fn close(calls: &Calls) {
    if let Err(e) = calls.call(NAME, PATH, IFACE, "Close", &(), None) {
        log::warn("dbus-call-failed", &[("call", "menu-close"), ("error", &e.to_string())]);
    }
}

/// `${XDG_RUNTIME_DIR:-/tmp}/sky-menu.fifo` (`sky-menu`).
pub fn fifo_path(runtime_dir: Option<&OsStr>) -> PathBuf {
    let dir = runtime_dir.filter(|d| !d.is_empty()).map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    dir.join(FIFO_NAME)
}

/// The line the daemon's reader splits (`parts[0] == "menu"`, name, x, y).
pub fn fifo_line(name: &str, x: f64, y: f64) -> String {
    format!("menu {name} {x} {y}\n")
}

/// `[ -p "$fifo" ]`.
pub fn is_fifo(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.file_type().is_fifo())
}

/// `systemctl --user start sky-menud.service`, waited for (the script ran it in the foreground).
fn start_daemon() -> io::Result<()> {
    let status = Command::new("systemctl").args(["--user", "start", SERVICE]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
    if status.success() { Ok(()) } else { Err(io::Error::other(format!("systemctl --user start {SERVICE}: {status}"))) }
}

/// Write one line into the fifo without ever blocking: `ENXIO` = nobody reads.
fn write_line(fifo: &Path, line: &str) -> io::Result<()> {
    let mut f = OpenOptions::new().write(true).custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32).open(fifo)?;
    f.write_all(line.as_bytes())
}

/// The `sky-menu` script: see the module comment. `start` is the "daemon is not up" branch (a parameter for the tests).
pub fn fifo_fallback(fifo: &Path, name: &str, x: f64, y: f64, start: &dyn Fn() -> io::Result<()>) -> io::Result<()> {
    let line = fifo_line(name, x, y);
    if is_fifo(fifo) {
        match write_line(fifo, &line) {
            Ok(()) => return Ok(()),
            Err(e) if e.raw_os_error() == Some(rustix::io::Errno::NXIO.raw_os_error()) => {}
            Err(e) => return Err(e),
        }
    }
    if let Err(e) = start() {
        log::warn("menu-daemon-start-failed", &[("error", &e.to_string())]);
    }
    write_line(fifo, &line)
}

/// What the error callback of `ownMenu` does (IND:254, `run(bin + "/sky-menu " + name + " " + x + " " + y)`): the fifo, reported in the
/// log. A live fifo is written at once (non-blocking). A missing one needs `systemctl --user start` first, which waits, so that branch
/// has its own short thread (the original ran a separate process): the hub's coordinator never waits.
fn fallback(fifo: PathBuf, name: String, x: f64, y: f64) {
    fn report(fifo: &Path, name: &str, x: f64, y: f64, r: io::Result<()>) {
        match r {
            Ok(()) => log::info("menu-fifo", &[("menu", name), ("x", &x.to_string()), ("y", &y.to_string())]),
            Err(e) => log::warn("menu-fifo-failed", &[("menu", name), ("fifo", &fifo.display().to_string()), ("error", &e.to_string())]),
        }
    }
    if is_fifo(&fifo) {
        match write_line(&fifo, &fifo_line(&name, x, y)) {
            Err(e) if e.raw_os_error() == Some(rustix::io::Errno::NXIO.raw_os_error()) => {}
            r => { report(&fifo, &name, x, y, r); return; }
        }
    }
    let started = thread::Builder::new().name("menu-fifo".into()).spawn(move || {
        let r = fifo_fallback(&fifo, &name, x, y, &start_daemon);
        report(&fifo, &name, x, y, r);
    });
    if let Err(e) = started {
        log::warn("menu-fifo-failed", &[("error", &e.to_string())]);
    }
}

/// A click that opens a menu: `ToggleAt(name, x, y)` is sent at once and nobody waits; when it ends as an error (an error reply, no
/// reply within the hub's timeout, the bus unreachable) the fifo fallback runs, once (IND:251-255). The reply of a good call is ignored.
pub fn toggle_at_or_fifo(calls: &Calls, fifo: &Path, name: &'static str, x: f64, y: f64) {
    let fifo = fifo.to_path_buf();
    let on_reply: Reply = Box::new(move |outcome| {
        let Err(e) = outcome else { return };
        log::warn("menu-toggle-failed", &[("menu", name), ("error", &e.to_string()), ("fallback", "fifo")]);
        fallback(fifo, name.to_string(), x, y);
    });
    if let Err(e) = calls.call(NAME, PATH, IFACE, "ToggleAt", &(name, x, y), Some(on_reply)) {
        log::warn("dbus-call-failed", &[("call", "menu-toggle-at"), ("menu", name), ("error", &e.to_string())]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::io::Read;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sky-panel-menu-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn mkfifo(path: &Path) {
        rustix::fs::mknodat(rustix::fs::CWD, path, rustix::fs::FileType::Fifo, rustix::fs::Mode::from_raw_mode(0o600), 0).unwrap();
    }

    // parity: INP-014 IND-025 (the fifo path and line are the `sky-menu` script's)
    #[test]
    fn the_fifo_path_and_line_are_the_scripts() {
        assert_eq!(fifo_path(Some(OsStr::new("/run/user/1000"))), PathBuf::from("/run/user/1000/sky-menu.fifo"));
        assert_eq!(fifo_path(None), PathBuf::from("/tmp/sky-menu.fifo"));
        assert_eq!(fifo_path(Some(OsStr::new(""))), PathBuf::from("/tmp/sky-menu.fifo"), "an empty XDG_RUNTIME_DIR counts as unset (shell :-)");
        assert_eq!(fifo_line("wifi", 1234.0, 47.0), "menu wifi 1234 47\n");
        assert_eq!(fifo_line("audio", -3.0, 47.0), "menu audio -3 47\n");
    }

    // parity: INP-014 (D-13: a live fifo gets the line and the daemon is not started)
    #[test]
    fn a_fifo_with_a_reader_gets_the_line_and_the_daemon_is_not_started() {
        let d = scratch("live");
        let fifo = d.join(FIFO_NAME);
        mkfifo(&fifo);
        let mut reader = OpenOptions::new().read(true).custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32).open(&fifo).unwrap();
        let started = Cell::new(false);
        fifo_fallback(&fifo, "wifi", 1000.0, 47.0, &|| {
            started.set(true);
            Ok(())
        })
        .unwrap();
        let mut got = String::new();
        reader.read_to_string(&mut got).unwrap();
        assert_eq!(got, "menu wifi 1000 47\n");
        assert!(!started.get());
        let _ = std::fs::remove_dir_all(&d);
    }

    // parity: INP-014 (D-13: no fifo = the daemon was never started: it is started, the one write that follows fails and is reported)
    #[test]
    fn a_missing_fifo_starts_the_daemon_and_does_not_create_a_regular_file() {
        let d = scratch("missing");
        let fifo = d.join(FIFO_NAME);
        let started = Cell::new(false);
        let r = fifo_fallback(&fifo, "audio", 5.0, 47.0, &|| {
            started.set(true);
            Ok(())
        });
        assert!(started.get());
        assert!(r.is_err(), "nothing to write to");
        assert!(!fifo.exists(), "the script's `>` would have created a regular file here");
        let _ = std::fs::remove_dir_all(&d);
    }

    // A stale fifo starts the daemon, whose reader receives the original click.
    #[test]
    fn a_fifo_without_a_reader_starts_the_daemon_and_delivers_the_line() {
        let d = scratch("stale");
        let fifo = d.join(FIFO_NAME);
        mkfifo(&fifo);
        let reader = RefCell::new(None);
        let started = Cell::new(false);
        fifo_fallback(&fifo, "power", 5.0, 47.0, &|| {
            started.set(true);
            reader.replace(Some(OpenOptions::new().read(true).custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32).open(&fifo)?));
            Ok(())
        }).unwrap();
        let mut got = String::new();
        reader.borrow_mut().as_mut().unwrap().read_to_string(&mut got).unwrap();
        assert!(started.get());
        assert_eq!(got, "menu power 5 47\n");
        let _ = std::fs::remove_dir_all(&d);
    }
}
