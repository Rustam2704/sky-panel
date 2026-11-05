//! Fix F2, R-21 (unity part): the `NameOwnerChanged` match rule the Unity worker adds for the sender of an `Update` must not outlive that
//! sender. Before the fix the branch "the sender is already gone when the rule is in place" set `watched = None` without removing the rule:
//! one rule leaked in the daemon per such sender. The daemon's own count (`org.freedesktop.DBus.Debug.Stats.GetStats`, `MatchRules`) is the
//! receiver-side evidence. `dbus-daemon` runs on a private socket; skipped when it is missing.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use sky_panel::data::unity::{self, Event};
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::zvariant::{OwnedValue, Value};

struct Daemon {
    child: Child,
    address: String,
}

impl Daemon {
    fn start() -> Option<Daemon> {
        let mut child = Command::new("dbus-daemon").args(["--session", "--nofork", "--print-address", "--address=unix:tmpdir=/tmp"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let mut line = String::new();
        BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
        Some(Daemon { child, address: line.trim().to_string() })
    }

    fn client(&self) -> Connection {
        Builder::address(self.address.as_str()).unwrap().build().expect("client")
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn match_rules(c: &Connection) -> u32 {
    let reply = c.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus.Debug.Stats"), "GetStats", &()).expect("GetStats");
    let stats: HashMap<String, OwnedValue> = reply.body().deserialize().expect("stats");
    u32::try_from(stats["MatchRules"].clone()).expect("MatchRules")
}

fn update(c: &Connection) {
    let mut props: HashMap<&str, Value<'_>> = HashMap::new();
    props.insert("count-visible", Value::Bool(true));
    props.insert("count", Value::I64(1));
    c.emit_signal(None::<&str>, "/com/canonical/unity/launcherentry/1", unity::IFACE, unity::MEMBER, &("application://org.telegram.desktop.desktop", props)).expect("emit");
}

// R-21 (unity): senders that come and go leave no rule behind, whichever side of "rule in place" their exit falls on
#[test]
fn no_match_rule_outlives_its_sender() {
    let Some(d) = Daemon::start() else {
        eprintln!("SKIP: dbus-daemon is not available");
        return;
    };
    let probe = d.client();
    let (tx, rx): (_, Receiver<Event>) = mpsc::channel();
    let address = d.address.clone();
    unity::spawn_with(move || sky_panel::dbus::connect(&address.parse()?), Box::new(move |e| {
        let _ = tx.send(e);
    }))
    .expect("spawn");
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).expect("start"), Event::Client { present: false });
    // the rules of an idle worker: the Update rule, the client-name rule
    let base = match_rules(&probe);
    for round in 0..60 {
        let c = d.client();
        let name = c.unique_name().unwrap().to_string();
        // the worker may not have its Update subscription matched yet at the very first signal: send until it shows
        let mut seen = false;
        for _ in 0..50 {
            update(&c);
            if let Ok(Event::Update { sender, .. }) = rx.recv_timeout(Duration::from_millis(100)) {
                assert_eq!(sender, name);
                seen = true;
                break;
            }
        }
        assert!(seen, "round {round}: the worker never saw the Update");
        // the exit: now, right after the signal, so some rounds fall before the worker's rule exists
        drop(c);
        // events of this sender (SenderGone, maybe more Updates) until its exit is reported
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Event::SenderGone { sender }) if sender == name => break,
                Ok(_) => {}
                Err(_) => panic!("round {round}: {name} never reported gone"),
            }
        }
    }
    // the worker removes a rule right after reporting; give it its turn through the bus with a round trip of the probe
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut now = match_rules(&probe);
    while now != base && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        now = match_rules(&probe);
    }
    assert_eq!(now, base, "match rules after 60 senders came and went (base {base})");
}
