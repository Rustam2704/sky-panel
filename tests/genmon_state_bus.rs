//! Step 1.7 on a real (private) D-Bus daemon: the worker of `dbus::genmon_state` against stand-ins for genmond
//! (`org.sky.WallpaperState`, `/org/sky/Genmon/{state,fire}`, property `Json`) and `org.freedesktop.ScreenSaver`.
//! Covers: start state by `Get`, `PropertiesChanged`, `ActiveChanged`, the owner going away and coming back (state-loss),
//! and the ordering rule (a `Get` reply is never overtaken by an older signal). `dbus-daemon` is started on a private socket
//! in a temp dir (not the session bus, no KDE binary); the test is skipped with a message when it is not installed.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use sky_panel::data::state::{Input, StateModel};
use sky_panel::dbus::genmon_state;
use zbus::blocking::connection::Builder;
use zbus::blocking::Connection;
use zbus::zvariant::Value;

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

struct Saver {
    active: bool,
}

#[zbus::interface(name = "org.freedesktop.ScreenSaver")]
impl Saver {
    fn get_active(&self) -> bool {
        self.active
    }
}

/// A stand-in for genmond: owns the name, serves both objects, can change a value and announce it as the original does.
struct FakeGenmon {
    conn: Connection,
}

impl FakeGenmon {
    fn start(d: &Daemon, state: &str, fire: &str) -> FakeGenmon {
        let conn = Builder::address(d.address.as_str())
            .unwrap()
            .name(genmon_state::GENMON_NAME)
            .unwrap()
            .serve_at(genmon_state::STATE_PATH, Item { json: state.into() })
            .unwrap()
            .serve_at(genmon_state::FIRE_PATH, Item { json: fire.into() })
            .unwrap()
            .build()
            .expect("genmon");
        FakeGenmon { conn }
    }

    fn set(&self, path: &str, text: &str) {
        let iface = self.conn.object_server().interface::<_, Item>(path).unwrap();
        iface.get_mut().json = text.to_string();
        let mut changed: HashMap<&str, Value<'_>> = HashMap::new();
        changed.insert("Json", Value::from(text));
        self.conn
            .emit_signal(None::<&str>, path, "org.freedesktop.DBus.Properties", "PropertiesChanged", &(genmon_state::ITEM_IFACE, changed, Vec::<&str>::new()))
            .unwrap();
    }
}

fn saver(d: &Daemon, active: bool) -> Connection {
    Builder::address(d.address.as_str())
        .unwrap()
        .name(genmon_state::SAVER_NAME)
        .unwrap()
        .serve_at(genmon_state::SAVER_PATH, Saver { active })
        .unwrap()
        .build()
        .expect("saver")
}

fn worker(d: &Daemon) -> Receiver<Input> {
    let (tx, rx) = mpsc::channel();
    let address = d.address.clone();
    genmon_state::spawn_with(
        move || sky_panel::dbus::connect(&address.parse()?),
        Box::new(move |i| {
            let _ = tx.send(i);
        }),
    )
    .expect("spawn");
    rx
}

