//! Step 2.4b on a real (private) D-Bus daemon: the worker of `dbus::popupstate` (the successor of `sky-popupd`) against stand-ins for the
//! KWin script `sky-popups` (a client calling `org.sky.PopupState /PopupState Set`), for `sky-menud` (`org.sky.Menu` `Close`, the file
//! `sky-menu-open`) and for the indicators (a client reading `org.sky.Genmon.Item.Json` and waiting for `PropertiesChanged`).
//! Covers: the served objects and their signatures (`Set(s)`, property `Json` with the text of `Published::text`), one `PropertiesChanged`
//! per published change and one at start, the open-menu file seen by inotify (create / change / remove / other names ignored), the menu
//! service's presence at start and when it leaves and returns (`NameOwnerChanged`: the `menud-loss` case at bus level), `Close` with no
//! auto-start and no wait (a gone service does not hang the caller), and the name taken in the original's way (flags NONE: queued behind
//! another owner, taken when it leaves). `dbus-daemon` runs on a private socket; the test skips when it is missing.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use sky_panel::dbus::popupstate::{self, Config, Handle, Input, Num, OwnFile, Published};
use zbus::blocking::connection::Builder;
use zbus::blocking::{Connection, MessageIterator, fdo::DBusProxy};
use zbus::message::Type;
use zbus::MatchRule;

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

/// A private runtime directory (the place of `sky-menu-open`).
struct RunDir(std::path::PathBuf);

