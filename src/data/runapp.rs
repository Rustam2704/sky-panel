//! `runApp(appData)` of libtaskmanager (`tasktools.cpp:553-577`): start the application a launcher URL names. The original resolves the URL to a
//! `KService` (`applications:<menu id>`, `file://...desktop`) and runs `KIO::ApplicationLauncherJob(service)`; this is that job for a service with
//! no URLs: the `Exec` line with its field codes dropped (`KIO::DesktopExecParser`), the `Path=` directory, and the activation token of the
//! click in the environment (`XDG_ACTIVATION_TOKEN`, `DESKTOP_STARTUP_ID`), the process detached.
//!
//! Not translated (did not find them needed for the owner's applications; the log names them when met): `preferred:` URLs
//! (`defaultApplication`, mimeapps), D-Bus activation
//! (`DBusActivatable=true`: KIO calls `org.freedesktop.Application.Activate`; the `Exec` line is run instead), `KActivities` notification
//! (`notifyAccessed`).
//!
//! How the process is started is `KProcessRunner::makeInstance` (`kprocessrunner.cpp:64-78`, `systemdprocessrunner.cpp:26-55`): the mode is
//! decided once from `org.freedesktop.systemd1.Manager.Version` on the session bus — systemd >= 250 starts every application as its own
//! transient `app-<desktop id>@<uuid>.service` in `app.slice` (`SystemdProcessRunner::startProcess`), so the application outlives and never
//! shares the cgroup of the one that launched it (07.11, P110: dock-launched programs died with the panel's `systemctl restart`); no
//! systemd on the bus falls back to the plain fork (`ForkingProcessRunner`). `ScopedProcessRunner` (systemd < 250) is not translated: that
//! case logs and forks. KIO's watch of the unit (`UnitNew` → properties → `Unref` at exit, feeding its `error` signal and the end of the
//! X11 startup notification) is not translated either, so `AddRef` is not asked for and systemd collects the unit itself when it ends.

use std::path::PathBuf;

use crate::data::appdata::{Service, ServiceDb};
use crate::log;

/// What to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub argv: Vec<String>,
    pub cwd: Option<PathBuf>,
    /// the desktop-file id the token is asked for (`KWindowSystem::requestXdgActivationToken(.., desktopFileName)`)
    pub app_id: String,
    /// `resolveServiceAlias()`: `X-KDE-AliasFor`, else `menuId()` without `.desktop`, else the entry name — the stem of the unit name
    pub unit_name: String,
    /// `m_description`: `Name`, with ` - GenericName` when there is one
    pub description: String,
    /// `m_desktopFilePath` (`SourcePath=` of the unit); `None` for bare commands with no desktop file
    pub entry_path: Option<PathBuf>,
    /// `Terminal=true`: the entry's `TerminalOptions`; the terminal itself is the person's choice at the moment of the start
    /// ([`in_terminal`])
    pub terminal: Option<Vec<String>>,
}

fn local_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    // `QUrl::toLocalFile`: the path percent-decoded
    rest.starts_with('/').then(|| PathBuf::from(crate::data::appdata::percent_decode(rest)))
}

/// The service a launcher URL names (`runApp`: `applications:` by menu id, else the `.desktop` file of a `file:` URL).
pub fn service_of(db: &ServiceDb, url: &str) -> Option<Service> {
    if let Some(id) = url.strip_prefix("applications:") {
        let id = id.split(['?', '#']).next().unwrap_or("");
        return db.by_menu_id(id).cloned();
    }
    let path = local_path(url)?;
    db.by_entry_path(&path).cloned().or_else(|| db.read_file(&path))
}

/// `backend.isApplication(url)` (`backend.cpp`): a local `.desktop` file that is an application (`KDesktopFile::isDesktopFile`, `KService`).
pub fn is_application(db: &ServiceDb, url: &str) -> bool {
    local_path(url).is_some_and(|p| p.extension().is_some_and(|e| e == "desktop") && (db.by_entry_path(&p).is_some() || db.read_file(&p).is_some()))
}

/// Split an `Exec` value into words: double quotes group, a backslash inside quotes escapes `"` `` ` `` `$` `\` (Desktop Entry spec,
/// "The Exec key"); field codes: `%%` is a percent sign, `%i` is `--icon <Icon>`, `%c` the name, `%k` the file's path, every other code
/// (`%f %F %u %U %d %D %n %N %v %m`) is dropped because no URL is passed.
pub fn exec_argv(exec: &str, service: &Service) -> Vec<String> {
    exec_argv_urls(exec, service, &[])
}

/// `KRunMX2::subst`: what one URL gives for a field code (`%u`: a local file without query or fragment as its path, any other URL as
/// it is; `%f`: the local path; `%d`: the directory of the path; `%n`: the file name).
fn subst(code: char, url: &str) -> String {
    let path = || local_path(url).map(|p| p.to_string_lossy().into_owned());
    match code {
        'u' => if url.contains(['?', '#']) { None } else { path() }.unwrap_or_else(|| url.to_string()),
        'f' => path().unwrap_or_default(),
        'd' => path().map(|p| p.rsplit_once('/').map_or(String::new(), |(d, _)| format!("{d}/"))).unwrap_or_default(),
        _ => path().map(|p| p.rsplit('/').next().unwrap_or("").to_string()).unwrap_or_default(),
    }
}

