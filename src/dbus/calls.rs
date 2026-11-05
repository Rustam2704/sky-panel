//! The panel's outgoing method calls, the way `DBus.SessionBus.asyncCall` makes them (step 2.1b/2.4a/2.6; review defect R-11, fix F1).
//!
//! Original (`plasma-workspace/components/dbus/dbusconnection.cpp:28-60`, `dbuspendingreply.cpp:80-86`; QtDBus
//! `QDBusConnection::asyncCall(msg, timeout = -1)`, qtbase v6.12.0 `src/dbus/qdbusconnection.h:122`):
//!
//! * a call is SENT at once, nobody waits for it; calls are sent in the order the QML made them, one connection;
//! * the reply comes back as an event, later; a call whose peer never answers ends as an error reply after the libdbus default of
//!   25 s (`DBUS_TIMEOUT_USE_DEFAULT` = -1 -> `_DBUS_DEFAULT_TIMEOUT_VALUE (25 * 1000)`, dbus-1.16.2 `dbus/dbus-pending-call.c:129-130`
//!   and the `#define` at `:48` of the header that holds it), which is the same error callback as `ServiceUnknown`;
//! * what a caller does with the reply is its own: `closeOwnMenu` ignores it, `openLauncher` / `switchLayout` / the wheel print a
//!   console warning on error, `ownMenu` runs the fifo fallback on error.
//!
//! Here: ONE hub = one session-bus connection and two fixed threads, whatever the number of calls and whatever a peer does.
//!
//! * the coordinator (`<name>`) owns the connection. It sleeps on ONE channel that carries the calls (from the event loop), the
//!   replies (from the reader) and nothing else; it wakes at the earliest reply deadline, exactly as libdbus' timeout does, and at no
//!   other time. A call is SENT by the coordinator in arrival order (a non-blocking `send` of the message: the peer's state cannot
//!   delay it), then the call's reply handler is parked under the message's serial until the reply arrives or 25 s have passed.
//! * the reader (`<name>-rx`) sleeps in zbus' message iterator of that connection and forwards method returns and errors.
//! * the connection is opened by the first call (connecting waits for the bus), dropped when the transport fails, and opened again by
//!   the next call. An error REPLY (a method error: `ServiceUnknown`, the daemon's own error) keeps the connection.
//! * a late reply of a call that already timed out is dropped (the pending call is gone, as in libdbus).
//! * a call without a handler (`closeOwnMenu`) is not parked at all: its reply is unrouted and dropped by the coordinator.
//!
//! A reply handler runs ON THE COORDINATOR: it must not block (the menu's fifo write is `O_NONBLOCK`; a step that waits, such as
//! `systemctl start`, is handed to its own short thread by the handler).
//!
//! API for other users (F2, the tray): `Calls::start` once, then `Calls::call(dest, path, iface, member, &body, Some(handler))` from any
//! thread; the handler gets `Ok(reply message)` (read the body with `msg.body().deserialize()`) or `Err` ([`is_no_reply`] for the
//! 25 s case). `log_failure(worker, what)` is the handler of a call whose only reaction is the log line.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use zbus::blocking::{Connection, MessageIterator};
use zbus::message::{Message, Type};
use zbus::names::BusName;

use crate::log;

/// libdbus' `_DBUS_DEFAULT_TIMEOUT_VALUE`: how long a call waits for its reply when the caller gave no timeout (QtDBus: -1).
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(25);

/// What a call ended as: the method return, or the error (an error reply, no reply in time, or the connection was lost).
pub type Outcome = zbus::Result<Message>;

/// What the caller does with the outcome (runs on the hub's coordinator thread: never block in it).
pub type Reply = Box<dyn FnOnce(Outcome) + Send>;

/// Does this error leave the connection usable? A method error reply is an answer; everything else (socket, protocol) is not.
pub fn keeps_connection(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::MethodError(..))
}

/// The error of a call that got no reply within the hub's reply timeout (libdbus `NoReply`).
pub fn no_reply(after: Duration) -> zbus::Error {
    zbus::Error::InputOutput(Arc::new(io::Error::new(io::ErrorKind::TimedOut, format!("no reply within {} ms", after.as_millis()))))
}

/// Is this error the "no reply in time" of [`no_reply`]?
pub fn is_no_reply(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::InputOutput(io) if io.kind() == io::ErrorKind::TimedOut)
}

fn connection_lost() -> zbus::Error {
    zbus::Error::InputOutput(Arc::new(io::Error::new(io::ErrorKind::BrokenPipe, "the bus connection was lost")))
}

/// A handler for a call whose only reaction to an error is one `dbus-call-failed` line (`console.warn` in the original). `what` names
/// the call in the line; `worker` the hub.
pub fn log_failure(worker: &'static str, what: &'static str) -> Reply {
    Box::new(move |outcome| {
        if let Err(e) = outcome {
            log::warn("dbus-call-failed", &[("worker", worker), ("call", what), ("error", &e.to_string())]);
        }
    })
}

