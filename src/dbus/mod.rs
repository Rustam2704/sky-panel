//! Session-bus side of the panel. Each file is the owner of one contract; the worker threads hand their facts to the event
//! loop through a calloop channel, so the loop never blocks on the bus and never polls it.

pub mod calls;
pub mod desktopready;
pub mod genmon_state;
pub mod kconfig;
pub mod keyboard;
pub mod kglobalaccel;
pub mod menu;
pub mod plasmashell;
pub mod popupstate;
pub mod windowmemory;

use std::os::unix::net::UnixStream;

use zbus::address::transport::{Transport, UnixSocket};
use zbus::blocking::connection::Builder;
use zbus::blocking::Connection;
use zbus::Address;

/// Ask a KWin script of ours to send its state again. Those scripts (`sky-popups`, `sky-desktop-ready`) call the panel only when a
/// window event happens, and a call made while the panel did not own the name is lost: the receiver that has just taken its name is
/// the one who knows it may have missed something, so it asks (K1-5). The scripts register an action without a key for this; KWin
/// itself owns `org.kde.kglobalaccel`. Sent and forgotten: no reply is waited for, nothing is started when nobody owns the name.
pub fn ask_kwin_script(conn: &Connection, action: &str) {
    use zbus::message::{Flags, Message};
    let sent = Message::method_call("/component/kwin", "invokeShortcut")
        .and_then(|b| b.destination("org.kde.kglobalaccel"))
        .and_then(|b| b.interface("org.kde.kglobalaccel.Component"))
        .and_then(|b| b.with_flags(Flags::NoAutoStart))
        .and_then(|b| b.with_flags(Flags::NoReplyExpected))
        .and_then(|b| b.build(&(action,)))
        .and_then(|m| conn.send(&m));
    if let Err(e) = sent {
        crate::log::warn("kwin-script-ask", &[("action", action), ("error", &e.to_string())]);
    }
}

/// A blocking connection to the session bus.
///
/// Why not `Connection::session()`: zbus 5.19 opens the socket inside `blocking::unblock` (address/transport/mod.rs:103), which
/// starts a thread of the `blocking` crate's pool; that thread wakes every 500 ms for the rest of the process's life
/// (blocking-1.7.0 `main_loop`: `cvar.wait_timeout(500 ms)`, it exits only above `BLOCKING_MAX_THREADS`, default 500). Measured
/// 04.11 in the bench: 2 context switches a second while the panel had nothing to do, against the "0 wake-ups when idle"
/// requirement of step 1.4/1.7. The socket is therefore opened here with plain `std` and handed to zbus as a stream: the
/// handshake and everything after it run on the connection's own executor, which sleeps in epoll.
pub fn connect_session() -> zbus::Result<Connection> {
    connect(&Address::session()?)
}

pub fn connect(address: &Address) -> zbus::Result<Connection> {
    open(address, None)
}

/// A blocking connection to the system bus, the same socket-first way, with a 2 s method timeout (what the original's NetworkManager
/// calls had).
pub fn connect_system() -> zbus::Result<Connection> {
    connect_with_timeout(&Address::system()?, std::time::Duration::from_secs(2))
}

pub fn connect_with_timeout(address: &Address, timeout: std::time::Duration) -> zbus::Result<Connection> {
    open(address, Some(timeout))
}

fn open(address: &Address, timeout: Option<std::time::Duration>) -> zbus::Result<Connection> {
    let stream = match address.transport() {
        Transport::Unix(unix) => match unix.path() {
            UnixSocket::File(path) => Some(UnixStream::connect(path)?),
            UnixSocket::Abstract(name) => {
                use std::os::linux::net::SocketAddrExt;
                use std::os::unix::ffi::OsStrExt;
                let addr = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes())?;
                Some(UnixStream::connect_addr(&addr)?)
            }
            _ => None,
        },
        _ => None,
    };
    fn with_timeout(b: Builder<'_>, timeout: Option<std::time::Duration>) -> Builder<'_> {
        match timeout {
            Some(t) => b.method_timeout(t),
            None => b,
        }
    }
    match stream {
        Some(stream) => with_timeout(Builder::async_io_unix_stream(stream), timeout).build(),
        // another transport (tcp, launchd...) is not how a bus is reached here; the library's own path still serves it
        None => with_timeout(Builder::address(address.clone())?, timeout).build(),
    }
}
