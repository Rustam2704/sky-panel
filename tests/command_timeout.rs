//! R-23 (review of 05.11): a command item whose script leaves a long-running child behind must not cost a thread (or a process) per
//! timed-out run. Real `sh`, real `sleep`, no mocks. ONE `#[test]` runs the cases one after the other: the harness gives each test its
//! own thread, so with several tests the thread count of the process would move with the other tests.
//!
//! The end of a killed process has an event, its pidfd becoming readable, and is waited for by it. The three asserts
//! `t.elapsed() < 2 s` after a run with a deadline of 100 ms are bounds on time by their nature: what they test is that the call returns
//! at its deadline and not when the children end. A slow machine may be late by scheduling, and 2 s leaves it twenty deadlines; the
//! children that would hold the call live for 20 s or for 7311 s, so the bound separates the two cases with room on both sides. Only the
//! grandchild that left the group holds the pipe for no more than 2 s: a call that waited for it cannot come under the bound either,
//! since that sleep starts after the clock, but there is no room to spare on that side.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::process::{Pid, PidfdFlags, pidfd_open};
use sky_panel::data::command::{self, EMPTY};

fn threads() -> usize {
    std::fs::read_dir("/proc/self/task").expect("task dir").count()
}

/// Processes whose command line is `needle` (the cmdline of `sleep 7311` is `sleep\07311`).
fn processes(needle: &str) -> Vec<Pid> {
    std::fs::read_dir("/proc")
        .expect("proc")
        .filter_map(|e| e.ok())
        .filter(|e| std::fs::read(e.path().join("cmdline")).is_ok_and(|c| String::from_utf8_lossy(&c).replace('\0', " ").trim() == needle))
        .filter_map(|e| Pid::from_raw(e.file_name().to_str()?.parse().ok()?))
        .collect()
}

fn count_processes(needle: &str) -> usize {
    processes(needle).len()
}

/// Returns when each of these processes has ended: a pidfd becomes readable at the end of its process. A process that cannot be
/// opened because there is none has ended already. The 10 s are a guard against a hang.
fn wait_for_the_end_of(pids: Vec<Pid>) {
    for pid in pids {
        let pidfd = match pidfd_open(pid, PidfdFlags::empty()) {
            Ok(pidfd) => pidfd,
            Err(rustix::io::Errno::SRCH) => continue,
            Err(e) => panic!("pidfd_open {pid:?}: {e}"),
        };
        let mut fds = [PollFd::new(&pidfd, PollFlags::IN)];
        let guard = rustix::time::Timespec { tv_sec: 10, tv_nsec: 0 };
        assert_eq!(poll(&mut fds, Some(&guard)).expect("poll"), 1, "a killed process did not end: {pid:?}");
    }
}

// `sh -c 'sleep 100 & sleep 20'` with a 100 ms timeout, five times: the answer is EMPTY each time, the call returns at the deadline, the
// thread count does not grow, and the whole process group (both sleeps) is gone.
fn a_timed_out_run_with_a_background_child_leaves_no_thread_and_no_process() {
    let before = threads();
    for _ in 0..5 {
        let t = Instant::now();
        assert_eq!(command::run_with("sleep 7311 & sleep 7312", Duration::from_millis(100)), EMPTY);
        assert!(t.elapsed() < Duration::from_secs(2), "returned late: {:?}", t.elapsed());
    }
    assert_eq!(threads(), before, "a thread was left behind");
    // the kill is a signal to the group: each process ends some time after it
    wait_for_the_end_of([processes("sleep 7311"), processes("sleep 7312")].concat());
    assert_eq!(count_processes("sleep 7311"), 0, "the background child survived the kill");
    assert_eq!(count_processes("sleep 7312"), 0, "the foreground child survived the kill");
}

// A grandchild that left the process group keeps the pipe open and survives the kill; it still holds no thread and the call returns.
fn a_grandchild_in_another_session_holds_no_thread() {
    let before = threads();
    for _ in 0..3 {
        let t = Instant::now();
        assert_eq!(command::run_with("setsid sleep 2 & sleep 20", Duration::from_millis(100)), EMPTY);
        assert!(t.elapsed() < Duration::from_secs(2), "returned late: {:?}", t.elapsed());
    }
    assert_eq!(threads(), before, "a thread was left behind");
}

// The usual runs are unchanged: markup out, exit status, output only when the shell ended inside the deadline.
fn ordinary_runs_are_as_before() {
    assert_eq!(command::run_with("echo '<txt>hi</txt>'", Duration::from_secs(5)), "<txt>hi</txt>");
    assert_eq!(command::run_with("echo '<txt>hi</txt>'; exit 3", Duration::from_secs(5)), EMPTY);
    assert_eq!(command::run_with("echo nothing", Duration::from_secs(5)), EMPTY);
    // 100 kB of output (more than one pipe buffer) is read to the end
    let big = command::run_with("printf '<txt>'; head -c 100000 /dev/zero | tr '\\0' a; printf '</txt>'", Duration::from_secs(5));
    assert_eq!(big, EMPTY, "over 4000 characters is EMPTY (Panel.finish), after the whole output was read");
    // the shell closes its output and goes on: the deadline covers the exit too
    let t = Instant::now();
    assert_eq!(command::run_with("exec >&-; sleep 20", Duration::from_millis(100)), EMPTY);
    assert!(t.elapsed() < Duration::from_secs(2));
}

#[test]
fn the_command_runner_keeps_its_threads_and_processes_bounded() {
    ordinary_runs_are_as_before();
    a_timed_out_run_with_a_background_child_leaves_no_thread_and_no_process();
    a_grandchild_in_another_session_holds_no_thread();
}
