//! The collection of pictures for the icons of the bar (owner 25.12.2026: every icon that was ever worked on stays to be chosen, and a
//! person can add his own). The drawn icons are the panel's; every other one is a folder with an `icon.json` beside its pictures:
//!
//! `~/.local/share/sky-panel/bar/<item>/<id>/` (`$XDG_DATA_HOME/sky-panel/...`), chosen with the item's setting `picture` = `<id>`.
//! Those of the repository's `art/bar` are built in; a folder of the same name on disk takes their place.
//!
//! A set belongs to one item. Its `icon.json` says for which, what its pictures are (`how`), and which states move; the rules are in
//! [`set`], written out for people and for other programs in `docs/bar-icons.md`. A set that breaks them is not worn: the settings window
//! and `sky-panel icons check` say what is wrong with it.
//!
//! Pictures of the first Diablo are Blizzard's: they are in no published file of the project. On the owner's machine they are in its
//! `private/share/bar` (not in this repository), and `make install` copies them to the folder above.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use tiny_skia::Pixmap;

use super::gpu::{GpuColors, GpuMask, pillow};
use crate::layout::Picture;
use crate::render::frame::{IRect, blit_over};
use crate::theme::Rgb;

pub mod command;
pub mod set;

pub use set::{How, KINDS, Number};
use set::{BAR_ART, Folder, Spec, When};

/// The id of the panel's own drawn icon: the default, never written to the settings.
pub const DRAWN: &str = "drawn";

/// One choice of an item.
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub name: String,
    /// a folder of the person's, not one that is built in
    pub own: bool,
    /// the picture that shows the choice in the settings window (`None`: there is none)
    pub preview: Option<Pixmap>,
    /// what is wrong with the set: it cannot be worn
    pub wrong: Vec<String>,
}

/// Where the collection lives.
pub fn dir(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    crate::data::clock::own_share_dir(env).map(|share| share.join("bar"))
}

/// A name of a folder that can be an id: nothing that leads out of the collection.
pub fn is_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The choices for an item besides the drawn icon: the built-in ones and then the person's own, each in their order. A set that breaks
/// the rules is among them and says why.
pub fn collection(dir: &Path, kind: &str, lang: &str) -> Vec<Entry> {
    let folders = std::fs::read_dir(dir.join(kind)).into_iter().flatten().flatten().filter(|f| f.path().is_dir());
    let on_disk = folders.filter_map(|f| f.file_name().into_string().ok()).filter(|id| !id.starts_with('.'));
    let built_in = BAR_ART.iter().filter_map(|(path, _)| path.strip_prefix(kind)?.strip_prefix('/')?.split_once('/')).map(|(id, _)| id.to_string());
    let ids: BTreeSet<String> = on_disk.chain(built_in).collect();
    let mut found: Vec<(i32, Entry)> = ids
        .into_iter()
        .map(|id| {
            let folder = Folder::of(dir, kind, &id);
            let own = folder.is_own();
            let opened = if id == DRAWN || !is_id(&id) {
                Err(vec!["the name of the folder is made of a-z, A-Z, 0-9, - and _, at most 64 of them, and is not `drawn`".to_string()])
            } else {
                folder.open()
            };
            match opened {
                Ok(spec) => {
                    let name = spec.name.get(lang).or_else(|| spec.name.get("en")).cloned().unwrap_or_else(|| id.clone());
                    (spec.order, Entry { preview: folder.preview(&spec), id, name, own, wrong: Vec::new() })
                }
                Err(wrong) => (i32::MAX, Entry { name: id.clone(), id, own, preview: None, wrong }),
            }
        })
        .collect();
    // (the sort is stable: equal ones stay by their ids)
    found.sort_by_key(|(order, entry)| (entry.own, *order));
    found.into_iter().map(|(_, entry)| entry).collect()
}

// ---------------------------------------------------------------------------------------------------------------------
// movement
// ---------------------------------------------------------------------------------------------------------------------

/// How a picture moves: so many frames, each of them so long.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moves { pub frames: usize, pub ms: u32 }

/// The frame of a picture that moves now, told by its item's ticks. A movement begins at its first frame every time it starts
/// (owner 26.12).
#[derive(Debug, Default)]
pub struct Motion {
    moves: Option<Moves>,
    /// the step of the clock (whole periods of the movement) the first frame stands on
    began: Option<i64>,
    frame: usize,
}

impl Motion {
    /// What moves from now on (`None`: nothing does). True: another frame is seen than before.
    pub fn set(&mut self, moves: Option<Moves>) -> bool {
        if self.moves == moves {
            return false;
        }
        (self.moves, self.began) = (moves, None);
        std::mem::take(&mut self.frame) != 0
    }

    pub fn frame(&self) -> usize { self.frame }

    /// How often it wants [`Self::tick`]; `None`: nothing moves, nothing is drawn again.
    pub fn period_ms(&self) -> Option<u32> { self.moves.map(|m| m.ms) }

