//! Step 3.5 on a real (private) D-Bus daemon: the worker of `dbus::windowmemory` against a stand-in for `memory-helper.py`
//! (`org.sky.WindowMemory`: `/org/sky/Genmon/desktops` property `Json`, `/Memory` method `QueueSwitch(s, d)`).
//! Covers: the start state by `Get`, `PropertiesChanged`, a click arriving as `QueueSwitch(<real output name>, <number as a double>)`,
//! a failing `QueueSwitch` (no panic, the worker lives on), the helper going away and a new one being asked again, and the ordering
//! rule (a `Get` reply is never overtaken by an older signal). `dbus-daemon` runs on a private socket; the test is skipped with a
//! message when it is not installed.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sky_panel::data::desktops::{active_cell, Desktops};
use sky_panel::dbus::windowmemory::{self, Client, Event};
use zbus::blocking::connection::Builder;
use zbus::blocking::Connection;
use zbus::zvariant::Value;

struct Daemon {
    child: Child,
    address: String,
}

/// A session-type daemon with NO service directories: the user's `org.sky.WindowMemory.service` must not start the real helper here
/// (a `Get` to a name nobody owns is an activation request on a stock session bus).
const CONFIG: &str = r#"<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>"#;

impl Daemon {
    fn start() -> Option<Daemon> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let conf = std::env::temp_dir().join(format!("sky-panel-wm-bus-{}-{}.conf", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        std::fs::write(&conf, CONFIG).ok()?;
        let mut child = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", conf.display()))
            .args(["--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut line = String::new();
        BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
        let _ = std::fs::remove_file(&conf);
        Some(Daemon { child, address: line.trim().to_string() })
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Item {
    json: String,
}

#[zbus::interface(name = "org.sky.Genmon.Item")]
impl Item {
    #[zbus(property)]
    fn json(&self) -> String {
        self.json.clone()
    }
}

/// What the stand-in helper recorded: `(output, desktop)` of every `QueueSwitch`.
#[derive(Clone, Default)]
struct Memory {
    switches: Arc<Mutex<Vec<(String, f64)>>>,
    fail: bool,
}

#[zbus::interface(name = "org.sky.WindowMemory")]
impl Memory {
    fn queue_switch(&self, output: String, desktop: f64) -> zbus::fdo::Result<()> {
        if self.fail {
            return Err(zbus::fdo::Error::Failed("no".into()));
        }
        self.switches.lock().unwrap().push((output, desktop));
        Ok(())
    }
}

struct FakeHelper {
    conn: Connection,
    memory: Memory,
}

impl FakeHelper {
    fn start(d: &Daemon, json: &str, fail: bool) -> FakeHelper {
        let memory = Memory { switches: Arc::default(), fail };
        let conn = Builder::address(d.address.as_str())
            .unwrap()
            .name(windowmemory::NAME)
            .unwrap()
            .serve_at(windowmemory::DESKTOPS_PATH, Item { json: json.into() })
            .unwrap()
            .serve_at(windowmemory::MEMORY_PATH, memory.clone())
            .unwrap()
            .build()
            .expect("helper");
        FakeHelper { conn, memory }
    }

    fn set(&self, text: &str) {
        let iface = self.conn.object_server().interface::<_, Item>(windowmemory::DESKTOPS_PATH).unwrap();
        iface.get_mut().json = text.to_string();
        let mut changed: HashMap<&str, Value<'_>> = HashMap::new();
        changed.insert("Json", Value::from(text));
        self.conn
            .emit_signal(None::<&str>, windowmemory::DESKTOPS_PATH, "org.freedesktop.DBus.Properties", "PropertiesChanged", &(windowmemory::ITEM_IFACE, changed, Vec::<&str>::new()))
            .unwrap();
    }
}

fn worker(d: &Daemon) -> (Client, Receiver<Event>) {
    let (tx, rx) = mpsc::channel();
    let address = d.address.clone();
    let (client, _handle) = windowmemory::spawn_with(
        move || sky_panel::dbus::connect(&address.parse()?),
        Box::new(move |e| {
            let _ = tx.send(e);
        }),
    )
    .expect("spawn");
    (client, rx)
}

/// The next `Event::Desktops` text (owner events are skipped), or panic after 5 s.
fn next_desktops(rx: &Receiver<Event>, what: &str) -> String {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(left) {
            Ok(Event::Desktops(t)) => return t,
            Ok(Event::Owner(_)) => {}
            Err(_) => panic!("timed out waiting for: {what}"),
        }
    }
}

fn wait_for<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(std::time::Instant::now() < deadline, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

macro_rules! daemon_or_skip {
    () => {
        match Daemon::start() {
            Some(d) => d,
            None => {
                eprintln!("SKIP: dbus-daemon is not available");
                return;
            }
        }
    };
}

// parity: STR-005 parity: INP-025
#[test]
fn the_start_value_comes_from_get_a_click_goes_out_as_queue_switch_with_the_real_output() {
    let d = daemon_or_skip!();
    let helper = FakeHelper::start(&d, r#"{"active":"Virtual-0","current":{"Virtual-0":2,"Virtual-1":5}}"#, false);
    let (client, rx) = worker(&d);
    let first = next_desktops(&rx, "start Get");
    let parsed = Desktops::parse(&first);
    assert_eq!(active_cell(&parsed, "Virtual-1", 6, Some(0)), Some(4));
    // a later value by PropertiesChanged
    helper.set(r#"{"active":"Virtual-1","current":{"Virtual-0":3,"Virtual-1":5}}"#);
    let second = next_desktops(&rx, "PropertiesChanged");
    assert_eq!(active_cell(&Desktops::parse(&second), "Virtual-0", 6, Some(0)), Some(2));
    // the click: output name and the number as a D-Bus double
    client.queue_switch("Virtual-1", 4).expect("send");
    client.queue_switch("DP-2", 6).expect("send");
    let got = wait_for("two QueueSwitch calls", || {
        let v = helper.memory.switches.lock().unwrap().clone();
        (v.len() == 2).then_some(v)
    });
    assert_eq!(got, vec![("Virtual-1".to_string(), 4.0), ("DP-2".to_string(), 6.0)], "in the order they were clicked, never the applet's Screen.name");
}

// parity: INP-025
#[test]
fn a_failing_queue_switch_is_a_warning_and_the_worker_goes_on() {
    let d = daemon_or_skip!();
    let helper = FakeHelper::start(&d, r#"{"current":{"A":1}}"#, true);
    let (client, rx) = worker(&d);
    next_desktops(&rx, "start Get");
    client.queue_switch("A", 2).expect("the send itself works; the error comes back as a reply the worker logs");
    // the worker still serves signals afterwards
    helper.set(r#"{"current":{"A":2}}"#);
    assert!(next_desktops(&rx, "signal after the error reply").contains("\"A\":2"));
    assert!(helper.memory.switches.lock().unwrap().is_empty());
}

// parity: S2-160
#[test]
fn a_helper_that_appears_after_the_panel_is_asked_and_a_restart_is_asked_again() {
    let d = daemon_or_skip!();
    // no helper yet: the Get fails (nobody can be activated here); the worker survives and says so
    let (client, rx) = worker(&d);
    std::thread::sleep(Duration::from_millis(300));
    assert!(client.queue_switch("A", 1).is_ok(), "a send to nobody is the bus's error reply, not ours");
    let helper = FakeHelper::start(&d, r#"{"current":{"A":4}}"#, false);
    let t = next_desktops(&rx, "Get after the helper appeared");
    assert_eq!(active_cell(&Desktops::parse(&t), "A", 6, Some(0)), Some(3));
    // the helper dies and a new one (with another value, as after a restart that re-read desktops.json) takes the name
    drop(helper);
    // the worker sees the name go before the new owner takes it
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
            Ok(Event::Owner(false)) => break,
            Ok(_) => {}
            Err(_) => panic!("the helper's loss was not reported"),
        }
    }
    let helper2 = FakeHelper::start(&d, r#"{"current":{"A":6}}"#, false);
    let t = next_desktops(&rx, "Get after the restart");
    assert_eq!(active_cell(&Desktops::parse(&t), "A", 6, Some(0)), Some(5));
    client.queue_switch("A", 2).expect("send");
    wait_for("QueueSwitch to the new helper", || (!helper2.memory.switches.lock().unwrap().is_empty()).then_some(()));
}

// parity: STR-005
#[test]
fn a_get_reply_is_never_overtaken_by_an_older_signal() {
    let d = daemon_or_skip!();
    let helper = FakeHelper::start(&d, r#"{"current":{"A":1}}"#, false);
    let (_client, rx) = worker(&d);
    // 100 values in a row: whatever the worker delivers last must be the last one set (no stale overwrite)
    for n in 1..=100 {
        helper.set(&format!(r#"{{"current":{{"A":{}}}}}"#, (n % 6) + 1));
    }
    let mut last = String::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(400)) {
            Ok(Event::Desktops(t)) => last = t,
            Ok(Event::Owner(_)) => {}
            Err(_) => break,
        }
    }
    assert_eq!(last, r#"{"current":{"A":5}}"#, "the last value set (n = 100 -> 100 % 6 + 1 = 5)");
}
