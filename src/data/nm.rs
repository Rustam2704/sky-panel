//! What the connection is on (step 2.3a, D1): the translation of `Link`, `nm_device`, `nm_wifi`, `signal_dbm`, `link_kind`,
//! `split_fields` and `wired_speed` of `desktop/bin/netqd`.
//!
//! NetworkManager is asked over the SYSTEM bus with zbus (`GetDeviceByIpIface`, `DeviceType`, `Wireless.ActiveAccessPoint`,
//! `AccessPoint.Ssid` / `Strength`), at most every [`LINK_EVERY`] s; when it does not answer the original fell back to the name of
//! the interface for the kind and to `nmcli -t -f IN-USE,SIGNAL,SSID dev wifi list --rescan no` for Wi-Fi, and so does this file.
//! The dBm level comes from `/proc/net/wireless` and, when the interface is missing there, once from `iw dev <if> link`.
//!
//! [`Link`] is the original's class, generic over [`LinkProbe`] so the fixtures script NetworkManager, nmcli and the proc files. The
//! blocking part (the bus call has a 2 s timeout, `nmcli` 4 s, `iw` 3 s in the original) must not run on the panel's loop thread:
//! [`LinkHandle`] runs one [`Link`] on its own thread and shows its last answer (M-2301 in deviations).
//!
//! The connection is opened through the same socket-first path as `dbus::connect` (P61: `Connection::system()` would start the
//! `blocking` crate's pool thread that wakes twice a second for the life of the process) with the one addition the original's calls
//! had: a 2 s method timeout.

use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use crate::log;
use crate::settings::pyvalue::round_half_even;

/// `LINK_EVERY`: seconds between asking NetworkManager about the link.
pub const LINK_EVERY: f64 = 10.0;
pub const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// What the connection is on (`Link.kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Wired,
    Wifi,
    Other,
}

/// `link_kind(iface, device_type)`: NetworkManager's type when it answered, the interface's name only when it did not.
pub fn link_kind(iface: &str, device_type: Option<u32>) -> Kind {
    match device_type {
        Some(1) => Kind::Wired,
        Some(2) => Kind::Wifi,
        Some(_) => Kind::Other,
        None if iface.starts_with("wl") => Kind::Wifi,
        None if iface.starts_with("en") || iface.starts_with("eth") => Kind::Wired,
        None => Kind::Other,
    }
}

/// `split_fields(line)`: `nmcli -t` escapes a colon inside a value as `\:`.
pub fn split_fields(line: &str) -> Vec<String> {
    let (mut out, mut cur, mut escaped) = (Vec::new(), String::new(), false);
    for ch in line.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == ':' {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    out.push(cur);
    out
}

/// `wired_speed(iface)` from the content of `/sys/class/net/<iface>/speed` (`None`: unreadable): `, N Mb/s` for a positive number.
pub fn wired_speed_text(content: Option<&str>) -> String {
    match content.and_then(|t| t.trim().parse::<i64>().ok()) {
        Some(speed) if speed > 0 => format!(", {speed} Mb/s"),
        _ => String::new(),
    }
}

/// `-52 dBm` from the table of `/proc/net/wireless`, else the estimate NetworkManager's percentage gives.
pub fn estimate(percent: Option<i64>) -> Option<i64> {
    percent.map(|p| round_half_even(p as f64 / 2.0 - 100.0) as i64)
}

/// `signal_dbm` part 1: the row of `iface` in `/proc/net/wireless`. `Some(answer)` when the original returned there (the row's level
/// when it is negative, the estimate otherwise), `None` when it went on to `iw` (no file, no row, a row that does not parse).
pub fn wireless_level(table: Option<&str>, iface: &str, percent: Option<i64>) -> Option<Option<i64>> {
    for row in table?.lines() {
        let (name, rest) = row.split_once(':').unwrap_or((row, ""));
        if name.trim() != iface {
            continue;
        }
        // `int(float(rest.split()[2]))`: an IndexError / ValueError ends the whole scan
        let level: f64 = rest.split_whitespace().nth(2)?.parse().ok()?;
        if !level.is_finite() {
            return None;
        }
        let level = level.trunc() as i64;
        return Some(if level < 0 { Some(level) } else { estimate(percent) });
    }
    None
}

/// `signal:\s*(-?\d+)\s*dBm` of `iw dev <if> link`.
pub fn iw_signal(stdout: &str) -> Option<i64> {
    let at = stdout.find("signal:")? + "signal:".len();
    let rest = stdout[at..].trim_start();
    let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '-')).unwrap_or(rest.len());
    let number = &rest[..end];
    if !rest[end..].trim_start().starts_with("dBm") {
        // the pattern may match a later `signal:`; the original used `re.search`: the first full match
        return iw_signal(&stdout[at..]);
    }
    number.parse().ok()
}

