//! Step 2.3a, logic and pictures of the wifi and ping items against `netqd` (0.7 fixtures `netqd.json`, 123 cases, and
//! `netqd-pinger.json`): every case of `netqd.json` is replayed through the Rust code (`write_wifi_icon`, `ethernet_svg`, `fmt`/`colour`,
//! `rate`, `reading_svg`, `word_svg`, `line`, `split_fields`, `route_from_text`, `link_kind`, `wired_speed`, `signal_dbm`, `Link.refresh`,
//! `Link.markup` and the `main()` loop pass by pass, files compared as text), plus the picture oracle of step 0.6 (QtSvg references).
//!
//! Not replayed here, by design (deviation M-2302): the two `netqd-pinger.json` cases that exercise the `ping` subprocess (`Pinger._read`
//! parses the lines of `ping -O`, `Pinger.retarget` checks the `Popen` arguments): the panel opens the ICMP socket itself, see
//! `data::ping`. `Pinger.summary`, `counters` and `default_route` of that file are replayed.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;

use serde_json::Value as J;
use sky_panel::data::netq::{Art, Engine, FsSources, LinkSource, NetColors, Route, Sources, Tone, colour, counters_from_text, fmt, line, link_markup, rate, route_from_text};
use sky_panel::data::nm::{Kind, Link, LinkProbe, LinkState, NmError, SignalSource, link_kind, split_fields, wired_speed_text, wireless_level};
use sky_panel::data::ping::{Num, Probe, Samples, Summary};
use sky_panel::items::ping::PingArt;
use sky_panel::items::wifi::{art_svg, ethernet_svg, wifi_svg};
use sky_panel::render::glyphs::Glyphs;

mod common;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const THEME: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop/theme.json");
const ETHERNET: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop/ethernet.svg");
const DIABLO: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/Diablo.ttf");
const CYR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/DiabloCyr.ttf");
const MANIFEST: &str = concat!(env!("SKY_SAMPLES"), "/2026-11-04-panel-rust/oracle/pictures/manifest.json");

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be,
        0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa,
        0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85,
        0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3,
        0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f,
        0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

/// The fixture through the repo's own JSON loader (serde_json's float parser is not round-trip exact).
fn json(path: &str) -> J {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    sky_panel::settings::pyvalue::parse(&text).expect("json").to_serde()
}

fn cases() -> Vec<J> {
    json(&format!("{FIXTURES}/netqd.json"))["cases"].as_array().expect("cases").clone()
}

fn case(name: &str) -> J {
    cases().into_iter().find(|c| c["name"] == name).unwrap_or_else(|| panic!("case {name}"))
}

fn colors() -> NetColors {
    NetColors::from_theme(&std::fs::read_to_string(THEME).expect("theme")).expect("colours")
}

fn ethernet_source() -> String {
    std::fs::read_to_string(ETHERNET).expect("ethernet.svg")
}

fn art() -> PingArt {
    PingArt::new(Glyphs::diablo(Path::new(DIABLO), Path::new(CYR)).expect("fonts"), colors(), "Diablo 18", 144.0).expect("art")
}

/// `html.escape(text, quote=False)`: netqd wrote markup files, the panel holds plain text; applied where the original's text is
/// rebuilt or compared.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn s(v: &J) -> &str {
    v.as_str().expect("string")
}

fn opt_i64(v: &J) -> Option<i64> {
    v.as_i64()
}

fn num(v: &J) -> Option<Num> {
    match v {
        J::Null => None,
        J::Number(n) if n.is_i64() => Some(Num::Int(n.as_i64().expect("int"))),
        J::Number(n) => Some(Num::Float(n.as_f64().expect("float"))),
        other => panic!("number {other}"),
    }
}

fn summary(v: &J) -> Option<Summary> {
    if v.is_null() {
        return None;
    }
    Some(Summary { now: num(&v["now"]), median: num(&v["median"]), loss: v["loss"].as_i64().expect("loss"), lost: v["lost"].as_i64().expect("lost"), fresh: v["fresh"].as_bool().unwrap_or(false), window: v["window"].as_i64().expect("window") })
}

fn tone_hex<'a>(c: &'a NetColors, hex: &str) -> &'a str {
    [&c.accent, &c.warn, &c.crit, &c.dim].into_iter().find(|h| h.as_str() == hex).unwrap_or_else(|| panic!("colour {hex}")).as_str()
}