/// The method call message of `dest` `path` `iface.member(body)`. Building a message touches no connection: it is cheap and never waits.
pub fn method_call<B: serde::Serialize + zbus::zvariant::DynamicType>(dest: &str, path: &str, iface: &str, member: &str, body: &B) -> zbus::Result<Message> {
    Message::method_call(path, member)?.destination(BusName::try_from(dest)?)?.interface(iface)?.build(body)
}

enum Event {
    /// From a caller: send this, and hand the outcome to the handler (if any).
    Call(Message, Option<Reply>),
    /// From the reader of connection generation `.0`: a method return or an error.
    Msg(u64, Message),
    /// The reader of generation `.0` ended: that connection is gone.
    Closed(u64),
    Stop,
}

/// The hub's handle: cloning is not needed, the event loop owns it.
pub struct Calls {
    tx: Sender<Event>,
}

impl Calls {
    /// Start the hub; `connect` runs inside the coordinator on the first call. A thread that cannot be started is one log line and every
    /// later call is dropped (as an unreachable bus).
    pub fn start(name: &'static str, connect: impl Fn() -> zbus::Result<Connection> + Send + 'static) -> Calls {
        Calls::start_with_timeout(name, connect, REPLY_TIMEOUT)
    }

    /// [`Calls::start`] with another reply timeout (tests).
    pub fn start_with_timeout(name: &'static str, connect: impl Fn() -> zbus::Result<Connection> + Send + 'static, timeout: Duration) -> Calls {
        let (tx, rx) = mpsc::channel::<Event>();
        let own_tx = tx.clone();
        let started = thread::Builder::new().name(name.into()).spawn(move || {
            let mut hub = Hub { name, connect: Box::new(connect), timeout, events: own_tx, live: None, generation: 0, pending: HashMap::new(), order: VecDeque::new() };
            hub.run(&rx);
        });
        if let Err(e) = started {
            log::warn("dbus-worker-failed", &[("worker", name), ("error", &e.to_string())]);
        }
        Calls { tx }
    }

    /// Send `msg` and return at once (the event loop never waits for the bus or the peer). `on_reply` gets the outcome later.
    pub fn send(&self, msg: Message, on_reply: Option<Reply>) {
        // the thread is gone only when the process is stopping or it could not be started (already logged)
        let _ = self.tx.send(Event::Call(msg, on_reply));
    }

    /// Build `dest` `path` `iface.member(body)` and [`Calls::send`] it. Only a name that is not a valid D-Bus name or a body that cannot be
    /// serialised is an error here (nothing is sent).
    pub fn call<B: serde::Serialize + zbus::zvariant::DynamicType>(&self, dest: &str, path: &str, iface: &str, member: &str, body: &B, on_reply: Option<Reply>) -> zbus::Result<()> {
        self.send(method_call(dest, path, iface, member, body)?, on_reply);
        Ok(())
    }
}

impl Drop for Calls {
    fn drop(&mut self) {
        let _ = self.tx.send(Event::Stop);
    }
}

struct Live {
    conn: Connection,
    generation: u64,
}

struct Pending {
    deadline: Instant,
    reply: Reply,
}

struct Hub {
    name: &'static str,
    connect: Box<dyn Fn() -> zbus::Result<Connection> + Send>,
    timeout: Duration,
    /// Where this hub's own readers deliver (the coordinator's own channel).
    events: Sender<Event>,
    live: Option<Live>,
    generation: u64,
    pending: HashMap<NonZeroU32, Pending>,
    /// The pending calls in send order = deadline order (one fixed timeout): the front is the next deadline.
    order: VecDeque<NonZeroU32>,
}

