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
fn geometry_for_rows_status_and_fetching() {
    let (mut menu, _temp, _, _) = setup(true, false);
    assert_eq!(menu.refresh(), Refresh::Repaint);
    let mut ui = ui();
    assert_eq!(menu.size(&mut ui), (440, 516));
    let s = menu.scene.as_ref().expect("scene");
    assert_eq!(s.title, (16.0, 16.0, 408.0, 18.0));
    assert_eq!(s.caption.1, 36.0);
    assert_eq!(s.texts.title, "Zhytomyr, Ukraine");
    assert_eq!(s.texts.caption, "hourly, next 24 h");
    // the list reaches INSET out of the text column on both sides: its row plates are the lines' plates
    assert_eq!(s.list, Some((8.0, 62.0, 424.0, 392.0)));
    assert_eq!(s.viewport, s.list);
    assert_eq!(s.rows.len(), 24);
    assert_eq!(s.rows[0].rect, (0.0, 0.0, 424.0, 40.0));
    assert_eq!(s.rows[1].rect, (0.0, 44.0, 424.0, 40.0));
    // text starts at x = PAD (the list's 8 + 8), the temperature ends at WIDTH - PAD
    assert_eq!(s.rows[0].time, (8.0, 0.0, 44.0, 40.0));
    assert_eq!(s.rows[0].icon, (60.0, 4.0, 32.0, 32.0));
    assert_eq!(s.rows[0].condition.0, 104.0);
    assert_eq!(s.rows[0].temperature, (352.0, 0.0, 64.0, 40.0));
    assert_eq!(8.0 + s.rows[0].temperature.0 + s.rows[0].temperature.2, 440.0 - 16.0);
    // the footer text and the two buttons share one line, the buttons at the right edge
    assert_eq!(s.update.1, 468.0);
    assert_eq!(s.update.3, 32.0);
    assert_eq!(s.more.1, 468.0);
    assert_eq!(s.footer.1, 468.0);
    // ghost buttons: their TEXT ends at WIDTH - PAD, the boxes reach BUTTON_TEXT_INSET further
    assert_eq!(s.more.0 + s.more.2 - 14.0, 440.0 - 16.0);
    assert_eq!(s.more.0, s.update.0 + s.update.2 + 4.0);
    assert!(s.footer.0 + s.footer.2 < s.update.0);
    assert!(s.texts.footer.starts_with("Open-Meteo"));
    // the status takes the place of the "updated" caption: same height, same line
    menu.status = Status::Note("Location updated".into());
    assert_eq!(menu.size(&mut ui), (440, 516));
    let s = menu.scene.as_ref().expect("scene");
    assert_eq!(s.texts.footer, "Location updated");
    assert_eq!(s.footer.1, 468.0);
    assert_eq!(s.update.1, 468.0);
    menu.rows = None; menu.status = Status::None;
    assert_eq!(menu.size(&mut ui), (440, 140));
    let s = menu.scene.as_ref().expect("scene");
    assert_eq!(s.fetching, Some((16.0, 62.0, 408.0, 16.0)));
    assert_eq!(s.footer.1, 92.0);
    assert_eq!(s.update.1, 92.0);
    let texts = s.texts.clone();
    let (update, more) = (s.update.2, s.more.2);
    let big = scene::build(Some(&weather_menu::hourly_rows(&menu.strings, Some(&forecast()), 0.0)), texts, 0.0, (update, more));
    assert!(!big.cut_top() && !big.cut_bottom(), "a list at rest ends on whole rows");
    let mut moved = big.clone();
    moved.scroll = 20.0;
    assert!(moved.cut_top() && moved.cut_bottom());
    assert_eq!(big.list, Some((8.0, 62.0, 424.0, 392.0)));
}