// parity: D1-001..D1-008, D1-075
#[test]
fn constants_match_the_original() {
    let c = case("constants");
    let want = &c["expected"];
    let colors = colors();
    let got = [&colors.accent, &colors.warn, &colors.crit, &colors.dim];
    for (g, w) in got.iter().zip(want["ACCENT_WARN_CRIT_DIM"].as_array().expect("four")) {
        assert_eq!(g.as_str(), s(w));
    }
    assert_eq!(colors.font, "Consolas");
    assert_eq!(sky_panel::data::nm::LINK_EVERY as i64, want["LINK_EVERY"].as_i64().expect("n"));
    assert_eq!(sky_panel::data::netq::INTERNET, s(&want["INTERNET"]));
    assert_eq!((sky_panel::data::netq::WINDOW, sky_panel::data::netq::ROUTER_WINDOW), (10, want["ROUTER_WINDOW"].as_i64().expect("n")));
    assert_eq!(sky_panel::data::netq::TETHER as u32, 0xf011c);
    let mut a = art();
    assert!((a.canvas() - want["canvas_144"].as_f64().expect("f")).abs() < 1e-9);
}

// parity: D1-020..D1-029 (every SVG TEXT of write_wifi_icon equal as a string)
#[test]
fn every_wifi_svg_equals_the_originals() {
    let c = colors();
    let mut n = 0;
    for case in cases() {
        let name = s(&case["name"]);
        let Some(_) = name.strip_prefix("write_wifi_icon/") else { continue };
        if name.ends_with("changed-flag-sequence") {
            continue;
        }
        let i = &case["input"];
        let got = wifi_svg(&c, opt_i64(&i["signal"]), opt_i64(&i["dbm"]), i["online"].as_bool().expect("online"), s(&i["ping_colour"]));
        assert_eq!(got, s(&case["expected"]["svg"]), "{name}");
        n += 1;
    }
    assert!(n >= 33, "{n} cases");
}

// parity: D1-029, D1-111 (write_changed: the text is made again only when it differs from the one on screen)
#[test]
fn the_changed_flag_sequence() {
    let c = colors();
    let case = case("write_wifi_icon/changed-flag-sequence");
    let mut last: Option<String> = None;
    let mut got = Vec::new();
    for call in case["input"]["calls"].as_array().expect("calls") {
        let svg = wifi_svg(&c, call[0].as_i64(), call[1].as_i64(), true, &c.accent);
        got.push(last.as_deref() != Some(svg.as_str()));
        last = Some(svg);
    }
    let want: Vec<bool> = case["expected"]["changed"].as_array().expect("changed").iter().map(|b| b.as_bool().expect("bool")).collect();
    assert_eq!(got, want);
}

// parity: D1-030.. (ethernet_svg)
#[test]
fn ethernet_svgs_equal_the_originals() {
    let src = ethernet_source();
    let mut n = 0;
    for case in cases() {
        let name = s(&case["name"]);
        if !name.starts_with("ethernet_svg/") {
            continue;
        }
        assert_eq!(ethernet_svg(&src, s(&case["input"]["ping_colour"])).expect("svg"), s(&case["expected"]["svg"]), "{name}");
        n += 1;
    }
    assert_eq!(n, 3);
}

// parity: D1-072..D1-074
#[test]
fn fmt_colour_and_rate() {
    let c = colors();
    let fc = case("fmt-colour");
    let ms: Vec<Option<f64>> = fc["input"]["ms"].as_array().expect("ms").iter().map(J::as_f64).collect();
    let panel: Vec<String> = ms.iter().map(|m| fmt(*m, true)).collect();
    let plain: Vec<String> = ms.iter().map(|m| fmt(*m, false)).collect();
    let strs = |v: &J| -> Vec<String> { v.as_array().expect("array").iter().map(|x| s(x).to_string()).collect() };
    assert_eq!(panel, strs(&fc["expected"]["fmt_panel"]));
    assert_eq!(plain, strs(&fc["expected"]["fmt_plain"]));
    let hex = |t: Tone| c.hex(t).to_string();
    let loss0: Vec<String> = ms.iter().map(|m| hex(colour(*m, 0))).collect();
    assert_eq!(loss0, strs(&fc["expected"]["colour_loss0"]));
    for (loss, want) in fc["expected"]["colour_by_loss_ms50"].as_object().expect("map") {
        assert_eq!(hex(colour(Some(50.0), loss.parse().expect("loss"))), s(want), "loss {loss}");
    }
    assert_eq!(hex(colour(None, 0)), s(&fc["expected"]["colour_by_loss_ms_none"]));
    let r = case("rate");
    let got: Vec<String> = r["input"]["bps"].as_array().expect("bps").iter().map(|b| rate(b.as_f64().expect("f"))).collect();
    assert_eq!(got, strs(&r["expected"]["text"]));
}

