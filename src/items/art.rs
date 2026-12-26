//! The collection of pictures for the icons of the bar (owner 25.12.2026: every icon that was ever worked on stays to be chosen, and a
//! person can add his own). The drawn icons are the panel's; every other one is a folder with an `icon.json` beside its pictures:
//!
//! `~/.local/share/sky-panel/bar/<item>/<id>/` (`$XDG_DATA_HOME/sky-panel/...`), chosen with the item's setting `picture` = `<id>`.
//! Those of the repository's `art/bar` are built in; a folder of the same name on disk takes their place.
//!
//! `icon.json`: `{"name": {"en": "...", "ru": "..."}, "how": "...", "height": 52.5, "order": 10}`; `height` is in the panel's reference px
//! (44 = the drawn icons, 60 = the whole bar). `how` says what the pictures are (all pictures of a folder have one size):
//!
//! * `fill`: `full.png` up to the level over `empty.png` (without it: the picture itself, dark and grey);
//! * `bands`: `full.png` in the four colours of a load, a quarter of the height each, dark above the level;
//! * `steps`: `1.png`, `2.png`, ... from the lowest level to the highest; `charging.png` for a battery on the charger;
//! * `tiers`: `1.png`, `2.png`, ... are one picture in other colours, from the lowest level to the highest: the one of the level is
//!   shown up to the level, dark and grey above it;
//! * `mask`: `full.png` is a silhouette, painted like the drawn GPU picture;
//! * `glass`: `window.png`, a grey pane that takes the colour of the language behind each letter;
//! * `codes`: `EN.png`, `RU.png`, `UA.png`; `"letters": true` writes the code over the picture;
//! * `button`: `rest.png`, and under the pointer `lit.png` or the turning `lit-1.png`, `lit-2.png`, ...
//!
//! Beside `fill`, `bands` and `steps`: `mute.png` = the sound is off; `mic.png`, `mic-mute.png` = a microphone of the same style;
//! `"number": "inside"` = the battery's number stands in the picture and not beside it; `bolt.png` = a picture in the place of the
//! drawn bolt of a battery on the charger (it fills as the bolt does while the battery charges), `"bolt_height"` reference px high
//! (without it: as high as the picture); `"halves": false` = the picture is never cut into a left and a right half for two cards
//! (a figure): it shows the larger of the two loads.
//!
//! Pictures of the first Diablo are Blizzard's: they are in no published file of the project. On the owner's machine they are in its
//! `private/share/bar` (not in this repository), and `make install` copies them to the folder above.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde::Deserialize;
use tiny_skia::Pixmap;

use super::gpu::{GpuColors, GpuMask, pillow};
use crate::layout::Picture;
use crate::render::frame::{IRect, blit_over};
use crate::theme::Rgb;

/// The items that can wear a picture of the collection.
pub const KINDS: [&str; 8] = ["battery", "wifi", "cpu", "memory", "gpu", "audio", "layout", "power"];
/// The id of the panel's own drawn icon: the default, never written to the settings.
pub const DRAWN: &str = "drawn";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum How { Fill, Bands, Steps, Tiers, Mask, Glass, Codes, Button }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Number { #[default] Beside, Inside }

#[derive(Clone, Debug, Deserialize)]
struct Spec {
    #[serde(default)]
    name: BTreeMap<String, String>,
    how: How,
    #[serde(default = "drawn_height")]
    height: f64,
    #[serde(default)]
    order: i32,
    #[serde(default)]
    number: Number,
    #[serde(default)]
    letters: bool,
    #[serde(default)]
    bolt_height: Option<f64>,
    #[serde(default = "yes")]
    halves: bool,
}

fn yes() -> bool { true }

/// The canvas height of the drawn icons.
fn drawn_height() -> f64 { 44.0 }

/// One choice of an item.
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub name: String,
    /// the picture that shows the choice in the settings window (`None`: there is none)
    pub preview: Option<Pixmap>,
}

include!(concat!(env!("OUT_DIR"), "/bar_art_files.rs"));

/// Where the files of one choice are.
enum Folder {
    Disk(PathBuf),
    /// its path in [`BAR_ART`], with a slash at the end
    BuiltIn(String),
}

impl Folder {
    /// The folder of a choice: the person's own, else the built-in one.
    fn of(dir: &Path, kind: &str, id: &str) -> Folder {
        let own = dir.join(kind).join(id);
        if own.is_dir() { Folder::Disk(own) } else { Folder::BuiltIn(format!("{kind}/{id}/")) }
    }

    fn has(&self, name: &str) -> bool {
        match self {
            Folder::Disk(dir) => dir.join(name).is_file(),
            Folder::BuiltIn(_) => self.read(name).is_ok(),
        }
    }

    fn read(&self, name: &str) -> Result<Cow<'static, [u8]>, String> {
        match self {
            Folder::Disk(dir) => std::fs::read(dir.join(name)).map(Cow::Owned).map_err(|e| format!("{name}: {e}")),
            Folder::BuiltIn(prefix) => {
                let found = BAR_ART.iter().find(|(path, _)| path.strip_prefix(prefix.as_str()) == Some(name));
                found.map(|(_, bytes)| Cow::Borrowed(*bytes)).ok_or_else(|| format!("{name}: not there"))
            }
        }
    }

    fn picture(&self, name: &str) -> Result<Pixmap, String> {
        Pixmap::decode_png(&self.read(name)?).map_err(|e| format!("{name}: {e}"))
    }

    fn spec(&self) -> Result<Spec, String> {
        serde_json::from_slice(&self.read("icon.json")?).map_err(|e| format!("icon.json: {e}"))
    }
}

