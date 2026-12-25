//! What a click, a wheel notch and a panel shortcut DO (step 2.1b click table, 2.4a menu clicks, 2.6 global shortcuts, M-int-5 audio wheel).
//! Translation of `org.sky.panel.indicator/contents/ui/main.qml` `click()` (IND:307-324), `openLauncher()`, `switchLayout()`,
//! `run()` and the audio `onWheel` (IND:626-633), with the owner's decisions D2/D-1 (every panel click opens OUR menu)
//! and D-2 (Meta+Ctrl+Alt+F1/F2/F3 open our menus). `input.rs` decides WHICH item and button were clicked; this file decides what that means.
//!
//! The table (item kind x button; Left is accepted, Right reaches only the telegram, whose
//! clicks belong to `DockInteractions` - step 2.2g - and are no action here):
//!
//! | kind | action | original |
//! |---|---|---|
//! | apple | `invokeShortcut("activate application launcher")` | IND:244-250, INP-005 |
//! | launcher | `runApp(applications:<appId>.desktop)` via runapp | INP-006, M12 |
//! | command | `runapp::shell(text)` | INP-007 |
//! | layout | the language menu; the wheel: `org.kde.keyboard` `switchToNextLayout` / `switchToPreviousLayout` | INP-008 |
//! | wifi | the panel's network menu window | INP-013 |
//! | ping / weather / clock / date / power / battery / audio | the panel's own menu window of that kind | INP-010..INP-014, D-1 |
//! | cpu / memory / gpu | `runapp::command(btop())` | INP-015, M12 |
//!
//! Every action returns at once: a D-Bus call is `asyncCall` (sent at once through one hub, never waited for: a peer that does not
//! answer delays no other call, R-11; see `dbus/calls.rs`), processes are spawned detached. The event loop never waits.

use std::cell::Cell;
use std::collections::HashMap;

use crate::dbus::calls::{Calls, log_failure};
use crate::dbus::{connect_session, kglobalaccel, keyboard};
use crate::log;
use crate::settings::EffItem;
use crate::wayland::input::Button;
use crate::wayland::own_menu::MenuKind;

/// What a click on an item does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    /// No action here (telegram: `DockInteractions`; an item kind without a click).
    Nothing,
    /// The stock launcher shortcut.
    Launcher,
    Wifi,
    Own(MenuKind),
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
            Do::Wifi => "wifi-menu",
            Do::Own(_) => "own-menu",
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
        "layout" => Do::Own(MenuKind::Language),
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

/// One click, as the panel knows it.
pub struct Click<'a> {
    pub key: &'a str,
    pub kind: &'a str,
    pub button: Button,
    pub anchor_x: Option<f64>,
}

/// The side effects an action has. The real one talks to the bus; the tests record.
pub trait Sink {
    /// The stock launcher.
    fn launcher(&self);
    fn volume(&self, steps: f64);
    /// The layout after (`next`) or before the one in force.
    fn switch_layout(&self, next: bool);
    fn set_layout(&self, index: u32);
}

fn targets_of(items: &[EffItem]) -> HashMap<String, Target> {
    items.iter().map(|i| (i.key.clone(), Target { app: i.app.clone(), command: i.click.clone() })).collect()
}

/// The actions of a panel process.
pub struct Actions<S: Sink = Bus> {
    targets: HashMap<String, Target>,
    sink: S,
    wheel_delta: Cell<f64>,
    /// the wheel over the layout item, its whole notches
    layout_notches: Cell<Notches>,
}

/// Whole notches out of the fractions a touchpad or a fine wheel sends; what is left waits for the next event.
#[derive(Debug, Default)]
pub struct Notches(f64);

impl Notches {
    pub fn take(&mut self, steps: f64) -> i32 {
        const EPSILON: f64 = 1e-7;
        if !steps.is_finite() { return 0; }
        // a turn back starts at once
        if self.0 * steps < 0.0 { self.0 = 0.0; }
        self.0 += steps;
        let whole = (self.0 + EPSILON.copysign(self.0)).trunc();
        self.0 -= whole;
        whole as i32
    }
}

