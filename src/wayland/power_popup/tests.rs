use super::*;
use crate::data::power_menu::{Display, Mode, Touchscreen};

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
    menu.screens = vec![("eDP-1".into(), "Built-in Screen".into()), ("DP-1".into(), "BOE DP-1".into())];
    menu
}
fn menu(displays: usize, touchscreen: Option<bool>) -> PowerMenu {
    let mut menu = PowerMenu { snapshot: sample(displays, touchscreen), ..PowerMenu::default() };
    menu.opened();
    menu
}
fn click(menu: &mut PowerMenu, hit: Hit) {
    let r = menu.scene().rect(&hit).expect("hit rectangle");
    let pos = (r.0 + r.2 / 2.0, r.1 + r.3 / 2.0);
    menu.input(Ev::Button { button: Button::Left, down: true, pos });
    menu.input(Ev::Button { button: Button::Left, down: false, pos });
}

#[test]
fn layout_and_titles() {
    let one = menu(1, Some(true)).scene();
    assert_eq!(one.height, 422);
    assert_eq!(one.rect(&Hit::Gear), Some((398.0, 16.0, 32.0, 32.0)), "the settings button is in the header, its glyph ends at width - PAD");
    assert_eq!(one.rect(&Hit::Slider(0)), Some((44.0, 62.0, 380.0, 36.0)), "x and length as the sound menu's sliders");
    for (mode, y) in [(Mode::Auto, 112.0), (Mode::Performance, 164.0), (Mode::Balanced, 216.0), (Mode::PowerSaver, 268.0)] {
        assert_eq!(one.rect(&Hit::Mode(mode)), Some((8.0, y, 424.0, 48.0)));
    }
    assert_eq!(one.rect(&Hit::Touchpad), Some((8.0, 330.0, 424.0, 36.0)));
    assert_eq!(one.rect(&Hit::Touchscreen("event8".into())), Some((8.0, 370.0, 424.0, 36.0)));
    let titles: Vec<_> = one.items.iter().filter_map(|i| if let scene::Draw::Mode { title, .. } = &i.draw { Some(*title) } else { None }).collect();
    assert_eq!(titles, ["Auto", "Turbo", "Balance", "Eco"]);
    let two = menu(2, Some(true)).scene();
    assert_eq!(two.height, 500);
    assert_eq!(two.rect(&Hit::Slider(0)), Some((44.0, 76.0, 380.0, 36.0)));
    assert_eq!(two.rect(&Hit::Slider(1)), Some((44.0, 140.0, 380.0, 36.0)));
    assert_eq!(two.rect(&Hit::Mode(Mode::Auto)), Some((8.0, 190.0, 424.0, 48.0)));
    let no_touchscreen = menu(1, None).scene();
    assert_eq!(no_touchscreen.height, 382);
    assert_eq!(no_touchscreen.rect(&Hit::Gear), one.rect(&Hit::Gear), "the gear does not move with the content");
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
    click(&mut menu, Hit::Mode(Mode::Auto));
    assert!(menu.sent.is_empty());
    click(&mut menu, Hit::Mode(Mode::Performance));
    assert_eq!(menu.sent, [PowerCommand::SetMode(Mode::Performance)]);
    menu.snapshot.mode_busy = true;
    menu.activate(Hit::Mode(Mode::Balanced));
    assert_eq!(menu.sent.len(), 1);
    menu.snapshot.mode_busy = false;
    click(&mut menu, Hit::Touchpad);
    assert_eq!(menu.sent.last(), Some(&PowerCommand::SetTouchpad(false)));

    let mut warned = self::menu(1, Some(false));
    click(&mut warned, Hit::Touchpad);
    assert_eq!(warned.warning, Some(Hit::Touchpad));
    assert_eq!(warned.scene().height, 422 - 76 + 80, "the confirmation is as high as its own content");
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
    let labels: Vec<_> = menu.scene().items.iter().filter_map(|i| if let scene::Draw::Switch { label, .. } = &i.draw { Some(label.clone()) } else { None }).collect();
    assert_eq!(labels, ["Touchpad", "Touchscreen · Built-in Screen", "Touchscreen · BOE DP-1"]);
    assert_eq!(menu.scene().height, 500 + 40, "one more switch row");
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
    one.screens = vec![("eDP-1".into(), "Built-in Screen".into())];
    let label = one.scene().items.iter().find(|i| i.hit == Some(Hit::Touchscreen("event8".into()))).map(|i| i.draw.clone());
    assert_eq!(label, Some(scene::Draw::Switch { label: "Touchscreen".into(), on: true }), "one touchscreen keeps the plain name");
}

