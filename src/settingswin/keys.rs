//! Searchable, live KGlobalAccel shortcut sheet (`sky-panel keys`).

use std::sync::{Arc, Mutex, mpsc};

use tiny_skia::Color;
use zbus::blocking::Connection;
use zbus::fdo::RequestNameFlags;

use super::geom::Rect;
use super::input::{Ev, Key};
use super::kit::{Align, Gui, Pal, T, id_of, with_alpha};
use super::scrollbar::{ScrollLook, max_offset};
use super::wl::{self, Content, WindowSpec};
use crate::data::shortcuts::{self, Group, Row};
use crate::log;

const APP_ID: &str = "sky-keys";
const NAME: &str = "org.sky.Keys";
const PATH: &str = "/org/sky/Keys";
const IFACE: &str = "org.sky.Keys";
const WIDTH: u32 = 960;
const HEIGHT: u32 = 660;
#[cfg(test)]
const THEME: &str = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");

// This window has no matching Strings keys yet; keep its English copy together.
const TITLE: &str = "Shortcuts";
const SEARCH: &str = "Search actions or keys";
const EMPTY: &str = "No matching shortcuts";
const OR: &str = "or";

struct CloseEndpoint {
    tx: mpsc::Sender<()>,
    wake: Arc<Mutex<Option<wl::Waker>>>,
}

#[zbus::interface(name = "org.sky.Keys")]
impl CloseEndpoint {
    fn close(&self) {
        let _ = self.tx.send(());
        if let Ok(guard) = self.wake.lock() && let Some(wake) = guard.as_ref() {
            wake();
        }
    }
}

/// `Some` owns the name; `None` sent Close to the already open sheet.
fn claim(tx: mpsc::Sender<()>, wake: Arc<Mutex<Option<wl::Waker>>>) -> Result<Option<Connection>, String> {
    let conn = Connection::session().map_err(|e| e.to_string())?;
    conn.object_server().at(PATH, CloseEndpoint { tx, wake }).map_err(|e| e.to_string())?;
    match conn.request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into()) {
        Ok(_) => Ok(Some(conn)),
        Err(zbus::Error::NameTaken) => {
            let _ = conn.object_server().remove::<CloseEndpoint, _>(PATH);
            conn.call_method(Some(NAME), PATH, Some(IFACE), "Close", &()).map_err(|e| e.to_string())?;
            Ok(None)
        }
        Err(e) => Err(e.to_string()),
    }
}

fn matches(row: &Row, query: &str) -> bool {
    let keys = row.keys.iter().map(|combo| combo.join("+")).collect::<Vec<_>>().join(" ").to_lowercase();
    let action = row.action.to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| action.contains(word) || keys.contains(word))
}

struct Card<'a> {
    group: &'a Group,
    rows: Vec<CardRow<'a>>,
    x: f64,
    y: f64,
    height: f64,
}

/// A row with its combos laid out: the height comes from the places the combos are drawn at.
struct CardRow<'a> {
    row: &'a Row,
    places: Vec<Place>,
    height: f64,
}

/// Where a combo stands in the key column of its row.
struct Place {
    line: usize,
    /// from the left edge of the column
    x: f64,
    /// the «or» before it; a combo that begins a line has none
    or: Option<f64>,
}

fn chip_width(g: &mut Gui, key: &str) -> f64 {
    g.text_w(key, T::SMALL) + 15.0
}

fn combo_width(g: &mut Gui, keys: &[String]) -> f64 {
    keys.iter().map(|k| chip_width(g, k)).sum::<f64>() + 4.0 * keys.len().saturating_sub(1) as f64
}

/// Lays the combos of a row into lines of the key column.
fn place_combos(g: &mut Gui, row: &Row, key_width: f64) -> Vec<Place> {
    let or_w = g.text_w(OR, T::SMALL) + 18.0;
    let mut line = 0;
    let mut x = 0.0;
    let mut places = Vec::with_capacity(row.keys.len());
    for combo in &row.keys {
        let width = combo_width(g, combo);
        let mut or = None;
        if x > 0.0 && x + or_w + width > key_width {
            line += 1;
            x = 0.0;
        } else if x > 0.0 {
            or = Some(x + 5.0);
            x += or_w;
        }
        places.push(Place { line, x, or });
        x += width + 10.0;
    }
    places
}