impl RunDir {
    fn new(tag: &str) -> RunDir {
        let p = std::env::temp_dir().join(format!("popupstate-bus-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        RunDir(p)
    }

    fn file(&self) -> std::path::PathBuf {
        self.0.join(popupstate::OWN_FILE)
    }
}

impl Drop for RunDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `sky-menud`'s bus face: `Close` counted.
struct FakeMenu {
    closes: Arc<AtomicU32>,
}

#[zbus::interface(name = "org.sky.Menu")]
impl FakeMenu {
    #[zbus(name = "Close")]
    fn close(&self) {
        self.closes.fetch_add(1, Ordering::SeqCst);
    }
}

fn menu(d: &Daemon) -> (Connection, Arc<AtomicU32>) {
    let closes = Arc::new(AtomicU32::new(0));
    let conn = Builder::address(d.address.as_str()).unwrap().name(popupstate::MENU_NAME).unwrap().serve_at(popupstate::MENU_PATH, FakeMenu { closes: closes.clone() }).unwrap().build().expect("menu");
    (conn, closes)
}

/// The service under test: the panel's side. `rx` carries what the worker hands to the loop.
fn service(d: &Daemon, dir: &RunDir) -> (Handle, Receiver<Input>) {
    let (tx, rx) = mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let address = d.address.clone();
    let handle = popupstate::spawn_with(
        move || sky_panel::dbus::connect(&address.parse()?),
        Config { runtime_dir: dir.0.clone() },
        Arc::new(move |i| {
            let _ = tx.lock().unwrap().send(i);
        }),
    )
    .expect("spawn");
    (handle, rx)
}

fn has_owner(c: &Connection, name: &str) -> bool {
    DBusProxy::new(c).unwrap().name_has_owner(name.try_into().unwrap()).unwrap()
}

/// Wait until `cond` holds (the service answers in milliseconds; this only bounds the wait).
fn wait(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn next(rx: &Receiver<Input>, what: &str) -> Input {
    rx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| panic!("timed out waiting for: {what}"))
}

fn quiet(rx: &Receiver<Input>) -> Vec<Input> {
    let mut got = Vec::new();
    while let Ok(i) = rx.recv_timeout(Duration::from_millis(300)) {
        got.push(i);
    }
    got
}

/// The start facts the worker hands over, in their order: who owns the menu service, then the file.
fn start_facts(rx: &Receiver<Input>) -> (bool, OwnFile) {
    let Input::MenuOwner { present, initial: true } = next(rx, "start: menu owner") else { panic!("the first fact is the menu service") };
    let Input::Own(file) = next(rx, "start: the file") else { panic!("the second fact is the file") };
    (present, file)
}

fn json_of(c: &Connection) -> String {
    let reply = c
        .call_method(Some(popupstate::NAME), popupstate::ITEM_PATH, Some("org.freedesktop.DBus.Properties"), "Get", &(popupstate::ITEM_IFACE, "Json"))
        .expect("Get Json");
    let v: zbus::zvariant::OwnedValue = reply.body().deserialize().expect("variant");
    String::try_from(v).expect("string")
}

fn set_rows(c: &Connection, rows: &str) -> zbus::Result<()> {
    c.call_method(Some(popupstate::NAME), popupstate::SET_PATH, Some(popupstate::SET_IFACE), "Set", &(rows,))?;
    Ok(())
}

/// A subscription to `PropertiesChanged` of the Json object, taken BEFORE the event it waits for.
struct Changes(MessageIterator);

impl Changes {
    fn new(c: &Connection) -> Changes {
        let rule = MatchRule::builder().msg_type(Type::Signal).path(popupstate::ITEM_PATH).unwrap().interface("org.freedesktop.DBus.Properties").unwrap().member("PropertiesChanged").unwrap().build();
        Changes(MessageIterator::for_match_rule(rule, c, None).expect("subscribe"))
    }

    /// The next `Json` announced (waits).
    fn next(&mut self) -> String {
        let m = self.0.next().expect("a signal").expect("signal");
        let (iface, changed, _invalidated): (String, std::collections::HashMap<String, zbus::zvariant::OwnedValue>, Vec<String>) = m.body().deserialize().expect("body");
        assert_eq!(iface, popupstate::ITEM_IFACE);
        String::try_from(changed.get("Json").expect("Json in the signal").clone()).expect("string")
    }
}

// parity: G2-004, G2-005, G2-009, G2-033, G2-034 (objects, `Set(s)` returns an empty reply, `Get Json` is the current text, the facts reach the loop)
#[test]
fn set_is_served_json_is_readable_and_every_published_change_is_announced() {
    let d = daemon_or_skip!();
    let dir = RunDir::new("serve");
    let (_menu, _closes) = menu(&d);
    let (handle, rx) = service(&d, &dir);
    let client = d.connect();
    wait("the name", || has_owner(&client, popupstate::NAME));
    assert_eq!(start_facts(&rx), (true, OwnFile::Missing));
    assert_eq!(json_of(&client), r#"{"centre": null, "y": null}"#, "never published: the null state");
    let mut changes = Changes::new(&client);
    // the KWin script's call: one string, an empty reply
    let rows = r#"[["org.kde.plasmashell","Wi-Fi","18",1000,47,200,300]]"#;
    set_rows(&client, rows).expect("Set");
    assert_eq!(next(&rx, "Set"), Input::Set(rows.to_string()));
    // the loop decided: the verdict is published, the property follows and the signal carries the same text
    let published = Published { centre: Some(Num::Float(1100.0)), y: Some(Num::Int(47)) };
    handle.publish(&published);
    assert_eq!(changes.next(), r#"{"centre": 1100.0, "y": 47}"#);
    assert_eq!(json_of(&client), r#"{"centre": 1100.0, "y": 47}"#);
    handle.publish(&Published::NONE);
    assert_eq!(changes.next(), r#"{"centre": null, "y": null}"#);
    assert_eq!(json_of(&client), r#"{"centre": null, "y": null}"#);
    // a call with the wrong signature is an error reply, not a fact for the loop
    let wrong = client.call_method(Some(popupstate::NAME), popupstate::SET_PATH, Some(popupstate::SET_IFACE), "Set", &(1_u32,));
    assert!(wrong.is_err());
    assert!(quiet(&rx).is_empty(), "nothing else reached the loop");
}

// parity: G2-036, G2-037 (the runtime directory is watched, only the one file name counts; every kind of event re-reads it)
#[test]
fn the_open_menu_file_is_watched_by_name() {
    let d = daemon_or_skip!();
    let dir = RunDir::new("file");
    let (_menu, _closes) = menu(&d);
    let (_handle, rx) = service(&d, &dir);
    assert_eq!(start_facts(&rx), (true, OwnFile::Missing));
    // another file in the directory: nothing
    std::fs::write(dir.0.join("other"), "1").unwrap();
    assert!(quiet(&rx).is_empty(), "other names are ignored");
    // sky-menud opens a menu: `"<x> <y>"`
    std::fs::write(dir.file(), "2200.0 47.0").unwrap();
    let mut last = None;
    wait("the file is seen", || {
        while let Ok(i) = rx.try_recv() {
            last = Some(i);
        }
        last == Some(Input::Own(OwnFile::Text("2200.0 47.0".into())))
    });
    // replaced in place (a second open with another anchor)
    std::fs::write(dir.file(), "1800.0 47.0").unwrap();
    wait("the file changed", || {
        while let Ok(i) = rx.try_recv() {
            last = Some(i);
        }
        last == Some(Input::Own(OwnFile::Text("1800.0 47.0".into())))
    });
    // closed: removed
    std::fs::remove_file(dir.file()).unwrap();
    wait("the file removed", || {
        while let Ok(i) = rx.try_recv() {
            last = Some(i);
        }
        last == Some(Input::Own(OwnFile::Missing))
    });
}

// a file that is there before the panel starts (a menu that is open, or a stale file of a crash) is the second start fact
#[test]
fn a_file_lying_there_at_start_is_read_once() {
    let d = daemon_or_skip!();
    let dir = RunDir::new("stale");
    std::fs::write(dir.file(), "2200.0 47.0").unwrap();
    let (_menu, _closes) = menu(&d);
    let (_handle, rx) = service(&d, &dir);
    assert_eq!(start_facts(&rx), (true, OwnFile::Text("2200.0 47.0".into())));
}

// BENCH menud-loss at bus level (plan section 5 item 5): the menu service's name goes away and comes back; both are facts, the start
// answer is not a change; Close goes to the owner with no auto-start and never blocks
#[test]
fn the_menu_service_leaving_and_returning_are_facts_and_close_never_blocks() {
    let d = daemon_or_skip!();
    let dir = RunDir::new("menu");
    // no menu service at start
    let (handle, rx) = service(&d, &dir);
    let client = d.connect();
    wait("the name", || has_owner(&client, popupstate::NAME));
    assert_eq!(start_facts(&rx), (false, OwnFile::Missing));
    // Close with nobody to hear it: no panic, no wait (the reply, an error, is dropped by the worker)
    let t = Instant::now();
    handle.close_own_menu();
    assert!(t.elapsed() < Duration::from_millis(200), "the send does not wait for an answer");
    assert!(quiet(&rx).is_empty());
    // the service appears
    let (menu_conn, closes) = menu(&d);
    assert_eq!(next(&rx, "menu appears"), Input::MenuOwner { present: true, initial: false });
    handle.close_own_menu();
    wait("Close arrives", || closes.load(Ordering::SeqCst) == 1);
    // it dies (kill -9 is a closed socket; dropping the connection is the same to the bus)
    drop(menu_conn);
    assert_eq!(next(&rx, "menu gone"), Input::MenuOwner { present: false, initial: false });
    let t = Instant::now();
    handle.close_own_menu();
    assert!(t.elapsed() < Duration::from_millis(200));
    // and returns
    let (_menu2, closes2) = menu(&d);
    assert_eq!(next(&rx, "menu back"), Input::MenuOwner { present: true, initial: false });
    handle.close_own_menu();
    wait("Close arrives again", || closes2.load(Ordering::SeqCst) == 1);
    assert_eq!(closes.load(Ordering::SeqCst), 1, "the dead one got nothing more");
}

// parity: G2-035 (`bus_own_name` with flags NONE: queued behind another owner, taken when it leaves; never steals)
#[test]
fn the_name_is_queued_behind_another_owner_and_taken_when_it_leaves() {
    let d = daemon_or_skip!();
    let dir = RunDir::new("queue");
    let squatter = Builder::address(d.address.as_str()).unwrap().name(popupstate::NAME).unwrap().build().expect("squatter");
    let (_menu, _closes) = menu(&d);
    let (_handle, rx) = service(&d, &dir);
    let client = d.connect();
    // the start facts are asked only after the request for the name returned
    assert_eq!(start_facts(&rx), (true, OwnFile::Missing));
    let owner = DBusProxy::new(&client).unwrap().get_name_owner(popupstate::NAME.try_into().unwrap()).unwrap();
    assert_eq!(owner.as_str(), squatter.unique_name().unwrap().as_str(), "the old owner keeps the name");
    drop(squatter);
    wait("the name is ours", || DBusProxy::new(&client).unwrap().get_name_owner(popupstate::NAME.try_into().unwrap()).is_ok_and(|o| o.as_str() != ""));
    let rows = r#"[["sky-panel","Wi-Fi","18",10,47,20,300]]"#;
    wait("a Set reaches us", || set_rows(&client, rows).is_ok());
    assert_eq!(next(&rx, "Set"), Input::Set(rows.to_string()));
}
