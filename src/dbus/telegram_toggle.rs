//! The left click on the Telegram indicator, whatever other windows Telegram has open: the translation of
//! `desktop-hosts/spectre/bin/sky-telegram-toggle` (plan SMALL-P 4, task T-TG), now code of the panel (the dock was its only caller).
//!
//! A one-shot KWin script ([`super::kwin_oneshot`]) shows and focuses Telegram's main window, the one with the chats (KWin switches to its
//! desktop), minimises it when it is the active one, and reports `none` / `shown` / `hid` back over D-Bus to `Report(s)` of
//! `/org/sky/TelegramToggle` (`org.sky.TelegramToggle`) on the connection that loaded it. `none`, or no report, makes the panel start
//! Telegram (a running client whose main window is closed to the tray shows it on the second start).
//!
//! Which window is the main one: the Telegram window whose title starts with «Telegram», else the Telegram window that is kept out of the
//! task list (`skipTaskbar`, set by the desktop's KWin script `sky-windows`; by the same mark the dock leaves the window out of the
//! indicator's rows). Neither found is `none`, and Telegram itself brings its main window. The title alone is not enough: with a chat open
//! it is the chat's name, and a call window is titled with the other person's name, so the two can be equal; the app id is the same for all
//! of them. The place in KWin's list is no reason to take a window: a main window closed to the tray is not in the list at all, and shown
//! again it is a new window at the end, behind a call that is still open.
//!
//! Known limits of the rule:
//! - Telegram sits in its tray with no window and a call comes in: the call is Telegram's first window, `sky-windows` marks it as the main
//!   one, and the toggle takes the call. The wrong mark is made there; the panel has nothing to tell it by.
//! - A main window without the mark is known by its title only: with a chat open the click starts Telegram, which shows the window, and
//!   never hides it. That is any desktop that sets no such mark, and also a main window shown again from the tray while a call was open
//!   (`sky-windows` marks a window only when Telegram has no other).
//!
//! The run is one short thread with its own blocking session connection ([`spawn`]): the unique name the script reports to belongs to
//! this run, as it belonged to the original's process. The wait for the report is the original's 4 s (`GLib.timeout_add_seconds(4,
//! loop.quit)`, line 59), a `recv_timeout` on that thread. The result goes to the loop, which starts Telegram through the panel's launch
//! path (its own transient unit and the click's activation token) where the original ran `Popen(["Telegram"], start_new_session=True)`.

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use super::kwin_oneshot::{self, Scripting, ScriptFile, ZbusScripting};
use crate::log;

pub const OBJECT_PATH: &str = "/org/sky/TelegramToggle";
pub const IFACE: &str = "org.sky.TelegramToggle";
/// `GLib.timeout_add_seconds(4, loop.quit)` (sky-telegram-toggle:59)
pub const REPORT_WAIT: Duration = Duration::from_secs(4);
/// The program started on `none` or no answer (line 72).
pub const TELEGRAM: &str = "Telegram";

/// `SCRIPT` (lines 14-24), `%(name)s` = the unique name of the connection that loaded it. One line differs from the original since
/// 30.12.2026, the choice of `main`: the original fell back to the first Telegram window of the list (`|| list[0]`), which is the call when
/// the main window is closed to the tray or was opened after it, so the click minimised and restored the call and never reached the chats.
/// Now the fallback is the window out of the task list, and without one the state stays `none`.
const SCRIPT: &str = r#"
const wanted = /telegram/i;
const list = workspace.windowList().filter(w => w.normalWindow && wanted.test(w.resourceClass + " " + w.resourceName + " " + w.desktopFileName));
const main = list.find(w => /^Telegram/.test(w.caption)) || list.find(w => w.skipTaskbar);
let state = "none";
if (main) {
    if (main.active) { main.minimized = true; state = "hid"; }
    else { main.minimized = false; workspace.activeWindow = main; state = "shown"; }
}
callDBus("%(name)s", "/org/sky/TelegramToggle", "org.sky.TelegramToggle", "Report", state);
"#;

/// What the toggle came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggled {
    /// the window was shown and activated
    Shown,
    /// the active window was minimised
    Hid,
    /// the script found no main window
    None,
    /// no report within the wait, or a KWin call failed (`result` has no state, line 62)
    NoAnswer,
}

