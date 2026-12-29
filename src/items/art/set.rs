//! One set of pictures for one item of the bar: the folder `<item>/<id>/` with its `icon.json`, and the rules it has to keep
//! (owner 26.12: a set belongs to one item, says which states it has and which of them move, and the panel goes by what it says).
//!
//! [`looks`] and [`states`] are the only place where the rules are written down: the loader, the check (`sky-panel icons check`), the
//! printed table (`sky-panel icons rules`, copied into `docs/bar-icons.md`) and the settings window all ask them.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use tiny_skia::Pixmap;

include!(concat!(env!("OUT_DIR"), "/bar_art_files.rs"));

/// The items that can wear a picture of the collection.
pub const KINDS: [&str; 9] = ["apple", "battery", "wifi", "cpu", "memory", "gpu", "audio", "layout", "power"];

/// The frames of one moving state, how long one of them stands (ms), the levels of `steps` and `tiers`, the side of a picture (px) and
/// the height of a set (reference px; 60 = the whole bar).
const FRAMES: std::ops::RangeInclusive<usize> = 2..=32;
const FRAME_MS: std::ops::RangeInclusive<u32> = 40..=2000;
const LEVELS: std::ops::RangeInclusive<usize> = 2..=16;
const SIDE: std::ops::RangeInclusive<u32> = 1..=2048;
const HEIGHT: std::ops::RangeInclusive<f64> = 8.0..=60.0;

/// What the pictures of a set are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum How { Fill, Bands, Steps, Tiers, Mask, Glass, Codes, Button }

impl How {
    pub fn word(self) -> &'static str {
        match self {
            How::Fill => "fill",
            How::Bands => "bands",
            How::Steps => "steps",
            How::Tiers => "tiers",
            How::Mask => "mask",
            How::Glass => "glass",
            How::Codes => "codes",
            How::Button => "button",
        }
    }

    pub fn what(self) -> &'static str {
        match self {
            How::Fill => "the picture is seen up to the level, over the empty one",
            How::Bands => "a grey picture, painted in the four colours of a load, a quarter of the height each",
            How::Steps => "a picture for each level: 1.png (lowest), 2.png, ... (2 to 16)",
            How::Tiers => "one picture in other colours: 1.png (lowest level), 2.png, ... (2 to 16), seen up to the level",
            How::Mask => "a silhouette, painted like the drawn picture",
            How::Glass => "a grey pane behind the letters, painted in the colour of the language",
            How::Codes => "a picture for each language",
            How::Button => "a button: at rest and under the pointer",
        }
    }

    /// Its levels are files `1.png`, `2.png`, ...
    fn numbered(self) -> bool { matches!(self, How::Steps | How::Tiers) }
}

/// The looks an item can have.
pub fn looks(kind: &str) -> &'static [How] {
    match kind {
        "battery" | "wifi" | "cpu" | "memory" | "audio" => &[How::Fill, How::Bands, How::Steps, How::Tiers],
        "gpu" => &[How::Fill, How::Bands, How::Steps, How::Tiers, How::Mask],
        "layout" => &[How::Glass, How::Codes],
        "apple" | "power" => &[How::Button],
        _ => &[],
    }
}

/// One state of an item: the picture `<name>.png`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub name: &'static str,
    pub needed: bool,
    /// it can be several pictures that move: `<name>-1.png`, `<name>-2.png`, ...
    pub moves: bool,
    pub what: &'static str,
}

const fn needed(name: &'static str, what: &'static str) -> State { State { name, needed: true, moves: false, what } }
const fn free(name: &'static str, what: &'static str) -> State { State { name, needed: false, moves: false, what } }
const fn moving(state: State) -> State { State { moves: true, ..state } }