/// The sources of one look at the link (NetworkManager, nmcli, `/proc/net/wireless`, `iw`).
pub trait LinkProbe {
    /// `nm_device`: the device path and `DeviceType` of the interface. `Err` = NetworkManager (or the bus) did not answer.
    fn nm_device(&mut self, iface: &str) -> Result<(String, u32), NmError>;
    /// `nm_wifi`: `(ssid, strength)` of the access point the device is on, `None` off an access point.
    fn nm_wifi(&mut self, device: &str) -> Result<Option<(String, i64)>, NmError>;
    /// `nmcli -t -f IN-USE,SIGNAL,SSID dev wifi list --rescan no` standard output; `None` when it could not run.
    fn nmcli(&mut self) -> Option<String>;
    /// `signal_dbm(iface, percent)`.
    fn signal_dbm(&mut self, iface: &str, percent: Option<i64>) -> Option<i64>;
}

/// `GLib.Error` of the original: the bus or NetworkManager did not answer.
#[derive(Debug)]
pub struct NmError(pub String);

impl std::fmt::Display for NmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// What `Link` holds.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct LinkState {
    pub iface: Option<String>,
    pub kind: Option<Kind>,
    /// the network's name as it is (plain text, no markup escaping)
    pub ssid: Option<String>,
    pub signal: Option<i64>,
    pub dbm: Option<i64>,
}

/// The original's `Link`.
#[derive(Debug, Default)]
pub struct Link {
    /// monotonic time of the last full look
    pub at: f64,
    pub state: LinkState,
}

impl Link {
    pub fn new() -> Link {
        Link::default()
    }

    /// Is a new look due for `iface` at `now` (`iface == self.iface and now - self.at < LINK_EVERY` is the cache)?
    pub fn due(&self, iface: &str, now: f64) -> bool {
        !(self.state.iface.as_deref() == Some(iface) && now - self.at < LINK_EVERY)
    }

    /// `Link.refresh(iface)`.
    pub fn refresh(&mut self, iface: Option<&str>, now: f64, probe: &mut dyn LinkProbe) {
        let Some(iface) = iface.filter(|i| !i.is_empty()) else {
            self.state = LinkState::default();
            return;
        };
        if !self.due(iface, now) {
            return;
        }
        self.at = now;
        self.state = LinkState { iface: Some(iface.to_string()), ..LinkState::default() };
        let mut device_type = None;
        match self.via_networkmanager(iface, probe, &mut device_type) {
            Ok(()) => return,
            Err(e) => {
                log::error("nm-link", &[("iface", iface), ("error", &e.to_string())]);
                self.state.kind = Some(link_kind(iface, device_type));
            }
        }
        if self.state.kind != Some(Kind::Wifi) {
            return;
        }
        let Some(out) = probe.nmcli() else { return };
        for line in out.lines() {
            if line.starts_with('*') {
                let fields = split_fields(line);
                self.state.signal = fields.get(1).filter(|f| !f.is_empty() && f.chars().all(|c| c.is_ascii_digit())).and_then(|f| f.parse().ok());
                self.state.ssid = fields.get(2).cloned();
                self.state.dbm = probe.signal_dbm(iface, self.state.signal);
                return;
            }
        }
        self.state.ssid = None;
        self.state.signal = None;
        self.state.dbm = None;
    }

