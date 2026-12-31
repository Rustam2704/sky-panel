//! The weather item's data (step 2.2f, inventory D2-092..D2-176, deviation M9): the translation of `desktop-hosts/spectre/bin/panel-weather`
//! (main run, `--fetch`) and of the 60 s `sky-weather.timer` that ran it.
//!
//! The original ran every minute (timer -> `panel-weather` -> genmond picture): it read `~/.cache/panel-weather.json`, and when
//! the reading was older than 15 minutes (or absent) and no `.retry` backoff was pending and no fetch held `panel-weather.json.lock`,
//! it started a DETACHED `panel-weather --fetch` (so the panel never waited for the network). A failed fetch wrote
//! `panel-weather.json.retry` = `{"delay": minutes, "next": epoch}` with the delay 15, 30, 60, 60 ... minutes. The reading is dimmed
//! after 3 hours. The internet coming back voids the wait of a request that failed without it ([`Handle::back_online`]): the record
//! becomes `{"delay": 0, "next": now, "online": now}`, and the failures that follow count anew from one minute. The Python module was
//! deleted on 19.11.2026 (the weather menu's fetch is the panel's own, `data/weather_menu.rs`); the file format, the paths and the
//! lock are kept as the original had them.
//!
//! Here one worker thread does all of it with no 60 s poll: it sleeps in `poll(2)` on an inotify descriptor (the cache directory:
//! `panel-weather.json` and `.retry`, i.e. what the menu's Python fetch writes) and an eventfd (`Handle::nudge`: after a screen wake;
//! [`LockWait`]: another fetcher let go of `.lock`), with the deadline of the next due event as timeout: the moment `age > 900` and
//! `now >= retry.next`, and the moment `age > 10800` (the dim). Every change is delivered as a [`Snapshot`]; the fetch itself runs on
//! that same thread (the render loop never waits for the network, like the detached child).

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak, mpsc};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use rustix::event::{EventfdFlags, PollFd, PollFlags, eventfd, poll};
use rustix::fs::{FlockOperation, flock, inotify};
use serde_json::Value;

use crate::data::date::Strings;
use crate::data::zone_auto::Followed;
use crate::settings::pyvalue::{self, py_float_repr, round_half_even};

/// `MAX_AGE`: refetch after 15 minutes (strictly older).
pub const MAX_AGE: f64 = 900.0;
/// A reading stamped further ahead than this is from before the clock was set back; less is the clock being corrected at a start.
pub const CLOCK_SLACK: f64 = 120.0;
/// `STALE_AFTER`: dim after 3 hours (strictly older).
pub const STALE_AFTER: f64 = 10_800.0;
/// `LAT, LON` without `~/.config/sky-desktop/weather`: the city centre of Zhytomyr.
pub const DEFAULT_LAT_LON: (f64, f64) = (50.26, 28.67);
/// `urlopen(URL, timeout=8)`.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(8);
/// The minimum distance between two attempts of this process that left no trace (neither cache nor `.retry` could be written; the
/// old timer's period), so the loop cannot spin.
pub const ATTEMPT_GAP_SECS: f64 = 60.0;

/// The files of the item.
#[derive(Clone, Debug, PartialEq)]
pub struct Paths {
    /// `CACHE`: `${XDG_CACHE_HOME:-~/.cache}/panel-weather.json`
    pub cache: PathBuf,
    /// `RETRY`: `CACHE + ".retry"`
    pub retry: PathBuf,
    /// `CACHE + ".lock"`
    pub lock: PathBuf,
    /// `~/.config/sky-desktop/weather` (not XDG: the original uses `expanduser`)
    pub location: PathBuf,
}

impl Paths {
    /// `os.environ.get("XDG_CACHE_HOME", ~/.cache)`: the variable is used when it is SET, even empty (then the path is relative).
    pub fn from_env(env: &dyn Fn(&str) -> Option<String>) -> Paths {
        let home = env("HOME").filter(|h| !h.is_empty()).map_or_else(|| PathBuf::from("/"), PathBuf::from);
        let dir = match env("XDG_CACHE_HOME") {
            Some(d) => PathBuf::from(d),
            None => home.join(".cache"),
        };
        Paths::new(dir.join("panel-weather.json"), home.join(".config/sky-desktop/weather"))
    }

    pub fn new(cache: PathBuf, location: PathBuf) -> Paths {
        let with = |suffix: &str| {
            let mut s = cache.clone().into_os_string();
            s.push(suffix);
            PathBuf::from(s)
        };
        Paths { retry: with(".retry"), lock: with(".lock"), cache, location }
    }

    fn cache_dir(&self) -> &Path {
        match self.cache.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        }
    }
}

/// Read coordinates and the optional place from one snapshot of `weather`.
pub fn read_location(location: &Path) -> ((f64, f64), Option<String>) {
    let Ok(text) = std::fs::read_to_string(location) else { return (DEFAULT_LAT_LON, None) };
    let mut fields = text.split_whitespace();
    let lat_lon = match (fields.next().map(str::parse::<f64>), fields.next().map(str::parse::<f64>)) {
        (Some(Ok(lat)), Some(Ok(lon))) => (lat, lon),
        _ => {
            crate::log::warn("weather-place-unread", &[("reason", "no two numbers in the file"), ("shown", "default place")]);
            DEFAULT_LAT_LON
        }
    };
    let place = text.lines().nth(1).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    (lat_lon, place)
}

/// `LAT, LON` from the first two whitespace fields of `weather`; anything wrong keeps the default.
pub fn read_lat_lon(location: &Path) -> (f64, f64) {
    read_location(location).0
}

/// Fold the old place file into `weather` once, preserving its coordinate line.
pub fn migrate_old_place(location: &Path) -> io::Result<bool> {
    let text = match std::fs::read_to_string(location) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let mut lines = text.lines();
    let coordinates = lines.next().unwrap_or_default();
    let old_place = super::weather_menu::old_place_path(location);
    if lines.next().is_some_and(|place| !place.trim().is_empty()) {
        // `weather` already has its place: the old file is only left over
        return match std::fs::remove_file(old_place) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(false),
        };
    }
    let place = match std::fs::read_to_string(&old_place) {
        Ok(place) => place,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let place = place.trim().replace(['\r', '\n'], " ");
    if place.is_empty() { return Ok(false); }
    crate::atomic::replace(location, format!("{coordinates}\n{place}\n").as_bytes())?;
    match std::fs::remove_file(old_place) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
    }
}

