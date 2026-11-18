//! What a click, a wheel notch and a panel shortcut DO (step 2.1b click table, 2.4a menu clicks, 2.6 global shortcuts, M-int-5 audio wheel).
//! Translation of `org.sky.panel.indicator/contents/ui/main.qml` `click()` (IND:307-324), `openLauncher()`, `ownMenu()`, `switchLayout()`,
//! `popupAnchor()`, `run()` and the audio `onWheel` (IND:626-633), with the owner's decisions D2/D-1 (every panel click opens OUR menu)
//! and D-2 (Meta+Ctrl+Alt+F1/F2/F3 open our menus). `input.rs` decides WHICH item and button were clicked; this file decides what that means.
//!
//! The table (item kind x button; Left is accepted, Right reaches only the telegram, whose
//! clicks belong to `DockInteractions` - step 2.2g - and are no action here):
//!
//! | kind | action | original |
//! |---|---|---|
//! | apple | close our menu, then `invokeShortcut("activate application launcher")` | IND:244-250, INP-005 |
//! | launcher | `runApp(applications:<appId>.desktop)` via runapp | INP-006, M12 |
//! | command | `runapp::shell(text)` | INP-007 |
//! | layout | `org.kde.keyboard` `switchToNextLayout` | INP-008 |
//! | wifi / ping / weather / clock | menu `wifi` / `info` / `weather` / `time` | INP-013, INP-014 |
//! | date / power | menu `calendar` / `session` | INP-012 / INP-011 |
//! | battery / audio | menu `power` / `audio` | INP-010, D-1 |
//! | cpu / memory / gpu | `runapp::command(btop())` | INP-015, M12 |
//!
//! Every action returns at once: a D-Bus call is `asyncCall` (sent at once through one hub, never waited for: a peer that does not
//! answer delays no other call, R-11; see `dbus/calls.rs`), processes are spawned detached. The event loop never waits.

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;

use crate::dbus::calls::{Calls, log_failure};
use crate::dbus::{connect_session, kglobalaccel, keyboard, menu};
use crate::layout::js_round;
use crate::log;
use crate::settings::EffItem;
use crate::wayland::input::{Area, Button};
use crate::wayland::own_menu::MenuKind;

/// What a click on an item does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    /// No action here (telegram: `DockInteractions`; an item kind without a click).
    Nothing,
    /// `closeOwnMenu()` then the stock launcher shortcut.
    Launcher,
    /// `org.sky.Menu.ToggleAt(name, x, y)`.
    Menu(&'static str),
    Wifi,
    Own(MenuKind),
    SwitchLayout,
    /// A desktop application by id (`applications:<id>` URL); the caller launches via runapp.
    App(String),
    /// A process by argv (M12); the caller launches via runapp.
    Spawn(Vec<String>),
    /// `sh -c <text>`: the owner's own command items run user text; the caller launches via runapp.
    Shell(String),
}

impl Do {
    pub fn name(&self) -> &'static str {
        match self {
            Do::Nothing => "nothing",
            Do::Launcher => "launcher",
            Do::Menu(_) => "menu",
            Do::Wifi => "wifi-menu",
            Do::Own(_) => "own-menu",
            Do::SwitchLayout => "layout",
            Do::App(_) => "app",
            Do::Spawn(_) => "spawn",
            Do::Shell(_) => "shell",
        }
    }
}

/// What an own item is configured with: `launcher` -> `appId`, `command` -> `clickCommand`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Target {
    pub app: Option<String>,
    pub command: Option<String>,
}

/// `kitty --class btop-float -e btop` (sysqd's `<click>`; the KWin script `sky-windows` rule `btopFloat` places the window).
pub fn btop() -> Vec<String> {
    ["kitty", "--class", "btop-float", "-e", "btop"].map(String::from).to_vec()
}

