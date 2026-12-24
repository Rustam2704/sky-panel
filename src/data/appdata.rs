//! Which application a window or a launcher URL is (step 3.2): the part of `libtaskmanager/tasktools.cpp` (v6.8.2) the dock needs,
//! on top of a small database of `.desktop` files that stands in for KService/KSycoca.
//!
//! Originals (plasma-workspace v6.8.2, `libtaskmanager/tasktools.cpp`):
//! * `appDataFromUrl` `:46-143`: `applications:<menuId>`, a local `.desktop` file, `preferred:` -> name, generic name, desktop-entry
//!   name (the `AppId` role), icon, and the URL resolved to `applications:<menuId>` when the file is in the database;
//! * `windowUrlFromMetadata`/`serviceFromMetadata` `:145-300`: which service a window belongs to: `StartupWMClass` against the X class
//!   and the app id, an app id that is a path, the desktop-entry name, the `Name`, the environment of the process, its command line;
//! * `launcherUrlsMatch` `:405-440` (the URL comparison, query ignored).
//!
//! **What KService is here.** I did not find a ready-made KService/KSycoca reader for Rust (searched: `Cargo.lock`, `src/` for
//! `desktop entry`; the crate has none), so the database is the plain scan of `applications/` below `$XDG_DATA_HOME` and every
//! `$XDG_DATA_DIRS` entry. Differences, all recorded in `deviations.md` as M-3.2-*: the menu id is the path below `applications/` with
//! `/` replaced by `-` (menu-spec rule; KSycoca takes it from the menu files), the first directory wins for equal ids, `Hidden=true`
//! entries are left out, `preferred:` URLs (`defaultApplication`: KApplicationTrader/mimeapps) are not resolved, and the order of
//! `KApplicationTrader::query` (the sycoca order) is the sorted menu-id order here. «не проверено» against a running KDE on the
//! owner's machine (the bench has its own application set).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// One `.desktop` entry (`KService`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Service {
    /// `KService::menuId()`: `firefox.desktop`, `kde-org.kde.foo.desktop`
    pub menu_id: String,
    /// `KService::entryPath()`
    pub entry_path: PathBuf,
    /// `KService::desktopEntryName()`: the file name without `.desktop`
    pub entry_name: String,
    pub name: String,
    pub generic_name: String,
    pub comment: String,
    pub icon: String,
    pub startup_wm_class: String,
    pub exec: String,
    pub no_display: bool,
    pub terminal: bool,
    /// `TerminalOptions`: arguments for the terminal of a `Terminal=true` entry
    pub terminal_options: String,
    pub path: Option<PathBuf>,
    pub alias_for: Option<String>,
    pub canonical_path: PathBuf,
}

impl Service {
    /// `appropriateCaption`: the generic name when it adds something, else the comment (`tasktools.cpp:33-44`).
    pub fn caption(&self) -> String {
        if !self.generic_name.is_empty() && self.generic_name != self.name { self.generic_name.clone() } else { self.comment.clone() }
    }
}

/// The locale names KService tries for `Name[xx]` keys, most specific first (`ru_RU.UTF-8` -> `ru_RU`, `ru`).
pub fn locales(env: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let value = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|k| env(k).filter(|v| !v.is_empty() && v != "C" && v != "POSIX")).unwrap_or_default();
    let base = value.split(['.', '@']).next().unwrap_or("").to_string();
    if base.is_empty() {
        return Vec::new();
    }
    let mut out = vec![base.clone()];
    if let Some((lang, _)) = base.split_once('_') {
        out.push(lang.to_string());
    }
    out
}

fn parse_entry(text: &str, locales: &[String]) -> Option<HashMap<String, String>> {
    let mut in_entry = false;
    let mut map: HashMap<String, String> = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(group) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            if in_entry {
                break;
            }
            in_entry = group == "Desktop Entry";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let (key, value) = (key.trim(), value.trim());
        // localized keys keep their suffix; the plain ones win only when no localized one matches
        map.entry(key.to_string()).or_insert_with(|| unescape(value));
    }
    if !in_entry && map.is_empty() {
        return None;
    }
    // resolve `Name[ru_RU]` / `Name[ru]` over `Name` (KDesktopFile::readName)
    for field in ["Name", "GenericName", "Comment"] {
        for l in locales {
            if let Some(v) = map.get(&format!("{field}[{l}]")).cloned() {
                map.insert(field.to_string(), v);
                break;
            }
        }
    }
    Some(map)
}

