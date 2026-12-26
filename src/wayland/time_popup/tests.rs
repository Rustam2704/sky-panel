use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use super::*;
use crate::data::sessionconfig::SessionConfig;
use crate::data::time_menu::{Output, Runner, Synced};
use crate::items::clock::FONT_FALLBACK;
use crate::settings::FaceStyle;

/// The commands of `data::time_menu` answered without the system: the state read gives the zone the fake holds, a job
/// succeeds or fails with two lines of stderr; a `set-timezone` changes the zone.
struct Fake { zone: Mutex<String>, fails: bool, seen: Mutex<Vec<Vec<String>>> }

impl Runner for Fake {
    fn run(&self, argv: &[String], _: Duration) -> Result<Output, String> {
        self.seen.lock().expect("seen").push(argv.to_vec());
        let ok = |stdout: String| Ok(Output { code: 0, stdout, stderr: String::new() });
        if argv.first().map(String::as_str) == Some("timedatectl") {
            return ok(format!("Timezone={}\nNTPSynchronized=yes\n", self.zone.lock().expect("zone")));
        }
        if self.fails { return Ok(Output { code: 1, stdout: String::new(), stderr: "first line\nsudo: a password is required\n".into() }); }
        if argv.get(3).map(String::as_str) == Some("set-timezone") && let Some(zone) = argv.get(4) {
            *self.zone.lock().expect("zone") = zone.clone();
        }
        ok(String::new())
    }
}

fn setup(fails: bool) -> (TimeMenu, Arc<Fake>, mpsc::Receiver<()>) {
    let fake = Arc::new(Fake { zone: Mutex::new("Europe/Kyiv".into()), fails, seen: Mutex::new(Vec::new()) });
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let service = Service::with(fake.clone(), Arc::new(move || { let _ = tx.lock().expect("wake").send(()); }));
    (TimeMenu { service: Some(service), ..TimeMenu::default() }, fake, rx)
}

fn wait(menu: &mut TimeMenu, wake: &mpsc::Receiver<()>) -> Refresh {
    wake.recv_timeout(Duration::from_secs(5)).expect("wake");
    menu.refresh()
}

fn ui() -> Ui {
    let theme = include_str!("../../../vendor/setup/desktop/share/sky-desktop/theme.json");
    Ui::load(&|key| std::env::var(key).ok(), theme, &SessionConfig::default()).expect("theme and font")
}

fn face() -> ClockFace {
    let style = ClockStyle { font: PathBuf::from(FONT_FALLBACK), face: FaceStyle::Segments, text_scale: 1.0, foreground: "#dfe8ee".into(), light: "#48daf9".into(), dpi: SECONDS_DPI };
    ClockFace::load(&style).expect("face")
}

fn centre(menu: &TimeMenu, i: usize) -> (f64, f64) {
    let r = menu.scene.as_ref().expect("scene").rows[i].rect;
    (r.0 + 20.0, r.1 + 19.0)
}

fn click(menu: &mut TimeMenu, i: usize) -> After {
    let pos = centre(menu, i);
    menu.input(Ev::Button { button: Button::Left, down: true, pos });
    menu.input(Ev::Button { button: Button::Left, down: false, pos }).1
}

#[test]
fn the_scene_is_on_the_menu_scale() {
    let strings = Strings::english();
    let main = scene::build(Page::Main, &strings, Some("Europe/Kyiv"), false, 384.0, 150.0);
    assert_eq!(main.rows[..3].iter().map(|r| r.rect).collect::<Vec<_>>(), [151.0, 191.0, 231.0].map(|y| (8.0, y, 400.0, 36.0)).to_vec());
    assert_eq!(main.rows[0].icon, (16.0, 159.0, 20.0, 20.0));
    assert_eq!(main.rows[0].label.0, 44.0, "the name stands in the text column, PAD + 28");
    assert_eq!((main.width, main.height), (416, 283), "three rows, nothing stands under them");
    assert_eq!(main.rows[3].action, Action::Settings);
    assert_eq!(main.rows[3].rect, (374.0, 16.0, 32.0, 32.0), "the gear is at the top right, its glyph ends at width - PAD");
    // a narrow content does not make a narrow menu
    assert_eq!(scene::build(Page::Main, &strings, None, false, 100.0, 150.0).width, 392);
    let zones = scene::build(Page::Zones, &strings, Some("Asia/Tbilisi"), false, 384.0, 150.0);
    assert_eq!(zones.rows.len(), 11);
    assert_eq!(zones.height, 378, "the page fits 40 % of the main screen");
    assert_eq!(zones.width, 340, "the zones page is as wide as its rows need (150 + 44 + 16 = 210), not narrower than 340");
    assert_eq!(scene::build(Page::Zones, &strings, None, false, 384.0, 500.0).width, 416, "never wider than the main page");
    assert_eq!(zones.head, Some((44.0, 16.0, 254.0, 32.0)), "the title stands after the glyph column, PAD + 28, and ends at the gear");
    assert!(zones.rows[1..9].iter().all(|r| r.picture.is_none() && r.label.0 == 44.0), "zone rows have no icon, the same text column");
    assert_eq!(scene::zones_title(&strings), "Time zone");
    assert_eq!(zones.rows.iter().filter(|r| r.marked).map(|r| r.action).collect::<Vec<_>>(), [Action::Zone("Asia/Tbilisi")]);
    assert_eq!((zones.rows[9].action, zones.rows[10].action), (Action::OtherZone, Action::Back));
    assert_eq!(zones.rows[9].rect, (298.0, 16.0, 32.0, 32.0));
    // the back button is in the header at the left, 32 x 32, its icon starting at PAD
    assert_eq!(zones.rows[10].rect, (10.0, 16.0, 32.0, 32.0));
    assert_eq!((zones.rows[0].rect.1, zones.rows[1].rect.1), (58.0, 92.0));
}

