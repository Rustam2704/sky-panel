//! The numbers of `panel-calendar` measured off-screen at 96 dpi ("00" in Consolas 16.5 pt = 24 x 23 px) and its rules. Each
//! test names the lines of `desktop/bin/panel-calendar` (or `sky_calendar_menu.py`) it holds.

use super::*;
use crate::data::strings::Strings;

fn close(a: R, b: R) -> bool {
    (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3 && (a.2 - b.2).abs() < 1e-3 && (a.3 - b.3).abs() < 1e-3
}

fn grid() -> Grid {
    Grid::from_text_size(24, 23)
}

/// The measured title widths: November 96, a 4-digit year 48 (12 px a character), the bold space 12.
fn fake(strings: &Strings) -> impl Fn(&str, bool) -> f64 + '_ {
    move |s, _bold| if s == strings.t("date.month_nom.11") { 96.0 } else { 12.0 * s.chars().count() as f64 }
}

fn november() -> View {
    View::new(Day::of(2026, 11, 18))
}

#[test]
fn grid_from_the_measured_text() {
    // 161-164, 265: Grid(round(w * 1.7), round(h * 1.5)); 34.5 rounds half to even
    let g = grid();
    assert_eq!((g.cw, g.ch, g.pad, g.width, g.height), (41, 34, 16, 351, 304));
    assert_eq!(Grid::from_text_size(24, 25).ch, 38); // 37.5 -> 38 (even)
}

#[test]
fn cells_hit_and_highlight() {
    let g = grid();
    // 166-168
    assert_eq!(g.cell_rect(0, 0), (48.0, 84.0, 41.0, 34.0));
    assert_eq!(g.cell_rect(5, 6), (294.0, 254.0, 41.0, 34.0));
    // 170-176
    assert_eq!(g.hit(48.0, 84.0), Some((0, 0)));
    assert_eq!(g.hit(334.9, 287.9), Some((5, 6)));
    assert_eq!(g.hit(47.9, 84.0), None); // the week number column
    assert_eq!(g.hit(60.0, 83.9), None); // the weekday names row
    assert_eq!(g.hit(335.0, 100.0), None);
    assert_eq!(g.hit(60.0, 288.0), None);
    assert_eq!(g.hit(15.0, 100.0), None);
    // 178-188
    assert!(g.highlight(None).is_empty());
    let cross = g.highlight(Some((2, 3)));
    assert_eq!(cross, vec![
        ((171.0, 50.0, 41.0, 238.0), BAND_ALPHA),
        ((16.0, 152.0, 319.0, 34.0), BAND_ALPHA),
        ((171.0, 152.0, 41.0, 34.0), CELL_ALPHA),
    ]);
}

#[test]
fn heading_pickers_and_list() {
    let g = grid();
    // 191-193
    assert_eq!(g.arrow_rect(-1), (39.0, 17.0, 32.0, 32.0));
    assert_eq!(g.arrow_rect(1), (279.0, 17.0, 32.0, 32.0));
    // 196-207
    assert!(close(g.month_rect(0), (16.0, 50.0, 106.333, 59.5)));
    assert!(close(g.month_rect(11), (228.667, 228.5, 106.333, 59.5)));
    assert_eq!(g.month_hit(16.0, 50.0), Some(0));
    assert_eq!(g.month_hit(334.0, 287.0), Some(11));
    assert_eq!(g.month_hit(16.0, 49.9), None);
    // 210-223
    assert_eq!(g.entry_rect(), (16.0, 16.0, 193.0, 34.0));
    assert_eq!(g.era_rect(Era::Ad), (217.0, 16.0, 57.0, 34.0));
    assert_eq!(g.era_rect(Era::Bc), (278.0, 16.0, 57.0, 34.0));
    assert_eq!(g.list_rect(0), (16.0, 50.0, 319.0, 34.0));
    assert_eq!(g.list_rect(6), (16.0, 254.0, 319.0, 34.0));
    assert_eq!(g.list_hit(16.0, 50.0), Some(0));
    assert_eq!(g.list_hit(334.0, 287.0), Some(6));
    assert_eq!(g.list_hit(100.0, 30.0), None); // the heading
    assert_eq!(g.list_hit(100.0, 288.0), None);
    assert_eq!(g.list_hit(335.0, 100.0), None);
}

