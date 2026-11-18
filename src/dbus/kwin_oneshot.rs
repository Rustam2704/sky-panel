//! A one-shot KWin script (plan SMALL-P 4.3, task T-K): KWin lets only its own scripts see and move windows, so a program that has to
//! act on a window writes a `.js` file, has KWin load it and run it once, and unloads it. The calls are the ones of
//! `desktop-hosts/spectre/bin/sky-telegram-toggle` (`org.kde.KWin`):
//! * `/Scripting` `org.kde.kwin.Scripting.unloadScript(s name)` (49);
//! * `/Scripting` `org.kde.kwin.Scripting.loadScript(s file, s name) -> i` (56-57);
//! * `/Scripting/Script<i>` `org.kde.kwin.Script.run()` (58);
//!
//! each with a 3000 ms limit (45, `call_sync(..., 3000, None)`). The file goes to `$XDG_RUNTIME_DIR` (39, `NamedTemporaryFile(suffix=".js",
//! dir=XDG_RUNTIME_DIR)`) and is removed when the run is over (65).
//!
//! The order of the calls belongs to the user: the toggle unloads before and after and ignores every error; open-path unloads, loads and
//! runs and stops at the first error. [`Scripting`] is the seam: the tests drive the users with a fake, never the live KWin.

use std::collections::hash_map::RandomState;
use std::fs::{self, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use zbus::blocking::Connection;

pub const KWIN: &str = "org.kde.KWin";
pub const SCRIPTING_PATH: &str = "/Scripting";
pub const SCRIPTING_IFACE: &str = "org.kde.kwin.Scripting";
pub const SCRIPT_IFACE: &str = "org.kde.kwin.Script";
/// `bus.call_sync(..., 3000, None)` (sky-telegram-toggle:45)
pub const CALL_TIMEOUT: Duration = Duration::from_millis(3000);

/// The three calls of a one-shot script. An error is its text (the user decides whether it matters).
pub trait Scripting {
    /// `unloadScript(name)`; KWin's boolean answer is not read (the original passes no reply type).
    fn unload(&self, name: &str) -> Result<(), String>;
    /// `loadScript(file, name) -> i`: the script's number.
    fn load(&self, file: &Path, name: &str) -> Result<i32, String>;
    /// `/Scripting/Script<number>` `run()`.
    fn run(&self, number: i32) -> Result<(), String>;
}

/// The object of a loaded script: `f"/Scripting/Script{number}"` (sky-telegram-toggle:58).
pub fn script_path(number: i32) -> String {
    format!("{SCRIPTING_PATH}/Script{number}")
}

/// [`Scripting`] over a blocking session connection of its own. Every call waits at most `timeout` (the connection's method timeout).
pub struct ZbusScripting {
    conn: Connection,
    timeout: Duration,
}

impl ZbusScripting {
    /// A new session connection (its own unique name, as the original's process had) whose calls wait at most `timeout`.
    pub fn session(timeout: Duration) -> zbus::Result<ZbusScripting> {
        let conn = zbus::blocking::connection::Builder::session()?.method_timeout(timeout).build()?;
        Ok(ZbusScripting { conn, timeout })
    }

    /// The connection, to serve the object a script reports to and to read the unique name it reports to.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }
}

impl Scripting for ZbusScripting {
    fn unload(&self, name: &str) -> Result<(), String> {
        self.conn.call_method(Some(KWIN), SCRIPTING_PATH, Some(SCRIPTING_IFACE), "unloadScript", &(name,)).map(|_| ()).map_err(|e| e.to_string())
    }

    fn load(&self, file: &Path, name: &str) -> Result<i32, String> {
        let file = file.to_string_lossy();
        let reply = self
            .conn
            .call_method(Some(KWIN), SCRIPTING_PATH, Some(SCRIPTING_IFACE), "loadScript", &(file.as_ref(), name))
            .map_err(|e| e.to_string())?;
        reply.body().deserialize::<i32>().map_err(|e| e.to_string())
    }

    fn run(&self, number: i32) -> Result<(), String> {
        self.conn.call_method(Some(KWIN), script_path(number).as_str(), Some(SCRIPT_IFACE), "run", &()).map(|_| ()).map_err(|e| e.to_string())
    }
}

/// The directory of the script file: `os.environ.get("XDG_RUNTIME_DIR")`, else Python's temporary directory (`dir=None`).
pub fn runtime_dir(env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    env("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()).map_or_else(std::env::temp_dir, PathBuf::from)
}

/// The script's text in `<dir>/tmp<random>.js` (mode 0600, made new: `NamedTemporaryFile(suffix=".js", delete=False)`); the file is
/// removed when this is dropped (the original's `os.unlink(f.name)` in `finally`).
pub struct ScriptFile {
    path: PathBuf,
}

impl ScriptFile {
    pub fn write(dir: &Path, text: &str) -> std::io::Result<ScriptFile> {
        let mut last = None;
        for _ in 0..16 {
            let random = RandomState::new().build_hasher().finish();
            let path = dir.join(format!("tmp{random:016x}.js"));
            match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
                Ok(mut f) => {
                    let file = ScriptFile { path };
                    f.write_all(text.as_bytes())?;
                    return Ok(file);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last.unwrap_or_else(|| std::io::Error::other("no free name")))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScriptFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// A [`Scripting`] that records the calls and fails the methods it is told to (the Python test's `call_sync` side effect).
#[cfg(test)]
pub(crate) mod fake {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    #[derive(Default)]
    pub(crate) struct FakeScripting {
        /// `unloadScript` / `loadScript` / `run`, in order
        pub calls: RefCell<Vec<&'static str>>,
        /// the method names that fail
        pub fail_on: Vec<&'static str>,
        /// the file `loadScript` was given and whether it existed at that moment
        pub loaded: RefCell<Option<(PathBuf, bool)>>,
        /// the number `run` was given
        pub ran: RefCell<Option<i32>>,
    }

    impl FakeScripting {
        pub(crate) fn failing(fail_on: &[&'static str]) -> FakeScripting {
            FakeScripting { fail_on: fail_on.to_vec(), ..FakeScripting::default() }
        }

        fn call(&self, method: &'static str) -> Result<(), String> {
            self.calls.borrow_mut().push(method);
            if self.fail_on.contains(&method) {
                Err(format!("{method} failed"))
            } else {
                Ok(())
            }
        }
    }

    impl super::Scripting for FakeScripting {
        fn unload(&self, _name: &str) -> Result<(), String> {
            self.call("unloadScript")
        }
        fn load(&self, file: &Path, _name: &str) -> Result<i32, String> {
            *self.loaded.borrow_mut() = Some((file.to_path_buf(), file.exists()));
            self.call("loadScript").map(|()| 7)
        }
        fn run(&self, number: i32) -> Result<(), String> {
            *self.ran.borrow_mut() = Some(number);
            self.call("run")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeScripting;
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn script_path_is_the_number_under_scripting() {
        assert_eq!(script_path(0), "/Scripting/Script0");
        assert_eq!(script_path(42), "/Scripting/Script42");
    }

    #[test]
    fn the_file_holds_the_text_is_private_and_goes_on_drop() {
        let dir = std::env::temp_dir().join(format!("kwin-oneshot-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = ScriptFile::write(&dir, "print(1);\n").unwrap();
        let path = file.path().to_path_buf();
        assert_eq!(path.parent(), Some(dir.as_path()));
        assert!(path.file_name().unwrap().to_string_lossy().starts_with("tmp"));
        assert_eq!(path.extension().and_then(|e| e.to_str()), Some("js"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "print(1);\n");
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let other = ScriptFile::write(&dir, "").unwrap();
        assert_ne!(other.path(), path);
        drop(file);
        drop(other);
        assert!(!path.exists());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn a_missing_directory_is_an_error() {
        assert!(ScriptFile::write(Path::new("/nonexistent/kwin-oneshot"), "x").is_err());
    }

    #[test]
    fn runtime_dir_is_xdg_else_the_temp_dir() {
        assert_eq!(runtime_dir(&|_| Some("/run/user/1000".into())), PathBuf::from("/run/user/1000"));
        assert_eq!(runtime_dir(&|_| None), std::env::temp_dir());
        assert_eq!(runtime_dir(&|_| Some(String::new())), std::env::temp_dir());
    }

    #[test]
    fn the_fake_records_and_fails_what_it_is_told() {
        let fake = FakeScripting::failing(&["run"]);
        let s: &dyn Scripting = &fake;
        assert!(s.unload("a").is_ok());
        assert_eq!(s.load(Path::new("/nonexistent.js"), "a"), Ok(7));
        assert!(s.run(7).is_err());
        assert_eq!(*fake.calls.borrow(), ["unloadScript", "loadScript", "run"]);
        assert_eq!(*fake.ran.borrow(), Some(7));
        assert_eq!(fake.loaded.borrow().clone(), Some((PathBuf::from("/nonexistent.js"), false)));
    }
}
