use super::*;
use crate::data::audio_menu::AudioDevice;
use crate::data::pulse::Recording;
use crate::items::audio::{AudioColors, MuteMark};
use crate::render::glyphs::Glyphs;
fn style() -> Rc<AudioStyle> {
    let mut glyphs=Glyphs::with_override(std::path::Path::new("/usr/share/fonts/TTF/DejaVuSans.ttf"),1.0).expect("font");
    Rc::new(AudioStyle::new(AudioColors { foreground:"#ffffff".into(),muted:"#888888".into(),light:"#0d8ecb".into(),success:"#00ff00".into(),warning:"#ffff00".into(),danger:"#ff0000".into() },MuteMark::Cross,&mut glyphs))
}
fn state() -> AudioState { AudioState { available:true,volume:65,muted:false,mic:42,mic_muted:false,recording:Recording::No } }
fn menu() -> AudioMenu {
    let mut m=AudioMenu { snapshot:AudioMenuSnapshot { sinks:vec![AudioDevice { name:"sink-a".into(),description:"Speakers".into() },AudioDevice { name:"sink-b".into(),description:"Headphones".into() }],default_sink:"sink-a".into(),sources:vec![AudioDevice { name:"source-a".into(),description:"Microphone".into() }],default_source:"source-a".into(),keysound:false,echo:true },..AudioMenu::default() };
    m.state=Some(state()); m.opened(); m
}
fn click(m:&mut AudioMenu,hit:Hit) -> After { let r=m.scene().rect(&hit).expect("rect"); let pos=(r.0+r.2/2.0,r.1+r.3/2.0); m.input(Ev::Button { button:Button::Left,down:true,pos }); m.input(Ev::Button { button:Button::Left,down:false,pos }).1 }
#[test] fn layout() { let s=menu().scene(); assert_eq!(s.rect(&Hit::Picture(0)),Some((16.0,16.0,91.0,48.0))); assert_eq!(s.rect(&Hit::Slider(0)),Some((121.0,16.0,480.0,48.0))); assert_eq!(s.rect(&Hit::Mute(0)),Some((615.0,16.0,58.0,48.0))); assert_eq!(s.rect(&Hit::Combo(0)),Some((121.0,76.0,552.0,38.0))); assert_eq!(s.rect(&Hit::Picture(1)),Some((16.0,126.0,91.0,48.0))); assert_eq!(s.rect(&Hit::Combo(1)),Some((121.0,186.0,552.0,38.0))); assert_eq!(s.rect(&Hit::Keysound),Some((16.0,236.0,657.0,38.0))); assert_eq!(s.rect(&Hit::Echo),Some((16.0,286.0,657.0,38.0))); assert_eq!(s.rect(&Hit::Mixer),Some((16.0,336.0,615.0,38.0))); assert_eq!(s.rect(&Hit::Gear),Some((639.0,336.0,34.0,38.0))); }
#[test] fn picture_state_and_mutes() {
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
#[test] fn sliders_and_keyboard() {
    let mut m=menu();
    m.input(Ev::Button { button:Button::Left,down:true,pos:(136.0,40.0) }); assert_eq!(m.sent.last(),Some(&AudioCommand::SetVolume(0)));
    m.input(Ev::Motion((541.0,40.0))); assert_eq!(m.sent.last(),Some(&AudioCommand::SetVolume(150)));
    m.state=Some(state()); assert!(matches!(m.scene().items.iter().find(|i|i.hit==Some(Hit::Slider(0))).map(|i|&i.draw),Some(scene::Draw::Slider(150))));
    m.input(Ev::Button { button:Button::Left,down:false,pos:(541.0,40.0) });
    assert!(matches!(m.scene().items.iter().find(|i|i.hit==Some(Hit::Slider(0))).map(|i|&i.draw),Some(scene::Draw::Slider(65))));
    m.key(MenuKey::Tab); assert_eq!(m.scene().focus[m.focus.expect("focus")],Hit::Slider(0)); m.key(MenuKey::Right); assert_eq!(m.sent.last(),Some(&AudioCommand::StepVolume(1)));
    // three notches before the server reports anything are three steps, not three times one value
    let before=m.sent.len(); for _ in 0..3 { m.input(Ev::Wheel { steps:1.0,pos:(300.0,40.0) }); }
    assert_eq!(m.sent[before..],[AudioCommand::StepVolume(2),AudioCommand::StepVolume(2),AudioCommand::StepVolume(2)]);
    assert_eq!(m.scene().focus,[Hit::Slider(0),Hit::Mute(0),Hit::Combo(0),Hit::Slider(1),Hit::Mute(1),Hit::Combo(1),Hit::Keysound,Hit::Echo,Hit::Mixer,Hit::Gear]);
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
    assert!(m.scene().rect(&Hit::Device(0,7)).is_none());
    m.input(Ev::Wheel { steps:-5.0,pos:(200.0,130.0) });
    assert_eq!(m.combo,Some((0,5,5)));
    assert_eq!(m.scene().rect(&Hit::Device(0,5)),Some((121.0,114.0,552.0,34.0)));
    click(&mut m,Hit::Device(0,6));
    assert_eq!(m.sent.last(),Some(&AudioCommand::SetSink("sink-6".into())));
    assert!(m.combo.is_none());
}
#[test] #[ignore = "writes pictures for review"] fn pictures_audio_popup() {
    use crate::data::sessionconfig::SessionConfig;
    let theme=include_str!("../../../../../desktop/share/sky-desktop/theme.json");
    let mut ui=Ui::load(&|key|std::env::var(key).ok(),theme,&SessionConfig::default()).expect("theme and font");
    let root=std::path::Path::new("../../work/2026-11-14-menus/new"); std::fs::create_dir_all(root).expect("picture directory");
    let mut m=menu();
    m.style=Some(style());
    for (name, mut state, combo) in [("audio-normal",state(),false),("audio-muted-mic",AudioState { mic_muted:true,..state() },false),("audio-recording",AudioState { recording:Recording::Yes,..state() },false),("audio-combo-open",state(),true)] {
        state.volume=65; m.state=Some(state); m.combo=combo.then_some((0,0,0));
        m.render(&mut ui,1.4).expect("picture").save_png(root.join(format!("{name}@1.4.png"))).expect("save png");
    }
}
