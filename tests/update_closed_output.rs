//! The real binary with nobody reading its output (`sky-panel update | head -1`): a message that cannot be written does not stop
//! the work it reports.
#![cfg(feature = "update")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

/// The binary with its home and every XDG directory below `root`.
fn sky_panel(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sky-panel"));
    cmd.env_clear().current_dir(root).stdin(Stdio::null());
    for (key, dir) in [
        ("HOME", "home"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_RUNTIME_DIR", "run"),
    ] {
        cmd.env(key, root.join(dir));
    }
    cmd
}

/// A pipe whose reading end is already closed: every write to it fails.
fn closed_pipe() -> Stdio {
    let (reader, writer) = std::io::pipe().expect("pipe");
    drop(reader);
    Stdio::from(writer)
}

#[test]
fn an_install_nobody_reads_is_finished() {
    let root = sky_testbus::ScratchDir::new("update-closed-install");
    let package = root.path().join("package");
    fs::create_dir_all(package.join("share/systemd/user")).unwrap();
    fs::write(package.join("sky-panel"), "program").unwrap();
    fs::set_permissions(package.join("sky-panel"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(package.join("share/systemd/user/sky-panel.service"), "[Unit]\nDescription=test\n").unwrap();
    let sealed = sky_panel(root.path()).arg("package").arg(&package).output().expect("spawn sky-panel");
    assert!(sealed.status.success(), "{}", String::from_utf8_lossy(&sealed.stderr));
    let prefix = root.path().join("prefix");
    let status = sky_panel(root.path())
        .arg("install").arg(&package).arg("--prefix").arg(&prefix)
        .stdout(closed_pipe())
        .status().expect("spawn sky-panel");
    assert!(status.success(), "{status}");
    assert!(fs::symlink_metadata(prefix.join("bin/sky-panel")).expect("the installed link").file_type().is_symlink());
}

#[test]
fn the_version_with_both_outputs_closed_ends_well() {
    let root = sky_testbus::ScratchDir::new("update-closed-version");
    let status = sky_panel(root.path())
        .arg("--version")
        .stdout(closed_pipe())
        .stderr(closed_pipe())
        .status().expect("spawn sky-panel");
    assert!(status.success(), "{status}");
}