/// [`exec_argv`] with URLs (`KIO::DesktopExecParser::resultingArguments`): `%f %u %d %n` take the one URL, `%F %U %D %N` every URL;
/// an `Exec` line with none of `%f %F %u %U %n %N %d %D %v` gets ` %f` appended (`!mx1.hasSpec`: "the user forgot %f").
pub fn exec_argv_urls(exec: &str, service: &Service, urls: &[String]) -> Vec<String> {
    let appended;
    let exec = if !urls.is_empty() && !has_spec(exec) {
        appended = format!("{exec} %f");
        appended.as_str()
    } else {
        exec
    };
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quoted = false;
    let mut chars = exec.chars().peekable();
    let flush = |words: &mut Vec<String>, word: &mut String, started: &mut bool| {
        if *started {
            words.push(std::mem::take(word));
            *started = false;
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            // outside double quotes the line follows the shell (`KShell::splitArgs`): '...' is taken as it is, a backslash takes the
            // next character as it is
            '\'' if !quoted => {
                started = true;
                for n in chars.by_ref().take_while(|n| *n != '\'') {
                    word.push(n);
                }
            }
            '\\' if !quoted => {
                started = true;
                word.extend(chars.next());
            }
            '\\' if quoted => {
                if let Some(&n) = chars.peek()
                    && matches!(n, '"' | '`' | '$' | '\\')
                {
                    word.push(n);
                    chars.next();
                } else {
                    word.push('\\');
                }
                started = true;
            }
            ' ' | '\t' if !quoted => flush(&mut words, &mut word, &mut started),
            '%' => {
                let was_started = started;
                started = true;
                match chars.next() {
                    Some('%') => word.push('%'),
                    Some('i') => {
                        if !service.icon.is_empty() {
                            // `--icon` and its value are two words
                            started = was_started;
                            flush(&mut words, &mut word, &mut started);
                            words.push("--icon".to_string());
                            words.push(service.icon.clone());
                        }
                        started = false;
                    }
                    Some('c') => word.push_str(&service.name),
                    Some('k') => word.push_str(&service.entry_path.to_string_lossy()),
                    // `KRunMX2::expandEscapedMacro`: a single-URL code takes the one URL, a list code every URL, one word each
                    Some(code @ ('f' | 'u' | 'd' | 'n' | 'F' | 'U' | 'D' | 'N')) if !urls.is_empty() => {
                        let one = code.to_ascii_lowercase();
                        let taken: &[String] = if code.is_ascii_lowercase() { if urls.len() == 1 { urls } else { &[] } } else { urls };
                        let values: Vec<String> = taken.iter().map(|u| subst(one, u)).collect();
                        let whole = !was_started && chars.peek().is_none_or(|c| matches!(c, ' ' | '\t'));
                        if whole {
                            words.extend(values);
                            started = false;
                        } else {
                            word.push_str(&values.join(" "));
                        }
                    }
                    // a dropped code leaves no word behind when it was the whole word
                    Some(_) | None => started = was_started || !word.is_empty(),
                }
            }
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    flush(&mut words, &mut word, &mut started);
    words
}

/// The field codes of an `Exec` line outside quotes and `%%` (`KRunMX1`): `(hasSpec, hasUrls)`.
fn codes(exec: &str) -> Vec<char> {
    let mut out = Vec::new();
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        if c == '%'
            && let Some(n) = chars.next()
            && n != '%'
        {
            out.push(n);
        }
    }
    out
}

/// `mx1.hasSpec`: the line takes files or URLs at all.
fn has_spec(exec: &str) -> bool {
    codes(exec).iter().any(|c| "fFuUnNdDv".contains(*c))
}

/// `mx1.hasUrls`: the line takes URLs (`%u %U`), not only local files.
fn has_urls(exec: &str) -> bool {
    codes(exec).iter().any(|c| "uU".contains(*c))
}

/// `KService::allowMultipleFiles`: one process takes every URL (`%F %U %N %D`); else `ApplicationLauncherJob` starts one per URL.
fn allows_multiple(exec: &str) -> bool {
    codes(exec).iter().any(|c| "FUND".contains(*c))
}

/// Why a launcher URL gave no plan. The person is told in words (`launch.reason.*`, `dbus::notify_person`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// the URL names no application: a menu id nobody has, a `.desktop` file that is gone, a `preferred:` URL
    NoEntry,
    /// the `Exec` line has no word left once the field codes are dropped
    NoCommand,
    /// the system took the start and refused it (a failed `StartTransientUnit`, a `spawn` that failed for another reason)
    Refused,
    /// the program file is not there (`spawn` said `NotFound`)
    Missing,
    /// a URL that is not a local file for an `Exec` line that takes only files (KIO downloads it first with `kioexec`; not translated)
    RemoteFile,
}

impl Reason {
    /// The string key of the sentence the person reads; `None` when the person is not told.
    fn key(self) -> Option<&'static str> {
        match self {
            Reason::NoEntry => Some("launch.reason.entry"),
            Reason::NoCommand => Some("launch.reason.command"),
            Reason::Refused => Some("launch.reason.system"),
            Reason::Missing => Some("launch.reason.missing"),
            Reason::RemoteFile => None,
        }
    }

    /// The journal's words for the same refusal.
    fn log_text(self) -> &'static str {
        match self {
            Reason::NoEntry => "no service for the url (preferred: urls and missing entries are not resolved)",
            Reason::NoCommand => "empty Exec",
            Reason::Refused => "the system refused the start",
            Reason::Missing => "the program file is not there",
            Reason::RemoteFile => "a remote url for an application that takes only local files (kioexec is not translated)",
        }
    }
}

/// A refused launch: which program (as the person knows it) and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub name: String,
    pub reason: Reason,
}

/// The program a launcher URL means, for a URL that names no service: the menu id or the file name without `.desktop`.
fn name_of_url(url: &str) -> String {
    let rest = url.strip_prefix("applications:").map(str::to_string).or_else(|| local_path(url).and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned())));
    let rest = rest.unwrap_or_else(|| url.to_string());
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    rest.strip_suffix(".desktop").unwrap_or(rest).to_string()
}

/// The plan for a launcher URL, or the reason there is none (`runApp` does nothing then). Pure: no log, no notification.
/// Desktop file parsing and path canonicalization are pre-cached in `ServiceDb`, avoiding synchronous UI-thread disk I/O.
pub fn try_plan(db: &ServiceDb, url: &str) -> Result<Plan, Refusal> {
    let Some(service) = service_of(db, url) else {
        return Err(Refusal { name: name_of_url(url), reason: Reason::NoEntry });
    };
    let argv = exec_argv(&service.exec, &service);
    if argv.is_empty() {
        return Err(Refusal { name: service.name, reason: Reason::NoCommand });
    }
    Ok(plan_of(&service, argv))
}