/// The escapes of a desktop entry's string (`\s`, `\n`, `\t`, `\r`, `\\`), undone before anything reads the value; another backslash stays.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn truthy(map: &HashMap<String, String>, key: &str) -> bool {
    map.get(key).is_some_and(|v| v.eq_ignore_ascii_case("true"))
}

fn service_from_text(menu_id: &str, path: &Path, text: &str, locales: &[String]) -> Option<Service> {
    let map = parse_entry(text, locales)?;
    if truthy(&map, "Hidden") {
        return None;
    }
    if map.get("Type").is_some_and(|t| t != "Application") {
        return None;
    }
    let get = |k: &str| map.get(k).cloned().unwrap_or_default();
    let file = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    let canonical_path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    Some(Service {
        menu_id: menu_id.to_string(),
        entry_path: path.to_path_buf(),
        entry_name: file.strip_suffix(".desktop").unwrap_or(&file).to_string(),
        name: get("Name"),
        generic_name: get("GenericName"),
        comment: get("Comment"),
        icon: get("Icon"),
        startup_wm_class: get("StartupWMClass"),
        exec: get("Exec"),
        no_display: truthy(&map, "NoDisplay"),
        terminal: truthy(&map, "Terminal"),
        terminal_options: get("TerminalOptions"),
        path: map.get("Path").filter(|p| !p.is_empty()).map(PathBuf::from),
        alias_for: map.get("X-KDE-AliasFor").filter(|a| !a.is_empty()).cloned(),
        canonical_path,
    })
}

#[cfg(test)]
mod hidden_override_tests {
    use super::*;

    #[test]
    fn hidden_home_entry_masks_system_entry() {
        let root = crate::scratch::ScratchDir::new("src-data-appdata-143");
        let home = root.join("home");
        let system = root.join("system");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&system).unwrap();
        fs::write(home.join("same.desktop"), "[Desktop Entry]\nType=Application\nName=Hidden\nHidden=true\n").unwrap();
        fs::write(system.join("same.desktop"), "[Desktop Entry]\nType=Application\nName=Visible\n").unwrap();
        let db = ServiceDb::scan(vec![home, system], Vec::new());
        assert!(db.by_menu_id("same.desktop").is_none());
    }
}

/// The scanned database.
#[derive(Clone, Debug, Default)]
pub struct ServiceDb {
    services: Vec<Service>,
    locales: Vec<String>,
    /// the `applications/` directories in priority order (`QStandardPaths::ApplicationsLocation`)
    dirs: Vec<PathBuf>,
}