    /// True: another frame is seen now.
    pub fn tick(&mut self, now_ms: i64) -> bool {
        let Some(Moves { frames, ms }) = self.moves else { return false };
        // The ticks come on the clock's grid of the period, each a few ms after its time and never by the same amount. Frames are
        // counted in whole steps of that grid: counted from the instant of the first tick, a tick that came sooner after its time
        // than the first one fell short of a period, its frame stood for two ticks and the next one was skipped (a turning
        // picture jerked, owner 26.12).
        let step = now_ms.div_euclid(i64::from(ms));
        // the first tick comes one period after the start: the second frame is due then
        let began = *self.began.get_or_insert(step - 1);
        let frame = (step - began).rem_euclid(frames as i64) as usize;
        std::mem::replace(&mut self.frame, frame) != frame
    }
}

/// The pictures of one state: a single one, or the frames it moves through.
pub struct Reel { frames: Vec<Pixmap>, ms: u32 }

impl Reel {
    fn of(folder: &Folder, spec: &Spec, state: &str) -> Result<Option<Reel>, String> {
        Ok(folder.free_state(spec, state)?.map(|frames| Reel { frames, ms: spec.animate.get(state).map_or(0, |a| a.ms) }))
    }

    #[cfg(test)]
    pub(crate) fn plain(frames: Vec<Pixmap>, ms: u32) -> Reel { Reel { frames, ms } }

    pub fn at(&self, frame: usize) -> &Pixmap { &self.frames[frame % self.frames.len()] }

    pub fn frames(&self) -> &[Pixmap] { &self.frames }

    pub fn moves(&self) -> Option<Moves> {
        (self.frames.len() > 1).then_some(Moves { frames: self.frames.len(), ms: self.ms })
    }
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
    /// the wired connection, no level at all
    Cable(Wire),
    /// nothing is known, or there is nothing to show
    None,
}

/// What the wired connection tells about the internet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wire { Good, Slow, Bad, Down }

/// A picture that fills with a level.
pub struct LevelArt {
    how: How,
    pub number: Number,
    height: f64,
    /// `fill` and `bands`: the frames of the picture (one, when it does not move); `steps` and `tiers`: all levels
    pictures: Vec<Pixmap>,
    /// `fill`: what is seen above the level, one for all frames or one for each
    empty: Vec<Pixmap>,
    /// how the main picture moves, and whether it does so without the pointer
    moves: Option<Moves>,
    always: bool,
    charging: Option<Reel>,
    bolt: Option<Bolt>,
    mute: Option<Pixmap>,
    pub mic: Option<[Pixmap; 2]>,
    /// a program records now
    pub mic_live: Option<Reel>,
    cable: Option<Pixmap>,
    cable_gem: Option<Pixmap>,
    cable_down: Option<Reel>,
    pub cable_number: Option<(f64, f64)>,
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

/// Which of `n` pictures stands for a level, counted from 1. (What `LevelArt::seen` made of a level, `k / n`, is `k` again.)
fn picture_of(level: f64, n: usize) -> usize {
    ((level * n as f64 - 1e-9).ceil() as usize).clamp(1, n)
}

impl LevelArt {
    fn load(folder: &Folder, spec: &Spec) -> Result<LevelArt, String> {
        let maybe = |name: &str| folder.has(name).then(|| folder.picture(name)).transpose();
        let pictures = match spec.how {
            How::Steps | How::Tiers => folder.levels().iter().map(|n| folder.picture(n)).collect::<Result<Vec<_>, _>>()?,
            _ => folder.state(spec, "full")?,
        };
        let mut art = LevelArt::of(spec, pictures, maybe("empty.png")?)?;
        art.charging = Reel::of(folder, spec, "charging")?;
        art.mute = maybe("mute.png")?;
        art.mic = maybe("mic.png")?.zip(maybe("mic-mute.png")?).map(|(a, b)| [a, b]);
        art.mic_live = Reel::of(folder, spec, "mic-live")?;
        art.cable = maybe("cable.png")?;
        art.cable_gem = maybe("cable-gem.png")?;
        art.cable_down = Reel::of(folder, spec, "cable-down")?;
        art.cable_number = spec.cable_number.map(|[x, y]| (x, y));
        art.bolt = maybe("bolt.png")?.map(|picture| Bolt { ink: ink(&picture), height: spec.bolt_height.unwrap_or(spec.height), picture });
        Ok(art)
    }

