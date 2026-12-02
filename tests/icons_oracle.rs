//! Icons against the 0.6 pictures (apple, power, launcher: SVG files rendered at the exact device size) and the owner's
//! `launchers.json` (7 desktop ids: Icon= lookup through the theme chain, fallback `application-x-executable`).
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;

use serde_json::Value as J;
use sky_panel::render::icons::{IconThemes, FALLBACK_ICON};
use sky_panel::render::ninepatch::{NinePatch, substitute_tokens};
use sky_panel::settings::DesktopDirs;
use sky_panel::settings::pyvalue;

mod common;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const MANIFEST: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../setup/work/2026-11-04-panel-rust/oracle/pictures/manifest.json");
const THEME: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop/theme.json");
const SKY_DIALOG: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop-hosts/spectre/share/plasma/desktoptheme/sky/dialogs/background.svg");

fn json(path: &str) -> J {
    pyvalue::parse(&std::fs::read_to_string(path).expect("read")).expect("parse").to_serde()
}

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok()
}

#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
fn owner_launchers_resolve_to_icon_files() {
    let ids: Vec<String> = json(&format!("{FIXTURES}/launchers-owner.json")).as_array().expect("array").iter().map(|v| v.as_str().expect("s").to_string()).collect();
    assert_eq!(ids.len(), 7);
    let desktop = DesktopDirs::from_env(env);
    let mut themes = IconThemes::from_env(env);
    // the live theme is Sky-Dark-Icons (inherits Papirus-Dark); the test pins the chain the oracle used
    let chain = ["Papirus-Dark"];
    let mut found = 0;
    for entry in &ids {
        let app = entry.trim_start_matches("applications:").trim_end_matches(".desktop");
        let icon = desktop.icon_of(app);
        let path = themes.launcher_icon(&chain, &icon, 40, 1);
        let path = path.unwrap_or_else(|| panic!("{app}: Icon={icon:?} resolved to nothing"));
        assert!(path.is_file(), "{app}: {}", path.display());
        println!("{app:<34} Icon={icon:<34} -> {}", path.display());
        found += 1;
    }
    assert_eq!(found, 7);
}

#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
fn unknown_name_falls_back_to_the_executable_icon() {
    let mut themes = IconThemes::from_env(env);
    let p = themes.launcher_icon(&["Papirus-Dark"], "no-such-icon-xyz", 48, 1).expect("fallback");
    assert_eq!(p.file_name().and_then(|n| n.to_str()), Some("application-x-executable.svg"));
    assert!(p.to_string_lossy().contains("Papirus-Dark/48x48/mimetypes"), "{}", p.display());
    assert_eq!(FALLBACK_ICON, "application-x-executable");
    // an absolute Icon= path is used as it is
    assert_eq!(themes.lookup(&[], "/etc/hostname", 48, 1).as_deref(), Some(Path::new("/etc/hostname")).filter(|p| p.exists()));
}

#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
fn the_default_launcher_icon_is_the_oracle_file() {
    let manifest = json(MANIFEST);
    let want = manifest["pictures"].as_array().expect("pictures").iter().find(|p| p["id"].as_str().is_some_and(|i| i.starts_with("launcher/default-icon"))).expect("default icon picture");
    let mut themes = IconThemes::from_env(env);
    let got = themes.launcher_icon(&["Papirus-Dark"], "", 40, 1).expect("icon");
    assert_eq!(got.to_string_lossy(), want["system_file"].as_str().expect("file"));
}

/// Apple and power are Qt Quick `Image` items showing a theme SVG: `render::vector` draws them byte for byte like Qt (no threshold).
#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
fn apple_and_power_pictures_are_byte_equal_to_the_qtsvg_references() {
    let manifest = json(MANIFEST);
    let (mut n, mut bad) = (0, Vec::new());
    for p in manifest["pictures"].as_array().expect("pictures") {
        let item = p["item"].as_str().expect("item");
        if !matches!(item, "apple" | "power") {
            continue;
        }
        let Some(file) = p["system_file"].as_str() else { continue };
        let svg = std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{file}: {e}"));
        for scale in ["1.0", "1.4"] {
            let d = common::qt_diff(p, scale, &svg);
            if d != 0 {
                bad.push(format!("{item} {} @{scale}: {d} bytes differ", p["id"]));
            }
            n += 1;
        }
    }
    println!("QT-EQUAL apple+power: {n} comparisons, {} not byte-equal", bad.len());
    assert!(n >= 6, "{n} comparisons");
    assert!(bad.is_empty(), "{bad:?}");
}

