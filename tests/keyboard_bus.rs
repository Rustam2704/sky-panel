//! Step 2.2b on a real (private) D-Bus daemon: the worker of `dbus::keyboard` against a stand-in for KWin's
//! `org.kde.keyboard` `/Layouts` `org.kde.KeyboardLayouts` (`getLayoutsList`, `getLayout`, `switchToNextLayout`, signals
//! `layoutChanged` / `layoutListChanged`). Covers the branches of the original's `KeyboardLayout` QML type: start state by two
//! calls, `layoutChanged`, `layoutListChanged`, the service appearing after the panel, the service going away (the last values
//! stay) and returning (asked again), an error reply (empty list / index 0), and the click's `switchToNextLayout` including the
//! absent service. `dbus-daemon` is started on a private socket (not the session bus, no KDE binary); skipped when it is missing.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use sky_panel::dbus::keyboard::{self, Event, State};
use zbus::blocking::connection::Builder;
use zbus::blocking::Connection;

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
        sky_panel::dbus::connect(&self.address.parse().expect("address")).expect("connect")
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The interface of KWin's `KeyboardLayoutDBusInterface` (kwin/src/keyboard_layout.h:80-100).
struct Layouts {
    list: Vec<(String, String, String)>,
    layout: u32,
    switches: Arc<AtomicU32>,
    /// `getLayoutsList` answers with an error (a service that is up but broken)
    broken: bool,
}

#[zbus::interface(name = "org.kde.KeyboardLayouts")]
impl Layouts {
    #[zbus(name = "switchToNextLayout")]
    fn switch_to_next_layout(&mut self) {
        self.switches.fetch_add(1, Ordering::SeqCst);
        self.layout = (self.layout + 1) % self.list.len().max(1) as u32;
    }

    #[zbus(name = "getLayout")]
    fn get_layout(&self) -> u32 {
        self.layout
    }

    #[zbus(name = "getLayoutsList")]
    fn get_layouts_list(&self) -> zbus::fdo::Result<Vec<(String, String, String)>> {
        if self.broken { Err(zbus::fdo::Error::Failed("broken".into())) } else { Ok(self.list.clone()) }
    }
}

fn names(shorts: &[&str]) -> Vec<(String, String, String)> {
    shorts.iter().map(|s| (s.to_string(), s.to_uppercase(), format!("Layout {s}"))).collect()
}

struct Kwin {
    conn: Connection,
    switches: Arc<AtomicU32>,
}

impl Kwin {
    fn start(d: &Daemon, shorts: &[&str], layout: u32) -> Kwin {
        Kwin::start_with(d, shorts, layout, false)
    }

    fn start_with(d: &Daemon, shorts: &[&str], layout: u32, broken: bool) -> Kwin {
        let switches = Arc::new(AtomicU32::new(0));
        let conn = Builder::address(d.address.as_str())
            .unwrap()
            .name(keyboard::NAME)
            .unwrap()
            .serve_at(keyboard::PATH, Layouts { list: names(shorts), layout, switches: switches.clone(), broken })
            .unwrap()
            .build()
            .expect("kwin");
        Kwin { conn, switches }
    }

    fn changed(&self, index: u32) {
        self.conn.object_server().interface::<_, Layouts>(keyboard::PATH).unwrap().get_mut().layout = index;
        self.conn.emit_signal(None::<&str>, keyboard::PATH, keyboard::IFACE, "layoutChanged", &(index,)).unwrap();
    }

    fn list_changed(&self, shorts: &[&str], layout: u32) {
        {
            let iface = self.conn.object_server().interface::<_, Layouts>(keyboard::PATH).unwrap();
            let mut g = iface.get_mut();
            g.list = names(shorts);
            g.layout = layout;
        }
        self.conn.emit_signal(None::<&str>, keyboard::PATH, keyboard::IFACE, "layoutListChanged", &()).unwrap();
    }
}

fn worker(d: &Daemon) -> Receiver<Event> {
    let (tx, rx) = mpsc::channel();
    let address = d.address.clone();
    keyboard::spawn_with(
        move || sky_panel::dbus::connect(&address.parse()?),
        Box::new(move |e| {
            let _ = tx.send(e);
        }),
    )
    .expect("spawn");
    rx
}

/// Apply events to a state until `done` holds or the time is up.
fn pump(rx: &Receiver<Event>, state: &mut State, what: &str, done: impl Fn(&State) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !done(state) {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(left) {
            Ok(e) => {
                state.apply(e);
            }
            Err(_) => panic!("timed out waiting for: {what}; state = {state:?}"),
        }
    }
}