/// Where the collection lives.
pub fn dir(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    crate::data::clock::own_share_dir(env).map(|share| share.join("bar"))
}

/// A name of a folder that can be an id: nothing that leads out of the collection.
pub fn is_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The choices for an item besides the drawn icon, in their order. One without a readable `icon.json` is left out.
pub fn collection(dir: &Path, kind: &str, lang: &str) -> Vec<Entry> {
    let on_disk = std::fs::read_dir(dir.join(kind)).into_iter().flatten().flatten().filter_map(|f| f.file_name().into_string().ok());
    let built_in = BAR_ART.iter().filter_map(|(path, _)| path.strip_prefix(kind)?.strip_prefix('/')?.split_once('/')).map(|(id, _)| id.to_string());
    let ids: BTreeSet<String> = on_disk.chain(built_in).filter(|id| is_id(id) && id != DRAWN).collect();
    let mut found: Vec<(i32, Entry)> = ids
        .into_iter()
        .filter_map(|id| {
            let folder = Folder::of(dir, kind, &id);
            let spec = folder.spec().ok()?;
            let name = spec.name.get(lang).or_else(|| spec.name.get("en")).cloned().unwrap_or_else(|| id.clone());
            Some((spec.order, Entry { preview: folder.picture("preview.png").ok(), id, name }))
        })
        .collect();
    // (the sort is stable: equal ones stay by their ids)
    found.sort_by_key(|(order, _)| *order);
    found.into_iter().map(|(_, entry)| entry).collect()
}

// ---------------------------------------------------------------------------------------------------------------------
// a picture that shows a level
// ---------------------------------------------------------------------------------------------------------------------

/// What such a picture has to show. Levels are 0...1; bands and steps count quarters like the drawn icons (`sysicons::level`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Show {
    Level(f64),
    /// two cards: the left half and the right one
    Halves(f64, f64),
    Charging(f64),
    Muted,
    /// nothing is known, or there is nothing to show
    None,
}

/// A picture that fills with a level.
pub struct LevelArt {
    how: How,
    pub number: Number,
    height: f64,
    /// `fill`: full and empty; `bands`: the picture; `steps` and `tiers`: all of them
    pictures: Vec<Pixmap>,
    charging: Option<Pixmap>,
    bolt: Option<Bolt>,
    mute: Option<Pixmap>,
    pub mic: Option<[Pixmap; 2]>,
    /// the picture can be cut into a left and a right half that show two levels
    pub halves: bool,
    /// the rows of the picture that are not empty, as parts of its height: a level counts from the lowest to the highest of them
    ink: (f64, f64),
    /// the grey that is the full colour of a band
    bright: f64,
}

/// A picture in the place of the drawn bolt.
struct Bolt {
    picture: Pixmap,
    /// reference px
    height: f64,
    ink: (f64, f64),
}

/// The rows of a picture that are not empty, as parts of its height.
fn ink(picture: &Pixmap) -> (f64, f64) {
    let rows = picture.data().chunks_exact(picture.width() as usize * 4);
    let inked: Vec<usize> = rows.enumerate().filter(|(_, row)| row.as_chunks::<4>().0.iter().any(|p| p[3] > 32)).map(|(y, _)| y).collect();
    let h = f64::from(picture.height());
    inked.first().zip(inked.last()).map_or((0.0, 1.0), |(a, b)| (*a as f64 / h, (*b + 1) as f64 / h))
}

/// A picture that waits for its level: itself, dark and grey.
fn unlit(picture: &Pixmap) -> Pixmap {
    shaded(picture, |v| [0.09 + 0.42 * v; 3])
}

/// [`unlit`] for a picture whose own colours can be grey (a figure of the game): darker, so that the lit grey still stands out.
fn unlit_deep(picture: &Pixmap) -> Pixmap {
    shaded(picture, |v| [0.04 + 0.24 * v; 3])
}

/// The light of a premultiplied pixel, 0...1.
fn light(px: &[u8; 4]) -> f64 {
    if px[3] == 0 { return 0.0; }
    (0.299 * f64::from(px[0]) + 0.587 * f64::from(px[1]) + 0.114 * f64::from(px[2])) / f64::from(px[3])
}

fn quarters(level: f64) -> f64 {
    if level <= 0.0 { 0.0 } else { (level.min(1.0) * 4.0).ceil() / 4.0 }
}

