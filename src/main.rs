//! `sky-panel`: window class `sky-panel`, namespace `dock`. Steps 1.1/1.2/1.8: panel surfaces on every output with a plain background, roles, start state.
//! `sky-panel set <args>` (step 4.3) is the settings writer (port of `sky-panel-set`), no Wayland.

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("set") {
        std::process::exit(sky_panel::cli::set_main(&args[2..]));
    }
    // step 4.2: the settings window is a process of its own
    if args.get(1).map(String::as_str) == Some("settings") {
        std::process::exit(sky_panel::settingswin::settings_main());
    }
    // step 5.6: the one-command switch to this panel and back (src/migrate.rs)
    match args.get(1).map(String::as_str) {
        Some("migrate") => std::process::exit(sky_panel::migrate::main(&args[2..], sky_panel::migrate::Mode::Migrate)),
        Some("rollback") => std::process::exit(sky_panel::migrate::main(&args[2..], sky_panel::migrate::Mode::Rollback)),
        _ => {}
    }
    // Any other word is a mistake, not a panel start: a second live panel over the running one is never what was meant
    // (05.11: `sky-panel --help` started one). Usage goes out, nothing is drawn.
    if let Some(word) = args.get(1) {
        let help = matches!(word.as_str(), "--help" | "-h" | "help");
        eprintln!("usage: sky-panel                         start the panel (one layer surface per output)\n       sky-panel set <path=value>...    write settings (no Wayland)\n       sky-panel settings               open the settings window\n       sky-panel migrate | rollback     switch the Plasma panel to this one and back");
        if !help {
            eprintln!("sky-panel: unknown argument {word:?}");
        }
        std::process::exit(if help { 0 } else { 2 });
    }
    if let Err(e) = sky_panel::wayland::app::run() {
        sky_panel::log::error("fatal", &[("error", &e.to_string())]);
        std::process::exit(1);
    }
}
