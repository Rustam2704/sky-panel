use std::path::PathBuf;

use crate::data::windows::StartupConfig;

#[derive(Clone, Debug, PartialEq)]
pub struct SessionConfig {
    pub font_family: String,
    pub font_pt: f64,
    pub icon_theme: String,
    pub theme_name: String,
    pub tooltip_delay_ms: u32,
    pub startup: StartupConfig,
}

impl SessionConfig {
    /// kdeglobals, plasmarc, klaunchrc, each as KConfig sees it: the user's file over the system's layers ([`config_layers`]); a
    /// missing file = defaults.
    pub fn read(env: &dyn Fn(&str) -> Option<String>) -> SessionConfig {
        let layers = config_layers(env);
        let file = |name: &str| merged(layers.iter().filter_map(|dir| std::fs::read_to_string(dir.join(name)).ok()));
        let kdeglobals = file("kdeglobals");
        let (font_family, font_pt) = font_from_kdeglobals(&kdeglobals);
        let icon_theme = env("SKY_ICON_THEME").filter(|s| !s.is_empty()).unwrap_or_else(|| icon_theme_from_kdeglobals(&kdeglobals));

        let plasmarc = file("plasmarc");
        let tooltip_delay_ms = delay_from_plasmarc(&plasmarc);
        let theme_name = theme_from_plasmarc(&plasmarc);

        let klaunchrc = file("klaunchrc");
        let startup = StartupConfig::parse(&klaunchrc);

        SessionConfig {
            font_family,
            font_pt,
            icon_theme,
            theme_name,
            tooltip_delay_ms,
            startup,
        }
    }
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self::read(&|_| None)
    }
}

/// The one place that knows where KConfig files live.
pub fn config_dir(env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    if let Some(xdg) = env("XDG_CONFIG_HOME").filter(|s| !s.is_empty()) {
        PathBuf::from(xdg)
    } else {
        let home = env("HOME").unwrap_or_default();
        PathBuf::from(home).join(".config")
    }
}

/// The directories a KConfig file is read from, lowest priority first: `$XDG_CONFIG_DIRS` (else `/etc/xdg`; its first entry is the
/// strongest) and then the user's own. Plasma puts `~/.config/kdedefaults` there: what the chosen global theme sets, the icon theme
/// among it, is written only to that layer. An env that names no home and no XDG directory has no layers.
fn config_layers(env: &dyn Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    let set = |name: &str| env(name).filter(|s| !s.is_empty());
    let system = set("XDG_CONFIG_DIRS");
    if system.is_none() && set("XDG_CONFIG_HOME").is_none() && set("HOME").is_none() {
        return Vec::new();
    }
    let system = system.unwrap_or_else(|| "/etc/xdg".into());
    let mut dirs: Vec<PathBuf> = system.split(':').filter(|d| !d.is_empty()).map(PathBuf::from).collect();
    dirs.reverse();
    dirs.push(config_dir(env));
    dirs
}

/// One text out of a KConfig file's layers (lowest priority first), as KConfig reads them: a later layer's key replaces an earlier
/// one's, `[$d]` deletes it, and what is marked `[$i]` (a key, a group or, before any group, the whole file) no later layer changes.
fn merged(layers: impl Iterator<Item = String>) -> String {
    use std::collections::{BTreeMap, BTreeSet};
    let mut groups: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let (mut locked_groups, mut locked_keys) = (BTreeSet::new(), BTreeSet::new());
    // `name[$ie]` is the name and its options
    let options = |text: &str| -> (String, String) {
        match text.strip_suffix(']').and_then(|t| t.rsplit_once("[$")) {
            Some((name, flags)) => (name.trim_end().to_string(), flags.to_string()),
            None => (text.to_string(), String::new()),
        }
    };
    for text in layers {
        // a lock binds the layers after the one that sets it
        let (mut group, mut last_layer, mut new_groups, mut new_keys) = (None::<String>, false, Vec::new(), Vec::new());
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            if line.starts_with('[') {
                let (name, flags) = options(line);
                if name.is_empty() {
                    last_layer |= group.is_none() && flags.contains('i');
                    continue;
                }
                if flags.contains('i') { new_groups.push(name.clone()); }
                group = Some(name);
                continue;
            }
            let Some(group) = &group else { continue };
            // KConfig writes a deleted key as `Key[$d]`, with no `=`
            let (key, value) = line.split_once('=').unwrap_or((line, ""));
            let (key, flags) = options(key.trim_end());
            let at = (group.clone(), key.clone());
            if locked_groups.contains(group) || locked_keys.contains(&at) { continue; }
            let entries = groups.entry(group.clone()).or_default();
            if flags.contains('d') { entries.remove(&key); } else { entries.insert(key, value.trim_start().to_string()); }
            if flags.contains('i') { new_keys.push(at); }
        }
        locked_groups.extend(new_groups);
        locked_keys.extend(new_keys);
        if last_layer { break; }
    }
    let mut out = String::new();
    for (group, entries) in groups {
        out.push_str(&group);
        out.push('\n');
        for (key, value) in entries {
            out.push_str(&format!("{key}={value}\n"));
        }
    }
    out
}

