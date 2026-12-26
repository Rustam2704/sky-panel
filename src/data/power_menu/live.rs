//! Live sysfs, TLP and session D-Bus adapter for `powermenu.py` facts.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::zvariant::Value;
use super::{OWN_PREFIX, Battery, BatteryStatus, Change, Display, InputDevice, Mode, PowerBus, Profile};

const BRIGHTNESS: &str = "org.kde.ScreenBrightness";
const BRIGHTNESS_PATH: &str = "/org/kde/ScreenBrightness";
const DISPLAY_IFACE: &str = "org.kde.ScreenBrightness.Display";
const KWIN: &str = "org.kde.KWin";
const INPUT_PATH: &str = "/org/kde/KWin/InputDevice";
const INPUT_MANAGER: &str = "org.kde.KWin.InputDeviceManager";
const INPUT_DEVICE: &str = "org.kde.KWin.InputDevice";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_USER_SELF: &str = "/org/freedesktop/login1/user/self";
const LOGIND_USER: &str = "org.freedesktop.login1.User";
const LOGIND_SESSION: &str = "org.freedesktop.login1.Session";
/// Where the kernel lists the backlights.
const BACKLIGHT_ROOT: &str = "/sys/class/backlight";
/// The lower-screen backlights the panel serves itself, because PowerDevil does not take them: (sysfs name, label). The ScreenPad's
/// is asus-wmi's raw backlight, written through logind (no root).
const OWN_BACKLIGHTS: [(&str, &str); 1] = [("asus_screenpad", "ScreenPad")];
/// TLP's record of the profile it applied last (`tlp-func-base`: `PWRRUNFILE=$RUNDIR/last_pwr`, written by `write_sysf`, removed
/// by `rm -f`): the active profile the menu shows. No bus signal tells of it, so its changes come from [`FileWatch`].
const TLP_STATE: &str = "/run/tlp/last_pwr";
/// TLP's merged configuration (`tlp-readconfs` writes it for every TLP run): `TLP_PROFILE_AC` / `TLP_PROFILE_BAT`.
const TLP_CONFIG: &str = "/run/tlp/run.conf";
/// Present while a profile picked by hand is held (`tlp-func-base`: `MANUALMODEFILE`): `tlp ac` / `tlp bat` write it, `tlp start`
/// and a profile's own word remove it. Only its presence matters: the profile is in [`TLP_STATE`], which TLP writes after it once it has its lock.
const TLP_MANUAL: &str = "/run/tlp/manual_mode";
const INPUT_LOCK: &str = "sky-input-lock";
const INPUT_LOCK_REQUEST: &str = "sky-input-lock-request";
fn err(error: impl std::fmt::Display) -> String { error.to_string() }

