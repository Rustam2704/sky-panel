//! The left click on the Telegram indicator, whatever other windows Telegram has open: the translation of
//! `desktop-hosts/spectre/bin/sky-telegram-toggle` (plan SMALL-P 4, task T-TG), now code of the panel (the dock was its only caller).
//!
//! A one-shot KWin script ([`super::kwin_oneshot`]) shows and focuses Telegram's window with the chats (KWin switches to its desktop),
//! minimises it when it is the active one, and reports `none` / `shown` / `hid` back over D-Bus to `Report(s)` of `/org/sky/TelegramToggle`
//! (`org.sky.TelegramToggle`) on the connection that loaded it. `none`, or no report, makes the panel start Telegram: a second start of a
//! running client activates its active primary window, also one closed to the tray, and never hides it (tdesktop `core/sandbox.cpp:836-839`).
//!
//! Which window has the chats is told by its title. The candidates are the normal windows of Telegram titled in one of the two forms
//! Telegram gives to a window with chats (tdesktop `window/main_window.cpp`, the title function):
//! - `Telegram`, or `Telegram (N)` with the unread count: no chat is open, the chat's name is hidden, or the program is locked;
//! - a text that begins, after an optional `(k) `, with a direction mark (U+200E, in a right-to-left interface U+200F) and U+2068: the name
//!   of the open chat or of the account, which Telegram wraps in U+200E U+2068 … U+2069 (lib_ui `wrap_rtl`).
//!
//! Its other windows have bare titles: a call the person's name (`calls/calls_panel.cpp:287`), a group call the group's name or «Group
//! Call», the viewer «Media viewer». One candidate is the window of the click. None, or more than one, is `none`: nothing is touched and
//! Telegram itself brings its main window. No window is taken for its place in KWin's list.
//!
//! The title is the one the program gave (`captionNormal`, offered to a script by KWin 6.2 and later), not KWin's `caption`, which puts
//! more after it: a translated note while the window does not answer (KWin v6.8.4 `src/window.cpp:3173-3181`), the window's shortcut
//! (`src/waylandwindow.cpp:170-177`, `src/window.cpp:3165-3171`), the host of a remote X11 client (`src/x11window.cpp:1741-1750`). On an
//! older KWin `caption` is read.
//!
//! The mark «not in the task list» (`skipTaskbar`) is not read, because it does not tell the chats: a desktop without the KWin script
//! `sky-windows` has no such mark, and one given to Telegram's first window is on the call when that comes in while Telegram sits in the
//! tray, and is missing on a main window shown again during a call. The two patterns of the title are a contract with that script (the
//! desktop's entry GB-78): they are changed there and here together.
//!
//! The limits that remain:
//! - A chat opened in its own window and the window of a second account are titled as the main window is. With one of them open beside the
//!   main window there is more than one candidate, and the click only shows the chats and never hides them. Open alone, with the main
//!   window closed to the tray, it is the one candidate, and the click shows and hides it.
//! - The click does not take a call, also when the call is Telegram's only window: it starts Telegram, which shows the main window. (The
//!   exception is a person whose name itself reads as a title of the chats, as «Telegram» does.)
//! - A canary build with the native title bar is titled `Telegram • …` (tdesktop `window/main_window.cpp`), which neither pattern
//!   takes: its window is never a candidate, so the click only starts or raises Telegram.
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

