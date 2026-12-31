//! Fix F2 (code review R-12, R-17..R-19, R-21 and the "Worker has no test" gap) on a real (private) D-Bus daemon: the StatusNotifier host of
//! `tray` (`spawn_with`) against a stand-in watcher and stand-in items (`org.kde.StatusNotifierItem` + `com.canonical.dbusmenu`).
//! What is proven here, with the receiver's own record of what arrived (never the host's log):
//!
//! * R-12: an item that answers `ProvideXdgActivationToken` with an error still gets `Activate` / `SecondaryActivate` / `ContextMenu` / the
//!   dbusmenu `Event` (`statusnotifieritemsource.cpp:615-620`, `systemtray.cpp:528-532`);
//! * R-17: an `Activate` answered with an error comes back as `HostEvent::ActivateFailed` (the controller then opens the context menu);
//! * R-18: dbusmenu signals are attributed by sender AND menu path (two items on one connection);
//! * R-19: `Scroll` with a delta of 0 is never sent; a call to an item that never answers delays nobody and makes no thread;
//! * R-21: an item string the bus refuses does not end the worker; the watcher leaving and returning; an owner leaving without unregistering;
//! * the menu fetch (`AboutToShow` -> `GetLayout`) with no waiting, even when `AboutToShow` fails;
//! * a call nobody answers ends at its deadline (2 s here, [`impatient_host`]): the icon, the menu and the next click go on without it.
//!
//! `dbus-daemon` runs on a private socket; a missing daemon fails the test.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sky_panel::tray::menu::MenuEvent;
use sky_panel::tray::{Action, Emit, Host, HostEvent};
use sky_testbus::TestBus;
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Structure, Value};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM_IFACE: &str = "org.kde.StatusNotifierItem";
const MENU_IFACE: &str = "com.canonical.dbusmenu";

fn builder(d: &TestBus) -> Builder<'_> {
    Builder::address(d.address()).unwrap()
}

/// What an item (or a menu) received, one line per call: `Activate 5 6`, `ProvideXdgActivationToken tok`, `Event 3 clicked`.
type Calls = Arc<Mutex<Vec<String>>>;

fn calls_of(c: &Calls) -> Vec<String> {
    c.lock().unwrap().clone()
}

