//! The date item's text sources (step 2.2a): the language file, the translations (`strings.py`), the cache key of `panel-date` and
//! the tooltip `panel-date-render` writes to `panel-date.tool`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::clock::Civil;
use crate::settings::config_dir;

/// `strings.LANGUAGES`.
pub const LANGUAGES: [&str; 3] = ["en", "ua", "ru"];

/// `${XDG_CONFIG_HOME:-$HOME/.config}/sky-desktop/lang`.
pub fn lang_path(env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    config_dir(env).join("lang")
}

/// The raw text of the language file; `None` when it cannot be read (`cat ... 2>/dev/null`).
pub fn read_lang(env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    std::fs::read_to_string(lang_path(env)).ok()
}

/// `strings.lang()`: the file's text stripped, when it is one of the three languages, else `en`.
pub fn lang_of(text: Option<&str>) -> &'static str {
    let code = text.map_or("", str::trim);
    LANGUAGES.iter().copied().find(|l| *l == code).unwrap_or("en")
}

/// The cache key of `panel-date` (`$today:$language`): the day `%F` and the language file text as `$(cat ...)` gives it (trailing
/// newlines removed, nothing else). The picture is drawn again only when the key changes.
pub fn cache_key(iso_day: &str, lang_text: Option<&str>) -> String {
    format!("{iso_day}:{}", lang_text.unwrap_or("").trim_end_matches('\n'))
}

/// The dictionaries of `strings/<code>.json`, read once per code.
pub struct Strings {
    dir: PathBuf,
    cache: HashMap<String, HashMap<String, String>>,
}

impl Strings {
    pub fn new(dir: &Path) -> Strings {
        Strings { dir: dir.to_path_buf(), cache: HashMap::new() }
    }

    /// A missing or invalid file is an empty dictionary (`_dictionary` returns `{}`).
    fn dictionary(&mut self, code: &str) -> &HashMap<String, String> {
        let dir = &self.dir;
        self.cache.entry(code.to_string()).or_insert_with(|| {
            let text = std::fs::read_to_string(dir.join(format!("{code}.json"))).unwrap_or_default();
            match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(serde_json::Value::Object(m)) => m.into_iter().filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string()))).collect(),
                _ => HashMap::new(),
            }
        })
    }

    /// `strings.t(key, *args)` for language `lang`: the language's text, else English, else the key; `{0}` `{1}` ... are replaced
    /// when arguments are given (`str.format`; `{{` and `}}` are literal braces).
    pub fn t(&mut self, lang: &str, key: &str, args: &[&str]) -> String {
        let value = match self.dictionary(lang).get(key) {
            Some(v) => v.clone(),
            None => self.dictionary("en").get(key).cloned().unwrap_or_else(|| key.to_string()),
        };
        if args.is_empty() { value } else { format(&value, args) }
    }
}

/// `str.format` with positional fields only.
fn format(template: &str, args: &[&str]) -> String {
    let mut out = String::new();
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                let mut index = String::new();
                for d in chars.by_ref() {
                    if d == '}' {
                        break;
                    }
                    index.push(d);
                }
                if let Some(a) = index.parse::<usize>().ok().and_then(|i| args.get(i)) {
                    out.push_str(a);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// The date item's tooltip: `clock.full_date` of weekday, day, month and year in the language: "Wednesday, 4 November 2026".
pub fn tooltip(strings: &mut Strings, lang: &str, day: Civil) -> String {
    let week = strings.t(lang, &format!("date.week.{}", day.iso_weekday()), &[]);
    let month = strings.t(lang, &format!("date.month.{}", day.month), &[]);
    strings.t(lang, "clock.full_date", &[&week, &day.day.to_string(), &month, &day.year.to_string()])
}

#[cfg(test)]
mod tests {
    use super::*;

    const STRINGS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop/strings");

    #[test]
    fn the_language_is_the_stripped_file_text_or_english() {
        assert_eq!(lang_of(Some("ru\n")), "ru");
        assert_eq!(lang_of(Some("  ua  ")), "ua");
        assert_eq!(lang_of(Some("xx")), "en");
        assert_eq!(lang_of(Some("")), "en");
        assert_eq!(lang_of(None), "en");
    }

    // parity: ITM-016 parity: G2-148
    #[test]
    fn the_cache_key_is_the_day_and_the_language_text_without_trailing_newlines() {
        assert_eq!(cache_key("2026-11-04", Some("en\n")), "2026-11-04:en");
        assert_eq!(cache_key("2026-11-04", Some("en\n\n")), "2026-11-04:en");
        assert_eq!(cache_key("2026-11-04", None), "2026-11-04:", "no file: empty language, not `en`");
        assert_ne!(cache_key("2026-11-04", Some("ru")), cache_key("2026-11-04", Some("en")));
        assert_ne!(cache_key("2026-11-04", Some("en")), cache_key("2026-11-05", Some("en")));
        assert_eq!(cache_key("2026-11-04", Some(" ru")), "2026-11-04: ru", "only newlines are stripped");
    }

    // parity: ITX-009
    #[test]
    fn the_tooltip_is_the_full_date_in_the_language() {
        let mut s = Strings::new(Path::new(STRINGS));
        let day = Civil::parse_iso("2026-11-04").expect("date");
        assert_eq!(tooltip(&mut s, "en", day), "Wednesday, 4 November 2026");
        assert_eq!(tooltip(&mut s, "ru", day), "среда, 4 ноября 2026");
        assert_eq!(tooltip(&mut s, "ua", day), "середа, 4 листопада 2026");
        assert_eq!(tooltip(&mut s, "xx", day), "Wednesday, 4 November 2026", "unknown language falls back to English");
    }

    #[test]
    fn a_missing_key_is_its_own_name_and_a_missing_directory_is_empty() {
        let mut s = Strings::new(Path::new(STRINGS));
        assert_eq!(s.t("en", "no.such.key", &[]), "no.such.key");
        let mut none = Strings::new(Path::new("/nonexistent/strings"));
        assert_eq!(none.t("en", "date.week.1", &[]), "date.week.1");
        assert_eq!(format("{0}-{1}-{{x}}", &["a", "b"]), "a-b-{x}");
    }
}