impl LevelArt {
    fn load(folder: &Folder, spec: &Spec) -> Result<LevelArt, String> {
        let read = |name: &str| folder.picture(name);
        let maybe = |name: &str| folder.has(name).then(|| read(name)).transpose();
        let pictures = match spec.how {
            How::Steps | How::Tiers => (1..=16).map(|n| format!("{n}.png")).take_while(|n| folder.has(n)).map(|n| read(&n)).collect::<Result<Vec<_>, _>>()?,
            How::Fill => {
                let full = read("full.png")?;
                let empty = maybe("empty.png")?.unwrap_or_else(|| unlit(&full));
                vec![full, empty]
            }
            _ => vec![read("full.png")?],
        };
        let mic = maybe("mic.png")?.zip(maybe("mic-mute.png")?).map(|(a, b)| [a, b]);
        let mut art = LevelArt::of(spec, pictures, maybe("charging.png")?, maybe("mute.png")?, mic)?;
        art.bolt = maybe("bolt.png")?.map(|picture| Bolt { ink: ink(&picture), height: spec.bolt_height.unwrap_or(spec.height), picture });
        Ok(art)
    }

    fn of(spec: &Spec, pictures: Vec<Pixmap>, charging: Option<Pixmap>, mute: Option<Pixmap>, mic: Option<[Pixmap; 2]>) -> Result<LevelArt, String> {
        let first = pictures.first().ok_or("1.png: not there")?;
        let ink = ink(first);
        let mut lights: Vec<f64> = first.data().as_chunks::<4>().0.iter().filter(|p| p[3] > 128).map(light).collect();
        lights.sort_by(f64::total_cmp);
        let bright = lights.get(lights.len() * 97 / 100).copied().unwrap_or(1.0).max(0.05);
        Ok(LevelArt { how: spec.how, number: spec.number, height: spec.height, charging, bolt: None, mute, mic, halves: spec.halves, ink, bright, pictures })
    }

    /// A one-coloured picture that fills (`json`: its description), over a dark one; with a white one for "muted".
    #[cfg(test)]
    pub(crate) fn plain(json: &str, rgb: [u8; 3]) -> Rc<LevelArt> {
        Rc::new(LevelArt::plain_one(json, rgb, None))
    }

    /// [`Self::plain`] with a one-coloured picture in the bolt's place, 8 × 20 px.
    #[cfg(test)]
    pub(crate) fn plain_with_bolt(json: &str, rgb: [u8; 3], bolt: [u8; 3]) -> Rc<LevelArt> {
        Rc::new(LevelArt::plain_one(json, rgb, Some(bolt)))
    }

    #[cfg(test)]
    fn plain_one(json: &str, rgb: [u8; 3], bolt: Option<[u8; 3]>) -> LevelArt {
        let one = |rgb: [u8; 3], w: u32| {
            let mut p = Pixmap::new(w, 20).expect("pixmap");
            p.data_mut().as_chunks_mut::<4>().0.fill([rgb[0], rgb[1], rgb[2], 255]);
            p
        };
        let spec: Spec = serde_json::from_str(json).expect("icon.json");
        let mut art = LevelArt::of(&spec, vec![one(rgb, 20), one([30, 30, 30], 20)], None, Some(one([255, 255, 255], 20)), None).expect("picture");
        art.bolt = bolt.map(|rgb| Bolt { ink: (0.0, 1.0), height: spec.bolt_height.unwrap_or(spec.height), picture: one(rgb, 8) });
        art
    }

    /// Its place on the bar, reference px.
    pub fn natural(&self) -> Picture {
        let p = &self.pictures[0];
        Picture { w: (self.height * f64::from(p.width()) / f64::from(p.height())).round(), h: self.height, svg: true }
    }

    /// Has it a picture of its own for a battery on the charger?
    pub fn has_charging(&self) -> bool { self.charging.is_some() }

    /// The place of its picture for the bolt, reference px (`None`: it has none).
    pub fn bolt(&self) -> Option<Picture> {
        let Bolt { picture, height, .. } = self.bolt.as_ref()?;
        Some(Picture { w: (height * f64::from(picture.width()) / f64::from(picture.height())).round(), h: *height, svg: true })
    }

    /// The picture for the bolt at `w` × `h` device px. `lit`: the part that is charged, from the top of the picture's ink (0) to its
    /// bottom (1); the rest is dark and grey.
    pub fn bolt_drawn(&self, lit: Option<(f64, f64)>, w: u32, h: u32) -> Option<Pixmap> {
        let bolt = self.bolt.as_ref()?;
        let full = sized(&bolt.picture, w, h)?;
        let mut out = unlit_deep(&full);
        if let Some((top, bottom)) = lit {
            let (first, last) = (bolt.ink.0 * f64::from(h), bolt.ink.1 * f64::from(h));
            let row = |part: f64| (first + (last - first) * part.clamp(0.0, 1.0)).round() as usize * w as usize * 4;
            let (from, to) = (row(top), row(bottom));
            if from < to {
                out.data_mut()[from..to].copy_from_slice(&full.data()[from..to]);
            }
        }
        Some(out)
    }

    /// Has it a picture of its own for "muted"?
    pub fn has_mute(&self) -> bool { self.mute.is_some() }

    /// The level as this picture tells it: two levels of one value look the same.
    pub fn seen(&self, show: Show) -> Show {
        let fine = matches!(self.how, How::Fill | How::Tiers);
        let step = |v: f64| if fine { (v.clamp(0.0, 1.0) * 100.0).round() / 100.0 } else { quarters(v) };
        match show {
            Show::Level(v) => Show::Level(step(v)),
            Show::Halves(a, b) => Show::Halves(step(a), step(b)),
            Show::Charging(v) => Show::Charging(step(v)),
            other => other,
        }
    }