    fn via_networkmanager(&mut self, iface: &str, probe: &mut dyn LinkProbe, device_type: &mut Option<u32>) -> Result<(), NmError> {
        let (device, ty) = probe.nm_device(iface)?;
        *device_type = Some(ty);
        let kind = link_kind(iface, *device_type);
        self.state.kind = Some(kind);
        if kind != Kind::Wifi {
            return Ok(());
        }
        let wifi = probe.nm_wifi(&device)?;
        if let Some((ssid, strength)) = wifi {
            self.state.signal = Some(strength);
            self.state.ssid = Some(ssid);
            self.state.dbm = probe.signal_dbm(iface, Some(strength));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------------------------
// the real sources
// ---------------------------------------------------------------------------------------------------------------

pub use crate::dbus::{connect_system, connect_with_timeout};

/// NetworkManager over zbus. The connection is made when first needed and thrown away when a call fails for a reason that is not an
/// answer of NetworkManager (a dead bus connection must not stay in use for the rest of the process).
pub struct NmBus {
    conn: Option<Connection>,
    connect: Box<dyn Fn() -> zbus::Result<Connection> + Send>,
}

impl NmBus {
    pub fn system() -> NmBus {
        NmBus::with_connect(Box::new(connect_system))
    }

    pub fn with_connect(connect: Box<dyn Fn() -> zbus::Result<Connection> + Send>) -> NmBus {
        NmBus { conn: None, connect }
    }

    fn call<T>(&mut self, f: impl FnOnce(&Connection) -> zbus::Result<T>) -> Result<T, NmError> {
        if self.conn.is_none() {
            self.conn = Some((self.connect)().map_err(|e| NmError(e.to_string()))?);
        }
        let Some(conn) = self.conn.as_ref() else { return Err(NmError("no connection".into())) };
        match f(conn) {
            Ok(v) => Ok(v),
            Err(e) => {
                if !matches!(e, zbus::Error::MethodError(..)) {
                    self.conn = None;
                }
                Err(NmError(e.to_string()))
            }
        }
    }

    fn property(&mut self, path: &str, interface: &str, name: &str) -> Result<OwnedValue, NmError> {
        let (path, interface, name) = (path.to_string(), format!("{NM}.{interface}"), name.to_string());
        self.call(|c| c.call_method(Some(NM), path.as_str(), Some(PROPERTIES), "Get", &(interface.as_str(), name.as_str()))?.body().deserialize::<OwnedValue>())
    }

    /// `nm_device`.
    pub fn device(&mut self, iface: &str) -> Result<(String, u32), NmError> {
        let device: OwnedObjectPath = self.call(|c| c.call_method(Some(NM), NM_PATH, Some(NM), "GetDeviceByIpIface", &(iface,))?.body().deserialize())?;
        let device = device.to_string();
        let ty = self.property(&device, "Device", "DeviceType")?;
        let ty = u32::try_from(ty).map_err(|e| NmError(e.to_string()))?;
        Ok((device, ty))
    }

    /// `nm_wifi`.
    pub fn wifi(&mut self, device: &str) -> Result<Option<(String, i64)>, NmError> {
        let ap = self.property(device, "Device.Wireless", "ActiveAccessPoint")?;
        let ap = OwnedObjectPath::try_from(ap).map_err(|e| NmError(e.to_string()))?.to_string();
        if ap == "/" {
            return Ok(None);
        }
        let ssid = Vec::<u8>::try_from(self.property(&ap, "AccessPoint", "Ssid")?).map_err(|e| NmError(e.to_string()))?;
        let strength = u8::try_from(self.property(&ap, "AccessPoint", "Strength")?).map_err(|e| NmError(e.to_string()))?;
        Ok(Some((String::from_utf8_lossy(&ssid).into_owned(), i64::from(strength))))
    }
}

/// `subprocess.run(args, capture_output=True, text=True, timeout=...)`: standard output and the exit code; `None` when the program
/// could not start or did not finish in time (it is killed then).
pub fn run_with_timeout(program: &str, args: &[&str], timeout: Duration) -> Option<(i32, String)> {
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut text = Vec::new();
        let _ = std::io::Read::read_to_end(&mut stdout, &mut text);
        let _ = tx.send(text);
    });
    match rx.recv_timeout(timeout) {
        Ok(text) => {
            let code = child.wait().ok()?.code().unwrap_or(-1);
            let _ = reader.join();
            Some((code, String::from_utf8_lossy(&text).into_owned()))
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            None
        }
    }
}

/// `signal_dbm(iface, percent)` with its one piece of memory, `_IW_WORKS`: `wl` (Broadcom) never prints `signal:`, so `iw` is not
/// asked again once it told of a connection without that line.
#[derive(Debug)]
pub struct SignalSource {
    iw_works: bool,
}

impl Default for SignalSource {
    fn default() -> Self {
        SignalSource::new()
    }
}

impl SignalSource {
    pub fn new() -> SignalSource {
        SignalSource { iw_works: true }
    }