/// `URL`: the Open-Meteo request (f-string of the two floats: Python's `repr`).
pub fn url_for(lat: f64, lon: f64) -> String {
    format!(
        "https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}\
&current=temperature_2m,apparent_temperature,weather_code,wind_speed_10m,relative_humidity_2m,is_day\
&hourly=weather_code,temperature_2m,is_day&forecast_hours=24\
&daily=temperature_2m_max,temperature_2m_min&timezone=auto&forecast_days=2",
        py_float_repr(lat),
        py_float_repr(lon)
    )
}

// ------------------------------------------------------------------------------------------------------------- picture names

/// `icon_file(code, is_day)`: the PNG of a WMO weather code (`None` and unknown codes: `not-available.png`).
pub fn icon_file(code: Option<i64>, is_day: bool) -> String {
    let day_or = |day: &'static str, night: &'static str| if is_day { day } else { night };
    let name = match code {
        Some(0) => day_or("clear-day", "clear-night"),
        Some(1 | 2) => day_or("partly-cloudy-day", "partly-cloudy-night"),
        Some(3) => "overcast",
        Some(45 | 48) => "fog",
        Some(51 | 53 | 55 | 56 | 57) => "drizzle",
        Some(61 | 63 | 65) => "rain",
        Some(66 | 67) => "sleet",
        Some(71 | 73 | 75 | 77) => "snow",
        Some(80..=82) => day_or("partly-cloudy-day-rain", "rain"),
        Some(85 | 86) => day_or("partly-cloudy-day-snow", "snow"),
        Some(95) => "thunderstorms",
        Some(96 | 99) => "thunderstorms-rain",
        _ => "not-available",
    };
    format!("{name}.png")
}

// ------------------------------------------------------------------------------------------------------------------ the cache

/// `isinstance(v, (int, float)) and not bool and math.isfinite(v)` for a JSON value (the parser refuses NaN and out-of-range ints).
fn number(v: Option<&Value>) -> bool {
    v.is_some_and(|v| v.is_number() && v.as_f64().is_some_and(f64::is_finite))
}

/// `valid(data, fetched)`: `current.{weather_code,temperature_2m,apparent_temperature}` and `daily.temperature_2m_{min,max}[0]` are
/// finite numbers (and `fetched` when required). Everything else of the answer is not validated here.
pub fn valid(data: &Value, fetched: bool) -> bool {
    let cur = data.get("current");
    if !["weather_code", "temperature_2m", "apparent_temperature"].iter().all(|k| number(cur.and_then(|c| c.get(k)))) {
        return false;
    }
    let daily = data.get("daily");
    if !["temperature_2m_min", "temperature_2m_max"].iter().all(|k| number(daily.and_then(|d| d.get(k)).and_then(|l| l.get(0)))) {
        return false;
    }
    !fetched || number(data.get("fetched"))
}

/// `json.loads` (the loader's own parser: exact floats, `NaN` accepted and then refused by [`valid`]).
pub fn parse_json(text: &str) -> Option<Value> {
    pyvalue::parse(text).ok().map(|v| v.to_serde())
}

/// `load_cache()`: the parsed file, when it is valid and carries `fetched`.
pub fn load_cache(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    let data = parse_json(&text)?;
    valid(&data, true).then_some(data)
}

/// The key of the cache that holds the coordinates its forecast was asked for.
const FETCHED_FOR: &str = "fetched_for";

/// The cache, when it is the forecast of the place chosen now: after another place was chosen and its forecast could not be fetched, the
/// old place's numbers are not shown under the new name. A cache without coordinates (written before they were kept) counts as current.
pub fn load_place_cache(paths: &Paths) -> Option<Value> {
    let data = load_cache(&paths.cache)?;
    let (lat, lon) = read_lat_lon(&paths.location);
    let current = data.get(FETCHED_FOR).is_none_or(|at| at.get(0).and_then(Value::as_f64) == Some(lat) && at.get(1).and_then(Value::as_f64) == Some(lon));
    current.then_some(data)
}

/// `retry_state()`: the parsed `.retry` file; `None` (the original's `{}`) when unreadable or not JSON. A JSON value that is not an
/// object is kept: it is truthy (offline) in the original too.
pub fn retry_state(path: &Path) -> Option<Value> {
    parse_json(&std::fs::read_to_string(path).ok()?)
}

/// Python truthiness of a JSON value (`bool(retry)`).
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `retry.get("next", 0)`: a number, else 0. (The original crashes with `AttributeError` when the file holds a list and the reading is
/// stale; here such a file means "no next": deviation M-2.2f-6.)
pub fn retry_next(retry: Option<&Value>) -> f64 {
    retry.and_then(|r| r.get("next")).and_then(Value::as_f64).unwrap_or(0.0)
}

/// The numbers of one cached reading.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub code: i64,
    pub is_day: bool,
    /// `round(current.temperature_2m)` (half to even)
    pub temp: i64,
    pub feels: i64,
    pub tmin: i64,
    pub tmax: i64,
    /// `str(current.get("wind_speed_10m", "?"))`
    pub wind: String,
    /// `str(current.get("relative_humidity_2m", "?"))`
    pub humidity: String,
    /// `fetched` (epoch seconds)
    pub fetched: f64,
}

fn rounded(v: Option<&Value>) -> i64 {
    v.and_then(Value::as_f64).map_or(0, |f| round_half_even(f) as i64)
}

fn py_text(v: Option<&Value>) -> String {
    v.map_or_else(|| "?".to_string(), |v| pyvalue::Value::from_serde(v).py_str())
}