impl ServiceDb {
    /// `$XDG_DATA_HOME/applications` then each `$XDG_DATA_DIRS/applications`.
    pub fn from_env(env: &dyn Fn(&str) -> Option<String>) -> ServiceDb {
        let home = env("HOME").unwrap_or_default();
        let data_home = env("XDG_DATA_HOME").filter(|s| !s.is_empty()).unwrap_or_else(|| format!("{home}/.local/share"));
        let data_dirs = env("XDG_DATA_DIRS").filter(|s| !s.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let mut dirs = vec![PathBuf::from(data_home).join("applications")];
        dirs.extend(data_dirs.split(':').filter(|d| !d.is_empty()).map(|d| PathBuf::from(d).join("applications")));
        ServiceDb::scan(dirs, locales(env))
    }

    pub fn scan(dirs: Vec<PathBuf>, locales: Vec<String>) -> ServiceDb {
        let mut found: Vec<Service> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for dir in &dirs {
            let mut files = Vec::new();
            collect(dir, dir, &mut files);
            files.sort();
            for (id, path) in files {
                if !seen.insert(id.clone()) {
                    continue;
                }
                let Ok(text) = fs::read_to_string(&path) else { continue };
                if let Some(s) = service_from_text(&id, &path, &text, &locales) {
                    found.push(s);
                }
            }
        }
        found.sort_by(|a, b| a.menu_id.cmp(&b.menu_id));
        ServiceDb { services: found, locales, dirs }
    }

    pub fn dirs(&self) -> &[PathBuf] {
        &self.dirs
    }

    pub fn services(&self) -> &[Service] {
        &self.services
    }

    /// `KService::serviceByMenuId` / `serviceByStorageId` (the menu id is the storage id here).
    pub fn by_menu_id(&self, id: &str) -> Option<&Service> {
        self.services.iter().find(|s| s.menu_id == id)
    }

    /// `KService::serviceByDesktopPath` / the entry whose file is `path`.
    pub fn by_entry_path(&self, path: &Path) -> Option<&Service> {
        self.services.iter().find(|s| s.entry_path == path)
    }

    /// `KService::serviceByDesktopName`: `org.kde.dolphin`.
    pub fn by_desktop_name(&self, name: &str) -> Option<&Service> {
        self.services.iter().find(|s| s.entry_name.eq_ignore_ascii_case(name))
    }

    /// `QStandardPaths::locate(ApplicationsLocation, "<file>")`: the first `applications/<file>` that exists.
    pub fn locate(&self, file: &str) -> Option<PathBuf> {
        self.dirs.iter().map(|d| d.join(file)).find(|p| p.is_file())
    }

    /// A service for a `.desktop` file that is not in the database (`new KService(path)`). It has no menu id: `applications:<file name>`
    /// would name an application that is not there (or another one of the same file name); its URL is the file's.
    pub fn read_file(&self, path: &Path) -> Option<Service> {
        let text = fs::read_to_string(path).ok()?;
        service_from_text("", path, &text, &self.locales)
    }
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, out);
        } else if path.extension().is_some_and(|e| e == "desktop")
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push((rel.to_string_lossy().replace('/', "-"), path.clone()));
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------

/// `TaskManager::AppData`: the icon is a theme icon NAME or an absolute path (`QIcon::fromTheme(name)` / `QIcon(path)`); `None` is a
/// null `QIcon`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppData {
    pub url: String,
    pub name: String,
    pub generic_name: String,
    pub id: String,
    pub icon: Option<String>,
}

/// The last path segment of a URL text (`QUrl::fileName`).
pub fn url_file_name(url: &str) -> String {
    let no_query = url.split(['?', '#']).next().unwrap_or("");
    // `scheme:path` or `scheme://host/path`
    let path = match no_query.split_once(':') {
        Some((scheme, rest)) if !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) => rest.strip_prefix("//").map_or(rest, |r| r.find('/').map_or("", |i| &r[i..])),
        _ => no_query,
    };
    path.rsplit('/').next().unwrap_or("").to_string()
}

fn local_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    // `file:///a/b` has an empty host; `file://host/..` is not a local file for QUrl::isLocalFile
    rest.starts_with('/').then(|| PathBuf::from(percent_decode(rest)))
}

pub(crate) fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(hex) = s.get(i + 1..i + 3)
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `QUrl::fromLocalFile(path).toString()` for the paths the dock sees (no encoding of the characters desktop files use).
pub fn file_url(path: &Path) -> String {
    format!("file://{}", path.to_string_lossy())
}

fn is_desktop_file(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "desktop") && path.is_file()
}