fn card_row<'a>(g: &mut Gui, row: &'a Row, key_width: f64) -> CardRow<'a> {
    let places = place_combos(g, row, key_width);
    let lines = places.last().map_or(1, |place| place.line + 1);
    let action_lines = g.wrap(&row.action, T::NORMAL, 194.0).len();
    let height = (lines as f64 * 26.0 + 10.0).max(action_lines as f64 * 21.0 + 12.0).max(40.0);
    CardRow { row, places, height }
}

fn cards<'a>(g: &mut Gui, groups: &'a [Group], query: &str, body: Rect) -> (Vec<Card<'a>>, f64) {
    let gap = 16.0;
    let width = (body.w - gap - 12.0) / 2.0;
    let key_width = width - 26.0 - 204.0;
    let mut columns = [0.0_f64, 0.0];
    let mut result = Vec::new();
    for group in groups {
        let rows: Vec<_> = group.rows.iter().filter(|row| matches(row, query)).map(|row| card_row(g, row, key_width)).collect();
        if rows.is_empty() { continue }
        let height = 44.0 + rows.iter().map(|row| row.height).sum::<f64>() + 8.0;
        let col = usize::from(columns[1] < columns[0]);
        result.push(Card { group, rows, x: body.x + col as f64 * (width + gap), y: body.y + columns[col], height });
        columns[col] += height + 14.0;
    }
    (result, columns.into_iter().fold(0.0, f64::max))
}

fn draw_combo(g: &mut Gui, keys: &[String], mut x: f64, y: f64) {
    for key in keys {
        let width = chip_width(g, key);
        let r = Rect::new(x, y, width, 22.0);
        g.fill(r, 5.0, g.pal.raised);
        g.stroke(r, 5.0, g.pal.border, 1.0);
        g.text_in(r, key, T::SMALL, Align::Centre);
        x += width + 4.0;
    }
}

fn draw_card(g: &mut Gui, card: &Card<'_>, width: f64, offset: f64) {
    let y = card.y - offset;
    let panel = Rect::new(card.x, y, width, card.height);
    g.fill(panel, 8.0, with_alpha(g.pal.raised, 0.7));
    g.stroke(panel, 8.0, g.pal.border, 1.0);
    let heading = T { factor: 1.06, colour: Some(g.pal.light), ..T::BOLD };
    g.label(Rect::new(card.x + 14.0, y + 12.0, width - 28.0, 24.0), &card.group.title, heading);
    let mut row_y = y + 44.0;
    let key_x = card.x + 218.0;
    for CardRow { row, places, height } in &card.rows {
        for (line, text) in g.wrap(&row.action, T::NORMAL, 194.0).iter().enumerate() {
            g.text(card.x + 14.0, row_y + 7.0 + line as f64 * 21.0, text, T::NORMAL);
        }
        for (combo, place) in row.keys.iter().zip(places) {
            let y = row_y + 7.0 + place.line as f64 * 26.0;
            if let Some(or) = place.or {
                g.text(key_x + or, y + 4.0, OR, T::SMALL.dim(0.75));
            }
            draw_combo(g, combo, key_x + place.x, y);
        }
        row_y += *height;
    }
}

pub struct KeysWindow {
    groups: Vec<Group>,
    search: String,
    offset: f64,
    close_rx: mpsc::Receiver<()>,
    exit: Option<i32>,
    error: Option<String>,
}

impl KeysWindow {
    fn new(groups: Vec<Group>, close_rx: mpsc::Receiver<()>, error: Option<String>) -> Self {
        Self { groups, search: String::new(), offset: 0.0, close_rx, exit: None, error }
    }
}

impl Content for KeysWindow {
    fn spec(&self) -> WindowSpec {
        WindowSpec { title: TITLE.into(), app_id: APP_ID, log_name: "keys" }
    }