pub struct SystemPowerBus { connection: OnceLock<Mutex<Option<Connection>>>, system: OnceLock<Mutex<Option<Connection>>>, runtime_dir: Option<PathBuf>, input_watch_failed: Arc<AtomicBool> }
impl SystemPowerBus {
    /// Defer connection until the worker calls a method.
    pub fn new() -> Self { Self::with_runtime_dir(std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)) }
    fn with_runtime_dir(runtime_dir: Option<PathBuf>) -> Self {
        Self { connection: OnceLock::new(), system: OnceLock::new(), runtime_dir, input_watch_failed: Arc::new(AtomicBool::new(false)) }
    }
    fn connection(&self) -> Result<Connection, String> {
        let lock = self.connection.get_or_init(|| Mutex::new(None));
        let mut connection = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if connection.is_none() { *connection = Some(crate::dbus::connect_session().map_err(err)?); }
        connection.clone().ok_or_else(|| "session bus unavailable".to_string())
    }
    /// The system bus, opened on the first backlight write and kept (logind lives there).
    fn system_connection(&self) -> Result<Connection, String> {
        let lock = self.system.get_or_init(|| Mutex::new(None));
        let mut connection = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if connection.is_none() { *connection = Some(crate::dbus::connect_system().map_err(err)?); }
        connection.clone().ok_or_else(|| "system bus unavailable".to_string())
    }
    /// logind's `Session.SetBrightness("backlight", name, raw)` on the user's graphical session. The panel is a user service, so
    /// `session/auto` is not its session: the session is the `Display` of `user/self`.
    fn set_own_backlight(&self, name: &str, raw: i32) -> Result<(), String> {
        let connection = self.system_connection()?;
        let user = Proxy::new(&connection, LOGIND, LOGIND_USER_SELF, LOGIND_USER).map_err(err)?;
        let (id, session): (String, zbus::zvariant::OwnedObjectPath) = user.get_property("Display").map_err(err)?;
        if id.is_empty() || session.as_str() == "/" { return Err("the user has no graphical session".into()); }
        let session = Proxy::new(&connection, LOGIND, session, LOGIND_SESSION).map_err(err)?;
        session.call("SetBrightness", &("backlight", name, u32::try_from(raw.max(0)).unwrap_or(0))).map_err(err)
    }
    /// Unique destinations prevent auto-start even if a service exits after the owner check.
    fn owner(connection: &Connection, service: &str) -> Result<Option<String>, String> {
        let bus = Proxy::new(connection, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus").map_err(err)?;
        let has_owner: bool = bus.call("NameHasOwner", &(service,)).map_err(err)?;
        if !has_owner { return Ok(None); }
        bus.call("GetNameOwner", &(service,)).map(Some).map_err(err)
    }
    fn proxy<'a>(connection: &'a Connection, owner: &'a str, path: &'a str, interface: &'a str) -> Result<Proxy<'a>, String> {
        Proxy::new(connection, owner, path, interface).map_err(err)
    }
    /// PowerDevil's displays (none while it is absent).
    fn powerdevil_displays(&self) -> Result<Vec<Display>, String> {
        let connection = self.connection()?;
        let Some(owner) = Self::owner(&connection, BRIGHTNESS)? else { return Ok(Vec::new()); };
        let root = Self::proxy(&connection, &owner, BRIGHTNESS_PATH, BRIGHTNESS)?;
        let names: Vec<String> = root.get_property("DisplaysDBusNames").map_err(err)?;
        let mut displays = Vec::with_capacity(names.len());
        for name in names {
            let path = Self::display_path(&name);
            let display = Self::proxy(&connection, &owner, &path, DISPLAY_IFACE)?;
            displays.push(Display {
                label: display.get_property("Label").map_err(err)?,
                internal: display.get_property("IsInternal").map_err(err)?,
                brightness: display.get_property("Brightness").map_err(err)?,
                max: display.get_property("MaxBrightness").map_err(err)?, name,
            });
        }
        Ok(displays)
    }
    fn display_path(name: &str) -> String { format!("{BRIGHTNESS_PATH}/{name}") }
    fn input_path(name: &str) -> String { format!("{INPUT_PATH}/{name}") }
}
impl Default for SystemPowerBus { fn default() -> Self { Self::new() } }
/// `last_pwr` is "<profile> <power source>" (`tlp-func-base`: PP_PRF=0 / PP_BAL=1 / PP_SAV=2, PS_AC=0 / PS_BAT=1 /
/// PS_UNKNOWN=128); the source's profile is `TLP_PROFILE_AC` or `TLP_PROFILE_BAT` of `run.conf` (`id2pp`: PRF / BAL / SAV,
/// legacy AC / BAT).
pub(super) fn tlp_profile(last_pwr: &str, run_conf: Option<&str>, manual: bool) -> Option<Profile> {
    let mut fields = last_pwr.split_whitespace();
    let active = match fields.next()? { "0" => Mode::Performance, "1" => Mode::Balanced, "2" => Mode::PowerSaver, _ => return None };
    let key = match fields.next() { Some("0") => "TLP_PROFILE_AC", Some("1") => "TLP_PROFILE_BAT", _ => return Some(Profile { active, assigned: None, manual }) };
    Some(Profile { active, assigned: run_conf.and_then(|text| assigned(text, key)), manual })
}
/// The profile `run.conf` assigns to a power source (`key`: `TLP_PROFILE_AC` / `TLP_PROFILE_BAT`).
fn assigned(run_conf: &str, key: &str) -> Option<Mode> {
    run_conf.lines().find_map(|line| match line.strip_prefix(key)?.strip_prefix('=')?.trim().trim_matches('"') {
        "PRF" | "AC" => Some(Mode::Performance), "BAL" | "BAT" => Some(Mode::Balanced), "SAV" => Some(Mode::PowerSaver), _ => None,
    })
}
/// The `tlp` command that applies `mode` so that it holds. A profile assigned to a power source is picked with that source's
/// command, which also sets TLP's manual mode; a profile assigned to neither is kept by smart switching (`TLP_AUTO_SWITCH=2`),
/// which replaces only the assigned ones.
pub(super) fn tlp_command(mode: Mode, run_conf: Option<&str>) -> &'static str {
    let is = |key| run_conf.and_then(|text| assigned(text, key)) == Some(mode);
    if mode == Mode::Auto { "start" } else if is("TLP_PROFILE_AC") { "ac" } else if is("TLP_PROFILE_BAT") { "bat" } else { mode.word() }
}
fn read_number(path: &Path) -> Option<u64> { fs::read_to_string(path).ok()?.trim().parse().ok() }