    /// The picture at `w` × `h` device px.
    pub fn drawn(&self, show: Show, colours: &GpuColors, w: u32, h: u32) -> Option<Pixmap> {
        match self.seen(show) {
            Show::Muted => self.mute.as_ref().map_or_else(|| self.at(0.0, colours, w, h), |p| sized(p, w, h)),
            Show::Charging(_) if self.charging.is_some() => sized(self.charging.as_ref()?, w, h),
            Show::Level(v) | Show::Charging(v) => self.at(v, colours, w, h),
            Show::None => self.at(0.0, colours, w, h),
            Show::Halves(a, b) => {
                let (mut out, right) = (self.at(a, colours, w, h)?, self.at(b, colours, w, h)?);
                let (gap, middle) = ((w / 26).max(1), w / 2);
                let from = middle.saturating_sub(gap / 2);
                let (row, right) = (w as usize * 4, right.data());
                for (line, other) in out.data_mut().chunks_exact_mut(row).zip(right.chunks_exact(row)) {
                    line[from as usize * 4..].copy_from_slice(&other[from as usize * 4..]);
                    line[from as usize * 4..(from + gap) as usize * 4].fill(0);
                }
                Some(out)
            }
        }
    }

    fn at(&self, level: f64, colours: &GpuColors, w: u32, h: u32) -> Option<Pixmap> {
        // the first row of the level, counted in the inked part
        let (top, bottom) = (self.ink.0 * f64::from(h), self.ink.1 * f64::from(h));
        let row_of = |v: f64| (bottom - (bottom - top) * v.clamp(0.0, 1.0)).round() as usize;
        match self.how {
            How::Steps => {
                let n = self.pictures.len();
                sized(&self.pictures[((level * n as f64).ceil() as usize).clamp(1, n) - 1], w, h)
            }
            How::Fill => {
                let (full, mut out) = (sized(&self.pictures[0], w, h)?, sized(&self.pictures[1], w, h)?);
                let from = if level >= 1.0 { 0 } else { row_of(level) * w as usize * 4 };
                out.data_mut()[from..].copy_from_slice(&full.data()[from..]);
                Some(out)
            }
            How::Tiers => {
                let n = self.pictures.len();
                let full = sized(&self.pictures[((level * n as f64).ceil() as usize).clamp(1, n) - 1], w, h)?;
                // (the part that waits is the same whichever colour the level has)
                let mut out = unlit_deep(&sized(&self.pictures[0], w, h)?);
                let from = if level >= 1.0 { 0 } else { row_of(level) * w as usize * 4 };
                out.data_mut()[from..].copy_from_slice(&full.data()[from..]);
                Some(out)
            }
            _ => {
                let mut out = sized(&self.pictures[0], w, h)?;
                for (y, row) in out.data_mut().chunks_exact_mut(w as usize * 4).enumerate() {
                    let band = (0..4).find(|i| y >= row_of(f64::from(i + 1) / 4.0)).unwrap_or(3);
                    let lit = f64::from(band) / 4.0 < level;
                    let Rgb(r, g, b) = if lit { colours.bands[band as usize] } else { colours.muted };
                    let part = if lit { 1.0 } else { 0.55 };
                    for px in row.as_chunks_mut::<4>().0 {
                        let v = part * (0.18 + 0.95 * light(px) / self.bright).min(1.0) * f64::from(px[3]) / 255.0;
                        [px[0], px[1], px[2]] = [r, g, b].map(|c| (f64::from(c) * v).round() as u8);
                    }
                }
                Some(out)
            }
        }
    }
}

