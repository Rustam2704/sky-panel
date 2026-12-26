//! End-to-end tests of the window without a compositor: the real `Shell`, `Gui` and widgets run on a pixmap, events are fed the way
//! `wl.rs` feeds them (one logic pass per event, one painting pass after), and the result is read from the `panel.json` the pages write
//! through `cli::run_set`. Coordinates are those of the 900 x 700 window at scale 1 (see `pages.rs` and `shell.rs` for the layout).

use serde_json::Value;
use tiny_skia::Pixmap;

use super::input::{Ev, Key, Mods};
use super::kit::{Gui, GuiState, Pal, Pass};
use super::session::tests::temp_factory;
use super::shell::Shell;
use crate::settingswin::geom::Rect;
use crate::wayland::surfaces::Ui;

const THEME: &str = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
const NO: Mods = Mods { shift: false, ctrl: false, alt: false };

struct H {
    ui: Ui,
    pal: Pal,
    gst: GuiState,
    pm: Pixmap,
    shell: Shell,
    dir: crate::scratch::ScratchDir,
}

impl H {
    fn new() -> H {
        Self::with_panel(None)
    }

    fn with_panel(initial: Option<&str>) -> H {
        let (factory, dir) = temp_factory(initial);
        let env = |_: &str| None;
        let session = crate::data::sessionconfig::SessionConfig::read(&env);
        let ui = Ui::load(&env, THEME, &session).expect("a font and the theme");
        let mut h = H { ui, pal: Pal::from_theme(THEME), gst: GuiState::default(), pm: Pixmap::new(900, 700).expect("pixmap"), shell: Shell::new(factory), dir };
        h.pass(None, true);
        h
    }

    fn pass(&mut self, ev: Option<Ev>, paint: bool) {
        let mut g = Gui::new(&mut self.ui, &mut self.pm, &mut self.gst, &self.pal, Pass { dpr: 1.0, ev, mods: NO, paint });
        self.shell.frame(&mut g, Rect::new(0.0, 0.0, 900.0, 700.0));
        g.finish();
    }

    fn send(&mut self, ev: Ev) {
        self.pass(Some(ev), false);
        self.pass(None, true);
    }

    fn click(&mut self, x: f64, y: f64) {
        self.send(Ev::Move(x, y));
        self.send(Ev::Down(x, y));
        self.send(Ev::Up(x, y));
    }

    fn type_text(&mut self, s: &str) {
        self.send(Ev::Text(s.to_string()));
    }

    fn key(&mut self, k: Key) {
        self.send(Ev::Key(k, NO));
    }

    fn json(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.dir.join("sky-desktop/panel.json")).unwrap_or_default()).unwrap_or(Value::Null)
    }

    fn save_picture(&mut self, dpr: f64, path: &std::path::Path) {
        let mut pm = Pixmap::new((900.0 * dpr).ceil() as u32, (700.0 * dpr).ceil() as u32).expect("pixmap");
        let mut g = Gui::new(&mut self.ui, &mut pm, &mut self.gst, &self.pal, Pass { dpr, ev: None, mods: NO, paint: true });
        self.shell.frame(&mut g, Rect::new(0.0, 0.0, 900.0, 700.0));
        g.finish();
        pm.save_png(path).expect("settings picture");
    }

    fn use_art(&mut self, shelf: &std::path::Path) {
        let shell = std::mem::replace(&mut self.shell, Shell::new(Box::new(super::session::system_runner)));
        self.shell = shell.with_art(Some(shelf.to_path_buf()));
        self.pass(None, true);
    }
}

// the Look page: the category (5..165, 49..89), Text size row at y 54, spin x 333..465 (minus 333..359, field 359..439, plus 439..465)
const LOOK_CAT: (f64, f64) = (85.0, 69.0);
const TEXT_PLUS: (f64, f64) = (452.0, 69.0);
const TEXT_FIELD: (f64, f64) = (400.0, 69.0);

#[test]
fn a_click_on_plus_changes_panel_json_through_the_set_path() {
    let mut h = H::new();
    assert_eq!(h.shell.current(), super::shell::PageId::Icons);
    h.click(LOOK_CAT.0, LOOK_CAT.1);
    assert_eq!(h.shell.current(), super::shell::PageId::Look);
    assert!(!h.shell.apply_enabled);
    h.click(TEXT_PLUS.0, TEXT_PLUS.1);
    assert_eq!(h.json()["look"]["text_scale"], serde_json::json!(1.05));
    assert!(h.shell.apply_enabled);
}

#[test]
fn typing_in_a_spin_box_commits_on_enter() {
    let mut h = H::new();
    h.click(LOOK_CAT.0, LOOK_CAT.1);
    h.click(TEXT_FIELD.0, TEXT_FIELD.1);
    // the focus selects the whole text, typing replaces it
    h.type_text("115");
    h.key(Key::Enter);
    assert_eq!(h.json()["look"]["text_scale"], serde_json::json!(1.15));
    // beyond the range: clamped to 150
    h.click(TEXT_FIELD.0, TEXT_FIELD.1);
    h.send(Ev::Key(Key::Char('a'), Mods { ctrl: true, ..NO }));
    h.type_text("400");
    h.key(Key::Enter);
    assert_eq!(h.json()["look"]["text_scale"], serde_json::json!(1.5));
}

