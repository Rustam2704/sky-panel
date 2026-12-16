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
    assert_eq!(scene::lines(&strings, None), ["No data yet", ""].map(str::to_string));
    let mut sample = frame();
    assert_eq!(scene::lines(&strings, Some(&sample))[0], "Connection is fine");
    let table = scene::table(&strings, Some(&sample));
    // the words of the columns are what the translated line says around its numbers
    assert_eq!(table.headers, Some(["ms now", "ms median", "% loss"].map(str::to_string)));
    let cells = |i: usize| match &table.rows[i].values { scene::Values::Cells(c) => c.clone(), other => panic!("{other:?}") };
    assert_eq!((table.rows[0].label.as_str(), cells(0)), ("Internet", ["5", "5", "0"].map(str::to_string)));
    assert_eq!((table.rows[1].label.as_str(), cells(1)), ("Router 192.168.1.254", ["1", "1", "0"].map(str::to_string)));
    assert_eq!(scene::table(&strings, None).rows[0].values, scene::Values::Note("no data".into()));
    sample.internet = Some(summary(None, Some(5.49)));
    assert_eq!(scene::table(&strings, Some(&sample)).rows[0].values, scene::Values::Cells(["—", "5", "0"].map(str::to_string)));
    sample.verdict = "Slow: Home / router".into();
    assert_eq!(scene::lines(&strings, Some(&sample))[0], strings.t1("net.verdict.router", "Home"));
    sample.verdict = "A new verdict".into();
    assert_eq!(scene::lines(&strings, Some(&sample))[0], "A new verdict");
    sample.speed = Some(r#"{"down": 93.44, "up": 41.0, "when": "21:40"}"#.into());
    assert_eq!(scene::lines(&strings, Some(&sample))[1], "Last speed test 21:40: ↓ 93.4  ↑ 41.0 Mbit/s");
    sample.speed = Some("broken JSON".into());
    assert_eq!(scene::lines(&strings, Some(&sample))[1], "");
}

// the headers come out of every language's line (the number is the only thing taken away)
#[test]
fn the_column_words_come_from_every_translation() {
    for (lang, text, want) in [
        ("ru", include_str!("../../../vendor/setup/desktop/share/sky-desktop/strings/ru.json"), ["сейчас мс", "медиана мс", "потери %"]),
        ("ua", include_str!("../../../vendor/setup/desktop/share/sky-desktop/strings/ua.json"), ["зараз мс", "медіана мс", "втрати %"]),
    ] {
        let dict: std::collections::HashMap<String, serde_json::Value> = serde_json::from_str(text).expect("strings file");
        let line = dict["net.ping.info"].as_str().expect("line");
        let template = line.replace("{0}", "");
        let parts: Vec<&str> = template.trim_start_matches([':', ' ']).split(" · ").collect();
        assert_eq!(parts.len(), 3, "{lang}");
        let words: Vec<String> = parts.iter().enumerate().map(|(i, p)| p.replace(&format!("{{{}}}", i + 1), " ").split_whitespace().collect::<Vec<_>>().join(" ")).collect();
        assert_eq!(words, want, "{lang}");
    }
}

#[test]
fn layout_and_fixed_width() {
    let (mut menu, _) = menu();
    let mut sample = frame();
    assert!(menu.set_state(Some(&sample)));
    let mut ui = ui();
    let size = menu.size(&mut ui);
    let scene = menu.scene.as_ref().expect("measured scene");
    assert_eq!(scene.verdict_rect.0, 32.0, "the verdict stands after its dot");
    assert_eq!(scene.verdict_rect.3, 24.0);
    assert_eq!(scene.label_rect[0].0, 16.0, "the table starts at the one left edge");
    assert_eq!(scene.label_rect[1].1, scene.label_rect[0].1 + 20.0);
    let last = scene.column(2);
    assert_eq!(last.0, f64::from(size.0) - 16.0, "the last column ends at the one right edge");
    assert!(scene.column(0).0 < scene.column(1).0 && scene.column(1).0 < last.0, "the columns go left to right");
    assert_eq!(scene.button.3, 32.0);
    assert_eq!(scene.button.0, 16.0);
    assert!(scene.button.2 < f64::from(size.0) - 32.0, "a compact button, not the width of the menu");
    assert_eq!(size.1, scene.button.1 as i32 + 32 + 16);
    let no_speed = size.1;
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
    assert_eq!(menu.size(&mut ui).1, no_speed, "the line of the last speed test is reserved: the height does not change with the first result");
    sample.speed = None;
    assert!(menu.set_state(Some(&sample)));
    assert_eq!(menu.size(&mut ui).1, no_speed);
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
    let button = menu.scene.as_ref().expect("scene").button;
    let pos = (button.0 + 10.0, button.1 + 16.0);
    menu.input(Ev::Motion(pos));
    assert!(menu.hover);
    menu.input(Ev::Button { button: Button::Left, down: true, pos });
    assert!(matches!(menu.input(Ev::Button { button: Button::Left, down: false, pos }).1, After::Close));
    assert_eq!(*sent.borrow(), 1);
    menu.input(Ev::Button { button: Button::Left, down: true, pos });
    assert!(matches!(menu.input(Ev::Button { button: Button::Left, down: false, pos: (30.0, 40.0) }).1, After::Nothing));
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
