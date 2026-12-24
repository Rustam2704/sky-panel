//! `install.sh` comes through a pipe (`curl | sh`), and the shell runs what has arrived: a script cut off anywhere must do nothing.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const SCRIPT: &str = include_str!("../install.sh");

/// The shell with `script` on its input. Every program the script could start is a stand-in that says so in `called`.
fn sh(root: &Path, script: &str) -> Output {
    let mut child = Command::new("/bin/sh")
        .env_clear().env("PATH", root.join("bin")).env("HOME", root).current_dir(root)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().expect("sh");
    // a shell that stopped reading has seen enough
    let _ = child.stdin.take().unwrap().write_all(script.as_bytes());
    child.wait_with_output().unwrap()
}

#[test]
fn a_script_cut_off_in_the_middle_runs_nothing() {
    let root = sky_testbus::ScratchDir::new("install-script");
    let root = root.path();
    let called = root.join("called");
    fs::create_dir(root.join("bin")).unwrap();
    // the first program is asked for the system's name: with another system the whole script ends there
    for program in ["uname", "grep", "getconf", "awk", "systemctl", "curl", "tar", "mkdir", "mktemp", "rm", "ldd", "tr"] {
        let path = root.join("bin").join(program);
        fs::write(&path, format!("#!/bin/sh\necho {program} >> '{}'\necho Elsewhere\n", called.display())).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let call = SCRIPT.rfind("\nmain ").expect("the last line calls main");
    for cut in (0..call).step_by(16).chain([call]) {
        let Some(part) = SCRIPT.get(..cut) else { continue };
        sh(root, part);
        assert!(!called.exists(), "cut at byte {cut}: {:?} ran after {:?}", fs::read_to_string(&called).unwrap(), &part[part.len().saturating_sub(80)..]);
    }
    let whole = sh(root, SCRIPT);
    assert!(!whole.status.success());
    assert!(String::from_utf8_lossy(&whole.stderr).contains("runs on Linux only"), "{}", String::from_utf8_lossy(&whole.stderr));
    assert_eq!(fs::read_to_string(&called).unwrap(), "uname\nuname\n");
}