#[test]
fn scrolling_and_open_reset() {
    let (mut menu, _temp, _, _) = setup(true, false);
    menu.refresh(); menu.opened(); menu.size(&mut ui());
    let scene = menu.scene.as_ref().expect("scene");
    assert_eq!(scene.max_scroll(), 24.0 * 44.0 - 4.0 - 392.0);
    assert_eq!(scene.slider().expect("slider").3, (392.0_f64 * 392.0 / 1052.0).max(24.0));
    assert!(menu.input(Ev::Wheel { steps: -1.0, pos: (40.0, 80.0) }).0);
    assert_eq!(menu.scroll, 73.0);
    menu.input(Ev::Wheel { steps: -100.0, pos: (40.0, 80.0) });
    assert_eq!(menu.scroll, 660.0);
    menu.input(Ev::Wheel { steps: 100.0, pos: (40.0, 80.0) });
    assert_eq!(menu.scroll, 0.0);
    menu.input(Ev::Wheel { steps: 1.0, pos: (40.0, 80.0) });
    assert_eq!(menu.scroll, 0.0);
    menu.input(Ev::Wheel { steps: -1.0, pos: (40.0, 20.0) });
    assert_eq!(menu.scroll, 0.0);
    menu.input(Ev::Button { button: Button::Left, down: true, pos: (40.0, 180.0) });
    menu.input(Ev::Motion((40.0, 80.0)));
    assert_eq!(menu.scroll, 100.0);
    menu.input(Ev::Button { button: Button::Left, down: false, pos: (40.0, 80.0) });
    let slider = menu.scene.as_ref().expect("scene").slider().expect("slider");
    assert_eq!(slider.0 + slider.2, 440.0, "the strip ends at the menu's edge");
    assert!(slider.0 + scene::BAR_STRIP == 440.0 && scene::BAR_X >= 8.0 + 424.0 && scene::BAR_X - (440.0 - 16.0) >= 8.0,
        "the bar stands right of the plates, 8 px after the numbers");
    let list = menu.scene.as_ref().expect("scene").list.expect("list");
    assert!(slider.1 >= list.1 && slider.1 + slider.3 <= list.1 + list.3, "the bar stays inside the list's height");
    let bar_pos = (slider.0 + 2.0, slider.1 + slider.3 / 2.0);
    menu.input(Ev::Button { button: Button::Left, down: true, pos: bar_pos });
    menu.input(Ev::Motion((bar_pos.0, bar_pos.1 + 50.0)));
    assert!(menu.scroll > 100.0);
    menu.input(Ev::Cancel);
    let before = menu.scroll;
    menu.input(Ev::Motion((bar_pos.0, bar_pos.1 + 100.0)));
    assert_eq!(menu.scroll, before);
    menu.set_scroll(100.0);
    menu.key(MenuKey::Down);
    assert_eq!(menu.scroll, 144.0);
    menu.key(MenuKey::Up);
    assert_eq!(menu.scroll, 100.0);
    menu.opened();
    assert_eq!(menu.scroll, 0.0);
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
    let location = menu.scene.as_ref().expect("scene").update;
    let more = menu.scene.as_ref().expect("scene").more;
    let p1 = (location.0 + 5.0, location.1 + 5.0);
    let p2 = (more.0 + 5.0, more.1 + 5.0);
    assert_eq!(menu.scene.as_ref().expect("scene").texts.update, "Location");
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
    assert_eq!(scene.list, None);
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
    let location = menu.scene.as_ref().expect("scene").update;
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
    assert_eq!(page.rows[0].1, (8.0, 112.0, 424.0, 36.0));
    assert_eq!(page.rows[1].1, (8.0, 152.0, 424.0, 36.0));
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
#[ignore = "writes weather pictures for review"]
fn picture() {
    let (mut menu, _temp, _, _) = setup(true, false);
    menu.icons_dir = Some(Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("vendor/setup/desktop/share/sky-desktop/weather"));
    menu.refresh(); menu.opened();
    let mut ui = ui();
    let stage = std::env::var("PICTURES_STAGE").unwrap_or_else(|_| "after".into());
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/own-menu-pictures").join(stage);
    fs::create_dir_all(&path).expect("picture directory");
    menu.render(&mut ui, 1.4).expect("weather picture").save_png(path.join("weather@1.4.png")).expect("save weather");
    menu.hover = Some(Hit::More);
    menu.render(&mut ui, 1.4).expect("more hover picture").save_png(path.join("weather-more-hover@1.4.png")).expect("save more hover");
    menu.hover = None;
    menu.pressed = Some(Hit::Location);
    menu.render(&mut ui, 1.4).expect("location press picture").save_png(path.join("weather-location-pressed@1.4.png")).expect("save location press");
    menu.pressed = None;
    menu.set_scroll(248.0);
    menu.hover = Some(Hit::Bar);
    menu.render(&mut ui, 1.4).expect("bar hover picture").save_png(path.join("weather-bar-hover@1.4.png")).expect("save bar hover");
    menu.hover = None;
    menu.scroll = 0.0;
    menu.busy = true;
    menu.status = Status::Note(menu.strings.t("weather.updating_location").into());
    menu.render(&mut ui, 1.4).expect("status picture").save_png(path.join("weather-status@1.4.png")).expect("save status");
    menu.busy = false;
    menu.status = Status::None;
    menu.activate(Hit::Location);
    menu.cities = [
        ("Sampleburg", "North District", 12.0),
        ("Sampleton", "South District", 13.0),
        ("Example City", "Central District", 14.0),
    ].into_iter().map(|(name, admin, lat)| City {
        name: name.into(), admin: Some(admin.into()), country: "Example Country".into(),
        lat, lon: 34.0, zone: None,
    }).collect();
    menu.hover = Some(Hit::City(1));
    menu.render(&mut ui, 1.4).expect("city hover picture").save_png(path.join("weather-city-hover@1.4.png")).expect("save city hover");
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

/// The gallery of the dropdown menus (`wayland::gallery`): the hourly list and the page for choosing the place.
#[test]
#[ignore = "gallery"]
fn gallery() {
    use crate::wayland::gallery;
    let (mut menu, _temp, _, _) = setup(true, false);
    menu.icons_dir = Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("vendor/setup/desktop/share/sky-desktop/weather"));
    menu.strings = gallery::strings();
    menu.refresh();
    menu.opened();
    let mut ui = gallery::ui();
    gallery::save(menu.render(&mut ui, gallery::DPR), "weather", "hourly");
    menu.set_scroll(300.0);
    menu.hover = Some(Hit::Location);
    menu.status = Status::Note(menu.strings.t1("weather.location_updated", "Zhytomyr, Ukraine"));
    gallery::save(menu.render(&mut ui, gallery::DPR), "weather", "scrolled-status");
    menu.hover = None;
    menu.status = Status::None;
    menu.scroll = 0.0;
    menu.activate(Hit::Location);
    menu.cities = [("Zhytomyr", "Zhytomyr Oblast", 50.25), ("Zhytomyrske", "Kyiv Oblast", 50.1), ("Zhytomyr Raion", "Zhytomyr Oblast", 50.3)].into_iter()
        .map(|(name, admin, lat)| City { name: name.into(), admin: Some(admin.into()), country: "Ukraine".into(), lat, lon: 28.65, zone: None }).collect();
    gallery::save(menu.render(&mut ui, gallery::DPR), "weather", "place");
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
