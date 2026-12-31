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
//!   answer yet`. The worker does the same (a lost sample is recorded one interval late) and records the first echo reply to each
//!   of the last 64 requests with the round-trip time of its own send time (a late reply is still a sample, as `ping` printed it).
//! * The round-trip time is taken from the kernel's socket stamps (`SO_TIMESTAMPING`: the reply's receive stamp minus the request's
//!   send stamp), not from the thread's clock around `send` and after its wake: under CPU load the thread's times are late by its
//!   wait for the CPU (REGISTER P262, CRITIC-0400). `ping(8)` says it prints the "network round trip time" unless `-U` asks for
//!   the "full user-to-user latency" (its source is not in this tree); the panel's send stamp is the kernel's, so its number can be
//!   smaller than `ping`'s by the time from `ping`'s own clock read to the packet scheduler.
//! * The stamps are on `CLOCK_REALTIME`, which can be set (the panel's own date window, `date -s`, an NTP step): a timerfd with
//!   `CANCEL_ON_SET` in the worker's poll says so, and the requests in flight at a step are neither samples nor losses. A kernel
//!   that refuses the per-send id of the send stamps (`SCM_TS_OPT_ID`, Linux < 6.13) makes the socket drop the send stamps on the
//!   first refused `sendmsg` (logged once, `ping-stamps`); the send time is then the clock just before `send`.
//! * A send that fails is a named difference. iputils treats it as a hard local error and pretends the packet was sent
//!   (`ping_common.c`, «Hard local error. Pretend we sent packet»), and `-O` prints `no answer yet` for it at the next interval:
//!   the original recorded one loss per failed send. The worker records nothing for a failed send (no route, for one) and the next
//!   tick tries the same sequence number again; while sends fail with a route present, the last sample goes stale and the bar shows
//!   «Measuring…».
//! * Not copied: a request answered more than once (`DUP!`) is one sample, whichever request it is (not verified against the
//!   iputils source, which is not in this tree); a reply from another address than the target is dropped, where iputils counts it
//!   and prints it with «(DIFFERENT ADDRESS!)», so a gateway that answers from another address shows as loss.
//!
//! The reader of the samples is [`Pinger::summary`] (the statistics of `Pinger.summary`); the sender/receiver loop is generic over a
//! [`Wire`] so tests drive it with a socket pair instead of the network.

use std::collections::{HashMap, VecDeque};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use rustix::event::{EventfdFlags, PollFd, PollFlags, eventfd, poll};
use rustix::net::{self, AddressFamily, SendFlags, SocketFlags, SocketType, ipproto};

use crate::log;
use crate::settings::pyvalue::round_half_even;

/// Seconds on a clock that never goes back, one for the samples of the probes and the engine's `t0`. It counts the time asleep too
/// (`CLOCK_BOOTTIME`; `time.monotonic()` of the original did not): an answer from before a suspend is not fresh after it.
pub fn mono() -> f64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    t.tv_sec as f64 + t.tv_nsec as f64 / 1e9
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

/// A moment on the clock of a [`Wire`], in nanoseconds (for the ICMP socket: `CLOCK_REALTIME`, the clock of the kernel's socket
/// stamps). Integer nanoseconds: an `f64` of seconds since 1970 resolves only ~0.4 us, coarser than a loopback round trip.
pub type Nanos = i64;

/// What one read of a [`Wire`] heard.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Heard {
    /// Echo reply `seq`, received at `at` (the kernel's receive stamp; the wire's clock at the read when the kernel gave none).
    Reply { seq: u16, at: Nanos },
    /// The kernel saw echo request `seq` leave at `at` (a send stamp: entering the packet scheduler, or handed to the driver).
    Sent { seq: u16, at: Nanos },
}

/// One end of an echo exchange: the real ICMP socket, or a test double. Every time it reports is on its own clock ([`Wire::now`]),
/// so a round-trip time is the difference of two of its stamps.
pub trait Wire: Send {
    /// The wire's clock: what the worker records as the send time of a request the kernel sends no stamp for.
    fn now(&self) -> Nanos;
    /// Send echo request number `seq`.
    fn send(&mut self, seq: u16) -> std::io::Result<()>;
    /// The descriptor the worker waits on for replies and send stamps.
    fn fd(&self) -> BorrowedFd<'_>;
    /// One queued event: `Ok(Some(..))`, `Ok(None)` when nothing (more) is queued, or when the wire has read enough that is no event of
    /// this exchange (its descriptor stays readable then). The send stamps of the requests are given before the replies queued with
    /// them. Errors that mean "the network said no" (unreachable) are returned as `Err` with the kind of the OS error; the worker
    /// ignores them like `ping` lines it did not parse.
    fn recv(&mut self) -> std::io::Result<Option<Heard>>;
    /// A descriptor that becomes readable when the wire's clock is set discontinuously (`date -s`, the panel's own date window, an
    /// NTP step); `None` for a clock nobody can set (the test doubles on a monotonic or scripted clock).
    fn clock_steps(&self) -> Option<BorrowedFd<'_>> {
        None
    }
    /// Whether the wire's clock was set since the last call (it reads the event and re-arms the descriptor). A request sent before
    /// the step and a stamp taken after it are on two different timelines: their difference is not a round-trip time.
    fn clock_stepped(&mut self) -> std::io::Result<bool> {
        Ok(false)
    }
}

/// `SCM_TS_OPT_ID` (`include/uapi/asm-generic/socket.h`, Linux 6.13): the id the kernel puts on the send stamps of one `sendmsg`.
/// libc 0.2.191 names it only for sparc.
const SCM_TS_OPT_ID: libc::c_int = 81;

/// The stamps the ICMP socket asks the kernel for (`Documentation/networking/timestamping.rst`): software receive stamps, software
/// send stamps when the request enters the packet scheduler (`TX_SCHED`) and when the driver takes it (`TX_SOFTWARE`), each send
/// stamp alone (`OPT_TSONLY`) with the id given per `sendmsg` (`OPT_ID` + `SCM_TS_OPT_ID` = the sequence number).
/// FACT (26.11, kernel 7.3.4, this machine): on `lo` both send stamps arrive, on `wlo1` (iwlwifi) only the scheduler one.
const STAMPS: libc::c_uint = libc::SOF_TIMESTAMPING_RX_SOFTWARE
    | libc::SOF_TIMESTAMPING_TX_SOFTWARE
    | libc::SOF_TIMESTAMPING_TX_SCHED
    | libc::SOF_TIMESTAMPING_SOFTWARE
    | libc::SOF_TIMESTAMPING_OPT_ID
    | libc::SOF_TIMESTAMPING_OPT_TSONLY;

/// The receive stamps alone: what the socket keeps when it cannot have send stamps with the sequence number as id. Send stamps
/// without the per-send id would carry the socket's own counter and be matched to the wrong requests.
const RX_STAMPS: libc::c_uint = libc::SOF_TIMESTAMPING_RX_SOFTWARE | libc::SOF_TIMESTAMPING_SOFTWARE;

/// The deadline of the clock-step descriptor, 2100-01-01 on `CLOCK_REALTIME`: it is armed only to be cancelled by a clock step.
const STEP_FD_DEADLINE: i64 = 4_102_444_800;

/// `setsockopt(SO_TIMESTAMPING, stamps)`.
fn set_stamps(fd: BorrowedFd<'_>, stamps: libc::c_uint) -> std::io::Result<()> {
    // SAFETY: a valid descriptor, a c_uint value and its size, as setsockopt(2) takes them
    let set = unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_TIMESTAMPING,
            (&raw const stamps).cast(),
            std::mem::size_of::<libc::c_uint>() as libc::socklen_t,
        )
    };
    if set == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// Leave the socket with the receive stamps only (or none, where the kernel refuses even those); the word says which.
