use tiny_skia::{Pixmap, PixmapPaint, Transform};
use super::scene::{Draw, Hit, Item, Scene, WIDTH, HEIGHT};
use crate::data::pulse::AudioState;
use crate::items::audio::rasterise;
use crate::wayland::kit::scale::{BODY_PT, ICON, INSET, PAD, RADIUS};
use crate::wayland::kit::{self, Align, ButtonKind, Look};
use crate::wayland::surfaces::Ui;

/// The speaker starts at PAD (4:3, 24 px wide, so 18 px high); the microphone's own drawing fills about half of its
/// square, so its square is larger: both are about as high as the other looks.
const SPEAKER: (f64, f64) = (24.0, 18.0);
const MICROPHONE: f64 = 31.0;
/// The width of the microphone drawing's ink: it is centred so that its left edge stands at PAD like the speaker's.
const MICROPHONE_INK: f64 = 12.5;
/// How strongly the danger colour tints a mute button that is on.
const MUTE_TINT: f64 = 0.20;
/// The 100 % mark across the trough is this high (the trough is 8).
const MARK_HEIGHT: f64 = 12.0;
/// The mute button's icon of the row: the speaker, or the microphone.
fn mute_icon(row: usize) -> &'static str { if row == 0 { "audio-volume-muted-symbolic" } else { "microphone-sensitivity-muted-symbolic" } }