/// The sysfs name of an own backlight a menu display is named after.
fn own_name(display: &str) -> Option<&'static str> {
    let name = display.strip_prefix(OWN_PREFIX)?;
    OWN_BACKLIGHTS.iter().map(|(sysfs, _)| *sysfs).find(|sysfs| *sysfs == name)
}
/// The own backlights present under `root` (`/sys/class/backlight`), read now: `<name>/brightness` and `<name>/max_brightness`.
/// One whose files are missing or unreadable is left out.
pub(super) fn own_backlights(root: &Path) -> Vec<Display> {
    OWN_BACKLIGHTS.iter().filter_map(|(name, label)| {
        let read = |file: &str| read_number(&root.join(name).join(file)).and_then(|n| i32::try_from(n).ok());
        let (brightness, max) = (read("brightness")?, read("max_brightness")?);
        Some(Display { name: format!("{OWN_PREFIX}{name}"), label: (*label).into(), internal: true, brightness, max })
    }).collect()
}
/// PowerDevil's displays with the own ones right after the first internal display (the main screen), at the front when there is
/// none: the menu gives a second internal display the lower screen's picture.
pub(super) fn with_own(mut displays: Vec<Display>, own: Vec<Display>) -> Vec<Display> {
    let at = displays.iter().position(|d| d.internal).map_or(0, |i| i + 1);
    displays.splice(at..at, own);
    displays
}

