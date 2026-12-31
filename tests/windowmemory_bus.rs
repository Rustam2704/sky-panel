//! Step 3.5 on a real (private) D-Bus daemon: the worker of `dbus::windowmemory` against a stand-in for `memory-helper.py`
//! (`org.sky.WindowMemory`: `/org/sky/Genmon/desktops` property `Json`, `/Memory` method `QueueSwitch(s, d)`).
//! Covers: the start state by `Get`, `PropertiesChanged`, a click arriving as `QueueSwitch(<real output name>, <number as a double>)`,
//! a failing `QueueSwitch` (no panic, the worker lives on), the helper going away and a new one being asked again, and the ordering
//! rule (a `Get` reply does not replace the value of a newer signal). `dbus-daemon` runs on a private socket; a missing daemon fails the test.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sky_testbus::TestBus;
use sky_panel::data::desktops::{active_cell, Desktops};
use sky_panel::dbus::windowmemory::{self, Client, Event};
use zbus::blocking::connection::Builder;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type;
use zbus::zvariant::Value;

/// The bound of every wait for an event: a guard against a hang, never a part of what a test asserts.
const GUARD: Duration = Duration::from_secs(5);

struct Item {
    json: String,
    /// told each time the property is read (only the worker's `Get` reads it), for the test that listens
    read: Option<Sender<()>>,
}

#[zbus::interface(name = "org.sky.Genmon.Item")]
impl Item {
    #[zbus(property)]
    fn json(&self) -> String {
        if let Some(read) = &self.read {
            let _ = read.send(());
        }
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
    fn start(d: &TestBus, json: &str, fail: bool) -> FakeHelper {
        FakeHelper::serve(d, Item { json: json.into(), read: None }, fail)
    }

    /// A helper that also tells when its property is read.
    fn start_telling_reads(d: &TestBus, json: &str) -> (FakeHelper, Receiver<()>) {
        let (read, reads) = mpsc::channel();
        (FakeHelper::serve(d, Item { json: json.into(), read: Some(read) }, false), reads)
    }

    fn serve(d: &TestBus, item: Item, fail: bool) -> FakeHelper {
        let memory = Memory { switches: Arc::default(), fail };
        let conn = Builder::address(d.address())
            .unwrap()
            .name(windowmemory::NAME)
            .unwrap()
            .serve_at(windowmemory::DESKTOPS_PATH, item)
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
        signal_json(&self.conn, text);
    }
}

/// `PropertiesChanged` of the desktops with the value `text`, sent on the helper's connection.
fn signal_json(conn: &Connection, text: &str) {
    let mut changed: HashMap<&str, Value<'_>> = HashMap::new();
    changed.insert("Json", Value::from(text));
    conn.emit_signal(None::<&str>, windowmemory::DESKTOPS_PATH, "org.freedesktop.DBus.Properties", "PropertiesChanged", &(windowmemory::ITEM_IFACE, changed, Vec::<&str>::new()))
        .unwrap();
}

fn worker(d: &TestBus) -> (Client, Receiver<Event>) {
    let (tx, rx) = mpsc::channel();
    let address = d.address().to_owned();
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

// parity: STR-005 parity: INP-025
#[test]
fn the_start_value_comes_from_get_a_click_goes_out_as_queue_switch_with_the_real_output() {
    let d = TestBus::start();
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
    let d = TestBus::start();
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
    let d = TestBus::start();
    // no helper yet: the Get fails (nobody can be activated here); the worker survives and says so
    let (client, rx) = worker(&d);
    // the worker is up when it has heard that nobody owns the name (its answer to the first question, sent before its `Get`)
    loop {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Event::Owner(false)) => break,
            Ok(_) => {}
            Err(_) => panic!("the worker did not report that the helper is absent"),
        }
    }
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
    // the new helper's value, whatever the old one's answers still queued before it (the bus orders them, the test cannot)
    let t = loop {
        let t = next_desktops(&rx, "Get after the restart");
        if t.contains(r#""A":6"#) {
            break t;
        }
    };
    assert_eq!(active_cell(&Desktops::parse(&t), "A", 6, Some(0)), Some(5));
    client.queue_switch("A", 2).expect("send");
    wait_for("QueueSwitch to the new helper", || (!helper2.memory.switches.lock().unwrap().is_empty()).then_some(()));
}