#[test]
fn title_rects_by_mode() {
    // 396-408
    let g = grid();
    let w = TitleWidths { month: 96.0, year: 48.0, gap: 12.0 };
    let (month, year) = title_rects(&g, Mode::Days, w);
    assert!(close(month.unwrap_or_default(), (93.5, 19.4, 104.0, 27.2)));
    assert!(close(year, (201.5, 19.4, 56.0, 27.2)));
    let (month, year) = title_rects(&g, Mode::Months, w);
    assert_eq!(month, None);
    assert!(close(year, (147.5, 19.4, 56.0, 27.2)));
}

#[test]
fn november_2026() {
    // 231-235, 113-116
    let weeks = month_weeks(2026, 11);
    assert_eq!(weeks[0][0], Day::of(2026, 10, 26));
    assert_eq!(weeks[0][0].weekday(), 0);
    assert_eq!(weeks.iter().map(|w| w[0].iso_week()).collect::<Vec<_>>(), [44, 45, 46, 47, 48, 49]);
    assert_eq!(weeks[3][2], Day::of(2026, 11, 18));
    assert_eq!(weeks[5][6], Day::of(2026, 12, 6));
    let others: Vec<Day> = weeks.iter().flatten().filter(|d| d.month != 11).copied().collect();
    assert_eq!(others.len(), 42 - 30);
    // 90-92: Monday = 0
    assert_eq!(weekday_of(days_from_civil(2026, 11, 18)), 2);
    assert_eq!(weekday_of(0), 3); // 1970-01-01 was a Thursday
}

#[test]
fn iso_weeks() {
    // 113-116
    assert_eq!(Day::of(2026, 1, 1).iso_week(), 1);
    assert_eq!(Day::of(2027, 1, 1).iso_week(), 53);
    assert_eq!(Day::of(2024, 12, 30).iso_week(), 1);
    assert_eq!(Day::of(2021, 1, 3).iso_week(), 53);
}

#[test]
fn days_round_trip_over_the_range() {
    // 69-87
    assert_eq!(days_from_civil(1970, 1, 1), 0);
    for y in MIN_YEAR..=MAX_YEAR {
        for (m, d) in [(1, 1), (12, 31)] {
            assert_eq!(civil_from_days(days_from_civil(y, m, d)), (y, m, d), "{y}-{m}-{d}");
        }
        if y < MAX_YEAR { assert_eq!(days_from_civil(y, 12, 31) + 1, days_from_civil(y + 1, 1, 1)); }
    }
    assert_eq!(Day::of(0, 2, 28).plus(1), Day::of(0, 2, 29)); // 1 BC is a leap year
    assert_eq!(Day::of(2026, 12, 31).plus(1), Day::of(2027, 1, 1));
}

#[test]
fn labels_eras_and_lists() {
    // 119-133, 150-152, 238-240
    assert_eq!(year_label(2026, true), "2026 AD");
    assert_eq!(year_label(2026, false), "2026");
    assert_eq!(year_label(-43, true), "44 BC");
    assert_eq!(year_label(0, false), "1 BC");
    assert_eq!(year_label(MAX_YEAR, true), "6767 AD");
    assert_eq!(year_label(MIN_YEAR, true), "6666 BC");
    assert_eq!((era_of(1), era_of(0)), (Era::Ad, Era::Bc));
    assert_eq!(to_astronomical(44, Era::Bc), -43);
    assert_eq!(to_astronomical(9999, Era::Ad), MAX_YEAR);
    assert_eq!(to_astronomical(9999, Era::Bc), MIN_YEAR);
    assert_eq!(year_items(2026).len(), 61);
    assert_eq!(year_items(MAX_YEAR), (6737..=6767).collect::<Vec<_>>());
    assert_eq!(year_items(MIN_YEAR).first(), Some(&MIN_YEAR));
    assert_eq!(shift_month(2026, 12, 1), (2027, 1));
    assert_eq!(shift_month(0, 1, -1), (-1, 12));
}