/// Nothing more arrives within `ms` (the quiet check of the "no event" cases); returns what did.
fn drain(rx: &Receiver<Event>, ms: u64) -> Vec<Event> {
    let mut got = Vec::new();
    while let Ok(e) = rx.recv_timeout(Duration::from_millis(ms)) {
        got.push(e);
    }
    got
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

// parity: IND-030 (construction: the service is on the bus, so the list and the index are asked for)
#[test]
fn start_state_is_two_calls_and_a_signal_moves_the_index_at_once() {
    let d = daemon_or_skip!();
    let kwin = Kwin::start(&d, &["us", "ru", "ua"], 1);
    let rx = worker(&d);
    let mut s = State::default();
    pump(&rx, &mut s, "start state", |s| s.short_name() == Some("ru"));
    assert_eq!(s.list(), ["us", "ru", "ua"]);
    kwin.changed(2);
    pump(&rx, &mut s, "layoutChanged", |s| s.short_name() == Some("ua"));
    kwin.changed(0);
    pump(&rx, &mut s, "layoutChanged", |s| s.short_name() == Some("us"));
}

// parity: IND-030 (`layoutListChanged` asks both again: `kxkbrc LayoutList` edited, keyboard plugged)
#[test]
fn a_list_change_asks_for_the_list_and_the_index_again() {
    let d = daemon_or_skip!();
    let kwin = Kwin::start(&d, &["us", "ru"], 0);
    let rx = worker(&d);
    let mut s = State::default();
    pump(&rx, &mut s, "start", |s| s.list().len() == 2);
    kwin.list_changed(&["ua", "us", "ru"], 2);
    pump(&rx, &mut s, "new list", |s| s.list().len() == 3 && s.short_name() == Some("ru"));
    assert_eq!(s.list(), ["ua", "us", "ru"]);
}

// parity: IND-030 (QDBusServiceWatcher WatchForRegistration: the service that is not there yet is picked up when it registers)
#[test]
fn a_service_that_appears_after_the_panel_is_picked_up() {
    let d = daemon_or_skip!();
    let rx = worker(&d);
    let mut s = State::default();
    assert_eq!(drain(&rx, 300), [], "nothing on the bus: nothing asked, nothing shown");
    let _kwin = Kwin::start(&d, &["us", "ru", "ua"], 2);
    pump(&rx, &mut s, "registration", |s| s.short_name() == Some("ua"));
}

// parity: IND-030 (no watch for unregistration: the last values stay; the returning service is asked again)
#[test]
fn the_service_going_away_keeps_the_last_badge_and_its_return_is_asked_again() {
    let d = daemon_or_skip!();
    let kwin = Kwin::start(&d, &["us", "ru", "ua"], 1);
    let rx = worker(&d);
    let mut s = State::default();
    pump(&rx, &mut s, "start", |s| s.short_name() == Some("ru"));
    drop(kwin);
    assert_eq!(drain(&rx, 300), [], "the loss is no event");
    assert_eq!(s.short_name(), Some("ru"), "the last badge stays");
    let _kwin = Kwin::start(&d, &["ru", "us"], 1);
    pump(&rx, &mut s, "return", |s| s.list() == ["ru", "us"] && s.short_name() == Some("us"));
}

// parity: IND-030 (keyboardlayout.cpp:97: an error reply stores the default value, an empty list)
#[test]
fn an_error_reply_gives_an_empty_list_and_index_zero() {
    let d = daemon_or_skip!();
    let _kwin = Kwin::start_with(&d, &["us", "ru"], 1, true);
    let rx = worker(&d);
    let mut s = State::default();
    s.apply(Event::List(vec!["us".into(), "ru".into()]));
    pump(&rx, &mut s, "error reply", |s| s.list().is_empty());
    assert_eq!(s.short_name(), None);
}

// parity: INP-008 (click: `org.kde.keyboard /Layouts switchToNextLayout()`; the badge follows the signal KWin sends)
#[test]
fn the_click_calls_switch_to_next_layout() {
    let d = daemon_or_skip!();
    let kwin = Kwin::start(&d, &["us", "ru", "ua"], 0);
    keyboard::switch_next_on(&d.connect()).expect("call");
    keyboard::switch_next_on(&d.connect()).expect("call");
    assert_eq!(kwin.switches.load(Ordering::SeqCst), 2);
}

// parity: INP-008 (service absent: the call fails, the panel only logs; nothing hangs, nothing panics)
#[test]
fn a_click_without_the_service_is_an_error_not_a_hang() {
    let d = daemon_or_skip!();
    let err = keyboard::switch_next_on(&d.connect()).expect_err("no service");
    assert!(err.to_string().to_lowercase().contains("service") || err.to_string().contains("keyboard"), "{err}");
    // the thread form returns at once and the failure is a log line
    let address = d.address.clone();
    keyboard::switch_to_next_layout_with(move || sky_panel::dbus::connect(&address.parse()?));
}
