use super::*;
use crate::dbus::keyboard::{Event, Layout};
use crate::wayland::gallery;

fn layouts(current: u32) -> keyboard::State {
    let mut state = keyboard::State::default();
    let layout = |short: &str, long: &str| Layout { short: short.into(), display: String::new(), long: long.into() };
    state.apply(Event::List(vec![layout("us", "English (US)"), layout("ru", "Russian"), layout("ua", "Ukrainian")]));
    state.apply(Event::Layout(current));
    state
}

fn menu(ui: &mut Ui, current: u32) -> LanguageMenu {
    let colours = [("EN", [0x3b, 0x7d, 0xdd]), ("RU", [0x8f, 0x5b, 0x2e]), ("UA", [0xff, 0xd4, 0x47])].map(|(k, c)| (k.to_string(), c)).into();
    let mut menu = LanguageMenu { strings: Strings::english(), colours, ..LanguageMenu::default() };
    menu.set_state(&layouts(current));
    menu.opened();
    menu.size(ui);
    menu
}

fn centre(r: R) -> (f64, f64) { (r.0 + r.2 / 2.0, r.1 + r.3 / 2.0) }

fn click(menu: &mut LanguageMenu, hit: Hit) -> After {
    let pos = centre(menu.scene.as_ref().expect("scene").rect(hit).expect("rect"));
    menu.input(Ev::Button { button: Button::Left, down: true, pos });
    menu.input(Ev::Button { button: Button::Left, down: false, pos }).1
}

#[test]
fn a_row_per_layout_under_the_head() {
    let mut ui = gallery::ui();
    let mut menu = menu(&mut ui, 0);
    assert_eq!(menu.size(&mut ui), (236, 180));
    let scene = menu.scene.clone().expect("scene");
    assert_eq!(scene.gear, (194.0, 16.0, 32.0, 32.0));
    assert_eq!(scene.rows.iter().map(|r| (r.rect.1, r.code.as_str(), r.name.as_str())).collect::<Vec<_>>(),
        [(52.0, "EN", "English (US)"), (92.0, "RU", "Russian"), (132.0, "UA", "Ukrainian")]);
    // no list yet: the head alone
    menu.set_state(&keyboard::State::default());
    assert_eq!(menu.size(&mut ui), (236, 64));
    assert!(menu.render(&mut ui, 1.0).is_some());
    assert_eq!(code("de"), "DE", "a layout without a badge has its short name");
}

#[test]
fn a_click_and_the_keys_choose_a_layout_or_open_the_settings() {
    let mut ui = gallery::ui();
    let mut menu = menu(&mut ui, 0);
    assert!(matches!(click(&mut menu, Hit::Layout(2)), After::Layout(2)));
    assert!(matches!(click(&mut menu, Hit::Gear), After::Run(argv) if argv == ["systemsettings", "kcm_keyboard"]));
    menu.key(MenuKey::Down);
    menu.key(MenuKey::Down);
    assert!(matches!(menu.key(MenuKey::Enter).1, After::Layout(1)));
    menu.key(MenuKey::BackTab);
    menu.key(MenuKey::BackTab);
    assert_eq!(menu.focused(), Some(Hit::Gear), "the gear is before the first row and after the last");
    assert!(matches!(menu.key(MenuKey::Escape).1, After::Close));
    menu.input(Ev::Motion(centre(menu.scene.as_ref().expect("scene").gear)));
    assert_eq!(menu.hint().map(|h| h.title), Some("Language settings".into()));
}

#[test]
fn a_switch_while_open_moves_the_mark() {
    let mut ui = gallery::ui();
    let mut menu = menu(&mut ui, 0);
    let at = |menu: &mut LanguageMenu, ui: &mut Ui, row: usize| {
        let r = menu.scene.as_ref().expect("scene").rows[row].rect;
        menu.render(ui, 1.0).expect("picture").pixel(r.0 as u32 + 1, r.1 as u32 + 18).map(|p| (p.red(), p.green(), p.blue()))
    };
    assert_eq!(at(&mut menu, &mut ui, 0), Some((0x3b, 0x7d, 0xdd)), "the mark is in the layout's own colour");
    assert!(!menu.set_state(&layouts(0)), "nothing moved");
    assert!(menu.set_state(&layouts(2)));
    assert_ne!(at(&mut menu, &mut ui, 0), Some((0x3b, 0x7d, 0xdd)));
    assert_eq!(at(&mut menu, &mut ui, 2), Some((0xff, 0xd4, 0x47)));
}

#[test]
#[ignore = "gallery"]
fn gallery_pictures() {
    let mut ui = gallery::ui();
    for (current, name) in ["en", "ru", "ua"].into_iter().enumerate() {
        gallery::save_window(&mut menu(&mut ui, current as u32), &mut ui, gallery::MAIN, "language", name);
    }
    let mut menu = menu(&mut ui, 0);
    menu.hover = Some(Hit::Layout(2));
    gallery::save_window(&mut menu, &mut ui, gallery::MAIN, "language", "hover");
    gallery::save_window(&mut menu, &mut ui, gallery::SCREENPAD, "language", "screenpad");
    menu.hover = Some(Hit::Gear);
    gallery::save_window(&mut menu, &mut ui, gallery::MAIN, "language", "gear");
    menu.set_state(&keyboard::State::default());
    gallery::save_window(&mut menu, &mut ui, gallery::MAIN, "language", "empty");
}
