use std::cell::RefCell;
use std::rc::Rc;

use super::*;
use crate::data::sessionconfig::SessionConfig;

fn ui() -> Ui {
    let theme = include_str!("../../../vendor/setup/desktop/share/sky-desktop/theme.json");
    Ui::load(&|key| std::env::var(key).ok(), theme, &SessionConfig::default()).expect("theme and font")
}

fn menu() -> (SessionMenu, Rc<RefCell<Vec<Action>>>) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let recorder = Rc::clone(&sent);
    let menu = SessionMenu { strings: Strings::english(), runner: Box::new(move |action| recorder.borrow_mut().push(action)), ..SessionMenu::default() };
    (menu, sent)
}

#[test]
fn layout_and_growth() {
    let (mut menu, _) = menu();
    let mut ui = ui();
    let size = menu.size(&mut ui);
    let scene = menu.scene.as_ref().expect("measured scene");
    assert_eq!(size.1, 252);
    assert_eq!(size.0, scene.items[0].rect.2 as i32 + 32);
    for (i, item) in scene.items.iter().enumerate() {
        let y = [16.0, 74.0, 132.0, 190.0][i];
        assert_eq!(item.rect, (16.0, y, scene.items[0].rect.2, 46.0));
        assert_eq!(item.icon, (item.rect.0 + 13.0, y + 7.0, 32.0, 32.0));
        assert_eq!(item.label.0, item.rect.0 + 57.0);
    }
    let wider = scene::build(&menu.strings, scene.items[0].label.2 + 100.0);
    assert_eq!(wider.width, scene.width + 100);
    assert!(wider.items.iter().all(|item| item.rect.2 == scene.items[0].rect.2 + 100.0));
}

#[test]
fn pointer_activates_only_the_pressed_row() {
    let (mut menu, sent) = menu();
    menu.size(&mut ui());
    menu.opened();
    for (i, action) in Action::ALL.into_iter().enumerate() {
        let pos = (40.0, 16.0 + i as f64 * 58.0 + 23.0);
        menu.input(Ev::Motion(pos));
        assert_eq!(menu.hover, Some(action));
        menu.input(Ev::Button { button: Button::Left, down: true, pos });
        assert!(matches!(menu.input(Ev::Button { button: Button::Left, down: false, pos }).1, After::Close));
    }
    assert_eq!(*sent.borrow(), Action::ALL);
    menu.input(Ev::Button { button: Button::Left, down: true, pos: (40.0, 39.0) });
    assert!(matches!(menu.input(Ev::Button { button: Button::Left, down: false, pos: (40.0, 97.0) }).1, After::Nothing));
    assert_eq!(sent.borrow().len(), 4);
}

#[test]
fn keyboard_focus_and_escape() {
    let (mut menu, sent) = menu();
    menu.size(&mut ui());
    assert!(matches!(menu.key(MenuKey::Down).1, After::Nothing));
    assert_eq!(menu.focus, Some(0));
    menu.key(MenuKey::Down);
    assert_eq!(menu.focus, Some(1));
    assert!(matches!(menu.key(MenuKey::Enter).1, After::Close));
    assert_eq!(*sent.borrow(), [Action::Logout]);
    menu.closed();
    assert!(matches!(menu.key(MenuKey::Escape).1, After::Close));
    assert_eq!(sent.borrow().len(), 1);
    menu.key(MenuKey::BackTab);
    assert_eq!(menu.focus, Some(3));
    menu.key(MenuKey::Tab);
    assert_eq!(menu.focus, Some(0));
}

#[test]
#[ignore = "writes a picture for review"]
fn picture() {
    let (mut menu, _) = menu();
    let mut ui = ui();
    menu.size(&mut ui);
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/own-menu-pictures/session@1.4.png");
    std::fs::create_dir_all(path.parent().expect("picture directory")).expect("create picture directory");
    menu.render(&mut ui, 1.4).expect("picture").save_png(&path).expect("save png");
}

#[test]
#[ignore = "gallery"]
fn gallery() {
    use crate::wayland::gallery;
    let (mut menu, _) = menu();
    menu.strings = gallery::strings();
    let mut ui = gallery::ui();
    menu.size(&mut ui);
    gallery::save(menu.render(&mut ui, gallery::DPR), "session", "normal");
}
