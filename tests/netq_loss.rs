//! Negative scenario 2.3a (40-plan §5.5, `BENCH nm-loss` at integration level with fakes): NetworkManager's name lost and the bus gone,
//! the interface removed, the ping target unreachable. Each kills the source, checks the visible result (the frame the items draw and
//! the text of `netq.json`), restores the source and checks the recovery.
//!
//! * NM: a stand-in for `org.freedesktop.NetworkManager` on a PRIVATE `dbus-daemon` (not the system bus), the real `NmBus` (zbus, the
//!   same socket-first connection as `dbus::connect`), the real `Link`; `nmcli` and `/proc/net/wireless` are scripted. Skipped with a
//!   message when `dbus-daemon` is not installed.
//! * Interface removed: the real `Engine` on scripted files and probes (the route file loses its row, then gets it back).
//! * Target unreachable: the real `Pinger` on a socket pair that does not answer (and then answers), through the real `Engine`.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::cell::RefCell;
use std::io::{BufRead, BufReader};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixDatagram;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sky_panel::data::netq::{Art, Engine, Frame, LinkSource, PingView, Sources, Tone, counters_from_text, route_from_text};
use sky_panel::data::nm::{Link, LinkProbe, LinkState, NmBus, NmError, SignalSource, connect_with_timeout};
use sky_panel::data::ping::{Pinger, Probe, Summary, Wire, mono};
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::zvariant::{ObjectPath, OwnedObjectPath};
use zbus::{Address, interface};

const TARGET_TMP: &str = env!("CARGO_TARGET_TMPDIR");
const NM: &str = "org.freedesktop.NetworkManager";

// ---------------------------------------------------------------------------------------------------------------
// NetworkManager lost
// ---------------------------------------------------------------------------------------------------------------

struct Daemon {
    child: Child,
    address: String,
}

impl Daemon {
    fn start() -> Option<Daemon> {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .arg(format!("--address=unix:tmpdir={TARGET_TMP}"))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut line = String::new();
        BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
        Some(Daemon { child, address: line.trim().to_string() })
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.kill();
    }
}

struct FakeNmRoot {
    iface: String,
}

#[interface(name = "org.freedesktop.NetworkManager")]
impl FakeNmRoot {
    fn get_device_by_ip_iface(&self, iface: &str) -> zbus::fdo::Result<OwnedObjectPath> {
        if iface == self.iface {
            Ok(OwnedObjectPath::from(ObjectPath::try_from("/org/freedesktop/NetworkManager/Devices/1").map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?))
        } else {
            Err(zbus::fdo::Error::Failed("unknown device".into()))
        }
    }
}

struct FakeDevice;

#[interface(name = "org.freedesktop.NetworkManager.Device")]
impl FakeDevice {
    #[zbus(property)]
    fn device_type(&self) -> u32 {
        2
    }
}

struct FakeWireless;

#[interface(name = "org.freedesktop.NetworkManager.Device.Wireless")]
impl FakeWireless {
    #[zbus(property)]
    fn active_access_point(&self) -> OwnedObjectPath {
        OwnedObjectPath::from(ObjectPath::try_from("/org/freedesktop/NetworkManager/AccessPoint/7").expect("path"))
    }
}

struct FakeAp {
    ssid: Vec<u8>,
    strength: u8,
}

#[interface(name = "org.freedesktop.NetworkManager.AccessPoint")]
impl FakeAp {
    #[zbus(property)]
    fn ssid(&self) -> Vec<u8> {
        self.ssid.clone()
    }

    #[zbus(property)]
    fn strength(&self) -> u8 {
        self.strength
    }
}

fn fake_nm(address: &str, iface: &str, ssid: &str, strength: u8) -> Connection {
    Builder::address(address)
        .expect("address")
        .name(NM)
        .expect("name")
        .serve_at("/org/freedesktop/NetworkManager", FakeNmRoot { iface: iface.to_string() })
        .expect("root")
        .serve_at("/org/freedesktop/NetworkManager/Devices/1", FakeDevice)
        .expect("device")
        .serve_at("/org/freedesktop/NetworkManager/Devices/1", FakeWireless)
        .expect("wireless")
        .serve_at("/org/freedesktop/NetworkManager/AccessPoint/7", FakeAp { ssid: ssid.as_bytes().to_vec(), strength })
        .expect("ap")
        .build()
        .expect("fake NetworkManager")
}

/// The real NetworkManager client, the other sources scripted.
struct BusProbe {
    nm: NmBus,
    nmcli: Option<String>,
    wireless: Option<String>,
    signal: SignalSource,
}