#[test]
fn constants() {
    // 52-64, 161
    assert_eq!((FONT_PT, RADIUS, ROWS, COLS, LIST_ROWS, LIST_AROUND), (16.5, 9.0, 6, 7, 7, 30));
    assert_eq!(PAD, 16); // the menus' PAD; the original's round(8 * SCALE) was 12
    assert_eq!((MIN_YEAR, MAX_YEAR, PROLEPTIC_BEFORE), (-6665, 6767, 1583));
}

#[test]
fn step_refuses_at_the_ends() {
    // 304-316
    let mut v = november();
    v.go(MAX_YEAR, Some(12));
    v.pointer = Some(Target::Cell(1, 1));
    assert!(v.step(1)); // only the hover is cleared
    assert_eq!((v.year, v.month, v.pointer), (MAX_YEAR, 12, None));
    assert!(!v.step(1));
    v.go(MIN_YEAR, Some(1));
    assert!(!v.step(-1));
    assert_eq!((v.year, v.month), (MIN_YEAR, 1));
    assert!(v.step(1));
    assert_eq!((v.year, v.month), (MIN_YEAR, 2));
    v.step_year(-5);
    assert_eq!(v.year, MIN_YEAR);
}

#[test]
fn year_entry_typing_and_eras() {
    // 286-292, 329-348
    let mut v = november();
    assert!(v.set_mode(Mode::Year));
    assert_eq!((v.edit_text.as_str(), v.edit_era, v.fresh, v.list_top), ("2026", Era::Ad, true, 27));
    for (digit, after) in [('7', "7"), ('7', "77"), ('7', "777"), ('7', "6767"), ('5', "5")] {
        assert!(v.type_digit(digit));
        assert_eq!(v.edit_text, after);
    }
    assert!(!v.fresh);
    v.edit_text = "6767".into();
    v.set_era(Era::Bc);
    assert_eq!((v.edit_text.as_str(), v.edit_year()), ("6666", MIN_YEAR));
    v.set_era(Era::Ad);
    assert_eq!(v.edit_text, "6666");
    // BC clamps typing at 6666
    let mut v = november();
    v.set_mode(Mode::Year);
    v.set_era(Era::Bc);
    for digit in ['9', '9', '9', '9'] { v.type_digit(digit); }
    assert_eq!(v.edit_text, "6666");
    assert_eq!(v.list_top, 0);
    // a lone 0 reads as year 1
    v.edit_text = "0".into();
    v.edit_era = Era::Ad;
    assert_eq!(v.edit_year(), 1);
}

#[test]
fn list_is_centred_and_kept_inside() {
    // 329-332
    let mut v = november();
    v.go(MAX_YEAR, None);
    v.set_mode(Mode::Year);
    assert_eq!(v.list_top, 24); // 31 items, at 30
    v.go(MIN_YEAR, None);
    v.set_mode(Mode::Year);
    assert_eq!(v.list_top, 0);
    v.go(-43, None);
    v.set_mode(Mode::Year);
    assert_eq!((v.edit_text.as_str(), v.edit_era, v.list_top), ("44", Era::Bc, 27));
}