/// The gear stands beside the digits, never on them, however narrow the date is; its name is a hint, a row's is not.
#[test]
fn the_gear_stands_beside_the_face_and_says_its_name() {
    let strings = Strings::english();
    let face = 372.384;
    let main = scene::build(Page::Main, &strings, None, false, scene::content_width(face, 0.0), 150.0);
    assert!(scene::FACE_AT.0 + face * scene::FACE_SCALE <= main.rows[3].rect.0);
    let mut menu = TimeMenu::default();
    menu.size(&mut ui());
    menu.input(Ev::Motion(centre(&menu, 3)));
    let gear = menu.scene.as_ref().expect("scene").rows[3].rect;
    assert_eq!(menu.hint(), Some(Hint { rect: gear, title: "Date & time settings".into(), note: String::new() }));
    menu.input(Ev::Motion(centre(&menu, 0)));
    assert_eq!(menu.hint(), None);
    // the keyboard reaches the gear after the rows
    for _ in 0..4 { menu.key(MenuKey::Tab); }
    assert_eq!(menu.focus_rect(), Some(gear));
    assert!(matches!(menu.key(MenuKey::Enter).1, After::Window(_)));
}

#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
fn the_face_has_seconds_at_288_dpi() {
    let face = face();
    assert!((face.scale() - 0.072).abs() < 1e-12);
    assert!((face.reference_seconds_width() - face.canvas_seconds().expect("width")).abs() < 1e-9);
    let svg = face.svg_seconds("224443", true).expect("svg");
    assert!(svg.contains("width=\"372.384\" height=\"88\""), "{}", &svg[..120]);
    let groups: Vec<&str> = svg.split("<g ").skip(1).collect();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups.iter().map(|g| g.matches("<path").count()).collect::<Vec<_>>(), [8, 8]);
    let pens: Vec<String> = groups[1].split("translate(").skip(1).map(|t| t.split(' ').next().unwrap_or("").to_string()).collect();
    assert_eq!(pens, ["-4.464", "54.288", "113.040", "127.440", "186.192", "244.944", "259.344", "318.096"]);
    assert!(groups.iter().all(|g| g.split("translate(").skip(1).all(|t| t.split(' ').nth(1).is_some_and(|b| b.starts_with("80.000)")))));
    assert!(groups[0].contains("fill-opacity=\"0.2\"") && groups[1].contains("fill=\"#48daf9\""));
    // the item's face is untouched
    let item = ClockFace::load(&ClockStyle { font: PathBuf::from(FONT_FALLBACK), face: FaceStyle::Segments, text_scale: 1.0, foreground: "#dfe8ee".into(), light: "#48daf9".into(), dpi: 144.0 }).expect("item face");
    assert_eq!(item.svg("2244", true).expect("item svg").matches("<path").count(), 10);
    assert_eq!(item.picture().w, 121.0);
}

#[test]
fn menu_colon_follows_epoch_parity() {
    assert!(colon_lit(1_700_000_000));
    assert!(!colon_lit(1_700_000_001));
    assert!(!colon_lit(-1));
}

