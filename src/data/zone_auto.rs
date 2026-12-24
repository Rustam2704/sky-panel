//! The clock's "Auto" zone: the system zone follows the weather place. The place is the one source of truth (the location
//! files of [`weather::Paths`]); its zone is the forecast's own (`timezone` of the Open-Meteo answer, asked with
//! `timezone=auto`, kept in the weather cache). Whether "Auto" is on is one file beside the location, `clock-zone-auto`: it
//! exists while it is on. The pair "place - zone" has one keeper, the weather worker, and it alone calls [`follow`]
//! (`weather::Source::placed`): when a forecast of the place appears where there was none, whoever fetched it; once at its start;
//! again with the next new forecast of that place after setting the zone failed or the forecast named none; and when switching
//! "Auto" on asks it to (`weather::follow_zone`), which gets the outcome back. Nothing polls.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::data::time_menu::{self, Job, Runner};
use crate::data::weather::{self, Paths};

/// `~/.config/sky-desktop/clock-zone-auto` beside the location file `weather`.
pub fn flag_path(paths: &Paths) -> PathBuf { paths.location.with_file_name("clock-zone-auto") }

pub fn is_on(paths: &Paths) -> bool { flag_path(paths).is_file() }

/// Switches "Auto" on (the empty file is made) or off (it is removed; a missing file is already off).
pub fn set(paths: &Paths, on: bool) -> io::Result<()> {
    let flag = flag_path(paths);
    if on {
        if let Some(parent) = flag.parent() { fs::create_dir_all(parent)?; }
        crate::atomic::replace(&flag, b"")
    } else {
        match fs::remove_file(&flag) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// A zone name `timedatectl set-timezone` may be given: `Area/Place` or `UTC`-like, letters, digits, `_+-/`, no `..`, and a
/// file of that name under `zoneinfo` (`/usr/share/zoneinfo`).
pub fn valid_zone(zone: &str, zoneinfo: &Path) -> bool {
    !zone.is_empty() && zone.len() <= 64 && !zone.starts_with('/') && !zone.contains("..")
        && zone.bytes().all(|b| b.is_ascii_alphanumeric() || b"_+-/".contains(&b))
        && zoneinfo.join(zone).is_file()
}

/// The zone of the place the forecast in `cache` is for.
pub fn place_zone<'a>(cache: &'a Value, zoneinfo: &Path) -> Option<&'a str> {
    cache.get("timezone").and_then(Value::as_str).filter(|zone| valid_zone(zone, zoneinfo))
}

/// What following the place comes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Followed {
    /// "Auto" is off: nothing was done.
    Off,
    /// The forecast names no zone (no forecast yet, or a zone this system does not know).
    NoZone,
    /// The system zone already is the place's.
    Same(String),
    /// The zone was set (`sudo -n timedatectl set-timezone`).
    Set(String),
    /// Setting it failed: the text.
    Failed(String),
}

/// Whether two zone names stand for one zone under `zoneinfo`: one name, or one tz file under two names (`Europe/Kyiv` and
/// `Europe/Kiev`: a symlink, a hard link or a copy).
fn same_zone(a: &str, b: &str, zoneinfo: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    if a == b { return true; }
    let (a, b) = (zoneinfo.join(a), zoneinfo.join(b));
    let (Ok(at), Ok(bt)) = (fs::metadata(&a), fs::metadata(&b)) else { return false };
    (at.dev(), at.ino()) == (bt.dev(), bt.ino()) || matches!((fs::read(a), fs::read(b)), (Ok(a), Ok(b)) if a == b)
}

/// The system zone as the link `/etc/localtime` names it, where `timedatectl` itself has it from. `None`: no link, or not one into
/// `zoneinfo`.
fn linked_zone(runner: &dyn Runner, zoneinfo: &Path) -> Option<String> {
    let target = runner.localtime()?;
    let (_, zone) = target.to_str()?.split_once("/zoneinfo/")?;
    valid_zone(zone, zoneinfo).then(|| zone.to_string())
}

/// When "Auto" is on, the system zone becomes the zone of the place the weather cache is for. It may be called at any time, any
/// number of times: a zone that already is the place's costs the reading of a link, no program is run.
pub fn follow(paths: &Paths, runner: &dyn Runner) -> Followed {
    follow_in(paths, runner, Path::new("/usr/share/zoneinfo"))
}