/// Look up data directories: `$XDG_DATA_HOME` (else `~/.local/share`), then `$XDG_DATA_DIRS` (else `/usr/local/share:/usr/share`).
/// An env providing neither HOME nor any XDG variable returns an empty list.
pub fn data_dirs(env: &dyn Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    let xdg_data_home = env("XDG_DATA_HOME").filter(|s| !s.is_empty());
    let xdg_data_dirs = env("XDG_DATA_DIRS").filter(|s| !s.is_empty());
    let home = env("HOME").filter(|s| !s.is_empty());

    if xdg_data_home.is_none() && xdg_data_dirs.is_none() && home.is_none() {
        return Vec::new();
    }

    let mut dirs = Vec::new();
    if let Some(h) = xdg_data_home {
        dirs.push(PathBuf::from(h));
    } else if let Some(h) = home {
        dirs.push(PathBuf::from(h).join(".local").join("share"));
    }

    if let Some(d) = xdg_data_dirs {
        for part in d.split(':') {
            let part = part.trim();
            if !part.is_empty() {
                dirs.push(PathBuf::from(part));
            }
        }
    } else {
        dirs.push(PathBuf::from("/usr/local/share"));
        dirs.push(PathBuf::from("/usr/share"));
    }

    dirs
}

/// The font Qt's default font is: `kdeglobals [General] font=Family,pointSize,...`; without the file Qt on KDE falls back to Noto Sans 10.
pub fn font_from_kdeglobals(text: &str) -> (String, f64) {
    let mut in_general = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_general = line == "[General]";
            continue;
        }
        if in_general && let Some(v) = line.strip_prefix("font=") {
            let mut parts = v.split(',');
            let family = parts.next().unwrap_or("").trim();
            let size = parts.next().and_then(|s| s.trim().parse::<f64>().ok()).filter(|s| s.is_finite() && *s > 0.0).unwrap_or(10.0);
            if !family.is_empty() {
                return (family.to_string(), size);
            }
        }
    }
    ("Noto Sans".to_string(), 10.0)
}

/// `kdeglobals [General] TerminalApplication=`: the terminal the person chose, a command line; empty when none was chosen.
pub fn terminal_application(env: &dyn Fn(&str) -> Option<String>) -> String {
    let text = merged(config_layers(env).iter().filter_map(|dir| std::fs::read_to_string(dir.join("kdeglobals")).ok()));
    let mut in_general = false;
    for line in text.lines() {
        if line.starts_with('[') {
            in_general = line == "[General]";
        } else if in_general && let Some(v) = line.strip_prefix("TerminalApplication=") {
            return v.trim().to_string();
        }
    }
    String::new()
}

/// `kdeglobals [Icons] Theme=`; the KDE default is `breeze`.
pub fn icon_theme_from_kdeglobals(text: &str) -> String {
    let mut in_icons = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_icons = line == "[Icons]";
            continue;
        }
        if in_icons && let Some(v) = line.strip_prefix("Theme=") {
            return v.trim().to_string();
        }
    }
    "breeze".to_string()
}

