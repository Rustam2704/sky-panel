use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use serde_json::{Value, json};

use super::*;
use crate::data::sessionconfig::SessionConfig;
use crate::data::weather::{Http, Paths};
use crate::data::weather_menu::Net;

struct Temp(crate::scratch::ScratchDir);
impl Temp {
    fn new() -> Self {
        Self(crate::scratch::ScratchDir::new("weather-popup"))
    }
    fn paths(&self) -> Paths { Paths::new(self.0.join("cache/weather.json"), self.0.join("config/weather")) }
    fn store(&self, value: &Value) {
        fs::create_dir_all(self.0.join("cache")).expect("cache directory");
        fs::write(self.0.join("cache/weather.json"), value.to_string()).expect("cache file");
    }
}

fn forecast() -> Value {
    let times: Vec<_> = (0..24).map(|i| format!("2026-11-{:02}T{:02}:00", 17 + (4 + i) / 24, (4 + i) % 24)).collect();
    let mut codes = vec![3; 24];
    codes[3] = 61; codes[9] = 2;
    let mut temps: Vec<_> = (0..24).map(|i| 5.5 - i as f64 * 0.5).collect();
    temps[10] = 0.0;
    json!({ "timezone": "Europe/Kyiv", "fetched": crate::data::weather::wall_now(),
        "current": { "time": "2026-11-17T04:15", "weather_code": 3, "temperature_2m": 5.5,
            "apparent_temperature": 4.0 },
        "hourly": { "time": times, "weather_code": codes, "temperature_2m": temps,
            "is_day": (0..24).map(|i| if i < 4 { 0 } else { 1 }).collect::<Vec<_>>() },
        "daily": { "temperature_2m_min": [0.0], "temperature_2m_max": [10.0] } })
}

struct FakeHttp { fails: bool, calls: Arc<AtomicUsize> }
impl Http for FakeHttp {
    fn get(&self, _: &str) -> Result<Vec<u8>, String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if self.fails { Err("forecast failed".into()) } else { Ok(forecast().to_string().into_bytes()) }
    }
}
struct FakeNet;
impl Net for FakeNet {
    fn wifi_list(&self) -> Result<String, String> { Err("unused".into()) }
    fn get(&self, _: &str, _: Option<&str>, _: Duration) -> Result<Vec<u8>, String> { Err("unused".into()) }
    fn post_json(&self, _: &str, _: &str, _: &str, _: Duration) -> Result<Vec<u8>, String> { Err("unused".into()) }
}

