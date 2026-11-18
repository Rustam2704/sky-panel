//! Step 2.4b on a real (private) D-Bus daemon: the worker of `dbus::popupstate` (the successor of `sky-popupd`) against stand-ins for the
//! KWin script `sky-popups` (a client calling `org.sky.PopupState /PopupState Set`) and for the indicators (a client reading
//! `org.sky.Genmon.Item.Json` and waiting for `PropertiesChanged`).
//! Covers: the served objects and their signatures (`Set(s)`, property `Json` with the text of `Published::text`), one `PropertiesChanged`
//! per published change, and the name taken in the original's way (flags NONE: queued behind another owner, taken when it leaves).
//! `dbus-daemon` runs on a private socket; the test skips when it is missing.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use sky_panel::dbus::popupstate::{self, Handle, Input, Num, Published};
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

/// The service under test: the panel's side. `rx` carries what the worker hands to the loop.
fn service(d: &Daemon) -> (Handle, Receiver<Input>) {
    let (tx, rx) = mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let address = d.address.clone();
    let handle = popupstate::spawn_with(
        move || sky_panel::dbus::connect(&address.parse()?),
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
    let (handle, rx) = service(&d);
    let client = d.connect();
    wait("the name", || has_owner(&client, popupstate::NAME));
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

// parity: G2-035 (`bus_own_name` with flags NONE: queued behind another owner, taken when it leaves; never steals)
#[test]
fn the_name_is_queued_behind_another_owner_and_taken_when_it_leaves() {
    let d = daemon_or_skip!();
    let squatter = Builder::address(d.address.as_str()).unwrap().name(popupstate::NAME).unwrap().build().expect("squatter");
    let (_handle, rx) = service(&d);
    let client = d.connect();
    // the service's request is queued behind the squatter, not refused and not stealing
    wait("the request is queued", || DBusProxy::new(&client).unwrap().list_queued_owners(popupstate::NAME.try_into().unwrap()).is_ok_and(|q| q.len() == 2));
    let owner = DBusProxy::new(&client).unwrap().get_name_owner(popupstate::NAME.try_into().unwrap()).unwrap();
    assert_eq!(owner.as_str(), squatter.unique_name().unwrap().as_str(), "the old owner keeps the name");
    drop(squatter);
    wait("the name is ours", || DBusProxy::new(&client).unwrap().get_name_owner(popupstate::NAME.try_into().unwrap()).is_ok_and(|o| o.as_str() != ""));
    let rows = r#"[["sky-panel","Wi-Fi","18",10,47,20,300]]"#;
    wait("a Set reaches us", || set_rows(&client, rows).is_ok());
    assert_eq!(next(&rx, "Set"), Input::Set(rows.to_string()));
}
