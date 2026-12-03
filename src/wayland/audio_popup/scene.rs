//! Fixed sound-menu layout shared by painting and hit testing.
use crate::data::audio_menu::AudioMenuSnapshot;
use crate::data::pulse::AudioState;
use crate::data::strings::Strings;
use crate::items::audio::{AudioStyle, mic_group};
use crate::wayland::kit::{R, inside};

pub const WIDTH: i32 = 689;
pub const HEIGHT: i32 = 390;
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hit { Picture(usize), Slider(usize), Mute(usize), Combo(usize), Device(usize, usize), Keysound, Echo, Mixer, Gear }
#[derive(Clone, Debug)]
pub enum Draw { Picture(usize, Option<String>), Slider(u32), Mute(bool, String), Label(String, f64), Combo(String), Device(String, bool, bool), Switch(String, bool), Button(String), Gear }
#[derive(Clone, Debug)]
pub struct Item { pub rect: R, pub draw: Draw, pub hit: Option<Hit> }
pub struct Scene { pub items: Vec<Item>, pub focus: Vec<Hit> }
impl Scene {
    pub fn hit(&self, pos: (f64, f64)) -> Option<Hit> { self.items.iter().rev().find(|i| i.hit.is_some() && inside(i.rect, pos)).and_then(|i| i.hit.clone()) }
    pub fn rect(&self, hit: &Hit) -> Option<R> { self.items.iter().find(|i| i.hit.as_ref() == Some(hit)).map(|i| i.rect) }
}
pub struct View<'a> { pub snapshot: &'a AudioMenuSnapshot, pub style: Option<&'a AudioStyle>, pub state: Option<AudioState>, pub dragging: Option<(usize, u32)>, pub combo: Option<(usize, usize, usize)> }
pub const DEVICE_ROW_HEIGHT: f64 = 34.0;
pub fn combo_layout(kind: usize) -> (f64, usize) {
    let y = if kind == 0 { 114.0 } else { 224.0 };
    (y, ((374.0 - y) / DEVICE_ROW_HEIGHT) as usize)
}
pub fn build(v: &View<'_>, s: &Strings) -> Scene {
    let mut items = Vec::new();
    let mut focus = Vec::new();
    let enabled = v.state.is_some_and(|a| a.available);
    for (i, y) in [(0, 16.0), (1, 126.0)] {
        let active = if i == 0 { enabled } else { v.state.is_some_and(|a| a.source_available) };
        let value = v.dragging.filter(|(row, _)| *row == i).map(|(_, p)| p).or_else(|| v.state.map(|a| if i == 0 { a.volume } else { a.mic })).unwrap_or(0);
        let muted = v.state.is_some_and(|a| if i == 0 { a.muted } else { a.mic_muted });
        let svg = v.style.zip(v.state).map(|(style, state)| if i == 0 {
            style.speaker_svg(state.volume,state.muted,state.available,48)
        } else {
            format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 64 64\">{}</svg>",mic_group(style.colors(),state.recording,state.mic_muted,""))
        });
        items.push(Item { rect: (16.0,y,91.0,48.0), draw: Draw::Picture(i,svg), hit: active.then_some(Hit::Picture(i)) });
        items.push(Item { rect: (121.0,y,480.0,48.0), draw: Draw::Slider(value), hit: active.then_some(Hit::Slider(i)) });
        items.push(Item { rect: (615.0,y,58.0,48.0), draw: Draw::Mute(muted,s.t("audio.mute").to_string()), hit: active.then_some(Hit::Mute(i)) });
        focus.extend([Hit::Slider(i), Hit::Mute(i)]);
    }
    for (i, y, key, devices, default) in [
        (0,76.0,"audio.output_device",&v.snapshot.sinks,&v.snapshot.default_sink),
        (1,186.0,"audio.input_device",&v.snapshot.sources,&v.snapshot.default_source),
    ] {
        items.push(Item { rect: (16.0,y,91.0,38.0), draw: Draw::Label(s.t(key).to_string(),9.0), hit: None });
        let title = devices.iter().find(|d| &d.name == default).map(|d| d.description.as_str()).unwrap_or(default);
        items.push(Item { rect: (121.0,y,552.0,38.0), draw: Draw::Combo(title.to_string()), hit: Some(Hit::Combo(i)) });
    }
    focus.insert(2, Hit::Combo(0));
    focus.push(Hit::Combo(1));
    for (hit,y,key,on) in [(Hit::Keysound,236.0,"audio.keysound",v.snapshot.keysound),(Hit::Echo,286.0,"audio.echo",v.snapshot.echo)] {
        items.push(Item { rect: (16.0,y,657.0,38.0), draw: Draw::Switch(s.t(key).to_string(),on), hit: Some(hit.clone()) });
        focus.push(hit);
    }
    items.push(Item { rect: (16.0,336.0,615.0,38.0), draw: Draw::Button(s.t("audio.mixer").to_string()), hit: Some(Hit::Mixer) });
    items.push(Item { rect: (639.0,336.0,34.0,38.0), draw: Draw::Gear, hit: Some(Hit::Gear) });
    focus.extend([Hit::Mixer,Hit::Gear]);
    if let Some((kind, offset, selected)) = v.combo {
        let devices = if kind == 0 { &v.snapshot.sinks } else { &v.snapshot.sources };
        let current = if kind == 0 { &v.snapshot.default_sink } else { &v.snapshot.default_source };
        let (y, visible) = combo_layout(kind);
        for (index, device) in devices.iter().enumerate().skip(offset).take(visible) {
            let row = index - offset;
            items.push(Item { rect: (121.0,y + row as f64 * DEVICE_ROW_HEIGHT,552.0,DEVICE_ROW_HEIGHT), draw: Draw::Device(device.description.clone(),device.name == *current,index == selected), hit: Some(Hit::Device(kind,index)) });
        }
    }
    Scene { items, focus }
}