#[test]
fn keys() {
    // 354-392
    let mut v = november();
    assert_eq!(v.key(Key::Escape), KeyOutcome { handled: false, changed: false });
    assert_eq!(v.key(Key::Up), KeyOutcome { handled: false, changed: false });
    assert_eq!(v.key(Key::Left), KeyOutcome { handled: true, changed: true });
    assert_eq!(v.month, 10);
    v.set_mode(Mode::Months);
    assert!(v.key(Key::Right).handled);
    assert_eq!(v.year, 2027);
    assert_eq!(v.key(Key::Up), KeyOutcome { handled: true, changed: false });
    assert_eq!(v.key(Key::Escape), KeyOutcome { handled: true, changed: true });
    assert_eq!(v.mode, Mode::Days);
    // year face: Up/Down cross the era boundary
    v.go(1, None);
    v.set_mode(Mode::Year);
    assert!(v.key(Key::Up).changed);
    assert_eq!((v.edit_text.as_str(), v.edit_era, v.edit_year(), v.fresh), ("1", Era::Bc, 0, false));
    v.key(Key::Down);
    assert_eq!((v.edit_text.as_str(), v.edit_era), ("1", Era::Ad));
    v.key(Key::Char('b'));
    assert_eq!(v.edit_era, Era::Bc);
    v.key(Key::Char('A'));
    assert_eq!(v.edit_era, Era::Ad);
    assert_eq!(v.key(Key::Left), KeyOutcome { handled: true, changed: false });
    assert_eq!(v.key(Key::Char('x')), KeyOutcome { handled: true, changed: false });
    v.key(Key::Char('1'));
    v.key(Key::Char('5'));
    v.key(Key::BackSpace);
    assert_eq!(v.edit_text, "11");
    // Enter commits and goes back to the days
    v.key(Key::Enter);
    assert_eq!((v.mode, v.year), (Mode::Days, 11));
    // Escape in the year face goes back without committing
    v.set_mode(Mode::Year);
    v.key(Key::Char('9'));
    assert!(v.key(Key::Escape).handled);
    assert_eq!((v.mode, v.year), (Mode::Days, 11));
    // Up at the lower end stays
    v.go(MIN_YEAR, None);
    v.set_mode(Mode::Year);
    v.key(Key::Up);
    assert_eq!(v.edit_year(), MIN_YEAR);
}

#[test]
fn wheel() {
    // 469-480
    let mut v = november();
    assert!(v.scroll(Scroll::Down));
    assert_eq!(v.month, 12);
    v.scroll(Scroll::Left);
    assert_eq!(v.month, 11);
    v.set_mode(Mode::Months);
    v.scroll(Scroll::Up);
    assert_eq!((v.year, v.month), (2025, 11));
    v.set_mode(Mode::Year);
    let top = v.list_top;
    v.scroll(Scroll::Right);
    assert_eq!(v.list_top, top + 1);
    for _ in 0..100 { v.scroll(Scroll::Down); }
    assert_eq!(v.list_top, v.items().len() - LIST_ROWS);
    for _ in 0..100 { v.scroll(Scroll::Up); }
    assert_eq!(v.list_top, 0);
    assert!(!v.scroll(Scroll::Smooth));
}

#[test]
fn pointer_targets_and_presses() {
    // 417-467
    let (g, s) = (grid(), Strings::english());
    let m = fake(&s);
    let mut v = november();
    assert_eq!(v.target_at(&g, &s, &m, 55.0, 33.0), Some(Target::Arrow(-1)));
    assert_eq!(v.target_at(&g, &s, &m, 150.0, 30.0), Some(Target::MonthName));
    assert_eq!(v.target_at(&g, &s, &m, 230.0, 30.0), Some(Target::Year));
    assert_eq!(v.target_at(&g, &s, &m, 190.0, 170.0), Some(Target::Cell(2, 3)));
    assert_eq!(v.target_at(&g, &s, &m, 20.0, 100.0), None);
    // 276-280: redraw only when the target changes
    assert!(v.motion(&g, &s, &m, 190.0, 170.0));
    assert!(!v.motion(&g, &s, &m, 200.0, 175.0));
    assert!(v.set_hover(None));
    // a press on a day cell changes nothing
    assert!(!v.press(&g, &s, &m, 60.0, 100.0));
    assert!(v.press(&g, &s, &m, 295.0, 33.0));
    assert_eq!(v.month, 12);
    v.press(&g, &s, &m, 55.0, 33.0);
    v.press(&g, &s, &m, 150.0, 30.0);
    assert_eq!(v.mode, Mode::Months);
    // months face: the year alone in the heading, the arrows step years, a month goes back to the days
    assert_eq!(v.target_at(&g, &s, &m, 100.0, 30.0), None);
    assert_eq!(v.target_at(&g, &s, &m, 160.0, 30.0), Some(Target::Year));
    v.press(&g, &s, &m, 295.0, 33.0);
    assert_eq!((v.year, v.month), (2027, 11));
    v.press(&g, &s, &m, 30.0, 70.0);
    assert_eq!((v.mode, v.year, v.month), (Mode::Days, 2027, 1));
    v.press(&g, &s, &m, 230.0, 30.0);
    assert_eq!(v.mode, Mode::Year);
    // year face: no arrows; the era buttons; a row goes to that year, the month kept
    assert_eq!(v.target_at(&g, &s, &m, 55.0, 33.0), None);
    assert_eq!(v.target_at(&g, &s, &m, 300.0, 33.0), Some(Target::Era(Era::Bc)));
    v.press(&g, &s, &m, 300.0, 33.0);
    assert_eq!(v.edit_era, Era::Bc);
    v.press(&g, &s, &m, 230.0, 20.0);
    assert_eq!(v.edit_era, Era::Ad);
    assert_eq!(v.list_top, 27);
    assert!(v.press(&g, &s, &m, 100.0, 50.0));
    assert_eq!((v.mode, v.year, v.month), (Mode::Days, 2024, 1));
    // the months face from the days face, then the year entry from the month picker's heading
    v.press(&g, &s, &m, 100.0, 20.0);
    v.press(&g, &s, &m, 160.0, 20.0);
    assert_eq!(v.mode, Mode::Year);
    // a short list near the end has no rows past it
    v.go(MAX_YEAR, None);
    v.set_mode(Mode::Year);
    assert_eq!(v.target_at(&g, &s, &m, 100.0, 280.0), Some(Target::Row(6)));
    v.list_top = 25;
    assert_eq!(v.target_at(&g, &s, &m, 100.0, 275.0), None);
}