impl Toggled {
    /// The script's state word. Anything but `shown` / `hid` counts as no window (line 69: only those two return without a start).
    pub fn from_report(state: &str) -> Toggled {
        match state {
            "shown" => Toggled::Shown,
            "hid" => Toggled::Hid,
            _ => Toggled::None,
        }
    }

    /// The line of `$SKY_TELEGRAM_LOG`: `result.get("state", "no-answer")` (line 68).
    pub fn log_text(self) -> &'static str {
        match self {
            Toggled::Shown => "shown",
            Toggled::Hid => "hid",
            Toggled::None => "none",
            Toggled::NoAnswer => "no-answer",
        }
    }
}

/// The script's text for the connection `unique_name`.
pub fn script(unique_name: &str) -> String {
    SCRIPT.replace("%(name)s", unique_name)
}

/// `"sky-telegram-toggle-%d" % os.getpid()` (line 41) plus a counter: the panel's pid is the same for every click, the original had one
/// process per click.
pub fn script_name() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!("sky-telegram-toggle-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

/// `main()` lines 39-65: write the script, `unloadScript`, `loadScript` + `run` + the wait for the report (an error skips the rest of the
/// block), then `unloadScript` again and the file removed, whatever happened. Every KWin error is ignored, as in the original.
/// `report(wait)` is the report the script sent within `wait`, if any.
pub fn toggle(scripting: &dyn Scripting, report: impl FnOnce(Duration) -> Option<String>, runtime_dir: &Path, unique_name: &str, name: &str) -> Toggled {
    // 39-40 (the original stopped with a traceback here and started nothing; the panel goes on as for no answer)
    let file = match ScriptFile::write(runtime_dir, &script(unique_name)) {
        Ok(f) => f,
        Err(e) => {
            log::warn("telegram-toggle-file", &[("dir", &runtime_dir.to_string_lossy()), ("error", &e.to_string())]);
            return Toggled::NoAnswer;
        }
    };
    // 54 (47-51: errors ignored)
    let _ = scripting.unload(name);
    // 55-62
    let state = match scripting.load(file.path(), name).and_then(|number| scripting.run(number)) {
        Ok(()) => report(REPORT_WAIT),
        Err(e) => {
            log::warn("telegram-toggle-kwin", &[("error", &e)]);
            None
        }
    };
    // 63-65
    let _ = scripting.unload(name);
    drop(file);
    state.map_or(Toggled::NoAnswer, |s| Toggled::from_report(&s))
}

/// Line 69-72: Telegram is started unless the window was shown or hidden.
pub fn needs_start(t: Toggled) -> bool {
    matches!(t, Toggled::None | Toggled::NoAnswer)
}

/// Lines 66-68: the bench reads what KWin answered.
pub fn append_log(path: &Path, t: Toggled) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).create(true).open(path)?;
    writeln!(f, "{}", t.log_text())
}

/// The object the script calls back (lines 25, 33-38): `Report(s)` hands the state to the waiting thread and returns nothing.
struct Reporter {
    tx: mpsc::Sender<String>,
}

#[zbus::interface(name = "org.sky.TelegramToggle")]
impl Reporter {
    #[zbus(name = "Report")]
    fn report(&self, state: String) {
        let _ = self.tx.send(state);
    }
}

/// One toggle on a thread of its own; `done` gets the result there (the caller sends it to the loop).
pub fn spawn(done: Box<dyn FnOnce(Toggled) + Send>) -> std::io::Result<()> {
    std::thread::Builder::new().name("telegram-toggle".into()).spawn(move || done(run_live()))?;
    Ok(())
}