#[allow(clippy::too_many_arguments)]
pub fn render(ui: &mut Ui, scene: &Scene, state: Option<AudioState>, hover: Option<&Hit>, pressed: Option<&Hit>, focus: Option<&Hit>, dragging: Option<usize>, dpr: f64) -> Option<Pixmap> {
    let mut pm = Pixmap::new((f64::from(WIDTH)*dpr).ceil() as u32,(f64::from(HEIGHT)*dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm,(0.0,0.0,f64::from(WIDTH),f64::from(HEIGHT)),8.0,sky.background,0.9,sky.border,dpr);
    // a list that is open: the field it hangs from stays lit over a scrim that darkens the rest of the menu
    let open = scene.items.iter().find_map(|item| match item.hit { Some(Hit::Device(kind, _)) => Some(kind), _ => None });
    let mut order: Vec<&Item> = scene.items.iter().collect();
    if let Some(kind) = open {
        order.sort_by_key(|item| item.hit == Some(Hit::Combo(kind)));
    }
    let combo_open = |item: &Item| open.is_some() && item.hit == open.map(Hit::Combo);
    let mut scrimmed = false;
    for item in order {
        if matches!(item.draw, Draw::Device(..)) { continue; }
        if open.is_some() && !scrimmed && combo_open(item) {
            kit::fill(&mut pm,(0.0,0.0,f64::from(WIDTH),f64::from(HEIGHT)),8.0,sky.background,0.55,dpr);
            scrimmed = true;
        }
        let r = item.rect;
        let look = Look { hover: item.hit.as_ref() == hover, pressed: item.hit.as_ref() == pressed, focus: item.hit.as_ref() == focus || combo_open(item), enabled: item.hit.is_some() };
        match &item.draw {
            Draw::Picture(row, svg) => {
                kit::pad(&mut pm,r,RADIUS,look,&sky,dpr);
                if let (Some(svg),Some(s)) = (svg,state) {
                    let (w, h) = if *row == 0 { SPEAKER } else { (MICROPHONE, MICROPHONE) };
                    // the speaker's left edge stands at PAD, the microphone is centred on the icon column
                    let x = if *row == 0 { PAD } else { PAD + MICROPHONE_INK / 2.0 - w/2.0 };
                    let y = r.1+(r.3-h)/2.0;
                    if let Some(icon) = rasterise(svg,(w*dpr).round() as u32,(h*dpr).round() as u32) {
                        pm.draw_pixmap((x*dpr).round() as i32,(y*dpr).round() as i32,icon.as_ref(),&PixmapPaint { opacity: if *row == 0 && !s.available { 0.5 } else { 1.0 }, ..PixmapPaint::default() },Transform::identity(),None);
                    }
                }
            }
            Draw::Slider(value,muted) => {
                let is_dragging = matches!(item.hit,Some(Hit::Slider(row)) if dragging == Some(row));
                let dim = *muted || !look.enabled;
                slider(ui,&mut pm,r,f64::from(*value)/150.0,look,is_dragging,dim,100.0/150.0,dpr);
                // the number: BODY, in cells of its own, in the last 40 px of the box (the kit's slider has the same)
                let mut style = kit::style(ui,BODY_PT,if dim { sky.muted } else { sky.foreground },dpr);
                style.tabular_figures = true;
                kit::text(ui,&mut pm,&value.to_string(),(r.0 + r.2 - 40.0,r.1,40.0,r.3),Align::Right,&style);
            }
            Draw::Mute(row,on) => {
                // a mute that is on: a danger tint under the button and its icon in danger; nothing else changes
                if *on && look.enabled { kit::fill(&mut pm,r,RADIUS,sky.danger,MUTE_TINT,dpr); }
                kit::pad(&mut pm,r,RADIUS,look,&sky,dpr);
                let (colour,opacity) = if *on { (sky.danger,1.0) } else { (sky.foreground,if look.enabled { 0.6 } else { 0.5 }) };
                single_colour_icon(ui,&mut pm,mute_icon(*row),r,colour,opacity,dpr);
            }
            Draw::Combo(text) => { kit::control(&mut pm,r,RADIUS,sky.surface,look,&sky,dpr); let t=kit::style(ui,BODY_PT,sky.foreground,dpr); kit::text(ui,&mut pm,text,(r.0+12.0,r.1,r.2-44.0,r.3),Align::Left,&t); kit::down_arrow(&mut pm,(r.0+r.2-18.0,r.1+r.3/2.0),sky.foreground,dpr); }
            Draw::Switch(text,on) => { kit::pad(&mut pm,r,RADIUS,look,&sky,dpr); let t=kit::style(ui,BODY_PT,sky.foreground,dpr); kit::text(ui,&mut pm,text,(r.0+INSET,r.1,r.2-2.0*INSET-48.0,r.3),Align::Left,&t); kit::switch(ui,&mut pm,(r.0,r.1,r.2-INSET,r.3),*on,true,dpr); }
            Draw::Button(text) => kit::text_button(ui,&mut pm,r,text,ButtonKind::Filled,look,dpr),
            Draw::Gear => kit::icon_button(ui,&mut pm,r,Some("Sky-Dark-Icons"),"preferences-system-symbolic",look,dpr),
            Draw::Device(..) => {}
        }
        if matches!(item.draw,Draw::Picture(0,..)|Draw::Slider(..)|Draw::Mute(..)) && r.1 < super::scene::MIC_Y && state.is_none_or(|s| !s.available) { kit::fill(&mut pm,r,0.0,sky.background,0.5,dpr); }
    }
    let devices: Vec<&Item> = scene.items.iter().filter(|item| matches!(item.draw,Draw::Device(..))).collect();
    if let Some(first) = devices.first() {
        // the list: opaque, framed, with a shadow, as wide as its field and as high as its rows
        let (pad, count) = (super::scene::LIST_PAD, devices.len() as f64);
        let r = (first.rect.0-pad,first.rect.1-pad,first.rect.2+2.0*pad,count*super::scene::DEVICE_ROW_HEIGHT+2.0*pad);
        for (grow,alpha) in [(6.0,0.05),(4.0,0.10),(2.0,0.18)] {
            kit::fill(&mut pm,(r.0-grow,r.1-grow+2.0,r.2+2.0*grow,r.3+2.0*grow),RADIUS+grow,[0,0,0],alpha,dpr);
        }
        kit::boxed(&mut pm,r,RADIUS+2.0,sky.surface_raised,1.0,sky.border,dpr);
        for item in devices {
            let r=item.rect;
            let Draw::Device(text,chosen,selected)=&item.draw else { continue };
            let look=Look { hover: item.hit.as_ref() == hover || *selected, pressed: item.hit.as_ref() == pressed, ..Look::default() };
            if *chosen { kit::chosen_row(&mut pm,r,&sky,dpr); }
            kit::pad(&mut pm,r,RADIUS,look,&sky,dpr);
            let t=kit::style(ui,BODY_PT,sky.foreground,dpr);
            kit::text(ui,&mut pm,text,(r.0+INSET,r.1,r.2-2.0*INSET,r.3),Align::Left,&t);
        }
    }
    Some(pm)
}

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

/// `.sky-menu scale` without its number (the row draws that): the trough, the part left of the thumb in the light colour, the
/// 100 % mark across the trough, the thumb. A `dim` slider (the source is muted or unavailable) is drawn in the muted colour.
#[allow(clippy::too_many_arguments)]
fn slider(ui: &mut Ui, pm: &mut Pixmap, r: kit::R, fraction: f64, look: Look, dragging: bool, dim: bool, mark: f64, dpr: f64) {
    let sky = ui.sky.clone();
    // the geometry of `kit::slider`: the trough ends 56 px before the box's end, the number stands in the last 40
    let trough = (r.0 + super::scene::TROUGH_INSET, r.1 + (r.3 - 8.0) / 2.0, (r.2 - 67.0).max(1.0), 8.0);
    kit::boxed(pm, trough, 4.0, sky.surface, 1.0, if (look.hover || look.focus || dragging) && !dim { sky.light } else { sky.border }, dpr);
    let travel = trough.2 - 8.0;
    let centre = trough.0 + 4.0 + travel * fraction.clamp(0.0, 1.0);
    kit::fill(pm, (trough.0 + 1.0, trough.1 + 1.0, (centre - trough.0 - 1.0).max(0.0), 6.0), 3.0, if dim { sky.muted } else { sky.light }, 1.0, dpr);
    let x = trough.0 + 4.0 + travel * mark;
    kit::fill(pm, (x - 0.75, trough.1 + (trough.3 - MARK_HEIGHT) / 2.0, 1.5, MARK_HEIGHT), 0.75, kit::secondary(&sky), 1.0, dpr);
    if dragging { kit::fill(pm, (centre - 17.0, r.1 + r.3 / 2.0 - 17.0, 34.0, 34.0), 17.0, sky.light, 0.20, dpr); }
    kit::disc(pm, (centre, r.1 + r.3 / 2.0), if look.hover || dragging { 12.0 } else { 11.0 }, if dim { sky.muted } else { sky.foreground }, dpr);
}
