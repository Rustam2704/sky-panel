//! `sky-panel`: window class `sky-panel`, namespace `dock`. Step 1.1: panel surfaces on every output with a plain background.

fn main() {
    if let Err(e) = sky_panel::wayland::app::run() {
        eprintln!("sky-panel: {e}");
        std::process::exit(1);
    }
}