#[test]
fn reopen_is_the_hosts_refresh() {
    // sky_calendar_menu.py 44-54
    let mut v = november();
    v.set_mode(Mode::Year);
    v.type_digit('1');
    v.type_digit('2');
    v.set_era(Era::Bc);
    v.scroll(Scroll::Down);
    let (text, era, top, fresh) = (v.edit_text.clone(), v.edit_era, v.list_top, v.fresh);
    v.pointer = Some(Target::Row(1));
    assert!(v.reopen(Day::of(2026, 11, 19)));
    assert_eq!((v.today, v.year, v.month, v.mode, v.pointer), (Day::of(2026, 11, 19), 2026, 11, Mode::Days, None));
    assert_eq!((v.edit_text, v.edit_era, v.list_top, v.fresh), (text, era, top, fresh));
}

#[test]
fn tooltip_before_1583() {
    // 282-284
    let mut v = november();
    assert_eq!(v.tooltip(), None);
    v.go(1583, None);
    assert_eq!(v.tooltip(), None);
    v.go(1582, None);
    assert_eq!(v.tooltip(), Some(PROLEPTIC_NOTE));
    v.go(-100, None);
    assert_eq!(v.tooltip(), Some(PROLEPTIC_NOTE));
}

#[test]
fn scene_days_face() {
    // 503-547
    let (g, s) = (grid(), Strings::english());
    let m = fake(&s);
    let mut v = november();
    v.pointer = Some(Target::Cell(2, 3));
    let paints = v.scene(&g, &s, &m);
    let first: Vec<R> = paints.iter().take(3).filter_map(|p| match p { Paint::Plate { rect, .. } => Some(*rect), _ => None }).collect();
    assert_eq!(first, [(171.0, 50.0, 41.0, 238.0), (16.0, 152.0, 319.0, 34.0), (171.0, 152.0, 41.0, 34.0)]);
    let today = g.cell_rect(3, 2);
    let at = paints.iter().position(|p| *p == Paint::Plate { rect: today, colour: Colour::Light, alpha: 1.0 });
    let next = at.and_then(|i| paints.get(i + 1));
    assert_eq!(next, Some(&Paint::Text { rect: today, text: "18".into(), colour: Colour::Background, bold: true, align: Align::Center }));
    let monday: String = s.t("date.week_abbr.1").chars().take(2).collect();
    assert!(paints.contains(&Paint::Text { rect: (48.0, 50.0, 41.0, 34.0), text: monday, colour: Colour::Muted, bold: false, align: Align::Center }));
    assert!(paints.contains(&Paint::Text { rect: (16.0, 84.0, 32.0, 34.0), text: "44".into(), colour: Colour::Dim, bold: false, align: Align::Left }));
    assert!(paints.contains(&Paint::Text { rect: g.cell_rect(0, 0), text: "26".into(), colour: Colour::Dim, bold: false, align: Align::Center }));
    assert!(paints.contains(&Paint::Text { rect: g.cell_rect(0, 6), text: "1".into(), colour: Colour::Foreground, bold: false, align: Align::Center }));
    // 3 plates + 2 arrow buttons + month and year + 7 names + 6 x (week number + 7 days) + today's plate
    assert_eq!(paints.len(), 3 + 2 + 2 + 7 + 6 * 8 + 1);
}

