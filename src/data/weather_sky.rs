//! Which painted sky and which remark belong to a reading of the weather: its kind from the WMO code, day, dusk or night.

use serde_json::Value;

use crate::data::strings::Strings;
use crate::data::weather::Reading;
use crate::data::weather_menu::{capitalize, format_temperature};
use crate::settings::SkyStyle;

/// Dusk lasts this many minutes before and after sunrise and sunset.
const DUSK: f64 = 40.0;
/// From these temperatures on the remark is about the heat or the frost, whatever the sky does.
const VERY_HOT: i64 = 33;
const HARD_FROST: i64 = -12;
/// The remarks of one group.
pub const REMARKS: i64 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Clear, Partly, Overcast, Fog, Rain, Snow, Storm }

impl Kind {
    pub const ALL: [Kind; 7] = [Kind::Clear, Kind::Partly, Kind::Overcast, Kind::Fog, Kind::Rain, Kind::Snow, Kind::Storm];

    /// The WMO code (table 4677, the codes Open-Meteo gives and their neighbours); an unknown one is a covered sky.
    pub fn of(code: i64) -> Kind {
        match code {
            0 | 1 => Kind::Clear,
            2 => Kind::Partly,
            45 | 48 => Kind::Fog,
            // drizzle, rain, their freezing kinds, showers
            51..=67 | 80..=82 => Kind::Rain,
            // sleet, snow, snow grains, showers of both
            68..=77 | 83..=86 => Kind::Snow,
            95..=99 => Kind::Storm,
            _ => Kind::Overcast,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Kind::Clear => "clear", Kind::Partly => "partly", Kind::Overcast => "overcast", Kind::Fog => "fog",
            Kind::Rain => "rain", Kind::Snow => "snow", Kind::Storm => "storm",
        }
    }
}

/// The picture of the sky.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sky { Day(Kind), Night(Kind), DuskClear, DuskCloudy, DuskRain }

/// `dusk`: the sun is near the horizon. Fog, snow and storm have no dusk of their own.
pub fn sky(kind: Kind, is_day: bool, dusk: bool) -> Sky {
    match kind {
        Kind::Clear if dusk => Sky::DuskClear,
        Kind::Partly | Kind::Overcast if dusk => Sky::DuskCloudy,
        Kind::Rain if dusk => Sky::DuskRain,
        _ if is_day => Sky::Day(kind),
        _ => Sky::Night(kind),
    }
}

fn day_of_year(year: i64, month: u32, day: u32) -> u32 {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let before: u32 = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31].iter().take(month as usize - 1).sum();
    before + day
}

/// Sunrise and sunset in minutes of the local day (NOAA's short solar formula, good to a few minutes); `None` where the sun does
/// not cross the horizon that day.
pub fn sun((year, month, day): (i64, u32, u32), lat: f64, lon: f64, offset_minutes: f64) -> Option<(f64, f64)> {
    let g = std::f64::consts::TAU / 365.0 * (f64::from(day_of_year(year, month, day)) - 0.5);
    let equation = 229.18 * (0.000_075 + 0.001_868 * g.cos() - 0.032_077 * g.sin() - 0.014_615 * (2.0 * g).cos() - 0.040_849 * (2.0 * g).sin());
    let declination = 0.006_918 - 0.399_912 * g.cos() + 0.070_257 * g.sin() - 0.006_758 * (2.0 * g).cos() + 0.000_907 * (2.0 * g).sin()
        - 0.002_697 * (3.0 * g).cos() + 0.001_48 * (3.0 * g).sin();
    let lat = lat.to_radians();
    let cosine = 90.833_f64.to_radians().cos() / (lat.cos() * declination.cos()) - lat.tan() * declination.tan();
    if !(-1.0..=1.0).contains(&cosine) { return None; }
    let half = 4.0 * cosine.acos().to_degrees();
    let noon = 720.0 - 4.0 * lon - equation + offset_minutes;
    Some((noon - half, noon + half))
}

/// `YYYY-MM-DDTHH:MM` as the date and the minute of the day.
fn moment(stamp: &str) -> Option<((i64, u32, u32), u32)> {
    let part = |range: std::ops::Range<usize>| stamp.get(range).and_then(|s| s.parse::<u32>().ok());
    let (year, month, day, hour, minute) = (part(0..4)?, part(5..7)?, part(8..10)?, part(11..13)?, part(14..16)?);
    ((1..=12).contains(&month) && (1..=31).contains(&day) && hour < 24 && minute < 60).then_some(((i64::from(year), month, day), hour * 60 + minute))
}

