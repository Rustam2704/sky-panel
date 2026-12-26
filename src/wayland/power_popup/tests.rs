use super::*;
use std::collections::BTreeMap;
use crate::data::power_menu::{Display, Mode, Touchscreen};
use crate::data::screens::OutputFacts;
use crate::render::menu_icons::{Badge, Glyph};
use crate::wayland::kit::{Plate, RowIcon};

fn facts(name: &str, description: &str, mm: (i32, i32), position: (i32, i32), size: (i32, i32)) -> OutputFacts {
    OutputFacts { name: name.into(), description: description.into(), physical_mm: mm, position, size }
}
/// The owner's screens: the main one on top, the ScreenPad below it (switched off), a monitor to the right.
fn owner_facts() -> Vec<OutputFacts> {
    vec![
        facts("eDP-1", "Built-in Screen", (344, 194), (0, 0), (1920, 1080)),
        facts("DP-1", "BOE ScreenPad", (344, 194), (0, 1080), (0, 0)),
        facts("DP-2", "Hewlett Packard HP E222", (476, 268), (1920, 0), (1920, 1080)),
    ]
}
fn display(name: &str, label: &str, internal: bool) -> Display { Display { name: name.into(), label: label.into(), internal, brightness: 50, max: 100 } }
fn touch(device: &str, output: &str) -> Touchscreen { Touchscreen { device: device.into(), output: output.into(), on: true } }
/// The owner's menu: three displays (the main screen, the ScreenPad's own backlight, the monitor), two touchscreens (the main screen's and the ScreenPad's).
fn owner_menu() -> PowerMenu {
    let mut menu = menu(0, None);
    menu.snapshot.displays = vec![
        display("display0", "Built-in Screen", true), display("backlight:asus_screenpad", "ScreenPad", true), display("display5", "Hewlett Packard HP E222", false),
    ];
    menu.snapshot.touchscreens = vec![touch("event8", "eDP-1"), touch("event14", "DP-1")];
    menu.facts = owner_facts();
    menu.screenpad = true;
    menu
}
fn icons_of(menu: &PowerMenu) -> Vec<RowIcon> {
    menu.scene().items.iter().filter_map(|i| if let scene::Draw::BrightnessIcon(icon) = &i.draw { Some(icon.clone()) } else { None }).collect()
}
fn switches(menu: &PowerMenu) -> Vec<(String, RowIcon)> {
    menu.scene().items.iter().filter_map(|i| if let scene::Draw::Switch { icon, .. } = &i.draw { Some((i.hint.clone().expect("a picture button has a name").0, icon.clone())) } else { None }).collect()
}
/// The names the brightness sliders give under the pointer.
fn slider_names(menu: &PowerMenu) -> Vec<String> {
    menu.scene().items.iter().filter(|i| matches!(i.draw, scene::Draw::Slider { .. })).map(|i| i.hint.clone().expect("name").0).collect()
}
fn icon(auto: Glyph, badge: Option<Badge>) -> RowIcon { RowIcon { chosen: None, auto, badge, off: false } }

fn sample(displays: usize, touchscreen: Option<bool>) -> PowerSnapshot {
    PowerSnapshot {
        displays: (0..displays).map(|i| Display { name: format!("display{i}"), label: format!("Display {i}"), internal: i == 0, brightness: 50, max: 100 }).collect(),
        touchpad: Some(true),
        touchscreens: touchscreen.map(|on| Touchscreen { device: "event8".into(), output: "eDP-1".into(), on }).into_iter().collect(),
        ..PowerSnapshot::default()
    }
}
fn two_screens(main: bool, pad: bool) -> PowerMenu {
    let mut menu = menu(2, Some(main));
    menu.snapshot.touchscreens.push(Touchscreen { device: "event14".into(), output: "DP-1".into(), on: pad });
    menu.facts = owner_facts();
    menu.screenpad = true;
    menu
}
fn menu(displays: usize, touchscreen: Option<bool>) -> PowerMenu {
    let mut menu = PowerMenu { snapshot: sample(displays, touchscreen), ..PowerMenu::default() };
    menu.opened();
    menu
}
fn slider(name: &str) -> Hit { Hit::Slider(name.into()) }
fn click(menu: &mut PowerMenu, hit: Hit) {
    let r = menu.scene().rect(&hit).expect("hit rectangle");
    let pos = (r.0 + r.2 / 2.0, r.1 + r.3 / 2.0);
    menu.input(Ev::Button { button: Button::Left, down: true, pos });
    menu.input(Ev::Button { button: Button::Left, down: false, pos });
}