pub(super) fn health(full: Option<u64>, design: Option<u64>) -> Option<u32> {
    let (full, design) = (i64::try_from(full?).ok()?, i64::try_from(design?).ok()?);
    crate::data::sysfs::battery_health(full, design).and_then(|value| u32::try_from(value).ok())
}
pub(super) fn battery_at(path: &Path) -> Battery {
    let status = match fs::read_to_string(path.join("status")).unwrap_or_default().trim() {
        "Charging" => BatteryStatus::Charging, "Full" => BatteryStatus::Full,
        "Discharging" => BatteryStatus::Discharging, "Not charging" => BatteryStatus::NotCharging,
        _ => BatteryStatus::Unknown,
    };
    let percent = read_number(&path.join("capacity")).and_then(|n| u32::try_from(n).ok());
    // `battery_line`: energy pair wins; charge pair is the fallback.
    let health = health(read_number(&path.join("energy_full")), read_number(&path.join("energy_full_design")))
        .or_else(|| health(read_number(&path.join("charge_full")), read_number(&path.join("charge_full_design"))));
    Battery { percent, status, health }
}
impl PowerBus for SystemPowerBus {
    fn profile(&self) -> Result<Option<Profile>, String> {
        let state = match fs::read_to_string(TLP_STATE) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(err(error)),
        };
        // an unreadable configuration leaves the assignment unknown: the menu then shows the active profile
        Ok(tlp_profile(&state, fs::read_to_string(TLP_CONFIG).ok().as_deref(), Path::new(TLP_MANUAL).exists()))
    }
    fn apply_mode(&self, mode: Mode) -> Result<(), String> {
        // `apply`: GNU timeout enforces 30 seconds without a polling thread.
        let arg = tlp_command(mode, fs::read_to_string(TLP_CONFIG).ok().as_deref());
        let status = Command::new("timeout").args(["-s", "KILL", "30s", "sudo", "-n", "/usr/bin/tlp", arg])
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().map_err(err)?;
        if status.success() { Ok(()) } else { Err(format!("tlp exited with {status}")) }
    }
    fn battery(&self) -> Result<Option<Battery>, String> {
        let mut paths = Vec::new();
        for item in fs::read_dir("/sys/class/power_supply").map_err(err)? {
            let entry = item.map_err(err)?;
            if entry.file_name().to_string_lossy().starts_with("BAT") { paths.push(entry.path()); }
        }
        paths.sort();
        Ok(paths.first().map(|path| battery_at(path)))
    }
    fn displays(&self) -> Result<Vec<Display>, String> {
        Ok(with_own(self.powerdevil_displays()?, own_backlights(Path::new(BACKLIGHT_ROOT))))
    }
    fn input_devices(&self) -> Result<Vec<InputDevice>, String> {
        let connection = self.connection()?;
        let Some(owner) = Self::owner(&connection, KWIN)? else { return Ok(Vec::new()); };
        let manager = Self::proxy(&connection, &owner, INPUT_PATH, INPUT_MANAGER)?;
        let names: Vec<String> = manager.get_property("devicesSysNames").map_err(err)?;
        let mut devices = Vec::new();
        for name in names {
            let path = Self::input_path(&name);
            let device = Self::proxy(&connection, &owner, &path, INPUT_DEVICE)?;
            let touchpad: bool = device.get_property("touchpad").map_err(err)?;
            let touchscreen: bool = device.get_property("touch").map_err(err)?;
            if touchpad || touchscreen {
                // the output a touchscreen is mapped to names its switch; a KWin without the property leaves it unnamed
                let output = device.get_property::<String>("outputName").unwrap_or_default();
                devices.push(InputDevice { enabled: device.get_property("enabled").map_err(err)?, touchpad, touchscreen, output, name });
            }
        }
        Ok(devices)
    }
    fn input_lock(&self) -> Result<Option<bool>, String> {
        if self.input_watch_failed.load(Ordering::Relaxed) { return Ok(None); }
        let Some(dir) = &self.runtime_dir else { return Ok(None); };
        match fs::read_to_string(dir.join(INPUT_LOCK)) {
            Ok(text) => Ok(match text.trim() { "on" => Some(true), "off" => Some(false), _ => None }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(err(error)),
        }
    }
    fn request_input_lock(&self, on: bool) -> Result<(), String> {
        let dir = self.runtime_dir.as_ref().ok_or_else(|| "XDG_RUNTIME_DIR is unset".to_string())?;
        let temporary = dir.join(format!("{INPUT_LOCK_REQUEST}.{}.tmp", std::process::id()));
        fs::write(&temporary, if on { "on\n" } else { "off\n" }).map_err(err)?;
        fs::rename(&temporary, dir.join(INPUT_LOCK_REQUEST)).map_err(err)
    }
    fn set_brightness(&self, display: &str, raw: i32) -> Result<(), String> {
        if let Some(name) = own_name(display) { return self.set_own_backlight(name, raw); }
        let connection = self.connection()?;
        let owner = Self::owner(&connection, BRIGHTNESS)?.ok_or_else(|| "brightness service absent".to_string())?;
        let path = Self::display_path(display);
        Self::proxy(&connection, &owner, &path, DISPLAY_IFACE)?.call("SetBrightness", &(raw, 0_u32)).map_err(err)
    }
    fn set_input_enabled(&self, device: &str, enabled: bool) -> Result<(), String> {
        let connection = self.connection()?;
        let owner = Self::owner(&connection, KWIN)?.ok_or_else(|| "KWin absent".to_string())?;
        let path = Self::input_path(device);
        Self::proxy(&connection, &owner, &path, PROPERTIES)?.call("Set", &(INPUT_DEVICE, "enabled", Value::from(enabled))).map_err(err)
    }
    fn subscribe(&self, events: mpsc::Sender<Change>) -> Result<(), String> {
        // `tlp` run by anyone else (a terminal, its own udev and systemd hooks on a power-source change) moves the active
        // profile without a signal: the file's change is the event (P200 e).
        match FileWatch::new(Path::new(TLP_STATE)) {
            Ok(watch) => {
                let sender = events.clone();
                std::thread::spawn(move || {
                    if let Err(error) = watch.run(&sender, Change::Values) { crate::log::warn("power-menu", &[("what", "tlp-watch"), ("error", &error)]); }
                });
            }
            Err(error) => crate::log::warn("power-menu", &[("what", "tlp-watch"), ("error", &error)]),
        }
        let watch = self.runtime_dir.as_ref().ok_or_else(|| "XDG_RUNTIME_DIR is unset".to_string())
            .and_then(|dir| {
                if !dir.is_dir() { return Err(format!("{} is not a directory", dir.display())); }
                FileWatch::new(&dir.join(INPUT_LOCK))
            });
        match watch {
            Ok(watch) => {
                let sender = events.clone();
                let failed = Arc::clone(&self.input_watch_failed);
                std::thread::spawn(move || {
                    if let Err(error) = watch.run(&sender, Change::Inputs) {
                        failed.store(true, Ordering::Relaxed);
                        let _ = sender.send(Change::Inputs);
                        crate::log::warn("power-menu", &[("what", "input-lock-watch"), ("error", &error)]);
                    }
                });
            }
            Err(error) => {
                self.input_watch_failed.store(true, Ordering::Relaxed);
                crate::log::warn("power-menu", &[("what", "input-lock-watch"), ("error", &error)]);
            }
        }
        let connection = self.connection()?;
        // Root, device and owner signals invalidate the corresponding snapshot facts.
        // KWin's rule names the input devices' subtree: the compositor signals about windows, desktops and effects all day,
        // and each of those would otherwise make the worker read every display and device again.
        for (service, namespace) in [(BRIGHTNESS, BRIGHTNESS_PATH), (KWIN, INPUT_PATH), ("org.freedesktop.DBus", "/org/freedesktop/DBus")] {
            let rule = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).sender(service).map_err(err)?.path_namespace(namespace).map_err(err)?.build();
            let stream = MessageIterator::for_match_rule(rule, &connection, Some(64)).map_err(err)?;
            let sender = events.clone();
            std::thread::spawn(move || {
                for message in stream {
                    let Ok(message) = message else { break; };
                    let change = if service == "org.freedesktop.DBus" {
                        let owner = message.header().member().is_some_and(|member| member.as_str() == "NameOwnerChanged")
                            && message.body().deserialize::<(String, String, String)>().is_ok_and(|(name, _, _)| name == BRIGHTNESS || name == KWIN);
                        owner.then_some(Change::Layout)
                    // the root object announces displays and devices that come and go; a display's or device's own object, its values
                    } else if message.header().path().is_some_and(|path| path.as_str() == namespace) { Some(Change::Layout) } else { Some(Change::Values) };
                    if let Some(change) = change && sender.send(change).is_err() { break; }
                }
            });
        }
        // the crate's socket-first connect (dbus/mod.rs): Connection::system() opens the socket inside blocking::unblock, whose
        // pool thread then wakes the panel twice a second for its whole life
        let system = crate::dbus::connect_system().map_err(err)?;
        for (service, path) in [("org.freedesktop.UPower", "/org/freedesktop/UPower/devices"), ("net.hadess.PowerProfiles", "/net/hadess/PowerProfiles")] {
            let rule = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).sender(service).map_err(err)?
                .path_namespace(path).map_err(err)?.interface(PROPERTIES).map_err(err)?.member("PropertiesChanged").map_err(err)?.build();
            let stream = MessageIterator::for_match_rule(rule, &system, Some(64)).map_err(err)?;
            let sender = events.clone();
            std::thread::spawn(move || {
                for message in stream {
                    let Ok(message) = message else { break; };
                    let relevant = service != "org.freedesktop.UPower" || message.header().path().is_some_and(|path| {
                        path.as_str().contains("/battery_") || path.as_str().ends_with("/DisplayDevice")
                    });
                    if relevant && sender.send(Change::Values).is_err() { break; }
                }
            });
        }
        Ok(())
    }
}