// parity: D1-075..D1-082 (reading_svg / word_svg texts)
#[test]
fn ping_pictures_equal_the_originals() {
    let mut a = art();
    let (mut readings, mut words) = (0, 0);
    for case in cases() {
        let name = s(&case["name"]);
        if name.starts_with("reading_svg/") {
            let now = case["input"]["internet_now_ms"].as_f64();
            assert_eq!(a.reading_svg(now), s(&case["expected"]["svg"]), "{name}");
            readings += 1;
        } else if name.starts_with("word_svg/") {
            assert_eq!(a.word_svg(s(&case["input"]["word"]), s(&case["input"]["colour"])), s(&case["expected"]["svg"]), "{name}");
            words += 1;
        }
    }
    assert_eq!((readings, words), (15, 4));
}

// parity: D1-083
#[test]
fn tooltip_lines() {
    let c = case("line");
    let labels: Vec<&str> = c["input"]["labels"].as_array().expect("labels").iter().map(s).collect();
    let mut got = Vec::new();
    // the fixture lists summary-major: for every summary both labels
    for v in c["input"]["summaries"].as_array().expect("summaries") {
        for label in &labels {
            got.push(line(label, summary(v).as_ref()));
        }
    }
    let want: Vec<&str> = c["expected"]["text"].as_array().expect("text").iter().map(s).collect();
    assert_eq!(got.iter().map(String::as_str).collect::<Vec<_>>(), want);
}

// parity: D1-018, D1-019, D1-056..D1-058, D1-035..D1-037
#[test]
fn small_functions() {
    let c = case("split_fields");
    let lines = c["input"]["lines"].as_array().expect("lines");
    let want = c["expected"]["fields"].as_array().expect("fields");
    for (l, w) in lines.iter().zip(want) {
        let got: Vec<String> = split_fields(s(l));
        let want: Vec<&str> = w.as_array().expect("row").iter().map(s).collect();
        assert_eq!(got, want, "{l}");
    }
    let c = case("route_from_text");
    for (name, text) in c["input"]["text"].as_object().expect("texts") {
        let (iface, gw) = route_from_text(s(text));
        let want = &c["expected"]["route"][name];
        assert_eq!((iface.as_deref(), gw.as_deref()), (want[0].as_str(), want[1].as_str()), "{name}");
    }
    let c = case("link_kind");
    let want: Vec<&str> = c["expected"]["kind"].as_array().expect("kind").iter().map(s).collect();
    for (row, want) in c["input"]["cases"].as_array().expect("cases").iter().zip(want) {
        let got = match link_kind(s(&row[0]), row[1].as_u64().map(|t| t as u32)) {
            Kind::Wired => "wired",
            Kind::Wifi => "wifi",
            Kind::Other => "other",
        };
        assert_eq!(got, want, "{row}");
    }
    let c = case("wired_speed");
    let files: [(&str, Option<&str>); 7] = [("1000", Some("1000\n")), ("2500", Some("2500")), ("minus-1", Some("-1\n")), ("zero", Some("0\n")), ("garbage", Some("abc")), ("empty", Some("")), ("missing", None)];
    for (key, content) in files {
        assert_eq!(wired_speed_text(content), s(&c["expected"]["text"][key]), "{key}");
    }
}