/// `appDataFromUrl(url, fallbackIcon)` (`tasktools.cpp:46-143`).
pub fn app_data_from_url(db: &ServiceDb, url: &str, fallback_icon: Option<&str>) -> AppData {
    let mut data = AppData { url: url.to_string(), ..AppData::default() };
    let fill = |data: &mut AppData, s: &Service| {
        data.name = s.name.clone();
        data.generic_name = s.caption();
        data.id = s.entry_name.clone();
        if data.icon.is_none() && !s.icon.is_empty() {
            data.icon = Some(s.icon.clone());
        }
    };
    if let Some(path) = url.strip_prefix("applications:") {
        let path = path.split(['?', '#']).next().unwrap_or("");
        if let Some(service) = db.by_menu_id(path)
            && path == service.menu_id
        {
            fill(&mut data, service);
        }
    }
    if let Some(local) = local_path(url)
        && is_desktop_file(&local)
    {
        let file = local.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        let service = db.by_menu_id(&file);
        // resolve to the menu-id based URL when the service is in the database
        if let Some(s) = service
            && !s.menu_id.is_empty()
        {
            data.url = format!("applications:{}", s.menu_id);
        }
        match service {
            Some(s) if s.entry_path == local => fill(&mut data, s),
            _ => {
                if let Some(s) = db.read_file(&local) {
                    fill_from_file(&mut data, &s, &local);
                }
            }
        }
        if let Some(stripped) = data.id.strip_suffix(".desktop") {
            data.id = stripped.to_string();
        }
    }
    // `preferred:` (defaultApplication: mimeapps) is not resolved: the URL stays, name/icon stay empty (M-3.2-appdata)
    if data.name.is_empty() {
        data.name = url_file_name(url);
    }
    if data.icon.is_none() {
        data.icon = fallback_icon.map(String::from);
    }
    data
}

/// The icon rule for a desktop file outside the database (`tasktools.cpp:78-103`): a themed name, else a file of that name beside the
/// `.desktop`, else an absolute path as it is.
fn fill_from_file(data: &mut AppData, s: &Service, file: &Path) {
    data.name = s.name.clone();
    data.generic_name = s.caption();
    data.id = s.entry_name.clone();
    if data.icon.is_some() || s.icon.is_empty() {
        return;
    }
    if s.icon.starts_with('/') {
        data.icon = Some(s.icon.clone());
        return;
    }
    // QIcon::hasThemeIcon is a lookup the database does not know: the name is kept; a file beside the entry only when the name has an
    // extension that names one (the plain `Icon=firefox` keeps the theme name)
    let stem = s.icon.rsplit_once('.').map_or(s.icon.as_str(), |(a, _)| a);
    if let Some(dir) = file.parent() {
        for ext in ["png", "svg"] {
            let beside = dir.join(format!("{stem}.{ext}"));
            if s.icon.contains('.') && beside.is_file() {
                data.icon = Some(beside.to_string_lossy().into_owned());
                return;
            }
        }
    }
    data.icon = Some(s.icon.clone());
}

/// What `KProcessList::processInfo(pid)` gives: the command line (arguments joined by a space) and the process name.
pub type ProcInfo = dyn Fn(u32) -> Option<(String, String)>;

/// `/proc/<pid>` (`KProcessList` on Linux): `cmdline` with NULs as spaces, `comm`.
pub fn proc_info(pid: u32) -> Option<(String, String)> {
    let raw = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let cmd = String::from_utf8_lossy(&raw).trim_end_matches('\0').replace('\0', " ");
    let name = fs::read_to_string(format!("/proc/{pid}/comm")).map(|s| s.trim().to_string()).unwrap_or_default();
    (!cmd.is_empty()).then_some((cmd, name))
}

fn sort_by_menu_id<'a>(mut services: Vec<&'a Service>, key: &str) -> Vec<&'a Service> {
    if services.len() == 1 {
        return services;
    }
    let key = key.to_lowercase();
    if let Some(i) = services.iter().position(|s| s.menu_id.to_lowercase().starts_with(&key)) {
        let s = services.remove(i);
        services.insert(0, s);
    }
    services
}