#[test]
fn layout_and_names() {
    // owner 18.12: two sliders in a row, the four modes in one, the touch surfaces under them
    let one = menu(1, Some(true)).scene();
    assert_eq!(one.height, 216);
    assert_eq!(one.rect(&Hit::Gear), Some((398.0, 16.0, 32.0, 32.0)), "the settings button is in the header, its glyph ends at width - PAD");
    assert_eq!(one.rect(&slider("display0")), Some((40.0, 62.0, 170.0, 36.0)));
    for (i, mode) in [Mode::Performance, Mode::Balanced, Mode::PowerSaver, Mode::Auto].into_iter().enumerate() {
        assert_eq!(one.rect(&Hit::Mode(mode)), Some((16.0 + 104.0 * i as f64, 112.0, 96.0, 40.0)));
    }
    assert_eq!(one.rect(&Hit::Touchpad), Some((16.0, 160.0, 96.0, 40.0)));
    assert_eq!(one.rect(&Hit::Touchscreen("event8".into())), Some((120.0, 160.0, 96.0, 40.0)));
    let names: Vec<_> = scene::MODES.iter().map(|m| one.hint(&Hit::Mode(m.0)).expect("hint").title).collect();
    assert_eq!(names, ["Turbo", "Balance", "Eco", "Auto"]);
    let two = menu(2, Some(true)).scene();
    assert_eq!(two.height, one.height, "the second slider stands beside the first");
    assert_eq!(two.rect(&slider("display1")), Some((254.0, 62.0, 170.0, 36.0)));
    let three = menu(3, Some(true)).scene();
    assert_eq!(three.height, 256);
    assert_eq!(three.rect(&slider("display2")), Some((40.0, 102.0, 170.0, 36.0)));
    assert_eq!(menu(1, None).scene().height, 216, "the touchpad alone still has its row");
}

#[test]
fn input_lock_stands_before_touchpad_and_follows_the_state() {
    let mut menu = menu(1, Some(true));
    let without = menu.scene();
    assert_eq!(without.rect(&Hit::InputLock), None);
    assert_eq!(without.rect(&Hit::Touchpad), Some((16.0, 160.0, 96.0, 40.0)));
    menu.snapshot.input_lock = Some(false);
    let unlocked = menu.scene();
    assert_eq!(unlocked.rect(&Hit::InputLock), Some((16.0, 160.0, 96.0, 40.0)));
    assert_eq!(unlocked.rect(&Hit::Touchpad), Some((120.0, 160.0, 96.0, 40.0)));
    let item = unlocked.items.iter().find(|item| item.hit == Some(Hit::InputLock)).expect("lock button");
    assert!(matches!(&item.draw, scene::Draw::Switch { on: false, icon } if icon.auto == Glyph::InputLock));
    assert_eq!(unlocked.hint(&Hit::InputLock).expect("hint").title, menu.strings.t("power.input_lock"));
    menu.snapshot.input_lock = Some(true);
    let locked = menu.scene();
    assert!(matches!(locked.items.iter().find(|item| item.hit == Some(Hit::InputLock)).map(|item| &item.draw), Some(scene::Draw::Switch { on: true, .. })));
}

#[test]
fn input_lock_press_requests_the_other_state_without_a_warning() {
    let mut menu = menu(1, Some(true));
    assert!(scene::inputs(&menu.snapshot).iter().all(|(hit, _)| *hit != Hit::InputLock));
    menu.snapshot.input_lock = Some(false);
    click(&mut menu, Hit::InputLock);
    assert_eq!(menu.sent, [PowerCommand::SetInputLock(true)]);
    assert_eq!(menu.snapshot.input_lock, Some(false));
    assert_eq!(menu.warning, None);
    menu.snapshot.input_lock = Some(true);
    click(&mut menu, Hit::InputLock);
    assert_eq!(menu.sent, [PowerCommand::SetInputLock(true), PowerCommand::SetInputLock(false)]);
    assert_eq!(menu.snapshot.input_lock, Some(true));
    assert_eq!(menu.warning, None);
}

// owner 16.12: the charge is the one big value of the menu, the state and the health are its caption
#[test]
fn the_header_is_the_charge() {
    use crate::data::power_menu::{Battery, BatteryStatus};
    let header = |battery: Option<Battery>| {
        let mut menu = menu(1, Some(true));
        menu.snapshot.battery = battery;
        menu.scene().items.iter().find_map(|i| if let scene::Draw::Header { value, caption, .. } = &i.draw { Some((value.clone(), caption.clone())) } else { None }).expect("header")
    };
    assert_eq!(header(Some(Battery { percent: Some(78), status: BatteryStatus::Discharging, health: Some(91) })), ("78 %".to_string(), "discharging · health 91%".to_string()));
    assert_eq!(header(Some(Battery { percent: Some(100), status: BatteryStatus::Full, health: None })), ("100 %".to_string(), "fully charged".to_string()));
    assert_eq!(header(None), ("No battery".to_string(), String::new()));
}