// parity: D1-059..D1-071 (the parts of netqd-pinger.json that do not need the subprocess)
#[test]
fn pinger_summary_counters_and_default_route() {
    let fx = json(&format!("{FIXTURES}/netqd-pinger.json"));
    let by = |name: &str| fx["cases"].as_array().expect("cases").iter().find(|c| c["name"] == name).cloned().unwrap_or_else(|| panic!("case {name}"));
    let c = by("Pinger.summary");
    for (name, v) in c["input"]["cases"].as_object().expect("cases") {
        let mut samples = Samples::new(v["window"].as_i64().expect("window"));
        for pair in v["samples"].as_array().expect("samples") {
            samples.push(pair[0].as_f64().expect("t"), pair[1].as_f64());
        }
        let got = samples.summary(v["now"].as_f64().expect("now"));
        let want = summary(&c["expected"]["summary"][name]);
        let (g, w) = (got.map(|g| (g.now.map(Num::f64), g.median.map(Num::f64), g.loss, g.lost, g.fresh, g.window)), want.map(|g| (g.now.map(Num::f64), g.median.map(Num::f64), g.loss, g.lost, g.fresh, g.window)));
        assert_eq!(g, w, "{name}");
    }
    let c = by("counters");
    let text = s(&c["input"]["/proc/net/dev"]);
    let nowhere = Path::new(env!("CARGO_TARGET_TMPDIR")).join("netq-fixtures-no-such-folder");
    let mut missing = FsSources { proc_root: nowhere.clone(), sys_root: nowhere.clone(), speed: nowhere };
    for (iface, want) in c["expected"]["rx_tx"].as_object().expect("rx_tx") {
        let want = (want[0].as_i64().expect("rx"), want[1].as_i64().expect("tx"));
        // the original's (0, 0) for an interface without a row or a file that is not there is «no reading» here: taken for a reading,
        // it made the next pass show the whole counter as one second of traffic
        let ours = match iface.as_str() {
            "" | "nope" | "file-missing" => {
                assert_eq!(want, (0, 0), "{iface}");
                None
            }
            _ => Some(want),
        };
        let got = if iface == "file-missing" { missing.counters("wlan0") } else { counters_from_text(text, iface) };
        assert_eq!(got, ours, "{iface}");
    }
    let c = by("default_route");
    let (iface, gw) = route_from_text(s(&c["input"]["/proc/net/route"]));
    assert_eq!((iface.as_deref(), gw.as_deref()), (c["expected"]["result"]["present"][0].as_str(), c["expected"]["result"]["present"][1].as_str()));
}

// ---------------------------------------------------------------------------------------------------------------
// the scripted world of the Link / main() replays
// ---------------------------------------------------------------------------------------------------------------

#[derive(Default)]
struct World {
    nm: J,
    nmcli: Option<String>,
    wireless: Option<String>,
    calls: [u32; 3],
}

/// `nm_device` / `nm_wifi` / `nmcli` / `signal_dbm` of the fixture harness: NetworkManager scripted, `iw` disabled.
struct FakeProbe {
    world: Rc<RefCell<World>>,
    signal: SignalSource,
}

impl FakeProbe {
    fn new(world: Rc<RefCell<World>>) -> FakeProbe {
        let mut signal = SignalSource::new();
        // "iw disabled", as the harness did by setting `_IW_WORKS = False`: a connection told of without its signal
        signal.dbm(Some(""), "x", None, &mut |_| Some((0, "Connected to 00:00:00:00:00:00".into())));
        assert!(!signal.iw_works());
        FakeProbe { world, signal }
    }
}

impl LinkProbe for FakeProbe {
    fn nm_device(&mut self, _iface: &str) -> Result<(String, u32), NmError> {
        let mut w = self.world.borrow_mut();
        w.calls[0] += 1;
        match w.nm.get("type").and_then(J::as_u64) {
            Some(t) => Ok(("/dev/1".to_string(), t as u32)),
            None => Err(NmError("no NetworkManager".into())),
        }
    }

    fn nm_wifi(&mut self, _device: &str) -> Result<Option<(String, i64)>, NmError> {
        let mut w = self.world.borrow_mut();
        w.calls[1] += 1;
        match &w.nm["wifi"] {
            J::Null => Ok(None),
            J::String(x) if x == "raise" => Err(NmError("raised".into())),
            v => Ok(Some((s(&v[0]).to_string(), v[1].as_i64().expect("strength")))),
        }
    }

    fn nmcli(&mut self) -> Option<String> {
        let mut w = self.world.borrow_mut();
        w.calls[2] += 1;
        w.nmcli.clone()
    }

    fn signal_dbm(&mut self, iface: &str, percent: Option<i64>) -> Option<i64> {
        let table = self.world.borrow().wireless.clone();
        self.signal.dbm(table.as_deref(), iface, percent, &mut |_| None)
    }
}

fn load_world(world: &Rc<RefCell<World>>, step: &J) {
    let mut w = world.borrow_mut();
    w.nm = step.get("nm").cloned().unwrap_or(J::Null);
    w.nmcli = step.get("nmcli").and_then(|v| v.as_str()).map(str::to_string);
    w.wireless = step.get("wireless").and_then(|v| v.as_str()).map(str::to_string);
    w.calls = [0; 3];
}

fn link_json(state: &LinkState, at: f64) -> J {
    let kind = match state.kind {
        None => J::Null,
        Some(Kind::Wired) => "wired".into(),
        Some(Kind::Wifi) => "wifi".into(),
        Some(Kind::Other) => "other".into(),
    };
    serde_json::json!({"at": at, "dbm": state.dbm, "iface": state.iface, "kind": kind, "signal": state.signal, "ssid": state.ssid.as_deref().map(escape)})
}