impl Reading {
    /// The numbers of a VALID cache ([`load_cache`]).
    pub fn from_cache(data: &Value) -> Option<Reading> {
        if !valid(data, true) {
            return None;
        }
        let cur = data.get("current")?;
        let daily = data.get("daily")?;
        let first = |k: &str| daily.get(k).and_then(|l| l.get(0));
        Some(Reading {
            code: cur.get("weather_code").and_then(Value::as_f64).map_or(0, |f| f.trunc() as i64),
            is_day: cur.get("is_day").is_none_or(truthy),
            temp: rounded(cur.get("temperature_2m")),
            feels: rounded(cur.get("apparent_temperature")),
            tmin: rounded(first("temperature_2m_min")),
            tmax: rounded(first("temperature_2m_max")),
            wind: py_text(cur.get("wind_speed_10m")),
            humidity: py_text(cur.get("relative_humidity_2m")),
            fetched: data.get("fetched").and_then(Value::as_f64)?,
        })
    }

    /// `age = time.time() - float(cached["fetched"])` (negative when the clock jumped back).
    pub fn age(&self, now: f64) -> f64 {
        now - self.fetched
    }

    /// Stamped in the future: the clock was set back since. How old the reading is nobody knows, so it is neither fresh nor "just now"
    /// (the original waited until the clock reached the stamp again, for hours or days).
    pub fn from_future(&self, now: f64) -> bool {
        self.age(now) < -CLOCK_SLACK
    }

    /// `age > STALE_AFTER`: the picture is dimmed.
    pub fn stale(&self, now: f64) -> bool {
        self.age(now) > STALE_AFTER || self.from_future(now)
    }
}

/// What the item shows at a given moment: the reading (`None` = "no data"), the offline note, the dim.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub reading: Option<Reading>,
    /// `bool(retry_state())`
    pub offline: bool,
    /// `age > 3 h` (always false without a reading)
    pub stale: bool,
}

impl Snapshot {
    pub const EMPTY: Snapshot = Snapshot { reading: None, offline: false, stale: false };
}

/// The two files the decision depends on, as one run of the wrapper read them.
#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub cache: Option<Value>,
    pub retry: Option<Value>,
}

impl State {
    pub fn load(paths: &Paths) -> State {
        State { cache: load_place_cache(paths), retry: retry_state(&paths.retry) }
    }

    pub fn reading(&self) -> Option<Reading> {
        self.cache.as_ref().and_then(Reading::from_cache)
    }

    /// A request failed and nothing has shown since that the internet is there.
    pub fn offline(&self) -> bool {
        self.retry.as_ref().is_some_and(|r| truthy(r) && !wait_voided(r))
    }

    /// The place the forecast is for, as the forecast names it (`None` inside: a cache from before the coordinates were kept); `None`:
    /// there is no forecast of the chosen place.
    fn forecast_place(&self) -> Option<Option<Value>> {
        self.cache.as_ref().map(|data| data.get(FETCHED_FOR).cloned())
    }

    pub fn snapshot(&self, now: f64) -> Snapshot {
        let reading = self.reading();
        let stale = reading.as_ref().is_some_and(|r| r.stale(now));
        Snapshot { reading, offline: self.offline(), stale }
    }

    /// `(age is None or age > MAX_AGE) and time.time() >= retry.get("next", 0)`; the `not fetching()` part is the caller's.
    pub fn wants_fetch(&self, now: f64) -> bool {
        self.wants_new(now) && now >= self.retry_due(now)
    }

    /// The end of the wait after a failed request. A wait longer than the one written down beside it is older than a clock that was set
    /// back since: how much of it is left nobody knows, so it is over.
    fn retry_due(&self, now: f64) -> f64 {
        let next = retry_next(self.retry.as_ref());
        let minutes = self.retry.as_ref().and_then(|r| r.get("delay")).and_then(Value::as_f64).unwrap_or(60.0);
        if next - now > minutes * 60.0 + CLOCK_SLACK { f64::NEG_INFINITY } else { next }
    }

    /// There is no reading younger than 15 minutes, whatever the wait after a failed request says.
    pub fn wants_new(&self, now: f64) -> bool {
        self.reading().is_none_or(|r| r.age(now) > MAX_AGE || r.from_future(now))
    }

    /// Did a request fail at `since` or later? The record says when it failed: `delay` minutes before `next`.
    fn failed_since(&self, since: f64) -> bool {
        self.retry.as_ref().is_some_and(|r| {
            let minutes = r.get("delay").and_then(Value::as_f64).unwrap_or(0.0);
            retry_next(Some(r)) - minutes * 60.0 >= since
        })
    }

    /// The first moment after `now` at which [`State::wants_fetch`] becomes true: `max(fetched + 900, retry.next)`.
    pub fn fetch_due(&self, now: f64) -> f64 {
        let aged = self.reading().filter(|r| !r.from_future(now)).map_or(f64::NEG_INFINITY, |r| r.fetched + MAX_AGE);
        aged.max(self.retry_due(now))
    }

    /// The moment the dim starts (`fetched + 10800`), when it has not started.
    pub fn stale_due(&self, now: f64) -> Option<f64> {
        let r = self.reading()?;
        (!r.stale(now)).then_some(r.fetched + STALE_AFTER)
    }
}

// ------------------------------------------------------------------------------------------------------------------ the tooltip

/// Python `str.capitalize()`: the first character upper case, the rest lower case.
fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect(),
        None => String::new(),
    }
}

/// `{value:+d}`
fn signed(v: i64) -> String {
    format!("{v:+}")
}

/// The `<tool>` text of the wrapper (language `lang` = `strings.lang()`): "no data" + credit, or `weather.tip.body` + credit.
pub fn tooltip(strings: &mut Strings, lang: &str, snap: &Snapshot, now: f64) -> String {
    let credit = strings.t(lang, "weather.tip.credit", &[]);
    let Some(r) = &snap.reading else {
        return format!("{}\n{credit}", strings.t(lang, "weather.tip.no_data", &[]));
    };
    let age = r.age(now);
    let when = if r.from_future(now) {
        "?".to_string()
    } else if age < 90.0 {
        strings.t(lang, "weather.tip.just_now", &[])
    } else if age < 3600.0 {
        strings.t(lang, "weather.tip.minutes", &[&((age / 60.0).floor() as i64).to_string()])
    } else {
        strings.t(lang, "weather.tip.hours", &[&((age / 3600.0).floor() as i64).to_string()])
    };
    let note = if snap.offline { format!("\n({})", strings.t(lang, "weather.tip.offline", &[])) } else { String::new() };
    let condition = capitalize(&strings.t(lang, &format!("weather.wmo.{}", r.code), &[]));
    let body = strings.t(
        lang,
        "weather.tip.body",
        &[&condition, &signed(r.temp), &signed(r.feels), &signed(r.tmin), &signed(r.tmax), &r.wind, &r.humidity, &when, &note],
    );
    format!("{body}\n{credit}")
}

