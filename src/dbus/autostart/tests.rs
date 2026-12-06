use super::*;
use crate::scratch::ScratchDir;
use std::fs;

fn fixture() -> (ScratchDir, Paths, ServiceDb) {
    let root = ScratchDir::new("autostart-dbus");
    let apps = root.join("applications");
    fs::create_dir_all(&apps).unwrap();
    fs::write(
        apps.join("one.desktop"),
        "[Desktop Entry]\nType=Application\nName=One\nIcon=one\nExec=one\nStartupWMClass=One\n",
    )
    .unwrap();
    fs::write(
        apps.join("two.desktop"),
        "[Desktop Entry]\nType=Application\nName=Two\nIcon=two\nExec=two\n",
    )
    .unwrap();
    fs::write(
        apps.join("quiet.desktop"),
        "[Desktop Entry]\nType=Application\nName=Quiet\nNoDisplay=true\nExec=quiet\n",
    )
    .unwrap();
    let paths = Paths {
        favorites: root.join("favorites.conf"),
        autostart: root.join("autostart"),
    };
    fs::write(
        &paths.favorites,
        "# keep\n[One]\nclass = One\nworkspace = 2\ndesktop = one\n",
    )
    .unwrap();
    let db = ServiceDb::scan(vec![apps], vec![]);
    (root, paths, db)
}

#[test]
fn rows_candidates_and_mutations_preserve_favorite_semantics() {
    let (_root, paths, db) = fixture();
    let logic = Logic {
        paths: &paths,
        db: &db,
    };
    let first: Value =
        serde_json::from_str(&state(&logic, &Strings::english(), 3).unwrap()).unwrap();
    assert_eq!(first["desktops"], 3);
    assert_eq!(first["rows"][0]["name"], "One");
    assert_eq!(first["rows"][0]["menu_id"], "one.desktop");
    assert_eq!(first["rows"][0]["desktop"], 2);
    assert_eq!(first["rows"][0]["at_login"], false);
    assert_eq!(first["labels"]["title"], "Autostart");
    let offered: Value = serde_json::from_str(&candidates_json(&logic, "tWo").unwrap()).unwrap();
    assert_eq!(offered.as_array().unwrap().len(), 1);
    assert_eq!(offered[0]["menu_id"], "two.desktop");
    assert_eq!(
        logic
            .candidates("")
            .unwrap()
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        ["Two"]
    );

    logic.add("two.desktop").unwrap();
    assert!(logic.candidates("").unwrap().is_empty());
    logic.set_at_login(1, true).unwrap();
    let copy = paths.autostart.join("two.desktop");
    assert!(
        fs::read_to_string(&copy)
            .unwrap()
            .contains("X-Sky-Panel-Favorite=true")
    );
    assert!(logic.rows().unwrap()[1].autostart);
    logic.set_at_login(1, false).unwrap();
    assert!(!copy.exists());
    logic.set_at_login(1, true).unwrap();
    logic.set_desktop(1, 3, 3).unwrap();
    assert_eq!(logic.rows().unwrap()[1].favorite.workspace, 3);
    let before = fs::read(&paths.favorites).unwrap();
    assert!(logic.set_desktop(99, 1, 3).is_err());
    assert!(logic.set_at_login(99, true).is_err());
    assert!(logic.remove(99).is_err());
    assert!(logic.set_desktop(1, 4, 3).is_err());
    assert_eq!(fs::read(&paths.favorites).unwrap(), before);
    assert!(copy.exists());
    logic.remove(1).unwrap();
    assert!(!copy.exists());
    assert_eq!(logic.rows().unwrap().len(), 1);
    assert!(
        fs::read_to_string(&paths.favorites)
            .unwrap()
            .starts_with("# keep")
    );
}

#[test]
fn private_bus_serves_methods_and_changed() {
    use sky_testbus::TestBus;
    use std::time::{Duration, Instant};
    use zbus::blocking::fdo::DBusProxy;

    let (root, _paths, _db) = fixture();
    let bus = TestBus::start();
    let address: zbus::Address = bus.address().parse().unwrap();
    let server_address = address.clone();
    let config = root.to_string_lossy().to_string();
    let apps = root.to_string_lossy().to_string();
    let env: Env = Arc::new(move |key| match key {
        "XDG_CONFIG_HOME" => Some(config.clone()),
        "XDG_DATA_HOME" => Some(apps.clone()),
        "XDG_DATA_DIRS" => Some(String::new()),
        _ => None,
    });
    // from_env expects applications/ under XDG_DATA_HOME; the fixture provides it there.
    spawn_with(move || super::super::connect(&server_address), env).unwrap();
    let client = super::super::connect(&address).unwrap();
    let dbus = DBusProxy::new(&client).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !dbus
        .name_has_owner(NAME.try_into().unwrap())
        .unwrap_or(false)
    {
        assert!(
            Instant::now() < deadline,
            "Autostart service did not own its private name"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let proxy = zbus::blocking::Proxy::new(&client, NAME, PATH, IFACE).unwrap();
    let mut changed = proxy.receive_signal("Changed").unwrap();
    let initial: String = proxy.call("Get", &()).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&initial).unwrap()["rows"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    let added: String = proxy.call("Add", &(String::from("two.desktop"),)).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&added).unwrap()["rows"][0]["menu_id"],
        "two.desktop"
    );
    assert!(changed.next().is_some());
    let on: String = proxy.call("SetAtLogin", &(0u32, true)).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&on).unwrap()["rows"][0]["at_login"],
        true
    );
    assert!(changed.next().is_some());
    let removed: String = proxy.call("Remove", &(0u32,)).unwrap();
    assert!(
        serde_json::from_str::<Value>(&removed).unwrap()["rows"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(changed.next().is_some());
}
