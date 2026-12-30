//! sky-panel's release tool: `cargo run --release -p xtask -- install [--prefix <dir>]` builds the panel, stages it as
//! a package (the program and its systemd user unit) and has the package's own `sky-panel` seal and install it as a
//! build of its own next to the one before. `dist`, `keygen`, `manifest` and `publish` make and publish a release:
//! `cargo run -p xtask -- --help` lists them. The work is the shared `rustam-release`; this file gives it the panel's
//! names.

use std::path::Path;
use std::process::ExitCode;

use rustam_release::{Addresses, Product, Tree};

const SKY_PANEL: Product<'static> = Product {
    name: "sky-panel",
    binaries: &["sky-panel"],
    packages: &["sky-panel"],
    // one program: it answers `package`, `install`, `platform` and `--version` itself
    ctl: "sky-panel",
    window: "sky-panel",
    desktop: false,
    icon_sizes: &[],
    files: &[("sky-panel.service", "share/systemd/user/sky-panel.service")],
    // what the program is compiled from: its code, the build script, the Wayland protocols, the pictures it embeds (`art`) and the
    // files of setup it embeds
    sources: &["src", "build.rs", "protocols", "art", "vendor", "xtask", "Cargo.toml", "Cargo.lock", ".cargo", "dist"],
    keys_file: "src/update-keys.txt",
    addresses: Addresses::Download,
};

const REPOSITORY: &str = "https://github.com/Rustam2704/sky-panel";

fn main() -> ExitCode {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let tree = Tree { root: &root, repository: &|| Ok(REPOSITORY.to_string()) };
    let args: Vec<String> = std::env::args().skip(1).collect();
    rustam_release::run(&SKY_PANEL, &tree, &args)
}