/// The launcher is a `Kirigami.Icon`: its pictures are compared with the original panel's, byte for byte, in tests/launcher_oracle.rs (step
/// 2.R2; the resvg ceilings that stood here are gone). What this file pins is the FILE choice of the KDE loader (kiconthemes 6.31.0, not the
/// freedesktop lookup `IconThemes::lookup` of the dock): at 1.0 the `22x22` directory, at 1.4 the scaled `22x22@2x` one (a scaled directory of
/// exactly the requested size is searched first), `.png` before `.svg` inside one theme, a name's last `-word` cut off in every theme before
/// the next theme is looked at.
#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
fn the_kde_loader_picks_the_file_kirigami_draws() {
    let mut themes = IconThemes::from_env(env);
    let loader = themes.kde_loader(&["Sky-Dark-Icons"]);
    assert_eq!(loader.chain(), ["Sky-Dark-Icons", "Papirus-Dark", "breeze-dark", "breeze", "hicolor"]);
    let pick = |name: &str, scale: f64| loader.icon_file(name, 22, scale).map(|(p, unknown)| (p.to_string_lossy().into_owned(), unknown));
    let (f1, _) = pick("firefox-developer-edition", 1.0).expect("found");
    let (f14, _) = pick("firefox-developer-edition", 1.4).expect("found");
    assert!(f1.ends_with("Papirus-Dark/22x22/apps/firefox-developer-edition.svg"), "{f1}");
    assert!(f14.ends_with("Papirus-Dark/22x22@2x/apps/firefox-developer-edition.svg"), "{f14}");
    let (x14, _) = pick("application-x-executable", 1.4).expect("found");
    assert!(x14.ends_with("Papirus-Dark/22x22@2x/mimetypes/application-x-executable.svg"), "{x14}");
    // a name that exists nowhere is the `unknown` icon (Kirigami.Icon's default fallback), flagged (a hyphenated name is cut word by word first: `no-such-icon` finds `no.svg`)
    let (u, unknown) = pick("nosuchiconxyzr2", 1.0).expect("unknown icon");
    assert!(unknown && u.ends_with("/unknown.svg"), "{u}");
    // the user's PNG launcher icons (hicolor, `.png` extension first): at 1.4 the 32x32 directory (22 * 1.4 = 30 asked), at 1.0 the closest
    let (p14, _) = pick("light-year", 1.4).expect("found");
    assert!(p14.ends_with("hicolor/32x32/apps/light-year.png"), "{p14}");
}

#[test]
fn dialog_frame_is_the_theme_background_nine_patch() {
    let theme = pyvalue::parse(&std::fs::read_to_string(THEME).expect("theme")).expect("theme json");
    let text = substitute_tokens(&std::fs::read_to_string(SKY_DIALOG).expect("svg"), &theme);
    assert!(!text.contains('@'), "tokens left: {text}");
    let np = NinePatch::from_svg(&text).expect("frame");
    assert_eq!(np.fixed_margins(), (1.0, 1.0, 1.0, 1.0));
    // the stock 4x4 hints (14.11): Plasma's own dialogs (notifications, clipboard) keep their content that far from the frame.
    // The panel's windows lay their content out themselves and do not read them; the hint rects are invisible (fill-opacity 0)
    assert_eq!(np.content_margins(), (4.0, 4.0, 4.0, 4.0));
    // at its natural size the frame is exactly what resvg draws from the file (the rects are pixel aligned)
    let via_resvg = sky_panel::render::icons::rasterize_svg(text.as_bytes(), 30, 30).expect("resvg");
    let ours = np.render(30, 30, 1.0).expect("render");
    assert_eq!(ours.data(), via_resvg.data());
}

/// `widgets/panel-background.svg` is the same 9-patch in the background colour with zero margins: the bar is a flat rectangle.
#[test]
fn panel_background_is_a_flat_bar() {
    let theme = pyvalue::parse(&std::fs::read_to_string(THEME).expect("theme")).expect("theme json");
    let svg = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop-hosts/spectre/share/plasma/desktoptheme/sky/widgets/panel-background.svg");
    let text = substitute_tokens(&std::fs::read_to_string(svg).expect("svg"), &theme);
    let np = NinePatch::from_svg(&text).expect("frame");
    assert_eq!(np.content_margins(), (0.0, 0.0, 0.0, 0.0));
    let pm = np.render(300, 47, 1.0).expect("render");
    assert!(pm.pixels().iter().all(|p| (p.red(), p.green(), p.blue(), p.alpha()) == (0, 0, 0, 255)), "background is #000000, opaque everywhere");
}

// ---- parity ids proven by this file (step 1.3a/1.6; the reviewer greps `parity: <ID>`) ----
// parity: PJS-015
// parity: PJS-016
