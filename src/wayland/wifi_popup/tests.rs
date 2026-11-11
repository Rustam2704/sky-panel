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
        is_active: false,
        last_error: None,
        last_used: 0,
        is_slave: false,
    }
}
#[test]
fn layout_hits_stable_keys_and_inline_controls() {
    let snapshot = WifiSnapshot {
        rows: vec![row("/ap1"), row("/ap2")],
        ..WifiSnapshot::default()
    };
    let key = snapshot.rows[0].key.clone();
    let lay = Layout::build(&snapshot, Some(&key), 0.0);
    assert_eq!(
        lay.hit((30.0, LIST_TOP + 10.0)),
        Some(Hit::Row(key.clone()))
    );
    assert_eq!(
        lay.hit((60.0, LIST_TOP + ROW + 8.0)),
        Some(Hit::Password(key.clone()))
    );
    assert_eq!(
        lay.hit((330.0, LIST_TOP + ROW + 8.0)),
        Some(Hit::Connect(key))
    );
    assert_eq!(
        lay.hit((30.0, LIST_TOP + EXPANDED + 10.0)),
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