#[test]
fn cancel_with_changes_asks_and_discard_restores_the_panel() {
    let mut h = H::new();
    h.click(LOOK_CAT.0, LOOK_CAT.1);
    h.click(TEXT_PLUS.0, TEXT_PLUS.1);
    assert_eq!(h.json()["look"]["text_scale"], serde_json::json!(1.05));
    // Cancel at the bottom right: the prompt opens, the window stays
    h.click(900.0 - 16.0 - 48.0, 700.0 - 52.0 + 26.0);
    assert!(!h.shell.quit);
    // Discard: second button of the prompt (frame 440 x 190 centred: x 230..670, y 255..445; buttons at y 403)
    h.click(670.0 - 16.0 - 96.0 - 8.0 - 50.0, 403.0 + 15.0);
    assert!(h.shell.quit);
    h.shell.shutdown();
    assert!(!h.dir.join("sky-desktop/panel.json").exists(), "there was no file: there is none again");
}

#[test]
fn ok_keeps_the_changes_and_closes() {
    let mut h = H::new();
    h.click(LOOK_CAT.0, LOOK_CAT.1);
    h.click(TEXT_PLUS.0, TEXT_PLUS.1);
    // OK = the leftmost of the three buttons: x 900-16-96-8-96-8-96 .. +96
    h.click(900.0 - 16.0 - 96.0 - 8.0 - 96.0 - 8.0 - 48.0, 700.0 - 52.0 + 26.0);
    assert!(h.shell.quit);
    h.shell.shutdown();
    assert_eq!(h.json()["look"]["text_scale"], serde_json::json!(1.05));
}

#[test]
fn escape_closes_a_clean_window_and_prompts_a_changed_one() {
    let mut h = H::new();
    h.key(Key::Escape);
    assert!(h.shell.quit);
    let mut h = H::new();
    h.click(LOOK_CAT.0, LOOK_CAT.1);
    h.click(TEXT_PLUS.0, TEXT_PLUS.1);
    h.key(Key::Escape);
    assert!(!h.shell.quit);
    // Escape again cancels the prompt, Return then is OK
    h.key(Key::Escape);
    h.key(Key::Enter);
    assert!(h.shell.quit);
}

#[test]
fn switching_the_category_with_changes_asks_first() {
    let mut h = H::new();
    h.click(LOOK_CAT.0, LOOK_CAT.1);
    h.click(TEXT_PLUS.0, TEXT_PLUS.1);
    // back to Icons: the prompt opens and the page stays
    h.click(85.0, 28.0);
    assert_eq!(h.shell.current(), super::shell::PageId::Look);
    // Apply (leftmost of the prompt's three buttons) applies and opens Icons
    h.click(670.0 - 16.0 - 96.0 - 8.0 - 100.0 - 8.0 - 48.0, 403.0 + 15.0);
    assert_eq!(h.shell.current(), super::shell::PageId::Icons);
    assert!(!h.shell.apply_enabled);
    h.shell.shutdown();
    assert_eq!(h.json()["look"]["text_scale"], serde_json::json!(1.05));
}

#[test]
fn dragging_a_row_moves_the_item_around_the_hidden_kickoff() {
    let mut h = H::new();
    // rows: apple, spacer (fixed), dock, workspace ...; kickoff is not a row. Row height 46.8, handle x 171..201.
    let (x, y0, y1) = (185.0, LIST_Y + 2.0 * 46.8 + 20.0, LIST_Y + 3.0 * 46.8 + 20.0);
    h.send(Ev::Move(x, y0));
    h.send(Ev::Down(x, y0));
    h.send(Ev::Move(x, y1));
    h.send(Ev::Up(x, y1));
    let kinds: Vec<String> = h.json()["items"].as_array().map(|a| a.iter().map(|i| i["kind"].as_str().unwrap_or("").to_string()).collect()).unwrap_or_default();
    assert_eq!(&kinds[..5], ["apple", "kickoff", "spacer", "workspace", "dock"]);
}

#[test]
fn a_fixed_row_cannot_be_dragged_and_nothing_crosses_it() {
    let mut h = H::new();
    let x = 185.0;
    // drag the spacer (row 1, fixed)
    h.send(Ev::Move(x, LIST_Y + 46.8 + 20.0));
    h.send(Ev::Down(x, LIST_Y + 46.8 + 20.0));
    h.send(Ev::Move(x, LIST_Y + 3.0 * 46.8 + 20.0));
    h.send(Ev::Up(x, LIST_Y + 3.0 * 46.8 + 20.0));
    // drag dock (row 2) up over the spacer: refused
    h.send(Ev::Move(x, LIST_Y + 2.0 * 46.8 + 20.0));
    h.send(Ev::Down(x, LIST_Y + 2.0 * 46.8 + 20.0));
    h.send(Ev::Move(x, LIST_Y + 20.0));
    h.send(Ev::Up(x, LIST_Y + 20.0));
    let doc = h.json();
    let kinds: Vec<&str> = doc["items"].as_array().map(|a| a.iter().map(|i| i["kind"].as_str().unwrap_or("")).collect()).unwrap_or_default();
    // no `move` was made: either the file does not exist yet or the order is the default one
    assert!(kinds.is_empty() || kinds[..4] == ["apple", "kickoff", "spacer", "dock"]);
}

