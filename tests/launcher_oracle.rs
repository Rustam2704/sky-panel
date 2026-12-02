//! P77 changes the launcher's icon source to SVG or the nearest larger bitmap at its drawn device size.
//! The original pictures still check geometry and sampling wherever that source is unchanged.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use sky_panel::render::icons::IconThemes;
use sky_panel::settings::DesktopDirs;

mod launcher_cases;
use launcher_cases::{cases, compare_new_source, item_crop};

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok()
}

// parity: ITM-019
#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
fn every_launcher_is_byte_equal_to_the_original_panel() {
    let all = cases();
    assert!(all.len() >= 16, "{} cases", all.len());
    let mut themes = IconThemes::from_env(env);
    let mut bad = Vec::new();
    for c in &all {
        let Some((rect, got)) = item_crop(&mut themes, c) else {
            bad.push(format!("{}: {} (Icon={:?}) draws no icon", c.id, c.app, c.icon));
            continue;
        };
        match compare_new_source(&mut themes, c, &got) {
            Ok((source, changed)) => println!("LAUNCHER {:<44} Icon={:<34} covers {rect:?}: source={} changed={changed}", c.id, c.icon, source.display()),
            Err(why) => bad.push(why),
        }
    }
    println!("LAUNCHER-ORACLE {} source-rule comparisons, {} failed", all.len(), bad.len());
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The generator reads `Icon=` in Python, the item side through `DesktopDirs` (what `settings::effective` uses): the same name.
#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
fn the_desktop_file_icon_of_the_oracle_is_what_the_settings_resolve() {
    let desktop = DesktopDirs::from_env(env);
    let mut checked = 0;
    for c in cases().iter().filter(|c| c.dpr > 1.0) {
        let file = format!("{}.desktop", c.app);
        if !desktop.dirs.iter().any(|dir| dir.join("applications").join(&file).is_file()) {
            eprintln!("skipping launcher {}: {} is not installed", c.id, file);
            continue;
        }
        checked += 1;
        assert_eq!(desktop.icon_of(&c.app), c.icon, "{}", c.app);
    }
    assert!(checked > 0, "every recorded launcher was skipped");
}
