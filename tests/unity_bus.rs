//! Step 2.2g-logic on a real (private) D-Bus daemon: `data::unity` against a fake Unity launcher client (Telegram's
//! `com.canonical.Unity.LauncherEntry.Update` signal), and `BENCH telegram-loss` at unit level: the sender leaves the bus -> the badge clears
//! AT ONCE (the original waited up to 5 s for its `pgrep` timer). The item is the real `TelegramItem` fed through the same `Feed` the panel
//! uses; the presence is a fake. `dbus-daemon` runs on a private socket; the test skips when it is missing.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sky_panel::data::unity::{self, Event, Properties, State};
use sky_panel::items::telegram::{Art, Hint, Presence, Running, TelegramArt, TelegramFacts, TelegramItem, TelegramState};
use sky_panel::items::{Feed, Item};
use sky_panel::theme::Rgb;
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::zvariant::Value;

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

/// The worker as the panel starts it. Its first fact is always the process answer (2.2g-presence); the helper returns the channel after
/// that answer, which is `Client { present: false }` while nobody owns `org.telegram.desktop`.
fn worker(d: &Daemon) -> Receiver<Event> {
    let rx = worker_raw(d);
    assert_eq!(next(&rx, "the process answer at start"), Event::Client { present: false });
    rx
}

fn worker_raw(d: &Daemon) -> Receiver<Event> {
    let (tx, rx) = mpsc::channel();
    let address = d.address.clone();
    unity::spawn_with(move || sky_panel::dbus::connect(&address.parse()?), Box::new(move |e| {
        let _ = tx.send(e);
    }))
    .expect("spawn");
    rx
}

/// Telegram's signal: `Update(s app_uri, a{sv} properties)` from `/com/canonical/unity/launcherentry/<n>`.
fn update(c: &Connection, launcher: &str, visible: bool, count: i64) {
    let mut props: HashMap<&str, Value<'_>> = HashMap::new();
    props.insert("count-visible", Value::Bool(visible));
    props.insert("count", Value::I64(count));
    c.emit_signal(None::<&str>, "/com/canonical/unity/launcherentry/1", unity::IFACE, unity::MEMBER, &(launcher, props)).expect("emit");
}

const TG: &str = "application://org.telegram.desktop.desktop";

fn expected(sender: &str, id: &str, count: i64, visible: bool) -> Event {
    Event::Update { desktop_id: id.into(), sender: sender.into(), properties: Properties { count: Some(count), count_visible: Some(visible), ..Properties::default() } }
}

fn next(rx: &Receiver<Event>, what: &str) -> Event {
    rx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| panic!("timed out waiting for: {what}"))
}

fn quiet(rx: &Receiver<Event>) -> Vec<Event> {
    let mut got = Vec::new();
    while let Ok(e) = rx.recv_timeout(Duration::from_millis(300)) {
        got.push(e);
    }
    got
}

/// The worker subscribes before it reads anything, but the bus may still be matching rules when the first signal goes out: send until one
/// arrives (the fake client's retry, not the panel's).
fn first_update(c: &Connection, rx: &Receiver<Event>, count: i64) -> Event {
    for _ in 0..50 {
        update(c, TG, true, count);
        if let Ok(e) = rx.recv_timeout(Duration::from_millis(100)) {
            return e;
        }
    }
    panic!("the worker never saw the Update");
}

struct Fixed(Running);

impl Presence for Fixed {
    fn running(&self) -> Running {
        self.0
    }
}

fn art() -> Option<Rc<TelegramArt>> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    TelegramArt::load(&root.join("desktop/share/panel-icons"), Rgb(0x0d, 0x8e, 0xcb), root.join("desktop/share/fonts/consolab.ttf"), Hint::Light).map(Rc::new)
}

