//! Data and workers for the hourly weather menu. The window is a separate consumer of this module.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};

use crate::data::clock;
use crate::data::strings::Strings;
use crate::data::{time_menu::SystemRunner, wloc, zone_auto};
use crate::data::weather::{self, Fetched, Http, Paths, UreqHttp};
use crate::settings::pyvalue::{py_float_repr, round_half_even};

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub time: String,
    pub current: bool,
    pub night: bool,
    pub icon: String,
    pub condition: String,
    pub temperature: String,
    pub sign: i8,
}

fn hour(text: &str) -> Option<&str> {
    let b = text.as_bytes();
    if b.len() < 16 || ![0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15].iter().all(|&i| b[i].is_ascii_digit())
        || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':'
        || b[11] > b'2' || (b[11] == b'2' && b[12] > b'3') || b[14] > b'5' { return None; }
    text.get(11..13)
}

fn rounded_sign(value: f64) -> i8 {
    let n = round_half_even(value);
    if n > 0.0 { 1 } else if n < 0.0 { -1 } else { 0 }
}

pub fn format_temperature(value: f64) -> String {
    let n = round_half_even(value);
    if n > 0.0 { format!("+{n:.0}°") }
    else if n < 0.0 { format!("−{:.0}°", -n) }
    else { "0°".into() }
}

pub fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect(),
        None => String::new(),
    }
}

pub fn hourly_rows(strings: &Strings, cache: Option<&Value>) -> Vec<Row> {
    let Some(hourly) = cache.and_then(|c| c.get("hourly")).and_then(Value::as_object) else { return Vec::new() };
    let arrays: Option<Vec<&Vec<Value>>> = ["time", "weather_code", "temperature_2m", "is_day"]
        .iter().map(|key| hourly.get(*key).and_then(Value::as_array).filter(|a| a.len() >= 24)).collect();
    let Some(arrays) = arrays else { return Vec::new() };
    let current_hour: String = cache.and_then(|c| c.get("current")).and_then(|c| c.get("time"))
        .and_then(Value::as_str).unwrap_or("").chars().take(13).collect();
    let mut rows = Vec::with_capacity(24);
    for i in 0..24 {
        let Some(timestamp) = arrays[0][i].as_str() else { return Vec::new() };
        let Some(hh) = hour(timestamp) else { return Vec::new() };
        let Some(code) = arrays[1][i].as_f64().filter(|_| arrays[1][i].is_number()) else { return Vec::new() };
        let Some(temp) = arrays[2][i].as_f64().filter(|_| arrays[2][i].is_number()) else { return Vec::new() };
        let code = code.trunc() as i64;
        let night = !weather::truthy(&arrays[3][i]);
        let key = format!("weather.wmo.{code}");
        let label = strings.t(&key);
        let condition = capitalize(if label == key { strings.t("weather.no_data") } else { label });
        rows.push(Row { time: format!("{hh}:00"), current: timestamp.get(..13) == Some(current_hour.as_str()), night,
            icon: weather::icon_file(Some(code), !night), condition, temperature: format_temperature(temp), sign: rounded_sign(temp) });
    }
    rows
}

pub fn old_place_path(location: &Path) -> PathBuf { location.with_file_name("weather-place") }

pub fn place_name(place_file: Option<&str>, cache: Option<&Value>, lat_lon: (f64, f64)) -> String {
    if let Some(place) = place_file.map(str::trim).filter(|s| !s.is_empty()) { return place.into(); }
    if let Some(tz) = cache.and_then(|c| c.get("timezone")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
        return tz.replace('_', " ");
    }
    format!("{:.4}, {:.4}", lat_lon.0, lat_lon.1)
}

pub fn updated_text(strings: &Strings, cache: Option<&Value>) -> String {
    let when = cache.and_then(|c| c.get("fetched")).and_then(Value::as_f64).filter(|n| n.is_finite())
        .and_then(|n| clock::strftime_local(n.trunc() as i64, "%H:%M")).unwrap_or_else(|| "—".into());
    strings.t1("weather.updated", &when)
}

pub fn quote_plus(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => out.push(byte as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub fn more_argv(place: &str) -> Vec<String> {
    vec!["gio".into(), "open".into(), format!("https://www.google.com/search?q={}", quote_plus(&format!("{place} weather")))]
}

pub fn reference_scale(panel_screen_json: Option<&str>) -> f64 {
    let parsed = panel_screen_json.and_then(|s| serde_json::from_str::<Value>(s).ok());
    let Some(obj) = parsed.as_ref().and_then(Value::as_object) else { return 1.0 };
    for key in ["reference", "physical"] {
        if let Some(n) = obj.get(key).filter(|v| v.is_number()).and_then(Value::as_f64).filter(|n| *n != 0.0) { return n; }
    }
    1.0
}

pub fn icon_px(reference: f64) -> i32 { round_half_even(1.5 * 48.0 / reference) as i32 }

#[derive(Clone, Debug, PartialEq)]
pub struct Located { pub lat: f64, pub lon: f64, pub place: String }

#[derive(Clone, Debug, PartialEq)]
pub struct Unlocated { pub reason: String, pub ip_place: Option<String> }

#[derive(Clone, Debug, PartialEq)]
pub enum UpdateError { Unlocated(Unlocated), Failure(String) }

impl From<&str> for UpdateError { fn from(reason: &str) -> Self { Self::Failure(reason.into()) } }
impl From<String> for UpdateError { fn from(reason: String) -> Self { Self::Failure(reason) } }

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unlocated(error) => match &error.ip_place {
                Some(place) => write!(f, "Exact place not found (by IP: {place})"),
                None => write!(f, "{}", error.reason),
            },
            Self::Failure(reason) => write!(f, "{reason}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct City {
    pub name: String, pub admin: Option<String>, pub country: String,
    pub lat: f64, pub lon: f64, pub zone: Option<String>,
}

impl City {
    pub fn place(&self) -> String { format!("{}, {}", self.name, self.country) }
    pub fn label(&self) -> String {
        match self.admin.as_deref().filter(|admin| !admin.is_empty() && *admin != self.name) {
            Some(admin) => format!("{}, {admin}, {}", self.name, self.country),
            None => self.place(),
        }
    }
}

pub fn search_url(query: &str, language: &str) -> String {
    let language = match language { "ru" => "ru", "ua" | "uk" => "uk", _ => "en" };
    format!("https://geocoding-api.open-meteo.com/v1/search?name={}&count=10&language={language}&format=json", quote_plus(query.trim()))
}

pub fn parse_cities(answer: &Value) -> Vec<City> {
    answer.get("results").and_then(Value::as_array).into_iter().flatten().filter_map(|item| {
        let name = item.get("name")?.as_str()?.trim();
        let country = item.get("country")?.as_str()?.trim();
        if name.is_empty() || country.is_empty() { return None; }
        let lat = coordinate(item, "latitude", -90.0, 90.0)?;
        let lon = coordinate(item, "longitude", -180.0, 180.0)?;
        let admin = item.get("admin1").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        let zone = item.get("timezone").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        Some(City { name: name.into(), admin, country: country.into(), lat, lon, zone })
    }).collect()
}

pub fn search(net: &dyn Net, query: &str, language: &str) -> Result<Vec<City>, String> {
    if query.trim().chars().count() < 2 { return Ok(Vec::new()); }
    json_body(net.get(&search_url(query, language), Some("sky-desktop weather"), Duration::from_secs(8))?).map(|answer| parse_cities(&answer))
}

fn coordinate(data: &Value, key: &str, min: f64, max: f64) -> Option<f64> {
    data.get(key).filter(|v| v.is_number()).and_then(Value::as_f64).filter(|v| v.is_finite() && (min..=max).contains(v))
}

pub fn parse_location(data: &Value) -> Result<Located, String> {
    if !data.is_object() || data.get("success") != Some(&Value::Bool(true)) { return Err("Location lookup failed".into()); }
    let lat = coordinate(data, "latitude", -90.0, 90.0).ok_or("Invalid location coordinates")?;
    let lon = coordinate(data, "longitude", -180.0, 180.0).ok_or("Invalid location coordinates")?;
    let city = data.get("city").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).ok_or("Location name is missing")?;
    let country = data.get("country").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).ok_or("Location name is missing")?;
    Ok(Located { lat, lon, place: format!("{city}, {country}") })
}

