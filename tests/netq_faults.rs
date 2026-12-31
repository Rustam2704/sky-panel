//! Faults of the measuring loop that the original `netqd` had too, so that no recorded example of it (`tests/netq_fixtures.rs`) can
//! show them: a read of `/proc/net/route` or `/proc/net/dev` that fails, and a route that moves while its gateway stays the same.
//!
//! The real [`Engine`] on the real [`FsSources`], whose `/proc` is a folder of the test: a failed read is a file that is not there.
//! The probes record what they are told and always have the same summary; the link is always the Wi-Fi one.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;

use sky_panel::data::netq::{Engine, Frame, FsSources, LinkSource, PingView};
use sky_panel::data::nm::{Kind, LinkState};
use sky_panel::data::ping::{Num, Probe, Summary};

/// One `retarget`: the target, the interval, `force`.
type Told = (Option<String>, u32, bool);

/// A probe that has good samples and records its `retarget`s; it is alive unless the test says it died.
#[derive(Default)]
struct Recorded {
    told: Vec<Told>,
    died: bool,
}

impl Probe for Recorded {
    fn retarget(&mut self, target: Option<&str>, interval: u32, force: bool) {
        self.told.push((target.map(str::to_string), interval, force));
        self.died = false;
    }
    fn alive(&self) -> bool {
        !self.died
    }
    fn summary(&mut self, _now: f64) -> Option<Summary> {
        Some(Summary { now: Some(Num::Float(25.0)), median: Some(Num::Float(24.0)), loss: 0, lost: 0, fresh: true, window: 10 })
    }
}

struct WifiLink;

impl LinkSource for WifiLink {
    fn refresh(&mut self, _iface: Option<&str>, _now: f64) {}
    fn state(&self) -> LinkState {
        LinkState { kind: Some(Kind::Wifi), ssid: Some("Home".into()), ..LinkState::default() }
    }
}

type Loop = Engine<Recorded, WifiLink, FsSources>;

/// The engine and the `/proc` it reads.
struct Bench {
    engine: Loop,
    proc_root: PathBuf,
}

const ROUTE_HEAD: &str = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\n";
const DEV_HEAD: &str = "Inter-|   Receive |  Transmit\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n";
/// `192.168.1.1` and `192.168.5.1` as the kernel prints them
const GW1: &str = "0101A8C0";
const GW5: &str = "0105A8C0";

impl Bench {
    fn new(name: &str) -> Bench {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("netq-faults-{name}-{}", std::process::id()));
        std::fs::create_dir_all(root.join("net")).expect("the test's /proc");
        let io = FsSources { proc_root: root.clone(), sys_root: root.join("sys"), speed: root.join("speed.json") };
        Bench { engine: Engine::new(Recorded::default(), Recorded::default(), WifiLink, io), proc_root: root }
    }

    /// `None`: the file cannot be read.
    fn put(&self, file: &str, text: Option<&str>) {
        let path = self.proc_root.join(file);
        match text {
            Some(text) => std::fs::write(path, text).expect("write"),
            None => std::fs::remove_file(path).expect("remove"),
        }
    }

    fn route(&self, iface: &str, gateway: &str) {
        self.put("net/route", Some(&format!("{ROUTE_HEAD}{iface}\t00000000\t{gateway}\t0003\t0\t0\t600\t00000000\n")));
    }

    fn counters(&self, iface: &str, rx: i64, tx: i64) {
        self.put("net/dev", Some(&format!("{DEV_HEAD}    lo: 100 5 0 0 0 0 0 0 200 5 0 0 0 0 0 0\n{iface}: {rx} 10 0 0 0 0 0 0 {tx} 10 0 0 0 0 0 0\n")));
    }

    /// One pass, with what the router probe and the internet probe were told in it.
    fn pass(&mut self, t: f64) -> (Frame, Vec<Told>, Vec<Told>) {
        self.engine.router.told.clear();
        self.engine.internet.told.clear();
        let frame = self.engine.iterate(t);
        (frame, self.engine.router.told.clone(), self.engine.internet.told.clone())
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.proc_root);
    }
}

fn path(f: &Frame) -> (Option<&str>, Option<&str>) {
    (f.iface.as_deref(), f.gateway.as_deref())
}

#[test]
fn a_route_table_that_cannot_be_read_leaves_the_route_and_the_probes_as_they_are() {
    let mut b = Bench::new("route");
    b.route("wlan0", GW1);
    let (f, _, _) = b.pass(1000.0);
    assert_eq!((path(&f), f.verdict.as_str()), ((Some("wlan0"), Some("192.168.1.1")), "Connection is fine"));
    b.pass(1003.0);

    b.put("net/route", None);
    let (f, router, internet) = b.pass(1006.0);
    assert_eq!((router, internet), (vec![], vec![]), "the failed look tells the probes nothing");
    assert_eq!((path(&f), f.verdict.as_str(), &f.ping), ((Some("wlan0"), Some("192.168.1.1")), "Connection is fine", &PingView::Reading(Some(25.0))));

    // the next look is the next one of every 5 s, not a quicker one, and what it reads counts
    b.route("wlan0", GW5);
    let (f, router, _) = b.pass(1011.0);
    assert_eq!((f.gateway.as_deref(), router), (Some("192.168.1.1"), vec![]), "no look before its time");
    let (f, router, _) = b.pass(1012.0);
    assert_eq!((f.gateway.as_deref(), router), (Some("192.168.5.1"), vec![(Some("192.168.5.1".to_string()), 5, true)]));
}

