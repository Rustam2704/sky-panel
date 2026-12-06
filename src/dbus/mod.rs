//! Session-bus side of the panel. Each file is the owner of one contract; the worker threads hand their facts to the event
//! loop through a calloop channel, so the loop never blocks on the bus and never polls it.

pub mod autostart;
pub mod calls;
pub mod desktopready;
pub mod genmon_state;
pub mod kconfig;
pub mod keyboard;
pub mod kglobalaccel;
pub mod kickoff_package;
pub mod kwin_oneshot;
pub mod notify_person;
pub mod plasmashell;
pub mod popupstate;
pub mod telegram_toggle;
pub mod windowmemory;

use std::os::unix::net::UnixStream;
use std::sync::OnceLock;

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

/// One live session of a listener: counts the messages it has taken and hands out their stream.
pub struct Live {
    worker: &'static str,
    seen: std::cell::Cell<u64>,
    /// the session got as far as listening (`messages` was called): the connection was made and the subscriptions were accepted
    open: std::cell::Cell<bool>,
    /// the session's owner (the receiver of what it tells) is gone: the worker has no one left to listen for (A5)
    owner_gone: std::cell::Cell<bool>,
}

impl Live {
    fn new(worker: &'static str) -> Live {
        Live { worker, seen: std::cell::Cell::new(0), open: std::cell::Cell::new(false), owner_gone: std::cell::Cell::new(false) }
    }

    /// The session ends because the one it listens for is gone (its receiver was dropped), not because of the bus: the session
    /// returns right after this call, and [`listen`] ends the worker without `lost`, without a reconnect and without an error line.
    pub fn owner_gone(&self) {
        self.owner_gone.set(true);
    }

    /// The messages of `conn`, from the moment of this call (call it BEFORE the first question is sent, so no reply can be missed).
    /// An error that is not the end of the connection (a message that did not parse) is a `dbus-message-skipped` line and the next
    /// item; `zbus::Error::InputOutput(_)` and the end of the stream end the iterator.
    pub fn messages<'a>(&'a self, conn: &Connection) -> impl Iterator<Item = zbus::Message> + use<'a> {
        let mut stream = zbus::blocking::MessageIterator::from(conn);
        self.open.set(true);
        std::iter::from_fn(move || {
            loop {
                match stream.next()? {
                    Ok(msg) => {
                        self.seen.set(self.seen.get() + 1);
                        return Some(msg);
                    }
                    Err(zbus::Error::InputOutput(_)) => return None,
                    Err(e) => crate::log::warn("dbus-message-skipped", &[("worker", self.worker), ("error", &e.to_string())]),
                }
            }
        })
    }

    /// A test stands in for a session that listened and took `n` messages.
    #[cfg(test)]
    fn count_for_test(&self, n: u64) {
        self.open.set(true);
        self.seen.set(self.seen.get() + n);
    }
}

/// Two sessions in a row that lived shorter than this mean there is no bus to hold on to.
const SHORT_SESSION: std::time::Duration = std::time::Duration::from_secs(2);

