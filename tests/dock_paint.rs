#![allow(clippy::expect_used, clippy::unwrap_used)]
//! Step 3.2: the dock item paints what `org.sky.panel.dock main.qml:130-171` paints. A test icon theme (a red 48 px SVG square) stands in
//! for the owner's; the numbers are the QML's: slot 44 x 44 at x = right edge - 44 * (n + 1), y = 2, icon scale 1.16, opacity 0.62 / 1.0,
//! launcher icons 0.8, bar 30 / 42 x 3 at the bottom, attention mark 6 x 3 five above it.

mod common;
use std::path::PathBuf;
use std::rc::Rc;

use sky_panel::data::tasks::{Child, TopRow};
use sky_panel::data::unity::{Event as UnityEvent, Properties as UnityProperties, State as UnityState};
use sky_panel::items::dock::{DockColours, DockFeed, DockItem, DockResources, Geometry, Settings};
use sky_panel::items::{Feed, Item};
use sky_panel::items::telegram::{Hint, TelegramArt};
use sky_panel::theme::Rgb;
use sky_panel::layout::{self, Params, Rect, TrayWidths};
use sky_panel::render::frame::IRect;
use sky_panel::render::icons::IconThemes;
use sky_panel::render::vector::gpu::View;
use sky_panel::wayland::input::HitTable;
use tiny_skia::{Color, Pixmap};