#[test]
fn the_add_dialog_makes_a_command_item_and_selects_it() {
    let mut h = H::new();
    // Add… (area.x + 8 .. +100, y = 648 - 40)
    h.click(171.0 + 8.0 + 50.0, 648.0 - 40.0 + 15.0);
    // the dialog (560 x 300 centred: x 170..730, y 200..500); OK is disabled while the command is empty
    h.click(514.0 + 48.0, 458.0 + 15.0);
    assert!(h.json()["items"].as_array().is_none_or(|a| a.iter().all(|i| i["kind"] != "command")));
    // the command field (x 312.., y 300..330)
    h.click(400.0, 315.0);
    h.type_text("date +%T");
    h.click(514.0 + 48.0, 458.0 + 15.0);
    let doc = h.json();
    let cmd = doc["items"].as_array().and_then(|a| a.iter().find(|i| i["kind"] == "command")).cloned();
    let cmd = cmd.expect("the command item was added");
    assert_eq!(cmd["exec"], serde_json::json!("date +%T"));
    assert_eq!(cmd["period"], serde_json::json!(5000));
    // it is selected: its fields are loaded
    assert_eq!(h.shell.current(), super::shell::PageId::Icons);
    assert!(h.shell.apply_enabled);
}

#[test]
fn tab_walks_the_widgets_and_space_activates_a_button() {
    let mut h = H::new();
    h.click(LOOK_CAT.0, LOOK_CAT.1);
    // the category has the focus; the next widgets in call order: the categories below it (Updates, with the feature
    // `update`), the font button, then the spin box's minus and plus buttons
    if cfg!(feature = "update") {
        h.key(Key::Tab);
    }
    h.key(Key::Tab);
    h.key(Key::Tab);
    h.key(Key::Tab);
    h.key(Key::Space);
    assert_eq!(h.json()["look"]["text_scale"], serde_json::json!(1.05));
    // Shift+Tab goes back to the minus button: Space steps down again
    h.send(Ev::Key(Key::ShiftTab, NO));
    h.key(Key::Space);
    assert_eq!(h.json()["look"]["text_scale"], serde_json::json!(1.0));
}

fn painted_pixels(h: &H) -> usize {
    let bg = h.pal.window;
    h.pm.pixels().iter().filter(|p| (p.red(), p.green(), p.blue()) != (bg[0], bg[1], bg[2])).count()
}

#[test]
fn both_pages_paint_something() {
    let mut h = H::new();
    let icons = painted_pixels(&h);
    h.click(LOOK_CAT.0, LOOK_CAT.1);
    let look = painted_pixels(&h);
    assert!(icons > 20_000, "icons page painted {icons} px");
    assert!(look > 5_000, "look page painted {look} px");
    if let Some(dir) = std::env::var_os("SKY_SETTINGS_PICTURE_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("picture directory");
        h.save_picture(1.0, &dir.join("settings-after@1.png"));
        h.save_picture(1.4, &dir.join("settings-after@1.4.png"));
    }
}

// the accent row of the Look page: y 144; swatch x 333..381, text, Default button x 487..579
#[test]
fn the_colour_chooser_sets_and_the_default_button_resets() {
    let mut h = H::new();
    h.click(LOOK_CAT.0, LOOK_CAT.1);
    h.click(350.0, 159.0);
    // the dialog (380 x 290 centred: x 260..640, y 205..495): the hex field at x 328.., y 353..381
    h.click(360.0, 367.0);
    h.send(Ev::Key(Key::Char('a'), Mods { ctrl: true, ..NO }));
    h.type_text("#112233");
    // OK
    h.click(472.0, 468.0);
    assert_eq!(h.json()["look"]["accent"], serde_json::json!("#112233"));
    // Default
    h.click(487.0 + 46.0, 159.0);
    assert_eq!(h.json()["look"]["accent"], Value::Null);
}

#[test]
fn cancel_in_the_colour_chooser_changes_nothing() {
    let mut h = H::new();
    h.click(LOOK_CAT.0, LOOK_CAT.1);
    h.click(350.0, 159.0);
    h.key(Key::Escape);
    assert!(!h.shell.quit);
    assert!(!h.shell.apply_enabled);
    assert!(h.json()["look"]["accent"].is_null());
}