fn keep_receive_stamps(fd: BorrowedFd<'_>) -> &'static str {
    if set_stamps(fd, RX_STAMPS).is_ok() {
        "receive"
    } else if set_stamps(fd, 0).is_ok() {
        "none"
    } else {
        "unchanged"
    }
}

/// A successful plain send identifies the id message as the cause of EINVAL.
fn plain_send_after_invalid_id(sent: std::io::Result<usize>) -> (bool, std::io::Result<()>) {
    match sent {
        Ok(_) => (true, Ok(())),
        Err(e) => (false, Err(e)),
    }
}

/// Arm the clock-step descriptor: an absolute `CLOCK_REALTIME` deadline with `CANCEL_ON_SET`, so the kernel makes it readable
/// (`read` fails with `ECANCELED`) when the clock is set (the same flags as the panel's wall-second clock, `render/frameloop.rs`).
fn arm_steps(fd: BorrowedFd<'_>) -> rustix::io::Result<()> {
    use rustix::time::{Itimerspec, Timespec, TimerfdTimerFlags, timerfd_settime};
    let zero = Timespec { tv_sec: 0, tv_nsec: 0 };
    let value = Timespec { tv_sec: STEP_FD_DEADLINE as _, tv_nsec: 0 };
    timerfd_settime(fd, TimerfdTimerFlags::ABSTIME | TimerfdTimerFlags::CANCEL_ON_SET, &Itimerspec { it_interval: zero, it_value: value })?;
    Ok(())
}

/// The unprivileged ICMP echo socket (`SOCK_DGRAM`, `IPPROTO_ICMP`): the kernel fills the identifier and the checksum, and stamps
/// the requests and the replies (`stamped`; where the kernel refuses the stamps, the wire's clock stands in for them).
pub struct IcmpWire {
    fd: OwnedFd,
    to: SocketAddrV4,
    /// The kernel stamps the requests with their sequence number as id: `SO_TIMESTAMPING` was taken and `sendmsg` has not refused
    /// the id message. Cleared for good on the first refusal; the send time is then the wire's clock just before `send`.
    stamped: bool,
    /// The `cmsg_type` of the id message: `SCM_TS_OPT_ID`. Tests put a type no kernel knows, which the kernel refuses exactly as a
    /// kernel older than 6.13 refuses `SCM_TS_OPT_ID` (`__sock_cmsg_send`: unknown `SOL_SOCKET` type, `EINVAL`).
    opt_id: libc::c_int,
    /// The clock-step descriptor ([`arm_steps`]): the clock of the stamps is `CLOCK_REALTIME`, which can be set.
    steps: OwnedFd,
}

/// What one `recvmsg` of the ICMP socket read.
struct Datagram {
    /// The length of the message (0 for a send stamp: `OPT_TSONLY`).
    len: usize,
    /// The kernel's stamp of it.
    stamp: Option<Nanos>,
    /// The id of a send stamp (`MSG_ERRQUEUE`).
    id: Option<u32>,
    /// The host that sent it (of a reply; the error queue's address is not one).
    from: Option<Ipv4Addr>,
}

/// The next queued echo reply of `target`: its number and its stamp. FACT (31.12, kernel 7.3.8, on loopback): the kernel gives a ping
/// socket every echo reply that carries the socket's id, whatever host sent it; one of another host is read and dropped like a datagram
/// that is not an echo reply. After [`WINDOW`] of those it is `None` with more queued: they must not hold the worker here.
fn next_reply(target: Ipv4Addr, mut read: impl FnMut(&mut [u8]) -> std::io::Result<Option<Datagram>>) -> std::io::Result<Option<(u16, Option<Nanos>)>> {
    let mut buf = [0u8; 256];
    for _ in 0..WINDOW {
        let Some(Datagram { len, stamp, from, .. }) = read(&mut buf)? else { break };
        // a datagram socket gives the ICMP message without the IP header: type 0 = echo reply, sequence at bytes 6..8
        if len >= 8 && buf[0] == 0 && from == Some(target) {
            return Ok(Some((u16::from_be_bytes([buf[6], buf[7]]), stamp)));
        }
    }
    Ok(None)
}

/// The kernel's stamp and send-stamp id in the control data of one `recvmsg`. A control message is read only when its length
/// holds the structure and lies inside the control data the kernel wrote; truncated control data (`MSG_CTRUNC`: the kernel had
/// more than the buffer holds, and may have left a message whose stated length runs past it) gives neither.
///
/// SAFETY: `msg.msg_control` points at `msg.msg_controllen` readable bytes, aligned for `cmsghdr`.
unsafe fn control_stamps(msg: &libc::msghdr) -> (Option<Nanos>, Option<u32>) {
    let (mut stamp, mut id) = (None, None);
    if msg.msg_flags & libc::MSG_CTRUNC != 0 {
        return (stamp, id);
    }
    let end = msg.msg_control as usize + msg.msg_controllen;
    // a message `c` whose data holds a `T` and ends inside the control data
    let holds = |c: *const libc::cmsghdr, size: usize| {
        // SAFETY: CMSG_FIRSTHDR / CMSG_NXTHDR give a header that lies inside the control data; CMSG_LEN is arithmetic
        let (len, need) = unsafe { ((*c).cmsg_len, libc::CMSG_LEN(size as libc::c_uint) as usize) };
        len >= need && (c as usize).checked_add(len).is_some_and(|e| e <= end)
    };
    // SAFETY: the CMSG_* walk of the control data the kernel wrote (msg_controllen is its length); every read is bounded by `holds`
    unsafe {
        let mut c = libc::CMSG_FIRSTHDR(msg);
        while !c.is_null() {
            let data = libc::CMSG_DATA(c);
            match ((*c).cmsg_level, (*c).cmsg_type) {
                // struct scm_timestamping { struct timespec ts[3]; }: software stamps are in ts[0]
                (libc::SOL_SOCKET, libc::SCM_TIMESTAMPING) if holds(c, std::mem::size_of::<[libc::timespec; 3]>()) => {
                    let ts = std::ptr::read_unaligned(data.cast::<libc::timespec>());
                    if ts.tv_sec != 0 || ts.tv_nsec != 0 {
                        stamp = Some(ts.tv_sec * 1_000_000_000 + ts.tv_nsec);
                    }
                }
                (libc::SOL_IP, libc::IP_RECVERR) if holds(c, std::mem::size_of::<libc::sock_extended_err>()) => {
                    let ee = std::ptr::read_unaligned(data.cast::<libc::sock_extended_err>());
                    if ee.ee_origin == libc::SO_EE_ORIGIN_TIMESTAMPING {
                        id = Some(ee.ee_data);
                    }
                }
                _ => {}
            }
            c = libc::CMSG_NXTHDR(msg, c);
        }
    }
    (stamp, id)
}

impl IcmpWire {
    pub fn connect(target: Ipv4Addr) -> std::io::Result<IcmpWire> {
        IcmpWire::open(target, STAMPS)
    }

    /// The socket asking the kernel for `stamps` (tests ask for flags the kernel refuses).
    fn open(target: Ipv4Addr, stamps: libc::c_uint) -> std::io::Result<IcmpWire> {
        let fd = net::socket_with(AddressFamily::INET, SocketType::DGRAM, SocketFlags::NONBLOCK | SocketFlags::CLOEXEC, Some(ipproto::ICMP))?;
        let steps = rustix::time::timerfd_create(rustix::time::TimerfdClockId::Realtime, rustix::time::TimerfdFlags::CLOEXEC | rustix::time::TimerfdFlags::NONBLOCK)?;
        arm_steps(steps.as_fd())?;
        let stamped = match set_stamps(fd.as_fd(), stamps) {
            Ok(()) => true,
            Err(e) => {
                let kept = keep_receive_stamps(fd.as_fd());
                log::error("ping-stamps", &[("error", &e.to_string()), ("send-stamps", "off"), ("kept", kept)]);
                false
            }
        };
        Ok(IcmpWire { fd, to: SocketAddrV4::new(target, 0), stamped, opt_id: SCM_TS_OPT_ID, steps })
    }

    /// One `recvmsg` with control data in `control`; `Ok(None)` when nothing is queued.
    fn read(&self, buf: &mut [u8], control: &mut [u64], flags: libc::c_int) -> std::io::Result<Option<Datagram>> {
        let mut iov = libc::iovec { iov_base: buf.as_mut_ptr().cast(), iov_len: buf.len() };
        loop {
            // SAFETY: an all-zero sockaddr_in is valid (family 0: no address)
            let mut from: libc::sockaddr_in = unsafe { std::mem::zeroed() };
            // SAFETY: an all-zero msghdr is valid; the pointers set below outlive the call
            let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
            msg.msg_name = (&raw mut from).cast();
            msg.msg_namelen = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
            msg.msg_iov = &raw mut iov;
            msg.msg_iovlen = 1;
            msg.msg_control = control.as_mut_ptr().cast();
            msg.msg_controllen = std::mem::size_of_val(control);
            // SAFETY: msg points at live buffers of the sizes it states
            let got = unsafe { libc::recvmsg(self.fd.as_raw_fd(), &raw mut msg, flags | libc::MSG_DONTWAIT) };
            if got < 0 {
                let e = std::io::Error::last_os_error();
                match e.raw_os_error() {
                    Some(libc::EAGAIN) => return Ok(None),
                    Some(libc::EINTR) => continue,
                    _ => return Err(e),
                }
            }
            // SAFETY: msg_control is `control` (u64-aligned), msg_controllen the length the kernel wrote into it
            let (stamp, id) = unsafe { control_stamps(&msg) };
            let from = (from.sin_family == libc::AF_INET as libc::sa_family_t).then(|| Ipv4Addr::from(u32::from_be(from.sin_addr.s_addr)));
            return Ok(Some(Datagram { len: got as usize, stamp, id, from }));
        }
    }

    /// `sendmsg` of `packet` with the id message (`opt_id` = `seq`) that makes the kernel's send stamps carry the sequence number.
    fn send_with_id(&self, packet: &mut [u8], seq: u16) -> std::io::Result<()> {
        let mut control = [0u64; 4];
        let mut iov = libc::iovec { iov_base: packet.as_mut_ptr().cast(), iov_len: packet.len() };
        let mut to = libc::sockaddr_in {
            sin_family: libc::AF_INET as libc::sa_family_t,
            sin_port: 0,
            sin_addr: libc::in_addr { s_addr: u32::from(*self.to.ip()).to_be() },
            sin_zero: [0; 8],
        };
        // SAFETY: an all-zero msghdr is valid; the pointers set below outlive the call, the control buffer holds one u32 message
        let sent = unsafe {
            let mut msg: libc::msghdr = std::mem::zeroed();
            msg.msg_name = (&raw mut to).cast();
            msg.msg_namelen = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
            msg.msg_iov = &raw mut iov;
            msg.msg_iovlen = 1;
            msg.msg_control = control.as_mut_ptr().cast();
            msg.msg_controllen = libc::CMSG_SPACE(std::mem::size_of::<u32>() as libc::c_uint) as usize;
            let c = libc::CMSG_FIRSTHDR(&raw const msg);
            (*c).cmsg_level = libc::SOL_SOCKET;
            (*c).cmsg_type = self.opt_id;
            (*c).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<u32>() as libc::c_uint) as usize;
            std::ptr::write_unaligned(libc::CMSG_DATA(c).cast::<u32>(), u32::from(seq));
            libc::sendmsg(self.fd.as_raw_fd(), &raw const msg, 0)
        };
        if sent < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
    }
}