#[test]
fn modes_and_switch_warning() {
    let mut menu = menu(1, Some(true));
    click(&mut menu, Hit::Mode(Mode::Performance));
    assert_eq!(menu.sent, [PowerCommand::SetMode(Mode::Performance)]);
    // a mode picked while the last pick is still being applied is sent as well: the menu does not wait for TLP
    menu.snapshot.mode_busy = true;
    click(&mut menu, Hit::Mode(Mode::Balanced));
    assert_eq!(menu.sent, [PowerCommand::SetMode(Mode::Performance), PowerCommand::SetMode(Mode::Balanced)]);
    menu.snapshot.mode_busy = false;
    click(&mut menu, Hit::Touchpad);
    assert_eq!(menu.sent.last(), Some(&PowerCommand::SetTouchpad(false)));

    let mut warned = self::menu(1, Some(false));
    click(&mut warned, Hit::Touchpad);
    assert_eq!(warned.warning, Some(Hit::Touchpad));
    assert_eq!(warned.scene().height, 216 - 48 + 14 + 80, "the confirmation is as high as its own content");
    assert!(warned.sent.is_empty());
    click(&mut warned, Hit::Cancel);
    assert!(warned.sent.is_empty());
    click(&mut warned, Hit::Touchpad);
    click(&mut warned, Hit::TurnOff);
    assert_eq!(warned.sent, [PowerCommand::SetTouchpad(false)]);
    assert_eq!(warned.warning, None);
}

// owner 16.12: two touchscreens, a switch each, named by their screen; the warning comes only for the last input still on
#[test]
fn two_touchscreens_switch_apart() {
    let mut menu = two_screens(true, true);
    let labels: Vec<_> = switches(&menu).into_iter().map(|s| s.0).collect();
    assert_eq!(labels, ["Touchpad", "Main screen", "ScreenPad"]);
    assert_eq!(menu.scene().height, 216, "three buttons in the one row");
    click(&mut menu, Hit::Touchscreen("event14".into()));
    assert_eq!(menu.sent, [PowerCommand::SetTouchscreen { device: "event14".into(), on: false }]);
    assert!(menu.snapshot.touchscreens[0].on && !menu.snapshot.touchscreens[1].on);
    click(&mut menu, Hit::Touchpad);
    assert_eq!(menu.warning, None, "the main touchscreen is still on");
    menu.snapshot.touchpad = Some(false);
    click(&mut menu, Hit::Touchscreen("event8".into()));
    assert_eq!(menu.warning, Some(Hit::Touchscreen("event8".into())), "the last input still on");
    click(&mut menu, Hit::TurnOff);
    assert_eq!(menu.sent.last(), Some(&PowerCommand::SetTouchscreen { device: "event8".into(), on: false }));
    let mut one = self::menu(1, Some(true));
    one.facts = owner_facts();
    assert_eq!(switches(&one)[1], ("Touchscreen".to_string(), icon(Glyph::Upper, Some(Badge::Touch))), "one touchscreen keeps the plain name; the picture still shows its screen");
}

// owner 26.11: on battery Auto runs Eco (TLP_PROFILE_BAT=SAV); owner 18.12: the Auto button shows the mode it picked, that
// mode's button is ringed; owner 23.12: a tap on Eco picks it by hand, though it runs already
#[test]
fn auto_marks_the_profile_tlp_runs() {
    let mut menu = menu(1, Some(true));
    menu.snapshot.active = Some(Mode::PowerSaver);
    let marks = |menu: &PowerMenu| -> Vec<(Mode, Plate, Option<Glyph>)> { menu.scene().items.iter().filter_map(|item| match (&item.draw, &item.hit) {
        (scene::Draw::Mode { plate, runs, .. }, Some(Hit::Mode(mode))) => Some((*mode, *plate, runs.as_ref().map(|icon| icon.auto))),
        _ => None,
    }).collect() };
    let off = |mode| (mode, Plate::Off, None);
    assert_eq!(marks(&menu), [off(Mode::Performance), off(Mode::Balanced), (Mode::PowerSaver, Plate::Runs, None), (Mode::Auto, Plate::On, Some(Glyph::GlassEco))]);
    assert_eq!(menu.scene().hint(&Hit::Mode(Mode::Auto)).expect("hint").title, "Auto → Eco");
    let picks = [Mode::Auto, Mode::PowerSaver, Mode::Balanced];
    for mode in picks { click(&mut menu, Hit::Mode(mode)); }
    assert_eq!(menu.sent, picks.map(PowerCommand::SetMode));
    // a mode set by hand runs as itself: one chosen row, nothing after it
    menu.snapshot.mode = Mode::Balanced;
    menu.snapshot.active = Some(Mode::Balanced);
    assert_eq!(marks(&menu), [off(Mode::Performance), (Mode::Balanced, Plate::On, None), off(Mode::PowerSaver), off(Mode::Auto)]);
    // Auto that runs as Auto (the profile is not known yet) says nothing
    menu.snapshot.mode = Mode::Auto;
    menu.snapshot.active = None;
    assert_eq!(marks(&menu)[3], (Mode::Auto, Plate::On, None));
}