// -------------------------------------------------------------------------------------------------------------------- the fetch

/// The network seam: one GET, the whole body. Any error is a failed fetch (the original catches every `Exception`).
pub trait Http: Send {
    fn get(&self, url: &str) -> Result<Vec<u8>, String>;
}

/// The real client: `ureq` (rustls, bundled roots), `timeout=8` as a global limit, redirects followed, status >= 400 is an error
/// (like `urllib.request.urlopen`).
pub struct UreqHttp {
    agent: ureq::Agent,
}

impl UreqHttp {
    pub fn new() -> UreqHttp {
        let config = ureq::Agent::config_builder().timeout_global(Some(FETCH_TIMEOUT)).build();
        UreqHttp { agent: config.into() }
    }
}

impl Default for UreqHttp {
    fn default() -> Self {
        UreqHttp::new()
    }
}

impl Http for UreqHttp {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        let mut response = self.agent.get(url).call().map_err(|e| e.to_string())?;
        response.body_mut().read_to_vec().map_err(|e| e.to_string())
    }
}

/// `json.dump(data, f)` with Python's defaults: separators `", "` and `": "`, `ensure_ascii`. (Key order is sorted, not the
/// answer's order: M-2.2f-5; every reader parses the JSON.)
struct PyFormatter;

impl serde_json::ser::Formatter for PyFormatter {
    fn begin_array_value<W: ?Sized + Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }

    fn begin_object_key<W: ?Sized + Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }

    fn begin_object_value<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        w.write_all(b": ")
    }

    fn write_string_fragment<W: ?Sized + Write>(&mut self, w: &mut W, fragment: &str) -> io::Result<()> {
        let mut plain = String::new();
        for c in fragment.chars() {
            if c.is_ascii() {
                plain.push(c);
            } else {
                w.write_all(plain.as_bytes())?;
                plain.clear();
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units) {
                    write!(w, "\\u{u:04x}")?;
                }
            }
        }
        w.write_all(plain.as_bytes())
    }
}

/// The text `json.dumps` writes for a value.
pub fn dumps(v: &Value) -> String {
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, PyFormatter);
    if serde::Serialize::serialize(v, &mut ser).is_err() {
        return String::new();
    }
    String::from_utf8(out).unwrap_or_default()
}

/// Epoch seconds as Python prints a float (`time.time()` is one).
fn float_value(f: f64) -> Value {
    // the number itself: `serde_json`'s own parser rounds a float of 17 digits to its neighbour
    Value::from(f)
}

/// `os.replace(tmp, path)` after writing `text` to `<path>.tmp`.
fn write_replace(path: &Path, text: &str) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// `fetch()`: GET, validate, stamp `fetched`, write the cache. Any failure is an `Err` (the caller records the backoff).
pub fn fetch(paths: &Paths, http: &dyn Http, now: &dyn Fn() -> f64) -> Result<Value, String> {
    let (lat, lon) = read_lat_lon(&paths.location);
    let body = http.get(&url_for(lat, lon))?;
    let mut data = parse_json(&String::from_utf8(body).map_err(|e| e.to_string())?).ok_or("invalid JSON")?;
    if !valid(&data, false) {
        return Err("Incomplete weather response".into());
    }
    let hourly_ok = data.get("hourly").is_some_and(|h| {
        h.is_object() && ["time", "weather_code", "temperature_2m", "is_day"].iter().all(|k| h.get(k).and_then(Value::as_array).is_some_and(|l| l.len() >= 24))
    });
    if !hourly_ok {
        return Err("Incomplete hourly weather response".into());
    }
    if let Some(obj) = data.as_object_mut() {
        obj.insert("fetched".into(), float_value(now()));
        obj.insert(FETCHED_FOR.into(), Value::from(vec![float_value(lat), float_value(lon)]));
    }
    std::fs::create_dir_all(paths.cache_dir()).map_err(|e| e.to_string())?;
    write_replace(&paths.cache, &dumps(&data)).map_err(|e| e.to_string())?;
    Ok(data)
}

/// How a `--fetch` run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fetched {
    /// the cache was written (the `.retry` file removed)
    Done,
    /// the request failed: the `.retry` file now says when to try again
    Failed,
    /// another fetcher holds `panel-weather.json.lock`: nobody was asked here, its result comes through the cache file (the original's
    /// `fetch_now` returned `True` without fetching)
    Busy,
}

/// Is it the record [`void_wait`] writes (a failed request's has no `online`)?
fn wait_voided(retry: &Value) -> bool {
    retry.get("online").is_some()
}

/// The internet came back: the wait of the failed requests was for the want of it. The next request is due now, and that stands in
/// the record itself until a request is over: a beginning of one, or another program's, does not use it up.
fn void_wait(paths: &Paths, now: f64) -> io::Result<()> {
    write_replace(&paths.retry, &dumps(&serde_json::json!({"delay": 0, "next": float_value(now), "online": float_value(now)})))
}

/// `delay = min(60, retry.get("delay", 0) * 2 or 15)` minutes, as the JSON number the original writes (an int stays an int). The
/// first failure after the internet came back waits [`ATTEMPT_GAP_SECS`] (a name server or a router that is up a moment later), the
/// next ones twice as long each.
fn next_delay(retry: Option<&Value>) -> Value {
    if retry.is_some_and(wait_voided) {
        return Value::from((ATTEMPT_GAP_SECS / 60.0) as i64);
    }
    let Some(old) = retry.and_then(|r| r.get("delay")) else { return Value::from(15) };
    if let Some(i) = old.as_i64() {
        return Value::from(if i == 0 { 15 } else { (i * 2).min(60) });
    }
    match old.as_f64() {
        Some(f) if f != 0.0 => float_value((f * 2.0).min(60.0)),
        _ => Value::from(15),
    }
}

