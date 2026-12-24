//! Fixed sound-menu layout shared by painting and hit testing.
use crate::data::audio_menu::AudioMenuSnapshot;
use crate::data::pulse::AudioState;
use crate::data::strings::Strings;
use crate::items::audio::{AudioStyle, mic_group};
use std::collections::BTreeMap;
use crate::render::menu_icons::{Glyph, Slot};
use crate::wayland::kit::{R, RowIcon, inside, row_plate};

use crate::wayland::kit::scale::{BUTTON, GAP, GROUP, OPTICAL, PAD, ROW};

pub const WIDTH: i32 = 480;
const WIDTH_F: f64 = WIDTH as f64;
/// The mute button at the right of a volume row is a square icon button; the number column ends a gap before it.
const SIDE: f64 = BUTTON;
const MUTE_GAP: f64 = 8.0;
/// The picture's glyph stands at PAD (an icon is `ICON` wide), the slider's box starts after the icon column: the same x as the
/// brightness slider of the power menu, and with the same box length (that menu's width is this one's less 40).
pub const SLIDER_X: f64 = PAD + 28.0;
/// The slider's box ends where the number column ends: `width - PAD - mute button - gap`; the number is in its last 40 px.
const SLIDER_END: f64 = WIDTH_F - PAD - SIDE - MUTE_GAP;
/// The thumb's centre runs from `r.0 + SLIDER_LEFT` over `r.2 - SLIDER_TRAVEL_LESS` (the kit's slider, the power menu's too).
pub use crate::wayland::kit::{SLIDER_LEFT, SLIDER_TRAVEL_LESS};
/// The trough starts this far inside the slider's box; the device field starts under the trough, where it starts.
pub const TROUGH_INSET: f64 = crate::wayland::kit::scale::TROUGH_INSET;
const FIELD_X: f64 = SLIDER_X + TROUGH_INSET;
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
pub enum Draw { Picture(usize, Option<String>), Slider(u32, bool), Mute(usize, bool), Combo(String), Device(String, bool, bool),
    /// `refused`: what the switch asks for is not so, and the text says it.
    Switch { text: String, on: bool, refused: bool, icon: RowIcon },
    Button(String), Gear }
#[derive(Clone, Debug)]
pub struct Item { pub rect: R, pub draw: Draw, pub hit: Option<Hit> }
pub struct Scene { pub items: Vec<Item>, pub focus: Vec<Hit> }
impl Scene {
    pub fn hit(&self, pos: (f64, f64)) -> Option<Hit> { self.items.iter().rev().find(|i| i.hit.is_some() && inside(i.rect, pos)).and_then(|i| i.hit.clone()) }
    pub fn rect(&self, hit: &Hit) -> Option<R> { self.items.iter().find(|i| i.hit.as_ref() == Some(hit)).map(|i| i.rect) }
}
pub struct View<'a> { pub snapshot: &'a AudioMenuSnapshot, pub style: Option<&'a AudioStyle>, pub state: Option<AudioState>, pub dragging: Option<(usize, u32)>, pub combo: Option<(usize, usize, usize)>, pub mixer_width: f64, pub icons: &'a BTreeMap<String, String> }
pub const DEVICE_ROW_HEIGHT: f64 = ROW;
/// The most rows the list shows; more scroll.
const LIST_ROWS: usize = 6;
/// The list's own padding around its rows.
pub const LIST_PAD: f64 = 4.0;
/// The list of devices opens right under its field, as wide as the field and as high as its rows (`devices` of them, six at
/// most, fewer when the menu's lower edge is nearer), over the rest of the menu. Its rows are plates inside the list.
/// Returns the first row's y and how many rows are shown.
pub fn combo_layout(kind: usize, devices: usize) -> (f64, usize) {
    let y = (if kind == 0 { OUTPUT_Y } else { MIC_Y }) + FIELD_Y + BUTTON + GAP + LIST_PAD;
    let room = ((f64::from(HEIGHT) - 8.0 - LIST_PAD - y) / DEVICE_ROW_HEIGHT) as usize;
    (y, devices.min(LIST_ROWS).min(room).max(1))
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
        // the plate of the picture is a square button whose glyph stands at PAD; the mute button's glyph ends at width - PAD
        items.push(Item { rect: (PAD - OPTICAL,button_y,BUTTON,BUTTON), draw: Draw::Picture(i,svg), hit: active.then_some(Hit::Picture(i)) });
        items.push(Item { rect: (SLIDER_X,y,SLIDER_END - SLIDER_X,ROW), draw: Draw::Slider(value,muted), hit: active.then_some(Hit::Slider(i)) });
        items.push(Item { rect: (WIDTH_F - PAD + OPTICAL - SIDE,button_y,SIDE,BUTTON), draw: Draw::Mute(i,muted), hit: active.then_some(Hit::Mute(i)) });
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
    for (hit,y,key,on,refused,slot,auto) in [
        (Hit::Keysound,SWITCH_Y,"audio.keysound",v.snapshot.keysound,false,Slot::KeySounds,Glyph::KeySounds),
        (Hit::Echo,SWITCH_Y + ROW + GAP,"audio.echo",v.snapshot.echo_wanted,v.snapshot.echo_refused(),Slot::EchoCancel,Glyph::EchoCancel),
    ] {
        let text = if refused { s.t1("net.status.error",s.t(key)) } else { s.t(key).to_string() };
        let icon = RowIcon { chosen: v.icons.get(&slot.key()).cloned(), auto, badge: None, off: false };
        items.push(Item { rect: row_plate(WIDTH_F,y,ROW), draw: Draw::Switch { text,on,refused,icon }, hit: Some(hit.clone()) });
        focus.push(hit);
    }
    items.push(Item { rect: (PAD,FOOTER_Y,v.mixer_width,BUTTON), draw: Draw::Button(s.t("audio.mixer").to_string()), hit: Some(Hit::Mixer) });
    items.push(Item { rect: (WIDTH_F - PAD + OPTICAL - BUTTON,FOOTER_Y,BUTTON,BUTTON), draw: Draw::Gear, hit: Some(Hit::Gear) });
    focus.extend([Hit::Mixer,Hit::Gear]);
    if let Some((kind, offset, selected)) = v.combo {
        let devices = if kind == 0 { &v.snapshot.sinks } else { &v.snapshot.sources };
        let current = if kind == 0 { &v.snapshot.default_sink } else { &v.snapshot.default_source };
        let (y, visible) = combo_layout(kind, devices.len());
        for (index, device) in devices.iter().enumerate().skip(offset).take(visible) {
            let row = index - offset;
            let plate = (FIELD_X + LIST_PAD,y + row as f64 * DEVICE_ROW_HEIGHT,WIDTH_F - PAD - FIELD_X - 2.0 * LIST_PAD,DEVICE_ROW_HEIGHT);
            items.push(Item { rect: plate, draw: Draw::Device(device.description.clone(),device.name == *current,index == selected), hit: Some(Hit::Device(kind,index)) });
        }
    }
    Scene { items, focus }
}