pub fn access_points(nmcli_stdout: &str) -> Vec<(String, i64)> {
    nmcli_stdout.lines().filter_map(|line| {
        let mut fields = vec![String::new()];
        let mut chars = line.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\\' if matches!(chars.peek(), Some(':' | '\\')) => fields.last_mut()?.push(chars.next()?),
                ':' => fields.push(String::new()),
                _ => fields.last_mut()?.push(ch),
            }
        }
        if fields.len() != 3 || fields[2].ends_with("_nomap") { return None; }
        let octets: Vec<_> = fields[0].split(':').map(|part| {
            (part.len() == 2).then(|| u8::from_str_radix(part, 16).ok()).flatten()
        }).collect();
        if octets.len() != 6 || octets.iter().any(Option::is_none) || octets[0]? & 0x02 != 0 { return None; }
        let signal = fields[1].parse::<i64>().ok()?;
        Some((fields[0].to_ascii_lowercase(), signal / 2 - 100))
    }).collect()
}

pub fn geolocate_body(aps: &[(String, i64)]) -> String {
    json!({ "wifiAccessPoints": aps.iter().map(|(mac, signal)| json!({ "macAddress": mac, "signalStrength": signal })).collect::<Vec<_>>(),
        "considerIp": false }).to_string()
}

pub fn wifi_fix(answer: &Value) -> Result<(f64, f64), String> {
    let loc = answer.get("location").ok_or("Invalid Wi-Fi location")?;
    let lat = loc.get("lat").filter(|v| v.is_number()).and_then(Value::as_f64).ok_or("Invalid Wi-Fi location")?;
    let lon = loc.get("lng").filter(|v| v.is_number()).and_then(Value::as_f64).ok_or("Invalid Wi-Fi location")?;
    let accuracy = answer.get("accuracy").filter(|v| v.is_number()).and_then(Value::as_f64).unwrap_or(1e9);
    if accuracy > 20_000.0 { return Err("Wi-Fi location too rough".into()); }
    Ok((lat, lon))
}

pub fn reverse_url(lat: f64, lon: f64) -> String {
    format!("https://nominatim.openstreetmap.org/reverse?format=jsonv2&lat={}&lon={}&zoom=10&accept-language=en",
        py_float_repr(lat), py_float_repr(lon))
}

pub fn town(answer: &Value, lat: f64, lon: f64) -> Result<Located, String> {
    let address = answer.get("address");
    let city = ["city", "town", "village", "municipality", "county"].iter().find_map(|key| {
        address.and_then(|a| a.get(*key)).and_then(Value::as_str).filter(|s| !s.trim().is_empty())
    });
    parse_location(&json!({ "success": true, "latitude": lat, "longitude": lon, "city": city,
        "country": address.and_then(|a| a.get("country")) }))
}

pub trait Net: Send + Sync {
    fn wifi_list(&self) -> Result<String, String>;
    fn get(&self, url: &str, user_agent: Option<&str>, timeout: Duration) -> Result<Vec<u8>, String>;
    fn post_json(&self, url: &str, body: &str, user_agent: &str, timeout: Duration) -> Result<Vec<u8>, String>;
    fn post_bytes(&self, _url: &str, _body: &[u8], _headers: &[(&str, &str)], _timeout: Duration) -> Result<Vec<u8>, String> {
        Err("Binary POST is unavailable".into())
    }
}

pub struct SystemNet;

impl Net for SystemNet {
    fn wifi_list(&self) -> Result<String, String> {
        let output = Command::new("nmcli").args(["-w", "8", "-t", "-f", "BSSID,SIGNAL,SSID", "device", "wifi", "list", "--rescan", "no"])
            .stdin(Stdio::null()).stdout(Stdio::piped()).output().map_err(|e| e.to_string())?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn get(&self, url: &str, user_agent: Option<&str>, timeout: Duration) -> Result<Vec<u8>, String> {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(timeout)).build().into();
        let request = agent.get(url);
        let request = if let Some(value) = user_agent { request.header("User-Agent", value) } else { request };
        let mut response = request.call().map_err(|e| e.to_string())?;
        response.body_mut().read_to_vec().map_err(|e| e.to_string())
    }

    fn post_json(&self, url: &str, body: &str, user_agent: &str, timeout: Duration) -> Result<Vec<u8>, String> {
        self.post_bytes(url, body.as_bytes(), &[("User-Agent", user_agent), ("Content-Type", "application/json")], timeout)
    }

    fn post_bytes(&self, url: &str, body: &[u8], headers: &[(&str, &str)], timeout: Duration) -> Result<Vec<u8>, String> {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(timeout)).build().into();
        let mut request = agent.post(url);
        for &(key, value) in headers { request = request.header(key, value); }
        let mut response = request
            .send(body).map_err(|e| e.to_string())?;
        response.body_mut().read_to_vec().map_err(|e| e.to_string())
    }
}

fn json_body(bytes: Vec<u8>) -> Result<Value, String> { serde_json::from_slice(&bytes).map_err(|e| e.to_string()) }

pub fn locate(net: &dyn Net) -> Result<Located, Unlocated> {
    let aps = match net.wifi_list() {
        Ok(output) => access_points(&output),
        Err(reason) => return Err(Unlocated { reason: format!("Wi-Fi scan failed: {reason}"), ip_place: ip_guess(net) }),
    };
    let reverse = |lat, lon| reverse_place(net, lat, lon);
    let apple = (|| -> Result<Located, String> {
        if aps.is_empty() { return Err("No usable Wi-Fi networks around".into()); }
        let macs: Vec<_> = aps.iter().map(|(mac, _)| mac.clone()).collect();
        let answer = net.post_bytes("https://gs-loc.apple.com/clls/wloc", &wloc::request(&macs),
            &[("Content-Type", "application/x-www-form-urlencoded"), ("Accept", "*/*"),
              ("User-Agent", "locationd/1753.17 CFNetwork/889.9 Darwin/17.2.0")], Duration::from_secs(10))?;
        let spots = wloc::parse(&answer)?;
        let (lat, lon) = wloc::fix(&aps, &spots).ok_or("Wi-Fi networks around are not in the location databases")?;
        reverse(lat, lon)
    })();
    if let Ok(found) = apple { return Ok(found); }
    let beacon = (|| -> Result<Located, String> {
        if aps.len() < 2 { return Err("Too few Wi-Fi networks around".into()); }
        let answer = json_body(net.post_json("https://api.beacondb.net/v1/geolocate", &geolocate_body(&aps), "sky-desktop", Duration::from_secs(10))?)?;
        let (lat, lon) = wifi_fix(&answer)?;
        reverse(lat, lon)
    })();
    if let Ok(found) = beacon { return Ok(found); }
    let reason = if aps.is_empty() { "No usable Wi-Fi networks around" }
        else if aps.len() == 1 { "Wi-Fi network around is not in the location database" }
        else { "Wi-Fi networks around are not in the location databases" };
    Err(Unlocated { reason: reason.into(), ip_place: ip_guess(net) })
}

/// The town at the coordinates (Nominatim), keeping the coordinates.
fn reverse_place(net: &dyn Net, lat: f64, lon: f64) -> Result<Located, String> {
    let answer = json_body(net.get(&reverse_url(lat, lon), Some("sky-desktop weather"), Duration::from_secs(8))?)?;
    town(&answer, lat, lon)
}

fn ip_guess(net: &dyn Net) -> Option<String> {
    let answer = json_body(net.get("https://ipwho.is/", None, Duration::from_secs(8)).ok()?).ok()?;
    if answer.get("success") != Some(&Value::Bool(true)) { return None; }
    let city = answer.get("city")?.as_str()?.trim();
    let country = answer.get("country")?.as_str()?.trim();
    (!city.is_empty() && !country.is_empty()).then(|| format!("{city}, {country}"))
}