impl Actions<Bus> {
    /// The real thing: two call threads and detached processes.
    pub fn new(items: &[EffItem]) -> Actions<Bus> {
        Actions::with_sink(items, Bus::start())
    }
}

impl<S: Sink> Actions<S> {
    pub fn with_sink(items: &[EffItem], sink: S) -> Actions<S> {
        Actions { targets: targets_of(items), sink, wheel_delta: Cell::new(0.0), layout_notches: Cell::default() }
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
            Do::Wifi | Do::Own(_) => {
                if c.anchor_x.is_none() {
                    log::warn("action-no-anchor", &[("item", c.key), ("menu", what.name())]);
                    return Do::Nothing;
                }
                log::info("action", &item);
            }
            Do::App(id) => {
                log::info("action", &[item[0], item[1], item[2], ("app", id)]);
            }
            Do::Spawn(argv) => {
                log::info("action", &[item[0], item[1], item[2], ("program", argv.first().map_or("", String::as_str))]);
            }
            // the text of a configured command may hold anything (a token, a path): the journal gets the item only
            Do::Shell(_) => {
                log::info("action", &[item[0], item[1], item[2], ("command", "configured")]);
            }
        }
        what
    }

    /// `onWheel` (IND:626-633, F-S1-6): only the audio item takes it (`input.rs` accepts it only there).
    /// Continuous scrolling touchpads and high-resolution wheels send small fractional steps per event.
    /// Fractional steps are accumulated until the absolute magnitude reaches or exceeds 1.0 step,
    /// dispatching a volume shortcut and decrementing by 1.0 step per action.
    pub fn wheel(&self, kind: &str, steps: f64) {
        if kind == "layout" { return self.wheel_layout(steps); }
        if kind != "audio" || steps.is_nan() || !steps.is_finite() || steps == 0.0 {
            return;
        }
        let mut delta = self.wheel_delta.get();
        if delta.is_nan() || !delta.is_finite() {
            delta = 0.0;
        }
        // one event is one hand movement: a broken device cannot queue thousands of volume steps (20 are the whole range)
        delta = (delta + steps).clamp(-20.0, 20.0);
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

    /// The wheel over the layout item: away from the user the previous layout, towards the user the next one, a layout a notch.
    /// The calls are relative, so notches that come before KWin's answer are not lost.
    fn wheel_layout(&self, steps: f64) {
        let mut notches = self.layout_notches.take();
        let whole = notches.take(steps);
        self.layout_notches.set(notches);
        for _ in 0..whole.unsigned_abs() {
            log::info("action", &[("item", "layout"), ("do", if whole < 0 { "next-layout" } else { "previous-layout" })]);
            self.sink.switch_layout(whole < 0);
        }
    }

    /// The language menu's choice.
    pub fn set_layout(&self, index: u32) {
        log::info("action", &[("item", "layout"), ("do", "set-layout"), ("index", &index.to_string())]);
        self.sink.set_layout(index);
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
}

impl Bus {
    pub fn start() -> Bus {
        Bus::with_calls(Calls::start("panel-calls", connect_session))
    }

    /// The same on another hub (tests: a private bus, a short reply timeout).
    pub fn with_calls(calls: Calls) -> Bus {
        Bus { calls }
    }

    /// `DBus.SessionBus.asyncCall` with a console warning on error (`openLauncher`, `switchLayout`, the wheel).
    fn warn_call<B: serde::Serialize + zbus::zvariant::DynamicType>(&self, what: &'static str, dest: &str, path: &str, iface: &str, member: &str, body: &B) {
        if let Err(e) = self.calls.call(dest, path, iface, member, body, Some(log_failure("panel-calls", what))) {
            log::warn("dbus-call-failed", &[("call", what), ("error", &e.to_string())]);
        }
    }
}

impl Sink for Bus {
    fn launcher(&self) {
        // `invokeShortcut` (IND:244-250), sent now, not waited for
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

    fn switch_layout(&self, next: bool) {
        let member = if next { "switchToNextLayout" } else { "switchToPreviousLayout" };
        self.warn_call("layout-switch", keyboard::NAME, keyboard::PATH, keyboard::IFACE, member, &());
    }

    fn set_layout(&self, index: u32) {
        self.warn_call("layout-set", keyboard::NAME, keyboard::PATH, keyboard::IFACE, "setLayout", &(index,));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
            ("layout", Do::Own(MenuKind::Language)),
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

    #[derive(Default)]
    struct Rec(RefCell<Vec<String>>);

    impl Sink for &Rec {
        fn launcher(&self) {
            self.0.borrow_mut().push("launcher".into());
        }
        fn volume(&self, steps: f64) {
            self.0.borrow_mut().push(format!("volume {steps}"));
        }
        fn switch_layout(&self, next: bool) {
            self.0.borrow_mut().push(if next { "next layout" } else { "previous layout" }.into());
        }
        fn set_layout(&self, index: u32) {
            self.0.borrow_mut().push(format!("layout {index}"));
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
            week_numbers: true,
            menu_icons: Default::default(),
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
        Click { key, kind, button, anchor_x: Some(1234.4) }
    }

    // the menu kinds open the panel's own windows: the caller does it, nothing goes through the sink
    #[test]
    fn a_menu_click_returns_the_own_window_to_open() {
        let rec = Rec::default();
        let a = actions(&rec);
        assert_eq!(a.click(&click("ping", "ping", L)), Do::Own(MenuKind::Ping));
        assert!(rec.0.borrow().is_empty(), "own menus are handled by the caller");
        assert_eq!(a.click(&click("wifi", "wifi", L)), Do::Wifi);
        assert_eq!(rec.0.borrow().len(), 0);
    }

    // parity: INP-005 (the apple opens the stock launcher)
    #[test]
    fn the_apple_opens_the_launcher() {
        let rec = Rec::default();
        actions(&rec).click(&click("apple", "apple", L));
        assert_eq!(*rec.0.borrow(), ["launcher"]);
    }

    // parity: INP-006 INP-007 INP-015 INP-008 (click returns the Do; the caller launches; layout and nothing go through the sink)
    #[test]
    fn clicks_return_the_do_and_the_caller_launches() {
        let rec = Rec::default();
        let a = actions(&rec);
        assert_eq!(a.click(&click("files", "launcher", L)), Do::App("org.kde.dolphin.desktop".into()));
        assert_eq!(a.click(&click("note", "command", L)), Do::Shell("touch /tmp/x".into()));
        assert_eq!(a.click(&click("cpu", "cpu", L)), Do::Spawn(btop()));
        assert_eq!(a.click(&click("layout", "layout", L)), Do::Own(MenuKind::Language));
        assert_eq!(a.click(&click("gpu", "gpu", L)), Do::Spawn(btop()));
        assert_eq!(a.click(&click("telegram", "telegram", Button::Right)), Do::Nothing);
        // none of them goes through the sink
        assert!(rec.0.borrow().is_empty());
    }

    #[test]
    fn the_wheel_over_the_layout_item_switches_a_layout_a_notch() {
        let rec = Rec::default();
        let a = actions(&rec);
        a.wheel("layout", -1.0);
        a.wheel("layout", -0.5);
        a.wheel("layout", -0.5);
        a.wheel("layout", 1.0);
        a.set_layout(2);
        assert_eq!(*rec.0.borrow(), ["next layout", "next layout", "previous layout", "layout 2"]);
    }

    // parity: INP-025 (a menu kind whose slot has no anchor opens nothing instead of a menu at 0,0)
    #[test]
    fn a_menu_click_without_an_anchor_does_nothing() {
        let rec = Rec::default();
        assert_eq!(actions(&rec).click(&Click { anchor_x: None, ..click("wifi", "wifi", L) }), Do::Nothing);
        assert!(rec.0.borrow().is_empty());
    }

    #[test]
    fn notches_come_whole_and_a_turn_back_starts_at_once() {
        let mut n = Notches::default();
        assert_eq!([0.4, 0.4, 0.2, 2.5, -0.5, -0.5].map(|s| n.take(s)), [0, 0, 1, 2, 0, -1]);
        assert_eq!(n.take(f64::NAN), 0);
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
}
