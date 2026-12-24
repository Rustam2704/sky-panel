//! Active KGlobalAccel shortcuts, kept separate from the window that presents them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub action: String,
    /// Alternative combinations, each made of individual key names.
    pub keys: Vec<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub title: String,
    pub rows: Vec<Row>,
}

fn key_name(raw: &str) -> &str {
    match raw {
        "Return" => "Enter",
        "Print" => "PrtSc",
        "Escape" => "Esc",
        _ => raw,
    }
}

fn combinations(active: &str) -> Vec<Vec<String>> {
    active.replace("\\t", "\t").split('\t').filter_map(|combo| {
        let combo = combo.trim();
        if combo.is_empty() || combo.eq_ignore_ascii_case("none") {
            return None;
        }
        let mut parts: Vec<String> = combo.split('+').filter(|part| !part.is_empty()).map(|part| key_name(part).to_string()).collect();
        if combo.ends_with("++") || combo == "+" {
            parts.push("+".to_string());
        }
        (!parts.is_empty()).then_some(parts)
    }).collect()
}

fn title_for(component: &str, friendly: Option<&str>) -> String {
    match component {
        "kmix" => "Sound".into(),
        "mediacontrol" => "Media".into(),
        "org_kde_powerdevil" => "Power".into(),
        "ksmserver" => "Session".into(),
        "KDE Keyboard Layout Switcher" => "Keyboard layout".into(),
        _ => friendly.filter(|s| !s.is_empty()).unwrap_or(component).to_string(),
    }
}

fn kwin_title(action: &str) -> &'static str {
    if action.contains("Desktop") || action.starts_with("Sky Move ") {
        "Desktops"
    } else if action.starts_with("Window") || action.starts_with("Walk Through") || action.starts_with("Kill Window")
        || action.starts_with("Switch Window") || action.starts_with("Switch to Screen") || action.starts_with("Sky Arrow")
        || action.starts_with("Sky Resize") || action.starts_with("Sky Screen") || action.starts_with("Activate Window")
        || action.starts_with("MoveMouse") || action.starts_with("disableInputCapture") || action == "Edit Tiles"
    {
        "Windows"
    } else {
        "Effects & zoom"
    }
}

fn desktop_name(file: &str, env: &impl Fn(&str) -> Option<String>) -> Option<String> {
    let home = env("XDG_DATA_HOME").or_else(|| env("HOME").map(|p| format!("{p}/.local/share")));
    let dirs = env("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let roots = home.into_iter().chain(dirs.split(':').filter(|d| !d.is_empty()).map(str::to_owned));
    for root in roots {
        let path = Path::new(&root).join("applications").join(file);
        let Ok(content) = std::fs::read_to_string(path) else { continue };
        let mut in_entry = false;
        for line in content.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                in_entry = line == "[Desktop Entry]";
            } else if in_entry && let Some(name) = line.strip_prefix("Name=") && !name.trim().is_empty() {
                return Some(name.trim().to_string());
            }
        }
    }
    None
}

/// Parse KConfig text. Only the first two commas separate the active binding, default and friendly text.
pub fn parse(text: &str, env: &impl Fn(&str) -> Option<String>) -> Vec<Group> {
    let mut section = String::new();
    let mut names = BTreeMap::<String, String>::new();
    let mut pending = Vec::<(String, String, String, Vec<Vec<String>>)>::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            section = line.to_string();
            continue;
        }
        let Some((action, value)) = line.split_once('=') else { continue };
        if action == "_k_friendly_name" {
            if let Some(component) = section.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                names.insert(component.to_string(), value.to_string());
            }
            continue;
        }
        if section.contains("[$") || section.starts_with("[$") || action.starts_with('#') {
            continue;
        }
        let (component, service) = if let Some(file) = section.strip_prefix("[services][").and_then(|s| s.strip_suffix(']')) {
            ("services", Some(file))
        } else if let Some(component) = section.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            (component, None)
        } else {
            continue;
        };
        let mut fields = value.splitn(3, ',');
        let active = fields.next().unwrap_or_default();
        let _default = fields.next();
        let friendly = fields.next().unwrap_or(action).trim();
        let keys = combinations(active);
        if keys.is_empty() { continue }
        // these take the sign Shift makes of a digit, so that no program types it, and do nothing: "Sky Move N" is the row to show
        if component == "kwin" && action.starts_with("Sky Quiet ") { continue }
        let display = if let Some(file) = service.filter(|_| action == "_launch") {
            desktop_name(file, env).unwrap_or_else(|| if friendly == action { file.trim_end_matches(".desktop").to_string() } else { friendly.to_string() })
        } else if friendly.is_empty() { action.to_string() } else { friendly.to_string() };
        pending.push((component.to_string(), action.to_string(), display, keys));
    }

    let mut groups = BTreeMap::<String, Vec<Row>>::new();
    for (component, source_action, action, keys) in pending {
        let title = match component.as_str() {
            "kwin" => kwin_title(&source_action).to_string(),
            "services" => "Apps".into(),
            _ => title_for(&component, names.get(&component).map(String::as_str)),
        };
        groups.entry(title).or_default().push(Row { action, keys });
    }
    for rows in groups.values_mut() {
        rows.sort_by_key(|row| row.action.to_lowercase());
    }
    let priority = ["Windows", "Desktops", "Effects & zoom", "Apps"];
    let mut output = Vec::new();
    for title in priority {
        if let Some(rows) = groups.remove(title) {
            output.push(Group { title: title.into(), rows });
        }
    }
    output.extend(groups.into_iter().map(|(title, rows)| Group { title, rows }));
    output
}

