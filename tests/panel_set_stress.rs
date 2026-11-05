//! Step 4.3: concurrent writers. Real processes write the same `panel.json`: the Rust subcommand (this test executable
//! re-executed as a child, running `cli::run_set` in a loop) against other Rust children and against the Python original
//! (`desktop/bin/sky-panel-set`). The rule under test (S1-165..S1-167, S1-150/151): flock on `panel.lock` around load ->
//! change -> save, atomic rename, `panel.seq` stale rule. Invariants: no lost update (every acknowledged `add` is in the
//! final file), no torn read (a reader polling the file always sees valid JSON), `panel.seq` never goes down.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use sky_panel::cli::{Ctx, run_set};
use sky_panel::settings::{FcFailure, FcMatch};

const TARGET_TMP: &str = env!("CARGO_TARGET_TMPDIR");
const PY_SET: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../desktop/bin/sky-panel-set");

struct NoFc;
impl FcMatch for NoFc {
    fn file_of(&self, _family: &str) -> Result<String, FcFailure> {
        Err(FcFailure::Other("no fc-match in the stress test".into()))
    }
}

fn sandbox(label: &str) -> PathBuf {
    let root = Path::new(TARGET_TMP).join(format!("stress-{}-{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("config/sky-desktop")).expect("mkdir");
    std::fs::create_dir_all(root.join("home")).expect("mkdir");
    root
}

/// The child half: `STRESS_MODE=add|seq`, run `STRESS_N` calls of `cli::run_set` against `STRESS_ROOT`. Does nothing when
/// the variables are absent (so a plain `cargo test` passes through it).
#[test]
fn stress_child() {
    let Ok(root) = std::env::var("STRESS_ROOT") else { return };
    let mode = std::env::var("STRESS_MODE").expect("mode");
    let tag = std::env::var("STRESS_TAG").expect("tag");
    let n: u64 = std::env::var("STRESS_N").expect("n").parse().expect("n");
    let w: u64 = std::env::var("STRESS_W").expect("w").parse().expect("w");
    let root = PathBuf::from(root);
    let config = root.join("config").to_string_lossy().into_owned();
    let home = root.join("home").to_string_lossy().into_owned();
    let env = move |k: &str| match k {
        "XDG_CONFIG_HOME" => Some(config.clone()),
        "HOME" => Some(home.clone()),
        _ => None,
    };
    for i in 0..n {
        let args: Vec<String> = if mode == "add" {
            vec!["add".into(), "kind=command".into(), format!("exec={tag}-{i}")]
        } else {
            let seq = i * 10 + w;
            vec!["set".into(), format!("seq={seq}"), format!("item.wifi.gap={}", seq % 150)]
        };
        let ctx = Ctx { env: &env, fc: &NoFc, cwd: root.clone(), pid: std::process::id() };
        let out = run_set(&args, &ctx);
        assert_eq!(out.code, 0, "{args:?}: {}", out.stderr);
    }
}

fn spawn_rust_child(root: &Path, mode: &str, tag: &str, n: u64, w: u64) -> std::process::Child {
    Command::new(std::env::current_exe().expect("exe"))
        .args(["--exact", "stress_child", "--nocapture", "--test-threads=1"])
        .env("STRESS_ROOT", root)
        .env("STRESS_MODE", mode)
        .env("STRESS_TAG", tag)
        .env("STRESS_N", n.to_string())
        .env("STRESS_W", w.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn child")
}

/// A Python writer: `n` sequential calls of the original script.
fn spawn_python_writer(root: &Path, mode: &'static str, tag: String, n: u64, w: u64) -> std::thread::JoinHandle<()> {
    let root = root.to_path_buf();
    std::thread::spawn(move || {
        for i in 0..n {
            let mut cmd = Command::new("python3");
            cmd.arg(PY_SET);
            if mode == "add" {
                cmd.args(["add", "kind=command"]).arg(format!("exec={tag}-{i}"));
            } else {
                let seq = i * 10 + w;
                cmd.args(["set"]).arg(format!("seq={seq}")).arg(format!("item.wifi.gap={}", seq % 150));
            }
            let out = cmd
                .env("XDG_CONFIG_HOME", root.join("config"))
                .env("HOME", root.join("home"))
                .env("PYTHONDONTWRITEBYTECODE", "1")
                .output()
                .expect("python3");
            assert!(out.status.success(), "python writer: {}", String::from_utf8_lossy(&out.stderr));
        }
    })
}

/// Polls `panel.json` and `panel.seq` until told to stop; returns (reads, torn reads, seq decreases).
struct Reader {
    stop: Arc<AtomicBool>,
    handle: std::thread::JoinHandle<(u64, Vec<String>)>,
}

fn start_reader(root: &Path) -> Reader {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let dir = root.join("config/sky-desktop");
    let handle = std::thread::spawn(move || {
        let mut problems = Vec::new();
        let mut reads = 0u64;
        let mut last_seq: i128 = -1;
        while !flag.load(Ordering::Relaxed) {
            if let Ok(text) = std::fs::read_to_string(dir.join("panel.json")) {
                reads += 1;
                if serde_json::from_str::<serde_json::Value>(&text).is_err() {
                    problems.push(format!("torn panel.json: {} bytes", text.len()));
                }
            }
            if let Ok(text) = std::fs::read_to_string(dir.join("panel.seq")) {
                match text.trim().parse::<i128>() {
                    Ok(s) if s < last_seq => problems.push(format!("panel.seq went down {last_seq} -> {s}")),
                    Ok(s) => last_seq = s,
                    Err(_) => problems.push(format!("torn panel.seq {text:?}")),
                }
            }
            std::thread::sleep(Duration::from_micros(300));
        }
        (reads, problems)
    });
    Reader { stop, handle }
}

fn finish(reader: Reader) {
    reader.stop.store(true, Ordering::Relaxed);
    let (reads, problems) = reader.handle.join().expect("reader");
    assert!(reads > 20, "the reader saw only {reads} files: the test did not overlap the writers");
    assert!(problems.is_empty(), "reader saw: {problems:?}");
}

fn wait_children(children: Vec<std::process::Child>) {
    for c in children {
        let out = c.wait_with_output().expect("wait");
        assert!(out.status.success(), "child failed: {}", String::from_utf8_lossy(&out.stderr));
    }
}

fn commands_in_final_file(root: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(root.join("config/sky-desktop/panel.json")).expect("final panel.json");
    let v: serde_json::Value = serde_json::from_str(&text).expect("final json");
    v["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter(|i| i["kind"] == "command")
        .map(|i| i["exec"].as_str().expect("exec").to_string())
        .collect()
}

fn assert_no_lost_add(root: &Path, expected_tags: &[(String, u64)]) {
    let execs = commands_in_final_file(root);
    let mut want = 0;
    for (tag, n) in expected_tags {
        for i in 0..*n {
            want += 1;
            let key = format!("{tag}-{i}");
            assert_eq!(execs.iter().filter(|e| **e == key).count(), 1, "update {key} lost or duplicated");
        }
    }
    assert_eq!(execs.len(), want, "final file has {} commands, {want} were added", execs.len());
}

#[test]
fn rust_vs_rust_no_lost_update() {
    let root = sandbox("rr");
    let reader = start_reader(&root);
    let tags: Vec<(String, u64)> = (0..4).map(|i| (format!("r{i}"), 40)).collect();
    let children: Vec<_> = tags.iter().enumerate().map(|(i, (t, n))| spawn_rust_child(&root, "add", t, *n, i as u64)).collect();
    wait_children(children);
    finish(reader);
    assert_no_lost_add(&root, &tags);
}

#[test]
fn rust_vs_python_no_lost_update() {
    let root = sandbox("rp");
    let reader = start_reader(&root);
    let rust_tags: Vec<(String, u64)> = (0..2).map(|i| (format!("r{i}"), 60)).collect();
    let py_tags: Vec<(String, u64)> = (0..2).map(|i| (format!("p{i}"), 20)).collect();
    let children: Vec<_> = rust_tags.iter().enumerate().map(|(i, (t, n))| spawn_rust_child(&root, "add", t, *n, i as u64)).collect();
    let pys: Vec<_> = py_tags.iter().enumerate().map(|(i, (t, n))| spawn_python_writer(&root, "add", t.clone(), *n, i as u64)).collect();
    wait_children(children);
    for p in pys {
        p.join().expect("python writer thread");
    }
    finish(reader);
    let all: Vec<(String, u64)> = rust_tags.into_iter().chain(py_tags).collect();
    assert_no_lost_add(&root, &all);
    // ids stay unique: the Python `add` and the Rust `add` both pick the first free cN under the lock
    let text = std::fs::read_to_string(root.join("config/sky-desktop/panel.json")).expect("final");
    let v: serde_json::Value = serde_json::from_str(&text).expect("json");
    let mut ids: Vec<&str> = v["items"].as_array().expect("items").iter().filter_map(|i| i["id"].as_str()).collect();
    let n = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), n, "duplicate ids in the final file");
}

#[test]
fn stale_seq_rule_holds_across_processes() {
    let root = sandbox("seq");
    let reader = start_reader(&root);
    let n = 50u64;
    let children: Vec<_> = (0..2u64).map(|w| spawn_rust_child(&root, "seq", "s", n, w)).collect();
    let pys: Vec<_> = (2..4u64).map(|w| spawn_python_writer(&root, "seq", "s".into(), 15, w)).collect();
    wait_children(children);
    for p in pys {
        p.join().expect("python writer thread");
    }
    finish(reader);
    // the largest seq ever sent can never be stale: it is accepted, and every later call has a smaller seq and is dropped
    let max_seq = (0..n).map(|i| i * 10 + 1).max().expect("max");
    let seq_text = std::fs::read_to_string(root.join("config/sky-desktop/panel.seq")).expect("panel.seq");
    assert_eq!(seq_text.trim().parse::<u64>().expect("seq"), max_seq, "panel.seq is the largest accepted seq");
    let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(root.join("config/sky-desktop/panel.json")).expect("json")).expect("json");
    let wifi = json["items"].as_array().expect("items").iter().find(|i| i["kind"] == "wifi").expect("wifi");
    assert_eq!(wifi["gap"].as_u64().expect("gap"), max_seq % 150, "the file holds the write of the largest seq");
}
