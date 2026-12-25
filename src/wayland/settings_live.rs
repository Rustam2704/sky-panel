//! F5a (review R-2): the Wayland side of the `panel.json` reload. The watch, the debounce and the reading are in `settings::watch`;
//! this is what the app does with a good reading: the effective rows and every look (`settings::watch::apply`), the click targets, the
//! command hub (`PanelLive.sync`, sky-genmond:912-926), the keyboard worker when a layout item appeared, then every panel lays its scene
//! out again and draws it whole. The layer surfaces are not touched.

use std::path::{Path, PathBuf};

use calloop::channel::{self, Channel, Sender};
use calloop::LoopHandle;

use super::app::App;
use super::sources;
use crate::log;
use crate::settings::watch;
use crate::settings::{self, DesktopDirs, Env, SystemFcMatch};

/// One reading of `panel.json` made off the loop thread (the file, its validation, the `fc-match` runs of its fonts).
struct ReloadMsg {
    generation: u64,
    path: PathBuf,
    result: Result<watch::Loaded, String>,
}

/// The background readings of `panel.json`: owned by `App`, alive as long as its loop. A reading carries the number it was started
/// with; one that comes back after a newer one was applied is dropped (the file changed twice, the second reading is the truth).
pub(crate) struct SettingsReload {
    tx: Sender<ReloadMsg>,
    started: u64,
    applied: u64,
}

/// Watch `panel.json` (the directory of it) in the loop; without the watch the panel keeps working with what it read at start.
pub fn start(handle: &LoopHandle<'static, App>, app: &mut App, env: &dyn Fn(&str) -> Option<String>) {
    let path = settings::default_config_path(env);
    let (tx, rx): (_, Channel<ReloadMsg>) = channel::channel();
    match handle.insert_source(rx, |event, _, app: &mut App| {
        let channel::Event::Msg(msg) = event else { return };
        let Some(reload) = app.settings_reload.as_mut() else { return };
        if msg.generation < reload.applied {
            return;
        }
        reload.applied = msg.generation;
        app.apply_reading(msg.result, &msg.path);
    }) {
        Ok(_) => app.settings_reload = Some(SettingsReload { tx, started: 0, applied: 0 }),
        Err(e) => log::error("source-failed", &[("source", "settings-reload-channel"), ("error", &e.to_string())]),
    }
    if let Err(e) = watch::watch::<App>(handle, &path, |app| &mut app.sources.settings, App::settings_changed) {
        log::error("source-failed", &[("source", "settings-watch"), ("path", &path.display().to_string()), ("error", &e.to_string())]);
    }
}

/// Read and validate `panel.json` with the system's `fc-match` (the one reading, wherever it runs).
fn read(path: &Path, theme: &settings::Value, desktop: &DesktopDirs, cwd: PathBuf) -> Result<watch::Loaded, String> {
    watch::read(path, theme, desktop, &Env { fc: &SystemFcMatch, cwd })
}

impl App {
    /// The 300 ms timer after a change of `panel.json` fired: read it once, off the loop thread (the reading runs `fc-match`), and
    /// apply it when it comes back; or keep what is in use.
    pub(crate) fn settings_changed(&mut self) {
        let env = |k: &str| std::env::var(k).ok();
        crate::settingswin::restore_when_the_window_ends(env);
        let path = settings::default_config_path(env);
        let Some(theme) = self.inputs.live.theme().cloned() else {
            log::error("settings-rejected", &[("path", &path.display().to_string()), ("error", "the theme of this run is not loaded"), ("kept", "last good")]);
            return;
        };
        let cwd = std::env::current_dir().unwrap_or_else(|_| "/".into());
        let desktop = DesktopDirs::from_env(env);
        let Some(reload) = self.settings_reload.as_mut() else {
            // no channel into the loop (its source failed at start): the reading happens here
            let result = read(&path, &theme, &desktop, cwd);
            return self.apply_reading(result, &path);
        };
        reload.started += 1;
        let generation = reload.started;
        let tx = reload.tx.clone();
        let (path_bg, desktop_bg) = (path.clone(), DesktopDirs { dirs: desktop.dirs.clone() });
        let spawned = std::thread::Builder::new().name("settings-reload".into()).spawn(move || {
            let result = read(&path_bg, &theme, &desktop_bg, cwd);
            let _ = tx.send(ReloadMsg { generation, path: path_bg, result });
        });
        if let Err(e) = spawned {
            log::error("source-failed", &[("source", "settings-reload-thread"), ("error", &e.to_string())]);
        }
    }

    /// What a reading of `panel.json` ends in: the rebuild for a good one, a log line and the last good state for a bad one.
    fn apply_reading(&mut self, result: Result<watch::Loaded, String>, path: &Path) {
        match result {
            Ok(loaded) => self.apply_settings(loaded, path),
            Err(e) => log::error("settings-rejected", &[("path", &path.display().to_string()), ("error", &e), ("kept", "last good")]),
        }
    }

    /// The one rebuild path for a good reading.
    pub(crate) fn apply_settings(&mut self, loaded: watch::Loaded, path: &Path) {
        let applied = watch::apply(&mut self.inputs, loaded);
        if !applied.any() {
            log::info("settings-unchanged", &[("path", &path.display().to_string())]);
            return;
        }
        self.actions.retarget(&self.inputs.items);
        let pins = crate::items::scene::inline_ids(&self.inputs.items);
        self.tray.set_pinned(&pins);
        if let Some(handle) = self.loop_handle.clone() {
            sources::sync_commands(&handle, self);
            sources::ensure_keyboard(&handle, self);
        }
        self.each_panel(|p, env| p.settings_changed(env));
        // the dock reads its own settings (`by_screen`) when its rows are computed: without this they waited for the next window event
        self.dock_changed();
        self.weather_sky_setting();
        self.sync_timers();
        let items = self.inputs.items.iter().filter(|i| i.visible).map(|i| i.key.as_str()).collect::<Vec<_>>().join(",");
        log::info(
            "settings-applied",
            &[("items_changed", &applied.items_changed.to_string()), ("looks_changed", &applied.looks_changed.to_string()), ("visible", &items)],
        );
        // the clock menu draws in the clock's look: an open one is painted again
        self.own_menus.time.set_look(&self.inputs.live);
        if self.own_menus.kind() == Some(super::own_menu::MenuKind::Time) {
            self.own_menu_paint();
        }
    }
}
