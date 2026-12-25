use super::*;
use crate::data::calendar::{Era, Mode, title_rects};
use crate::data::sessionconfig::SessionConfig;

fn ui() -> Ui {
    let theme = include_str!("../../../vendor/setup/desktop/share/sky-desktop/theme.json");
    Ui::load(&|key| std::env::var(key).ok(), theme, &SessionConfig::default()).expect("theme and font")
}

fn today() -> Option<Day> { Some(Day::of(2026, 11, 18)) }

/// Sized with the menus' `Ui` and opened on 2026-11-18, the way the shell opens it.
fn menu(ui: &mut Ui) -> CalendarMenu {
    let mut menu = CalendarMenu { strings: Strings::english(), clock: today, ..CalendarMenu::default() };
    let _ = menu.refresh();
    menu.opened();
    menu.size(ui);
    menu
}

fn grid(menu: &CalendarMenu) -> Grid { menu.metrics.as_ref().expect("measured").grid }

/// The centre of a calendar rect, in window coordinates.
fn at(r: calendar::R) -> (f64, f64) { (r.0 + r.2 / 2.0, r.1 + r.3 / 2.0) }

fn press(menu: &mut CalendarMenu, pos: (f64, f64)) -> (bool, After) {
    menu.input(Ev::Button { button: Button::Left, down: true, pos })
}

fn title(menu: &CalendarMenu) -> (Option<calendar::R>, calendar::R) {
    let m = menu.metrics.as_ref().expect("measured");
    title_rects(&m.grid, menu.view.mode, menu.view.title_widths(&menu.strings, &|text: &str, bold: bool| m.measure(text, bold)))
}

#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
fn measured_cell_and_window() {
    let mut ui = ui();
    let mut menu = menu(&mut ui);
    let regular = super::super::kit::style(&ui, calendar::FONT_PT, ui.sky.foreground, 1.0);
    let zeros = ui.shape("00", &regular);
    eprintln!("engine \"00\": {} x {}", zeros.width, zeros.height);
    assert_eq!(zeros.width.round(), f64::from(GTK_ZEROS.0 as i32), "the width agrees with GTK; the height (26 here, 23 in Pango) does not");
    assert_eq!(menu.size(&mut ui), (351, 304), "16 px pad, the week column 32, seven days 41, no strip under the last week");
    let grid = grid(&menu);
    assert_eq!((grid.cw, grid.ch, grid.width, grid.height), (41, 34, 351, 304));
    let m = menu.metrics.as_ref().expect("measured");
    // GTK at 96 dpi: "November" bold 96, "2026" bold 48, " " bold 12. The engine's bold month name is a pixel wider (12.09 per
    // character over 8 characters, where Pango's advances are whole pixels); recorded as it is, not bent to GTK's.
    assert_eq!([m.measure("November", true), m.measure("2026", true), m.measure(" ", true), m.measure("", true)], [97.0, 48.0, 12.0, 0.0]);
}

#[test]
fn pointer_and_wheel() {
    let mut ui = ui();
    let mut menu = menu(&mut ui);
    let arrow = at(grid(&menu).arrow_rect(1));
    assert!(matches!(press(&mut menu, arrow), (true, After::Nothing)), "the right arrow");
    assert_eq!((menu.view.year, menu.view.month, menu.view.mode), (2026, 12, Mode::Days));
    let (month, _) = title(&menu);
    assert!(press(&mut menu, at(month.expect("the month name"))).0);
    assert_eq!(menu.view.mode, Mode::Months);
    let march = grid(&menu).month_rect(2);
    assert!(menu.input(Ev::Motion(at(march))).0, "the month under the pointer is lit");
    assert!(!menu.input(Ev::Motion(at(march))).0, "motion inside it costs nothing");
    assert!(press(&mut menu, at(march)).0);
    assert_eq!((menu.view.year, menu.view.month, menu.view.mode), (2026, 3, Mode::Days));
    assert!(menu.input(Ev::Wheel { steps: 1.0, pos: (100.0, 100.0) }).0, "away from the user");
    assert_eq!(menu.view.month, 2);
    assert!(menu.input(Ev::Wheel { steps: -2.0, pos: (100.0, 100.0) }).0);
    assert_eq!(menu.view.month, 4);
    for _ in 0..3 { assert!(!menu.input(Ev::Wheel { steps: -0.25, pos: (100.0, 100.0) }).0, "a part of a step"); }
    assert!(menu.input(Ev::Wheel { steps: -0.25, pos: (100.0, 100.0) }).0, "four quarters of a touchpad are a step");
    assert_eq!(menu.view.month, 5);
    assert!(menu.input(Ev::Wheel { steps: 1.0, pos: (100.0, 100.0) }).0);
    assert!(menu.input(Ev::WheelX { steps: 1.0, pos: (100.0, 100.0) }).0);
    assert_eq!(menu.view.month, 3);
    let cell = grid(&menu).cell_rect(2, 3);
    assert!(menu.input(Ev::Enter(at(cell))).0);
    assert_eq!(menu.view.hover(), Some((2, 3)));
    assert!(!press(&mut menu, at(cell)).0, "a day changes nothing");
    assert!(matches!(menu.input(Ev::Button { button: Button::Left, down: false, pos: at(cell) }), (false, After::Nothing)));
    assert!(menu.input(Ev::Leave).0);
    assert_eq!(menu.view.pointer, None);
    menu.input(Ev::Motion(at(cell)));
    menu.closed();
    assert_eq!((menu.view.pointer, menu.view.month), (None, 3), "closing keeps the view");
}