/// Store coordinates and place in one replacement of `weather`, then remove the obsolete place file.
pub fn store_location(paths: &Paths, located: &Located) -> std::io::Result<()> {
    if let Some(parent) = paths.location.parent() { fs::create_dir_all(parent)?; }
    let place = located.place.replace(['\r', '\n'], " ");
    crate::atomic::replace(&paths.location,
        format!("{} {}\n{place}\n", py_float_repr(located.lat), py_float_repr(located.lon)).as_bytes())?;
    match fs::remove_file(old_place_path(&paths.location)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn settle(paths: &Paths, located: Located, http: &dyn Http, now: &dyn Fn() -> f64) -> Result<String, String> {
    store_location(paths, &located).map_err(|e| e.to_string())?;
    match weather::fetch_now(paths, http, now, true) {
        Ok(Fetched::Done) => {
            let followed = zone_auto::follow(paths, &SystemRunner);
            crate::log::info("weather-menu-zone-follow", &[("result", &format!("{followed:?}"))]);
            Ok(located.place)
        }
        _ => Err("Weather refresh failed".into()),
    }
}

pub fn update_location(paths: &Paths, net: &dyn Net, http: &dyn Http, now: &dyn Fn() -> f64) -> Result<String, UpdateError> {
    let located = locate(net).map_err(UpdateError::Unlocated)?;
    settle(paths, located, http, now).map_err(UpdateError::Failure)
}

pub fn choose(paths: &Paths, city: &City, http: &dyn Http, now: &dyn Fn() -> f64) -> Result<String, String> {
    settle(paths, Located { lat: city.lat, lon: city.lon, place: city.place() }, http, now)
}

/// Farther than this from the stored place, a Wi-Fi fix means the owner moved: the place is replaced.
const MOVED_KM: f64 = 25.0;

/// Great-circle distance in kilometres.
pub fn haversine_km(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (lat1, lat2) = (a.0.to_radians(), b.0.to_radians());
    let (dlat, dlon) = ((b.0 - a.0).to_radians(), (b.1 - a.1).to_radians());
    let h = (dlat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * 6371.0 * h.sqrt().asin()
}

/// `±DDMM±DDDMM` or `±DDMMSS±DDDMMSS` (ISO 6709, as in `zone1970.tab`) to (latitude, longitude) in degrees.
pub fn parse_iso6709(text: &str) -> Option<(f64, f64)> {
    let split = text.char_indices().skip(1).find(|(_, c)| matches!(c, '+' | '-'))?.0;
    let part = |part: &str, degree_digits: usize| -> Option<f64> {
        let (sign, digits) = match part.as_bytes().first()? { b'+' => (1.0, &part[1..]), b'-' => (-1.0, &part[1..]), _ => return None };
        if !digits.bytes().all(|b| b.is_ascii_digit()) || ![degree_digits + 2, degree_digits + 4].contains(&digits.len()) { return None; }
        let number = |range: std::ops::Range<usize>| digits.get(range).and_then(|t| t.parse::<f64>().ok());
        let seconds = if digits.len() > degree_digits + 2 { number(degree_digits + 2..degree_digits + 4)? } else { 0.0 };
        Some(sign * (number(0..degree_digits)? + number(degree_digits..degree_digits + 2)? / 60.0 + seconds / 3600.0))
    };
    let (lat, lon) = (part(&text[..split], 2)?, part(&text[split..], 3)?);
    ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)).then_some((lat, lon))
}

/// The coordinates of `zone`'s principal city: column 3 of `zone1970.tab` is the zone, column 2 the position.
pub fn zone_coordinates(tab: &str, zone: &str) -> Option<(f64, f64)> {
    tab.lines().filter(|line| !line.starts_with('#')).find_map(|line| {
        let mut columns = line.split('\t');
        let (position, name) = (columns.nth(1)?, columns.next()?);
        if name == zone { parse_iso6709(position) } else { None }
    })
}

/// The last part of a zone name as a place name: `Europe/Kyiv` is "Kyiv", `America/New_York` is "New York".
fn zone_city_name(zone: &str) -> String { zone.rsplit('/').next().unwrap_or(zone).replace('_', " ") }

/// What [`auto_locate`] came to.
#[derive(Clone, Debug, PartialEq)]
pub enum AutoOutcome {
    /// A Wi-Fi fix, far from the stored place (or none stored): stored, forecast fetched, the Auto zone followed.
    Moved(String),
    /// A Wi-Fi fix near the stored place: the stored one stays.
    KeptNear(String),
    /// No Wi-Fi fix and the system zone is not the stored place's: the zone's city is stored.
    ZoneCity(String),
    /// No Wi-Fi fix and the stored place is in the system zone: nothing to do.
    ZoneSame(String),
    /// No Wi-Fi fix and no system zone to go by.
    NoZone,
    /// No Wi-Fi fix and `zone1970.tab` does not list the system zone.
    ZoneNotListed(String),
    /// Storing the place or refreshing its forecast failed.
    Failed(String),
}

impl AutoOutcome {
    fn place(&self) -> &str {
        match self {
            Self::Moved(p) | Self::KeptNear(p) | Self::ZoneCity(p) | Self::ZoneSame(p) | Self::ZoneNotListed(p) | Self::Failed(p) => p,
            Self::NoZone => "",
        }
    }
    fn label(&self) -> &'static str {
        match self {
            Self::Moved(_) => "moved", Self::KeptNear(_) => "kept-near", Self::ZoneCity(_) => "zone-city", Self::ZoneSame(_) => "zone-same",
            Self::NoZone => "no-zone", Self::ZoneNotListed(_) => "zone-not-listed", Self::Failed(_) => "failed",
        }
    }
}

/// The place follows the owner without being asked (owner 17.12): the Wi-Fi fix when there is one and it is not just the
/// stored place again; without one, the system zone's city when the stored place lies in another zone. The IP guess names a
/// failure and is never stored. `zone` is the system zone, `zoneinfo` the zone database directory.
pub fn auto_locate(paths: &Paths, net: &dyn Net, http: &dyn Http, now: &dyn Fn() -> f64,
    zone: &dyn Fn() -> Option<String>, zoneinfo: &Path) -> AutoOutcome {
    let outcome = auto_decide(paths, net, http, now, zone, zoneinfo);
    crate::log::info("weather-auto-locate", &[("outcome", outcome.label()), ("place", outcome.place())]);
    outcome
}

fn auto_decide(paths: &Paths, net: &dyn Net, http: &dyn Http, now: &dyn Fn() -> f64,
    zone: &dyn Fn() -> Option<String>, zoneinfo: &Path) -> AutoOutcome {
    let stored = paths.location.is_file().then(|| weather::read_location(&paths.location));
    if let Ok(found) = locate(net) {
        let near = stored.as_ref().is_some_and(|(lat_lon, _)| haversine_km(*lat_lon, (found.lat, found.lon)) <= MOVED_KM);
        if near { return AutoOutcome::KeptNear(stored.and_then(|(_, place)| place).unwrap_or_default()); }
        return match settle(paths, found, http, now) { Ok(place) => AutoOutcome::Moved(place), Err(reason) => AutoOutcome::Failed(reason) };
    }
    let Some(system) = zone().filter(|z| !z.is_empty()) else { return AutoOutcome::NoZone };
    let placed = weather::load_cache(&paths.cache).and_then(|cache| zone_auto::place_zone(&cache, zoneinfo).map(str::to_owned));
    if stored.is_some() && placed.as_deref().is_some_and(|placed| zone_auto::same_zone(placed, &system, zoneinfo)) {
        return AutoOutcome::ZoneSame(stored.and_then(|(_, place)| place).unwrap_or_default());
    }
    let Some((lat, lon)) = fs::read_to_string(zoneinfo.join("zone1970.tab")).ok().and_then(|tab| zone_coordinates(&tab, &system)) else {
        return AutoOutcome::ZoneNotListed(system);
    };
    let city = reverse_place(net, lat, lon).unwrap_or_else(|_| Located { lat, lon, place: zone_city_name(&system) });
    match settle(paths, city, http, now) { Ok(place) => AutoOutcome::ZoneCity(place), Err(reason) => AutoOutcome::Failed(reason) }
}

