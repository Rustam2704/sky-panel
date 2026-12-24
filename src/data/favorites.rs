//! The ordered, comment-preserving favorites file and XDG autostart copies.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::appdata::{Service, ServiceDb};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Favorite {
    pub section: String,
    pub class: String,
    pub desktop: Option<String>,
    pub workspace: u32,
}

pub fn config_path(env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    let home = env("HOME").unwrap_or_default();
    env("XDG_CONFIG_HOME").filter(|s| !s.is_empty()).map_or_else(|| PathBuf::from(home).join(".config"), PathBuf::from).join("sky-desktop/favorites.conf")
}

pub fn autostart_dir(env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    config_path(env).parent().and_then(Path::parent).unwrap_or(Path::new(".")).join("autostart")
}

fn sections(text: &str) -> Vec<(String, usize, usize)> {
    let mut found: Vec<(String, usize, usize)> = Vec::new();
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        if let Some(name) = line.trim().strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if let Some(last) = found.last_mut() { last.2 = at; }
            found.push((name.to_string(), at, text.len()));
        }
        at += line.len();
    }
    found
}

fn value<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    body.lines().skip(1).take_while(|line| !line.trim_start().starts_with('[')).filter_map(|line| line.split_once('=')).find_map(|(k, v)| (k.trim() == key).then_some(v.trim()))
}

pub fn parse(text: &str) -> Vec<Favorite> {
    sections(text).into_iter().map(|(section, start, end)| {
        let body = &text[start..end];
        Favorite {
            section,
            class: value(body, "class").unwrap_or("").to_string(),
            desktop: value(body, "desktop").filter(|s| !s.is_empty()).map(str::to_string),
            workspace: value(body, "workspace").filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).and_then(|s| s.parse().ok()).unwrap_or(0),
        }
    }).collect()
}

pub fn read(path: &Path) -> io::Result<Vec<Favorite>> {
    match fs::read_to_string(path) { Ok(text) => Ok(parse(&text)), Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()), Err(e) => Err(e) }
}

/// Read, change and atomically rewrite the file. A closure error leaves the file untouched (and does not create it).
fn edit(path: &Path, f: impl FnOnce(&mut String) -> io::Result<()>) -> io::Result<()> {
    let mut text = match fs::read_to_string(path) { Ok(text) => text, Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(), Err(e) => return Err(e) };
    f(&mut text)?;
    if let Some(parent) = path.parent() { fs::create_dir_all(parent)?; }
    crate::atomic::replace(path, text.as_bytes())
}

/// The byte range of the section called `id`. A row of the file is addressed by its section name (the key the file itself keeps
/// unique), never by its position, which moves whenever another row is added or removed. An id that is not in the file is
/// `NotFound`; a hand-edited file with the name twice is `InvalidData` (no row is guessed).
fn section_range(text: &str, id: &str) -> io::Result<(usize, usize)> {
    let mut found = sections(text).into_iter().filter(|(name, _, _)| name == id);
    match (found.next(), found.next()) {
        (Some((_, start, end)), None) => Ok((start, end)),
        (None, _) => Err(io::Error::new(io::ErrorKind::NotFound, format!("No favorite named {id:?}"))),
        (Some(_), Some(_)) => Err(io::Error::new(io::ErrorKind::InvalidData, format!("Several favorites are named {id:?}"))),
    }
}

pub fn add(path: &Path, service: &Service) -> io::Result<()> {
    edit(path, |text| {
        let id = service.menu_id.trim_end_matches(".desktop");
        let class = if service.startup_wm_class.is_empty() { id } else { &service.startup_wm_class };
        if parse(text).iter().any(|f| f.desktop.as_deref().is_some_and(|existing| existing.eq_ignore_ascii_case(id))
            || f.class.eq_ignore_ascii_case(class)) { return Ok(()); }
        if !text.is_empty() && !text.ends_with('\n') { text.push('\n'); }
        if !text.is_empty() && !text.ends_with("\n\n") { text.push('\n'); }
        let name = service.name.replace(['[', ']', '\n', '\r'], " ");
        let name = if name.trim().is_empty() { id.to_string() } else { name };
        // Duplicate INI section names make sky-window-memory reject the whole file.
        let taken = sections(text).into_iter().map(|(name, _, _)| name).collect::<Vec<_>>();
        let name = if taken.contains(&name) { format!("{name} ({id})") } else { name };
        let mut unique = name.clone();
        let mut n = 2;
        while taken.contains(&unique) {
            unique = format!("{name} {n}");
            n += 1;
        }
        text.push_str(&format!("[{unique}]\nclass = {class}\nworkspace = 0\ndesktop = {id}\n"));
        Ok(())
    })
}

