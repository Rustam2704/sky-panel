//! Theme tokens from `theme.json` (the owner's single source of style; `desktop/share/sky-desktop/theme.json`).
//!
//! Step 1.1 reads only `background` (the panel is a flat opaque rectangle in this colour: inventory PJS-015, Plasma theme
//! `sky` `widgets/panel-background.svg`). Hot reload and the other tokens come with the render step (1.4).

use std::path::PathBuf;

use serde::Deserialize;

/// An opaque colour, 8 bits per channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

#[derive(Debug)]
pub enum ThemeError {
    Read(PathBuf, std::io::Error),
    Json(serde_json::Error),
    Colour(String),
}

impl std::fmt::Display for ThemeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ThemeError::Read(p, e) => write!(f, "cannot read theme {}: {e}", p.display()),
            ThemeError::Json(e) => write!(f, "theme.json is not valid: {e}"),
            ThemeError::Colour(c) => write!(f, "theme.json token `background` is not #rrggbb: {c:?}"),
        }
    }
}

impl std::error::Error for ThemeError {}

#[derive(Deserialize)]
struct Tokens {
    background: String,
}

/// Parse `#rrggbb`.
pub fn parse_hex(s: &str) -> Result<Rgb, ThemeError> {
    let bad = || ThemeError::Colour(s.to_string());
    let hex = s.strip_prefix('#').ok_or_else(bad)?;
    if hex.len() != 6 || !hex.is_ascii() {
        return Err(bad());
    }
    let ch = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| bad());
    Ok(Rgb(ch(0)?, ch(2)?, ch(4)?))
}

/// The `background` token of a theme.json text.
pub fn background_from_json(text: &str) -> Result<Rgb, ThemeError> {
    let tokens: Tokens = serde_json::from_str(text).map_err(ThemeError::Json)?;
    parse_hex(&tokens.background)
}

/// The tokens the strip digits and the clock use besides the background (`@COLOUR_TEXT@`, `@COLOUR_DIM@`, `@COLOUR_ACCENT@` of the
/// indicator QML). Step 1.4 reads them; an absent token takes the value the repo's `theme.json` has today.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub background: Rgb,
    pub text: Rgb,
    pub dim: Rgb,
    pub accent: Rgb,
}

#[derive(Deserialize)]
struct PaletteTokens {
    background: String,
    text: Option<String>,
    dim: Option<String>,
    accent: Option<String>,
}

/// The palette of a theme.json text; `background` is required, the others default to `#c6d0d9` / `#3f4a52` / `#0d8ecb`.
pub fn palette_from_json(text: &str) -> Result<Palette, ThemeError> {
    let t: PaletteTokens = serde_json::from_str(text).map_err(ThemeError::Json)?;
    let pick = |v: &Option<String>, default: Rgb| v.as_deref().map_or(Ok(default), parse_hex);
    Ok(Palette {
        background: parse_hex(&t.background)?,
        text: pick(&t.text, Rgb(0xc6, 0xd0, 0xd9))?,
        dim: pick(&t.dim, Rgb(0x3f, 0x4a, 0x52))?,
        accent: pick(&t.accent, Rgb(0x0d, 0x8e, 0xcb))?,
    })
}

/// The theme the panel was built with: the repo's `theme.json` at build time.
pub const BUILT_IN: &str = include_str!("../vendor/setup/desktop/share/sky-desktop/theme.json");

/// The palette of [`BUILT_IN`] (the literal is what the repo file holds today; a test keeps the two equal).
pub fn built_in_palette() -> Palette {
    palette_from_json(BUILT_IN).unwrap_or(Palette { background: Rgb(0, 0, 0), text: Rgb(0xc6, 0xd0, 0xd9), dim: Rgb(0x3f, 0x4a, 0x52), accent: Rgb(0x0d, 0x8e, 0xcb) })
}

/// The theme text and its palette for a start. A theme file that cannot be used (no path, unreadable, not JSON, a colour that is not
/// `#rrggbb`) is not the end of the panel (P3-6): the built-in theme is taken whole, so every reader of the text gets a valid one,
/// and the reason is a journal line, `theme-built-in` (P1-6).
pub fn load(env: &dyn Fn(&str) -> Option<String>) -> (String, Palette) {
    let read = || -> Result<(String, Palette), String> {
        let path = theme_path(env).ok_or("neither SKY_THEME, XDG_DATA_HOME nor HOME is set")?;
        let text = std::fs::read_to_string(&path).map_err(|e| format!("cannot read theme {}: {e}", path.display()))?;
        let palette = palette_from_json(&text).map_err(|e| e.to_string())?;
        Ok((text, palette))
    };
    match read() {
        Ok(loaded) => loaded,
        Err(why) => {
            crate::log::error("theme-built-in", &[("why", &why)]);
            (BUILT_IN.to_string(), built_in_palette())
        }
    }
}