/// Cues folded into one pending run: a cue sets the flag, [`Gate::wait`] takes it. Cues that arrive while a run goes on are
/// one more run after it, not one per cue.
pub struct Gate { pending: Mutex<bool>, ready: std::sync::Condvar }

impl Gate {
    /// With a run already due (the start of the panel).
    pub fn due() -> Gate { Gate { pending: Mutex::new(true), ready: std::sync::Condvar::new() } }
    pub fn cue(&self) {
        *self.pending.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.ready.notify_one();
    }
    /// Blocks until a run is due, then takes it.
    pub fn wait(&self) {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        while !*pending { pending = self.ready.wait(pending).unwrap_or_else(PoisonError::into_inner); }
        *pending = false;
    }
    /// Takes the due run if there is one, without blocking.
    pub fn take(&self) -> bool { std::mem::take(&mut *self.pending.lock().unwrap_or_else(PoisonError::into_inner)) }
}

/// The panel's side of [`auto_locate`]: thread `weather-locate` runs it at start and then once per wake/online cue
/// ([`crate::dbus::wake`]), one run at a time.
/// The returned gate takes more cues (the weather menu's opening).
pub fn spawn_auto(paths: Paths) -> std::io::Result<Arc<Gate>> {
    let gate = Arc::new(Gate::due());
    let for_cues = Arc::clone(&gate);
    std::thread::Builder::new().name("weather-locate".into()).spawn(move || {
        let http = UreqHttp::new();
        let zone = || crate::data::time_menu::read_state(&SystemRunner).zone;
        loop {
            gate.wait();
            auto_locate(&paths, &SystemNet, &http, &weather::wall_now, &zone, Path::new("/usr/share/zoneinfo"));
        }
    })?;
    let for_wake = Arc::clone(&for_cues);
    if let Err(e) = crate::dbus::wake::spawn("weather-wake", move |_| { for_wake.cue(); true }) {
        crate::log::error("source-failed", &[("source", "weather-wake"), ("error", &e.to_string())]);
    }
    Ok(for_cues)
}

/// `sky-panel weather-locate` (the star-time wallpaper's «Find my place», once `panel-weather --locate`): the menu's "Update
/// location" without the menu - (exit code, stdout, stderr): the place on one line and 0, or the reason on one line and 1.
pub fn locate_command(paths: &Paths, net: &dyn Net, http: &dyn Http, now: &dyn Fn() -> f64) -> (i32, String, String) {
    let one_line = |text: String| format!("{}\n", text.replace(['\r', '\n'], " "));
    match update_location(paths, net, http, now) {
        Ok(place) => (0, one_line(place), String::new()),
        Err(reason) => (1, String::new(), one_line(reason.to_string())),
    }
}