#[test]
fn scene_months_and_year_faces() {
    // 525-536, 549-578
    let (g, s) = (grid(), Strings::english());
    let m = fake(&s);
    let mut v = november();
    v.set_mode(Mode::Months);
    v.pointer = Some(Target::Month(0));
    let paints = v.scene(&g, &s, &m);
    assert!(paints.contains(&Paint::Text { rect: (16.0, 16.0, 319.0, 34.0), text: "2026".into(), colour: Colour::Foreground, bold: true, align: Align::Center }));
    assert!(paints.iter().any(|p| matches!(p, Paint::Plate { rect, alpha, .. } if close(*rect, (19.0, 53.0, 100.333, 53.5)) && *alpha == CELL_ALPHA)));
    let november_name = s.t("date.month_abbr.11").to_string();
    assert!(paints.iter().any(|p| matches!(p, Paint::Text { text, colour: Colour::Light, bold: true, .. } if *text == november_name)));
    v.set_mode(Mode::Year);
    let paints = v.scene(&g, &s, &m);
    assert_eq!(paints.first(), Some(&Paint::Plate { rect: (16.0, 16.0, 193.0, 34.0), colour: Colour::Light, alpha: BAND_ALPHA }));
    assert!(matches!(paints.get(2), Some(Paint::Caret { rect }) if close(*rect, (73.0, 22.8, 2.0, 20.4))));
    assert_eq!(paints.get(3), Some(&Paint::Plate { rect: (217.0, 16.0, 57.0, 34.0), colour: Colour::Light, alpha: 1.0 }));
    assert!(paints.contains(&Paint::Text { rect: g.list_rect(3), text: "2026 AD".into(), colour: Colour::Light, bold: true, align: Align::Center }));
    assert_eq!(paints.len(), 3 + 2 + 1 + LIST_ROWS);
}

#[test]
fn grid_without_week_numbers() {
    let g = grid().without_weeks();
    // the days start at the pad, the window is narrower by the column, the heights stay
    assert_eq!((g.wcol, g.width, g.height), (0, 319, 304));
    assert_eq!(g.cell_rect(0, 0), (16.0, 84.0, 41.0, 34.0));
    assert_eq!(g.cell_rect(5, 6).0 + g.cw as f64, (g.width - g.pad) as f64, "the last column ends a pad before the right edge");
    assert_eq!(g.hit(16.0, 84.0), Some((0, 0)));
    assert_eq!(g.hit(15.9, 84.0), None);
    assert_eq!(g.hit(302.9, 287.9), Some((5, 6)));
    assert_eq!(g.hit(303.0, 100.0), None);
    assert_eq!(g.highlight(Some((0, 0)))[1].0, (16.0, 84.0, 287.0, 34.0), "the week band starts at the first day");
    // the era buttons and the entry keep to the right edge and the pad
    assert_eq!(g.era_rect(Era::Bc), (246.0, 16.0, 57.0, 34.0));
    assert!(g.entry_rect().0 + g.entry_rect().2 <= g.era_rect(Era::Ad).0);
}

#[test]
fn week_numbers_are_in_the_scene_only_with_the_column() {
    let strings = Strings::english();
    let measure = |text: &str, _bold: bool| text.chars().count() as f64 * 12.0;
    let numbers = |g: &Grid| {
        november().scene(g, &strings, &measure).into_iter()
            .filter(|p| matches!(p, Paint::Text { colour: Colour::Dim, align: Align::Left, .. })).count()
    };
    assert_eq!(numbers(&grid()), 6);
    assert_eq!(numbers(&grid().without_weeks()), 0);
}