#[test]
fn drag_and_keyboard() {
    let mut menu = menu(1, Some(true));
    let y = 80.0;
    menu.input(Ev::Button { button: Button::Left, down: true, pos: (55.0, y) });
    // the dark end of a display is 0.0 %: KWin keeps the screen lit there (owner 25.12: 1 % was not dark enough)
    assert_eq!(menu.sent.last(), Some(&PowerCommand::SetBrightness { display: "display0".into(), raw: 0 }));
    menu.input(Ev::Motion((160.0, y)));
    assert_eq!(menu.sent.last(), Some(&PowerCommand::SetBrightness { display: "display0".into(), raw: 100 }));
    menu.snapshot.displays[0].brightness = 3;
    assert!(matches!(menu.scene().items.iter().find(|i| i.hit == Some(slider("display0"))).map(|i| &i.draw), Some(scene::Draw::Slider { level: 1001, steps: 1001, .. })));
    menu.input(Ev::Button { button: Button::Left, down: false, pos: (160.0, y) });
    assert_eq!(menu.dragging, None);
    menu.snapshot.displays[0].brightness = 50;
    menu.key(MenuKey::Tab);
    assert_eq!(menu.focus, Some(slider("display0")));
    menu.key(MenuKey::Right);
    assert_eq!(menu.sent.last(), Some(&PowerCommand::SetBrightness { display: "display0".into(), raw: 51 }));
    menu.key(MenuKey::Left);
    assert_eq!(menu.sent.last(), Some(&PowerCommand::SetBrightness { display: "display0".into(), raw: 50 }));
    for _ in 0..5 { menu.key(MenuKey::Tab); }
    assert_eq!(menu.focus, Some(Hit::Touchpad));
    menu.key(MenuKey::Space);
    assert_eq!(menu.sent.last(), Some(&PowerCommand::SetTouchpad(false)));
    assert!(matches!(menu.key(MenuKey::Escape).1, After::Close));
}

#[test]
fn a_changed_height_resizes_the_open_window() {
    let mut menu = menu(1, Some(true));
    let before = menu.size_now();
    menu.snapshot = sample(3, Some(true));
    assert_ne!(menu.size_now(), before);
    // the open shell follows the body's size (reposition) instead of closing the menu
    assert!(menu.follows_size());
    assert_eq!(menu.refresh(), Refresh::Same, "no worker: nothing new");
}

// owner 18.12: the lower screen had two sliders, its backlight and KWin's dimming of its picture ("BOE"); the backlight stays and
// goes by its raw values down to 1, and moving it lifts the dimming that has no slider any more
#[test]
fn the_lower_screen_has_one_slider_in_raw_steps() {
    let mut menu = owner_menu();
    menu.facts[1].description = "BOE".into();
    menu.snapshot.displays[1].max = 255;
    menu.snapshot.displays[1].brightness = 3;
    menu.snapshot.displays.push(Display { name: "display3".into(), label: "BOE".into(), internal: false, brightness: 100, max: 10000 });
    assert_eq!(slider_names(&menu), ["Main screen", "ScreenPad", "Hewlett Packard HP E222"]);
    assert_eq!(menu.scene().rect(&slider("display3")), None);
    assert_eq!(menu.scene().height, 256);
    assert!(menu.set_slider("backlight:asus_screenpad", 1));
    let pad = |raw| PowerCommand::SetBrightness { display: "backlight:asus_screenpad".into(), raw };
    assert_eq!(menu.sent, [pad(1), PowerCommand::SetBrightness { display: "display3".into(), raw: 10000 }]);
    assert!(!menu.set_slider("backlight:asus_screenpad", 0), "never 0: the touchscreen dies with it");
    assert!(menu.set_slider("backlight:asus_screenpad", 255));
    assert_eq!(menu.sent[2..], [pad(255)], "the dimming is lifted once");
    menu.snapshot.displays[3].brightness = 5000;
    assert!(menu.set_slider("backlight:asus_screenpad", 255), "full, and the picture is dimmed: a push against the end lifts it");
    assert_eq!(menu.sent.last(), Some(&PowerCommand::SetBrightness { display: "display3".into(), raw: 10000 }));
    assert!(!menu.set_slider("backlight:asus_screenpad", 255));
    // without a backlight of its own the screen keeps KWin's slider
    let mut plain = menu;
    plain.screenpad = false;
    plain.snapshot.displays.remove(1);
    assert_eq!(slider_names(&plain), ["Main screen", "Hewlett Packard HP E222", "BOE"]);
}