/// Apply inputs to a model until `done` holds or the time is up; returns the model.
fn pump(rx: &Receiver<Input>, model: &mut StateModel, what: &str, done: impl Fn(&StateModel) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !done(model) {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(left) {
            Ok(i) => {
                model.apply(i);
            }
            Err(_) => panic!("timed out waiting for: {what}; model = {model:?}"),
        }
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

#[test]
fn start_state_comes_from_get_and_later_values_from_signals() {
    let d = daemon_or_skip!();
    let genmon = FakeGenmon::start(&d, r#"{"fullscreen_outputs":["DP-1"],"locked":false,"screen_off":false}"#, "/cache/fire/abc\n");
    let _saver = saver(&d, true);
    let rx = worker(&d);
    let mut m = StateModel::new("/h");
    pump(&rx, &mut m, "start state", |m| m.genmond_present() && m.saver_present() && m.locked() && !m.fire_visible("DP-1", None) && m.fire_dir().ends_with("abc"));
    // the lock is released by the signal
    let s = saver_signal(&d, false);
    pump(&rx, &mut m, "unlock", |m| !m.locked());
    drop(s);
    assert!(m.fire_visible("eDP-1", None) && !m.fire_visible("DP-1", None), "fullscreen on DP-1 only");
    // a new state and a new directory arrive as PropertiesChanged
    genmon.set(genmon_state::STATE_PATH, r#"{"fullscreen_outputs":["eDP-1"]}"#);
    genmon.set(genmon_state::FIRE_PATH, "/cache/fire/def");
    pump(&rx, &mut m, "new values", |m| m.fire_visible("DP-1", None) && !m.fire_visible("eDP-1", None) && m.fire_dir().ends_with("def"));
}

/// ScreenSaver's `ActiveChanged` from a client that is not the owner is still a signal on the bus: send it from the owner's
/// connection, as kscreenlocker does.
fn saver_signal(d: &Daemon, active: bool) -> Connection {
    // the stand-in owner is the connection that holds the name; emitting needs it, so look it up by creating a fresh one
    // that takes over the emit role: a plain signal with the right interface/path is all the worker matches
    let c = d.connect();
    c.emit_signal(None::<&str>, genmon_state::SAVER_PATH, genmon_state::SAVER_NAME, "ActiveChanged", &(active,)).unwrap();
    c
}

#[test]
fn state_loss_resets_and_the_returning_owner_is_asked_again() {
    let d = daemon_or_skip!();
    let genmon = FakeGenmon::start(&d, r#"{"fullscreen_outputs":["A","B"],"screen_off":true}"#, "/cache/fire/abc");
    let saver_conn = saver(&d, true);
    let rx = worker(&d);
    let mut m = StateModel::new("/h");
    pump(&rx, &mut m, "start", |m| m.genmond_present() && m.saver_present() && m.locked() && m.json().fullscreen_on("A"));
    // genmond dies (its connection closes): the state is reset, nothing hangs
    drop(genmon);
    pump(&rx, &mut m, "genmond loss", |m| !m.genmond_present() && !m.json().fullscreen_on("A") && !m.json().fullscreen_on("B") && m.fire_dir().ends_with(".local/share/sky-desktop/fire"));
    assert!(m.locked(), "ScreenSaver is a separate owner: the lock stays");
    // ScreenSaver dies: its lock goes with it
    drop(saver_conn);
    pump(&rx, &mut m, "saver loss", |m| !m.saver_present() && !m.locked());
    // both come back with new values: asked again at once, no waiting for a signal
    let _genmon = FakeGenmon::start(&d, r#"{"fullscreen_outputs":["B"]}"#, "/cache/fire/xyz");
    let _saver = saver(&d, true);
    pump(&rx, &mut m, "return", |m| m.genmond_present() && m.saver_present() && m.locked() && !m.json().fullscreen_on("A") && m.json().fullscreen_on("B") && m.fire_dir().ends_with("xyz"));
}

#[test]
fn a_get_reply_is_not_overtaken_by_an_older_signal() {
    // genmond emits 100 values; the worker's start `Get` lands somewhere in the middle: whatever the interleaving, the model
    // must end on the LAST value (a stale queued signal applied after the newer reply would end on an older one)
    let d = daemon_or_skip!();
    let genmon = FakeGenmon::start(&d, r#"{"fullscreen_outputs":["n0"]}"#, "");
    let rx = worker(&d);
    for n in 1..=100 {
        genmon.set(genmon_state::STATE_PATH, &format!(r#"{{"fullscreen_outputs":["n{n}"]}}"#));
    }
    let mut m = StateModel::new("/h");
    pump(&rx, &mut m, "last value", |m| !m.fire_visible("n100", None));
    // everything queued has been applied once the loop is quiet; the last value must still hold
    while let Ok(i) = rx.recv_timeout(Duration::from_millis(300)) {
        m.apply(i);
    }
    assert!(!m.fire_visible("n100", None) && m.fire_visible("n99", None));
}