    pub fn iw_works(&self) -> bool {
        self.iw_works
    }

    /// Actual dBm when the driver exposes it, otherwise NetworkManager's estimate. `table` is `/proc/net/wireless` (`None`: unreadable),
    /// `iw` runs `iw dev <iface> link` (`Some((exit code, stdout))`, `None` when it could not run or timed out).
    pub fn dbm(&mut self, table: Option<&str>, iface: &str, percent: Option<i64>, iw: &mut dyn FnMut(&str) -> Option<(i32, String)>) -> Option<i64> {
        if let Some(answer) = wireless_level(table, iface, percent) {
            return answer;
        }
        if self.iw_works {
            let ran = iw(iface).filter(|(code, _)| *code == 0);
            if let Some((_, out)) = ran {
                if let Some(dbm) = iw_signal(&out) {
                    return Some(dbm);
                }
                // connected and no `signal:` line: this driver never prints one. A failed or late run, or "Not connected." of a link
                // that is just coming up, says nothing about the driver: it is asked at the next look
                self.iw_works = !out.trim_start().starts_with("Connected");
            }
        }
        estimate(percent)
    }
}

/// The real probe: NetworkManager over zbus, `nmcli`, `/proc/net/wireless` (under `proc_root`), `iw`.
pub struct SystemProbe {
    nm: NmBus,
    proc_root: std::path::PathBuf,
    signal: SignalSource,
}

impl SystemProbe {
    pub fn new(nm: NmBus, proc_root: std::path::PathBuf) -> SystemProbe {
        SystemProbe { nm, proc_root, signal: SignalSource::new() }
    }
}

impl LinkProbe for SystemProbe {
    fn nm_device(&mut self, iface: &str) -> Result<(String, u32), NmError> {
        self.nm.device(iface)
    }

    fn nm_wifi(&mut self, device: &str) -> Result<Option<(String, i64)>, NmError> {
        self.nm.wifi(device)
    }

    fn nmcli(&mut self) -> Option<String> {
        run_with_timeout("nmcli", &["-t", "-f", "IN-USE,SIGNAL,SSID", "dev", "wifi", "list", "--rescan", "no"], Duration::from_secs(4)).map(|(_, out)| out)
    }

    fn signal_dbm(&mut self, iface: &str, percent: Option<i64>) -> Option<i64> {
        let table = std::fs::read_to_string(self.proc_root.join("net/wireless")).ok();
        self.signal.dbm(table.as_deref(), iface, percent, &mut |iface| run_with_timeout("iw", &["dev", iface, "link"], Duration::from_secs(3)))
    }
}

/// What the worker and the loop share: the last accepted answer and the generation it belongs to. The generation is bumped by the
/// side that asks, whenever the interface it asks about changes (another interface, or none): an answer is accepted only when the
/// generation it was asked under is still the current one, so an answer for interface A can never land in the state of B (P73).
#[derive(Debug, Default)]
struct Shared {
    generation: u64,
    link: Link,
}

/// One ask: the generation and interface it was made for, and the loop's monotonic time.
struct Request {
    generation: u64,
    iface: String,
    now: f64,
}

/// The link on its own thread (M-2301). `refresh` is the loop's side: it asks only when a look is due (the same rule as
/// [`Link::due`]) and never blocks; `state` is the last answer. Until the first answer for a new interface the state carries the
/// kind the interface's NAME suggests (what the original showed while NetworkManager did not answer).
pub struct LinkHandle {
    shared: Arc<Mutex<Shared>>,
    asked: Option<(String, f64)>,
    tx: mpsc::Sender<Request>,
}

impl LinkHandle {
    /// Start the worker with the probe `make` builds inside the thread (connecting waits for the bus).
    pub fn spawn(make: impl FnOnce() -> Box<dyn LinkProbe + Send> + Send + 'static) -> std::io::Result<LinkHandle> {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (tx, rx) = mpsc::channel::<Request>();
        let worker = shared.clone();
        thread::Builder::new().name("netlink".into()).spawn(move || {
            let mut probe = make();
            while let Ok(mut request) = rx.recv() {
                // only the newest request matters
                while let Ok(newer) = rx.try_recv() {
                    request = newer;
                }
                let mut link = match worker.lock() {
                    // the interface was changed after this ask: nobody wants the answer
                    Ok(g) if g.generation != request.generation => continue,
                    Ok(g) => Link { at: g.link.at, state: g.link.state.clone() },
                    Err(_) => return,
                };
                link.refresh(Some(&request.iface), request.now, probe.as_mut());
                match worker.lock() {
                    Ok(mut g) if g.generation == request.generation => g.link = link,
                    Ok(_) => {}
                    Err(_) => return,
                }
            }
        })?;
        Ok(LinkHandle { shared, asked: None, tx })
    }

