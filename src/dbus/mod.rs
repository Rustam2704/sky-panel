//! Session-bus side of the panel. Each file is the owner of one contract; the worker threads hand their facts to the event
//! loop through a calloop channel, so the loop never blocks on the bus and never polls it.

pub mod genmon_state;

use std::os::unix::net::UnixStream;

use zbus::address::transport::{Transport, UnixSocket};
use zbus::blocking::connection::Builder;
use zbus::blocking::Connection;
use zbus::Address;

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
    match stream {
        Some(stream) => Builder::async_io_unix_stream(stream).build(),
        // another transport (tcp, launchd...) is not how a session bus is reached here; the library's own path still serves it
        None => Builder::address(address.clone())?.build(),
    }
}
