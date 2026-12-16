use std::cell::RefCell;
use std::rc::Rc;

use super::*;
use crate::data::netq::{Art, PingView, Tone};
use crate::data::ping::{Num, Summary};
use crate::data::sessionconfig::SessionConfig;

fn ui() -> Ui {
    let theme = include_str!("../../../vendor/setup/desktop/share/sky-desktop/theme.json");
    Ui::load(&|key| std::env::var(key).ok(), theme, &SessionConfig::default()).expect("theme and font")
}

fn summary(now: Option<f64>, median: Option<f64>) -> Summary {
    Summary { now: now.map(Num::Float), median: median.map(Num::Float), loss: 0, lost: 0, fresh: true, window: 10 }
}

fn frame() -> Frame {
    Frame {
        art: Art::Phone, link_tip: String::new(), ping_tone: Tone::Accent, ping: PingView::Off,
        verdict: "Connection is fine".into(), tooltip: String::new(), wifi_tooltip: String::new(), json: String::new(),
        iface: None, gateway: Some("192.168.1.254".into()), internet: Some(summary(Some(5.45), Some(5.49))),
        router: Some(summary(Some(0.664), Some(0.5565))), speed: None,
    }
}

fn menu() -> (PingMenu, Rc<RefCell<usize>>) {
    let sent = Rc::new(RefCell::new(0));
    let recorder = Rc::clone(&sent);
    let menu = PingMenu { strings: Strings::english(), runner: Box::new(move || *recorder.borrow_mut() += 1), ..PingMenu::default() };
    (menu, sent)
}

#[test]
fn lines_follow_the_frame() {
    let strings = Strings::english();
    assert_eq!(scene::lines(&strings, None), ["No data yet", "Internet: no data", "Router: no data", ""].map(str::to_string));
    let mut sample = frame();
    assert_eq!(scene::lines(&strings, Some(&sample))[..3], [
        "Connection is fine", "Internet: 5 ms now · 5 ms median · 0% loss",
        "Router 192.168.1.254: 1 ms now · 1 ms median · 0% loss",
    ]);
    sample.internet = Some(summary(None, Some(5.49)));
    assert!(scene::lines(&strings, Some(&sample))[1].contains("— ms now"));
    sample.verdict = "Slow: Home / router".into();
    assert_eq!(scene::lines(&strings, Some(&sample))[0], strings.t1("net.verdict.router", "Home"));
    sample.verdict = "A new verdict".into();
    assert_eq!(scene::lines(&strings, Some(&sample))[0], "A new verdict");
    sample.speed = Some(r#"{"down": 93.44, "up": 41.0, "when": "21:40"}"#.into());
    assert_eq!(scene::lines(&strings, Some(&sample))[3], "Last speed test 21:40: ↓ 93.4  ↑ 41.0 Mbit/s");
    sample.speed = Some("broken JSON".into());
    assert_eq!(scene::lines(&strings, Some(&sample))[3], "");
}

#[test]
fn layout_and_fixed_width() {
    let (mut menu, _) = menu();
    let mut sample = frame();
    assert!(menu.set_state(Some(&sample)));
    let mut ui = ui();
    let size = menu.size(&mut ui);
    let scene = menu.scene.as_ref().expect("measured scene");
    assert_eq!(size.1, 138, "no speed test yet: no line for it");
    assert_eq!(size.0, scene.rows[1].2.ceil() as i32 + 32);
    assert_eq!(scene.rows[0], (32.0, 16.0, scene.rows[1].2 - 16.0, 20.0), "the verdict stands after its dot");
    for (i, row) in scene.rows.iter().enumerate().skip(1) { assert_eq!((row.0, row.1), (16.0, [0.0, 40.0, 58.0, 80.0][i])); }
    assert_eq!(scene.button.1, 90.0);
    assert_eq!((scene.button.0, scene.button.3), (16.0, 32.0));
    assert!(scene.button.2 < scene.rows[1].2, "a compact button, not the width of the menu");
    assert_eq!(scene.tone, Tone::Accent);
    assert!(!menu.set_state(Some(&sample)));
    assert_eq!(scene::tone(None), Tone::Dim);
    sample.verdict = "Slow: Home / router".into();
    assert_eq!(scene::tone(Some(&sample)), Tone::Warn);
    sample.verdict = "No network connection".into();
    assert_eq!(scene::tone(Some(&sample)), Tone::Crit);
    sample.verdict = "Connection is fine".into();
    sample.speed = Some(r#"{"down": 93.44, "up": 41.0, "when": "21:40"}"#.into());
    assert!(menu.set_state(Some(&sample)));
    assert_eq!(menu.size(&mut ui).1, 156, "the last speed test makes room for its line");
    sample.speed = None;
    assert!(menu.set_state(Some(&sample)));
    assert_eq!(menu.size(&mut ui).1, 138);
    sample.internet = Some(summary(Some(888.0), Some(888.0)));
    sample.router = Some(summary(Some(888.0), Some(888.0)));
    assert!(menu.set_state(Some(&sample)));
    assert_eq!(menu.scene.as_ref().expect("scene").width, size.0);
}

#[test]
fn pointer_and_keyboard_activation() {
    let (mut menu, sent) = menu();
    menu.size(&mut ui());
    menu.opened();
    let pos = (30.0, 106.0);
    menu.input(Ev::Motion(pos));
    assert!(menu.hover);
    menu.input(Ev::Button { button: Button::Left, down: true, pos });
    assert!(matches!(menu.input(Ev::Button { button: Button::Left, down: false, pos }).1, After::Close));
    assert_eq!(*sent.borrow(), 1);
    menu.input(Ev::Button { button: Button::Left, down: true, pos });
    assert!(matches!(menu.input(Ev::Button { button: Button::Left, down: false, pos: (30.0, 60.0) }).1, After::Nothing));
    assert_eq!(*sent.borrow(), 1);
    menu.closed();
    assert!(matches!(menu.key(MenuKey::Enter).1, After::Nothing));
    assert_eq!(*sent.borrow(), 1);
    menu.key(MenuKey::Down);
    assert!(matches!(menu.key(MenuKey::Enter).1, After::Close));
    assert_eq!(*sent.borrow(), 2);
    menu.closed();
    assert!(matches!(menu.key(MenuKey::Escape).1, After::Close));
    assert_eq!(*sent.borrow(), 2);
}

#[test]
#[ignore = "writes a picture for review"]
fn picture() {
    let (mut menu, _) = menu();
    menu.set_state(Some(&frame()));
    let mut ui = ui();
    menu.size(&mut ui);
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/own-menu-pictures/ping@1.4.png");
    std::fs::create_dir_all(path.parent().expect("picture directory")).expect("create picture directory");
    menu.render(&mut ui, 1.4).expect("picture").save_png(&path).expect("save png");
}

#[test]
#[ignore = "gallery"]
fn gallery() {
    use crate::wayland::gallery;
    let (mut menu, _) = menu();
    menu.strings = gallery::strings();
    menu.set_state(Some(&frame()));
    let mut ui = gallery::ui();
    menu.size(&mut ui);
    gallery::save(menu.render(&mut ui, gallery::DPR), "ping", "normal");
    let mut slow = frame();
    slow.verdict = "Slow: provider / internet".into();
    slow.speed = Some(r#"{"down": 93.44, "up": 41.0, "when": "21:40"}"#.into());
    menu.set_state(Some(&slow));
    menu.hover = true;
    menu.size(&mut ui);
    gallery::save(menu.render(&mut ui, gallery::DPR), "ping", "slow-speed-hover");
}
