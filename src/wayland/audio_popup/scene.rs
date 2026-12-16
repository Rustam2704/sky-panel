//! Fixed sound-menu layout shared by painting and hit testing.
use crate::data::audio_menu::AudioMenuSnapshot;
use crate::data::pulse::AudioState;
use crate::data::strings::Strings;
use crate::items::audio::{AudioStyle, mic_group};
use crate::wayland::kit::{R, inside, row_plate};

use crate::wayland::kit::scale::{BUTTON, GAP, GROUP, ICON, PAD, ROW};

pub const WIDTH: i32 = 460;
const WIDTH_F: f64 = WIDTH as f64;
/// The mute button at the right of a volume row is a square button.
const SIDE: f64 = BUTTON;
/// The column of the row's picture (speaker, microphone): an icon and a gap, the same for both rows.
pub const PICTURE_COLUMN: f64 = ICON + 4.0;
/// The column of the number after the slider: wide enough for "100", the digits in their own cells.
pub const NUMBER_COLUMN: f64 = 28.0;
/// The trough starts and ends this far inside the slider's box; the thumb (22 px) runs from `SLIDER_LEFT` over `box - SLIDER_TRAVEL_LESS`.
pub const TROUGH_INSET: f64 = 11.0;
pub const SLIDER_LEFT: f64 = 15.0;
pub const SLIDER_TRAVEL_LESS: f64 = 30.0;
/// The number stands this far from the end of the trough.
const NUMBER_GAP: f64 = 12.0;
/// The slider starts after the picture column; the device field starts under the slider's trough, where it starts.
const SLIDER_X: f64 = PAD + PICTURE_COLUMN;
const FIELD_X: f64 = SLIDER_X + TROUGH_INSET;
/// The slider's box ends where the trough ends plus the thumb's overhang, so that the number is `NUMBER_GAP` from the trough.
const SLIDER_END: f64 = WIDTH_F - PAD - SIDE - GAP - NUMBER_COLUMN - NUMBER_GAP + TROUGH_INSET;
/// A volume row, the device field under it, and the whole group of the two.
const FIELD_Y: f64 = ROW + GAP;
const GROUP_HEIGHT: f64 = FIELD_Y + BUTTON;
/// Top of the groups: output, microphone, then the switches and the footer.
const OUTPUT_Y: f64 = PAD;
pub const MIC_Y: f64 = OUTPUT_Y + GROUP_HEIGHT + GROUP;
const SWITCH_Y: f64 = MIC_Y + GROUP_HEIGHT + GROUP;
const FOOTER_Y: f64 = SWITCH_Y + 2.0 * ROW + GAP + GROUP;
pub const HEIGHT: i32 = (FOOTER_Y + BUTTON + PAD) as i32;
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hit { Picture(usize), Slider(usize), Mute(usize), Combo(usize), Device(usize, usize), Keysound, Echo, Mixer, Gear }
#[derive(Clone, Debug)]
pub enum Draw { Picture(usize, Option<String>), Slider(u32, bool), Mute(usize, bool), Combo(String), Device(String, bool, bool), Switch(String, bool), Button(String), Gear }
#[derive(Clone, Debug)]
pub struct Item { pub rect: R, pub draw: Draw, pub hit: Option<Hit> }
pub struct Scene { pub items: Vec<Item>, pub focus: Vec<Hit> }
impl Scene {
    pub fn hit(&self, pos: (f64, f64)) -> Option<Hit> { self.items.iter().rev().find(|i| i.hit.is_some() && inside(i.rect, pos)).and_then(|i| i.hit.clone()) }
    pub fn rect(&self, hit: &Hit) -> Option<R> { self.items.iter().find(|i| i.hit.as_ref() == Some(hit)).map(|i| i.rect) }
}
pub struct View<'a> { pub snapshot: &'a AudioMenuSnapshot, pub style: Option<&'a AudioStyle>, pub state: Option<AudioState>, pub dragging: Option<(usize, u32)>, pub combo: Option<(usize, usize, usize)>, pub mixer_width: f64 }
pub const DEVICE_ROW_HEIGHT: f64 = ROW;
/// The list of devices opens right under its field, over everything below, the whole width of the menu, down to its lower edge: no
/// row of the menu shows half under it. Its rows are plates like the rows of the other menus (text at PAD).
pub fn combo_layout(kind: usize) -> (f64, usize) {
    let y = (if kind == 0 { OUTPUT_Y } else { MIC_Y }) + FIELD_Y + BUTTON + GAP;
    (y, ((f64::from(HEIGHT) - 8.0 - y) / DEVICE_ROW_HEIGHT) as usize)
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
        let button_y = y + (ROW - BUTTON) / 2.0;
        // the plate of the picture is a square button around its column (it reaches 4 px past the column, like the icon buttons)
        items.push(Item { rect: (PAD - 4.0,button_y,BUTTON,BUTTON), draw: Draw::Picture(i,svg), hit: active.then_some(Hit::Picture(i)) });
        items.push(Item { rect: (SLIDER_X,y,SLIDER_END - SLIDER_X,ROW), draw: Draw::Slider(value,muted), hit: active.then_some(Hit::Slider(i)) });
        items.push(Item { rect: (WIDTH_F - PAD - SIDE,button_y,SIDE,BUTTON), draw: Draw::Mute(i,muted), hit: active.then_some(Hit::Mute(i)) });
        focus.extend([Hit::Slider(i), Hit::Mute(i)]);
    }
    for (i, y, devices, default) in [
        (0,OUTPUT_Y,&v.snapshot.sinks,&v.snapshot.default_sink),
        (1,MIC_Y,&v.snapshot.sources,&v.snapshot.default_source),
    ] {
        let title = devices.iter().find(|d| &d.name == default).map(|d| d.description.as_str()).unwrap_or(default);
        items.push(Item { rect: (FIELD_X,y + FIELD_Y,WIDTH_F - PAD - FIELD_X,BUTTON), draw: Draw::Combo(title.to_string()), hit: Some(Hit::Combo(i)) });
    }
    focus.insert(2, Hit::Combo(0));
    focus.push(Hit::Combo(1));
    for (hit,y,key,on) in [(Hit::Keysound,SWITCH_Y,"audio.keysound",v.snapshot.keysound),(Hit::Echo,SWITCH_Y + ROW + GAP,"audio.echo",v.snapshot.echo)] {
        items.push(Item { rect: row_plate(WIDTH_F,y,ROW), draw: Draw::Switch(s.t(key).to_string(),on), hit: Some(hit.clone()) });
        focus.push(hit);
    }
    items.push(Item { rect: (PAD,FOOTER_Y,v.mixer_width,BUTTON), draw: Draw::Button(s.t("audio.mixer").to_string()), hit: Some(Hit::Mixer) });
    items.push(Item { rect: (WIDTH_F - PAD - BUTTON,FOOTER_Y,BUTTON,BUTTON), draw: Draw::Gear, hit: Some(Hit::Gear) });
    focus.extend([Hit::Mixer,Hit::Gear]);
    if let Some((kind, offset, selected)) = v.combo {
        let devices = if kind == 0 { &v.snapshot.sinks } else { &v.snapshot.sources };
        let current = if kind == 0 { &v.snapshot.default_sink } else { &v.snapshot.default_source };
        let (y, visible) = combo_layout(kind);
        for (index, device) in devices.iter().enumerate().skip(offset).take(visible) {
            let row = index - offset;
            items.push(Item { rect: row_plate(WIDTH_F,y + row as f64 * DEVICE_ROW_HEIGHT,DEVICE_ROW_HEIGHT), draw: Draw::Device(device.description.clone(),device.name == *current,index == selected), hit: Some(Hit::Device(kind,index)) });
        }
    }
    Scene { items, focus }
}