#[test]
fn a_route_table_without_a_default_route_is_no_network() {
    for (name, table) in [("empty", ""), ("head", ROUTE_HEAD)] {
        let mut b = Bench::new(name);
        b.route("wlan0", GW1);
        b.pass(1000.0);
        b.put("net/route", Some(table));
        let (f, router, internet) = b.pass(1006.0);
        assert_eq!((path(&f), f.verdict.as_str(), &f.ping), ((None, None), "No network connection", &PingView::Off), "{name}");
        assert_eq!((router, internet), (vec![(None, 5, true)], vec![(None, 1, true)]), "{name}");
    }
}

#[test]
fn a_path_that_moved_in_either_half_starts_both_probes_anew() {
    // the same network by Wi-Fi and then by cable; another gateway on the same interface; both at once
    for (name, iface, gw, gateway) in [("iface", "enp1s0", GW1, "192.168.1.1"), ("gateway", "wlan0", GW5, "192.168.5.1"), ("both", "enp1s0", GW5, "192.168.5.1")] {
        let mut b = Bench::new(&format!("moved-{name}"));
        b.route("wlan0", GW1);
        b.pass(1000.0);
        let (_, router, internet) = b.pass(1006.0);
        assert_eq!((router, internet), (vec![], vec![]), "{name}: a look that finds the same path");
        b.route(iface, gw);
        let (f, router, internet) = b.pass(1012.0);
        assert_eq!(path(&f), (Some(iface), Some(gateway)), "{name}");
        assert_eq!((router, internet), (vec![(Some(gateway.to_string()), 5, true)], vec![(Some("1.1.1.1".to_string()), 1, true)]), "{name}");
        let (_, router, internet) = b.pass(1018.0);
        assert_eq!((router, internet), (vec![], vec![]), "{name}: the path it moved to is the path now");
    }
}

#[test]
fn a_probe_that_died_is_started_again_alone() {
    let mut b = Bench::new("died");
    b.route("wlan0", GW1);
    b.pass(1000.0);
    b.engine.router.died = true;
    let (_, router, internet) = b.pass(1006.0);
    assert_eq!((router, internet), (vec![(Some("192.168.1.1".to_string()), 5, true)], vec![]));
    b.engine.internet.died = true;
    let (_, router, internet) = b.pass(1012.0);
    assert_eq!((router, internet), (vec![], vec![(Some("1.1.1.1".to_string()), 1, true)]));
}

/// The rates of the tooltip's last line.
fn rates(f: &Frame) -> &str {
    f.tooltip.lines().find_map(|l| l.strip_prefix("Interface: wlan0   ")).expect("the interface line")
}

/// The ways the counters give no reading: the file cannot be read, the interface has no row, its row is not numbers.
const NO_READING: [(&str, Option<&str>); 3] = [("no-file", None), ("no-row", Some("    lo: 100 5 0 0 0 0 0 0 200 5 0 0 0 0 0 0\n")), ("bad-row", Some("wlan0: 1000 10\n"))];

#[test]
fn a_pass_without_the_counters_shows_no_rate_and_the_next_one_the_mean_since_the_last_reading() {
    for (name, table) in NO_READING {
        let mut b = Bench::new(name);
        b.route("wlan0", GW1);
        b.counters("wlan0", 50_000_000_000, 7_000_000_000);
        b.pass(1000.0);
        b.put("net/dev", table);
        let (failed, _, _) = b.pass(1001.0);
        b.counters("wlan0", 50_000_000_000 + 8192, 7_000_000_000 + 4096);
        let (next, _, _) = b.pass(1002.0);
        assert_eq!((rates(&failed), rates(&next)), ("\u{2193} 0 B/s   \u{2191} 0 B/s", "\u{2193} 4 KB/s   \u{2191} 2 KB/s"), "{name}");
    }
}

#[test]
fn the_first_reading_after_passes_without_one_is_a_base_and_no_rate() {
    for (name, table) in NO_READING {
        let mut b = Bench::new(&format!("first-{name}"));
        b.route("wlan0", GW1);
        if table.is_some() {
            b.put("net/dev", table);
        }
        b.pass(1000.0);
        b.counters("wlan0", 50_000_000_000, 7_000_000_000);
        let (first, _, _) = b.pass(1001.0);
        b.counters("wlan0", 50_000_000_000 + 4096, 7_000_000_000 + 2048);
        let (second, _, _) = b.pass(1002.0);
        assert_eq!((rates(&first), rates(&second)), ("\u{2193} 0 B/s   \u{2191} 0 B/s", "\u{2193} 4 KB/s   \u{2191} 2 KB/s"), "{name}");
    }
}