/// Take the lock for a fetch; false: another fetcher holds it (with `force` that one is waited for). Only a fetcher holds the lock
/// exclusive; who looks at it ([`fetching`]) or waits for its end ([`LockWait`]) holds it shared, for an instant. So a lock refused as
/// exclusive and granted as shared is held by lookers alone, and they are waited for: a request refused for their sake would be lost,
/// since no fetch is under way whose result could come instead. `lookers_only` is called at that point, before the wait. The kernel does
/// not turn a shared lock into an exclusive one in one step (`flock(2)`): a fetcher that gets in between is waited for, and this request
/// is made after it, as a forced one is.
fn take_lock(lock: &std::fs::File, force: bool, lookers_only: &dyn Fn()) -> io::Result<bool> {
    if !force {
        match flock(lock, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(true),
            Err(rustix::io::Errno::WOULDBLOCK) => {}
            Err(e) => return Err(e.into()),
        }
        match flock(lock, FlockOperation::NonBlockingLockShared) {
            Ok(()) => lookers_only(),
            Err(rustix::io::Errno::WOULDBLOCK) => return Ok(false),
            Err(e) => return Err(e.into()),
        }
    }
    flock(lock, FlockOperation::LockExclusive)?;
    Ok(true)
}

/// `fetch_now(force)`: the detached child of the original, as a function. `force` waits for the lock whoever holds it
/// (`--fetch-force`); without it a lock another fetcher holds is [`Fetched::Busy`], and one that is only looked at is waited for.
pub fn fetch_now(paths: &Paths, http: &dyn Http, now: &dyn Fn() -> f64, force: bool) -> io::Result<Fetched> {
    std::fs::create_dir_all(paths.cache_dir())?;
    let lock = OpenOptions::new().write(true).create(true).truncate(true).open(&paths.lock)?;
    if !take_lock(&lock, force, &|| {})? {
        return Ok(Fetched::Busy);
    }
    let outcome = fetch(paths, http, now).and_then(|_| {
        if paths.retry.exists() {
            std::fs::remove_file(&paths.retry).map_err(|e| e.to_string())?;
        }
        Ok(())
    });
    match outcome {
        Ok(()) => Ok(Fetched::Done),
        Err(why) => {
            // the address holds the coordinates of the person: the reason goes without it
            let why = why.split("http").next().unwrap_or_default().trim_end_matches([' ', ':']).to_string();
            crate::log::warn("weather-fetch-failed", &[("error", &why)]);
            // read now, not before the request: the internet may have come back while it ran, and its wait was voided
            let delay = next_delay(retry_state(&paths.retry).as_ref());
            let minutes = delay.as_f64().unwrap_or(15.0);
            let record = serde_json::json!({"delay": delay, "next": float_value(now() + minutes * 60.0)});
            write_replace(&paths.retry, &dumps(&record))?;
            Ok(Fetched::Failed)
        }
    }
}

/// `fetching()`: a fetcher holds the lock right now. Asked by a shared hold, which only an exclusive one refuses, and only a fetcher's is
/// exclusive: another look or a waiter is not taken for a fetch, and this look refuses no request ([`take_lock`]).
pub fn fetching(paths: &Paths) -> bool {
    let Ok(file) = std::fs::File::open(&paths.lock) else { return false };
    match flock(&file, FlockOperation::NonBlockingLockShared) {
        Ok(()) => false,
        Err(e) => e == rustix::io::Errno::WOULDBLOCK,
    }
}

// -------------------------------------------------------------------------------------------------------------------- the worker

/// Wall clock, epoch seconds (`time.time()`).
pub fn wall_now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// The internet came back and the worker has not looked yet: the moment (epoch seconds) of the last answer before the gap.
type Returned = Arc<Mutex<Option<f64>>>;

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The way to a running worker for who has no [`Handle`] of it. The worker's thread owns it: it goes with the thread, also with one
/// that panicked, and the senders left in it go with it, so that nobody waits for an answer that cannot come.
struct Door {
    wake: Arc<OwnedFd>,
    paths: Paths,
    /// who waits for the outcome of the next following of the place
    asked: Mutex<Vec<mpsc::Sender<Followed>>>,
}

/// The doors of this process's workers, the newest last.
static RUNNING: Mutex<Vec<Weak<Door>>> = Mutex::new(Vec::new());

/// Asks the worker of these files to follow the place now ([`Source::placed`]), whatever it was told before: "Auto" was switched on.
/// The outcome arrives on the channel; a worker that ends without giving it drops the sender. `None`: no worker of these files runs.
pub fn follow_zone(paths: &Paths) -> Option<mpsc::Receiver<Followed>> {
    let door = locked(&RUNNING).iter().rev().filter_map(Weak::upgrade).find(|door| door.paths == *paths)?;
    let (answer, answered) = mpsc::channel();
    locked(&door.asked).push(answer);
    let _ = rustix::io::write(&*door.wake, &1u64.to_ne_bytes());
    // `door` is let go here, before the caller waits: were the worker already gone, the sender goes with this last hold
    Some(answered)
}

/// The worker's handle: `nudge` re-reads everything at once (after a screen wake), `stop` ends the thread.
pub struct Handle {
    wake: Arc<OwnedFd>,
    online: Returned,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Handle {
    /// Wake the worker: it reloads the files and re-evaluates its deadlines (suspend and clock jumps leave a monotonic timeout wrong).
    pub fn nudge(&self) {
        let _ = rustix::io::write(&*self.wake, &1u64.to_ne_bytes());
    }

    /// The internet answers again; `answered` is when it did last before the gap (epoch seconds; `None`: not since the start). A
    /// request that failed in the gap failed for the want of it: its wait is over, and one that fails now is asked again after a
    /// minute, then two, four and so on up to the hour. A failure from before the gap keeps its wait: the internet was there, and one
    /// lost ping says nothing about the weather's server.
    pub fn back_online(&self, answered: Option<f64>) {
        let since = answered.unwrap_or(f64::NEG_INFINITY);
        // two gaps before the worker looks: the earlier one's failures count too
        let mut online = locked(&self.online);
        *online = Some(online.map_or(since, |earlier| earlier.min(since)));
        drop(online);
        self.nudge();
    }

    /// End the thread and wait for it (an unfinished fetch is waited for, at most the 8 s timeout, and before it the fetch of another that
    /// got in just ahead of it: [`take_lock`]).
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.nudge();
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.nudge();
    }
}

