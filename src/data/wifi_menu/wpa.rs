//! wpa_supplicant as a read-only source of one fact: the network refused the password.
//!
//! The owner's system-bus policy lets the panel read `fi.w1.wpa_supplicant1` (Properties `Get`/`GetAll`, `Introspect`, and every
//! signal); no method of wpa_supplicant itself is ever called. Everything here is event driven: the signals of the supplicant and
//! the coming and going of its name; the properties are read only to learn which interface path is which `Ifname`. The questions
//! are sent without waiting and their replies are taken from the same stream as the signals (P5-1: a call that waits while nothing
//! takes messages off the stream stops for good when its queue fills). The worker (`worker.rs`) draws the conclusions; this file
//! only turns the bus into [`NmEvent::Wpa`].
//!
//! What the supplicant emits, wpa_supplicant 2.12:
//! - `PskMismatch`: `events.c:5140-5150` (4-way handshake lost on a new connection with a PSK key, `events.c:5092-5114`), emitted by
//!   `dbus/dbus_new.c:1139-1159`.
//! - `SaePasswordMismatch`: `sme.c:3968-3972`, only when the AP's SAE confirm carries status 15 (`dbus/dbus_new.c:1162-1182`).
//! - `AuthStatusCode`: every authentication frame of the AP is marked (`events.c:6817-6819`, `notify.c:143-149`), whether or not
//!   the value changed (`dbus/dbus_new_helpers.c:859-899` sets a flag, it compares nothing) and sent as
//!   `org.freedesktop.DBus.Properties.PropertiesChanged` after `WPA_DBUS_SEND_PROP_CHANGED_TIMEOUT` (5 ms, `:843`), one signal
//!   for everything marked meanwhile (`:789-840`, `:903+`), then once more as the deprecated `Interface.PropertiesChanged`
//!   (`:737-759`), which is ignored here so that no fact comes twice.
use super::*;
use std::collections::HashMap;
use std::num::NonZeroU32;
use zbus::blocking::Connection;
use zbus::message::{Flags, Message, Type};
use zbus::zvariant::OwnedObjectPath;

pub(super) const WPA: &str = "fi.w1.wpa_supplicant1";
pub(super) const ROOT: &str = "/fi/w1/wpa_supplicant1";
pub(super) const INTERFACE: &str = "fi.w1.wpa_supplicant1.Interface";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BUS: &str = "org.freedesktop.DBus";

/// Facts of one interface that wait for its name; beyond this the oldest is dropped.
const WAITING_MAX: usize = 32;

/// Listens for as long as the model takes the facts; the life of the connection is the crate's rule ([`crate::dbus::listen`]):
/// a connection taken away is made again. A refusal of the supplicant (no policy, not running) is one journal line, the listener
/// stays and the source is quiet until it answers.
pub(super) fn listen(connect: impl Fn() -> zbus::Result<Connection>, events: &mpsc::Sender<NmEvent>) {
    let mut reported = false;
    // nothing to tell the model when a session ends: it rests on no state of this source
    crate::dbus::listen("wifi-menu-wpa", connect, |conn, live| session(&conn, live, events, &mut reported), |_| {});
}

/// A `Get` that was sent and not answered yet.
enum Question {
    Interfaces,
    Ifname(String),
}

/// Interface paths of wpa_supplicant and their `Ifname`, as far as one session knows them.
struct Names<'a> {
    conn: &'a Connection,
    by_path: HashMap<String, String>,
    /// the questions on the way, by the serial their reply will carry
    asked: HashMap<NonZeroU32, Question>,
    /// paths whose `Ifname` is asked, each with the facts that came meanwhile
    waiting: HashMap<String, Vec<WpaFact>>,
    reported: &'a mut bool,
}