#[test]
fn the_date_family_is_the_panel_font() {
    assert_eq!(date_family("Diablo 18", "en"), "Diablo");
    assert_eq!(date_family("Diablo 18", "uk"), "Diablo Cyr");
    assert_eq!(date_family("Sans 12", "uk"), "Sans");
    assert_eq!(date_family("Diablo", "en"), "Diablo");
}

#[test]
fn opening_reads_once_and_sync_runs_the_job() {
    let (mut menu, fake, wake) = setup(false);
    menu.refresh(); menu.opened();
    assert_eq!(wait(&mut menu, &wake), Refresh::Repaint);
    assert_eq!(menu.state, State { zone: Some("Europe/Kyiv".into()), synced: Synced::Yes });
    assert_eq!(*fake.seen.lock().expect("seen"), [time_menu::state_argv()]);
    assert_eq!(menu.shown_status(), "", "a sync nobody asked for is not announced");
    menu.size(&mut ui());
    assert!(matches!(click(&mut menu, 0), After::Nothing));
    assert!(menu.busy);
    assert_eq!(menu.status, "Syncing…");
    assert_eq!(menu.shown_status(), "Syncing…");
    // busy: no click, no Enter, no focus
    let seen = 1;
    assert!(matches!(menu.input(Ev::Motion(centre(&menu, 1))).1, After::Nothing) && menu.hover.is_none());
    assert!(matches!(click(&mut menu, 1), After::Nothing));
    assert!(!menu.key(MenuKey::Tab).0);
    assert!(menu.focus.is_none());
    assert!(matches!(menu.key(MenuKey::Enter).1, After::Nothing));
    assert_eq!(wait(&mut menu, &wake), Refresh::Repaint);
    assert!(!menu.busy);
    assert_eq!(menu.status, "Last sync: Sync requested");
    assert_eq!(menu.shown_status(), "Last sync: Sync requested");
    let seen_all = fake.seen.lock().expect("seen").clone();
    assert_eq!(seen_all[seen..].to_vec(), [Job::SyncNow.argv(), time_menu::state_argv()]);
    assert_eq!(menu.page, Page::Main, "the menu stays on its page");
}

#[test]
fn a_failing_sync_shows_the_last_stderr_line() {
    let (mut menu, _fake, wake) = setup(true);
    menu.opened();
    wait(&mut menu, &wake);
    menu.size(&mut ui());
    click(&mut menu, 0);
    wait(&mut menu, &wake);
    assert_eq!(menu.status, "Last sync: sudo: a password is required");
}

#[test]
fn pages_zone_rows_and_the_other_rows() {
    let (mut menu, _fake, wake) = setup(false);
    menu.opened();
    wait(&mut menu, &wake);
    let mut ui = ui();
    let (width, height) = menu.size(&mut ui);
    assert_eq!(height, 283);
    assert!(width >= 392, "the menu is as wide as its widest line plus PAD twice: {width}");
    // a sync was asked for: it is announced on the main page and only there
    menu.status = "Last sync: Sync requested".into();
    menu.status_of = StatusOf::Sync;
    assert_eq!(menu.shown_status(), "Last sync: Sync requested");
    click(&mut menu, 1);
    assert_eq!(menu.shown_status(), "", "the zones page does not show the last sync");
    let (zones_width, zones_height) = menu.size(&mut ui);
    assert_eq!(zones_height, 378);
    assert!((340..width).contains(&zones_width), "the zones page is narrower than the main one: {zones_width} < {width}");
    let tbilisi = menu.scene.as_ref().expect("scene").rows.iter().position(|r| r.action == Action::Zone("Asia/Tbilisi")).expect("row");
    click(&mut menu, tbilisi);
    assert!(menu.busy);
    wait(&mut menu, &wake);
    assert_eq!(menu.status, "Time zone: Asia/Tbilisi");
    assert_eq!(menu.shown_status(), "Time zone: Asia/Tbilisi", "the zone change's status is the zones page's");
    assert!(menu.zone_line(240).starts_with("Asia/Tbilisi · UTC+4"), "{}", menu.zone_line(240));
    assert_eq!(menu.page, Page::Zones, "the page stays");
    menu.size(&mut ui);
    assert!(menu.scene.as_ref().expect("scene").rows[tbilisi].marked);
    match click(&mut menu, 9) { After::Run(argv) => assert_eq!(argv, time_menu::other_zone_argv()), _ => panic!("other zone runs") }
    click(&mut menu, 10);
    assert_eq!(menu.size(&mut ui), (width, 283));
    assert_eq!(menu.shown_status(), "", "the main page does not show a zone change");
    click(&mut menu, 1);
    menu.closed(); menu.opened();
    assert_eq!(menu.size(&mut ui), (width, 283), "an opening returns to the main page");
    assert!(matches!(click(&mut menu, 2), After::Own(MenuKind::Calendar)));
    match click(&mut menu, 3) { After::Window(args) => assert_eq!(args, ["datetime", "Asia/Tbilisi"]), _ => panic!("settings window") }
    assert_eq!(datetime_args(&State::unknown()), ["datetime"]);
    // press on one row, release on another: nothing
    let (a, b) = (centre(&menu, 0), centre(&menu, 1));
    menu.input(Ev::Button { button: Button::Left, down: true, pos: a });
    assert!(matches!(menu.input(Ev::Button { button: Button::Left, down: false, pos: b }).1, After::Nothing));
    assert!(!menu.busy);
    // keys: focus wraps, Enter activates, Escape closes
    assert!(menu.key(MenuKey::BackTab).0);
    assert_eq!(menu.focus, Some(3));
    menu.key(MenuKey::Down);
    assert_eq!(menu.focus, Some(0));
    menu.key(MenuKey::Down);
    assert!(matches!(menu.key(MenuKey::Enter).1, After::Nothing));
    assert_eq!(menu.size(&mut ui), (zones_width, 378));
    assert!(matches!(menu.key(MenuKey::Escape).1, After::Close));
}