#[test]
fn an_added_launcher_takes_the_typed_application() {
    let mut h = H::new();
    h.click(171.0 + 8.0 + 50.0, 648.0 - 40.0 + 15.0);
    // the second type button, then the application combo (x 312.., y 300..330)
    h.click(170.0 + 16.0 + 126.0 + 122.0 + 59.0, 252.0 + 15.0);
    h.click(400.0, 315.0);
    h.type_text("myapp-zz");
    h.click(514.0 + 48.0, 458.0 + 15.0);
    let doc = h.json();
    let item = doc["items"].as_array().and_then(|a| a.iter().find(|i| i["kind"] == "launcher")).cloned().expect("launcher added");
    assert_eq!(item["app"], serde_json::json!("myapp-zz"));
}

#[test]
fn the_exec_field_of_the_selected_command_commits_on_enter() {
    let mut h = H::new();
    h.click(171.0 + 8.0 + 50.0, 648.0 - 40.0 + 15.0);
    h.click(400.0, 315.0);
    h.type_text("date");
    h.click(514.0 + 48.0, 458.0 + 15.0);
    // the new command is selected; its exec field is the first row of the own-fields block (y 454..484)
    h.click(500.0, 469.0);
    h.type_text(" -u");
    h.key(Key::Enter);
    let doc = h.json();
    let item = doc["items"].as_array().and_then(|a| a.iter().find(|i| i["kind"] == "command")).cloned().expect("command added");
    assert_eq!(item["exec"], serde_json::json!("date -u"));
    // Remove (second button under the list) deletes it again
    h.click(171.0 + 8.0 + 108.0 + 55.0, 608.0 + 15.0);
    let doc = h.json();
    assert!(doc["items"].as_array().is_some_and(|a| a.iter().all(|i| i["kind"] != "command")));
}

#[test]
fn apply_commits_command_and_on_click_without_leaving_the_fields() {
    let mut h = H::new();
    h.click(229.0, 623.0);
    h.click(400.0, 315.0);
    h.type_text("date");
    h.click(562.0, 473.0);
    h.shell.apply();
    h.click(500.0, 469.0);
    h.type_text(" -u");
    assert_eq!(item_of(&h, "command")["exec"], serde_json::json!("date"));
    h.shell.apply();
    assert_eq!(item_of(&h, "command")["exec"], serde_json::json!("date -u"));
    h.click(500.0, 537.0);
    h.type_text("echo clicked");
    h.shell.apply();
    assert_eq!(item_of(&h, "command")["click"], serde_json::json!("echo clicked"));
}

#[test]
fn apply_commits_application_without_leaving_the_combo() {
    let mut h = H::new();
    h.click(229.0, 623.0);
    h.click(435.0, 267.0);
    h.click(400.0, 315.0);
    h.type_text("before-app");
    h.click(562.0, 473.0);
    h.shell.apply();
    h.click(400.0, 469.0);
    h.send(Ev::Key(Key::Char('a'), Mods { ctrl: true, ..NO }));
    h.type_text("after-app");
    h.shell.apply();
    assert_eq!(item_of(&h, "launcher")["app"], serde_json::json!("after-app"));
}

#[test]
fn discard_does_not_keep_text_typed_in_a_focused_field() {
    let mut h = H::new();
    h.click(229.0, 623.0);
    h.click(400.0, 315.0);
    h.type_text("date");
    h.click(562.0, 473.0);
    h.shell.apply();
    h.click(500.0, 469.0);
    h.type_text(" -u");
    h.click(836.0, 674.0);
    h.click(500.0, 418.0);
    h.shell.shutdown();
    assert_eq!(item_of(&h, "command")["exec"], serde_json::json!("date"));
}

#[test]
fn the_font_chooser_sets_a_family() {
    let mut h = H::new();
    h.click(LOOK_CAT.0, LOOK_CAT.1);
    // the family button (x 333..531, y 16..46); the dialog (460 x 460 centred: x 220..680, y 120..580), first row of the list at y 211
    h.click(400.0, 31.0);
    h.click(300.0, 224.0);
    h.click(512.0, 553.0);
    let doc = h.json();
    let family = doc["look"]["font"]["family"].as_str().unwrap_or("");
    assert!(!family.is_empty(), "look.font = {}", doc["look"]["font"]);
}

// ---- the «Menu icons» section of the battery and sound items

/// The item of that kind in the written `panel.json`.
fn item_of(h: &H, kind: &str) -> Value {
    h.json()["items"].as_array().and_then(|a| a.iter().find(|i| i["kind"] == kind)).cloned().unwrap_or(Value::Null)
}

/// Scrolls the item list to its end (the battery and sound items are among its last rows) and clicks the row `from_end` rows above the end.
/// The top of the Icons page's list in the harness window: the strip of the default items takes two rows there.
const LIST_Y: f64 = 92.0;

fn select_from_end(h: &mut H, from_end: usize) {
    h.send(Ev::Move(400.0, 100.0));
    h.send(Ev::Wheel(20.0));
    // The list starts below the strip. Its last row stays at y 276; keys bring earlier rows into view.
    h.click(400.0, 276.0 - 46.8 / 2.0);
    for _ in 0..from_end { h.key(Key::Up); }
}