/// Wait until the record satisfies `done`.
fn wait_calls(c: &Calls, what: &str, done: impl Fn(&[String]) -> bool) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let now = calls_of(c);
        if done(&now) {
            return now;
        }
        assert!(Instant::now() < deadline, "timed out waiting for: {what}; calls so far = {now:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

// ------------------------------------------------------------------------------------------------ the stand-in watcher

struct Watcher {
    items: Vec<String>,
    hosts: Calls,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    #[zbus(name = "RegisterStatusNotifierHost")]
    fn register_host(&self, service: &str) {
        self.hosts.lock().unwrap().push(service.to_string());
    }

    #[zbus(name = "RegisterStatusNotifierItem")]
    fn register_item(&mut self, service: &str) {
        self.items.push(service.to_string());
    }

    #[zbus(property, name = "RegisteredStatusNotifierItems")]
    fn registered(&self) -> Vec<String> {
        self.items.clone()
    }
}

struct WatcherSide {
    conn: Connection,
    hosts: Calls,
}

impl WatcherSide {
    fn start(d: &TestBus, items: &[&str]) -> WatcherSide {
        let hosts: Calls = Arc::default();
        let conn = builder(d).name(WATCHER).unwrap().serve_at(WATCHER_PATH, Watcher { items: items.iter().map(|s| s.to_string()).collect(), hosts: hosts.clone() }).unwrap().build().expect("watcher");
        WatcherSide { conn, hosts }
    }

    fn registered(&self, key: &str) {
        self.conn.object_server().interface::<_, Watcher>(WATCHER_PATH).unwrap().get_mut().items.push(key.to_string());
        self.conn.emit_signal(None::<&str>, WATCHER_PATH, WATCHER, "StatusNotifierItemRegistered", &(key,)).unwrap();
    }

    fn unregistered(&self, key: &str) {
        self.conn.emit_signal(None::<&str>, WATCHER_PATH, WATCHER, "StatusNotifierItemUnregistered", &(key,)).unwrap();
    }
}

// ------------------------------------------------------------------------------------------------ the stand-in items

/// `org.kde.StatusNotifierItem` at one object path.
struct Item {
    id: String,
    menu: String,
    calls: Calls,
    /// false: `ProvideXdgActivationToken` answers `UnknownMethod`, as an SNI without that Plasma extension does
    token_method: bool,
    /// true: `Activate` answers an error (libappindicator items)
    activate_fails: bool,
    /// `Activate` waits on this lock: an item that never answers while the test holds it
    hang: Option<Arc<Mutex<()>>>,
    /// a read of `Id` or `IconName` waits on this lock: the test holds it to keep the item's answer back
    read_gate: Option<Arc<Mutex<()>>>,
    /// every property read, by name
    reads: Calls,
    /// `Title` (empty: `title of <id>`) and `IconName`, changed by the test
    face: Face,
}

type Face = Arc<Mutex<(String, String)>>;

impl Item {
    fn read(&self, name: &str) {
        self.reads.lock().unwrap().push(name.to_string());
    }

    fn gate(&self) {
        if let Some(g) = &self.read_gate {
            drop(g.lock().unwrap());
        }
    }
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl Item {
    fn activate(&self, x: i32, y: i32) -> zbus::fdo::Result<()> {
        self.calls.lock().unwrap().push(format!("Activate {x} {y}"));
        if let Some(h) = &self.hang {
            drop(h.lock().unwrap());
        }
        if self.activate_fails { Err(zbus::fdo::Error::Failed("no Activate".into())) } else { Ok(()) }
    }

    fn secondary_activate(&self, x: i32, y: i32) {
        self.calls.lock().unwrap().push(format!("SecondaryActivate {x} {y}"));
    }

    fn context_menu(&self, x: i32, y: i32) {
        self.calls.lock().unwrap().push(format!("ContextMenu {x} {y}"));
    }

    fn scroll(&self, delta: i32, orientation: &str) {
        self.calls.lock().unwrap().push(format!("Scroll {delta} {orientation}"));
    }

    fn provide_xdg_activation_token(&self, token: &str) -> zbus::fdo::Result<()> {
        self.calls.lock().unwrap().push(format!("ProvideXdgActivationToken {token}"));
        if self.token_method { Ok(()) } else { Err(zbus::fdo::Error::UnknownMethod("no ProvideXdgActivationToken".into())) }
    }

    #[zbus(property)]
    fn id(&self) -> String {
        self.read("Id");
        self.gate();
        self.id.clone()
    }

    #[zbus(property)]
    fn title(&self) -> String {
        self.read("Title");
        let title = self.face.lock().unwrap().0.clone();
        if title.is_empty() { format!("title of {}", self.id) } else { title }
    }

    #[zbus(property)]
    fn status(&self) -> String {
        "Active".into()
    }

    #[zbus(property)]
    fn category(&self) -> String {
        "ApplicationStatus".into()
    }

    #[zbus(property)]
    fn icon_name(&self) -> String {
        self.read("IconName");
        self.gate();
        self.face.lock().unwrap().1.clone()
    }

    #[zbus(property)]
    fn attention_icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        self.read("AttentionIconPixmap");
        Vec::new()
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> String {
        String::new()
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from(self.menu.as_str()).unwrap()
    }
}

type WireNode = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

/// `com.canonical.dbusmenu` at one object path: a root with two rows.
struct Menu {
    calls: Calls,
    about_to_show_fails: bool,
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl Menu {
    fn about_to_show(&self, id: i32) -> zbus::fdo::Result<bool> {
        self.calls.lock().unwrap().push(format!("AboutToShow {id}"));
        if self.about_to_show_fails { Err(zbus::fdo::Error::UnknownMethod("no AboutToShow".into())) } else { Ok(false) }
    }

    fn get_layout(&self, parent: i32, depth: i32, names: Vec<String>) -> (u32, WireNode) {
        self.calls.lock().unwrap().push(format!("GetLayout {parent} {depth} {}", names.len()));
        let row = |id: i32, label: &str| {
            let mut props: HashMap<String, OwnedValue> = HashMap::new();
            props.insert("label".into(), OwnedValue::try_from(Value::from(label)).unwrap());
            OwnedValue::try_from(Value::Structure(Structure::from((id, props, Vec::<OwnedValue>::new())))).unwrap()
        };
        (1, (parent, HashMap::new(), vec![row(1, "Open"), row(2, "Quit")]))
    }

    fn event(&self, id: i32, kind: &str, _data: OwnedValue, _timestamp: u32) {
        self.calls.lock().unwrap().push(format!("Event {id} {kind}"));
    }
}

/// One connection owning `name` (or only its unique name) and serving items at `paths`, each with its own menu at `<path>Menu`.
struct App {
    conn: Connection,
    /// the key the watcher announces for item `i`
    keys: Vec<String>,
    item_calls: Vec<Calls>,
    menu_calls: Vec<Calls>,
    reads: Vec<Calls>,
    faces: Vec<Face>,
}

struct Spec {
    id: &'static str,
    token_method: bool,
    activate_fails: bool,
    about_to_show_fails: bool,
    hang: Option<Arc<Mutex<()>>>,
    read_gate: Option<Arc<Mutex<()>>>,
}

impl Spec {
    fn new(id: &'static str) -> Spec {
        Spec { id, token_method: true, activate_fails: false, about_to_show_fails: false, hang: None, read_gate: None }
    }
}

impl App {
    fn start(d: &TestBus, name: Option<&str>, specs: Vec<Spec>) -> App {
        let mut b = builder(d);
        if let Some(n) = name {
            b = b.name(n).unwrap();
        }
        let (mut item_calls, mut menu_calls, mut paths) = (Vec::new(), Vec::new(), Vec::new());
        let (mut reads, mut faces) = (Vec::new(), Vec::new());
        for (i, s) in specs.into_iter().enumerate() {
            let (rc, face): (Calls, Face) = (Arc::default(), Arc::default());
            let (ic, mc): (Calls, Calls) = (Arc::default(), Arc::default());
            let (path, menu) = (format!("/Item{i}"), format!("/Item{i}Menu"));
            b = b
                .serve_at(path.clone(), Item { id: s.id.into(), menu: menu.clone(), calls: ic.clone(), token_method: s.token_method, activate_fails: s.activate_fails, hang: s.hang, read_gate: s.read_gate, reads: rc.clone(), face: face.clone() })
                .unwrap()
                .serve_at(menu.clone(), Menu { calls: mc.clone(), about_to_show_fails: s.about_to_show_fails })
                .unwrap();
            item_calls.push(ic);
            menu_calls.push(mc);
            reads.push(rc);
            faces.push(face);
            paths.push(path);
        }
        let conn = b.build().expect("app");
        let service = name.map_or_else(|| conn.unique_name().unwrap().to_string(), str::to_string);
        let keys = paths.iter().map(|p| format!("{service}{p}")).collect();
        App { conn, keys, item_calls, menu_calls, reads, faces }
    }

    fn signal(&self, path: &str, iface: &str, member: &str) {
        match iface {
            MENU_IFACE => self.conn.emit_signal(None::<&str>, path, iface, member, &(1u32, 0i32)).unwrap(),
            _ => self.conn.emit_signal(None::<&str>, path, iface, member, &()).unwrap(),
        }
    }
}

// ------------------------------------------------------------------------------------------------ the host under test

struct Rig {
    host: Host,
    rx: Receiver<HostEvent>,
}

fn host(d: &TestBus, name: &str) -> Rig {
    host_waiting(d, name, sky_panel::dbus::calls::REPLY_TIMEOUT)
}

/// The reply timeout of [`impatient_host`]: short for a test, long enough for an item that does answer on a loaded machine.
const SHORT: Duration = Duration::from_secs(2);

/// A host that waits [`SHORT`] for an answer.
fn impatient_host(d: &TestBus, name: &str) -> Rig {
    host_waiting(d, name, SHORT)
}

fn host_waiting(d: &TestBus, name: &str, timeout: Duration) -> Rig {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let emit: Emit = Arc::new(move |e| {
        let _ = tx.lock().unwrap().send(e);
    });
    let address = d.address().to_string();
    let host = sky_panel::tray::spawn_with_timeout(move || sky_panel::dbus::connect(&address.parse()?), emit, name.to_string(), "breeze".to_string(), timeout).expect("spawn");
    Rig { host, rx }
}

impl Rig {
    /// The next event satisfying `pick`, others dropped.
    fn wait<T>(&self, what: &str, pick: impl Fn(&HostEvent) -> Option<T>) -> T {
        self.wait_within(Duration::from_secs(5), what, pick)
    }

    fn wait_within<T>(&self, limit: Duration, what: &str, pick: impl Fn(&HostEvent) -> Option<T>) -> T {
        let deadline = Instant::now() + limit;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(e) => {
                    if let Some(t) = pick(&e) {
                        return t;
                    }
                }
                Err(_) => panic!("timed out waiting for: {what}"),
            }
        }
    }

    /// The item with this key is on the host (its `GetAll` came back).
    fn item(&self, key: &str) {
        self.wait(&format!("item {key}"), |e| matches!(e, HostEvent::Item(d) if d.key == key).then_some(()));
    }

    /// Nothing that `pick` selects arrives within `ms`.
    fn never<T>(&self, ms: u64, pick: impl Fn(&HostEvent) -> Option<T>) -> bool {
        let deadline = Instant::now() + Duration::from_millis(ms);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(e) => {
                    if pick(&e).is_some() {
                        return false;
                    }
                }
                Err(_) => return true,
            }
        }
    }
}