// owner 16.12: the confirmation names the device first, the red explanation is under it, the buttons are their text wide,
// the one that ends something is at the right edge
#[test]
fn the_confirmation_names_the_device_and_keeps_the_right_edge() {
    use crate::wayland::kit::scale::{BUTTON, GROUP, PAD};
    let mut menu = self::menu(1, Some(false));
    menu.buttons = [90.0, 70.0];
    click(&mut menu, Hit::Touchpad);
    let scene = menu.scene();
    let title = scene.items.iter().find_map(|i| if let scene::Draw::Title { text } = &i.draw { Some((text.clone(), i.rect)) } else { None }).expect("title");
    assert_eq!(title.0, "Touchpad");
    let warning = scene.items.iter().find(|i| matches!(i.draw, scene::Draw::Label { danger: true, .. })).expect("explanation");
    assert_eq!(warning.rect.1, title.1.1 + title.1.3, "the explanation is right under the name");
    let turn_off = scene.rect(&Hit::TurnOff).expect("turn off");
    let cancel = scene.rect(&Hit::Cancel).expect("cancel");
    assert_eq!(turn_off.2, 90.0);
    assert_eq!(cancel.2, 70.0);
    assert_eq!(turn_off.0 + turn_off.2, f64::from(scene::WIDTH) - PAD);
    assert!(cancel.0 + cancel.2 < turn_off.0);
    assert_eq!(turn_off.1, warning.rect.1 + warning.rect.3 + GROUP);
    assert_eq!(turn_off.3, BUTTON);
    assert!(scene.items.iter().filter(|i| matches!(i.draw, scene::Draw::Switch { .. })).count() == 0, "the confirmation takes the switches' place");
}

// owner 17.12: the pictures say which screen is which, so the rows carry no caption; the touch rows are named by their screen
#[test]
fn the_owners_screens_get_their_pictures_and_names() {
    let menu = owner_menu();
    assert_eq!(icons_of(&menu), [icon(Glyph::Upper, Some(Badge::Sun)), icon(Glyph::Lower, Some(Badge::Sun)), icon(Glyph::Monitor, Some(Badge::Sun))]);
    assert_eq!(menu.scene().items.iter().filter(|i| matches!(i.draw, scene::Draw::BrightnessIcon(_))).count(), 3, "three sliders");
    assert_eq!(slider_names(&menu), ["Main screen", "ScreenPad", "Hewlett Packard HP E222"]);
    let touch_rows = switches(&menu);
    assert_eq!(touch_rows[0], ("Touchpad".to_string(), icon(Glyph::Touchpad, None)));
    assert_eq!(touch_rows[1], ("Main screen".to_string(), icon(Glyph::Upper, Some(Badge::Touch))));
    assert_eq!(touch_rows[2], ("ScreenPad".to_string(), icon(Glyph::Lower, Some(Badge::Touch))));
    // a monitor's touchscreen is named by its description
    let mut monitor = owner_menu();
    monitor.snapshot.touchscreens[1].output = "DP-2".into();
    assert_eq!(switches(&monitor)[2], ("Hewlett Packard HP E222".to_string(), icon(Glyph::Monitor, Some(Badge::Touch))));
    // a touchscreen mapped to no known screen keeps the old name
    monitor.snapshot.touchscreens[1].output = "HDMI-9".into();
    assert_eq!(switches(&monitor)[2], ("Touchscreen · HDMI-9".to_string(), icon(Glyph::Monitor, Some(Badge::Touch))));
    // the ScreenPad without its own backlight is only the lower screen
    let mut plain = owner_menu();
    plain.screenpad = false;
    assert_eq!(switches(&plain)[2].0, "Lower screen");
}

#[test]
fn a_chosen_picture_reaches_the_row_of_its_screen() {
    let mut menu = owner_menu();
    menu.icons = [("screen:DP-1".to_string(), "sky:monitor".to_string()), ("touchpad".to_string(), "input-touchpad".to_string())].into();
    let rows = switches(&menu);
    assert_eq!(rows[0].1.chosen.as_deref(), Some("input-touchpad"));
    assert_eq!(rows[1].1.chosen, None);
    assert_eq!(rows[2].1, RowIcon { chosen: Some("sky:monitor".into()), auto: Glyph::Lower, badge: Some(Badge::Touch), off: false });
    // the same slot key serves the brightness row of that screen
    menu.icons.insert("screen:DP-2".into(), "sky:laptop".into());
    assert_eq!(icons_of(&menu)[2].chosen.as_deref(), Some("sky:laptop"));
}

#[test]
fn sliders_that_look_alike_are_told_apart_by_their_names() {
    // two external displays that match no screen: both are a monitor with a sun
    let mut menu = menu(0, Some(true));
    menu.snapshot.displays = vec![display("display1", "Left", false), display("display2", "Right", false)];
    assert_eq!(icons_of(&menu), [icon(Glyph::Monitor, Some(Badge::Sun)), icon(Glyph::Monitor, Some(Badge::Sun))]);
    assert_eq!(slider_names(&menu), ["Left", "Right"]);
}

#[test]
fn one_touchscreen_is_just_a_touchscreen() {
    let mut menu = owner_menu();
    menu.snapshot.touchscreens.truncate(1);
    assert_eq!(switches(&menu)[1], ("Touchscreen".to_string(), icon(Glyph::Upper, Some(Badge::Touch))));
}