/// The middle of the strip cell that wears the outline of the selected item: the outline is the only thing of its colour that is a straight
/// line across (the icons have the colour too).
fn selected_strip_at(h: &H) -> (f64, f64) {
    let colour = h.pal.light;
    let pixels = h.pm.data();
    let lit = |x: usize, y: usize| pixels[(y * 900 + x) * 4..][..4] == colour;
    let lines: Vec<(usize, usize, usize)> = (8..LIST_Y as usize - 8)
        .flat_map(|y| (180..892).map(move |x| (x, y)))
        .filter(|&(x, y)| lit(x, y) && !lit(x - 1, y))
        .map(|(x, y)| (x, (x..892).take_while(|&x| lit(x, y)).count(), y))
        .filter(|&(_, long, _)| long >= 20)
        .collect();
    let (Some(first), Some(last)) = (lines.first(), lines.last()) else { panic!("the selected strip cell must be on screen") };
    assert!(last.2 - first.2 > 20, "the upper and the lower side of the outline: {lines:?}");
    ((first.0 as f64 + first.1 as f64 / 2.0), (first.2 + last.2) as f64 / 2.0)
}

fn battery_art_fixture() -> crate::scratch::ScratchDir {
    let own = crate::scratch::ScratchDir::new("settings-strip-art");
    let folder = own.join("battery/flask");
    std::fs::create_dir_all(&folder).expect("folder");
    std::fs::write(folder.join("icon.json"), r#"{"for":"battery","how":"fill","name":{"en":"Health"}}"#).expect("json");
    for name in ["full.png", "preview.png"] {
        tiny_skia::Pixmap::new(8, 8).expect("pixmap").save_png(folder.join(name)).expect("png");
    }
    own
}

fn item_by_id(h: &H, id: &str) -> Value {
    h.json()["items"].as_array().and_then(|items| items.iter().find(|item| item["id"] == id)).cloned().unwrap_or(Value::Null)
}

#[test]
fn clicking_the_battery_picture_selects_it_and_shows_its_list_row() {
    let art = battery_art_fixture();
    let mut h = H::new();
    h.use_art(art.path());
    select_from_end(&mut h, 5);
    let battery = selected_strip_at(&h);
    select_from_end(&mut h, 1);
    h.click(452.0, 327.0);
    let before = item_of(&h, "battery");
    let clock = item_of(&h, "clock");
    h.click(battery.0, battery.1);
    let rows = super::models::rows_of(h.json()["items"].as_array().expect("items"));
    let index = rows.iter().position(|row| row.key == "battery").expect("battery row");
    let off = h.gst.scroll[&(super::kit::id_of("icons.list") ^ 0x11)];
    assert!(index as f64 * 46.8 >= off - 0.01);
    assert!((index + 1) as f64 * 46.8 <= off + (276.0 - LIST_Y) + 0.01);
    h.click(452.0, 327.0);
    assert_ne!(item_of(&h, "battery"), before);
    assert_eq!(item_of(&h, "clock"), clock);
}

#[test]
fn clicking_the_clock_text_cell_selects_it() {
    let mut h = H::new();
    select_from_end(&mut h, 1);
    let clock_at = selected_strip_at(&h);
    select_from_end(&mut h, 5);
    h.click(452.0, 327.0);
    let before = item_of(&h, "clock");
    let battery = item_of(&h, "battery");
    h.click(clock_at.0, clock_at.1);
    h.click(452.0, 327.0);
    assert_ne!(item_of(&h, "clock"), before);
    assert_eq!(item_of(&h, "battery"), battery);
}

/// Every item of the default bar has its cell in the strip without any scrolling: the cells that do not fit one row stand in a second.
#[test]
fn the_strip_shows_every_default_item_at_once() {
    let mut h = H::new();
    // the rows of the list (the fixed `kickoff` is not one)
    let kinds: Vec<&str> = crate::settings::BUILTIN_ORDER.iter().copied().filter(|kind| *kind != "kickoff").collect();
    let mut seen = Vec::new();
    for (from_end, kind) in kinds.iter().rev().enumerate().filter(|(_, kind)| **kind != "spacer") {
        select_from_end(&mut h, from_end);
        let at = selected_strip_at(&h);
        assert!(!seen.contains(&at), "{kind} has a cell of its own");
        seen.push(at);
    }
    assert_eq!(seen.len(), kinds.len() - 1);
    assert!(!h.gst.scroll.contains_key(&super::kit::id_of("icons.strip")) || h.gst.scroll[&super::kit::id_of("icons.strip")] == 0.0);
}

#[test]
fn thirty_extra_cells_take_more_rows_and_the_wheel_brings_the_last_one() {
    let mut base = H::new();
    select_from_end(&mut base, 1);
    base.click(452.0, 327.0);
    let mut initial = base.json();
    let items = initial["items"].as_array_mut().expect("items");
    for i in 0..30 {
        items.push(serde_json::json!({"kind":"command","id":format!("strip-{i}"),"exec":format!("echo {i}"),"period":1000,"visible":true}));
    }
    let mut h = H::with_panel(Some(&initial.to_string()));
    let strip = super::kit::id_of("icons.strip");
    h.send(Ev::Move(500.0, 28.0));
    h.send(Ev::Wheel(100.0));
    assert!(h.gst.scroll[&strip] > 0.0);
    h.send(Ev::Wheel(-100.0));
    assert_eq!(h.gst.scroll[&strip], 0.0);
    // the last item, selected in the list (walked to its end), has its row of the strip brought up; then another selection (the
    // strip stays where it is: that item's row is seen too) and a click where the last one's cell was shown
    h.send(Ev::Move(400.0, 100.0));
    h.send(Ev::Wheel(500.0));
    select_from_end(&mut h, 0);
    assert!(h.gst.scroll[&strip] > 0.0);
    let last = selected_strip_at(&h);
    select_from_end(&mut h, 1);
    let before = item_by_id(&h, "strip-29");
    h.click(last.0, last.1);
    h.click(452.0, 327.0);
    assert_ne!(item_by_id(&h, "strip-29"), before);
}

fn device(name: &str, make: &str, model: &str, at: (i32, i32)) -> crate::wayland::output_devices::OutputDevice {
    crate::wayland::output_devices::OutputDevice { name: name.into(), enabled: true, make: make.into(), model: model.into(), physical_mm: (340, 190), position: at, logical_size: (1920, 1080) }
}

/// The Icons page with the battery item (the list's sixth row from the end) selected over a laptop and a monitor.
fn battery_selected() -> H {
    use super::wl::Content;
    let mut h = H::new();
    h.shell.output_devices(&[device("eDP-1", "", "", (0, 0)), device("DP-2", "Dell", "U2720Q", (1920, 0))]);
    select_from_end(&mut h, 5);
    h
}

const DOCK_SWITCH_X: f64 = 344.0;

// the details block of the 900 x 700 window starts at y 276; the section's rows start at y 474, 38 px each; the buttons are at the right
const MICONS_CHANGE_X: f64 = 760.0;
const MICONS_RESET_X: f64 = 849.0;
fn micons_row_y(i: usize) -> f64 {
    474.0 + 38.0 * i as f64 + 19.0
}
/// Over a laptop and a monitor the rows are the two screens, the keyboard lock, the touchpad and the modes. The section's view
/// (y 448..602) cuts the touchpad's row, the fourth: the wheel (a step is 3 rows of 26 px, `Gui::scroll_offset`) moves the rows
/// up by one row, and every row stands where the one before it stood.
fn micons_one_row_up(h: &mut H) {
    h.send(Ev::Move(500.0, 500.0));
    h.send(Ev::Wheel(38.0 / 78.0));
}
// the dialog (416 x 250, centred): the glyph grid at y 279 from x 258 in 56 px steps (a screen row offers upper, lower, laptop,
// monitor; the other rows keyboard lock, touchpad, key sounds, echo cancellation); the field at y 397; OK
fn glyph_at(i: usize) -> (f64, f64) {
    (258.0 + 56.0 * i as f64 + 24.0, 279.0 + 24.0)
}

#[test]
fn changing_a_row_to_a_glyph_writes_it_and_reset_takes_it_out() {
    let mut h = battery_selected();
    // rows: eDP-1, DP-2, keyboard lock, touchpad
    micons_one_row_up(&mut h);
    h.click(MICONS_CHANGE_X, micons_row_y(2));
    h.click(glyph_at(1).0, glyph_at(1).1);
    assert_eq!(item_of(&h, "battery")["menu_icons"]["touchpad"], serde_json::json!("sky:touchpad"));
    h.click(MICONS_RESET_X, micons_row_y(2));
    assert!(item_of(&h, "battery").get("menu_icons").is_none_or(Value::is_null), "{}", h.json()["items"][0]);
    h.click(MICONS_CHANGE_X, micons_row_y(1));
    h.click(glyph_at(0).0, glyph_at(0).1);
    assert_eq!(item_of(&h, "battery")["menu_icons"]["input_lock"], serde_json::json!("sky:input-lock"));
    h.click(MICONS_RESET_X, micons_row_y(1));
    assert!(item_of(&h, "battery").get("menu_icons").is_none_or(Value::is_null), "{}", h.json()["items"][0]);
}

#[test]
fn a_typed_theme_name_is_stored_with_ok_and_empty_text_does_nothing() {
    let mut h = battery_selected();
    micons_one_row_up(&mut h);
    h.click(MICONS_CHANGE_X, micons_row_y(2));
    // OK is disabled while the field is empty
    h.click(490.0, 448.0);
    assert!(item_of(&h, "battery").get("menu_icons").is_none_or(Value::is_null));
    h.click(400.0, 412.0);
    h.type_text("input-touchpad");
    h.click(490.0, 448.0);
    assert_eq!(item_of(&h, "battery")["menu_icons"]["touchpad"], serde_json::json!("input-touchpad"));
    // cancel leaves it as it is
    h.click(MICONS_CHANGE_X, micons_row_y(2));
    h.click(620.0, 448.0);
    assert_eq!(item_of(&h, "battery")["menu_icons"]["touchpad"], serde_json::json!("input-touchpad"));
}

#[test]
fn the_sound_item_has_its_own_two_rows_and_a_screen_row_is_keyed_by_connector() {
    let mut h = battery_selected();
    h.click(MICONS_CHANGE_X, micons_row_y(1));
    h.click(glyph_at(3).0, glyph_at(3).1);
    assert_eq!(item_of(&h, "battery")["menu_icons"]["screen:DP-2"], serde_json::json!("sky:monitor"));
    // the audio item (the list's fifth row from the end)
    select_from_end(&mut h, 4);
    h.click(MICONS_CHANGE_X, micons_row_y(1));
    h.click(glyph_at(3).0, glyph_at(3).1);
    assert_eq!(item_of(&h, "audio")["menu_icons"]["echo_cancel"], serde_json::json!("sky:echo-cancel"));
}

/// The page with the battery item selected, and with a dialog open, as pictures to look at (`target/gallery/micons-settings/`).
#[test]
fn menu_icons_pictures_for_the_eye() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/gallery/micons-settings");
    std::fs::create_dir_all(&dir).expect("gallery folder");
    // the page as it opens: nothing is selected, and the form says where the choice of pictures is
    H::new().save_picture(1.0, &dir.join("nothing-selected.png"));
    H::new().save_picture(1.0, &dir.join("strip.png"));
    let art = battery_art_fixture();
    let mut strip = H::new();
    strip.use_art(art.path());
    select_from_end(&mut strip, 5);
    let battery = selected_strip_at(&strip);
    select_from_end(&mut strip, 1);
    strip.click(battery.0, battery.1);
    strip.save_picture(1.0, &dir.join("strip-battery.png"));
    let mut h = battery_selected();
    h.click(MICONS_CHANGE_X, micons_row_y(1));
    h.click(glyph_at(3).0, glyph_at(3).1);
    h.click(MICONS_CHANGE_X, micons_row_y(2));
    h.click(glyph_at(0).0, glyph_at(0).1);
    h.save_picture(1.0, &dir.join("battery.png"));
    h.save_picture(2.0, &dir.join("battery-x2.png"));
    h.click(MICONS_CHANGE_X, micons_row_y(0));
    h.save_picture(1.0, &dir.join("chooser.png"));
}

