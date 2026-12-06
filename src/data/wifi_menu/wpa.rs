//! wpa_supplicant as a read-only source of one fact: the network refused the password.
//!
//! The owner's system-bus policy lets the panel read `fi.w1.wpa_supplicant1` (Properties `Get`/`GetAll`, `Introspect`, and every
//! signal); no method of wpa_supplicant itself is ever called. Everything here is event driven: the signals of the supplicant and
//! the coming and going of its name; the properties are read only to learn which interface path is which `Ifname`. The worker
//! (`worker.rs`) draws the conclusions; this file only turns the bus into [`NmEvent::Wpa`].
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
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::OwnedObjectPath;

pub(super) const WPA: &str = "fi.w1.wpa_supplicant1";
pub(super) const ROOT: &str = "/fi/w1/wpa_supplicant1";
pub(super) const INTERFACE: &str = "fi.w1.wpa_supplicant1.Interface";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BUS: &str = "org.freedesktop.DBus";

/// Listens until the stream of the bus ends or the model is gone; never reconnects (the model's other listener reports a lost bus,
/// and without the policy there is nothing to wait for). A refusal of the bus is one journal line, then the source stays quiet.
pub(super) fn listen(connect: impl Fn() -> zbus::Result<Connection>, events: &mpsc::Sender<NmEvent>) {
    let mut reported = false;
    let outcome = connect().and_then(|conn| session(&conn, events, &mut reported));
    if let Err(error) = outcome
        && !reported
    {
        crate::log::warn("wifi-menu", &[("state", "wpa-source-unavailable"), ("error", &error.to_string())]);
    }
}

/// Interface paths of wpa_supplicant and their `Ifname`.
struct Names<'a> {
    conn: &'a Connection,
    by_path: HashMap<String, String>,
    reported: &'a mut bool,
}

impl Names<'_> {
    fn get(&self, path: &str, interface: &str, name: &str) -> zbus::Result<OwnedValue> {
        Proxy::new(self.conn, WPA, path, PROPERTIES)?.call("Get", &(interface, name))
    }

    /// Said once: the policy is not installed, or wpa_supplicant is not running (it may come later).
    fn failed(&mut self, error: &zbus::Error) {
        if !*self.reported {
            *self.reported = true;
            crate::log::warn("wifi-menu", &[("state", "wpa-source-unavailable"), ("error", &error.to_string())]);
        }
    }

    fn load(&mut self) {
        self.by_path.clear();
        let paths = self.get(ROOT, WPA, "Interfaces").and_then(|v| Vec::<OwnedObjectPath>::try_from(v).map_err(zbus::Error::from));
        match paths {
            Ok(paths) => {
                for path in paths {
                    self.ifname(path.as_str());
                }
            }
            Err(error) => self.failed(&error),
        }
    }

    fn ifname(&mut self, path: &str) -> Option<String> {
        if let Some(known) = self.by_path.get(path) {
            return Some(known.clone());
        }
        match self.get(path, INTERFACE, "Ifname").and_then(|v| String::try_from(v).map_err(zbus::Error::from)) {
            Ok(name) => {
                self.by_path.insert(path.to_string(), name.clone());
                Some(name)
            }
            Err(error) => {
                self.failed(&error);
                None
            }
        }
    }
}

fn session(conn: &Connection, events: &mpsc::Sender<NmEvent>, reported: &mut bool) -> zbus::Result<()> {
    use zbus::message::Type;
    use zbus::MatchRule;
    let dbus = zbus::blocking::fdo::DBusProxy::new(conn)?;
    // subscribe first, then listen, then read the names: nothing that happens between them is lost
    dbus.add_match_rule(MatchRule::builder().msg_type(Type::Signal).sender(WPA)?.build().to_owned())?;
    dbus.add_match_rule(MatchRule::builder().msg_type(Type::Signal).sender(BUS)?.interface(BUS)?.member("NameOwnerChanged")?.path("/org/freedesktop/DBus")?.add_arg(WPA)?.build().to_owned())?;
    let mut stream = zbus::blocking::MessageIterator::from(conn);
    let mut names = Names { conn, by_path: HashMap::new(), reported };
    names.load();
    while let Some(next) = stream.next() {
        let msg = match next {
            Ok(msg) => msg,
            Err(zbus::Error::InputOutput(_)) => return Ok(()),
            Err(_) => continue,
        };
        let header = msg.header();
        if header.message_type() != Type::Signal {
            continue;
        }
        let (Some(interface), Some(member)) = (header.interface().map(|i| i.as_str().to_string()), header.member().map(|m| m.as_str().to_string())) else { continue };
        let path = header.path().map(ToString::to_string).unwrap_or_default();
        let body = msg.body();
        let mut facts: Vec<(String, WpaFact)> = Vec::new();
        match (interface.as_str(), member.as_str()) {
            (BUS, "NameOwnerChanged") => match body.deserialize::<(String, String, String)>() {
                // wpa_supplicant (re)started: its interfaces are read again; stopped: none is left
                Ok((_, _, owner)) if !owner.is_empty() => names.load(),
                Ok(_) => names.by_path.clear(),
                Err(_) => {}
            },
            (WPA, "InterfaceAdded") => {
                if let Ok((added, props)) = body.deserialize::<(OwnedObjectPath, HashMap<String, OwnedValue>)>() {
                    match props.get("Ifname").and_then(|v| v.try_clone().ok()).and_then(|v| String::try_from(v).ok()) {
                        Some(name) => {
                            names.by_path.insert(added.to_string(), name);
                        }
                        None => {
                            names.ifname(added.as_str());
                        }
                    }
                }
            }
            (WPA, "InterfaceRemoved") => {
                if let Ok(removed) = body.deserialize::<(OwnedObjectPath,)>() {
                    names.by_path.remove(removed.0.as_str());
                }
            }
            (INTERFACE, "PskMismatch") => facts.extend(names.ifname(&path).map(|n| (n, WpaFact::PskMismatch))),
            (INTERFACE, "SaePasswordMismatch") => facts.extend(names.ifname(&path).map(|n| (n, WpaFact::SaePasswordMismatch))),
            (PROPERTIES, "PropertiesChanged") => {
                if let Ok((changed_interface, changed, _)) = body.deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
                    && changed_interface == INTERFACE
                    && let Some(name) = names.ifname(&path)
                {
                    // one signal carries what was marked within 5 ms: the AP's answer comes before the state it caused
                    if let Some(code) = changed.get("AuthStatusCode").and_then(|v| v.try_clone().ok()).and_then(|v| i32::try_from(v).ok()) {
                        facts.push((name.clone(), WpaFact::AuthStatus(code)));
                    }
                    if let Some(state) = changed.get("State").and_then(|v| v.try_clone().ok()).and_then(|v| String::try_from(v).ok()) {
                        facts.push((name, WpaFact::State(state)));
                    }
                }
            }
            _ => {}
        }
        for (ifname, fact) in facts {
            if events.send(NmEvent::Wpa { ifname, fact }).is_err() {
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
}
