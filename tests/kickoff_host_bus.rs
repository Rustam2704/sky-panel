//! The launcher host's bus listener against private D-Bus daemons: it lives on the one rule for bus threads (`dbus::listen`), so when
//! its bus goes away it comes back on the bus that is there now (P5-3: the thread used to end for good on the first bus error).
//! No plasmashell stands in: the test watches the name the listener takes in every session, `org.sky.KickoffHost`.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sky_testbus::TestBus;
use sky_panel::dbus::plasmashell::{self, Config};
use zbus::blocking::fdo::DBusProxy;
use zbus::blocking::Connection;

fn connect(d: &TestBus) -> Connection {
    sky_panel::dbus::connect(&d.address().parse().expect("address")).expect("connect")
}

/// The test's own wait (not the panel's): the name has an owner on this bus within five seconds.
fn name_appears(conn: &Connection) -> bool {
    let dbus = DBusProxy::new(conn).expect("proxy");
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if dbus.name_has_owner("org.sky.KickoffHost".try_into().expect("name")).unwrap_or(false) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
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