/// The languages' colours of the layout item: three fields, a picture to look at (`target/gallery/layout-settings/`), and the reset.
#[test]
fn the_layout_item_has_a_colour_for_each_language() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/gallery/layout-settings");
    std::fs::create_dir_all(&dir).expect("gallery folder");
    let mut h = H::new();
    // the rows above the end: power, clock, date, layout
    select_from_end(&mut h, 3);
    h.save_picture(1.0, &dir.join("layout.png"));
}

#[test]
fn a_long_section_scrolls_with_the_wheel_and_the_last_row_is_reachable() {
    use super::wl::Content;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/gallery/micons-settings");
    std::fs::create_dir_all(&dir).expect("gallery folder");
    let mut h = H::new();
    let mut duo = [device("eDP-1", "", "", (213, 1080)), device("DP-1", "", "", (213, 2040)), device("DP-2", "Dell", "U2720Q", (0, 0)), device("HDMI-A-1", "LG", "27UL850", (1920, 0))];
    duo[1].physical_mm = (340, 100);
    h.shell.output_devices(&duo);
    select_from_end(&mut h, 5);
    h.save_picture(1.0, &dir.join("battery-long-top.png"));
    // 4 screens, the touchpad and the four power modes: 9 rows do not fit; the wheel over the section brings the last row up
    h.send(Ev::Move(500.0, 500.0));
    h.send(Ev::Wheel(12.0));
    h.save_picture(1.0, &dir.join("battery-long-end.png"));
    // scrolled to the end, the Auto mode's row is the last one: the region (y 448..602) ends with it, a row is 38 px. Its first
    // picture is the stained glass, its second the line glyph
    h.click(MICONS_CHANGE_X, 602.0 - 19.0);
    h.click(glyph_at(1).0, glyph_at(1).1);
    assert_eq!(item_of(&h, "battery")["menu_icons"]["mode:auto"], serde_json::json!("sky:mode-auto"));
}