/// Remove the row whose section is `id`; an unknown id is an error, never another row.
pub fn remove(path: &Path, id: &str) -> io::Result<()> {
    edit(path, |text| {
        let (start, end) = section_range(text, id)?;
        text.replace_range(start..end, "");
        Ok(())
    })
}

/// Set the `workspace` of the row whose section is `id`; an unknown id is an error, never another row.
pub fn set_workspace(path: &Path, id: &str, workspace: u32) -> io::Result<()> {
    edit(path, |text| {
        let (start, end) = section_range(text, id)?;
        let body = &text[start..end];
        let mut offset = start;
        for line in body.split_inclusive('\n') {
            if line.split_once('=').is_some_and(|(key, _)| key.trim() == "workspace") {
                let key_end = line.find('=').unwrap_or(0) + 1;
                let tail = if line.ends_with("\r\n") { "\r\n" } else if line.ends_with('\n') { "\n" } else { "" };
                text.replace_range(offset + key_end..offset + line.len(), &format!(" {workspace}{tail}"));
                return Ok(());
            }
            offset += line.len();
        }
        let insert = if body.ends_with('\n') { String::new() } else { "\n".to_string() };
        text.insert_str(end, &format!("{insert}workspace = {workspace}\n"));
        Ok(())
    })
}

pub fn service_for<'a>(favorite: &Favorite, db: &'a ServiceDb) -> Option<&'a Service> {
    if let Some(id) = &favorite.desktop {
        let id = format!("{id}.desktop");
        if let Some(service) = db.services().iter().find(|s| s.menu_id.eq_ignore_ascii_case(&id)) { return Some(service); }
    }
    db.services().iter().find(|s| !s.startup_wm_class.is_empty() && s.startup_wm_class.eq_ignore_ascii_case(&favorite.class))
        .or_else(|| db.services().iter().find(|s| s.menu_id.trim_end_matches(".desktop").eq_ignore_ascii_case(&favorite.class)))
}

pub fn autostart_on(dir: &Path, service: &Service) -> bool {
    let Ok(text) = fs::read_to_string(dir.join(&service.menu_id)) else { return false };
    !text.lines().any(|l| l.split_once('=').is_some_and(|(k, v)| k.trim() == "Hidden" && v.trim().eq_ignore_ascii_case("true")))
}

pub fn managed_autostart(dir: &Path, service: &Service) -> bool {
    managed_autostart_id(dir, &service.menu_id)
}

fn managed_autostart_id(dir: &Path, id: &str) -> bool {
    id.ends_with(".desktop") && Path::new(id).file_name().is_some_and(|name| name == id)
        && fs::read_to_string(dir.join(id)).is_ok_and(|text| text.lines().any(|line| line.trim() == "X-Sky-Panel-Favorite=true"))
}

/// Remove a copy made by this menu, even if its source application was uninstalled later.
pub fn remove_managed_autostart(dir: &Path, id: &str) -> io::Result<()> {
    if managed_autostart_id(dir, id) { fs::remove_file(dir.join(id)) } else { Ok(()) }
}

const MARK: &[u8] = b"X-Sky-Panel-Favorite=true\n";

/// The .desktop file byte-for-byte with the menu's mark as the first key of `[Desktop Entry]` (a key appended at the end
/// would land in a trailing `[Desktop Action …]` group).
fn marked_copy(source: &[u8]) -> Vec<u8> {
    let mut at = 0;
    for line in source.split_inclusive(|b| *b == b'\n') {
        at += line.len();
        if line.trim_ascii() == b"[Desktop Entry]" {
            let mut out = source[..at].to_vec();
            if !out.ends_with(b"\n") { out.push(b'\n'); }
            out.extend_from_slice(MARK);
            out.extend_from_slice(&source[at..]);
            return out;
        }
    }
    let mut out = source.to_vec();
    if !out.is_empty() && !out.ends_with(b"\n") { out.push(b'\n'); }
    out.extend_from_slice(MARK);
    out
}