/// `src` in other colours: `of` answers for the light of a pixel with the light of its red, green and blue.
fn shaded(src: &Pixmap, of: impl Fn(f64) -> [f64; 3]) -> Pixmap {
    let mut out = src.clone();
    for px in out.data_mut().as_chunks_mut::<4>().0 {
        let a = f64::from(px[3]);
        [px[0], px[1], px[2]] = of(light(px)).map(|v| (v.clamp(0.0, 1.0) * a).round() as u8);
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------------
// the pictures of the other items
// ---------------------------------------------------------------------------------------------------------------------

/// Pictures behind or instead of the code of the keyboard layout.
pub enum CodeArt {
    Glass(Pixmap),
    /// by the order of `layout::NAMES`; `letters`: the code is written over them
    Codes { pictures: [Pixmap; 3], letters: bool, height: f64 },
}

/// The power button at rest and under the pointer (more than one picture there: they turn).
pub struct ButtonArt {
    pub rest: Pixmap,
    pub lit: Vec<Pixmap>,
}

fn code_art(folder: &Folder, spec: &Spec) -> Result<CodeArt, String> {
    let read = |name: &str| folder.picture(name);
    if spec.how == How::Glass {
        return read("window.png").map(CodeArt::Glass);
    }
    let [en, ru, ua] = super::layout::NAMES.map(|n| read(&format!("{n}.png")));
    Ok(CodeArt::Codes { pictures: [en?, ru?, ua?], letters: spec.letters, height: spec.height })
}

fn button_art(folder: &Folder) -> Result<ButtonArt, String> {
    let read = |name: &str| folder.picture(name);
    let turning: Vec<Pixmap> = (1..=32).map(|n| format!("lit-{n}.png")).take_while(|n| folder.has(n)).map(|n| read(&n)).collect::<Result<_, _>>()?;
    Ok(ButtonArt { rest: read("rest.png")?, lit: if turning.is_empty() { vec![read("lit.png")?] } else { turning } })
}

/// The chosen pictures of all items.
#[derive(Clone, Default)]
pub struct BarArt {
    levels: BTreeMap<&'static str, Rc<LevelArt>>,
    /// the silhouette of the GPU item
    pub mask: Option<GpuMask>,
    pub codes: Option<Rc<CodeArt>>,
    pub button: Option<Rc<ButtonArt>>,
}

impl BarArt {
    /// Reads what `chosen` names for each item. A choice that is gone or does not fit its item is reported and drawn as if not made.
    pub fn load(dir: &Path, chosen: impl Fn(&str) -> Option<String>) -> BarArt {
        let mut art = BarArt::default();
        for kind in KINDS {
            let Some(id) = chosen(kind).filter(|id| id != DRAWN) else { continue };
            if let Err(e) = art.take(kind, &Folder::of(dir, kind, &id)) {
                crate::log::error("bar-art", &[("item", kind), ("picture", &id), ("error", &e)]);
            }
        }
        art
    }

    fn take(&mut self, kind: &'static str, folder: &Folder) -> Result<(), String> {
        let spec = folder.spec()?;
        match (kind, spec.how) {
            ("layout", How::Glass | How::Codes) => self.codes = Some(Rc::new(code_art(folder, &spec)?)),
            ("power", How::Button) => self.button = Some(Rc::new(button_art(folder)?)),
            ("gpu", How::Mask) => self.mask = Some(GpuMask::from_png(&folder.read("full.png")?).ok_or("full.png: no picture")?),
            ("battery" | "wifi" | "cpu" | "memory" | "gpu" | "audio", How::Fill | How::Bands | How::Steps | How::Tiers) => {
                self.levels.insert(kind, Rc::new(LevelArt::load(folder, &spec)?));
            }
            (_, how) => return Err(format!("`{how:?}` is not for this item")),
        }
        Ok(())
    }

    pub fn level(&self, kind: &str) -> Option<Rc<LevelArt>> {
        self.levels.get(kind).cloned()
    }
}

/// `src` at `w` × `h` px, through a filter that takes every pixel of the source into account (a picture several times larger than its
/// place on the bar keeps its fine lines).
pub fn sized(src: &Pixmap, w: u32, h: u32) -> Option<Pixmap> {
    if (w, h) == (src.width(), src.height()) {
        return Some(src.clone());
    }
    let size = tiny_skia::IntSize::from_wh(w, h)?;
    let mut data = pillow::resize(src.data(), src.width() as usize, src.height() as usize, 4, w as usize, h as usize);
    // the filter overshoots at sharp edges: a premultiplied channel is never above its alpha
    for px in data.as_chunks_mut::<4>().0 {
        for c in 0..3 {
            px[c] = px[c].min(px[3]);
        }
    }
    Pixmap::from_vec(data, size)
}

/// The grey picture `src` in shades of `rgb`: dark lines stay dark, the brightest glass is nearly white.
pub fn tinted(src: &Pixmap, rgb: [u8; 3]) -> Pixmap {
    /// The grey that becomes `rgb` itself.
    const MIDDLE: f64 = 0.62;
    shaded(src, |grey| {
        rgb.map(|c| {
            let full = f64::from(c) / 255.0;
            if grey < MIDDLE { full * (0.12 + 0.88 * grey / MIDDLE) } else { full + (1.0 - full) * 0.6 * (grey - MIDDLE) / (1.0 - MIDDLE) }
        })
    })
}

/// `over` on `under`, whose left top corner is at `at` of a picture of `over`'s size.
pub fn under(over: &Pixmap, under: &Pixmap, at: (i32, i32)) -> Option<Pixmap> {
    let mut out = Pixmap::new(over.width(), over.height())?;
    let whole = IRect::new(0, 0, over.width() as i32, over.height() as i32);
    blit_over(&mut out, under, at.0, at.1, whole);
    blit_over(&mut out, over, 0, 0, whole);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(w: u32, h: u32, rgba: [u8; 4]) -> Pixmap {
        let mut p = Pixmap::new(w, h).expect("pixmap");
        p.data_mut().as_chunks_mut::<4>().0.fill(rgba);
        p
    }

    /// A collection on disk; the folder goes with it.
    struct Shelf(crate::scratch::ScratchDir);

    impl Shelf {
        fn new() -> Shelf {
            Shelf(crate::scratch::ScratchDir::new("bar-art"))
        }

        fn put(&self, kind: &str, id: &str, json: &str, pictures: &[(&str, Pixmap)]) {
            let folder = self.0.path().join(kind).join(id);
            std::fs::create_dir_all(&folder).expect("folder");
            std::fs::write(folder.join("icon.json"), json).expect("json");
            for (name, p) in pictures {
                p.save_png(folder.join(name)).expect("png");
            }
        }

        fn load(&self, kind: &str, id: &str) -> BarArt {
            BarArt::load(self.0.path(), |k| (k == kind).then(|| id.to_string()))
        }

        fn level(&self, kind: &str, id: &str) -> Rc<LevelArt> {
            self.load(kind, id).level(kind).expect("a picture")
        }
    }

    const COLOURS: GpuColors = GpuColors { bands: [Rgb(0, 0, 200), Rgb(0, 200, 0), Rgb(200, 200, 0), Rgb(200, 0, 0)], muted: Rgb(40, 40, 40) };

    fn row(p: &Pixmap, y: usize) -> [u8; 3] {
        let px = &p.data()[y * p.width() as usize * 4..];
        [px[0], px[1], px[2]]
    }

    #[test]
    fn a_fill_stands_at_its_level_and_bands_light_up_by_quarters() {
        let shelf = Shelf::new();
        let red = plain(10, 20, [200, 0, 0, 255]);
        shelf.put("battery", "flask", r#"{"how":"fill","height":52.5}"#, &[("full.png", red.clone()), ("empty.png", plain(10, 20, [9, 9, 9, 255]))]);
        let flask = shelf.level("battery", "flask");
        let lit = |v: f64| { let p = flask.drawn(Show::Level(v), &COLOURS, 10, 20).expect("p"); (0..20).filter(|y| row(&p, *y)[0] == 200).count() };
        assert_eq!([0.0, 0.05, 0.5, 1.0, 7.0].map(lit), [0, 1, 10, 20, 20]);
        assert_eq!(row(&flask.drawn(Show::Level(0.5), &COLOURS, 10, 20).expect("p"), 19), [200, 0, 0], "the liquid is at the bottom");
        assert_eq!((flask.natural().w, flask.natural().h), (26.0, 52.5));

        shelf.put("cpu", "brain", r#"{"how":"bands"}"#, &[("full.png", plain(10, 20, [180, 180, 180, 255]))]);
        let brain = shelf.level("cpu", "brain");
        let at = |v: f64| { let p = brain.drawn(Show::Level(v), &COLOURS, 10, 20).expect("p"); [18, 13, 8, 2].map(|y| row(&p, y)) };
        let dark = at(0.0)[0];
        assert!(dark.iter().all(|c| *c < 40));
        assert_eq!(at(0.3), [[0, 0, 200], [0, 200, 0], dark, dark]);
        assert_eq!(at(1.0)[3], [200, 0, 0]);
        assert_eq!(brain.seen(Show::Level(0.26)), brain.seen(Show::Level(0.5)), "one quarter is one picture");
    }

    // owner 25.12: one figure in the colours of its kinds; the load picks the colour and fills it from the bottom
    #[test]
    fn tiers_show_the_colour_of_the_level_up_to_the_level() {
        let shelf = Shelf::new();
        let pictures = [("1.png", [120, 120, 120]), ("2.png", [200, 200, 0]), ("3.png", [200, 0, 0]), ("4.png", [0, 0, 200])].map(|(n, c)| (n, plain(10, 20, [c[0], c[1], c[2], 255])));
        shelf.put("gpu", "witch", r#"{"how":"tiers"}"#, &pictures);
        let witch = shelf.level("gpu", "witch");
        let at = |v: f64| { let p = witch.drawn(Show::Level(v), &COLOURS, 10, 20).expect("p"); [19, 12, 7, 0].map(|y| row(&p, y)) };
        let dark = at(0.0)[0];
        assert!(dark[0] < 100 && dark[0] == dark[1] && dark[1] == dark[2], "{dark:?}");
        assert_eq!(at(0.0), [dark; 4]);
        assert_eq!(at(0.25), [[120, 120, 120], dark, dark, dark]);
        assert_eq!(at(0.5), [[200, 200, 0], [200, 200, 0], dark, dark]);
        assert_eq!(at(0.75), [[200, 0, 0], [200, 0, 0], [200, 0, 0], dark]);
        assert_eq!(at(1.0), [[0, 0, 200]; 4]);
        assert_ne!(witch.seen(Show::Level(0.26)), witch.seen(Show::Level(0.5)), "the level is told by the percent");
    }

    #[test]
    fn a_picture_for_the_bolt_is_lit_where_the_charge_is() {
        let shelf = Shelf::new();
        let red = plain(10, 20, [200, 0, 0, 255]);
        shelf.put("battery", "flask", r#"{"how":"fill","height":60,"bolt_height":40}"#, &[("full.png", red.clone()), ("bolt.png", plain(5, 20, [0, 200, 0, 255]))]);
        let flask = shelf.level("battery", "flask");
        assert!(!flask.has_charging());
        assert_eq!(flask.bolt().map(|p| (p.w, p.h)), Some((10.0, 40.0)));
        let lit = |part: Option<(f64, f64)>| { let p = flask.bolt_drawn(part, 5, 20).expect("p"); (0..20).filter(|y| row(&p, *y)[1] == 200).collect::<Vec<_>>() };
        assert_eq!(lit(None), Vec::<usize>::new());
        assert_eq!(lit(Some((0.5, 1.0))), (10..20).collect::<Vec<_>>());
        assert_eq!(lit(Some((0.0, 0.25))), (0..5).collect::<Vec<_>>());
        assert_eq!(lit(Some((0.0, 1.0))).len(), 20);
        let waits = row(&flask.bolt_drawn(None, 5, 20).expect("p"), 3);
        assert!(waits[0] == waits[1] && waits[1] == waits[2] && waits[0] < 100, "{waits:?}: dark and grey");

        shelf.put("battery", "bare", r#"{"how":"fill","height":60}"#, &[("full.png", red)]);
        let bare = shelf.level("battery", "bare");
        assert!(bare.bolt().is_none() && bare.bolt_drawn(None, 5, 20).is_none());
    }

    #[test]
    fn halves_have_their_own_levels_and_a_hole_between_them() {
        let shelf = Shelf::new();
        shelf.put("gpu", "shield", r#"{"how":"bands"}"#, &[("full.png", plain(52, 20, [180, 180, 180, 255]))]);
        let p = shelf.level("gpu", "shield").drawn(Show::Halves(1.0, 0.0), &COLOURS, 52, 20).expect("p");
        let px = |x: usize| p.pixels()[x];
        assert_eq!((px(5).red(), px(25).alpha()), (200, 0));
        assert!(px(45).red() < 40);
    }

    #[test]
    fn steps_charging_and_mute_have_their_own_pictures() {
        let shelf = Shelf::new();
        let pictures = [("1.png", 1), ("2.png", 2), ("3.png", 3), ("charging.png", 4), ("mute.png", 5)].map(|(n, v)| (n, plain(8, 8, [v * 10, 0, 0, 255])));
        shelf.put("battery", "bottle", r#"{"how":"steps"}"#, &pictures);
        let art = shelf.level("battery", "bottle");
        let shown = |s: Show| row(&art.drawn(s, &COLOURS, 8, 8).expect("p"), 0)[0] / 10;
        assert_eq!([0.0, 0.2, 0.5, 0.9, 1.0].map(|v| shown(Show::Level(v))), [1, 1, 2, 3, 3]);
        assert_eq!((shown(Show::Charging(0.1)), shown(Show::Muted), shown(Show::None)), (4, 5, 1));
        assert!(art.has_mute() && art.has_charging());
    }

    #[test]
    fn a_choice_that_is_gone_or_not_for_the_item_is_the_drawn_icon() {
        let shelf = Shelf::new();
        let p = plain(4, 4, [9, 9, 9, 255]);
        shelf.put("layout", "glass", r#"{"how":"glass"}"#, &[("window.png", p.clone())]);
        shelf.put("layout", "wrong", r#"{"how":"fill"}"#, &[("full.png", p.clone())]);
        shelf.put("layout", "broken", "{", &[]);
        shelf.put("layout", "half", r#"{"how":"codes"}"#, &[("EN.png", p.clone())]);
        shelf.put("power", "star", r#"{"how":"button"}"#, &[("rest.png", p.clone()), ("lit-1.png", p.clone()), ("lit-2.png", p)]);
        assert!(shelf.load("layout", "glass").codes.is_some());
        for id in ["wrong", "broken", "half", "gone"] {
            assert!(shelf.load("layout", id).codes.is_none(), "{id}");
        }
        assert_eq!(shelf.load("power", "star").button.expect("star").lit.len(), 2);
        assert!(shelf.load("power", DRAWN).button.is_none());
    }

    #[test]
    fn the_collection_is_listed_in_its_order_with_the_names_of_the_language() {
        let shelf = Shelf::new();
        let p = plain(4, 4, [9, 9, 9, 255]);
        shelf.put("cpu", "b", r#"{"how":"bands","order":1,"name":{"en":"Brain","ru":"Мозг"}}"#, &[("full.png", p.clone()), ("preview.png", p.clone())]);
        shelf.put("cpu", "a", r#"{"how":"bands","order":2,"name":{"en":"Flames"}}"#, &[("full.png", p)]);
        shelf.put("cpu", "own", r#"{"how":"bands","order":3}"#, &[]);
        shelf.put("cpu", "broken", "[]", &[]);
        shelf.put("cpu", DRAWN, r#"{"how":"bands"}"#, &[]);
        let found = collection(shelf.0.path(), "cpu", "ru");
        assert_eq!(found.iter().map(|e| (e.id.as_str(), e.name.as_str(), e.preview.is_some())).collect::<Vec<_>>(), [("b", "Мозг", true), ("a", "Flames", false), ("own", "own", false)]);
        assert!(collection(shelf.0.path(), "memory", "ru").is_empty());
        assert!(!is_id("..") && !is_id("a/b") && is_id("flask-number"));
    }

    #[test]
    fn a_smaller_copy_stays_premultiplied_and_a_tint_keeps_the_lines_dark() {
        let mut edge = plain(32, 32, [0, 0, 0, 0]);
        for (i, px) in edge.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if i % 32 > 15 { *px = [255, 255, 255, 255]; }
        }
        let small = sized(&edge, 9, 9).expect("small");
        assert!(small.data().as_chunks::<4>().0.iter().all(|p| p[..3].iter().all(|c| *c <= p[3])));
        let brown = [143, 91, 46];
        let px = |grey: u8| row(&tinted(&plain(1, 1, [grey, grey, grey, 255]), brown), 0);
        assert!(px(0).iter().all(|c| *c < 20) && px(255)[0] > 200);
        assert!(px(158).iter().zip(brown).all(|(a, b)| a.abs_diff(b) <= 1));
    }

    #[test]
    fn every_built_in_picture_can_be_worn_and_has_a_preview() {
        let shelf = Shelf::new();
        let mut seen = 0;
        for kind in KINDS {
            for entry in collection(shelf.0.path(), kind, "ru") {
                let mut art = BarArt::default();
                assert_eq!(art.take(kind, &Folder::of(shelf.0.path(), kind, &entry.id)), Ok(()), "{kind}/{}", entry.id);
                assert!(entry.preview.is_some() && entry.name != entry.id, "{kind}/{}", entry.id);
                seen += 1;
            }
        }
        assert_eq!(seen, 25);
        // a person's folder of the same name takes the place of the built-in one
        shelf.put("layout", "glass", r#"{"how":"glass","name":{"en":"Mine"}}"#, &[("window.png", plain(4, 4, [9, 9, 9, 255]))]);
        assert_eq!(collection(shelf.0.path(), "layout", "en").iter().filter(|e| e.id == "glass").map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Mine"]);
    }

    /// `XDG_CONFIG_HOME=<empty folder> cargo test --lib bar_art_pictures -- --ignored` draws the bar as the
    /// panel does, once for every choice of the collection, in three states, at rest and lit.
    #[test]
    #[ignore = "writes pictures of the person's own files for a look"]
    fn bar_art_pictures() {
        use super::super::{Feed, live::Live, scene::{Scene, SceneInputs}};
        use crate::data::{gpu, netq, proc, pulse, sysfs};
        fn env(k: &str) -> Option<String> { std::env::var(k).ok() }
        const THEME: &str = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let shelf = dir(&env).expect("a share");
        let panel = crate::settings::default_config_path(env);
        std::fs::create_dir_all(panel.parent().expect("folder")).expect("folder");
        let choices = KINDS.map(|k| std::iter::once(DRAWN.to_string()).chain(collection(&shelf, k, "en").into_iter().map(|e| e.id)).collect::<Vec<_>>());
        let sets = choices.iter().map(Vec::len).max().unwrap_or(0);
        let (w, h) = (1400u32, 106u32);
        let mut sheet = Pixmap::new(w, h * 4 * sets as u32).expect("sheet");
        let whole = IRect::new(0, 0, w as i32, sheet.height() as i32);
        for set in 0..sets {
            let worn = KINDS.iter().zip(&choices).map(|(k, ids)| format!(r#"{{"kind":"{k}","visible":true,"gap":12,"picture":"{}"}}"#, ids[set % ids.len()])).collect::<Vec<_>>().join(",");
            std::fs::write(&panel, format!(r#"{{"items":[{worn}]}}"#)).expect("panel.json");
            let mut live = Live::load(env, THEME, "");
            live.remember(&Feed::Layout(Some("us".into())));
            let items: Vec<_> = super::super::scene::load_items(&env, THEME).into_iter().filter(|i| KINDS.contains(&i.kind.as_str())).collect();
            let mut inputs = SceneInputs { items, palette: crate::theme::palette_from_json(THEME).expect("palette"), text: None, fire: Default::default(), fixed_time: None, live, build_output: None };
            let mut scene = Scene::build(&mut inputs, (w * 4 / 9, 47), (w, h), 2.25).expect("scene");
            for (state, (pct, plugged, signal, code, muted, lit)) in [(78, false, 72, "us", false, false), (41, true, 45, "ru", true, false), (9, false, 12, "ua", false, true), (100, true, 100, "us", false, true)].into_iter().enumerate() {
                let reading = sysfs::Reading { pct, status: if plugged && pct < 100 { "Charging" } else { "Discharging" }.into(), plugged, health: None, ac_signature: String::new() };
                let audio = pulse::AudioState { available: true, source_available: true, volume: pct as u32, muted, mic_muted: muted, recording: if lit { pulse::Recording::Yes } else { pulse::Recording::No }, ..pulse::AudioState::unavailable() };
                let load = |v: i64| gpu::Reading { level: (v + 24) / 25, percent: Some(v as f64), present: true, dgpu: gpu::Dgpu::Load { percent: 30.0, level: 2 } };
                let feeds = [
                    Feed::Battery(Ok(reading)),
                    Feed::Audio(audio),
                    Feed::Proc(proc::Sample { cpu: Some(pct), memory: proc::Memory { pct, used_mb: 1, total_mb: 2 } }),
                    Feed::Gpu(load(pct)),
                    Feed::Layout(Some(code.into())),
                    Feed::Net(Box::new(super::super::wifi::tests::frame(netq::Art::Fan { signal: Some(signal), dbm: Some(-30 - (100 - signal) / 2) }))),
                ];
                for feed in &feeds {
                    scene.feed(feed, 600);
                }
                for area in 0..KINDS.len() + 4 {
                    scene.set_lit(area, lit);
                    scene.set_hover(area, lit);
                }
                let mut one = Pixmap::new(w, h).expect("bar");
                scene.paint_all(&mut one, 0.0);
                blit_over(&mut sheet, &one, 0, ((set * 4 + state) as u32 * h) as i32, whole);
            }
        }
        sheet.save_png(concat!(env!("CARGO_MANIFEST_DIR"), "/target/bar-art.png")).expect("png");
    }
}