/// The changes of one file whose directory may come and go (TLP makes `/run/tlp` on its first run): one inotify descriptor
/// with a watch on the file's directory, or, while the directory is absent, on its parent for the directory's arrival. Each
/// event that names the file, the directory's arrival and its end are one "changed" (the file may have been written before
/// the new watch). Events, no re-reads: the thread sleeps in `poll(2)`.
pub(super) struct FileWatch { ino: std::os::fd::OwnedFd, dir: PathBuf, parent: PathBuf, name: std::ffi::OsString, dir_name: std::ffi::OsString, armed: Armed }
#[derive(Clone, Copy)]
enum Armed { Dir(i32), Parent(i32) }
type Facts = Vec<(i32, rustix::fs::inotify::ReadFlags, Option<Vec<u8>>)>;

impl FileWatch {
    /// Arms the watch before it returns: a change made after `new` is seen.
    pub(super) fn new(file: &Path) -> Result<FileWatch, String> {
        use rustix::fs::inotify::{self, CreateFlags};
        let no_dir = || format!("{} has no directory to watch", file.display());
        let (dir, name) = (file.parent().ok_or_else(no_dir)?, file.file_name().ok_or_else(no_dir)?);
        let (parent, dir_name) = (dir.parent().ok_or_else(no_dir)?, dir.file_name().ok_or_else(no_dir)?);
        let ino = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).map_err(err)?;
        let mut watch = FileWatch { ino, dir: dir.to_path_buf(), parent: parent.to_path_buf(), name: name.to_os_string(),
            dir_name: dir_name.to_os_string(), armed: Armed::Parent(-1) };
        watch.arm()?;
        Ok(watch)
    }

    /// Watch the directory when it is there, else its parent.
    fn arm(&mut self) -> Result<(), String> {
        use rustix::fs::inotify::{self, WatchFlags};
        loop {
            let on_dir = WatchFlags::CLOSE_WRITE | WatchFlags::MOVED_TO | WatchFlags::MOVED_FROM | WatchFlags::CREATE | WatchFlags::DELETE
                | WatchFlags::DELETE_SELF | WatchFlags::MOVE_SELF | WatchFlags::ONLYDIR;
            match inotify::add_watch(&self.ino, &self.dir, on_dir) {
                Ok(wd) => { self.armed = Armed::Dir(wd); return Ok(()); }
                Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => {}
                Err(error) => return Err(err(error)),
            }
            let wd = inotify::add_watch(&self.ino, &self.parent, WatchFlags::CREATE | WatchFlags::MOVED_TO | WatchFlags::ONLYDIR).map_err(err)?;
            if !self.dir.is_dir() { self.armed = Armed::Parent(wd); return Ok(()); }
            // the directory came between the two watches
            let _ = inotify::remove_watch(&self.ino, wd);
        }
    }

    /// Sleep until the descriptor has events, then take all of them.
    fn wait(&self, buf: &mut [std::mem::MaybeUninit<u8>]) -> Result<Facts, String> {
        use rustix::event::{PollFd, PollFlags, poll};
        let mut fds = [PollFd::new(&self.ino, PollFlags::IN)];
        match poll(&mut fds, None) { Ok(_) | Err(rustix::io::Errno::INTR) => {} Err(error) => return Err(err(error)) }
        let mut facts = Vec::new();
        let mut reader = rustix::fs::inotify::Reader::new(&self.ino, buf);
        loop {
            match reader.next() {
                Ok(ev) => facts.push((ev.wd(), ev.events(), ev.file_name().map(|n| n.to_bytes().to_vec()))),
                Err(rustix::io::Errno::AGAIN) => return Ok(facts),
                Err(rustix::io::Errno::INTR) => {}
                Err(error) => return Err(err(error)),
            }
        }
    }

    /// One `what` per batch of events that changed the file; returns when nobody receives them.
    pub(super) fn run<T: Copy>(mut self, events: &mpsc::Sender<T>, what: T) -> Result<(), String> {
        use rustix::fs::inotify::ReadFlags;
        use std::os::unix::ffi::OsStrExt;
        let mut buf = [std::mem::MaybeUninit::<u8>::uninit(); 4096];
        loop {
            let (mut changed, mut rearm) = (false, false);
            for (wd, flags, name) in self.wait(&mut buf)? {
                let names = |wanted: &std::ffi::OsStr| name.as_deref() == Some(wanted.as_bytes());
                match self.armed {
                    Armed::Dir(dir) if wd == dir => {
                        if flags.intersects(ReadFlags::DELETE_SELF | ReadFlags::MOVE_SELF | ReadFlags::IGNORED) { rearm = true; }
                        else if names(&self.name) { changed = true; }
                    }
                    Armed::Parent(parent) if wd == parent => rearm |= names(&self.dir_name),
                    _ => {}
                }
                changed |= flags.contains(ReadFlags::QUEUE_OVERFLOW);
            }
            if rearm {
                let (Armed::Dir(old) | Armed::Parent(old)) = self.armed;
                let _ = rustix::fs::inotify::remove_watch(&self.ino, old);
                self.arm()?;
                changed = true;
            }
            if changed && events.send(what).is_err() { return Ok(()); }
        }
    }
}

