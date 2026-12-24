use super::*;
use crate::data::audio_menu::{AudioDevice, Settled};
use crate::data::pulse::Recording;
use crate::items::audio::{AudioColors, MuteMark};
use crate::render::glyphs::Glyphs;
fn style() -> Rc<AudioStyle> {
    let mut glyphs=Glyphs::with_override(std::path::Path::new("/usr/share/fonts/TTF/DejaVuSans.ttf"),1.0).expect("font");
    Rc::new(AudioStyle::new(AudioColors { foreground:"#ffffff".into(),muted:"#888888".into(),light:"#0d8ecb".into(),success:"#00ff00".into(),warning:"#ffff00".into(),danger:"#ff0000".into() },MuteMark::Cross,&mut glyphs))
}
fn state() -> AudioState { AudioState { available:true,source_available:true,volume:65,muted:false,mic:42,mic_muted:false,recording:Recording::No,devices:0,connection:0 } }
fn menu() -> AudioMenu {
    let mut m=AudioMenu { snapshot:AudioMenuSnapshot { sinks:vec![AudioDevice { name:"sink-a".into(),description:"Speakers".into() },AudioDevice { name:"sink-b".into(),description:"Headphones".into() }],default_sink:"sink-a".into(),sources:vec![AudioDevice { name:"source-a".into(),description:"Microphone".into() }],default_source:"source-a".into(),keysound:false,echo:Some(true),echo_wanted:true,settled:[None;2] },..AudioMenu::default() };
    m.state=Some(state()); m.opened(); m
}
fn click(m:&mut AudioMenu,hit:Hit) -> After { let r=m.scene().rect(&hit).expect("rect"); let pos=(r.0+r.2/2.0,r.1+r.3/2.0); m.input(Ev::Button { button:Button::Left,down:true,pos }); m.input(Ev::Button { button:Button::Left,down:false,pos }).1 }
#[test] fn layout() {
    let s=menu().scene();
    // the owner's scale: a picture button whose glyph stands at PAD, a 36 slider row from PAD + 28, its number column and a 32 mute button whose glyph ends at width - PAD; the field is under the trough
    assert_eq!(s.rect(&Hit::Picture(0)),Some((10.0,18.0,32.0,32.0))); assert_eq!(s.rect(&Hit::Slider(0)),Some((44.0,16.0,380.0,36.0))); assert_eq!(s.rect(&Hit::Mute(0)),Some((438.0,18.0,32.0,32.0)));
    assert_eq!(s.rect(&Hit::Combo(0)),Some((55.0,56.0,409.0,32.0)));
    assert_eq!(s.rect(&Hit::Picture(1)),Some((10.0,104.0,32.0,32.0))); assert_eq!(s.rect(&Hit::Slider(1)),Some((44.0,102.0,380.0,36.0))); assert_eq!(s.rect(&Hit::Combo(1)),Some((55.0,142.0,409.0,32.0)));
    // one left edge: the plates of the switches reach INSET out of the text column, the footer starts at PAD and ends at width - PAD
    assert_eq!(s.rect(&Hit::Keysound),Some((8.0,188.0,464.0,36.0))); assert_eq!(s.rect(&Hit::Echo),Some((8.0,228.0,464.0,36.0)));
    let mixer=s.rect(&Hit::Mixer).expect("mixer"); assert_eq!((mixer.0,mixer.1,mixer.3),(16.0,278.0,32.0)); assert_eq!(s.rect(&Hit::Gear),Some((438.0,278.0,32.0,32.0)));
    assert_eq!((scene::WIDTH,scene::HEIGHT),(480,326));
    // nothing is outside the menu and the first and last columns are the padding
    for item in &s.items { assert!(item.rect.0>=4.0 && item.rect.0+item.rect.2<=476.0 && item.rect.1+item.rect.3<=310.0+16.0,"{:?}",item.rect); }
}
#[test] #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")] fn picture_state_and_mutes() {
    let mut m=menu();
    let style=style();
    assert!(m.set_state(Some(style.clone()),Some(state())));
    let normal=format!("{:?}",m.scene().items[0].draw);
    assert!(!m.set_state(Some(style.clone()),Some(state())));
    let mut changed=state(); changed.muted=true; assert!(m.set_state(Some(style.clone()),Some(changed)));
    assert_ne!(normal,format!("{:?}",m.scene().items[0].draw));
    let idle_mic=format!("{:?}",m.scene().items[3].draw);
    changed.mic_muted=true; assert!(m.set_state(Some(style.clone()),Some(changed)));
    let muted_mic=format!("{:?}",m.scene().items[3].draw);
    assert_ne!(idle_mic,muted_mic); assert!(muted_mic.contains("#888888"));
    changed.mic_muted=false; changed.recording=Recording::Yes; assert!(m.set_state(Some(style),Some(changed)));
    assert!(format!("{:?}",m.scene().items[3].draw).contains("#ff0000"));
    m.state=Some(state());
    for hit in [Hit::Picture(0),Hit::Mute(0)] { click(&mut m,hit); assert_eq!(m.sent.last(),Some(&AudioCommand::SetMute(true))); }
    for hit in [Hit::Picture(1),Hit::Mute(1)] { click(&mut m,hit); assert_eq!(m.sent.last(),Some(&AudioCommand::SetMicMute(true))); }
}
#[test] fn the_echo_switch_stands_at_the_wish_and_says_a_refusal() {
    let echo=|m:&AudioMenu| m.scene().items.into_iter().find(|i|i.hit==Some(Hit::Echo)).map(|i|match i.draw { scene::Draw::Switch { text,on,refused,.. } => (text,on,refused), other => panic!("{other:?}") }).expect("row");
    let mut m=menu();
    assert_eq!(echo(&m),("Echo cancellation".to_string(),true,false));
    // the server would not load the module: the switch stays where the person put it, and one click takes the wish back
    m.snapshot.echo=Some(false);
    assert_eq!(echo(&m),("Error: Echo cancellation".to_string(),true,true));
    click(&mut m,Hit::Echo); assert_eq!(m.sent.last(),Some(&AudioCommand::SetEcho(false)));
    // the flip is on its way: neither done nor refused
    m.snapshot.echo=None; assert_eq!(echo(&m),("Echo cancellation".to_string(),true,false)); m.snapshot.echo=Some(false);
    m.snapshot.echo_wanted=false;
    assert_eq!(echo(&m),("Echo cancellation".to_string(),false,false));
    click(&mut m,Hit::Echo); assert_eq!(m.sent.last(),Some(&AudioCommand::SetEcho(true)));
}
#[test] fn sliders_and_keyboard() {
    let mut m=menu();
    m.input(Ev::Button { button:Button::Left,down:true,pos:(55.0,34.0) }); assert_eq!(m.sent.last(),Some(&AudioCommand::SetVolume(0)));
    m.input(Ev::Motion((370.0,34.0))); assert_eq!(m.sent.last(),Some(&AudioCommand::SetVolume(150)));
    m.state=Some(state()); assert!(matches!(m.scene().items.iter().find(|i|i.hit==Some(Hit::Slider(0))).map(|i|&i.draw),Some(scene::Draw::Slider(150,_))));
    m.input(Ev::Button { button:Button::Left,down:false,pos:(370.0,34.0) });
    assert!(matches!(m.scene().items.iter().find(|i|i.hit==Some(Hit::Slider(0))).map(|i|&i.draw),Some(scene::Draw::Slider(150,_))));
    m.key(MenuKey::Tab); assert_eq!(m.scene().focus[m.focus.expect("focus")],Hit::Slider(0)); m.key(MenuKey::Right); assert_eq!(m.sent.last(),Some(&AudioCommand::StepVolume(1)));
    // three notches before the server reports anything are three steps, not three times one value
    let before=m.sent.len(); for _ in 0..3 { m.input(Ev::Wheel { steps:1.0,pos:(300.0,34.0) }); }
    assert_eq!(m.sent[before..],[AudioCommand::StepVolume(2),AudioCommand::StepVolume(2),AudioCommand::StepVolume(2)]);
    // a touchpad's tenths of a notch are not lost
    let before=m.sent.len(); for _ in 0..10 { m.input(Ev::Wheel { steps:-0.1,pos:(300.0,34.0) }); }
    assert_eq!(m.sent[before..],[AudioCommand::StepVolume(-1),AudioCommand::StepVolume(-1)]);
    assert_eq!(m.scene().focus,[Hit::Slider(0),Hit::Mute(0),Hit::Combo(0),Hit::Slider(1),Hit::Mute(1),Hit::Combo(1),Hit::Keysound,Hit::Echo,Hit::Mixer,Hit::Gear]);
}
fn shown(m:&AudioMenu,row:usize) -> Option<u32> { m.scene().items.iter().find_map(|i| match (&i.hit,&i.draw) { (Some(Hit::Slider(r)),scene::Draw::Slider(p,_)) if *r==row => Some(*p), _ => None }) }
fn drag_to_the_end(m:&mut AudioMenu) { m.input(Ev::Button { button:Button::Left,down:true,pos:(55.0,34.0) }); m.input(Ev::Motion((370.0,34.0))); m.input(Ev::Button { button:Button::Left,down:false,pos:(370.0,34.0) }); }
// Owner 15.11: "при передвижении ползунка звука он дёргается 2 раза" - the released slider showed the panel's copy of the
// volume, which is 150 ms behind the server: back to the old value, then forward to the new one.
#[test] fn a_released_slider_keeps_its_value_until_the_server_shows_it() {
    let mut m=menu(); drag_to_the_end(&mut m);
    assert_eq!(shown(&m,0),Some(150));
    // a report read before the command ran is not an answer to it
    let mut s=state(); s.volume=90; m.set_state(None,Some(s)); assert_eq!(shown(&m,0),Some(150));
    // the worker ran the command and read the server: that reading is shown from now on
    m.snapshot.settled[0]=Some(Settled { asked:150,now:Some(149),serial:1 }); m.follow(); assert_eq!(shown(&m,0),Some(149));
    assert!(m.hold.is_some());
    s.volume=149; m.set_state(None,Some(s)); assert_eq!(m.hold,None); assert_eq!(shown(&m,0),Some(149));
}
#[test] fn a_slider_command_the_server_did_not_take_shows_the_servers_value() {
    let mut m=menu(); drag_to_the_end(&mut m);
    m.snapshot.settled[0]=Some(Settled { asked:150,now:Some(65),serial:1 }); m.follow(); assert_eq!(m.hold,None); assert_eq!(shown(&m,0),Some(65));
    drag_to_the_end(&mut m); m.snapshot.settled[0]=Some(Settled { asked:150,now:None,serial:2 }); m.follow(); assert_eq!(m.hold,None);
    // after the command has run, the first move of the server's value ends the hold even when it is another value
    drag_to_the_end(&mut m); m.snapshot.settled[0]=Some(Settled { asked:150,now:Some(150),serial:3 }); m.follow(); assert_eq!(shown(&m,0),Some(150));
    let mut s=state(); s.volume=20; m.set_state(None,Some(s)); assert_eq!(m.hold,None); assert_eq!(shown(&m,0),Some(20));
}
#[test] fn an_answer_to_an_earlier_gesture_is_not_this_gestures_answer() {
    let mut m=menu(); m.snapshot.settled[0]=Some(Settled { asked:150,now:Some(150),serial:7 });
    drag_to_the_end(&mut m);
    assert_eq!(m.hold,Some(Hold { row:0,value:150,settled:false })); assert_eq!(shown(&m,0),Some(150));
    // a wheel notch hands the value back to the server
    m.input(Ev::Wheel { steps:1.0,pos:(300.0,34.0) }); assert_eq!(m.hold,None);
}
#[test] fn combo_switches_and_launches() {
    let mut m=menu(); click(&mut m,Hit::Combo(0)); assert!(m.combo.is_some());
    m.input(Ev::Wheel { steps:-1.0,pos:(200.0,140.0) });
    m.key(MenuKey::Down); m.key(MenuKey::Enter); assert_eq!(m.sent.last(),Some(&AudioCommand::SetSink("sink-b".into())));
    click(&mut m,Hit::Combo(0)); assert!(matches!(m.key(MenuKey::Escape).1,After::Nothing)); assert!(m.combo.is_none()); assert!(matches!(m.key(MenuKey::Escape).1,After::Close));
    click(&mut m,Hit::Keysound); assert_eq!(m.sent.last(),Some(&AudioCommand::SetKeysound(true)));
    click(&mut m,Hit::Echo); assert_eq!(m.sent.last(),Some(&AudioCommand::SetEcho(false)));
    assert!(matches!(click(&mut m,Hit::Mixer),After::Run(v) if v==["pavucontrol"]));
    assert!(matches!(click(&mut m,Hit::Gear),After::Run(v) if v==["systemsettings","kcm_pulseaudio"]));
}
#[test] fn long_combo_scrolls_and_clicks_visible_row() {
    let mut m=menu();
    m.snapshot.sinks=(0..12).map(|i|AudioDevice { name:format!("sink-{i}"),description:format!("Device {i}") }).collect();
    click(&mut m,Hit::Combo(0));
    assert!(m.scene().rect(&Hit::Device(0,6)).is_none());
    m.input(Ev::Wheel { steps:-5.0,pos:(200.0,130.0) });
    assert_eq!(m.combo,Some((0,5,5)));
    assert_eq!(m.scene().rect(&Hit::Device(0,5)),Some((59.0,96.0,401.0,36.0)));
    click(&mut m,Hit::Device(0,6));
    assert_eq!(m.sent.last(),Some(&AudioCommand::SetSink("sink-6".into())));
    assert!(m.combo.is_none());
}
#[test]
#[cfg_attr(not(feature = "owner-samples"), ignore = "uses the owner's menu fonts")]
fn picture_hover_changes_only_its_hit_rect() {
    use crate::data::sessionconfig::SessionConfig;
    let theme=include_str!("../../../vendor/setup/desktop/share/sky-desktop/theme.json");
    let mut ui=Ui::load(&|key|std::env::var(key).ok(),theme,&SessionConfig::default()).expect("theme and font");
    let mut m=menu(); m.style=Some(style());
    let normal=m.render(&mut ui,1.4).expect("normal");
    m.hover=Some(Hit::Picture(0));
    let hovered=m.render(&mut ui,1.4).expect("hovered");
    let r=m.scene().rect(&Hit::Picture(0)).expect("picture rect");
    let mut changed=0;
    for (index,(before,after)) in normal.data().as_chunks::<4>().0.iter().zip(hovered.data().as_chunks::<4>().0.iter()).enumerate() {
        if before != after {
            let x=(f64::from(index as u32 % normal.width())+0.5) / 1.4;
            let y=(f64::from(index as u32 / normal.width())+0.5) / 1.4;
            assert!(x >= r.0 && x < r.0+r.2 && y >= r.1 && y < r.1+r.3,"changed outside picture: {x}, {y}");
            changed+=1;
        }
    }
    assert!(changed>0);
}
#[test]
fn switch_text_and_switch_keep_the_one_edge() {
    use crate::wayland::kit::scale::{INSET,PAD};
    for hit in [Hit::Keysound,Hit::Echo] {
        let r=menu().scene().rect(&hit).expect("switch row");
        assert_eq!(r.0+INSET,PAD); assert_eq!(r.0+r.2-INSET,f64::from(scene::WIDTH)-PAD);
    }
}
// the sliders start at PAD + 28 and are 380 long (the power menu's brightness slider has the same x and length), the number
// column ends a mute button and a gap before the right column, the glyph of the mute button ends on it
#[test] fn numbers_and_pictures_have_their_columns() {
    use crate::wayland::kit::scale::{ICON,PAD};
    let s=menu().scene();
    for row in 0..2 {
        let r=s.rect(&Hit::Slider(row)).expect("slider");
        assert_eq!((r.0,r.2),(44.0,380.0));
        assert_eq!(r.0+r.2,f64::from(scene::WIDTH)-PAD-32.0-8.0,"the number column ends before the mute button and its gap");
        let mute=s.rect(&Hit::Mute(row)).expect("mute");
        assert_eq!(mute.0+(mute.2+ICON)/2.0,f64::from(scene::WIDTH)-PAD,"the mute button's glyph ends at the right column");
        let picture=s.rect(&Hit::Picture(row)).expect("picture");
        assert_eq!(picture.0+(picture.2-ICON)/2.0,PAD,"the picture's glyph starts at PAD");
    }
}
// the list is as high as its rows (six at most, scrolling after), as wide as the field and starts at the field's left edge
#[test] fn device_list_hangs_from_its_field() {
    use crate::data::audio_menu::AudioDevice;
    let mut m=menu();
    m.snapshot.sinks=(0..9).map(|i|AudioDevice { name:format!("sink-{i}"),description:format!("Device {i}") }).collect();
    m.combo=Some((0,0,0));
    let s=m.scene();
    let rows:Vec<_>=s.items.iter().filter(|i|matches!(i.draw,scene::Draw::Device(..))).collect();
    assert_eq!(rows.len(),6);
    let field=s.rect(&Hit::Combo(0)).expect("field");
    assert_eq!(rows[0].rect.0-scene::LIST_PAD,field.0,"the list's left edge is the field's");
    assert_eq!(rows[0].rect.2+2.0*scene::LIST_PAD,field.2);
    assert!(rows[0].rect.1>field.1+field.3);
    m.snapshot.sinks.truncate(3); assert_eq!(m.scene().items.iter().filter(|i|matches!(i.draw,scene::Draw::Device(..))).count(),3,"as high as its rows");
}
#[test] #[ignore = "writes pictures for review"] fn pictures_audio_popup() {
    use crate::data::sessionconfig::SessionConfig;
    let theme=include_str!("../../../vendor/setup/desktop/share/sky-desktop/theme.json");
    let mut ui=Ui::load(&|key|std::env::var(key).ok(),theme,&SessionConfig::default()).expect("theme and font");
    let stage=std::env::var("PICTURES_STAGE").unwrap_or_else(|_|"after".into());
    let root=std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/own-menu-pictures").join(stage);
    std::fs::create_dir_all(&root).expect("picture directory");
    let mut m=menu();
    m.style=Some(style());
    for (name, mut state, combo) in [("audio-normal",state(),false),("audio-muted-mic",AudioState { mic_muted:true,..state() },false),("audio-recording",AudioState { recording:Recording::Yes,..state() },false),("audio-combo-open",state(),true)] {
        state.volume=65; m.state=Some(state); m.combo=combo.then_some((0,0,0));
        m.render(&mut ui,1.4).expect("picture").save_png(root.join(format!("{name}@1.4.png"))).expect("save png");
    }
    m.combo=None;
    for (name, hover, pressed, focus, dragging) in [
        ("audio-picture-hover",Some(Hit::Picture(0)),None,None,None),
        ("audio-keysound-hover",Some(Hit::Keysound),None,None,None),
        ("audio-mute-pressed",Some(Hit::Mute(0)),Some(Hit::Mute(0)),None,None),
        ("audio-combo-focus",None,None,Some(5),None),
        ("audio-slider-dragging",Some(Hit::Slider(0)),None,None,Some((0,65))),
    ] {
        m.hover=hover; m.pressed=pressed; m.focus=focus; m.dragging=dragging;
        m.render(&mut ui,1.4).expect("picture").save_png(root.join(format!("{name}@1.4.png"))).expect("save png");
    }
    m.hover=Some(Hit::Device(0,1)); m.pressed=None; m.focus=None; m.dragging=None;
    m.snapshot.sinks=(0..5).map(|i|AudioDevice { name:format!("sink-{i}"),description:format!("Device {i}") }).collect();
    m.snapshot.default_sink="sink-0".into(); m.combo=Some((0,0,1));
    m.render(&mut ui,1.4).expect("picture").save_png(root.join("audio-combo-five-hover@1.4.png")).expect("save png");
}
/// The gallery of the dropdown menus (`wayland::gallery`): the usual picture, the microphone off, a device list open.
#[test] #[ignore = "gallery"] fn gallery() {
    use crate::wayland::gallery;
    let mut ui=gallery::ui();
    let mut m=menu(); m.strings=gallery::strings(); m.style=Some(style()); m.measure(&mut ui);
    let mut draw=|m:&mut AudioMenu,state:&str| gallery::save(m.render(&mut ui,gallery::DPR),"audio",state);
    draw(&mut m,"normal");
    m.state=Some(AudioState { mic_muted:true,..state() }); draw(&mut m,"mic-muted");
    m.state=Some(state()); m.snapshot.sinks.push(AudioDevice { name:"sink-c".into(),description:"HDMI / DisplayPort".into() });
    m.combo=Some((0,0,0)); draw(&mut m,"device-list");
}