/// `serviceFromMetadata` (`tasktools.cpp:175-300`): the service of a window by app id, process id and X class.
pub fn service_from_metadata<'a>(db: &'a ServiceDb, app_id: &str, pid: u32, resource_name: &str, proc: &ProcInfo) -> Option<Service> {
    let mut services: Vec<&'a Service> = Vec::new();
    if !(app_id.is_empty() && resource_name.is_empty()) {
        if !app_id.is_empty() {
            if services.is_empty() && !resource_name.is_empty() {
                services = sort_by_menu_id(db.services().iter().filter(|s| s.startup_wm_class.eq_ignore_ascii_case(resource_name) && !s.startup_wm_class.is_empty()).collect(), resource_name);
            }
            if services.is_empty() {
                services = sort_by_menu_id(db.services().iter().filter(|s| s.startup_wm_class.eq_ignore_ascii_case(app_id) && !s.startup_wm_class.is_empty()).collect(), app_id);
            }
            if services.is_empty() && app_id.starts_with('/') {
                let path = Path::new(app_id);
                if is_desktop_file(path) {
                    return db.read_file(path);
                }
                let with_ext = PathBuf::from(format!("{app_id}.desktop"));
                if is_desktop_file(&with_ext) {
                    return db.read_file(&with_ext);
                }
            }
            if services.is_empty() {
                services = sort_by_menu_id(db.services().iter().filter(|s| s.entry_name.eq_ignore_ascii_case(app_id)).collect(), app_id);
            }
            if services.is_empty() {
                services = sort_by_menu_id(db.services().iter().filter(|s| !s.no_display && s.name.eq_ignore_ascii_case(app_id)).collect(), app_id);
            }
        }
        if services.is_empty() {
            // `servicesFromEnvironment(pid)`, then (not yet tried) `servicesFromPid(pid)`
            return service_from_environment(db, pid, proc);
        }
    }
    services.first().map(|s| (*s).clone())
}

/// `servicesFromEnvironment` + the pid fallback together, in the original's order (environment first, then the command line).
fn service_from_environment(db: &ServiceDb, pid: u32, proc: &ProcInfo) -> Option<Service> {
    if pid == 0 {
        return None;
    }
    let environ = fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
    for line in environ.split(|b| *b == 0) {
        let line = String::from_utf8_lossy(line);
        let Some((k, v)) = line.split_once('=') else { continue };
        if k == "BAMF_DESKTOP_FILE_HINT" {
            let path = Path::new(v);
            if let Some(service) = db.by_entry_path(path).cloned().or_else(|| db.by_menu_id(&url_file_name(v)).cloned()) {
                return Some(service);
            }
            break;
        }
        if k == "APPDIR" {
            if let Ok(entries) = fs::read_dir(v) {
                let mut found: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "desktop") && p.is_file()).collect();
                found.sort();
                if let Some(service) = found.first().and_then(|p| db.read_file(p)) {
                    return Some(service);
                }
            }
            break;
        }
    }
    services_from_pid(db, pid, proc).into_iter().next()
}

fn services_from_pid(db: &ServiceDb, pid: u32, proc: &ProcInfo) -> Vec<Service> {
    let Some((cmd, _name)) = proc(pid) else { return Vec::new() };
    services_from_cmd_line(db, &cmd)
}

/// `servicesFromCmdLine` (`tasktools.cpp:358-426`): the services of the command line; without one, when it starts with an
/// interpreter (`perl`), those of the line behind it. The original calls itself for the rest, once per word; a process may write
/// itself as megabytes of `perl perl perl …`, so the whole run of interpreters is skipped at once and the rest looked up one time.
pub fn services_from_cmd_line(db: &ServiceDb, cmd_line: &str) -> Vec<Service> {
    let services = services_of_command(db, cmd_line);
    if !services.is_empty() {
        return services;
    }
    let is_interpreter = |word: &str| word == "perl" || word.rfind('/').is_some_and(|slash| slash > 0 && &word[slash + 1..] == "perl");
    let mut rest = cmd_line;
    // a word is skipped only when a space follows it: a line that is just `perl` has no rest
    while let Some((word, behind)) = rest.split_once(' ')
        && is_interpreter(word)
    {
        rest = behind;
    }
    // `QStandardPaths::findExecutable` + `new KService(processName, cmdLine, QString())` (an ad-hoc service with no desktop file and
    // no icon): not made here, the window then has no application and keeps its own icon
    if rest.is_empty() || rest.len() == cmd_line.len() { Vec::new() } else { services_of_command(db, rest) }
}

