//! Fixed sound-menu layout shared by painting and hit testing.
use crate::data::audio_menu::AudioMenuSnapshot;
use crate::data::pulse::AudioState;
use crate::data::strings::Strings;
use crate::items::audio::{AudioStyle, mic_group};
use std::collections::BTreeMap;
use crate::render::menu_icons::{Glyph, Slot};
use crate::wayland::kit::{Hint, R, RowIcon, inside};

use crate::wayland::kit::scale::{BUTTON, GAP, GROUP, OPTICAL, PAD, ROW, STATE_BUTTON};

pub const WIDTH: i32 = 440;
const WIDTH_F: f64 = WIDTH as f64;
/// The picture stands in the middle of its button at the row's start, the slider's box starts after the icon column.
pub const SLIDER_X: f64 = PAD + 28.0;
/// Between the number of a slider and the settings gear at the top right.
const GEAR_GAP: f64 = 8.0;
/// The slider's box ends where the number column ends; the number is in its last 40 px. Both sliders are as long as the one
/// beside the gear, so equal values stand under each other.
const SLIDER_END: f64 = WIDTH_F - PAD - BUTTON - GEAR_GAP;
/// The thumb's centre runs from `r.0 + SLIDER_LEFT` over `r.2 - SLIDER_TRAVEL_LESS` (the kit's slider, the power menu's too).
pub use crate::wayland::kit::{SLIDER_LEFT, SLIDER_TRAVEL_LESS};
/// The trough starts this far inside the slider's box; the device field starts under the trough, where it starts.
pub const TROUGH_INSET: f64 = crate::wayland::kit::scale::TROUGH_INSET;
const FIELD_X: f64 = SLIDER_X + TROUGH_INSET;
/// A volume row, the device field under it, and the whole group of the two.
const FIELD_Y: f64 = BUTTON + GAP;
const GROUP_HEIGHT: f64 = FIELD_Y + BUTTON;
/// Between the output's group and the microphone's.
const GROUPS_GAP: f64 = 12.0;
const OUTPUT_Y: f64 = PAD;
pub const MIC_Y: f64 = OUTPUT_Y + GROUP_HEIGHT + GROUPS_GAP;
/// The row of picture buttons, in the four columns of the battery menu.
const BUTTONS_Y: f64 = MIC_Y + GROUP_HEIGHT + GROUP;
const BUTTONS_GAP: f64 = 8.0;
const BUTTON_WIDTH: f64 = (WIDTH_F - 2.0 * PAD - 3.0 * BUTTONS_GAP) / 4.0;
/// The menu without an open list.
pub const HEIGHT: i32 = (BUTTONS_Y + STATE_BUTTON + PAD) as i32;
fn button_box(column: usize) -> R { (PAD + column as f64 * (BUTTON_WIDTH + BUTTONS_GAP), BUTTONS_Y, BUTTON_WIDTH, STATE_BUTTON) }
#[derive(Clone, Debug, PartialEq, Eq)]
/// `Mute`: the picture at the start of a volume row.
pub enum Hit { Slider(usize), Mute(usize), Combo(usize), Device(usize, usize), Keysound, Echo, Mixer, Gear }
#[derive(Clone, Debug)]
pub enum Draw { Picture(usize, Option<String>), Slider(u32, bool), Combo(String), Device(String, bool, bool),
    /// `refused`: what the switch asks for is not so, and the hint says it.
    Switch { on: bool, refused: bool, icon: RowIcon },
    Action(RowIcon), Gear }