// Any desktop launcher reaches the model with its own count and visibility.
#[test]
fn every_launcher_update_reaches_the_model_with_its_count() {
    let d = daemon_or_skip!();
    let rx = worker(&d);
    let tg = d.client();
    let sender = tg.unique_name().unwrap().to_string();
    assert_eq!(first_update(&tg, &rx, 3), expected(&sender, "org.telegram.desktop.desktop", 3, true));
    quiet(&rx);
    // Another desktop id is delivered too.
    update(&tg, "application://org.mozilla.firefox.desktop", true, 9);
    assert_eq!(next(&rx, "firefox"), expected(&sender, "org.mozilla.firefox.desktop", 9, true));
    // Visibility stays a separate property in the state.
    update(&tg, TG, false, 7);
    assert_eq!(next(&rx, "hidden"), expected(&sender, "org.telegram.desktop.desktop", 7, false));
    update(&tg, TG, true, 12);
    assert_eq!(next(&rx, "12"), expected(&sender, "org.telegram.desktop.desktop", 12, true));
}

// BENCH telegram-loss (unit level): count 3 shows a badge; the sender exits; the badge is gone at once and the item went back to its art
#[test]
fn the_badge_clears_at_once_when_the_sender_leaves_the_bus() {
    let d = daemon_or_skip!();
    let rx = worker(&d);
    let mut model = State::new();
    let mut item = TelegramItem::new(sky_panel::layout::Rect { x: 1264.0, y: 11.0, w: 45.0 / 1.4, h: 37.0 / 1.4 }, 1.4, art());
    let presence = Fixed(Running::Yes);
    let show = |model: &State, item: &mut TelegramItem| item.feed(&Feed::Telegram(TelegramState::of(model.count(), &presence)), 0);
    // the explicit start state: count 0, plain logo
    show(&model, &mut item);
    assert_eq!(item.shown(), &Art::Normal);
    let tg = d.client();
    let e = first_update(&tg, &rx, 3);
    assert!(!model.apply(e).is_empty());
    assert!(show(&model, &mut item).is_some());
    assert_eq!(item.shown(), &Art::Badge("3".into()));
    // Telegram exits (kill -9 is a closed socket)
    let t = std::time::Instant::now();
    drop(tg);
    let gone = next(&rx, "the sender left");
    assert!(matches!(gone, Event::SenderGone { .. }));
    assert!(t.elapsed() < Duration::from_secs(1), "an event, not a 5 s timer: {:?}", t.elapsed());
    assert!(!model.apply(gone).is_empty());
    assert_eq!(model.count(), 0);
    assert!(show(&model, &mut item).is_some(), "the picture changed");
    assert_eq!(item.shown(), &Art::Normal);
    // the presence feed says Telegram is gone too (2.2g-presence, here a fake): the off logo
    let off = Fixed(Running::No);
    assert!(item.feed(&Feed::Telegram(TelegramState::of(0, &off)), 0).is_some());
    assert_eq!(item.shown(), &Art::Off);
}

// a restarted Telegram (new connection) takes over; the old one's late exit does not clear the new count
#[test]
fn a_new_sender_takes_over_and_an_old_exit_changes_nothing() {
    let d = daemon_or_skip!();
    let rx = worker(&d);
    let mut model = State::new();
    let a = d.client();
    let ea = first_update(&a, &rx, 2);
    model.apply(ea);
    quiet(&rx);
    let b = d.client();
    let b_name = b.unique_name().unwrap().to_string();
    update(&b, TG, true, 4);
    assert_eq!(next(&rx, "b"), expected(&b_name, "org.telegram.desktop.desktop", 4, true));
    model.apply(expected(&b_name, "org.telegram.desktop.desktop", 4, true));
    drop(a);
    assert!(quiet(&rx).iter().any(|e| matches!(e, Event::SenderGone { .. })), "every live sender is watched");
    assert_eq!(model.count(), 4);
    drop(b);
    assert!(matches!(next(&rx, "b gone"), Event::SenderGone { .. }));
}

// subscribe, then ask: a sender that exits right after its signal (before the worker added the rule) is still noticed
#[test]
fn a_sender_that_exits_before_the_rule_is_in_place_is_still_noticed() {
    let d = daemon_or_skip!();
    let rx = worker(&d);
    // make sure the worker's update subscription is live with a first client
    let probe = d.client();
    first_update(&probe, &rx, 1);
    quiet(&rx);
    drop(probe);
    quiet(&rx);
    let c = d.client();
    let name = c.unique_name().unwrap().to_string();
    update(&c, TG, true, 5);
    drop(c);
    assert_eq!(next(&rx, "update"), expected(&name, "org.telegram.desktop.desktop", 5, true));
    assert_eq!(next(&rx, "gone"), Event::SenderGone { sender: name });
}