/// `Exec=` equal to the command line, to its basename, to its first word, to the first word's basename.
fn services_of_command(db: &ServiceDb, cmd_line: &str) -> Vec<Service> {
    let query = |want: &str| -> Vec<Service> { db.services().iter().filter(|s| s.exec == want).cloned().collect() };
    let first_space = cmd_line.find(' ');
    let first_word = &cmd_line[..first_space.unwrap_or(cmd_line.len())];
    let base = first_word.rfind('/').filter(|slash| *slash > 0).map(|slash| slash + 1);
    let mut services = query(cmd_line);
    if services.is_empty()
        && let Some(base) = base
    {
        services = query(&cmd_line[base..]);
    }
    if services.is_empty() && first_space.is_some_and(|space| space > 0) {
        services = query(first_word);
        if services.is_empty()
            && let Some(base) = base
        {
            services = query(&first_word[base..]);
        }
    }
    services
}

/// `windowUrlFromMetadata`: `applications:<menuId>` for the window's service, `file://<entryPath>` without a menu id, empty without one.
pub fn window_url_from_metadata(db: &ServiceDb, app_id: &str, pid: u32, resource_name: &str, proc: &ProcInfo) -> String {
    url_of_service(service_from_metadata(db, app_id, pid, resource_name, proc))
}

/// The same URL for a process that has no window to name it (the owner of a tray item): its environment, then its command line.
/// [`window_url_from_metadata`] looks at neither without an application id or a resource name.
pub fn url_of_process(db: &ServiceDb, pid: u32, proc: &ProcInfo) -> String {
    url_of_service(service_from_environment(db, pid, proc))
}

fn url_of_service(service: Option<Service>) -> String {
    match service {
        Some(s) if !s.menu_id.is_empty() => format!("applications:{}", s.menu_id),
        Some(s) if !s.entry_path.as_os_str().is_empty() => file_url(&s.entry_path),
        Some(s) => file_url(Path::new(&s.exec)),
        None => String::new(),
    }
}

/// `QUrl::adjusted(RemoveQuery)` as text.
pub fn without_query(url: &str) -> String {
    crate::data::launchers::without_query(url)
}

/// `launcherUrlsMatch(a, b, IgnoreQueryItems)` (`tasktools.cpp:405-440`): equal apart from the query, after a local `.desktop` file is
/// resolved to its `applications:<menuId>` URL.
pub fn launcher_urls_match(db: &ServiceDb, a: &str, b: &str) -> bool {
    resolved_launcher_url(db, a) == resolved_launcher_url(db, b)
}

