//! The owner's translations (`desktop/share/sky-desktop/strings.py`): `strings/<lang>.json` next to the installed theme, the
//! language from `~/.config/sky-desktop/lang` (`en`, `ua`, `ru`; anything else is `en`), a missing key falls back to English and
//! then to the key itself. The English dictionary of the repo is compiled in, so a missing installation still has words.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

const EN: &str = include_str!("../../../../desktop/share/sky-desktop/strings/en.json");
const LANGUAGES: [&str; 3] = ["en", "ua", "ru"];

#[derive(Clone, Debug, Default)]
pub struct Strings {
    chosen: HashMap<String, String>,
    english: HashMap<String, String>,
}

fn dictionary(text: &str) -> HashMap<String, String> {
    serde_json::from_str::<HashMap<String, serde_json::Value>>(text)
        .map(|m| m.into_iter().filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string()))).collect())
        .unwrap_or_default()
}

/// `strings.lang()`: the code in the file, `en` when it is missing or unknown.
pub fn language(config_home: &Path) -> &'static str {
    let code = std::fs::read_to_string(config_home.join("sky-desktop/lang")).unwrap_or_default();
    LANGUAGES.into_iter().find(|l| *l == code.trim()).unwrap_or("en")
}

impl Strings {
    /// The dictionaries of this session (`env` gives `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `HOME`).
    pub fn load(env: &dyn Fn(&str) -> Option<String>) -> Strings {
        let home = env("HOME").map(PathBuf::from).unwrap_or_default();
        let config = env("XDG_CONFIG_HOME").filter(|s| !s.is_empty()).map_or_else(|| home.join(".config"), PathBuf::from);
        let data = env("XDG_DATA_HOME").filter(|s| !s.is_empty()).map_or_else(|| home.join(".local/share"), PathBuf::from);
        let lang = language(&config);
        let chosen = if lang == "en" { HashMap::new() } else { std::fs::read_to_string(data.join(format!("sky-desktop/strings/{lang}.json"))).map(|t| dictionary(&t)).unwrap_or_default() };
        Strings { chosen, english: dictionary(EN) }
    }

    /// English only (tests, pictures).
    pub fn english() -> Strings {
        Strings { chosen: HashMap::new(), english: dictionary(EN) }
    }

    /// `t(key)`.
    pub fn t<'a>(&'a self, key: &'a str) -> &'a str {
        self.chosen.get(key).or_else(|| self.english.get(key)).map_or(key, String::as_str)
    }

    /// `t(key, arg)`: `{0}` replaced.
    pub fn t1(&self, key: &str, arg: &str) -> String {
        self.t(key).replace("{0}", arg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_is_compiled_in_and_an_unknown_key_is_itself() {
        let s = Strings::english();
        assert_eq!(s.t("net.airplane"), "Airplane mode");
        assert_eq!(s.t("no.such.key"), "no.such.key");
        assert_eq!(s.t1("net.connecting", "Home"), "Connecting to Home…");
    }

    #[test]
    fn the_language_file_picks_a_known_code_only() {
        let dir = std::env::temp_dir().join(format!("sky-strings-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sky-desktop")).unwrap();
        std::fs::write(dir.join("sky-desktop/lang"), "ru\n").unwrap();
        assert_eq!(language(&dir), "ru");
        std::fs::write(dir.join("sky-desktop/lang"), "de").unwrap();
        assert_eq!(language(&dir), "en");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
