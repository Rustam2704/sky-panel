//! The two probes of the net block (step 2.3a, D1): the translation of `Pinger` of `desktop/bin/netqd`.
//!
//! The original started one `stdbuf -oL ping -n -O -i <interval> -W 1 <target>` per target and parsed its lines: a line with
//! `time=` is a sample `(now, rtt)`, a line with `no answer yet` is a lost sample `(now, None)`, every other line (the banner,
//! `From x icmp_seq=N Destination Host Unreachable`, ...) is ignored. This file does the same work in the process:
//!
//! * FACT (04.11, this machine): `net.ipv4.ping_group_range = 0 2147483647` and `/usr/bin/ping` has no file capabilities
//!   (`getcap` prints nothing) yet `ping -c1 1.1.1.1` works, i.e. iputils itself uses the unprivileged ICMP socket
//!   (`socket(AF_INET, SOCK_DGRAM, IPPROTO_ICMP)`). The panel opens the very same socket: no subprocess, no `stdbuf`, no line parser.
//!   Where the sysctl forbids it the original's ping would fail the same way (no raw capability either): the worker does not start,
//!   the pinger is not `alive()`, and the engine's 5 s route look restarts it, exactly as it restarted a dead `ping`.
//! * `-O` of iputils (`ping_common.c`, `pinger()`): before every send, if the packet sent last has not been answered, print `no
//!   answer yet`. The worker does the same (a lost sample is recorded one interval late) and records every echo reply it receives
//!   with the round-trip time of its own send time (a late reply is still a sample, as `ping` printed it).
//! * Not copied (not verified against the iputils source, which is not in this tree): `DUP!` replies are recorded once; a failed
//!   `sendto` (no route) records nothing and the next tick tries again (iputils may exit there; the engine would restart it).
//!
//! The reader of the samples is [`Pinger::summary`] (the statistics of `Pinger.summary`); the sender/receiver loop is generic over a
//! [`Wire`] so tests drive it with a socket pair instead of the network.

use std::collections::{HashMap, VecDeque};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use rustix::event::{EventfdFlags, PollFd, PollFlags, eventfd, poll};
use rustix::net::{self, AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, ipproto};

use crate::log;
use crate::settings::pyvalue::round_half_even;

/// `time.monotonic()` of the original: seconds on a monotonic clock. A process-wide base, so the samples of the probes and the
/// engine's `t0` are on one clock.
pub fn mono() -> f64 {
    static BASE: OnceLock<Instant> = OnceLock::new();
    BASE.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// A number as Python's `json` prints it: the original's summaries carried whatever `statistics.median` / `float()` made, and the
/// fixtures (written by running it) contain both `300` and `25.0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Num {
    Int(i64),
    Float(f64),
}

impl Num {
    pub fn f64(self) -> f64 {
        match self {
            Num::Int(i) => i as f64,
            Num::Float(f) => f,
        }
    }

    /// `json.dumps` of the number.
    pub fn json(self) -> String {
        match self {
            Num::Int(i) => i.to_string(),
            Num::Float(f) => py_float(f),
        }
    }
}