/// `requestOpenUrls` → `runApp(appData, urls)` → `ApplicationLauncherJob(service).setUrls(urls)`: the plans that open `urls` with the
/// application of a launcher URL — one process for all of them when the `Exec` line takes a list (`%F %U`), else one per URL.
pub fn try_plans_with_urls(db: &ServiceDb, url: &str, urls: &[String]) -> Result<Vec<Plan>, Refusal> {
    let Some(service) = service_of(db, url) else {
        return Err(Refusal { name: name_of_url(url), reason: Reason::NoEntry });
    };
    if !has_urls(&service.exec) && urls.iter().any(|u| local_path(u).is_none()) {
        return Err(Refusal { name: service.name, reason: Reason::RemoteFile });
    }
    let groups: Vec<&[String]> = if urls.len() > 1 && !allows_multiple(&service.exec) { urls.chunks(1).collect() } else { vec![urls] };
    let mut plans = Vec::new();
    for group in groups {
        let argv = exec_argv_urls(&service.exec, &service, group);
        if argv.is_empty() {
            return Err(Refusal { name: service.name, reason: Reason::NoCommand });
        }
        plans.push(plan_of(&service, argv));
    }
    Ok(plans)
}

/// [`try_plans_with_urls`] with the refusal logged and told like [`plan`]'s.
pub fn plans_with_urls(db: &ServiceDb, url: &str, urls: &[String]) -> Vec<Plan> {
    match try_plans_with_urls(db, url, urls) {
        Ok(plans) => plans,
        Err(refusal) => {
            log::warn("run-app-skipped", &[("url", url), ("reason", refusal.reason.log_text())]);
            tell_later(refusal.name, refusal.reason);
            Vec::new()
        }
    }
}

fn plan_of(service: &Service, argv: Vec<String>) -> Plan {
    let cwd = service.path.clone();
    let menu_stem = service.menu_id.strip_suffix(".desktop").unwrap_or(&service.menu_id);
    let unit_name = service.alias_for.clone()
        .unwrap_or_else(|| if menu_stem.is_empty() { service.entry_name.clone() } else { menu_stem.to_string() });
    let description = if service.generic_name.is_empty() { service.name.clone() } else { format!("{} - {}", service.name, service.generic_name) };
    let entry_path = service.canonical_path.clone();
    let terminal = service.terminal.then(|| exec_argv(&service.terminal_options, service));
    Plan { argv, cwd, app_id: service.entry_name.clone(), unit_name, description, entry_path: Some(entry_path), terminal }
}

/// The plan for a launcher URL; `None` when the URL names no application. A refusal is a journal line and, for the reasons the
/// person can act on, a notification (sent from the `run-app` thread, not waited for).
pub fn plan(db: &ServiceDb, url: &str) -> Option<Plan> {
    match try_plan(db, url) {
        Ok(plan) => Some(plan),
        Err(refusal) => {
            log::warn("run-app-skipped", &[("url", url), ("reason", refusal.reason.log_text())]);
            tell_later(refusal.name, refusal.reason);
            None
        }
    }
}

/// Tell the person the program `name` did not start. Runs on the calling thread: call it from a worker, never from the event loop.
fn tell_now(name: &str, reason: Reason) {
    let Some(key) = reason.key() else { return };
    let Some(bus) = session() else { return };
    let strings = crate::data::strings::Strings::load(&|key| std::env::var(key).ok());
    let body = format!("{name}\n{}", strings.t(key));
    if let Err(e) = crate::dbus::notify_person::send(bus, strings.t("launch.title"), &body) {
        log::warn("run-app-notify-failed", &[("app", name), ("error", &e.to_string())]);
    }
}

/// `tell_now` from the `run-app` thread: the caller is the event loop, which must not open the bus or read the strings itself.
fn tell_later(name: String, reason: Reason) {
    if reason.key().is_none() {
        return;
    }
    let started = std::thread::Builder::new().name("run-app".into()).spawn({
        let name = name.clone();
        move || tell_now(&name, reason)
    });
    if let Err(e) = started {
        log::warn("run-app-thread-failed", &[("app", &name), ("error", &e.to_string())]);
    }
}

/// A plan for a bare argv (no desktop file). `CommandLauncherJob` semantics: the unit stem is the basename of `argv[0]`.
/// `None` when `argv` is empty or `argv[0]` is empty.
pub fn command(argv: Vec<String>) -> Option<Plan> {
    let first = argv.first().filter(|a| !a.is_empty())?;
    let name = std::path::Path::new(first).file_name()?.to_string_lossy().into_owned();
    Some(Plan { argv, cwd: None, app_id: name.clone(), unit_name: name.clone(), description: name, entry_path: None, terminal: None })
}

/// A plan for a shell command (`/bin/sh -c <text>`). `None` for empty or all-whitespace text.
/// The unit stem is the basename of the first whitespace-separated word of `text`; a word that is no file name (`.` of
/// `. env && program`, `..`, `/`) gives `sh`: the command does not depend on what its unit is called.
pub fn shell(text: &str) -> Option<Plan> {
    let first_word = text.split_whitespace().next()?;
    let name = std::path::Path::new(first_word).file_name().map_or_else(|| "sh".to_string(), |name| name.to_string_lossy().into_owned());
    let argv = vec!["/bin/sh".to_string(), "-c".to_string(), text.to_string()];
    Some(Plan { argv, cwd: None, app_id: name.clone(), unit_name: name.clone(), description: name, entry_path: None, terminal: None })
}

/// `Terminal=true` (`DesktopExecParser::resultingArguments`): the command in the terminal of the person's choice
/// (`TerminalApplication` of kdeglobals, a command line of its own; konsole without one), told to run it with `-e`.
fn in_terminal(plan: &mut Plan, terminal: &str) {
    let Some(options) = plan.terminal.take() else { return };
    let mut argv = exec_argv(terminal, &Service::default());
    if argv.is_empty() {
        argv.push("konsole".into());
    }
    if argv == ["konsole"]
        && let Some(dir) = &plan.cwd
    {
        argv.extend(["--workdir".into(), dir.display().to_string()]);
    }
    argv.extend(options);
    argv.push("-e".into());
    argv.append(&mut plan.argv);
    plan.argv = argv;
}

