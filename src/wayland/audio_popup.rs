//! The panel's sound menu, with device facts from its worker and pictures from the panel audio feed.
use std::rc::Rc;
use std::sync::Arc;
use calloop::channel::{self, Channel};
use tiny_skia::Pixmap;
use super::input::{Button, Ev};
use super::drag::DragScroll;
use super::kit::{Hint, R};
use super::own_menu::{After, MenuBody, MenuKey, Refresh};
use super::surfaces::Ui;
use crate::notches::Notches;
use crate::data::audio_menu::{AudioCommand, AudioMenuHandle, AudioMenuSnapshot, SystemAudioBus};
use crate::data::pulse::{AudioState, MuteControl};
use crate::data::strings::Strings;
use crate::items::audio::AudioStyle;
use crate::log;
mod paint;
mod scene;
use scene::{Hit, Scene, View};

/// The value the owner left a slider at, shown until the sound server's picture catches up with it. The panel's copy of
/// the volume (`state`) is `pulse::BATCH` behind the server: without the hold a released slider jumped back to the value
/// from before the drag and then forward again. `settled` = the worker has executed the command and `value` is its own
/// reading of the server (`audio_menu::Settled`), no longer the asked value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Hold { row: usize, value: u32, settled: bool }

pub struct AudioMenu {
    handle: Option<AudioMenuHandle>, snapshot: AudioMenuSnapshot, strings: Strings,
    style: Option<Rc<AudioStyle>>, state: Option<AudioState>, dragging: Option<(usize,u32)>,
    hold: Option<Hold>, ack_base: u64,
    /// the global mute mode's control (the Pulse worker); kept here because the menu's worker starts at the first opening,
    /// later than the Pulse worker, and gets it then
    mute_control: Option<MuteControl>,
    combo: Option<(usize,usize,usize)>,
    combo_drag: Option<DragScroll>,
    /// what is left of a percent or a row the wheel has begun
    wheel: Notches,
    /// The greatest height of the menu's window (`MenuBody::set_limit`): an open device list fits in it.
    limit: i32,
    /// The audio item's chosen pictures of the switch rows by slot key, set by the application before each opening.
    pub(crate) icons: std::collections::BTreeMap<String, String>,
    hover: Option<Hit>, pressed: Option<Hit>, focus: Option<usize>,
    #[cfg(test)] sent: Vec<AudioCommand>,
}
impl Default for AudioMenu {
    fn default() -> Self { Self { handle: None, snapshot: AudioMenuSnapshot::default(), strings: Strings::english(), style: None, state: None, dragging: None, hold: None, ack_base: 0, mute_control: None, combo: None, combo_drag: None, wheel: Notches::default(), limit: i32::MAX, icons: std::collections::BTreeMap::new(), hover: None, pressed: None, focus: None, #[cfg(test)] sent: Vec::new() } }
}
impl AudioMenu {
    pub fn ensure_worker(&mut self, loop_handle: &calloop::LoopHandle<'static, super::app::App>) {
        if self.handle.is_some() { return; }
        self.strings = Strings::load(&|key| std::env::var(key).ok());
        let (tx, rx): (_, Channel<()>) = channel::channel();
        if let Err(e) = loop_handle.insert_source(rx, |event, _, app: &mut super::app::App| {
            if let channel::Event::Msg(()) = event { app.own_menu_woke(); }
        }) { log::error("audio-menu",&[("state","wake-failed"),("error",&e.to_string())]); return; }
        let handle = AudioMenuHandle::new(Arc::new(SystemAudioBus::new()),Box::new(move || { let _ = tx.send(()); }));
        if let Some(control) = &self.mute_control { handle.set_mute_control(control.clone()); }
        // a connection reported before there was a worker to tell
        if self.connection() != 0 { handle.connected(); }
        self.handle = Some(handle);
    }
    fn connection(&self) -> u64 { self.state.map_or(0, |s| s.connection) }
    pub fn set_mute_control(&mut self, control: MuteControl) {
        if let Some(handle) = &self.handle { handle.set_mute_control(control.clone()); }
        self.mute_control = Some(control);
    }
    pub fn set_state(&mut self, style: Option<Rc<AudioStyle>>, state: Option<AudioState>) -> bool {
        let changed = self.style != style || self.state != state;
        // A new connection to the sound server (before the device lists: the worker may load its module here).
        let connection = state.map_or(0, |s| s.connection);
        if connection != 0 && connection != self.connection() && let Some(handle) = &self.handle { handle.connected(); }
        // The subscription counts the server's device changes in its state (`AudioState::devices`): a new count is the
        // worker's cue to list the devices again.
        if state.map(|s| s.devices) != self.state.map(|s| s.devices) && let Some(handle) = &self.handle { handle.devices_changed(); }
        let before = self.hold.and_then(|h| self.state_value(h.row));
        self.style = style; self.state = state;
        // After the command has run, any move of the server's value is the server's word: the hold is over.
        if self.hold.is_some_and(|h| h.settled && self.state_value(h.row) != before) { self.hold = None; }
        self.follow();
        changed
    }
    fn scene(&self) -> Scene { scene::build(&View { snapshot: &self.snapshot, style: self.style.as_deref(), state: self.state, dragging: self.dragging.or(self.hold.map(|h| (h.row,h.value))), combo: self.combo, icons: &self.icons, limit: self.limit },&self.strings) }
    fn send(&mut self, command: AudioCommand) { #[cfg(test)] self.sent.push(command.clone()); if let Some(handle)=&self.handle { handle.command(command); } }
    fn state_value(&self, row: usize) -> Option<u32> { self.state.map(|s| if row == 0 { s.volume } else { s.mic }) }
    fn value(&self, row: usize) -> Option<u32> { self.hold.filter(|h| h.row == row).map(|h| h.value).or_else(|| self.state_value(row)) }
    /// The hold takes the worker's reading once the command of this gesture has run (a reading that failed ends it) and
    /// ends when the server's picture shows the held value. No timer: every way out is an event - the worker's answer,
    /// the server's report, a new gesture, the menu closing.
    fn follow(&mut self) {
        let Some(mut h) = self.hold else { return };
        if !h.settled {
            let answer = self.snapshot.settled[h.row].filter(|s| s.serial != self.ack_base && s.asked == h.value);
            match answer.map(|s| s.now) {
                Some(Some(now)) => { h.value = now; h.settled = true; }
                Some(None) => { self.hold = None; return; }
                None => {}
            }
        }
        self.hold = (self.state_value(h.row) != Some(h.value)).then_some(h);
    }
    fn enabled(&self, row: usize) -> bool { self.state.is_some_and(|s| if row == 1 { s.source_available } else { s.available }) }
    fn set_slider(&mut self, row: usize, p: u32) -> bool {
        if !self.enabled(row) { return false; }
        let p = p.min(150);
        let old = self.dragging.filter(|(r,_)| *r == row).map(|(_,p)| p).or_else(|| self.value(row));
        if old == Some(p) { return false; }
        if self.dragging.is_some_and(|(r,_)| r == row) { self.dragging = Some((row,p)); }
        self.send(if row == 0 { AudioCommand::SetVolume(p) } else { AudioCommand::SetMicVolume(p) });
        true
    }
    /// A wheel notch or an arrow key on a slider: the step goes to the sound server, which owns the value; the drawing
    /// follows when the server reports it.
    fn step_slider(&mut self, row: usize, by: i64) {
        if by == 0 || !self.enabled(row) { return; }
        let by = by.clamp(-150, 150) as i32;
        self.hold = None;
        self.send(if row == 0 { AudioCommand::StepVolume(by) } else { AudioCommand::StepMicVolume(by) });
    }
    fn slider_at(&mut self, row: usize, x: f64) -> bool {
        let Some(r)=self.scene().rect(&Hit::Slider(row)) else { return false };
        let p = (((x-r.0-scene::SLIDER_LEFT)/(r.2-scene::SLIDER_TRAVEL_LESS)).clamp(0.0,1.0)*150.0).round() as u32;
        self.set_slider(row,p)
    }
    fn devices(&self, kind: usize) -> &Vec<crate::data::audio_menu::AudioDevice> { if kind == 0 { &self.snapshot.sinks } else { &self.snapshot.sources } }
    fn choose(&mut self, kind: usize, index: usize) {
        if let Some(device) = self.devices(kind).get(index) {
            let name = device.name.clone();
            self.send(if kind == 0 { AudioCommand::SetSink(name) } else { AudioCommand::SetSource(name) });
        }
        self.combo = None;
        self.combo_drag = None;
    }
    fn activate(&mut self, hit: Hit) -> After {
        match hit {
            Hit::Mute(0) if self.enabled(0) => { if let Some(s)=self.state { self.send(AudioCommand::SetMute(!s.muted)); } }
            Hit::Mute(1) if self.enabled(1) => { if let Some(s)=self.state { self.send(AudioCommand::SetMicMute(!s.mic_muted)); } }
            Hit::Combo(kind) => { self.combo = Some((kind,0,0)); }
            Hit::Device(kind,index) => self.choose(kind,index),
            Hit::Keysound => self.send(AudioCommand::SetKeysound(!self.snapshot.keysound)),
            Hit::Echo => self.send(AudioCommand::SetEcho(!self.snapshot.echo_wanted)),
            Hit::Mixer => return After::Run(vec!["pavucontrol".into()]),
            Hit::Gear => return After::Run(vec!["systemsettings".into(),"kcm_pulseaudio".into()]),
            _ => {}
        }
        After::Nothing
    }
    fn scroll_combo(&mut self, steps: f64) {
        let rows = self.wheel.take(steps);
        let Some((_,offset,_))=self.combo else { return };
        let new = (offset as i64 - i64::from(rows)).max(0) as usize;
        self.set_combo_offset(new);
    }
    fn set_combo_offset(&mut self, offset: usize) {
        let Some((kind,_,selected))=self.combo else { return };
        let (_, visible) = scene::combo_layout(kind, self.devices(kind).len(), self.limit);
        let max = self.devices(kind).len().saturating_sub(visible);
        let new = offset.min(max);
        let selected = selected.clamp(new, (new + visible.saturating_sub(1)).min(self.devices(kind).len().saturating_sub(1)));
        self.combo = Some((kind,new,selected));
    }
}
impl MenuBody for AudioMenu {
    fn size(&mut self, _: &mut Ui) -> (i32,i32) { (scene::WIDTH,self.scene().height) }
    /// The window grows while a device list is open.
    fn follows_size(&self) -> bool { true }
    fn set_limit(&mut self, limit: i32) { self.limit=limit; }
    fn hint(&self) -> Option<Hint> {
        if self.dragging.is_some() || self.combo.is_some() { return None; }
        self.hover.as_ref().and_then(|hit| self.scene().hint(hit))
    }
    /// The open list, or the control the keyboard is on.
    fn focus_rect(&self) -> Option<R> {
        let scene=self.scene();
        scene.list.or_else(|| scene.focus.get(self.focus?).and_then(|hit| scene.rect(hit)))
    }
    fn dragging(&self) -> bool { self.dragging.is_some() || self.combo.is_some() }
    fn opened(&mut self) { self.dragging=None; self.hold=None; self.combo=None; self.combo_drag=None; self.hover=None; self.pressed=None; self.focus=None; if let Some(h)=&self.handle { h.set_visible(true); } }
    fn closed(&mut self) { self.dragging=None; self.hold=None; self.combo=None; self.combo_drag=None; self.hover=None; self.pressed=None; self.focus=None; if let Some(h)=&self.handle { h.set_visible(false); } }
    fn refresh(&mut self) -> Refresh { let Some(h)=&self.handle else { return Refresh::Same }; let next=h.snapshot(); if next==self.snapshot { Refresh::Same } else { self.snapshot=next; self.follow(); Refresh::Repaint } }
    fn input(&mut self, ev: Ev) -> (bool,After) {
        if self.combo.is_some() {
            match ev {
                // the open list keeps the wheel at its ends too: the menu under it does not scroll away
                Ev::Wheel { steps,.. } => { self.scroll_combo(steps); return (true,After::Nothing) }
                Ev::Leave => { self.combo_drag=None; return (self.hover.take().is_some(),After::Nothing) }
                Ev::Cancel => { self.combo_drag=None; self.pressed=None; self.hover=None; return (true,After::Nothing) }
                Ev::Button { button: Button::Left, down: true, pos } => {
                    self.pressed=self.scene().hit(pos);
                    if let Some((kind,offset,_))=self.combo {
                        let (_,visible)=scene::combo_layout(kind,self.devices(kind).len(),self.limit);
                        let in_list=self.scene().list.is_some_and(|r| (r.0..r.0+r.2).contains(&pos.0) && (r.1..r.1+r.3).contains(&pos.1));
                        self.combo_drag=(in_list && self.devices(kind).len()>visible).then(|| DragScroll::begin(pos.1,offset as f64*scene::DEVICE_ROW_HEIGHT));
                    }
                    return (true,After::Nothing)
                }
                Ev::Button { button: Button::Left, down: false, pos } => {
                    if self.combo_drag.take().is_some_and(|drag| drag.scrolling()) { return (true,After::Nothing); }
                    let hit=self.scene().hit(pos);
                    if let Some(Hit::Device(kind,index))=hit.filter(|h| self.pressed.as_ref()==Some(h)) { self.choose(kind,index); }
                    else { self.combo=None; self.combo_drag=None; }
                    self.pressed=None; return (true,After::Nothing)
                }
                Ev::Motion(pos) | Ev::Enter(pos) => {
                    if let Ev::Motion(_) = ev
                        && let Some((want,began))=self.combo_drag.as_mut().and_then(|drag| drag.moved_to(pos.1)) {
                        if began { self.pressed=None; }
                        let hover_changed=self.hover.take().is_some();
                        let before=self.combo;
                        self.set_combo_offset((want/scene::DEVICE_ROW_HEIGHT).round().max(0.0) as usize);
                        return (hover_changed || self.combo!=before,After::Nothing);
                    }
                    let hit=self.scene().hit(pos).filter(|h| matches!(h,Hit::Device(_,_))); let changed=self.hover!=hit; self.hover=hit; return (changed,After::Nothing)
                }
                _ => return (false,After::Nothing),
            }
        }
        match ev {
            Ev::Motion(pos) | Ev::Enter(pos) => { if let Some((row,_))=self.dragging { return (self.slider_at(row,pos.0),After::Nothing); } let hit=self.scene().hit(pos); let changed=self.hover!=hit; self.hover=hit; (changed,After::Nothing) }
            Ev::Leave => (self.hover.take().is_some(),After::Nothing),
            Ev::Cancel => { self.dragging=None; self.hold=None; self.pressed=None; self.hover=None; (true,After::Nothing) }
            Ev::Button { button: Button::Left, down: true, pos } => {
                let hit=self.scene().hit(pos);
                if let Some(Hit::Slider(row))=hit {
                    // A new gesture starts from what the slider shows; answers to earlier commands are not its answers.
                    let from=self.value(row).unwrap_or(0); self.hold=None;
                    self.ack_base=self.snapshot.settled[row].map_or(0,|s| s.serial);
                    self.dragging=Some((row,from)); self.slider_at(row,pos.0); return (true,After::Nothing);
                }
                self.pressed=hit; (true,After::Nothing)
            }
            Ev::Button { button: Button::Left, down: false, pos } => {
                if let Some((row,value))=self.dragging.take() { self.hold=Some(Hold { row,value,settled:false }); self.follow(); return (true,After::Nothing); }
                let hit=self.pressed.take();
                let was_pressed=hit.is_some();
                if let Some(hit)=hit.filter(|h| self.scene().hit(pos).as_ref()==Some(h)) { return (true,self.activate(hit)); }
                (was_pressed,After::Nothing)
            }
            Ev::Wheel { steps,pos } => {
                // the wheel over a slider is the slider's also at its ends: the menu under it does not scroll
                if let Some(Hit::Slider(row))=self.scene().hit(pos) { let by=self.wheel.take(steps*2.0); self.step_slider(row,i64::from(by)); return (true,After::Nothing); }
                (false,After::Nothing)
            }
            _ => (false,After::Nothing),
        }
    }
    fn key(&mut self, key: MenuKey) -> (bool,After) {
        if let Some((kind,offset,selected))=self.combo {
            let len=self.devices(kind).len();
            match key {
                MenuKey::Escape => { self.combo=None; self.combo_drag=None; return (true,After::Nothing); }
                MenuKey::Up | MenuKey::Down if len>0 => {
                    let selected=if key==MenuKey::Up { selected.saturating_sub(1) } else { (selected+1).min(len-1) };
                    let (_,visible)=scene::combo_layout(kind,len,self.limit);
                    let offset=if selected<offset { selected } else if selected>=offset+visible { selected+1-visible } else { offset };
                    self.combo=Some((kind,offset,selected)); return (true,After::Nothing);
                }
                MenuKey::Enter | MenuKey::Space if len>0 => { self.choose(kind,selected); return (true,After::Nothing); }
                _ => return (false,After::Nothing),
            }
        }
        if key==MenuKey::Escape { return (false,After::Close); }
        let scene=self.scene(); let len=scene.focus.len();
        match key {
            MenuKey::Tab | MenuKey::Down => self.focus=Some(self.focus.map_or(0,|i|(i+1)%len)),
            MenuKey::BackTab | MenuKey::Up => self.focus=Some(self.focus.map_or(len-1,|i|(i+len-1)%len)),
            MenuKey::Left | MenuKey::Right => {
                if let Some(Hit::Slider(row))=self.focus.and_then(|i|scene.focus.get(i)) { let row=*row; self.step_slider(row,if key==MenuKey::Left {-1} else {1}); }
            }
            MenuKey::Enter | MenuKey::Space => { if let Some(hit)=self.focus.and_then(|i|scene.focus.get(i)).cloned() { return (true,self.activate(hit)); } }
            _ => {}
        }
        (matches!(key,MenuKey::Tab|MenuKey::Down|MenuKey::BackTab|MenuKey::Up),After::Nothing)
    }
    fn render(&mut self,ui:&mut Ui,dpr:f64)->Option<Pixmap> { let scene=self.scene(); let focused=self.focus.and_then(|i|scene.focus.get(i)); paint::render(ui,&scene,self.state,self.hover.as_ref(),self.pressed.as_ref(),focused,self.dragging.map(|(row,_)|row),dpr) }
}
#[cfg(test)] mod tests;

#[cfg(test)]
mod availability_tests {
    use super::*;
    use crate::data::pulse::{Device, Recording, Replies, state_of};

    #[test]
    fn microphone_row_uses_source_query_availability() {
        let device = Some(Device { volume: Some(0), muted: false });
        let mut menu = AudioMenu { state: Some(state_of(&Replies { sink: device, source: None, recording: Recording::No })), ..Default::default() };
        assert!(menu.enabled(0));
        assert!(!menu.enabled(1));
        menu.activate(Hit::Mute(1));
        assert!(menu.sent.is_empty());
        menu.state = Some(state_of(&Replies { sink: None, source: device, recording: Recording::No }));
        assert!(!menu.enabled(0));
        assert!(menu.enabled(1));
        menu.activate(Hit::Mute(1));
        assert_eq!(menu.sent, vec![AudioCommand::SetMicMute(true)]);
    }
}