impl Wire for IcmpWire {
    fn now(&self) -> Nanos {
        let t = rustix::time::clock_gettime(rustix::time::ClockId::Realtime);
        t.tv_sec * 1_000_000_000 + t.tv_nsec
    }

    fn send(&mut self, seq: u16) -> std::io::Result<()> {
        // type 8 (echo request), code 0, checksum (kernel), identifier (kernel), sequence, 48 bytes of pattern
        // 56 bytes with the header, 8 less than `ping` sends by default (`-s`: 56 bytes of data, 64 with the header)
        let mut packet = [0u8; 8 + 48];
        packet[0] = 8;
        packet[6..8].copy_from_slice(&seq.to_be_bytes());
        for (i, b) in packet[8..].iter_mut().enumerate() {
            *b = 0x10 + i as u8;
        }
        if self.stamped {
            match self.send_with_id(&mut packet, seq) {
                Ok(()) => return Ok(()),
                // Retry without the id message: only a successful plain send shows that the message caused EINVAL.
                Err(e) if e.raw_os_error() == Some(libc::EINVAL) => {
                    let (disable_stamps, sent) = plain_send_after_invalid_id(
                        net::sendto(&self.fd, &packet, SendFlags::empty(), &self.to).map_err(Into::into),
                    );
                    if disable_stamps {
                        self.stamped = false;
                        let kept = keep_receive_stamps(self.fd.as_fd());
                        log::error("ping-stamps", &[("error", &e.to_string()), ("send-stamps", "off"), ("kept", kept)]);
                    }
                    return sent;
                }
                Err(e) => return Err(e),
            }
        }
        net::sendto(&self.fd, &packet, SendFlags::empty(), &self.to)?;
        Ok(())
    }

    fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    fn recv(&mut self) -> std::io::Result<Option<Heard>> {
        let mut buf = [0u8; 256];
        // room for a `scm_timestamping` and a `sock_extended_err` with its offender address; u64 for the alignment of cmsghdr
        let mut control = [0u64; 32];
        // the error queue first: the send stamps of a request are queued before its reply can be. Without the per-send id
        // (`stamped` off) a send stamp's id is not a sequence number: it is drained, not given.
        while let Some(Datagram { stamp, id, .. }) = self.read(&mut buf, &mut control, libc::MSG_ERRQUEUE)? {
            if let (true, Some(at), Some(id)) = (self.stamped, stamp, id) {
                return Ok(Some(Heard::Sent { seq: id as u16, at }));
            }
        }
        let reply = next_reply(*self.to.ip(), |buf| self.read(buf, &mut control, 0))?;
        Ok(reply.map(|(seq, stamp)| Heard::Reply { seq, at: stamp.unwrap_or_else(|| self.now()) }))
    }