    fn palette(&self, theme: &str) -> Pal { Pal::sky_menu(theme) }

    fn size(&self, _: Option<(u32, u32)>) -> (u32, u32) { (WIDTH, HEIGHT) }

    fn min_size(&mut self, _: &mut crate::wayland::surfaces::Ui, _: u32) -> Option<(u32, u32)> { Some((760, 480)) }

    fn frame(&mut self, g: &mut Gui, win: Rect) {
        if g.paint { g.pm.fill(Color::TRANSPARENT) }
        g.face = Some((g.ui.sky.font.clone(), 14.0));
        g.fill(win, 8.0, g.pal.window);
        g.stroke(win, 8.0, g.pal.border, 1.0);
        let title = T { factor: 1.55, ..T::BOLD };
        g.label(Rect::new(24.0, 16.0, win.w - 48.0, 34.0), TITLE, title);
        let search_rect = Rect::new(24.0, 64.0, win.w - 48.0, 38.0);
        if g.st.focus.is_none() { g.st.focus = Some(id_of("keys.search")) }
        g.sky_entry("keys.search", search_rect, &mut self.search, true);
        if self.search.is_empty() {
            g.label(Rect::new(search_rect.x + 12.0, search_rect.y, search_rect.w - 24.0, search_rect.h), SEARCH, T::SMALL.dim(0.55));
        }
        if let Some(Ev::Key(key, mods)) = &g.ev {
            if *key == Key::Escape {
                if self.search.is_empty() { self.exit = Some(0) } else { self.search.clear(); self.offset = 0.0 }
                g.consume();
            } else if *key == Key::Char('w') && mods.ctrl {
                self.exit = Some(0);
                g.consume();
            }
        }
        let body = Rect::new(24.0, 116.0, win.w - 48.0, (win.h - 134.0).max(0.0));
        let (cards, content_height) = cards(g, &self.groups, &self.search, body);
        let max = max_offset(content_height, body.h);
        self.offset = self.offset.clamp(0.0, max);
        self.offset = g.wheel_scroll(body, content_height, self.offset);
        if let Some(Ev::Scroll { dy, smooth: true, .. }) = g.ev && g.hit(body) {
            self.offset = (self.offset + dy * 10.0).clamp(0.0, max);
            g.consume();
        }
        let look = ScrollLook::sky(g.pal);
        let bar = look.track(body);
        self.offset = g.scrollbar_input(id_of("keys.scroll"), bar, content_height, body.h, self.offset, &look);
        if cards.is_empty() {
            let message = self.error.as_deref().unwrap_or(EMPTY);
            g.text_in(body, message, T::NORMAL.dim(0.7), Align::Centre);
        } else {
            let card_width = (body.w - 28.0) / 2.0;
            g.clipped(body, |g| {
                for card in &cards {
                    if card.y + card.height >= body.y + self.offset && card.y - self.offset < body.bottom() {
                        draw_card(g, card, card_width, self.offset);
                    }
                }
            });
            g.paint_scrollbar(id_of("keys.scroll"), bar, content_height, body.h, self.offset, &look);
        }
    }

    fn request_close(&mut self) { self.exit = Some(0) }

    fn woken(&mut self) {
        if self.close_rx.try_recv().is_ok() { self.exit = Some(0) }
    }

    fn exit_code(&self) -> Option<i32> { self.exit }
}