/// Where theme.json lives: `$SKY_THEME` (explicit file), else `$XDG_DATA_HOME/sky-desktop/theme.json`, else
/// `~/.local/share/sky-desktop/theme.json` (the installed copy, `tools/desktop.py` puts it there).
pub fn theme_path(env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if let Some(p) = env("SKY_THEME").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let data = match env("XDG_DATA_HOME").filter(|p| !p.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => PathBuf::from(env("HOME").filter(|p| !p.is_empty())?).join(".local/share"),
    };
    Some(data.join("sky-desktop/theme.json"))
}

/// Load the `background` token from the theme file found by [`theme_path`].
pub fn load_background() -> Result<Rgb, ThemeError> {
    let path = theme_path(|k| std::env::var(k).ok())
        .ok_or_else(|| ThemeError::Colour("neither SKY_THEME, XDG_DATA_HOME nor HOME is set".into()))?;
    let text = std::fs::read_to_string(&path).map_err(|e| ThemeError::Read(path, e))?;
    background_from_json(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_theme_is_the_repo_file_and_stands_in_for_a_broken_one() {
        assert_eq!(palette_from_json(BUILT_IN).ok(), Some(built_in_palette()));
        assert_eq!(built_in_palette().background, Rgb(0, 0, 0));
        let dir = std::env::temp_dir().join(format!("sky-panel-theme-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in [("broken.json", "{\"background\": "), ("colour.json", "{\"background\": \"black\"}"), ("token.json", "{\"text\": \"#ffffff\"}")] {
            let file = dir.join(name);
            std::fs::write(&file, text).unwrap();
            let path = file.display().to_string();
            assert_eq!(load(&|k| (k == "SKY_THEME").then(|| path.clone())), (BUILT_IN.to_string(), built_in_palette()), "{name}");
        }
        let missing = dir.join("nope.json").display().to_string();
        assert_eq!(load(&|k| (k == "SKY_THEME").then(|| missing.clone())).1, built_in_palette());
        assert_eq!(load(&|_| None).0, BUILT_IN);
        let good = dir.join("good.json");
        std::fs::write(&good, "{\"background\": \"#102030\"}").unwrap();
        let path = good.display().to_string();
        assert_eq!(load(&|k| (k == "SKY_THEME").then(|| path.clone())).1.background, Rgb(0x10, 0x20, 0x30));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parses_hex() {
        assert_eq!(parse_hex("#000000").ok(), Some(Rgb(0, 0, 0)));
        assert_eq!(parse_hex("#12171a").ok(), Some(Rgb(0x12, 0x17, 0x1a)));
        assert!(parse_hex("12171a").is_err());
        assert!(parse_hex("#12171").is_err());
        assert!(parse_hex("#12171g").is_err());
        assert!(parse_hex("#12171é").is_err());
    }

    #[test]
    fn repo_theme_json_background() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop/theme.json");
        let text = std::fs::read_to_string(path).unwrap();
        // value of the `background` token in the repo file today: #000000 (panel-background.svg is this colour)
        assert_eq!(background_from_json(&text).ok(), Some(Rgb(0, 0, 0)));
    }

    #[test]
    fn palette_reads_the_tokens_and_defaults_the_missing_ones() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop/theme.json");
        let p = palette_from_json(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!((p.background, p.text, p.dim, p.accent), (Rgb(0, 0, 0), Rgb(0xc6, 0xd0, 0xd9), Rgb(0x3f, 0x4a, 0x52), Rgb(0x0d, 0x8e, 0xcb)));
        let only_bg = palette_from_json(r##"{"background": "#12171a"}"##).unwrap();
        assert_eq!((only_bg.text, only_bg.dim, only_bg.accent), (p.text, p.dim, p.accent));
        assert!(palette_from_json(r##"{"background": "#000000", "dim": "red"}"##).is_err());
    }

    #[test]
    fn missing_token_is_an_error() {
        assert!(background_from_json("{\"surface\": \"#12171a\"}").is_err());
        assert!(background_from_json("nope").is_err());
    }

    #[test]
    fn path_precedence() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
        };
        assert_eq!(
            theme_path(env(&[("SKY_THEME", "/x/t.json"), ("XDG_DATA_HOME", "/d"), ("HOME", "/h")])),
            Some(PathBuf::from("/x/t.json"))
        );
        assert_eq!(
            theme_path(env(&[("XDG_DATA_HOME", "/d"), ("HOME", "/h")])),
            Some(PathBuf::from("/d/sky-desktop/theme.json"))
        );
        assert_eq!(theme_path(env(&[("HOME", "/h")])), Some(PathBuf::from("/h/.local/share/sky-desktop/theme.json")));
        assert_eq!(theme_path(env(&[])), None);
    }
}