impl LinkProbe for BusProbe {
    fn nm_device(&mut self, iface: &str) -> Result<(String, u32), NmError> {
        self.nm.device(iface)
    }
    fn nm_wifi(&mut self, device: &str) -> Result<Option<(String, i64)>, NmError> {
        self.nm.wifi(device)
    }
    fn nmcli(&mut self) -> Option<String> {
        self.nmcli.clone()
    }
    fn signal_dbm(&mut self, iface: &str, percent: Option<i64>) -> Option<i64> {
        self.signal.dbm(self.wireless.as_deref(), iface, percent, &mut |_| None)
    }
}

const WIRELESS: &str = "Inter-| sta-|   Quality        |   Discard packets               |      Missed WE\n face | tus | link level noise |  nobuf  retry   misc  | beacon | 22\n wlan0: 0000   70.  -52.  -256        0      0      0      0      0        0\n";

// parity: D1-016..D1-019, D1-038..D1-047 negative scenario 2.3a: "NM name lost / interface removed"
#[test]
fn networkmanager_name_lost_then_the_bus_gone_then_back() {
    let Some(mut daemon) = Daemon::start() else {
        eprintln!("SKIP: dbus-daemon is not available");
        return;
    };
    let address = Address::try_from(daemon.address.as_str()).expect("address");
    let connect = move || connect_with_timeout(&address, Duration::from_secs(2));
    let mut probe = BusProbe { nm: NmBus::with_connect(Box::new(connect)), nmcli: Some("*:61:From nmcli\n".into()), wireless: Some(WIRELESS.into()), signal: SignalSource::new() };
    let mut link = Link::new();

    // 1. NetworkManager answers: its ssid and strength, the dBm from the proc table
    let nm = fake_nm(&daemon.address, "wlan0", "Home", 70);
    link.refresh(Some("wlan0"), 100.0, &mut probe);
    assert_eq!((link.state.ssid.as_deref(), link.state.signal, link.state.dbm), (Some("Home"), Some(70), Some(-52)), "{:?}", link.state);

    // 2. the name is lost: within the 10 s cache nothing is asked (the picture stays), after it the NAME of the interface decides the
    // kind and nmcli gives the details, as in the original; no panic, no hang
    nm.release_name(NM).expect("release");
    drop(nm);
    link.refresh(Some("wlan0"), 105.0, &mut probe);
    assert_eq!(link.state.ssid.as_deref(), Some("Home"), "cache");
    let started = Instant::now();
    link.refresh(Some("wlan0"), 110.0, &mut probe);
    assert!(started.elapsed() < Duration::from_secs(3), "a lost name answers at once (ServiceUnknown), not after a timeout");
    assert_eq!((link.state.kind, link.state.ssid.as_deref(), link.state.signal), (Some(sky_panel::data::nm::Kind::Wifi), Some("From nmcli"), Some(61)), "{:?}", link.state);
    let (art, tip) = sky_panel::data::netq::link_markup(&link.state, Some("wlan0"), true, None);
    assert_eq!(art, Art::Fan { signal: Some(61), dbm: Some(-52) });
    assert_eq!(tip, "From nmcli (-52 dBm, 61%)");

    // 3. the name comes back: the same client, the same connection, the next look after the cache is NetworkManager's again
    let _nm = fake_nm(&daemon.address, "wlan0", "Home", 80);
    link.refresh(Some("wlan0"), 119.0, &mut probe);
    assert_eq!(link.state.ssid.as_deref(), Some("From nmcli"), "cache");
    link.refresh(Some("wlan0"), 120.0, &mut probe);
    assert_eq!((link.state.ssid.as_deref(), link.state.signal), (Some("Home"), Some(80)), "{:?}", link.state);

    // 4. the bus itself goes away: the dead connection is dropped, nmcli carries on, nothing panics
    daemon.kill();
    link.refresh(Some("wlan0"), 130.0, &mut probe);
    assert_eq!((link.state.kind, link.state.ssid.as_deref()), (Some(sky_panel::data::nm::Kind::Wifi), Some("From nmcli")), "{:?}", link.state);
    // and without nmcli too: the kind from the name, no details, a plain "Wi-Fi" line
    probe.nmcli = None;
    link.refresh(Some("wlan0"), 140.0, &mut probe);
    assert_eq!((link.state.kind, link.state.ssid.clone(), link.state.signal), (Some(sky_panel::data::nm::Kind::Wifi), None, None));
    let (art, tip) = sky_panel::data::netq::link_markup(&link.state, Some("wlan0"), true, None);
    assert_eq!((art, tip.as_str()), (Art::Fan { signal: None, dbm: None }, "Wi-Fi"));
}

// ---------------------------------------------------------------------------------------------------------------
// interface removed, target unreachable
// ---------------------------------------------------------------------------------------------------------------

struct Files {
    route: Rc<RefCell<String>>,
    netdev: Rc<RefCell<String>>,
}