/// A second invocation asks the first window to close over the session bus.
pub fn keys_main() -> i32 {
    let (tx, rx) = mpsc::channel();
    let wake = Arc::new(Mutex::new(None));
    let bus = match claim(tx, Arc::clone(&wake)) {
        Ok(Some(conn)) => Some(conn),
        Ok(None) => return 0,
        Err(e) => {
            log::warn("keys-bus", &[("error", &e)]);
            None
        }
    };
    let Some(lock_path) = super::lock_path_named(|k| std::env::var(k).ok(), "sky-panel-keys.lock") else {
        log::error("keys-start", &[("error", "XDG_RUNTIME_DIR is not set")]);
        return 1;
    };
    let _lock = match super::acquire(&lock_path) {
        Ok(Some(lock)) => lock,
        Ok(None) => return 0,
        Err(e) => {
            log::error("keys-start", &[("error", &e.to_string())]);
            return 1;
        }
    };
    let (groups, error) = match shortcuts::load() {
        Ok(groups) => (groups, None),
        Err(e) => (Vec::new(), Some(format!("Cannot read shortcuts: {e}"))),
    };
    let result = wl::run(move |waker| {
        // a second press before the window's loop existed has left its word in the channel: looked at once here
        if let Ok(mut slot) = wake.lock() { *slot = Some(waker.clone()) }
        waker();
        Box::new(KeysWindow::new(groups, rx, error))
    });
    drop(bus);
    match result {
        Ok(code) => code,
        Err(e) => {
            log::error("keys-start", &[("error", &e.to_string())]);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::sessionconfig::SessionConfig;
    use crate::settingswin::input::Mods;
    use crate::settingswin::kit::{GuiState, Pass};
    use crate::wayland::surfaces::Ui;
    use tiny_skia::Pixmap;

    const FIXTURE: &str = include_str!("../../tests/fixtures/kglobalshortcutsrc.live");

    #[test]
    fn keys_search_matches_every_word_across_action_and_keys() {
        let row = Row { action: "Walk Through Windows".into(), keys: vec![vec!["Alt".into(), "Tab".into()]] };
        assert!(matches(&row, "walk tab"));
        assert!(matches(&row, "ALT windows"));
        assert!(!matches(&row, "meta tab"));
    }

    #[test]
    fn keys_escape_clears_then_closes_and_bus_close_wakes() {
        let ui_env = |key: &str| std::env::var(key).ok();
        let session = SessionConfig::read(&ui_env);
        let mut ui = Ui::load(&ui_env, THEME, &session).expect("ui");
        let mut pixmap = Pixmap::new(WIDTH, HEIGHT).unwrap();
        let mut state = GuiState::default();
        let pal = Pal::sky_menu(THEME);
        let (tx, rx) = mpsc::channel();
        let mut window = KeysWindow::new(Vec::new(), rx, None);
        window.search = "tab".into();
        let mut send = |window: &mut KeysWindow, state: &mut GuiState, key| {
            let mut g = Gui::new(&mut ui, &mut pixmap, state, &pal, Pass { dpr: 1.0, ev: Some(Ev::Key(key, Mods::default())), mods: Mods::default(), paint: false });
            window.frame(&mut g, Rect::new(0.0, 0.0, WIDTH as f64, HEIGHT as f64));
            g.finish();
        };
        send(&mut window, &mut state, Key::Escape);
        assert_eq!((window.search.as_str(), window.exit), ("", None));
        assert_eq!(state.focus, Some(id_of("keys.search")));
        send(&mut window, &mut state, Key::Escape);
        assert_eq!(window.exit, Some(0));
        window.exit = None;
        // the waker does what the window's loop does on it: it lets the window look into the channel
        let window = Arc::new(Mutex::new(window));
        let woken = Arc::clone(&window);
        let waker: wl::Waker = Arc::new(move || woken.lock().unwrap().woken());
        let endpoint = CloseEndpoint { tx, wake: Arc::new(Mutex::new(Some(waker))) };
        endpoint.close();
        assert_eq!(window.lock().unwrap().exit, Some(0), "Close did not wake the window after its word was in the channel");
    }

    #[test]
    fn a_row_of_the_sheet_is_as_high_as_the_lines_its_combos_are_drawn_on() {
        let ui_env = |key: &str| std::env::var(key).ok();
        let session = SessionConfig::read(&ui_env);
        let mut ui = Ui::load(&ui_env, THEME, &session).expect("ui");
        let mut pixmap = Pixmap::new(WIDTH, HEIGHT).unwrap();
        let mut state = GuiState::default();
        let pal = Pal::sky_menu(THEME);
        let mut g = Gui::new(&mut ui, &mut pixmap, &mut state, &pal, Pass { dpr: 1.0, ev: None, mods: Mods::default(), paint: false });
        let combo = |keys: &[&str]| keys.iter().map(|k| k.to_string()).collect::<Vec<_>>();
        let two = vec![combo(&["Meta", "Tab"]), combo(&["Alt", "F4"])];
        let three = vec![combo(&["Meta", "Tab"]), combo(&["Alt", "F4"]), combo(&["F5"])];
        // the combos side by side, with «or» between them and the 10 px after each combo that has a next one
        let line = |g: &mut Gui, combos: &[Vec<String>]| {
            let or_w = g.text_w(OR, T::SMALL) + 18.0;
            combos.iter().map(|c| combo_width(g, c)).sum::<f64>() + (combos.len() - 1) as f64 * (or_w + 10.0)
        };
        let row_height = |g: &mut Gui, combos: &[Vec<String>], key_width: f64| {
            let groups = [Group { title: "Group".into(), rows: vec![Row { action: "Go".into(), keys: combos.to_vec() }] }];
            // the key column is what a card of half the body leaves beside its action column (see `cards`)
            let body = Rect::new(0.0, 0.0, (key_width + 230.0) * 2.0 + 28.0, 500.0);
            let (cards, _) = cards(g, &groups, "", body);
            cards[0].rows[0].height
        };
        for (combos, slack) in [(&two, 10.0), (&three, 20.0)] {
            let full = line(&mut g, combos);
            assert_eq!(row_height(&mut g, combos, full + 1.0), 40.0, "they fit on one line");
            for short in [1.0, slack - 1.0, slack + 1.0] {
                assert_eq!(row_height(&mut g, combos, full - short), 62.0, "{} combos, {short} px too wide for one line", combos.len());
            }
        }
    }

    #[test]
    #[ignore = "writes fixture previews to work/2026-11-19-setup78/keys"]
    fn keys_picture() {
        let dir = std::path::Path::new(env!("SKY_SAMPLES")).join("2026-11-19-setup78/keys");
        let empty = crate::scratch::ScratchDir::new("keys-342");
        let env = |key: &str| (key == "XDG_DATA_HOME").then(|| empty.to_string_lossy().into_owned());
        let groups = shortcuts::parse(FIXTURE, &env);
        let ui_env = |key: &str| std::env::var(key).ok();
        let session = SessionConfig::read(&ui_env);
        let mut ui = Ui::load(&ui_env, THEME, &session).expect("ui");
        let (tx, rx) = mpsc::channel();
        drop(tx);
        let mut window = KeysWindow::new(groups, rx, None);
        for (query, name) in [("", "keys.png"), ("tab", "keys-tab.png")] {
            window.search = query.into();
            window.offset = 0.0;
            let mut state = GuiState::default();
            let mut pixmap = Pixmap::new(WIDTH * 3 / 2, HEIGHT * 3 / 2).unwrap();
            let pal = Pal::sky_menu(THEME);
            let mut g = Gui::new(&mut ui, &mut pixmap, &mut state, &pal, Pass { dpr: 1.5, ev: None, mods: Mods::default(), paint: true });
            window.frame(&mut g, Rect::new(0.0, 0.0, WIDTH as f64, HEIGHT as f64));
            g.finish();
            let mut out = Pixmap::new(WIDTH * 3 / 2, HEIGHT * 3 / 2).unwrap();
            out.fill(Color::BLACK);
            out.draw_pixmap(0, 0, pixmap.as_ref(), &tiny_skia::PixmapPaint::default(), tiny_skia::Transform::identity(), None);
            if let Err(error) = out.save_png(dir.join(name)) {
                let fallback = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/keys-previews");
                std::fs::create_dir_all(&fallback).expect("fallback preview directory");
                eprintln!("preview destination is not writable ({error}); writing {}", fallback.join(name).display());
                out.save_png(fallback.join(name)).expect("fallback preview PNG");
            }
        }
    }
}