#[test]
fn keys() {
    let mut ui = ui();
    let mut menu = menu(&mut ui);
    assert!(matches!(menu.key(MenuKey::Right), (true, After::Nothing)));
    assert_eq!(menu.view.month, 12);
    menu.key(MenuKey::Left);
    menu.key(MenuKey::Left);
    assert_eq!(menu.view.month, 10);
    assert!(matches!(menu.key(MenuKey::Escape), (false, After::Close)), "Escape in the days face closes");
    assert!(matches!(menu.key(MenuKey::Char('x')), (false, After::Nothing)));
    let (month, _) = title(&menu);
    press(&mut menu, at(month.expect("the month name")));
    assert_eq!(menu.view.mode, Mode::Months);
    assert!(matches!(menu.key(MenuKey::Escape), (true, After::Nothing)), "the month picker goes back to the days");
    assert_eq!(menu.view.mode, Mode::Days);
    let (_, year) = title(&menu);
    press(&mut menu, at(year));
    assert_eq!((menu.view.mode, menu.view.edit_text.as_str()), (Mode::Year, "2026"));
    for c in ['1', '9', '8', '4'] { assert!(menu.key(MenuKey::Char(c)).0); }
    assert_eq!(menu.view.edit_text, "1984");
    assert!(matches!(menu.key(MenuKey::Enter), (true, After::Nothing)));
    assert_eq!((menu.view.year, menu.view.month, menu.view.mode), (1984, 10, Mode::Days));
    let (_, year) = title(&menu);
    press(&mut menu, at(year));
    assert!(menu.key(MenuKey::Char('b')).0);
    assert_eq!(menu.view.edit_era, Era::Bc);
    assert!(menu.key(MenuKey::BackSpace).0);
    assert_eq!(menu.view.edit_text, "198");
    assert!(matches!(menu.key(MenuKey::Space), (false, After::Nothing)));
    menu.opened();
    assert_eq!((menu.view.year, menu.view.month, menu.view.mode, menu.view.pointer), (2026, 11, Mode::Days, None));
}

#[test]
fn week_numbers_setting_sizes_the_window() {
    let mut ui = ui();
    let mut menu = menu(&mut ui);
    let with = menu.size(&mut ui);
    menu.week_numbers = false;
    let without = menu.size(&mut ui);
    assert_eq!((with.0 - without.0, with.1), (calendar::WEEK_COLUMN as i32, without.1), "only the column goes, the height stays");
    let grid = grid(&menu);
    assert_eq!(grid.wcol, 0);
    assert_eq!(grid.cell_rect(0, 0).0, grid.pad as f64, "the days start at the pad");
    assert_eq!(grid.cell_rect(0, 6).0 + grid.cw as f64, f64::from(without.0) - grid.pad as f64, "the last day ends a pad before the right edge");
    // a press on the day cell where the column was changes nothing, and the same cell is hit at its new place
    menu.input(Ev::Motion(at(grid.cell_rect(1, 0))));
    assert_eq!(menu.view.hover(), Some((1, 0)));
    // the menu draws without the column, and with it again after the setting comes back
    assert!(menu.render(&mut ui, 1.0).is_some());
    menu.week_numbers = true;
    assert_eq!(menu.size(&mut ui), with);
}

#[test]
fn arrows_stay_put_while_the_month_changes() {
    let mut ui = ui();
    let mut menu = menu(&mut ui);
    let g = grid(&menu);
    let (left, right) = (g.arrow_rect(-1), g.arrow_rect(1));
    let size = f64::from(menu.size(&mut ui).0);
    assert!(left.0 > g.pad as f64 && right.0 + right.2 < size - g.pad as f64, "the arrows are beside the title, not at the window's edges");
    for _ in 0..12 {
        press(&mut menu, at(g.arrow_rect(1)));
    }
    assert_eq!((menu.view.year, menu.view.month), (2027, 11));
    assert_eq!((grid(&menu).arrow_rect(-1), grid(&menu).arrow_rect(1)), (left, right));
    let (month, year) = title(&menu);
    let month = month.expect("the month name");
    assert!(month.0 > left.0 + left.2 && year.0 + year.2 < right.0, "the title lies between the arrows");
}