impl Names<'_> {
    fn ask(&mut self, question: Question) -> zbus::Result<()> {
        let (path, interface, name) = match &question {
            Question::Interfaces => (ROOT, WPA, "Interfaces"),
            Question::Ifname(path) => (path.as_str(), INTERFACE, "Ifname"),
        };
        // the panel only listens: its question must not start the supplicant
        let msg = Message::method_call(path, "Get")?.destination(WPA)?.interface(PROPERTIES)?.with_flags(Flags::NoAutoStart)?.build(&(interface, name))?;
        self.conn.send(&msg)?;
        self.asked.insert(msg.primary_header().serial_num(), question);
        Ok(())
    }

    /// Said once: the policy is not installed, or wpa_supplicant is not running (it may come later).
    fn failed(&mut self, error: &str) {
        if !*self.reported {
            *self.reported = true;
            crate::log::warn("wifi-menu", &[("state", "wpa-source-unavailable"), ("error", error)]);
        }
    }

    /// Ask for the name of `path`, once per path and not once per signal.
    fn learn(&mut self, path: &str) -> zbus::Result<()> {
        if !self.by_path.contains_key(path) && !self.waiting.contains_key(path) {
            self.ask(Question::Ifname(path.to_string()))?;
            self.waiting.insert(path.to_string(), Vec::new());
        }
        Ok(())
    }

    /// A fact of `path`: out at once under a known name, otherwise in line behind the question about it.
    fn fact(&mut self, path: &str, fact: WpaFact, out: &mut Vec<(String, WpaFact)>) -> zbus::Result<()> {
        if let Some(name) = self.by_path.get(path) {
            out.push((name.clone(), fact));
            return Ok(());
        }
        self.learn(path)?;
        if let Some(queue) = self.waiting.get_mut(path) {
            if queue.len() == WAITING_MAX {
                queue.remove(0);
            }
            queue.push(fact);
        }
        Ok(())
    }

    fn named(&mut self, path: String, name: String, out: &mut Vec<(String, WpaFact)>) {
        self.asked.retain(|_, q| !matches!(q, Question::Ifname(p) if *p == path));
        out.extend(self.waiting.remove(&path).into_iter().flatten().map(|fact| (name.clone(), fact)));
        self.by_path.insert(path, name);
    }

    /// The interface is gone: its name, the question about it and what waited for the answer go with it.
    fn removed(&mut self, path: &str) {
        self.by_path.remove(path);
        self.asked.retain(|_, q| !matches!(q, Question::Ifname(p) if p == path));
        if self.waiting.remove(path).is_some_and(|queue| !queue.is_empty()) {
            self.failed("the interface was removed before its name was known");
        }
    }

    /// The supplicant's name changed hands: nothing of the former owner holds, its late replies included.
    fn forget(&mut self) {
        self.by_path.clear();
        self.asked.clear();
        if std::mem::take(&mut self.waiting).values().any(|queue| !queue.is_empty()) {
            self.failed("the service left before an interface name was known");
        }
    }

    fn reply(&mut self, msg: &Message, out: &mut Vec<(String, WpaFact)>) -> zbus::Result<()> {
        let header = msg.header();
        let Some(question) = header.reply_serial().and_then(|serial| self.asked.remove(&serial)) else { return Ok(()) };
        let answer = match header.message_type() {
            Type::Error => Err(zbus::Error::from(msg.clone())),
            _ => msg.body().deserialize::<OwnedValue>(),
        };
        match question {
            Question::Interfaces => match answer.and_then(|v| Vec::<OwnedObjectPath>::try_from(v).map_err(zbus::Error::from)) {
                Ok(paths) => {
                    for path in paths {
                        self.learn(path.as_str())?;
                    }
                }
                Err(error) => self.failed(&error.to_string()),
            },
            Question::Ifname(path) => match answer.and_then(|v| String::try_from(v).map_err(zbus::Error::from)) {
                Ok(name) => self.named(path, name, out),
                Err(error) => {
                    self.waiting.remove(&path);
                    self.failed(&error.to_string());
                }
            },
        }
        Ok(())
    }

    fn signal(&mut self, msg: &Message, out: &mut Vec<(String, WpaFact)>) -> zbus::Result<()> {
        let header = msg.header();
        let (Some(interface), Some(member)) = (header.interface().map(|i| i.as_str()), header.member().map(|m| m.as_str())) else { return Ok(()) };
        let path = header.path().map_or("", |p| p.as_str());
        let body = msg.body();
        match (interface, member) {
            (BUS, "NameOwnerChanged") => {
                if let Ok((_, _, owner)) = body.deserialize::<(String, String, String)>() {
                    // wpa_supplicant (re)started: its interfaces are read again; stopped: none is left
                    self.forget();
                    if !owner.is_empty() {
                        self.ask(Question::Interfaces)?;
                    }
                }
            }
            (WPA, "InterfaceAdded") => {
                if let Ok((added, props)) = body.deserialize::<(OwnedObjectPath, HashMap<String, OwnedValue>)>() {
                    match props.get("Ifname").and_then(|v| v.try_clone().ok()).and_then(|v| String::try_from(v).ok()) {
                        Some(name) => self.named(added.to_string(), name, out),
                        None => self.learn(added.as_str())?,
                    }
                }
            }
            (WPA, "InterfaceRemoved") => {
                if let Ok(removed) = body.deserialize::<(OwnedObjectPath,)>() {
                    self.removed(removed.0.as_str());
                }
            }
            (INTERFACE, "PskMismatch") => self.fact(path, WpaFact::PskMismatch, out)?,
            (INTERFACE, "SaePasswordMismatch") => self.fact(path, WpaFact::SaePasswordMismatch, out)?,
            (PROPERTIES, "PropertiesChanged") => {
                if let Ok((changed_interface, changed, _)) = body.deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
                    && changed_interface == INTERFACE
                {
                    // one signal carries what was marked within 5 ms: the AP's answer comes before the state it caused
                    if let Some(code) = changed.get("AuthStatusCode").and_then(|v| v.try_clone().ok()).and_then(|v| i32::try_from(v).ok()) {
                        self.fact(path, WpaFact::AuthStatus(code), out)?;
                    }
                    if let Some(state) = changed.get("State").and_then(|v| v.try_clone().ok()).and_then(|v| String::try_from(v).ok()) {
                        self.fact(path, WpaFact::State(state), out)?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn session(conn: &Connection, live: &crate::dbus::Live, events: &mpsc::Sender<NmEvent>, reported: &mut bool) -> zbus::Result<()> {
    use zbus::MatchRule;
    let dbus = zbus::blocking::fdo::DBusProxy::new(conn)?;
    // subscribe first, then listen, then ask for the names: nothing that happens between them is lost
    dbus.add_match_rule(MatchRule::builder().msg_type(Type::Signal).sender(WPA)?.build().to_owned())?;
    dbus.add_match_rule(MatchRule::builder().msg_type(Type::Signal).sender(BUS)?.interface(BUS)?.member("NameOwnerChanged")?.path("/org/freedesktop/DBus")?.add_arg(WPA)?.build().to_owned())?;
    let messages = live.messages(conn);
    let mut names = Names { conn, by_path: HashMap::new(), asked: HashMap::new(), waiting: HashMap::new(), reported };
    names.ask(Question::Interfaces)?;
    for msg in messages {
        let mut facts: Vec<(String, WpaFact)> = Vec::new();
        match msg.header().message_type() {
            Type::Signal => names.signal(&msg, &mut facts)?,
            Type::MethodReturn | Type::Error => names.reply(&msg, &mut facts)?,
            Type::MethodCall => {}
        }
        for (ifname, fact) in facts {
            if events.send(NmEvent::Wpa { ifname, fact }).is_err() {
                live.owner_gone();
                return Ok(());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sky_testbus::TestBus;
    use std::time::Duration;
    use zbus::zvariant::{ObjectPath, Value};

    const IFACE_PATH: &str = "/fi/w1/wpa_supplicant1/Interfaces/0";

    /// The read-only part of wpa_supplicant's objects, as the real one answers `Get`: `Interfaces` of the root, `Ifname` of an interface.
    struct Root;
    #[zbus::interface(name = "fi.w1.wpa_supplicant1")]
    impl Root {
        #[zbus(property)]
        fn interfaces(&self) -> Vec<ObjectPath<'static>> {
            vec![ObjectPath::try_from(IFACE_PATH).unwrap()]
        }
    }
    struct Wlan;
    #[zbus::interface(name = "fi.w1.wpa_supplicant1.Interface")]
    impl Wlan {
        #[zbus(property)]
        fn ifname(&self) -> String {
            "wlan0".into()
        }
    }

    fn changed(conn: &Connection, interface: &str, props: Vec<(&str, Value<'_>)>) {
        let dict: HashMap<&str, Value<'_>> = props.into_iter().collect();
        conn.emit_signal(None::<&str>, IFACE_PATH, PROPERTIES, "PropertiesChanged", &(interface, dict, Vec::<String>::new())).unwrap();
    }

    fn listener(daemon: &TestBus) -> (mpsc::Receiver<NmEvent>, std::thread::JoinHandle<()>) {
        let address = daemon.address().to_string();
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::spawn(move || listen(|| crate::dbus::connect_with_timeout(&address.parse()?, Duration::from_secs(2)), &tx));
        (rx, handle)
    }

    fn fact(rx: &mpsc::Receiver<NmEvent>, what: &str) -> (String, WpaFact) {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(NmEvent::Wpa { ifname, fact }) => (ifname, fact),
            other => panic!("no fact: {what}: {other:?}"),
        }
    }

    /// The source tells what wpa_supplicant emits and nothing else: signals and property changes of the interface, named by their
    /// `Ifname`, the answer of the AP before the state it caused, the deprecated duplicate signal not at all.
    #[test]
    fn a_fake_wpa_supplicant_is_heard_by_interface_name() {
        let daemon = TestBus::start();
        let supplicant = crate::dbus::connect(&daemon.address().parse().unwrap()).unwrap();
        supplicant.object_server().at(ROOT, Root).unwrap();
        supplicant.object_server().at(IFACE_PATH, Wlan).unwrap();
        supplicant.request_name(WPA).unwrap();
        let (rx, handle) = listener(&daemon);
        // the listener subscribes on a thread of its own: the first signal that gets through shows it is listening
        loop {
            supplicant.emit_signal(None::<&str>, IFACE_PATH, INTERFACE, "PskMismatch", &()).unwrap();
            if let Ok(NmEvent::Wpa { .. }) = rx.recv_timeout(Duration::from_millis(50)) {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
        while rx.try_recv().is_ok() {}
        supplicant.emit_signal(None::<&str>, IFACE_PATH, INTERFACE, "SaePasswordMismatch", &()).unwrap();
        assert_eq!(fact(&rx, "SaePasswordMismatch"), ("wlan0".into(), WpaFact::SaePasswordMismatch));
        changed(&supplicant, INTERFACE, vec![("AuthStatusCode", Value::from(0i32))]);
        assert_eq!(fact(&rx, "commit accepted"), ("wlan0".into(), WpaFact::AuthStatus(0)));
        changed(&supplicant, INTERFACE, vec![("State", Value::from("disconnected")), ("AuthStatusCode", Value::from(1i32))]);
        assert_eq!(fact(&rx, "confirm rejected"), ("wlan0".into(), WpaFact::AuthStatus(1)));
        assert_eq!(fact(&rx, "state"), ("wlan0".into(), WpaFact::State("disconnected".into())));
        // other objects' properties, other properties and the deprecated duplicate are not facts
        changed(&supplicant, "fi.w1.wpa_supplicant1.BSS", vec![("Signal", Value::from(-40i16))]);
        supplicant.emit_signal(None::<&str>, IFACE_PATH, INTERFACE, "PropertiesChanged", &(HashMap::from([("AuthStatusCode", Value::from(7i32))]),)).unwrap();
        changed(&supplicant, INTERFACE, vec![("Scanning", Value::from(true))]);
        supplicant.emit_signal(None::<&str>, IFACE_PATH, INTERFACE, "PskMismatch", &()).unwrap();
        assert_eq!(fact(&rx, "only the real one"), ("wlan0".into(), WpaFact::PskMismatch));
        drop(daemon);
        handle.join().unwrap();
    }

    /// An interface that appears later is named from the signal that announces it.
    #[test]
    fn an_interface_that_appears_later_is_named_by_its_announcement() {
        let daemon = TestBus::start();
        let supplicant = crate::dbus::connect(&daemon.address().parse().unwrap()).unwrap();
        // a supplicant with no object to show answers `Get` with an error: the announcement names the interface
        supplicant.object_server().at("/unrelated", Wlan).unwrap();
        supplicant.request_name(WPA).unwrap();
        let (rx, handle) = listener(&daemon);
        let props: HashMap<&str, Value<'_>> = HashMap::from([("Ifname", Value::from("wlan7"))]);
        loop {
            supplicant.emit_signal(None::<&str>, ROOT, WPA, "InterfaceAdded", &(ObjectPath::try_from("/fi/w1/wpa_supplicant1/Interfaces/7").unwrap(), props.clone())).unwrap();
            supplicant.emit_signal(None::<&str>, "/fi/w1/wpa_supplicant1/Interfaces/7", INTERFACE, "PskMismatch", &()).unwrap();
            if let Ok(NmEvent::Wpa { ifname, fact }) = rx.recv_timeout(Duration::from_millis(50)) {
                assert_eq!((ifname.as_str(), fact), ("wlan7", WpaFact::PskMismatch));
                break;
            }
        }
        drop(daemon);
        handle.join().unwrap();
    }

    /// No wpa_supplicant on the bus (or no policy for the panel): no event, no panic, the thread just waits and ends with the bus.
    #[test]
    fn without_wpa_supplicant_the_source_is_silent() {
        let daemon = TestBus::start();
        let (rx, handle) = listener(&daemon);
        std::thread::sleep(Duration::from_millis(300));
        assert!(rx.try_recv().is_err());
        assert!(!handle.is_finished(), "the source waits for wpa_supplicant to appear");
        drop(daemon);
        handle.join().unwrap();
    }

    /// A supplicant that answers only when the test says so: it holds the name and hands the calls it gets to the test.
    struct Manual {
        conn: Connection,
        calls: mpsc::Receiver<Message>,
    }

    impl Manual {
        fn start(daemon: &TestBus) -> Manual {
            let conn = crate::dbus::connect(&daemon.address().parse().unwrap()).unwrap();
            let stream = zbus::blocking::MessageIterator::from(&conn);
            let (tx, calls) = mpsc::channel();
            std::thread::spawn(move || {
                for msg in stream.map_while(Result::ok) {
                    if msg.header().message_type() == Type::MethodCall && tx.send(msg).is_err() {
                        break;
                    }
                }
            });
            conn.request_name(WPA).unwrap();
            Manual { conn, calls }
        }

        /// The next `Get`, which must be for `property`.
        fn asked(&self, property: &str) -> Message {
            let call = self.calls.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|e| panic!("no question about {property}: {e}"));
            assert_eq!(call.body().deserialize::<(String, String)>().unwrap().1, property);
            call
        }

        fn answer(&self, call: &Message, value: Value<'_>) {
            self.conn.reply(&call.header(), &value).unwrap();
        }

        fn mismatch(&self) {
            self.conn.emit_signal(None::<&str>, IFACE_PATH, INTERFACE, "PskMismatch", &()).unwrap();
        }
    }

    /// Hundreds of signals before the name is answered do not hold the answer back: nothing waits inside the stream (P5-1).
    #[test]
    fn a_burst_before_the_name_is_answered_loses_nothing() {
        let daemon = TestBus::start();
        let supplicant = Manual::start(&daemon);
        let (rx, handle) = listener(&daemon);
        let interfaces = supplicant.asked("Interfaces");
        let started = std::time::Instant::now();
        for i in 0..200 {
            changed(&supplicant.conn, "fi.w1.wpa_supplicant1.BSS", vec![("Signal", Value::from(-40i16))]);
            if i == 100 {
                supplicant.mismatch();
            }
        }
        supplicant.answer(&interfaces, Value::from(vec![ObjectPath::try_from(IFACE_PATH).unwrap()]));
        supplicant.answer(&supplicant.asked("Ifname"), Value::from("wlan0"));
        assert_eq!(fact(&rx, "PskMismatch in a burst"), ("wlan0".into(), WpaFact::PskMismatch));
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        drop(daemon);
        handle.join().unwrap();
    }

    /// Facts that came before the name are told in their order after one question.
    #[test]
    fn facts_that_wait_for_the_name_keep_their_order() {
        let daemon = TestBus::start();
        let supplicant = Manual::start(&daemon);
        let (rx, handle) = listener(&daemon);
        supplicant.asked("Interfaces");
        changed(&supplicant.conn, INTERFACE, vec![("AuthStatusCode", Value::from(0i32))]);
        changed(&supplicant.conn, INTERFACE, vec![("State", Value::from("associating"))]);
        supplicant.mismatch();
        let ifname = supplicant.asked("Ifname");
        assert!(supplicant.calls.recv_timeout(Duration::from_millis(200)).is_err(), "one question per path");
        supplicant.answer(&ifname, Value::from("wlan0"));
        for wanted in [WpaFact::AuthStatus(0), WpaFact::State("associating".into()), WpaFact::PskMismatch] {
            assert_eq!(fact(&rx, "queued"), ("wlan0".into(), wanted));
        }
        drop(daemon);
        handle.join().unwrap();
    }

    /// The server closes the listener's connection while the bus lives on: the listener comes back and hears the next signal.
    #[test]
    fn a_closed_connection_is_made_again() {
        let daemon = TestBus::start();
        let supplicant = Manual::start(&daemon);
        let address = daemon.address().to_string();
        let made = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Connection>::new()));
        let kept = made.clone();
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            let connect = || {
                let conn = crate::dbus::connect_with_timeout(&address.parse()?, Duration::from_secs(2))?;
                kept.lock().unwrap().push(conn.clone());
                Ok(conn)
            };
            listen(connect, &tx)
        });
        supplicant.asked("Interfaces");
        let first = made.lock().unwrap().remove(0);
        first.close().unwrap();
        // the new session asks from the start
        supplicant.asked("Interfaces");
        supplicant.mismatch();
        supplicant.answer(&supplicant.asked("Ifname"), Value::from("wlan0"));
        assert_eq!(fact(&rx, "after the reconnect"), ("wlan0".into(), WpaFact::PskMismatch));
        made.lock().unwrap().clear();
        drop(daemon);
        handle.join().unwrap();
    }

    /// A restarted supplicant is asked again; a late reply of the former one names nothing.
    #[test]
    fn a_restarted_supplicant_is_asked_again() {
        let daemon = TestBus::start();
        let former = Manual::start(&daemon);
        let (rx, handle) = listener(&daemon);
        former.asked("Interfaces");
        former.mismatch();
        let late = former.asked("Ifname");
        former.conn.release_name(WPA).unwrap();
        let next = Manual::start(&daemon);
        next.asked("Interfaces");
        former.answer(&late, Value::from("stale"));
        next.mismatch();
        next.answer(&next.asked("Ifname"), Value::from("wlan1"));
        assert_eq!(fact(&rx, "from the new owner"), ("wlan1".into(), WpaFact::PskMismatch));
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err(), "the former owner's fact is dropped");
        drop(daemon);
        handle.join().unwrap();
    }
}
