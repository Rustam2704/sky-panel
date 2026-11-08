//! `runApp(appData)` of libtaskmanager (`tasktools.cpp:553-577`): start the application a launcher URL names. The original resolves the URL to a
//! `KService` (`applications:<menu id>`, `file://...desktop`) and runs `KIO::ApplicationLauncherJob(service)`; this is that job for a service with
//! no URLs: the `Exec` line with its field codes dropped (`KIO::DesktopExecParser`), the `Path=` directory, and the activation token of the
//! click in the environment (`XDG_ACTIVATION_TOKEN`, `DESKTOP_STARTUP_ID`), the process detached.
//!
//! Not translated (did not find them needed for the owner's applications; the log names them when met): `preferred:` URLs
//! (`defaultApplication`, mimeapps), `Terminal=true` entries (KIO wraps them in the configured terminal emulator), D-Bus activation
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
}

fn local_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    rest.starts_with('/').then(|| PathBuf::from(rest))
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

/// Split an `Exec` value into words: double quotes group, a backslash inside quotes escapes `"` `` ` `` `$` `\` (Desktop Entry spec,
/// "The Exec key"); field codes: `%%` is a percent sign, `%i` is `--icon <Icon>`, `%c` the name, `%k` the file's path, every other code
/// (`%f %F %u %U %d %D %n %N %v %m`) is dropped because no URL is passed.
pub fn exec_argv(exec: &str, service: &Service) -> Vec<String> {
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

/// The plan for a launcher URL; `None` (and a log line) when the URL names no application (`runApp` does nothing then).
/// Desktop file parsing and path canonicalization are pre-cached in `ServiceDb`, avoiding synchronous UI-thread disk I/O.
pub fn plan(db: &ServiceDb, url: &str) -> Option<Plan> {
    precompute_launch_mode();
    let Some(service) = service_of(db, url) else {
        log::warn("run-app-skipped", &[("url", url), ("reason", "no service for the url (preferred: urls and missing entries are not resolved)")]);
        return None;
    };
    if service.terminal {
        log::warn("run-app-skipped", &[("url", url), ("reason", "Terminal=true is not translated (KIO starts the configured terminal)")]);
        return None;
    }
    let argv = exec_argv(&service.exec, &service);
    if argv.is_empty() {
        log::warn("run-app-skipped", &[("url", url), ("reason", "empty Exec")]);
        return None;
    }
    let cwd = service.path.clone();
    let menu_stem = service.menu_id.strip_suffix(".desktop").unwrap_or(&service.menu_id);
    let unit_name = service.alias_for.clone()
        .unwrap_or_else(|| if menu_stem.is_empty() { service.entry_name.clone() } else { menu_stem.to_string() });
    let description = if service.generic_name.is_empty() { service.name.clone() } else { format!("{} - {}", service.name, service.generic_name) };
    let entry_path = service.canonical_path.clone();
    Some(Plan { argv, cwd, app_id: service.entry_name.clone(), unit_name, description, entry_path: Some(entry_path) })
}

/// A plan for a bare argv (no desktop file). `CommandLauncherJob` semantics: the unit stem is the basename of `argv[0]`.
/// `None` when `argv` is empty or `argv[0]` is empty.
pub fn command(argv: Vec<String>) -> Option<Plan> {
    let first = argv.first().filter(|a| !a.is_empty())?;
    let name = std::path::Path::new(first).file_name()?.to_string_lossy().into_owned();
    Some(Plan { argv, cwd: None, app_id: name.clone(), unit_name: name.clone(), description: name, entry_path: None })
}

/// A plan for a shell command (`/bin/sh -c <text>`). `None` for empty or all-whitespace text.
/// The unit stem is the basename of the first whitespace-separated word of `text`.
pub fn shell(text: &str) -> Option<Plan> {
    if text.trim().is_empty() {
        return None;
    }
    let first_word = text.split_whitespace().next()?;
    let name = std::path::Path::new(first_word).file_name()?.to_string_lossy().into_owned();
    let argv = vec!["/bin/sh".to_string(), "-c".to_string(), text.to_string()];
    Some(Plan { argv, cwd: None, app_id: name.clone(), unit_name: name.clone(), description: name, entry_path: None })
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

/// Precompute and cache `LaunchMode` and the session bus in the background so launcher dispatch never waits.
pub fn precompute_launch_mode() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new().name("runapp-init".into()).spawn(|| {
            let _ = launch_mode();
        });
    });
}