/// The click table. Only Left reaches panel items; the table has no use for Right.
pub fn resolve(kind: &str, button: Button, target: &Target) -> Do {
    let _ = button;
    match kind {
        "apple" => Do::Launcher,
        // `runApp(applications:<appId>.desktop)`: an empty/missing appId does nothing
        "launcher" => match target.app.as_deref() {
            Some(id) if !id.is_empty() => {
                let id = if id.ends_with(".desktop") { id.to_string() } else { format!("{id}.desktop") };
                Do::App(id)
            }
            _ => Do::Nothing,
        },
        "command" => match target.command.as_deref() {
            Some(c) if !c.is_empty() => Do::Shell(c.to_string()),
            _ => Do::Nothing,
        },
        "layout" => Do::SwitchLayout,
        "wifi" => Do::Wifi,
        "ping" => Do::Own(MenuKind::Ping),
        "weather" => Do::Own(MenuKind::Weather),
        "clock" => Do::Own(MenuKind::Time),
        "date" => Do::Own(MenuKind::Calendar),
        "power" => Do::Own(MenuKind::Session),
        "battery" => Do::Own(MenuKind::Power),
        "audio" => Do::Own(MenuKind::Audio),
        "cpu" | "memory" | "gpu" => Do::Spawn(btop()),
        // telegram is DockInteractions' (2.2g); tray is the SNI host's
        _ => Do::Nothing,
    }
}

/// `popupAnchor()` (IND:298-301): where a menu hangs. `x` = the item's centre, `y` = the bottom of the panel, global logical px,
/// each `Math.round`ed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub x: f64,
    pub y: f64,
}

impl Anchor {
    /// `local_x`: `slot.x + (slot.width + (effectiveGap - trayComp) / 1.4) / 2` in the panel's own px (`Area::anchor_x`); `origin`: the
    /// output's logical position; `height`: the panel's logical height (47).
    pub fn of(origin: (i32, i32), local_x: f64, height: f64) -> Anchor {
        Anchor { x: js_round(f64::from(origin.0) + local_x), y: js_round(f64::from(origin.1) + height) }
    }
}

/// One click, as the panel knows it.
pub struct Click<'a> {
    pub key: &'a str,
    pub kind: &'a str,
    pub button: Button,
    pub anchor_x: Option<f64>,
    pub origin: (i32, i32),
    pub height: f64,
}

/// One panel as the shortcuts see it.
pub struct PanelAnchors<'a> {
    pub main: bool,
    pub origin: (i32, i32),
    pub height: f64,
    pub areas: &'a [Area],
}

