//! `vendor/setup` holds copies of files that belong to setup (the theme, the translations, the fonts, the dialog frame, the
//! weather pictures, the test helper crate): the list is `vendor/setup/FILES`, the commit they were taken at `vendor/setup/ORIGIN`.
//! The panel is built from the copies, so it builds where setup is absent (GitHub). Where setup lies beside this project every
//! copy must equal its original, and a folder copied whole must have no file the list does not name; `make vendor` takes them again.

use std::collections::BTreeSet;
use std::path::Path;

/// Folders of setup that are copied whole: a file added there must reach the copy.
const WHOLE: [&str; 2] = ["desktop/share/sky-desktop/strings", "desktop/share/sky-desktop/weather"];

#[test]
fn the_copies_of_setups_files_equal_their_originals() {
    let project = Path::new(env!("CARGO_MANIFEST_DIR"));
    let (copies, setup) = (project.join("vendor/setup"), project.join("../setup"));
    let list = std::fs::read_to_string(copies.join("FILES")).expect("vendor/setup/FILES");
    let listed: BTreeSet<&str> = list.lines().filter(|l| !l.is_empty()).collect();
    assert!(!listed.is_empty(), "vendor/setup/FILES is empty");
    for file in &listed {
        assert!(copies.join(file).is_file(), "vendor/setup/FILES names {file}, which is not in vendor/setup");
    }
    if !setup.join("desktop").is_dir() {
        eprintln!("setup is not beside this project: the copies are not compared");
        return;
    }
    let mut stale = Vec::new();
    for file in &listed {
        if std::fs::read(setup.join(file)).ok() != std::fs::read(copies.join(file)).ok() {
            stale.push(format!("{file} differs"));
        }
    }
    for folder in WHOLE {
        let entries = std::fs::read_dir(setup.join(folder)).unwrap_or_else(|e| panic!("{folder} in setup: {e}"));
        for name in entries.filter_map(|e| e.ok()).filter(|e| e.path().is_file()).map(|e| e.file_name().to_string_lossy().into_owned()) {
            if !listed.contains(format!("{folder}/{name}").as_str()) {
                stale.push(format!("{folder}/{name} is new in setup"));
            }
        }
    }
    assert!(stale.is_empty(), "vendor/setup is behind ../setup (run `make vendor`, then commit): {stale:#?}");
}