/// The session bus connection the launches share (opened on the first launch or during background init; a bus that cannot be reached is forking mode).
fn session() -> Option<&'static zbus::blocking::Connection> {
    static BUS: std::sync::OnceLock<Option<zbus::blocking::Connection>> = std::sync::OnceLock::new();
    BUS.get_or_init(|| match zbus::blocking::Connection::session() {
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
    static MODE: std::sync::OnceLock<LaunchMode> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| {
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
        mode
    })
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

/// `prepareEnvironment`: the inherited environment plus the launch variables, less every name systemd would refuse (empty, leading digit,
/// a character outside `[A-Za-z0-9_]`), as `KEY=value` strings.
fn unit_environment(extra: &[(&str, String)]) -> Vec<String> {
    let allowed = |k: &str| !k.is_empty() && !k.starts_with(|c: char| c.is_ascii_digit()) && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let mut vars: Vec<(String, String)> = std::env::vars().filter(|(k, _)| !extra.iter().any(|(e, _)| e == k)).collect();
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
    let Some((program, _)) = argv.split_first() else { return Vec::new() };
    let program = program.clone();
    let cwd = plan.cwd.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let exec: Vec<(String, Vec<String>, bool)> = vec![(program, argv, false)];
    let mut props: Vec<(&'static str, Value<'static>)> = vec![
        ("Type", Value::from("simple")),
        ("ExitType", Value::from("cgroup")),
        ("Slice", Value::from("app.slice")),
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

/// `ForkingProcessRunner`: a detached child, reaped by a thread that sleeps in `waitpid`.
fn fork_detached(plan: &Plan, env: &[(&str, String)]) {
    use std::process::{Command, Stdio};
    let Some((program, args)) = plan.argv.split_first() else { return };
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(dir) = &plan.cwd {
        cmd.current_dir(dir);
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
        Err(e) => log::warn("spawn-failed", &[("program", program), ("error", &e.to_string())]),
    }
}

/// Start it, detached: as a transient systemd service when the session has systemd, else forked. `token` goes to `XDG_ACTIVATION_TOKEN`
/// and `DESKTOP_STARTUP_ID`. Launch mode checking, D-Bus calls, and process forking run on a background worker thread so the UI event loop never waits.
pub fn spawn(plan: &Plan, token: Option<&str>) {
    let env: Vec<(&'static str, String)> = token.filter(|t| !t.is_empty()).map(|t| crate::wayland::plasma_window::launch_env(t).to_vec()).unwrap_or_default();
    let own = plan.clone();
    let started = std::thread::Builder::new().name("run-app".into()).spawn(move || {
        if launch_mode() == LaunchMode::Forking {
            fork_detached(&own, &env);
            return;
        }
        let Some(bus) = session() else { return fork_detached(&own, &env) };
        let unit_env = unit_environment(&env);
        match start_transient_service(bus, &own, unit_env) {
            Ok(unit) => log::info("run-app", &[("app", &own.app_id), ("unit", &unit), ("mode", "systemd-service"), ("token", if env.is_empty() { "no" } else { "yes" })]),
            // KIO: `systemdError` — the launch is reported failed, nothing else is tried
            Err(e) => log::warn("run-app-systemd-failed", &[("app", &own.app_id), ("error", &e.to_string())]),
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
            path: None,
            alias_for: None,
            canonical_path: PathBuf::from("/usr/share/applications/x.desktop"),
        }
    }

    fn argv(exec: &str) -> Vec<String> {
        exec_argv(exec, &service(exec))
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
    fn a_plan_reads_exec_path_and_refuses_terminal_apps() {
        let root = std::env::temp_dir().join(format!("sp33-runapp-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let apps = root.join("applications");
        fs::create_dir_all(&apps).expect("mkdir");
        fs::write(apps.join("kitty.desktop"), "[Desktop Entry]\nType=Application\nName=kitty\nExec=kitty --single-instance %U\nPath=/tmp\n").expect("write");
        fs::write(apps.join("htop.desktop"), "[Desktop Entry]\nType=Application\nName=htop\nExec=htop\nTerminal=true\n").expect("write");
        let db = ServiceDb::scan(vec![apps.clone()], vec![]);
        let p = plan(&db, "applications:kitty.desktop").expect("plan");
        assert_eq!(p.argv, ["kitty", "--single-instance"]);
        assert_eq!(p.cwd, Some(PathBuf::from("/tmp")));
        assert_eq!(p.app_id, "kitty");
        assert!(plan(&db, "applications:htop.desktop").is_none());
        assert!(plan(&db, "applications:nothing.desktop").is_none());
        let by_file = plan(&db, &format!("file://{}", apps.join("kitty.desktop").display())).expect("file url");
        assert_eq!(by_file.argv[0], "kitty");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn unit_name_escape_matches_kio() {
        assert_eq!(escape_unit_name("firefox-developer-edition"), "firefox\\x2ddeveloper\\x2dedition");
        assert_eq!(escape_unit_name("org.kde.dolphin"), "org.kde.dolphin");
        assert_eq!(escape_unit_name("a b/é"), "a\\x20b\\x2f\\xc3\\xa9");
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
        };
        let props2 = unit_properties(&p2, vec![]);
        assert!(props2.iter().any(|(k, _)| *k == "SourcePath"), "SourcePath must be present when entry_path is Some");
    }

    #[test]
    fn plan_does_not_read_from_disk_after_scan() {
        let root = std::env::temp_dir().join(format!("sp33-runapp-nodisk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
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

        // Terminal=true must still be detected and refused from pre-cached ServiceDb
        assert!(plan(&db, "applications:term.desktop").is_none());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn precompute_launch_mode_is_idempotent() {
        precompute_launch_mode();
        precompute_launch_mode();
    }

    #[test]
    fn spawn_dispatches_asynchronously() {
        let p = Plan {
            argv: vec![],
            cwd: None,
            app_id: "test".to_string(),
            unit_name: "test".to_string(),
            description: "test".to_string(),
            entry_path: None,
        };
        spawn(&p, None);
    }
}