    fn of(spec: &Spec, pictures: Vec<Pixmap>, empty: Option<Pixmap>) -> Result<LevelArt, String> {
        let first = pictures.first().ok_or("no picture")?;
        // (the level of a picture that moves stands still: it counts in the rows any frame reaches)
        let ink = pictures.iter().map(ink).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))).unwrap_or((0.0, 1.0));
        let mut lights: Vec<f64> = first.data().as_chunks::<4>().0.iter().filter(|p| p[3] > 128).map(light).collect();
        lights.sort_by(f64::total_cmp);
        let bright = lights.get(lights.len() * 97 / 100).copied().unwrap_or(1.0).max(0.05);
        let empty = match (spec.how, empty) {
            (How::Fill, Some(empty)) => vec![empty],
            (How::Fill, None) => pictures.iter().map(unlit).collect(),
            _ => Vec::new(),
        };
        let animate = spec.animate.get("full");
        Ok(LevelArt {
            how: spec.how,
            number: spec.number.unwrap_or_default(),
            height: spec.height,
            moves: animate.map(|a| Moves { frames: pictures.len(), ms: a.ms }),
            always: animate.is_some_and(|a| a.when == Some(When::Always)),
            pictures,
            empty,
            charging: None,
            bolt: None,
            mute: None,
            mic: None,
            mic_live: None,
            cable: None,
            cable_gem: None,
            cable_down: None,
            cable_number: None,
            halves: spec.halves.unwrap_or(true),
            ink,
            bright,
        })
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

    /// [`Self::plain`] with a one-coloured picture for the wired connection, 10 × 20 px.
    #[cfg(test)]
    pub(crate) fn plain_with_cable(json: &str, rgb: [u8; 3], cable: [u8; 3]) -> Rc<LevelArt> {
        let mut art = LevelArt::plain_one(json, rgb, Some(cable));
        art.cable = art.bolt.take().map(|b| b.picture);
        Rc::new(art)
    }

    #[cfg(test)]
    fn plain_one(json: &str, rgb: [u8; 3], bolt: Option<[u8; 3]>) -> LevelArt {
        let one = |rgb: [u8; 3], w: u32| {
            let mut p = Pixmap::new(w, 20).expect("pixmap");
            p.data_mut().as_chunks_mut::<4>().0.fill([rgb[0], rgb[1], rgb[2], 255]);
            p
        };
        let spec: Spec = serde_json::from_str(json).expect("icon.json");
        let mut art = LevelArt::of(&spec, vec![one(rgb, 20)], Some(one([30, 30, 30], 20))).expect("picture");
        art.mute = Some(one([255, 255, 255], 20));
        art.bolt = bolt.map(|rgb| Bolt { ink: (0.0, 1.0), height: spec.bolt_height.unwrap_or(spec.height), picture: one(rgb, 8) });
        art
    }

    /// Its place on the bar, reference px.
    pub fn natural(&self) -> Picture {
        let p = &self.pictures[0];
        Picture { w: (self.height * f64::from(p.width()) / f64::from(p.height())).round(), h: self.height, svg: true }
    }

    /// The place of its picture for the wired connection, reference px (`None`: it has none).
    pub fn cable(&self) -> Option<Picture> {
        let p = self.cable.as_ref()?;
        Some(Picture { w: (self.height * f64::from(p.width()) / f64::from(p.height())).round(), h: self.height, svg: true })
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
        let step = |v: f64| match self.how {
            How::Fill | How::Tiers => (v.clamp(0.0, 1.0) * 100.0).round() / 100.0,
            How::Steps => picture_of(v, self.pictures.len()) as f64 / self.pictures.len() as f64,
            _ => quarters(v),
        };
        match show {
            Show::Level(v) => Show::Level(step(v)),
            Show::Halves(a, b) => Show::Halves(step(a), step(b)),
            Show::Charging(v) => Show::Charging(step(v)),
            other => other,
        }
    }

    /// How the picture moves while it shows this (`None`: it stands). `hover`: the pointer is over the item.
    pub fn moves(&self, show: Show, hover: bool) -> Option<Moves> {
        match (show, &self.charging) {
            (Show::Charging(_), Some(charging)) => charging.moves(),
            (Show::Cable(Wire::Down), _) => self.cable_down.as_ref().and_then(Reel::moves),
            (Show::Level(_) | Show::Halves(..) | Show::Charging(_), _) => self.moves.filter(|_| hover || self.always),
            (Show::Muted | Show::Cable(_) | Show::None, _) => None,
        }
    }

    /// The picture at `w` × `h` device px. `frame`: the one that [`Motion`] tells for [`Self::moves`].
    pub fn drawn(&self, show: Show, frame: usize, colours: &GpuColors, w: u32, h: u32) -> Option<Pixmap> {
        match (self.seen(show), &self.mute, &self.charging) {
            (Show::Muted, Some(mute), _) => sized(mute, w, h),
            (Show::Cable(wire), ..) => {
                let cable = self.cable.as_ref()?;
                match wire {
                    Wire::Good => sized(cable, w, h),
                    Wire::Slow | Wire::Bad => {
                        let base = sized(cable, w, h)?;
                        let Some(gem) = &self.cable_gem else { return Some(base) };
                        let Rgb(r, g, b) = colours.bands[if wire == Wire::Slow { 1 } else { 0 }];
                        let gem = tinted(&sized(gem, w, h)?, [r, g, b]);
                        under(&gem, &base, (0, 0))
                    }
                    Wire::Down => match &self.cable_down {
                        Some(down) => sized(down.at(frame), w, h),
                        None => Some(unlit(&sized(cable, w, h)?)),
                    },
                }
            }
            (Show::Charging(_), _, Some(charging)) => sized(charging.at(frame), w, h),
            (Show::Level(v) | Show::Charging(v), ..) => self.at(v, frame, colours, w, h),
            (Show::Muted | Show::None, ..) => self.at(0.0, 0, colours, w, h),
            (Show::Halves(a, b), ..) => {
                let (mut out, right) = (self.at(a, frame, colours, w, h)?, self.at(b, frame, colours, w, h)?);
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

    fn at(&self, level: f64, frame: usize, colours: &GpuColors, w: u32, h: u32) -> Option<Pixmap> {
        // the first row of the level, counted in the inked part
        let (top, bottom) = (self.ink.0 * f64::from(h), self.ink.1 * f64::from(h));
        let row_of = |v: f64| (bottom - (bottom - top) * v.clamp(0.0, 1.0)).round() as usize;
        match self.how {
            How::Steps => {
                let n = self.pictures.len();
                sized(&self.pictures[picture_of(level, n) - 1], w, h)
            }
            How::Fill => {
                let of = |all: &[Pixmap]| sized(&all[frame % all.len()], w, h);
                let (full, mut out) = (of(&self.pictures)?, of(&self.empty)?);
                let from = if level >= 1.0 { 0 } else { row_of(level) * w as usize * 4 };
                out.data_mut()[from..].copy_from_slice(&full.data()[from..]);
                Some(out)
            }
            How::Tiers => {
                let n = self.pictures.len();
                let full = sized(&self.pictures[picture_of(level, n) - 1], w, h)?;
                // (the part that waits is the same whichever colour the level has)
                let mut out = unlit_deep(&sized(&self.pictures[0], w, h)?);
                let from = if level >= 1.0 { 0 } else { row_of(level) * w as usize * 4 };
                out.data_mut()[from..].copy_from_slice(&full.data()[from..]);
                Some(out)
            }
            _ => {
                let mut out = sized(&self.pictures[frame % self.pictures.len()], w, h)?;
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

/// The power button at rest and under the pointer.
pub struct ButtonArt {
    pub rest: Pixmap,
    pub lit: Reel,
}

fn code_art(folder: &Folder, spec: &Spec) -> Result<CodeArt, String> {
    if spec.how == How::Glass {
        return folder.picture("window.png").map(CodeArt::Glass);
    }
    let [en, ru, ua] = super::layout::NAMES.map(|n| folder.picture(&format!("{n}.png")));
    Ok(CodeArt::Codes { pictures: [en?, ru?, ua?], letters: spec.letters.unwrap_or(false), height: spec.height })
}

fn button_art(folder: &Folder, spec: &Spec) -> Result<ButtonArt, String> {
    // (`open` has refused a set without a state its item needs: a set without `lit` shows `rest` under the pointer too)
    let lit = match Reel::of(folder, spec, "lit")? {
        Some(lit) => lit,
        None => Reel::of(folder, spec, "rest")?.ok_or("rest.png: not there")?,
    };
    Ok(ButtonArt { rest: folder.picture("rest.png")?, lit })
}

/// The chosen pictures of all items.
#[derive(Clone, Default)]
pub struct BarArt {
    levels: BTreeMap<&'static str, Rc<LevelArt>>,
    /// the silhouette of the GPU item
    pub mask: Option<GpuMask>,
    pub codes: Option<Rc<CodeArt>>,
    buttons: BTreeMap<&'static str, Rc<ButtonArt>>,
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
        let spec = folder.open().map_err(|wrong| wrong.join("; "))?;
        match (kind, spec.how) {
            ("layout", How::Glass | How::Codes) => self.codes = Some(Rc::new(code_art(folder, &spec)?)),
            ("apple" | "power", How::Button) => {
                self.buttons.insert(kind, Rc::new(button_art(folder, &spec)?));
            }
            ("gpu", How::Mask) => self.mask = Some(GpuMask::from_png(&folder.read("full.png")?).ok_or("full.png: no picture")?),
            ("battery" | "wifi" | "cpu" | "memory" | "gpu" | "audio", How::Fill | How::Bands | How::Steps | How::Tiers) => {
                self.levels.insert(kind, Rc::new(LevelArt::load(folder, &spec)?));
            }
            // (`open` has refused every look the item does not have)
            (_, how) => return Err(format!("`{}` is not for this item", how.word())),
        }
        Ok(())
    }

    pub fn button(&self, kind: &str) -> Option<&ButtonArt> {
        self.buttons.get(kind).map(Rc::as_ref)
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
            // (what every set has to say; a test of just that writes the file itself)
            std::fs::write(folder.join("icon.json"), json.replacen('{', &format!("{{\"for\":\"{kind}\","), 1)).expect("json");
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
        let lit = |v: f64| { let p = flask.drawn(Show::Level(v), 0, &COLOURS, 10, 20).expect("p"); (0..20).filter(|y| row(&p, *y)[0] == 200).count() };
        assert_eq!([0.0, 0.05, 0.5, 1.0, 7.0].map(lit), [0, 1, 10, 20, 20]);
        assert_eq!(row(&flask.drawn(Show::Level(0.5), 0, &COLOURS, 10, 20).expect("p"), 19), [200, 0, 0], "the liquid is at the bottom");
        assert_eq!((flask.natural().w, flask.natural().h), (26.0, 52.5));

        shelf.put("cpu", "brain", r#"{"how":"bands"}"#, &[("full.png", plain(10, 20, [180, 180, 180, 255]))]);
        let brain = shelf.level("cpu", "brain");
        let at = |v: f64| { let p = brain.drawn(Show::Level(v), 0, &COLOURS, 10, 20).expect("p"); [18, 13, 8, 2].map(|y| row(&p, y)) };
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
        let at = |v: f64| { let p = witch.drawn(Show::Level(v), 0, &COLOURS, 10, 20).expect("p"); [19, 12, 7, 0].map(|y| row(&p, y)) };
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
        let p = shelf.level("gpu", "shield").drawn(Show::Halves(1.0, 0.0), 0, &COLOURS, 52, 20).expect("p");
        let px = |x: usize| p.pixels()[x];
        assert_eq!((px(5).red(), px(25).alpha()), (200, 0));
        assert!(px(45).red() < 40);
    }

    #[test]
    fn every_picture_of_the_steps_has_its_own_part_of_the_level() {
        for n in 2..=16u8 {
            let shelf = Shelf::new();
            let names: Vec<_> = (1..=n).map(|k| format!("{k}.png")).collect();
            let pictures: Vec<_> = names.iter().zip(1..).map(|(name, k)| (name.as_str(), plain(8, 8, [k * 10, 0, 0, 255]))).collect();
            shelf.put("gpu", "portals", r#"{"how":"steps"}"#, &pictures);
            let art = shelf.level("gpu", "portals");
            let left = |show| row(&art.drawn(show, 0, &COLOURS, 8, 8).expect("p"), 4)[0] / 10;
            for k in 1..=n {
                let middle = (f64::from(k) - 0.5) / f64::from(n);
                assert_eq!((left(Show::Level(middle)), left(Show::Halves(middle, 1.0))), (k, k), "picture {k} of {n}");
                assert_eq!(left(Show::Level(f64::from(k) / f64::from(n))), k, "the end of part {k} of {n}");
            }
            assert_eq!(left(Show::Level(0.0)), 1);
        }
    }

    #[test]
    fn steps_charging_and_mute_have_their_own_pictures() {
        let shelf = Shelf::new();
        let pictures = [("1.png", 1), ("2.png", 2), ("3.png", 3), ("charging.png", 4)].map(|(n, v)| (n, plain(8, 8, [v * 10, 0, 0, 255])));
        shelf.put("battery", "bottle", r#"{"how":"steps"}"#, &pictures);
        let art = shelf.level("battery", "bottle");
        let shown = |s: Show| row(&art.drawn(s, 0, &COLOURS, 8, 8).expect("p"), 0)[0] / 10;
        assert_eq!([0.0, 0.2, 0.5, 0.9, 1.0].map(|v| shown(Show::Level(v))), [1, 1, 2, 3, 3]);
        assert_eq!((shown(Show::Charging(0.1)), shown(Show::None)), (4, 1));
        assert!(art.has_charging() && !art.has_mute());
        shelf.put("audio", "bottle", r#"{"how":"steps"}"#, &[("1.png", 1), ("2.png", 2), ("mute.png", 5)].map(|(n, v)| (n, plain(8, 8, [v * 10, 0, 0, 255]))));
        let art = shelf.level("audio", "bottle");
        assert!(art.has_mute());
        assert_eq!(row(&art.drawn(Show::Muted, 0, &COLOURS, 8, 8).expect("p"), 0)[0], 50);
    }

    // owner 26.12: the panel decides by what the set says whether a picture moves
    #[test]
    fn a_picture_moves_when_its_set_says_so() {
        let shelf = Shelf::new();
        let frames = |of: &'static [&'static str]| of.iter().zip(1u8..).map(|(n, v)| (*n, plain(8, 8, [v * 20, 0, 0, 255]))).collect::<Vec<_>>();
        let level = Show::Level(1.0);
        shelf.put("cpu", "fire", r#"{"how":"fill","animate":{"full":{"frames":3,"ms":100}}}"#, &frames(&["full-1.png", "full-2.png", "full-3.png"]));
        let fire = shelf.level("cpu", "fire");
        let three = Some(Moves { frames: 3, ms: 100 });
        assert_eq!((fire.moves(level, false), fire.moves(level, true), fire.moves(Show::None, true)), (None, three, None), "without a word about it: under the pointer");
        let red = |art: &LevelArt, show: Show, frame: usize| row(&art.drawn(show, frame, &COLOURS, 8, 8).expect("p"), 7)[0];
        assert_eq!([0, 1, 2, 3].map(|n| red(&fire, level, n)), [20, 40, 60, 20]);
        shelf.put("cpu", "hell", r#"{"how":"bands","animate":{"full":{"frames":2,"ms":100,"when":"always"}}}"#, &frames(&["full-1.png", "full-2.png"]));
        assert_eq!(shelf.level("cpu", "hell").moves(level, false), Some(Moves { frames: 2, ms: 100 }));
        // a state moves as long as it lasts
        shelf.put("battery", "healer", r#"{"how":"fill","animate":{"charging":{"frames":2,"ms":200}}}"#, &frames(&["full.png", "charging-1.png", "charging-2.png"]));
        let healer = shelf.level("battery", "healer");
        let charging = Show::Charging(0.5);
        assert_eq!((healer.moves(level, true), healer.moves(charging, false)), (None, Some(Moves { frames: 2, ms: 200 })));
        assert_eq!([0, 1].map(|n| red(&healer, charging, n)), [40, 60]);
    }

    // owner 26.12: a picture of the game for the wired connection
    #[test]
    fn the_wired_connection_has_a_picture_of_its_own_width() {
        let shelf = Shelf::new();
        let vessel = ("full.png", plain(20, 20, [0, 0, 200, 255]));
        shelf.put("wifi", "mana", r#"{"how":"fill","height":60}"#, &[vessel.clone(), ("cable.png", plain(10, 40, [200, 0, 0, 255]))]);
        let mana = shelf.level("wifi", "mana");
        assert_eq!((mana.natural().w, mana.cable().map(|p| (p.w, p.h))), (60.0, Some((15.0, 60.0))));
        assert_eq!(row(&mana.drawn(Show::Cable(Wire::Good), 0, &COLOURS, 15, 60).expect("p"), 0), [200, 0, 0], "whole: it is no level");
        shelf.put("wifi", "plain", r#"{"how":"fill"}"#, &[vessel]);
        assert!(shelf.level("wifi", "plain").cable().is_none());
    }

    #[test]
    fn the_cable_gem_tells_ping_and_the_down_picture_moves() {
        let shelf = Shelf::new();
        let mut gem = plain(4, 4, [0, 0, 0, 0]);
        gem.data_mut().as_chunks_mut::<4>().0[5] = [158, 158, 158, 255];
        shelf.put("wifi", "staff", r#"{"how":"fill","cable_number":[0.3,0.8],"animate":{"cable-down":{"frames":2,"ms":500}}}"#, &[
            ("full.png", plain(8, 8, [0, 0, 200, 255])),
            ("cable.png", plain(4, 4, [200, 0, 0, 255])),
            ("cable-gem.png", gem),
            ("cable-down-1.png", plain(4, 4, [10, 20, 30, 255])),
            ("cable-down-2.png", plain(4, 4, [40, 50, 60, 255])),
        ]);
        let art = shelf.level("wifi", "staff");
        let shown = |wire, frame| art.drawn(Show::Cable(wire), frame, &COLOURS, 4, 4).expect("cable");
        let colour = |p: &Pixmap, at: usize| p.data().as_chunks::<4>().0[at][..3].to_vec();
        let good = shown(Wire::Good, 0);
        assert_eq!(colour(&good, 5), [200, 0, 0]);
        assert_eq!(colour(&shown(Wire::Slow, 0), 5), [0, 200, 0]);
        assert_eq!(colour(&shown(Wire::Bad, 0), 5), [0, 0, 200]);
        for wire in [Wire::Slow, Wire::Bad] {
            assert_eq!(colour(&shown(wire, 0), 0), [200, 0, 0]);
        }
        assert_eq!(colour(&shown(Wire::Down, 0), 0), [10, 20, 30]);
        assert_eq!(colour(&shown(Wire::Down, 1), 0), [40, 50, 60]);
        assert_eq!(art.moves(Show::Cable(Wire::Down), false), Some(Moves { frames: 2, ms: 500 }));
        for wire in [Wire::Good, Wire::Slow, Wire::Bad] {
            assert_eq!(art.moves(Show::Cable(wire), true), None);
        }
        assert_eq!(art.cable_number, Some((0.3, 0.8)));

        shelf.put("wifi", "still", r#"{"how":"fill"}"#, &[
            ("full.png", plain(8, 8, [0, 0, 200, 255])),
            ("cable.png", plain(4, 4, [200, 0, 0, 255])),
        ]);
        let still = shelf.level("wifi", "still");
        let down = still.drawn(Show::Cable(Wire::Down), 0, &COLOURS, 4, 4).expect("dark cable");
        let px = colour(&down, 0);
        assert!(px[0] == px[1] && px[1] == px[2] && px != colour(&good, 0));
        assert_eq!(still.moves(Show::Cable(Wire::Down), false), None);
    }

    #[test]
    fn a_movement_begins_at_its_first_frame_and_goes_by_the_clock() {
        let mut motion = Motion::default();
        let moves = Some(Moves { frames: 3, ms: 100 });
        assert_eq!((motion.tick(5), motion.period_ms(), motion.set(moves)), (false, None, false));
        assert_eq!(motion.period_ms(), Some(100));
        // the first tick, 9 ms after its time
        assert!(motion.tick(1009) && motion.frame() == 1);
        // the clock of another item ticks in between
        assert!(!motion.tick(1058) && motion.tick(1108) && motion.frame() == 2);
        assert!(!motion.set(moves) && motion.frame() == 2, "the same movement goes on");
        assert!(motion.set(None) && motion.frame() == 0, "it ends: the first frame is seen again");
        assert!(!motion.tick(1200) && !motion.set(moves) && motion.frame() == 0);
    }

    #[test]
    fn every_tick_of_the_clock_is_one_frame_however_late_each_one_comes() {
        let mut motion = Motion::default();
        motion.set(Some(Moves { frames: 8, ms: 80 }));
        // the timer fires 8 ms after each multiple of the period, then as late as the machine lets it: the first tick is the latest
        let late = [19, 8, 12, 9, 17, 8, 10, 15, 8, 11];
        let seen: Vec<usize> = late.iter().enumerate().map(|(i, late)| { motion.tick(4000 + 80 * i as i64 + late); motion.frame() }).collect();
        assert_eq!(seen, [1, 2, 3, 4, 5, 6, 7, 0, 1, 2], "no frame stands for two ticks and none is skipped");
    }

    #[test]
    fn a_choice_that_is_gone_or_not_for_the_item_is_the_drawn_icon() {
        let shelf = Shelf::new();
        let p = plain(4, 4, [9, 9, 9, 255]);
        shelf.put("layout", "glass", r#"{"how":"glass"}"#, &[("window.png", p.clone())]);
        shelf.put("layout", "wrong", r#"{"how":"fill"}"#, &[("full.png", p.clone())]);
        shelf.put("layout", "broken", "{", &[]);
        shelf.put("layout", "half", r#"{"how":"codes"}"#, &[("EN.png", p.clone())]);
        shelf.put("power", "star", r#"{"how":"button","animate":{"lit":{"frames":2}}}"#, &[("rest.png", p.clone()), ("lit-1.png", p.clone()), ("lit-2.png", p.clone())]);
        shelf.put("apple", "skull", r#"{"how":"button"}"#, &[("rest.png", p)]);
        assert!(shelf.load("layout", "glass").codes.is_some());
        for id in ["wrong", "broken", "half", "gone"] {
            assert!(shelf.load("layout", id).codes.is_none(), "{id}");
        }
        assert_eq!(shelf.load("power", "star").button("power").expect("star").lit.frames().len(), 2);
        assert!(shelf.load("power", DRAWN).button("power").is_none());
        // the apple's one picture is seen under the pointer too
        let skull = shelf.load("apple", "skull");
        assert_eq!(skull.button("apple").expect("skull").lit.frames().len(), 1);
        assert!(skull.button("power").is_none(), "a picture is worn by its own item");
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
        // (one without a preview shows its main picture; one that cannot be worn stands last and says why)
        let seen: Vec<_> = found.iter().map(|e| (e.id.as_str(), e.name.as_str(), e.preview.is_some(), e.wrong.is_empty())).collect();
        assert_eq!(seen, [("b", "Мозг", true, true), ("a", "Flames", true, true), ("broken", "broken", false, false), (DRAWN, DRAWN, false, false), ("own", "own", false, false)]);
        assert!(found.iter().all(|e| e.own));
        assert_eq!(found[4].wrong, ["full.png: not there (the whole picture, grey)"]);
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
        // the built-in ones stand before the person's own, whatever their numbers say
        shelf.put("layout", "mine", r#"{"how":"glass","order":-5}"#, &[("window.png", plain(4, 4, [9, 9, 9, 255]))]);
        let of = |own: bool| collection(shelf.0.path(), "layout", "en").iter().position(|e| e.own == own).expect("one");
        assert!(of(false) == 0 && of(true) > 0);
        // a person's folder of the same name takes the place of the built-in one
        shelf.put("layout", "glass", r#"{"how":"glass","name":{"en":"Mine"}}"#, &[("window.png", plain(4, 4, [9, 9, 9, 255]))]);
        assert_eq!(collection(shelf.0.path(), "layout", "en").iter().filter(|e| e.id == "glass").map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Mine"]);
    }

    /// The whole way of a set from its folder to the bar, for every item with a level: it stands at rest, moves under the pointer, and
    /// stands again at its first frame; the microphone moves while a program records.
    #[test]
    fn moving_sets_move_on_the_bar() {
        use super::super::{Feed, live::Live, scene::{Scene, SceneInputs, load_items}};
        use crate::data::{gpu, netq, proc, pulse, sysfs};
        const THEME: &str = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        const VENDOR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share");
        const LEVELS: [&str; 6] = ["battery", "wifi", "cpu", "memory", "gpu", "audio"];
        thread_local!(static HOME: std::cell::RefCell<PathBuf> = const { std::cell::RefCell::new(PathBuf::new()) });
        fn env(k: &str) -> Option<String> {
            let home = |rest: &str| HOME.with_borrow(|h| Some(h.join(rest).display().to_string()));
            match k {
                "HOME" => home(""),
                "XDG_CONFIG_HOME" => home("config"),
                "XDG_DATA_HOME" => home("data"),
                "SKY_DESKTOP_SHARE" => Some(format!("{VENDOR}/sky-desktop")),
                "SKY_FONT_DIR" => Some(format!("{VENDOR}/fonts")),
                _ => None,
            }
        }
        let scratch = crate::scratch::ScratchDir::new("bar-moves");
        HOME.set(scratch.path().to_path_buf());
        for kind in LEVELS {
            let folder = dir(&env).expect("share").join(kind).join("fire");
            std::fs::create_dir_all(&folder).expect("folder");
            let mic = if kind == "audio" { r#","mic-live":{"frames":2,"ms":100}"# } else { "" };
            std::fs::write(folder.join("icon.json"), format!(r#"{{"for":"{kind}","how":"fill","animate":{{"full":{{"frames":3,"ms":100}}{mic}}}}}"#)).expect("json");
            let mut names = vec!["full-1", "full-2", "full-3"];
            if kind == "audio" { names.extend(["mic", "mic-mute", "mic-live-1", "mic-live-2"]); }
            for (name, v) in names.into_iter().zip(1u8..) {
                plain(12, 12, [v * 30, 0, 0, 255]).save_png(folder.join(format!("{name}.png"))).expect("png");
            }
        }
        let panel = crate::settings::default_config_path(env);
        std::fs::create_dir_all(panel.parent().expect("folder")).expect("folder");
        let worn = LEVELS.map(|k| format!(r#"{{"kind":"{k}","visible":true,"gap":12,"picture":"fire"}}"#)).join(",");
        std::fs::write(&panel, format!(r#"{{"items":[{worn}]}}"#)).expect("panel.json");
        let (w, h) = (1400u32, 106u32);
        let items: Vec<_> = load_items(&env, THEME).into_iter().filter(|i| LEVELS.contains(&i.kind.as_str())).collect();
        let live = Live::load(env, THEME, "");
        let mut inputs = SceneInputs { items, palette: crate::theme::palette_from_json(THEME).expect("palette"), text: None, fire: Default::default(), fixed_time: None, live, build_output: None };
        let mut scene = Scene::build(&mut inputs, (w * 4 / 9, 47), (w, h), 2.25).expect("scene");
        let audio = pulse::AudioState { available: true, source_available: true, volume: 80, mic: 50, ..pulse::AudioState::unavailable() };
        for feed in [
            Feed::Battery(Ok(sysfs::Reading { pct: 80, status: "Discharging".into(), plugged: false, health: None, ac_signature: String::new() })),
            Feed::Audio(audio),
            Feed::Proc(proc::Sample { cpu: Some(80), memory: proc::Memory { pct: 80, used_mb: 1, total_mb: 2 } }),
            Feed::Gpu(gpu::Reading { level: 4, percent: Some(80.0), present: true, dgpu: gpu::Dgpu::None }),
            Feed::Net(Box::new(super::super::wifi::tests::frame(netq::Art::Fan { signal: Some(80), dbm: Some(-50) }))),
        ] {
            scene.feed(&feed, 600);
        }
        let painted = |scene: &mut Scene| { let mut bar = Pixmap::new(w, h).expect("bar"); scene.paint_all(&mut bar, 0.0); bar.data().to_vec() };
        let at_rest = painted(&mut scene);
        assert_eq!((scene.tick_period_ms(), scene.on_tick(1000).is_empty()), (None, true), "at rest nothing is drawn again");
        let mut moved = 0;
        for area in 0..LEVELS.len() + 6 {
            scene.set_hover(area, true);
            if let Some(period) = scene.tick_period_ms() {
                moved += 1;
                assert_eq!(period, 100, "area {area}");
                assert!(!scene.on_tick(2000).is_empty(), "area {area}: the second frame");
                let second = painted(&mut scene);
                assert_ne!(second, at_rest, "area {area}");
                assert!(!scene.on_tick(2100).is_empty() && painted(&mut scene) != second, "area {area}: the third frame");
            }
            scene.set_hover(area, false);
            assert!(scene.tick_period_ms().is_none() && painted(&mut scene) == at_rest, "area {area}: the first frame again");
        }
        assert_eq!(moved, LEVELS.len(), "every item with a level moved");
        // the microphone: as long as a program records, with the pointer anywhere
        scene.feed(&Feed::Audio(pulse::AudioState { recording: pulse::Recording::Yes, ..audio }), 600);
        let first = painted(&mut scene);
        assert!(first != at_rest && scene.tick_period_ms() == Some(100));
        assert!(!scene.on_tick(3000).is_empty() && painted(&mut scene) != first);
        scene.feed(&Feed::Audio(pulse::AudioState { recording: pulse::Recording::Yes, mic_muted: true, ..audio }), 600);
        assert_eq!(scene.tick_period_ms(), None, "a microphone that is off records nothing");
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