fn drain_eventfd(fd: &OwnedFd) {
    let mut buf = [0u8; 8];
    let _ = rustix::io::read(fd, &mut buf);
}

/// Drain the inotify descriptor; true when an event concerned one of our files.
fn drain_inotify(fd: &OwnedFd, names: &[&str]) -> bool {
    let mut hit = false;
    let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
    let mut reader = inotify::Reader::new(fd, &mut buf);
    while let Ok(ev) = reader.next() {
        if ev.file_name().and_then(|n| n.to_str().ok()).is_some_and(|n| names.contains(&n)) {
            hit = true;
        }
    }
    hit
}

fn timespec(secs: f64) -> rustix::time::Timespec {
    let total = (secs.max(0.0) * 1_000_000_000.0) as i64 + 1_000_000;
    rustix::time::Timespec { tv_sec: total / 1_000_000_000, tv_nsec: total % 1_000_000_000 }
}

/// What the worker knows of another fetch.
#[derive(Clone, Copy, PartialEq)]
enum OtherFetch {
    /// none is under way
    None,
    /// one is, and its end wakes the worker
    Heard,
    /// one is, and nothing will tell of its end: the worker has to look again by itself
    Unheard,
}

/// «Another fetcher let go of the lock» as an event of the worker: a thread that waits for the lock itself (a blocking `flock`) and then
/// writes the worker's eventfd. The file's own events do not tell it: the kernel sends the notice of a close BEFORE it removes the lock
/// of the closed file, so a worker woken by it may find the lock still held and hear nothing more, and a lock let go without a close
/// sends no notice at all.
struct LockWait<'a> {
    paths: &'a Paths,
    wake: &'a Arc<OwnedFd>,
    /// a waiter is out: the lock was found held, and the wake that ends this is still to come
    out: Arc<AtomicBool>,
}

impl<'a> LockWait<'a> {
    fn new(paths: &'a Paths, wake: &'a Arc<OwnedFd>) -> LockWait<'a> {
        LockWait { paths, wake, out: Arc::default() }
    }

    /// Is another fetch under way? When it is, a waiter is sent out for its end. A waiter that is out answers for the lock: its
    /// wake is still to come, and the look made after it tells.
    fn look(&self) -> OtherFetch {
        if !self.out.load(Ordering::SeqCst) && !fetching(self.paths) {
            OtherFetch::None
        } else if self.arm() {
            OtherFetch::Heard
        } else {
            OtherFetch::Unheard
        }
    }

    /// Send the waiter out, unless one is. True: a waiter is out, and its wake comes when the lock was let go, not before. False: the lock
    /// file cannot be opened or the thread cannot be started, and nothing will tell of the lock's end. The waiter may outlive the worker
    /// (behind a fetcher that hangs), so it holds nothing of it but the eventfd, and nobody joins it.
    fn arm(&self) -> bool {
        if self.out.swap(true, Ordering::SeqCst) {
            return true;
        }
        let (wake, out) = (Arc::clone(self.wake), Arc::clone(&self.out));
        // opened here and not by the waiter: one that found out itself that it has nothing to wait for could only wake the worker at once
        let sent = std::fs::File::open(&self.paths.lock).and_then(|file| {
            std::thread::Builder::new().name("weather-lock".into()).spawn(move || {
                let _ = flock(&file, FlockOperation::LockShared);
                // in this order: the look made after the wake finds neither the waiter's own lock nor the mark
                drop(file);
                out.store(false, Ordering::SeqCst);
                let _ = rustix::io::write(&*wake, &1u64.to_ne_bytes());
            })
        });
        if let Err(e) = &sent {
            self.out.store(false, Ordering::SeqCst);
            crate::log::warn("weather-lock-wait-failed", &[("error", &e.to_string())]);
        }
        sent.is_ok()
    }
}

/// What the worker needs from the process.
pub struct Source {
    pub paths: Paths,
    pub http: Box<dyn Http>,
    pub now: Arc<dyn Fn() -> f64 + Send + Sync>,
    /// Called when a forecast of the place appears where there was none of it, whoever fetched it (this worker, the menu's search,
    /// the menu opened after a failed request), once for the forecast found at the start, and whenever [`follow_zone`] asks, with or
    /// without a forecast: the zone of "Auto" follows here and nowhere else (`zone_auto::follow`). After [`Followed::Failed`] or
    /// [`Followed::NoZone`] the place is not taken yet: the next new forecast of it (a new `fetched` stamp) calls again, a wake-up
    /// without one does not.
    pub placed: Box<dyn Fn(&Paths) -> Followed + Send>,
}