/// The live run: the original's `main()` without the start of Telegram (the loop does that).
fn run_live() -> Toggled {
    let toggled = match ZbusScripting::session(kwin_oneshot::CALL_TIMEOUT) {
        Ok(scripting) => {
            let (tx, rx) = mpsc::channel();
            let unique = scripting.connection().unique_name().map(|n| n.to_string()).unwrap_or_default();
            match scripting.connection().object_server().at(OBJECT_PATH, Reporter { tx }) {
                Ok(_) => {
                    let runtime = kwin_oneshot::runtime_dir(&|k| std::env::var(k).ok());
                    toggle(&scripting, |wait| rx.recv_timeout(wait).ok(), &runtime, &unique, &script_name())
                }
                Err(e) => {
                    log::warn("telegram-toggle-serve", &[("error", &e.to_string())]);
                    Toggled::NoAnswer
                }
            }
        }
        Err(e) => {
            log::warn("telegram-toggle-bus", &[("error", &e.to_string())]);
            Toggled::NoAnswer
        }
    };
    if let Some(path) = std::env::var_os("SKY_TELEGRAM_LOG").filter(|p| !p.is_empty())
        && let Err(e) = append_log(Path::new(&path), toggled)
    {
        log::warn("telegram-toggle-log", &[("error", &e.to_string())]);
    }
    toggled
}

#[cfg(test)]
mod tests {
    use super::super::kwin_oneshot::fake::FakeScripting;
    use super::*;
    use std::cell::Cell;

    struct TempDir(crate::scratch::ScratchDir);
    impl TempDir {
        fn new(tag: &str) -> TempDir {
            TempDir(crate::scratch::ScratchDir::new(tag))
        }
        fn leftovers(&self) -> Vec<String> {
            std::fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect()
        }
    }