fn theme_dir() -> common::scratch::ScratchDir {
    let dir = common::scratch::ScratchDir::new("tests-dock-paint-23");
    let apps = dir.join("hicolor/scalable/apps");
    std::fs::create_dir_all(&apps).expect("mkdir");
    std::fs::write(dir.join("hicolor/index.theme"), "[Icon Theme]\nName=hicolor\nDirectories=scalable/apps\n\n[scalable/apps]\nSize=48\nMinSize=8\nMaxSize=512\nType=Scalable\n").expect("index");
    std::fs::write(apps.join("foo.svg"), r##"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="48"><rect width="48" height="48" fill="#ff0000"/></svg>"##).expect("svg");
    dir
}

fn row(index: usize, kind: &str, app: &str) -> TopRow {
    TopRow {
        index,
        key: format!("k{index}"),
        app_id: app.into(),
        app_name: app.into(),
        launcher_url: format!("applications:{app}.desktop"),
        is_window: kind == "window" || kind == "group",
        is_launcher: kind == "launcher",
        is_startup: false,
        is_group_parent: kind == "group",
        demanding: false,
        active: false,
        minimized: false,
        title: app.into(),
        icon: Some("foo".into()),
        desktops: vec![],
        child_count: if kind == "group" { 2 } else { 0 },
        children: if kind == "group" {
            (0..2).map(|c| Child { key: format!("c{c}"), uuid: format!("{c}"), title: "t".into(), icon: None, active: false, minimized: false, demanding: false, desktops: vec![] }).collect()
        } else {
            vec![]
        },
        uuid: format!("{index}"),
        pinned: false,
    }
}

fn item(rows: Vec<TopRow>) -> (DockItem, common::scratch::ScratchDir) {
    let dir = theme_dir();
    let res = Rc::new(DockResources::new(IconThemes::with_bases(vec![dir.path().to_path_buf()]), vec!["hicolor".into()], DockColours::from_theme(r##"{"light":"#48daf9","muted":"#5b6b76"}"##), None));
    let shown = rows.len();
    let mut it = DockItem::new(Geometry { dock: Rect { x: 100.0, y: 4.0, w: 300.0, h: 39.0 }, view: View::Uniform(1.0), dpr: 1.0, size: (600, 47) }, Settings::new(1.0), res, Some("Virtual-0".into()), shown);
    let mut feed = DockFeed::default();
    feed.views.insert("Virtual-0".into(), rows);
    it.feed(&Feed::Dock(Box::new(feed)), 0);
    (it, dir)
}

fn canvas(it: &mut DockItem) -> Pixmap {
    let mut c = Pixmap::new(600, 47).expect("pixmap");
    c.fill(Color::BLACK);
    it.paint_dynamic(&mut c, IRect::new(0, 0, 600, 47));
    c
}

fn px(c: &Pixmap, x: u32, y: u32) -> [u8; 4] {
    let p = c.pixel(x, y).expect("in range");
    [p.red(), p.green(), p.blue(), p.alpha()]
}

fn unity_update(state: &mut UnityState, id: &str, properties: UnityProperties) {
    state.apply(UnityEvent::Update { desktop_id: id.into(), sender: ":1.5".into(), properties });
}

#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
fn firefox_badge_progress_and_sender_exit_damage_only_its_slot() {
    let dir = theme_dir();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../setup");
    let art = TelegramArt::load(&root.join("desktop/share/panel-icons"), Rgb(0x0d, 0x8e, 0xcb), root.join("desktop/share/fonts/consolab.ttf"), Hint::Light).map(Rc::new).expect("badge art");
    let res = Rc::new(DockResources::new(IconThemes::with_bases(vec![dir.path().to_path_buf()]), vec!["hicolor".into()], DockColours::from_theme(r##"{"light":"#48daf9","muted":"#5b6b76"}"##), Some(art)));
    let mut it = DockItem::new(Geometry { dock: Rect { x: 100.0, y: 4.0, w: 300.0, h: 39.0 }, view: View::Uniform(1.0), dpr: 1.0, size: (600, 47) }, Settings::new(1.0), res, Some("Virtual-0".into()), 2);
    let mut dock = DockFeed::default();
    dock.views.insert("Virtual-0".into(), vec![row(0, "launcher", "kitty"), row(1, "launcher", "firefox")]);
    it.feed(&Feed::Dock(Box::new(dock)), 0);
    let base = canvas(&mut it);
    let mut unity = UnityState::new();
    unity_update(&mut unity, "firefox.desktop", UnityProperties { count: Some(3), count_visible: Some(true), ..UnityProperties::default() });
    assert_eq!(it.feed(&Feed::Unity(Box::new(unity.clone())), 0), Some(IRect::covering(312.0, 2.0, 44.0, 44.0, 1.0)));
    let badge = canvas(&mut it);
    assert!((312..356).any(|x| (2..20).any(|y| { let p = px(&badge, x, y); p[2] > p[0] + 30 && p != px(&base, x, y) })), "the Firefox slot has a cyan badge");
    unity_update(&mut unity, "firefox.desktop", UnityProperties { count_visible: Some(false), ..UnityProperties::default() });
    it.feed(&Feed::Unity(Box::new(unity.clone())), 0);
    assert_eq!(canvas(&mut it).data(), base.data(), "hidden count removes the pill");
    unity_update(&mut unity, "firefox.desktop", UnityProperties { progress: Some(0.5), progress_visible: Some(true), ..UnityProperties::default() });
    it.feed(&Feed::Unity(Box::new(unity.clone())), 0);
    let half = canvas(&mut it);
    assert!(px(&half, 322, 44)[1] > px(&half, 344, 44)[1], "left half is accent; right half is dim track");
    unity.apply(UnityEvent::SenderGone { sender: ":1.5".into() });
    assert_eq!(it.feed(&Feed::Unity(Box::new(unity)), 0), Some(IRect::covering(312.0, 2.0, 44.0, 44.0, 1.0)));
    assert_eq!(canvas(&mut it).data(), base.data(), "sender exit clears the progress");
}

fn near(a: u8, want: f64, tol: f64, what: &str) {
    assert!((f64::from(a) - want).abs() <= tol, "{what}: {a} vs {want}");
}

/// The bounding box of the pixels that are reddish (the icon) inside slot columns `x0..x1`.
fn red_bbox(c: &Pixmap, x0: u32, x1: u32) -> (u32, u32, u32, u32) {
    let (mut bx0, mut by0, mut bx1, mut by1) = (u32::MAX, u32::MAX, 0, 0);
    for y in 0..47 {
        for x in x0..x1 {
            let p = px(c, x, y);
            if p[0] > 40 && p[1] < 20 && p[2] < 20 {
                bx0 = bx0.min(x);
                by0 = by0.min(y);
                bx1 = bx1.max(x);
                by1 = by1.max(y);
            }
        }
    }
    (bx0, by0, bx1, by1)
}

// parity: DCK-009 DCK-010: icon 44 box scaled 1.16 about the slot centre, launcher rows at 0.8, the dock at 0.62 until hovered
#[test]
fn the_icon_is_scaled_about_the_slot_centre_dimmed_and_lit_by_the_pointer() {
    let (mut it, _dir) = item(vec![row(0, "launcher", "a"), row(1, "launcher", "b")]);
    let c = canvas(&mut it);
    // slot 0 (rightmost): x 356..400, y 2..46; the 48 px square is drawn at the rounded 32 px size (Kirigami) and scaled 1.16: 37 px
    let (x0, y0, x1, y1) = red_bbox(&c, 356, 400);
    assert!((36..=39).contains(&(x1 - x0 + 1)) && (36..=39).contains(&(y1 - y0 + 1)), "scaled icon box {x0},{y0}..{x1},{y1}");
    assert!(((x0 + x1) as i32 - 2 * 378).abs() <= 1 && ((y0 + y1) as i32 - 2 * 24).abs() <= 1, "centred at 378,24");
    near(px(&c, 378, 24)[0], 255.0 * 0.62 * 0.8, 3.0, "launcher icon unlit");
    // slot 1 is 44 px to the left
    near(px(&c, 334, 24)[0], 255.0 * 0.62 * 0.8, 3.0, "second slot");
    // the pointer enters the second cell from the left (cells are listed left to right)
    let lit = it.set_lit_cell(0, true);
    assert!(lit.is_some());
    let c = canvas(&mut it);
    near(px(&c, 334, 24)[0], 255.0 * 0.8, 3.0, "lit launcher icon");
    near(px(&c, 378, 24)[0], 255.0 * 0.62 * 0.8, 3.0, "the other one stays dim");
    assert!(it.set_lit_cell(0, true).is_none(), "no change, no damage");
    assert!(it.set_lit_cell(0, false).is_some());
}

// parity: DCK-010: an open list lights its slot
#[test]
fn an_open_list_or_menu_lights_its_slot() {
    let (mut it, _dir) = item(vec![row(0, "window", "a")]);
    near(px(&canvas(&mut it), 378, 24)[0], 255.0 * 0.62, 3.0, "unlit window icon");
    assert!(it.set_open(Some("k0".into())).is_some());
    near(px(&canvas(&mut it), 378, 24)[0], 255.0, 3.0, "list open");
    assert!(it.set_open(None).is_some());
}

// parity: DCK-011: one bar: 30 muted, 42 light when active; two windows: the gradient strip at its right end
#[test]
fn the_bar_is_30_wide_muted_or_42_wide_light_when_active_with_a_strip_for_two_windows() {
    let (mut it, _dir) = item(vec![row(0, "window", "a"), row(1, "group", "b")]);
    let c = canvas(&mut it);
    // slot 0: bar y 43..46, 30 wide, x 356 + 22 - 15 = 363..393; muted 5b6b76 at 0.62
    near(px(&c, 378, 44)[0], 91.0 * 0.62, 3.0, "muted bar, red");
    near(px(&c, 378, 44)[2], 118.0 * 0.62, 3.0, "muted bar, blue");
    assert_eq!(px(&c, 361, 44)[2], 0, "left of the bar");
    assert_eq!(px(&c, 395, 44)[2], 0, "right of the bar");
    // slot 1 is a group of two windows: the strip makes the right end darker, the middle is the plain colour
    let middle = px(&c, 334, 44)[2];
    let end = px(&c, 348, 44)[2];
    near(middle, 118.0 * 0.62, 3.0, "plain part of the bar of the group");
    assert!(end + 8 < middle, "gradient strip darkens the right end: {end} vs {middle}");
    // the active window row: a 42 wide light bar
    let mut active = row(0, "window", "a");
    active.active = true;
    let (mut it, dir2) = item(vec![active]);
    let c = canvas(&mut it);
    near(px(&c, 378, 44)[1], 218.0 * 0.62, 3.0, "light bar, green");
    near(px(&c, 358, 44)[1], 218.0 * 0.62, 3.0, "42 wide: 356 + 22 - 21 = 357..399");
    assert_eq!(px(&c, 355, 44)[1], 0);
    let _ = std::fs::remove_dir_all(dir2);
}

// parity: DCK-012: the attention mark is 6 x 3 and sits 5 above the bottom
#[test]
fn a_demanding_window_gets_the_attention_mark() {
    let mut urgent = row(0, "window", "a");
    urgent.demanding = true;
    let (mut it, _dir) = item(vec![urgent]);
    let c = canvas(&mut it);
    // y = 2 + 44 - 5 - 3 = 38..41, x = 356 + 22 - 3 = 375..381, COLOUR_LIGHT at 0.62 (over the red icon: only the light's green and blue count)
    assert!(px(&c, 378, 39)[1] > 100, "mark: {:?}", px(&c, 378, 39));
    near(px(&c, 378, 39)[2], 249.0 * 0.62, 4.0, "mark blue");
    assert_eq!(px(&c, 373, 39)[2], 0, "left of the mark");
}

// parity: DCK-004 DCK-005: a hidden slot (Telegram) and a folded one take no room and draw nothing
#[test]
fn hidden_and_folded_slots_take_no_room() {
    let mut tg = row(0, "window", "org.telegram.desktop");
    tg.launcher_url = "applications:org.telegram.desktop.desktop".into();
    let mut urgent = row(2, "window", "a");
    urgent.demanding = true;
    let (mut it, _dir) = item(vec![tg, row(1, "window", "a"), urgent]);
    assert_eq!(it.shown(), 1, "telegram hidden, the urgent window folded onto its app's slot");
    let c = canvas(&mut it);
    near(px(&c, 378, 24)[0], 255.0 * 0.62, 3.0, "the one shown slot is the rightmost");
    assert_eq!(px(&c, 334, 24), [0, 0, 0, 255], "nothing left of it");
    // two windows on the slot now: the plain one and the folded urgent one
    assert_eq!(it.states().iter().find(|s| s.row == 1).map(|s| s.window_count), Some(2));
}

// parity: DCK-022: the row count the layout was made for decides whether the panel needs a new layout
#[test]
fn a_changed_slot_count_asks_for_a_new_layout() {
    let (mut it, _dir) = item(vec![row(0, "launcher", "a")]);
    assert!(!it.needs_relayout());
    let mut feed = DockFeed::default();
    feed.views.insert("Virtual-0".into(), vec![row(0, "launcher", "a"), row(1, "launcher", "b")]);
    assert!(it.feed(&Feed::Dock(Box::new(feed)), 0).is_some());
    assert!(it.needs_relayout());
    // another output's rows are none of this panel's business
    let mut other = DockFeed::default();
    other.views.insert("Virtual-9".into(), vec![]);
    other.views.insert("Virtual-0".into(), vec![row(0, "launcher", "a"), row(1, "launcher", "b")]);
    assert!(it.feed(&Feed::Dock(Box::new(other)), 0).is_none(), "same rows: no damage");
}

/// The icon a program is drawn as stands in the middle of the program's own mouse area, whatever the size of the dock.
#[test]
fn every_icon_is_drawn_in_its_own_mouse_area_at_every_size() {
    let (width, height) = (1200u32, 47u32);
    let theme = sky_panel::settings::pyvalue::Value::Object(Vec::new());
    let mut items = sky_panel::settings::effective(&sky_panel::settings::Config::defaults(), &theme, &sky_panel::settings::DesktopDirs { dirs: vec![] }).expect("effective");
    items.retain(|i| i.kind == "dock");
    for scale in [0.75, 1.0, 1.15, 1.5] {
        for count in [4, 8] {
            let settings = Settings::new(scale);
            let params = Params { window_width: f64::from(width), trays: TrayWidths::default(), no_trays: false, dock_row: settings.row(count), picture: &|_| None, fallback_width: &|_| 0.0, strip_cells: 6, sni_icon_size: 44.0 };
            let laid = layout::layout(&items, &params);
            let table = HitTable::from_layout(&laid.slots);
            assert_eq!(table.areas.len(), count, "x{scale}: an area for each program");
            for program in 0..count {
                let dir = theme_dir();
                let res = Rc::new(DockResources::new(IconThemes::with_bases(vec![dir.path().to_path_buf()]), vec!["hicolor".into()], DockColours::from_theme("{}"), None));
                let geometry = Geometry { dock: laid.slots[0].rect, view: View::Uniform(1.0), dpr: 1.0, size: (width, height) };
                let mut it = DockItem::new(geometry, settings.clone(), res, Some("Virtual-0".into()), count);
                // only this program has an icon the theme knows
                let rows = (0..count).map(|n| TopRow { icon: (n == program).then(|| "foo".to_string()), ..row(n, "launcher", &format!("app{n}")) }).collect();
                let mut feed = DockFeed::default();
                feed.views.insert("Virtual-0".into(), rows);
                it.feed(&Feed::Dock(Box::new(feed)), 0);
                let mut c = Pixmap::new(width, height).expect("pixmap");
                c.fill(Color::BLACK);
                it.paint_dynamic(&mut c, IRect::new(0, 0, width as i32, height as i32));
                let (x0, _, x1, _) = red_bbox(&c, 0, width);
                // the first program is the rightmost
                let area = &table.areas[count - 1 - program];
                let (drawn, middle) = (f64::from(x0 + x1 + 1) / 2.0, area.rect.x + area.rect.w / 2.0);
                assert!((drawn - middle).abs() <= 1.0, "x{scale}, program {program} of {count}: drawn around {drawn}, its area {:?}", area.rect);
                assert_eq!(table.at((drawn, 23.0)), Some(count - 1 - program));
                assert_eq!(it.slot_rects()[count - 1 - program].rect, area.rect, "x{scale}, program {program} of {count}");
            }
        }
    }
}