/// `SCRIPT` (lines 14-24), `%(name)s` = the unique name of the connection that loaded it. The choice of the window is not the original's,
/// which took the first window titled `Telegram…`, else the first Telegram window of the list: the only window with a title of the chats is
/// taken, else none (the rule and its reasons are in the module's doc); both patterns test `title`, the program's own title where KWin
/// offers it, else `caption`. The string is raw: JavaScript reads the `\u` escapes of the patterns.
const SCRIPT: &str = r#"
const wanted = /telegram/i;
const list = workspace.windowList().filter(w => w.normalWindow && wanted.test(w.resourceClass + " " + w.resourceName + " " + w.desktopFileName));
const title = w => typeof w.captionNormal === "string" ? w.captionNormal : w.caption;
const chats = list.filter(w => /^Telegram( \(\d+\))?$/.test(title(w)) || /^(\(\d+\) )?[\u200E\u200F]\u2068/.test(title(w)));
let state = "none";
if (chats.length === 1) {
    const main = chats[0];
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
    /// the script found no window with a title of the chats, or more than one, and touched nothing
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
    }

    // ---- the choice of the window: the script itself, run in node with a list of windows in place of KWin's

    /// A window as the script sees it.
    struct Win {
        class: &'static str,
        name: &'static str,
        desktop_file: &'static str,
        /// The title the program gave.
        caption: &'static str,
        /// What KWin puts after it in `caption`.
        kwin_adds: &'static str,
        /// Whether this KWin offers `captionNormal`.
        own_title: bool,
        normal: bool,
        skip_taskbar: bool,
        active: bool,
        minimized: bool,
    }

    /// A window of Telegram with this title: a normal one, in the task list, neither active nor minimised.
    fn telegram(caption: &'static str) -> Win {
        Win { class: "org.telegram.desktop", name: "Telegram", desktop_file: "org.telegram.desktop", caption, kwin_adds: "", own_title: true, normal: true, skip_taskbar: false, active: false, minimized: false }
    }

    /// What the script did with `wins` in KWin's list: every `callDBus` with its arguments, the windows it activated (by their place in
    /// the list), and whether each window is minimised afterwards.
    fn run_in_node(wins: &[Win]) -> String {
        // the `Debug` form of a Rust string is a JavaScript string too (`\u{200e}`)
        let list: String = wins
            .iter()
            .enumerate()
            .map(|(id, w)| {
                let own_title = if w.own_title { format!("captionNormal: {:?}, ", w.caption) } else { String::new() };
                format!(
                    "{{ id: {id}, resourceClass: {:?}, resourceName: {:?}, desktopFileName: {:?}, caption: {:?}, {own_title}normalWindow: {}, skipTaskbar: {}, active: {}, minimized: {} }},\n",
                    w.class, w.name, w.desktop_file, format!("{}{}", w.caption, w.kwin_adds), w.normal, w.skip_taskbar, w.active, w.minimized
                )
            })
            .collect();
        let text = format!(
            "const wins = [\n{list}];\n\
             const activated = [];\n\
             const workspace = {{ windowList: () => wins, set activeWindow(w) {{ activated.push(w.id); }} }};\n\
             const said = [];\n\
             function callDBus(...args) {{ said.push(args); }}\n\
             {}\n\
             console.log(JSON.stringify({{ said, activated, minimized: wins.map(w => w.minimized) }}));\n",
            script(":1.42")
        );
        let dir = TempDir::new("node");
        let file = dir.0.join("toggle.js");
        std::fs::write(&file, text).unwrap();
        let out = std::process::Command::new("node").arg(&file).output().unwrap_or_else(|e| panic!("this test runs the script in node, and node did not start: {e}"));
        assert!(out.status.success(), "node ended with {}: {}", out.status, String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim_end().to_string()
    }

    /// The line of [`run_in_node`] for one report of `state` to the connection that loaded the script.
    fn did(state: &str, activated: &[usize], minimized: &[bool]) -> String {
        let list = |items: Vec<String>| items.join(",");
        format!(
            "{{\"said\":[[\":1.42\",\"{OBJECT_PATH}\",\"{IFACE}\",\"Report\",\"{state}\"]],\"activated\":[{}],\"minimized\":[{}]}}",
            list(activated.iter().map(usize::to_string).collect()),
            list(minimized.iter().map(bool::to_string).collect())
        )
    }

    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "runs the script in node, a program of the owner's machine")]
    fn the_script_takes_the_only_window_with_the_title_of_the_chats_and_no_other() {
        let mut wrong = Vec::new();
        let mut check = |row: &str, wins: &[Win], state: &str, activated: &[usize], minimized: &[bool]| {
            let (got, wanted) = (run_in_node(wins), did(state, activated, minimized));
            if got != wanted {
                wrong.push(format!("row {row}\n     got {got}\n  wanted {wanted}"));
            }
        };
        const CHAT: &str = "\u{200E}\u{2068}Anna\u{2069}";

        let foreign = Win { class: "firefox", name: "firefox", desktop_file: "firefox", ..telegram("Telegram") };
        check("1: another program's window titled «Telegram»", &[foreign], "none", &[], &[false]);

        check("2: the main window, not active", &[telegram("Telegram")], "shown", &[0], &[false]);
        check("3: the main window with a count, minimised", &[Win { minimized: true, ..telegram("Telegram (3)") }], "shown", &[0], &[false]);
        check("4: the main window, active", &[Win { active: true, ..telegram("Telegram") }], "hid", &[], &[true]);

        check("5: a chat is open", &[telegram(CHAT)], "shown", &[0], &[false]);
        check("5: a chat is open, with a count", &[telegram("(2) \u{200E}\u{2068}Anna\u{2069}")], "shown", &[0], &[false]);
        check("5: a chat is open, right to left", &[telegram("\u{200F}\u{2068}Anna\u{2069}")], "shown", &[0], &[false]);

        check("6: a call alone, out of the task list", &[Win { skip_taskbar: true, ..telegram("Anna") }], "none", &[], &[false]);

        let call = || Win { active: true, ..telegram("Anna") };
        check("7: an active call before the main window with a chat open", &[call(), Win { minimized: true, ..telegram(CHAT) }], "shown", &[1], &[false, false]);
        check("8: the active main window and a call", &[telegram("Anna"), Win { active: true, ..telegram("Telegram") }], "hid", &[], &[false, true]);

        let chat_window = || telegram("\u{200E}\u{2068}Work\u{2069}");
        check("9: the active main window and a chat in its own window", &[Win { active: true, ..telegram("Telegram") }, chat_window()], "none", &[], &[false, false]);
        check(
            "9: the minimised main window and an active chat in its own window",
            &[Win { minimized: true, ..telegram("Telegram") }, Win { active: true, ..chat_window() }],
            "none",
            &[],
            &[true, false],
        );

        check("10: a call with «Telegram Support» before the main window with a chat open", &[telegram("Telegram Support"), telegram(CHAT)], "shown", &[1], &[false, false]);
        check("10: a call with «Telegram Support» alone", &[telegram("Telegram Support")], "none", &[], &[false]);

        check("11: not a normal window", &[Win { normal: false, ..telegram("Telegram") }], "none", &[], &[false]);
        check("12: the media viewer alone", &[telegram("Media viewer")], "none", &[], &[false]);

        check("13: the main window does not answer", &[Win { kwin_adds: " (Not Responding)", ..telegram("Telegram") }], "shown", &[0], &[false]);
        check("13: the main window has a window shortcut, a chat open", &[Win { kwin_adds: " {Meta+T}", ..telegram(CHAT) }], "shown", &[0], &[false]);

        check("14: two windows titled as the chats, the second numbered by KWin", &[telegram("Telegram"), Win { kwin_adds: " <2>", ..telegram("Telegram") }], "none", &[], &[false, false]);

        check("15: a KWin without the program's own title: the caption is read", &[Win { own_title: false, ..telegram("Telegram (3)") }], "shown", &[0], &[false]);
        check("15: a KWin without the program's own title, the window does not answer", &[Win { own_title: false, kwin_adds: " (Not Responding)", ..telegram("Telegram") }], "none", &[], &[false]);

        assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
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