#[cfg(test)]
mod tlp_watch_tests {
    use super::FileWatch;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn the_tlp_file_is_an_event_once_its_directory_has_arrived() {
        // P200 (e): the profile shown did not move when only this file changed.
        let base = crate::scratch::ScratchDir::new("live-305");
        let file = base.join("tlp").join("last_pwr");
        let watch = FileWatch::new(&file).unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || watch.run(&tx, ()));
        std::fs::create_dir(base.join("tlp")).unwrap();
        // sent after the directory itself is watched: the write below cannot fall between
        rx.recv_timeout(Duration::from_secs(3)).expect("the directory's arrival");
        std::fs::write(&file, "2 0\n").unwrap();
        rx.recv_timeout(Duration::from_secs(3)).expect("the write of the file");
    }
}

#[cfg(test)]
mod input_lock_tests {
    use super::{FileWatch, PowerBus, SystemPowerBus, INPUT_LOCK, INPUT_LOCK_REQUEST};
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn state_and_request_use_the_runtime_directory() {
        let dir = crate::scratch::ScratchDir::new("input-lock-state");
        let bus = SystemPowerBus::with_runtime_dir(Some(dir.path().to_path_buf()));
        assert_eq!(bus.input_lock().unwrap(), None);
        std::fs::write(dir.join(INPUT_LOCK), "on\n").unwrap();
        assert_eq!(bus.input_lock().unwrap(), Some(true));
        std::fs::write(dir.join(INPUT_LOCK), " off ").unwrap();
        assert_eq!(bus.input_lock().unwrap(), Some(false));
        std::fs::write(dir.join(INPUT_LOCK), "maybe").unwrap();
        assert_eq!(bus.input_lock().unwrap(), None);
        std::fs::remove_file(dir.join(INPUT_LOCK)).unwrap();
        bus.request_input_lock(true).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join(INPUT_LOCK_REQUEST)).unwrap(), "on\n");
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(names, [INPUT_LOCK_REQUEST]);
    }

    #[test]
    fn renamed_state_is_a_watch_event() {
        let dir = crate::scratch::ScratchDir::new("input-lock-watch");
        let watch = FileWatch::new(&dir.join(INPUT_LOCK)).unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || watch.run(&tx, ()));
        std::fs::write(dir.join("state.tmp"), "on\n").unwrap();
        std::fs::rename(dir.join("state.tmp"), dir.join(INPUT_LOCK)).unwrap();
        rx.recv_timeout(Duration::from_secs(3)).expect("renamed state");
    }
}

