use tiny_skia::{Pixmap, PixmapPaint, Transform};
use super::scene::{Draw, Hit, Scene, WIDTH, HEIGHT};
use crate::data::pulse::AudioState;
use crate::items::audio::rasterise;
use crate::wayland::kit::{self, Align};
use crate::wayland::surfaces::Ui;

pub fn render(ui: &mut Ui, scene: &Scene, state: Option<AudioState>, hover: Option<&Hit>, focus: Option<&Hit>, dpr: f64) -> Option<Pixmap> {
    let mut pm = Pixmap::new((f64::from(WIDTH)*dpr).ceil() as u32,(f64::from(HEIGHT)*dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm,(0.0,0.0,f64::from(WIDTH),f64::from(HEIGHT)),8.0,sky.background,0.9,sky.border,dpr);
    for item in &scene.items {
        let r = item.rect;
        let active = item.hit.as_ref().is_some_and(|h| Some(h)==hover || Some(h)==focus);
        let edge = if active { sky.light } else { sky.border };
        match &item.draw {
            Draw::Picture(row, svg) => {
                if let (Some(svg),Some(s)) = (svg,state) {
                    let (w, h, x, y) = if *row == 0 {
                        (64.0,48.0,r.0+(r.2-64.0)/2.0,r.1)
                    } else {
                        (85.0,85.0,r.0+(r.2-85.0)/2.0,r.1-17.0)
                    };
                    if let Some(icon) = rasterise(svg,(w*dpr).round() as u32,(h*dpr).round() as u32) {
                        pm.draw_pixmap((x*dpr).round() as i32,(y*dpr).round() as i32,icon.as_ref(),&PixmapPaint { opacity: if *row == 0 && !s.available { 0.5 } else { 1.0 }, ..PixmapPaint::default() },Transform::identity(),None);
                    }
                }
            }
            Draw::Slider(value) => kit::slider(ui,&mut pm,r,f64::from(*value)/150.0,&value.to_string(),active,Some(100.0/150.0),dpr),
            Draw::Mute(on,label) => { kit::boxed(&mut pm,r,7.0,if *on { sky.accent } else { sky.surface },1.0,edge,dpr); let t=kit::style(ui,10.0,if *on { sky.background } else { sky.foreground },dpr); kit::text(ui,&mut pm,label,r,Align::Centre,&t); }
            Draw::Label(text,pt) => { let t=kit::style(ui,*pt,sky.muted,dpr); kit::text(ui,&mut pm,text,r,Align::Left,&t); }
            Draw::Combo(text) => { kit::boxed(&mut pm,r,7.0,sky.surface,1.0,edge,dpr); let t=kit::style(ui,10.0,sky.foreground,dpr); kit::text(ui,&mut pm,text,(r.0+12.0,r.1,r.2-44.0,r.3),Align::Left,&t); kit::down_arrow(&mut pm,(r.0+r.2-18.0,r.1+r.3/2.0),sky.foreground,dpr); }
            Draw::Device(text,chosen) => { kit::boxed(&mut pm,r,3.0,sky.surface_raised,1.0,if *chosen { sky.light } else { sky.border },dpr); let t=kit::style(ui,10.0,if *chosen { sky.light } else { sky.foreground },dpr); kit::text(ui,&mut pm,text,(r.0+10.0,r.1,r.2-20.0,r.3),Align::Left,&t); }
            Draw::Switch(text,on) => { if active { kit::boxed(&mut pm,r,6.0,sky.background,0.9,sky.light,dpr); } let t=kit::style(ui,10.0,sky.foreground,dpr); kit::text(ui,&mut pm,text,(r.0,r.1,r.2-65.0,r.3),Align::Left,&t); kit::switch(ui,&mut pm,(r.0+r.2-50.0,r.1+6.0,50.0,26.0),*on,true,dpr); }
            Draw::Button(text) => { kit::boxed(&mut pm,r,7.0,sky.surface_raised,1.0,edge,dpr); let t=kit::style(ui,10.0,sky.foreground,dpr); kit::text(ui,&mut pm,text,r,Align::Centre,&t); }
            Draw::Gear => { kit::boxed(&mut pm,r,6.0,sky.surface,1.0,edge,dpr); kit::icon(ui,&mut pm,Some("Sky-Dark-Icons"),"preferences-system-symbolic",r,22,dpr); }
        }
        if r.1 == 16.0 && state.is_none_or(|s| !s.available) { kit::fill(&mut pm,r,0.0,sky.background,0.5,dpr); }
    }
    Some(pm)
}