// parity: D1-016, D1-018, D1-019, D1-038..D1-047 (Link.refresh, 13 scripted cases)
#[test]
fn link_refresh_replays() {
    let mut n = 0;
    for case in cases() {
        let name = s(&case["name"]);
        if !name.starts_with("Link.refresh/") {
            continue;
        }
        let world = Rc::new(RefCell::new(World::default()));
        let mut probe = FakeProbe::new(world.clone());
        let mut link = Link::new();
        for (step, want) in case["input"]["steps"].as_array().expect("steps").iter().zip(case["expected"]["steps"].as_array().expect("want")) {
            load_world(&world, step);
            let t = step["t"].as_f64().expect("t");
            link.refresh(step["iface"].as_str(), t, &mut probe);
            let got = link_json(&link.state, link.at);
            assert_eq!(got, want["state"], "{name} t={t}");
            let calls = world.borrow().calls;
            let wc = &want["calls"];
            assert_eq!([u64::from(calls[0]), u64::from(calls[1]), u64::from(calls[2])], [wc["nm_device"].as_u64().expect("c"), wc["nm_wifi"].as_u64().expect("c"), wc["nmcli"].as_u64().expect("c")], "{name} t={t} calls");
        }
        n += 1;
    }
    assert_eq!(n, 13);
}

// parity: D1-012..D1-015 (signal_dbm, the sequence shares `_IW_WORKS`)
#[test]
fn signal_dbm_sequence() {
    let case = case("signal_dbm/sequence");
    let mut source = SignalSource::new();
    for (step, want) in case["input"]["steps"].as_array().expect("steps").iter().zip(case["expected"]["steps"].as_array().expect("want")) {
        let table = step.get("/proc/net/wireless").and_then(|v| v.as_str());
        let mut called = Vec::new();
        let iw = step["iw"].clone();
        let got = source.dbm(table, s(&step["iface"]), step["percent"].as_i64(), &mut |iface| {
            called.push(vec!["iw", "dev", iface, "link"].into_iter().map(str::to_string).collect::<Vec<_>>());
            Some((iw[0].as_i64().expect("rc") as i32, s(&iw[1]).to_string()))
        });
        let label = s(&step["label"]);
        assert_eq!(got, want["returns"].as_i64(), "{label}");
        if label == "iface-missing-iw-rc1-with-signal-ignored-disables-iw" {
            // P420 B13: a run that failed says nothing about the driver; one that tells of a connection without a signal does
            assert!(source.iw_works(), "{label}: ours asks again");
            source.dbm(None, "wlan0", None, &mut |_| Some((0, "Not connected.\n".into())));
            assert!(source.iw_works(), "a link that is coming up");
            source.dbm(None, "wlan0", None, &mut |_| Some((0, "Connected to 00:00:00:00:00:00 (on wlan0)\n".into())));
        }
        assert_eq!(source.iw_works(), want["IW_WORKS_after"].as_bool().expect("bool"), "{label}");
        let want_called: Vec<Vec<String>> = want["iw_called"].as_array().expect("called").iter().map(|c| c.as_array().expect("argv").iter().map(|a| s(a).to_string()).collect()).collect();
        assert_eq!(called, want_called, "{label}");
    }
    // the row function alone: the shape of the answer
    assert_eq!(wireless_level(None, "wlan0", Some(1)), None);
}

const MENU: &str = "@HOME@/.local/bin/osd menu";
const RUN: &str = "@RUN@";

fn glyph_markup(accent: &str) -> String {
    format!("<span font_family=\"{}\" size=\"140%\" foreground=\"{accent}\">{}</span>", sky_panel::data::netq::TETHER_FAMILY, sky_panel::data::netq::TETHER)
}