/// The reading was taken near sunrise or sunset. A cache without its place or its time has no dusk.
fn is_dusk(cache: &Value) -> bool {
    let number = |key: &str| cache.get(key).and_then(Value::as_f64);
    let near = || {
        let (date, minute) = moment(cache.get("current")?.get("time")?.as_str()?)?;
        let (rise, set) = sun(date, number("latitude")?, number("longitude")?, number("utc_offset_seconds")? / 60.0)?;
        let away = |event: f64| { let d = (f64::from(minute) - event).rem_euclid(1440.0); d.min(1440.0 - d) };
        Some(away(rise).min(away(set)) <= DUSK)
    };
    near().unwrap_or(false)
}

/// The group a remark is taken from: `clear-day` … `storm-night`, `hot`, `frost`.
pub fn remark_group(kind: Kind, is_day: bool, temperature: i64) -> String {
    if temperature >= VERY_HOT { return "hot".into(); }
    if temperature <= HARD_FROST { return "frost".into(); }
    format!("{}-{}", kind.id(), if is_day { "day" } else { "night" })
}

/// Which remark of its group, 1 to [`REMARKS`]: another one every hour, the same through the hour.
fn remark_number(stamp: &str) -> i64 {
    moment(stamp).map_or(1, |((year, month, day), minute)| {
        (i64::from(day_of_year(year, month, day)) * 24 + i64::from(minute / 60)).rem_euclid(REMARKS) + 1
    })
}

/// The weather of now as the top of the menu says it.
#[derive(Clone, Debug, PartialEq)]
pub struct Now {
    pub sky: Sky,
    pub temperature: String,
    /// "Overcast · feels like +4°"
    pub condition: String,
    /// "↑ +8°  ↓ +5° · wind 6 km/h"
    pub day: String,
    pub remark: String,
}

pub fn now(strings: &Strings, cache: Option<&Value>) -> Option<Now> {
    let cache = cache?;
    let reading = Reading::from_cache(cache)?;
    let kind = Kind::of(reading.code);
    let key = format!("weather.wmo.{}", reading.code);
    let label = strings.t(&key);
    let condition = capitalize(if label == key { strings.t("weather.no_data") } else { label });
    let degrees = |n: i64| format_temperature(n as f64);
    let mut day = format!("↑ {}  ↓ {}", degrees(reading.tmax), degrees(reading.tmin));
    if let Ok(wind) = reading.wind.parse::<f64>() {
        day = format!("{day} · {}", strings.t1("weather.now.wind", &format!("{wind:.0}")));
    }
    let stamp = cache.get("current").and_then(|c| c.get("time")).and_then(Value::as_str).unwrap_or("");
    let group = remark_group(kind, reading.is_day, reading.temp);
    Some(Now {
        sky: sky(kind, reading.is_day, is_dusk(cache)),
        temperature: degrees(reading.temp),
        condition: format!("{condition} · {}", strings.t1("weather.now.feels", &degrees(reading.feels))),
        day,
        remark: strings.t(&format!("weather.phrase.{group}.{}", remark_number(stamp))).to_string(),
    })
}