#[cfg(test)]
mod tlp_profile_tests {
    use super::{Mode, Profile, tlp_command, tlp_profile};

    #[test]
    fn the_profile_of_the_power_source_comes_from_run_conf() {
        let conf = "TLP_AUTO_SWITCH=\"1\"\nTLP_PROFILE_AC=\"PRF\"\nTLP_PROFILE_BAT=\"SAV\"\n";
        assert_eq!(tlp_profile("2 1\n", Some(conf), false), Some(Profile { active: Mode::PowerSaver, assigned: Some(Mode::PowerSaver), manual: false }));
        assert_eq!(tlp_profile("1 0\n", Some(conf), false), Some(Profile { active: Mode::Balanced, assigned: Some(Mode::Performance), manual: false }));
        assert_eq!(tlp_profile("0 1", Some("TLP_PROFILE_BAT=BAT\n"), false), Some(Profile { active: Mode::Performance, assigned: Some(Mode::Balanced), manual: false }));
        assert_eq!(tlp_profile("0 128", Some(conf), false), Some(Profile { active: Mode::Performance, assigned: None, manual: false }));
        assert_eq!(tlp_profile("0 0", None, false), Some(Profile { active: Mode::Performance, assigned: None, manual: false }));
        assert_eq!(tlp_profile("", Some(conf), false), None);
        // TLP's manual mode is carried as it is
        assert_eq!(tlp_profile("2 1\n", Some(conf), true), Some(Profile { active: Mode::PowerSaver, assigned: Some(Mode::PowerSaver), manual: true }));
    }

