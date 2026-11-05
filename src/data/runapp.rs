//! `runApp(appData)` of libtaskmanager (`tasktools.cpp:553-577`): start the application a launcher URL names. The original resolves the URL to a
//! `KService` (`applications:<menu id>`, `file://...desktop`) and runs `KIO::ApplicationLauncherJob(service)`; this is that job for a service with
//! no URLs: the `Exec` line with its field codes dropped (`KIO::DesktopExecParser`), the `Path=` directory, and the activation token of the
//! click in the environment (`XDG_ACTIVATION_TOKEN`, `DESKTOP_STARTUP_ID`), the process detached.
//!
//! Not translated (did not find them needed for the owner's applications; the log names them when met): `preferred:` URLs
//! (`defaultApplication`, mimeapps), `Terminal=true` entries (KIO wraps them in the configured terminal emulator), D-Bus activation
//! (`DBusActivatable=true`: KIO calls `org.freedesktop.Application.Activate`; the `Exec` line is run instead), `KActivities` notification
//! (`notifyAccessed`), the systemd scope KIO starts the process in.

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

/// `key=value` of the `[Desktop Entry]` group of a file (the keys `Service` does not carry).
fn entry_key(text: &str, key: &str) -> Option<String> {
    let mut in_entry = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if in_entry && let Some((k, v)) = line.split_once('=') && k.trim() == key {
            return Some(v.trim().to_string());
        }
    }
    None
}

/// The plan for a launcher URL; `None` (and a log line) when the URL names no application (`runApp` does nothing then).
pub fn plan(db: &ServiceDb, url: &str) -> Option<Plan> {
    let Some(service) = service_of(db, url) else {
        log::warn("run-app-skipped", &[("url", url), ("reason", "no service for the url (preferred: urls and missing entries are not resolved)")]);
        return None;
    };
    let text = std::fs::read_to_string(&service.entry_path).unwrap_or_default();
    if entry_key(&text, "Terminal").is_some_and(|t| t == "true") {
        log::warn("run-app-skipped", &[("url", url), ("reason", "Terminal=true is not translated (KIO starts the configured terminal)")]);
        return None;
    }
    let argv = exec_argv(&service.exec, &service);
    if argv.is_empty() {
        log::warn("run-app-skipped", &[("url", url), ("reason", "empty Exec")]);
        return None;
    }
    let cwd = entry_key(&text, "Path").filter(|p| !p.is_empty()).map(PathBuf::from);
    Some(Plan { argv, cwd, app_id: service.entry_name.clone() })
}

/// Start it, detached. `token` goes to `XDG_ACTIVATION_TOKEN` and `DESKTOP_STARTUP_ID`.
pub fn spawn(plan: &Plan, token: Option<&str>) {
    use std::process::{Command, Stdio};
    let Some((program, args)) = plan.argv.split_first() else { return };
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(dir) = &plan.cwd {
        cmd.current_dir(dir);
    }
    if let Some(t) = token.filter(|t| !t.is_empty()) {
        for (k, v) in crate::wayland::plasma_window::launch_env(t) {
            cmd.env(k, v);
        }
    }
    match cmd.spawn() {
        Ok(mut child) => {
            log::info("run-app", &[("app", &plan.app_id), ("program", program), ("token", if token.is_some_and(|t| !t.is_empty()) { "yes" } else { "no" })]);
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
}
