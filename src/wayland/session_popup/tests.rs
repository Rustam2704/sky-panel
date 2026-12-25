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

/// The width is the longest name's: PAD, the icon, the gap, the name, PAD (a short name does not leave a wide empty strip).
#[test]
fn the_right_padding_is_the_left_one() {
    let strings = Strings::english();
    assert_eq!(scene::build(&strings, 60.0).width, 16 + 20 + 12 + 60 + 16);
    assert_eq!(scene::build(&strings, 10.0).width, 16 + 20 + 12 + 10 + 16);
}

#[test]
fn layout_and_growth() {
    let (mut menu, _) = menu();
    let mut ui = ui();
    let size = menu.size(&mut ui);
    let scene = menu.scene.as_ref().expect("measured scene");
    assert_eq!(size.1, 188);
    let width = f64::from(size.0);
    for (i, item) in scene.items.iter().enumerate() {
        let y = [16.0, 56.0, 96.0, 136.0][i];
        // the plate reaches 8 px out of the text column on both sides; icon and name start at PAD
        assert_eq!(item.rect, (8.0, y, width - 16.0, 36.0));
        assert_eq!(item.icon, (16.0, y + 8.0, 20.0, 20.0));
        assert_eq!(item.label.0, 48.0);
    }
    let wider = scene::build(&menu.strings, 300.0);
    let wider_by = wider.width - scene.width;
    assert!(wider_by > 0);
    assert!(wider.items.iter().all(|item| item.rect.2 == f64::from(wider.width - 16)));
}

#[test]
fn pointer_activates_only_the_pressed_row() {
    let (mut menu, sent) = menu();
    menu.size(&mut ui());
    menu.opened();
    for (i, action) in Action::ALL.into_iter().enumerate() {
        let pos = (40.0, 16.0 + i as f64 * 40.0 + 18.0);
        menu.input(Ev::Motion(pos));
        assert_eq!(menu.hover, Some(action));
        menu.input(Ev::Button { button: Button::Left, down: true, pos });
        assert!(matches!(menu.input(Ev::Button { button: Button::Left, down: false, pos }).1, After::Close));
    }
    assert_eq!(*sent.borrow(), Action::ALL);
    menu.input(Ev::Button { button: Button::Left, down: true, pos: (40.0, 34.0) });
    assert!(matches!(menu.input(Ev::Button { button: Button::Left, down: false, pos: (40.0, 74.0) }).1, After::Nothing));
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

/// Red pixels appear with the pointer or the keyboard on "Shut down" and nowhere else.
#[test]
fn shut_down_is_red_only_under_the_pointer_or_the_focus() {
    let (mut menu, _) = menu();
    let mut ui = ui();
    menu.size(&mut ui);
    let mut red = |menu: &mut SessionMenu| {
        let pm = menu.render(&mut ui, 1.0).expect("picture");
        pm.pixels().iter().filter(|p| i32::from(p.red()) > i32::from(p.green().max(p.blue())) + 24).count()
    };
    assert_eq!(red(&mut menu), 0, "at rest");
    menu.hover = Some(Action::Reboot);
    assert_eq!(red(&mut menu), 0, "another row");
    menu.hover = Some(Action::Shutdown);
    assert!(red(&mut menu) > 0);
    menu.hover = None;
    menu.focus = Some(3);
    assert!(red(&mut menu) > 0);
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
    menu.hover = Some(Action::Shutdown);
    gallery::save(menu.render(&mut ui, gallery::DPR), "session", "shutdown-hover");
    menu.hover = Some(Action::Reboot);
    gallery::save(menu.render(&mut ui, gallery::DPR), "session", "reboot-hover");
}
