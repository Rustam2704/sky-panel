//! Plasma network list structure, icons and English strings.
use super::*;
use crate::render::text::{Raster, TextStyle};
use tiny_skia::{Color, Paint, PixmapPaint, Rect, Transform};

fn fill(pm: &mut Pixmap, dpr: f64, (x,y,w,h): (f64,f64,f64,f64), rgb: [u8;4]) {
    if let Some(r) = Rect::from_xywh((x*dpr) as f32,(y*dpr) as f32,(w*dpr) as f32,(h*dpr) as f32) {
        let mut p = Paint::default(); p.set_color(Color::from_rgba8(rgb[0],rgb[1],rgb[2],rgb[3]));
        pm.fill_rect(r,&p,Transform::identity(),None);
    }
}
fn line(ui: &mut Ui, pm: &mut Pixmap, text: &str, x:f64,y:f64, style:&TextStyle,max:f64) {
    let mut s=text.to_string();
    if ui.shape(&s,style).width>max {
        while !s.is_empty() && ui.shape(&format!("{s}…"),style).width>max { s.pop(); }
        s.push('…');
    }
    let run=ui.shape(&s,style); ui.engine.draw(pm,&run,style,x,y,Raster::Freetype);
}
fn icon(ui:&mut Ui,pm:&mut Pixmap,name:&str,x:f64,y:f64,size:u32,dpr:f64) {
    if let Some(picture)=ui.icon(name,size,dpr) {
        pm.draw_pixmap((x*dpr).round() as i32,(y*dpr).round() as i32,picture.as_ref(),&PixmapPaint::default(),Transform::identity(),None);
    }
}
fn wireless_icon(row:&WifiRow)->String {
    let n=if row.signal==0 {0} else if row.signal<20 {20} else if row.signal<40 {40}
        else if row.signal<60 {60} else if row.signal<80 {80} else {100};
    let suffix=if matches!(row.security,SecurityType::Open|SecurityType::Owe) {""} else {"-locked"};
    format!("network-wireless-{n}{suffix}")
}
fn device_state(state:u32)->&'static str {
    // uiutils.cpp:281-346.
    match state {
        0=>"Unknown",10=>"Unmanaged",20=>"Unavailable",30=>"Not connected",
        40=>"Preparing to connect",50=>"Configuring interface",60=>"Waiting for authorization",
        70=>"Setting network address",80=>"Checking further connectivity",
        90=>"Waiting for a secondary connection",100=>"Connected",
        110=>"Deactivating connection",120=>"Connection Failed",_=>"Error: Invalid state",
    }
}
fn last_used(timestamp:u64)->String {
    // uiutils.cpp:627-660: compare calendar days in local time, then en_US short date.
    if timestamp==0 {return "Never used".into()}
    let now=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(timestamp,|d|d.as_secs());
    let Some(today)=crate::data::clock::local(now as i64).map(|t|t.date) else {return "Never used".into()};
    let Some(then)=crate::data::clock::local(timestamp as i64).map(|t|t.date) else {return "Never used".into()};
    if today==then {
        let age=now.saturating_sub(timestamp);
        if age<3600 {let n=age/60; if n==1 {"Last used one minute ago".into()} else {format!("Last used {n} minutes ago")}}
        else {let n=age/3600; if n==1 {"Last used one hour ago".into()} else {format!("Last used {n} hours ago")}}
    } else if crate::data::clock::local(now.saturating_sub(86400) as i64).is_some_and(|t|t.date==then) {
        "Last used yesterday".into()
    } else {format!("Last used on {}/{}/{:02}",then.month,then.day,then.year%100)}
}
fn subtitle(row:&WifiRow)->String {
    // ConnectionItem.qml:290-313. The active speed text needs sampled device statistics.
    match row.state {
        WifiState::Connecting|WifiState::Deactivating=>device_state(row.device_state).into(),
        WifiState::Disconnected if row.saved_connection_path.is_some()=>last_used(row.last_used),
        WifiState::Failed(_)=>"Connection Failed".into(),
        WifiState::Connected=>"Connected".into(),
        WifiState::Disconnected=>crate::data::wifi_menu::security_label(row.security).into(),
    }
}
#[allow(clippy::too_many_arguments)]
pub(super) fn render(ui:&mut Ui,pm:&mut Pixmap,snapshot:&WifiSnapshot,lay:&Layout,
    expanded:Option<&WifiRowKey>,editing:Option<&WifiRowKey>,edit:&Edit,filter:&Edit,
    filter_focused:bool,hover:Option<&Hit>,dpr:f64) {
    let mut heading=ui.style(1.0,dpr); heading.bold=true;
    let base=ui.style(1.0,dpr);
    let mut muted=ui.style(0.83,dpr); muted.colour=[165,179,190,255];
    let mut accent=ui.style(0.88,dpr); accent.colour=[96,195,239,255];
    for (section,y) in &lay.sections {
        if *y>=LIST_TOP && *y<lay.bottom {
            fill(pm,dpr,(PAD,*y,WIDTH as f64-2.0*PAD,SECTION),[13,23,31,255]);
            line(ui,pm,section,PAD+10.0,y+6.0,&heading,250.0);
        }
    }
    if snapshot.rows.is_empty() {
        let (message,glyph)=if snapshot.airplane==Some(true) {("Airplane mode is enabled","network-flightmode-on")}
            else if !snapshot.hardware_enabled||!snapshot.wireless_enabled {("Wi-Fi is deactivated","network-wireless-off")}
            else if !filter.value.is_empty() {("No matches","edit-none")}
            else {("Looking for Wi-Fi networks","view-refresh-symbolic")};
        icon(ui,pm,glyph,166.0,126.0,48,dpr);
        line(ui,pm,message,39.0,190.0,&base,302.0);
        if let Some(error)=&snapshot.error {line(ui,pm,error,39.0,215.0,&muted,302.0);}
    }
    for (key,y,height) in &lay.rows {
        let Some(row)=snapshot.rows.iter().find(|r|&r.key==key) else {continue};
        if *y>=lay.bottom||y+height<=LIST_TOP {continue}
        let selected=expanded==Some(key);
        let hovered=matches!(hover,Some(Hit::Row(k)|Hit::Connect(k)) if k==key);
        if hovered||selected {fill(pm,dpr,(PAD+3.0,*y,WIDTH as f64-2.0*PAD-6.0,*height),
            if hovered {[27,53,69,255]} else {[21,40,52,255]});}
        if y+ROW>=LIST_TOP&&*y<lay.bottom {
            icon(ui,pm,&wireless_icon(row),PAD+13.0,y+15.0,32,dpr);
            let name=if row.name.is_empty(){&row.ssid}else{&row.name};
            let sub=subtitle(row);
            line(ui,pm,name,63.0,y+8.0,&base,181.0);
            line(ui,pm,&sub,63.0,y+31.0,&muted,181.0);
            if hovered||selected {
                let connect=matches!(row.state,WifiState::Disconnected|WifiState::Failed(_));
                icon(ui,pm,if connect {"network-connect-symbolic"}else{"network-disconnect-symbolic"},254.0,y+17.0,20,dpr);
                line(ui,pm,if connect {"Connect"}else{"Disconnect"},278.0,y+18.0,&accent,69.0);
            }
            icon(ui,pm,if selected {"collapse"}else{"expand"},359.0,y+19.0,16,dpr);
        }
        if editing==Some(key) {
            let fy=y+ROW+8.0;
            if fy>=LIST_TOP&&fy+36.0<lay.bottom {
                fill(pm,dpr,(42.0,fy,206.0,36.0),[14,24,32,255]);
                let shown=edit.shown();
                line(ui,pm,if edit.value.is_empty(){"Password"}else{&shown},51.0,fy+8.0,
                    if edit.value.is_empty(){&muted}else{&base},184.0);
                let before:String=shown.chars().take(edit.cursor).collect();
                let caret=(51.0+ui.shape(&before,&base).width).min(236.0);
                fill(pm,dpr,(caret,fy+7.0,1.0,21.0),[96,195,239,255]);
                fill(pm,dpr,(250.0,fy,43.0,36.0),[31,51,63,255]);
                line(ui,pm,if edit.show{"Hide"}else{"Show"},254.0,fy+9.0,&muted,37.0);
            }
        } else if selected {
            // ConnectionItem.qml:125-158 and DetailsText.qml:44-104.
            // Without traffic samples the Details content is the useful default.
            let mut detail_y=y+ROW+4.0;
            for section in &row.details {
                line(ui,pm,&section.title,63.0,detail_y,&heading,275.0);
                detail_y+=24.0;
                for (label,value) in &section.entries {
                    line(ui,pm,&format!("{label}:"),63.0,detail_y,&muted,137.0);
                    line(ui,pm,value,207.0,detail_y,&base,141.0);
                    detail_y+=22.0;
                }
            }
            if let WifiState::Failed(reason)=&row.state {
                line(ui,pm,reason,63.0,detail_y+2.0,&muted,288.0);
            }
        }
    }
    // Fixed heading and toolbar clip the scroll view.
    fill(pm,dpr,(0.0,0.0,WIDTH as f64,LIST_TOP),[0,0,0,255]);
    fill(pm,dpr,(0.0,lay.bottom,WIDTH as f64,f64::from(lay.height)-lay.bottom),[0,0,0,255]);
    icon(ui,pm,if snapshot.wireless_enabled{"network-wireless-on"}else{"network-wireless-off"},18.0,13.0,27,dpr);
    let enabled=snapshot.wireless_enabled&&snapshot.hardware_enabled&&snapshot.airplane!=Some(true);
    fill(pm,dpr,(61.0,14.0,49.0,25.0),if enabled {[13,142,203,255]}else{[62,69,76,255]});
    fill(pm,dpr,(if enabled {85.0}else{63.0},16.0,21.0,21.0),[240,247,251,255]);
    if snapshot.scanning {icon(ui,pm,"view-refresh-symbolic",334.0,14.0,24,dpr);}
    fill(pm,dpr,(PAD,HEADER+3.0,WIDTH as f64-PAD*2.0,34.0),[19,29,37,255]);
    icon(ui,pm,"edit-find",PAD+6.0,HEADER+9.0,20,dpr);
    line(ui,pm,if filter.value.is_empty(){"Search"}else{&filter.value},PAD+35.0,HEADER+8.0,
        if filter.value.is_empty(){&muted}else{&base},WIDTH as f64-77.0);
    if filter_focused {fill(pm,dpr,(PAD,HEADER+37.0,WIDTH as f64-PAD*2.0,2.0),[13,142,203,255]);}
    fill(pm,dpr,(PAD,LIST_TOP-1.0,WIDTH as f64-PAD*2.0,1.0),[63,79,91,255]);
    if lay.total>lay.bottom-LIST_TOP {
        let viewport=lay.bottom-LIST_TOP; let bar_h=(viewport*viewport/lay.total).max(24.0);
        let scroll=LIST_TOP-lay.sections.first().map_or(LIST_TOP,|s|s.1);
        let bar_y=LIST_TOP+(viewport-bar_h)*scroll/(lay.total-viewport);
        fill(pm,dpr,(WIDTH as f64-7.0,bar_y,3.0,bar_h),[100,133,150,255]);
    }
}
