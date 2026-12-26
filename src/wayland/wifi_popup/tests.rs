use super::kit::ButtonKind;
use super::scene::{Draw, Item, Tone, build, listed};
use super::*;
use crate::data::bluetooth_menu::{BtAction, BtBus, BtData, BtEvent, BtHandle, BtSnapshot, ReceiveMode};
use crate::data::wifi_menu::{HotspotRow, NmAction, NmAp, NmBus, NmData, NmDevice, NmEvent, NmProfile, WifiRow};
use std::sync::{Mutex, mpsc};
use std::time::Duration;

struct CaptureWifi { name: &'static str, security: SecurityType, actions: Mutex<Vec<NmAction>> }

impl NmBus for CaptureWifi {
    fn read(&self) -> Result<NmData, String> {
        let flags = match self.security {
            SecurityType::Sae => 0x400,
            SecurityType::WpaPsk => 0x100,
            _ => 0,
        };
        Ok(NmData {
            wireless_enabled: true,
            hardware_enabled: true,
            devices: vec![NmDevice { path: "/d".into(), available_connections: vec![format!("/profile/{}", self.name)], aps: vec![NmAp { path: format!("/ap/{}", self.name), ssid: self.name.as_bytes().to_vec(), rsn_flags: flags, ..NmAp::default() }], ..NmDevice::default() }],
            profiles: vec![NmProfile { path: format!("/profile/{}", self.name), uuid: "u1".into(), id: self.name.into(), ssid: self.name.as_bytes().to_vec(), security: self.security, ..NmProfile::default() }],
            ..NmData::default()
        })
    }
    fn action(&self, action: NmAction) -> Result<String, String> {
        self.actions.lock().unwrap().push(action);
        Ok("/active/1".into())
    }
    fn subscribe(&self, _events: mpsc::Sender<NmEvent>) -> Result<(), String> {
        loop { std::thread::park(); }
    }
    fn activating(&self, _device: &str) -> Result<Option<(String, String)>, String> { Ok(None) }
    fn security_secrets(&self, _connection: &str) -> Result<std::collections::HashMap<String, zbus::zvariant::OwnedValue>, String> { Ok(Default::default()) }
}

fn captured_menu(name: &'static str, security: SecurityType) -> (WifiPopup, Arc<CaptureWifi>) {
    let capture = Arc::new(CaptureWifi { name, security, actions: Mutex::new(Vec::new()) });
    let handle = WifiHandle::new(capture.clone(), Box::new(|| {}));
    for _ in 0..100 {
        if !handle.snapshot().rows.is_empty() { break; }
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut menu = WifiPopup::default();
    menu.snapshot = handle.snapshot();
    menu.order = menu.snapshot.rows.iter().map(|row| row.key.clone()).collect();
    menu.handle = Some(handle);
    (menu, capture)
}

fn captured_actions(capture: &CaptureWifi) -> Vec<NmAction> {
    for _ in 0..100 {
        let actions = capture.actions.lock().unwrap().clone();
        if !actions.is_empty() { return actions; }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the Wi-Fi worker sent no action");
}

fn row(name: &str) -> WifiRow {
    WifiRow {
        key: WifiRowKey { ap_path: format!("{name}%/d"), connection_path: "/".into() },
        name: name.into(),
        ssid: name.into(),
        signal: 70,
        security: SecurityType::WpaPsk,
        saved_connection_path: None,
        device_path: "/d".into(),
        ap_path: format!("/ap/{name}"),
        state: WifiState::Disconnected,
        device_state: 30,
        is_active: false,
        last_error: None,
        asks_key: false,
        last_used: 0,
        is_slave: false,
        details: Vec::new(),
        saved_key: crate::data::wifi_menu::SavedKey::None,
    }
}

#[test]
fn the_bar_of_the_network_list_is_dragged_and_pressed_without_activating_a_row() {
    let mut menu = WifiPopup::default();
    menu.snapshot = on((0..14).map(|i| row(&format!("Network {i}"))).collect());
    menu.order = menu.snapshot.rows.iter().map(|r| r.key.clone()).collect();
    menu.shown = menu.scene();
    let (list, most) = (menu.shown.list, menu.shown.max_scroll());
    let bar = menu.shown.bar(0.0).expect("a long list has a bar");
    let slider = bar.thumb(false);
    assert_eq!((slider.0, slider.2), (f64::from(WIDTH) - 11.0, 11.0), "thin pointer strip");
    assert!(slider.3 >= 40.0);
    let press = |down, pos| Ev::Button { button: Button::Left, down, pos };
    // the slider is taken in its middle and pulled to the end of the lane and past it
    let held = (slider.0 + 4.0, slider.1 + slider.3 / 2.0);
    menu.input(Ev::Motion(held));
    assert!(menu.bar_hot);
    menu.input(press(true, held));
    assert!(menu.dragging() && menu.pressed.is_none());
    menu.input(Ev::Motion((held.0 - 100.0, list.1 + list.3 + 50.0)));
    assert_eq!(menu.scroll, most);
    menu.input(press(false, (held.0 - 100.0, list.1 + list.3 + 50.0)));
    assert!(!menu.dragging() && !menu.bar_hot && menu.expanded.is_none(), "the release is no click on a row");
    // A press on the lane above the slider scrolls a page.
    menu.shown = menu.scene();
    menu.input(press(true, (slider.0 + 4.0, list.1 + 12.0)));
    assert_eq!(menu.scroll, (most - list.3).max(0.0));
    menu.input(press(false, (slider.0 + 4.0, list.1 + 12.0)));
    assert!(menu.expanded.is_none());
}

#[test]
fn the_list_bar_starts_hidden_and_a_wheel_shows_it() {
    let mut menu = WifiPopup::default();
    let now = std::time::Instant::now();
    menu.snapshot = on((0..14).map(|i| row(&format!("Network {i}"))).collect());
    menu.order = menu.snapshot.rows.iter().map(|r| r.key.clone()).collect();
    menu.shown = menu.scene();
    menu.bar_shown = Shown::new(now);
    assert_eq!(menu.bar_shown.opacity(now), 0.0);
    let list = menu.shown.list;
    menu.pointer(Ev::Wheel { steps: -1.0, pos: (list.0 + 20.0, list.1 + 20.0) }, false, now);
    assert!(menu.bar_shown.opacity(now + Duration::from_millis(100)) > 0.0);
}

#[test]
fn the_red_word_of_the_hotspot_note_is_a_word_of_the_note_in_every_language() {
    for json in [include_str!("../../../vendor/setup/desktop/share/sky-desktop/strings/en.json"), include_str!("../../../vendor/setup/desktop/share/sky-desktop/strings/ru.json"), include_str!("../../../vendor/setup/desktop/share/sky-desktop/strings/ua.json")] {
        let words: std::collections::HashMap<String, serde_json::Value> = serde_json::from_str(json).expect("strings");
        let (note, word) = (words["net.hotspot_client_hint"].as_str().expect("note"), words["net.hotspot_client_hint_word"].as_str().expect("word"));
        let [before, red, after] = paint::marked(note, word);
        assert_eq!((red, format!("{before}{red}{after}").as_str()), (word, note));
        assert!(!before.is_empty() && !after.is_empty(), "{note}: the word stands inside the line");
    }
    assert_eq!(paint::marked("no such word here", "drops"), ["no such word here", "", ""]);
    assert_eq!(paint::marked("drops", ""), ["drops", "", ""]);
}

#[test]
fn dragging_the_network_list_scrolls_without_activating_a_row() {
    let mut menu = WifiPopup::default();
    menu.snapshot = on((0..14).map(|i| row(&format!("Network {i}"))).collect());
    menu.order = menu.snapshot.rows.iter().map(|r| r.key.clone()).collect();
    menu.shown = menu.scene();
    assert!(menu.shown.max_scroll() > 40.0);
    let pos = (menu.shown.list.0 + 40.0, menu.shown.list.1 + 20.0);
    assert!(menu.shown.hit(pos).is_some());
    assert_eq!(menu.shown.hit(pos), menu.shown.hit((pos.0, pos.1 - 5.0)));
    let press = |down, pos| Ev::Button { button: Button::Left, down, pos };
    menu.input(press(true, pos));
    assert!(menu.dragging());
    menu.input(Ev::Motion((pos.0, pos.1 - 40.0)));
    assert_eq!(menu.scroll, 40.0);
    assert_eq!(menu.hover, None);
    menu.input(press(false, (pos.0, pos.1 - 40.0)));
    assert!(menu.expanded.is_none());
    assert!(!menu.dragging());

    menu.scroll = 0.0;
    menu.shown = menu.scene();
    menu.input(press(true, pos));
    menu.input(Ev::Motion((pos.0, pos.1 - 5.0)));
    assert_eq!(menu.scroll, 0.0);
    menu.input(press(false, (pos.0, pos.1 - 5.0)));
    assert!(menu.expanded.is_some(), "a short movement still activates the row");
}

#[test]
fn a_network_list_that_fits_does_not_take_the_drag() {
    let mut menu = WifiPopup::default();
    menu.snapshot = on(vec![row("Nearby")]);
    menu.order = menu.snapshot.rows.iter().map(|r| r.key.clone()).collect();
    menu.shown = menu.scene();
    assert_eq!(menu.shown.max_scroll(), 0.0);
    let pos = (menu.shown.list.0 + 40.0, menu.shown.list.1 + 40.0);
    menu.input(Ev::Button { button: Button::Left, down: true, pos });
    assert!(!menu.dragging());
}

fn saved(name: &str) -> WifiRow {
    let mut r = row(name);
    r.key = WifiRowKey { ap_path: "/d".into(), connection_path: format!("/profile/{name}") };
    r.saved_connection_path = Some(format!("/profile/{name}"));
    r
}

fn on(rows: Vec<WifiRow>) -> WifiSnapshot {
    WifiSnapshot { wireless_enabled: true, hardware_enabled: true, airplane: Some(false), rows, ..WifiSnapshot::default() }
}

fn scene_of(snapshot: &WifiSnapshot, expanded: Option<&Expanded>, edit: &Edit) -> Scene {
    let order: Vec<WifiRowKey> = snapshot.rows.iter().map(|r| r.key.clone()).collect();
    build(&View { tab: Tab::Wifi, snapshot, order: &order, expanded, edit, scroll: 0.0, bluetooth: &BtSnapshot::default(), pin: &Edit::default(), icons: &Default::default(), hover: None, limit: i32::MAX, tab_width: 80.0 }, &Strings::english())
}

fn bt_scene(bluetooth: &BtSnapshot, pin: &Edit) -> Scene {
    build(&View { tab: Tab::Bluetooth, snapshot: &WifiSnapshot::default(), order: &[], expanded: None, edit: &Edit::default(), scroll: 0.0, bluetooth, pin, icons: &Default::default(), hover: None, limit: i32::MAX, tab_width: 80.0 }, &Strings::english())
}

fn bt_device(name: &str, icon: &str, paired: bool, connected: bool) -> crate::data::bluetooth_menu::BtDevice {
    crate::data::bluetooth_menu::BtDevice { path: format!("/dev/{name}"), name: name.into(), icon: icon.into(), paired, connected }
}

fn bt_on(devices: Vec<crate::data::bluetooth_menu::BtDevice>) -> BtSnapshot {
    BtSnapshot { available: true, adapter: true, powered: true, devices, ..BtSnapshot::default() }
}

fn centre(scene: &Scene, hit: &Hit) -> (f64, f64) {
    if let Some(i) = scene.fixed.iter().find(|i| i.hit.as_ref() == Some(hit)) {
        return (i.rect.0 + i.rect.2 / 2.0, i.rect.1 + i.rect.3 / 2.0);
    }
    let i = scene.rows.iter().find(|i| i.hit.as_ref() == Some(hit)).expect("the control is in the scene");
    (scene.list.0 + i.rect.0 + i.rect.2 / 2.0, scene.list.1 + i.rect.1 - scene.scroll + i.rect.3 / 2.0)
}

#[test]
fn every_control_of_the_owners_menu_is_there_and_is_hit_where_it_is_drawn() {
    let snapshot = WifiSnapshot { hotspot: Some(HotspotRow { sensitive: true, ..HotspotRow::default() }), ..on(vec![saved("Home"), row("Cafe")]) };
    let scene = scene_of(&snapshot, None, &Edit::default());
    for hit in [Hit::Tab(Tab::Wifi), Hit::Tab(Tab::Bluetooth), Hit::Gear, Hit::WifiSwitch, Hit::Rescan, Hit::Airplane, Hit::Hotspot, Hit::Row(snapshot.rows[0].key.clone()), Hit::Row(snapshot.rows[1].key.clone())] {
        assert_eq!(scene.hit(centre(&scene, &hit)), Some(hit.clone()), "{hit:?}");
    }
    // nothing lies outside the window, and no two fixed controls overlap
    let hits: Vec<_> = scene.fixed.iter().filter(|i| i.hit.is_some()).collect();
    // the right edge of every control is the menu's inner edge
    // a glyph of an icon button ends on the column: its box reaches OPTICAL (6) past it; the text of a ghost button on the right
    // ends on the column, its box reaches the button's text inset past it
    let past = |d: &Draw| match d {
        Draw::IconButton { .. } => 6.0,
        Draw::Button { kind: ButtonKind::Ghost, align: super::scene::Side::Right, .. } => crate::wayland::kit::scale::BUTTON_TEXT_INSET,
        _ => 0.0,
    };
    assert!(hits.iter().all(|i| i.rect.0 + i.rect.2 <= f64::from(WIDTH) - 16.0 + past(&i.draw) + 0.5), "a control reaches past the right padding");
    for (n, a) in hits.iter().enumerate() {
        assert!(a.rect.0 >= 0.0 && a.rect.1 >= 0.0 && a.rect.0 + a.rect.2 <= f64::from(WIDTH) && a.rect.1 + a.rect.3 <= f64::from(scene.height), "{:?}", a.hit);
        for b in &hits[n + 1..] {
            let apart = a.rect.0 + a.rect.2 <= b.rect.0 || b.rect.0 + b.rect.2 <= a.rect.0 || a.rect.1 + a.rect.3 <= b.rect.1 || b.rect.1 + b.rect.3 <= a.rect.1;
            assert!(apart, "{:?} overlaps {:?}", a.hit, b.hit);
        }
    }
}

/// The window is as high as its page: a short list makes a short menu, a long one stops at the cap and scrolls, and the pages of
/// the two tabs have their own heights.
#[test]
fn the_menu_is_as_high_as_its_page_and_a_long_list_scrolls_inside_it() {
    let few = scene_of(&on(vec![saved("Home")]), None, &Edit::default());
    let many = scene_of(&on((0..12).map(|n| saved(&format!("Net {n}"))).collect()), None, &Edit::default());
    assert!(few.height < many.height);
    // four networks at once, the list ends on a whole row (a row is 36 and a gap 4)
    assert!(many.list.3 == 4.0 * 40.0 - 4.0, "{}", many.list.3);
    assert!(many.max_scroll() > 0.0 && few.max_scroll() == 0.0);
    // nothing of the page lies under the window's bottom padding
    let bottom = |scene: &Scene| scene.fixed.iter().map(|i| i.rect.1 + i.rect.3).fold(scene.list.1 + scene.list.3, f64::max);
    assert_eq!(bottom(&many) + 16.0, f64::from(many.height));
    assert_eq!(bottom(&few) + 16.0, f64::from(few.height));
    let bluetooth = bt_scene(&bt_on(vec![bt_device("Mouse", "input-mouse", true, false)]), &Edit::default());
    assert_ne!(bluetooth.height, few.height);
    assert_eq!(bottom(&bluetooth) + 16.0, f64::from(bluetooth.height));
    // the row plates reach 8 px out of the 16 px text column on both sides
    let plate = few.rows[0].rect;
    assert_eq!((plate.0, plate.0 + plate.2), (8.0, f64::from(WIDTH) - 8.0));
}

/// The list ends on a whole row, the wheel rests with a row at the top, and the list fades only where a row is cut.
#[test]
fn a_scrolled_list_rests_on_rows_and_fades_only_where_a_row_is_cut() {
    let mut scene = scene_of(&on((0..12).map(|n| saved(&format!("Net {n}"))).collect()), None, &Edit::default());
    assert_eq!(scene.cuts(), (false, false), "a list at its top ends on a row");
    scene.scroll = scene.scrolled(-3);
    assert_eq!(scene.scroll, 120.0, "a notch is three rows");
    assert_eq!(scene.cuts(), (false, false));
    let mut last = scene.scroll;
    for _ in 0..10 {
        scene.scroll = scene.scrolled(-3);
        assert!(scene.scroll >= last);
        last = scene.scroll;
    }
    assert_eq!(scene.scroll, scene.max_scroll(), "the wheel ends at the end of the list");
    scene.scroll = scene.scrolled(3);
    assert_eq!(scene.scroll % 40.0, 0.0, "up from the end rests on a row");
    scene.scroll = 100.0;
    assert_eq!(scene.cuts(), (true, true), "a row cut at both edges fades there");
    scene.scroll = scene.max_scroll();
    assert!(!scene.cuts().1, "nothing is cut below the last row");
}

#[test]
fn a_row_says_what_its_network_is_doing() {
    let mut connected = saved("Home");
    connected.state = WifiState::Connected;
    connected.is_active = true;
    let mut connecting = saved("Office");
    connecting.state = WifiState::Connecting;
    let mut failed = saved("Broken");
    failed.state = WifiState::Failed("reason:53".into());
    let snapshot = on(vec![connected, connecting, failed, row("Open")]);
    let scene = scene_of(&snapshot, None, &Edit::default());
    let nets: Vec<_> = scene.rows.iter().filter_map(|i| match &i.draw { Draw::Net { name, chosen: active, right, bars, .. } => Some((name.as_str(), *active, right.as_str(), *bars)), _ => None }).collect();
    assert_eq!(nets, [("Home", true, "", 2), ("Office", false, "Connecting…", 2), ("Broken", false, "Failed", 2), ("Open", false, "", 2)]);
    assert!(scene.rows.iter().any(|i| matches!(&i.draw, Draw::Label { text, .. } if text == "The network is out of range")), "the reason of a failure is under its row, in words");
    assert_eq!(super::scene::failure_text("reason:999", "Net", &Strings::english()), "Could not connect (NetworkManager reason 999)");
    assert_eq!(super::scene::failure_text("org.freedesktop.DBus.Error.NoReply", "Net", &Strings::english()), "org.freedesktop.DBus.Error.NoReply");
}

#[test]
fn the_key_of_a_new_network_is_typed_in_its_own_line_and_connect_needs_a_valid_key() {
    let snapshot = on(vec![row("Cafe"), row("Other")]);
    let open = Expanded::Password(snapshot.rows[0].key.clone());
    let mut edit = Edit::default();
    let scene = scene_of(&snapshot, Some(&open), &edit);
    let entry = scene.rows.iter().position(|i| matches!(i.draw, Draw::Entry { .. })).expect("entry");
    assert_eq!(scene.rows[entry - 1].hit, Some(Hit::Row(snapshot.rows[0].key.clone())), "the line is right under its row");
    assert!(scene.rows.iter().all(|i| i.hit != Some(Hit::Connect)), "a short key cannot be sent");
    for c in "12345678".chars() {
        edit.key(Key::Text, &c.to_string());
    }
    let scene = scene_of(&snapshot, Some(&open), &edit);
    assert_eq!(scene.hit(centre(&scene, &Hit::Connect)), Some(Hit::Connect));
    assert_eq!(edit.shown(), "••••••••");
    // the eye and the plug: icons, not words (owner, 11.11); the eye is crossed while the key is shown
    let icon_of = |scene: &Scene, hit: Hit| scene.rows.iter().find(|i| i.hit == Some(hit.clone())).and_then(|i| match &i.draw { Draw::IconButton { icon, .. } => Some(*icon), _ => None });
    assert_eq!(icon_of(&scene, Hit::Show), Some(super::scene::ICON_SHOW));
    assert_eq!(icon_of(&scene, Hit::Connect), Some(super::scene::ICON_CONNECT));
    edit.show = true;
    assert_eq!(icon_of(&scene_of(&snapshot, Some(&open), &edit), Hit::Show), Some(super::scene::ICON_HIDE));
    let mut active = saved("Home");
    active.state = WifiState::Connected;
    active.is_active = true;
    let snapshot = on(vec![active]);
    let leave = Expanded::Active(snapshot.rows[0].key.clone());
    let scene = scene_of(&snapshot, Some(&leave), &Edit::default());
    assert_eq!(icon_of(&scene, Hit::Disconnect(snapshot.rows[0].key.clone())), Some(super::scene::ICON_DISCONNECT));
}

#[test]
fn saved_secured_connecting_and_failed_rows_open_an_empty_key_line() {
    for state in [WifiState::Connecting, WifiState::Failed("reason:53".into())] {
        let mut network = saved("Home");
        network.state = state.clone();
        let key = network.key.clone();
        let mut menu = WifiPopup { snapshot: on(vec![network]), order: vec![key.clone()], ..WifiPopup::default() };
        menu.row_clicked(key.clone());
        assert_eq!(menu.expanded, Some(Expanded::Password(key.clone())));
        assert_eq!(menu.edit.value, "");
        let scene = menu.scene();
        assert!(scene.rows.iter().any(|item| matches!(&item.draw, Draw::Entry { placeholder, shown, .. } if !placeholder.is_empty() && shown.is_empty())));
        let disconnect = Hit::Disconnect(key);
        assert_eq!(scene.rows.iter().any(|item| item.hit == Some(disconnect.clone())), state == WifiState::Connecting);
        if state == WifiState::Connecting {
            assert_eq!(scene.hit(centre(&scene, &disconnect)), Some(disconnect));
        }
    }
}

#[test]
fn the_key_line_of_a_failing_saved_network_stays_open_through_its_retries_and_goes_when_it_connects() {
    let network = { let mut n = saved("Home"); n.state = WifiState::Failed("reason:53".into()); n };
    let key = network.key.clone();
    let mut menu = WifiPopup { snapshot: on(vec![network.clone()]), order: vec![key.clone()], ..WifiPopup::default() };
    menu.row_clicked(key.clone());
    for state in [WifiState::Disconnected, WifiState::Connecting, WifiState::Failed("reason:53".into())] {
        let mut n = network.clone();
        n.state = state.clone();
        menu.snapshot = on(vec![n]);
        menu.refresh();
        assert_eq!(menu.expanded, Some(Expanded::Password(key.clone())), "{state:?}");
    }
    let mut n = network;
    n.state = WifiState::Connected;
    n.is_active = true;
    menu.snapshot = on(vec![n]);
    menu.refresh();
    assert_eq!(menu.expanded, None);
}

#[test]
fn saved_open_failed_row_activates_without_a_key_line() {
    let (mut menu, capture) = captured_menu("Cafe", SecurityType::Open);
    menu.snapshot.rows[0].state = WifiState::Failed("reason:53".into());
    let key = menu.snapshot.rows[0].key.clone();
    menu.row_clicked(key);
    assert!(menu.expanded.is_none());
    assert!(!super::scene::needs_key(&menu.snapshot.rows[0]));
    assert!(matches!(&captured_actions(&capture)[..], [NmAction::Activate { connection, .. }] if connection == "/profile/Cafe"));
}

#[test]
fn connect_on_saved_key_line_sends_rekey() {
    let (mut menu, capture) = captured_menu("Home", SecurityType::Sae);
    let key = menu.snapshot.rows[0].key.clone();
    menu.snapshot.rows[0].state = WifiState::Failed("reason:53".into());
    menu.row_clicked(key);
    menu.edit.key(Key::Text, "correct-key-123");
    menu.connect_typed();
    assert!(matches!(&captured_actions(&capture)[..], [NmAction::Rekey { connection, device, psk }]
        if connection == "/profile/Home" && device == "/d" && psk == "correct-key-123"));
}

#[test]
fn only_networks_in_range_or_in_use_are_listed_and_off_says_so_once() {
    let mut far = saved("Far");
    far.ap_path = "/".into();
    far.signal = 0;
    assert!(!listed(&far));
    let scene = scene_of(&on(vec![far]), None, &Edit::default());
    assert!(scene.rows.iter().any(|i| matches!(&i.draw, Draw::Label { text, .. } if text == "No networks found")));
    let off = WifiSnapshot { wireless_enabled: false, hardware_enabled: true, airplane: Some(false), ..WifiSnapshot::default() };
    let scene = scene_of(&off, None, &Edit::default());
    // the list's place says "Wi-Fi is off" once (a CAPTION line) and the switch in the tabs' row is the way to turn it on: no
    // button, no state row, no network
    assert!(matches!(scene.rows.as_slice(), [Item { draw: Draw::Label { text, small: true, tone: Tone::Secondary }, hit: None, .. }] if text == "Wi-Fi is off"));
    assert!(scene.fixed.iter().all(|i| !matches!(&i.draw, Draw::Label { text, .. } if text.contains("Wi-Fi"))), "no second line");
    assert_eq!(scene.hit(centre(&scene, &Hit::WifiSwitch)), Some(Hit::WifiSwitch));
    assert!(scene.fixed.iter().all(|i| i.hit != Some(Hit::Rescan)), "no rescan while the radio is off");
    assert!(scene.height < scene_of(&on(vec![saved("Home"), saved("Cafe")]), None, &Edit::default()).height, "the menu is as high as its content");
}

#[test]
fn the_bluetooth_page_has_the_python_tabs_controls() {
    use crate::data::bluetooth_menu::{BtPrompt, BtStatus, DeviceMethod};
    let devices = vec![bt_device("Headphones", "audio-headset", true, true), bt_device("Mouse", "input-mouse", false, false)];
    let scene = bt_scene(&bt_on(devices), &Edit::default());
    for hit in [Hit::Tab(Tab::Wifi), Hit::Gear, Hit::BtSwitch, Hit::BtRefresh, Hit::BtDevice("/dev/Headphones".into()), Hit::BtForget("/dev/Headphones".into()), Hit::BtDevice("/dev/Mouse".into()), Hit::BtPair("/dev/Mouse".into())] {
        assert_eq!(scene.hit(centre(&scene, &hit)), Some(hit.clone()), "{hit:?}");
    }
    assert!(scene.rows.iter().all(|i| i.hit != Some(Hit::BtForget("/dev/Mouse".into()))), "only a paired device can be forgotten");
    let texts: Vec<(&str, &str)> = scene.rows.iter().filter_map(|i| match &i.draw { Draw::Device { name, state, .. } => Some((name.as_str(), state.as_str())), _ => None }).collect();
    assert_eq!(texts, [("Headphones", "Connected"), ("Mouse", "New")]);
    // a click is at work: the row says what it does, in the words of a network's row, and "Pair" is not offered again
    let at_work = BtSnapshot {
        busy: vec![("/dev/Headphones".into(), DeviceMethod::Disconnect), ("/dev/Mouse".into(), DeviceMethod::Pair)],
        ..bt_on(vec![bt_device("Headphones", "audio-headset", true, true), bt_device("Mouse", "input-mouse", false, false)])
    };
    let busy = bt_scene(&at_work, &Edit::default());
    let states: Vec<&str> = busy.rows.iter().filter_map(|i| match &i.draw { Draw::Device { state, .. } => Some(state.as_str()), _ => None }).collect();
    assert_eq!(states, ["Disconnecting…", "Connecting…"]);
    assert!(busy.rows.iter().all(|i| i.hit != Some(Hit::BtPair("/dev/Mouse".into()))));
    // off: the status says so, nothing to scan, no rows
    let off = BtSnapshot { powered: false, ..bt_on(vec![bt_device("x", "phone", true, false)]) };
    let scene = bt_scene(&off, &Edit::default());
    assert!(scene.fixed.iter().any(|i| matches!(&i.draw, Draw::Label { text, small: true, .. } if text == "Bluetooth is off")));
    assert!(scene.fixed.iter().all(|i| i.hit != Some(Hit::BtRefresh)) && scene.rows.is_empty());
    // no service: "Start service"
    let scene = bt_scene(&BtSnapshot::default(), &Edit::default());
    assert_eq!(scene.hit(centre(&scene, &Hit::BtStart)), Some(Hit::BtStart));
    assert!(scene.fixed.iter().all(|i| i.hit != Some(Hit::BtSwitch)));
    // the agent's question: a PIN is typed in the line; a passkey to compare has Confirm / Cancel only
    let asking = BtSnapshot { prompt: Some(BtPrompt::EnterPin), status: BtStatus::None, ..bt_on(Vec::new()) };
    let scene = bt_scene(&asking, &Edit { value: "0000".into(), cursor: 4, show: true });
    for hit in [Hit::BtPin, Hit::BtConfirm, Hit::BtCancel] {
        assert_eq!(scene.hit(centre(&scene, &hit)), Some(hit.clone()), "{hit:?}");
    }
    let confirm = BtSnapshot { prompt: Some(BtPrompt::Confirm(7)), ..bt_on(Vec::new()) };
    let scene = bt_scene(&confirm, &Edit::default());
    // the code is a line of its own, in VALUE size, with the answer under it; Confirm is the main answer and ends on the column
    let code = scene.fixed.iter().find(|i| matches!(&i.draw, Draw::Code { value, .. } if value == "000007")).expect("the code");
    let confirm_at = scene.fixed.iter().find(|i| i.hit == Some(Hit::BtConfirm)).expect("confirm").rect;
    assert!(confirm_at.1 >= code.rect.1 + code.rect.3, "the buttons are under the code");
    assert_eq!(confirm_at.0 + confirm_at.2, f64::from(WIDTH) - 16.0);
    assert!(matches!(&scene.fixed.iter().find(|i| i.hit == Some(Hit::BtConfirm)).unwrap().draw, Draw::Button { kind: ButtonKind::Primary, .. }));
    assert!(scene.fixed.iter().all(|i| i.hit != Some(Hit::BtPin)));
    // the PIN's field is a double gap clear of the buttons
    let asking_scene = bt_scene(&BtSnapshot { prompt: Some(BtPrompt::EnterPin), status: BtStatus::None, ..bt_on(Vec::new()) }, &Edit::default());
    let field = asking_scene.fixed.iter().find(|i| i.hit == Some(Hit::BtPin)).unwrap().rect;
    let cancel = asking_scene.fixed.iter().find(|i| i.hit == Some(Hit::BtCancel)).unwrap().rect;
    assert!(cancel.0 - (field.0 + field.2) >= 8.0);
    let shown = BtSnapshot { prompt: Some(BtPrompt::Passkey(123456)), ..bt_on(Vec::new()) };
    assert!(bt_scene(&shown, &Edit::default()).fixed.iter().all(|i| !matches!(i.hit, Some(Hit::BtConfirm | Hit::BtCancel))));
}

#[test]
fn receive_row_uses_the_tab_selection_and_moves_only_the_device_list() {
    let devices = vec![bt_device("Headphones", "audio-headset", true, true), bt_device("Mouse", "input-mouse", false, false)];
    let before = bt_scene(&bt_on(devices.clone()), &Edit::default());
    let unavailable = BtSnapshot { receive: None, ..bt_on(devices.clone()) };
    assert_eq!(bt_scene(&unavailable, &Edit::default()), before);
    let scene = bt_scene(&BtSnapshot { receive: Some(ReceiveMode::Trusted), ..bt_on(devices) }, &Edit::default());
    assert!(scene.fixed.iter().any(|item| matches!(&item.draw, Draw::Label { text, .. } if text == "Receive files")));
    let mut choices = Vec::new();
    for mode in [ReceiveMode::Ask, ReceiveMode::Trusted, ReceiveMode::Always] {
        let hit = Hit::BtReceive(mode);
        assert_eq!(scene.hit(centre(&scene, &hit)), Some(hit.clone()));
        let item = scene.fixed.iter().find(|item| item.hit == Some(hit.clone())).unwrap();
        let Draw::Tab { checked, .. } = &item.draw else { panic!("receive choice did not use the tab drawing") };
        choices.push(*checked);
        assert!(item.rect.1 + item.rect.3 < scene.list.1);
    }
    assert_eq!(choices, [false, true, false]);
    assert!(scene.list.1 > before.list.1);
    assert_eq!(scene.rows, before.rows, "the device rows keep their own layout");
}

#[test]
fn receive_click_sends_only_a_changed_choice() {
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;
    struct Capture { sent: Arc<Mutex<Vec<BtAction>>> }
    impl BtBus for Capture {
        fn read(&self) -> Result<BtData, String> {
            Ok(BtData { available: true, adapter: Some("/adapter".into()), powered: true, receive: Some(ReceiveMode::Trusted), ..BtData::default() })
        }
        fn action(&self, action: BtAction) -> Result<(), String> {
            self.sent.lock().unwrap().push(action);
            Ok(())
        }
        fn subscribe(&self, _events: mpsc::Sender<BtEvent>) -> Result<(), String> { loop { std::thread::park(); } }
    }
    let sent = Arc::new(Mutex::new(Vec::new()));
    let handle = BtHandle::new(Arc::new(Capture { sent: Arc::clone(&sent) }), Box::new(|| {}));
    handle.set_visible(true);
    let mut menu = WifiPopup::default();
    for _ in 0..200 {
        if handle.snapshot().receive == Some(ReceiveMode::Trusted) { break; }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(handle.snapshot().receive, Some(ReceiveMode::Trusted));
    menu.bt_snapshot = handle.snapshot();
    menu.bluetooth = Some(handle);
    assert!(matches!(menu.activate(Hit::BtReceive(ReceiveMode::Always)), After::Nothing));
    for _ in 0..200 {
        if !sent.lock().unwrap().is_empty() { break; }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(*sent.lock().unwrap(), [BtAction::SetReceive(ReceiveMode::Always)]);
    menu.activate(Hit::BtReceive(ReceiveMode::Trusted));
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(sent.lock().unwrap().len(), 1);
}

#[test]
#[ignore = "writes an off-screen picture for BTROW review"]
fn bt_receive_picture() {
    use crate::data::sessionconfig::SessionConfig;
    let theme = include_str!("../../../vendor/setup/desktop/share/sky-desktop/theme.json");
    let mut ui = Ui::load(&|key| std::env::var(key).ok(), theme, &SessionConfig::default()).expect("theme and font");
    let devices = vec![bt_device("Studio Headphones", "audio-headset", true, true), bt_device("Travel Mouse", "input-mouse", false, false)];
    let scene = bt_scene(&BtSnapshot { receive: Some(ReceiveMode::Ask), ..bt_on(devices) }, &Edit::default());
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/btrow/bt-receive.png");
    std::fs::create_dir_all(path.parent().unwrap()).expect("picture directory");
    paint::render(&mut ui, &scene, None, (&crate::wayland::scrollbar::Shown::new(std::time::Instant::now()), false, false), std::time::Instant::now(), 1.4).expect("picture").save_png(&path).expect("save picture");
}

#[test]
fn rows_keep_their_places_while_the_pointer_is_over_the_list() {
    let k = |n: &str| WifiRowKey { ap_path: n.into(), connection_path: "/".into() };
    let shown = [k("a"), k("b"), k("c")];
    let model = [k("c"), k("d"), k("a")];
    assert_eq!(next_order(&shown, &model, true), [k("a"), k("c"), k("d")], "held: gone rows leave, new ones go to the end");
    assert_eq!(next_order(&shown, &model, false), model, "free: the model's order");
}

#[test]
fn editing_keys_work_on_characters() {
    let mut e = Edit::default();
    for c in ["п", "а", "р", "о", "л", "ь"] {
        e.key(Key::Text, c);
    }
    e.key(Key::Left, "");
    e.key(Key::Backspace, "");
    assert_eq!((e.value.as_str(), e.cursor), ("пароь", 4));
    e.key(Key::Home, "");
    e.key(Key::Delete, "");
    e.key(Key::End, "");
    e.key(Key::Text, "\u{7}!");
    assert_eq!((e.value.as_str(), e.cursor), ("ароь!", 5));
    assert!(!e.valid(SecurityType::WpaPsk));
    assert!(Edit { value: "abcde".into(), ..Edit::default() }.valid(SecurityType::Wep));
}

#[test]
fn the_input_method_deletes_bytes_around_the_cursor_and_never_half_a_character() {
    let mut e = Edit { value: "aбв€d".into(), cursor: 3, show: false }; // bytes: a=1 б=2 в=2 €=3 d=1; the cursor is before €
    e.delete_around(2, 3); // "в" before, "€" after
    assert_eq!((e.value.as_str(), e.cursor), ("aбd", 2));
    e.delete_around(1, 0); // one byte of the two-byte "б": the whole character goes
    assert_eq!((e.value.as_str(), e.cursor), ("ad", 1));
    e.delete_around(99, 99); // more than there is: everything, no panic
    assert_eq!((e.value.as_str(), e.cursor), ("", 0));
    e.delete_around(1, 1);
    assert_eq!((e.value.as_str(), e.cursor), ("", 0));
}

#[test]
fn what_the_on_screen_keyboard_types_goes_into_the_line_being_typed_and_nowhere_else() {
    use crate::wayland::text_input::Change;
    let mut menu = WifiPopup::default();
    let key = row("Cafe").key;
    assert!(!menu.text(&[Change::Insert("x".into())]), "no line is open: the text has nowhere to go");
    assert_eq!(menu.edit.value, "");
    menu.expand(Expanded::Password(key.clone()));
    assert!(menu.line_typed());
    assert!(!menu.typing(), "typing is a fact of an OPEN menu: this one has no window");
    assert!(menu.text(&[Change::Insert("qwer".into())]));
    assert!(menu.text(&[Change::Delete { before: 1, after: 0 }, Change::Insert("ty".into())]));
    assert_eq!((menu.edit.value.as_str(), menu.edit.cursor), ("qwety", 5));
    menu.expand(Expanded::Active(key));
    assert!(!menu.text(&[Change::Insert("x".into())]), "the Disconnect line takes no text");
    assert_eq!(menu.edit.value, "", "and the key typed before is gone with its line");
}

#[test]
fn the_click_that_closed_the_menu_does_not_reopen_it() {
    assert!(toggled(false, false));
    assert!(!toggled(true, true));
    assert!(!toggled(false, true), "the press closed the menu: this click only finishes that press");
}

/// Pictures of the menu for the owner's eyes (`cargo test -p sky-panel --lib wifi_popup -- --ignored`): fixtures and the live
/// network read-only, into `work/2026-11-11-wifi-rust/shots/`.
#[test]
#[ignore = "writes pictures for review"]
fn pictures() {
    use crate::data::sessionconfig::SessionConfig;
    let theme = include_str!("../../../vendor/setup/desktop/share/sky-desktop/theme.json");
    let mut ui = Ui::load(&|key| std::env::var(key).ok(), theme, &SessionConfig::default()).expect("theme and font");
    let root = std::path::Path::new(concat!(env!("SKY_SAMPLES"), "/2026-11-11-wifi-rust/shots"));
    std::fs::create_dir_all(root).expect("shots directory");
    let mut home = saved("Home Wi-Fi");
    home.state = WifiState::Connected;
    home.is_active = true;
    home.signal = 78;
    home.details = vec![crate::data::wifi_menu::WifiDetailSection { title: "Wi-Fi".into(), entries: vec![("Frequency".into(), "5.18 GHz (Channel 36)".into()), ("Connection Speed".into(), "866 MBit/s".into())] }, crate::data::wifi_menu::WifiDetailSection { title: "IPv4".into(), entries: vec![("IPv4 Address".into(), "192.168.1.70".into())] }];
    let mut guest = saved("Guest");
    guest.security = SecurityType::Open;
    guest.signal = 54;
    let mut office = row("Office");
    office.signal = 46;
    let mut connecting = guest.clone();
    connecting.state = WifiState::Connecting;
    let mut failed = office.clone();
    failed.state = WifiState::Failed("reason:11".into());
    let hotspot = Some(HotspotRow { active: false, sensitive: true, client: true, name: "spectre-hotspot".into(), password: "0123456789ABCDEF".into() });
    let base = WifiSnapshot { hotspot: hotspot.clone(), ..on(vec![home.clone(), guest.clone(), office.clone()]) };
    let typed = Edit { value: "secret-key".into(), cursor: 10, show: false };
    struct Case(&'static str, WifiSnapshot, Option<Expanded>, Edit, Option<Hit>);
    let cases = vec![
        Case("wifi", base.clone(), None, Edit::default(), None),
        Case("wifi-hover", base.clone(), None, Edit::default(), Some(Hit::Row(guest.key.clone()))),
        Case("wifi-password", base.clone(), Some(Expanded::Password(office.key.clone())), typed, None),
        Case("wifi-disconnect", base.clone(), Some(Expanded::Active(home.key.clone())), Edit::default(), None),
        Case("wifi-connecting", WifiSnapshot { rows: vec![home.clone(), connecting, failed], scanning: true, ..base.clone() }, None, Edit::default(), None),
        Case("wifi-off", WifiSnapshot { wireless_enabled: false, hardware_enabled: true, airplane: Some(true), hotspot: Some(HotspotRow::default()), ..WifiSnapshot::default() }, None, Edit::default(), None),
        Case("wifi-many", WifiSnapshot { rows: (0..12).map(|n| { let mut r = row(&format!("Network {n}")); r.signal = 90 - n * 5; r }).collect(), ..base.clone() }, None, Edit::default(), None),
        Case("wifi-hotspot-on", WifiSnapshot { hotspot: Some(HotspotRow { active: true, sensitive: true, ..hotspot.clone().unwrap() }), ..base.clone() }, None, Edit::default(), None),
    ];
    for dpr in [1.0, 1.4] {
        for Case(name, snapshot, expanded, edit, hover) in &cases {
            let mut scene = scene_of(snapshot, expanded.as_ref(), edit);
            // as `WifiPopup::expand` does: the opened line is scrolled into view
            if let Some((_, bottom)) = expanded.as_ref().and_then(|e| scene.row_span(e.key())) {
                scene.scroll = (bottom - scene.list.3).max(0.0);
            }
            let pm = paint::render(&mut ui, &scene, hover.as_ref(), (&crate::wayland::scrollbar::Shown::new(std::time::Instant::now()), false, false), std::time::Instant::now(), dpr).expect("picture");
            pm.save_png(root.join(format!("{name}@{dpr}.png"))).expect("save png");
        }
    }
    {
        use crate::data::bluetooth_menu::{BtBus, BtPrompt, BtStatus, SystemBluez};
        let devices = vec![bt_device("Studio Headphones", "audio-headset", true, true), bt_device("Compact Keyboard", "input-keyboard", true, false), bt_device("Travel Mouse", "input-mouse", false, false)];
        let cases = [
            ("bluetooth", bt_on(devices.clone()), Edit::default()),
            ("bluetooth-scanning", BtSnapshot { status: BtStatus::Scanning, ..bt_on(devices.clone()) }, Edit::default()),
            ("bluetooth-pin", BtSnapshot { prompt: Some(BtPrompt::EnterPin), ..bt_on(devices.clone()) }, Edit { value: "0000".into(), cursor: 4, show: true }),
            ("bluetooth-confirm", BtSnapshot { prompt: Some(BtPrompt::Confirm(123456)), ..bt_on(devices.clone()) }, Edit::default()),
            ("bluetooth-off", BtSnapshot { powered: false, ..bt_on(Vec::new()) }, Edit::default()),
            ("bluetooth-no-service", BtSnapshot::default(), Edit::default()),
        ];
        for (name, snapshot, pin) in &cases {
            paint::render(&mut ui, &bt_scene(snapshot, pin), None, (&crate::wayland::scrollbar::Shown::new(std::time::Instant::now()), false, false), std::time::Instant::now(), 1.4).expect("picture").save_png(root.join(format!("{name}@1.4.png"))).expect("save png");
        }
        if let Ok(bus) = SystemBluez::connect() && let Ok(mut data) = bus.read() {
            crate::data::bluetooth_menu::sort_devices(&mut data.devices);
            let live = BtSnapshot { available: data.available, adapter: data.adapter.is_some(), powered: data.powered, devices: data.devices, ..BtSnapshot::default() };
            paint::render(&mut ui, &bt_scene(&live, &Edit::default()), None, (&crate::wayland::scrollbar::Shown::new(std::time::Instant::now()), false, false), std::time::Instant::now(), 1.4).expect("picture").save_png(root.join("bluetooth-live@1.4.png")).expect("save png");
        }
    }
    let live = SystemNmBus::read_once().unwrap_or_else(|error| WifiSnapshot { error: Some(error), ..on(Vec::new()) });
    let scene = scene_of(&WifiSnapshot { airplane: Some(false), ..live }, None, &Edit::default());
    paint::render(&mut ui, &scene, None, (&crate::wayland::scrollbar::Shown::new(std::time::Instant::now()), false, false), std::time::Instant::now(), 1.4).expect("picture").save_png(root.join("live@1.4.png")).expect("save live png");
}

fn connected_home(key: crate::data::wifi_menu::SavedKey) -> WifiRow {
    let mut home = saved("Home Wi-Fi");
    home.state = WifiState::Connected;
    home.is_active = true;
    home.signal = 78;
    home.details = vec![crate::data::wifi_menu::WifiDetailSection { title: "Wi-Fi".into(), entries: vec![("Frequency".into(), "5.18 GHz (Channel 36)".into()), ("Connection Speed".into(), "866 MBit/s".into())] }, crate::data::wifi_menu::WifiDetailSection { title: "IPv4".into(), entries: vec![("IPv4 Address".into(), "192.168.1.70".into())] }];
    home.saved_key = key;
    home
}

/// The saved key's line under the details: there while the key is expected and when it is known, at the same place (the block
/// does not move when the value arrives); none for a network without a key.
#[test]
fn the_key_line_keeps_its_place_and_is_absent_without_a_key() {
    use crate::data::wifi_menu::SavedKey;
    let plate = |key: SavedKey| {
        let home = connected_home(key);
        let expanded = Expanded::Active(home.key.clone());
        let scene = scene_of(&on(vec![home, saved("Guest")]), Some(&expanded), &Edit::default());
        let net = scene.rows.iter().find_map(|i| match &i.draw { Draw::Net { third, .. } => Some((i.rect, third.clone())), _ => None }).unwrap();
        (net, scene.rows.iter().map(|i| i.rect).collect::<Vec<_>>())
    };
    let (expected, expected_rects) = plate(SavedKey::Expected);
    let (known, known_rects) = plate(SavedKey::Known("test-password-123".into()));
    let (none, _) = plate(SavedKey::None);
    // the line is the plate's third line, there from the first frame and at the same place when the value arrives
    assert_eq!(expected.0, known.0);
    assert_eq!(expected_rects, known_rects);
    assert_eq!(expected.1, "Password");
    assert_eq!(known.1, "Password  ·  test-password-123");
    assert_eq!(none.1, "");
    assert!(none.0.3 < known.0.3, "the plate has no third line without a key");
}

/// The details with a fake saved key, for the report (`cargo test -p sky-panel --lib key_line_picture -- --ignored`).
#[test]
#[ignore = "writes pictures for review"]
fn key_line_picture() {
    use crate::data::sessionconfig::SessionConfig;
    use crate::data::wifi_menu::SavedKey;
    let theme = include_str!("../../../vendor/setup/desktop/share/sky-desktop/theme.json");
    let mut ui = Ui::load(&|key| std::env::var(key).ok(), theme, &SessionConfig::default()).expect("theme and font");
    let root = std::path::Path::new(concat!(env!("SKY_SAMPLES"), "/2026-11-25-setup83/shots"));
    std::fs::create_dir_all(root).expect("shots directory");
    for (name, key) in [("WIFI-key", SavedKey::Known("test-password-123".into())), ("WIFI-key-open", SavedKey::None)] {
        let home = connected_home(key);
        let mut guest = saved("Guest");
        guest.security = SecurityType::Open;
        let expanded = Expanded::Active(home.key.clone());
        let scene = scene_of(&on(vec![home, guest, row("Office")]), Some(&expanded), &Edit::default());
        paint::render(&mut ui, &scene, None, (&crate::wayland::scrollbar::Shown::new(std::time::Instant::now()), false, false), std::time::Instant::now(), 1.4).expect("picture").save_png(root.join(format!("{name}@1.4.png"))).expect("save png");
    }
}

/// The menu as it stands on the screen, with objects no compositor knows: what is sent to them goes nowhere.
fn put_up(menu: &mut WifiPopup) {
    use wayland_client::{Connection, Proxy};
    let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let conn = Connection::from_socket(ours).unwrap();
    let to = || conn.backend().downgrade();
    menu.lay();
    menu.open = Some(Open { generation: 1, surface: WlSurface::inert(to()), xdg: XdgSurface::inert(to()), popup: XdgPopup::inert(to()), viewport: WpViewport::inert(to()), slide: None, buffer: None, configured: false, dpr: 1.0, size: (WIDTH, menu.view.height()), anchor: 0, panel_size: (1920, 30), token: 0, resized: false });
}

/// The model is told one thing, made of the two facts of the menu: is it open, is a key line open in it.
#[test]
fn a_key_is_typed_only_in_an_open_menu() {
    let network = row("Gamma");
    let key = network.key.clone();
    let mut menu = WifiPopup { snapshot: on(vec![network]), ..WifiPopup::default() };
    assert_eq!(menu.menu_state(), MenuState::Closed);
    put_up(&mut menu);
    assert_eq!(menu.menu_state(), MenuState::Open);
    menu.expand(Expanded::Password(key.clone()));
    assert_eq!(menu.menu_state(), MenuState::Typing);
    menu.expand(Expanded::Note(key.clone()));
    assert_eq!(menu.menu_state(), MenuState::Open);
    menu.expand(Expanded::Password(key));
    menu.close();
    assert_eq!((menu.menu_state(), &menu.expanded), (MenuState::Closed, &None));
}

/// The refusal came while the menu was closed and the last picture read before the opening did not hold the network: the opening's
/// read brings the row with its word and no open line; the next refusal, with the menu open, opens the line.
#[test]
fn a_failure_while_the_menu_is_closed_opens_no_key_line() {
    let mut network = row("Gamma");
    network.state = WifiState::Failed("status:check_key".into());
    let key = network.key.clone();
    let mut menu = WifiPopup { snapshot: on(Vec::new()), ..WifiPopup::default() };
    menu.refresh();
    put_up(&mut menu);
    menu.snapshot = on(vec![network.clone()]);
    menu.refresh();
    assert_eq!(menu.expanded, None);
    menu.row_clicked(key.clone());
    assert_eq!(menu.expanded, Some(Expanded::Password(key.clone())), "the line is a click away");
    menu.collapse();
    network.asks_key = true;
    menu.snapshot = on(vec![network]);
    menu.refresh();
    assert_eq!(menu.expanded, Some(Expanded::Password(key)));
}

/// A refusal on the Bluetooth page opens no line that cannot be seen: the line opens with the Wi-Fi page, and only once.
#[test]
fn a_failure_on_the_bluetooth_page_opens_its_key_line_on_the_wifi_page() {
    let mut network = row("Gamma");
    network.state = WifiState::Failed("status:wrong_key".into());
    network.asks_key = true;
    let key = network.key.clone();
    let mut menu = WifiPopup::default();
    put_up(&mut menu);
    menu.activate(Hit::Tab(Tab::Bluetooth));
    menu.snapshot = on(vec![network]);
    menu.refresh();
    assert_eq!((menu.menu_state(), &menu.expanded), (MenuState::Open, &None));
    menu.activate(Hit::Tab(Tab::Wifi));
    assert_eq!(menu.expanded, Some(Expanded::Password(key)));
    menu.collapse();
    menu.activate(Hit::Tab(Tab::Bluetooth));
    menu.refresh();
    menu.activate(Hit::Tab(Tab::Wifi));
    assert_eq!(menu.expanded, None, "the user closed it");
}

/// A network that would not take its key gets its key line open at once, and once per failure: closing it is respected.
#[test]
fn a_failure_that_asks_for_the_key_opens_the_key_line_once() {
    let mut network = row("Gamma");
    network.state = WifiState::Failed("status:check_key".into());
    network.asks_key = true;
    let key = network.key.clone();
    let mut menu = WifiPopup { snapshot: on(vec![network.clone()]), ..WifiPopup::default() };
    put_up(&mut menu);
    menu.refresh();
    assert_eq!(menu.expanded, Some(Expanded::Password(key.clone())));
    menu.collapse();
    menu.refresh();
    assert_eq!(menu.expanded, None, "the user closed it");
    menu.snapshot = on(vec![row("Gamma")]);
    menu.refresh();
    menu.snapshot = on(vec![network]);
    menu.refresh();
    assert_eq!(menu.expanded, Some(Expanded::Password(key)), "a new failure asks again");
}

/// The network itself said the password did not fit (wpa_supplicant): the same key line, once.
#[test]
fn a_refused_password_opens_the_key_line_once() {
    let mut network = row("Gamma");
    network.state = WifiState::Failed("status:wrong_key".into());
    network.asks_key = true;
    let key = network.key.clone();
    let mut menu = WifiPopup { snapshot: on(vec![network]), ..WifiPopup::default() };
    put_up(&mut menu);
    menu.refresh();
    assert_eq!(menu.expanded, Some(Expanded::Password(key)));
    menu.collapse();
    menu.refresh();
    assert_eq!(menu.expanded, None, "the user closed it");
}

/// The line being typed keeps its row, its place and its network's name when the network vanishes, and says so.
#[test]
fn the_key_line_stays_when_its_network_vanishes() {
    let (a, b) = (row("Alpha"), row("Beta"));
    let key = b.key.clone();
    let mut menu = WifiPopup { snapshot: on(vec![a.clone(), b]), order: vec![a.key.clone(), key.clone()], ..WifiPopup::default() };
    menu.row_clicked(key.clone());
    assert_eq!(menu.expanded, Some(Expanded::Password(key.clone())));
    // the model's picture no longer has Beta (its handle's snapshot is what refresh takes)
    let handle = WifiHandle::new(Arc::new(CaptureWifi { name: "Alpha", security: SecurityType::WpaPsk, actions: Mutex::new(Vec::new()) }), Box::new(|| {}));
    for _ in 0..100 { if !handle.snapshot().rows.is_empty() { break; } std::thread::sleep(Duration::from_millis(10)); }
    menu.handle = Some(handle);
    menu.refresh();
    assert_eq!(menu.expanded, Some(Expanded::Password(key.clone())));
    let beta = menu.snapshot.rows.iter().find(|r| r.key == key).expect("the edited row is kept");
    assert_eq!(beta.state, WifiState::Failed("status:gone".into()));
    assert!(menu.order.contains(&key));
}

/// A menu without a window, laid out for a screen `screen` logical px high.
fn menu_on(screen: i32, snapshot: WifiSnapshot) -> WifiPopup {
    let limit = menu_view::limit(Some(screen));
    let order = snapshot.rows.iter().map(|r| r.key.clone()).collect();
    let mut menu = WifiPopup { snapshot, order, limit, view: MenuView::new(limit, WIDTH, 0, std::time::Instant::now()), ..WifiPopup::default() };
    menu.lay();
    menu
}

fn many(count: u8) -> Vec<WifiRow> {
    (0..count).map(|n| { let mut r = row(&format!("Network {n}")); r.signal = 90 - n * 5; r }).collect()
}

fn hotspot(active: bool) -> Option<HotspotRow> {
    Some(HotspotRow { active, sensitive: true, client: !active, name: "hotspot".into(), password: "0123456789ABCDEF".into() })
}

fn press(at: (f64, f64), down: bool) -> Ev { Ev::Button { button: Button::Left, down, pos: at } }

#[test]
fn the_window_keeps_under_its_limit_in_every_state_and_only_the_list_gives_way() {
    use crate::data::bluetooth_menu::{BtPrompt, BtStatus};
    let main = menu_view::limit(Some(960));
    let mut wifi = menu_on(960, WifiSnapshot { hotspot: hotspot(false), ..on(many(12)) });
    let height = wifi.view.height();
    assert_eq!((height, wifi.shown.height), (62 + 156 + 70, height), "header, four networks, the two buttons");
    wifi.expand(Expanded::Password(wifi.order[11].clone()));
    wifi.lay();
    let line = wifi.focus_rect().expect("the key line");
    assert!(line.1 >= wifi.shown.list.1 && line.1 + line.3 <= wifi.shown.list.1 + wifi.shown.list.3 + 0.01, "the opened line is in the list's view");
    assert!(wifi.view.height() <= main && wifi.shown.height == wifi.view.height());
    let devices: Vec<_> = (0..6).map(|n| bt_device(&format!("Device {n}"), "phone", true, n == 0)).collect();
    for prompt in [None, Some(BtPrompt::EnterPin), Some(BtPrompt::Confirm(1)), Some(BtPrompt::Allow), Some(BtPrompt::Passkey(1))] {
        for status in [BtStatus::None, BtStatus::Error("org.bluez.Error.Failed".into())] {
            let mut menu = menu_on(960, WifiSnapshot::default());
            menu.tab = Tab::Bluetooth;
            menu.bt_snapshot = BtSnapshot { receive: Some(ReceiveMode::Ask), prompt: prompt.clone(), status, ..bt_on(devices.clone()) };
            menu.lay();
            assert!(menu.shown.height <= main, "{prompt:?}: {}", menu.shown.height);
            assert!(menu.shown.max_scroll() > 0.0 && menu.shown.list.3 >= 100.0, "{prompt:?}: at least two devices, the rest scrolls");
        }
    }
}

/// On the ScreenPad two rows do not fit between the header and the buttons: the list is whole and the page scrolls, by the wheel
/// over the list too, and an opened line comes into view.
#[test]
fn on_a_low_screen_the_page_scrolls_and_not_the_list() {
    let mut menu = menu_on(489, WifiSnapshot { hotspot: hotspot(false), ..on(many(12)) });
    assert_eq!((menu.view.height(), menu.shown.max_scroll()), (195, 0.0));
    let at = (200.0, 150.0);
    let first = menu.shown.hit(at);
    assert!(menu.pointer(Ev::Wheel { steps: -1.0, pos: at }, false, std::time::Instant::now()).0);
    assert!(menu.hover.is_some() && menu.hover != first, "another network is under the pointer");
    menu.pointer(Ev::Wheel { steps: -99.0, pos: at }, false, std::time::Instant::now());
    let buttons = (30.0, 195.0 - 16.0 - 20.0);
    menu.pointer(Ev::Motion(buttons), false, std::time::Instant::now());
    assert_eq!(menu.hover, Some(Hit::Airplane), "the page's foot stands at the window's");
    menu.expand(Expanded::Password(menu.order[2].clone()));
    menu.lay();
    let line = menu.focus_rect().expect("the key line");
    menu.pointer(Ev::Motion((200.0, 16.0 + 10.0)), false, std::time::Instant::now());
    assert_eq!(menu.hover, Some(Hit::Row(menu.order[2].clone())), "the line {line:?} is at the window's top");
    // one network fits under the limit whole
    assert_eq!(menu_on(489, on(many(1))).shown.height, 62 + 36 + 70);
}

/// Three networks and the line about the search: the list's height does not fall back when the search starts.
#[test]
fn the_search_line_takes_no_network_from_the_list() {
    let quiet = menu_on(960, on(many(12)));
    let search = menu_on(960, WifiSnapshot { scanning: true, ..on(many(4)) });
    assert_eq!(quiet.shown.list.3, search.shown.list.3);
}

#[test]
fn airplane_and_the_hotspot_are_two_buttons_whose_words_are_hints() {
    let mut menu = menu_on(960, WifiSnapshot { hotspot: hotspot(false), ..on(many(2)) });
    let rect = |menu: &WifiPopup, hit: Hit| menu.shown.fixed.iter().find(|i| i.hit.as_ref() == Some(&hit)).unwrap().rect;
    let (plane, spot) = (rect(&menu, Hit::Airplane), rect(&menu, Hit::Hotspot));
    assert_eq!((plane.1, plane.2, plane.3, spot.2, spot.3), (spot.1, spot.2, 40.0, plane.2, 40.0));
    let words = |menu: &WifiPopup| menu.shown.fixed.iter().find_map(|i| match &i.draw { Draw::Label { text, .. } | Draw::Warning { text, .. } => Some((text.clone(), i.rect)), _ => None });
    assert_eq!(words(&menu), None, "nothing is said until it is asked");
    let height = menu.shown.height;
    menu.pointer(Ev::Motion((spot.0 + 5.0, spot.1 + 5.0)), false, std::time::Instant::now());
    menu.lay();
    let (text, at) = words(&menu).expect("what the hotspot costs");
    assert_eq!((text.as_str(), at.1, at.3), ("Turning it on drops the current Wi-Fi", spot.1, spot.3));
    assert!(menu.shown.fixed.iter().any(|i| matches!(&i.draw, Draw::Warning { word, .. } if word == "drops")), "the word that costs the internet is the red one");
    assert_eq!(menu.shown.height, height);
    let hint = MenuBody::hint(&menu).expect("hint");
    assert_eq!((hint.title.as_str(), hint.note.as_str()), ("Hotspot", "off · click to turn on"));
    menu.pointer(Ev::Leave, false, std::time::Instant::now());
    menu.snapshot.hotspot = hotspot(true);
    menu.lay();
    assert_eq!(words(&menu).map(|w| w.0).as_deref(), Some("Disconnects Wi-Fi while on"), "while it is on, without the pointer");
    menu.pointer(Ev::Motion((spot.0 + 5.0, spot.1 + 5.0)), false, std::time::Instant::now());
    assert_eq!(MenuBody::hint(&menu).unwrap().note, "hotspot  ·  0123456789ABCDEF  ·  on · click to turn off");
    // the chosen pictures of the two slots stand on the buttons
    menu.icons.insert("hotspot".into(), "sky:airplane".into());
    menu.lay();
    assert!(menu.shown.fixed.iter().any(|i| i.hit == Some(Hit::Hotspot) && matches!(&i.draw, Draw::State { icon, on: true, .. } if icon.chosen.as_deref() == Some("sky:airplane"))));
}

#[test]
fn a_footer_button_that_cannot_be_used_sends_nothing_and_says_why() {
    let (mut menu, capture) = captured_menu("Home", SecurityType::WpaPsk);
    menu.snapshot = WifiSnapshot { wireless_enabled: false, airplane: None, hotspot: Some(HotspotRow::default()), ..on(Vec::new()) };
    menu.lay();
    for hit in [Hit::Airplane, Hit::Hotspot] {
        let at = centre(&menu.shown, &hit);
        menu.pointer(Ev::Motion(at), false, std::time::Instant::now());
        assert_eq!(MenuBody::hint(&menu).unwrap().note, "Wi-Fi is off");
        menu.pointer(press(at, true), false, std::time::Instant::now());
        menu.pointer(press(at, false), false, std::time::Instant::now());
    }
    // the worker takes its commands in order: had a click above sent one, it would come before this one (airplane mode turns the radio off)
    menu.activate(Hit::WifiSwitch);
    let actions = captured_actions(&capture);
    assert!(matches!(actions.first(), Some(NmAction::SetWireless(true))), "{actions:?}");
}

#[test]
fn both_tabs_have_the_size_of_the_wider_word() {
    let mut ui = crate::wayland::gallery::ui();
    let mut menu = menu_on(960, on(Vec::new()));
    menu.measure(&mut ui);
    menu.lay();
    let tab = |tab| menu.shown.fixed.iter().find(|i| i.hit == Some(Hit::Tab(tab))).unwrap().rect;
    let (wifi, bluetooth) = (tab(Tab::Wifi), tab(Tab::Bluetooth));
    assert_eq!((wifi.1, wifi.2, wifi.3), (bluetooth.1, bluetooth.2, bluetooth.3));
    let style = kit::style(&ui, kit::scale::BODY_PT, ui.sky.foreground, 1.0);
    assert!(wifi.2 >= ui.shape("Bluetooth", &style).width + 16.0);
}

/// The lines of the page that are cut when they are too long, in every language of the menu.
#[test]
fn the_words_of_the_page_fit_their_places_in_every_language() {
    let mut ui = crate::wayland::gallery::ui();
    let style = kit::style(&ui, kit::scale::CAPTION_PT, ui.sky.foreground, 1.0);
    for json in [include_str!("../../../vendor/setup/desktop/share/sky-desktop/strings/en.json"), include_str!("../../../vendor/setup/desktop/share/sky-desktop/strings/ru.json"), include_str!("../../../vendor/setup/desktop/share/sky-desktop/strings/ua.json")] {
        let words: std::collections::HashMap<String, serde_json::Value> = serde_json::from_str(json).expect("strings");
        for (key, room) in [("net.hotspot_off_hint", 256.0), ("net.hotspot_client_hint", 256.0), ("net.enterprise", 340.0)] {
            let text = words[key].as_str().unwrap();
            let width = ui.shape(text, &style).width;
            assert!(width <= room, "{key}: {text} is {width} wide");
        }
    }
}

#[test]
fn a_key_takes_64_characters_and_no_more() {
    let mut e = Edit::default();
    e.key(Key::Text, &"a".repeat(60));
    e.key(Key::Text, "bcdefgh");
    assert_eq!((e.value.chars().count(), e.cursor), (64, 64));
    assert!(e.value.ends_with("bcde") && e.valid(SecurityType::WpaPsk));
    e.key(Key::Home, "");
    e.key(Key::Text, "x");
    assert_eq!((e.value.chars().next(), e.cursor), (Some('a'), 0), "a full line takes nothing");
    e.key(Key::Delete, "");
    e.key(Key::Text, "ж");
    assert_eq!((e.value.chars().next(), e.value.chars().count()), (Some('ж'), 64));
}

/// The gallery of the dropdown menus (`wayland::gallery`): both pages as their window shows them, in the states a first look misses.
#[test]
#[ignore = "gallery"]
fn gallery() {
    use crate::data::bluetooth_menu::BtPrompt;
    use crate::data::wifi_menu::SavedKey;
    use crate::wayland::gallery;
    let mut ui = gallery::ui();
    let mut save = |mut menu: WifiPopup, hover: Option<Hit>, page: &str, name: &str| {
        menu.strings = gallery::strings();
        menu.hover = hover;
        menu.measure(&mut ui);
        menu.lay();
        let view = menu.view;
        println!("{page}-{name}: {} of {}", view.height(), menu.shown.height);
        gallery::save(view.picture(&mut menu, &mut ui, gallery::DPR, std::time::Instant::now()), page, name);
    };
    let home = connected_home(SavedKey::Known("test-password-123".into()));
    let with = |name: &str, signal, saved_one: bool| { let mut r = if saved_one { saved(name) } else { row(name) }; r.signal = signal; r };
    let mut guest = with("Guest", 48, false);
    guest.security = SecurityType::Open;
    let neighbour = with("TP-Link 4F2A", 66, false);
    let rows = vec![home.clone(), with("Cafe 5G", 62, true), neighbour.clone(), with("Flat 12", 55, true), guest, with("Kitchen", 18, false)];
    let base = WifiSnapshot { hotspot: hotspot(false), ..on(rows) };
    let long = WifiSnapshot { rows: std::iter::once(home.clone()).chain(many(11)).collect(), ..base.clone() };
    let open = |screen: i32, snapshot: &WifiSnapshot, line: Expanded, edit: Edit| { let mut menu = menu_on(screen, snapshot.clone()); menu.expand(line); menu.edit = edit; menu };
    let typed = |n: usize, show: bool| Edit { value: "0123456789abcdef".repeat(4)[..n].into(), cursor: n, show };
    save(menu_on(960, long.clone()), None, "wifi", "networks-12");
    let mut scrolled = menu_on(960, long.clone());
    scrolled.scroll = 100.0;
    save(scrolled, None, "wifi", "networks-12-part");
    save(menu_on(960, base.clone()), Some(Hit::Row(base.rows[1].key.clone())), "wifi", "hover-row");
    save(menu_on(960, base.clone()), Some(Hit::Tab(Tab::Bluetooth)), "wifi", "hover-tab");
    save(menu_on(960, base.clone()), Some(Hit::Hotspot), "wifi", "hotspot-hover");
    let spot = WifiSnapshot { hotspot: hotspot(true), rows: base.rows[1..].to_vec(), ..base.clone() };
    save(menu_on(960, spot.clone()), None, "wifi", "hotspot-on");
    save(menu_on(960, spot), Some(Hit::Hotspot), "wifi", "hotspot-on-hover");
    let plane = WifiSnapshot { wireless_enabled: false, hardware_enabled: true, airplane: Some(true), hotspot: Some(HotspotRow::default()), ..WifiSnapshot::default() };
    save(menu_on(960, plane), Some(Hit::Airplane), "wifi", "airplane-on");
    let key_line = Expanded::Password(neighbour.key.clone());
    save(open(960, &base, key_line.clone(), typed(10, false)), None, "wifi", "key-line");
    save(open(960, &base, key_line.clone(), typed(64, true)), None, "wifi", "key-line-64");
    let mut details = open(960, &base, Expanded::Active(home.key.clone()), Edit::default());
    details.snapshot = base.clone(); // the key the model answers with
    save(details, None, "wifi", "details");
    let mut failing = base.clone();
    failing.rows[1].state = WifiState::Failed("reason:11".into());
    failing.rows[2].state = WifiState::Failed("status:wrong_key".into());
    failing.rows[3].state = WifiState::Connecting;
    failing.scanning = true;
    save(menu_on(960, failing.clone()), None, "wifi", "failures");
    save(open(960, &failing, key_line.clone(), Edit::default()), None, "wifi", "failure-key-line");
    let mut login = base.clone();
    login.rows[2].security = SecurityType::Enterprise;
    save(open(960, &login, Expanded::Note(neighbour.key.clone()), Edit::default()), None, "wifi", "login-note");
    save(menu_on(489, long.clone()), None, "screenpad", "wifi-top");
    let mut bottom = menu_on(489, long.clone());
    bottom.pointer(Ev::Wheel { steps: -99.0, pos: (200.0, 100.0) }, false, std::time::Instant::now());
    save(bottom, None, "screenpad", "wifi-bottom");
    let mut bottom = menu_on(489, long);
    bottom.pointer(Ev::Wheel { steps: -99.0, pos: (200.0, 100.0) }, false, std::time::Instant::now());
    save(bottom, Some(Hit::Hotspot), "screenpad", "wifi-bottom-hotspot");
    save(open(489, &base, key_line, typed(10, false)), None, "screenpad", "wifi-key-line");
    let devices = vec![bt_device("Studio Headphones", "audio-headset", true, true), bt_device("Travel Mouse", "input-mouse", true, false), bt_device("Compact Keyboard", "input-keyboard", true, false), bt_device("Phone", "phone", false, false), bt_device("TV", "video-display", false, false), bt_device("Speaker", "audio-card", false, false)];
    let bluetooth = BtSnapshot { receive: Some(ReceiveMode::Ask), ..bt_on(devices) };
    let page = |screen: i32, snapshot: BtSnapshot| { let mut menu = menu_on(screen, WifiSnapshot::default()); menu.tab = Tab::Bluetooth; menu.bt_snapshot = snapshot; menu.show_line = true; menu };
    save(page(960, bluetooth.clone()), None, "bluetooth", "devices-6");
    save(page(960, bluetooth.clone()), Some(Hit::BtReceive(ReceiveMode::Always)), "bluetooth", "hover-always");
    save(page(960, BtSnapshot { powered: false, ..bt_on(Vec::new()) }), None, "bluetooth", "off");
    save(page(960, BtSnapshot::default()), None, "bluetooth", "no-service");
    let mut pin = page(960, BtSnapshot { prompt: Some(BtPrompt::EnterPin), ..bluetooth.clone() });
    pin.pin = Edit { value: "0000".into(), cursor: 4, show: true };
    save(pin, None, "bluetooth", "pin");
    save(page(960, BtSnapshot { prompt: Some(BtPrompt::Confirm(123456)), ..bluetooth.clone() }), None, "bluetooth", "confirm");
    save(page(489, BtSnapshot { prompt: Some(BtPrompt::Confirm(123456)), ..bluetooth }), None, "screenpad", "bluetooth-confirm");
}