/// 100 values in a row while the reply to the worker's `Get` is on its way: every value is shown once, in the order they were set, and the
/// value of the reply, read before the first of them, is shown before them or not at all.
// parity: STR-005
#[test]
fn a_get_reply_is_never_overtaken_by_an_older_signal() {
    let value = |n: u32| format!(r#"{{"current":{{"A":{n}}}}}"#);
    let (old, mark) = (value(0), value(101));
    let d = TestBus::start();
    let (helper, reads) = FakeHelper::start_telling_reads(&d, &old);
    let (_client, rx) = worker(&d);
    // The worker subscribes before it asks: once its `Get` has read the property it hears every signal that follows. The reply is on
    // its way from here on, sent or not yet sent.
    reads.recv_timeout(GUARD).expect("the worker's Get reads the property");
    for n in 1..=100 {
        helper.set(&value(n));
    }
    helper.set(&mark);
    let mut shown = Vec::new();
    while shown.last() != Some(&mark) {
        shown.push(next_desktops(&rx, "the values up to the mark"));
    }
    // the bus puts everything the helper sent before the loss of its name, so a late reply would come before `Owner(false)`
    drop(helper);
    loop {
        match rx.recv_timeout(GUARD).expect("the helper's loss is reported") {
            Event::Owner(false) => break,
            Event::Owner(true) => {}
            Event::Desktops(late) => panic!("shown after the last value set: {late}"),
        }
    }
    if shown.first() == Some(&old) {
        shown.remove(0);
    }
    let set: Vec<String> = (1..=101).map(value).collect();
    assert_eq!(shown, set, "each value set, once and in its order");
}

/// A service reads the value of a `Get` at one moment and sends the reply at a later one; a change made in between is signalled before
/// the reply leaves. The helper here is made by hand, without zbus's object server (nothing answers a call but this test), so that this
/// order is certain: at the worker's `Get` one connection sends the signal of the newer value, the reply with the older one, and the
/// signal of a last value that ends the reading.
#[test]
fn a_get_reply_older_than_a_signal_sent_before_it_is_not_shown() {
    const OLD: &str = r#"{"current":{"A":1}}"#;
    const NEW: &str = r#"{"current":{"A":2}}"#;
    const MARK: &str = r#"{"current":{"A":3}}"#;
    let d = TestBus::start();
    let conn = Builder::address(d.address()).unwrap().name(windowmemory::NAME).unwrap().build().expect("helper");
    // before the worker starts: the iterator sees only what comes after it was made
    let calls = MessageIterator::from(&conn);
    let answering = std::thread::spawn(move || {
        for msg in calls {
            let msg = msg.expect("a message of the helper's connection");
            let header = msg.header();
            if header.message_type() == Type::MethodCall && header.member().is_some_and(|m| m.as_str() == "Get") {
                signal_json(&conn, NEW);
                conn.reply(&header, &Value::from(OLD)).expect("the reply to the Get");
                signal_json(&conn, MARK);
                // the connection goes back to the test, which keeps the name owned until it has read everything
                return conn;
            }
        }
        panic!("the helper's connection ended before the worker's Get");
    });
    let (_client, rx) = worker(&d);
    let mut shown = Vec::new();
    while shown.last().is_none_or(|t| t != MARK) {
        shown.push(next_desktops(&rx, "the values up to the mark"));
    }
    assert_eq!(shown, [NEW, MARK], "the reply's value is older than the one shown before it");
    drop(answering.join().expect("the answering thread"));
}
