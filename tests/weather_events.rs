//! Step 2.2f, the weather data worker with a fake network and a real directory (no Open-Meteo, ever): the events that replace the 60 s
//! `sky-weather.timer`.
//!
//! * no cache -> one fetch -> a snapshot, the cache in the original's format, no second request while it is fresh;
//! * a failed fetch -> `.retry` with 15 minutes, the offline note, no second request (backoff);
//! * the menu's Python `--fetch` writing the cache (inotify, no request of ours); another fetcher holding the lock (no request, wake
//!   when it lets go, and when it wrote nothing we fetch ourselves);
//! * the 3 h dim arrives as an event at its moment; a clock jump + `nudge` re-evaluates; the cache removed -> "no data" -> refetch;
//! * the real client (`ureq`) against a local HTTP server: body, status >= 400, refused connection.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::inotify;
use rustix::time::Timespec;
use sky_panel::data::weather::{self, Http, Paths, Snapshot, Source, UreqHttp};
use sky_panel::data::zone_auto::Followed;

fn sandbox(name: &str) -> (sky_testbus::ScratchDir, Paths) {
    let dir = sky_testbus::ScratchDir::new(&format!("weather-ev-{name}"));
    let paths = Paths::new(dir.join("panel-weather.json"), dir.join("location"));
    (dir, paths)
}

fn body(temp: f64) -> String {
    let times = format!("[{}]", vec!["\"t\""; 24].join(","));
    let zeros = format!("[{}]", vec!["0"; 24].join(","));
    format!(
        r#"{{"current":{{"weather_code":0,"temperature_2m":{temp},"apparent_temperature":1.5,"wind_speed_10m":5.2,"relative_humidity_2m":63,"is_day":1}},"daily":{{"temperature_2m_min":[3.0,1.0],"temperature_2m_max":[14.0,2.0]}},"hourly":{{"time":{times},"weather_code":{zeros},"temperature_2m":{zeros},"is_day":{zeros}}}}}"#
    )
}

fn cache_text(temp: f64, fetched: f64) -> String {
    let v: serde_json::Value = serde_json::from_str(&body(temp)).expect("json");
    let mut v = v;
    v["fetched"] = serde_json::Value::from(fetched);
    v.to_string()
}

/// Write like Python's `os.replace(tmp, path)`.
fn put(path: &std::path::Path, text: &str) {
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    std::fs::write(&tmp, text).expect("write");
    std::fs::rename(&tmp, path).expect("rename");
}

#[derive(Clone)]
struct Fake {
    calls: Arc<AtomicUsize>,
    /// `None`: every request fails
    answer: Arc<Mutex<Option<String>>>,
}

impl Fake {
    fn new(answer: Option<String>) -> Fake {
        Fake { calls: Arc::new(AtomicUsize::new(0)), answer: Arc::new(Mutex::new(answer)) }
    }
}

impl Http for Fake {
    fn get(&self, _url: &str) -> Result<Vec<u8>, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.answer.lock().expect("lock").clone().map(String::into_bytes).ok_or_else(|| "offline".to_string())
    }
}

fn start(paths: &Paths, fake: &Fake, now: Arc<dyn Fn() -> f64 + Send + Sync>) -> (weather::Handle, Receiver<Snapshot>) {
    start_placed(paths, fake, now, Box::new(|_| Followed::Off))
}

fn start_placed(paths: &Paths, fake: &Fake, now: Arc<dyn Fn() -> f64 + Send + Sync>, placed: Box<dyn Fn(&Paths) -> Followed + Send>) -> (weather::Handle, Receiver<Snapshot>) {
    let (tx, rx) = channel();
    let h = weather::spawn(Source { paths: paths.clone(), http: Box::new(fake.clone()), now, placed }, Box::new(move |s| tx.send(s).expect("send"))).expect("spawn");
    (h, rx)
}

fn real_now() -> Arc<dyn Fn() -> f64 + Send + Sync> {
    Arc::new(weather::wall_now)
}

/// Seconds after which an event that has to come is called lost. Only a guard against a test that hangs: it says nothing about how soon
/// the event comes, and a loaded machine may use any part of it.
const HANG_GUARD: f64 = 10.0;