    fn clock_steps(&self) -> Option<BorrowedFd<'_>> {
        Some(self.steps.as_fd())
    }

    fn clock_stepped(&mut self) -> std::io::Result<bool> {
        let mut count = [0u8; 8];
        loop {
            return match rustix::io::read(&self.steps, &mut count[..]) {
                // the clock was set: the kernel cancelled the deadline; armed again for the next step
                Err(rustix::io::Errno::CANCELED) => {
                    arm_steps(self.steps.as_fd())?;
                    Ok(true)
                }
                // nothing happened, or the far deadline itself passed (the clock was set past it: that step was ECANCELED first)
                Ok(_) | Err(rustix::io::Errno::AGAIN) => Ok(false),
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => Err(e.into()),
            };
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

/// How many requests back a reply is still a sample, how many events of the wire one wake reads at most, and how many datagrams that
/// are no event of the exchange the ICMP wire drops at one read.
const WINDOW: u16 = 64;

/// The sender/receiver loop of one target until `stop` becomes readable. `tick` becomes readable once per interval of `ping -i` (a
/// periodic `timerfd` in the process, an `eventfd` the test writes): the loop keeps no clock of its own.
///
/// At the start and on every tick: if the packet sent last is unanswered, record `(now, None)` (`-O`), then send the next (one send
/// per wake, whatever number of intervals passed, as the old deadline loop did). The first reply to a request records `(now, rtt)`; a
/// reply and a tick ready at the same wake: the reply is taken first. One wake reads at most [`WINDOW`] events: `poll` is
/// level-triggered, so what is left wakes the loop again at once, together with `stop` and the tick, and replies that come faster than
/// they are read hold up neither. So the reply is sure to be taken first only while no more than [`WINDOW`] events are queued: beyond
/// that the last request's reply can be unread when the tick is accounted (a loss is recorded, and a sample when the reply is read).
/// `mono_now` is the clock of the samples (`now`); the round-trip time is the difference of the wire's
/// stamps: the kernel's receive stamp minus the kernel's last send stamp of the request (the wire's clock just before the send where
/// the kernel gave none), so neither depends on when this thread got the CPU. `alive` is cleared when the loop ends for any reason.
///
/// A step of the wire's clock ([`Wire::clock_steps`]) discards the send times of the requests in flight: their replies are neither
/// samples nor losses (a send time on the old timeline minus a receive stamp on the new one would be a sample like -3600000 ms).
/// It is looked for when its descriptor wakes the loop and again before every reply becomes a sample: a step between the wake and
/// the read of the reply is seen there.
fn run<W: Wire>(wire: W, tick: &OwnedFd, stop: &OwnedFd, samples: &Mutex<Samples>, alive: &AtomicBool, mono_now: &dyn Fn() -> f64) {
    run_after(0, wire, tick, stop, samples, alive, mono_now);
}

/// [`run`] whose first request has the number after `seq` (tests start it near the end of the numbers).
fn run_after<W: Wire>(mut seq: u16, mut wire: W, tick: &OwnedFd, stop: &OwnedFd, samples: &Mutex<Samples>, alive: &AtomicBool, mono_now: &dyn Fn() -> f64) {
    // the send times of the requests not answered yet, of the last `WINDOW` at most: the reply that becomes a sample takes the entry
    // away, a recorded loss leaves it (the late reply is still a sample)
    let mut sent: HashMap<u16, Nanos> = HashMap::new();
    // the request the next tick has to account for: `None` when nothing was sent yet, the last send failed, or its loss is recorded
    let mut unaccounted: Option<u16> = None;
    let mut send_error: Option<String> = None;
    let mut due = true;
    'outer: loop {
        if due {
            due = false;
            if unaccounted.take().is_some_and(|last| sent.contains_key(&last))
                && let Ok(mut s) = samples.lock()
            {
                s.push(mono_now(), None);
            }
            let try_seq = seq.wrapping_add(1);
            // the send time until the kernel's send stamp replaces it: the moment before the packet leaves (read after `send`, it would
            // be late by however long this thread waited for the CPU between the two calls, the round-trip time short by as much)
            let sent_at = wire.now();
            match wire.send(try_seq) {
                Ok(()) => {
                    if send_error.take().is_some() {
                        log::info("ping-send", &[("state", "recovered")]);
                    }
                    seq = try_seq;
                    unaccounted = Some(seq);
                    sent.insert(seq, sent_at);
                    sent.retain(|k, _| seq.wrapping_sub(*k) < WINDOW);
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
        let (stopped, readable, ticked, stepped) = {
            let (wire_fd, steps_fd) = (wire.fd(), wire.clock_steps());
            let mut fds = vec![PollFd::new(&wire_fd, PollFlags::IN), PollFd::new(stop, PollFlags::IN), PollFd::new(tick, PollFlags::IN)];
            if let Some(steps) = &steps_fd {
                fds.push(PollFd::new(steps, PollFlags::IN));
            }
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
                fds.get(3).is_some_and(|f| f.revents().intersects(PollFlags::IN | PollFlags::ERR)),
            )
        };
        if stopped {
            break;
        }
        if stepped && discard_on_step(&mut wire, &mut sent, &mut unaccounted).is_err() {
            break;
        }
        if readable {
            for _ in 0..WINDOW {
                match wire.recv() {
                    // the stamps of one request (scheduler, then driver) are each later than the one before: the last is the
                    // closest to the wire, whatever order they are read in
                    Ok(Some(Heard::Sent { seq: got, at })) => {
                        if let Some(t) = sent.get_mut(&got) {
                            *t = (*t).max(at);
                        }
                    }
                    Ok(Some(Heard::Reply { seq: got, at: received })) => {
                        match discard_on_step(&mut wire, &mut sent, &mut unaccounted) {
                            Ok(false) => {}
                            Ok(true) => continue,
                            Err(()) => break 'outer,
                        }
                        // no entry: answered already (a duplicate is not a new sample), too old, or never sent
                        let Some(at) = sent.remove(&got) else { continue };
                        if let Ok(mut s) = samples.lock() {
                            s.push(mono_now(), Some(printed_like_ping((received - at) as f64 / 1e6)));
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

/// When the wire's clock was set: forget the send times of the requests in flight (on the old timeline) and the request the next tick
/// has to account for, so it is not recorded as lost either. `Ok(true)` when the clock was set; `Err` (logged) when the step descriptor fails.
fn discard_on_step<W: Wire>(wire: &mut W, sent: &mut HashMap<u16, Nanos>, unaccounted: &mut Option<u16>) -> Result<bool, ()> {
    match wire.clock_stepped() {
        Ok(false) => Ok(false),
        Ok(true) => {
            log::info("ping-clock", &[("state", "set"), ("dropped", &sent.len().to_string())]);
            sent.clear();
            *unaccounted = None;
            Ok(true)
        }
        Err(e) => {
            log::error("ping-clock", &[("error", &e.to_string())]);
            Err(())
        }
    }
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
    fn now(&self) -> Nanos {
        self.0.now()
    }
    fn send(&mut self, seq: u16) -> std::io::Result<()> {
        self.0.send(seq)
    }
    fn fd(&self) -> BorrowedFd<'_> {
        self.0.fd()
    }
    fn recv(&mut self) -> std::io::Result<Option<Heard>> {
        self.0.recv()
    }
    fn clock_steps(&self) -> Option<BorrowedFd<'_>> {
        self.0.clock_steps()
    }
    fn clock_stepped(&mut self) -> std::io::Result<bool> {
        self.0.clock_stepped()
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
    use std::sync::atomic::AtomicI64;
    use std::time::{Duration, Instant};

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

    /// The clock goes on while the machine sleeps (on one that has slept `CLOCK_MONOTONIC` is behind it by that time).
    #[test]
    fn the_clock_counts_the_time_asleep() {
        let boot = || {
            let t = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
            t.tv_sec as f64 + t.tv_nsec as f64 / 1e9
        };
        let (before, now, after) = (boot(), mono(), boot());
        assert!(before <= now && now <= after, "{before} {now} {after}");
        let mut samples = Samples::new(10);
        samples.push(now, Some(20.0));
        assert!(samples.summary(now + 1.0).is_some_and(|s| s.fresh));
        assert!(samples.summary(now + 3600.0).is_none(), "an answer from before an hour asleep says nothing");
    }

    #[test]
    fn python_float_text() {
        let got: Vec<String> = [25.0, 3.5, 0.045, 1e-5, 1.5e-7, 1e16, 123456789.5, 0.0, -2.5].iter().map(|v| py_float(*v)).collect();
        assert_eq!(got, ["25.0", "3.5", "0.045", "1e-05", "1.5e-07", "1e+16", "123456789.5", "0.0", "-2.5"]);
    }

    #[test]
    fn plain_send_decides_whether_invalid_id_disables_stamps() {
        let (disable, sent) = plain_send_after_invalid_id(Ok(56));
        assert!(disable);
        assert!(sent.is_ok());

        let (disable, sent) = plain_send_after_invalid_id(Err(std::io::Error::from_raw_os_error(libc::EINVAL)));
        assert!(!disable);
        assert_eq!(sent.unwrap_err().raw_os_error(), Some(libc::EINVAL));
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
            Ok(Box::new(PairWire { near, clock: Arc::new(AtomicI64::new(0)), steps: steps_fd() }) as Box<dyn Wire>)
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

    /// A wire whose far end is a datagram socket pair: `send` writes the sequence to the peer, `recv` reads what the test wrote as
    /// the kernel would give it ([`heard`]); `clock` is the wire's clock, which only the test moves.
    struct PairWire {
        near: UnixDatagram,
        clock: Arc<AtomicI64>,
        /// The clock steps: an eventfd the test writes when it sets `clock` discontinuously.
        steps: Arc<OwnedFd>,
    }

    fn steps_fd() -> Arc<OwnedFd> {
        Arc::new(eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK).expect("eventfd"))
    }

    /// What the far end of a [`PairWire`] writes: a reply (kind 0) or a send stamp (kind 1) of `seq` at `at`.
    fn heard(kind: u8, seq: u16, at: Nanos) -> [u8; 11] {
        let mut b = [0u8; 11];
        b[0] = kind;
        b[1..3].copy_from_slice(&seq.to_be_bytes());
        b[3..].copy_from_slice(&at.to_be_bytes());
        b
    }

    impl Wire for PairWire {
        fn now(&self) -> Nanos {
            self.clock.load(Ordering::SeqCst)
        }
        fn send(&mut self, seq: u16) -> std::io::Result<()> {
            self.near.send(&seq.to_be_bytes()).map(|_| ())
        }
        fn fd(&self) -> BorrowedFd<'_> {
            self.near.as_fd()
        }
        fn recv(&mut self) -> std::io::Result<Option<Heard>> {
            let mut b = [0u8; 11];
            match self.near.recv(&mut b) {
                Ok(_) => {
                    let (seq, at) = (u16::from_be_bytes([b[1], b[2]]), Nanos::from_be_bytes(b[3..].try_into().expect("8 bytes")));
                    Ok(Some(if b[0] == 0 { Heard::Reply { seq, at } } else { Heard::Sent { seq, at } }))
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
                Err(e) => Err(e),
            }
        }
        fn clock_steps(&self) -> Option<BorrowedFd<'_>> {
            Some(self.steps.as_fd())
        }
        fn clock_stepped(&mut self) -> std::io::Result<bool> {
            let mut count = [0u8; 8];
            match rustix::io::read(&*self.steps, &mut count[..]) {
                Ok(_) => Ok(true),
                Err(rustix::io::Errno::AGAIN) => Ok(false),
                Err(e) => Err(e.into()),
            }
        }
    }

    fn pair() -> (PairWire, UnixDatagram, Arc<AtomicI64>, Arc<OwnedFd>) {
        let (a, b) = UnixDatagram::pair().expect("pair");
        a.set_nonblocking(true).expect("nb");
        b.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
        let (clock, steps) = (Arc::new(AtomicI64::new(0)), steps_fd());
        (PairWire { near: a, clock: clock.clone(), steps: steps.clone() }, b, clock, steps)
    }

    #[test]
    fn failed_sends_record_the_previous_packet_as_lost_once() {
        struct FailingWire {
            near: UnixDatagram,
            attempts: usize,
            sent: std::sync::mpsc::Sender<usize>,
        }

        impl Wire for FailingWire {
            fn now(&self) -> Nanos {
                0
            }
            fn send(&mut self, _seq: u16) -> std::io::Result<()> {
                self.attempts += 1;
                let _ = self.sent.send(self.attempts);
                if self.attempts == 1 { Ok(()) } else { Err(std::io::Error::other("no route")) }
            }
            fn fd(&self) -> BorrowedFd<'_> {
                self.near.as_fd()
            }
            fn recv(&mut self) -> std::io::Result<Option<Heard>> {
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
    fn replies_are_samples_timed_by_the_wire_stamps_and_an_unanswered_packet_is_a_lost_sample_one_interval_late() {
        let (wire, far, clock, _steps) = pair();
        let stop = eventfd(0, EventfdFlags::CLOEXEC).expect("eventfd");
        let tick = eventfd(0, EventfdFlags::CLOEXEC).expect("eventfd");
        let samples = Mutex::new(Samples::new(10));
        let alive = AtomicBool::new(true);
        let s = |sec: f64| (sec * 1e9).round() as Nanos;
        let reply = |seq: u16, at: f64| far.send(&heard(0, seq, s(at))).map(|_| ()).expect("reply");
        let stamp = |seq: u16, at: f64| far.send(&heard(1, seq, s(at))).map(|_| ()).expect("send stamp");
        // the wire's clock is what the worker reads just before a send; the test moves it only before a tick, i.e. while the worker
        // waits. The samples' clock stands still: the round-trip times must not come from it.
        clock.store(s(100.0), Ordering::SeqCst);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| run(wire, &tick, &stop, &samples, &alive, &|| 100.0));
            let stop_worker = StopOnDrop(&stop);
            let mut b = [0u8; 2];
            far.recv(&mut b).expect("echo 1");
            assert_eq!(u16::from_be_bytes(b), 1, "clock read at 100.0");
            // the kernel stamps the send 10 ms after the thread's read and the reply 250 ms after that
            stamp(1, 100.010);
            reply(1, 100.260);
            clock.store(s(200.0), Ordering::SeqCst);
            interval(&tick);
            far.recv(&mut b).expect("echo 2");
            assert_eq!(u16::from_be_bytes(b), 2, "clock read at 200.0, no send stamp follows");
            clock.store(s(300.0), Ordering::SeqCst);
            // no reply to 2: the next send records the loss first
            interval(&tick);
            far.recv(&mut b).expect("echo 3");
            assert_eq!(u16::from_be_bytes(b), 3, "clock read at 300.0");
            // two send stamps (the packet scheduler, then the driver, read in the other order): the later one counts
            stamp(3, 300.002);
            stamp(3, 300.001);
            reply(3, 300.102);
            // a late reply to 2 is still a sample, as `ping` printed it: timed from the clock read before its send
            reply(2, 201.25);
            // a duplicate is not a sample, a stamp of a request never sent changes nothing
            reply(3, 300.5);
            stamp(9, 300.0);
            interval(&tick);
            far.recv(&mut b).expect("echo 4");
            assert_eq!(u16::from_be_bytes(b), 4);
            let got: Vec<Option<f64>> = samples.lock().expect("lock").items.iter().map(|(_, r)| *r).collect();
            assert_eq!(got, [Some(250.0), None, Some(100.0), Some(1250.0)]);
            let s = samples.lock().expect("lock").summary(100.0).expect("samples");
            assert_eq!((s.now, s.median, s.lost, s.loss, s.fresh), (Some(Num::Float(1250.0)), Some(Num::Float(250.0)), 1, 25, true), "{s:?}");
            drop(stop_worker);
            worker.join().expect("worker ends");
        });
        assert!(!alive.load(Ordering::SeqCst), "the worker says it ended");
    }

    #[test]
    fn a_second_reply_to_an_older_request_is_not_a_sample() {
        let (wire, far, clock, _steps) = pair();
        let stop = eventfd(0, EventfdFlags::CLOEXEC).expect("eventfd");
        let tick = eventfd(0, EventfdFlags::CLOEXEC).expect("eventfd");
        let samples = Mutex::new(Samples::new(10));
        let alive = AtomicBool::new(true);
        let s = |sec: f64| (sec * 1e9).round() as Nanos;
        let reply = |seq: u16, at: f64| far.send(&heard(0, seq, s(at))).map(|_| ()).expect("reply");
        clock.store(s(100.0), Ordering::SeqCst);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| run(wire, &tick, &stop, &samples, &alive, &|| 100.0));
            let stop_worker = StopOnDrop(&stop);
            let mut b = [0u8; 2];
            far.recv(&mut b).expect("echo 1");
            reply(1, 100.250);
            clock.store(s(200.0), Ordering::SeqCst);
            interval(&tick);
            far.recv(&mut b).expect("echo 2");
            assert_eq!(u16::from_be_bytes(b), 2);
            // the network repeats the reply to 1 after request 2 has left
            reply(1, 100.500);
            reply(1, 100.750);
            reply(2, 200.050);
            interval(&tick);
            far.recv(&mut b).expect("echo 3");
            let got: Vec<Option<f64>> = samples.lock().expect("lock").items.iter().map(|(_, r)| *r).collect();
            assert_eq!(got, [Some(250.0), Some(50.0)], "one sample per request");
            drop(stop_worker);
            worker.join().expect("worker ends");
        });
    }

    #[test]
    fn a_late_reply_is_a_sample_also_when_the_send_after_its_request_failed() {
        /// A [`PairWire`] whose second send finds no route; every attempt is told before its result.
        struct NoRouteOnce {
            pair: PairWire,
            attempts: usize,
            attempted: std::sync::mpsc::Sender<usize>,
        }

        impl Wire for NoRouteOnce {
            fn now(&self) -> Nanos {
                self.pair.now()
            }
            fn send(&mut self, _seq: u16) -> std::io::Result<()> {
                self.attempts += 1;
                let _ = self.attempted.send(self.attempts);
                if self.attempts == 2 { Err(std::io::Error::other("no route")) } else { Ok(()) }
            }
            fn fd(&self) -> BorrowedFd<'_> {
                self.pair.fd()
            }
            fn recv(&mut self) -> std::io::Result<Option<Heard>> {
                self.pair.recv()
            }
        }

        let (pair, far, clock, _steps) = pair();
        let (attempted, attempts) = std::sync::mpsc::channel();
        let attempt = |n: usize| assert_eq!(attempts.recv_timeout(Duration::from_secs(5)).expect("send attempt"), n);
        let stop = eventfd(0, EventfdFlags::CLOEXEC).expect("eventfd");
        let tick = eventfd(0, EventfdFlags::CLOEXEC).expect("eventfd");
        let samples = Mutex::new(Samples::new(10));
        let alive = AtomicBool::new(true);
        let s = |sec: f64| (sec * 1e9).round() as Nanos;
        clock.store(s(100.0), Ordering::SeqCst);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| run(NoRouteOnce { pair, attempts: 0, attempted }, &tick, &stop, &samples, &alive, &|| 100.0));
            let stop_worker = StopOnDrop(&stop);
            attempt(1);
            interval(&tick);
            // the loss of request 1 is recorded before the attempt that fails; its reply comes after both
            attempt(2);
            far.send(&heard(0, 1, s(101.250))).expect("reply");
            interval(&tick);
            attempt(3);
            let got: Vec<Option<f64>> = samples.lock().expect("lock").items.iter().map(|(_, r)| *r).collect();
            assert_eq!(got, [None, Some(1250.0)], "the loss, then the late reply");
            drop(stop_worker);
            worker.join().expect("worker ends");
        });
    }

    #[test]
    fn an_unanswered_request_is_a_lost_sample_whatever_its_number() {
        let (wire, far, clock, _steps) = pair();
        let stop = eventfd(0, EventfdFlags::CLOEXEC).expect("eventfd");
        let tick = eventfd(0, EventfdFlags::CLOEXEC).expect("eventfd");
        let samples = Mutex::new(Samples::new(10));
        let alive = AtomicBool::new(true);
        let s = |sec: f64| (sec * 1e9).round() as Nanos;
        clock.store(s(100.0), Ordering::SeqCst);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| run_after(u16::MAX - 1, wire, &tick, &stop, &samples, &alive, &|| 100.0));
            let stop_worker = StopOnDrop(&stop);
            let mut b = [0u8; 2];
            far.recv(&mut b).expect("the last number");
            assert_eq!(u16::from_be_bytes(b), u16::MAX);
            far.send(&heard(0, u16::MAX, s(100.250))).expect("reply");
            interval(&tick);
            far.recv(&mut b).expect("the number after it");
            assert_eq!(u16::from_be_bytes(b), 0);
            // no reply to 0
            interval(&tick);
            far.recv(&mut b).expect("echo 1");
            assert_eq!(u16::from_be_bytes(b), 1);
            let got: Vec<Option<f64>> = samples.lock().expect("lock").items.iter().map(|(_, r)| *r).collect();
            assert_eq!(got, [Some(250.0), None], "request 0 is lost like any other");
            drop(stop_worker);
            worker.join().expect("worker ends");
        });
    }

    #[test]
    fn a_flood_of_replies_holds_up_neither_the_tick_nor_the_stop() {
        use std::sync::mpsc::{Sender, channel};

        /// A wire that always has one more reply while `flood` is on.
        struct FloodWire<'a> {
            flood: &'a AtomicBool,
            readable: OwnedFd,
            sent: Sender<u16>,
            read: Option<Sender<()>>,
        }

        impl Wire for FloodWire<'_> {
            fn now(&self) -> Nanos {
                0
            }
            fn send(&mut self, seq: u16) -> std::io::Result<()> {
                let _ = self.sent.send(seq);
                Ok(())
            }
            fn fd(&self) -> BorrowedFd<'_> {
                self.readable.as_fd()
            }
            fn recv(&mut self) -> std::io::Result<Option<Heard>> {
                if let Some(read) = self.read.take() {
                    let _ = read.send(());
                }
                Ok(self.flood.load(Ordering::SeqCst).then_some(Heard::Reply { seq: 1, at: 0 }))
            }
        }

        /// The end of the flood on every way out of the test body: a worker that is stuck in it could not be joined.
        struct FloodEnds<'a>(&'a AtomicBool);

        impl Drop for FloodEnds<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }

        let guard = Duration::from_secs(5);
        let stop = eventfd(0, EventfdFlags::CLOEXEC).expect("eventfd");
        let tick = eventfd(0, EventfdFlags::CLOEXEC).expect("eventfd");
        let samples = Mutex::new(Samples::new(10));
        let alive = AtomicBool::new(true);
        let flood = AtomicBool::new(true);
        let ((sent, sends), (read, reads), (end, ends)) = (channel(), channel(), channel());
        // readable for good: a counter nobody reads
        let wire = FloodWire { flood: &flood, readable: eventfd(1, EventfdFlags::CLOEXEC).expect("eventfd"), sent, read: Some(read) };
        std::thread::scope(|scope| {
            let _flood_ends = FloodEnds(&flood);
            let (tick, stop, samples, alive) = (&tick, &stop, &samples, &alive);
            scope.spawn(move || {
                run(wire, tick, stop, samples, alive, &|| 100.0);
                let _ = end.send(());
            });
            let stop_worker = StopOnDrop(stop);
            assert_eq!(sends.recv_timeout(guard), Ok(1));
            reads.recv_timeout(guard).expect("the worker reads the flood");
            interval(tick);
            let next = sends.recv_timeout(guard);
            drop(stop_worker);
            let ended = ends.recv_timeout(guard);
            assert_eq!((next, ended), (Ok(2), Ok(())), "(the request of the tick, the end of the worker) while replies keep coming");
        });
    }

    #[test]
    fn a_clock_step_between_a_send_and_its_reply_drops_the_request_neither_sample_nor_loss() {
        let (wire, far, clock, steps) = pair();
        let stop = eventfd(0, EventfdFlags::CLOEXEC).expect("eventfd");
        let tick = eventfd(0, EventfdFlags::CLOEXEC).expect("eventfd");
        let samples = Mutex::new(Samples::new(10));
        let alive = AtomicBool::new(true);
        let s = |sec: f64| (sec * 1e9).round() as Nanos;
        let reply = |seq: u16, at: f64| far.send(&heard(0, seq, s(at))).map(|_| ()).expect("reply");
        let stamp = |seq: u16, at: f64| far.send(&heard(1, seq, s(at))).map(|_| ()).expect("send stamp");
        clock.store(s(3700.0), Ordering::SeqCst);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| run(wire, &tick, &stop, &samples, &alive, &|| 100.0));
            let stop_worker = StopOnDrop(&stop);
            let mut b = [0u8; 2];
            far.recv(&mut b).expect("echo 1");
            assert_eq!(u16::from_be_bytes(b), 1);
            stamp(1, 3700.010);
            // the clock is set back one hour while request 1 is in flight; its reply is stamped on the new timeline
            clock.store(s(100.0), Ordering::SeqCst);
            rustix::io::write(&*steps, &1u64.to_ne_bytes()).expect("step");
            reply(1, 100.260);
            interval(&tick);
            far.recv(&mut b).expect("echo 2");
            assert_eq!(u16::from_be_bytes(b), 2, "sent at 100.0 on the new timeline");
            reply(2, 100.050);
            // a late duplicate of the dropped request changes nothing either
            reply(1, 100.300);
            interval(&tick);
            far.recv(&mut b).expect("echo 3");
            assert_eq!(u16::from_be_bytes(b), 3);
            let got: Vec<Option<f64>> = samples.lock().expect("lock").items.iter().map(|(_, r)| *r).collect();
            assert_eq!(got, [Some(50.0)], "request 1: no -3599750 ms sample and no loss; request 2: 50 ms");
            drop(stop_worker);
            worker.join().expect("worker ends");
        });
    }

    /// Send `seq` on a loopback ICMP wire and collect what it hears until the reply (3 s at most): (clock before, heard, clock after).
    fn exchange(wire: &mut IcmpWire, seq: u16) -> (Nanos, Vec<Heard>, Nanos) {
        let before = wire.now();
        wire.send(seq).expect("send");
        let mut heard = Vec::new();
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until && !heard.iter().any(|h| matches!(h, Heard::Reply { .. })) {
            let mut fds = [PollFd::new(&wire.fd, PollFlags::IN)];
            poll(&mut fds, Some(&rustix::time::Timespec { tv_sec: 0, tv_nsec: 100_000_000 })).expect("poll");
            while let Some(h) = wire.recv().expect("recv") {
                heard.push(h);
            }
        }
        (before, heard, wire.now())
    }

    /// Send `seq` through the socket of `wire` to a host that is not its target.
    fn send_elsewhere(wire: &mut IcmpWire, host: Ipv4Addr, seq: u16) {
        let target = std::mem::replace(&mut wire.to, SocketAddrV4::new(host, 0));
        wire.send(seq).expect("send elsewhere");
        wire.to = target;
    }

    #[test]
    fn a_reply_of_another_host_is_not_a_reply_of_the_target() {
        let Ok(mut wire) = IcmpWire::connect(Ipv4Addr::LOCALHOST) else {
            eprintln!("SKIP: unprivileged ICMP sockets are not allowed here");
            return;
        };
        let other = Ipv4Addr::new(127, 0, 0, 2);
        send_elsewhere(&mut wire, other, 1);
        let (_, heard, _) = exchange(&mut wire, 2);
        let replies: Vec<u16> = heard.iter().filter_map(|h| if let Heard::Reply { seq, .. } = h { Some(*seq) } else { None }).collect();
        assert_eq!(replies, [2], "the target answered request 2, the other host request 1: {heard:?}");
        // the kernel does give the socket the other host's reply: it is the wire that drops it
        send_elsewhere(&mut wire, other, 3);
        let (mut buf, mut control, mut from) = ([0u8; 256], [0u64; 32], None);
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until && from.is_none() {
            let mut fds = [PollFd::new(&wire.fd, PollFlags::IN)];
            poll(&mut fds, Some(&rustix::time::Timespec { tv_sec: 0, tv_nsec: 100_000_000 })).expect("poll");
            while wire.read(&mut buf, &mut control, libc::MSG_ERRQUEUE).expect("errqueue").is_some() {}
            from = wire.read(&mut buf, &mut control, 0).expect("read").and_then(|d| d.from);
        }
        assert_eq!((from, buf[0], buf[7]), (Some(other), 0, 3), "an echo reply to request 3");
    }

    #[test]
    fn a_flood_of_another_hosts_replies_ends_the_read() {
        let other = Ipv4Addr::new(127, 0, 0, 2);
        let mut reads = 0;
        let got = next_reply(Ipv4Addr::LOCALHOST, |_| {
            reads += 1;
            // the end is there for a read without a bound: the flood itself has none
            Ok((reads <= 1000).then_some(Datagram { len: 56, stamp: None, id: None, from: Some(other) }))
        });
        assert_eq!((got.expect("read"), reads), (None, i32::from(WINDOW)));
    }

    #[test]
    fn a_kernel_that_refuses_the_send_id_message_turns_the_send_stamps_off_and_the_request_still_leaves() {
        let Ok(mut wire) = IcmpWire::connect(Ipv4Addr::LOCALHOST) else {
            eprintln!("SKIP: unprivileged ICMP sockets are not allowed here");
            return;
        };
        // a SOL_SOCKET control message type no kernel knows: refused with EINVAL as SCM_TS_OPT_ID is by Linux < 6.13
        wire.opt_id = 0x7fff;
        let (before, heard, after) = exchange(&mut wire, 5);
        assert!(!wire.stamped, "the first refusal turns the send stamps off");
        let [Heard::Reply { seq: 5, at }] = heard[..] else { panic!("only the reply, no send stamp: {heard:?}") };
        assert!(before <= at && at <= after, "the reply keeps the kernel's receive stamp on the wire's clock: {before} {at} {after}");
        let (_, heard, _) = exchange(&mut wire, 6);
        assert!(matches!(heard[..], [Heard::Reply { seq: 6, .. }]), "the next request goes the plain way: {heard:?}");
    }

    #[test]
    fn a_refused_so_timestamping_leaves_a_wire_that_still_answers() {
        // flags beyond SOF_TIMESTAMPING_MASK: the kernel refuses the setsockopt with EINVAL
        let Ok(mut wire) = IcmpWire::open(Ipv4Addr::LOCALHOST, STAMPS | 1 << 30) else {
            eprintln!("SKIP: unprivileged ICMP sockets are not allowed here");
            return;
        };
        assert!(!wire.stamped);
        let (before, heard, after) = exchange(&mut wire, 3);
        let [Heard::Reply { seq: 3, at }] = heard[..] else { panic!("only the reply: {heard:?}") };
        assert!(before <= at && at <= after, "{before} {at} {after}");
    }

    #[test]
    fn truncated_control_data_gives_no_stamp_and_no_id() {
        let Ok(mut wire) = IcmpWire::connect(Ipv4Addr::LOCALHOST) else {
            eprintln!("SKIP: unprivileged ICMP sockets are not allowed here");
            return;
        };
        wire.send(9).expect("send");
        // a control buffer of one header and 8 bytes: the kernel truncates the 64-byte stamp message (MSG_CTRUNC)
        let (mut buf, mut control) = ([0u8; 256], [0u64; 3]);
        let (mut stamps, mut reply) = (Vec::new(), None);
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until && reply.is_none() {
            let mut fds = [PollFd::new(&wire.fd, PollFlags::IN)];
            poll(&mut fds, Some(&rustix::time::Timespec { tv_sec: 0, tv_nsec: 100_000_000 })).expect("poll");
            while let Some(d) = wire.read(&mut buf, &mut control, libc::MSG_ERRQUEUE).expect("errqueue") {
                stamps.push((d.stamp, d.id));
            }
            if let Some(d) = wire.read(&mut buf, &mut control, 0).expect("read") {
                reply = Some((d.len, buf[0], d.stamp, d.id));
            }
        }
        assert!(!stamps.is_empty() && stamps.iter().all(|s| *s == (None, None)), "{stamps:?}");
        assert_eq!(reply, Some((56, 0, None, None)), "the echo reply, without a stamp");
    }

    /// One control message `(level, type)` with `data`, its `cmsg_len` stated as `stated`, the control data `controllen` long.
    fn crafted(level: libc::c_int, ty: libc::c_int, data: &[u8], stated: usize, controllen: usize, flags: libc::c_int) -> (Option<Nanos>, Option<u32>) {
        let mut control = [0u64; 16];
        // SAFETY: the header and the data are written inside `control` (128 bytes); the walk reads `controllen` <= 128 of them
        unsafe {
            let mut msg: libc::msghdr = std::mem::zeroed();
            msg.msg_control = control.as_mut_ptr().cast();
            msg.msg_controllen = std::mem::size_of_val(&control);
            let c = libc::CMSG_FIRSTHDR(&raw const msg);
            (*c).cmsg_level = level;
            (*c).cmsg_type = ty;
            (*c).cmsg_len = stated;
            std::ptr::copy_nonoverlapping(data.as_ptr(), libc::CMSG_DATA(c), data.len());
            msg.msg_controllen = controllen;
            msg.msg_flags = flags;
            control_stamps(&msg)
        }
    }

    #[test]
    fn a_control_message_is_read_only_when_its_length_holds_it() {
        let mut ts = [0u8; 48];
        ts[..8].copy_from_slice(&5i64.to_ne_bytes());
        ts[8..16].copy_from_slice(&7i64.to_ne_bytes());
        let mut ee = [0u8; 16];
        ee[4] = libc::SO_EE_ORIGIN_TIMESTAMPING;
        ee[12..16].copy_from_slice(&42u32.to_ne_bytes());
        // SAFETY: CMSG_LEN / CMSG_SPACE are arithmetic
        let len = |n: usize| unsafe { libc::CMSG_LEN(n as libc::c_uint) } as usize;
        // SAFETY: as above
        let space = |n: usize| unsafe { libc::CMSG_SPACE(n as libc::c_uint) } as usize;
        let (sol, ts_type, ip, recverr) = (libc::SOL_SOCKET, libc::SCM_TIMESTAMPING, libc::SOL_IP, libc::IP_RECVERR);
        assert_eq!(crafted(sol, ts_type, &ts, len(48), space(48), 0), (Some(5_000_000_007), None));
        assert_eq!(crafted(sol, ts_type, &ts, len(16), space(48), 0), (None, None), "a stamp message shorter than scm_timestamping");
        assert_eq!(crafted(sol, ts_type, &ts, len(48), len(16), 0), (None, None), "a stated length past the control data");
        assert_eq!(crafted(sol, ts_type, &ts, len(48), space(48), libc::MSG_CTRUNC), (None, None), "truncated control data");
        assert_eq!(crafted(ip, recverr, &ee, len(16), space(16), 0), (None, Some(42)));
        assert_eq!(crafted(ip, recverr, &ee, len(8), space(16), 0), (None, None), "an error message shorter than sock_extended_err");
    }

    #[test]
    fn the_clock_step_descriptor_is_armed_and_quiet_while_nobody_sets_the_clock() {
        let Ok(mut wire) = IcmpWire::connect(Ipv4Addr::LOCALHOST) else {
            eprintln!("SKIP: unprivileged ICMP sockets are not allowed here");
            return;
        };
        let steps = wire.clock_steps().expect("the ICMP wire's clock can be set");
        let mut fds = [PollFd::new(&steps, PollFlags::IN)];
        assert_eq!(poll(&mut fds, Some(&rustix::time::Timespec { tv_sec: 0, tv_nsec: 0 })).expect("poll"), 0);
        let armed = rustix::time::timerfd_gettime(&wire.steps).expect("gettime");
        assert!(armed.it_value.tv_sec > 0, "armed: {:?}", armed.it_value.tv_sec);
        assert!(!wire.clock_stepped().expect("read"));
    }

    /// The live check of PING3 (not part of the run): `PING_TARGET=<ipv4> cargo test -p sky-panel --lib -- --ignored --nocapture
    /// live_rtts`. 20 requests 200 ms apart: the round-trip time of the kernel's stamps next to the thread's clocks around them.
    #[test]
    #[ignore = "pings the network; run by hand with PING_TARGET"]
    fn live_rtts_of_the_kernels_stamps_and_of_the_threads_clock() {
        let target: Ipv4Addr = std::env::var("PING_TARGET").expect("PING_TARGET").parse().expect("ipv4");
        let mut wire = IcmpWire::connect(target).expect("socket");
        let ms = |ns: Nanos| ns as f64 / 1e6;
        let (mut kernel, mut user) = (Vec::new(), Vec::new());
        for seq in 1..=20u16 {
            let (before, heard, after) = exchange(&mut wire, seq);
            let sent = heard.iter().filter_map(|h| if let Heard::Sent { seq: s, at } = h { (*s == seq).then_some(*at) } else { None }).max();
            match heard.iter().find_map(|h| if let Heard::Reply { seq: s, at } = h { (*s == seq).then_some(*at) } else { None }) {
                Some(at) => {
                    let k = ms(at - sent.unwrap_or(before));
                    println!("seq {seq:2}: kernel {k:8.3} ms (send stamp {}), thread {:8.3} ms", if sent.is_some() { "yes" } else { "no " }, ms(after - before));
                    kernel.push(k);
                    user.push(ms(after - before));
                }
                None => println!("seq {seq:2}: no reply"),
            }
            thread::sleep(Duration::from_millis(200));
        }
        let stat = |v: &mut Vec<f64>| {
            v.sort_by(f64::total_cmp);
            (v.first().copied().unwrap_or(f64::NAN), v.get(v.len() / 2).copied().unwrap_or(f64::NAN), v.last().copied().unwrap_or(f64::NAN))
        };
        println!("{} replies; kernel min/median/max {:?}; thread min/median/max {:?}; stamped {}", kernel.len(), stat(&mut kernel), stat(&mut user), wire.stamped);
    }

    #[test]
    fn the_icmp_socket_gives_the_kernels_send_stamps_before_the_reply_on_loopback() {
        let Ok(mut wire) = IcmpWire::connect(Ipv4Addr::LOCALHOST) else {
            eprintln!("SKIP: unprivileged ICMP sockets are not allowed here");
            return;
        };
        assert!(wire.stamped, "the kernel takes SO_TIMESTAMPING on the ICMP socket");
        let before = wire.now();
        wire.send(7).expect("send");
        let mut heard = Vec::new();
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until && !heard.iter().any(|h| matches!(h, Heard::Reply { .. })) {
            let mut fds = [PollFd::new(&wire.fd, PollFlags::IN)];
            poll(&mut fds, Some(&rustix::time::Timespec { tv_sec: 0, tv_nsec: 100_000_000 })).expect("poll");
            while let Some(h) = wire.recv().expect("recv") {
                heard.push(h);
            }
        }
        let after = wire.now();
        // lo: the scheduler's and the driver's stamp, then the reply; all on the wire's clock, between the reads around them
        let sent: Vec<Nanos> = heard.iter().filter_map(|h| if let Heard::Sent { seq: 7, at } = h { Some(*at) } else { None }).collect();
        let Some(Heard::Reply { seq: 7, at: received }) = heard.last().copied() else { panic!("no reply last: {heard:?}") };
        assert_eq!(sent.len(), 2, "{heard:?}");
        assert!(before <= sent[0] && sent[0] <= sent[1] && sent[1] <= received && received <= after, "{before} {heard:?} {after}");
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
            fn now(&self) -> Nanos {
                0
            }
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
            fn recv(&mut self) -> std::io::Result<Option<Heard>> {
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