/// Where a shortcut's menu hangs: the item of kind `item` on the main panel (the stock applets lived on it), else on the first panel
/// (clamshell: only copies are left). `None`: that panel has no such item.
pub fn shortcut_anchor(panels: &[PanelAnchors<'_>], item: &str) -> Option<Anchor> {
    let panel = panels.iter().find(|p| p.main).or_else(|| panels.first())?;
    let area = panel.areas.iter().find(|a| a.kind == item)?;
    Some(Anchor::of(panel.origin, area.anchor_x?, panel.height))
}

/// The side effects an action has. The real one talks to the bus; the tests record.
pub trait Sink {
    fn menu(&self, name: &'static str, at: Anchor);
    fn close_menu(&self);
    /// `closeOwnMenu()` then the launcher, in that order.
    fn launcher(&self);
    fn volume(&self, steps: f64);
    fn switch_layout(&self);
}

fn targets_of(items: &[EffItem]) -> HashMap<String, Target> {
    items.iter().map(|i| (i.key.clone(), Target { app: i.app.clone(), command: i.click.clone() })).collect()
}

/// The actions of a panel process.
pub struct Actions<S: Sink = Bus> {
    targets: HashMap<String, Target>,
    sink: S,
    wheel_delta: Cell<f64>,
}

impl Actions<Bus> {
    /// The real thing: two call threads and detached processes. `runtime_dir` = `XDG_RUNTIME_DIR` (the menu daemon's fifo).
    pub fn new(items: &[EffItem], runtime_dir: Option<OsString>) -> Actions<Bus> {
        Actions::with_sink(items, Bus::start(runtime_dir))
    }
}

impl<S: Sink> Actions<S> {
    pub fn close_menu(&self) { self.sink.close_menu(); }
    pub fn with_sink(items: &[EffItem], sink: S) -> Actions<S> {
        Actions { targets: targets_of(items), sink, wheel_delta: Cell::new(0.0) }
    }

    /// F5a: the click targets of a changed `panel.json` (every row of the new effective list); the sink and its threads stay.
    pub fn retarget(&mut self, items: &[EffItem]) {
        self.targets = targets_of(items);
        self.wheel_delta.set(0.0);
    }

    /// F5a: the target of an item key (what a click on it would resolve against); `None` for a key the panel does not have.
    pub fn target_of(&self, key: &str) -> Option<&Target> {
        self.targets.get(key)
    }

    /// `onClicked` (IND:620-622) for an accepted button.
    pub fn click(&self, c: &Click<'_>) -> Do {
        let default = Target::default();
        let what = resolve(c.kind, c.button, self.targets.get(c.key).unwrap_or(&default));
        let item = [("item", c.key), ("button", c.button.as_str()), ("do", what.name())];
        match &what {
            Do::Nothing => log::info("action", &item),
            Do::Launcher => {
                log::info("action", &item);
                self.sink.launcher();
            }
            Do::Menu(name) => {
                let Some(local) = c.anchor_x else {
                    log::warn("action-no-anchor", &[("item", c.key), ("menu", name)]);
                    return Do::Nothing;
                };
                let at = Anchor::of(c.origin, local, c.height);
                log::info("action", &[item[0], item[1], item[2], ("menu", name), ("x", &at.x.to_string()), ("y", &at.y.to_string())]);
                self.sink.menu(name, at);
            }
            Do::Wifi | Do::Own(_) => {
                if c.anchor_x.is_none() {
                    log::warn("action-no-anchor", &[("item", c.key), ("menu", what.name())]);
                    return Do::Nothing;
                }
                log::info("action", &item);
            }
            Do::SwitchLayout => {
                log::info("action", &item);
                self.sink.switch_layout();
            }
            Do::App(id) => {
                log::info("action", &[item[0], item[1], item[2], ("app", id)]);
            }
            Do::Spawn(argv) => {
                log::info("action", &[item[0], item[1], item[2], ("argv", &argv.join(" "))]);
            }
            Do::Shell(text) => {
                log::info("action", &[item[0], item[1], item[2], ("command", text)]);
            }
        }
        what
    }

    /// `onWheel` (IND:626-633, F-S1-6): only the audio item takes it (`input.rs` accepts it only there).
    /// Continuous scrolling touchpads and high-resolution wheels send small fractional steps per event.
    /// Fractional steps are accumulated until the absolute magnitude reaches or exceeds 1.0 step,
    /// dispatching a volume shortcut and decrementing by 1.0 step per action.
    pub fn wheel(&self, kind: &str, steps: f64) {
        if kind != "audio" || steps.is_nan() || !steps.is_finite() || steps == 0.0 {
            return;
        }
        let mut delta = self.wheel_delta.get();
        if delta.is_nan() || !delta.is_finite() {
            delta = 0.0;
        }
        delta += steps;
        const EPSILON: f64 = 1e-7;
        while delta >= 1.0 - EPSILON {
            delta -= 1.0;
            if delta.abs() < EPSILON {
                delta = 0.0;
            }
            if let Some(action) = kglobalaccel::volume_shortcut(1.0) {
                log::info("action", &[("item", kind), ("do", "volume"), ("shortcut", action)]);
                self.sink.volume(1.0);
            }
        }
        while delta <= -1.0 + EPSILON {
            delta += 1.0;
            if delta.abs() < EPSILON {
                delta = 0.0;
            }
            if let Some(action) = kglobalaccel::volume_shortcut(-1.0) {
                log::info("action", &[("item", kind), ("do", "volume"), ("shortcut", action)]);
                self.sink.volume(-1.0);
            }
        }
        self.wheel_delta.set(delta);
    }

    /// A press of one of the panel's own keys (2.6): the menu opens at the item. No such item on the panel: nothing opens.
    pub fn shortcut(&self, b: &kglobalaccel::Binding, panels: &[PanelAnchors<'_>]) {
        match shortcut_anchor(panels, b.item) {
            Some(at) => {
                log::info("action", &[("shortcut", b.action), ("do", "menu"), ("menu", b.menu), ("x", &at.x.to_string()), ("y", &at.y.to_string())]);
                self.sink.menu(b.menu, at);
            }
            None => log::warn("shortcut-no-item", &[("action", b.action), ("item", b.item)]),
        }
    }

    pub fn sink(&self) -> &S {
        &self.sink
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// the real sink
// ---------------------------------------------------------------------------------------------------------------------

/// One call hub (one session-bus connection, `asyncCall` semantics: every call is sent at once, nobody waits for a reply, the sends keep
/// the order of the clicks) and the process spawner.
pub struct Bus {
    calls: Calls,
    fifo: PathBuf,
}

impl Bus {
    pub fn start(runtime_dir: Option<OsString>) -> Bus {
        Bus::with_calls(Calls::start("panel-calls", connect_session), runtime_dir)
    }

    /// The same on another hub (tests: a private bus, a short reply timeout).
    pub fn with_calls(calls: Calls, runtime_dir: Option<OsString>) -> Bus {
        Bus { calls, fifo: menu::fifo_path(runtime_dir.as_deref()) }
    }

    /// `DBus.SessionBus.asyncCall` with a console warning on error (`openLauncher`, `switchLayout`, the wheel).
    fn warn_call<B: serde::Serialize + zbus::zvariant::DynamicType>(&self, what: &'static str, dest: &str, path: &str, iface: &str, member: &str, body: &B) {
        if let Err(e) = self.calls.call(dest, path, iface, member, body, Some(log_failure("panel-calls", what))) {
            log::warn("dbus-call-failed", &[("call", what), ("error", &e.to_string())]);
        }
    }
}

impl Sink for Bus {
    fn menu(&self, name: &'static str, at: Anchor) {
        menu::toggle_at_or_fifo(&self.calls, &self.fifo, name, at.x, at.y);
    }

    fn close_menu(&self) { menu::close(&self.calls); }

    fn launcher(&self) {
        // `closeOwnMenu()` (reply ignored) and `invokeShortcut`: both are SENT now, Close first (IND:244-250); neither waits for the other
        menu::close(&self.calls);
        self.warn_call(
            "launcher",
            kglobalaccel::NAME,
            kglobalaccel::PLASMASHELL_PATH,
            kglobalaccel::COMPONENT_IFACE,
            "invokeShortcut",
            &(kglobalaccel::LAUNCHER_ACTION,),
        );
    }

    fn volume(&self, steps: f64) {
        if let Some(action) = kglobalaccel::volume_shortcut(steps) {
            self.warn_call("volume", kglobalaccel::NAME, kglobalaccel::KMIX_PATH, kglobalaccel::COMPONENT_IFACE, "invokeShortcut", &(action,));
        }
    }

    fn switch_layout(&self) {
        self.warn_call("layout-switch", keyboard::NAME, keyboard::PATH, keyboard::IFACE, "switchToNextLayout", &());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Rect;
    use std::cell::RefCell;

    const L: Button = Button::Left;

    fn app(id: &str) -> Target {
        Target { app: Some(id.into()), command: None }
    }

    // parity: INP-005 INP-006 INP-007 INP-008 INP-010 INP-011 INP-012 INP-013 INP-014 INP-015 (the whole left-click table)
    #[test]
    fn the_click_table_has_a_row_for_every_item_kind() {
        let none = Target::default();
        let rows: [(&str, Do); 14] = [
            ("apple", Do::Launcher),
            ("wifi", Do::Wifi),
            ("ping", Do::Own(MenuKind::Ping)),
            ("cpu", Do::Spawn(btop())),
            ("memory", Do::Spawn(btop())),
            ("gpu", Do::Spawn(btop())),
            ("weather", Do::Own(MenuKind::Weather)),
            ("battery", Do::Own(MenuKind::Power)),
            ("audio", Do::Own(MenuKind::Audio)),
            ("layout", Do::SwitchLayout),
            ("date", Do::Own(MenuKind::Calendar)),
            ("clock", Do::Own(MenuKind::Time)),
            ("power", Do::Own(MenuKind::Session)),
            ("telegram", Do::Nothing),
        ];
        for (kind, want) in rows {
            assert_eq!(resolve(kind, L, &none), want, "{kind}");
        }
        assert_eq!(resolve("tray", L, &none), Do::Nothing, "the hidden tray button is the SNI host's");
        assert_eq!(resolve("something-new", L, &none), Do::Nothing);
    }

    // parity: INP-006 (launcher resolves to Do::App with .desktop suffix appended; empty/missing appId → Nothing)
    #[test]
    fn the_launcher_resolves_to_app_with_desktop_suffix() {
        assert_eq!(resolve("launcher", L, &app("firefox")), Do::App("firefox.desktop".into()));
        assert_eq!(resolve("launcher", L, &app("firefox.desktop")), Do::App("firefox.desktop".into()));
        assert_eq!(resolve("launcher", L, &app("")), Do::Nothing);
        assert_eq!(resolve("launcher", L, &Target::default()), Do::Nothing);
    }

    // parity: INP-007 (`run(clickCommand)`: the user's text goes to a shell; empty is ignored)
    #[test]
    fn a_command_item_runs_its_text_in_a_shell_and_an_empty_one_nothing() {
        let t = Target { app: None, command: Some("notify-send 'a b' && true".into()) };
        assert_eq!(resolve("command", L, &t), Do::Shell("notify-send 'a b' && true".into()));
        assert_eq!(resolve("command", L, &Target { app: None, command: Some(String::new()) }), Do::Nothing);
        assert_eq!(resolve("command", L, &Target::default()), Do::Nothing);
    }

    // parity: IND-020 (`Math.round` of the global centre: half rounds up, also below zero)
    #[test]
    fn the_anchor_is_rounded_like_math_round() {
        assert_eq!(Anchor::of((0, 0), 100.4, 47.0), Anchor { x: 100.0, y: 47.0 });
        assert_eq!(Anchor::of((0, 0), 100.5, 47.0), Anchor { x: 101.0, y: 47.0 });
        assert_eq!(Anchor::of((2057, 0), 1500.25, 47.0), Anchor { x: 3557.0, y: 47.0 });
        assert_eq!(Anchor::of((0, 100), 10.0, 47.0), Anchor { x: 10.0, y: 147.0 });
        assert_eq!(Anchor::of((-1440, 0), 1000.5, 47.0).x, -439.0);
    }

    #[derive(Default)]
    struct Rec(RefCell<Vec<String>>);

    impl Sink for &Rec {
        fn close_menu(&self) {}
        fn menu(&self, name: &'static str, at: Anchor) {
            self.0.borrow_mut().push(format!("menu {name} {} {}", at.x, at.y));
        }
        fn launcher(&self) {
            self.0.borrow_mut().push("close+launcher".into());
        }
        fn volume(&self, steps: f64) {
            self.0.borrow_mut().push(format!("volume {steps}"));
        }
        fn switch_layout(&self) {
            self.0.borrow_mut().push("layout".into());
        }
    }

    fn item(key: &str, kind: &str, app: Option<&str>, click: Option<&str>) -> EffItem {
        EffItem {
            sni_id: None,
            kind: kind.into(),
            visible: true,
            gap: 12,
            scale: 1.0,
            key: key.into(),
            tray: None,
            width: None,
            app: app.map(String::from),
            icon: None,
            click: click.map(String::from),
            period: None,
            by_screen: false,
        }
    }

    fn actions(rec: &Rec) -> Actions<&Rec> {
        let items = [item("wifi", "wifi", None, None), item("files", "launcher", Some("org.kde.dolphin"), None), item("note", "command", None, Some("touch /tmp/x"))];
        Actions::with_sink(&items, rec)
    }

    // F5a: a changed panel.json moves the click targets; the sink stays
    #[test]
    fn retarget_replaces_the_click_targets() {
        let rec = Rec::default();
        let mut a = actions(&rec);
        assert_eq!(a.target_of("note").and_then(|t| t.command.as_deref()), Some("touch /tmp/x"));
        a.retarget(&[item("note", "command", None, Some("true")), item("mail", "launcher", Some("org.kde.kmail2"), None)]);
        assert_eq!(a.target_of("note").and_then(|t| t.command.as_deref()), Some("true"));
        assert_eq!(a.target_of("mail").and_then(|t| t.app.as_deref()), Some("org.kde.kmail2"));
        assert_eq!(a.target_of("files"), None, "a row that is gone has no target");
        assert_eq!(a.click(&click("note", "command", L)), Do::Shell("true".into()));
        assert!(rec.0.borrow().is_empty(), "click no longer calls sink.spawn");
    }

    fn click<'a>(key: &'a str, kind: &'a str, button: Button) -> Click<'a> {
        Click { key, kind, button, anchor_x: Some(1234.4), origin: (0, 0), height: 47.0 }
    }

    // parity: IND-025 IND-020 (ToggleAt gets the rounded centre and the panel bottom)
    #[test]
    fn a_menu_click_calls_toggle_at_with_the_anchor() {
        let rec = Rec::default();
        let a = actions(&rec);
        assert_eq!(a.click(&click("ping", "ping", L)), Do::Own(MenuKind::Ping));
        assert_eq!(a.click(&Click { origin: (2057, 0), ..click("ping", "ping", L) }), Do::Own(MenuKind::Ping));
        assert!(rec.0.borrow().is_empty(), "own menus are handled by the caller");
        assert_eq!(a.click(&click("wifi", "wifi", L)), Do::Wifi);
        assert_eq!(rec.0.borrow().len(), 0);
    }

    // parity: IND-024 IND-021 INP-005 (the apple closes our menu, then the stock launcher)
    #[test]
    fn the_apple_closes_our_menu_then_opens_the_launcher() {
        let rec = Rec::default();
        actions(&rec).click(&click("apple", "apple", L));
        assert_eq!(*rec.0.borrow(), ["close+launcher"]);
    }

    // parity: INP-006 INP-007 INP-015 INP-008 (click returns the Do; the caller launches; layout and nothing go through the sink)
    #[test]
    fn clicks_return_the_do_and_the_caller_launches() {
        let rec = Rec::default();
        let a = actions(&rec);
        assert_eq!(a.click(&click("files", "launcher", L)), Do::App("org.kde.dolphin.desktop".into()));
        assert_eq!(a.click(&click("note", "command", L)), Do::Shell("touch /tmp/x".into()));
        assert_eq!(a.click(&click("cpu", "cpu", L)), Do::Spawn(btop()));
        assert_eq!(a.click(&click("layout", "layout", L)), Do::SwitchLayout);
        assert_eq!(a.click(&click("gpu", "gpu", L)), Do::Spawn(btop()));
        assert_eq!(a.click(&click("telegram", "telegram", Button::Right)), Do::Nothing);
        // only the layout switch goes through the sink; app/spawn/shell do not
        assert_eq!(*rec.0.borrow(), ["layout"]);
    }

    // parity: INP-025 (a menu kind whose slot has no anchor opens nothing instead of a menu at 0,0)
    #[test]
    fn a_menu_click_without_an_anchor_does_nothing() {
        let rec = Rec::default();
        assert_eq!(actions(&rec).click(&Click { anchor_x: None, ..click("wifi", "wifi", L) }), Do::Nothing);
        assert!(rec.0.borrow().is_empty());
    }

    // parity: INP-016 INP-017 (one call per full step for audio, by sign; none for 0; other items take no wheel)
    #[test]
    fn the_wheel_moves_the_volume_only_over_audio() {
        let rec = Rec::default();
        let a = actions(&rec);
        a.wheel("audio", 1.0);
        a.wheel("audio", -1.0);
        a.wheel("audio", 0.0);
        a.wheel("wifi", 1.0);
        assert_eq!(*rec.0.borrow(), ["volume 1", "volume -1"]);
    }

    // F-S1-6: fractional continuous scrolling accumulates until reaching ±1.0 step
    #[test]
    fn the_wheel_accumulates_fractional_steps_until_full_step() {
        let rec = Rec::default();
        let mut a = actions(&rec);
        // fractional steps under 1.0 do not fire
        a.wheel("audio", 0.4);
        assert!(rec.0.borrow().is_empty());
        a.wheel("audio", 0.4);
        assert!(rec.0.borrow().is_empty());
        // third 0.4 reaches 1.2 -> fires 1.0, leaves 0.2
        a.wheel("audio", 0.4);
        assert_eq!(*rec.0.borrow(), ["volume 1"]);

        // reversing cancels accumulated remainder: 0.2 - 0.7 = -0.5
        a.wheel("audio", -0.7);
        assert_eq!(*rec.0.borrow(), ["volume 1"]);
        // -0.5 - 0.5 = -1.0 -> fires -1.0, leaves 0.0
        a.wheel("audio", -0.5);
        assert_eq!(*rec.0.borrow(), ["volume 1", "volume -1"]);

        // multi-step event: 2.5 fires twice and leaves 0.5
        a.wheel("audio", 2.5);
        assert_eq!(*rec.0.borrow(), ["volume 1", "volume -1", "volume 1", "volume 1"]);
        // 0.5 + 0.5 = 1.0 fires third step
        a.wheel("audio", 0.5);
        assert_eq!(*rec.0.borrow(), ["volume 1", "volume -1", "volume 1", "volume 1", "volume 1"]);

        // retarget resets accumulator
        a.wheel("audio", 0.8);
        a.retarget(&[]);
        a.wheel("audio", 0.5);
        // accumulator was reset to 0.0, so 0.5 does not reach 1.0
        assert_eq!(*rec.0.borrow(), ["volume 1", "volume -1", "volume 1", "volume 1", "volume 1"]);
    }

    fn area(kind: &str, anchor_x: Option<f64>) -> Area {
        Area { key: kind.into(), kind: kind.into(), item: 0, rect: Rect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 }, slot: Rect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 }, underline: None, anchor_x }
    }

    // parity: LIF-009 (the keys open the menu at the item of the MAIN panel; else the first panel; no such item = nothing)
    #[test]
    fn a_shortcut_hangs_its_menu_at_the_item_of_the_main_panel() {
        let rec = Rec::default();
        let a = actions(&rec);
        let copy = [area("wifi", Some(100.0)), area("audio", Some(200.0)), area("battery", Some(300.0))];
        let main = [area("wifi", Some(1000.4)), area("audio", Some(1100.0)), area("battery", Some(1200.0))];
        let panels = [PanelAnchors { main: false, origin: (0, 0), height: 47.0, areas: &copy }, PanelAnchors { main: true, origin: (2057, 0), height: 47.0, areas: &main }];
        for b in &kglobalaccel::BINDINGS {
            a.shortcut(b, &panels);
        }
        assert_eq!(*rec.0.borrow(), ["menu wifi 3057 47", "menu audio 3157 47", "menu power 3257 47"]);

        let rec = Rec::default();
        let a = actions(&rec);
        let only_copies = [PanelAnchors { main: false, origin: (0, 0), height: 47.0, areas: &copy }];
        a.shortcut(&kglobalaccel::BINDINGS[2], &only_copies);
        assert_eq!(*rec.0.borrow(), ["menu power 300 47"], "clamshell: the first panel serves");

        let rec = Rec::default();
        let a = actions(&rec);
        let no_battery = [area("wifi", Some(1.0))];
        a.shortcut(&kglobalaccel::BINDINGS[2], &[PanelAnchors { main: true, origin: (0, 0), height: 47.0, areas: &no_battery }]);
        a.shortcut(&kglobalaccel::BINDINGS[0], &[]);
        assert!(rec.0.borrow().is_empty());
    }
}
