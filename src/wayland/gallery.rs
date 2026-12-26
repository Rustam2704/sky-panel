//! The gallery of the dropdown menus: every menu in several states at the scale of the owner's screen, as PNG files for the
//! design waves. `GALLERY_STAGE=<name> cargo test --lib gallery -- --ignored` writes `target/gallery/<name>/<menu>-<state>.png`
//! (each menu's `gallery` test in its `tests.rs` draws its own states through [`save`]); `tools/gallery-sheet.py` joins them.
use super::menu_view::MenuView;
use super::own_menu::MenuBody;
use std::path::PathBuf;

use tiny_skia::Pixmap;

use super::surfaces::Ui;
use crate::data::sessionconfig::SessionConfig;
use crate::data::strings::Strings;

/// The device pixel ratio of the owner's screen.
pub(crate) const DPR: f64 = 2.25;

/// The menus' `Ui` as on the screen: the session's font and the theme's frame, not the tests' defaults.
pub(crate) fn ui() -> Ui {
    let env = |key: &str| std::env::var(key).ok();
    let session = SessionConfig::read(&env);
    let theme = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
    Ui::load(&env, theme, &session).expect("theme and font")
}

/// The strings in the owner's language.
pub(crate) fn strings() -> Strings { Strings::load(&|key| std::env::var(key).ok()) }

/// `target/gallery/<stage>/`, made if missing. The stage is `GALLERY_STAGE` (`before` when not set).
pub(crate) fn directory() -> PathBuf {
    let stage = std::env::var("GALLERY_STAGE").unwrap_or_else(|_| "before".into());
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/gallery").join(stage);
    std::fs::create_dir_all(&dir).expect("gallery directory");
    dir
}

/// The heights of a menu's window on the main screen and on the ScreenPad (40 % of each).
pub(crate) const MAIN: i32 = 384;
pub(crate) const SCREENPAD: i32 = 195;

/// Writes the menu as its window shows it: no higher than `limit`, with the hint of the control under the pointer.
pub(crate) fn save_window(body: &mut dyn MenuBody, ui: &mut Ui, limit: i32, menu: &str, state: &str) {
    let (width, content) = body.size(ui);
    save(MenuView::new(limit, width, content, std::time::Instant::now()).picture(body, ui, DPR, std::time::Instant::now()), menu, state);
}

/// Writes one picture as `<menu>-<state>.png`; a menu that drew nothing fails the test.
pub(crate) fn save(picture: Option<Pixmap>, menu: &str, state: &str) {
    picture.unwrap_or_else(|| panic!("{menu}-{state}: nothing drawn")).save_png(directory().join(format!("{menu}-{state}.png"))).expect("save png");
}