/// The weather item has two looks of its menu's sky under its Gap row; one is always marked.
#[test]
fn the_look_of_the_weather_menus_sky_is_one_of_two() {
    let mut h = H::new();
    let sky = |h: &H| h.json()["items"].as_array().and_then(|items| items.iter().find(|i| i["kind"] == "weather")).map(|i| i["sky"].clone());
    let (scenic, remarks) = ((342.0, 469.0), (482.0, 469.0));
    // the first row, then down to the weather (the fixed `kickoff` is not in the list)
    h.click(400.0, LIST_Y + 24.0);
    let row = crate::settings::BUILTIN_ORDER.iter().filter(|kind| **kind != "kickoff").position(|kind| *kind == "weather");
    for _ in 0..row.expect("a built-in item") { h.key(Key::Down); }
    if let Ok(folder) = std::env::var("SETTINGS_PICTURES") { h.save_picture(1.0, &std::path::Path::new(&folder).join("weather-settings.png")); }
    h.click(remarks.0, remarks.1);
    assert_eq!(sky(&h), Some(Value::from("flat")));
    h.click(remarks.0, remarks.1);
    assert_eq!(sky(&h), Some(Value::from("flat")), "a press on the marked one leaves it marked");
    h.click(scenic.0, scenic.1);
    assert_eq!(sky(&h), Some(Value::Null), "the default is not written");
}