#[derive(Clone, Debug)]
pub struct Item {
    pub rect: R,
    pub draw: Draw,
    pub hit: Option<Hit>,
    /// The control's name and its state, for a picture without words.
    pub hint: Option<(String, String)>,
}
pub struct Scene { pub items: Vec<Item>, pub focus: Vec<Hit>, pub height: i32, /** The open list of devices. */ pub list: Option<R> }
impl Scene {
    pub fn hit(&self, pos: (f64, f64)) -> Option<Hit> { self.items.iter().rev().find(|i| i.hit.is_some() && inside(i.rect, pos)).and_then(|i| i.hit.clone()) }
    pub fn hint(&self, hit: &Hit) -> Option<Hint> {
        let item = self.items.iter().find(|i| i.hit.as_ref() == Some(hit))?;
        item.hint.clone().map(|(title, note)| Hint { rect: item.rect, title, note })
    }
    pub fn rect(&self, hit: &Hit) -> Option<R> { self.items.iter().find(|i| i.hit.as_ref() == Some(hit)).map(|i| i.rect) }
}
pub struct View<'a> { pub snapshot: &'a AudioMenuSnapshot, pub style: Option<&'a AudioStyle>, pub state: Option<AudioState>, pub dragging: Option<(usize, u32)>, pub combo: Option<(usize, usize, usize)>, pub icons: &'a BTreeMap<String, String>, /** The greatest height of the menu's window. */ pub limit: i32 }
pub const DEVICE_ROW_HEIGHT: f64 = ROW;
/// The most rows the list shows; more scroll.
const LIST_ROWS: usize = 6;
/// The menu grows (and scrolls on a low screen) to show this many rows of a list that has them.
const LIST_ROWS_LEAST: usize = 4;
/// The list's own padding around its rows, and the menu's edge under the list.
pub const LIST_PAD: f64 = 4.0;
const LIST_EDGE: f64 = 8.0;
/// The list of devices opens right under its field, as wide as the field and as high as its rows (`devices` of them, six at
/// most), over the rest of the menu; the menu grows with it as far as its window can (`limit`). Where not even four rows fit
/// under the field, the list takes up to four that the window can show at once, and the menu scrolls to it.
/// Returns the first row's y and how many rows are shown.
pub fn combo_layout(kind: usize, devices: usize, limit: i32) -> (f64, usize) {
    let y = (if kind == 0 { OUTPUT_Y } else { MIC_Y }) + FIELD_Y + BUTTON + GAP + LIST_PAD;
    let rows = |room: f64| (room / DEVICE_ROW_HEIGHT).max(0.0) as usize;
    let under = rows(f64::from(limit) - LIST_EDGE - LIST_PAD - y);
    let window = rows(f64::from(limit) - 2.0 * (PAD + LIST_PAD));
    (y, devices.min(LIST_ROWS).min(under.max(window.min(LIST_ROWS_LEAST))).max(1))
}
pub fn build(v: &View<'_>, s: &Strings) -> Scene {
    let mut items = Vec::new();
    let mut focus = Vec::new();
    let enabled = v.state.is_some_and(|a| a.available);
    for (i, y) in [(0, OUTPUT_Y), (1, MIC_Y)] {
        let active = if i == 0 { enabled } else { v.state.is_some_and(|a| a.source_available) };
        let value = v.dragging.filter(|(row, _)| *row == i).map(|(_, p)| p).or_else(|| v.state.map(|a| if i == 0 { a.volume } else { a.mic })).unwrap_or(0);
        let muted = v.state.is_some_and(|a| if i == 0 { a.muted } else { a.mic_muted });
        let svg = v.style.zip(v.state).map(|(style, state)| if i == 0 {
            style.speaker_svg(state.volume,state.muted,state.available,24)
        } else {
            format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 64 64\">{}</svg>",mic_group(style.colors(),state.recording,state.mic_muted,""))
        });
        let name = s.t(if i == 0 { "audio.output" } else { "audio.microphone" }).to_string();
        // the plate of the picture is a square button whose glyph stands at PAD
        items.push(Item { rect: (PAD - OPTICAL,y,BUTTON,BUTTON), draw: Draw::Picture(i,svg), hit: active.then_some(Hit::Mute(i)), hint: Some((name,state_note(!muted,s))) });
        items.push(Item { rect: (SLIDER_X,y,SLIDER_END - SLIDER_X,BUTTON), draw: Draw::Slider(value,muted), hit: active.then_some(Hit::Slider(i)), hint: None });
        focus.extend([Hit::Slider(i), Hit::Mute(i)]);
    }
    items.push(Item { rect: (WIDTH_F - PAD + OPTICAL - BUTTON,OUTPUT_Y,BUTTON,BUTTON), draw: Draw::Gear, hit: Some(Hit::Gear), hint: None });
    for (i, y, devices, default) in [
        (0,OUTPUT_Y,&v.snapshot.sinks,&v.snapshot.default_sink),
        (1,MIC_Y,&v.snapshot.sources,&v.snapshot.default_source),
    ] {
        let title = devices.iter().find(|d| &d.name == default).map(|d| d.description.as_str()).unwrap_or(default);
        items.push(Item { rect: (FIELD_X,y + FIELD_Y,WIDTH_F - PAD - FIELD_X,BUTTON), draw: Draw::Combo(title.to_string()), hit: Some(Hit::Combo(i)), hint: None });
    }
    focus.insert(2, Hit::Combo(0));
    focus.push(Hit::Combo(1));
    for (column,hit,key,on,refused,slot,auto) in [
        (0,Hit::Keysound,"audio.keysound",v.snapshot.keysound,false,Slot::KeySounds,Glyph::KeySounds),
        (1,Hit::Echo,"audio.echo",v.snapshot.echo_wanted,v.snapshot.echo_refused(),Slot::EchoCancel,Glyph::EchoCancel),
    ] {
        let icon = RowIcon { chosen: v.icons.get(&slot.key()).cloned(), auto, badge: None, off: false };
        let note = if refused { s.t1("net.status.error",s.t(key)) } else { state_note(on,s) };
        items.push(Item { rect: button_box(column), draw: Draw::Switch { on,refused,icon }, hit: Some(hit.clone()), hint: Some((s.t(key).to_string(),note)) });
        focus.push(hit);
    }
    let mixer = RowIcon { chosen: None, auto: Glyph::Mixer, badge: None, off: false };
    items.push(Item { rect: button_box(3), draw: Draw::Action(mixer), hit: Some(Hit::Mixer), hint: Some((s.t("audio.mixer").to_string(),String::new())) });
    focus.extend([Hit::Mixer,Hit::Gear]);
    let (mut height, mut list) = (HEIGHT, None);
    if let Some((kind, offset, selected)) = v.combo {
        let devices = if kind == 0 { &v.snapshot.sinks } else { &v.snapshot.sources };
        let current = if kind == 0 { &v.snapshot.default_sink } else { &v.snapshot.default_source };
        let (y, visible) = combo_layout(kind, devices.len(), v.limit);
        let frame = (FIELD_X,y - LIST_PAD,WIDTH_F - PAD - FIELD_X,visible as f64 * DEVICE_ROW_HEIGHT + 2.0 * LIST_PAD);
        height = height.max((frame.1 + frame.3 + LIST_EDGE) as i32);
        list = Some(frame);
        for (index, device) in devices.iter().enumerate().skip(offset).take(visible) {
            let row = index - offset;
            let plate = (FIELD_X + LIST_PAD,y + row as f64 * DEVICE_ROW_HEIGHT,WIDTH_F - PAD - FIELD_X - 2.0 * LIST_PAD,DEVICE_ROW_HEIGHT);
            items.push(Item { rect: plate, draw: Draw::Device(device.description.clone(),device.name == *current,index == selected), hit: Some(Hit::Device(kind,index)), hint: None });
        }
    }
    Scene { items, focus, height, list }
}
/// What a press of a switch would change: `on · click to turn off`.
fn state_note(on: bool, s: &Strings) -> String { s.t(if on { "power.hint.on" } else { "power.hint.off" }).to_string() }