/// Python's `repr(float)`: shortest round-trip digits, `1e-05` / `1e+16` style exponents (same switch points as Rust's `{:?}`).
pub fn py_float(v: f64) -> String {
    if v.is_nan() {
        return "NaN".to_string();
    }
    if v.is_infinite() {
        return if v > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let text = format!("{v:?}");
    let Some((mantissa, exp)) = text.split_once('e') else { return text };
    let exp: i32 = exp.parse().unwrap_or(0);
    format!("{mantissa}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
}

/// `Pinger.summary()`: what the last `window` seconds of one target look like.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Summary {
    pub now: Option<Num>,
    pub median: Option<Num>,
    pub loss: i64,
    pub lost: i64,
    pub fresh: bool,
    pub window: i64,
}

impl Summary {
    /// The dict in the order `Pinger.summary` builds it (the order of `netq.json`).
    pub fn json(&self) -> String {
        let n = |v: Option<Num>| v.map_or_else(|| "null".to_string(), Num::json);
        format!(
            "{{\"now\": {}, \"median\": {}, \"loss\": {}, \"lost\": {}, \"fresh\": {}, \"window\": {}}}",
            n(self.now),
            n(self.median),
            self.loss,
            self.lost,
            if self.fresh { "true" } else { "false" },
            self.window
        )
    }
}

/// The samples of one target: `(monotonic time, rtt in ms or None)`.
#[derive(Debug)]
pub struct Samples {
    window: f64,
    items: VecDeque<(f64, Option<f64>)>,
}

impl Samples {
    pub fn new(window: i64) -> Samples {
        Samples { window: window as f64, items: VecDeque::new() }
    }

    pub fn push(&mut self, t: f64, rtt: Option<f64>) {
        self.items.push_back((t, rtt));
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// `summary()`: samples older than `window` are dropped (strictly older: a sample exactly `window` old stays), `None` when
    /// nothing is left.
    pub fn summary(&mut self, now: f64) -> Option<Summary> {
        while self.items.front().is_some_and(|(t, _)| now - t > self.window) {
            self.items.pop_front();
        }
        let last = *self.items.back()?;
        let mut ok: Vec<f64> = self.items.iter().filter_map(|(_, r)| *r).collect();
        let (total, lost) = (self.items.len() as i64, (self.items.len() - ok.len()) as i64);
        ok.sort_by(f64::total_cmp);
        // statistics.median: the middle one, or the mean of the two middle ones
        let median = match ok.len() {
            0 => None,
            n if n % 2 == 1 => Some(ok[n / 2]),
            n => Some((ok[n / 2 - 1] + ok[n / 2]) / 2.0),
        };
        Some(Summary {
            now: last.1.map(Num::Float),
            median: median.map(Num::Float),
            loss: round_half_even(100.0 * lost as f64 / total as f64) as i64,
            lost,
            fresh: now - last.0 < 3.0,
            window: self.window as i64,
        })
    }
}

/// What the engine needs of a probe (the engine is generic so the fixtures drive it with scripted summaries).
pub trait Probe {
    /// `Pinger.retarget(target, interval, force)`.
    fn retarget(&mut self, target: Option<&str>, interval: u32, force: bool);
    /// `Pinger.alive()`: the probe runs.
    fn alive(&self) -> bool;
    fn summary(&mut self, now: f64) -> Option<Summary>;
}

/// One end of an echo exchange: the real ICMP socket, or a test double.
pub trait Wire: Send {
    /// Send echo request number `seq`.
    fn send(&mut self, seq: u16) -> std::io::Result<()>;
    /// The descriptor the worker waits on for replies.
    fn fd(&self) -> BorrowedFd<'_>;
    /// One queued echo reply: `Ok(Some(seq))`, `Ok(None)` when nothing (more) is queued. Errors that mean "the network said no"
    /// (unreachable) are returned as `Err` with the kind of the OS error; the worker ignores them like `ping` lines it did not parse.
    fn recv(&mut self) -> std::io::Result<Option<u16>>;
}

/// The unprivileged ICMP echo socket (`SOCK_DGRAM`, `IPPROTO_ICMP`): the kernel fills the identifier and the checksum.
pub struct IcmpWire {
    fd: OwnedFd,
    to: SocketAddrV4,
}

impl IcmpWire {
    pub fn connect(target: Ipv4Addr) -> std::io::Result<IcmpWire> {
        let fd = net::socket_with(AddressFamily::INET, SocketType::DGRAM, SocketFlags::NONBLOCK | SocketFlags::CLOEXEC, Some(ipproto::ICMP))?;
        Ok(IcmpWire { fd, to: SocketAddrV4::new(target, 0) })
    }
}

impl Wire for IcmpWire {
    fn send(&mut self, seq: u16) -> std::io::Result<()> {
        // type 8 (echo request), code 0, checksum (kernel), identifier (kernel), sequence, 48 bytes of pattern as ping's 56-byte default
        let mut packet = [0u8; 8 + 48];
        packet[0] = 8;
        packet[6..8].copy_from_slice(&seq.to_be_bytes());
        for (i, b) in packet[8..].iter_mut().enumerate() {
            *b = 0x10 + i as u8;
        }
        net::sendto(&self.fd, &packet, SendFlags::empty(), &self.to)?;
        Ok(())
    }

    fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    fn recv(&mut self) -> std::io::Result<Option<u16>> {
        let mut buf = [0u8; 256];
        loop {
            match net::recvfrom(&self.fd, &mut buf[..], RecvFlags::empty()) {
                // a datagram socket gives the ICMP message without the IP header: type 0 = echo reply, sequence at bytes 6..8
                Ok((got, _, _)) => {
                    if got >= 8 && buf[0] == 0 {
                        return Ok(Some(u16::from_be_bytes([buf[6], buf[7]])));
                    }
                }
                Err(rustix::io::Errno::AGAIN) => return Ok(None),
                Err(rustix::io::Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}

/// The round-trip time as `ping` prints it after `time=`: three significant digits (`123`, `12.3`, `5.24`, `0.598`). The original read the
/// number from that text, so `netq.json` carries values of this precision; the thresholds are those of the output observed on this
/// machine (`5.24`, `0.779`, fixture `12.3`), not read from the iputils source.
pub fn printed_like_ping(ms: f64) -> f64 {
    let decimals = if ms >= 99.95 {
        0
    } else if ms >= 9.995 {
        1
    } else if ms >= 0.9995 {
        2
    } else {
        3
    };
    let scale = 10f64.powi(decimals);
    (ms * scale).round() / scale
}

/// The sender/receiver loop of one target until `stop` becomes readable. `tick` becomes readable once per interval of `ping -i` (a
/// periodic `timerfd` in the process, an `eventfd` the test writes): the loop keeps no clock of its own.
///
/// At the start and on every tick: if the packet sent last is unanswered, record `(now, None)` (`-O`), then send the next (one send
/// per wake, whatever number of intervals passed, as the old deadline loop did). Every reply that arrives records `(now, rtt)`; a
/// reply and a tick ready at the same wake: the reply is taken first. `mono_now` is the clock of the samples and of the round-trip
/// times; `alive` is cleared when the loop ends for any reason.
fn run<W: Wire>(mut wire: W, tick: &OwnedFd, stop: &OwnedFd, samples: &Mutex<Samples>, alive: &AtomicBool, mono_now: &dyn Fn() -> f64) {
    let mut seq: u16 = 0;
    let mut sent: HashMap<u16, f64> = HashMap::new();
    let mut settled_last = true;
    let mut send_error: Option<String> = None;
    let mut due = true;
    'outer: loop {
        if due {
            due = false;
            if seq > 0 && !settled_last
                && let Ok(mut s) = samples.lock()
            {
                s.push(mono_now(), None);
                settled_last = true;
            }
            let try_seq = seq.wrapping_add(1);
            // the send time is the moment before the packet leaves: read after `send`, it would be late by however long this thread
            // waited for the CPU between the two calls, and the round-trip time short by as much (the reply may already be queued)
            let sent_at = mono_now();
            match wire.send(try_seq) {
                Ok(()) => {
                    if send_error.take().is_some() {
                        log::info("ping-send", &[("state", "recovered")]);
                    }
                    seq = try_seq;
                    settled_last = false;
                    sent.insert(seq, sent_at);
                    sent.retain(|k, _| seq.wrapping_sub(*k) < 64);
                }
                // no route, buffer full, ...: nothing was sent, nothing is recorded; the next tick tries again
                Err(e) => {
                    let error = e.to_string();
                    if send_error.as_deref() != Some(&error) {
                        log::error("ping-send", &[("error", &error)]);
                        send_error = Some(error);
                    }
                }
            }
        }
        let (stopped, readable, ticked) = {
            let wire_fd = wire.fd();
            let mut fds = [PollFd::new(&wire_fd, PollFlags::IN), PollFd::new(stop, PollFlags::IN), PollFd::new(tick, PollFlags::IN)];
            match poll(&mut fds, None) {
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => {
                    log::error("ping-poll", &[("error", &e.to_string())]);
                    break;
                }
            }
            (
                fds[1].revents().intersects(PollFlags::IN | PollFlags::ERR | PollFlags::HUP),
                fds[0].revents().intersects(PollFlags::IN | PollFlags::ERR),
                fds[2].revents().intersects(PollFlags::IN | PollFlags::ERR),
            )
        };
        if stopped {
            break;
        }
        if readable {
            loop {
                match wire.recv() {
                    Ok(Some(got)) => {
                        let Some(at) = sent.get(&got).copied() else { continue };
                        // a duplicate of an answered packet is not a new sample
                        if got == seq {
                            if settled_last {
                                continue;
                            }
                            settled_last = true;
                        }
                        if let Ok(mut s) = samples.lock() {
                            let now = mono_now();
                            s.push(now, Some(printed_like_ping((now - at) * 1000.0)));
                        }
                    }
                    Ok(None) => break,
                    // "Destination Host Unreachable" and friends: ping printed a line the original did not parse
                    Err(e) if matches!(e.raw_os_error(), Some(c) if c == rustix::io::Errno::HOSTUNREACH.raw_os_error() || c == rustix::io::Errno::NETUNREACH.raw_os_error() || c == rustix::io::Errno::CONNREFUSED.raw_os_error()) => {}
                    Err(e) => {
                        log::error("ping-recv", &[("error", &e.to_string())]);
                        break 'outer;
                    }
                }
            }
        }
        if ticked {
            // the count of intervals passed is read to re-arm the descriptor; the count itself is not used
            let mut count = [0u8; 8];
            match rustix::io::read(tick, &mut count[..]) {
                Ok(_) | Err(rustix::io::Errno::INTR) => {}
                Err(e) => {
                    log::error("ping-tick", &[("error", &e.to_string())]);
                    break;
                }
            }
            due = true;
        }
    }
    alive.store(false, Ordering::SeqCst);
}

struct Worker {
    stop: Arc<OwnedFd>,
    alive: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Worker {
    fn stop(mut self) {
        let _ = rustix::io::write(&*self.stop, &1u64.to_ne_bytes());
        // Detach the worker thread; let it terminate asynchronously instead of blocking the UI thread with synchronous join().
        drop(self.handle.take());
    }
}

/// How a worker gets its wire (the real socket; tests give a pair).
pub type Connect = Box<dyn Fn(Ipv4Addr) -> std::io::Result<Box<dyn Wire>> + Send>;

/// One probe: `Pinger` of the original.
pub struct Pinger {
    window: i64,
    samples: Arc<Mutex<Samples>>,
    target: Option<String>,
    worker: Option<Worker>,
    connect: Connect,
}

impl Pinger {
    /// `Pinger(window)` on the real ICMP socket.
    pub fn new(window: i64) -> Pinger {
        Pinger::with_connect(window, Box::new(|ip| Ok(Box::new(IcmpWire::connect(ip)?) as Box<dyn Wire>)))
    }

    pub fn with_connect(window: i64, connect: Connect) -> Pinger {
        Pinger { window, samples: Arc::new(Mutex::new(Samples::new(window))), target: None, worker: None, connect }
    }

    pub fn target(&self) -> Option<&str> {
        self.target.as_deref()
    }

    fn stop(&mut self) {
        if let Some(w) = self.worker.take() {
            w.stop();
        }
    }

    fn start(&mut self, target: &str, interval: u32) {
        let Ok(ip) = target.parse::<Ipv4Addr>() else {
            log::error("ping-target", &[("target", target)]);
            return;
        };
        let wire = match (self.connect)(ip) {
            Ok(w) => w,
            Err(e) => {
                // the original's `ping` died here and was started again by the 5 s route look
                log::error("ping-socket", &[("target", target), ("error", &e.to_string())]);
                return;
            }
        };
        let stop = match eventfd(0, EventfdFlags::CLOEXEC) {
            Ok(fd) => Arc::new(fd),
            Err(e) => {
                log::error("ping-eventfd", &[("error", &e.to_string())]);
                return;
            }
        };
        // `ping -i <interval>`: a periodic timer of the kernel, first expiry one interval after the first send
        let period = rustix::time::Timespec { tv_sec: i64::from(interval) as _, tv_nsec: 0 };
        let tick = rustix::time::timerfd_create(rustix::time::TimerfdClockId::Monotonic, rustix::time::TimerfdFlags::CLOEXEC).and_then(|fd| {
            rustix::time::timerfd_settime(&fd, rustix::time::TimerfdTimerFlags::empty(), &rustix::time::Itimerspec { it_interval: period, it_value: period }).map(|_| fd)
        });
        let tick = match tick {
            Ok(fd) => fd,
            Err(e) => {
                log::error("ping-timerfd", &[("error", &e.to_string())]);
                return;
            }
        };
        let alive = Arc::new(AtomicBool::new(true));
        let (samples, stop2, alive2) = (self.samples.clone(), stop.clone(), alive.clone());
        let spawned = thread::Builder::new().name(format!("ping-{target}")).spawn(move || {
            run(BoxedWire(wire), &tick, &stop2, &samples, &alive2, &mono);
        });
        match spawned {
            Ok(handle) => self.worker = Some(Worker { stop, alive, handle: Some(handle) }),
            Err(e) => log::error("ping-thread", &[("error", &e.to_string())]),
        }
    }
}

struct BoxedWire(Box<dyn Wire>);

impl Wire for BoxedWire {
    fn send(&mut self, seq: u16) -> std::io::Result<()> {
        self.0.send(seq)
    }
    fn fd(&self) -> BorrowedFd<'_> {
        self.0.fd()
    }
    fn recv(&mut self) -> std::io::Result<Option<u16>> {
        self.0.recv()
    }
}

impl Probe for Pinger {
    fn retarget(&mut self, target: Option<&str>, interval: u32, force: bool) {
        if target == self.target.as_deref() && !force {
            return;
        }
        self.stop();
        self.target = target.map(str::to_string);
        self.samples = Arc::new(Mutex::new(Samples::new(self.window)));
        if let Some(t) = target {
            self.start(t, interval);
        }
    }

    fn alive(&self) -> bool {
        self.worker.as_ref().is_some_and(|w| w.alive.load(Ordering::SeqCst))
    }

    fn summary(&mut self, now: f64) -> Option<Summary> {
        self.samples.lock().ok()?.summary(now)
    }
}

impl Drop for Pinger {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixDatagram;
    use std::sync::atomic::AtomicU64;
    use std::time::Duration;

    use super::*;

    /// One interval of `ping -i` passes: what the timer does in the process.
    fn interval(tick: &OwnedFd) {
        rustix::io::write(tick, &1u64.to_ne_bytes()).expect("tick");
    }

    /// The stop of a worker a test drives inside `thread::scope`, on every way out of the test body: a failed check unwinds out of
    /// the body and the scope then joins the worker, which waits on its descriptors until `stop` is written (the hang of REGISTER
    /// P262). Dropping the guard is the test's only stop.
    struct StopOnDrop<'a>(&'a OwnedFd);

    impl Drop for StopOnDrop<'_> {
        fn drop(&mut self) {
            let _ = rustix::io::write(self.0, &1u64.to_ne_bytes());
        }
    }

    #[test]
    fn python_float_text() {
        let got: Vec<String> = [25.0, 3.5, 0.045, 1e-5, 1.5e-7, 1e16, 123456789.5, 0.0, -2.5].iter().map(|v| py_float(*v)).collect();
        assert_eq!(got, ["25.0", "3.5", "0.045", "1e-05", "1.5e-07", "1e+16", "123456789.5", "0.0", "-2.5"]);
    }

    // parity: D1-063..D1-070 (the numbers of Pinger.summary)
    // parity: D1-062, D1-063, D1-064
    #[test]
    fn retarget_to_the_same_target_does_nothing_unless_forced_and_none_stops() {
        let made = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let count = made.clone();
        let connect: Connect = Box::new(move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            let (near, _far) = UnixDatagram::pair()?;
            near.set_nonblocking(true)?;
            Ok(Box::new(PairWire { near }) as Box<dyn Wire>)
        });
        let mut p = Pinger::with_connect(10, connect);
        let started = |m: &Arc<std::sync::atomic::AtomicU32>| m.load(Ordering::SeqCst);
        p.retarget(Some("1.1.1.1"), 1, false);
        p.retarget(Some("1.1.1.1"), 1, false);
        assert_eq!((started(&made), p.target(), p.alive()), (1, Some("1.1.1.1"), true));
        p.retarget(Some("1.1.1.1"), 1, true);
        assert_eq!(started(&made), 2, "forced: restarted");
        p.retarget(Some("192.168.1.1"), 5, false);
        assert_eq!((started(&made), p.target()), (3, Some("192.168.1.1")));
        p.retarget(None, 1, true);
        assert_eq!((started(&made), p.target(), p.alive()), (3, None, false), "None starts nothing");
        p.retarget(None, 1, false);
        p.retarget(Some("not an address"), 1, false);
        assert!(!p.alive(), "an unparsable target starts nothing");
    }

    #[test]
    fn the_round_trip_time_has_the_precision_ping_prints() {
        let got: Vec<f64> = [123.456, 99.96, 12.34, 5.2047, 0.598118, 0.0004].iter().map(|v| printed_like_ping(*v)).collect();
        assert_eq!(got, [123.0, 100.0, 12.3, 5.2, 0.598, 0.0]);
        assert_eq!(printed_like_ping(5.2399), 5.24);
    }

    #[test]
    fn summary_statistics_and_window() {
        let mut s = Samples::new(10);
        assert!(s.summary(1000.0).is_none());
        for (t, r) in [(995.0, Some(10.0)), (996.0, Some(20.0)), (997.0, Some(30.0)), (998.0, None)] {
            s.push(t, r);
        }
        let got = s.summary(1001.5).expect("summary");
        assert_eq!((got.now, got.median, got.loss, got.lost, got.fresh, got.window), (None, Some(Num::Float(20.0)), 25, 1, false, 10), "3.5 s old: not fresh");
        s.push(999.5, Some(40.0));
        let got = s.summary(1000.0).expect("summary");
        assert_eq!((got.now, got.median, got.fresh), (Some(Num::Float(40.0)), Some(Num::Float(25.0)), true), "even count: mean of the two middle");
        assert!(s.summary(1100.0).is_none(), "everything pruned");
    }

    /// A wire whose far end is a datagram socket pair: `send` writes the sequence to the peer, `recv` reads sequences the test wrote.
    struct PairWire {
        near: UnixDatagram,
    }

    impl Wire for PairWire {
        fn send(&mut self, seq: u16) -> std::io::Result<()> {
            self.near.send(&seq.to_be_bytes()).map(|_| ())
        }
        fn fd(&self) -> BorrowedFd<'_> {
            self.near.as_fd()
        }
        fn recv(&mut self) -> std::io::Result<Option<u16>> {
            let mut b = [0u8; 2];
            match self.near.recv(&mut b) {
                Ok(_) => Ok(Some(u16::from_be_bytes(b))),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
                Err(e) => Err(e),
            }
        }
    }

    fn pair() -> (PairWire, UnixDatagram) {
        let (a, b) = UnixDatagram::pair().expect("pair");
        a.set_nonblocking(true).expect("nb");
        b.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
        (PairWire { near: a }, b)
    }

    #[test]
    fn failed_sends_record_the_previous_packet_as_lost_once() {
        struct FailingWire {
            near: UnixDatagram,
            attempts: usize,
            sent: std::sync::mpsc::Sender<usize>,
        }

        impl Wire for FailingWire {
            fn send(&mut self, _seq: u16) -> std::io::Result<()> {
                self.attempts += 1;
                let _ = self.sent.send(self.attempts);
                if self.attempts == 1 { Ok(()) } else { Err(std::io::Error::other("no route")) }
            }
            fn fd(&self) -> BorrowedFd<'_> {
                self.near.as_fd()
            }
            fn recv(&mut self) -> std::io::Result<Option<u16>> {
                Ok(None)
            }
        }

        let (near, _far) = UnixDatagram::pair().expect("pair");
        near.set_nonblocking(true).expect("nb");
        let (sent, attempts) = std::sync::mpsc::channel();
        let stop = eventfd(0, EventfdFlags::CLOEXEC).expect("eventfd");
        let tick = eventfd(0, EventfdFlags::CLOEXEC).expect("eventfd");
        let samples = Mutex::new(Samples::new(10));
        let alive = AtomicBool::new(true);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| run(FailingWire { near, attempts: 0, sent }, &tick, &stop, &samples, &alive, &mono));
            let stop_worker = StopOnDrop(&stop);
            for expected in 1..=4 {
                assert_eq!(attempts.recv_timeout(Duration::from_secs(5)).expect("send attempt"), expected);
                if expected < 4 {
                    interval(&tick);
                }
            }
            drop(stop_worker);
            worker.join().expect("worker ends");
        });
        let samples = samples.lock().expect("lock");
        assert_eq!(samples.items.iter().filter(|(_, r)| r.is_none()).count(), 1);
    }

    #[test]
    fn replies_are_samples_and_an_unanswered_packet_is_a_lost_sample_one_interval_late() {
        let (wire, far) = pair();
        let stop = eventfd(0, EventfdFlags::CLOEXEC).expect("eventfd");
        let tick = eventfd(0, EventfdFlags::CLOEXEC).expect("eventfd");
        let samples = Mutex::new(Samples::new(10));
        let alive = AtomicBool::new(true);
        // the test's clock: it moves only here, and only after the test has read an echo request, i.e. when the worker has read the
        // send time of that request and does not read the clock again before its next wake (a reply or a tick)
        let clock = AtomicU64::new(100f64.to_bits());
        let set = |t: f64| clock.store(t.to_bits(), Ordering::SeqCst);
        let summary = |now: f64| samples.lock().expect("lock").summary(now).expect("samples");
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| run(wire, &tick, &stop, &samples, &alive, &|| f64::from_bits(clock.load(Ordering::SeqCst))));
            let stop_worker = StopOnDrop(&stop);
            let mut b = [0u8; 2];
            far.recv(&mut b).expect("echo 1");
            assert_eq!(u16::from_be_bytes(b), 1, "sent at 100.0");
            set(100.25);
            far.send(&b).expect("reply 1");
            // the reply is queued before the tick: the worker takes it first
            interval(&tick);
            far.recv(&mut b).expect("echo 2");
            assert_eq!(u16::from_be_bytes(b), 2, "sent at 100.25");
            set(101.0);
            // no reply to 2: the next send records the loss first
            interval(&tick);
            far.recv(&mut b).expect("echo 3");
            assert_eq!(u16::from_be_bytes(b), 3);
            let s = summary(101.0);
            assert_eq!((s.now, s.median, s.lost, s.loss, s.fresh), (None, Some(Num::Float(250.0)), 1, 50, true), "{s:?}");
            // a late reply to 2 is still a sample, as `ping` printed it: 1.25 s after its send
            set(101.5);
            far.send(&2u16.to_be_bytes()).expect("late reply");
            interval(&tick);
            far.recv(&mut b).expect("echo 4");
            assert_eq!(u16::from_be_bytes(b), 4);
            let s = summary(101.5);
            assert_eq!((s.now, s.median, s.lost, s.loss), (None, Some(Num::Float(750.0)), 2, 50), "{s:?}");
            drop(stop_worker);
            worker.join().expect("worker ends");
        });
        assert!(!alive.load(Ordering::SeqCst), "the worker says it ended");
    }

    #[test]
    fn the_real_icmp_socket_answers_from_loopback_where_the_kernel_allows_it() {
        let Ok(wire) = IcmpWire::connect(Ipv4Addr::LOCALHOST) else {
            eprintln!("SKIP: unprivileged ICMP sockets are not allowed here");
            return;
        };
        let mut p = Pinger::with_connect(10, Box::new(|_| Ok(Box::new(IcmpWire::connect(Ipv4Addr::LOCALHOST)?) as Box<dyn Wire>)));
        drop(wire);
        p.retarget(Some("127.0.0.1"), 1, false);
        assert!(p.alive());
        let until = Instant::now() + Duration::from_secs(3);
        let mut got = None;
        while Instant::now() < until && got.is_none() {
            thread::sleep(Duration::from_millis(20));
            got = p.summary(mono()).filter(|s| s.now.is_some());
        }
        let s = got.expect("a reply from loopback");
        assert_eq!((s.lost, s.fresh), (0, true));
        p.retarget(None, 1, true);
        assert!(!p.alive());
        assert!(p.summary(mono()).is_none(), "retarget clears the samples");
    }

    #[test]
    fn retarget_does_not_block_synchronously_on_worker_thread() {
        struct BlockingWire {
            in_send: Arc<AtomicBool>,
            release: Arc<AtomicBool>,
            pair: UnixDatagram,
        }

        impl Wire for BlockingWire {
            fn send(&mut self, _seq: u16) -> std::io::Result<()> {
                self.in_send.store(true, Ordering::SeqCst);
                let start = Instant::now();
                while !self.release.load(Ordering::SeqCst) && start.elapsed() < Duration::from_millis(400) {
                    thread::sleep(Duration::from_millis(5));
                }
                Ok(())
            }
            fn fd(&self) -> BorrowedFd<'_> {
                self.pair.as_fd()
            }
            fn recv(&mut self) -> std::io::Result<Option<u16>> {
                Ok(None)
            }
        }

        let in_send = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let (in_send_c, release_c) = (in_send.clone(), release.clone());

        let connect: Connect = Box::new(move |_| {
            let (near, _far) = UnixDatagram::pair()?;
            near.set_nonblocking(true)?;
            Ok(Box::new(BlockingWire {
                in_send: in_send_c.clone(),
                release: release_c.clone(),
                pair: near,
            }) as Box<dyn Wire>)
        });

        let mut p = Pinger::with_connect(10, connect);
        p.retarget(Some("1.1.1.1"), 1, false);

        while !in_send.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(2));
        }

        let t0 = Instant::now();
        p.retarget(None, 1, true);
        let elapsed = t0.elapsed();

        release.store(true, Ordering::SeqCst);
        assert!(elapsed < Duration::from_millis(100), "retarget must not synchronously block on worker thread join, took {elapsed:?}");
    }
}