// ------------------------------------------------------------------------------------------------ R-12

// R-12: a failing ProvideXdgActivationToken never drops the action that follows it
#[test]
fn an_item_without_the_token_method_still_gets_every_action() {
    let d = TestBus::start();
    let w = WatcherSide::start(&d, &[]);
    let mut spec = Spec::new("plain");
    spec.token_method = false;
    let app = App::start(&d, None, vec![spec]);
    let rig = host(&d, "org.kde.StatusNotifierHost-test-r12");
    rig.wait("watcher", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    w.registered(&app.keys[0]);
    rig.item(&app.keys[0]);
    let key = app.keys[0].clone();

    rig.host.act(&key, Action::Activate, 5, 6, Some(1), Some("tok".into()));
    rig.host.act(&key, Action::Secondary, 7, 8, None, Some("tok".into()));
    rig.host.act(&key, Action::ContextMenu, 9, 10, None, Some("tok".into()));
    let got = wait_calls(&app.item_calls[0], "three actions after three failing tokens", |c| c.iter().filter(|l| !l.starts_with("Provide")).count() == 3);
    assert_eq!(got.iter().filter(|l| l.starts_with("ProvideXdgActivationToken tok")).count(), 3, "the token goes first each time: {got:?}");
    for want in ["Activate 5 6", "SecondaryActivate 7 8", "ContextMenu 9 10"] {
        assert!(got.iter().any(|l| l == want), "{want} missing in {got:?}");
    }
    // each action is preceded by its token call (the order the stock tray uses)
    for (i, l) in got.iter().enumerate() {
        if !l.starts_with("Provide") {
            assert!(got[i - 1].starts_with("ProvideXdgActivationToken"), "{got:?}");
        }
    }
    // the dbusmenu Event too
    rig.host.click_menu(&key, "/Item0Menu", 2, Some("tok2".into()));
    let ev = wait_calls(&app.menu_calls[0], "menu Event", |c| c.iter().any(|l| l.starts_with("Event")));
    assert!(ev.contains(&"Event 2 clicked".to_string()), "{ev:?}");
    assert!(calls_of(&app.item_calls[0]).contains(&"ProvideXdgActivationToken tok2".to_string()));
    // no token (no xdg_activation): the action alone
    rig.host.act(&key, Action::Activate, 1, 2, Some(2), None);
    wait_calls(&app.item_calls[0], "tokenless Activate", |c| c.contains(&"Activate 1 2".to_string()));
}

// ------------------------------------------------------------------------------------------------ the item's process

// the dock names an item's program by its process: it is in the very first telling, for a unique and for a well-known name
#[test]
fn the_first_telling_of_an_item_carries_its_process() {
    let d = TestBus::start();
    let w = WatcherSide::start(&d, &[]);
    let unique = App::start(&d, None, vec![Spec::new("unique")]);
    let named = App::start(&d, Some("org.kde.StatusNotifierItem-4343-1"), vec![Spec::new("named")]);
    let rig = host(&d, "org.kde.StatusNotifierHost-test-pid");
    rig.wait("watcher", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    for key in [&unique.keys[0], &named.keys[0]] {
        w.registered(key);
        let pid = rig.wait("the first telling", |e| match e {
            HostEvent::Item(data) if &data.key == key => Some(data.pid),
            _ => None,
        });
        // the items are served by this very process
        assert_eq!(pid, std::process::id(), "{key}");
    }
}

// ------------------------------------------------------------------------------------------------ R-17

// R-17: an Activate answered with an error is reported (the controller opens the context menu); a good one is not
#[test]
fn a_failed_activate_is_reported_and_a_good_one_is_not() {
    let d = TestBus::start();
    let w = WatcherSide::start(&d, &[]);
    let mut bad = Spec::new("appindicator");
    bad.activate_fails = true;
    let app = App::start(&d, None, vec![bad, Spec::new("good")]);
    let rig = host(&d, "org.kde.StatusNotifierHost-test-r17");
    rig.wait("watcher", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    for k in &app.keys {
        w.registered(k);
        rig.item(k);
    }
    rig.host.act(&app.keys[1], Action::Activate, 1, 1, Some(1), Some("t".into()));
    wait_calls(&app.item_calls[1], "good Activate", |c| c.contains(&"Activate 1 1".to_string()));
    assert!(rig.never(300, |e| matches!(e, HostEvent::ActivateFailed { .. }).then_some(())), "a successful Activate is not a failure");
    // two refused ones of the same item, both sent before either failure is waited for: each failure bears the number of its own act
    rig.host.act(&app.keys[0], Action::Activate, 11, 12, Some(2), Some("t".into()));
    rig.host.act(&app.keys[0], Action::Activate, 21, 22, Some(3), Some("t".into()));
    let failed = || {
        rig.wait("ActivateFailed", |e| match e {
            HostEvent::ActivateFailed { key, x, y, click } => Some((key.clone(), *x, *y, *click)),
            _ => None,
        })
    };
    let mut both = [failed(), failed()];
    both.sort_by_key(|f| f.1);
    let key = &app.keys[0];
    assert_eq!(both, [(key.clone(), 11, 12, 2), (key.clone(), 21, 22, 3)], "each failure bears the number that went in with its act");
    // SecondaryActivate / ContextMenu are not watched: no failure event from them
    rig.host.act(&app.keys[0], Action::Secondary, 1, 1, None, None);
    assert!(rig.never(300, |e| matches!(e, HostEvent::ActivateFailed { .. }).then_some(())));
}

// ------------------------------------------------------------------------------------------------ the menu fetch

// the fetch is two sends chained by the worker; an AboutToShow that errors still gets its GetLayout
#[test]
fn a_menu_is_fetched_even_when_about_to_show_fails() {
    let d = TestBus::start();
    let w = WatcherSide::start(&d, &[]);
    let mut spec = Spec::new("menu");
    spec.about_to_show_fails = true;
    let app = App::start(&d, None, vec![spec, Spec::new("menu-ok")]);
    let rig = host(&d, "org.kde.StatusNotifierHost-test-menu");
    rig.wait("watcher", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    for k in &app.keys {
        w.registered(k);
        rig.item(k);
    }
    for (i, k) in app.keys.iter().enumerate() {
        let _ = rig.host.fetch_menu(k, &format!("/Item{i}Menu"), 0);
        let layout = rig.wait("layout", |e| match e {
            HostEvent::Menu { key, event: MenuEvent::Layout { parent: 0, layout } } if key == k => Some(layout.clone()),
            _ => None,
        });
        assert_eq!(layout.children.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["Open", "Quit"]);
        let got = calls_of(&app.menu_calls[i]);
        assert_eq!(got, ["AboutToShow 0", "GetLayout 0 -1 0"], "AboutToShow, then GetLayout, in this order");
    }
    // a menu path that does not exist: a failed fact, not a hang
    let _ = rig.host.fetch_menu(&app.keys[0], "/NoSuchMenu", 0);
    rig.wait("failed", |e| matches!(e, HostEvent::Menu { event: MenuEvent::Failed { .. }, .. }).then_some(()));
}

// ------------------------------------------------------------------------------------------------ R-18

// R-18: two items on one connection: a dbusmenu signal belongs to the item whose menu path sent it
#[test]
fn dbusmenu_signals_are_attributed_by_sender_and_menu_path() {
    let d = TestBus::start();
    let w = WatcherSide::start(&d, &[]);
    // a well-known name: the host resolves its owner first (`GetNameOwner`), then matches signals by the unique name
    let app = App::start(&d, Some("org.kde.StatusNotifierItem-4242-1"), vec![Spec::new("first"), Spec::new("second")]);
    let rig = host(&d, "org.kde.StatusNotifierHost-test-r18");
    rig.wait("watcher", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    for k in &app.keys {
        w.registered(k);
        rig.item(k);
    }
    app.signal("/Item1Menu", MENU_IFACE, "LayoutUpdated");
    let who = rig.wait("Changed", |e| match e {
        HostEvent::Menu { key, event: MenuEvent::Changed } => Some(key.clone()),
        _ => None,
    });
    assert_eq!(who, app.keys[1], "the second item's menu changed, not the first's");
    assert!(rig.never(300, |e| matches!(e, HostEvent::Menu { .. }).then_some(())), "exactly one fact");
    app.signal("/Item0Menu", MENU_IFACE, "LayoutUpdated");
    let who = rig.wait("Changed", |e| match e {
        HostEvent::Menu { key, event: MenuEvent::Changed } => Some(key.clone()),
        _ => None,
    });
    assert_eq!(who, app.keys[0]);
    // a menu signal from a path that is no item's menu belongs to nobody
    app.signal("/Elsewhere", MENU_IFACE, "LayoutUpdated");
    assert!(rig.never(300, |e| matches!(e, HostEvent::Menu { .. }).then_some(())));
    // an item signal is matched by the item's own path as before: only the first item is read again
    app.signal("/Item0", ITEM_IFACE, "NewIcon");
    let who = rig.wait("Item after NewIcon", |e| match e {
        HostEvent::Item(d) => Some(d.key.clone()),
        _ => None,
    });
    assert_eq!(who, app.keys[0]);
}

// ------------------------------------------------------------------------------------------------ P117

// P117: `StatusNotifierItemSource::refresh` keeps one `GetAll` in flight per item (`m_refreshing` / `m_needsReRefreshing`): an item
// that emits NewIcon + NewAttentionIcon + NewToolTip together is read at most twice (once now, once after the reply), never per signal.
#[test]
fn a_burst_of_item_signals_is_read_at_most_twice() {
    let d = TestBus::start();
    let w = WatcherSide::start(&d, &[]);
    // The item's answer is held back while the five signals go out, so that all of them are on the wire before the first
    // reply whatever the load: a sender descheduled between two signals used to let a whole read finish in the gap, and
    // the later signals then rightly started a third one (P313).
    let gate = Arc::new(Mutex::new(()));
    let mut spec = Spec::new("dw");
    spec.read_gate = Some(gate.clone());
    let app = App::start(&d, None, vec![spec]);
    let rig = host(&d, "org.kde.StatusNotifierHost-test-p117");
    rig.wait("watcher", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    w.registered(&app.keys[0]);
    rig.item(&app.keys[0]);
    let held = gate.lock().unwrap();
    for member in ["NewIcon", "NewAttentionIcon", "NewToolTip", "NewTitle", "NewStatus"] {
        app.signal("/Item0", ITEM_IFACE, member);
    }
    drop(held);
    let item = |e: &HostEvent| matches!(e, HostEvent::Item(d) if d.key == app.keys[0]).then_some(());
    rig.wait("first read of the burst", item);
    // the signals queued during the first call collapse into ONE more read; a third never comes
    let _second_came = !rig.never(500, item);
    assert!(rig.never(400, item), "a third GetAll answer: the burst was not coalesced");
}

#[test]
fn a_burst_of_new_icon_reads_the_icon_alone_and_at_most_twice() {
    let d = TestBus::start();
    let w = WatcherSide::start(&d, &[]);
    let gate = Arc::new(Mutex::new(()));
    let mut spec = Spec::new("busy");
    spec.read_gate = Some(gate.clone());
    let app = App::start(&d, None, vec![spec]);
    let rig = host(&d, "org.kde.StatusNotifierHost-test-burst");
    rig.wait("watcher", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    w.registered(&app.keys[0]);
    rig.item(&app.keys[0]);
    app.reads[0].lock().unwrap().clear();
    let held = gate.lock().unwrap();
    app.faces[0].lock().unwrap().1 = "changed".into();
    for _ in 0..10 {
        app.signal("/Item0", ITEM_IFACE, "NewIcon");
    }
    drop(held);
    let item = |e: &HostEvent| match e {
        HostEvent::Item(i) => Some((i.icon.name.clone(), i.title.clone(), i.id.clone())),
        _ => None,
    };
    assert_eq!(rig.wait("first round", item), ("changed".into(), "title of busy".into(), "busy".into()), "the rest of the record is kept");
    let _second_came = !rig.never(500, item);
    assert!(rig.never(400, item), "a third round: the burst was not coalesced");
    let reads = calls_of(&app.reads[0]);
    let count = |name: &str| reads.iter().filter(|r| *r == name).count();
    assert!((1..=2).contains(&count("IconName")), "{reads:?}");
    assert_eq!((count("Id"), count("Title"), count("AttentionIconPixmap")), (0, 0, 0), "{reads:?}");
}

#[test]
fn a_new_title_updates_the_title_only() {
    let d = TestBus::start();
    let w = WatcherSide::start(&d, &[]);
    let app = App::start(&d, None, vec![Spec::new("renamed")]);
    let rig = host(&d, "org.kde.StatusNotifierHost-test-title");
    rig.wait("watcher", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    w.registered(&app.keys[0]);
    rig.item(&app.keys[0]);
    app.reads[0].lock().unwrap().clear();
    *app.faces[0].lock().unwrap() = ("new title".into(), "unannounced".into());
    app.signal("/Item0", ITEM_IFACE, "NewTitle");
    let (title, icon) = rig.wait("Item after NewTitle", |e| match e {
        HostEvent::Item(i) => Some((i.title.clone(), i.icon.name.clone())),
        _ => None,
    });
    assert_eq!((title.as_str(), icon.as_str()), ("new title", ""));
    assert_eq!(calls_of(&app.reads[0]), ["Title"]);
}

#[test]
fn a_replaced_owner_is_read_whole_again() {
    use zbus::fdo::RequestNameFlags;
    const NAME: &str = "org.kde.StatusNotifierItem-4243-1";
    let d = TestBus::start();
    let w = WatcherSide::start(&d, &[]);
    let old = App::start(&d, None, vec![Spec::new("old")]);
    let new = App::start(&d, None, vec![Spec::new("new")]);
    old.conn.request_name_with_flags(NAME, RequestNameFlags::AllowReplacement.into()).unwrap();
    let rig = host(&d, "org.kde.StatusNotifierHost-test-replaced");
    rig.wait("watcher", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    let key = format!("{NAME}/Item0");
    w.registered(&key);
    rig.item(&key);
    new.conn.request_name_with_flags(NAME, RequestNameFlags::ReplaceExisting.into()).unwrap();
    let id = rig.wait("Item of the new owner", |e| match e {
        HostEvent::Item(i) => Some(i.id.clone()),
        _ => None,
    });
    assert_eq!(id, "new");
    assert!(calls_of(&new.reads[0]).contains(&"Id".to_string()));
}

// ------------------------------------------------------------------------------------------------ R-19

// R-19: no Scroll(0, ...); both axes carry their delta
#[test]
fn a_scroll_of_zero_is_never_sent() {
    let d = TestBus::start();
    let w = WatcherSide::start(&d, &[]);
    let app = App::start(&d, None, vec![Spec::new("kmix")]);
    let rig = host(&d, "org.kde.StatusNotifierHost-test-r19a");
    rig.wait("watcher", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    w.registered(&app.keys[0]);
    rig.item(&app.keys[0]);
    rig.host.scroll(&app.keys[0], 0, "vertical");
    rig.host.scroll(&app.keys[0], 0, "horizontal");
    rig.host.scroll(&app.keys[0], -120, "vertical");
    rig.host.scroll(&app.keys[0], 240, "horizontal");
    // the later calls travel on the same connection in send order: when they are in, a (wrongly) sent zero would be too
    let got = wait_calls(&app.item_calls[0], "two scrolls", |c| c.len() >= 2);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(calls_of(&app.item_calls[0]), ["Scroll -120 vertical", "Scroll 240 horizontal"], "{got:?}");
}

/// Threads of this process whose name starts with `sni-` other than the host worker itself (the thread per call of the old design).
fn call_threads() -> Vec<String> {
    let mut out = Vec::new();
    for e in std::fs::read_dir("/proc/self/task").unwrap().flatten() {
        let name = std::fs::read_to_string(e.path().join("comm")).unwrap_or_default().trim().to_string();
        if name.starts_with("sni-") && name != "sni-host" {
            out.push(name);
        }
    }
    out
}

// R-19 / R-12 / F1's rule: an item that never answers delays nobody, and a wheel burst on it makes no thread
#[test]
fn an_item_that_never_answers_delays_no_other_item_and_costs_no_thread() {
    let d = TestBus::start();
    let w = WatcherSide::start(&d, &[]);
    let lock = Arc::new(Mutex::new(()));
    let mut stuck = Spec::new("stuck");
    stuck.hang = Some(lock.clone());
    let hung = App::start(&d, None, vec![stuck]);
    let other = App::start(&d, None, vec![Spec::new("other")]);
    let rig = host(&d, "org.kde.StatusNotifierHost-test-r19b");
    rig.wait("watcher", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    for k in hung.keys.iter().chain(&other.keys) {
        w.registered(k);
        rig.item(k);
    }
    let held = lock.lock().unwrap();
    // Activate on the hung item blocks its connection for as long as the test holds the lock
    rig.host.act(&hung.keys[0], Action::Activate, 1, 1, Some(1), Some("t".into()));
    wait_calls(&hung.item_calls[0], "the hung item received Activate", |c| c.contains(&"Activate 1 1".to_string()));
    let t0 = Instant::now();
    for _ in 0..100 {
        rig.host.scroll(&hung.keys[0], 120, "vertical");
    }
    rig.host.act(&other.keys[0], Action::Activate, 3, 4, Some(2), Some("t".into()));
    wait_calls(&other.item_calls[0], "the other item's Activate", |c| c.contains(&"Activate 3 4".to_string()));
    assert!(t0.elapsed() < Duration::from_millis(500), "the other item waited {:?} behind a hung one", t0.elapsed());
    assert_eq!(call_threads(), Vec::<String>::new(), "no thread per call");
    // nothing of the hung item's was answered, and no failure was invented for it
    assert!(rig.never(200, |e| matches!(e, HostEvent::ActivateFailed { .. }).then_some(())));
    drop(held);
    // released: the hung item's connection answers again (the ProvideXdgActivationToken before it had already been served)
    wait_calls(&hung.item_calls[0], "the queued scrolls arrive once the item lives again", |c| c.iter().filter(|l| l.starts_with("Scroll")).count() == 100);
}

// ------------------------------------------------------------------------------------------------ R-21 and the Worker

// R-21: an item string the bus refuses is ONE bad item
#[test]
fn a_bad_item_string_does_not_end_the_worker() {
    let d = TestBus::start();
    let w = WatcherSide::start(&d, &[]);
    let app = App::start(&d, None, vec![Spec::new("good")]);
    let rig = host(&d, "org.kde.StatusNotifierHost-test-r21");
    rig.wait("watcher", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    // not a name the bus accepts; no slash at all; a service that is not on the bus; a path that is not an object path
    for bad in ["bad name/x", "noslash", "org.example.Absent/Item", ":1.9999/a b"] {
        w.registered(bad);
    }
    // the worker is alive: a good item after the bad ones enters
    w.registered(&app.keys[0]);
    rig.item(&app.keys[0]);
    // and still answers clicks
    rig.host.act(&app.keys[0], Action::Activate, 1, 2, Some(1), None);
    wait_calls(&app.item_calls[0], "Activate after the bad items", |c| c.contains(&"Activate 1 2".to_string()));
}

// the host registers itself, reads the watcher's list, and follows its loss and return; an owner that leaves removes its items
#[test]
fn the_watcher_the_list_and_owners_leaving() {
    let d = TestBus::start();
    let app = App::start(&d, None, vec![Spec::new("early")]);
    let w = WatcherSide::start(&d, &[app.keys[0].as_str()]);
    let rig = host(&d, "org.kde.StatusNotifierHost-test-w");
    rig.wait("watcher", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    // the initial list is read
    rig.item(&app.keys[0]);
    wait_calls(&w.hosts, "RegisterStatusNotifierHost", |c| c.contains(&"org.kde.StatusNotifierHost-test-w".to_string()));
    // the watcher goes: every item goes with it
    drop(w);
    rig.wait("Gone", |e| matches!(e, HostEvent::Gone(k) if *k == app.keys[0]).then_some(()));
    rig.wait("watcher lost", |e| matches!(e, HostEvent::Watcher { present: false }).then_some(()));
    // it returns with the list: the host registers again and reads it
    let w2 = WatcherSide::start(&d, &[app.keys[0].as_str()]);
    rig.wait("watcher back", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    rig.item(&app.keys[0]);
    wait_calls(&w2.hosts, "RegisterStatusNotifierHost again", |c| !c.is_empty());
    // an unregistered item goes
    w2.unregistered(&app.keys[0]);
    rig.wait("Gone after Unregistered", |e| matches!(e, HostEvent::Gone(k) if *k == app.keys[0]).then_some(()));
    // an owner that leaves the bus without unregistering
    let app2 = App::start(&d, None, vec![Spec::new("leaver")]);
    w2.registered(&app2.keys[0]);
    rig.item(&app2.keys[0]);
    let key2 = app2.keys[0].clone();
    drop(app2);
    rig.wait("Gone after the owner left", |e| matches!(e, HostEvent::Gone(k) if *k == key2).then_some(()));
}

// a property change reaches the host as a whole new record (what R-20's repaint starts from)
#[test]
fn a_new_icon_signal_reads_the_item_again() {
    let d = TestBus::start();
    let w = WatcherSide::start(&d, &[]);
    let app = App::start(&d, None, vec![Spec::new("changing")]);
    let rig = host(&d, "org.kde.StatusNotifierHost-test-icon");
    rig.wait("watcher", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    w.registered(&app.keys[0]);
    rig.item(&app.keys[0]);
    for member in ["NewIcon", "NewStatus"] {
        app.signal("/Item0", ITEM_IFACE, member);
        rig.item(&app.keys[0]);
    }
}

// ------------------------------------------------------------------------------------------------ calls nobody answers

/// An item (`/Item`) with its menu (`/Menu`) that answers by hand, one message after another: a call named in `silent` is kept, once for
/// each time it is named, and answered only by [`Scripted::answer`]. The object server of the other stand-ins answers everything or
/// blocks its whole connection.
struct Scripted {
    conn: Connection,
    key: String,
    /// every call it got: `GetAll`, `Get IconName`, `AboutToShow 0`, `GetLayout 0`, `Activate`
    calls: Calls,
    silent: Calls,
    kept: Arc<Mutex<Vec<(String, zbus::Message)>>>,
    /// `IconName` now
    icon: Arc<Mutex<String>>,
}

impl Scripted {
    fn start(d: &TestBus, silent: &[&str]) -> Scripted {
        let conn = builder(d).build().expect("scripted item");
        let messages = zbus::blocking::MessageIterator::from(&conn);
        let key = format!("{}/Item", conn.unique_name().unwrap());
        let item = Scripted { conn, key, calls: Arc::default(), silent: Arc::new(Mutex::new(silent.iter().map(|s| s.to_string()).collect())), kept: Arc::default(), icon: Arc::new(Mutex::new("first".into())) };
        let (conn, calls, silent, kept, icon) = (item.conn.clone(), item.calls.clone(), item.silent.clone(), item.kept.clone(), item.icon.clone());
        std::thread::spawn(move || {
            for msg in messages {
                let Ok(msg) = msg else { return };
                if msg.message_type() != zbus::message::Type::MethodCall {
                    continue;
                }
                let name = Scripted::name(&msg);
                // kept before it is told: whoever waited for the call may answer it at once
                let keep = {
                    let mut silent = silent.lock().unwrap();
                    silent.iter().position(|s| *s == name).map(|i| silent.remove(i)).is_some()
                };
                if keep {
                    kept.lock().unwrap().push((name.clone(), msg.clone()));
                }
                calls.lock().unwrap().push(name.clone());
                if !keep {
                    let icon = icon.lock().unwrap().clone();
                    Scripted::reply(&conn, &name, &msg, &icon);
                }
            }
        });
        item
    }

    fn name(msg: &zbus::Message) -> String {
        let header = msg.header();
        let member = header.member().map(|m| m.to_string()).unwrap_or_default();
        match member.as_str() {
            "Get" => format!("Get {}", msg.body().deserialize::<(String, String)>().unwrap().1),
            "AboutToShow" => format!("AboutToShow {}", msg.body().deserialize::<i32>().unwrap()),
            "GetLayout" => format!("GetLayout {}", msg.body().deserialize::<(i32, i32, Vec<String>)>().unwrap().0),
            _ => member,
        }
    }

    fn reply(conn: &Connection, name: &str, msg: &zbus::Message, icon: &str) {
        let header = msg.header();
        let sent = match name.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["GetAll"] => {
                let menu = zbus::zvariant::ObjectPath::try_from("/Menu").unwrap();
                conn.reply(&header, &HashMap::from([("Id", Value::from("scripted")), ("Status", Value::from("Active")), ("IconName", Value::from(icon)), ("Menu", Value::from(menu))]))
            }
            ["Get", "IconName"] => conn.reply(&header, &Value::from(icon)),
            ["Get", _] => conn.reply_error(&header, "org.freedesktop.DBus.Error.UnknownProperty", &"not here"),
            ["AboutToShow", _] => conn.reply(&header, &false),
            // the label tells which state of the item the list was made of
            ["GetLayout", parent] => {
                let row: HashMap<String, Value<'_>> = HashMap::from([("label".to_string(), Value::from(icon))]);
                let row = Value::Structure(Structure::from((1i32, row, Vec::<Value<'_>>::new())));
                conn.reply(&header, &(1u32, (parent.parse::<i32>().unwrap(), HashMap::<String, Value<'_>>::new(), vec![row])))
            }
            _ => conn.reply(&header, &()),
        };
        sent.expect("reply");
    }

    /// Answer the kept call `name` now, as the item was when `icon` was its icon.
    fn answer(&self, name: &str, icon: &str) {
        let mut kept = self.kept.lock().unwrap();
        let i = kept.iter().position(|(n, _)| n == name).expect("a kept call");
        let (_, msg) = kept.remove(i);
        Scripted::reply(&self.conn, name, &msg, icon);
    }

    fn mute(&self, name: &str) {
        self.silent.lock().unwrap().push(name.to_string());
    }

    fn icon_is_now(&self, icon: &str) {
        *self.icon.lock().unwrap() = icon.to_string();
        self.conn.emit_signal(None::<&str>, "/Item", ITEM_IFACE, "NewIcon", &()).unwrap();
    }

    /// `n` calls `name` have come.
    fn got(&self, name: &str, n: usize) {
        wait_calls(&self.calls, name, |c| c.iter().filter(|l| *l == name).count() >= n);
    }
}

fn icon_of<'a>(key: &'a str, icon: &'a str) -> impl Fn(&HostEvent) -> Option<()> + 'a {
    move |e| matches!(e, HostEvent::Item(d) if d.key == key && d.icon.name == icon).then_some(())
}

/// The node that could not be read and the fetch it belongs to.
fn failure_of(key: &str) -> impl Fn(&HostEvent) -> Option<(i32, Option<u64>)> + '_ {
    move |e| match e {
        HostEvent::Menu { key: k, event: MenuEvent::Failed { parent, request, .. } } if k == key => Some((*parent, *request)),
        _ => None,
    }
}

fn layout_of<'a>(key: &'a str, label: &'a str) -> impl Fn(&HostEvent) -> Option<()> + 'a {
    move |e| matches!(e, HostEvent::Menu { key: k, event: MenuEvent::Layout { parent: 0, layout } } if k == key && layout.children.iter().any(|c| c.label == label)).then_some(())
}

/// A watcher, an item that is silent for `silent`, and an impatient host that has just been told of the item.
fn scripted(name: &str, silent: &[&str]) -> (TestBus, WatcherSide, Scripted, Rig) {
    let d = TestBus::start();
    let w = WatcherSide::start(&d, &[]);
    let item = Scripted::start(&d, silent);
    let rig = impatient_host(&d, &format!("org.kde.StatusNotifierHost-test-{name}"));
    rig.wait("watcher", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    w.registered(&item.key);
    (d, w, item, rig)
}

// one lost answer held the icon for ever: the refresh in flight never ended and every later signal waited for it
#[test]
fn an_icon_whose_read_was_not_answered_follows_the_next_signals() {
    let (_d, _w, item, rig) = scripted("lost-get", &[]);
    rig.wait("the item", icon_of(&item.key, "first"));
    item.mute("Get IconName");
    item.icon_is_now("second");
    item.got("Get IconName", 1);
    // while the first read is waited for: asked after its deadline
    item.icon_is_now("third");
    rig.wait("the icon after the lost answer", icon_of(&item.key, "third"));
}

// a program busy at the login answers its first GetAll later than the host waits: it is shown then
#[test]
fn an_item_that_answers_its_first_read_late_is_shown() {
    let (_d, _w, item, rig) = scripted("late-first", &["GetAll"]);
    item.got("GetAll", 1);
    assert!(rig.never(3000, |e| matches!(e, HostEvent::Item(_) | HostEvent::Gone(_)).then_some(())), "silence neither shows nor removes an item");
    item.answer("GetAll", "late");
    rig.wait("the item", icon_of(&item.key, "late"));
}

#[test]
fn a_late_answer_does_not_replace_a_newer_one() {
    let (_d, _w, item, rig) = scripted("late-old", &[]);
    rig.wait("the item", icon_of(&item.key, "first"));
    item.mute("Get IconName");
    item.icon_is_now("old");
    item.got("Get IconName", 1);
    item.icon_is_now("new");
    rig.wait("the newer read", icon_of(&item.key, "new"));
    item.answer("Get IconName", "old");
    // whatever is told after the late answer, the title's change included, shows the newer icon
    item.conn.emit_signal(None::<&str>, "/Item", ITEM_IFACE, "NewTitle", &()).unwrap();
    rig.wait("the item after NewTitle", |e| match e {
        HostEvent::Item(d) => {
            assert_eq!(d.icon.name, "new");
            Some(())
        }
        _ => None,
    });
    assert!(rig.never(300, icon_of(&item.key, "old")));
}

// a whole read of the item (the icon theme changed) that comes after a newer read of its icon is the older of the two
#[test]
fn a_late_whole_read_does_not_take_a_newer_icon_back() {
    let (_d, _w, item, rig) = scripted("late-whole", &[]);
    rig.wait("the item", icon_of(&item.key, "first"));
    item.mute("GetAll");
    rig.host.refresh_items(std::slice::from_ref(&item.key));
    item.got("GetAll", 2);
    item.icon_is_now("new");
    rig.wait("the newer read", icon_of(&item.key, "new"));
    item.answer("GetAll", "old");
    assert!(rig.never(300, icon_of(&item.key, "old")));
}

#[test]
fn a_menu_whose_about_to_show_is_not_answered_is_fetched_all_the_same() {
    let (_d, _w, item, rig) = scripted("mute-about", &["AboutToShow 0"]);
    rig.wait("the item", icon_of(&item.key, "first"));
    let _ = rig.host.fetch_menu(&item.key, "/Menu", 0);
    rig.wait("the layout", layout_of(&item.key, "first"));
    assert_eq!(calls_of(&item.calls).iter().filter(|c| c.contains("Show") || c.contains("Layout")).collect::<Vec<_>>(), ["AboutToShow 0", "GetLayout 0"]);
}

#[test]
fn a_layout_that_is_not_answered_is_a_failed_menu() {
    let (_d, _w, item, rig) = scripted("mute-layout", &["GetLayout 0"]);
    rig.wait("the item", icon_of(&item.key, "first"));
    let asked = rig.host.fetch_menu(&item.key, "/Menu", 0);
    assert_eq!(rig.wait("the failure", failure_of(&item.key)), (0, Some(asked)));
    // its answer is no menu any more
    item.got("GetLayout 0", 1);
    item.answer("GetLayout 0", "late");
    assert!(rig.never(300, |e| matches!(e, HostEvent::Menu { .. }).then_some(())));
}

// S1: the open menu is read again and that answer never comes, while the person enters a submenu: the failure is the root's, and the
// submenu's rows come
#[test]
fn a_lost_reading_of_the_root_is_no_failure_of_the_submenu() {
    let (_d, _w, item, rig) = scripted("lost-root", &["GetLayout 0", "GetLayout 5"]);
    rig.wait("the item", icon_of(&item.key, "first"));
    rig.host.refresh_menu(&item.key, "/Menu");
    item.got("GetLayout 0", 1);
    let entered = rig.host.fetch_menu(&item.key, "/Menu", 5);
    item.got("GetLayout 5", 1);
    assert_eq!(rig.wait("the lost root", failure_of(&item.key)), (0, None));
    assert_eq!(rig.wait("the lost submenu", failure_of(&item.key)), (5, Some(entered)));
    let again = rig.host.fetch_menu(&item.key, "/Menu", 5);
    assert_ne!(again, entered);
    rig.wait("the submenu", |e| matches!(e, HostEvent::Menu { event: MenuEvent::Layout { parent: 5, .. }, .. }).then_some(()));
}

// S1: the first click's deadline and the second click: what the host tells of the first bears the first one's number
#[test]
fn the_failure_of_a_click_is_not_that_of_the_next_one() {
    let (_d, _w, item, rig) = scripted("two-clicks", &["GetLayout 0"]);
    rig.wait("the item", icon_of(&item.key, "first"));
    let first = rig.host.fetch_menu(&item.key, "/Menu", 0);
    // the host has told of the failure, and nobody has read it yet when the next click comes
    let told = rig.wait("the first click's failure", failure_of(&item.key));
    let second = rig.host.fetch_menu(&item.key, "/Menu", 0);
    assert_eq!(told, (0, Some(first)));
    assert_ne!(told.1, Some(second));
    rig.wait("the second click's menu", layout_of(&item.key, "first"));
}

// T1: the host waits 25 s for an answer, a click does not: the menu comes without the answer to AboutToShow, or not at all
#[test]
fn a_menu_does_not_come_up_long_after_its_click() {
    let d = TestBus::start();
    let w = WatcherSide::start(&d, &[]);
    let item = Scripted::start(&d, &["AboutToShow 0"]);
    let rig = host(&d, "org.kde.StatusNotifierHost-test-click-deadline");
    rig.wait("watcher", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    w.registered(&item.key);
    rig.wait("the item", icon_of(&item.key, "first"));
    // the deadlines are 3 s and 4 s, the rest is for a loaded machine; the 25 s of the host are far away
    let limit = Duration::from_secs(15);
    let _ = rig.host.fetch_menu(&item.key, "/Menu", 0);
    rig.wait_within(limit, "the menu without AboutToShow", layout_of(&item.key, "first"));
    item.answer("AboutToShow 0", "first");
    assert!(rig.never(300, |e| matches!(e, HostEvent::Menu { .. }).then_some(())), "the late answer opens nothing");

    item.mute("GetLayout 0");
    let asked = rig.host.fetch_menu(&item.key, "/Menu", 0);
    assert_eq!(rig.wait_within(limit, "the click is over", failure_of(&item.key)), (0, Some(asked)));
    item.answer("GetLayout 0", "late");
    assert!(rig.never(300, |e| matches!(e, HostEvent::Menu { .. }).then_some(())), "nor does the late menu");

    // a menu that came empty and was filled then: its reading is still the click's
    item.mute("GetLayout 0");
    rig.host.refresh_awaited_menu(&item.key, "/Menu", asked);
    assert_eq!(rig.wait_within(limit, "the filled menu is lost", failure_of(&item.key)), (0, Some(asked)));
    item.answer("GetLayout 0", "late");

    // the menu changes while it is on its way: it opens, and the reading after it is that of an open menu, which nobody waits for
    item.mute("GetLayout 0");
    item.mute("GetLayout 0");
    let asked = rig.host.fetch_menu(&item.key, "/Menu", 0);
    item.got("GetLayout 0", 4);
    rig.host.refresh_awaited_menu(&item.key, "/Menu", asked);
    item.answer("GetLayout 0", "opened");
    rig.wait("the menu", layout_of(&item.key, "opened"));
    item.got("GetLayout 0", 5);
    assert!(rig.never(6000, failure_of(&item.key)));
    item.answer("GetLayout 0", "changed");
    rig.wait("its change", layout_of(&item.key, "changed"));
}

// the menu changed again while its layout was asked for, and that answer never came: the change is not forgotten with it
#[test]
fn a_change_told_during_a_lost_layout_is_read_after_it() {
    let (_d, _w, item, rig) = scripted("lost-layout", &["GetLayout 0"]);
    rig.wait("the item", icon_of(&item.key, "first"));
    rig.host.refresh_menu(&item.key, "/Menu");
    item.got("GetLayout 0", 1);
    rig.host.refresh_menu(&item.key, "/Menu");
    // a click that waited for the menu is told, so nothing opens by itself later
    rig.wait("the lost layout", |e| matches!(e, HostEvent::Menu { event: MenuEvent::Failed { .. }, .. }).then_some(()));
    rig.wait("the changed menu", layout_of(&item.key, "first"));
}

// the second click does not depend on what became of the first, and the open menu follows its item
#[test]
fn a_menu_asked_for_again_comes_and_is_refreshed_though_the_first_answer_never_came() {
    let d = TestBus::start();
    let w = WatcherSide::start(&d, &[]);
    let item = Scripted::start(&d, &["AboutToShow 0"]);
    // nothing here comes from a deadline: the host's is 25 s, and the first click's wait ends with the second click
    let rig = host(&d, "org.kde.StatusNotifierHost-test-again");
    rig.wait("watcher", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    w.registered(&item.key);
    rig.wait("the item", icon_of(&item.key, "first"));
    let _ = rig.host.fetch_menu(&item.key, "/Menu", 0);
    item.got("AboutToShow 0", 1);
    let _ = rig.host.fetch_menu(&item.key, "/Menu", 0);
    rig.wait("the menu of the second click", layout_of(&item.key, "first"));
    *item.icon.lock().unwrap() = "changed".into();
    rig.host.refresh_menu(&item.key, "/Menu");
    rig.wait("the menu after its change", layout_of(&item.key, "changed"));
    // the first click's answer opens nothing
    item.answer("AboutToShow 0", "first");
    assert!(rig.never(300, |e| matches!(e, HostEvent::Menu { .. }).then_some(())));
}

// a program with a modal window inside `Activate` is silent by right: no menu comes up by itself
#[test]
fn an_activate_that_is_not_answered_is_no_failed_activate() {
    let (_d, _w, item, rig) = scripted("mute-activate", &["Activate"]);
    rig.wait("the item", icon_of(&item.key, "first"));
    rig.host.act(&item.key, Action::Activate, 1, 2, Some(1), None);
    item.got("Activate", 1);
    assert!(rig.never(3000, |e| matches!(e, HostEvent::ActivateFailed { .. }).then_some(())));
}

// ------------------------------------------------------------------------------------------------ dbus::listen

// The session ends with its bus: the host reports every item gone and the watcher absent, and comes back on the bus that is there now
#[test]
fn the_items_go_with_the_bus_and_the_host_returns_on_the_next_one() {
    let a = TestBus::start();
    let b = TestBus::start();
    let address = Arc::new(Mutex::new(a.address().to_string()));
    let for_worker = Arc::clone(&address);
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let emit: Emit = Arc::new(move |e| {
        let _ = tx.lock().unwrap().send(e);
    });
    let host = sky_panel::tray::spawn_with(
        move || {
            let current = for_worker.lock().unwrap().clone();
            sky_panel::dbus::connect(&current.parse()?)
        },
        emit,
        "org.kde.StatusNotifierHost-test-listen".to_string(),
        "breeze".to_string(),
    )
    .expect("spawn");
    let rig = Rig { host, rx };

    let w = WatcherSide::start(&a, &[]);
    let app = App::start(&a, None, vec![Spec::new("plain")]);
    rig.wait("watcher on the first bus", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    w.registered(&app.keys[0]);
    rig.item(&app.keys[0]);
    let key = app.keys[0].clone();

    let w2 = WatcherSide::start(&b, &[]);
    let app2 = App::start(&b, None, vec![Spec::new("plain")]);
    *address.lock().unwrap() = b.address().to_string();
    drop(a);
    rig.wait("the item of the first bus is gone", |e| matches!(e, HostEvent::Gone(k) if *k == key).then_some(()));
    rig.wait("the watcher is absent", |e| matches!(e, HostEvent::Watcher { present: false }).then_some(()));
    rig.wait("watcher on the second bus", |e| matches!(e, HostEvent::Watcher { present: true }).then_some(()));
    w2.registered(&app2.keys[0]);
    rig.item(&app2.keys[0]);
    drop((w, app));
}
