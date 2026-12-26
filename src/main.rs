//! `sky-panel`: window class `sky-panel`, namespace `dock`. Steps 1.1/1.2/1.8: panel surfaces on every output with a plain background, roles, start state.
//! `sky-panel set <command> [args]...` (step 4.3) is the settings writer (port of `sky-panel-set`), no Wayland.
//! `sky-panel weather-locate` is the weather menu's "Update location" for the star-time wallpaper's place chooser, no Wayland.

fn main() {
    // the panel's own second process (`render::icons::foreign`): nothing of what follows is its business, and it owns no descriptor yet
    if std::env::args_os().nth(1).is_some_and(|word| word == sky_panel::render::icons::foreign::COMMAND) {
        std::process::exit(sky_panel::render::icons::foreign::worker_main());
    }
    sky_panel::notify::take_from_environment();
    let args: Vec<String> = std::env::args().collect();
    if let Some(code) = sky_panel::update::main(&args[1..]) {
        std::process::exit(code);
    }
    if args.get(1).map(String::as_str) == Some("set") {
        std::process::exit(sky_panel::cli::set_main(&args[2..]));
    }
    // For all that follows: the pictures of other programs and of themes are drawn by a second process of this very build, whatever file
    // has its name by then. It is started by the first picture, or by the panel's start.
    sky_panel::render::icons::foreign::use_worker("/proc/self/exe".into());
    // step 4.2: the settings window is a process of its own
    if args.get(1).map(String::as_str) == Some("settings") {
        std::process::exit(sky_panel::settingswin::settings_main(&args[2..]));
    }
    // the date-and-time settings window of the clock menu (`timemenu.py` `DateTimeSettings`): exit 10 = "Change…" (the zones page)
    if args.get(1).map(String::as_str) == Some("datetime") {
        std::process::exit(sky_panel::settingswin::datetime::datetime_main(args.get(2).map(String::as_str)));
    }
    if args.get(1).map(String::as_str) == Some("keys") {
        std::process::exit(sky_panel::settingswin::keys::keys_main());
    }
    // the star-time wallpaper's «Find my place»: the weather menu's "Update location" without a panel, a window or Wayland
    if args.get(1).map(String::as_str) == Some("weather-locate") {
        std::process::exit(sky_panel::data::weather_menu::locate_main());
    }
    // the sets of pictures for the icons of the bar: list, check, rules
    if args.get(1).map(String::as_str) == Some("icons") {
        std::process::exit(sky_panel::items::art::command::main(&args[2..]));
    }
    // `ExecStopPost=` of the unit: the mute keys of a panel that died without giving them back (no unwinding: SIGKILL, abort)
    if args.get(1).map(String::as_str) == Some("return-keys") {
        std::process::exit(sky_panel::dbus::kglobalaccel::return_keys_main());
    }
    #[cfg(feature = "telegram")]
    if args.get(1).map(String::as_str) == Some("telegram") {
        std::process::exit(sky_panel::telegram::cli(&args[2..]));
    }
    // Any other word is a mistake, not a panel start: a second live panel over the running one is never what was meant
    // (05.11: `sky-panel --help` started one). Usage goes out, nothing is drawn.
    if let Some(word) = args.get(1) {
        let help = matches!(word.as_str(), "--help" | "-h" | "help");
        // the telegram commands exist only in a build with the feature (off by default since 07.12)
        const TELEGRAM: &str = if cfg!(feature = "telegram") {
            "       sky-panel telegram login         authorize the Telegram account\n       sky-panel telegram count [--list] print the unread total and optional per-chat details\n       sky-panel telegram logout        sign out and delete the session\n"
        } else {
            ""
        };
        eprintln!("usage: sky-panel                         start the panel (one layer surface per output)\n       sky-panel set <command> [args]... write settings (no Wayland)\n         commands: get set move add remove reset restore adopt-order\n       sky-panel settings [--page icons|look|updates] [--note <text>] open the settings window\n       sky-panel icons [check|rules]    list, check and explain the sets of pictures for the icons of the bar\n       sky-panel datetime [<zone>]      open the date and time settings window\n       sky-panel keys                   show active shortcuts\n       sky-panel return-keys            give plasma-pa's mute keys back after a panel that died (ExecStopPost=)\n       sky-panel weather-locate         find the place by Wi-Fi (Apple, then beacondb), store it, refresh the forecast; print the place\n{TELEGRAM}       sky-panel --version              print the build version\n       sky-panel platform               print the update platform\n       sky-panel package <dir>          seal a package and print its id\n       sky-panel install <dir> [--prefix <P>] install a package\n       sky-panel update [--check|--back] [--reopen-settings] check, install, or go back");
        if !help {
            eprintln!("sky-panel: unknown argument {word:?}");
        }
        std::process::exit(if help { 0 } else { 2 });
    }
    // First of all that a start of the panel does: a build that was just switched to counts its starts before it can fail in anything else.
    let trial: Option<Box<dyn sky_panel::wayland::app::Proving>> = match sky_panel::update::panel_starts() {
        sky_panel::update::Start::Plain => None,
        sky_panel::update::Start::OnTrial(trial) => Some(Box::new(trial)),
        sky_panel::update::Start::TakenBack => std::process::exit(1),
    };
    // A settings window killed in an earlier life of the desktop may have left its trial edits in `panel.json`: undone here, before
    // `app::run` (start state, config load) reads the file. Only the panel run gets here; `set` and `settings` left above.
    sky_panel::settingswin::restore_after_dead_window(|k| std::env::var(k).ok());
    if let Err(e) = sky_panel::wayland::app::run(trial) {
        sky_panel::log::error("fatal", &[("error", &e.to_string())]);
        std::process::exit(1);
    }
}