/// Reports every question about the server's modules.
struct ModuleBus(std::sync::Mutex<std::sync::mpsc::Sender<()>>);
impl crate::data::audio_menu::AudioBus for ModuleBus {
    fn run(&self, _program: &str, args: &[&str]) -> Result<String, String> {
        if args == ["list", "short", "modules"] { let _ = self.0.lock().map(|tx| tx.send(())); }
        Ok(String::new())
    }
    fn read_keysound(&self) -> Result<bool, String> { Ok(false) }
    fn read_echo(&self) -> Result<bool, String> { Ok(false) }
    fn write_keysound(&self, _on: bool) -> Result<(), String> { Ok(()) }
    fn write_echo(&self, _on: bool) -> Result<(), String> { Ok(()) }
}
#[test] fn a_new_connection_reaches_the_worker_of_a_closed_menu() {
    let (tx,rx)=std::sync::mpsc::channel();
    let mut m=AudioMenu { handle:Some(AudioMenuHandle::new(std::sync::Arc::new(ModuleBus(std::sync::Mutex::new(tx))),Box::new(|| {}))),..AudioMenu::default() };
    let asked=|| rx.recv_timeout(std::time::Duration::from_secs(3)).is_ok();
    // the device count stays the same: only the connection's number tells
    m.set_state(None,Some(AudioState { connection:1,..state() })); assert!(asked());
    m.set_state(None,Some(AudioState { connection:1,volume:70,..state() }));
    m.set_state(None,Some(AudioState { connection:2,..state() })); assert!(asked());
    assert!(rx.recv_timeout(std::time::Duration::from_millis(200)).is_err(), "a change of volume is not a connection");
}
