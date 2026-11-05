//! Readiness for systemd (`Type=notify` of `sky-panel.service`, plan step 5.6): `READY=1` on `$NOTIFY_SOCKET`, once, when the panel holds its
//! top zone on every output it knows (sd_notify(3): one datagram `READY=1` to the socket named by the environment variable; a name that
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
use std::sync::atomic::{AtomicBool, Ordering};

use crate::log;

static SENT: AtomicBool = AtomicBool::new(false);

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

/// The panel's start is over once every panel it has is configured (the layer surface got its size, so the exclusive zone is in force):
/// called after every layer `configure`, sends `READY=1` the first time `all_configured` is true and never again in this process.
pub fn ready_once(all_configured: bool) {
    if !all_configured || SENT.swap(true, Ordering::SeqCst) {
        return;
    }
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
}