/// Read the live per-user KGlobalAccel file at window start.
pub fn load() -> std::io::Result<Vec<Group>> {
    let env = |key: &str| std::env::var(key).ok();
    let path = env("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| env("HOME").map(|h| Path::new(&h).join(".config")))
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no user config directory"))?.join("kglobalshortcutsrc");
    Ok(parse(&std::fs::read_to_string(path)?, &env))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../tests/fixtures/kglobalshortcutsrc.live");

    #[test]
    fn shortcuts_fixture_is_active_only_and_grouped() {
        let groups = parse(FIXTURE, &|_| None);
        assert_eq!(groups.iter().take(4).map(|g| g.title.as_str()).collect::<Vec<_>>(), ["Windows", "Desktops", "Effects & zoom", "Apps"]);
        assert!(groups.iter().map(|g| g.rows.len()).sum::<usize>() > 30);
        let windows = &groups[0].rows;
        let walk = windows.iter().find(|r| r.action == "Walk Through Windows").unwrap();
        assert_eq!(walk.keys, vec![vec!["Alt", "Tab"]]);
        assert!(groups.iter().flat_map(|g| &g.rows).all(|r| !r.action.contains("Cycle Overview")));
        assert!(groups.iter().all(|g| g.title != "Activity Manager"));
        assert!(groups.iter().flat_map(|g| &g.rows).any(|r| r.action == "Zoom In" && r.keys[0] == ["Meta", "+"]));
    }

    #[test]
    fn shortcuts_service_launch_uses_desktop_name() {
        let dir = crate::scratch::ScratchDir::new("shortcuts-179");
        std::fs::create_dir_all(dir.join("applications")).unwrap();
        std::fs::write(dir.join("applications/sky-kitty.desktop"), "[Desktop Entry]\nName=Kitty Terminal\n").unwrap();
        let groups = parse(FIXTURE, &|key| (key == "XDG_DATA_HOME").then(|| dir.to_string_lossy().into_owned()));
        let app = groups.iter().find(|g| g.title == "Apps").unwrap().rows.iter().find(|r| r.action == "Kitty Terminal").unwrap();
        assert_eq!(app.keys, vec![vec!["Meta", "Enter"]]);
    }

    #[test]
    fn shortcuts_commas_and_both_tab_forms() {
        let groups = parse("[kwin]\nWalk Through Windows=Alt+Tab\\tMeta+Tab,Alt+Tab,Walk Through Windows, current\nOther=Ctrl+A\tCtrl+B,none,Friendly, with comma\nDead=none,Meta+C,Not active\n", &|_| None);
        let rows: Vec<_> = groups.iter().flat_map(|g| &g.rows).collect();
        assert_eq!(rows[0].action, "Walk Through Windows, current");
        assert_eq!(rows[0].keys, vec![vec!["Alt", "Tab"], vec!["Meta", "Tab"]]);
        assert_eq!(rows[1].action, "Friendly, with comma");
        assert_eq!(rows[1].keys.len(), 2);
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn an_action_that_only_keeps_a_sign_from_the_programs_has_no_row() {
        let groups = parse("[kwin]\nSky Move 1=Meta+Shift+1,none,Move the window to desktop 1\nSky Quiet !=Meta+!,none,Keep the sign of Meta+Shift+digit from the program\n", &|_| None);
        let rows: Vec<_> = groups.iter().flat_map(|g| &g.rows).map(|r| r.action.as_str()).collect();
        assert_eq!(rows, ["Move the window to desktop 1"]);
    }
}