impl Hub {
    fn run(&mut self, rx: &Receiver<Event>) {
        loop {
            let event = match self.next_deadline() {
                None => match rx.recv() {
                    Ok(e) => e,
                    Err(_) => return,
                },
                Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    Ok(e) => e,
                    Err(RecvTimeoutError::Timeout) => {
                        self.expire(Instant::now());
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => return,
                },
            };
            match event {
                Event::Call(msg, reply) => self.send(msg, reply),
                Event::Msg(generation, msg) => {
                    if self.live.as_ref().is_some_and(|l| l.generation == generation) {
                        self.answer(msg);
                    }
                }
                Event::Closed(generation) => {
                    if self.live.as_ref().is_some_and(|l| l.generation == generation) {
                        self.lose_connection();
                    }
                }
                Event::Stop => return,
            }
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.order.front().and_then(|serial| self.pending.get(serial)).map(|p| p.deadline)
    }

    /// Every call whose deadline has come ends as "no reply" (libdbus' timeout).
    fn expire(&mut self, now: Instant) {
        while let Some(&serial) = self.order.front() {
            match self.pending.get(&serial) {
                Some(p) if p.deadline > now => break,
                Some(_) => {
                    self.order.pop_front();
                    if let Some(p) = self.pending.remove(&serial) {
                        (p.reply)(Err(no_reply(self.timeout)));
                    }
                }
                None => {
                    self.order.pop_front();
                }
            }
        }
    }

    /// The connection, opened when there is none (a failure is the caller's error, the next call tries again).
    fn connection(&mut self) -> zbus::Result<Connection> {
        if let Some(l) = &self.live {
            return Ok(l.conn.clone());
        }
        let conn = (self.connect)()?;
        // the iterator exists BEFORE the first send: a reply cannot be missed
        let iterator = MessageIterator::from(&conn);
        self.generation += 1;
        let generation = self.generation;
        let tx = self.events.clone();
        let reader = thread::Builder::new().name(format!("{}-rx", self.name)).spawn(move || {
            for item in iterator {
                match item {
                    Ok(msg) if matches!(msg.message_type(), Type::MethodReturn | Type::Error) => {
                        if tx.send(Event::Msg(generation, msg)).is_err() {
                            return;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            let _ = tx.send(Event::Closed(generation));
        });
        if let Err(e) = reader {
            return Err(zbus::Error::InputOutput(Arc::new(e)));
        }
        self.live = Some(Live { conn: conn.clone(), generation });
        Ok(conn)
    }

    fn send(&mut self, msg: Message, reply: Option<Reply>) {
        let sent = self.connection().and_then(|conn| conn.send(&msg));
        match sent {
            Ok(()) => {
                if let Some(reply) = reply {
                    let serial = msg.primary_header().serial_num();
                    self.pending.insert(serial, Pending { deadline: Instant::now() + self.timeout, reply });
                    self.order.push_back(serial);
                }
            }
            Err(e) => {
                if !keeps_connection(&e) {
                    self.lose_connection();
                }
                match reply {
                    Some(reply) => reply(Err(e)),
                    None => log::warn("dbus-call-failed", &[("worker", self.name), ("error", &e.to_string())]),
                }
            }
        }
    }

    /// A method return or an error for one of our calls (anything else was dropped by the reader).
    fn answer(&mut self, msg: Message) {
        let Some(serial) = msg.header().reply_serial() else { return };
        let Some(p) = self.pending.remove(&serial) else { return };
        self.order.retain(|s| *s != serial);
        let outcome = if msg.message_type() == Type::Error { Err(zbus::Error::from(msg)) } else { Ok(msg) };
        (p.reply)(outcome);
    }

    /// The transport failed: every call still waiting ends as an error, the next call opens a new connection.
    fn lose_connection(&mut self) {
        self.live = None;
        self.order.clear();
        for (_, p) in self.pending.drain().collect::<Vec<_>>() {
            (p.reply)(Err(connection_lost()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn outcomes() -> (Arc<Mutex<Vec<String>>>, impl Fn(&'static str) -> Reply) {
        let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        let make = move |tag: &'static str| -> Reply {
            let seen = s2.clone();
            Box::new(move |o| {
                let what = match &o {
                    Ok(_) => "ok".to_string(),
                    Err(e) if is_no_reply(e) => "no-reply".to_string(),
                    Err(zbus::Error::MethodError(name, ..)) => format!("method-error {}", name.as_str()),
                    Err(e) => format!("err {e}"),
                };
                seen.lock().unwrap_or_else(|e| e.into_inner()).push(format!("{tag}:{what}"));
            })
        };
        (seen, make)
    }

    fn wait_for(seen: &Arc<Mutex<Vec<String>>>, n: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while seen.lock().unwrap_or_else(|e| e.into_inner()).len() < n && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
    }

    // a connect that fails: every call gets the error at once (the original's error callback), the hub survives all of them
    #[test]
    fn a_failing_connect_answers_every_call_with_the_error_and_keeps_the_hub() {
        let asked = Arc::new(Mutex::new(0u32));
        let a2 = asked.clone();
        let hub = Calls::start("test-calls", move || {
            *a2.lock().unwrap_or_else(|e| e.into_inner()) += 1;
            Err(zbus::Error::Failure("no bus".into()))
        });
        let (seen, reply) = outcomes();
        for _ in 0..3 {
            let _ = hub.call("org.x.Y", "/Y", "org.x.Y", "M", &(), Some(reply("c")));
        }
        wait_for(&seen, 3);
        assert_eq!(*asked.lock().unwrap_or_else(|e| e.into_inner()), 3, "one connect attempt per call");
        assert_eq!(seen.lock().unwrap_or_else(|e| e.into_inner()).len(), 3);
    }

    #[test]
    fn only_a_method_error_keeps_the_connection() {
        assert!(!keeps_connection(&zbus::Error::Failure("x".into())));
        assert!(!keeps_connection(&zbus::Error::InputOutput(Arc::new(io::Error::other("x")))));
    }

    #[test]
    fn no_reply_is_told_apart_from_other_errors() {
        assert!(is_no_reply(&no_reply(Duration::from_secs(25))));
        assert!(!is_no_reply(&connection_lost()));
        assert!(!is_no_reply(&zbus::Error::Failure("x".into())));
    }

    #[test]
    fn an_invalid_name_is_an_error_and_nothing_is_sent() {
        let hub = Calls::start("test-calls", || Err(zbus::Error::Failure("never".into())));
        assert!(hub.call("not a name", "/Y", "org.x.Y", "M", &(), None).is_err());
        assert!(hub.call("org.x.Y", "no path", "org.x.Y", "M", &(), None).is_err());
    }
}