/// Snapshots until one satisfies `pred` (or the time is up).
fn wait_for(rx: &Receiver<Snapshot>, secs: f64, pred: impl Fn(&Snapshot) -> bool) -> Option<Snapshot> {
    let end = Instant::now() + Duration::from_secs_f64(secs);
    loop {
        let left = end.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(s) if pred(&s) => return Some(s),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
}

/// Returns when the worker has looked at everything the test did before the call and has done all it wanted to do about it: what it told is
/// in the channel, what it requested is counted. A question is answered inside the turn that takes it, before that turn decides on a
/// request. The turn of the first answer may have read the clock and the files before the test's last change; the second answer is given in
/// a turn that began after it, and the third one says that this turn is over, with its request. A turn that ends the wait after a failure
/// (`Handle::back_online`) leaves the request to the next one: there the test calls this twice.
///
/// The questions wake the worker and call `Source::placed`: this is no proof of a wake, and not for a test that counts the calls.
fn looked(paths: &Paths) {
    for nth in ["first", "second", "third"] {
        let answer = weather::follow_zone(paths).expect("a running worker").recv_timeout(Duration::from_secs_f64(HANG_GUARD));
        assert!(answer.is_ok(), "the {nth} look of the worker did not come: {answer:?}");
    }
}

#[test]
fn no_cache_one_fetch_then_fresh_and_quiet() {
    let (_dir, paths) = sandbox("first");
    let fake = Fake::new(Some(body(12.4)));
    let (h, rx) = start(&paths, &fake, real_now());
    let first = rx.recv_timeout(Duration::from_secs_f64(HANG_GUARD)).expect("first snapshot");
    // (the first snapshot may already be the fetched one when the fetch is fast)
    let got = if first.reading.is_some() { first } else { wait_for(&rx, HANG_GUARD, |s| s.reading.is_some()).expect("snapshot after the fetch") };
    let r = got.reading.expect("reading");
    assert_eq!((r.code, r.temp, r.feels, r.tmin, r.tmax), (0, 12, 2, 3, 14)); // round(1.5) = 2 (half to even)
    assert!(!got.offline && !got.stale);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    let text = std::fs::read_to_string(&paths.cache).expect("cache");
    assert!(text.contains(r#""fetched": "#) && text.contains(r#"{"current": {"#), "{text}"); // parity: D2-133
    assert!(paths.lock.exists() && !paths.retry.exists());
    looked(&paths);
    assert!(rx.try_recv().is_err(), "fresh: nothing more to say");
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1, "fresh for 15 minutes: no second request"); // parity: D2-157
    h.stop();
}

#[test]
fn a_failed_fetch_backs_off_and_shows_the_offline_note() {
    let (_dir, paths) = sandbox("fail");
    let fake = Fake::new(None);
    let (h, rx) = start(&paths, &fake, real_now());
    let s = wait_for(&rx, HANG_GUARD, |s| s.offline).expect("offline snapshot");
    assert!(s.reading.is_none());
    let retry: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&paths.retry).expect("retry")).expect("json");
    assert_eq!(retry["delay"], 15); // parity: D2-151
    let next = retry["next"].as_f64().expect("next");
    assert!((next - weather::wall_now() - 900.0).abs() < 5.0, "next = now + 15 min: {next}");
    looked(&paths);
    assert!(rx.try_recv().is_err());
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1, "backoff: no second request");
    h.stop();
}

/// The internet comes back in the middle of the fifteen minutes: asked at once; while the reading is fresh its coming back asks nothing.
#[test]
fn the_internet_coming_back_ends_the_wait() {
    let (_d, paths) = sandbox("online");
    let fake = Fake::new(None);
    let clock = Arc::new(Mutex::new(1_000_000.0));
    let c = Arc::clone(&clock);
    let (h, rx) = start(&paths, &fake, Arc::new(move || *c.lock().unwrap()));
    assert!(wait_for(&rx, HANG_GUARD, |s| s.offline).is_some());
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    *fake.answer.lock().unwrap() = Some(body(7.0));
    *clock.lock().unwrap() += 60.0;
    h.nudge();
    looked(&paths);
    assert!(rx.try_recv().is_err(), "another reason to look at the files does not end the wait");
    h.back_online(None);
    assert!(wait_for(&rx, HANG_GUARD, |s| !s.offline && s.reading.is_some()).is_some());
    assert_eq!(fake.calls.load(Ordering::SeqCst), 2);
    *clock.lock().unwrap() += 60.0;
    h.back_online(None);
    looked(&paths);
    looked(&paths);
    assert!(rx.try_recv().is_err());
    assert_eq!(fake.calls.load(Ordering::SeqCst), 2, "the reading is a minute old");
}

/// The internet is back, but the first request after it fails (the name server is not up yet): asked again after one minute, then two,
/// not after the hour the waits had grown to while there was no internet.
#[test]
fn a_failure_after_the_internet_came_back_waits_a_minute() {
    let (_d, paths) = sandbox("online-fails");
    let start_at = 1_000_000.0;
    put(&paths.retry, &format!(r#"{{"delay": 60, "next": {}}}"#, start_at + 3500.0));
    let fake = Fake::new(None);
    let clock = Arc::new(Mutex::new(start_at));
    let c = Arc::clone(&clock);
    let (h, rx) = start(&paths, &fake, Arc::new(move || *c.lock().unwrap()));
    assert!(rx.recv_timeout(Duration::from_secs_f64(HANG_GUARD)).expect("first").offline);
    looked(&paths);
    assert!(rx.try_recv().is_err());
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0, "the wait of the time without the internet");
    let retry = || serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&paths.retry).expect("retry")).expect("json");
    let asked = |n: usize| {
        looked(&paths);
        assert_eq!(fake.calls.load(Ordering::SeqCst), n, "request {n}: {}", retry());
        assert!(retry()["online"].is_null(), "request {n} failed: {}", retry());
    };
    h.back_online(None);
    looked(&paths);
    asked(1);
    for (n, minutes) in [(2, 1), (3, 2), (4, 4)] {
        assert_eq!((retry()["delay"].as_i64(), retry()["next"].as_f64()), (Some(minutes), Some(*clock.lock().unwrap() + minutes as f64 * 60.0)));
        *clock.lock().unwrap() += minutes as f64 * 60.0 - 1.0;
        h.nudge();
        looked(&paths);
        assert_eq!(fake.calls.load(Ordering::SeqCst), n - 1, "not before its time");
        *clock.lock().unwrap() += 1.0;
        h.nudge();
        asked(n);
    }
    *fake.answer.lock().unwrap() = Some(body(7.0));
    *clock.lock().unwrap() += 480.0;
    h.nudge();
    assert!(wait_for(&rx, HANG_GUARD, |s| !s.offline && s.reading.is_some()).is_some());
    assert!(!paths.retry.exists());
    h.stop();
}