// parity: D1-030..D1-055 (Link.markup)
#[test]
fn link_markup_replays() {
    let c = colors();
    let src = ethernet_source();
    let mut n = 0;
    for case in cases() {
        let name = s(&case["name"]);
        if !name.starts_with("Link.markup/") {
            continue;
        }
        let i = &case["input"];
        let want = &case["expected"];
        let link = LinkState {
            iface: None,
            kind: match i["link"]["kind"].as_str() {
                Some("wifi") => Some(Kind::Wifi),
                Some("wired") => Some(Kind::Wired),
                Some(_) => Some(Kind::Other),
                None => None,
            },
            ssid: i["link"]["ssid"].as_str().map(str::to_string),
            signal: i["link"]["signal"].as_i64(),
            dbm: i["link"]["dbm"].as_i64(),
        };
        let iface = i["iface"].as_str();
        let (art, tip) = link_markup(&link, iface, i["online"].as_bool().expect("online"), i["speed_file"].as_str());
        assert_eq!(escape(&tip), s(&want["tooltip"]), "{name} tooltip");
        let ping_hex = s(&i["ping_colour"]);
        let tone = [Tone::Accent, Tone::Warn, Tone::Crit].into_iter().find(|t| c.hex(*t) == tone_hex(&c, ping_hex)).expect("tone");
        let svg = art_svg(&c, &art, tone, Some(&src));
        let image = match &art {
            Art::Off | Art::Fan { .. } => Some(format!("{RUN}/panel-wifi.svg")),
            Art::Cable => Some(format!("{RUN}/panel-ethernet.svg")),
            Art::Phone => None,
        };
        assert_eq!(image.as_deref(), want["image"].as_str(), "{name} image");
        let glyph = if art == Art::Phone { glyph_markup(&c.accent) } else { String::new() };
        assert_eq!(glyph, s(&want["glyph_markup"]), "{name} glyph markup");
        assert_eq!(svg.is_some(), want["icon_changed"].as_bool().expect("bool"), "{name} picture written");
        if let Some(w) = want["wifi_svg"].as_str() {
            assert_eq!(svg.as_deref(), Some(w), "{name} wifi svg");
        }
        if let Some(h) = want["ethernet_svg_sha256"].as_str() {
            assert_eq!(sha256_hex(svg.as_deref().expect("svg").as_bytes()), h, "{name} cable svg");
        }
        n += 1;
    }
    assert_eq!(n, 10);
}

// ---------------------------------------------------------------------------------------------------------------
// main(): pass by pass
// ---------------------------------------------------------------------------------------------------------------

type Log = Rc<RefCell<Vec<(Option<String>, u32, bool)>>>;

/// The `Pinger` of the harness: `retarget` is recorded, `alive` is true, `summary` is what the step says.
struct ScriptedProbe {
    log: Log,
    summary: Rc<RefCell<Option<Summary>>>,
}

impl Probe for ScriptedProbe {
    fn retarget(&mut self, target: Option<&str>, interval: u32, force: bool) {
        self.log.borrow_mut().push((target.map(str::to_string), interval, force));
    }
    fn alive(&self) -> bool {
        true
    }
    fn summary(&mut self, _now: f64) -> Option<Summary> {
        *self.summary.borrow()
    }
}

struct ScriptedLink {
    link: Link,
    probe: FakeProbe,
}

impl LinkSource for ScriptedLink {
    fn refresh(&mut self, iface: Option<&str>, now: f64) {
        self.link.refresh(iface, now, &mut self.probe);
    }
    fn state(&self) -> LinkState {
        self.link.state.clone()
    }
}

struct ScriptedSources {
    route: Rc<RefCell<Route>>,
    netdev: Rc<RefCell<String>>,
    speed: Rc<RefCell<Option<String>>>,
    wired: Rc<RefCell<Option<String>>>,
}

impl Sources for ScriptedSources {
    fn route(&mut self) -> std::io::Result<Route> {
        Ok(self.route.borrow().clone())
    }
    fn counters(&mut self, iface: &str) -> Option<(i64, i64)> {
        counters_from_text(&self.netdev.borrow(), iface)
    }
    fn speed_file(&mut self) -> Option<String> {
        self.speed.borrow().clone()
    }
    fn wired_speed_file(&mut self, _iface: &str) -> Option<String> {
        self.wired.borrow().clone()
    }
}

/// The files of the run directory the original wrote, kept as text (the SVGs of the wifi / ethernet are compared by digest like the fixture).
#[derive(Default)]
struct RunDir {
    files: BTreeMap<String, String>,
    last_wifi_out: Option<String>,
    last_ping_svg: Option<String>,
}

impl RunDir {
    /// `write_changed(path, text)`: whether the file changed.
    fn write(&mut self, name: &str, text: &str) -> bool {
        if self.files.get(name).map(String::as_str) == Some(text) {
            return false;
        }
        self.files.insert(name.to_string(), text.to_string());
        true
    }
}

/// The recorded passes in which the path moved from one interface to another: the original told only the router probe, and the internet
/// probe kept its samples of the old path. Here both start anew; the record says `[]` for the internet probe.
const PATH_MOVED: [(&str, u64); 2] = [("main/iface-change-retargets", 1), ("main/route-check-every-5s", 2)];

