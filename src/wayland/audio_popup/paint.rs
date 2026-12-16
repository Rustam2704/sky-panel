use tiny_skia::{Pixmap, PixmapPaint, Transform};
use super::scene::{Draw, Hit, Item, Scene, WIDTH, HEIGHT};
use crate::data::pulse::AudioState;
use crate::items::audio::rasterise;
use crate::wayland::kit::scale::{BODY_PT, ICON, RADIUS};
use crate::wayland::kit::{self, Align, Look};
use crate::wayland::surfaces::Ui;

/// The row's icon is drawn this high (the owner's scale: an icon beside a slider is as tall as its text line).
const PICTURE: f64 = 24.0;
/// How much of the pressed-mute tint the surface keeps under it.
const MUTE_TINT: f64 = 0.35;
/// The mute button's icon of the row: the speaker, or the microphone.
fn mute_icon(row: usize) -> &'static str { if row == 0 { "audio-volume-muted-symbolic" } else { "microphone-sensitivity-muted-symbolic" } }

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
                kit::pad(&mut pm,r,RADIUS,look,&sky,dpr);
                if let (Some(svg),Some(s)) = (svg,state) {
                    // the speaker is 4:3; the microphone's own drawing fills about half of its square, so its square is larger
                    let (w, h) = if *row == 0 { (PICTURE*4.0/3.0, PICTURE) } else { (PICTURE*1.7, PICTURE*1.7) };
                    let (x, y) = (r.0+(r.2-w)/2.0, r.1+(r.3-h)/2.0);
                    if let Some(icon) = rasterise(svg,(w*dpr).round() as u32,(h*dpr).round() as u32) {
                        pm.draw_pixmap((x*dpr).round() as i32,(y*dpr).round() as i32,icon.as_ref(),&PixmapPaint { opacity: if *row == 0 && !s.available { 0.5 } else { 1.0 }, ..PixmapPaint::default() },Transform::identity(),None);
                    }
                }
            }
            Draw::Slider(value) => {
                let is_dragging = matches!(item.hit,Some(Hit::Slider(row)) if dragging == Some(row));
                kit::slider(ui,&mut pm,r,f64::from(*value)/150.0,&value.to_string(),look,is_dragging,Some(100.0/150.0),dpr);
            }
            Draw::Mute(row,on) => {
                // a mute that is on: the button is tinted with the danger colour and edged with it
                if *on && look.enabled {
                    kit::boxed(&mut pm,r,RADIUS,mix(sky.surface,sky.danger,MUTE_TINT),1.0,sky.danger,dpr);
                    kit::pad(&mut pm,r,RADIUS,look,&sky,dpr);
                } else {
                    kit::control(&mut pm,r,RADIUS,sky.surface,look,&sky,dpr);
                }
                single_colour_icon(ui,&mut pm,mute_icon(*row),r,sky.foreground,if !look.enabled { 0.5 } else if *on { 1.0 } else { 0.6 },dpr);
            }
            Draw::Combo(text) => { kit::control(&mut pm,r,RADIUS,sky.surface,look,&sky,dpr); let t=kit::style(ui,BODY_PT,sky.foreground,dpr); kit::text(ui,&mut pm,text,(r.0+12.0,r.1,r.2-44.0,r.3),Align::Left,&t); kit::down_arrow(&mut pm,(r.0+r.2-18.0,r.1+r.3/2.0),sky.foreground,dpr); }
            Draw::Switch(text,on) => { kit::pad(&mut pm,r,RADIUS,look,&sky,dpr); let t=kit::style(ui,BODY_PT,sky.foreground,dpr); kit::text(ui,&mut pm,text,kit::switch_label_rect(r),Align::Left,&t); kit::switch(ui,&mut pm,(r.0+r.2-62.0,r.1+(r.3-26.0)/2.0,50.0,26.0),*on,true,dpr); }
            Draw::Button(text) => { kit::control(&mut pm,r,RADIUS,sky.surface_raised,look,&sky,dpr); let t=kit::style(ui,BODY_PT,sky.foreground,dpr); kit::text(ui,&mut pm,text,(r.0+12.0,r.1,r.2-24.0,r.3),Align::Centre,&t); }
            Draw::Gear => { kit::control(&mut pm,r,RADIUS,sky.surface,look,&sky,dpr); kit::icon(ui,&mut pm,Some("Sky-Dark-Icons"),"preferences-system-symbolic",r,ICON as u32,dpr); }
            Draw::Device(..) => {}
        }
        if matches!(item.draw,Draw::Picture(0,..)|Draw::Slider(..)|Draw::Mute(..)) && r.1 < super::scene::MIC_Y && state.is_none_or(|s| !s.available) { kit::fill(&mut pm,r,0.0,sky.background,0.5,dpr); }
    }
    let devices: Vec<&Item> = scene.items.iter().filter(|item| matches!(item.draw,Draw::Device(..))).collect();
    if let (Some(first),Some(last)) = (devices.first(),devices.last()) {
        let r = (first.rect.0,first.rect.1-4.0,first.rect.2,last.rect.1+last.rect.3-first.rect.1+8.0);
        for (grow,alpha) in [(6.0,0.05),(4.0,0.10),(2.0,0.18)] {
            kit::fill(&mut pm,(r.0-grow,r.1-grow+2.0,r.2+2.0*grow,r.3+2.0*grow),8.0+grow,[0,0,0],alpha,dpr);
        }
        kit::boxed(&mut pm,r,8.0,sky.surface_raised,1.0,sky.border,dpr);
        for item in devices {
            let r=item.rect;
            let Draw::Device(text,chosen,selected)=&item.draw else { continue };
            let look=Look { hover: item.hit.as_ref() == hover || *selected, pressed: item.hit.as_ref() == pressed, ..Look::default() };
            let row=(r.0+4.0,r.1,r.2-8.0,r.3);
            if *chosen { kit::chosen_row(&mut pm,row,&sky,dpr); }
            kit::pad(&mut pm,row,RADIUS,look,&sky,dpr);
            let t=kit::style(ui,BODY_PT,sky.foreground,dpr);
            kit::text(ui,&mut pm,text,(r.0+16.0,r.1,r.2-48.0,r.3),Align::Left,&t);
            if *chosen { kit::check(&mut pm,(r.0+r.2-20.0,r.1+r.3/2.0),sky.light,dpr); }
        }
    }
    Some(pm)
}
fn mix(a: [u8;3], b: [u8;3], t: f64) -> [u8;3] { std::array::from_fn(|i| (f64::from(a[i])*(1.0-t)+f64::from(b[i])*t).round() as u8) }

/// A theme icon of the owner's set has its own colours (the muted speaker is red, the muted microphone grey): on a button that
/// shows a state only its shape matters, so it is drawn in one colour, `rgb`, at `opacity`.
fn single_colour_icon(ui: &mut Ui, pm: &mut Pixmap, name: &str, r: kit::R, rgb: [u8;3], opacity: f32, dpr: f64) {
    let Some(mut picture) = ui.icon_from(Some("Sky-Dark-Icons"),name,ICON as u32,dpr) else { return };
    for px in picture.data_mut().as_chunks_mut::<4>().0.iter_mut() {
        let alpha = u16::from(px[3]);
        for (channel, value) in px.iter_mut().zip(rgb) { *channel = (u16::from(value) * alpha / 255) as u8; }
    }
    let x = (r.0 + (r.2 - ICON) / 2.0) * dpr;
    let y = (r.1 + (r.3 - ICON) / 2.0) * dpr;
    pm.draw_pixmap(x.round() as i32,y.round() as i32,picture.as_ref(),&PixmapPaint { opacity, ..PixmapPaint::default() },Transform::identity(),None);
}