#[test]
fn exit_code_10_brings_the_menu_back_on_its_zones_page() {
    let mut got = None;
    window_ended(Some(0), (3, 900), |at| got = Some(at));
    window_ended(None, (3, 900), |at| got = Some(at));
    assert_eq!(got, None);
    window_ended(Some(CHANGE_ZONE_EXIT), (3, 900), |at| got = Some(at));
    assert_eq!(got, Some((3, 900)));
    let mut menu = TimeMenu::default();
    menu.open_on_zones(true);
    menu.opened();
    assert_eq!(menu.size(&mut ui()).1, 378);
    menu.closed(); menu.opened();
    assert_eq!(menu.size(&mut ui()).1, 283, "only the one opening");
    menu.open_on_zones(true);
    menu.open_on_zones(false);
    menu.opened();
    assert_eq!(menu.page, Page::Main);
    assert!(menu.show_zones());
    assert_eq!(menu.page, Page::Zones);
}

#[test]
fn a_result_while_closed_is_applied() {
    let mut menu = TimeMenu { busy: true, ..TimeMenu::default() };
    menu.test_events.push(Event::Finished(time_menu::Finished { job: Job::SyncNow, ok: true, stderr: String::new(), failure: None,
        state: State { zone: Some("UTC".into()), synced: Synced::No } }));
    assert_eq!(menu.refresh(), Refresh::Repaint);
    assert!(!menu.busy);
    assert_eq!(menu.state.zone.as_deref(), Some("UTC"));
    menu.test_events.push(Event::Ntp(Ok(true)));
    assert_eq!(menu.refresh(), Refresh::Same);
}

fn picture_menu(hhmmss: &str) -> TimeMenu {
    TimeMenu { face: Some(face()), state: State { zone: Some("Europe/Kyiv".into()), synced: Synced::Yes },
        fixed: Some((hhmmss.into(), Civil { year: 2026, month: 11, day: 18 }, 120, true)), ..TimeMenu::default() }
}

#[test]
#[ignore = "writes the clock menu's pictures for the comparison with the old menu"]
fn time_popup_pictures() {
    let dir = Path::new(concat!(env!("SKY_SAMPLES"), "/2026-11-18-time-menu/new"));
    std::fs::create_dir_all(dir).expect("picture directory");
    let mut ui = ui();
    let mut menu = picture_menu("224442");
    menu.render(&mut ui, 1.0).expect("main").save_png(dir.join("time-main.png")).expect("save main");
    let mut menu = picture_menu("224443");
    menu.page = Page::Zones;
    menu.render(&mut ui, 1.0).expect("zones").save_png(dir.join("time-zones.png")).expect("save zones");
    let mut menu = picture_menu("224444");
    menu.busy = true;
    menu.status = menu.strings.t("clock.sync.working").into();
    menu.render(&mut ui, 1.0).expect("busy").save_png(dir.join("time-main-busy.png")).expect("save busy");
    eprintln!("date family {:?} of {:?}", menu.date_family, ui.engine.families());
}