fn setup(cached: bool, fails: bool) -> (WeatherMenu, Temp, mpsc::Receiver<()>, Arc<AtomicUsize>) {
    let temp = Temp::new();
    fs::create_dir_all(temp.0.join("sky-genmon")).expect("screen directory");
    fs::write(temp.0.join("sky-genmon/panel-screen.json"), r#"{"reference":1.4}"#).expect("screen scale");
    fs::create_dir_all(temp.0.join("config")).expect("config directory");
    fs::write(temp.0.join("config/weather"), "50.2547 28.6587\nZhytomyr, Ukraine\n").expect("location");
    if cached { temp.store(&forecast()); }
    let (tx, rx) = mpsc::channel();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let service = Service::with(temp.paths(), temp.0.path().to_path_buf(), Arc::new(move || { let _ = tx.send(()); }),
        Arc::new(move || Box::new(FakeHttp { fails, calls: Arc::clone(&counter) })), Arc::new(FakeNet));
    let menu = WeatherMenu { service: Some(service), ..WeatherMenu::default() };
    (menu, temp, rx, calls)
}

fn ui() -> Ui {
    let theme = include_str!("../../../vendor/setup/desktop/share/sky-desktop/theme.json");
    Ui::load(&|key| std::env::var(key).ok(), theme, &SessionConfig::default()).expect("theme and font")
}

#[test]
fn geometry_with_hours_and_without() {
    let (mut menu, _temp, _, _) = setup(true, false);
    assert_eq!(menu.refresh(), Refresh::Repaint);
    let mut ui = ui();
    assert_eq!(menu.size(&mut ui), (440, 333));
    let s = menu.scene.as_ref().expect("scene");
    assert_eq!(scene::AREA, (12.0, 12.0, 416.0, 168.0));
    assert_eq!(s.strip, Some((12.0, 188.0, 416.0, 94.0)));
    assert_eq!(s.hours.len(), 24);
    assert_eq!(s.hour(0).plate, (12.0, 188.0, 66.0, 94.0));
    assert_eq!(s.hour(5).plate.0 + 66.0, 428.0, "six whole hours fill the strip");
    assert_eq!(s.hour(0).icon.2, 38.0);
    assert_eq!(s.track(), Some((12.0, 288.0, 416.0, 3.0)));
    assert_eq!((s.footer.1, s.footer.3), (299.0, 24.0));
    assert_eq!(s.style.0 + s.style.2, 428.0, "the buttons end under the sky's edge");
    assert!(s.footer.0 + s.footer.2 < s.place.0);
    assert!(s.footer_text.starts_with("Open-Meteo"));
    menu.status = Status::Note("Location updated".into());
    assert_eq!(menu.size(&mut ui), (440, 333));
    assert_eq!(menu.scene.as_ref().expect("scene").footer_text, "Location updated");
    menu.rows = None; menu.now = None; menu.status = Status::None;
    assert_eq!(menu.size(&mut ui), (440, 222));
    let s = menu.scene.as_ref().expect("scene");
    assert_eq!((s.strip, s.mark(), s.footer_text.as_str()), (None, None, ""));
    assert_eq!(menu.area().top, Top::Message("Fetching…".into()));
    menu.status = Status::Unavailable(0.0);
    menu.size(&mut ui);
    assert_eq!(menu.area().top, Top::Message(menu.status_text()));
    assert_eq!(menu.scene.as_ref().expect("scene").footer_text, "", "said once, in the sky");
}


#[test]
fn hours_scroll_by_whole_hours() {
    let (mut menu, _temp, _, _) = setup(true, false);
    menu.refresh(); menu.opened(); menu.size(&mut ui());
    let hour = (40.0, 230.0);
    let end = 18.0 * STRIDE;
    assert_eq!(menu.scene.as_ref().expect("scene").max_scroll(), end);
    assert!(menu.input(Ev::Wheel { steps: -1.0, pos: hour }).0);
    assert_eq!((menu.scroll, menu.hover), (STRIDE, Some(Hit::Hour(1))), "the hour now under the pointer lights");
    assert!(menu.input(Ev::WheelX { steps: -2.0, pos: hour }).0);
    assert_eq!(menu.scroll, 3.0 * STRIDE);
    for (steps, hours) in [(-0.5, 3.0), (-0.5, 4.0), (-0.75, 4.0), (0.5, 4.0), (0.5, 3.0)] {
        assert!(menu.input(Ev::Wheel { steps, pos: hour }).0, "the strip keeps a part of a notch");
        assert_eq!(menu.scroll, hours * STRIDE, "{steps}");
    }
    menu.input(Ev::Wheel { steps: -100.0, pos: hour });
    assert_eq!(menu.scroll, end);
    assert!(!menu.input(Ev::Wheel { steps: -1.0, pos: hour }).0, "at the end the wheel is the menu's");
    menu.input(Ev::Wheel { steps: 100.0, pos: hour });
    assert_eq!(menu.scroll, 0.0);
    assert!(!menu.input(Ev::Wheel { steps: -1.0, pos: (40.0, 60.0) }).0, "over the sky too");
    assert!(menu.key(MenuKey::Right).0);
    assert_eq!(menu.scroll, STRIDE);
    assert!(menu.key(MenuKey::Left).0 && !menu.key(MenuKey::Left).0);

    // a drag follows the finger and stops at a whole hour
    let press = |x: f64, down: bool| Ev::Button { button: Button::Left, down, pos: (x, 230.0) };
    menu.input(press(300.0, true));
    menu.input(Ev::Motion((295.0, 230.0)));
    assert!(menu.scroll == 0.0 && !menu.dragging(), "a finger that trembles");
    menu.input(Ev::Motion((190.0, 230.0)));
    assert!(menu.scroll == 110.0 && menu.dragging() && menu.hint().is_none());
    assert!(menu.scene.as_ref().expect("scene").cut());
    menu.input(press(190.0, false));
    assert!(menu.scroll == 2.0 * STRIDE && !menu.dragging() && !menu.scene.as_ref().expect("scene").cut());

    // the mark: taken where it is, or brought under the pointer; a cancelled press lets it go
    let mark = menu.scene.as_ref().expect("scene").mark().expect("mark");
    let y = mark.1 - 3.0;
    menu.input(Ev::Button { button: Button::Left, down: true, pos: (mark.0 + 10.0, y) });
    assert!(menu.dragging() && menu.scroll == 2.0 * STRIDE);
    menu.input(Ev::Motion((600.0, 0.0)));
    assert_eq!(menu.scroll, end);
    menu.input(Ev::Motion((mark.0 + 60.0, y)));
    menu.input(Ev::Cancel);
    assert!(!menu.dragging() && menu.scroll % STRIDE == 0.0 && menu.scroll > 2.0 * STRIDE);
    let before = menu.scroll;
    menu.input(Ev::Motion((mark.0, y)));
    assert_eq!(menu.scroll, before);
    menu.opened();
    assert_eq!(menu.scroll, 0.0);
    // a cache of an hour ago: the current hour is still the first in view
    if let Some(rows) = &mut menu.rows { rows.iter_mut().enumerate().for_each(|(i, r)| r.current = i == 2); }
    menu.opened();
    assert_eq!(menu.scroll, 2.0 * STRIDE);
}

#[test]
fn hints_say_what_the_pictures_do() {
    let (mut menu, _temp, _, _) = setup(true, false);
    menu.refresh(); menu.opened(); menu.size(&mut ui());
    let mut over = |hit: Hit| { menu.hover = Some(hit); menu.hint().map(|h| (h.title, h.note)) };
    assert_eq!(over(Hit::Hour(3)), Some(("07:00 · Rain".into(), String::new())));
    assert_eq!(over(Hit::Location), Some(("Change the place".into(), "Zhytomyr, Ukraine".into())));
    assert_eq!(over(Hit::More), Some(("Forecast in the browser".into(), String::new())));
    assert_eq!(over(Hit::Style), Some(("Sky: scenic".into(), "click for the one with remarks".into())));
    assert_eq!(over(Hit::Mark), None);
}

#[test]
fn the_look_of_the_sky_changes_at_once_and_is_written() {
    let (mut menu, _temp, _, _) = setup(true, false);
    let (tx, written) = mpsc::channel();
    menu.style_writer = Some(tx);
    menu.refresh(); menu.opened(); menu.size(&mut ui());
    let r = menu.scene.as_ref().expect("scene").style;
    let pos = (r.0 + 5.0, r.1 + 5.0);
    menu.input(Ev::Button { button: Button::Left, down: true, pos });
    let (repaint, after) = menu.input(Ev::Button { button: Button::Left, down: false, pos });
    assert!(repaint && matches!(after, After::Nothing), "the menu stays open");
    assert_eq!((menu.area().style, written.try_recv()), (SkyStyle::Flat, Ok(SkyStyle::Flat)));
    assert!(!menu.set_style(SkyStyle::Flat), "the file says what is shown");
    assert!(menu.set_style(SkyStyle::Epic), "the settings window changed it");
    assert!(written.try_recv().is_err(), "a reading of the file is not written back");
}


#[test]
fn cache_and_fetch_lifecycle() {
    let (mut menu, _temp, _, calls) = setup(true, false);
    assert_eq!(menu.refresh(), Refresh::Repaint);
    menu.opened();
    assert_eq!(menu.rows.as_ref().map(Vec::len), Some(24));
    assert!(!menu.fetch_started);
    assert_eq!(calls.load(Ordering::Relaxed), 0);

    let (mut menu, _temp, wake, calls) = setup(false, false);
    menu.refresh(); menu.opened();
    wake.recv_timeout(Duration::from_secs(5)).expect("fetch wake");
    assert_eq!(menu.refresh(), Refresh::Repaint);
    assert_eq!(menu.rows.as_ref().map(Vec::len), Some(24));
    assert_eq!(calls.load(Ordering::Relaxed), 1);

    let (mut menu, _temp, wake, calls) = setup(false, true);
    menu.refresh(); menu.opened();
    wake.recv_timeout(Duration::from_secs(5)).expect("failure wake");
    assert_eq!(menu.refresh(), Refresh::Repaint);
    assert_eq!(menu.status_text(), menu.strings.t("weather.unavailable"));
    assert!(!menu.fetch_started);
    assert!(wake.recv_timeout(Duration::from_millis(100)).is_err());
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    menu.closed(); menu.opened();
    wake.recv_timeout(Duration::from_secs(5)).expect("second fetch wake");
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    menu.refresh();
    _temp.store(&forecast());
    assert!(menu.weather_changed());
    assert_eq!(menu.rows.as_ref().map(Vec::len), Some(24));
    assert!(menu.status_text().is_empty());
    assert!(!menu.fetch_started);
}

#[test]
fn buttons_and_location_events() {
    let (mut menu, _temp, _, _) = setup(true, false);
    menu.refresh(); menu.opened(); menu.size(&mut ui());
    let location = menu.scene.as_ref().expect("scene").place;
    let more = menu.scene.as_ref().expect("scene").more;
    let p1 = (location.0 + 5.0, location.1 + 5.0);
    let p2 = (more.0 + 5.0, more.1 + 5.0);
    assert!(matches!(menu.key(MenuKey::Enter).1, After::Nothing));
    menu.input(Ev::Button { button: Button::Left, down: true, pos: p2 });
    match menu.input(Ev::Button { button: Button::Left, down: false, pos: p2 }).1 {
        After::Run(argv) => assert_eq!(argv, weather_menu::more_argv("Zhytomyr, Ukraine")),
        _ => panic!("more should run"),
    }
    menu.input(Ev::Button { button: Button::Left, down: true, pos: p1 });
    assert!(matches!(menu.input(Ev::Button { button: Button::Left, down: false, pos: p2 }).1, After::Nothing));
    menu.input(Ev::Button { button: Button::Left, down: true, pos: p1 });
    assert!(matches!(menu.input(Ev::Button { button: Button::Left, down: false, pos: p1 }).1, After::Nothing));
    assert_eq!(menu.page, Page::Location);
    assert_eq!(menu.size(&mut ui()), (440, 142));
    let scene = menu.scene.as_ref().expect("scene");
    let page = scene.location.as_ref().expect("location page");
    assert_eq!(page.title, (44.0, 16.0, 380.0, 32.0), "the title stands after the glyph column, PAD + 28");
    assert!(page.update.2 < 200.0, "a compact button, not a full-width bar");
    assert_eq!((page.entry.0, page.entry.1, page.entry.3), (16.0, 62.0, 36.0));
    assert_eq!(page.update.0 + page.update.2, 424.0, "the button ends at WIDTH - PAD");
    assert_eq!((page.update.1, page.update.3), (62.0 + 2.0, 32.0), "centred on the field's line");
    assert_eq!(page.entry.0 + page.entry.2 + 8.0, page.update.0, "the field and the button share the line");
    assert_eq!(page.message, Some((16.0, 112.0, 408.0, 14.0)));
    assert_eq!(page.message_text, "Type at least two letters of a city");
    assert_eq!(page.back, (10.0, 16.0, 32.0, 32.0), "a square icon button at the left of the header");
    assert_eq!(page.update_text, "Update (by Wi-Fi)");
    assert_eq!(scene.strip, None);
    assert_eq!(menu.focus_rect(), Some(page.entry), "typing keeps the search line in sight");
    assert!(!menu.input(Ev::Wheel { steps: -1.0, pos: (40.0, 150.0) }).0);
    assert_eq!(menu.scroll, 0.0);
    menu.key(MenuKey::Tab);
    assert_eq!(menu.focus, Some(Hit::WifiUpdate));
    menu.key(MenuKey::Tab);
    assert_eq!(menu.focus, Some(Hit::Back));
    assert!(matches!(menu.key(MenuKey::Escape).1, After::Nothing));
    assert_eq!(menu.page, Page::Main);
    menu.size(&mut ui());
    menu.test_events.push(Event::Located(Ok("Zhytomyr, Ukraine".into())));
    assert_eq!(menu.refresh(), Refresh::Repaint);
    assert!(!menu.busy);
    assert_eq!(menu.status_text(), menu.strings.t1("weather.location_updated", "Zhytomyr, Ukraine"));
    menu.test_events.push(Event::Located(Err(UpdateError::Failure("Location failed".into()))));
    assert_eq!(menu.refresh(), Refresh::Repaint);
    assert_eq!(menu.status_text(), "Location failed");
    assert_eq!(menu.page, Page::Location);
}

#[test]
fn cancelled_more_press_repaints_without_activation() {
    let (mut menu, _temp, _, _) = setup(true, false);
    menu.refresh(); menu.opened(); menu.size(&mut ui());
    let more = menu.scene.as_ref().expect("scene").more;
    let pos = (more.0 + 5.0, more.1 + 5.0);
    let (repaint, after) = menu.input(Ev::Button { button: Button::Left, down: true, pos });
    assert!(repaint);
    assert!(matches!(after, After::Nothing));
    assert_eq!(menu.pressed, Some(Hit::More));
    let (repaint, after) = menu.input(Ev::Button { button: Button::Left, down: false, pos: (0.0, 0.0) });
    assert!(repaint);
    assert!(matches!(after, After::Nothing));
    assert_eq!(menu.pressed, None);
    assert_eq!(menu.page, Page::Main);
}

#[test]
fn busy_location_cannot_be_activated() {
    let (mut menu, _temp, _, _) = setup(true, false);
    menu.refresh(); menu.opened(); menu.size(&mut ui());
    let location = menu.scene.as_ref().expect("scene").place;
    menu.busy = true;
    let pos = (location.0 + 5.0, location.1 + 5.0);
    assert_eq!(menu.hit(pos), None);
    assert!(matches!(menu.activate(Hit::Location), After::Nothing));
    assert_eq!(menu.page, Page::Main);
}

struct LocationNet { calls: Arc<AtomicUsize>, empty_wifi: bool }
impl Net for LocationNet {
    fn wifi_list(&self) -> Result<String, String> {
        if self.empty_wifi { Ok(String::new()) } else { Err("unused".into()) }
    }
    fn get(&self, url: &str, _: Option<&str>, _: Duration) -> Result<Vec<u8>, String> {
        if url.starts_with("https://geocoding-api.open-meteo.com/v1/search?name=") {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok(json!({"results": [
                {"name":"Sampleburg", "admin1":"North District", "country":"Example Country",
                    "latitude":12.0, "longitude":34.0, "timezone":"Etc/UTC"},
                {"name":"Sampleton", "admin1":"South District", "country":"Example Country",
                    "latitude":13.0, "longitude":35.0, "timezone":"Etc/UTC"}
            ]}).to_string().into_bytes())
        } else if url == "https://ipwho.is/" {
            Ok(json!({"success":true,"city":"Example City","country":"Example Country"}).to_string().into_bytes())
        } else { Err(format!("unexpected URL: {url}")) }
    }
    fn post_json(&self, _: &str, _: &str, _: &str, _: Duration) -> Result<Vec<u8>, String> { Err("unused".into()) }
}

fn setup_location(empty_wifi: bool) -> (WeatherMenu, Temp, mpsc::Receiver<()>, Arc<AtomicUsize>) {
    let (mut menu, temp, _old_wake, _) = setup(true, false);
    let (tx, rx) = mpsc::channel();
    let calls = Arc::new(AtomicUsize::new(0));
    menu.service = Some(Service::with(temp.paths(), temp.0.path().to_path_buf(), Arc::new(move || { let _ = tx.send(()); }),
        Arc::new(|| Box::new(FakeHttp { fails: false, calls: Arc::new(AtomicUsize::new(0)) })),
        Arc::new(LocationNet { calls: Arc::clone(&calls), empty_wifi })));
    (menu, temp, rx, calls)
}

fn open_location(menu: &mut WeatherMenu) {
    menu.refresh(); menu.opened(); menu.size(&mut ui());
    assert!(matches!(menu.activate(Hit::Location), After::Nothing));
    menu.size(&mut ui());
}

#[test]
fn search_city_and_ignore_old_generation() {
    let (mut menu, _temp, wake, calls) = setup_location(false);
    open_location(&mut menu);
    menu.key(MenuKey::Char('W'));
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    menu.key(MenuKey::Char('a'));
    let old_generation = menu.generation;
    assert!(menu.searching);
    assert_eq!(menu.scene.as_ref().and_then(|s| s.location.as_ref()).expect("page").message_text,
        "Type at least two letters of a city");
    menu.size(&mut ui());
    assert_eq!(menu.scene.as_ref().and_then(|s| s.location.as_ref()).expect("page").message_text, "Searching…");
    wake.recv_timeout(Duration::from_secs(5)).expect("search wake");
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(menu.refresh(), Refresh::Repaint);
    menu.size(&mut ui());
    let page = menu.scene.as_ref().and_then(|s| s.location.as_ref()).expect("page");
    assert_eq!(page.rows.len(), 2);
    assert_eq!(page.rows[0].0.label(), "Sampleburg, North District, Example Country");
    assert_eq!(page.rows[0].1, (8.0, 112.0, 424.0, 32.0));
    assert_eq!(page.rows[1].1, (8.0, 148.0, 424.0, 32.0));
    assert_eq!(page.back, (10.0, 16.0, 32.0, 32.0));
    assert_eq!(page.rows[0].1.1 - (page.entry.1 + page.entry.3), 14.0, "GROUP between the field and the list");

    menu.key(MenuKey::Char('t'));
    assert_eq!(menu.generation, old_generation + 1);
    assert!(menu.cities.is_empty());
    menu.test_events.push(Event::Cities(old_generation, Ok(vec![City {
        name: "Stale City".into(), admin: None, country: "Example Country".into(),
        lat: 1.0, lon: 2.0, zone: None,
    }])));
    menu.refresh();
    assert!(menu.cities.iter().all(|city| city.name != "Stale City"));
    wake.recv_timeout(Duration::from_secs(5)).expect("second search wake");
    menu.refresh();
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert_eq!(menu.cities.len(), 2);
}

#[test]
fn choose_city_updates_place_and_returns_to_main() {
    let (mut menu, temp, wake, _) = setup_location(false);
    open_location(&mut menu);
    menu.key(MenuKey::Char('W')); menu.key(MenuKey::Char('a'));
    wake.recv_timeout(Duration::from_secs(5)).expect("search wake");
    menu.refresh(); menu.size(&mut ui());
    let row = menu.scene.as_ref().and_then(|s| s.location.as_ref()).expect("page").rows[0].1;
    let pos = (row.0 + 5.0, row.1 + 5.0);
    menu.input(Ev::Button { button: Button::Left, down: true, pos });
    menu.input(Ev::Button { button: Button::Left, down: false, pos });
    assert!(menu.busy);
    assert_eq!(menu.status_text(), menu.strings.t("weather.updating_location"));
    wake.recv_timeout(Duration::from_secs(5)).expect("choose wake");
    menu.refresh();
    assert_eq!(menu.page, Page::Main);
    assert!(!menu.busy);
    assert_eq!(menu.status_text(), "Location updated: Sampleburg, Example Country");
    assert!(menu.search.value.is_empty());
    assert_eq!(fs::read_to_string(temp.0.join("config/weather")).expect("saved location"),
        "12.0 34.0\nSampleburg, Example Country\n");
}

#[test]
fn wifi_update_with_ip_guess_keeps_saved_place() {
    let (mut menu, temp, wake, _) = setup_location(true);
    open_location(&mut menu);
    let before = fs::read_to_string(temp.0.join("config/weather")).expect("original location");
    assert!(matches!(menu.activate(Hit::WifiUpdate), After::Nothing));
    assert!(menu.busy);
    wake.recv_timeout(Duration::from_secs(5)).expect("location wake");
    menu.refresh();
    assert_eq!(menu.page, Page::Location);
    assert!(!menu.busy);
    assert_eq!(menu.status_text(), "Not found by Wi-Fi (IP says Example City, Example Country). Choose a city:");
    assert_eq!(fs::read_to_string(temp.0.join("config/weather")).expect("unchanged location"), before);
}

#[test]
fn input_method_letters_follow_the_same_search_path_as_keys() {
    let mut keys = WeatherMenu::default();
    let mut input_method = WeatherMenu::default();
    keys.activate(Hit::Location);
    input_method.activate(Hit::Location);

    for letter in ['P', 'a', 'r'] {
        assert!(keys.key(MenuKey::Char(letter)).0);
        assert!(input_method.text(&[Change::Insert(letter.to_string())]));
        assert_eq!(input_method.search.value, keys.search.value);
        assert_eq!(input_method.search.cursor, keys.search.cursor);
        assert_eq!(input_method.generation, keys.generation);
        assert_eq!(input_method.search_request(), keys.search_request());
    }
    assert_eq!(input_method.search_request(), Some(("Par".to_string(), 3)));
}

#[test]
fn input_method_delete_and_insert_update_the_same_query() {
    let mut keys = WeatherMenu::default();
    let mut input_method = WeatherMenu::default();
    keys.activate(Hit::Location);
    input_method.activate(Hit::Location);
    for letter in ['P', 'a', 'x'] {
        keys.key(MenuKey::Char(letter));
        input_method.text(&[Change::Insert(letter.to_string())]);
    }
    keys.key(MenuKey::BackSpace);
    keys.key(MenuKey::Char('r'));
    assert!(input_method.text(&[Change::Delete { before: 1, after: 0 }, Change::Insert("r".into())]));
    assert_eq!(input_method.search.value, keys.search.value);
    assert_eq!(input_method.search.cursor, keys.search.cursor);
    assert_eq!(input_method.generation, keys.generation);
    assert_eq!(input_method.search_request(), keys.search_request());
}

/// A reading for the gallery: the weather `code` at `time` with the temperature `degrees`, the hours after it in changing weather.
fn reading(code: i64, time: &str, is_day: bool, degrees: f64) -> Value {
    let first: usize = time[11..13].parse().expect("hour");
    let times: Vec<_> = (0..24).map(|i| format!("2026-12-{:02}T{:02}:00", 23 + (first + i) / 24, (first + i) % 24)).collect();
    let codes: Vec<_> = (0..24).map(|i| if i < 2 { code } else { [3, 61, 2, 0, 71, 95, 45][i % 7] }).collect();
    json!({ "timezone": "Europe/Kyiv", "fetched": 1_798_060_625.0, "latitude": 50.25, "longitude": 28.66, "utc_offset_seconds": 7200,
        "current": { "time": time, "weather_code": code, "temperature_2m": degrees, "apparent_temperature": degrees - 3.0, "is_day": i32::from(is_day), "wind_speed_10m": 14.4 },
        "hourly": { "time": times, "weather_code": codes, "temperature_2m": (0..24).map(|i| degrees - i as f64 * 0.7).collect::<Vec<_>>(),
            "is_day": (0..24).map(|i| i32::from((8..16).contains(&((first + i) % 24)))).collect::<Vec<_>>() },
        "daily": { "temperature_2m_min": [degrees - 2.0], "temperature_2m_max": [degrees + 5.0] } })
}

/// The gallery of the dropdown menus (`wayland::gallery`): both skies in several weathers, the hours, the hints, the page for the
/// place, on the main screen and on the ScreenPad.
#[test]
#[ignore = "gallery"]
fn gallery() {
    use crate::wayland::gallery;
    use crate::wayland::menu_view::{MenuView, limit};
    let (mut menu, temp, _, _) = setup(true, false);
    menu.pictures.icons_dir = Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("vendor/setup/desktop/share/sky-desktop/weather"));
    let mut ui = gallery::ui();
    let config = temp.0.path().to_path_buf();
    let language = |code: &str| {
        fs::create_dir_all(config.join("sky-desktop")).expect("language directory");
        fs::write(config.join("sky-desktop/lang"), code).expect("language");
        Strings::load(&|key| match key {
            "XDG_CONFIG_HOME" => Some(config.to_string_lossy().into_owned()),
            "XDG_DATA_HOME" => Some(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share").into()),
            _ => None,
        })
    };
    let mut shot = |menu: &mut WeatherMenu, screen: i32, scroll: f64, name: &str| {
        let (width, content) = menu.size(&mut ui);
        let mut view = MenuView::new(limit(Some(screen)), width, content, std::time::Instant::now());
        if scroll != 0.0 { view.input(menu, Ev::Wheel { steps: -scroll, pos: (200.0, 60.0) }, false, std::time::Instant::now()); menu.hover = None; }
        gallery::save(view.picture(menu, &mut ui, gallery::DPR, std::time::Instant::now()), "weather", name);
    };
    let weathers = [("day-clear", 0, "2026-12-23T12:15", true, 21.0), ("day-partly", 2, "2026-12-23T11:15", true, 9.0), ("day-fog", 45, "2026-12-23T11:15", true, 2.0),
        ("day-snow", 73, "2026-12-23T12:15", true, -14.0), ("day-rain", 63, "2026-12-23T13:15", true, 6.0), ("dusk-clear", 0, "2026-12-23T16:00", false, 0.0),
        ("night-clear", 0, "2026-12-23T23:15", false, -7.0), ("night-storm", 95, "2026-12-23T22:15", false, 18.0)];
    for (language_code, style) in [("en", SkyStyle::Epic), ("ru", SkyStyle::Flat), ("ua", SkyStyle::Flat), ("ru", SkyStyle::Epic)] {
        menu.strings = language(language_code);
        menu.set_style(style);
        for (name, code, time, day, degrees) in weathers {
            temp.store(&reading(code, time, day, degrees));
            menu.refresh(); menu.opened();
            shot(&mut menu, 960, 0.0, &format!("{}-{language_code}-{name}", style.id()));
        }
    }
    temp.store(&reading(3, "2026-12-23T11:15", true, 6.0));
    menu.refresh(); menu.opened();
    menu.hover = Some(Hit::Hour(3));
    shot(&mut menu, 960, 0.0, "hint-hour");
    menu.hover = Some(Hit::Style);
    shot(&mut menu, 960, 0.0, "hint-style");
    menu.hover = None;
    menu.focus = Some(Hit::Location);
    menu.set_scroll(1.0e6);
    shot(&mut menu, 960, 0.0, "scrolled");
    menu.focus = None;
    menu.set_scroll(110.0);
    shot(&mut menu, 960, 0.0, "dragged");
    menu.opened();
    shot(&mut menu, 489, 0.0, "screenpad");
    shot(&mut menu, 489, 9.0, "screenpad-end");
    menu.set_style(SkyStyle::Flat);
    shot(&mut menu, 489, 0.0, "screenpad-flat");
    menu.set_style(SkyStyle::Epic);
    menu.activate(Hit::Location);
    menu.cities = ["Zhytomyr", "Zhytomyrske", "Zhytomyr Raion", "Zhytni Hory", "Zhytomyrka", "Zhytnyky", "Zhytne", "Zhytan"].into_iter()
        .map(|name| City { name: name.into(), admin: Some("Zhytomyr Oblast".into()), country: "Ukraine".into(), lat: 50.25, lon: 28.65, zone: None }).collect();
    shot(&mut menu, 960, 0.0, "place");
    menu.opened();
    (menu.rows, menu.now) = (None, None);
    shot(&mut menu, 960, 0.0, "no-data");
    menu.set_style(SkyStyle::Flat);
    menu.status = Status::Unavailable(0.0);
    shot(&mut menu, 960, 0.0, "no-data-flat");
}

#[test]
fn a_failed_fetch_is_said_over_an_old_forecast_until_a_newer_one_comes() {
    let (mut menu, temp, _, _) = setup(false, false);
    let mut old = forecast();
    old["fetched"] = json!(crate::data::weather::wall_now() - 2.0 * 86_400.0);
    temp.store(&old);
    menu.test_events.push(Event::Fetch(Fetched::Failed));
    assert_eq!(menu.refresh(), Refresh::Repaint);
    assert!(menu.rows.is_some());
    assert_eq!(menu.status_text(), menu.strings.t("weather.unavailable"));
    menu.weather_changed();
    assert_eq!(menu.status_text(), menu.strings.t("weather.unavailable"), "the same old forecast changes nothing");
    let mut new = forecast();
    new["fetched"] = json!(crate::data::weather::wall_now() + 1.0);
    temp.store(&new);
    assert!(menu.weather_changed());
    assert!(menu.status_text().is_empty());
}