#[test]
#[ignore = "writes pictures for review"]
fn pictures() {
    use crate::data::sessionconfig::SessionConfig;
    let theme = include_str!("../../../vendor/setup/desktop/share/sky-desktop/theme.json");
    let mut ui = Ui::load(&|key| std::env::var(key).ok(), theme, &SessionConfig::default()).expect("theme and font");
    let stage = std::env::var("PICTURES_STAGE").unwrap_or_else(|_| "after".into());
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/own-menu-pictures").join(stage);
    std::fs::create_dir_all(&root).expect("picture directory");
    let mut one = menu(1, Some(true));
    let mut warning = menu(1, Some(false));
    warning.warning = Some(Hit::Touchpad);
    let mut two = menu(2, Some(true));
    let mut touch_two = two_screens(true, false);
    for (name, menu) in [("power-one", &mut one), ("power-warning", &mut warning), ("power-two", &mut two), ("power-two-touchscreens", &mut touch_two)] {
        menu.render(&mut ui, 1.4).expect("picture").save_png(root.join(format!("{name}@1.4.png"))).expect("save png");
    }
    for (name, hit) in [("power-mode-hover",Hit::Mode(Mode::Performance)),("power-chosen-hover",Hit::Mode(Mode::Auto)),("power-touchpad-hover",Hit::Touchpad)] {
        one.hover=Some(hit);
        one.render(&mut ui,1.4).expect("picture").save_png(root.join(format!("{name}@1.4.png"))).expect("save png");
    }
}

#[test]
fn mode_descriptions_come_from_the_tlp_keys_of_every_language() {
    let snapshot = sample(1, Some(true));
    let scene = scene::build(&scene::View { snapshot: &snapshot, warning: None, dragging: None, facts: &[], screenpad: false, icons: &BTreeMap::new(), buttons: [90.0, 70.0] }, &crate::data::strings::Strings::english());
    let descriptions: Vec<_> = scene::MODES.iter().map(|m| scene.hint(&Hit::Mode(m.0)).expect("hint").note).collect();
    assert_eq!(descriptions, ["Full speed, turbo on", "Balanced speed and power use", "No turbo, CPU capped at 60 %, deepest PCIe power saving", "Performance on the charger, power saver on battery"]);
    for (lang, text) in [
        ("en", include_str!("../../../vendor/setup/desktop/share/sky-desktop/strings/en.json")),
        ("ua", include_str!("../../../vendor/setup/desktop/share/sky-desktop/strings/ua.json")),
        ("ru", include_str!("../../../vendor/setup/desktop/share/sky-desktop/strings/ru.json")),
    ] {
        let dict: std::collections::HashMap<String, serde_json::Value> = serde_json::from_str(text).expect("strings file");
        for (_, _, key) in scene::MODES {
            assert!(dict.get(key).and_then(serde_json::Value::as_str).is_some_and(|s| !s.is_empty()), "{lang}: {key}");
        }
        assert!(!dict.keys().any(|k| k.contains("whitebook")), "{lang}: a key still names the removed machine");
    }
}

// the identity of a touchscreen row is its device: a snapshot that reorders or drops devices between the press and the release
// (or while the confirmation is shown) must not turn the switch of another device
fn press_at(menu: &mut PowerMenu, hit: &Hit) -> (f64, f64) {
    let r = menu.scene().rect(hit).expect("hit rectangle");
    let pos = (r.0 + r.2 / 2.0, r.1 + r.3 / 2.0);
    menu.input(Ev::Button { button: Button::Left, down: true, pos });
    pos
}
fn release_at(menu: &mut PowerMenu, pos: (f64, f64)) { menu.input(Ev::Button { button: Button::Left, down: false, pos }); }

#[test]
fn a_reordered_snapshot_between_press_and_release_switches_no_other_device() {
    let main = Hit::Touchscreen("event8".into());
    let mut menu = two_screens(true, true);
    let pos = press_at(&mut menu, &main);
    menu.snapshot.touchscreens.reverse();
    release_at(&mut menu, pos);
    assert_eq!(menu.sent, [], "the pointer is now over the other device: neither is switched");
    press_at(&mut menu, &main);
    menu.snapshot.touchscreens.reverse();
    let moved = menu.scene().rect(&main).expect("the pressed device's row");
    release_at(&mut menu, (moved.0 + moved.2 / 2.0, moved.1 + moved.3 / 2.0));
    assert_eq!(menu.sent, [PowerCommand::SetTouchscreen { device: "event8".into(), on: false }]);
    assert!(!menu.snapshot.touchscreens[0].on && menu.snapshot.touchscreens[1].on);
}

#[test]
fn a_device_that_left_before_the_release_gets_no_command() {
    let pad = Hit::Touchscreen("event14".into());
    let mut menu = two_screens(true, true);
    let pos = press_at(&mut menu, &pad);
    menu.snapshot.touchscreens.retain(|t| t.device != "event14");
    release_at(&mut menu, pos);
    assert_eq!(menu.sent, []);
    // the confirmation is shown for a device that then leaves: "turn off" does nothing
    let mut menu = two_screens(true, true);
    menu.snapshot.touchpad = Some(false);
    menu.snapshot.touchscreens[0].on = false;
    click(&mut menu, pad.clone());
    assert_eq!(menu.warning, Some(pad));
    menu.snapshot.touchscreens.retain(|t| t.device != "event14");
    click(&mut menu, Hit::TurnOff);
    assert_eq!(menu.sent, []);
}