/// [`locate_command`] on the real network, forecast and files, as the panel's menu builds them ([`Service::new`]); no window,
/// no bus, no notification.
pub fn locate_main() -> i32 {
    use std::io::Write;
    let (code, out, err) = locate_command(&Paths::from_env(&|key| std::env::var(key).ok()), &SystemNet, &UreqHttp::new(), &weather::wall_now);
    // a closed stdout or stderr has nowhere to be reported; the exit code still says it
    let _ = std::io::stdout().lock().write_all(out.as_bytes());
    let _ = std::io::stderr().lock().write_all(err.as_bytes());
    code
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event { Fetch(Fetched), Located(Result<String, UpdateError>), Cities(u64, Result<Vec<City>, String>) }

pub struct Service {
    paths: Paths,
    runtime: PathBuf,
    config_home: PathBuf,
    inbox: Arc<Mutex<Vec<Event>>>,
    wake: Arc<dyn Fn() + Send + Sync>,
    http: Arc<dyn Fn() -> Box<dyn Http> + Send + Sync>,
    net: Arc<dyn Net>,
}

impl Service {
    pub fn new(env: &dyn Fn(&str) -> Option<String>, wake: Arc<dyn Fn() + Send + Sync>) -> Service {
        let config_home = env("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| {
            PathBuf::from(env("HOME").unwrap_or_default()).join(".config")
        });
        let mut service = Service::with(Paths::from_env(env), PathBuf::from(env("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into())),
            wake, Arc::new(|| Box::new(UreqHttp::new())), Arc::new(SystemNet));
        service.config_home = config_home;
        service
    }

    pub fn with(paths: Paths, runtime: PathBuf, wake: Arc<dyn Fn() + Send + Sync>,
        http: Arc<dyn Fn() -> Box<dyn Http> + Send + Sync>, net: Arc<dyn Net>) -> Service {
        Service { paths, config_home: runtime.clone(), runtime, inbox: Arc::new(Mutex::new(Vec::new())), wake, http, net }
    }

    pub fn cache(&self) -> Option<Value> { weather::load_cache(&self.paths.cache) }

    pub fn place(&self, cache: Option<&Value>) -> String {
        let (lat_lon, place) = weather::read_location(&self.paths.location);
        place_name(place.as_deref(), cache, lat_lon)
    }

    pub fn icon_px(&self) -> i32 {
        let screen = fs::read_to_string(self.runtime.join("sky-genmon/panel-screen.json")).ok();
        icon_px(reference_scale(screen.as_deref()))
    }

    pub fn fetch(&self) {
        let (paths, inbox, wake, http) = (self.paths.clone(), Arc::clone(&self.inbox), Arc::clone(&self.wake), Arc::clone(&self.http));
        if let Err(e) = std::thread::Builder::new().name("weather-menu-fetch".into()).spawn(move || {
            let client = (http)();
            let fetched = weather::fetch_now(&paths, client.as_ref(), &weather::wall_now, false).unwrap_or(Fetched::Failed);
            inbox.lock().unwrap_or_else(PoisonError::into_inner).push(Event::Fetch(fetched));
            wake();
        }) { crate::log::warn("weather-menu-fetch-thread-failed", &[("error", &e.to_string())]); }
    }

    pub fn locate(&self, strings: &Strings) {
        let (paths, inbox, wake, http, net) = (self.paths.clone(), Arc::clone(&self.inbox), Arc::clone(&self.wake),
            Arc::clone(&self.http), Arc::clone(&self.net));
        let title = strings.t("weather.city").to_string();
        let failure = strings.t("weather.location_failed").to_string();
        if let Err(e) = std::thread::Builder::new().name("weather-menu-locate".into()).spawn(move || {
            let client = (http)();
            let result = update_location(&paths, net.as_ref(), client.as_ref(), &weather::wall_now);
            if let Err(UpdateError::Failure(reason)) = &result {
                let text = format!("{failure}: {reason}");
                match crate::dbus::connect_session() {
                    Ok(bus) => if let Err(e) = crate::dbus::notify_person::send(&bus, &title, &text) {
                        crate::log::warn("weather-menu-notify-failed", &[("error", &e.to_string())]);
                    },
                    Err(e) => crate::log::warn("weather-menu-bus-failed", &[("error", &e.to_string())]),
                }
            }
            inbox.lock().unwrap_or_else(PoisonError::into_inner).push(Event::Located(result));
            wake();
        }) { crate::log::warn("weather-menu-locate-thread-failed", &[("error", &e.to_string())]); }
    }

    pub fn take(&self) -> Vec<Event> { std::mem::take(&mut *self.inbox.lock().unwrap_or_else(PoisonError::into_inner)) }

    pub fn search(&self, query: String, generation: u64) {
        let (inbox, wake, net, config_home) = (Arc::clone(&self.inbox), Arc::clone(&self.wake), Arc::clone(&self.net), self.config_home.clone());
        if let Err(e) = std::thread::Builder::new().name("weather-menu-search".into()).spawn(move || {
            let result = search(net.as_ref(), &query, crate::data::strings::language(&config_home));
            inbox.lock().unwrap_or_else(PoisonError::into_inner).push(Event::Cities(generation, result));
            wake();
        }) { crate::log::warn("weather-menu-search-thread-failed", &[("error", &e.to_string())]); }
    }

    pub fn choose(&self, city: City) {
        let (paths, inbox, wake, http) = (self.paths.clone(), Arc::clone(&self.inbox), Arc::clone(&self.wake), Arc::clone(&self.http));
        if let Err(e) = std::thread::Builder::new().name("weather-menu-choose".into()).spawn(move || {
            let client = (http)();
            let result = choose(&paths, &city, client.as_ref(), &weather::wall_now).map_err(UpdateError::Failure);
            inbox.lock().unwrap_or_else(PoisonError::into_inner).push(Event::Located(result));
            wake();
        }) { crate::log::warn("weather-menu-choose-thread-failed", &[("error", &e.to_string())]); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    struct Temp(crate::scratch::ScratchDir);
    impl Temp {
        fn new() -> Self {
            Temp(crate::scratch::ScratchDir::new("weather-menu"))
        }
        fn paths(&self) -> Paths { Paths::new(self.0.join("cache/panel-weather.json"), self.0.join("config/weather")) }
    }

    fn forecast() -> Value {
        let times: Vec<_> = (0..24).map(|i| format!("2026-11-{:02}T{:02}:00", 17 + (4 + i) / 24, (4 + i) % 24)).collect();
        let mut codes = vec![3; 24];
        codes[3] = 61;
        codes[9] = 2;
        json!({ "current": { "time": "2026-11-17T04:15", "weather_code": 3, "temperature_2m": 5.5,
                "apparent_temperature": 4.0 },
            "hourly": { "time": times, "weather_code": codes,
                "temperature_2m": (0..24).map(|i| 5.5 - i as f64 * 0.2).collect::<Vec<_>>(),
                "is_day": (0..24).map(|i| if i < 4 { 0 } else { 1 }).collect::<Vec<_>>() },
            "daily": { "temperature_2m_min": [0.0], "temperature_2m_max": [10.0] } })
    }

    #[test]
    fn rows_and_invalid_rows() {
        let strings = Strings::english();
        let mut cache = forecast();
        let rows = hourly_rows(&strings, Some(&cache));
        assert_eq!(rows.len(), 24);
        assert_eq!(rows[0], Row { time: "04:00".into(), current: true, night: true, icon: "overcast.png".into(),
            condition: "Overcast".into(), temperature: "+6°".into(), sign: 1 });
        assert_eq!((&rows[3].condition, &rows[3].icon), (&"Rain".into(), &"rain.png".into()));
        assert_eq!(rows[9].condition, "Partly cloudy");
        assert_eq!(rows[9].icon, "partly-cloudy-day.png");
        assert!(!rows[9].night);
        assert_eq!(rows[20].time, "00:00");
        cache["hourly"]["weather_code"][0] = json!(4);
        assert_eq!(hourly_rows(&strings, Some(&cache))[0].condition, "No data");
        cache["hourly"]["time"].as_array_mut().expect("time array").pop();
        assert!(hourly_rows(&strings, Some(&cache)).is_empty());
        let mut cache = forecast();
        cache["hourly"]["temperature_2m"][5] = json!("5.3");
        assert!(hourly_rows(&strings, Some(&cache)).is_empty());
        cache["hourly"]["temperature_2m"][5] = json!(5.3);
        cache["hourly"]["time"][5] = json!("yesterday");
        assert!(hourly_rows(&strings, Some(&cache)).is_empty());
        assert!(hourly_rows(&strings, Some(&json!({}))).is_empty());
        assert!(hourly_rows(&strings, None).is_empty());
    }

    #[test]
    fn text_helpers() {
        for (n, expected) in [(0.4, "0°"), (0.5, "0°"), (1.5, "+2°"), (-0.5, "0°"), (-0.6, "−1°"),
            (-12.3, "−12°"), (25.0, "+25°")] { assert_eq!(format_temperature(n), expected); }
        assert_eq!(capitalize("heavy Freezing drizzle"), "Heavy freezing drizzle");
        assert_eq!(capitalize(""), "");
        assert_eq!(capitalize("ясно"), "Ясно");
        let cache = json!({ "timezone": "Europe/Kyiv", "fetched": 1_700_000_000.75 });
        assert_eq!(place_name(Some(" Zhytomyr, Ukraine\n"), Some(&cache), (0.0, 0.0)), "Zhytomyr, Ukraine");
        assert_eq!(place_name(None, Some(&cache), (0.0, 0.0)), "Europe/Kyiv");
        assert_eq!(place_name(Some("  "), Some(&json!({ "timezone": "America/New_York" })), (0.0, 0.0)), "America/New York");
        assert_eq!(place_name(None, None, (50.26, 28.67)), "50.2600, 28.6700");
        let strings = Strings::english();
        assert_eq!(updated_text(&strings, None), "Open-Meteo · updated —");
        let updated = updated_text(&strings, Some(&cache));
        let suffix = updated.rsplit_once(' ').expect("updated text").1;
        assert!(suffix.len() == 5 && suffix.as_bytes()[2] == b':' && suffix[..2].bytes().all(|b| b.is_ascii_digit())
            && suffix[3..].bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(quote_plus("Zhytomyr, Ukraine weather"), "Zhytomyr%2C+Ukraine+weather");
        assert_eq!(quote_plus("Київ"), "%D0%9A%D0%B8%D1%97%D0%B2");
        assert_eq!(more_argv("Zhytomyr, Ukraine")[2], "https://www.google.com/search?q=Zhytomyr%2C+Ukraine+weather");
        assert_eq!(old_place_path(Path::new("/tmp/weather")), Path::new("/tmp/weather-place"));
    }

    #[test]
    fn scale_helpers() {
        for (source, expected) in [(Some(r#"{"reference":1.4,"physical":1.4}"#), 1.4),
            (Some(r#"{"physical":2}"#), 2.0), (Some(r#"{"reference":0,"physical":1.25}"#), 1.25),
            (None, 1.0), (Some("x"), 1.0), (Some("[]"), 1.0)] { assert_eq!(reference_scale(source), expected); }
        assert_eq!(icon_px(1.4), 51);
        assert_eq!(icon_px(1.0), 72);
    }

    #[test]
    fn location_parsing() {
        let good = json!({ "success": true, "latitude": 50.2547, "longitude": 28.6587,
            "city": " Zhytomyr ", "country": " Ukraine " });
        assert_eq!(parse_location(&good), Ok(Located { lat: 50.2547, lon: 28.6587, place: "Zhytomyr, Ukraine".into() }));
        let mut bad = good.clone();
        bad["success"] = json!(false);
        assert_eq!(parse_location(&bad), Err("Location lookup failed".into()));
        for latitude in [json!(true), json!(91), json!("50")] {
            bad = good.clone(); bad["latitude"] = latitude;
            assert_eq!(parse_location(&bad), Err("Invalid location coordinates".into()));
        }
        for city in [json!(" "), Value::Null] {
            bad = good.clone(); bad["city"] = city;
            assert_eq!(parse_location(&bad), Err("Location name is missing".into()));
        }
        let aps = access_points("10\\:20\\:30\\:40\\:50\\:60:72:Network\\:One\n12\\:20\\:30\\:40\\:50\\:60:80:Hotspot\n10\\:20\\:30\\:40\\:50\\:62:64:Hidden_nomap\n10\\:20\\:30\\:40\\:50\\:64:70:Slash\\\\Name\n");
        assert_eq!(aps, vec![("10:20:30:40:50:60".into(), -64), ("10:20:30:40:50:64".into(), -65)]);
        assert_eq!(serde_json::from_str::<Value>(&geolocate_body(&aps)).expect("JSON body"),
            json!({ "wifiAccessPoints": [{ "macAddress": "10:20:30:40:50:60", "signalStrength": -64 },
                { "macAddress": "10:20:30:40:50:64", "signalStrength": -65 }], "considerIp": false }));
        let answer = json!({ "location": { "lat": 50.0, "lng": 28.0 }, "accuracy": 20000 });
        assert_eq!(wifi_fix(&answer), Ok((50.0, 28.0)));
        assert_eq!(wifi_fix(&json!({ "location": { "lat": 50.0, "lng": 28.0 }, "accuracy": 20001 })), Err("Wi-Fi location too rough".into()));
        assert_eq!(wifi_fix(&json!({ "location": { "lat": 50.0, "lng": 28.0 } })), Err("Wi-Fi location too rough".into()));
        assert!(wifi_fix(&json!({})).is_err());
        assert_eq!(reverse_url(50.2547, 28.6587),
            "https://nominatim.openstreetmap.org/reverse?format=jsonv2&lat=50.2547&lon=28.6587&zoom=10&accept-language=en");
        assert_eq!(town(&json!({ "address": { "town": "Zhytomyr", "country": "Ukraine" } }), 50.0, 28.0),
            Ok(Located { lat: 50.0, lon: 28.0, place: "Zhytomyr, Ukraine".into() }));
        assert_eq!(town(&json!({ "address": { "country": "Ukraine" } }), 50.0, 28.0), Err("Location name is missing".into()));
    }

    fn fake_apple_answer() -> Vec<u8> {
        fn varint(mut value: u64, out: &mut Vec<u8>) {
            while value >= 128 { out.push(value as u8 | 0x80); value >>= 7; }
            out.push(value as u8);
        }
        fn field(number: u64, data: &[u8], out: &mut Vec<u8>) {
            varint(number << 3 | 2, out); varint(data.len() as u64, out); out.extend_from_slice(data);
        }
        let mut coordinates = Vec::new();
        for (number, value) in [(1, 4_750_000_000_i64), (2, 1_000_000_000), (3, 20)] {
            varint(number << 3, &mut coordinates); varint(value as u64, &mut coordinates);
        }
        let mut point = Vec::new();
        field(1, b"10:20:30:40:50:60", &mut point);
        field(2, &coordinates, &mut point);
        let mut answer = vec![0; 10];
        field(2, &point, &mut answer);
        answer
    }

    struct FakeNet { wifi: String, apple_fails: bool, beacon_fails: bool, ip_fails: bool, reverse_fails: bool, urls: Mutex<Vec<String>> }
    impl FakeNet {
        fn new(wifi: &str) -> Self { Self { wifi: wifi.into(), apple_fails: false, beacon_fails: false, ip_fails: false, reverse_fails: false, urls: Mutex::new(Vec::new()) } }
        fn urls(&self) -> Vec<String> { self.urls.lock().expect("URLs lock").clone() }
    }
    impl Net for FakeNet {
        fn wifi_list(&self) -> Result<String, String> { Ok(self.wifi.clone()) }
        fn get(&self, url: &str, _: Option<&str>, _: Duration) -> Result<Vec<u8>, String> {
            self.urls.lock().expect("URLs lock").push(url.into());
            if url == "https://ipwho.is/" {
                if self.ip_fails { Err("IP failed".into()) }
                else { Ok(json!({ "success": true, "latitude": 48.0, "longitude": 11.0,
                    "city": "Example City", "country": "Example Country" }).to_string().into_bytes()) }
            } else if self.reverse_fails { Err("reverse failed".into()) }
            else { Ok(json!({ "address": { "city": "Sample Town", "country": "Sample Country" } }).to_string().into_bytes()) }
        }
        fn post_json(&self, url: &str, _: &str, _: &str, _: Duration) -> Result<Vec<u8>, String> {
            self.urls.lock().expect("URLs lock").push(url.into());
            if self.beacon_fails { Err("POST failed".into()) }
            else { Ok(json!({ "location": { "lat": 47.5, "lng": 10.0 }, "accuracy": 100 }).to_string().into_bytes()) }
        }
        fn post_bytes(&self, url: &str, _: &[u8], _: &[(&str, &str)], _: Duration) -> Result<Vec<u8>, String> {
            self.urls.lock().expect("URLs lock").push(url.into());
            if self.apple_fails { Err("Apple lookup failed".into()) } else { Ok(fake_apple_answer()) }
        }
    }

    const TWO_APS: &str = "10\\:20\\:30\\:40\\:50\\:60:72:Sample One\n14\\:22\\:33\\:44\\:55\\:66:80:Sample Two\n";

    #[test]
    fn location_sequence_and_files() {
        let wifi = FakeNet::new(TWO_APS);
        assert_eq!(locate(&wifi).expect("Wi-Fi fix").place, "Sample Town, Sample Country");
        assert!(!wifi.urls().contains(&"https://ipwho.is/".into()));
        assert_eq!(wifi.urls()[0], "https://gs-loc.apple.com/clls/wloc");
        let mut beacon = FakeNet::new(TWO_APS);
        beacon.apple_fails = true;
        assert_eq!(locate(&beacon).expect("beacondb fix").place, "Sample Town, Sample Country");
        assert!(beacon.urls().contains(&"https://api.beacondb.net/v1/geolocate".into()));
        let mut failed_post = FakeNet::new(TWO_APS);
        failed_post.apple_fails = true;
        failed_post.beacon_fails = true;
        assert_eq!(locate(&failed_post).expect_err("unlocated").ip_place.as_deref(), Some("Example City, Example Country"));
        assert_eq!(failed_post.urls().last().map(String::as_str), Some("https://ipwho.is/"));
        failed_post.ip_fails = true;
        assert_eq!(locate(&failed_post).expect_err("unlocated").ip_place, None);

        let temp = Temp::new();
        let paths = temp.paths();
        fs::create_dir_all(paths.location.parent().expect("config dir")).expect("config dir");
        fs::write(old_place_path(&paths.location), "Obsolete Place\n").expect("old place");
        let found = Located { lat: 50.2547, lon: 28.6587, place: "Zhytomyr, Ukraine".into() };
        store_location(&paths, &found).expect("store location");
        assert_eq!(fs::read_to_string(&paths.location).expect("location"), "50.2547 28.6587\nZhytomyr, Ukraine\n");
        assert_eq!(weather::read_location(&paths.location), ((50.2547, 28.6587), Some("Zhytomyr, Ukraine".into())));
        let files: Vec<_> = fs::read_dir(paths.location.parent().expect("config dir")).expect("config dir").flatten().collect();
        assert_eq!(files.len(), 1, "only weather remains: {files:?}");
        assert!(!old_place_path(&paths.location).exists());
    }

    #[test]
    fn location_line_two_does_not_change_coordinates() {
        let temp = Temp::new();
        let paths = temp.paths();
        fs::create_dir_all(paths.location.parent().expect("config dir")).expect("config dir");
        fs::write(&paths.location, "52.22977 21.01178\n123 Main Street\n").expect("location");
        assert_eq!(weather::read_lat_lon(&paths.location), (52.22977, 21.01178));
        assert_eq!(weather::read_location(&paths.location).1.as_deref(), Some("123 Main Street"));
        let found = Located { lat: 47.5, lon: 10.0, place: "12th\nStreet".into() };
        store_location(&paths, &found).expect("store location");
        assert_eq!(fs::read_to_string(&paths.location).expect("location"), "47.5 10.0\n12th Street\n");
    }

    #[test]
    fn old_place_migrates_once_and_existing_place_wins() {
        let temp = Temp::new();
        let paths = temp.paths();
        fs::create_dir_all(paths.location.parent().expect("config dir")).expect("config dir");
        fs::write(&paths.location, "52.22977 21.01178\n").expect("coordinates");
        fs::write(old_place_path(&paths.location), "Warsaw, Poland\n").expect("old place");
        assert!(weather::migrate_old_place(&paths.location).expect("migration"));
        assert_eq!(fs::read_to_string(&paths.location).expect("combined location"), "52.22977 21.01178\nWarsaw, Poland\n");
        assert!(!old_place_path(&paths.location).exists());
        assert!(!weather::migrate_old_place(&paths.location).expect("second migration"));
        fs::write(old_place_path(&paths.location), "Stale Place\n").expect("stale place");
        assert!(!weather::migrate_old_place(&paths.location).expect("existing place"));
        assert_eq!(weather::read_location(&paths.location).1.as_deref(), Some("Warsaw, Poland"));
        assert!(!old_place_path(&paths.location).exists(), "the obsolete file goes when `weather` has its place");
        assert!(!weather::migrate_old_place(&paths.location).expect("nothing left to remove"));
    }

    #[test]
    fn city_search_and_unlocated_never_write_ip_place() {
        assert_eq!(search_url("  New Town  ", "ua"),
            "https://geocoding-api.open-meteo.com/v1/search?name=New+Town&count=10&language=uk&format=json");
        assert_eq!(search_url(" Test ", "ru"),
            "https://geocoding-api.open-meteo.com/v1/search?name=Test&count=10&language=ru&format=json");
        let cities = parse_cities(&json!({ "results": [
            { "name": "Sample City", "admin1": "Example Region", "country": "Sample Country",
                "latitude": 47.5, "longitude": 10.0, "timezone": "Etc/UTC" },
            { "name": "Bad", "country": "Sample Country" },
            { "name": "Same", "admin1": "Same", "country": "Sample Country", "latitude": 48.0, "longitude": 11.0 }
        ] }));
        assert_eq!(cities.len(), 2);
        assert_eq!(cities[0].label(), "Sample City, Example Region, Sample Country");
        assert_eq!(cities[0].place(), "Sample City, Sample Country");
        assert_eq!(cities[0].zone.as_deref(), Some("Etc/UTC"));
        assert_eq!(cities[1].label(), "Same, Sample Country");
        assert!(parse_cities(&json!({})).is_empty());
        let net = FakeNet::new("");
        assert_eq!(search(&net, " a ", "en"), Ok(Vec::new()));
        assert!(net.urls().is_empty());

        let temp = Temp::new();
        let paths = temp.paths();
        let previous = Located { lat: 47.5, lon: 10.0, place: "Previous Place, Sample Country".into() };
        store_location(&paths, &previous).expect("previous location");
        let mut nowhere = FakeNet::new(TWO_APS);
        nowhere.apple_fails = true;
        nowhere.beacon_fails = true;
        assert!(matches!(update_location(&paths, &nowhere, &FakeHttp { fails: false }, &|| 1.0),
            Err(UpdateError::Unlocated(Unlocated { ip_place: Some(_), .. }))));
        assert_eq!(fs::read_to_string(&paths.location).expect("location"), "47.5 10.0\nPrevious Place, Sample Country\n");
    }

    /// S2-5: the panel's menu and `sky-panel weather-locate` (another process) store the location at the same moment: every
    /// write succeeds (no rename of a temporary file the other writer already renamed away, ENOENT), the file holds one whole
    /// answer and no temporary file is left.
    #[test]
    fn two_writers_of_the_location_at_once_never_fail_and_leave_no_temporary() {
        let temp = Temp::new();
        let paths = temp.paths();
        let found = [Located { lat: 50.2547, lon: 28.6587, place: "Zhytomyr, Ukraine".into() },
            Located { lat: 49.0, lon: 30.0, place: "Kyiv, Ukraine".into() }];
        std::thread::scope(|s| {
            for located in &found {
                let paths = &paths;
                s.spawn(move || for _ in 0..300 { store_location(paths, located).expect("a writer of the location failed"); });
            }
        });
        let mut files: Vec<String> = fs::read_dir(paths.location.parent().expect("config dir")).expect("config dir").flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        files.sort();
        assert_eq!(files, ["weather"], "a temporary file was left behind");
        let location = fs::read_to_string(&paths.location).expect("location");
        assert!(["50.2547 28.6587\nZhytomyr, Ukraine\n", "49.0 30.0\nKyiv, Ukraine\n"].contains(&location.as_str()), "{location:?}");
    }

    struct FakeHttp { fails: bool }
    impl Http for FakeHttp {
        fn get(&self, _: &str) -> Result<Vec<u8>, String> {
            if self.fails { Err("forecast failed".into()) } else { Ok(forecast().to_string().into_bytes()) }
        }
    }

    #[test]
    fn locate_command_prints_the_place_or_the_reason_on_one_line() {
        let temp = Temp::new();
        let wifi = FakeNet::new(TWO_APS);
        assert_eq!(locate_command(&temp.paths(), &wifi, &FakeHttp { fails: false }, &|| 1_700_000_000.0),
            (0, "Sample Town, Sample Country\n".to_string(), String::new()));
        assert_eq!(weather::read_location(&temp.paths().location).1.as_deref(), Some("Sample Town, Sample Country"));
        let other = Paths::new(temp.0.join("other/cache.json"), temp.0.join("other/weather"));
        assert_eq!(locate_command(&other, &wifi, &FakeHttp { fails: true }, &|| 1_700_000_000.0),
            (1, String::new(), "Weather refresh failed\n".to_string()));
        let nowhere = FakeNet::new("");
        assert_eq!(locate_command(&other, &nowhere, &FakeHttp { fails: false }, &|| 1_700_000_000.0),
            (1, String::new(), "Exact place not found (by IP: Example City, Example Country)\n".to_string()));
        assert_eq!(fs::read_to_string(&other.location).expect("location unchanged"), "47.5 10.0\nSample Town, Sample Country\n");
    }

    #[test]
    fn update_and_service_fetch() {
        let temp = Temp::new();
        let paths = temp.paths();
        let wifi = FakeNet::new(TWO_APS);
        assert_eq!(update_location(&paths, &wifi, &FakeHttp { fails: false }, &|| 1_700_000_000.0), Ok("Sample Town, Sample Country".into()));
        assert!(paths.cache.exists());
        let fail_paths = Paths::new(temp.0.join("other/cache.json"), temp.0.join("other/weather"));
        assert_eq!(update_location(&fail_paths, &wifi, &FakeHttp { fails: true }, &|| 1_700_000_000.0),
            Err(UpdateError::Failure("Weather refresh failed".into())));
        assert!(fail_paths.location.exists());
        assert!(!old_place_path(&fail_paths.location).exists());

        let (sender, receiver) = mpsc::channel();
        let service = Service::with(Paths::new(temp.0.join("service/cache.json"), temp.0.join("service/weather")), temp.0.path().to_path_buf(),
            Arc::new(move || { let _ = sender.send(()); }), Arc::new(|| Box::new(FakeHttp { fails: false })), Arc::new(FakeNet::new("")));
        assert_eq!(service.icon_px(), 72);
        fs::create_dir_all(temp.0.join("sky-genmon")).expect("screen directory");
        fs::write(temp.0.join("sky-genmon/panel-screen.json"), r#"{"reference":1.4}"#).expect("screen scale");
        assert_eq!(service.icon_px(), 51);
        service.fetch();
        receiver.recv_timeout(Duration::from_secs(5)).expect("worker wake");
        assert_eq!(service.take(), [Event::Fetch(Fetched::Done)]);
        assert!(service.take().is_empty());
    }

    const ZONE_TAB: &str = "# comment\nPL\t+5215+02100\tEurope/Warsaw\nUA\t+5026+03031\tEurope/Kyiv\tMost of Ukraine\n\
        US\t+404251-0740023\tAmerica/New_York\tEastern\n";

    fn auto_setup(temp: &Temp, stored: Option<(&str, &str)>, cache_zone: Option<&str>) -> (Paths, PathBuf) {
        let paths = temp.paths();
        let zoneinfo = temp.0.join("zoneinfo");
        for zone in ["Europe/Warsaw", "Europe/Kyiv"] {
            fs::create_dir_all(zoneinfo.join(zone).parent().expect("area")).expect("zone dir");
            fs::write(zoneinfo.join(zone), format!("TZif {zone}").as_bytes()).expect("zone file");
        }
        fs::write(zoneinfo.join("zone1970.tab"), ZONE_TAB).expect("zone1970.tab");
        if let Some((coordinates, place)) = stored {
            fs::create_dir_all(paths.location.parent().expect("config dir")).expect("config dir");
            fs::write(&paths.location, format!("{coordinates}\n{place}\n")).expect("stored place");
        }
        if let Some(zone) = cache_zone {
            fs::create_dir_all(paths.cache.parent().expect("cache dir")).expect("cache dir");
            fs::write(&paths.cache, json!({ "timezone": zone, "fetched": 1.0,
                "current": { "weather_code": 3, "temperature_2m": 1.0, "apparent_temperature": 0.0 },
                "daily": { "temperature_2m_min": [0.0], "temperature_2m_max": [2.0] } }).to_string()).expect("cache");
        }
        (paths, zoneinfo)
    }

    fn auto(paths: &Paths, net: &FakeNet, zone: Option<&str>, zoneinfo: &Path) -> AutoOutcome {
        let zone = zone.map(str::to_string);
        auto_locate(paths, net, &FakeHttp { fails: false }, &|| 1_700_000_000.0, &move || zone.clone(), zoneinfo)
    }

    #[test]
    fn zone1970_coordinates_and_distance() {
        let (lat, lon) = parse_iso6709("+5026+03031").expect("minutes form");
        assert!((lat - 50.4333).abs() < 1e-3 && (lon - 30.5167).abs() < 1e-3, "{lat} {lon}");
        let (lat, lon) = parse_iso6709("+404251-0740023").expect("seconds form");
        assert!((lat - 40.714_166).abs() < 1e-5 && (lon + 74.006_388).abs() < 1e-5, "{lat} {lon}");
        for bad in ["", "+5026", "5026+03031", "+50x6+03031", "+502+03031", "+5026+0303", "+9126+03031", "+5026+18131"] {
            assert_eq!(parse_iso6709(bad), None, "{bad}");
        }
        assert_eq!(zone_coordinates(ZONE_TAB, "Europe/Kyiv"), parse_iso6709("+5026+03031"));
        assert_eq!(zone_coordinates(ZONE_TAB, "America/New_York"), parse_iso6709("+404251-0740023"));
        assert_eq!(zone_coordinates(ZONE_TAB, "Europe/Moscow"), None);
        assert_eq!(zone_city_name("America/New_York"), "New York");
        assert!(haversine_km((50.0, 30.0), (50.0, 30.0)) < 1e-9);
        assert!((haversine_km((52.23, 21.01), (50.43, 30.52)) - 690.0).abs() < 15.0);
        assert!(haversine_km((47.5, 10.0), (47.51, 10.01)) < 2.0);
    }

    #[test]
    fn auto_far_wifi_fix_replaces_the_place_and_a_near_one_keeps_it() {
        let temp = Temp::new();
        let (paths, zoneinfo) = auto_setup(&temp, Some(("52.22977 21.01178", "Warsaw, Poland")), Some("Europe/Warsaw"));
        let wifi = FakeNet::new(TWO_APS);
        assert_eq!(auto(&paths, &wifi, Some("Europe/Kyiv"), &zoneinfo), AutoOutcome::Moved("Sample Town, Sample Country".into()));
        assert_eq!(fs::read_to_string(&paths.location).expect("location"), "47.5 10.0\nSample Town, Sample Country\n");
        // a city picked by hand within 25 km of the fix stays
        fs::write(&paths.location, "47.51 10.01\nHand Picked, Sample Country\n").expect("hand picked");
        assert_eq!(auto(&paths, &wifi, Some("Europe/Kyiv"), &zoneinfo), AutoOutcome::KeptNear("Hand Picked, Sample Country".into()));
        assert_eq!(fs::read_to_string(&paths.location).expect("location"), "47.51 10.01\nHand Picked, Sample Country\n");
        // nothing stored yet: the fix is stored
        let empty = Temp::new();
        let (fresh, zoneinfo) = auto_setup(&empty, None, None);
        assert_eq!(auto(&fresh, &wifi, None, &zoneinfo), AutoOutcome::Moved("Sample Town, Sample Country".into()));
        assert!(fresh.location.is_file());
    }

    #[test]
    fn auto_without_a_fix_follows_the_system_zone() {
        let temp = Temp::new();
        let (paths, zoneinfo) = auto_setup(&temp, Some(("52.22977 21.01178", "Warsaw, Poland")), Some("Europe/Warsaw"));
        let nowhere = FakeNet::new("");
        assert_eq!(auto(&paths, &nowhere, Some("Europe/Kyiv"), &zoneinfo), AutoOutcome::ZoneCity("Sample Town, Sample Country".into()));
        let (lat, lon) = weather::read_lat_lon(&paths.location);
        assert!((lat - 50.4333).abs() < 1e-3 && (lon - 30.5167).abs() < 1e-3, "{lat} {lon}");
        assert_eq!(weather::read_location(&paths.location).1.as_deref(), Some("Sample Town, Sample Country"));
        assert!(nowhere.urls().iter().any(|u| u.starts_with("https://nominatim.openstreetmap.org/reverse")));
        // the IP guess only names a failure: it was asked for, never stored
        assert!(!fs::read_to_string(&paths.location).expect("location").contains("Example"));

        // the reverse lookup fails: the zone's last part names the place
        let other = Temp::new();
        let (paths, zoneinfo) = auto_setup(&other, Some(("52.22977 21.01178", "Warsaw, Poland")), None);
        let mut no_reverse = FakeNet::new("");
        no_reverse.reverse_fails = true;
        assert_eq!(auto(&paths, &no_reverse, Some("Europe/Kyiv"), &zoneinfo), AutoOutcome::ZoneCity("Kyiv".into()));
        assert_eq!(fs::read_to_string(&paths.location).expect("location").lines().nth(1), Some("Kyiv"));

        // the system zone is not in zone1970.tab, or unknown: nothing is stored
        let third = Temp::new();
        let (paths, zoneinfo) = auto_setup(&third, Some(("52.22977 21.01178", "Warsaw, Poland")), Some("Europe/Warsaw"));
        assert_eq!(auto(&paths, &nowhere, Some("Etc/UTC"), &zoneinfo), AutoOutcome::ZoneNotListed("Etc/UTC".into()));
        assert_eq!(auto(&paths, &nowhere, None, &zoneinfo), AutoOutcome::NoZone);
        assert_eq!(fs::read_to_string(&paths.location).expect("location"), "52.22977 21.01178\nWarsaw, Poland\n");
    }

    #[test]
    fn auto_without_a_fix_in_the_same_zone_touches_nothing() {
        let temp = Temp::new();
        let (paths, zoneinfo) = auto_setup(&temp, Some(("50.2547 28.6587", "Zhytomyr, Ukraine")), Some("Europe/Kyiv"));
        let nowhere = FakeNet::new("");
        assert_eq!(auto(&paths, &nowhere, Some("Europe/Kyiv"), &zoneinfo), AutoOutcome::ZoneSame("Zhytomyr, Ukraine".into()));
        assert_eq!(fs::read_to_string(&paths.location).expect("location"), "50.2547 28.6587\nZhytomyr, Ukraine\n");
        assert!(!nowhere.urls().iter().any(|u| u.contains("nominatim")), "no lookup when nothing changes");
    }

    #[test]
    fn cues_during_a_run_fold_into_one_more_run() {
        let gate = Gate::due();
        assert!(gate.take(), "the start is one run");
        assert!(!gate.take());
        for _ in 0..5 { gate.cue(); }
        gate.wait();
        assert!(!gate.take(), "five cues are one run");
        gate.cue();
        std::thread::scope(|s| {
            let waiting = s.spawn(|| gate.wait());
            waiting.join().expect("a due run does not block");
        });
        let gate = Arc::new(Gate::due());
        gate.wait();
        let cued = Arc::clone(&gate);
        let waiter = std::thread::spawn(move || cued.wait());
        std::thread::sleep(Duration::from_millis(50));
        assert!(!waiter.is_finished(), "wait blocks while nothing is due");
        gate.cue();
        waiter.join().expect("a cue wakes the waiter");
    }

    #[test]
    #[ignore]
    fn live_locate_prints() { println!("{:?}", locate(&SystemNet)); }

    /// By hand against a local listener (`SKY_TEST_URL=http://127.0.0.1:PORT/`): what `SystemNet` puts on the wire.
    #[test]
    #[ignore]
    fn system_net_against_a_local_listener() {
        let url = std::env::var("SKY_TEST_URL").expect("SKY_TEST_URL");
        let text = |r: Result<Vec<u8>, String>| r.map(|b| String::from_utf8_lossy(&b).into_owned());
        println!("GET  {:?}", text(SystemNet.get(&url, Some("sky-desktop weather"), Duration::from_secs(3))));
        println!("GET  {:?}", text(SystemNet.get(&url, None, Duration::from_secs(3))));
        println!("POST {:?}", text(SystemNet.post_json(&url, &geolocate_body(&[("aa:bb".into(), -64)]), "sky-desktop", Duration::from_secs(3))));
        println!("GET 404 {:?}", text(SystemNet.get(&format!("{url}missing"), None, Duration::from_secs(3))));
    }
}