/// `KProcessRunner::LaunchMode`, decided once (`SystemdProcessRunner::modeAvailable`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LaunchMode {
    Forking,
    SystemdAsService,
}

const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";

/// The session bus connection the launches share (opened on the first launch, inside the `run-app` thread; a bus that cannot be
/// reached is forking mode).
fn session() -> Option<&'static zbus::blocking::Connection> {
    static BUS: std::sync::OnceLock<Option<zbus::blocking::Connection>> = std::sync::OnceLock::new();
    BUS.get_or_init(|| match crate::dbus::connect_session() {
        Ok(c) => Some(c),
        Err(e) => {
            log::warn("run-app-bus", &[("error", &e.to_string())]);
            None
        }
    })
    .as_ref()
}

/// `calculateLaunchMode` (`systemdprocessrunner.cpp:26-55`): the manager's `Version`; none → forking, < 250 → (scope, not translated:
/// forking), else service.
fn launch_mode() -> LaunchMode {
    // only an answer is remembered: a manager that did not answer once (it was reloading) is asked again at the next launch
    static MODE: std::sync::OnceLock<LaunchMode> = std::sync::OnceLock::new();
    if let Some(mode) = MODE.get() {
        return *mode;
    }
    {
        let version = session().and_then(|bus| {
            let reply = bus.call_method(Some(SYSTEMD), SYSTEMD_PATH, Some("org.freedesktop.DBus.Properties"), "Get", &(MANAGER, "Version")).ok()?;
            let value: zbus::zvariant::OwnedValue = reply.body().deserialize().ok()?;
            let text: String = value.try_into().ok()?;
            text.split(|c: char| !c.is_ascii_digit()).next().and_then(|n| n.parse::<u32>().ok())
        });
        let mode = match version {
            None => {
                log::warn("run-app-mode", &[("mode", "forking"), ("reason", "failed to determine systemd version")]);
                LaunchMode::Forking
            }
            Some(v) if v < 250 => {
                log::warn("run-app-mode", &[("mode", "forking"), ("reason", "systemd < 250 would be scope mode, not translated")]);
                LaunchMode::Forking
            }
            Some(_) => LaunchMode::SystemdAsService,
        };
        log::info("run-app-mode", &[("mode", if mode == LaunchMode::Forking { "forking" } else { "systemd-service" })]);
        if version.is_some() {
            let _ = MODE.set(mode);
        }
        mode
    }
}

/// `KProcessRunner::escapeUnitName`: only alphanumerics, `:`, `_` and `.` stay; every other byte becomes `\xNN`.
pub fn escape_unit_name(input: &str) -> String {
    let mut res = String::with_capacity(input.len());
    for &c in input.as_bytes() {
        if c.is_ascii_alphanumeric() || c == b':' || c == b'_' || c == b'.' {
            res.push(c as char);
        } else {
            res.push_str(&format!("\\x{c:02x}"));
        }
    }
    res
}

/// `QUuid::createUuid().toString(QUuid::Id128)`: 32 hex digits of a random uuid (kernel randomness; the clock as the last resort).
fn uuid_id128() -> String {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    if std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes)).is_err() {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        bytes = t.to_ne_bytes();
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// What systemd tells ONE service about itself: the socket for its readiness and watchdog messages, its sockets, its
/// invocation, its journal stream, its memory-pressure file. The panel is such a service (`Type=notify`), and a program it
/// starts is not: with the panel's `NOTIFY_SOCKET` in its environment RustDesk's children wrote to systemd several times a
/// second, each message refused with a journal line ("Got notification message from PID ..., but reception is disabled",
/// 191 731 lines in one boot: night test 15.11, C-16). plasmashell, whose launch this is, drops the variable itself
/// (`sd_notify(unset_environment = 1)`), so the programs it starts never see one.
const OF_THIS_SERVICE_ONLY: [&str; 11] = ["NOTIFY_SOCKET", "WATCHDOG_PID", "WATCHDOG_USEC", "LISTEN_PID", "LISTEN_FDS", "LISTEN_FDNAMES",
    "INVOCATION_ID", "JOURNAL_STREAM", "SYSTEMD_EXEC_PID", "MEMORY_PRESSURE_WATCH", "MEMORY_PRESSURE_WRITE"];

/// `prepareEnvironment`: the inherited environment plus the launch variables, less every name systemd would refuse (empty, leading digit,
/// a character outside `[A-Za-z0-9_]`), as `KEY=value` strings.
fn unit_environment(extra: &[(&str, String)]) -> Vec<String> {
    environment_of(std::env::vars_os(), extra)
}

/// `unit_environment` over a given environment. A variable whose name or value is not UTF-8 is dropped with the same log line as an
/// illegal name: `std::env::vars()` panics on one, and that was the panel gone at every launch of an application (P3-4).
fn environment_of(inherited: impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)>, extra: &[(&str, String)]) -> Vec<String> {
    let allowed = |k: &str| !k.is_empty() && !k.starts_with(|c: char| c.is_ascii_digit()) && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let mut vars: Vec<(String, String)> = inherited
        .filter_map(|(k, v)| match (k.into_string(), v.into_string()) {
            (Ok(k), Ok(v)) => Some((k, v)),
            (k, _) => {
                log::warn("run-app-env-dropped", &[("variable", &k.unwrap_or_else(|raw| raw.to_string_lossy().into_owned())), ("reason", "not UTF-8")]);
                None
            }
        })
        .filter(|(k, _)| !OF_THIS_SERVICE_ONLY.contains(&k.as_str()) && !extra.iter().any(|(e, _)| e == k))
        .collect();
    vars.extend(extra.iter().map(|(k, v)| (k.to_string(), v.clone())));
    vars.into_iter()
        .filter(|(k, _)| {
            let ok = allowed(k);
            if !ok {
                log::warn("run-app-env-dropped", &[("variable", k)]);
            }
            ok
        })
        .map(|(k, v)| format!("{k}={v}"))
        .collect()
}

