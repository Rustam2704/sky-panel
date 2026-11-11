use super::*;

fn row(ap: &str) -> WifiRow {
    let key = WifiRowKey {
        ap_path: ap.into(),
        connection_path: "/".into(),
    };
    WifiRow {
        key,
        name: ap.into(),
        ssid: ap.into(),
        signal: 70,
        security: SecurityType::WpaPsk,
        saved_connection_path: None,
        device_path: "/d".into(),
        ap_path: ap.into(),
        state: WifiState::Disconnected,
        device_state: 30,
        is_active: false,
        last_error: None,
        last_used: 0,
        is_slave: false,
        details: vec![crate::data::wifi_menu::WifiDetailSection {
            title: "Wi-Fi".into(),
            entries: vec![("Access Point (SSID)".into(), ap.into()), ("Signal Strength".into(), "70%".into()), ("Security Type".into(), "WPA2-PSK".into())],
        }],
    }
}
#[test]
fn layout_hits_stable_keys_and_inline_controls() {
    let snapshot = WifiSnapshot {
        rows: vec![row("/ap1"), row("/ap2")],
        ..WifiSnapshot::default()
    };
    let key = snapshot.rows[0].key.clone();
    let lay = Layout::build(&snapshot, Some(&key), Some(&key), 0.0);
    let first_y = lay.rows[0].1;
    assert_eq!(
        lay.hit((30.0, first_y + 10.0)),
        Some(Hit::Row(key.clone()))
    );
    assert_eq!(
        lay.hit((60.0, first_y + ROW + 10.0)),
        Some(Hit::Password(key.clone()))
    );
    assert_eq!(
        lay.hit((300.0, first_y + 10.0)),
        Some(Hit::Connect(key))
    );
    assert_eq!(
        lay.hit((30.0, lay.rows[1].1 + 10.0)),
        Some(Hit::Row(snapshot.rows[1].key.clone()))
    );
}
#[test]
fn password_unicode_editing_and_validity() {
    let mut e = Edit::default();
    e.key(Key::Text, "abcde123");
    e.key(Key::Left, "");
    e.key(Key::Backspace, "");
    assert_eq!(e.value, "abcde13");
    assert_eq!(e.cursor, 6);
    e.key(Key::Text, "é");
    assert_eq!(e.value, "abcde1é3");
    assert!(e.valid(SecurityType::WpaPsk));
    assert_eq!(e.shown().chars().count(), 8);
}
#[test]
fn focus_mode_returns_to_none() {
    assert_eq!(interactivity(true), 2);
    assert_eq!(
        interactivity(false),
        crate::geometry::KEYBOARD_INTERACTIVITY
    );
}
#[test]
fn route_toggles_open_close_open() {
    let mut open = false;
    open = toggled(open, false);
    assert!(open);
    open = toggled(open, true);
    assert!(!open);
    assert!(
        !toggled(false, true),
        "popup_done before release still consumes the same click"
    );
    open = toggled(open, false);
    assert!(open);
}

/// W4 headless visual evidence. Run explicitly; reads NM only for the live case.
#[test]
#[ignore = "writes W4 PNG fixtures and attempts one read-only live snapshot"]
fn render_w4_shots() {
    use crate::data::sessionconfig::SessionConfig;
    let theme = include_str!("../../../../../desktop/share/sky-desktop/theme.json");
    let mut ui = Ui::load(&|key| std::env::var(key).ok(), theme, &SessionConfig::default())
        .expect("theme and font");
    let root = std::path::Path::new("../../work/2026-11-11-wifi-rust/shots");
    std::fs::create_dir_all(root).expect("shots directory");
    let enabled = WifiSnapshot { wireless_enabled: true, hardware_enabled: true, ..WifiSnapshot::default() };
    let mut connected = row("/ap/connected");
    connected.name = "Home network".into();
    connected.ssid = "Home network".into();
    connected.key.connection_path = "/profile/home".into();
    connected.saved_connection_path = Some("/profile/home".into());
    connected.state = WifiState::Connected;
    connected.device_state = 100;
    connected.is_active = true;
    connected.signal = 86;
    let mut connecting = connected.clone();
    connecting.name = "Office".into();
    connecting.ssid = "Office".into();
    connecting.key.connection_path = "/profile/office".into();
    connecting.saved_connection_path = Some("/profile/office".into());
    connecting.state = WifiState::Connecting;
    connecting.device_state = 70;
    connecting.is_active = false;
    let mut failed = connecting.clone();
    failed.name = "Failed office".into();
    failed.ssid = "Failed office".into();
    failed.state = WifiState::Failed("Authentication required".into());
    failed.device_state = 120;
    let mut new_secure = row("/ap/new");
    new_secure.name = "Cafe Secure".into();
    new_secure.ssid = "Cafe Secure".into();
    let mut saved = connected.clone();
    saved.name = "Saved out of range".into();
    saved.ssid = "Saved out of range".into();
    saved.state = WifiState::Disconnected;
    saved.device_state = 30;
    saved.is_active = false;
    saved.signal = 0;
    saved.last_used = 0;
    let mut hidden = saved.clone();
    hidden.name = "Hidden profile".into();
    hidden.ssid.clear();
    hidden.key.connection_path = "/profile/hidden".into();
    hidden.saved_connection_path = Some("/profile/hidden".into());
    let cases = [
        ("wifi-off", WifiSnapshot { wireless_enabled: false, hardware_enabled: true, ..WifiSnapshot::default() }, None, None),
        ("scanning-empty", WifiSnapshot { scanning: true, ..enabled.clone() }, None, None),
        ("connected", WifiSnapshot { rows: vec![connected.clone(), new_secure.clone()], ..enabled.clone() }, Some(connected.key.clone()), None),
        ("connecting", WifiSnapshot { rows: vec![connecting], ..enabled.clone() }, None, None),
        ("failed", WifiSnapshot { rows: vec![failed.clone()], ..enabled.clone() }, Some(failed.key.clone()), None),
        ("secured-password", WifiSnapshot { rows: vec![new_secure.clone()], ..enabled.clone() }, Some(new_secure.key.clone()), Some(new_secure.key.clone())),
        ("saved-out-of-range", WifiSnapshot { rows: vec![saved], ..enabled.clone() }, None, None),
        ("hidden-profile", WifiSnapshot { rows: vec![hidden], ..enabled.clone() }, None, None),
    ];
    let dpr = 1.4;
    for (name, snapshot, expanded, editing) in cases {
        let layout = Layout::build(&snapshot, expanded.as_ref(), editing.as_ref(), 0.0);
        let mut pm = ui.frame((WIDTH as f64*dpr).ceil() as u32, (f64::from(layout.height)*dpr).ceil() as u32, dpr).expect("frame");
        render(&mut ui, &mut pm, &snapshot, &layout, expanded.as_ref(), editing.as_ref(),
            &Edit::default(), &Edit::default(), false, None, dpr);
        pm.save_png(root.join(format!("{name}.png"))).expect("save png");
    }
    let live = match SystemNmBus::read_once() {
        Ok(snapshot) => snapshot,
        Err(error) => WifiSnapshot { error: Some(error), ..enabled },
    };
    let layout = Layout::build(&live, None, None, 0.0);
    let mut pm = ui.frame((WIDTH as f64*dpr).ceil() as u32, (f64::from(layout.height)*dpr).ceil() as u32, dpr).expect("frame");
    render(&mut ui, &mut pm, &live, &layout, None, None, &Edit::default(), &Edit::default(), false, None, dpr);
    pm.save_png(root.join("live-read-only.png")).expect("save live png");
}
