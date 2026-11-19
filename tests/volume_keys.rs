//! Step 2.2d, the audio wheel (inventory INP-016, contract C2) on a real private D-Bus daemon: a stand-in for `org.kde.kglobalaccel`
//! `/component/kmix` `org.kde.kglobalaccel.Component.invokeShortcut(s)` records every call. Checks: one call per wheel EVENT
//! (`steps = angleDelta.y / 120`, |steps| 3 is still one call), `increase_volume` for steps > 0 and `decrease_volume` for < 0, nothing
//! for 0, in order, over ONE connection; the service absent is a warning and the next event after it appears works (the connection is
//! opened by the first event and re-opened after a failure). `dbus-daemon` is started on a private socket (not the session bus);
//! a missing daemon fails the test.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sky_testbus::TestBus;
use sky_panel::items::audio::{COMPONENT_IFACE, KGLOBALACCEL, KMIX_PATH, VolumeKeys, invoke_on};
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;

/// `KGlobalAccel`'s `Component` interface as far as the item uses it.
struct Kmix {
    calls: Arc<Mutex<Vec<String>>>,
    count: Arc<AtomicU32>,
}

#[zbus::interface(name = "org.kde.kglobalaccel.Component")]
impl Kmix {
    #[zbus(name = "invokeShortcut")]
    fn invoke_shortcut(&self, name: String) {
        self.calls.lock().unwrap().push(name);
        self.count.fetch_add(1, Ordering::SeqCst);
    }
}

fn serve(d: &TestBus) -> (Connection, Arc<Mutex<Vec<String>>>, Arc<AtomicU32>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let count = Arc::new(AtomicU32::new(0));
    let conn = Builder::address(d.address()).unwrap().name(KGLOBALACCEL).unwrap().serve_at(KMIX_PATH, Kmix { calls: calls.clone(), count: count.clone() }).unwrap().build().expect("kglobalaccel");
    (conn, calls, count)
}

fn keys(d: &TestBus) -> VolumeKeys {
    let address = d.address().to_owned();
    VolumeKeys::start_with(move || sky_panel::dbus::connect(&address.parse()?))
}

fn wait_for(count: &AtomicU32, n: u32) {
    let t = Instant::now();
    while count.load(Ordering::SeqCst) < n {
        assert!(t.elapsed() < Duration::from_secs(5), "only {} calls of {n}", count.load(Ordering::SeqCst));
        std::thread::sleep(Duration::from_millis(5));
    }
}

// parity: INP-016 (one call per wheel event by sign; steps 0 does nothing; the notch count is not used)
#[test]
fn one_call_per_event_by_sign() {
    let d = TestBus::start();
    let (_conn, calls, count) = serve(&d);
    let k = keys(&d);
    k.wheel(1.0);
    k.wheel(-1.0);
    k.wheel(3.0);
    k.wheel(0.0);
    k.wheel(-2.5);
    k.wheel(0.5);
    wait_for(&count, 5);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(count.load(Ordering::SeqCst), 5, "six events, one of them 0 steps: five calls, none per notch");
    assert_eq!(*calls.lock().unwrap(), ["increase_volume", "decrease_volume", "increase_volume", "decrease_volume", "increase_volume"]);
}

// parity: INP-016 (error -> warn only; the next event works once the service is there: the failed connection is not kept)
#[test]
fn a_missing_service_is_a_warning_and_the_next_event_recovers() {
    let d = TestBus::start();
    let k = keys(&d);
    k.wheel(1.0);
    std::thread::sleep(Duration::from_millis(300));
    let (_conn, calls, count) = serve(&d);
    k.wheel(-1.0);
    wait_for(&count, 1);
    assert_eq!(*calls.lock().unwrap(), ["decrease_volume"], "the first event found no service and was dropped, like the QML's warn");
}

// parity: C2 (the call is to org.kde.kglobalaccel /component/kmix, interface Component, method invokeShortcut with one string)
#[test]
fn the_call_goes_to_the_kmix_component() {
    let d = TestBus::start();
    let (_conn, calls, _count) = serve(&d);
    let me = sky_panel::dbus::connect(&d.address().parse().unwrap()).expect("connect");
    invoke_on(&me, "increase_volume").expect("call");
    assert_eq!(*calls.lock().unwrap(), ["increase_volume"]);
    assert_eq!((KGLOBALACCEL, KMIX_PATH, COMPONENT_IFACE), ("org.kde.kglobalaccel", "/component/kmix", "org.kde.kglobalaccel.Component"));
}
