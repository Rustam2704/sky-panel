//! Step 4.3: replay of the 0.7 fixture `panel-set.json` (the original `sky-panel-set` run on 21 call sequences: rc, stdout,
//! stderr, `panel.json` and `panel.seq` after every call) through `cli::run_set`, the `sky-panel set` subcommand; and the
//! same sequences through the real binary (argument plumbing of `main.rs`).
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value as J;
use sky_panel::cli::{Ctx, Outcome, run_set};
use sky_panel::settings::{FcFailure, FcMatch};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/panel-set.json");
const TARGET_TMP: &str = env!("CARGO_TARGET_TMPDIR");

struct NoFc;
impl FcMatch for NoFc {
    fn file_of(&self, family: &str) -> Result<String, FcFailure> {
        panic!("fc-match called for {family:?}: the fixture does not cover font families");
    }
}

/// The sandbox `Box` of the fixture generator (`tools/panel-fixtures-gen.py`, deleted; see `fixtures/README.md`): home, config, data
/// dirs below one root.
struct Box {
    root: PathBuf,
}

impl Box {
    fn new(label: &str, desktop: &J) -> Self {
        let slug: String = label.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        let root = Path::new(TARGET_TMP).join(format!("set-{}-{slug}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["home/.local/share", "config/sky-desktop", "data/applications", "home/.local/bin", "cache", "run"] {
            std::fs::create_dir_all(root.join(d)).expect("mkdir");
        }
        let apps = root.join("home/.local/share/applications");
        std::fs::create_dir_all(&apps).expect("apps");
        for (name, text) in desktop.as_object().expect("desktop_files") {
            let p = apps.join(format!("{name}.desktop"));
            std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
            std::fs::write(p, text.as_str().expect("text")).expect("write");
        }
        Self { root }
    }

    fn env(&self, k: &str) -> Option<String> {
        let p = |rel: &str| Some(self.root.join(rel).to_string_lossy().into_owned());
        match k {
            "HOME" => p("home"),
            "XDG_CONFIG_HOME" => p("config"),
            "XDG_DATA_HOME" => p("home/.local/share"),
            "XDG_DATA_DIRS" => p("data"),
            _ => None,
        }
    }

    /// Sandbox paths -> the tokens of the fixture.
    fn norm(&self, s: &str) -> String {
        let mut out = s.to_string();
        for (token, rel) in [("@CONFIG@", "config"), ("@HOME@", "home")] {
            out = out.replace(&*self.root.join(rel).to_string_lossy(), token);
        }
        out.replace(&*self.root.to_string_lossy(), "@BOX@")
    }

    fn read(&self, rel: &str) -> J {
        match std::fs::read(self.root.join("config/sky-desktop").join(rel)) {
            Ok(b) => J::String(self.norm(&String::from_utf8(b).expect("utf8"))),
            Err(_) => J::Null,
        }
    }
}

fn run_in_process(b: &Box, args: &[String]) -> Outcome {
    let env = |k: &str| b.env(k);
    let ctx = Ctx { env: &env, fc: &NoFc, cwd: b.root.clone(), pid: std::process::id() };
    run_set(args, &ctx)
}

fn run_binary(b: &Box, args: &[String]) -> Outcome {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sky-panel"));
    cmd.arg("set").args(args).env_clear().current_dir(&b.root);
    for k in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_DATA_DIRS"] {
        cmd.env(k, b.env(k).expect("env"));
    }
    let out = cmd.output().expect("spawn sky-panel");
    Outcome {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

fn legacy_json(mut doc: J) -> J {
    if let Some(items) = doc.get_mut("items").and_then(J::as_array_mut) {
        items.retain(|row| row.get("kind").and_then(J::as_str) != Some("sni"));
    }
    doc
}

fn legacy_equal(got: &str, want: &str) -> bool {
    match (serde_json::from_str::<J>(got), serde_json::from_str::<J>(want)) {
        (Ok(got), Ok(want)) => legacy_json(got) == want,
        _ => got == want,
    }
}

fn legacy_move_args(b: &Box, args: &[String]) -> Vec<String> {
    if args.first().map(String::as_str) != Some("move") { return args.to_vec(); }
    let doc = match b.read("panel.json") {
        J::String(text) => serde_json::from_str::<J>(&text).unwrap_or_else(|_| sky_panel::settings::default_doc_raw().to_serde()),
        _ => sky_panel::settings::default_doc_raw().to_serde(),
    };
    let Some(items) = doc.get("items").and_then(J::as_array) else { return args.to_vec() };
    let positions: Vec<usize> = items.iter().enumerate().filter(|(_, item)| item.get("kind").and_then(J::as_str) != Some("sni")).map(|(i, _)| i).collect();
    args.iter().map(|arg| {
        let Some((field, raw)) = arg.split_once('=') else { return arg.clone() };
        if !matches!(field, "from" | "to") { return arg.clone() }
        let Ok(index) = raw.parse::<usize>() else { return arg.clone() };
        let mapped = positions.get(index).copied().or_else(|| (field == "to" && index == positions.len()).then_some(items.len()));
        mapped.map_or_else(|| arg.clone(), |i| format!("{field}={i}"))
    }).collect()
}

fn legacy_stderr(s: &str) -> String {
    let Some((before, rest)) = s.split_once("out of range (0..") else { return s.to_string() };
    let Some((number, after)) = rest.split_once(')') else { return s.to_string() };
    let Ok(last) = number.parse::<usize>() else { return s.to_string() };
    format!("{before}out of range (0..{}){after}", last.saturating_sub(1))
}

fn replay(run: fn(&Box, &[String]) -> Outcome, tag: &str) -> usize {
    let fx: J = serde_json::from_str(&std::fs::read_to_string(FIXTURE).expect("fixture")).expect("json");
    let mut steps = 0;
    for case in fx["cases"].as_array().expect("cases") {
        let name = case["name"].as_str().expect("name");
        let b = Box::new(&format!("{tag}-{name}"), &case["input"]["desktop_files"]);
        let calls = case["input"]["calls"].as_array().expect("calls");
        let want = case["expected"]["steps"].as_array().expect("steps");
        assert_eq!(calls.len(), want.len(), "case {name}");
        for (call, step) in calls.iter().zip(want) {
            let args: Vec<String> = call.as_array().expect("call").iter().map(|a| a.as_str().expect("arg").to_string()).collect();
            let translated = legacy_move_args(&b, &args);
            let got = run(&b, &translated);
            let res = &step["result"];
            let ctx = format!("case {name} call {args:?}");
            assert_eq!(i64::from(got.code), res["rc"].as_i64().expect("rc"), "{ctx}: exit code (stderr {:?})", got.stderr);
            assert!(legacy_equal(&b.norm(&got.stdout), res["stdout"].as_str().expect("stdout")), "{ctx}: stdout");
            assert_eq!(legacy_stderr(&b.norm(&got.stderr)), res["stderr"].as_str().expect("stderr"), "{ctx}: stderr");
            let file = b.read("panel.json");
            match (&file, &res["panel.json"]) {
                (J::String(got), J::String(want)) => assert!(legacy_equal(got, want), "{ctx}: panel.json after the call"),
                _ => assert_eq!(file, res["panel.json"], "{ctx}: panel.json after the call"),
            }
            assert_eq!(b.read("panel.seq"), res["panel.seq"], "{ctx}: panel.seq after the call");
            steps += 1;
        }
    }
    steps
}

#[test]
fn run_set_replays_panel_set_fixture() {
    let n = replay(run_in_process, "lib");
    assert!(n >= 86, "only {n} steps replayed");
}

#[test]
fn binary_subcommand_replays_panel_set_fixture() {
    let n = replay(run_binary, "bin");
    assert!(n >= 86, "only {n} steps replayed");
}
