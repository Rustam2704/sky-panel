//! Test-only helpers shared by the workspace (review 19.11, step 2.1; S2-8, S2-9, S3-5).
//!
//! - [`TestBus`]: a private `dbus-daemon` started from a minimal config with **no service directories**. The stock
//!   `--session` config loads `<standard_session_servicedirs/>`, so a test bus could auto-start the real installed
//!   services (kded6, the portals, `org.sky.WindowMemory` ...); on this bus a call to an unowned name fails with
//!   `ServiceUnknown` and starts nothing.
//! - [`ScratchDir`]: a fresh directory removed with everything in it when the value is dropped (also when the test
//!   panics: dev builds unwind). [`ScratchDir::keep`] keeps it for a post-mortem.
//!
//! One rule for a missing `dbus-daemon`: the test FAILS. The daemon is a hard dependency of this system; a skip
//! would be a silent pass.
//!
//! Only `[dev-dependencies]` may name this crate. It depends on nothing, so it has no zbus version of its own:
//! the caller connects to [`TestBus::address`] with its own zbus.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

/// How long the daemon may take to print its address before the test fails.
const ADDRESS_DEADLINE: Duration = Duration::from_secs(20);

/// A directory made for one test and removed on drop.
#[derive(Debug)]
pub struct ScratchDir {
    path: PathBuf,
    keep: bool,
}

impl ScratchDir {
    /// A new empty directory `<temp dir>/<prefix>-<pid>-<n>`; never one that existed before.
    ///
    /// # Panics
    /// When the directory cannot be created (a test precondition).
    pub fn new(prefix: &str) -> ScratchDir {
        ScratchDir::new_in(&std::env::temp_dir(), prefix)
    }

    /// The same under `root` (made if missing).
    ///
    /// # Panics
    /// When the directory cannot be created (a test precondition).
    #[allow(clippy::expect_used)]
    pub fn new_in(root: &Path, prefix: &str) -> ScratchDir {
        static N: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(root).expect("scratch root");
        loop {
            let n = N.fetch_add(1, Ordering::Relaxed);
            let path = root.join(format!("{prefix}-{}-{n}", std::process::id()));
            match std::fs::create_dir(&path) {
                Ok(()) => return ScratchDir { path, keep: false },
                // a dir of an earlier run with the same pid: never reuse it, take the next number
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("scratch dir {}: {e}", path.display()),
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Keeps the directory on disk after the drop and returns its path.
    pub fn keep(mut self) -> PathBuf {
        self.keep = true;
        self.path.clone()
    }
}

/// `dir.join(..)`, `dir.display()` ... work as on the path itself, so a helper that returned a `PathBuf` can return
/// the guard with its call sites unchanged (only the guard must live as long as the test uses the dir).
impl std::ops::Deref for ScratchDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for ScratchDir {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

/// The bus config: session type, a socket in the test's own directory, everything allowed, no service directories.
fn config(socket_dir: &Path) -> String {
    format!(
        r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:dir={}</listen><auth>EXTERNAL</auth>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>
"#,
        socket_dir.display()
    )
}

/// A private `dbus-daemon`; killed and reaped on drop, its directory (config and socket) removed after it.
#[derive(Debug)]
pub struct TestBus {
    child: Child,
    address: String,
    /// config and socket; fields drop after `Drop::drop`, so the dir goes once the daemon is reaped
    dir: ScratchDir,
}

impl TestBus {
    /// Starts the daemon and waits for its address.
    ///
    /// # Panics
    /// When `dbus-daemon` is missing, exits, or prints no address within 20 s: the test fails, never skips.
    #[allow(clippy::expect_used)]
    pub fn start() -> TestBus {
        let dir = ScratchDir::new("sky-testbus");
        let conf = dir.path().join("bus.conf");
        std::fs::write(&conf, config(dir.path())).expect("write the test bus config");
        let mut child = match Command::new("dbus-daemon")
            .arg(format!("--config-file={}", conf.display()))
            .args(["--nofork", "--print-address=1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
        {
            Ok(child) => child,
            Err(e) => panic!("dbus-daemon could not be started (it is a dependency of this system): {e}"),
        };
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let read = BufReader::new(stdout).read_line(&mut line).map(|_| line);
            let _ = tx.send(read);
        });
        let address = match rx.recv_timeout(ADDRESS_DEADLINE) {
            Ok(Ok(line)) if !line.trim().is_empty() => line.trim().to_string(),
            other => {
                let _ = child.kill();
                let status = child.wait();
                panic!("dbus-daemon printed no address ({other:?}; exit {status:?})");
            }
        };
        TestBus { child, address, dir }
    }

    /// The bus address, e.g. `unix:path=/tmp/sky-testbus-123-0/dbus-XXXX,guid=...`.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// The daemon's directory: a test may put its own files here; they go with the bus.
    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    /// The daemon's pid (for a test that kills the bus on purpose).
    pub fn pid(&self) -> u32 {
        self.child.id()
    }
}

impl Drop for TestBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_dir_is_new_and_removed_on_drop() {
        let a = ScratchDir::new("sky-testbus-selftest");
        let b = ScratchDir::new("sky-testbus-selftest");
        assert_ne!(a.path(), b.path());
        std::fs::write(a.path().join("f"), b"x").unwrap();
        let p = a.path().to_path_buf();
        drop(a);
        assert!(!p.exists(), "{} left behind", p.display());
    }

    #[test]
    fn keep_leaves_the_dir() {
        let p = ScratchDir::new("sky-testbus-selftest").keep();
        assert!(p.is_dir());
        std::fs::remove_dir_all(&p).unwrap();
    }

    #[test]
    fn scratch_dir_removed_when_the_test_panics() {
        let path = std::panic::catch_unwind(|| {
            let d = ScratchDir::new("sky-testbus-selftest");
            let p = d.path().to_path_buf();
            std::panic::panic_any(p);
        })
        .unwrap_err()
        .downcast::<PathBuf>()
        .unwrap();
        assert!(!path.exists());
    }

    /// Asks the bus to activate a name through `dbus-send`: on this bus it must fail with ServiceUnknown (the stock
    /// `--session` config would try the service dirs). Also: the dir goes after the drop.
    #[test]
    fn nothing_can_be_activated_and_the_dir_goes() {
        let bus = TestBus::start();
        assert!(bus.address().starts_with("unix:"), "{}", bus.address());
        let out = Command::new("dbus-send")
            .args([
                &format!("--bus={}", bus.address()),
                "--print-reply",
                "--dest=org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus.StartServiceByName",
                "string:org.freedesktop.Notifications",
                "uint32:0",
            ])
            .output()
            .expect("dbus-send is part of dbus");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "activation succeeded: {}", String::from_utf8_lossy(&out.stdout));
        assert!(err.contains("ServiceUnknown"), "{err}");
        let dir = bus.dir().to_path_buf();
        assert!(dir.is_dir());
        drop(bus);
        assert!(!dir.exists(), "{} left behind", dir.display());
    }
}