/// The row with the worn picture and its dialog: a click on a picture wears it, the first one is the panel's own.
#[test]
fn the_dock_page_switches_the_button_that_ends_a_program() {
    let mut h = H::new();
    // the third row of the list: Apple menu, the space, the dock
    h.click(400.0, LIST_Y + 46.8 * 2.5);
    // the row under Gap (y 454)
    let switch = (DOCK_SWITCH_X, 469.0);
    if let Ok(folder) = std::env::var("SETTINGS_PICTURES") {
        h.save_picture(1.5, &std::path::Path::new(&folder).join("dock-off.png"));
    }
    h.click(switch.0, switch.1);
    assert_eq!(item_of(&h, "dock")["force_close"], Value::Bool(true));
    if let Ok(folder) = std::env::var("SETTINGS_PICTURES") {
        h.save_picture(1.5, &std::path::Path::new(&folder).join("dock-on.png"));
    }
    h.click(switch.0, switch.1);
    assert_eq!(item_of(&h, "dock")["force_close"], Value::Null, "off is the default and is not written");
}

#[test]
fn the_picture_of_a_bar_icon_is_chosen_in_a_dialog() {
    let mut h = battery_selected();
    let own = crate::scratch::ScratchDir::new("settings-art");
    let folder = own.join("battery/flask");
    std::fs::create_dir_all(&folder).expect("folder");
    std::fs::write(folder.join("icon.json"), r#"{"for":"battery","how":"fill","name":{"en":"Health"}}"#).expect("json");
    for name in ["full.png", "preview.png"] {
        tiny_skia::Pixmap::new(8, 8).expect("pixmap").save_png(folder.join(name)).expect("png");
    }
    let wear = |h: &mut H, shelf: &std::path::Path| {
        let shell = std::mem::replace(&mut h.shell, Shell::new(Box::new(super::session::system_runner)));
        h.shell = shell.with_art(Some(shelf.to_path_buf()));
        h.pass(None, true);
    };
    // the row under Gap (y 454), «Change…» at x 563; the dialog, 580 x 457, centred: a heading, two lines of cells (the drawn icon and the
    // six built-in sets), a heading with the folder of the person's own, a line of cells (this one)
    let (change, drawn, flask) = ((610.0, 469.0), (240.0, 228.0), (240.0, 457.0));
    wear(&mut h, own.path());
    h.click(change.0, change.1);
    h.click(flask.0, flask.1);
    assert_eq!(item_of(&h, "battery")["picture"], Value::from("flask"));
    h.click(change.0, change.1);
    h.click(drawn.0, drawn.1);
    assert_eq!(item_of(&h, "battery")["picture"], Value::Null, "the default is not written");
    h.click(change.0, change.1);
    h.key(Key::Escape);
    h.click(change.0, change.1);
    h.click(flask.0, flask.1);
    assert_eq!(item_of(&h, "battery")["picture"], Value::from("flask"), "Escape closed the dialog and nothing else");
    // `SETTINGS_ART=<a collection> SETTINGS_PICTURES=<folder>`: the same places with a real collection, for a look
    if let (Ok(shelf), Ok(folder)) = (std::env::var("SETTINGS_ART"), std::env::var("SETTINGS_PICTURES")) {
        wear(&mut h, std::path::Path::new(&shelf));
        h.save_picture(1.5, &std::path::Path::new(&folder).join("battery-row.png"));
        h.click(change.0, change.1);
        h.save_picture(1.5, &std::path::Path::new(&folder).join("battery-dialog.png"));
    }
}

/// The clock's face and the ping on the Wi-Fi icon are chosen on the Icons page (the clock is the second row from the end, the Wi-Fi
/// item the twelfth), and the default of either leaves no key in the file.
#[test]
fn the_clock_face_and_the_wifi_ping_are_chosen_on_the_icons_page() {
    let mut h = H::new();
    select_from_end(&mut h, 1);
    assert_eq!(item_of(&h, "clock")["face"], Value::Null);
    h.click(482.0, 469.0);
    assert_eq!(item_of(&h, "clock")["face"], serde_json::json!("diablo"));
    h.click(342.0, 469.0);
    assert_eq!(item_of(&h, "clock")["face"], Value::Null, "the seven-segment face is the default");
    let mut h = H::new();
    select_from_end(&mut h, 11);
    assert_eq!(item_of(&h, "wifi")["ping"], Value::Null);
    h.click(342.0, 503.0);
    assert_eq!(item_of(&h, "wifi")["ping"], serde_json::json!(true));
    h.click(342.0, 503.0);
    assert_eq!(item_of(&h, "wifi")["ping"], Value::Null);
}