type BusLost = Box<dyn Fn(&'static str, &str) + Send + Sync>;
static BUS_LOST: OnceLock<BusLost> = OnceLock::new();

/// Install the panel's one bus-loss receiver before starting any listeners.
pub fn set_bus_lost(callback: impl Fn(&'static str, &str) + Send + Sync + 'static) {
    assert!(BUS_LOST.set(Box::new(callback)).is_ok(), "bus-loss receiver already installed");
}

fn report_bus_lost(worker: &'static str, reason: &str) {
    if let Some(callback) = BUS_LOST.get() {
        callback(worker, reason);
    }
}

/// The ONE rule for a thread that listens to a bus:
/// 1. a session = `connect()` + `session(conn, &live)` (subscribe, read the start state, loop over `live.messages(&conn)`);
/// 2. the end of a session (an error or the end of the stream) is an event for the owner, `lost(reason)`, and a `dbus-worker-ended`
///    line with the number of messages taken;
/// 3. if the session got as far as listening (connected, subscribed, `live.messages` called), the connection was real and was
///    taken from us alone (dbus-broker drops a client that exceeds its quota): a new connection and a session from the start at
///    once, the source comes back by itself (`dbus-worker-restarted`). Not "took at least one message": a listener of rare
///    signals (settings changes) is silent for hours on a healthy connection;
/// 4. if it never got to listen (no connection, no subscription, no bus) or two sessions in a row lived under two seconds, there
///    is no bus: the thread ends (`dbus-worker-stopped`) and reports the loss to the panel, which exits cleanly for systemd to restart.
///    No timers, no polling;
/// 5. a session that called [`Live::owner_gone`] (the receiver of its news was dropped) ends the worker quietly: no `lost`, no
///    reconnect, one `dbus-worker-done` info line - the end of the worker's owner is not a lost bus.
pub fn listen(
    worker: &'static str,
    connect: impl Fn() -> zbus::Result<Connection>,
    session: impl FnMut(Connection, &Live) -> zbus::Result<()>,
    lost: impl FnMut(&str),
) {
    listen_with(worker, SHORT_SESSION, connect, session, lost);
}

fn listen_with<C>(
    worker: &'static str,
    short: std::time::Duration,
    connect: impl Fn() -> zbus::Result<C>,
    mut session: impl FnMut(C, &Live) -> zbus::Result<()>,
    mut lost: impl FnMut(&str),
) {
    use crate::log;
    let mut short_in_a_row = 0u32;
    loop {
        let live = Live::new(worker);
        let started = std::time::Instant::now();
        let outcome = connect().and_then(|conn| session(conn, &live));
        let seen = live.seen.get();
        if live.owner_gone.get() {
            log::info("dbus-worker-done", &[("worker", worker), ("why", "its owner is gone"), ("messages", &seen.to_string())]);
            return;
        }
        let reason = match outcome {
            Ok(()) => "the message stream ended".to_string(),
            Err(e) => e.to_string(),
        };
        lost(&reason);
        log::error("dbus-worker-ended", &[("worker", worker), ("error", &reason), ("messages", &seen.to_string())]);
        if !live.open.get() {
            log::error("dbus-worker-stopped", &[("worker", worker), ("why", "the session never got to listen")]);
            report_bus_lost(worker, &reason);
            return;
        }
        short_in_a_row = if started.elapsed() < short { short_in_a_row + 1 } else { 0 };
        if short_in_a_row >= 2 {
            log::error("dbus-worker-stopped", &[("worker", worker), ("why", "two short sessions in a row")]);
            report_bus_lost(worker, &reason);
            return;
        }
        log::warn("dbus-worker-restarted", &[("worker", worker)]);
    }
}

#[cfg(test)]
#[test]
fn failed_connect_reports_bus_loss_once_but_owner_gone_does_not() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let owner_calls = std::sync::Arc::new(AtomicUsize::new(0));
    let owner_counted = owner_calls.clone();
    set_bus_lost(move |worker, _| {
        if worker == "always-fails" {
            counted.fetch_add(1, Ordering::SeqCst);
        } else if worker == "owner-gone" {
            owner_counted.fetch_add(1, Ordering::SeqCst);
        }
    });
    listen_with("always-fails", SHORT_SESSION, || Err::<(), _>(zbus::Error::Failure("no bus".into())), |_, _| Ok(()), |_| {});
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    listen_with("owner-gone", SHORT_SESSION, || Ok(()), |_, live| { live.owner_gone(); Ok(()) }, |_| {});
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(owner_calls.load(Ordering::SeqCst), 0);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::time::Duration;

    fn no_bus() -> zbus::Result<()> {
        Err(zbus::Error::Failure("no bus".into()))
    }

    #[test]
    fn a_listener_that_cannot_connect_tells_its_owner_once_and_ends() {
        let (sessions, losts) = (Cell::new(0), Cell::new(0));
        listen_with("t", SHORT_SESSION, no_bus, |_, _| { sessions.set(sessions.get() + 1); Ok(()) }, |_| losts.set(losts.get() + 1));
        assert_eq!((sessions.get(), losts.get()), (0, 1));
    }

    #[test]
    fn a_session_that_took_messages_is_followed_by_a_new_one_and_a_dead_bus_ends_it() {
        let (sessions, losts, connects) = (Cell::new(0), Cell::new(0), Cell::new(0));
        listen_with(
            "t",
            Duration::ZERO,
            || { connects.set(connects.get() + 1); if connects.get() == 1 { Ok(()) } else { no_bus() } },
            |_, live| { sessions.set(sessions.get() + 1); live.count_for_test(3); Ok(()) },
            |_| losts.set(losts.get() + 1),
        );
        assert_eq!((sessions.get(), losts.get(), connects.get()), (1, 2, 2));
    }

    #[test]
    fn sessions_that_took_nothing_are_not_restarted() {
        let (sessions, losts) = (Cell::new(0), Cell::new(0));
        listen_with("t", Duration::ZERO, || Ok(()), |_, _| { sessions.set(sessions.get() + 1); Ok(()) }, |_| losts.set(losts.get() + 1));
        assert_eq!((sessions.get(), losts.get()), (1, 1));
    }

    #[test]
    fn a_session_whose_owner_is_gone_ends_the_worker_without_lost_or_reconnect() {
        let (sessions, losts, connects) = (Cell::new(0), Cell::new(0), Cell::new(0));
        listen_with(
            "t",
            Duration::ZERO,
            || { connects.set(connects.get() + 1); Ok(()) },
            |_, live| { sessions.set(sessions.get() + 1); live.count_for_test(5); live.owner_gone(); Ok(()) },
            |_| losts.set(losts.get() + 1),
        );
        assert_eq!((sessions.get(), losts.get(), connects.get()), (1, 0, 1));
    }

    #[test]
    fn two_short_sessions_in_a_row_end_the_listener() {
        let (sessions, losts) = (Cell::new(0), Cell::new(0));
        listen_with("t", Duration::from_secs(3600), || Ok(()), |_, live| { sessions.set(sessions.get() + 1); live.count_for_test(1); Ok(()) }, |_| losts.set(losts.get() + 1));
        assert_eq!((sessions.get(), losts.get()), (2, 2));
    }
}