// parity: D1-001..D1-111 (the daemon's loop, 33 scripted cases, every written file compared, the retargets and the refresh calls)
#[test]
fn the_daemon_loop_replays_pass_by_pass() {
    let (c, src) = (colors(), ethernet_source());
    let mut art = art();
    let (mut total, mut passes) = (0, 0);
    for case in cases() {
        let name = s(&case["name"]);
        if !name.starts_with("main/") {
            continue;
        }
        let world = Rc::new(RefCell::new(World::default()));
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let (isum, rsum) = (Rc::new(RefCell::new(None)), Rc::new(RefCell::new(None)));
        let io = ScriptedSources { route: Rc::default(), netdev: Rc::default(), speed: Rc::default(), wired: Rc::default() };
        let (route, netdev, speed, wired) = (io.route.clone(), io.netdev.clone(), io.speed.clone(), io.wired.clone());
        let rlog: Log = Rc::new(RefCell::new(Vec::new()));
        let internet = ScriptedProbe { log: log.clone(), summary: isum.clone() };
        let router = ScriptedProbe { log: rlog.clone(), summary: rsum.clone() };
        let link = ScriptedLink { link: Link::new(), probe: FakeProbe::new(world.clone()) };
        let mut engine = Engine::new(router, internet, link, io);
        let mut dir = RunDir::default();
        for (step, want) in case["input"]["steps"].as_array().expect("steps").iter().zip(case["expected"]["iterations"].as_array().expect("iterations")) {
            load_world(&world, step);
            *isum.borrow_mut() = summary(&step["internet"]);
            *rsum.borrow_mut() = summary(&step["router"]);
            *route.borrow_mut() = (step["route"][0].as_str().map(str::to_string), step["route"][1].as_str().map(str::to_string));
            *netdev.borrow_mut() = s(&step["netdev"]).to_string();
            *speed.borrow_mut() = match &step["speed"] {
                J::Null => None,
                J::String(t) => Some(t.clone()),
                v => Some(serde_json::to_string(v).expect("json")),
            };
            *wired.borrow_mut() = step["speed_file"].as_str().map(str::to_string);
            let frame = engine.iterate(step["t"].as_f64().expect("t"));
            let label = format!("{name} iteration {}", want["iteration"]);

            // the retargets
            let fmt_log = |l: &Log| -> J { l.borrow().iter().map(|(t, i, f)| serde_json::json!([t, i, f])).collect::<Vec<_>>().into() };
            let mut internet = want["pinger_retargets"]["internet"].clone();
            if PATH_MOVED.contains(&(name, want["iteration"].as_u64().expect("iteration"))) {
                assert_eq!(internet, serde_json::json!([]), "{label} as recorded");
                internet = serde_json::json!([["1.1.1.1", 1, true]]);
            }
            assert_eq!(fmt_log(&log), internet, "{label} internet retargets");
            assert_eq!(fmt_log(&rlog), want["pinger_retargets"]["router"], "{label} router retargets");
            log.borrow_mut().clear();
            rlog.borrow_mut().clear();

            // the files, as netqd wrote them
            let mut icon_changed = false;
            let wifi_svg_now = art_svg(&c, &frame.art, frame.ping_tone, Some(&src));
            let picture = match (&frame.art, &wifi_svg_now) {
                (Art::Off | Art::Fan { .. }, Some(svg)) => {
                    icon_changed = dir.write("panel-wifi.svg", svg);
                    format!("<img>{RUN}/panel-wifi.svg</img>\n")
                }
                (Art::Cable, Some(svg)) => {
                    icon_changed = dir.write("panel-ethernet.svg", svg);
                    format!("<img>{RUN}/panel-ethernet.svg</img>\n")
                }
                _ => format!("<txt>{}</txt>\n", glyph_markup(&c.accent)),
            };
            let wifi_out = format!("{picture}<click>{MENU} wifi</click>\n<txtclick>{MENU} wifi</txtclick>\n<tool>{}</tool>\n", escape(&frame.wifi_tooltip));
            let mut refresh = Vec::new();
            if dir.last_wifi_out.as_deref() != Some(wifi_out.as_str()) {
                dir.last_wifi_out = Some(wifi_out.clone());
                dir.files.insert("netq-wifi.txt".into(), wifi_out);
                icon_changed = true;
            }
            if icon_changed {
                refresh.push("panel-wifi");
            }
            let ping_svg = art.svg(&frame.ping);
            dir.write("panel-ping.svg", &ping_svg);
            dir.files.insert("netq.txt".into(), format!("<img>{RUN}/panel-ping.svg</img>\n<click>{MENU} info</click>\n<tool>{}</tool>\n", escape(&frame.tooltip)));
            if dir.last_ping_svg.as_deref() != Some(ping_svg.as_str()) {
                dir.last_ping_svg = Some(ping_svg);
                refresh.push("panel-net");
            }
            dir.files.insert("netq.json".into(), frame.json.clone());

            let want_files = want["files"].as_object().expect("files");
            assert_eq!(dir.files.keys().collect::<Vec<_>>(), want_files.keys().collect::<Vec<_>>(), "{label} file set");
            for (file, w) in want_files {
                let got = &dir.files[file];
                match w {
                    J::String(text) => assert_eq!(got, text, "{label} {file}"),
                    obj => assert_eq!(sha256_hex(got.as_bytes()), s(&obj["sha256"]), "{label} {file}"),
                }
            }
            let want_refresh: Vec<&str> = want["xfpanel_refresh"].as_array().expect("refresh").iter().map(s).collect();
            assert_eq!(refresh, want_refresh, "{label} refresh calls");
            passes += 1;
        }
        total += 1;
    }
    assert_eq!(total, 33, "main cases");
    assert_eq!(passes, 54, "passes");
}

