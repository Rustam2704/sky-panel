//! Session config notifications test against a private D-Bus daemon.
//!
//! Covers: `KConfigWatcher` signal `org.kde.kconfig.notify.ConfigChanged` on `/plasmarc` vs `/kwinrc`.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use sky_panel::dbus::kconfig::{self, Changed, File};
use zbus::blocking::Connection;

fn connect(address: &str) -> Connection {
    sky_panel::dbus::connect(&address.parse().expect("address")).expect("connect")
}

struct Daemon {
    child: Child,
    address: String,
}

impl Daemon {
    fn start() -> Option<Daemon> {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address", "--address=unix:tmpdir=/tmp"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut line = String::new();
        BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
        Some(Daemon { child, address: line.trim().to_string() })
    }

    fn connect(&self) -> Connection {
        connect(&self.address)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

macro_rules! daemon_or_skip {
    () => {
        match Daemon::start() {
            Some(d) => d,
            None => {
                eprintln!("skipping: dbus-daemon is not installed");
                return;
            }
        }
    };
}

#[test]
fn kconfig_bus_notifies_subscribed_files_and_ignores_others() {
    let d = daemon_or_skip!();
    let conn = d.connect();
    let (tx, rx) = mpsc::channel();
    let address = d.address.clone();
    kconfig::spawn_with(
        move || sky_panel::dbus::connect(&address.parse()?),
        Box::new(move |c| {
            let _ = tx.send(c);
        }),
    )
    .expect("spawn");

    // Wait briefly for the worker thread to connect and register match rules with the daemon
    std::thread::sleep(Duration::from_millis(100));

    // Signal on /kwinrc (not in match rules) -> should not be received
    let mut ignored: HashMap<&str, Vec<Vec<u8>>> = HashMap::new();
    ignored.insert("Windows", vec![b"Delay".to_vec()]);
    conn.emit_signal(
        None::<&str>,
        "/kwinrc",
        kconfig::NOTIFY_IFACE,
        kconfig::CONFIG_CHANGED,
        &(ignored,),
    )
    .expect("emit kwinrc");

    // Signal on /plasmarc with {"PlasmaToolTips": ["Delay"]} -> should produce Changed { PlasmaRc, ["PlasmaToolTips"] }
    let mut changes: HashMap<&str, Vec<Vec<u8>>> = HashMap::new();
    changes.insert("PlasmaToolTips", vec![b"Delay".to_vec()]);
    conn.emit_signal(
        None::<&str>,
        "/plasmarc",
        kconfig::NOTIFY_IFACE,
        kconfig::CONFIG_CHANGED,
        &(changes,),
    )
    .expect("emit plasmarc");

    let ev = rx.recv_timeout(Duration::from_secs(5)).expect("receive changed event");
    assert_eq!(
        ev,
        Changed {
            file: File::PlasmaRc,
            groups: vec!["PlasmaToolTips".to_string()],
        }
    );

    // Verify nothing else arrived (e.g. from /kwinrc)
    assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
}

fn emit_plasmarc(conn: &Connection) {
    let mut changes: HashMap<&str, Vec<Vec<u8>>> = HashMap::new();
    changes.insert("PlasmaToolTips", vec![b"Delay".to_vec()]);
    conn.emit_signal(None::<&str>, "/plasmarc", kconfig::NOTIFY_IFACE, kconfig::CONFIG_CHANGED, &(changes,)).expect("emit plasmarc");
}

/// Repeat the signal on `conn` until the worker has subscribed and reports it (the subscription has no "ready" event to wait for).
fn wait_for_plasmarc(conn: &Connection, rx: &mpsc::Receiver<Changed>) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        emit_plasmarc(conn);
        if rx.recv_timeout(Duration::from_millis(100)).is_ok() {
            return true;
        }
    }
    false
}

#[test]
fn kconfig_bus_source_returns_after_its_bus_is_replaced() {
    let a = daemon_or_skip!();
    let b = daemon_or_skip!();
    let address = Arc::new(Mutex::new(a.address.clone()));
    let for_worker = Arc::clone(&address);
    let (tx, rx) = mpsc::channel();
    kconfig::spawn_with(
        move || {
            let current = for_worker.lock().expect("address lock").clone();
            sky_panel::dbus::connect(&current.parse()?)
        },
        Box::new(move |c| {
            let _ = tx.send(c);
        }),
    )
    .expect("spawn");

    let conn_a = a.connect();
    assert!(wait_for_plasmarc(&conn_a, &rx), "the worker heard the first bus");

    // the first bus goes away; the second one is where the session is now
    *address.lock().expect("address lock") = b.address.clone();
    drop(conn_a);
    drop(a);
    while rx.try_recv().is_ok() {}

    let conn_b = b.connect();
    assert!(wait_for_plasmarc(&conn_b, &rx), "the worker came back on the second bus");
}