/// `SystemdProcessRunner::startProcess`: `StartTransientUnit("app-<id>@<uuid>.service", "fail", {Type, ExitType, Slice, Description,
/// SourcePath, Environment, WorkingDirectory, ExecStart}, [])`. Arguments have `$` doubled (`escapeArguments`: systemd would substitute).
fn start_transient_service(bus: &zbus::blocking::Connection, plan: &Plan, env: Vec<String>) -> zbus::Result<String> {
    if plan.argv.first().is_none_or(String::is_empty) {
        return Err(zbus::Error::Failure("empty argv".into()));
    }
    let unit = format!("app-{}@{}.service", escape_unit_name(&plan.unit_name), uuid_id128());
    let props = unit_properties(plan, env);
    let aux: Vec<(String, Vec<(String, zbus::zvariant::Value)>)> = Vec::new();
    bus.call_method(Some(SYSTEMD), SYSTEMD_PATH, Some(MANAGER), "StartTransientUnit", &(unit.as_str(), "fail", props, aux))?;
    Ok(unit)
}

/// Build the systemd unit property list for `StartTransientUnit`. Pure (no bus), so it is testable.
pub fn unit_properties(plan: &Plan, env: Vec<String>) -> Vec<(&'static str, zbus::zvariant::Value<'static>)> {
    use zbus::zvariant::Value;
    let argv: Vec<String> = plan.argv.iter().map(|a| a.replace('$', "$$")).collect();
    let Some(program) = plan.argv.first() else { return Vec::new() };
    // systemd looks a bare program name up in its own built-in list of directories, not in the session's PATH: a program in
    // ~/.local/bin or /opt did not start and nothing said why (P3-3). The name is resolved here, with the PATH the panel has (the
    // session's); a name that is not found goes as it is and systemd reports the failure.
    let program = find_program(program, std::env::var_os("PATH").as_deref()).unwrap_or_else(|| program.clone());
    let cwd = plan.cwd.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let exec: Vec<(String, Vec<String>, bool)> = vec![(program, argv, false)];
    let mut props: Vec<(&'static str, Value<'static>)> = vec![
        ("Type", Value::from("simple")),
        ("ExitType", Value::from("cgroup")),
        ("Slice", Value::from("app.slice")),
        // an application that exits with an error must not stay behind as a `failed` unit for the rest of the session (P3-14)
        ("CollectMode", Value::from("inactive-or-failed")),
        ("Description", Value::from(plan.description.clone())),
        ("Environment", Value::from(env)),
        ("WorkingDirectory", Value::from(cwd)),
        ("ExecStart", Value::from(exec)),
    ];
    if let Some(ref path) = plan.entry_path {
        props.push(("SourcePath", Value::from(path.to_string_lossy().into_owned())));
    }
    props
}

/// The file a bare program name (`kitty`, no `/` in it) means in `path` (the value of `PATH`), as `execvp` finds it: the first
/// directory that holds an executable regular file of that name. `None` for a name with a `/`, an empty one, and one nothing holds.
fn find_program(name: &str, path: Option<&std::ffi::OsStr>) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    if name.is_empty() || name.contains('/') {
        return None;
    }
    std::env::split_paths(path?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|file| std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
        .and_then(|file| file.into_os_string().into_string().ok())
}