/// The JPEG file of a sky in a style (1040 × 420).
pub fn picture(style: SkyStyle, sky: Sky) -> &'static [u8] {
    macro_rules! file {
        ($name:literal) => {
            match style {
                SkyStyle::Epic => include_bytes!(concat!("../wayland/weather_popup/skies/epic-", $name, ".jpg")) as &[u8],
                SkyStyle::Flat => include_bytes!(concat!("../wayland/weather_popup/skies/flat-", $name, ".jpg")) as &[u8],
            }
        };
    }
    match sky {
        Sky::Day(Kind::Clear) => file!("day-clear"),
        Sky::Day(Kind::Partly) => file!("day-partly"),
        Sky::Day(Kind::Overcast) => file!("day-overcast"),
        Sky::Day(Kind::Fog) => file!("day-fog"),
        Sky::Day(Kind::Rain) => file!("day-rain"),
        Sky::Day(Kind::Snow) => file!("day-snow"),
        Sky::Day(Kind::Storm) => file!("day-storm"),
        Sky::Night(Kind::Clear) => file!("night-clear"),
        Sky::Night(Kind::Partly) => file!("night-partly"),
        Sky::Night(Kind::Overcast) => file!("night-overcast"),
        Sky::Night(Kind::Fog) => file!("night-fog"),
        Sky::Night(Kind::Rain) => file!("night-rain"),
        Sky::Night(Kind::Snow) => file!("night-snow"),
        Sky::Night(Kind::Storm) => file!("night-storm"),
        Sky::DuskClear => file!("dusk-clear"),
        Sky::DuskCloudy => file!("dusk-cloudy"),
        Sky::DuskRain => file!("dusk-rain"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_sun_of_two_known_days() {
        // London: 20 June 2024 04:43-21:21 BST, 21 December 2024 08:04-15:53 GMT
        for (date, offset, rise, set) in [((2024, 6, 20), 60.0, 4 * 60 + 43, 21 * 60 + 21), ((2024, 12, 21), 0.0, 8 * 60 + 4, 15 * 60 + 53)] {
            let (r, s) = sun(date, 51.5074, -0.1278, offset).expect("the sun rises in London");
            assert!((r - f64::from(rise)).abs() < 4.0, "{date:?}: sunrise {r}");
            assert!((s - f64::from(set)).abs() < 4.0, "{date:?}: sunset {s}");
        }
        assert_eq!(sun((2024, 6, 20), 78.0, 15.0, 120.0), None, "the polar day");
        assert_eq!(sun((2024, 12, 21), 78.0, 15.0, 60.0), None, "the polar night");
    }

    #[test]
    fn codes_and_the_hour_choose_the_sky() {
        for (code, kind) in [(0, Kind::Clear), (1, Kind::Clear), (2, Kind::Partly), (3, Kind::Overcast), (48, Kind::Fog), (53, Kind::Rain),
            (57, Kind::Rain), (66, Kind::Rain), (68, Kind::Snow), (77, Kind::Snow), (82, Kind::Rain), (86, Kind::Snow), (96, Kind::Storm), (777, Kind::Overcast)] {
            assert_eq!(Kind::of(code), kind, "{code}");
        }
        assert_eq!(sky(Kind::Overcast, true, true), Sky::DuskCloudy);
        assert_eq!(sky(Kind::Fog, true, true), Sky::Day(Kind::Fog), "fog has no dusk");
        assert_eq!(sky(Kind::Storm, false, true), Sky::Night(Kind::Storm));
        let at = |time: &str| json!({"latitude": 51.5, "longitude": -0.13, "utc_offset_seconds": 0, "current": {"time": time}});
        for (time, dusk) in [("2024-12-21T07:20", false), ("2024-12-21T07:30", true), ("2024-12-21T08:40", true), ("2024-12-21T12:00", false),
            ("2024-12-21T16:30", true), ("2024-12-21T16:45", false)] {
            assert_eq!(is_dusk(&at(time)), dusk, "{time}");
        }
        assert!(!is_dusk(&json!({"current": {"time": "2024-12-21T16:00"}})), "without a place there is no dusk");
    }

    #[test]
    fn every_sky_has_two_pictures() {
        for style in [SkyStyle::Epic, SkyStyle::Flat] {
            let skies = Kind::ALL.iter().flat_map(|k| [Sky::Day(*k), Sky::Night(*k)]).chain([Sky::DuskClear, Sky::DuskCloudy, Sky::DuskRain]);
            for sky in skies {
                assert!(crate::render::icons::rasterize_jpeg(picture(style, sky), 104, 42).is_some(), "{style:?} {sky:?}");
            }
        }
    }

    #[test]
    fn remarks_are_written_for_every_weather_in_every_language() {
        let mut groups: Vec<String> = Kind::ALL.iter().flat_map(|k| [remark_group(*k, true, 10), remark_group(*k, false, 10)]).collect();
        groups.extend([remark_group(Kind::Clear, true, 33), remark_group(Kind::Snow, false, -12)]);
        assert_eq!(groups[14..], ["hot", "frost"]);
        for text in [include_str!("../../vendor/setup/desktop/share/sky-desktop/strings/en.json"),
            include_str!("../../vendor/setup/desktop/share/sky-desktop/strings/ru.json"),
            include_str!("../../vendor/setup/desktop/share/sky-desktop/strings/ua.json")] {
            let strings: Value = serde_json::from_str(text).expect("strings");
            for key in groups.iter().flat_map(|g| (1..=REMARKS).map(move |n| format!("weather.phrase.{g}.{n}"))) {
                let phrase = strings[&key].as_str().unwrap_or_else(|| panic!("{key} is missing"));
                assert!((1..=70).contains(&phrase.chars().count()), "{key}: {phrase}");
            }
        }
    }

    #[test]
    fn a_remark_stays_for_its_hour() {
        assert_eq!(remark_number("2026-12-23T23:00"), remark_number("2026-12-23T23:45"));
        let hours: Vec<i64> = (0..3).map(|h| remark_number(&format!("2026-12-23T{h:02}:15"))).collect();
        assert_eq!(hours.iter().collect::<std::collections::BTreeSet<_>>().len(), 3, "three hours, three remarks: {hours:?}");
        assert_eq!(remark_number("nonsense"), 1);
    }
}