/// The states an item has in a look (without the numbered levels of `steps` and `tiers`).
pub fn states(kind: &str, how: How) -> Vec<State> {
    let own: &[State] = match how {
        How::Fill => &[moving(needed("full", "the whole picture")), free("empty", "what is seen above the level (without it: `full`, dark and grey)")],
        How::Bands => &[moving(needed("full", "the whole picture, grey"))],
        How::Steps | How::Tiers => &[],
        How::Mask => &[needed("full", "the silhouette")],
        How::Glass => &[needed("window", "the pane, grey")],
        How::Codes => &[needed("EN", "English"), needed("RU", "Russian"), needed("UA", "Ukrainian")],
        How::Button if kind == "apple" => &[needed("rest", "at rest"), moving(free("lit", "under the pointer (without it: `rest`)"))],
        How::Button => &[needed("rest", "at rest"), moving(needed("lit", "under the pointer"))],
    };
    let more: &[State] = match kind {
        "battery" => &[
            moving(free("charging", "on the charger, in the place of the level")),
            free("bolt", "in the place of the drawn bolt: it fills while the battery charges (not together with `charging`)"),
        ],
        "audio" => &[
            free("mute", "the sound is off (without it: a red mark over the picture)"),
            free("mic", "the microphone is on (without it: the drawn microphone)"),
            free("mic-mute", "the microphone is off (needed with `mic`)"),
            moving(free("mic-live", "a program records now (without it: `mic` in red)")),
        ],
        "wifi" => &[
            free("cable", "the wired connection is in use, as high as the set and as wide as it is (without it: the drawn cable)"),
            free("cable-gem", "the part of `cable` that tells the ping: grey, painted in the colour of a slow or a bad ping over `cable` (needs `cable`)"),
            moving(free("cable-down", "the cable is in and the internet does not answer (needs `cable`; without it: `cable`, dark and grey)")),
        ],
        _ => &[],
    };
    let preview = free("preview", "what the settings window shows (without it: the main picture)");
    own.iter().chain(more).copied().chain([preview]).collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Number { #[default] Beside, Inside }

/// When the main picture (`full`) of a set moves. Every other state moves as long as it lasts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum When { #[default] Hover, Always }

/// `"animate": {"<state>": {"frames": 8, "ms": 80}}`
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Animate {
    pub frames: usize,
    #[serde(default = "frame_ms")]
    pub ms: u32,
    #[serde(default)]
    pub when: Option<When>,
}

fn frame_ms() -> u32 { 80 }

/// The height of the canvas of the drawn icons.
fn drawn_height() -> f64 { 44.0 }

/// `icon.json`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    #[serde(default, rename = "for")]
    pub item: Option<String>,
    #[serde(default)]
    pub name: BTreeMap<String, String>,
    pub how: How,
    #[serde(default = "drawn_height")]
    pub height: f64,
    #[serde(default)]
    pub order: i32,
    #[serde(default)]
    pub animate: BTreeMap<String, Animate>,
    /// the battery's
    #[serde(default)]
    pub number: Option<Number>,
    #[serde(default)]
    pub bolt_height: Option<f64>,
    /// the Wi-Fi item's
    #[serde(default)]
    pub cable_number: Option<[f64; 2]>,
    /// the layout's
    #[serde(default)]
    pub letters: Option<bool>,
    /// the GPU's
    #[serde(default)]
    pub halves: Option<bool>,
}

impl Spec {
    /// The files of a state, in their order.
    pub fn files(&self, state: &str) -> Vec<String> {
        match self.animate.get(state) {
            Some(a) => (1..=a.frames).map(|n| format!("{state}-{n}.png")).collect(),
            None => vec![format!("{state}.png")],
        }
    }
}

/// Where the files of one set are.
enum Place {
    Disk(PathBuf),
    /// its path in [`BAR_ART`], with a slash at the end
    BuiltIn(String),
}

/// The folder of one set.
pub struct Folder {
    /// the item it lies under
    pub kind: String,
    place: Place,
}

impl Folder {
    /// The set `id` of an item: the person's own, else the built-in one.
    pub fn of(dir: &Path, kind: &str, id: &str) -> Folder {
        let own = dir.join(kind).join(id);
        if own.is_dir() { Folder::at(own, kind) } else { Folder { kind: kind.into(), place: Place::BuiltIn(format!("{kind}/{id}/")) } }
    }

    pub fn at(path: PathBuf, kind: &str) -> Folder { Folder { kind: kind.into(), place: Place::Disk(path) } }

    pub fn is_own(&self) -> bool { matches!(self.place, Place::Disk(_)) }

    fn built_in(&self, name: &str) -> Option<&'static [u8]> {
        let Place::BuiltIn(prefix) = &self.place else { return None };
        BAR_ART.iter().find(|(path, _)| path.strip_prefix(prefix.as_str()) == Some(name)).map(|(_, bytes)| *bytes)
    }

    /// The names of its pictures.
    fn pictures(&self) -> BTreeSet<String> {
        let names: Vec<String> = match &self.place {
            Place::Disk(dir) => std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|f| f.file_name().into_string().ok()).collect(),
            Place::BuiltIn(prefix) => BAR_ART.iter().filter_map(|(path, _)| path.strip_prefix(prefix.as_str())).map(str::to_string).collect(),
        };
        names.into_iter().filter(|n| Path::new(n).extension().is_some_and(|e| e.eq_ignore_ascii_case("png"))).collect()
    }

    pub fn has(&self, name: &str) -> bool {
        match &self.place {
            Place::Disk(dir) => dir.join(name).is_file(),
            Place::BuiltIn(_) => self.built_in(name).is_some(),
        }
    }

    pub fn read(&self, name: &str) -> Result<Cow<'static, [u8]>, String> {
        match &self.place {
            Place::Disk(dir) => std::fs::read(dir.join(name)).map(Cow::Owned).map_err(|e| format!("{name}: {e}")),
            Place::BuiltIn(_) => self.built_in(name).map(Cow::Borrowed).ok_or_else(|| format!("{name}: not there")),
        }
    }

    pub fn picture(&self, name: &str) -> Result<Pixmap, String> {
        Pixmap::decode_png(&self.read(name)?).map_err(|e| format!("{name}: {e}"))
    }

    /// The pictures of a state: one, or the frames it moves through.
    pub fn state(&self, spec: &Spec, state: &str) -> Result<Vec<Pixmap>, String> {
        spec.files(state).iter().map(|name| self.picture(name)).collect()
    }

    /// [`Self::state`] of a state the set need not have.
    pub fn free_state(&self, spec: &Spec, state: &str) -> Result<Option<Vec<Pixmap>>, String> {
        self.has(&spec.files(state)[0]).then(|| self.state(spec, state)).transpose()
    }

    /// The numbered levels of `steps` and `tiers`: `1.png`, `2.png`, ...
    pub fn levels(&self) -> Vec<String> {
        (1..=*LEVELS.end()).map(|n| format!("{n}.png")).take_while(|n| self.has(n)).collect()
    }

    /// The size of a picture, from the first bytes of the file: a set is checked without its pictures being drawn.
    fn size(&self, name: &str) -> Result<(u32, u32), String> {
        let mut head = [0u8; 24];
        match &self.place {
            Place::Disk(dir) => std::fs::File::open(dir.join(name)).and_then(|mut f| f.read_exact(&mut head)).map_err(|e| format!("{name}: {e}"))?,
            Place::BuiltIn(_) => match self.built_in(name).and_then(|b| b.first_chunk::<24>()) {
                Some(first) => head = *first,
                None => return Err(format!("{name}: not there")),
            },
        }
        let side = |at: usize| u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
        if head[..8] != *b"\x89PNG\r\n\x1a\n" || head[12..16] != *b"IHDR" {
            return Err(format!("{name}: is no PNG"));
        }
        Ok((side(16), side(20)))
    }

    /// Reads `icon.json` and holds the set against the rules. The error is everything that is wrong with it.
    pub fn open(&self) -> Result<Spec, Vec<String>> {
        let kind = self.kind.as_str();
        let text = self.read("icon.json").map_err(|e| vec![e])?;
        let spec: Spec = serde_json::from_slice(&text).map_err(|e| vec![format!("icon.json: {e}")])?;
        match spec.item.as_deref() {
            Some(item) if item == kind => {}
            // (whatever else is wrong with it follows from this)
            Some(item) => return Err(vec![format!("is made for `{item}` and lies in the folder of `{kind}`")]),
            None => return Err(vec![format!("icon.json: \"for\" is missing (here \"for\": \"{kind}\")")]),
        }
        if !looks(kind).contains(&spec.how) {
            let known: Vec<&str> = looks(kind).iter().map(|h| h.word()).collect();
            return Err(vec![format!("icon.json: `{}` is no look of `{kind}`; it has: {}", spec.how.word(), known.join(", "))]);
        }
        let mut wrong = Vec::new();
        self.check_fields(&spec, &mut wrong);
        self.check_files(&spec, &mut wrong);
        if wrong.is_empty() { Ok(spec) } else { Err(wrong) }
    }

    fn check_fields(&self, spec: &Spec, wrong: &mut Vec<String>) {
        let kind = self.kind.as_str();
        for (field, given, of) in [
            ("number", spec.number.is_some(), "battery"),
            ("bolt_height", spec.bolt_height.is_some(), "battery"),
            ("cable_number", spec.cable_number.is_some(), "wifi"),
            ("letters", spec.letters.is_some(), "layout"),
            ("halves", spec.halves.is_some(), "gpu"),
        ] {
            if given && of != kind {
                wrong.push(format!("icon.json: \"{field}\" is only for `{of}`"));
            }
        }
        for (field, height) in [("height", Some(spec.height)), ("bolt_height", spec.bolt_height)] {
            if height.is_some_and(|h| !HEIGHT.contains(&h)) {
                wrong.push(format!("icon.json: \"{field}\" is from {} to {} (60 = the whole bar)", HEIGHT.start(), HEIGHT.end()));
            }
        }
        if let Some([x, y]) = spec.cable_number {
            if kind == "wifi" && !self.has("cable.png") {
                wrong.push("icon.json: \"cable_number\" needs `cable`".into());
            }
            if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
                wrong.push("icon.json: \"cable_number\" has x and y from 0 to 1".into());
            }
        }
        let states = states(kind, spec.how);
        for (name, animate) in &spec.animate {
            if !states.iter().any(|s| s.moves && s.name == name) {
                let able: Vec<&str> = states.iter().filter(|s| s.moves).map(|s| s.name).collect();
                let able = if able.is_empty() { "nothing".to_string() } else { able.join(", ") };
                wrong.push(format!("icon.json: `{name}` cannot be animated; in `{}` of `{kind}` can: {able}", spec.how.word()));
                continue;
            }
            if !FRAMES.contains(&animate.frames) {
                wrong.push(format!("icon.json: `{name}` has from {} to {} frames", FRAMES.start(), FRAMES.end()));
            }
            if !FRAME_MS.contains(&animate.ms) {
                wrong.push(format!("icon.json: a frame of `{name}` stands from {} to {} ms", FRAME_MS.start(), FRAME_MS.end()));
            }
            if animate.when.is_some() && name != "full" {
                wrong.push(format!("icon.json: \"when\" is only for `full`; `{name}` moves as long as it lasts"));
            }
        }
    }

    fn check_files(&self, spec: &Spec, wrong: &mut Vec<String>) {
        let (kind, how) = (self.kind.as_str(), spec.how);
        // (a number of frames that is refused above names no files)
        if spec.animate.values().any(|a| !FRAMES.contains(&a.frames)) {
            return;
        }
        let (there, states) = (self.pictures(), states(kind, how));
        let mut known: BTreeSet<String> = BTreeSet::new();
        if how.numbered() {
            let levels = self.levels();
            if levels.len() < *LEVELS.start() {
                wrong.push(format!("`{}` needs 1.png, 2.png, ... ({} to {})", how.word(), LEVELS.start(), LEVELS.end()));
            }
            known.extend(levels);
        }
        let mut has: Vec<&str> = Vec::new();
        for state in &states {
            let files = spec.files(state.name);
            let missing: Vec<&str> = files.iter().filter(|f| !there.contains(*f)).map(String::as_str).collect();
            let animated = spec.animate.contains_key(state.name);
            if missing.is_empty() {
                has.push(state.name);
            } else if state.needed || animated || missing.len() < files.len() {
                wrong.push(format!("{}: not there ({})", missing.join(", "), state.what));
            }
            known.extend(files);
        }
        for name in there.difference(&known) {
            let stem = name.rsplit_once('.').map_or(name.as_str(), |(stem, _)| stem);
            let of_frame = states.iter().find(|s| s.moves && stem.strip_prefix(s.name).and_then(|r| r.strip_prefix('-')).is_some_and(|n| n.parse::<usize>().is_ok()));
            wrong.push(match (of_frame, states.iter().find(|s| s.name == stem)) {
                (Some(state), _) => format!("{name}: a frame that icon.json does not count (\"animate\": {{\"{}\": {{\"frames\": ...}}}})", state.name),
                (None, Some(state)) if spec.animate.contains_key(state.name) => format!("{name}: `{stem}` is animated, its pictures are {stem}-1.png, {stem}-2.png, ..."),
                _ => {
                    let names: Vec<&str> = states.iter().map(|s| s.name).collect();
                    format!("{name}: no state of `{kind}` in `{}`; it has: {}{}", how.word(), if how.numbered() { "1, 2, ... without a gap, " } else { "" }, names.join(", "))
                }
            });
        }
        let both = |a: &str, b: &str| has.contains(&a) && !has.contains(&b);
        if both("mic", "mic-mute") || both("mic-mute", "mic") || both("mic-live", "mic") {
            wrong.push("`mic` and `mic-mute` go together, and `mic-live` goes with them".into());
        }
        if has.contains(&"bolt") && has.contains(&"charging") {
            wrong.push("`charging` and `bolt` are two ways to show the charger: one of them".into());
        }
        if both("cable-gem", "cable") {
            wrong.push("`cable-gem` needs `cable`".into());
        }
        if both("cable-down", "cable") {
            wrong.push("`cable-down` needs `cable`".into());
        }
        // pictures that take each other's place have one size
        let mut sizes: BTreeMap<&str, (String, (u32, u32))> = BTreeMap::new();
        for name in there.intersection(&known) {
            let size = match self.size(name) {
                Ok(size) => size,
                Err(e) => { wrong.push(e); continue }
            };
            if !SIDE.contains(&size.0) || !SIDE.contains(&size.1) {
                wrong.push(format!("{name}: {} × {} px; a side is at most {} px", size.0, size.1, SIDE.end()));
            }
            let place = match name.as_str() {
                "preview.png" | "bolt.png" | "rest.png" => continue,
                n if n == "cable.png" || n.starts_with("cable-") => "cable",
                n if n.starts_with("mic") => "microphone",
                _ => "picture",
            };
            let (first, of_first) = sizes.entry(place).or_insert_with(|| (name.clone(), size));
            if *of_first != size {
                wrong.push(format!("{name}: {} × {} px, but {first} is {} × {} (they stand in one place)", size.0, size.1, of_first.0, of_first.1));
            }
        }
    }

    /// Its main picture: the preview, else what the set shows first.
    pub fn preview(&self, spec: &Spec) -> Option<Pixmap> {
        let first = if spec.how.numbered() { "1.png".to_string() } else { spec.files(states(&self.kind, spec.how).first()?.name).swap_remove(0) };
        self.picture("preview.png").or_else(|_| self.picture(&first)).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Shelf(crate::scratch::ScratchDir);

    impl Shelf {
        /// The set `id` of `kind` with these pictures (name, width, height) and what is wrong with it.
        fn wrong(&self, kind: &str, id: &str, json: &str, pictures: &[(&str, u32, u32)]) -> Vec<String> {
            let folder = self.0.path().join(kind).join(id);
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(&folder).expect("folder");
            std::fs::write(folder.join("icon.json"), json).expect("json");
            for (name, w, h) in pictures {
                Pixmap::new(*w, *h).expect("pixmap").save_png(folder.join(name)).expect("png");
            }
            Folder::of(self.0.path(), kind, id).open().err().unwrap_or_default()
        }
    }

    fn shelf() -> Shelf { Shelf(crate::scratch::ScratchDir::new("icon-set")) }

    // owner 26.12: "you cannot put Cain on the memory"
    #[test]
    fn a_set_is_worn_only_by_the_item_it_is_made_for() {
        let s = shelf();
        let cain = r#"{"for":"audio","how":"fill"}"#;
        let pictures = [("full.png", 8, 8), ("mic.png", 5, 9), ("mic-mute.png", 5, 9)];
        assert_eq!(s.wrong("audio", "cain", cain, &pictures), Vec::<String>::new());
        assert_eq!(s.wrong("memory", "cain", cain, &pictures), ["is made for `audio` and lies in the folder of `memory`"]);
        assert_eq!(s.wrong("memory", "cain", r#"{"how":"fill"}"#, &pictures), ["icon.json: \"for\" is missing (here \"for\": \"memory\")"]);
        assert_eq!(s.wrong("memory", "cain", r#"{"for":"memory","how":"button"}"#, &pictures), ["icon.json: `button` is no look of `memory`; it has: fill, bands, steps, tiers"]);
        // with the word changed its pictures still are no states of the memory
        let wrong = s.wrong("memory", "cain", r#"{"for":"memory","how":"fill"}"#, &pictures);
        assert_eq!(wrong, ["mic-mute.png: no state of `memory` in `fill`; it has: full, empty, preview", "mic.png: no state of `memory` in `fill`; it has: full, empty, preview"]);
    }

    #[test]
    fn frames_are_counted_and_only_a_state_that_can_move_has_them() {
        let s = shelf();
        let lit = |json: &str, pictures: &[(&str, u32, u32)]| s.wrong("power", "star", &format!(r#"{{"for":"power","how":"button"{json}}}"#), pictures);
        let two = [("rest.png", 8, 8), ("lit-1.png", 8, 8), ("lit-2.png", 8, 8)];
        assert_eq!(lit(r#","animate":{"lit":{"frames":2}}"#, &two), Vec::<String>::new());
        // the files alone do not make it move, and none of them is passed over in silence
        assert_eq!(lit("", &two).len(), 3, "{:?}", lit("", &two));
        assert!(lit("", &two)[1].contains("a frame that icon.json does not count"));
        assert_eq!(lit(r#","animate":{"lit":{"frames":3}}"#, &two), ["lit-3.png: not there (under the pointer)"]);
        assert_eq!(lit(r#","animate":{"rest":{"frames":2}}"#, &[("rest-1.png", 8, 8), ("rest-2.png", 8, 8), ("lit.png", 8, 8)])[0], "icon.json: `rest` cannot be animated; in `button` of `power` can: lit");
        assert_eq!(lit(r#","animate":{"lit":{"frames":1}}"#, &two), ["icon.json: `lit` has from 2 to 32 frames"]);
        assert_eq!(lit(r#","animate":{"lit":{"frames":2,"ms":5,"when":"always"}}"#, &two), ["icon.json: a frame of `lit` stands from 40 to 2000 ms", "icon.json: \"when\" is only for `full`; `lit` moves as long as it lasts"]);
        assert_eq!(lit(r#","animate":{"lit":{"frames":2}}"#, &[("rest.png", 8, 8), ("lit-1.png", 8, 8), ("lit-2.png", 8, 9)]), ["lit-2.png: 8 × 9 px, but lit-1.png is 8 × 8 (they stand in one place)"]);
    }

    #[test]
    fn a_word_that_is_not_known_is_said_and_not_passed_over() {
        let s = shelf();
        let full = [("full.png", 8, 8)];
        assert!(s.wrong("cpu", "a", r#"{"for":"cpu","how":"fill","heigth":40}"#, &full)[0].contains("unknown field `heigth`"));
        assert_eq!(s.wrong("cpu", "a", r#"{"for":"cpu","how":"fill","height":90,"letters":true}"#, &full), ["icon.json: \"letters\" is only for `layout`", "icon.json: \"height\" is from 8 to 60 (60 = the whole bar)"]);
        assert_eq!(s.wrong("audio", "a", r#"{"for":"audio","how":"steps"}"#, &[("1.png", 8, 8), ("3.png", 8, 8), ("mic.png", 4, 8)]).len(), 3);
        assert_eq!(s.wrong("battery", "a", r#"{"for":"battery","how":"fill"}"#, &[("full.png", 8, 8), ("bolt.png", 3, 8), ("charging.png", 8, 8)]), ["`charging` and `bolt` are two ways to show the charger: one of them"]);
        std::fs::write(s.0.path().join("cpu/a/full.png"), "no picture").expect("file");
        assert!(Folder::of(s.0.path(), "cpu", "a").open().is_err());
    }

    #[test]
    fn cable_states_have_their_own_size_and_number_place() {
        let s = shelf();
        let json = r#"{"for":"wifi","how":"fill","cable_number":[0.3,0.8],"animate":{"cable-down":{"frames":2,"ms":500}}}"#;
        let pictures = [("full.png", 20, 20), ("cable.png", 10, 20), ("cable-gem.png", 10, 20), ("cable-down-1.png", 10, 20), ("cable-down-2.png", 10, 20)];
        assert!(s.wrong("wifi", "staff", json, &pictures).is_empty(), "the cable has its own width");
        let no_cable = [("full.png", 20, 20), ("cable-gem.png", 10, 20)];
        assert!(s.wrong("wifi", "staff", r#"{"for":"wifi","how":"fill"}"#, &no_cable).iter().any(|e| e.contains("needs `cable`")));
        let no_cable_down = [("full.png", 20, 20), ("cable-down.png", 10, 20)];
        assert!(s.wrong("wifi", "staff", r#"{"for":"wifi","how":"fill"}"#, &no_cable_down).iter().any(|e| e.contains("needs `cable`")));
        let different = [("full.png", 20, 20), ("cable.png", 10, 20), ("cable-gem.png", 11, 20)];
        assert!(s.wrong("wifi", "staff", r#"{"for":"wifi","how":"fill"}"#, &different).iter().any(|e| e.contains("they stand in one place")));
        assert!(s.wrong("wifi", "staff", r#"{"for":"wifi","how":"fill","cable_number":[1.5,0.8]}"#, &pictures[..2]).iter().any(|e| e.contains("from 0 to 1")));
        assert!(s.wrong("audio", "staff", r#"{"for":"audio","how":"fill","cable_number":[0.3,0.8]}"#, &[("full.png", 20, 20)]).iter().any(|e| e.contains("only for `wifi`")));
        assert!(s.wrong("wifi", "staff", r#"{"for":"wifi","how":"fill","cable_number":[0.3,0.8]}"#, &[("full.png", 20, 20)]).iter().any(|e| e.contains("needs `cable`")));
    }

    #[test]
    fn every_look_of_every_item_has_states_and_the_guide_says_the_same() {
        for kind in KINDS {
            assert!(!looks(kind).is_empty(), "{kind}");
            for how in looks(kind) {
                assert!(how.numbered() || states(kind, *how).iter().any(|s| s.needed), "{kind} {how:?}");
            }
        }
        let guide = include_str!("../../../docs/bar-icons.md").replace("\r\n", "\n");
        let rules = crate::items::art::command::rules(&KINDS);
        assert!(guide.contains(&rules), "docs/bar-icons.md is behind: put the output of `sky-panel icons rules` into it");
    }
}