#[test]
fn tooltips_carry_names_as_they_are() {
    let wired = LinkState { kind: Some(Kind::Wired), ..LinkState::default() };
    assert_eq!(link_markup(&wired, Some("en<1>&"), true, None).1, "Wired connection (en<1>&)");
    assert_eq!(link_markup(&LinkState::default(), Some("weird<0>"), true, None).1, "Phone or USB (weird<0>)");

    let world = Rc::new(RefCell::new(World { nm: serde_json::json!({"type": 2, "wifi": ["A&B <x>", 70]}), ..World::default() }));
    let io = ScriptedSources { route: Rc::default(), netdev: Rc::default(), speed: Rc::default(), wired: Rc::default() };
    *io.route.borrow_mut() = (Some("wlan0".to_string()), Some("192.168.1.1".to_string()));
    let probe = || ScriptedProbe { log: Rc::default(), summary: Rc::default() };
    let link = ScriptedLink { link: Link::new(), probe: FakeProbe::new(world) };
    let frame = Engine::new(probe(), probe(), link, io).iterate(100.0);
    for text in [&frame.link_tip, &frame.tooltip, &frame.wifi_tooltip] {
        assert!(text.starts_with("A&B <x> ("), "{text}");
    }
}

// ---------------------------------------------------------------------------------------------------------------
// the picture oracle (0.6)
// ---------------------------------------------------------------------------------------------------------------

const THEME_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop/theme.json");

/// Every picture of `item` in the 0.6 manifest, drawn by `render::vector` and compared with Qt's bytes: `(comparisons, not byte-equal)`.
fn oracle(item: &str) -> (usize, Vec<String>) {
    let manifest: J = serde_json::from_str(&std::fs::read_to_string(MANIFEST).expect("manifest")).expect("json");
    let fx = cases();
    let (mut n, mut bad) = (0, Vec::new());
    for p in manifest["pictures"].as_array().expect("pictures") {
        if p["item"] != item || p["kind"] != "svg" {
            continue;
        }
        let u = &p["uses"][0];
        let c = fx.iter().find(|c| c["name"] == u["case"]).unwrap_or_else(|| panic!("case {}", u["case"]));
        // the cable fixtures are the share's `ethernet.svg` template: the installer fills its `@COLOUR_*@` tokens from the theme
        let theme = sky_panel::settings::pyvalue::parse(&std::fs::read_to_string(THEME_FILE).expect("theme")).expect("theme json");
        let svg = sky_panel::render::ninepatch::substitute_tokens(s(c.pointer(s(&u["path"])).unwrap_or_else(|| panic!("path {}", u["path"]))), &theme);
        for scale in ["1.0", "1.4"] {
            let d = common::qt_diff(p, scale, &svg);
            if d != 0 {
                bad.push(format!("{} @{scale}: {d} bytes differ", p["id"]));
            }
            n += 1;
        }
    }
    println!("QT-EQUAL {item}: {n} comparisons, {} not byte-equal", bad.len());
    (n, bad)
}

// parity: ITM-005 / ITM-006 ORACLE (0.6 pictures, QtSvg references): every picture is byte-equal to Qt's, no threshold (step 2.R)
#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
fn pictures_are_byte_equal_to_the_qtsvg_references() {
    for (item, count) in [("wifi", 74), ("ping", 28)] {
        let (n, bad) = oracle(item);
        assert_eq!(n, count, "{item}: comparisons");
        assert!(bad.is_empty(), "{item}: {bad:?}");
    }
}