/// The weather's server fails while the internet is there: a ping lost and answered again does not begin the count anew.
#[test]
fn a_lost_ping_does_not_end_the_wait_of_an_earlier_failure() {
    let (_d, paths) = sandbox("online-blink");
    let now = 1_000_000.0;
    // failed ten minutes ago, asked again in fifty
    let record = format!(r#"{{"delay": 60, "next": {}}}"#, now + 3000.0);
    put(&paths.retry, &record);
    let fake = Fake::new(None);
    let (h, rx) = start(&paths, &fake, Arc::new(move || now));
    assert!(rx.recv_timeout(Duration::from_secs_f64(HANG_GUARD)).expect("first").offline);
    h.back_online(Some(now - 2.0));
    looked(&paths);
    looked(&paths);
    assert!(rx.try_recv().is_err(), "the note does not blink");
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    assert_eq!(std::fs::read_to_string(&paths.retry).expect("retry"), record);
    // the same failure inside the gap is the gap's
    h.back_online(Some(now - 700.0));
    assert!(wait_for(&rx, HANG_GUARD, |s| !s.offline).is_some());
    h.stop();
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
}

/// The menu's request failed while the reading was still fresh: the return ends that wait too, and nothing is asked before the reading
/// is old.
#[test]
fn the_return_ends_the_wait_of_a_failure_beside_a_fresh_reading() {
    let (_d, paths) = sandbox("online-fresh");
    let now = weather::wall_now();
    put(&paths.cache, &cache_text(3.0, now - 60.0));
    put(&paths.retry, &format!(r#"{{"delay": 60, "next": {}}}"#, now + 3590.0));
    let fake = Fake::new(None);
    let (h, rx) = start(&paths, &fake, real_now());
    assert!(rx.recv_timeout(Duration::from_secs_f64(HANG_GUARD)).expect("first").offline);
    h.back_online(Some(now - 30.0));
    assert!(wait_for(&rx, HANG_GUARD, |s| !s.offline && s.reading.is_some()).is_some());
    looked(&paths);
    looked(&paths);
    assert!(rx.try_recv().is_err());
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    h.stop();
}

/// The internet comes back while the menu's request, begun without it, is still under way: its failure waits no quarter of an hour.
#[test]
fn a_request_of_the_menu_that_fails_after_the_return_is_the_gaps() {
    let (_d, paths) = sandbox("online-menu");
    let now = weather::wall_now();
    put(&paths.cache, &cache_text(3.0, now - 60.0));
    let fake = Fake::new(None);
    let (h, rx) = start(&paths, &fake, real_now());
    assert!(!rx.recv_timeout(Duration::from_secs_f64(HANG_GUARD)).expect("first").offline);
    let lock = std::fs::File::create(&paths.lock).expect("lock");
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive).expect("flock");
    h.back_online(Some(now - 30.0));
    looked(&paths);
    looked(&paths);
    assert!(rx.try_recv().is_err());
    put(&paths.retry, &format!(r#"{{"delay": 15, "next": {}}}"#, weather::wall_now() + 900.0));
    drop(lock);
    // the menu's failure wakes the worker by itself: `looked`, which wakes it too, comes after that
    assert!(wait_for(&rx, HANG_GUARD, |s| s.offline).is_some(), "the failure was not noticed");
    looked(&paths);
    looked(&paths);
    assert!(std::fs::read_to_string(&paths.retry).expect("retry").contains("online"), "the wait stayed");
    h.stop();
}

/// A request that began without the internet and fails after its return does not bring the old wait back.
#[test]
fn a_request_that_fails_after_the_return_does_not_inherit_the_old_wait() {
    struct Returns(PathBuf);
    impl Http for Returns {
        fn get(&self, _url: &str) -> Result<Vec<u8>, String> {
            put(&self.0, r#"{"delay": 0, "next": 1000.0, "online": 1000.0}"#);
            Err("offline".into())
        }
    }
    let (_d, paths) = sandbox("online-midway");
    put(&paths.retry, r#"{"delay": 60, "next": 900.0}"#);
    assert_eq!(weather::fetch_now(&paths, &Returns(paths.retry.clone()), &|| 1000.0, false).expect("fetch"), weather::Fetched::Failed);
    let retry: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&paths.retry).expect("retry")).expect("json");
    assert_eq!((retry["delay"].as_i64(), retry["next"].as_f64()), (Some(1), Some(1060.0)));
}

/// The temperature of the forecast in the cache, for a `placed` that says which forecast it was called with.
fn cached_temp(paths: &Paths) -> Option<f64> {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&paths.cache).expect("cache")).expect("json");
    v["current"]["temperature_2m"].as_f64()
}

/// "Auto" follows the place at the moment its first forecast is there, whoever fetched it: the worker, the menu's search, or the menu
/// opened again after the search's own request failed.
///
/// Each call is an event that names its forecast. A call made where none is due is found by the next one that is, or, when the worker has
/// ended, by what is left.
#[test]
fn a_forecast_that_appears_for_another_place_is_told_once() {
    let forecast = |lat: f64, lon: f64, temp: f64| {
        let mut v: serde_json::Value = serde_json::from_str(&cache_text(temp, weather::wall_now())).expect("json");
        v["fetched_for"] = serde_json::json!([lat, lon]);
        v.to_string()
    };
    let (_d, paths) = sandbox("placed");
    put(&paths.location, "50.5 28.5\nFirst\n");
    put(&paths.cache, &forecast(50.5, 28.5, 1.0));
    let fake = Fake::new(None);
    let (told, followed) = channel();
    let (h, rx) = start_placed(&paths, &fake, real_now(), Box::new(move |paths| {
        told.send(cached_temp(paths)).expect("told");
        Followed::Off
    }));
    let temp = |want: i64| wait_for(&rx, HANG_GUARD, |s| s.reading.as_ref().is_some_and(|r| r.temp == want)).unwrap_or_else(|| panic!("no reading of {want}"));
    let called = |want: f64, what: &str| assert_eq!(followed.recv_timeout(Duration::from_secs_f64(HANG_GUARD)), Ok(Some(want)), "{what}");
    temp(1);
    called(1.0, "the forecast found at the start");
    // a newer forecast of the same place: no call
    put(&paths.cache, &forecast(50.5, 28.5, 2.0));
    temp(2);
    // another place is chosen and its request fails: no call, there is no forecast of it yet; the menu, opened again, gets the forecast
    put(&paths.location, "52.25 21.0\nSecond\n");
    h.nudge();
    assert!(wait_for(&rx, HANG_GUARD, |s| s.reading.is_none() && s.offline).is_some());
    put(&paths.cache, &forecast(52.25, 21.0, 3.0));
    temp(3);
    called(3.0, "the menu's forecast of the new place");
    // the menu's search: the place and its forecast between two looks of the worker
    put(&paths.location, "40.5 -3.5\nThird\n");
    put(&paths.cache, &forecast(40.5, -3.5, 4.0));
    temp(4);
    called(4.0, "the search's forecast");
    h.stop();
    assert!(followed.try_recv().is_err(), "called without a new place's forecast");
}

/// A forecast of the place `50.5 28.5`, `age` seconds old.
fn forecast_here(temp: f64, age: f64) -> String {
    let mut v: serde_json::Value = serde_json::from_str(&cache_text(temp, weather::wall_now() - age)).expect("json");
    v["fetched_for"] = serde_json::json!([50.5, 28.5]);
    v.to_string()
}

#[test]
fn a_zone_that_could_not_be_set_is_tried_again_with_the_next_forecast_of_the_place() {
    let (_d, paths) = sandbox("placed-failed");
    put(&paths.location, "50.5 28.5\nFirst\n");
    put(&paths.cache, &forecast_here(1.0, 30.0));
    let fake = Fake::new(None);
    let (told, followed) = channel();
    let calls = AtomicUsize::new(0);
    let (h, rx) = start_placed(&paths, &fake, real_now(), Box::new(move |paths| {
        told.send(cached_temp(paths)).expect("told");
        if calls.fetch_add(1, Ordering::SeqCst) == 0 { Followed::Failed("sudo".into()) } else { Followed::Set("Europe/Warsaw".into()) }
    }));
    let temp = |want: i64| wait_for(&rx, HANG_GUARD, |s| s.reading.as_ref().is_some_and(|r| r.temp == want)).unwrap_or_else(|| panic!("no reading of {want}"));
    let called = |want: f64, what: &str| assert_eq!(followed.recv_timeout(Duration::from_secs_f64(HANG_GUARD)), Ok(Some(want)), "{what}");
    temp(1);
    called(1.0, "the forecast found at the start");
    // woken without a new forecast: no call. The second snapshot says that the turn of the first is over: a call made in it was made with
    // the forecast of the start
    h.nudge();
    put(&paths.retry, &format!(r#"{{"next":{},"delay":15}}"#, weather::wall_now() + 900.0));
    assert!(wait_for(&rx, HANG_GUARD, |s| s.offline).is_some(), "woken by the record of a failure");
    std::fs::remove_file(&paths.retry).expect("rm");
    assert!(wait_for(&rx, HANG_GUARD, |s| !s.offline).is_some(), "woken by the end of the record");
    put(&paths.cache, &forecast_here(2.0, 20.0));
    temp(2);
    called(2.0, "the next forecast of the same place");
    // the place is taken: no call
    put(&paths.cache, &forecast_here(3.0, 10.0));
    temp(3);
    h.stop();
    assert!(followed.try_recv().is_err(), "called for a place that is taken");
}

#[test]
fn a_forecast_that_names_no_zone_is_followed_again_with_the_next_one() {
    let (_d, paths) = sandbox("placed-nozone");
    put(&paths.location, "50.5 28.5\nFirst\n");
    put(&paths.cache, &forecast_here(1.0, 30.0));
    let fake = Fake::new(None);
    let (told, followed) = channel();
    let (h, _rx) = start_placed(&paths, &fake, real_now(), Box::new(move |_| {
        told.send(()).expect("told");
        Followed::NoZone
    }));
    followed.recv_timeout(Duration::from_secs_f64(HANG_GUARD)).expect("the forecast found at the start");
    put(&paths.cache, &forecast_here(2.0, 20.0));
    followed.recv_timeout(Duration::from_secs_f64(HANG_GUARD)).expect("the next forecast of the same place");
    h.stop();
}

#[test]
fn asking_to_follow_reaches_the_place_already_taken_and_a_failure_is_tried_again() {
    let (_d, paths) = sandbox("asked");
    put(&paths.location, "50.5 28.5\nFirst\n");
    put(&paths.cache, &forecast_here(1.0, 30.0));
    let fake = Fake::new(None);
    let (told, followed) = channel();
    let calls = AtomicUsize::new(0);
    // "Auto" is off at the start and on when asked, and then the zone cannot be set
    let (h, _rx) = start_placed(&paths, &fake, real_now(), Box::new(move |_| {
        let outcome = if calls.fetch_add(1, Ordering::SeqCst) == 0 { Followed::Off } else { Followed::Failed("sudo".into()) };
        told.send(()).expect("told");
        outcome
    }));
    followed.recv_timeout(Duration::from_secs_f64(HANG_GUARD)).expect("the forecast found at the start");
    let answer = weather::follow_zone(&paths).expect("a running worker");
    assert_eq!(answer.recv_timeout(Duration::from_secs_f64(HANG_GUARD)), Ok(Followed::Failed("sudo".into())));
    followed.try_recv().expect("followed for the asker");
    assert!(followed.try_recv().is_err(), "once for one request");
    put(&paths.cache, &forecast_here(2.0, 20.0));
    followed.recv_timeout(Duration::from_secs_f64(HANG_GUARD)).expect("the next forecast of the same place");
    h.stop();
}

#[test]
fn asking_without_a_forecast_is_answered() {
    let (_d, paths) = sandbox("asked-empty");
    let fake = Fake::new(None);
    let (h, _rx) = start_placed(&paths, &fake, real_now(), Box::new(|_| Followed::NoZone));
    let answer = weather::follow_zone(&paths).expect("a running worker");
    assert_eq!(answer.recv_timeout(Duration::from_secs_f64(HANG_GUARD)), Ok(Followed::NoZone));
    h.stop();
}

#[test]
fn asking_where_no_worker_runs_never_waits() {
    let (_d, paths) = sandbox("asked-nobody");
    assert!(weather::follow_zone(&paths).is_none());
    let fake = Fake::new(None);
    let (h, _rx) = start(&paths, &fake, real_now());
    h.stop();
    assert!(weather::follow_zone(&paths).is_none());
}

#[test]
fn the_menus_python_fetch_is_seen_without_a_request_of_ours() {
    let (_dir, paths) = sandbox("external");
    put(&paths.cache, &cache_text(12.4, weather::wall_now() - 5.0));
    let fake = Fake::new(Some(body(99.0)));
    let (h, rx) = start(&paths, &fake, real_now());
    let first = rx.recv_timeout(Duration::from_secs_f64(HANG_GUARD)).expect("first");
    assert_eq!(first.reading.expect("reading").temp, 12);
    // what `weathermenu` -> `panel-weather --fetch` does: flock the lock, write cache.tmp, os.replace, close the lock
    put(&paths.cache, &cache_text(20.0, weather::wall_now()));
    let s = wait_for(&rx, HANG_GUARD, |s| s.reading.as_ref().is_some_and(|r| r.temp == 20)).expect("new reading by inotify"); // parity: D2-175
    assert!(!s.stale);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    h.stop();
}

#[test]
fn another_fetcher_holding_the_lock_is_waited_for() {
    // it writes the cache
    let (_dir, paths) = sandbox("lock-writes");
    let holder = std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(&paths.lock).expect("lock");
    rustix::fs::flock(&holder, rustix::fs::FlockOperation::LockExclusive).expect("flock");
    let fake = Fake::new(Some(body(7.0)));
    let (h, rx) = start(&paths, &fake, real_now());
    assert_eq!(rx.recv_timeout(Duration::from_secs_f64(HANG_GUARD)).expect("first"), Snapshot::EMPTY);
    looked(&paths);
    assert!(rx.try_recv().is_err());
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0, "a fetch is running elsewhere: no request"); // parity: D2-154
    put(&paths.cache, &cache_text(21.0, weather::wall_now()));
    drop(holder);
    assert!(wait_for(&rx, HANG_GUARD, |s| s.reading.as_ref().is_some_and(|r| r.temp == 21)).is_some());
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    h.stop();

    // it dies without a result: the lock let go wakes us and we fetch. It dies after the worker looked at the lock (the look opens the file
    // for reading and closes it), and nothing but the end of the lock wakes the worker after that
    let (_dir, paths) = sandbox("lock-dies");
    let holder = std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(&paths.lock).expect("lock");
    rustix::fs::flock(&holder, rustix::fs::FlockOperation::LockExclusive).expect("flock");
    let looks = Watched::new(&paths.lock, inotify::WatchFlags::CLOSE_NOWRITE);
    let fake = Fake::new(Some(body(8.0)));
    let (h, rx) = start(&paths, &fake, real_now());
    assert_eq!(rx.recv_timeout(Duration::from_secs_f64(HANG_GUARD)).expect("first"), Snapshot::EMPTY);
    assert!(looks.wait(), "the worker looked at the lock");
    assert!(rx.try_recv().is_err());
    drop(holder);
    let got = wait_for(&rx, HANG_GUARD, |s| s.reading.as_ref().is_some_and(|r| r.temp == 8));
    // 0 requests: the wake was lost; 1: it came, only late
    assert!(got.is_some(), "no reading after the holder ended, requests: {}", fake.calls.load(Ordering::SeqCst));
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    h.stop();
}

/// The lock is let go and its file stays open: no event of the file tells of it, only the lock itself does. It is let go after the worker
/// looked at it (the first snapshot comes before that look): the look opens the file for reading and closes it, and the test waits for
/// that close.
#[test]
fn a_lock_let_go_without_a_close_is_noticed() {
    let (_dir, paths) = sandbox("lock-unlocked");
    let holder = std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(&paths.lock).expect("lock");
    rustix::fs::flock(&holder, rustix::fs::FlockOperation::LockExclusive).expect("flock");
    let looks = inotify::init(inotify::CreateFlags::CLOEXEC).expect("inotify");
    inotify::add_watch(&looks, &paths.lock, inotify::WatchFlags::CLOSE_NOWRITE).expect("watch");
    let fake = Fake::new(Some(body(8.0)));
    let (h, rx) = start(&paths, &fake, real_now());
    assert_eq!(rx.recv_timeout(Duration::from_secs_f64(HANG_GUARD)).expect("first"), Snapshot::EMPTY);
    let guard = Timespec { tv_sec: HANG_GUARD as i64, tv_nsec: 0 };
    assert_eq!(poll(&mut [PollFd::new(&looks, PollFlags::IN)], Some(&guard)), Ok(1), "the worker looked at the lock");
    rustix::fs::flock(&holder, rustix::fs::FlockOperation::Unlock).expect("unlock");
    let got = wait_for(&rx, HANG_GUARD, |s| s.reading.as_ref().is_some_and(|r| r.temp == 8));
    assert!(got.is_some(), "no reading after the lock was let go, requests: {}", fake.calls.load(Ordering::SeqCst));
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    h.stop();
    drop(holder);
}

/// What was done to one file, for the test and for the clock it gives the worker.
struct Watched(std::os::fd::OwnedFd);

impl Watched {
    fn new(path: &std::path::Path, what: inotify::WatchFlags) -> Watched {
        let fd = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK).expect("inotify");
        inotify::add_watch(&fd, path, what).expect("watch");
        Watched(fd)
    }

    /// How many events of `kind` came since the last question. The kernel joins equal events that follow one another: to count, watch
    /// something that comes between them too.
    fn count(&self, kind: inotify::ReadFlags) -> usize {
        let mut buf = [std::mem::MaybeUninit::<u8>::uninit(); 4096];
        let mut events = inotify::Reader::new(&self.0, &mut buf);
        std::iter::from_fn(|| events.next().ok().map(|e| e.events())).filter(|e| e.contains(kind)).count()
    }

    /// Waits until something was done to the file; false: nothing was, up to the guard.
    fn wait(&self) -> bool {
        let guard = Timespec { tv_sec: HANG_GUARD as i64, tv_nsec: 0 };
        poll(&mut [PollFd::new(&self.0, PollFlags::IN)], Some(&guard)) == Ok(1)
    }
}

/// The lock as another fetcher holds it.
fn hold_lock(paths: &Paths) -> std::fs::File {
    let holder = std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(&paths.lock).expect("lock");
    rustix::fs::flock(&holder, rustix::fs::FlockOperation::LockExclusive).expect("flock");
    holder
}

/// Some tests build their state by a bound that root does not have: a file's mode, `RLIMIT_NPROC`. As root (in a container) they would fail
/// for where they run, not for the program: there this says so and answers false.
fn ordinary_user(test: &str) -> bool {
    let root = rustix::process::geteuid().is_root();
    if root {
        eprintln!("{test}: not run, it needs an ordinary user: root is bound neither by a file's mode nor by RLIMIT_NPROC");
    }
    !root
}

/// `0o200`: the worker's look at the lock, which opens the file for reading, finds nobody, and its request, which opens it for writing, is
/// refused. To the worker this is a fetcher that took the lock between the two, and no test has to be quick for it.
fn lock_mode(lock: &std::path::Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(lock, std::fs::Permissions::from_mode(mode)).expect("mode");
}

/// Another fetcher took the lock between the worker's look and its request, and died without a result. The refused request asked nobody
/// for anything: the next one is not held back by it. The clock stands still, so a request that waits for a minute to pass never comes.
#[test]
fn a_request_refused_for_the_lock_is_made_when_the_lock_is_let_go() {
    if !ordinary_user("a_request_refused_for_the_lock_is_made_when_the_lock_is_let_go") {
        return;
    }
    let (_dir, paths) = sandbox("lock-refused");
    let holder = hold_lock(&paths);
    let requests = Watched::new(&paths.lock, inotify::WatchFlags::CLOSE_WRITE);
    lock_mode(&paths.lock, 0o200);
    let (refused, was_refused) = channel();
    let (lock, t) = (paths.lock.clone(), weather::wall_now());
    let now = move || {
        // the worker asks for the time after a request too, before it begins to wait for the lock: from here on the file can be read
        if requests.count(inotify::ReadFlags::CLOSE_WRITE) > 0 {
            lock_mode(&lock, 0o600);
            let _ = refused.send(());
        }
        t
    };
    let fake = Fake::new(Some(body(8.0)));
    let (h, rx) = start(&paths, &fake, Arc::new(now));
    was_refused.recv_timeout(Duration::from_secs_f64(HANG_GUARD)).expect("a request was refused");
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    drop(holder);
    let got = wait_for(&rx, HANG_GUARD, |s| s.reading.as_ref().is_some_and(|r| r.temp == 8));
    assert!(got.is_some(), "no reading after the lock was let go, requests: {}", fake.calls.load(Ordering::SeqCst));
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    h.stop();
}

/// The lock is held and its file cannot be opened to wait for its end: a refused request is not repeated before the gap has passed, however
/// often the worker turns. An answer to an asker is one turn, given before the turn's request: with the eighth answer seven turns are over,
/// with all they did.
#[test]
fn a_refused_request_is_not_repeated_at_once_where_the_lock_cannot_be_waited_for() {
    if !ordinary_user("a_refused_request_is_not_repeated_at_once_where_the_lock_cannot_be_waited_for") {
        return;
    }
    let (_dir, paths) = sandbox("lock-unreadable");
    let holder = hold_lock(&paths);
    let requests = Watched::new(&paths.lock, inotify::WatchFlags::OPEN | inotify::WatchFlags::CLOSE_WRITE);
    lock_mode(&paths.lock, 0o200);
    let t = weather::wall_now();
    let fake = Fake::new(Some(body(8.0)));
    let (h, _rx) = start(&paths, &fake, Arc::new(move || t));
    for _ in 0..8 {
        let answer = weather::follow_zone(&paths).expect("a worker").recv_timeout(Duration::from_secs_f64(HANG_GUARD));
        assert_eq!(answer, Ok(Followed::Off));
    }
    assert_eq!(requests.count(inotify::ReadFlags::OPEN), 1, "requests refused in a minute that did not pass");
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    h.stop();
    drop(holder);
}

/// The same lock: once the gap has passed the request is made again, by the worker's own deadline, for nothing else wakes it.
#[test]
fn a_refused_request_is_repeated_after_the_gap_where_the_lock_cannot_be_waited_for() {
    if !ordinary_user("a_refused_request_is_repeated_after_the_gap_where_the_lock_cannot_be_waited_for") {
        return;
    }
    let (_dir, paths) = sandbox("lock-unreadable-gap");
    let holder = hold_lock(&paths);
    let seen = Watched::new(&paths.lock, inotify::WatchFlags::CLOSE_WRITE);
    let requests = Watched::new(&paths.lock, inotify::WatchFlags::OPEN | inotify::WatchFlags::CLOSE_WRITE);
    lock_mode(&paths.lock, 0o200);
    let (refused, t) = (std::sync::atomic::AtomicBool::new(false), weather::wall_now());
    // the gap passes with the first refused request
    let now = move || {
        if seen.count(inotify::ReadFlags::CLOSE_WRITE) > 0 {
            refused.store(true, Ordering::SeqCst);
        }
        if refused.load(Ordering::SeqCst) { t + weather::ATTEMPT_GAP_SECS } else { t }
    };
    let fake = Fake::new(Some(body(8.0)));
    let (h, _rx) = start(&paths, &fake, Arc::new(now));
    let mut made = 0;
    while made < 2 {
        assert!(requests.wait(), "requests: {made}");
        made += requests.count(inotify::ReadFlags::OPEN);
    }
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    h.stop();
    drop(holder);
}

/// The lock is found held and the thread that waits for its end cannot be started; the holder dies without a result. Nothing tells the
/// worker, so it looks again by itself when the gap has passed. The threads are refused by the system (`RLIMIT_NPROC`), to a process of its
/// own: the limit would hold for every test of this one.
#[test]
fn a_held_lock_is_looked_at_again_after_the_gap_where_no_waiter_can_be_sent() {
    if !ordinary_user("a_held_lock_is_looked_at_again_after_the_gap_where_no_waiter_can_be_sent") {
        return;
    }
    const ALONE: &str = "SKY_PANEL_TEST_NO_THREADS";
    if std::env::var_os(ALONE).is_none() {
        let name = "a_held_lock_is_looked_at_again_after_the_gap_where_no_waiter_can_be_sent";
        let run = std::process::Command::new(std::env::current_exe().expect("exe")).args(["--exact", name, "--nocapture"]).env(ALONE, "1").output().expect("run");
        let said = format!("{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
        assert!(run.status.success() && said.contains("1 passed"), "{said}");
        return;
    }
    let (_dir, paths) = sandbox("lock-no-waiter");
    let t = weather::wall_now();
    put(&paths.cache, &cache_text(5.0, t));
    let holder = hold_lock(&paths);
    let watch = || Watched::new(&paths.lock, inotify::WatchFlags::CLOSE_NOWRITE);
    let (looks, looked) = (watch(), watch());
    let clock = Arc::new(Mutex::new(t));
    let (gone, holder_gone) = channel::<()>();
    let (time, holder_gone) = (Arc::clone(&clock), Mutex::new(holder_gone));
    let now = move || {
        // the first question for the time after the look at the held lock: the holder goes, then the gap passes
        if looked.count(inotify::ReadFlags::CLOSE_NOWRITE) > 0 && holder_gone.lock().expect("lock").recv().is_ok() {
            *time.lock().expect("lock") += weather::ATTEMPT_GAP_SECS;
        }
        *time.lock().expect("lock")
    };
    let fake = Fake::new(Some(body(8.0)));
    let (h, rx) = start(&paths, &fake, Arc::new(now));
    assert!(wait_for(&rx, HANG_GUARD, |s| s.reading.as_ref().is_some_and(|r| r.temp == 5)).is_some());
    // the worker runs; from here on no thread starts
    let limit = rustix::process::getrlimit(rustix::process::Resource::Nproc);
    rustix::process::setrlimit(rustix::process::Resource::Nproc, rustix::process::Rlimit { current: Some(0), ..limit }).expect("limit");
    assert!(std::thread::Builder::new().spawn(|| ()).is_err(), "a thread was started under the limit");
    *clock.lock().expect("lock") = t + weather::MAX_AGE + 1.0;
    h.nudge();
    assert!(looks.wait(), "the worker looked at the lock");
    drop(holder);
    gone.send(()).expect("the clock");
    drop(gone);
    let got = wait_for(&rx, HANG_GUARD, |s| s.reading.as_ref().is_some_and(|r| r.temp == 8));
    assert!(got.is_some(), "no reading after the holder ended, requests: {}", fake.calls.load(Ordering::SeqCst));
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    h.stop();
}

/// The clock stands still until the test has the first snapshot and runs from then on: the reading is 0.7 s short of the three hours at the
/// worker's first look, however late that look comes. The dim is due by the deadline the worker takes from the running clock when it is
/// nudged; the test does nothing after the nudge.
#[test]
fn the_dim_arrives_as_an_event_at_three_hours() {
    let (_dir, paths) = sandbox("dim");
    let (t, runs) = (weather::wall_now(), Arc::new(OnceLock::<Instant>::new()));
    let since = Arc::clone(&runs);
    let now = move || t + since.get().map_or(0.0, |start| start.elapsed().as_secs_f64());
    put(&paths.cache, &cache_text(12.4, t - weather::STALE_AFTER + 0.7));
    let fake = Fake::new(None); // stale (> 15 min): a fetch is tried and fails: backoff
    let (h, rx) = start(&paths, &fake, Arc::new(now));
    let first = rx.recv_timeout(Duration::from_secs_f64(HANG_GUARD)).expect("first");
    assert!(!first.stale);
    runs.set(Instant::now()).expect("the clock starts once");
    h.nudge();
    let dim = wait_for(&rx, HANG_GUARD, |s| s.stale).expect("the dimmed snapshot"); // parity: D2-160
    assert!(dim.reading.is_some() && dim.offline);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    h.stop();
}

#[test]
fn a_clock_jump_and_nudge_reevaluate_the_deadlines() {
    let (_dir, paths) = sandbox("nudge");
    let jump = Arc::new(Mutex::new(0.0f64));
    let j = Arc::clone(&jump);
    let now: Arc<dyn Fn() -> f64 + Send + Sync> = Arc::new(move || weather::wall_now() + *j.lock().expect("lock"));
    put(&paths.cache, &cache_text(12.4, weather::wall_now() - 800.0)); // due in 100 s
    let fake = Fake::new(Some(body(13.0)));
    let (h, rx) = start(&paths, &fake, now);
    rx.recv_timeout(Duration::from_secs_f64(HANG_GUARD)).expect("first");
    looked(&paths);
    assert!(rx.try_recv().is_err());
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    *jump.lock().expect("lock") = 200.0; // suspend: the wall clock is 200 s ahead of the monotonic timeout
    h.nudge();
    let s = wait_for(&rx, HANG_GUARD, |s| s.reading.as_ref().is_some_and(|r| r.temp == 13)).expect("fetched after the jump");
    assert!(!s.stale);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    h.stop();
}

#[test]
fn the_cache_removed_shows_no_data_and_is_fetched_again() {
    let (_dir, paths) = sandbox("removed");
    put(&paths.cache, &cache_text(12.4, weather::wall_now() - 10.0));
    let fake = Fake::new(Some(body(14.0)));
    let (h, rx) = start(&paths, &fake, real_now());
    assert!(rx.recv_timeout(Duration::from_secs_f64(HANG_GUARD)).expect("first").reading.is_some());
    std::fs::remove_file(&paths.cache).expect("rm");
    assert!(wait_for(&rx, HANG_GUARD, |s| s.reading.is_none()).is_some(), "no data first"); // parity: D2-158
    let s = wait_for(&rx, HANG_GUARD, |s| s.reading.as_ref().is_some_and(|r| r.temp == 14)).expect("fetched again");
    assert!(!s.offline);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    h.stop();
}

/// One HTTP answer on a local port: returns the address and the request line it saw.
fn serve(status: &str, payload: &'static str) -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = format!("http://{}/v1/forecast?latitude=50.26", listener.local_addr().expect("addr"));
    let status = status.to_string();
    let t = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 2048];
        let n = s.read(&mut buf).expect("read");
        let request = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or("").to_string();
        let reply = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}", payload.len());
        s.write_all(reply.as_bytes()).expect("write");
        request
    });
    (addr, t)
}

#[test]
fn the_real_client_reads_a_body_and_fails_like_urlopen() {
    let client = UreqHttp::new();
    let (url, t) = serve("200 OK", r#"{"ok": true}"#);
    assert_eq!(client.get(&url).expect("body"), br#"{"ok": true}"#);
    assert!(t.join().expect("server").starts_with("GET /v1/forecast?latitude=50.26 HTTP/1.1")); // parity: D2-131
    let (url, t) = serve("500 Internal Server Error", "nope");
    assert!(client.get(&url).is_err(), "HTTP errors raise in urlopen");
    t.join().expect("server");
    let dead = {
        let l = TcpListener::bind("127.0.0.1:0").expect("bind");
        format!("http://{}/", l.local_addr().expect("addr"))
    };
    assert!(client.get(&dead).is_err(), "connection refused");
}
