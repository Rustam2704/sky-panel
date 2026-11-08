//! F5a (review R-2): the Wayland side of the `panel.json` reload. The watch, the debounce and the reading are in `settings::watch`;
//! this is what the app does with a good reading: the effective rows and every look (`settings::watch::apply`), the click targets, the
//! command hub (`PanelLive.sync`, sky-genmond:912-926), the keyboard worker when a layout item appeared, then every panel lays its scene
//! out again and draws it whole. The layer surfaces are not touched.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use calloop::channel::{self, Channel, Sender};
use calloop::LoopHandle;

use super::app::App;
use super::sources;
use crate::log;
use crate::settings::watch;
use crate::settings::{self, DesktopDirs, Env, SystemFcMatch};

struct ReloadMsg {
    generation: u64,
    path: PathBuf,
    result: Result<watch::Loaded, String>,
}

static RELOAD_TX: Mutex<Option<Sender<ReloadMsg>>> = Mutex::new(None);
static RELOAD_GEN: AtomicU64 = AtomicU64::new(0);
static APPLIED_GEN: AtomicU64 = AtomicU64::new(0);

/// Watch `panel.json` (the directory of it) in the loop; without the watch the panel keeps working with what it read at start.
pub fn start(handle: &LoopHandle<'static, App>, env: &dyn Fn(&str) -> Option<String>) {
    let path = settings::default_config_path(env);

    let (tx, rx): (_, Channel<ReloadMsg>) = channel::channel();
    match handle.insert_source(rx, |event, _, app: &mut App| {
        if let channel::Event::Msg(msg) = event
            && msg.generation >= APPLIED_GEN.load(Ordering::Relaxed)
        {
            APPLIED_GEN.store(msg.generation, Ordering::Relaxed);
            match msg.result {
                Ok(loaded) => app.apply_settings(loaded, &msg.path),
                Err(e) => {
                    log::error("settings-rejected", &[("path", &msg.path.display().to_string()), ("error", &e), ("kept", "last good")]);
                }
            }
        }
    }) {
        Ok(_) => {
            if let Ok(mut lock) = RELOAD_TX.lock() {
                *lock = Some(tx);
            }
        }
        Err(e) => {
            log::error("source-failed", &[("source", "settings-reload-channel"), ("error", &e.to_string())]);
        }
    }

    if let Err(e) = watch::watch::<App>(handle, &path, |app| &mut app.sources.settings, App::settings_changed) {
        log::error("source-failed", &[("source", "settings-watch"), ("path", &path.display().to_string()), ("error", &e.to_string())]);
    }
}

impl App {
    /// The 300 ms timer after a change of `panel.json` fired: offload reading, validation,
    /// and font resolution to a background worker so the UI thread is never frozen by synchronous subprocesses.
    pub(crate) fn settings_changed(&mut self) {
        let env = |k: &str| std::env::var(k).ok();
        let path = settings::default_config_path(env);
        let Some(theme) = self.inputs.live.theme().cloned() else {
            log::error("settings-rejected", &[("path", &path.display().to_string()), ("error", "the theme of this run is not loaded"), ("kept", "last good")]);
            return;
        };
        let cwd = std::env::current_dir().unwrap_or_else(|_| "/".into());
        let desktop = DesktopDirs::from_env(env);

        let tx = RELOAD_TX.lock().ok().and_then(|g| g.clone());
        if let Some(tx) = tx {
            let generation = RELOAD_GEN.fetch_add(1, Ordering::Relaxed) + 1;
            let path_clone = path.clone();
            let theme_bg = theme.clone();
            let desktop_bg = DesktopDirs { dirs: desktop.dirs.clone() };
            let cwd_bg = cwd.clone();
            let spawned = std::thread::Builder::new()
                .name("settings-reload".into())
                .spawn(move || {
                    let loader = Env { fc: &SystemFcMatch, cwd: cwd_bg };
                    let result = watch::read(&path_clone, &theme_bg, &desktop_bg, &loader);
                    let _ = tx.send(ReloadMsg { generation, path: path_clone, result });
                });
            if let Err(e) = spawned {
                log::error("source-failed", &[("source", "settings-reload-thread"), ("error", &e.to_string())]);
                let loader = Env { fc: &SystemFcMatch, cwd };
                let loaded = match watch::read(&path, &theme, &desktop, &loader) {
                    Ok(l) => l,
                    Err(e) => {
                        log::error("settings-rejected", &[("path", &path.display().to_string()), ("error", &e), ("kept", "last good")]);
                        return;
                    }
                };
                self.apply_settings(loaded, &path);
            }
        } else {
            let loader = Env { fc: &SystemFcMatch, cwd };
            let loaded = match watch::read(&path, &theme, &desktop, &loader) {
                Ok(l) => l,
                Err(e) => {
                    log::error("settings-rejected", &[("path", &path.display().to_string()), ("error", &e), ("kept", "last good")]);
                    return;
                }
            };
            self.apply_settings(loaded, &path);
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
        if let Some(handle) = self.loop_handle.clone() {
            sources::sync_commands(&handle, self);
            sources::ensure_keyboard(&handle, self);
        }
        self.each_panel(|p, env| p.settings_changed(env));
        self.sync_timers();
        let items = self.inputs.items.iter().filter(|i| i.visible).map(|i| i.key.as_str()).collect::<Vec<_>>().join(",");
        log::info(
            "settings-applied",
            &[("items_changed", &applied.items_changed.to_string()), ("looks_changed", &applied.looks_changed.to_string()), ("visible", &items)],
        );
    }
}
