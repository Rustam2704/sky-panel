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
        let mut bad = 0u32;
        std::iter::from_fn(move || {
            loop {
                match stream.next()? {
                    Ok(msg) => {
                        bad = 0;
                        self.seen.set(self.seen.get() + 1);
                        return Some(msg);
                    }
                    Err(zbus::Error::InputOutput(_)) => return None,
                    Err(e) => {
                        crate::log::warn("dbus-message-skipped", &[("worker", self.worker), ("error", &e.to_string())]);
                        // one unreadable message is skipped; a stream of nothing else is a broken connection: the session ends and a
                        // new one is made, as after a lost bus
                        bad += 1;
                        if bad >= MAX_BAD {
                            return None;
                        }
                    }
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

/// So many unreadable messages in a row end a session.
const MAX_BAD: u32 = 100;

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
/// 4. if it never got to listen (no connection, no subscription, no bus) or two sessions in a row lived under two seconds, the
///    thread ends. WHAT it ends depends on the error itself ([`bus_answered`]): a failed `connect()` or an error that means the
///    connection is gone (I/O, handshake, address, a disconnect) is the loss of the bus: `dbus-worker-stopped` and a report to the
///    panel, which exits cleanly for systemd to restart. An error the bus delivered as a reply (a refused name, a method error, a
///    rejected match rule) proves the bus is alive: only this worker's setup failed, so only this worker ends
///    (`dbus-worker-failed`, `lost` was called so its owner shows "unavailable"), the panel and every other worker go on. For
///    the short-sessions rule that holds when every short session ended with such a reply. No timers, no polling;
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

/// Did the BUS answer with this error? A reply (method error, refused name, rejected match rule) or a refusal of our own
/// registration proves the connection is alive, so it is the failure of one worker's setup, not the loss of the bus. Everything
/// that means the connection is gone (I/O, handshake, address, a disconnect or no server), a reply that says the bus or its peer is
/// unhealthy (no reply, timeout, exhausted limits, no memory) and every error not known to be a
/// reply counts as bus loss, as before.
const UNHEALTHY_REPLIES: [&str; 4] = [
    "org.freedesktop.DBus.Error.NoReply",
    "org.freedesktop.DBus.Error.Timeout",
    "org.freedesktop.DBus.Error.LimitsExceeded",
    "org.freedesktop.DBus.Error.NoMemory",
];

fn bus_answered(e: &zbus::Error) -> bool {
    use zbus::fdo::Error as Fdo;
    match e {
        // a reply that says the bus or the peer behind it is unhealthy (no answer, a timeout, exhausted limits) is no proof of a bus
        // that is fine
        zbus::Error::MethodError(name, ..) => !UNHEALTHY_REPLIES.contains(&name.as_str()),
        zbus::Error::NameTaken | zbus::Error::InvalidMatchRule | zbus::Error::InterfaceExists(..) => true,
        zbus::Error::FDO(f) => match &**f {
            Fdo::ZBus(inner) => bus_answered(inner),
            Fdo::IOError(_)
            | Fdo::BadAddress(_)
            | Fdo::NoServer(_)
            | Fdo::NoNetwork(_)
            | Fdo::Disconnected(_)
            | Fdo::AuthFailed(_)
            | Fdo::NoReply(_)
            | Fdo::Timeout(_)
            | Fdo::LimitsExceeded(_)
            | Fdo::NoMemory(_) => false,
            _ => true,
        },
        _ => false,
    }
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
    let mut short_all_answered = true;
    loop {
        let live = Live::new(worker);
        let started = std::time::Instant::now();
        let mut connected = true;
        let outcome = connect()
            .inspect_err(|_| connected = false)
            .and_then(|conn| session(conn, &live));
        let seen = live.seen.get();
        if live.owner_gone.get() {
            log::info("dbus-worker-done", &[("worker", worker), ("why", "its owner is gone"), ("messages", &seen.to_string())]);
            return;
        }
        // the bus is known to be alive only when it answered: a session that failed with its reply (not a failed connect)
        let answered = connected && matches!(&outcome, Err(e) if bus_answered(e));
        let reason = match outcome {
            Ok(()) => "the message stream ended".to_string(),
            Err(e) => e.to_string(),
        };
        lost(&reason);
        log::error("dbus-worker-ended", &[("worker", worker), ("error", &reason), ("messages", &seen.to_string())]);
        if !live.open.get() {
            if answered {
                log::error("dbus-worker-failed", &[("worker", worker), ("error", &reason), ("why", "the bus refused its setup")]);
            } else {
                log::error("dbus-worker-stopped", &[("worker", worker), ("why", "the session never got to listen")]);
                report_bus_lost(worker, &reason);
            }
            return;
        }
        if started.elapsed() < short {
            short_in_a_row += 1;
            short_all_answered &= answered;
        } else {
            short_in_a_row = 0;
            short_all_answered = true;
        }
        if short_in_a_row >= 2 {
            if short_all_answered {
                log::error("dbus-worker-failed", &[("worker", worker), ("error", &reason), ("why", "two short sessions in a row, the bus answered")]);
            } else {
                log::error("dbus-worker-stopped", &[("worker", worker), ("why", "two short sessions in a row")]);
                report_bus_lost(worker, &reason);
            }
            return;
        }
        log::warn("dbus-worker-restarted", &[("worker", worker)]);
    }
}

/// The panel's one bus-loss receiver of the test process, installed by whichever test runs first (every test calls this before it
/// starts a listener): it records the workers that reported, and every test uses its own worker names.
#[cfg(test)]
fn bus_loss_receiver() -> &'static std::sync::Mutex<Vec<&'static str>> {
    use std::sync::{Mutex, Once};
    static REPORTED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| set_bus_lost(|worker, _| REPORTED.lock().unwrap().push(worker)));
    &REPORTED
}

#[cfg(test)]
fn reported_bus_loss(worker: &str) -> usize {
    bus_loss_receiver().lock().unwrap().iter().filter(|w| **w == worker).count()
}

#[cfg(test)]
#[test]
fn failed_connect_reports_bus_loss_once_but_owner_gone_does_not() {
    bus_loss_receiver();
    listen_with("always-fails", SHORT_SESSION, || Err::<(), _>(zbus::Error::Failure("no bus".into())), |_, _| Ok(()), |_| {});
    assert_eq!(reported_bus_loss("always-fails"), 1);
    listen_with("owner-gone", SHORT_SESSION, || Ok(()), |_, live| { live.owner_gone(); Ok(()) }, |_| {});
    assert_eq!(reported_bus_loss("owner-gone"), 0);
}

#[cfg(test)]
use std::time::Duration;

#[cfg(test)]
fn method_error() -> zbus::Error {
    method_error_named("org.freedesktop.DBus.Error.AccessDenied")
}

#[cfg(test)]
fn method_error_named(name: &'static str) -> zbus::Error {
    let call = zbus::message::Message::method_call("/", "Ping").unwrap().build(&()).unwrap();
    let reply = zbus::message::Message::error(&call.header(), name).unwrap().build(&("no",)).unwrap();
    zbus::Error::from(reply)
}

#[cfg(test)]
#[test]
fn a_reply_error_before_listening_ends_only_that_worker() {
    bus_loss_receiver();
    assert!(matches!(method_error(), zbus::Error::MethodError(..)));
    for (worker, error) in [
        ("setup-method-error", method_error as fn() -> zbus::Error),
        ("setup-name-taken", || zbus::Error::NameTaken),
        ("setup-fdo-reply", || zbus::Error::FDO(Box::new(zbus::fdo::Error::AccessDenied("no".into())))),
    ] {
        let losts = std::cell::Cell::new(0);
        listen_with(worker, SHORT_SESSION, || Ok(()), |_, _| Err(error()), |_| losts.set(losts.get() + 1));
        assert_eq!(losts.get(), 1, "{worker}: its owner is told once");
        assert_eq!(reported_bus_loss(worker), 0, "{worker}: the bus is alive, the panel stays");
    }
}

#[cfg(test)]
#[test]
fn a_connection_error_before_listening_is_bus_loss() {
    bus_loss_receiver();
    let io = || zbus::Error::InputOutput(std::sync::Arc::new(std::io::Error::from(std::io::ErrorKind::BrokenPipe)));
    listen_with("setup-io-error", SHORT_SESSION, || Ok(()), |_, _| Err::<(), _>(io()), |_| {});
    assert_eq!(reported_bus_loss("setup-io-error"), 1);
    listen_with("setup-disconnected", SHORT_SESSION, || Ok(()), |_, _| Err::<(), _>(zbus::fdo::Error::Disconnected("gone".into()).into()), |_| {});
    assert_eq!(reported_bus_loss("setup-disconnected"), 1);
    // replies that say the bus or its peer is unhealthy are no proof of a healthy bus, as an fdo error or as a method error
    for (worker, error) in [
        ("setup-fdo-no-reply", (|| zbus::fdo::Error::NoReply("x".into()).into()) as fn() -> zbus::Error),
        ("setup-fdo-timeout", || zbus::fdo::Error::Timeout("x".into()).into()),
        ("setup-fdo-limits", || zbus::fdo::Error::LimitsExceeded("x".into()).into()),
        ("setup-fdo-no-memory", || zbus::fdo::Error::NoMemory("x".into()).into()),
        ("setup-method-no-reply", || method_error_named("org.freedesktop.DBus.Error.NoReply")),
        ("setup-method-timeout", || method_error_named("org.freedesktop.DBus.Error.Timeout")),
        ("setup-method-limits", || method_error_named("org.freedesktop.DBus.Error.LimitsExceeded")),
        ("setup-method-no-memory", || method_error_named("org.freedesktop.DBus.Error.NoMemory")),
    ] {
        listen_with(worker, SHORT_SESSION, || Ok(()), |_, _| Err::<(), _>(error()), |_| {});
        assert_eq!(reported_bus_loss(worker), 1, "{worker}");
    }
    // a failed connect is bus loss whatever the error looks like, even a reply-shaped one
    listen_with("connect-refused", SHORT_SESSION, || Err::<(), _>(zbus::Error::NameTaken), |_, _| Ok(()), |_| {});
    assert_eq!(reported_bus_loss("connect-refused"), 1);
}

#[cfg(test)]
#[test]
fn short_sessions_that_ended_with_replies_stop_the_worker_alone() {
    bus_loss_receiver();
    let sessions = std::cell::Cell::new(0);
    listen_with(
        "short-replies",
        Duration::from_secs(3600),
        || Ok(()),
        |_, live| { sessions.set(sessions.get() + 1); live.count_for_test(1); Err::<(), _>(method_error()) },
        |_| {},
    );
    assert_eq!(sessions.get(), 2);
    assert_eq!(reported_bus_loss("short-replies"), 0);
    listen_with("short-mixed", Duration::from_secs(3600), || Ok(()), |_, live| { live.count_for_test(1); Ok(()) }, |_| {});
    assert_eq!(reported_bus_loss("short-mixed"), 1);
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

/// How long a call on the session bus may stay unanswered: what every KDE and GTK program gives it (the default of libdbus, QtDBus
/// and GDBus). zbus has none of its own: a service that hangs then holds the calling thread for as long as it hangs.
const CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(25);

pub fn connect(address: &Address) -> zbus::Result<Connection> {
    open(address, CALL_TIMEOUT)
}

/// A blocking connection to the system bus, the same socket-first way, with a 2 s method timeout (what the original's NetworkManager
/// calls had).
pub fn connect_system() -> zbus::Result<Connection> {
    connect_with_timeout(&Address::system()?, std::time::Duration::from_secs(2))
}

pub fn connect_with_timeout(address: &Address, timeout: std::time::Duration) -> zbus::Result<Connection> {
    open(address, timeout)
}

fn open(address: &Address, timeout: std::time::Duration) -> zbus::Result<Connection> {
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
        Some(stream) => Builder::async_io_unix_stream(stream).method_timeout(timeout).build(),
        // another transport (tcp, launchd...) is not how a bus is reached here; the library's own path still serves it
        None => Builder::address(address.clone())?.method_timeout(timeout).build(),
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