/// "Auto": the first row of the zones page; it writes the flag beside the weather place, sets the place's zone and is
/// marked; a zone chosen by hand ends it.
#[test]
fn auto_follows_the_weather_place_and_a_hand_choice_ends_it() {
    struct NoNet;
    impl weather::Http for NoNet {
        fn get(&self, _: &str) -> Result<Vec<u8>, String> { Err("offline".into()) }
    }
    let dir = crate::scratch::ScratchDir::new("tests-254");
    let place = weather::Paths::new(dir.join("cache/panel-weather.json"), dir.join("config/weather"));
    std::fs::create_dir_all(dir.join("cache")).expect("dir");
    std::fs::write(&place.cache, r#"{"timezone":"Europe/Warsaw","fetched":1.0,"current":{"weather_code":3,"temperature_2m":1.0,"apparent_temperature":0.0},"daily":{"temperature_2m_min":[0.0],"temperature_2m_max":[2.0]}}"#).expect("cache");
    let (mut menu, fake, wake) = setup(false);
    // the zone is the weather worker's to set: the menu asks it
    let runner = Arc::clone(&fake);
    let placed = Box::new(move |paths: &weather::Paths| zone_auto::follow(paths, &*runner));
    let source = weather::Source { paths: place.clone(), http: Box::new(NoNet), now: Arc::new(weather::wall_now), placed };
    let worker = weather::spawn(source, Box::new(|_| {})).expect("worker");
    menu.place = Some(place.clone());
    menu.opened();
    wait(&mut menu, &wake);
    let mut ui = ui();
    menu.size(&mut ui);
    click(&mut menu, 1);
    menu.size(&mut ui);
    assert_eq!(menu.scene.as_ref().expect("scene").rows[0].action, Action::Auto);
    click(&mut menu, 0);
    assert!(menu.busy);
    wait(&mut menu, &wake);
    assert!(zone_auto::is_on(&place));
    assert_eq!(fake.zone.lock().expect("zone").as_str(), "Europe/Warsaw");
    assert_eq!(menu.status, "Time zone: Auto (Europe/Warsaw)");
    menu.size(&mut ui);
    let marked: Vec<Action> = menu.scene.as_ref().expect("scene").rows.iter().filter(|r| r.marked).map(|r| r.action).collect();
    assert_eq!(marked, [Action::Auto, Action::Zone("Europe/Warsaw")]);
    let tbilisi = menu.scene.as_ref().expect("scene").rows.iter().position(|r| r.action == Action::Zone("Asia/Tbilisi")).expect("row");
    click(&mut menu, tbilisi);
    wait(&mut menu, &wake);
    assert!(!zone_auto::is_on(&place));
    assert!(!menu.auto);
    worker.stop();
}

/// The gallery of the dropdown menus (`wayland::gallery`): the main page and the page of the time zones.
#[test]
#[ignore = "gallery"]
fn gallery() {
    use crate::wayland::gallery;
    let mut ui = gallery::ui();
    let mut menu = picture_menu("143507");
    menu.strings = gallery::strings();
    menu.fixed = Some(("143507".into(), Civil { year: 2026, month: 12, day: 16 }, 120, false));
    let mut shot = |menu: &mut TimeMenu, limit: i32, state: &str| gallery::save_window(menu, &mut ui, limit, "time", state);
    shot(&mut menu, gallery::MAIN, "main");
    shot(&mut menu, gallery::SCREENPAD, "main-screenpad");
    menu.hover = Some(3);
    shot(&mut menu, gallery::MAIN, "gear");
    menu.hover = None;
    menu.status = "Last sync: Sync requested".into();
    menu.status_of = StatusOf::Sync;
    shot(&mut menu, gallery::MAIN, "main-synced");
    menu.status = "Time zone: Asia/Tbilisi".into();
    menu.status_of = StatusOf::Zone;
    menu.page = Page::Zones;
    shot(&mut menu, gallery::MAIN, "zones-status");
    menu.status_of = StatusOf::Idle;
    menu.hover = Some(2);
    shot(&mut menu, gallery::MAIN, "zones-hover");
    shot(&mut menu, gallery::SCREENPAD, "zones-screenpad");
}

#[test]
#[ignore = "gallery"]
fn gallery_diablo() {
    use crate::wayland::gallery;
    let mut menu = picture_menu("143507");
    menu.face = Some(ClockFace::load(&ClockStyle {
        font: PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/Diablo.ttf")),
        face: FaceStyle::Diablo, text_scale: 1.0, foreground: "#dfe8ee".into(), light: "#48daf9".into(), dpi: SECONDS_DPI,
    }).expect("Diablo face"));
    menu.strings = gallery::strings();
    gallery::save_window(&mut menu, &mut gallery::ui(), gallery::MAIN, "time", "diablo");
}
