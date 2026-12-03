use tiny_skia::{Pixmap, PixmapPaint, Transform};
use super::scene::{Draw, Hit, Item, Scene, WIDTH, HEIGHT};
use crate::data::pulse::AudioState;
use crate::items::audio::rasterise;
use crate::wayland::kit::{self, Align, Look};
use crate::wayland::surfaces::Ui;

#[allow(clippy::too_many_arguments)]
pub fn render(ui: &mut Ui, scene: &Scene, state: Option<AudioState>, hover: Option<&Hit>, pressed: Option<&Hit>, focus: Option<&Hit>, dragging: Option<usize>, dpr: f64) -> Option<Pixmap> {
    let mut pm = Pixmap::new((f64::from(WIDTH)*dpr).ceil() as u32,(f64::from(HEIGHT)*dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm,(0.0,0.0,f64::from(WIDTH),f64::from(HEIGHT)),8.0,sky.background,0.9,sky.border,dpr);
    for item in &scene.items {
        if matches!(item.draw, Draw::Device(..)) { continue; }
        let r = item.rect;
        let look = Look { hover: item.hit.as_ref() == hover, pressed: item.hit.as_ref() == pressed, focus: item.hit.as_ref() == focus, enabled: item.hit.is_some() };
        match &item.draw {
            Draw::Picture(row, svg) => {
                kit::pad(&mut pm,r,8.0,look,&sky,dpr);
                if let (Some(svg),Some(s)) = (svg,state) {
                    // 10 % under the size that filled the hover pad edge to edge (owner, 03.12): the light pad shows round the picture
                    let (w, h, centre_y) = if *row == 0 { (64.0*0.9,48.0*0.9,r.1+24.0) } else { (85.0*0.9,85.0*0.9,r.1+25.5) };
                    let (x, y) = (r.0+(r.2-w)/2.0, centre_y-h/2.0);
                    if let Some(icon) = rasterise(svg,(w*dpr).round() as u32,(h*dpr).round() as u32) {
                        pm.draw_pixmap((x*dpr).round() as i32,(y*dpr).round() as i32,icon.as_ref(),&PixmapPaint { opacity: if *row == 0 && !s.available { 0.5 } else { 1.0 }, ..PixmapPaint::default() },Transform::identity(),None);
                    }
                }
            }
            Draw::Slider(value) => {
                let is_dragging = matches!(item.hit,Some(Hit::Slider(row)) if dragging == Some(row));
                kit::slider(ui,&mut pm,r,f64::from(*value)/150.0,&value.to_string(),look,is_dragging,Some(100.0/150.0),dpr);
            }
            Draw::Mute(on,label) => { kit::control(&mut pm,r,7.0,if *on { sky.danger } else { sky.surface },look,&sky,dpr); let t=kit::style(ui,10.0,sky.foreground,dpr); kit::text(ui,&mut pm,label,(r.0+8.0,r.1,r.2-16.0,r.3),Align::Centre,&t); }
            Draw::Label(text,pt) => { let t=kit::style(ui,*pt,sky.muted,dpr); kit::text(ui,&mut pm,text,r,Align::Left,&t); }
            Draw::Combo(text) => { kit::control(&mut pm,r,7.0,sky.surface,look,&sky,dpr); let t=kit::style(ui,10.0,sky.foreground,dpr); kit::text(ui,&mut pm,text,(r.0+12.0,r.1,r.2-44.0,r.3),Align::Left,&t); kit::down_arrow(&mut pm,(r.0+r.2-18.0,r.1+r.3/2.0),sky.foreground,dpr); }
            Draw::Switch(text,on) => { kit::pad(&mut pm,r,8.0,look,&sky,dpr); let t=kit::style(ui,10.0,sky.foreground,dpr); kit::text(ui,&mut pm,text,kit::switch_label_rect(r),Align::Left,&t); kit::switch(ui,&mut pm,(r.0+r.2-62.0,r.1+6.0,50.0,26.0),*on,true,dpr); }
            Draw::Button(text) => { kit::control(&mut pm,r,7.0,sky.surface_raised,look,&sky,dpr); let t=kit::style(ui,10.0,sky.foreground,dpr); kit::text(ui,&mut pm,text,(r.0+12.0,r.1,r.2-24.0,r.3),Align::Centre,&t); }
            Draw::Gear => { kit::control(&mut pm,r,6.0,sky.surface,look,&sky,dpr); kit::icon(ui,&mut pm,Some("Sky-Dark-Icons"),"preferences-system-symbolic",r,22,dpr); }
            Draw::Device(..) => {}
        }
        if matches!(item.draw,Draw::Picture(0,..)|Draw::Slider(..)|Draw::Mute(..)) && r.1 == 16.0 && state.is_none_or(|s| !s.available) { kit::fill(&mut pm,r,0.0,sky.background,0.5,dpr); }
    }
    let devices: Vec<&Item> = scene.items.iter().filter(|item| matches!(item.draw,Draw::Device(..))).collect();
    if let (Some(first),Some(last)) = (devices.first(),devices.last()) {
        let r = (first.rect.0-4.0,first.rect.1-4.0,first.rect.2+8.0,last.rect.1+last.rect.3-first.rect.1+8.0);
        for (grow,alpha) in [(6.0,0.05),(4.0,0.10),(2.0,0.18)] {
            kit::fill(&mut pm,(r.0-grow,r.1-grow+2.0,r.2+2.0*grow,r.3+2.0*grow),8.0+grow,[0,0,0],alpha,dpr);
        }
        kit::boxed(&mut pm,r,8.0,sky.surface_raised,1.0,sky.border,dpr);
        for item in devices {
            let r=item.rect;
            let Draw::Device(text,chosen,selected)=&item.draw else { continue };
            let look=Look { hover: item.hit.as_ref() == hover || *selected, pressed: item.hit.as_ref() == pressed, ..Look::default() };
            kit::pad(&mut pm,(r.0+2.0,r.1+1.0,r.2-4.0,r.3-2.0),6.0,look,&sky,dpr);
            let t=kit::style(ui,10.0,if *chosen { sky.light } else { sky.foreground },dpr);
            kit::text(ui,&mut pm,text,(r.0+12.0,r.1,r.2-40.0,r.3),Align::Left,&t);
            if *chosen { kit::check(&mut pm,(r.0+r.2-18.0,r.1+r.3/2.0),sky.light,dpr); }
        }
    }
    Some(pm)
}
