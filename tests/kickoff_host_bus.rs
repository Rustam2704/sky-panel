//! The launcher host's bus listener against private D-Bus daemons: it lives on the one rule for bus threads (`dbus::listen`), so when
//! its bus goes away it comes back on the bus that is there now (P5-3: the thread used to end for good on the first bus error).
//! No plasmashell stands in: the test watches the name the listener takes in every session, `org.sky.KickoffHost`.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use sky_testbus::TestBus;
use sky_panel::dbus::plasmashell::{self, Config};
use zbus::blocking::fdo::DBusProxy;
use zbus::blocking::Connection;

fn connect(d: &TestBus) -> Connection {
    sky_panel::dbus::connect(&d.address().parse().expect("address")).expect("connect")
}

const NAME: &str = "org.sky.KickoffHost";

/// The name has an owner on this bus: it has one already, or the bus's own signal says that it got one. The signal is subscribed to
/// before the question, so an owner that comes between the two is not missed. The bound only turns a name that never comes into a
/// failure.
fn name_appears(conn: &Connection) -> bool {
    let dbus = DBusProxy::new(conn).expect("proxy");
    let mut changes = dbus.receive_name_owner_changed_with_args(&[(0, NAME)]).expect("the bus takes the subscription");
    if dbus.name_has_owner(NAME.try_into().expect("name")).expect("the bus answers") {
        return true;
    }
    let (tx, owned) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(changes.any(|change| change.args().expect("the signal's arguments").new_owner().is_some()));
    });
    owned.recv_timeout(Duration::from_secs(10)).unwrap_or(false)
}

#[test]
fn the_listener_returns_on_the_bus_that_replaces_its_own() {
    let a = TestBus::start();
    let b = TestBus::start();
    let address = Arc::new(Mutex::new(a.address().to_owned()));
    let for_worker = Arc::clone(&address);
    let (handle, _join) = plasmashell::spawn_with(Config { icon: "/nonexistent/blank.svg".into(), package: None }, move || {
        let current = for_worker.lock().expect("address lock").clone();
        sky_panel::dbus::connect(&current.parse()?)
    })
    .expect("spawn");
    handle.output_added("Virtual-1");

    assert!(name_appears(&connect(&a)), "the listener serves its object on the first bus");
    let on_b = connect(&b);
    *address.lock().expect("address lock") = b.address().to_owned();
    drop(a);
    assert!(name_appears(&on_b), "the listener came back on the second bus");
}