/// `ForkingProcessRunner`: a detached child, reaped by a thread that sleeps in `waitpid`.
fn fork_detached(plan: &Plan, env: &[(&str, String)]) {
    use std::process::{Command, Stdio};
    let Some((program, args)) = plan.argv.split_first() else { return };
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(dir) = &plan.cwd {
        cmd.current_dir(dir);
    }
    for name in OF_THIS_SERVICE_ONLY {
        cmd.env_remove(name);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    match cmd.spawn() {
        Ok(mut child) => {
            log::info("run-app", &[("app", &plan.app_id), ("program", program), ("mode", "forking"), ("token", if env.is_empty() { "no" } else { "yes" })]);
            let reaper = std::thread::Builder::new().name("reap".into()).spawn(move || {
                let _ = child.wait();
            });
            if let Err(e) = reaper {
                log::warn("spawn-reaper-failed", &[("program", program), ("error", &e.to_string())]);
            }
        }
        Err(e) => {
            log::warn("spawn-failed", &[("program", program), ("error", &e.to_string())]);
            tell_now(&plan.description, if e.kind() == std::io::ErrorKind::NotFound { Reason::Missing } else { Reason::Refused });
        }
    }
}

/// Start it, detached: as a transient systemd service when the session has systemd, else forked. `token` goes to `XDG_ACTIVATION_TOKEN`
/// and `DESKTOP_STARTUP_ID`. Launch mode checking, D-Bus calls, and process forking run on a background worker thread so the UI event loop never waits.
pub fn spawn(plan: &Plan, token: Option<&str>) {
    let env: Vec<(&'static str, String)> = token.filter(|t| !t.is_empty()).map(|t| crate::wayland::plasma_window::launch_env(t).to_vec()).unwrap_or_default();
    let mut own = plan.clone();
    let started = std::thread::Builder::new().name("run-app".into()).spawn(move || {
        if own.terminal.is_some() {
            in_terminal(&mut own, &crate::data::sessionconfig::terminal_application(&|key| std::env::var(key).ok()));
        }
        if launch_mode() == LaunchMode::Forking {
            fork_detached(&own, &env);
            return;
        }
        let Some(bus) = session() else { return fork_detached(&own, &env) };
        let unit_env = unit_environment(&env);
        match start_transient_service(bus, &own, unit_env) {
            Ok(unit) => log::info("run-app", &[("app", &own.app_id), ("unit", &unit), ("mode", "systemd-service"), ("token", if env.is_empty() { "no" } else { "yes" })]),
            // KIO: `systemdError` — the launch is reported failed, nothing else is tried
            Err(e) => {
                log::warn("run-app-systemd-failed", &[("app", &own.app_id), ("error", &e.to_string())]);
                tell_now(&own.description, Reason::Refused);
            }
        }
    });
    if let Err(e) = started {
        log::warn("run-app-thread-failed", &[("app", &plan.app_id), ("error", &e.to_string())]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn service(exec: &str) -> Service {
        Service {
            menu_id: "x.desktop".into(),
            entry_path: PathBuf::from("/usr/share/applications/x.desktop"),
            entry_name: "x".into(),
            name: "The X".into(),
            generic_name: String::new(),
            comment: String::new(),
            icon: "xicon".into(),
            startup_wm_class: String::new(),
            exec: exec.into(),
            no_display: false,
            terminal: false,
            terminal_options: String::new(),
            path: None,
            alias_for: None,
            canonical_path: PathBuf::from("/usr/share/applications/x.desktop"),
        }
    }

    fn argv(exec: &str) -> Vec<String> {
        exec_argv(exec, &service(exec))
    }

    /// Outside double quotes the line follows the shell: '...' is one word, a backslash keeps the next character. The entry's own
    /// escapes are undone before that (Wine writes four backslashes for one).
    #[test]
    fn single_quotes_and_backslashes_outside_quotes_follow_the_shell() {
        assert_eq!(argv("sh -c 'a b' c"), ["sh", "-c", "a b", "c"]);
        assert_eq!(argv("a ''"), ["a", ""]);
        let dir = crate::scratch::ScratchDir::new("exec-escapes");
        let entry = |line: &str| {
            fs::write(dir.join("x.desktop"), format!("[Desktop Entry]\nType=Application\nName=X\nExec={line}\n")).expect("entry");
            let db = ServiceDb::scan(vec![dir.to_path_buf()], Vec::new());
            argv(&db.by_menu_id("x.desktop").expect("scanned").exec)
        };
        assert_eq!(entry(r#"env WINEPREFIX="/h/.wine" wine C:\\\\Start\\ Menu\\\\X.lnk"#), ["env", "WINEPREFIX=/h/.wine", "wine", r"C:\Start Menu\X.lnk"]);
        assert_eq!(entry(r#"/bin/sh -c "\\$SHELL -i -c 'x y'""#), ["/bin/sh", "-c", "$SHELL -i -c 'x y'"]);
    }

    fn with(exec: &str, urls: &[&str]) -> Vec<String> {
        let urls: Vec<String> = urls.iter().map(|u| u.to_string()).collect();
        exec_argv_urls(exec, &service(exec), &urls)
    }

    #[test]
    fn dropped_urls_fill_the_field_codes_as_kio_does() {
        // `%f`: the local path, percent-decoded; `%u`: a local file as its path, another URL as it is
        assert_eq!(with("app %f", &["file:///home/u/a%20b.txt"]), vec!["app", "/home/u/a b.txt"]);
        assert_eq!(with("app %u", &["file:///x/y"]), vec!["app", "/x/y"]);
        assert_eq!(with("app %u", &["https://kde.org/?q=1"]), vec!["app", "https://kde.org/?q=1"]);
        assert_eq!(with("app %u", &["file:///x/y?q"]), vec!["app", "file:///x/y?q"], "a query keeps the URL form");
        // list codes take every URL, one word each, in place
        assert_eq!(with("app --open %F --end", &["file:///a", "file:///b"]), vec!["app", "--open", "/a", "/b", "--end"]);
        assert_eq!(with("app %U", &["file:///a", "smb://h/b"]), vec!["app", "/a", "smb://h/b"]);
        assert_eq!(with("app %d %n", &["file:///a/b/c.txt"]), vec!["app", "/a/b/", "c.txt"]);
        // no file code at all: ` %f` is appended (`!hasSpec`)
        assert_eq!(with("app --new-window", &["file:///a"]), vec!["app", "--new-window", "/a"]);
        // no URLs: the codes are dropped as before
        assert_eq!(with("app %U", &[]), vec!["app"]);
    }

    #[test]
    fn a_single_file_application_is_started_once_per_url_and_a_remote_url_needs_url_support() {
        let dir = crate::scratch::ScratchDir::new("runapp-657");
        let apps = dir.join("applications");
        fs::create_dir_all(&apps).unwrap();
        fs::write(apps.join("one.desktop"), "[Desktop Entry]\nType=Application\nName=One\nExec=one %f\n").unwrap();
        fs::write(apps.join("many.desktop"), "[Desktop Entry]\nType=Application\nName=Many\nExec=many %U\n").unwrap();
        let db = ServiceDb::scan(vec![apps.clone()], Vec::new());
        let urls = vec!["file:///a".to_string(), "file:///b".to_string()];
        let one = try_plans_with_urls(&db, "applications:one.desktop", &urls).unwrap();
        assert_eq!(one.iter().map(|p| p.argv.clone()).collect::<Vec<_>>(), vec![vec!["one".to_string(), "/a".into()], vec!["one".to_string(), "/b".into()]]);
        let many = try_plans_with_urls(&db, "applications:many.desktop", &urls).unwrap();
        assert_eq!(many.iter().map(|p| p.argv.clone()).collect::<Vec<_>>(), vec![vec!["many".to_string(), "/a".into(), "/b".into()]]);
        let remote = vec!["https://kde.org/".to_string()];
        assert_eq!(try_plans_with_urls(&db, "applications:one.desktop", &remote).unwrap_err().reason, Reason::RemoteFile);
        assert!(try_plans_with_urls(&db, "applications:many.desktop", &remote).is_ok());
        assert!(is_application(&db, &format!("file://{}", apps.join("one.desktop").display())));
        assert!(!is_application(&db, "file:///etc/hostname"));
    }

    #[test]
    fn field_codes_for_urls_are_dropped_and_words_split_on_blanks() {
        assert_eq!(argv("kitty"), ["kitty"]);
        assert_eq!(argv("firefox %u"), ["firefox"]);
        assert_eq!(argv("gimp-2.10 %U --new-window"), ["gimp-2.10", "--new-window"]);
        assert_eq!(argv("  a   b  "), ["a", "b"]);
    }

    #[test]
    fn quotes_group_and_escape() {
        assert_eq!(argv(r#"sh -c "echo \"hi\" %f""#), ["sh", "-c", r#"echo "hi" "#]);
        assert_eq!(argv(r#""/opt/My App/run" --x"#), ["/opt/My App/run", "--x"]);
        assert_eq!(argv(r#"a "" b"#), ["a", "", "b"], "an empty quoted word stays a word");
    }

    #[test]
    fn percent_codes_icon_name_path_and_a_literal_percent() {
        assert_eq!(argv("app %i %c %k"), ["app", "--icon", "xicon", "The X", "/usr/share/applications/x.desktop"]);
        assert_eq!(argv("app 100%%"), ["app", "100%"]);
        assert_eq!(argv("app %F"), ["app"]);
    }

    #[test]
    fn a_plan_reads_exec_path_and_wraps_terminal_apps() {
        let root = crate::scratch::ScratchDir::new("runapp-700");
        let apps = root.join("applications");
        fs::create_dir_all(&apps).expect("mkdir");
        fs::write(apps.join("kitty.desktop"), "[Desktop Entry]\nType=Application\nName=kitty\nExec=kitty --single-instance %U\nPath=/tmp\n").expect("write");
        fs::write(apps.join("htop.desktop"), "[Desktop Entry]\nType=Application\nName=htop\nExec=htop -d 5\nPath=/tmp\nTerminal=true\nTerminalOptions=--hold\n").expect("write");
        let db = ServiceDb::scan(vec![apps.clone()], vec![]);
        let p = plan(&db, "applications:kitty.desktop").expect("plan");
        assert_eq!(p.argv, ["kitty", "--single-instance"]);
        assert_eq!(p.cwd, Some(PathBuf::from("/tmp")));
        assert_eq!(p.app_id, "kitty");
        let mut p = try_plan(&db, "applications:htop.desktop").expect("plan");
        in_terminal(&mut p, "kitty --single-instance");
        assert_eq!(p.argv, ["kitty", "--single-instance", "--hold", "-e", "htop", "-d", "5"]);
        let mut p = try_plan(&db, "applications:htop.desktop").expect("plan");
        in_terminal(&mut p, "");
        assert_eq!(p.argv, ["konsole", "--workdir", "/tmp", "--hold", "-e", "htop", "-d", "5"]);
        assert_eq!(try_plan(&db, "applications:nothing.desktop"), Err(Refusal { name: "nothing".into(), reason: Reason::NoEntry }));
        let by_file = plan(&db, &format!("file://{}", apps.join("kitty.desktop").display())).expect("file url");
        assert_eq!(by_file.argv[0], "kitty");
    }

    #[test]
    fn unit_name_escape_matches_kio() {
        assert_eq!(escape_unit_name("firefox-developer-edition"), "firefox\\x2ddeveloper\\x2dedition");
        assert_eq!(escape_unit_name("org.kde.dolphin"), "org.kde.dolphin");
        assert_eq!(escape_unit_name("a b/é"), "a\\x20b\\x2f\\xc3\\xa9");
    }

    #[test]
    fn an_environment_variable_that_is_not_utf8_is_dropped_not_a_panic() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let bad = OsString::from_vec(vec![0x66, 0x6f, 0xff]);
        let inherited = vec![(OsString::from("GOOD"), OsString::from("1")), (OsString::from("BAD_VALUE"), bad.clone()), (bad, OsString::from("x")), (OsString::from("TOKEN"), OsString::from("old"))];
        assert_eq!(environment_of(inherited.into_iter(), &[("TOKEN", "new".into())]), ["GOOD=1", "TOKEN=new"]);
    }

    #[test]
    fn what_systemd_told_the_panel_about_itself_is_not_handed_to_a_started_program() {
        use std::ffi::OsString;
        let inherited = vec![("NOTIFY_SOCKET", "/run/user/1000/systemd/notify"), ("PATH", "/usr/bin"), ("WATCHDOG_USEC", "1"), ("JOURNAL_STREAM", "9:1"), ("INVOCATION_ID", "ab")]
            .into_iter().map(|(k, v)| (OsString::from(k), OsString::from(v)));
        assert_eq!(environment_of(inherited, &[("XDG_ACTIVATION_TOKEN", "t".into())]), ["PATH=/usr/bin", "XDG_ACTIVATION_TOKEN=t"]);
    }

    #[test]
    fn a_bare_program_name_is_resolved_in_the_given_path_and_the_unit_is_collected() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::scratch::ScratchDir::new("runapp-745");
        let (empty, bin) = (dir.join("empty"), dir.join("bin"));
        std::fs::create_dir_all(&empty).expect("mkdir");
        std::fs::create_dir_all(&bin).expect("mkdir");
        std::fs::write(bin.join("tool"), "#!/bin/sh\n").expect("write");
        std::fs::write(bin.join("data"), "not a program").expect("write");
        std::fs::set_permissions(bin.join("tool"), std::fs::Permissions::from_mode(0o755)).expect("chmod");
        std::fs::set_permissions(bin.join("data"), std::fs::Permissions::from_mode(0o644)).expect("chmod");
        let path = std::env::join_paths([&empty, &bin]).expect("PATH");
        assert_eq!(find_program("tool", Some(&path)), Some(bin.join("tool").to_string_lossy().into_owned()));
        assert_eq!(find_program("data", Some(&path)), None, "not executable");
        assert_eq!(find_program("missing", Some(&path)), None);
        assert_eq!(find_program("/usr/bin/tool", Some(&path)), None, "a path is not looked up");
        assert_eq!(find_program("tool", None), None);
        let props = unit_properties(&command(vec!["sh".to_string(), "-c".to_string(), "echo $HOME 100%".to_string()]).expect("plan"), vec![]);
        assert!(props.iter().any(|(k, v)| *k == "CollectMode" && *v == zbus::zvariant::Value::from("inactive-or-failed")));
        let exec = props.iter().find(|(k, _)| *k == "ExecStart").map(|(_, v)| format!("{v:?}")).expect("ExecStart");
        assert!(exec.contains("/sh\""), "the program is an absolute path: {exec}");
        assert!(exec.contains("echo $$HOME 100%"), "arguments: `$` doubled, `%` as it is: {exec}");
    }

    #[test]
    fn unit_environment_drops_illegal_names() {
        let env = unit_environment(&[("XDG_ACTIVATION_TOKEN", "t".into())]);
        assert!(env.iter().any(|e| e == "XDG_ACTIVATION_TOKEN=t"));
        assert!(env.iter().all(|e| { let k = e.split_once('=').map(|(k, _)| k).unwrap_or(""); !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') }));
        assert_eq!(uuid_id128().len(), 32);
    }

    #[test]
    fn command_plan_uses_basename_of_argv0_as_unit_name() {
        let p = command(["kitty", "--class", "btop-float", "-e", "btop"].map(String::from).to_vec()).expect("command plan");
        assert_eq!(p.unit_name, "kitty");
        assert_eq!(p.app_id, "kitty");
        assert_eq!(p.argv, ["kitty", "--class", "btop-float", "-e", "btop"]);
        assert_eq!(p.entry_path, None);
        assert!(command(vec![]).is_none());
        assert!(command(vec![String::new()]).is_none());
    }

    #[test]
    fn shell_plan_uses_basename_of_first_word_as_unit_name() {
        let p = shell("notify-send 'a b'").expect("shell plan");
        assert_eq!(p.argv, ["/bin/sh", "-c", "notify-send 'a b'"]);
        assert_eq!(p.unit_name, "notify-send");
        assert_eq!(p.entry_path, None);
        assert!(shell("   ").is_none());
        assert!(shell("").is_none());
    }

    #[test]
    fn a_shell_command_whose_first_word_is_no_file_name_still_runs() {
        for text in [". ~/.config/env && program", ".. && ls", "/ ; true", "./ x"] {
            let p = shell(text).unwrap_or_else(|| panic!("no plan for {text}"));
            assert_eq!(p.argv, ["/bin/sh", "-c", text]);
            assert_eq!(p.unit_name, "sh", "{text}");
        }
    }

    #[test]
    fn unit_properties_omits_source_path_when_entry_path_is_none() {
        let p = command(vec!["kitty".to_string()]).expect("plan");
        let props = unit_properties(&p, vec![]);
        assert!(props.iter().all(|(k, _)| *k != "SourcePath"), "SourcePath must be absent when entry_path is None");

        // A plan with entry_path: Some should include SourcePath
        let p2 = Plan {
            argv: vec!["kitty".to_string()],
            cwd: None,
            app_id: "kitty".to_string(),
            unit_name: "kitty".to_string(),
            description: "kitty".to_string(),
            entry_path: Some(PathBuf::from("/usr/share/applications/kitty.desktop")),
            terminal: None,
        };
        let props2 = unit_properties(&p2, vec![]);
        assert!(props2.iter().any(|(k, _)| *k == "SourcePath"), "SourcePath must be present when entry_path is Some");
    }

    #[test]
    fn plan_does_not_read_from_disk_after_scan() {
        let root = crate::scratch::ScratchDir::new("runapp-817");
        let apps = root.join("applications");
        fs::create_dir_all(&apps).expect("mkdir");
        fs::write(apps.join("app.desktop"), "[Desktop Entry]\nType=Application\nName=App\nExec=app --run\nPath=/custom/cwd\nX-KDE-AliasFor=aliased-app\n").expect("write");
        fs::write(apps.join("term.desktop"), "[Desktop Entry]\nType=Application\nName=Term\nExec=term\nTerminal=true\n").expect("write");

        let db = ServiceDb::scan(vec![apps.clone()], vec![]);

        // Delete the desktop files from disk to prove plan() does not read them again
        fs::remove_file(apps.join("app.desktop")).expect("remove app.desktop");
        fs::remove_file(apps.join("term.desktop")).expect("remove term.desktop");

        // plan() should succeed using the pre-cached metadata from ServiceDb
        let p = plan(&db, "applications:app.desktop").expect("plan must succeed without file on disk");
        assert_eq!(p.argv, ["app", "--run"]);
        assert_eq!(p.cwd, Some(PathBuf::from("/custom/cwd")));
        assert_eq!(p.unit_name, "aliased-app");

        // Terminal=true too comes from the pre-cached ServiceDb
        assert_eq!(try_plan(&db, "applications:term.desktop").expect("plan").terminal, Some(Vec::new()));
    }

    #[test]
    fn a_refusal_names_the_program_and_the_reason_the_person_is_told() {
        let root = crate::scratch::ScratchDir::new("runapp-844");
        let apps = root.join("applications");
        fs::create_dir_all(&apps).expect("mkdir");
        fs::write(apps.join("blank.desktop"), "[Desktop Entry]\nType=Application\nName=Blank\nExec=%U\n").expect("write");
        let db = ServiceDb::scan(vec![apps.clone()], vec![]);
        assert_eq!(try_plan(&db, "applications:blank.desktop"), Err(Refusal { name: "Blank".into(), reason: Reason::NoCommand }));
        let gone = format!("file://{}", apps.join("gone.desktop").display());
        assert_eq!(try_plan(&db, &gone), Err(Refusal { name: "gone".into(), reason: Reason::NoEntry }));
        assert_eq!(name_of_url("applications:org.kde.dolphin.desktop?x=1"), "org.kde.dolphin");
        // every reason the person is told has a sentence in the dictionary
        let strings = crate::data::strings::Strings::english();
        for reason in [Reason::NoEntry, Reason::NoCommand, Reason::Refused, Reason::Missing] {
            let key = reason.key().expect("told");
            assert_ne!(strings.t(key), key, "{key} is missing from en.json");
        }
        assert_ne!(strings.t("launch.title"), "launch.title");
    }
}
