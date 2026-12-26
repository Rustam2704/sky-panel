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
#[test] fn dragging_an_open_device_list_scrolls_without_choosing() {
    let mut m=menu();
    m.snapshot.sinks=(0..10).map(|i| AudioDevice { name:format!("sink-{i}"),description:format!("Device {i}") }).collect();
    click(&mut m,Hit::Combo(0));
    assert_eq!(m.combo,Some((0,0,0)));
    let r=m.scene().rect(&Hit::Device(0,3)).expect("device row");
    let pos=(r.0+r.2/2.0,r.1+r.3/2.0);
    m.input(Ev::Button { button:Button::Left,down:true,pos });
    assert!(m.combo_drag.is_some());
    let end=(pos.0,pos.1-2.0*scene::DEVICE_ROW_HEIGHT);
    m.input(Ev::Motion(end));
    assert_eq!(m.combo.map(|(_,offset,_)| offset),Some(2));
    m.input(Ev::Button { button:Button::Left,down:false,pos:end });
    assert!(m.combo.is_some(), "the list stays open after a scroll");
    assert!(m.sent.is_empty(), "no device was chosen");
    assert!(m.combo_drag.is_none());

    let r=m.scene().rect(&Hit::Device(0,2)).expect("device row after scroll");
    let pos=(r.0+r.2/2.0,r.1+r.3/2.0);
    m.input(Ev::Button { button:Button::Left,down:true,pos });
    m.input(Ev::Button { button:Button::Left,down:false,pos });
    assert_eq!(m.sent,vec![AudioCommand::SetSink("sink-2".into())]);
    assert!(m.combo.is_none());
}
#[test] fn layout() {
    let s=menu().scene();
    // a picture button whose glyph stands at PAD, the slider from PAD + 28 with its number, the gear beside the first one whose
    // glyph ends at width - PAD; the field under the trough; the picture buttons in the columns of the battery menu
    assert_eq!(s.rect(&Hit::Mute(0)),Some((10.0,16.0,32.0,32.0))); assert_eq!(s.rect(&Hit::Slider(0)),Some((44.0,16.0,340.0,32.0))); assert_eq!(s.rect(&Hit::Gear),Some((398.0,16.0,32.0,32.0)));
    assert_eq!(s.rect(&Hit::Combo(0)),Some((55.0,52.0,369.0,32.0)));
    assert_eq!(s.rect(&Hit::Mute(1)),Some((10.0,96.0,32.0,32.0))); assert_eq!(s.rect(&Hit::Slider(1)),Some((44.0,96.0,340.0,32.0))); assert_eq!(s.rect(&Hit::Combo(1)),Some((55.0,132.0,369.0,32.0)));
    assert_eq!(s.rect(&Hit::Keysound),Some((16.0,178.0,96.0,40.0))); assert_eq!(s.rect(&Hit::Echo),Some((120.0,178.0,96.0,40.0))); assert_eq!(s.rect(&Hit::Mixer),Some((328.0,178.0,96.0,40.0)));
    assert_eq!((scene::WIDTH,s.height),(440,234));
}
#[test] #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")] fn picture_state_and_mutes() {
    let mut m=menu();
    let style=style();
    assert!(m.set_state(Some(style.clone()),Some(state())));
    let normal=format!("{:?}",m.scene().items[0].draw);
    assert!(!m.set_state(Some(style.clone()),Some(state())));
    let mut changed=state(); changed.muted=true; assert!(m.set_state(Some(style.clone()),Some(changed)));
    assert_ne!(normal,format!("{:?}",m.scene().items[0].draw));
    let idle_mic=format!("{:?}",m.scene().items[2].draw);
    changed.mic_muted=true; assert!(m.set_state(Some(style.clone()),Some(changed)));
    let muted_mic=format!("{:?}",m.scene().items[2].draw);
    assert_ne!(idle_mic,muted_mic); assert!(muted_mic.contains("#888888"));
    changed.mic_muted=false; changed.recording=Recording::Yes; assert!(m.set_state(Some(style),Some(changed)));
    assert!(format!("{:?}",m.scene().items[2].draw).contains("#ff0000"));
    m.state=Some(state());
    click(&mut m,Hit::Mute(0)); assert_eq!(m.sent.last(),Some(&AudioCommand::SetMute(true)));
    click(&mut m,Hit::Mute(1)); assert_eq!(m.sent.last(),Some(&AudioCommand::SetMicMute(true)));
}
#[test] fn the_echo_switch_stands_at_the_wish_and_says_a_refusal() {
    let echo=|m:&AudioMenu| m.scene().items.into_iter().find(|i|i.hit==Some(Hit::Echo)).map(|i|match i.draw { scene::Draw::Switch { on,refused,.. } => (i.hint.expect("hint").1,on,refused), other => panic!("{other:?}") }).expect("button");
    let (stands_on,stands_off)=("on · click to turn off","off · click to turn on");
    let mut m=menu();
    assert_eq!(echo(&m),(stands_on.to_string(),true,false));
    // the server would not load the module: the switch stays where the person put it, and one click takes the wish back
    m.snapshot.echo=Some(false);
    assert_eq!(echo(&m),("Error: Echo cancellation".to_string(),true,true));
    click(&mut m,Hit::Echo); assert_eq!(m.sent.last(),Some(&AudioCommand::SetEcho(false)));
    // the flip is on its way: neither done nor refused
    m.snapshot.echo=None; assert_eq!(echo(&m),(stands_on.to_string(),true,false)); m.snapshot.echo=Some(false);
    m.snapshot.echo_wanted=false;
    assert_eq!(echo(&m),(stands_off.to_string(),false,false));
    click(&mut m,Hit::Echo); assert_eq!(m.sent.last(),Some(&AudioCommand::SetEcho(true)));
}
#[test] fn sliders_and_keyboard() {
    let mut m=menu();
    m.input(Ev::Button { button:Button::Left,down:true,pos:(55.0,34.0) }); assert_eq!(m.sent.last(),Some(&AudioCommand::SetVolume(0)));
    m.input(Ev::Motion((330.0,34.0))); assert_eq!(m.sent.last(),Some(&AudioCommand::SetVolume(150)));
    m.state=Some(state()); assert!(matches!(m.scene().items.iter().find(|i|i.hit==Some(Hit::Slider(0))).map(|i|&i.draw),Some(scene::Draw::Slider(150,_))));
    m.input(Ev::Button { button:Button::Left,down:false,pos:(330.0,34.0) });
    assert!(matches!(m.scene().items.iter().find(|i|i.hit==Some(Hit::Slider(0))).map(|i|&i.draw),Some(scene::Draw::Slider(150,_))));
    m.key(MenuKey::Tab); assert_eq!(m.scene().focus[m.focus.expect("focus")],Hit::Slider(0)); m.key(MenuKey::Right); assert_eq!(m.sent.last(),Some(&AudioCommand::StepVolume(1)));
    // three notches before the server reports anything are three steps, not three times one value
    let before=m.sent.len(); for _ in 0..3 { assert!(m.input(Ev::Wheel { steps:1.0,pos:(300.0,34.0) }).0,"the slider keeps the wheel: a menu that scrolls stays where it is"); }
    assert_eq!(m.sent[before..],[AudioCommand::StepVolume(2),AudioCommand::StepVolume(2),AudioCommand::StepVolume(2)]);
    // a touchpad's tenths of a notch are not lost
    let before=m.sent.len(); for _ in 0..10 { m.input(Ev::Wheel { steps:-0.1,pos:(300.0,34.0) }); }
    assert_eq!(m.sent[before..],[AudioCommand::StepVolume(-1),AudioCommand::StepVolume(-1)]);
    assert_eq!(m.scene().focus,[Hit::Slider(0),Hit::Mute(0),Hit::Combo(0),Hit::Slider(1),Hit::Mute(1),Hit::Combo(1),Hit::Keysound,Hit::Echo,Hit::Mixer,Hit::Gear]);
}
fn shown(m:&AudioMenu,row:usize) -> Option<u32> { m.scene().items.iter().find_map(|i| match (&i.hit,&i.draw) { (Some(Hit::Slider(r)),scene::Draw::Slider(p,_)) if *r==row => Some(*p), _ => None }) }
fn drag_to_the_end(m:&mut AudioMenu) { m.input(Ev::Button { button:Button::Left,down:true,pos:(55.0,34.0) }); m.input(Ev::Motion((330.0,34.0))); m.input(Ev::Button { button:Button::Left,down:false,pos:(330.0,34.0) }); }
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
    assert!(m.input(Ev::Wheel { steps:1.0,pos:(200.0,130.0) }).0,"the open list keeps the wheel at its ends"); assert_eq!(m.combo,Some((0,0,0)));
    m.input(Ev::Wheel { steps:-5.0,pos:(200.0,130.0) });
    assert_eq!(m.combo,Some((0,5,5)));
    assert_eq!(m.scene().rect(&Hit::Device(0,5)),Some((59.0,92.0,361.0,36.0)));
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
    m.hover=Some(Hit::Mute(0));
    let hovered=m.render(&mut ui,1.4).expect("hovered");
    let r=m.scene().rect(&Hit::Mute(0)).expect("picture rect");
    let mut changed=0;
    for (index,(before,after)) in normal.data().as_chunks::<4>().0.iter().zip(hovered.data().as_chunks::<4>().0.iter()).enumerate() {
        if before != after {
            let x=(f64::from(index as u32 % normal.width())+0.5) / 1.4;
            let y=(f64::from(index as u32 / normal.width())+0.5) / 1.4;
            // half a device pixel: the button's edge may cross a pixel at this scale
            let half=0.5/1.4;
            assert!(x+half > r.0 && x-half < r.0+r.2 && y+half > r.1 && y-half < r.1+r.3,"changed outside picture: {x}, {y}");
            changed+=1;
        }
    }
    assert!(changed>0);
}
#[test] fn pictures_have_their_names_and_states_as_hints() {
    let mut m=menu();
    let hint=|m:&mut AudioMenu,hit:Hit| { m.hover=Some(hit); m.hint().map(|h| (h.title,h.note)) };
    let both=|a:&str,b:&str| Some((a.to_string(),b.to_string()));
    assert_eq!(hint(&mut m,Hit::Mute(0)),both("Output","on · click to turn off"));
    assert_eq!(hint(&mut m,Hit::Keysound),both("Key sounds","off · click to turn on"));
    assert_eq!(hint(&mut m,Hit::Echo),both("Echo cancellation","on · click to turn off"));
    assert_eq!(hint(&mut m,Hit::Mixer),both("Audio mixer…",""));
    assert_eq!(hint(&mut m,Hit::Slider(0)),None);
    m.state=Some(AudioState { mic_muted:true,..state() }); assert_eq!(hint(&mut m,Hit::Mute(1)),both("Microphone","off · click to turn on"));
    m.dragging=Some((0,65)); assert_eq!(hint(&mut m,Hit::Echo),None); assert!(m.dragging());
    m.dragging=None; m.combo=Some((0,0,0)); assert_eq!(hint(&mut m,Hit::Echo),None);
}
#[test] fn the_chosen_pictures_reach_their_buttons() {
    let mut m=menu(); m.icons=[("key_sounds".to_string(),"sky:monitor".to_string()),("echo_cancel".to_string(),"sky:laptop".to_string())].into();
    let s=m.scene();
    for (hit,name) in [(Hit::Keysound,"sky:monitor"),(Hit::Echo,"sky:laptop")] {
        assert!(s.items.iter().any(|i| i.hit==Some(hit.clone()) && matches!(&i.draw,scene::Draw::Switch { icon,.. } if icon.chosen.as_deref()==Some(name))));
    }
}
fn devices(kind:&str,n:usize) -> Vec<AudioDevice> { (0..n).map(|i|AudioDevice { name:format!("{kind}-{i}"),description:format!("Device {i}") }).collect() }
// the window grows with the open list; on a screen too low for it the list is no higher than the window, which scrolls to it
#[test] fn an_open_list_fits_the_window() {
    let mut m=menu(); m.snapshot.sinks=devices("sink",9); m.snapshot.sources=devices("source",9);
    let shown=|m:&AudioMenu| { let s=m.scene(); (s.items.iter().filter(|i|matches!(i.draw,scene::Draw::Device(..))).count(),s.height,s.list.expect("list")) };
    m.set_limit(384);
    m.combo=Some((0,0,0)); assert_eq!(shown(&m),(6,320,(55.0,88.0,369.0,224.0)));
    m.combo=Some((1,0,0)); assert_eq!(shown(&m),(5,364,(55.0,168.0,369.0,188.0)));
    m.set_limit(195);
    for (kind,height) in [(0,248),(1,328)] {
        m.combo=Some((kind,0,0)); let (rows,h,list)=shown(&m);
        assert_eq!((rows,h),(4,height)); assert!(list.3<=195.0); assert_eq!(m.focus_rect(),Some(list));
    }
    // the last device is reached with the keyboard inside those rows
    for _ in 0..8 { m.key(MenuKey::Down); } assert_eq!(m.combo,Some((1,5,8)));
    m.snapshot.sources=devices("source",1); m.set_limit(384); m.combo=Some((1,0,0)); assert_eq!(shown(&m).1,234,"a short list lies over the menu");
}
// equal values of the two sliders stand under each other, and the numbers end before the gear
#[test] fn numbers_and_pictures_have_their_columns() {
    use crate::wayland::kit::scale::{ICON,PAD};
    let s=menu().scene();
    for row in 0..2 {
        let r=s.rect(&Hit::Slider(row)).expect("slider");
        assert_eq!((r.0,r.0+r.2),(44.0,f64::from(scene::WIDTH)-PAD-32.0-8.0));
        let picture=s.rect(&Hit::Mute(row)).expect("picture");
        assert_eq!(picture.0+(picture.2-ICON)/2.0,PAD,"the picture's glyph starts at PAD");
    }
    let gear=s.rect(&Hit::Gear).expect("gear"); assert_eq!(gear.0+(gear.2+ICON)/2.0,f64::from(scene::WIDTH)-PAD);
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
/// The gallery of the dropdown menus (`wayland::gallery`), as the menu's window shows them on the main screen and on the ScreenPad.
#[test] #[ignore = "gallery"] fn gallery() {
    use crate::wayland::{gallery,menu_view::MenuView};
    let mut ui=gallery::ui();
    let new=|limit:i32| {
        let mut m=menu(); m.strings=gallery::strings(); m.style=Some(style()); m.set_limit(limit);
        m.snapshot.sinks=["Динамики","Наушники","HDMI / DisplayPort","Bluetooth WH-1000XM5","USB Audio","S/PDIF","AirPlay"].iter().enumerate().map(|(i,d)|AudioDevice { name:format!("sink-{i}"),description:(*d).into() }).collect();
        m.snapshot.default_sink="sink-1".into(); m
    };
    let mut draw=|m:&mut AudioMenu,limit:i32,click:Option<Hit>,state:&str| {
        let mut view=MenuView::new(limit,scene::WIDTH,m.scene().height, std::time::Instant::now());
        if let Some(r)=click.and_then(|h| m.scene().rect(&h)) {
            let pos=(r.0+r.2/2.0,r.1+r.3/2.0);
            for down in [true,false] { view.input(m,Ev::Button { button:Button::Left,down,pos }, false, std::time::Instant::now()); }
            view.set_size(scene::WIDTH,m.scene().height);
        }
        gallery::save(view.picture(m,&mut ui,gallery::DPR, std::time::Instant::now()),"audio",state);
    };
    let mut m=new(384); draw(&mut m,384,None,"normal");
    for (hit,name) in [(Hit::Echo,"hint-echo"),(Hit::Mixer,"hint-mixer"),(Hit::Mute(0),"hint-speaker"),(Hit::Mute(1),"hint-microphone")] { m.hover=Some(hit); draw(&mut m,384,None,name); }
    m.hover=None; m.focus=Some(7); draw(&mut m,384,None,"focus-echo");
    let mut m=new(384); m.state=Some(AudioState { muted:true,mic_muted:true,..state() }); draw(&mut m,384,None,"muted-both");
    let mut m=new(384); m.snapshot.sinks.truncate(6); draw(&mut m,384,Some(Hit::Combo(0)),"device-list-6");
    let mut m=new(384); m.snapshot.sources=devices("source",9); draw(&mut m,384,Some(Hit::Combo(1)),"device-list-microphone");
    let mut m=new(195); draw(&mut m,195,None,"screenpad"); draw(&mut m,195,Some(Hit::Combo(0)),"screenpad-list");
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