#[test]
fn the_confirmed_switch_stays_with_the_device_after_a_reorder() {
    let main = Hit::Touchscreen("event8".into());
    let mut menu = two_screens(true, false);
    menu.snapshot.touchpad = Some(false);
    click(&mut menu, main.clone());
    assert_eq!(menu.warning, Some(main));
    menu.snapshot.touchscreens.reverse();
    click(&mut menu, Hit::TurnOff);
    assert_eq!(menu.sent, [PowerCommand::SetTouchscreen { device: "event8".into(), on: false }]);
    assert!(menu.snapshot.touchscreens.iter().all(|t| !t.on));
}

/// The gallery of the dropdown menus (`wayland::gallery`): on battery, charging, two screens with touchscreens, the warning.
#[test]
#[ignore = "gallery"]
fn gallery() {
    use crate::data::power_menu::{Battery, BatteryStatus};
    use crate::wayland::gallery;
    let mut ui = gallery::ui();
    let strings = gallery::strings();
    let battery = |status| Some(Battery { percent: Some(78), status, health: Some(91) });
    let mut on_battery = menu(1, Some(true));
    on_battery.snapshot.battery = battery(BatteryStatus::Discharging);
    on_battery.snapshot.mode = Mode::Auto;
    on_battery.snapshot.active = Some(Mode::PowerSaver);
    let mut charging = menu(1, Some(true));
    charging.snapshot.battery = battery(BatteryStatus::Charging);
    charging.snapshot.mode = Mode::Auto;
    charging.snapshot.active = Some(Mode::Performance);
    let mut owner = owner_menu();
    owner.snapshot.battery = battery(BatteryStatus::Discharging);
    owner.snapshot.mode = Mode::Balanced;
    let mut custom = owner_menu();
    custom.snapshot.battery = battery(BatteryStatus::Discharging);
    custom.snapshot.mode = Mode::Balanced;
    custom.icons = [("screen:DP-1".to_string(), "sky:monitor".to_string()), ("touchpad".to_string(), "input-touchpad".to_string())].into();
    let mut warning = menu(1, Some(false));
    warning.snapshot.battery = battery(BatteryStatus::Discharging);
    warning.warning = Some(Hit::Touchpad);
    let mut input_lock_off = menu(1, Some(true));
    input_lock_off.snapshot.input_lock = Some(false);
    let mut input_lock_on = menu(1, Some(true));
    input_lock_on.snapshot.input_lock = Some(true);
    for (name, menu) in [("on-battery", &mut on_battery), ("charging", &mut charging), ("owner-screens", &mut owner), ("icons-custom", &mut custom), ("warning", &mut warning), ("input-lock-off", &mut input_lock_off), ("input-lock-on", &mut input_lock_on)] {
        menu.strings = strings.clone();
        menu.size(&mut ui);
        gallery::save(menu.render(&mut ui, gallery::DPR), "power", name);
    }
    // as the window shows it, with the hint of the control under the pointer; and on the ScreenPad, where it scrolls
    let mut boe = owner_menu();
    boe.strings = strings.clone();
    boe.snapshot.battery = battery(BatteryStatus::Discharging);
    boe.snapshot.active = Some(Mode::PowerSaver);
    boe.snapshot.touchscreens[1].on = false;
    let (width, content) = boe.size(&mut ui);
    for (name, screen, hover) in [("hint-mode", 960, Hit::Mode(Mode::PowerSaver)), ("hint-touch", 960, Hit::Touchscreen("event14".into())), ("hint-slider", 960, slider("display1")), ("screenpad", 489, slider("display0"))] {
        boe.hover = Some(hover);
        let view = crate::wayland::menu_view::MenuView::new(crate::wayland::menu_view::limit(Some(screen)), width, content, std::time::Instant::now());
        gallery::save(view.picture(&mut boe, &mut ui, gallery::DPR, std::time::Instant::now()), "power", name);
    }
}