pub fn set_autostart(dir: &Path, service: &Service, on: bool) -> io::Result<()> {
    let dest = dir.join(&service.menu_id);
    if on {
        fs::create_dir_all(dir)?;
        // Whole or not at all: an empty file, left by a full disk, counts as "on" and starts nothing. The entry becomes this menu's own
        // copy: a link that stood there goes, the file it names is somebody else's.
        crate::atomic::replace_entry(&dest, &marked_copy(&fs::read(&service.entry_path)?))
    } else {
        match fs::remove_file(dest) { Ok(()) => Ok(()), Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()), Err(e) => Err(e) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::ScratchDir;
    fn db(root: &Path) -> ServiceDb {
        let apps = root.join("applications"); fs::create_dir_all(&apps).unwrap();
        fs::write(apps.join("one.desktop"), "[Desktop Entry]\nType=Application\nName=One\nIcon=one\nStartupWMClass=Special\nExec=one\n").unwrap();
        fs::write(apps.join("special.desktop"), "[Desktop Entry]\nType=Application\nName=Special\nExec=special\n").unwrap();
        ServiceDb::scan(vec![apps], vec![])
    }
    #[test]
    fn round_trip_keeps_comments_unknown_keys_and_order() {
        let root = ScratchDir::new("favorites-roundtrip"); let path = root.join("favorites.conf");
        let original = "# owner\n# keep\n\n[First]\nclass = Special\nodd = yes\nworkspace = 2\n\n[Second]\nclass = Other\nworkspace = 0\n";
        fs::write(&path, original).unwrap();
        assert_eq!(parse(original).iter().map(|f| f.section.as_str()).collect::<Vec<_>>(), ["First", "Second"]);
        set_workspace(&path, "First", 3).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), original.replace("workspace = 2", "workspace = 3"));
    }
    #[test]
    fn a_favorites_file_that_is_a_link_stays_one() {
        let root = ScratchDir::new("favorites-link");
        let (file, link) = (root.join("dotfiles.conf"), root.join("favorites.conf"));
        fs::write(&file, "[First]\nclass = Special\nworkspace = 2\n").unwrap();
        std::os::unix::fs::symlink("dotfiles.conf", &link).unwrap();
        set_workspace(&link, "First", 3).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&file).unwrap(), "[First]\nclass = Special\nworkspace = 3\n");
    }
    #[test]
    fn autostart_replaces_a_link_and_not_the_file_it_names() {
        let root = ScratchDir::new("favorites-autostart-link"); let db = db(&root);
        let service = db.by_menu_id("one.desktop").unwrap();
        let (dir, other) = (root.join("autostart"), root.join("other.desktop"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(&other, "[Desktop Entry]\nHidden=true\n").unwrap();
        std::os::unix::fs::symlink(&other, dir.join("one.desktop")).unwrap();
        set_autostart(&dir, service, true).unwrap();
        assert!(autostart_on(&dir, service) && managed_autostart(&dir, service));
        assert_eq!(fs::read_to_string(&other).unwrap(), "[Desktop Entry]\nHidden=true\n");
    }
    #[test]
    fn add_remove_and_resolve_class() {
        let root = ScratchDir::new("favorites-edit"); let db = db(&root); let path = root.join("favorites.conf");
        let service = db.by_menu_id("one.desktop").unwrap();
        add(&path, service).unwrap();
        let favorites = read(&path).unwrap();
        assert_eq!((&favorites[0].class, favorites[0].desktop.as_deref(), favorites[0].workspace), (&"Special".to_string(), Some("one"), 0));
        let legacy = Favorite { desktop: None, ..favorites[0].clone() };
        assert_eq!(service_for(&legacy, &db).unwrap().menu_id, "one.desktop");
        set_workspace(&path, &favorites[0].section, 4).unwrap(); assert_eq!(read(&path).unwrap()[0].workspace, 4);
        remove(&path, &favorites[0].section).unwrap(); assert!(read(&path).unwrap().is_empty());
    }
    #[test]
    fn autostart_copy_off_and_hidden() {
        let root = ScratchDir::new("favorites-autostart"); let db = db(&root); let service = db.by_menu_id("one.desktop").unwrap(); let dir = root.join("config/autostart");
        set_autostart(&dir, service, true).unwrap(); assert!(autostart_on(&dir, service));
        let copy = String::from_utf8(fs::read(dir.join("one.desktop")).unwrap()).unwrap();
        assert_eq!(copy.replacen("X-Sky-Panel-Favorite=true\n", "", 1), fs::read_to_string(&service.entry_path).unwrap());
        assert!(copy.starts_with("[Desktop Entry]\nX-Sky-Panel-Favorite=true\n"));
        assert!(managed_autostart(&dir, service));
        fs::write(dir.join("one.desktop"), "[Desktop Entry]\nHidden=true\n").unwrap(); assert!(!autostart_on(&dir, service));
        set_autostart(&dir, service, false).unwrap(); assert!(!dir.join("one.desktop").exists());
    }

    #[test]
    fn legacy_class_uses_desktop_id_only_after_startup_class() {
        let root = ScratchDir::new("favorites-class-order"); let db = db(&root);
        let legacy = Favorite { section: "Legacy".into(), class: "Special".into(), desktop: None, workspace: 0 };
        assert_eq!(service_for(&legacy, &db).unwrap().menu_id, "one.desktop");
        let by_id = Favorite { class: "special".into(), ..legacy };
        let apps = root.join("applications");
        fs::remove_file(apps.join("one.desktop")).unwrap();
        let db = ServiceDb::scan(vec![apps], vec![]);
        assert_eq!(service_for(&by_id, &db).unwrap().menu_id, "special.desktop");
    }

    #[test]
    fn duplicate_app_names_get_distinct_ini_sections() {
        let root = ScratchDir::new("favorites-duplicate-name"); let apps = root.join("applications");
        fs::create_dir_all(&apps).unwrap();
        for id in ["one", "two"] {
            fs::write(apps.join(format!("{id}.desktop")), format!("[Desktop Entry]\nType=Application\nName=Same\nExec={id}\n")).unwrap();
        }
        let db = ServiceDb::scan(vec![apps], vec![]); let path = root.join("favorites.conf");
        add(&path, db.by_menu_id("one.desktop").unwrap()).unwrap();
        add(&path, db.by_menu_id("two.desktop").unwrap()).unwrap();
        assert_eq!(read(&path).unwrap().iter().map(|f| f.section.as_str()).collect::<Vec<_>>(), ["Same", "Same (two)"]);
    }

    #[test]
    fn removal_only_cleans_a_menu_created_autostart_copy() {
        let root = ScratchDir::new("favorites-autostart-remove"); let db = db(&root);
        let service = db.by_menu_id("one.desktop").unwrap(); let dir = root.join("autostart");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("one.desktop"), "[Desktop Entry]\nName=Owner's copy\n").unwrap();
        remove_managed_autostart(&dir, "one.desktop").unwrap();
        assert!(dir.join("one.desktop").exists());
        set_autostart(&dir, service, true).unwrap();
        remove_managed_autostart(&dir, "one.desktop").unwrap();
        assert!(!dir.join("one.desktop").exists());
        remove_managed_autostart(&dir, "../other.desktop").unwrap();
    }

    #[test]
    fn rows_are_addressed_by_section_name_not_position() {
        let root = ScratchDir::new("favorites-by-id"); let path = root.join("favorites.conf");
        let original = "# keep\n[A]\nclass = a\nworkspace = 1\n\n[B]\nclass = b\nworkspace = 2\n\n[C]\nclass = c\nworkspace = 3\n";
        fs::write(&path, original).unwrap();
        // The view showed A, B, C. B goes first (index 1 of that view); a second click on the same old index 1 must not hit C.
        remove(&path, "B").unwrap();
        assert!(remove(&path, "B").is_err());
        assert_eq!(read(&path).unwrap().iter().map(|f| f.section.as_str()).collect::<Vec<_>>(), ["A", "C"]);
        set_workspace(&path, "C", 7).unwrap();
        assert_eq!(read(&path).unwrap().iter().map(|f| f.workspace).collect::<Vec<_>>(), [1, 7]);
        // An unknown id changes nothing and creates nothing.
        let before = fs::read(&path).unwrap();
        assert_eq!(remove(&path, "Nope").unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(set_workspace(&path, "Nope", 1).unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(fs::read(&path).unwrap(), before);
        let missing = root.join("absent.conf");
        assert!(remove(&missing, "A").is_err());
        assert!(!missing.exists());
        // A hand-edited file that names a section twice is refused, not guessed.
        fs::write(&path, "[A]\nworkspace = 1\n[A]\nworkspace = 2\n").unwrap();
        assert_eq!(remove(&path, "A").unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}
