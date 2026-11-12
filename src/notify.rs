//! Readiness for systemd (`Type=notify` of `sky-panel.service`, plan step 5.6): `READY=1` on `$NOTIFY_SOCKET`, once, when the panel is on
//! screen on every output it has (each panel got a real size and committed its first frame, so its top zone is in force; no outputs at
//! all is ready too) (sd_notify(3): one datagram `READY=1` to the socket named by the environment variable; a name that
//! starts with `@` is an abstract socket, any other is a path).
//!
//! Why: `systemctl --user start sky-panel.service` then returns exactly when the zone exists, so `sky-panel migrate` waits for an EVENT
//! (the end of the start job), not for a sleep or a poll, before it removes the Plasma panels (never a moment without a top zone).
//! Outside systemd (bench driver, terminal) `NOTIFY_SOCKET` is unset and nothing happens.

use std::ffi::OsStr;
use std::io;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};

use crate::log;

/// Send `state` (for example `READY=1`) to `socket` (`$NOTIFY_SOCKET`). Returns `Ok(false)` when there is no socket to tell.
pub fn send(socket: Option<&OsStr>, state: &str) -> io::Result<bool> {
    let Some(name) = socket.filter(|s| !s.is_empty()) else { return Ok(false) };
    let sock = UnixDatagram::unbound()?;
    match name.as_bytes().strip_prefix(b"@") {
        Some(abstract_name) => sock.send_to_addr(state.as_bytes(), &SocketAddr::from_abstract_name(abstract_name)?)?,
        None => sock.send_to(state.as_bytes(), name)?,
    };
    Ok(true)
}

/// When the panel is ready for systemd: the zone is in force on EVERY output the panel has. The state is owned by the `App` (no
/// process-wide static) and is asked at the events that can make it true: after the setup, after a panel's configure (its first
/// commit), after a panel is removed.
#[derive(Debug, Default)]
pub struct Readiness {
    announced: bool,
}

impl Readiness {
    pub fn new() -> Self {
        Self::default()
    }

    /// Has `READY=1` been sent already?
    pub fn announced(&self) -> bool {
        self.announced
    }

    /// `placed` has one entry per output the app has, `true` when that output's panel is on screen (it has a placement: a real size
    /// and a committed frame); an output still waiting for its panel counts `false`. Returns `true` exactly once: the first time
    /// every entry is `true`. No outputs at all is ready too: there is no output to hold a zone on, and a unit that never becomes
    /// ready is killed by the start timeout.
    pub fn check(&mut self, placed: impl IntoIterator<Item = bool>) -> bool {
        if self.announced || !placed.into_iter().all(|p| p) {
            return false;
        }
        self.announced = true;
        true
    }
}

/// Tell systemd `READY=1` (the caller does it when [`Readiness::check`] said `true`).
pub fn send_ready() {
    match send(std::env::var_os("NOTIFY_SOCKET").as_deref(), "READY=1") {
        Ok(true) => log::info("ready", &[("notify", "sent")]),
        Ok(false) => {}
        Err(e) => log::warn("ready-failed", &[("error", &e.to_string())]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn socket_in_tmp(tag: &str) -> (std::path::PathBuf, UnixDatagram) {
        let path = std::env::temp_dir().join(format!("sky-panel-notify-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let sock = UnixDatagram::bind(&path).unwrap();
        (path, sock)
    }

    #[test]
    fn ready_reaches_a_path_socket() {
        let (path, sock) = socket_in_tmp("path");
        assert!(send(Some(path.as_os_str()), "READY=1").unwrap());
        let mut buf = [0u8; 32];
        let n = sock.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"READY=1");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn ready_reaches_an_abstract_socket() {
        let name = format!("sky-panel-notify-test-abstract-{}", std::process::id());
        let sock = UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(name.as_bytes()).unwrap()).unwrap();
        assert!(send(Some(OsStr::new(&format!("@{name}"))), "READY=1").unwrap());
        let mut buf = [0u8; 32];
        let n = sock.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"READY=1");
    }

    #[test]
    fn no_socket_means_nothing_to_tell() {
        assert!(!send(None, "READY=1").unwrap());
        assert!(!send(Some(OsStr::new("")), "READY=1").unwrap());
    }

    #[test]
    fn ready_when_every_output_is_placed_once() {
        let mut r = Readiness::new();
        assert!(!r.check([false]), "one panel without a placement");
        assert!(!r.check([true, false]), "one of two");
        assert!(!r.announced());
        assert!(r.check([true, true]), "all placed");
        assert!(!r.check([true, true]), "never again");
        assert!(r.announced());
    }

    #[test]
    fn no_outputs_is_ready() {
        let mut r = Readiness::new();
        assert!(r.check([]));
        assert!(!r.check([]));
    }

    #[test]
    fn removing_the_unplaced_panel_makes_it_ready() {
        let mut r = Readiness::new();
        assert!(!r.check([true, false]));
        assert!(r.check([true]), "the panel that was not on screen is gone");
        let mut r = Readiness::new();
        assert!(!r.check([false]));
        assert!(r.check([]), "the last panel went");
    }
}