pub fn follow_in(paths: &Paths, runner: &dyn Runner, zoneinfo: &Path) -> Followed {
    if !is_on(paths) { return Followed::Off; }
    let Some(cache) = weather::load_place_cache(paths) else { return Followed::NoZone };
    let Some(zone) = place_zone(&cache, zoneinfo) else { return Followed::NoZone };
    let system = linked_zone(runner, zoneinfo).or_else(|| time_menu::read_state(runner).zone);
    if system.is_some_and(|system| same_zone(&system, zone, zoneinfo)) { return Followed::Same(zone.to_string()); }
    let done = time_menu::run_job(runner, Job::SetZone(zone.to_string()));
    let followed = if done.ok { Followed::Set(zone.to_string()) } else { Followed::Failed(done.menu_error(&crate::data::strings::Strings::english())) };
    crate::data::clock::reload_zone();
    crate::log::info("zone-auto", &[("zone", zone), ("result", &format!("{followed:?}"))]);
    followed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::time_menu::Output;
    use serde_json::json;
    use std::sync::Mutex;
    use std::time::Duration;

    struct Temp(crate::scratch::ScratchDir);
    impl Temp {
        fn new(name: &str) -> Self {
            let path = crate::scratch::ScratchDir::new(name);
            fs::create_dir_all(path.join("zoneinfo/Europe")).expect("dir");
            fs::write(path.join("zoneinfo/Europe/Warsaw"), b"TZif Warsaw").expect("zone file");
            fs::write(path.join("zoneinfo/Europe/Kyiv"), b"TZif Kyiv").expect("zone file");
            Temp(path)
        }
        fn paths(&self) -> Paths { Paths::new(self.0.join("cache/panel-weather.json"), self.0.join("config/weather")) }
    }

    /// `timedatectl show` says `zone`, `/etc/localtime` leads to `link`; every command is recorded.
    struct Fake { zone: &'static str, link: Option<PathBuf>, ran: Mutex<Vec<Vec<String>>> }
    impl Fake {
        fn saying(zone: &'static str) -> Fake { Fake { zone, link: None, ran: Mutex::new(Vec::new()) } }
    }
    impl Runner for Fake {
        fn localtime(&self) -> Option<PathBuf> { self.link.clone() }
        fn run(&self, argv: &[String], _: Duration) -> Result<Output, String> {
            self.ran.lock().expect("lock").push(argv.to_vec());
            let stdout = if argv[0] == "timedatectl" { format!("Timezone={}\nNTPSynchronized=yes\n", self.zone) } else { String::new() };
            Ok(Output { code: 0, stdout, stderr: String::new() })
        }
    }

    fn cache(paths: &Paths, zone: &str) {
        fs::create_dir_all(paths.cache.parent().expect("parent")).expect("dir");
        fs::write(&paths.cache, json!({ "timezone": zone, "fetched": 1.0,
            "current": { "weather_code": 3, "temperature_2m": 1.0, "apparent_temperature": 0.0 },
            "daily": { "temperature_2m_min": [0.0], "temperature_2m_max": [2.0] } }).to_string()).expect("cache");
    }

    #[test]
    fn zone_names() {
        let t = Temp::new("names");
        let zi = t.0.join("zoneinfo");
        assert!(valid_zone("Europe/Warsaw", &zi));
        for bad in ["", "Europe/Paris", "../Europe/Warsaw", "/Europe/Warsaw", "Europe/War saw", "Europe/Warsaw;id"] {
            assert!(!valid_zone(bad, &zi), "{bad}");
        }
    }

    #[test]
    fn follows_only_when_on_and_only_on_a_change() {
        let t = Temp::new("follow");
        let paths = t.paths();
        let zi = t.0.join("zoneinfo");
        cache(&paths, "Europe/Warsaw");
        let fake = Fake::saying("Europe/Kyiv");
        assert_eq!(follow_in(&paths, &fake, &zi), Followed::Off);
        assert!(fake.ran.lock().expect("lock").is_empty());
        set(&paths, true).expect("on");
        assert!(is_on(&paths));
        assert_eq!(follow_in(&paths, &fake, &zi), Followed::Set("Europe/Warsaw".into()));
        assert!(fake.ran.lock().expect("lock").iter().any(|argv| argv.join(" ") == "sudo -n timedatectl set-timezone Europe/Warsaw"));
        let same = Fake::saying("Europe/Warsaw");
        assert_eq!(follow_in(&paths, &same, &zi), Followed::Same("Europe/Warsaw".into()));
        assert!(!same.ran.lock().expect("lock").iter().any(|argv| argv[0] == "sudo"));
        cache(&paths, "Mars/Olympus");
        assert_eq!(follow_in(&paths, &fake, &zi), Followed::NoZone);
        set(&paths, false).expect("off");
        set(&paths, false).expect("off twice");
        assert!(!is_on(&paths));
    }

    #[test]
    fn a_zone_that_is_already_the_places_runs_no_program() {
        let t = Temp::new("link");
        let paths = t.paths();
        let zi = t.0.join("zoneinfo");
        cache(&paths, "Europe/Warsaw");
        set(&paths, true).expect("on");
        // what `timedatectl` would say is not asked for
        let linked = |target: &str| Fake { link: Some(target.into()), ..Fake::saying("Europe/Kyiv") };
        let same = linked("/usr/share/zoneinfo/Europe/Warsaw");
        for _ in 0..2 { assert_eq!(follow_in(&paths, &same, &zi), Followed::Same("Europe/Warsaw".into())); }
        assert!(same.ran.lock().expect("lock").is_empty());
        let other = linked("../usr/share/zoneinfo/Europe/Kyiv");
        assert_eq!(linked_zone(&other, &zi).as_deref(), Some("Europe/Kyiv"));
        assert_eq!(follow_in(&paths, &other, &zi), Followed::Set("Europe/Warsaw".into()));
        // a link elsewhere names no zone: `timedatectl` is asked
        assert_eq!(linked_zone(&linked("/etc/zones/Kyiv"), &zi), None);
    }

    #[test]
    fn one_zone_file_under_two_names_is_the_same_zone() {
        let t = Temp::new("aliases");
        let paths = t.paths();
        let zi = t.0.join("zoneinfo");
        fs::hard_link(zi.join("Europe/Kyiv"), zi.join("Europe/Kiev")).expect("link");
        fs::copy(zi.join("Europe/Kyiv"), zi.join("Europe/Zaporozhye")).expect("copy");
        set(&paths, true).expect("on");
        for alias in ["Europe/Kiev", "Europe/Zaporozhye"] {
            cache(&paths, alias);
            let fake = Fake::saying("Europe/Kyiv");
            assert_eq!(follow_in(&paths, &fake, &zi), Followed::Same(alias.into()));
            assert!(!fake.ran.lock().expect("lock").iter().any(|argv| argv[0] == "sudo"), "{alias}");
        }
    }
}