/// Start the worker. `notify` gets the first snapshot at once and every later change (a new reading, the offline note, the dim). The
/// cache directory is created (`os.makedirs`) and watched BEFORE the first read, so a write cannot fall between.
pub fn spawn(source: Source, notify: Box<dyn Fn(Snapshot) + Send>) -> io::Result<Handle> {
    // the old two-file location (`weather` + `weather-place`) becomes one file, once; a failure keeps the old files (the place
    // then falls back to the timezone) and never stops the weather
    match migrate_old_place(&source.paths.location) {
        Ok(true) => crate::log::info("weather-place-migrated", &[]),
        Ok(false) => {}
        Err(e) => crate::log::warn("weather-place-migrate-failed", &[("error", &e.to_string())]),
    }
    std::fs::create_dir_all(source.paths.cache_dir())?;
    let ino = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
    inotify::add_watch(
        &ino,
        source.paths.cache_dir(),
        inotify::WatchFlags::CLOSE_WRITE | inotify::WatchFlags::MOVED_TO | inotify::WatchFlags::CREATE | inotify::WatchFlags::DELETE,
    )?;
    let wake = Arc::new(eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?);
    let stop = Arc::new(AtomicBool::new(false));
    let online = Returned::default();
    let door = Arc::new(Door { wake: Arc::clone(&wake), paths: source.paths.clone(), asked: Mutex::default() });
    let entry = Arc::downgrade(&door);
    let (s, o) = (Arc::clone(&stop), Arc::clone(&online));
    let join = std::thread::Builder::new().name("weather".into()).spawn(move || run(source, notify, &ino, &door, &s, &o))?;
    let mut running = locked(&RUNNING);
    running.retain(|door| door.strong_count() > 0);
    running.push(entry);
    drop(running);
    Ok(Handle { wake, online, stop, join: Some(join) })
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Sleep until `due` (epoch seconds, `None` = no deadline), a relevant file event or a nudge. Unrelated events of the cache directory
/// do not end the sleep.
fn sleep_until(due: Option<f64>, now: &dyn Fn() -> f64, ino: &OwnedFd, wake: &OwnedFd, names: &[&str]) {
    loop {
        let timeout = due.map(|d| timespec(d - now()));
        let mut fds = [PollFd::new(ino, PollFlags::IN), PollFd::new(wake, PollFlags::IN)];
        match poll(&mut fds, timeout.as_ref()) {
            Ok(0) => return,
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => {
                std::thread::sleep(Duration::from_millis(50));
                return;
            }
        }
        let nudged = fds[1].revents().contains(PollFlags::IN);
        if nudged {
            drain_eventfd(wake);
        }
        let touched = fds[0].revents().contains(PollFlags::IN) && drain_inotify(ino, names);
        if nudged || touched || due.is_some_and(|d| now() >= d) {
            return;
        }
    }
}

fn run(source: Source, notify: Box<dyn Fn(Snapshot) + Send>, ino: &OwnedFd, door: &Door, stop: &AtomicBool, online: &Mutex<Option<f64>>) {
    let Source { paths, http, now, placed } = source;
    // (not the lock: when it is let go is `LockWait`'s to tell)
    let names_owned = [file_name(&paths.cache), file_name(&paths.retry)];
    let names: Vec<&str> = names_owned.iter().map(String::as_str).collect();
    let other = LockWait::new(&paths, &door.wake);
    let mut last: Option<Snapshot> = None;
    // the last request, or the last try that has to count as one: two of them keep the gap
    let mut last_attempt = f64::NEG_INFINITY;
    // the forecast `placed` was last told of: its place, its `fetched` stamp and whether following it is settled (not after a zone
    // that could not be set or a forecast that names none)
    let mut told: Option<(Option<Value>, Option<Value>, bool)> = None;
    // the internet came back and it is not known yet whether a request failed in the gap
    let mut gap: Option<f64> = None;
    while !stop.load(Ordering::SeqCst) {
        let t = now();
        if let Some(since) = locked(online).take() {
            gap = Some(gap.map_or(since, |earlier| earlier.min(since)));
        }
        // taken before the files are read: what the asker wrote before asking is seen
        let asked = std::mem::take(&mut *locked(&door.asked));
        // asked before the files are read: a request that is over has left its record
        let under_way = gap.is_some() && other.look() != OtherFetch::None;
        let state = State::load(&paths);
        let snap = state.snapshot(t);
        if last.as_ref() != Some(&snap) {
            notify(snap.clone());
            last = Some(snap);
        }
        let place = state.forecast_place();
        let fetched = state.cache.as_ref().and_then(|data| data.get("fetched").cloned());
        let news = place.as_ref().is_some_and(|place| {
            told.as_ref().is_none_or(|(at, stamp, settled)| at != place || (!*settled && *stamp != fetched))
        });
        if place.is_none() {
            told = None;
        }
        if news || !asked.is_empty() {
            let followed = placed(&paths);
            if let Some(place) = place {
                told = Some((place, fetched, !matches!(followed, Followed::Failed(_) | Followed::NoZone)));
            }
            for asker in asked {
                // an asker that left wants no answer
                let _ = asker.send(followed.clone());
            }
        }
        // The original's run: `(age is None or age > 900) and now >= retry.next and not fetching()` -> a detached fetch.
        let mut due: Option<f64> = None;
        if let Some(since) = gap {
            let failed = state.failed_since(since);
            // the menu's request may be one that began in the gap and is yet to fail: its end is an event
            if failed || !under_way {
                gap = None;
            }
            if failed {
                match void_wait(&paths, t) {
                    Ok(()) => continue,
                    Err(e) => crate::log::warn("weather-retry-write-failed", &[("error", &e.to_string())]),
                }
            }
        }
        if state.wants_fetch(t) {
            match other.look() {
                // the menu's run: its end is an event
                OtherFetch::Heard => {}
                OtherFetch::Unheard => due = Some(t + ATTEMPT_GAP_SECS),
                // (a last request later than now: the clock was set back, and the gap would last as long as it was moved)
                OtherFetch::None if (0.0..ATTEMPT_GAP_SECS).contains(&(t - last_attempt)) => due = Some(last_attempt + ATTEMPT_GAP_SECS),
                OtherFetch::None => {
                    let result = fetch_now(&paths, http.as_ref(), &*now, false);
                    let outcome = match &result { Ok(Fetched::Done) => "done", Ok(Fetched::Failed) => "failed", Ok(Fetched::Busy) => "busy", Err(_) => "io-error" };
                    // A test's order hangs on this `now()` (`tests/weather_events.rs`): it makes the lock file readable inside this call, before `arm`.
                    crate::log::info("weather-fetch", &[("result", outcome), ("at", &format!("{:.0}", now()))]);
                    if !matches!(result, Ok(Fetched::Busy)) {
                        last_attempt = t;
                        continue;
                    }
                    // Another fetch began between the look and the request, and nobody was asked for anything: when that fetch ends without a
                    // result, the request is made at once. Where nothing tells of its end, the gap is what keeps the tries apart.
                    if !other.arm() {
                        last_attempt = t;
                        due = Some(t + ATTEMPT_GAP_SECS);
                    }
                }
            }
        } else {
            due = Some(state.fetch_due(t));
        }
        if let Some(s) = state.stale_due(t) {
            due = Some(due.map_or(s, |d| d.min(s)));
        }
        sleep_until(due, &*now, ino, &door.wake, &names);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timespec_carries_milliseconds_into_seconds() {
        let t = timespec(0.9995);
        assert_eq!(t.tv_sec, 1);
        assert!((t.tv_nsec - 500_000).abs() < 300);
        for secs in [0.0, 0.9995, 1.999999, 60.0] {
            assert!(timespec(secs).tv_nsec < 1_000_000_000);
        }
    }

    // coordinates found by Wi-Fi have 17 digits: rounded to a neighbour, a fresh forecast was another place's and never shown
    #[test]
    fn stored_coordinates_come_back_the_same_number() {
        for x in [30.622901694889702, 50.450123456789013, -0.1, 28.67, 50.0] {
            let text = dumps(&Value::from(vec![float_value(x)]));
            assert_eq!(parse_json(&text).and_then(|v| v.get(0).and_then(Value::as_f64)), Some(x), "{text}");
        }
    }

    #[test]
    fn python_dumps_format() {
        let v: Value = serde_json::from_str(r#"{"b": [1, 2.5, "é"], "a": {"x": null}}"#).unwrap_or(Value::Null);
        assert_eq!(dumps(&v), "{\"a\": {\"x\": null}, \"b\": [1, 2.5, \"\\u00e9\"]}");
    }

    #[test]
    fn url_matches_the_original_for_default_and_moved_coordinates() {
        assert!(url_for(50.26, 28.67).starts_with("https://api.open-meteo.com/v1/forecast?latitude=50.26&longitude=28.67&current="));
        assert!(url_for(50.0, -2.0).contains("latitude=50.0&longitude=-2.0&"));
    }

    #[test]
    fn capitalize_and_signs() {
        assert_eq!(capitalize("thunderstorm with hail"), "Thunderstorm with hail");
        assert_eq!(capitalize("ЯСНО"), "Ясно");
        assert_eq!(signed(0), "+0");
        assert_eq!(signed(-3), "-3");
    }

    #[test]
    fn a_reading_from_the_future_is_fetched_again_at_once() {
        let cache = serde_json::json!({"current": {"weather_code": 0, "temperature_2m": 1.0, "apparent_temperature": 1.0},
            "daily": {"temperature_2m_min": [0.0], "temperature_2m_max": [2.0]}, "fetched": 10_000.0});
        let mut state = State { cache: Some(cache), retry: None };
        assert!(!state.wants_fetch(9_950.0), "the clock was corrected by seconds");
        assert!(state.wants_fetch(5_000.0) && state.snapshot(5_000.0).stale);
        state.retry = Some(serde_json::json!({"delay": 15, "next": 5_900.0}));
        assert!(!state.wants_fetch(5_000.0));
        assert_eq!(state.fetch_due(5_000.0), 5_900.0, "not the stamp of the future");
        state.retry = Some(serde_json::json!({"delay": 15, "next": 90_000.0}));
        assert!(state.wants_fetch(5_000.0), "a wait of 15 minutes that would last a day was written before the clock was set back");
    }

    #[test]
    fn delays_double_up_to_an_hour() {
        let d = |v: &str| next_delay(serde_json::from_str::<Value>(v).ok().as_ref());
        assert_eq!(d(r#"{"delay": 15}"#), Value::from(30));
        assert_eq!(d(r#"{"delay": 40}"#), Value::from(60));
        assert_eq!(d(r#"{"delay": 0}"#), Value::from(15));
        assert_eq!(d(r#"{"delay": 0, "next": 5.0, "online": 5.0}"#), Value::from(1), "the internet came back: the count begins at a minute");
        assert_eq!(d(r#"{"delay": 1}"#), Value::from(2));
        assert_eq!(d(r#"[1]"#), Value::from(15));
        assert_eq!(next_delay(None), Value::from(15));
    }

    /// The files of a test of the lock, in a directory of its own that goes with the first value.
    fn lock_paths(test: &str) -> (sky_testbus::ScratchDir, Paths) {
        let dir = sky_testbus::ScratchDir::new(&format!("weather-lock-{test}"));
        let paths = Paths::new(dir.join("panel-weather.json"), dir.join("location"));
        (dir, paths)
    }

    /// Someone else's hold of the lock, on an open file of its own: it lasts as long as the value.
    fn held(paths: &Paths, how: FlockOperation) -> std::fs::File {
        let file = OpenOptions::new().write(true).create(true).truncate(true).open(&paths.lock).expect("lock file");
        flock(&file, how).expect("flock");
        file
    }

    struct NotAsked;

    impl Http for NotAsked {
        fn get(&self, _url: &str) -> Result<Vec<u8>, String> {
            Err("must not be asked".into())
        }
    }

    #[test]
    fn a_request_is_not_refused_by_a_look_at_the_lock() {
        let (_dir, paths) = lock_paths("looker");
        let looker = held(&paths, FlockOperation::LockShared);
        let request = std::fs::File::open(&paths.lock).expect("lock file");
        let (answer, answered) = std::sync::mpsc::channel();
        // on a thread of its own: a request that waits for a looker it has not let pass never returns
        std::thread::spawn(move || {
            let looker = std::cell::Cell::new(Some(looker));
            // the looker lets go when the request has found that nobody fetches: had it been refused, the looker would still be there
            let taken = take_lock(&request, false, &|| drop(looker.take()));
            let _ = answer.send((taken, looker.take().is_none(), request));
        });
        let (taken, met, _request) = answered.recv_timeout(std::time::Duration::from_secs(10)).expect("the request waits for a looker that was not told to pass");
        assert!(taken.expect("flock"), "nobody fetches");
        assert!(met, "the request met the looker");
        assert!(fetching(&paths), "the request holds the lock exclusive, as a fetcher does");
    }

    #[test]
    fn a_look_at_the_lock_is_not_taken_for_a_fetch() {
        let (_dir, paths) = lock_paths("fetching");
        let looker = held(&paths, FlockOperation::LockShared);
        assert!(!fetching(&paths), "the lock is held shared: somebody looks at it, nobody fetches");
        drop(looker);
        let _fetcher = held(&paths, FlockOperation::LockExclusive);
        assert!(fetching(&paths), "the lock is held exclusive: a fetch is under way");
    }

    #[test]
    fn a_request_is_refused_by_a_fetcher() {
        let (_dir, paths) = lock_paths("fetcher");
        let _fetcher = held(&paths, FlockOperation::LockExclusive);
        let request = std::fs::File::open(&paths.lock).expect("lock file");
        assert!(!take_lock(&request, false, &|| panic!("a fetcher holds the lock, not lookers alone")).expect("flock"));
        assert_eq!(fetch_now(&paths, &NotAsked, &|| 1000.0, false).expect("fetch"), Fetched::Busy);
        assert!(!paths.retry.exists(), "nobody was asked, so nothing failed");
    }
}
