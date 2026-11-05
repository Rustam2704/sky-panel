//! Step 2.R2 (REGISTER P77): the launcher is a `Kirigami.Icon` (KIconLoader lookup, QIcon pixmap, Kirigami's own scene graph node with the
//! snapping vertex shader). `oracle/launchers/` holds the ORIGINAL panel's pictures of the owner's launchers (bench `pixels`, Virtual-0 at 1.0
//! and Virtual-1 at 1.4, icon theme Sky-Dark-Icons): `launcher::icon_picture` must make exactly those pixels, byte for byte, at both scales.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use sky_panel::render::icons::IconThemes;
use sky_panel::settings::DesktopDirs;

mod launcher_cases;
use launcher_cases::{cases, compare, item_crop};

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok()
}

// parity: ITM-019
#[test]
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
        let (n, bb) = compare(c, &got);
        println!("LAUNCHER {:<44} Icon={:<34} covers {rect:?}: {n} bytes differ{}", c.id, c.icon, bb.map_or(String::new(), |b| format!(" in {b:?}")));
        if n != 0 {
            bad.push(format!("{}: {n} bytes differ (crop-relative box {bb:?}), icon covers {rect:?}", c.id));
        }
    }
    println!("LAUNCHER-ORACLE {} comparisons, {} not byte-equal", all.len(), bad.len());
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The generator reads `Icon=` in Python, the item side through `DesktopDirs` (what `settings::effective` uses): the same name.
#[test]
fn the_desktop_file_icon_of_the_oracle_is_what_the_settings_resolve() {
    let desktop = DesktopDirs::from_env(env);
    for c in cases().iter().filter(|c| c.dpr > 1.0) {
        assert_eq!(desktop.icon_of(&c.app), c.icon, "{}", c.app);
    }
}
