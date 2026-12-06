use super::*;
use crate::data::sessionconfig::SessionConfig;
use crate::scratch::ScratchDir;
use std::fs;

fn ui() -> Ui {
    let theme = include_str!("../../../vendor/setup/desktop/share/sky-desktop/theme.json");
    Ui::load(&|key| std::env::var(key).ok(), theme, &SessionConfig::default()).expect("theme and font")
}

fn menu() -> (FavoritesMenu, ScratchDir) {
    let root = ScratchDir::new("favorites-menu");
    let apps = root.join("applications"); fs::create_dir_all(&apps).unwrap();
    fs::write(apps.join("one.desktop"), "[Desktop Entry]\nType=Application\nName=One\nIcon=utilities-terminal\nExec=one\nStartupWMClass=One\n").unwrap();
    fs::write(apps.join("two.desktop"), "[Desktop Entry]\nType=Application\nName=Two\nIcon=utilities-terminal\nExec=two\n").unwrap();
    fs::write(apps.join("three.desktop"), "[Desktop Entry]\nType=Application\nName=Three\nIcon=utilities-terminal\nExec=three\n").unwrap();
    fs::write(apps.join("quiet.desktop"), "[Desktop Entry]\nType=Application\nName=Quiet\nNoDisplay=true\nExec=quiet\n").unwrap();
    fs::write(apps.join("gone.desktop"), "[Desktop Entry]\nType=Application\nName=Gone\nHidden=true\nExec=gone\n").unwrap();
    let db = ServiceDb::scan(vec![apps], vec![]);
    let path = root.join("favorites.conf");
    fs::write(&path, "# heading\n[One]\nclass = One\nworkspace = 0\ndesktop = one\n").unwrap();
    let mut menu = FavoritesMenu { strings: Strings::english(), path, autostart_dir: root.join("autostart"), db: Some(db), ..FavoritesMenu::default() };
    menu.reload_rows(); menu.filter();
    (menu, root)
}

#[test]
fn main_page_clicks_launch_switch_workspace_add_and_all() {
    let (mut menu, _root) = menu(); menu.desktops = 3; menu.size(&mut ui());
    assert!(matches!(menu.activate(Hit::Launch(0)), After::App(id) if id == "one.desktop"));
    menu.activate(Hit::Autostart(0)); assert!(menu.rows[0].autostart);
    menu.activate(Hit::Workspace(0)); menu.size(&mut ui());
    menu.activate(Hit::Choose(2)); assert_eq!(menu.rows[0].favorite.workspace, 2);
    assert!(matches!(menu.activate(Hit::All), After::Launcher));
    menu.activate(Hit::Add); assert_eq!(menu.page, Page::Add);
}

#[test]
fn add_page_search_add_back_and_remove() {
    let (mut menu, _root) = menu();
    menu.activate(Hit::Add); menu.size(&mut ui());
    // NoDisplay and Hidden entries are not offered; the favorite already in the file is not offered again
    assert_eq!(menu.filtered.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Three", "Two"]);
    menu.edit_search(Key::Text, "Two"); menu.size(&mut ui());
    assert_eq!(menu.filtered.len(), 1);
    menu.activate(Hit::Candidate(0)); assert_eq!(menu.page, Page::Main);
    assert_eq!(menu.rows.len(), 2);
    menu.activate(Hit::Remove(1)); assert_eq!(menu.rows.len(), 1);
    menu.activate(Hit::Add); menu.activate(Hit::Back); assert_eq!(menu.page, Page::Main);
}

#[test]
fn keyboard_tab_enter_escape() {
    let (mut menu, _root) = menu(); menu.size(&mut ui());
    menu.key(MenuKey::Tab); assert_eq!(menu.focus, Some(Hit::Launch(0)));
    assert!(matches!(menu.key(MenuKey::Enter).1, After::App(_)));
    menu.activate(Hit::Add); menu.size(&mut ui());
    assert!(matches!(menu.key(MenuKey::Escape).1, After::Nothing));
    assert_eq!(menu.page, Page::Main);
    assert!(matches!(menu.key(MenuKey::Escape).1, After::Close));
}

#[test]
fn add_page_accepts_spaces_in_a_search_without_a_selected_row() {
    let (mut menu, _root) = menu();
    menu.activate(Hit::Add);
    menu.key(MenuKey::Char('T'));
    menu.key(MenuKey::Space);
    assert_eq!(menu.search.value, "T ");
}

#[test]
fn removing_an_uninstalled_favorite_cleans_its_managed_autostart() {
    let (mut menu, _root) = menu();
    menu.activate(Hit::Autostart(0));
    assert!(menu.autostart_dir.join("one.desktop").exists());
    menu.db = None;
    menu.reload_rows();
    menu.activate(Hit::Remove(0));
    assert!(!menu.autostart_dir.join("one.desktop").exists());
}

#[test]
#[ignore = "writes pictures for review"]
fn pictures() {
    let (mut menu, _root) = menu(); let mut ui = ui(); let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/own-menu-pictures");
    fs::create_dir_all(&dir).unwrap();
    menu.activate(Hit::Add); menu.activate(Hit::Candidate(0)); menu.activate(Hit::Autostart(1));
    menu.desktops = 4; menu.hover = Some(Hit::Launch(0));
    menu.size(&mut ui); menu.render(&mut ui, 1.4).unwrap().save_png(dir.join("favorites-main@1.4.png")).unwrap();
    menu.hover = None; menu.activate(Hit::Workspace(1));
    menu.size(&mut ui); menu.render(&mut ui, 1.4).unwrap().save_png(dir.join("favorites-chooser@1.4.png")).unwrap();
    menu.key(MenuKey::Escape); menu.activate(Hit::Add); menu.size(&mut ui); menu.render(&mut ui, 1.4).unwrap().save_png(dir.join("favorites-add@1.4.png")).unwrap();
}
