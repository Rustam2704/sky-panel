//! One thread, one session-bus connection and an ordered queue of calls (step 2.1b/2.4a/2.6: the panel's outgoing D-Bus calls).
//!
//! The original's `DBus.SessionBus.asyncCall` never blocks the indicator; here the event loop only queues a job and goes on. The
//! thread sleeps in `recv` (no timer). The connection is opened by the first job and dropped after a failure of the transport, so the
//! next job reconnects; an error REPLY (a method error: `ServiceUnknown`, the daemon's own error) keeps the connection. Jobs run in
//! the order they were queued, one at a time: two jobs of one thread cannot overtake each other on the bus.
//!
//! A job returns the call's result; an `Err` is one `dbus-call-failed` log line (the indicator's console warning) and nothing else.
//! A job that has its own error path (the menu's fifo fallback) handles the error itself and returns `Ok`.

use std::sync::mpsc::{self, Sender};
use std::thread;

use zbus::blocking::Connection;

use crate::log;

/// A queued call: runs on the thread with the thread's connection.
pub type Job = Box<dyn FnOnce(&Connection) -> zbus::Result<()> + Send>;

/// Does this error leave the connection usable? A method error reply is an answer; everything else (socket, protocol) is not.
pub fn keeps_connection(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::MethodError(..))
}

pub struct CallThread {
    tx: Sender<Job>,
}

impl CallThread {
    /// Start the thread; `connect` runs inside it (connecting waits for the bus). A thread that cannot be started is one log line and
    /// every later job is dropped (as an unreachable bus).
    pub fn start(name: &'static str, connect: impl Fn() -> zbus::Result<Connection> + Send + 'static) -> CallThread {
        let (tx, rx) = mpsc::channel::<Job>();
        let started = thread::Builder::new().name(name.into()).spawn(move || {
            let mut conn: Option<Connection> = None;
            while let Ok(job) = rx.recv() {
                let c = match conn.take() {
                    Some(c) => c,
                    None => match connect() {
                        Ok(c) => c,
                        Err(e) => {
                            log::warn("dbus-call-failed", &[("worker", name), ("error", &e.to_string())]);
                            continue;
                        }
                    },
                };
                match job(&c) {
                    Ok(()) => conn = Some(c),
                    Err(e) => {
                        log::warn("dbus-call-failed", &[("worker", name), ("error", &e.to_string())]);
                        if keeps_connection(&e) {
                            conn = Some(c);
                        }
                    }
                }
            }
        });
        if let Err(e) = started {
            log::warn("dbus-worker-failed", &[("worker", name), ("error", &e.to_string())]);
        }
        CallThread { tx }
    }

    /// Queue a job (the loop never waits for the bus).
    pub fn send(&self, job: Job) {
        // the thread is gone only when the process is stopping or it could not be started (already logged)
        let _ = self.tx.send(job);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    // a connect that fails: the jobs never run, the thread survives every one of them
    #[test]
    fn a_failing_connect_drops_the_job_and_keeps_the_thread() {
        let asked = Arc::new(Mutex::new(0u32));
        let a2 = asked.clone();
        let t = CallThread::start("test-calls", move || {
            *a2.lock().unwrap_or_else(|e| e.into_inner()) += 1;
            Err(zbus::Error::Failure("no bus".into()))
        });
        let ran = Arc::new(Mutex::new(false));
        for _ in 0..3 {
            let r = ran.clone();
            t.send(Box::new(move |_| {
                *r.lock().unwrap_or_else(|e| e.into_inner()) = true;
                Ok(())
            }));
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while *asked.lock().unwrap_or_else(|e| e.into_inner()) < 3 && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(*asked.lock().unwrap_or_else(|e| e.into_inner()), 3, "one connect attempt per job");
        assert!(!*ran.lock().unwrap_or_else(|e| e.into_inner()));
    }

    #[test]
    fn only_a_method_error_keeps_the_connection() {
        assert!(!keeps_connection(&zbus::Error::Failure("x".into())));
        assert!(!keeps_connection(&zbus::Error::InputOutput(std::sync::Arc::new(std::io::Error::other("x")))));
    }
}
