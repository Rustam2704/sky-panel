//! Review defect R-11 (fix F1): the panel's D-Bus calls never block each other, on a real private D-Bus daemon (not the session bus;
//! skipped when `dbus-daemon` is missing). Original: every call is `DBus.SessionBus.asyncCall` (indicator main.qml:217-222, :244-255,
//! :302-306, :626-633): sent at once, never waited for; only `ownMenu` has a reaction to an error (the fifo, :254); an unanswered call
//! ends as an error after the libdbus default of 25 s (the hub takes a short timeout here).
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sky_panel::actions::{Anchor, Bus, Sink};
use sky_panel::dbus::calls::{Calls, Reply, is_no_reply};
use sky_panel::dbus::menu;
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;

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

    fn hub(&self, timeout: Duration) -> Calls {
        let address = self.address.clone();
        Calls::start_with_timeout("test-calls", move || sky_panel::dbus::connect(&address.parse()?), timeout)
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
                eprintln!("skipped: dbus-daemon not available");
                return;
            }
        }
    };
}

type Log = Arc<Mutex<Vec<(Instant, String)>>>;

fn names(log: &Log) -> Vec<String> {
    log.lock().unwrap().iter().map(|(_, n)| n.clone()).collect()
}

fn wait_until(what: &str, limit: Duration, mut done: impl FnMut() -> bool) {
    let t = Instant::now();
    while !done() {
        assert!(t.elapsed() < limit, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// `org.sky.Menu` whose methods never answer (a menu daemon with a blocked main loop).
struct HungMenu;

#[zbus::interface(name = "org.sky.Menu")]
impl HungMenu {
    async fn toggle_at(&self, _name: String, _x: f64, _y: f64) {
        std::future::pending::<()>().await
    }

    async fn close(&self) {
        std::future::pending::<()>().await
    }
}

/// `org.sky.Menu` that answers after a pause (longer than the hub's timeout).
struct SlowMenu {
    pause: Duration,
}

#[zbus::interface(name = "org.sky.Menu")]
impl SlowMenu {
    fn toggle_at(&self, _name: String, _x: f64, _y: f64) {
        std::thread::sleep(self.pause);
    }
}

/// `org.sky.Menu` that answers at once and records.
struct GoodMenu {
    log: Log,
}

#[zbus::interface(name = "org.sky.Menu")]
impl GoodMenu {
    fn toggle_at(&self, name: String, _x: f64, _y: f64) {
        self.log.lock().unwrap().push((Instant::now(), format!("ToggleAt {name}")));
    }
}

/// kglobalaccel's `/component/plasmashell` and `/component/kmix`, as far as the panel calls them.
struct Component {
    path: &'static str,
    log: Log,
}

#[zbus::interface(name = "org.kde.kglobalaccel.Component")]
impl Component {
    #[zbus(name = "invokeShortcut")]
    fn invoke_shortcut(&self, name: String) {
        self.log.lock().unwrap().push((Instant::now(), format!("{} {name}", self.path)));
    }
}

fn serve<I: zbus::object_server::Interface>(d: &Daemon, name: &str, path: &str, iface: I) -> Connection {
    Builder::address(d.address.as_str()).unwrap().name(name.to_string()).unwrap().serve_at(path.to_string(), iface).unwrap().build().expect("peer")
}

fn kglobalaccel(d: &Daemon, log: &Log) -> Connection {
    Builder::address(d.address.as_str())
        .unwrap()
        .name("org.kde.kglobalaccel")
        .unwrap()
        .serve_at("/component/plasmashell", Component { path: "plasmashell", log: log.clone() })
        .unwrap()
        .serve_at("/component/kmix", Component { path: "kmix", log: log.clone() })
        .unwrap()
        .build()
        .expect("kglobalaccel")
}

fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sky-panel-calls-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A fifo like the menu daemon's, with a reader the test holds.
fn fifo_with_reader(dir: &std::path::Path) -> (PathBuf, std::fs::File) {
    let path = dir.join(menu::FIFO_NAME);
    rustix::fs::mknodat(rustix::fs::CWD, &path, rustix::fs::FileType::Fifo, rustix::fs::Mode::from_raw_mode(0o600), 0).unwrap();
    let reader = OpenOptions::new().read(true).custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32).open(&path).unwrap();
    (path, reader)
}

fn drain(reader: &mut std::fs::File) -> String {
    let mut got = String::new();
    let _ = reader.read_to_string(&mut got);
    got
}

// R-11 (B1): the menu daemon owns its name and never answers; a wifi click and then the apple's click: the launcher call is on the
// wire at once (within 100 ms), Close and ToggleAt are sent as well and nobody waits for them
#[test]
fn a_hung_menu_service_does_not_delay_the_launcher() {
    let d = daemon_or_skip!();
    let _menu = serve(&d, "org.sky.Menu", "/Menu", HungMenu);
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let _kga = kglobalaccel(&d, &log);
    let bus = Bus::with_calls(d.hub(Duration::from_secs(25)), Some("/tmp".into()));

    // the first click opens the connection (not part of what is measured)
    bus.launcher();
    wait_until("the first launcher call", Duration::from_secs(5), || !names(&log).is_empty());

    bus.menu("wifi", Anchor { x: 2248.0, y: 47.0 });
    let click = Instant::now();
    bus.launcher();
    wait_until("the second launcher call", Duration::from_secs(5), || names(&log).len() == 2);
    let at = log.lock().unwrap()[1].0;
    assert!(at.duration_since(click) < Duration::from_millis(100), "the launcher call took {:?} behind a hung menu service", at.duration_since(click));
    assert_eq!(names(&log), ["plasmashell activate application launcher", "plasmashell activate application launcher"]);
}

// the wheel (IND:626-633) and the layout switch are calls of the same hub: a hung peer elsewhere delays neither
#[test]
fn the_wheel_is_not_delayed_by_a_hung_menu_service() {
    let d = daemon_or_skip!();
    let _menu = serve(&d, "org.sky.Menu", "/Menu", HungMenu);
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let _kga = kglobalaccel(&d, &log);
    let bus = Bus::with_calls(d.hub(Duration::from_secs(25)), Some("/tmp".into()));
    bus.menu("audio", Anchor { x: 1.0, y: 47.0 });
    bus.launcher();
    bus.volume(1.0);
    bus.volume(-3.0);
    bus.volume(0.0);
    wait_until("the volume calls", Duration::from_secs(5), || names(&log).len() >= 3);
    assert_eq!(names(&log), ["plasmashell activate application launcher", "kmix increase_volume", "kmix decrease_volume"], "one call per notch, in click order, none for 0");
}

// the sends keep the order of the clicks (one connection): many calls to one peer arrive in the order they were made
#[test]
fn the_wire_order_is_the_order_of_the_calls() {
    let d = daemon_or_skip!();
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let _menu = serve(&d, "org.sky.Menu", "/Menu", GoodMenu { log: log.clone() });
    let hub = d.hub(Duration::from_secs(25));
    let want: Vec<String> = (0..40).map(|i| format!("ToggleAt m{i}")).collect();
    for i in 0..40 {
        hub.call("org.sky.Menu", "/Menu", "org.sky.Menu", "ToggleAt", &(format!("m{i}"), 1.0f64, 2.0f64), None).unwrap();
    }
    wait_until("40 calls", Duration::from_secs(5), || names(&log).len() == 40);
    assert_eq!(names(&log), want);
}

// a call whose peer never answers ends as "no reply" after the hub's timeout, exactly once, and the hub is usable afterwards
#[test]
fn a_call_with_no_reply_ends_as_no_reply_once_and_the_hub_goes_on() {
    let d = daemon_or_skip!();
    let _menu = serve(&d, "org.sky.Menu", "/Menu", HungMenu);
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let _kga = kglobalaccel(&d, &log);
    let hub = d.hub(Duration::from_millis(300));
    let outcomes: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let o2 = outcomes.clone();
    let reply: Reply = Box::new(move |o| o2.lock().unwrap().push(match o {
        Ok(_) => "ok".into(),
        Err(e) if is_no_reply(&e) => "no-reply".into(),
        Err(e) => format!("other {e}"),
    }));
    let t = Instant::now();
    hub.call("org.sky.Menu", "/Menu", "org.sky.Menu", "Close", &(), Some(reply)).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    assert!(outcomes.lock().unwrap().is_empty(), "not before the timeout");
    wait_until("the no-reply outcome", Duration::from_secs(5), || !outcomes.lock().unwrap().is_empty());
    assert!(t.elapsed() >= Duration::from_millis(300));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(*outcomes.lock().unwrap(), ["no-reply"]);
    hub.call("org.kde.kglobalaccel", "/component/plasmashell", "org.kde.kglobalaccel.Component", "invokeShortcut", &("x",), None).unwrap();
    wait_until("a call after the timeout", Duration::from_secs(5), || names(&log).len() == 1);
}

// a late reply after the timeout is dropped: the handler ran once (no-reply), the next call to the same peer works
#[test]
fn a_late_reply_after_the_timeout_is_dropped() {
    let d = daemon_or_skip!();
    let _menu = serve(&d, "org.sky.Menu", "/Menu", SlowMenu { pause: Duration::from_millis(700) });
    let hub = d.hub(Duration::from_millis(200));
    let outcomes: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let o2 = outcomes.clone();
    let reply: Reply = Box::new(move |o| o2.lock().unwrap().push(if o.is_ok() { "ok".into() } else { "err".into() }));
    hub.call("org.sky.Menu", "/Menu", "org.sky.Menu", "ToggleAt", &("a", 1.0f64, 2.0f64), Some(reply)).unwrap();
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(*outcomes.lock().unwrap(), ["err"], "one outcome only: the timeout, not the late reply");
}

// R-11 / IND:251-255: a ToggleAt that ends as an error runs the fifo fallback exactly once; a ToggleAt that was answered does not
#[test]
fn a_toggle_that_gets_no_reply_runs_the_fifo_fallback_once() {
    let d = daemon_or_skip!();
    let _menu = serve(&d, "org.sky.Menu", "/Menu", HungMenu);
    let dir = scratch("hung");
    let (fifo, mut reader) = fifo_with_reader(&dir);
    let hub = d.hub(Duration::from_millis(300));
    menu::toggle_at_or_fifo(&hub, &fifo, "wifi", 2248.0, 47.0);
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(drain(&mut reader), "", "the fallback waits for the error, it does not run first");
    let mut got = String::new();
    wait_until("the fifo line", Duration::from_secs(5), || {
        got.push_str(&drain(&mut reader));
        !got.is_empty()
    });
    std::thread::sleep(Duration::from_millis(600));
    got.push_str(&drain(&mut reader));
    assert_eq!(got, "menu wifi 2248 47\n", "exactly one line");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_toggle_to_a_missing_service_runs_the_fifo_fallback_once() {
    let d = daemon_or_skip!();
    let dir = scratch("missing-service");
    let (fifo, mut reader) = fifo_with_reader(&dir);
    let hub = d.hub(Duration::from_secs(25));
    menu::toggle_at_or_fifo(&hub, &fifo, "audio", 5.0, 47.0);
    let mut got = String::new();
    wait_until("the fifo line", Duration::from_secs(5), || {
        got.push_str(&drain(&mut reader));
        !got.is_empty()
    });
    std::thread::sleep(Duration::from_millis(300));
    got.push_str(&drain(&mut reader));
    assert_eq!(got, "menu audio 5 47\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_answered_toggle_does_not_touch_the_fifo() {
    let d = daemon_or_skip!();
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let _menu = serve(&d, "org.sky.Menu", "/Menu", GoodMenu { log: log.clone() });
    let dir = scratch("answered");
    let (fifo, mut reader) = fifo_with_reader(&dir);
    let hub = d.hub(Duration::from_secs(25));
    menu::toggle_at_or_fifo(&hub, &fifo, "power", 9.0, 47.0);
    wait_until("the call", Duration::from_secs(5), || names(&log).len() == 1);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(drain(&mut reader), "");
    let _ = std::fs::remove_dir_all(&dir);
}

// the bus itself is unreachable: every call ends as an error at once (ToggleAt -> fifo), nothing hangs
#[test]
fn an_unreachable_bus_ends_the_toggle_as_an_error() {
    let dir = scratch("no-bus");
    let (fifo, mut reader) = fifo_with_reader(&dir);
    let hub = Calls::start("test-calls", || Err(zbus::Error::Failure("no bus".into())));
    menu::toggle_at_or_fifo(&hub, &fifo, "time", 3.0, 47.0);
    let mut got = String::new();
    wait_until("the fifo line", Duration::from_secs(5), || {
        got.push_str(&drain(&mut reader));
        !got.is_empty()
    });
    assert_eq!(got, "menu time 3 47\n");
    let _ = std::fs::remove_dir_all(&dir);
}