    #[test]
    fn a_picked_profile_is_applied_with_the_command_that_holds_it() {
        let conf = "TLP_PROFILE_AC=\"PRF\"\nTLP_PROFILE_BAT=\"SAV\"\n";
        assert_eq!(Mode::ALL.map(|mode| tlp_command(mode, Some(conf))), ["start", "ac", "balanced", "bat"]);
        // the assignment decides, not the name
        assert_eq!(Mode::ALL.map(|mode| tlp_command(mode, Some("TLP_PROFILE_BAT=\"BAL\"\n"))), ["start", "performance", "bat", "power-saver"]);
        assert_eq!(Mode::ALL.map(|mode| tlp_command(mode, None)), ["start", "performance", "balanced", "power-saver"]);
    }
}

#[cfg(test)]
mod health_tests {
    use super::health;

    #[test]
    fn battery_health_uses_the_tooltip_fraction_dropped_formula() {
        assert_eq!(crate::data::sysfs::battery_health(985, 1000), Some(98));
        assert_eq!(health(Some(985), Some(1000)), Some(98));
        assert_eq!(health(Some(100), Some(0)), None);
    }
}

#[cfg(test)]
mod own_backlight_tests {
    use super::{Display, own_backlights, own_name, with_own};

    fn pad(root: &crate::scratch::ScratchDir, brightness: &str, max: &str) {
        let dir = root.join("asus_screenpad");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("brightness"), brightness).unwrap();
        std::fs::write(dir.join("max_brightness"), max).unwrap();
    }
    fn display(name: &str, internal: bool) -> Display { Display { name: name.into(), label: name.into(), internal, brightness: 1, max: 100 } }
    fn names(displays: &[Display]) -> Vec<&str> { displays.iter().map(|d| d.name.as_str()).collect() }

    #[test]
    fn the_screenpad_is_read_from_its_backlight_directory() {
        let root = crate::scratch::ScratchDir::new("own-backlight-present");
        pad(&root, "1\n", "255\n");
        // another backlight in the same directory is not the panel's to serve
        std::fs::create_dir_all(root.join("intel_backlight")).unwrap();
        assert_eq!(own_backlights(&root), [Display { name: "backlight:asus_screenpad".into(), label: "ScreenPad".into(), internal: true, brightness: 1, max: 255 }]);
        // read at every call: the next value shows
        pad(&root, "200\n", "255\n");
        assert_eq!(own_backlights(&root)[0].brightness, 200);
    }

    #[test]
    fn an_absent_or_unreadable_backlight_is_left_out() {
        let root = crate::scratch::ScratchDir::new("own-backlight-absent");
        assert!(own_backlights(&root).is_empty(), "no directory");
        assert!(own_backlights(&root.join("nowhere")).is_empty(), "no root");
        pad(&root, "garbage", "255");
        assert!(own_backlights(&root).is_empty(), "unreadable value");
        pad(&root, "1", "255");
        std::fs::remove_file(root.join("asus_screenpad").join("max_brightness")).unwrap();
        assert!(own_backlights(&root).is_empty(), "no maximum");
    }

    #[test]
    fn the_screenpad_comes_right_after_the_main_screen() {
        let own = vec![display("backlight:asus_screenpad", true)];
        let listed = with_own(vec![display("display0", true), display("display5", false)], own.clone());
        assert_eq!(names(&listed), ["display0", "backlight:asus_screenpad", "display5"]);
        // no internal display: at the front
        assert_eq!(names(&with_own(vec![display("display5", false)], own.clone())), ["backlight:asus_screenpad", "display5"]);
        // PowerDevil absent
        assert_eq!(names(&with_own(Vec::new(), own.clone())), ["backlight:asus_screenpad"]);
        // nothing of its own: PowerDevil's list as it is
        assert_eq!(names(&with_own(vec![display("display0", true)], Vec::new())), ["display0"]);
    }

    #[test]
    fn only_a_listed_backlight_goes_to_logind() {
        assert_eq!(own_name("backlight:asus_screenpad"), Some("asus_screenpad"));
        assert_eq!(own_name("backlight:intel_backlight"), None);
        assert_eq!(own_name("display0"), None);
        assert_eq!(own_name("asus_screenpad"), None);
    }
}
