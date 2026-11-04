//! `sky-panel`: window class `sky-panel`, namespace `dock`. Steps 1.1/1.2/1.8: panel surfaces on every output with a plain background, roles, start state.

fn main() {
    if let Err(e) = sky_panel::wayland::app::run() {
        sky_panel::log::error("fatal", &[("error", &e.to_string())]);
        std::process::exit(1);
    }
}