/// The URL without its query; that of an installed application's `.desktop` file as `applications:<menuId>`.
pub fn resolved_launcher_url(db: &ServiceDb, url: &str) -> String {
    let plain = without_query(url);
    if let Some(path) = local_path(&plain)
        && is_desktop_file(&path)
    {
        let file = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        if let Some(s) = db.by_menu_id(&file) {
            return format!("applications:{}", s.menu_id);
        }
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> crate::scratch::ScratchDir {
        crate::scratch::ScratchDir::new(name)
    }

    fn write(dir: &Path, rel: &str, text: &str) {
        let p = dir.join(rel);
        fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        fs::write(p, text).expect("write");
    }

    #[test]
    fn a_command_line_that_is_only_the_interpreter_ends_instead_of_recursing() {
        // P3-1: `perl` alone has no "rest of the line" to look up; this used to call itself with the same string until the stack ran out
        let (db, _root) = db();
        assert!(services_from_cmd_line(&db, "perl").is_empty());
        assert!(services_from_cmd_line(&db, "/usr/bin/perl").is_empty());
        assert!(services_from_cmd_line(&db, "perl ").is_empty(), "a trailing space leaves an empty rest");
        assert!(services_from_cmd_line(&db, "perl /usr/bin/no-such-script-for-this-test").is_empty(), "the rest is looked up, once");
    }

    #[test]
    fn a_long_run_of_interpreters_is_skipped_without_a_call_for_each_word() {
        // a call for every word, each with its own copy of the rest, does not fit this stack (nor, for a line of megabytes, the memory)
        let (db, _root) = db();
        std::thread::scope(|scope| {
            let look_up = std::thread::Builder::new().stack_size(128 * 1024).spawn_scoped(scope, || {
                let finds_dolphin = |lead: &str| services_from_cmd_line(&db, &format!("{lead}dolphin")).iter().any(|s| s.exec == "dolphin");
                assert!(finds_dolphin("") && finds_dolphin("perl ") && finds_dolphin("/usr/bin/perl perl "));
                assert!(!finds_dolphin("perl python "), "only the interpreters are skipped");
                assert!(finds_dolphin(&"perl ".repeat(60_000)));
                assert!(services_from_cmd_line(&db, &"perl ".repeat(60_000)).is_empty());
            });
            look_up.expect("thread").join().expect("the line is looked up");
        });
    }

    fn db() -> (ServiceDb, crate::scratch::ScratchDir) {
        let root = tmp("db");
        let apps = root.join("applications");
        write(&apps, "kitty.desktop", "[Desktop Entry]\nType=Application\nName=kitty\nGenericName=Terminal emulator\nIcon=kitty\nExec=kitty\nStartupWMClass=kitty\n");
        write(&apps, "firefox-developer-edition.desktop", "[Desktop Entry]\nType=Application\nName=Firefox Developer Edition\nName[ru]=Firefox для разработчиков\nIcon=firefox-developer-edition\nExec=firefox-developer-edition %u\n");
        write(&apps, "org.kde.dolphin.desktop", "[Desktop Entry]\nType=Application\nName=Dolphin\nGenericName=File Manager\nIcon=system-file-manager\nExec=dolphin\n");
        write(&apps, "kde/hidden.desktop", "[Desktop Entry]\nType=Application\nName=Hidden one\nHidden=true\n");
        write(&apps, "kde/sub.desktop", "[Desktop Entry]\nType=Application\nName=Sub\nIcon=sub\nExec=sub\n");
        write(&apps, "link.desktop", "[Desktop Entry]\nType=Link\nName=Link\n");
        (ServiceDb::scan(vec![apps], vec![]), root)
    }

    fn no_proc(_: u32) -> Option<(String, String)> {
        None
    }

    // parity: DCK-004 (the app id and launcher URL the hidden list is matched against come from here)
    #[test]
    fn the_scan_takes_menu_ids_from_the_path_and_leaves_hidden_entries_and_links_out() {
        let (db, _root) = db();
        let ids: Vec<&str> = db.services().iter().map(|s| s.menu_id.as_str()).collect();
        assert_eq!(ids, vec!["firefox-developer-edition.desktop", "kde-sub.desktop", "kitty.desktop", "org.kde.dolphin.desktop"]);
        assert_eq!(db.by_desktop_name("org.kde.dolphin").map(|s| s.menu_id.as_str()), Some("org.kde.dolphin.desktop"));
    }

    #[test]
    fn an_applications_url_gives_name_id_icon_and_caption() {
        let (db, _root) = db();
        let d = app_data_from_url(&db, "applications:kitty.desktop", Some("unknown"));
        assert_eq!((d.url.as_str(), d.name.as_str(), d.id.as_str(), d.generic_name.as_str()), ("applications:kitty.desktop", "kitty", "kitty", "Terminal emulator"));
        assert_eq!(d.icon.as_deref(), Some("kitty"));
        // a service without a generic name takes the comment (none here): empty
        let d = app_data_from_url(&db, "applications:kde-sub.desktop", None);
        assert_eq!((d.id.as_str(), d.generic_name.as_str()), ("sub", ""));
    }

    #[test]
    fn an_unknown_launcher_keeps_its_url_names_itself_by_the_file_and_takes_the_fallback_icon() {
        let (db, _root) = db();
        let d = app_data_from_url(&db, "applications:nothing.desktop", Some("unknown"));
        assert_eq!((d.id.as_str(), d.name.as_str(), d.icon.as_deref()), ("", "nothing.desktop", Some("unknown")));
        assert_eq!(d.url, "applications:nothing.desktop");
    }

    #[test]
    fn a_local_desktop_file_in_the_database_resolves_to_its_applications_url() {
        let (db, root) = db();
        let file = root.join("applications/kitty.desktop");
        let d = app_data_from_url(&db, &file_url(&file), None);
        assert_eq!((d.url.as_str(), d.id.as_str()), ("applications:kitty.desktop", "kitty"));
        assert!(launcher_urls_match(&db, &file_url(&file), "applications:kitty.desktop?iconData=x"));
        assert!(!launcher_urls_match(&db, "applications:kitty.desktop", "applications:firefox-developer-edition.desktop"));
    }

    #[test]
    fn a_desktop_file_outside_the_database_is_read_directly() {
        let (db, root) = db();
        write(&root, "elsewhere/odd.desktop", "[Desktop Entry]\nType=Application\nName=Odd\nIcon=/opt/odd/odd.png\nExec=odd\n");
        let file = root.join("elsewhere/odd.desktop");
        let d = app_data_from_url(&db, &file_url(&file), Some("unknown"));
        assert_eq!((d.name.as_str(), d.id.as_str(), d.icon.as_deref()), ("Odd", "odd", Some("/opt/odd/odd.png")));
        assert_eq!(d.url, file_url(&file));
    }

    // The order of serviceFromMetadata: StartupWMClass(resource name), StartupWMClass(app id), desktop-entry name, Name, command line.
    #[test]
    fn a_window_finds_its_service_by_class_then_entry_name_then_name_then_command_line() {
        let (db, _root) = db();
        let url = |app: &str, pid: u32, res: &str| window_url_from_metadata(&db, app, pid, res, &no_proc);
        assert_eq!(url("kitty", 0, ""), "applications:kitty.desktop", "StartupWMClass == app id");
        assert_eq!(url("Org.KDE.Dolphin", 0, ""), "applications:org.kde.dolphin.desktop", "desktop-entry name, case-insensitive");
        assert_eq!(url("Dolphin", 0, ""), "applications:org.kde.dolphin.desktop", "Name == app id");
        assert_eq!(url("nothing-like-it", 0, ""), "", "no service");
        assert_eq!(url("whatever", 0, "kitty"), "applications:kitty.desktop", "StartupWMClass == X class wins first");
        let proc = |pid: u32| (pid == 77).then(|| ("/usr/bin/dolphin --new".to_string(), "dolphin".to_string()));
        assert_eq!(window_url_from_metadata(&db, "unknown-app", 77, "", &proc), "applications:org.kde.dolphin.desktop", "Exec == the command line without the path and arguments");
    }

    #[test]
    fn a_name_in_the_session_locale_is_preferred() {
        let root = tmp("locale");
        let apps = root.join("applications");
        write(&apps, "ff.desktop", "[Desktop Entry]\nType=Application\nName=Firefox\nName[ru]=Файрфокс\nName[ru_RU]=Файрфокс РФ\n");
        let ru = ServiceDb::scan(vec![apps.clone()], locales(&|k| (k == "LANG").then(|| "ru_RU.UTF-8".to_string())));
        assert_eq!(ru.by_menu_id("ff.desktop").map(|s| s.name.as_str()), Some("Файрфокс РФ"));
        let en = ServiceDb::scan(vec![apps], locales(&|k| (k == "LANG").then(|| "en_US.UTF-8".to_string())));
        assert_eq!(en.by_menu_id("ff.desktop").map(|s| s.name.as_str()), Some("Firefox"));
    }

    #[test]
    fn locate_finds_the_first_directory_that_has_the_file() {
        let (db, root) = db();
        assert_eq!(db.locate("kitty.desktop"), Some(root.join("applications/kitty.desktop")));
        assert_eq!(db.locate("nope.desktop"), None);
    }
}