fn picture(name: &str, dpr: f64, setup: impl FnOnce(&mut CalendarMenu)) {
    let mut ui = ui();
    let mut menu = menu(&mut ui);
    setup(&mut menu);
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/own-menu-pictures").join(name);
    std::fs::create_dir_all(path.parent().expect("picture directory")).expect("create picture directory");
    menu.render(&mut ui, dpr).expect("picture").save_png(&path).expect("save png");
}

#[test]
#[ignore = "writes a picture for review"]
fn picture_days() { picture("calendar-days@1.png", 1.0, |_| {}); }

#[test]
#[ignore = "writes a picture for review"]
fn picture_days_scaled() { picture("calendar-days@1.4.png", 1.4, |_| {}); }

#[test]
#[ignore = "writes a picture for review"]
fn picture_months() { picture("calendar-months@1.png", 1.0, |menu| { menu.view.set_mode(Mode::Months); }); }

#[test]
#[ignore = "writes a picture for review"]
fn picture_year() { picture("calendar-year@1.png", 1.0, |menu| { menu.view.set_mode(Mode::Year); }); }

#[test]
#[ignore = "writes a picture for review"]
fn picture_days_hover() {
    picture("calendar-days-hover@1.png", 1.0, |menu| {
        let cell = grid(menu).cell_rect(2, 3);
        menu.input(Ev::Motion(at(cell)));
    });
}

/// The gallery of the dropdown menus (`wayland::gallery`): the month of the day the menu is opened on.
#[test]
#[ignore = "gallery"]
fn gallery() {
    use crate::wayland::gallery;
    let mut ui = gallery::ui();
    let mut menu = CalendarMenu { strings: gallery::strings(), clock: || Some(Day::of(2026, 12, 16)), ..CalendarMenu::default() };
    let _ = menu.refresh();
    menu.opened();
    menu.size(&mut ui);
    gallery::save_window(&mut menu, &mut ui, gallery::MAIN, "calendar", "month");
    gallery::save_window(&mut menu, &mut ui, gallery::SCREENPAD, "calendar", "month-screenpad");
    // Saturday of the third week
    let saturday = grid(&menu).cell_rect(2, 5);
    menu.input(Ev::Motion(at(saturday)));
    gallery::save_window(&mut menu, &mut ui, gallery::MAIN, "calendar", "month-hover");
    menu.input(Ev::Leave);
    // the date item's `week_numbers: false`
    menu.week_numbers = false;
    gallery::save_window(&mut menu, &mut ui, gallery::MAIN, "calendar", "month-no-weeks");
    menu.week_numbers = true;
    // a month that starts on a Sunday
    (menu.view.year, menu.view.month) = (2026, 11);
    gallery::save_window(&mut menu, &mut ui, gallery::MAIN, "calendar", "month-from-sunday");
}

/// The plates lie under the weekend, found by the weekday and not by the place of the column.
#[test]
fn the_weekend_columns_are_brighter() {
    let mut ui = ui();
    let mut menu = menu(&mut ui);
    let grid = grid(&menu);
    let pm = menu.render(&mut ui, 1.0).expect("picture");
    // the corner of a day's cell in the last week, clear of the number
    let tone = |day: usize| {
        let r = grid.cell_rect(4, day);
        pm.pixel(r.0 as u32 + 3, r.1 as u32 + 2).expect("inside").green()
    };
    let (plain, zebra, weekend) = (tone(0), tone(1), tone(5));
    assert!(plain < zebra && zebra < weekend, "{plain} {zebra} {weekend}");
    assert_eq!((tone(2), tone(3), tone(4), tone(6)), (plain, zebra, plain, weekend));
}

#[test]
fn a_new_day_reaches_the_open_calendar() {
    let mut menu = CalendarMenu { strings: Strings::english(), clock: today, ..CalendarMenu::default() };
    menu.opened();
    assert!(!menu.tick(), "the same day draws nothing");
    menu.clock = || Some(Day::of(2026, 11, 19));
    assert!(menu.tick());
    assert_eq!((menu.view.today, menu.view.year, menu.view.month), (Day::of(2026, 11, 19), 2026, 11));
    assert!(!menu.tick());
    // over the end of a month and of a year, and back: the month on screen follows
    for day in [Day::of(2026, 12, 1), Day::of(2027, 1, 1), Day::of(2026, 12, 31)] {
        menu.view.follow_today(day);
        assert_eq!((menu.view.year, menu.view.month), (day.year, day.month));
    }
    // a month the user turned to stays
    menu.view.month = 3;
    assert!(menu.view.follow_today(Day::of(2027, 1, 1)));
    assert_eq!((menu.view.today, menu.view.year, menu.view.month), (Day::of(2027, 1, 1), 2026, 3));
}