impl Sources for Files {
    fn route(&mut self) -> (Option<String>, Option<String>) {
        route_from_text(&self.route.borrow())
    }
    fn counters(&mut self, iface: &str) -> (i64, i64) {
        counters_from_text(&self.netdev.borrow(), iface)
    }
    fn speed_file(&mut self) -> Option<String> {
        None
    }
    fn wired_speed_file(&mut self, _iface: &str) -> Option<String> {
        None
    }
}

struct FixedLink(LinkState);

impl LinkSource for FixedLink {
    fn refresh(&mut self, iface: Option<&str>, _now: f64) {
        if iface.is_none() {
            self.0 = LinkState::default();
        } else if self.0.iface.is_none() {
            self.0 = LinkState { iface: iface.map(str::to_string), kind: Some(sky_panel::data::nm::Kind::Wifi), ssid: Some("Home".into()), signal: Some(70), dbm: Some(-52) };
        }
    }
    fn state(&self) -> LinkState {
        self.0.clone()
    }
}

#[derive(Default)]
struct Log(Rc<RefCell<Vec<Option<String>>>>);

struct Recorded {
    log: Log,
    summary: Summary,
}

impl Probe for Recorded {
    fn retarget(&mut self, target: Option<&str>, _interval: u32, _force: bool) {
        self.log.0.borrow_mut().push(target.map(str::to_string));
    }
    fn alive(&self) -> bool {
        true
    }
    fn summary(&mut self, _now: f64) -> Option<Summary> {
        Some(self.summary)
    }
}

const ROUTE: &str = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\nwlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\n";
const NETDEV: &str = "Inter-|   Receive |  Transmit\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\nwlan0: 1000 10 0 0 0 0 0 0 2000 10 0 0 0 0 0 0\n";

fn good() -> Summary {
    Summary { now: Some(sky_panel::data::ping::Num::Float(25.0)), median: Some(sky_panel::data::ping::Num::Float(24.0)), loss: 0, lost: 0, fresh: true, window: 10 }
}

// parity: D1-056..D1-058, D1-084..D1-111 negative scenario 2.3a: "interface removed"
#[test]
fn the_interface_removed_and_back() {
    let (route, netdev) = (Rc::new(RefCell::new(ROUTE.to_string())), Rc::new(RefCell::new(NETDEV.to_string())));
    let (ilog, rlog) = (Log::default(), Log::default());
    let (ilog2, rlog2) = (Log(ilog.0.clone()), Log(rlog.0.clone()));
    let mut engine = Engine::new(Recorded { log: rlog, summary: good() }, Recorded { log: ilog, summary: good() }, FixedLink(LinkState::default()), Files { route: route.clone(), netdev });

    let f = engine.iterate(1000.0);
    assert_eq!((f.art.clone(), f.verdict.as_str(), f.iface.as_deref()), (Art::Fan { signal: Some(70), dbm: Some(-52) }, "Connection is fine", Some("wlan0")));
    assert!(f.json.contains("\"gateway\": \"192.168.1.1\", \"iface\": \"wlan0\""), "{}", f.json);

    // the interface is removed: the route file has no default row any more
    *route.borrow_mut() = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\n".to_string();
    assert_eq!(engine.iterate(1002.0).iface.as_deref(), Some("wlan0"), "the route is looked at every 5 s, not every second");
    let f = engine.iterate(1006.0);
    assert_eq!((f.art.clone(), f.ping.clone(), f.verdict.as_str(), f.link_tip.as_str()), (Art::Off, PingView::Off, "No network connection", "No link"));
    assert!(f.json.starts_with("{\"verdict\": \"No network connection\", ") && f.json.ends_with("\"gateway\": null, \"iface\": null, \"down\": 0.0, \"up\": 0.0}"), "{}", f.json);
    assert_eq!(rlog2.0.borrow().last(), Some(&None), "the router probe is stopped");
    assert_eq!(ilog2.0.borrow().last(), Some(&None), "the internet probe is stopped");

    // it comes back
    *route.borrow_mut() = ROUTE.to_string();
    let f = engine.iterate(1012.0);
    assert_eq!((f.art, f.verdict.as_str()), (Art::Fan { signal: Some(70), dbm: Some(-52) }, "Connection is fine"));
    assert_eq!(rlog2.0.borrow().last(), Some(&Some("192.168.1.1".to_string())));
    assert_eq!(ilog2.0.borrow().last(), Some(&Some("1.1.1.1".to_string())));
}

/// A wire that is a datagram socket: the far end answers only while `answer` is set.
struct PairWire {
    near: UnixDatagram,
}