/// One display at 40 % and a touchpad that is on; both refuse every command.
struct Refusing;
impl crate::data::power_menu::PowerBus for Refusing {
    fn profile(&self) -> Result<Option<crate::data::power_menu::Profile>, String> { Ok(None) }
    fn apply_mode(&self, _: Mode) -> Result<(), String> { Ok(()) }
    fn battery(&self) -> Result<Option<crate::data::power_menu::Battery>, String> { Ok(None) }
    fn displays(&self) -> Result<Vec<Display>, String> { Ok(vec![Display { brightness: 40, ..display("display0", "Built-in Screen", true) }]) }
    fn input_devices(&self) -> Result<Vec<crate::data::power_menu::InputDevice>, String> {
        Ok(vec![crate::data::power_menu::InputDevice { name: "p1".into(), touchpad: true, touchscreen: false, enabled: true, output: String::new() }])
    }
    fn input_lock(&self) -> Result<Option<bool>, String> { Ok(None) }
    fn request_input_lock(&self, _: bool) -> Result<(), String> { Ok(()) }
    fn set_brightness(&self, _: &str, _: i32) -> Result<(), String> { Err("refused".into()) }
    fn set_input_enabled(&self, _: &str, _: bool) -> Result<(), String> { Err("refused".into()) }
    fn subscribe(&self, _: std::sync::mpsc::Sender<crate::data::power_menu::Change>) -> Result<(), String> { Ok(()) }
}
/// An open menu over [`Refusing`], with the worker's first snapshot, and the worker's wakes.
fn refusing_menu() -> (PowerMenu, std::sync::mpsc::Receiver<()>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = PowerHandle::new(Arc::new(Refusing), Box::new(move || { let _ = tx.send(()); }));
    let mut menu = PowerMenu { handle: Some(handle), ..PowerMenu::default() };
    woken(&rx);
    assert!(matches!(menu.refresh(), Refresh::Repaint));
    (menu, rx)
}
fn woken(rx: &std::sync::mpsc::Receiver<()>) { rx.recv_timeout(std::time::Duration::from_secs(5)).expect("wake"); }

#[test]
fn a_refused_switch_shows_the_real_state_again() {
    let (mut menu, rx) = refusing_menu();
    click(&mut menu, Hit::Touchpad);
    assert_eq!(menu.snapshot.touchpad, Some(false));
    woken(&rx);
    assert!(matches!(menu.refresh(), Refresh::Repaint));
    assert_eq!(menu.snapshot.touchpad, Some(true));
}

#[test]
fn a_release_after_the_refusal_does_not_put_the_value_back() {
    let (mut menu, rx) = refusing_menu();
    let pos = press_at(&mut menu, &slider("display0"));
    // the value shown at once, then its withdrawal
    while menu.snapshot.refused == 0 {
        woken(&rx);
        menu.refresh();
    }
    release_at(&mut menu, pos);
    assert_eq!(menu.snapshot.displays[0].brightness, 40);
}

// the worker's answer to an earlier step of the drag may come between the last step and the release
#[test]
fn a_release_keeps_the_last_step_over_an_earlier_steps_answer() {
    let mut menu = menu(1, None);
    let pos = press_at(&mut menu, &slider("display0"));
    let level = menu.dragging.as_ref().expect("a drag").1;
    menu.snapshot.displays[0].brightness = 3;
    release_at(&mut menu, pos);
    assert_eq!(menu.snapshot.displays[0].level(), level);
}

#[test]
fn a_drag_stays_with_its_screen_when_the_list_changes() {
    let mut menu = menu(2, None);
    let pos = press_at(&mut menu, &slider("display1"));
    let mut next = menu.snapshot.clone();
    next.displays.insert(1, display("display7", "New", false));
    assert!(matches!(menu.adopt(next), Refresh::Repaint));
    menu.input(Ev::Motion((pos.0 + 40.0, pos.1)));
    assert!(matches!(menu.sent.last(), Some(PowerCommand::SetBrightness { display, .. }) if display == "display1"));
}

#[test]
fn a_drag_ends_when_its_screen_is_gone() {
    let mut menu = menu(2, None);
    let pos = press_at(&mut menu, &slider("display1"));
    let mut next = menu.snapshot.clone();
    next.displays.remove(1);
    next.displays.push(display("display7", "New", false));
    menu.adopt(next);
    assert_eq!(menu.dragging, None);
    let (sent, displays) = (menu.sent.len(), menu.snapshot.displays.clone());
    menu.input(Ev::Motion((pos.0 + 40.0, pos.1)));
    release_at(&mut menu, pos);
    assert_eq!(menu.sent.len(), sent);
    assert_eq!(menu.snapshot.displays, displays);
}

#[test]
fn the_keyboard_stays_with_its_slider_when_a_screen_leaves_or_comes_above_it() {
    let mut menu = menu(2, None);
    menu.key(MenuKey::Tab);
    menu.key(MenuKey::Tab);
    assert_eq!(menu.focus, Some(slider("display1")));
    let both = menu.snapshot.clone();
    let mut alone = both.clone();
    alone.displays.remove(0);
    for (next, level) in [(alone, 51), (both, 52)] {
        menu.adopt(next);
        menu.snapshot.displays.iter_mut().for_each(|d| d.brightness = level - 1);
        menu.key(MenuKey::Right);
        assert_eq!(menu.sent.last(), Some(&PowerCommand::SetBrightness { display: "display1".into(), raw: level }));
    }
}

#[test]
fn the_keyboard_is_nowhere_when_the_focused_screen_is_gone() {
    let mut menu = menu(2, None);
    menu.key(MenuKey::Tab);
    menu.key(MenuKey::Tab);
    let mut next = menu.snapshot.clone();
    next.displays.remove(1);
    menu.adopt(next);
    assert_eq!(menu.focus, None);
    for key in [MenuKey::Right, MenuKey::Enter] { menu.key(key); }
    assert!(menu.sent.is_empty(), "{:?}", menu.sent);
}