    /// `_run(fail_on)` of test_telegram_toggle.py: the fake answers every call, the script reports `answer` (when it gets to run).
    fn run(fail_on: &[&'static str], answer: Option<&str>) -> (FakeScripting, Toggled, Vec<String>, bool) {
        let dir = TempDir::new("run");
        let fake = FakeScripting::failing(fail_on);
        let waited = Cell::new(false);
        let t = toggle(
            &fake,
            |wait| {
                assert_eq!(wait, Duration::from_secs(4));
                waited.set(true);
                answer.map(str::to_string)
            },
            &dir.0,
            ":1.42",
            "sky-telegram-toggle-1-0",
        );
        let leftovers = dir.leftovers();
        (fake, t, leftovers, waited.get())
    }

    // ---- ported from tests/test_telegram_toggle.py

    #[test]
    fn kwin_error_on_load_still_starts_telegram_and_unloads() {
        let (fake, t, leftovers, waited) = run(&["loadScript"], Some("shown"));
        assert_eq!(t, Toggled::NoAnswer);
        assert!(needs_start(t));
        assert_eq!(fake.calls.borrow().iter().filter(|m| **m == "unloadScript").count(), 2);
        assert!(!fake.calls.borrow().contains(&"run"));
        assert!(!waited);
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn kwin_error_on_unload_does_not_stop_the_program() {
        let (fake, t, leftovers, waited) = run(&["unloadScript"], None);
        assert_eq!(t, Toggled::NoAnswer);
        assert!(needs_start(t));
        assert!(waited);
        assert_eq!(*fake.calls.borrow(), ["unloadScript", "loadScript", "run", "unloadScript"]);
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    // ---- new

    #[test]
    fn the_calls_in_the_originals_order_and_the_file_exists_while_loaded() {
        let (fake, t, leftovers, waited) = run(&[], Some("hid"));
        assert_eq!(t, Toggled::Hid);
        assert!(waited);
        assert_eq!(*fake.calls.borrow(), ["unloadScript", "loadScript", "run", "unloadScript"]);
        assert_eq!(*fake.ran.borrow(), Some(7));
        let (path, existed) = fake.loaded.borrow().clone().unwrap();
        assert!(existed);
        assert_eq!(path.extension().and_then(|e| e.to_str()), Some("js"));
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn an_error_on_run_skips_the_wait() {
        let (fake, t, leftovers, waited) = run(&["run"], Some("shown"));
        assert_eq!(t, Toggled::NoAnswer);
        assert!(!waited);
        assert_eq!(*fake.calls.borrow(), ["unloadScript", "loadScript", "run", "unloadScript"]);
        assert!(leftovers.is_empty());
    }

    #[test]
    fn the_script_text_reports_to_the_unique_name() {
        let s = script(":1.42");
        assert!(s.starts_with("\nconst wanted = /telegram/i;\n"));
        assert!(s.ends_with("callDBus(\":1.42\", \"/org/sky/TelegramToggle\", \"org.sky.TelegramToggle\", \"Report\", state);\n"));
        assert!(!s.contains("%(name)s"));
        assert!(s.contains(MAIN_WINDOW_RULE), "{s}");
        assert_eq!(s.lines().count(), 10);
    }

    /// The line of the script that picks the window: by the title, else by the mark «out of the task list».
    const MAIN_WINDOW_RULE: &str = "\nconst main = list.find(w => /^Telegram/.test(w.caption)) || list.find(w => w.skipTaskbar);\n";

    /// A call window alone in the list must come out as `none`: its place in the list says nothing about what it is. The text of the
    /// rule is what is checked here, `cargo test` has no KWin to run it in.
    #[test]
    fn the_script_never_takes_a_window_by_its_place_in_the_list() {
        let s = script(":1.42");
        assert!(!s.contains("list[0]"), "{s}");
        assert_eq!(s.matches("const main = ").count(), 1);
        assert!(s.contains(MAIN_WINDOW_RULE), "{s}");
    }

    #[test]
    fn the_written_file_is_the_script() {
        let dir = TempDir::new("text");
        struct Reader(std::cell::RefCell<Option<String>>);
        impl Scripting for Reader {
            fn unload(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn load(&self, file: &Path, _: &str) -> Result<i32, String> {
                *self.0.borrow_mut() = std::fs::read_to_string(file).ok();
                Ok(1)
            }
            fn run(&self, _: i32) -> Result<(), String> {
                Ok(())
            }
        }
        let r = Reader(std::cell::RefCell::new(None));
        assert_eq!(toggle(&r, |_| Some("none".into()), &dir.0, ":1.9", "n"), Toggled::None);
        assert_eq!(r.0.borrow().as_deref(), Some(script(":1.9").as_str()));
    }

    #[test]
    fn shown_and_hid_start_nothing_none_and_no_answer_start() {
        assert!(!needs_start(Toggled::Shown));
        assert!(!needs_start(Toggled::Hid));
        assert!(needs_start(Toggled::None));
        assert!(needs_start(Toggled::NoAnswer));
        for (word, t) in [("shown", Toggled::Shown), ("hid", Toggled::Hid), ("none", Toggled::None), ("other", Toggled::None)] {
            assert_eq!(Toggled::from_report(word), t);
        }
        assert_eq!(run(&[], Some("shown")).1, Toggled::Shown);
        assert_eq!(run(&[], Some("none")).1, Toggled::None);
        assert_eq!(run(&[], None).1, Toggled::NoAnswer);
    }

    #[test]
    fn a_missing_runtime_dir_calls_nothing() {
        let fake = FakeScripting::default();
        let t = toggle(&fake, |_| panic!("no wait"), Path::new("/nonexistent/telegram-toggle"), ":1.1", "n");
        assert_eq!(t, Toggled::NoAnswer);
        assert!(fake.calls.borrow().is_empty());
    }

    #[test]
    fn the_log_line() {
        let dir = TempDir::new("log");
        let log = dir.0.join("telegram.log");
        append_log(&log, Toggled::Shown).unwrap();
        append_log(&log, Toggled::NoAnswer).unwrap();
        append_log(&log, Toggled::None).unwrap();
        append_log(&log, Toggled::Hid).unwrap();
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "shown\nno-answer\nnone\nhid\n");
    }

    #[test]
    fn script_names_differ_per_click() {
        let a = script_name();
        let b = script_name();
        let prefix = format!("sky-telegram-toggle-{}-", std::process::id());
        assert!(a.starts_with(&prefix) && b.starts_with(&prefix));
        assert_ne!(a, b);
    }

    #[test]
    fn the_served_object_is_report_of_s() {
        use zbus::object_server::Interface;
        assert_eq!(Reporter::name().as_str(), IFACE);
        let (tx, rx) = mpsc::channel();
        let mut xml = String::new();
        Reporter { tx }.introspect_to_writer(&mut xml, 0);
        assert!(xml.contains("<method name=\"Report\">"), "{xml}");
        assert!(xml.contains("type=\"s\" direction=\"in\""), "{xml}");
        drop(rx);
    }
}