/// `plasmarc [PlasmaToolTips] Delay` (ms), default 700, 0 = off.
pub fn delay_from_plasmarc(text: &str) -> u32 {
    let mut in_group = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_group = line == "[PlasmaToolTips]";
            continue;
        }
        if in_group && let Some(v) = line.strip_prefix("Delay=") {
            // `cfg.readEntry("Delay", 700)`: an int; a negative value disables like 0 (`m_interval > 0`)
            return v.trim().parse::<i64>().map_or(crate::wayland::tooltip::DELAY_MS, |d| u32::try_from(d.max(0)).unwrap_or(0));
        }
    }
    crate::wayland::tooltip::DELAY_MS
}

/// `plasmarc [Theme] name=`, default `"default"`.
pub fn theme_from_plasmarc(text: &str) -> String {
    let mut in_theme = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_theme = line == "[Theme]";
            continue;
        }
        if in_theme && let Some(v) = line.strip_prefix("name=") {
            let name = v.trim();
            if !name.is_empty() {
                return name.to_string();
            }
        }
    }
    "default".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layers(texts: &[&str]) -> String { merged(texts.iter().map(|t| t.to_string())) }

    #[test]
    fn a_later_layer_wins_key_by_key() {
        let text = layers(&["[Icons]\nTheme=breeze\n[General]\nfont=Noto Sans,11\n", "# the user's\n[Icons]\nTheme=Mine\n"]);
        assert_eq!(icon_theme_from_kdeglobals(&text), "Mine");
        assert_eq!(font_from_kdeglobals(&text), ("Noto Sans".to_string(), 11.0));
        assert_eq!(icon_theme_from_kdeglobals(&layers(&["[Icons]\nTheme=X\n", "[Icons]\nTheme[$d]\n[Other]\nTheme=no\n"])), "breeze", "a deleted key is the default again");
    }

    #[test]
    fn what_a_layer_locks_no_later_one_changes() {
        for system in ["[Icons]\nTheme[$i]=Fixed\n", "[Icons][$i]\nTheme=Fixed\n", "[$i]\n[Icons]\nTheme=Fixed\n"] {
            assert_eq!(icon_theme_from_kdeglobals(&layers(&[system, "[Icons]\nTheme=Mine\n"])), "Fixed", "{system:?}");
        }
        // the lock is not on the layer that sets it
        assert_eq!(icon_theme_from_kdeglobals(&layers(&["[Icons]\nTheme[$i]=First\nTheme=Second\n"])), "Second");
    }

    #[test]
    fn the_first_config_dir_is_the_strongest_and_the_users_own_is_over_all() {
        let env = |name: &str| match name {
            "HOME" => Some("/h".to_string()),
            "XDG_CONFIG_DIRS" => Some("/h/.config/kdedefaults:/etc/xdg".to_string()),
            _ => None,
        };
        assert_eq!(config_layers(&env), ["/etc/xdg", "/h/.config/kdedefaults", "/h/.config"].map(PathBuf::from));
        assert!(config_layers(&|_| None).is_empty());
    }


    #[test]
    fn kdeglobals_fonts_and_the_icon_theme_are_read_like_qt_reads_them() {
        let text = "[General]\nfont=Inter,10,-1,5,50,0,0,0,0,0\nfixed=JetBrainsMono Nerd Font,10\n[Icons]\nTheme=Sky-Dark-Icons\n[Other]\nfont=Wrong,9";
        assert_eq!(font_from_kdeglobals(text), ("Inter".to_string(), 10.0));
        assert_eq!(font_from_kdeglobals(""), ("Noto Sans".to_string(), 10.0));
        assert_eq!(icon_theme_from_kdeglobals(text), "Sky-Dark-Icons");
        assert_eq!(icon_theme_from_kdeglobals(""), "breeze");
    }

    // parity: TIP-001 (plasmarc Delay, tooltiparea.cpp loadSettings)
    #[test]
    fn the_delay_is_plasmarcs_or_700_and_zero_turns_tooltips_off() {
        assert_eq!(delay_from_plasmarc(""), 700);
        assert_eq!(delay_from_plasmarc("[PlasmaToolTips]\nDelay=300\n"), 300);
        assert_eq!(delay_from_plasmarc("[PlasmaToolTips]\nDelay=0\n"), 0);
        assert_eq!(delay_from_plasmarc("[PlasmaToolTips]\nDelay=-1\n"), 0);
        assert_eq!(delay_from_plasmarc("[Other]\nDelay=5\n"), 700);
    }

    #[test]
    fn the_theme_name_is_plasmarcs_or_default() {
        assert_eq!(theme_from_plasmarc(""), "default");
        assert_eq!(theme_from_plasmarc("[Theme]\nname=sky\n"), "sky");
        assert_eq!(theme_from_plasmarc("[Theme]\nname=\n"), "default");
        assert_eq!(theme_from_plasmarc("[Other]\nname=sky\n"), "default");
    }

    #[test]
    fn data_dirs_resolution() {
        let none = |_: &str| None;
        assert_eq!(data_dirs(&none), Vec::<PathBuf>::new());

        let home_only = |k: &str| (k == "HOME").then(|| "/home/test".to_string());
        assert_eq!(
            data_dirs(&home_only),
            vec![
                PathBuf::from("/home/test/.local/share"),
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
            ]
        );

        let custom = |k: &str| match k {
            "XDG_DATA_HOME" => Some("/custom/share".to_string()),
            "XDG_DATA_DIRS" => Some("/opt/share:/other/share".to_string()),
            _ => None,
        };
        assert_eq!(
            data_dirs(&custom),
            vec![
                PathBuf::from("/custom/share"),
                PathBuf::from("/opt/share"),
                PathBuf::from("/other/share"),
            ]
        );
    }

    #[test]
    fn session_config_read_with_defaults() {
        let none = |_: &str| None;
        let cfg = SessionConfig::read(&none);
        assert_eq!(
            cfg,
            SessionConfig {
                font_family: "Noto Sans".to_string(),
                font_pt: 10.0,
                icon_theme: "breeze".to_string(),
                theme_name: "default".to_string(),
                tooltip_delay_ms: 700,
                startup: StartupConfig::default(),
            }
        );
    }

    #[test]
    fn session_config_read_from_config_files() {
        let dir = crate::scratch::ScratchDir::new("sessionconfig-243");
        let _ = std::fs::write(
            dir.join("kdeglobals"),
            "[General]\nfont=Inter,11,-1,5,50,0,0,0,0,0\n[Icons]\nTheme=Sky-Dark-Icons\n",
        );
        let _ = std::fs::write(dir.join("plasmarc"), "[PlasmaToolTips]\nDelay=350\n\n[Theme]\nname=sky\n");
        let _ = std::fs::write(
            dir.join("klaunchrc"),
            "[FeedbackStyle]\nTaskbarButton=false\n\n[TaskbarButtonSettings]\nTimeout=12\n",
        );

        let d = dir.display().to_string();
        let env = move |k: &str| (k == "XDG_CONFIG_HOME").then(|| d.clone());
        let cfg = SessionConfig::read(&env);
        assert_eq!(
            cfg,
            SessionConfig {
                font_family: "Inter".to_string(),
                font_pt: 11.0,
                icon_theme: "Sky-Dark-Icons".to_string(),
                theme_name: "sky".to_string(),
                tooltip_delay_ms: 350,
                startup: StartupConfig {
                    taskbar_button: false,
                    timeout_secs: 12,
                },
            }
        );

    }

    #[test]
    fn sky_icon_theme_env_override() {
        let env = |k: &str| match k {
            "SKY_ICON_THEME" => Some("CustomTheme".to_string()),
            _ => None,
        };
        let cfg = SessionConfig::read(&env);
        assert_eq!(cfg.icon_theme, "CustomTheme");

        let env_empty = |k: &str| match k {
            "SKY_ICON_THEME" => Some("".to_string()),
            _ => None,
        };
        let cfg_empty = SessionConfig::read(&env_empty);
        assert_eq!(cfg_empty.icon_theme, "breeze");
    }
}
