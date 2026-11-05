//! R-23 (review of 05.11): a command item whose script leaves a long-running child behind must not cost a thread (or a process) per
//! timed-out run. Real `sh`, real `sleep`, no mocks. ONE `#[test]` runs the cases one after the other: the harness gives each test its
//! own thread, so with several tests the thread count of the process would move with the other tests.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::time::{Duration, Instant};

use sky_panel::data::command::{self, EMPTY};

fn threads() -> usize {
    std::fs::read_dir("/proc/self/task").expect("task dir").count()
}

/// Processes whose command line contains `needle` (the cmdline of `sleep 7311` is `sleep\07311`).
fn count_processes(needle: &str) -> usize {
    std::fs::read_dir("/proc")
        .expect("proc")
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()))
        .filter_map(|e| std::fs::read(e.path().join("cmdline")).ok())
        .filter(|c| String::from_utf8_lossy(c).replace('\0', " ").trim() == needle)
        .count()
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
    std::thread::sleep(Duration::from_millis(300));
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