// parity: G2-045 (mechanism M3, 2.2g-presence): the Telegram PROCESS is its bus name `org.telegram.desktop`; gone at once when it exits
#[test]
fn the_process_is_reported_by_its_bus_name_and_gone_at_once() {
    let d = daemon_or_skip!();
    let rx = worker(&d);
    let tg = d.client();
    tg.request_name(unity::CLIENT_NAME).expect("name");
    assert_eq!(next(&rx, "the name appeared"), Event::Client { present: true });
    let t = std::time::Instant::now();
    drop(tg);
    assert_eq!(next(&rx, "the name vanished"), Event::Client { present: false });
    assert!(t.elapsed() < Duration::from_secs(1), "an event, not the 5 s pgrep timer: {:?}", t.elapsed());
}

// a Telegram that runs BEFORE the panel starts (the usual case after a panel restart): the first fact says so (subscribe, then ask)
#[test]
fn a_telegram_that_runs_before_the_panel_is_found_at_start() {
    let d = daemon_or_skip!();
    let tg = d.client();
    tg.request_name(unity::CLIENT_NAME).expect("name");
    let rx = worker_raw(&d);
    assert_eq!(next(&rx, "the answer at start"), Event::Client { present: true });
    let mut model = State::new();
    model.apply(Event::Client { present: true });
    // no window, no Unity update: the process alone keeps the logo lit (Telegram in the tray)
    let mut facts = TelegramFacts::default();
    facts.set_windows(false);
    let fed = facts.set_unity(model.count(), model.client()).expect("a new state");
    assert_eq!(fed, TelegramState { count: 0, running: Running::Yes });
    assert_eq!(fed.art(), Art::Normal);
    drop(tg);
    assert_eq!(next(&rx, "gone"), Event::Client { present: false });
    model.apply(Event::Client { present: false });
    assert_eq!(facts.set_unity(model.count(), model.client()).map(|s| s.art()), Some(Art::Off));
}

// P5-1: the worker asks the bus nothing while it listens, so a burst longer than the stream's queue (64 messages) is taken whole
#[test]
fn a_burst_of_updates_longer_than_the_queue_is_taken_whole() {
    let d = daemon_or_skip!();
    let rx = worker(&d);
    let c = d.client();
    let name = c.unique_name().unwrap().to_string();
    first_update(&c, &rx, 1);
    quiet(&rx);
    for n in 0..300 {
        update(&c, TG, true, n);
    }
    for n in 0..300 {
        assert_eq!(next(&rx, "an update of the burst"), expected(&name, "org.telegram.desktop.desktop", n, true));
    }
}

// dbus::listen: a session ends with its bus; the next one asks who is there and reports the sender that left in between
#[test]
fn a_sender_that_left_while_the_worker_had_no_bus_is_reported_by_the_next_session() {
    let a = daemon_or_skip!();
    let b = daemon_or_skip!();
    let address = Arc::new(Mutex::new(a.address.clone()));
    let for_worker = Arc::clone(&address);
    let (tx, rx) = mpsc::channel();
    unity::spawn_with(
        move || {
            let current = for_worker.lock().expect("address lock").clone();
            sky_panel::dbus::connect(&current.parse()?)
        },
        Box::new(move |e| {
            let _ = tx.send(e);
        }),
    )
    .expect("spawn");
    assert_eq!(next(&rx, "the process answer at start"), Event::Client { present: false });
    // a sender whose unique name the second bus does not hand out (it numbers its connections from the start)
    let others: Vec<Connection> = (0..4).map(|_| a.client()).collect();
    let c = a.client();
    let name = c.unique_name().unwrap().to_string();
    assert_eq!(first_update(&c, &rx, 2), expected(&name, "org.telegram.desktop.desktop", 2, true));
    quiet(&rx);

    // the first bus goes away with everybody on it; the second one is where the session is now
    *address.lock().expect("address lock") = b.address.clone();
    drop(a);
    drop(c);
    drop(others);
    assert_eq!(next(&rx, "the process answer of the second session"), Event::Client { present: false });
    assert_eq!(next(&rx, "the sender that left"), Event::SenderGone { sender: name });
}