impl Wire for PairWire {
    fn send(&mut self, seq: u16) -> std::io::Result<()> {
        self.near.send(&seq.to_be_bytes()).map(|_| ())
    }
    fn fd(&self) -> BorrowedFd<'_> {
        self.near.as_fd()
    }
    fn recv(&mut self) -> std::io::Result<Option<u16>> {
        let mut b = [0u8; 2];
        match self.near.recv(&mut b) {
            Ok(_) => Ok(Some(u16::from_be_bytes(b))),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// A pinger on a pair whose far end reflects every request back while `answer` is true; the thread ends when `done` is set.
fn pinger(window: i64, answer: Arc<AtomicBool>, done: Arc<AtomicBool>) -> Pinger {
    let connect: sky_panel::data::ping::Connect = Box::new(move |_ip| {
        let (near, far) = UnixDatagram::pair()?;
        near.set_nonblocking(true)?;
        far.set_read_timeout(Some(Duration::from_millis(50)))?;
        let (answer, done) = (answer.clone(), done.clone());
        std::thread::spawn(move || {
            let mut b = [0u8; 2];
            while !done.load(Ordering::SeqCst) {
                if far.recv(&mut b).is_ok() && answer.load(Ordering::SeqCst) {
                    let _ = far.send(&b);
                }
            }
        });
        Ok(Box::new(PairWire { near }) as Box<dyn Wire>)
    });
    Pinger::with_connect(window, connect)
}

// parity: D1-059..D1-071, D1-090..D1-103 negative scenario 2.3a: "ping target unreachable"
#[test]
fn the_ping_target_unreachable_and_answering_again() {
    let (answer, done) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (route, netdev) = (Rc::new(RefCell::new(ROUTE.to_string())), Rc::new(RefCell::new(NETDEV.to_string())));
    let link = FixedLink(LinkState::default());
    let mut engine = Engine::new(pinger(30, answer.clone(), done.clone()), pinger(10, answer.clone(), done.clone()), link, Files { route, netdev });
    let started = Instant::now();
    let frame = |engine: &mut Engine<Pinger, FixedLink, Files>| -> Frame { engine.iterate(mono()) };

    // nothing answers: the first packet is not yet a loss (-O: one interval late), then the lost samples arrive
    let first = frame(&mut engine);
    assert_eq!(first.ping, PingView::Measuring, "no fresh sample yet: three dots");
    std::thread::sleep(Duration::from_millis(2300));
    let f = frame(&mut engine);
    let internet = f.internet.expect("lost samples exist");
    assert!(internet.lost >= 2 && internet.loss == 100 && internet.now.is_none() && internet.median.is_none(), "{internet:?}");
    assert_eq!((f.ping.clone(), f.ping_tone), (PingView::Reading(None), Tone::Crit), "a red dash: the last probe failed");
    // the router is pinged every 5 s: it has no sample yet, so only the provider side is blamed
    assert_eq!((f.verdict.as_str(), f.router), ("Slow: provider / internet", None));
    assert!(f.tooltip.contains("Router (192.168.1.1): no data"), "{}", f.tooltip);
    assert!(f.tooltip.contains("Internet (1.1.1.1): now \u{2014} ms, median \u{2014} ms, loss 100% (last 10 s)"), "{}", f.tooltip);
    assert!(f.json.contains("\"verdict\": \"Slow: provider / internet\"") && f.json.contains("\"now\": null, \"median\": null, \"loss\": 100"), "{}", f.json);

    // it answers again: fresh samples, the dash goes, the verdict recovers once the lost ones age out of the window; the reading is a number at once
    answer.store(true, Ordering::SeqCst);
    let until = Instant::now() + Duration::from_secs(4);
    let mut f = frame(&mut engine);
    while !matches!(f.ping, PingView::Reading(Some(_))) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
        f = frame(&mut engine);
    }
    assert!(matches!(f.ping, PingView::Reading(Some(ms)) if ms < 1000.0), "{:?} after {:?}", f.ping, started.elapsed());
    assert_eq!(f.ping_tone, Tone::Accent);
    done.store(true, Ordering::SeqCst);
}

/// Read-only look at THIS machine (run with `--ignored`): the real engine on the real `/proc`, the real system bus and the real ICMP
/// socket for six seconds. Nothing is written; the frame is printed and compared with what the running `netqd` published.
#[test]
#[ignore = "live: reads /proc, asks the system bus, pings the router and 1.1.1.1"]
fn live_read_only_run() {
    let env = |k: &str| std::env::var(k).ok();
    let mut engine = sky_panel::data::netq::system(&env).expect("engine");
    let mut last = None;
    for _ in 0..6 {
        last = Some(engine.iterate(mono()));
        std::thread::sleep(Duration::from_secs(1));
    }
    let f = last.expect("frame");
    println!("ART {:?}\nPING {:?}\nTIP\n{}\nWIFI TIP\n{}\nJSON {}", f.art, f.ping, f.tooltip, f.wifi_tooltip, f.json);
    let theirs = std::fs::read_to_string(sky_panel::data::netq::state_path(&env)).unwrap_or_default();
    println!("NETQD JSON {theirs}");
}