// owner 26.11: on battery Auto runs Eco (TLP_PROFILE_BAT=SAV); owner 16.12: only Auto is the chosen row and says what runs
// (" → Eco" after its description), Eco has no mark of its own, and a tap on it sends nothing
#[test]
fn auto_marks_the_profile_tlp_runs() {
    let mut menu = menu(1, Some(true));
    menu.snapshot.active = Some(Mode::PowerSaver);
    let marks = |menu: &PowerMenu| -> Vec<(Mode, bool, Option<&'static str>)> { menu.scene().items.iter().filter_map(|item| match (&item.draw, &item.hit) {
        (scene::Draw::Mode { chosen, runs, .. }, Some(Hit::Mode(mode))) => Some((*mode, *chosen, *runs)),
        _ => None,
    }).collect() };
    assert_eq!(marks(&menu), [(Mode::Auto, true, Some("Eco")), (Mode::Performance, false, None), (Mode::Balanced, false, None), (Mode::PowerSaver, false, None)]);
    click(&mut menu, Hit::Mode(Mode::PowerSaver));
    assert!(menu.sent.is_empty());
    click(&mut menu, Hit::Mode(Mode::Balanced));
    assert_eq!(menu.sent, [PowerCommand::SetMode(Mode::Balanced)]);
    // a mode set by hand runs as itself: one chosen row, nothing after it
    menu.snapshot.mode = Mode::Balanced;
    menu.snapshot.active = Some(Mode::Balanced);
    assert_eq!(marks(&menu), [(Mode::Auto, false, None), (Mode::Performance, false, None), (Mode::Balanced, true, None), (Mode::PowerSaver, false, None)]);
    // Auto that runs as Auto (the profile is not known yet) says nothing
    menu.snapshot.mode = Mode::Auto;
    menu.snapshot.active = None;
    assert_eq!(marks(&menu)[0], (Mode::Auto, true, None));
}

#[test]
fn drag_and_keyboard() {
    let mut menu = menu(1, Some(true));
    let y = 80.0;
    menu.input(Ev::Button { button: Button::Left, down: true, pos: (55.0, y) });
    assert_eq!(menu.sent.last(), Some(&PowerCommand::SetBrightness { display: "display0".into(), raw: 1 }));
    menu.input(Ev::Motion((364.0, y)));
    assert_eq!(menu.sent.last(), Some(&PowerCommand::SetBrightness { display: "display0".into(), raw: 100 }));
    menu.snapshot.displays[0].brightness = 3;
    assert!(matches!(menu.scene().items.iter().find(|i| i.hit == Some(Hit::Slider(0))).map(|i| &i.draw), Some(scene::Draw::Slider { percent: 100 })));
    menu.input(Ev::Button { button: Button::Left, down: false, pos: (364.0, y) });
    assert_eq!(menu.dragging, None);
    menu.snapshot.displays[0].brightness = 50;
    menu.key(MenuKey::Tab);
    assert_eq!(menu.scene().focus[menu.focus.expect("focus")], Hit::Slider(0));
    menu.key(MenuKey::Right);
    assert_eq!(menu.sent.last(), Some(&PowerCommand::SetBrightness { display: "display0".into(), raw: 51 }));
    menu.key(MenuKey::Left);
    assert_eq!(menu.sent.last(), Some(&PowerCommand::SetBrightness { display: "display0".into(), raw: 50 }));
    for _ in 0..5 { menu.key(MenuKey::Tab); }
    assert_eq!(menu.scene().focus[menu.focus.expect("focus")], Hit::Touchpad);
    menu.key(MenuKey::Space);
    assert_eq!(menu.sent.last(), Some(&PowerCommand::SetTouchpad(false)));
    assert!(matches!(menu.key(MenuKey::Escape).1, After::Close));
}

#[test]
fn a_changed_height_resizes_the_open_window() {
    let mut menu = menu(1, Some(true));
    let before = menu.size_now();
    menu.snapshot = sample(2, Some(true));
    assert_ne!(menu.size_now(), before);
    // the open shell follows the body's size (reposition) instead of closing the menu
    assert!(menu.follows_size());
    assert_eq!(menu.refresh(), Refresh::Same, "no worker: nothing new");
}

// one left edge: the text of a switch starts at PAD inside its plate, the switch ends at width - PAD, the plate reaches INSET out
#[test]
fn switch_text_and_switch_keep_their_insets() {
    use crate::wayland::kit::scale::{INSET, PAD};
    let scene = menu(1, Some(true)).scene();
    for hit in [Hit::Touchpad, Hit::Touchscreen("event8".into())] {
        let r = scene.rect(&hit).expect("switch row");
        assert_eq!(r.0, PAD - INSET);
        assert_eq!(r.0 + r.2, f64::from(scene::WIDTH) - PAD + INSET);
        assert_eq!(r.0 + INSET, PAD, "the text starts at the one left edge");
        assert_eq!(r.0 + r.2 - INSET, f64::from(scene::WIDTH) - PAD, "the switch ends at the one right edge");
    }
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
    let scene = scene::build(&scene::View { snapshot: &snapshot, warning: None, dragging: None, screens: &[], buttons: [90.0, 70.0] }, &crate::data::strings::Strings::english());
    let descriptions: Vec<_> = scene.items.iter().filter_map(|i| if let scene::Draw::Mode { description, .. } = &i.draw { Some(description.as_str()) } else { None }).collect();
    assert_eq!(descriptions, ["Performance on the charger, power saver on battery", "Full speed, turbo on", "Balanced speed and power use", "No turbo, CPU capped at 60 %, deepest PCIe power saving"]);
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
    let mut two = two_screens(true, true);
    two.snapshot.battery = battery(BatteryStatus::Discharging);
    two.snapshot.mode = Mode::Balanced;
    let mut warning = menu(1, Some(false));
    warning.snapshot.battery = battery(BatteryStatus::Discharging);
    warning.warning = Some(Hit::Touchpad);
    for (name, menu) in [("on-battery", &mut on_battery), ("charging", &mut charging), ("two-screens-touch", &mut two), ("warning", &mut warning)] {
        menu.strings = strings.clone();
        menu.size(&mut ui);
        gallery::save(menu.render(&mut ui, gallery::DPR), "power", name);
    }
}