    /// `Link.refresh(iface)` as the loop calls it every tick.
    pub fn refresh(&mut self, iface: Option<&str>, now: f64) {
        let Some(iface) = iface.filter(|i| !i.is_empty()) else {
            self.asked = None;
            if let Ok(mut g) = self.shared.lock() {
                g.generation += 1;
                g.link = Link::new();
            }
            return;
        };
        let same = matches!(&self.asked, Some((i, _)) if i == iface);
        let due = match &self.asked {
            Some((i, at)) => !(i == iface && now - at < LINK_EVERY),
            None => true,
        };
        if !due {
            return;
        }
        let Ok(mut g) = self.shared.lock() else { return };
        if !same {
            // another interface: what is held (and what is in flight) belonged to the old one
            g.generation += 1;
            g.link = Link::new();
        }
        let request = Request { generation: g.generation, iface: iface.to_string(), now };
        drop(g);
        self.asked = Some((iface.to_string(), now));
        let _ = self.tx.send(request);
    }

    /// The link as the engine reads it.
    pub fn state(&self) -> LinkState {
        let asked = self.asked.as_ref().map(|(i, _)| i.as_str());
        let Ok(g) = self.shared.lock() else { return LinkState::default() };
        let state = &g.link.state;
        match asked {
            None => LinkState::default(),
            Some(i) if state.iface.as_deref() == Some(i) => state.clone(),
            Some(i) => LinkState { iface: Some(i.to_string()), kind: Some(link_kind(i, None)), ..LinkState::default() },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // parity: D1-035, D1-036
    #[test]
    fn kind_follows_networkmanagers_type_and_only_without_it_the_name() {
        let got: Vec<Kind> = [("wlp2s0", Some(1)), ("enp1s0", Some(2)), ("enp1s0", Some(8)), ("wlp2s0", None), ("enp1s0", None), ("eth0", None), ("usb0", None), ("wwan0", None), ("wl0", Some(1)), ("enx0011", None), ("", None), ("wlan0", Some(0))]
            .iter()
            .map(|(i, t)| link_kind(i, *t))
            .collect();
        use Kind::{Other as O, Wifi as W, Wired as E};
        assert_eq!(got, [E, W, O, W, E, E, O, O, E, E, O, O]);
    }

    // parity: D1-018, D1-019
    #[test]
    fn nmcli_fields_unescape_colons() {
        assert_eq!(split_fields("*:70:Home\\:Net"), ["*", "70", "Home:Net"]);
        assert_eq!(split_fields(" :55:Other"), [" ", "55", "Other"]);
        assert_eq!(split_fields(""), [""]);
        assert_eq!(split_fields("a\\"), ["a"]);
    }

    #[test]
    fn iw_signal_is_the_first_full_match() {
        assert_eq!(iw_signal("Connected to x\n\tsignal: -61 dBm\n\ttx bitrate: 1 MBit/s\n"), Some(-61));
        assert_eq!(iw_signal("signal: abc\nsignal:   -70 dBm"), Some(-70));
        assert_eq!(iw_signal("no signal here"), None);
        assert_eq!(iw_signal("signal: -5 db"), None);
    }

    // parity: D1-037
    #[test]
    fn wired_speed_text_is_for_positive_numbers_only() {
        let got: Vec<String> = [Some("1000\n"), Some("2500"), Some("-1\n"), Some("0\n"), Some("abc"), Some(""), None].iter().map(|c| wired_speed_text(*c)).collect();
        assert_eq!(got, [", 1000 Mb/s", ", 2500 Mb/s", "", "", "", "", ""]);
    }

    struct Scripted(Arc<std::sync::atomic::AtomicU32>);

    impl LinkProbe for Scripted {
        fn nm_device(&mut self, iface: &str) -> Result<(String, u32), NmError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            // the type NetworkManager reports for the name: the answer for `enp1s0` may land at any moment, it must say what the name says
            Ok(("/dev/1".into(), if iface.starts_with("wl") { 2 } else { 1 }))
        }
        fn nm_wifi(&mut self, _device: &str) -> Result<Option<(String, i64)>, NmError> {
            Ok(Some(("Home".into(), 70)))
        }
        fn nmcli(&mut self) -> Option<String> {
            None
        }
        fn signal_dbm(&mut self, _iface: &str, _percent: Option<i64>) -> Option<i64> {
            Some(-52)
        }
    }

    /// A network whose name has the characters markup would escape, told by NetworkManager (`answers`) or only by `nmcli`.
    struct Named {
        answers: bool,
    }

    impl LinkProbe for Named {
        fn nm_device(&mut self, _iface: &str) -> Result<(String, u32), NmError> {
            if self.answers { Ok(("/dev/1".into(), 2)) } else { Err(NmError("no NetworkManager".into())) }
        }
        fn nm_wifi(&mut self, _device: &str) -> Result<Option<(String, i64)>, NmError> {
            Ok(Some(("A&B <x>".into(), 70)))
        }
        fn nmcli(&mut self) -> Option<String> {
            Some("*:70:A&B <x>\n".into())
        }
        fn signal_dbm(&mut self, _iface: &str, _percent: Option<i64>) -> Option<i64> {
            Some(-52)
        }
    }

    #[test]
    fn the_network_name_is_handed_over_as_it_is() {
        for answers in [true, false] {
            let mut link = Link::new();
            link.refresh(Some("wlan0"), 100.0, &mut Named { answers });
            assert_eq!(link.state.ssid.as_deref(), Some("A&B <x>"), "NetworkManager answers: {answers}");
        }
    }

    fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
        let until = std::time::Instant::now() + Duration::from_secs(3);
        while !ok() {
            assert!(std::time::Instant::now() < until, "timed out: {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    // M-2301: the look runs on its own thread; the loop only asks when one is due and reads the last answer
    #[test]
    fn the_handle_asks_off_thread_caches_for_ten_seconds_and_resets_without_an_interface() {
        let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let seen = calls.clone();
        let mut h = LinkHandle::spawn(move || Box::new(Scripted(calls))).expect("spawn");
        assert_eq!(h.state(), LinkState::default());
        h.refresh(Some("wlan0"), 100.0);
        // before the first answer: the kind the NAME suggests, nothing else
        let early = h.state();
        assert!(early.iface.as_deref() == Some("wlan0") && early.kind == Some(Kind::Wifi) || early.ssid.is_some(), "{early:?}");
        wait_for("first answer", || h.state().ssid.is_some());
        assert_eq!(h.state(), LinkState { iface: Some("wlan0".into()), kind: Some(Kind::Wifi), ssid: Some("Home".into()), signal: Some(70), dbm: Some(-52) });
        h.refresh(Some("wlan0"), 105.0);
        thread::sleep(Duration::from_millis(50));
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 1, "cached");
        h.refresh(Some("wlan0"), 110.0);
        wait_for("second look", || seen.load(std::sync::atomic::Ordering::SeqCst) == 2);
        h.refresh(None, 111.0);
        assert_eq!(h.state(), LinkState::default());
        h.refresh(Some("enp1s0"), 112.0);
        assert_eq!(h.state().kind, Some(Kind::Wired), "another interface: the name's kind until NetworkManager answers");
    }

    /// A probe whose `nm_device` reports the interface it was asked about and then blocks until the test lets it go.
    struct Gated {
        entered: mpsc::Sender<String>,
        gate: mpsc::Receiver<()>,
    }

    impl LinkProbe for Gated {
        fn nm_device(&mut self, iface: &str) -> Result<(String, u32), NmError> {
            self.entered.send(iface.to_string()).expect("test is alive");
            self.gate.recv().expect("test is alive");
            Ok(("/dev/1".into(), if iface.starts_with("wl") { 2 } else { 1 }))
        }
        fn nm_wifi(&mut self, _device: &str) -> Result<Option<(String, i64)>, NmError> {
            Ok(Some(("Home".into(), 70)))
        }
        fn nmcli(&mut self) -> Option<String> {
            None
        }
        fn signal_dbm(&mut self, _iface: &str, _percent: Option<i64>) -> Option<i64> {
            Some(-52)
        }
    }

    fn gated() -> (LinkHandle, mpsc::Receiver<String>, mpsc::Sender<()>) {
        let (entered_tx, entered) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let h = LinkHandle::spawn(move || Box::new(Gated { entered: entered_tx, gate })).expect("spawn");
        (h, entered, release)
    }

    fn entered(rx: &mpsc::Receiver<String>) -> String {
        rx.recv_timeout(Duration::from_secs(5)).expect("the worker entered a look")
    }

    fn held(h: &LinkHandle) -> LinkState {
        h.shared.lock().expect("lock").link.state.clone()
    }

    // P73: an answer asked for interface A that arrives after the loop moved to interface B must not become B's state
    #[test]
    fn a_late_answer_for_the_old_interface_is_dropped() {
        let (mut h, in_look, release) = gated();
        h.refresh(Some("wlan0"), 100.0);
        assert_eq!(entered(&in_look), "wlan0");
        // the loop moves on while the look for wlan0 is still running
        h.refresh(Some("enp1s0"), 101.0);
        release.send(()).expect("release wlan0");
        // the worker took the enp1s0 ask next: the wlan0 answer has been judged by now
        assert_eq!(entered(&in_look), "enp1s0");
        assert_eq!(held(&h), LinkState::default(), "nothing of wlan0 is held");
        assert_eq!(h.state(), LinkState { iface: Some("enp1s0".into()), kind: Some(Kind::Wired), ..LinkState::default() });
        release.send(()).expect("release enp1s0");
        wait_for("enp1s0 answer", || held(&h).iface.as_deref() == Some("enp1s0"));
        assert_eq!(held(&h).kind, Some(Kind::Wired));
        assert_eq!(held(&h).ssid, None);
    }

    // P73: a reset (no interface) is not undone by an answer that was already on its way; the next ask is a fresh look, not the cache
    #[test]
    fn a_late_answer_does_not_undo_a_reset_or_feed_the_cache() {
        let (mut h, in_look, release) = gated();
        h.refresh(Some("wlan0"), 100.0);
        assert_eq!(entered(&in_look), "wlan0");
        h.refresh(None, 101.0);
        h.refresh(Some("wlan0"), 102.0);
        release.send(()).expect("release the stale look");
        // the stale answer (asked at 100) was dropped; the ask at 102 is due and is looked at again
        assert_eq!(entered(&in_look), "wlan0");
        assert_eq!(held(&h), LinkState::default());
        release.send(()).expect("release the fresh look");
        wait_for("fresh answer", || held(&h).ssid.is_some());
        assert_eq!(h.state(), LinkState { iface: Some("wlan0".into()), kind: Some(Kind::Wifi), ssid: Some("Home".into()), signal: Some(70), dbm: Some(-52) });
        // and a late answer for the same interface keeps the 10 s cache of the original
        h.refresh(Some("wlan0"), 105.0);
        assert!(in_look.recv_timeout(Duration::from_millis(100)).is_err(), "cached for LINK_EVERY");
        h.refresh(Some("wlan0"), 112.0);
        assert_eq!(entered(&in_look), "wlan0");
        release.send(()).expect("release");
    }

    #[test]
    fn the_estimate_rounds_half_to_even() {
        assert_eq!(estimate(Some(41)), Some(-80));
        assert_eq!(estimate(Some(70)), Some(-65));
        assert_eq!(estimate(None), None);
    }
}
