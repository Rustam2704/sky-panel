use tiny_skia::Pixmap;
use super::{FavoritesMenu, scene::{Hit, Page, Scene, WIDTH}};
use crate::wayland::kit::{self, Align, Look};
use crate::wayland::surfaces::Ui;

pub fn render(menu: &FavoritesMenu, ui: &mut Ui, scene: &Scene, dpr: f64) -> Option<Pixmap> {
    let mut pm = Pixmap::new((f64::from(WIDTH) * dpr).ceil() as u32, (f64::from(scene.height) * dpr).ceil() as u32)?;
    let sky = ui.sky.clone();
    kit::boxed(&mut pm, (0.0, 0.0, f64::from(WIDTH), f64::from(scene.height)), 8.0, sky.background, 0.96, sky.border, dpr);
    let normal = kit::style(ui, 10.0, sky.foreground, dpr);
    let muted = kit::style(ui, 9.0, sky.muted, dpr);
    kit::text(ui, &mut pm, if scene.page == Page::Main { menu.label("menu.favorites.title", "Favorites") } else { menu.label("menu.favorites.add_title", "Add an application") }, (20.0, 10.0, 245.0, 32.0), Align::Left, &normal);
    if scene.page == Page::Main {
        kit::text(ui, &mut pm, menu.label("menu.favorites.at_login", "At login"), (270.0, 10.0, 91.0, 32.0), Align::Centre, &muted);
        kit::text(ui, &mut pm, menu.label("menu.favorites.desktop", "Desktop"), (365.0, 10.0, 88.0, 32.0), Align::Centre, &muted);
    }
    for item in &scene.items {
        let hit = item.hit;
        let look = Look { hover: menu.hover == Some(hit), pressed: menu.pressed == Some(hit), focus: menu.focus == Some(hit), ..Look::default() };
        match hit {
            Hit::Launch(i) => {
                kit::pad(&mut pm, item.rect, 7.0, look, &sky, dpr);
                if let Some(row) = menu.rows.get(i) {
                    if let Some(service) = &row.service { kit::icon(ui, &mut pm, None, &service.icon, item.icon?, 28, dpr); }
                    let name = row.service.as_ref().map(|s| s.name.as_str()).filter(|name| !name.is_empty()).unwrap_or(&row.favorite.section);
                    kit::text(ui, &mut pm, name, item.label, Align::Left, &normal);
                }
            }
            Hit::Autostart(i) => {
                if let Some(row) = menu.rows.get(i) {
                    kit::pad(&mut pm, item.rect, 7.0, look, &sky, dpr);
                    kit::switch(ui, &mut pm, (item.rect.0 + 26.0, item.rect.1 + 4.0, 50.0, 26.0), row.autostart, row.service.is_some(), dpr);
                }
            }
            Hit::Workspace(i) => {
                kit::control(&mut pm, item.rect, 6.0, sky.surface, look, &sky, dpr);
                if let Some(row) = menu.rows.get(i) {
                    let value = if row.favorite.workspace == 0 { "—".to_string() } else { row.favorite.workspace.to_string() };
                    kit::text(ui, &mut pm, &value, (item.rect.0 + 4.0, item.rect.1, 44.0, item.rect.3), Align::Centre, &normal);
                    kit::down_arrow(&mut pm, (item.rect.0 + 58.0, item.rect.1 + 17.0), sky.foreground, dpr);
                }
            }
            Hit::Remove(i) => {
                if menu.hover.is_some_and(|h| matches!(h, Hit::Launch(j) | Hit::Autostart(j) | Hit::Workspace(j) | Hit::Remove(j) if j == i)) || menu.focus == Some(hit) {
                    kit::pad(&mut pm, item.rect, 6.0, look, &sky, dpr);
                    kit::cross(&mut pm, item.rect, 5.0, sky.foreground, sky.surface, dpr);
                }
            }
            Hit::Search => {
                kit::control(&mut pm, item.rect, 6.0, sky.surface, Look { focus: true, ..look }, &sky, dpr);
                let value = if menu.search.value.is_empty() { menu.label("menu.favorites.search", "Search applications…") } else { &menu.search.value };
                let style = if menu.search.value.is_empty() { &muted } else { &normal };
                kit::text(ui, &mut pm, value, item.label, Align::Left, style);
                let chars: Vec<char> = menu.search.value.chars().collect();
                let caret = menu.search.cursor.min(chars.len());
                let before: String = chars[..caret].iter().collect();
                let x = item.label.0 + ui.shape(&before, &normal).width;
                if !menu.search.value.is_empty() {
                    kit::fill(&mut pm, (x.min(item.label.0 + item.label.2), item.rect.1 + 9.0, 1.0, item.rect.3 - 18.0), 0.0, sky.light, 1.0, dpr);
                }
            }
            Hit::Candidate(i) => {
                if let Some(service) = menu.filtered.get(i) {
                    kit::control(&mut pm, item.rect, 7.0, sky.surface, look, &sky, dpr);
                    kit::icon(ui, &mut pm, None, &service.icon, item.icon?, 28, dpr);
                    kit::text(ui, &mut pm, &service.name, item.label, Align::Left, &normal);
                }
            }
            Hit::Add | Hit::All | Hit::Back => {
                kit::control(&mut pm, item.rect, 7.0, sky.surface, look, &sky, dpr);
                let (key, fallback) = match hit { Hit::Add => ("menu.favorites.add", "+ Add an application"), Hit::All => ("menu.favorites.all", "All applications…"), _ => ("common.back", "Back") };
                kit::text(ui, &mut pm, menu.label(key, fallback), item.label, Align::Left, &normal);
            }
            Hit::Choose(_) => {}
        }
    }
    if let (Some(first), Some(last)) = (scene.chooser.first(), scene.chooser.last()) {
        let (x, y) = (first.rect.0 - 4.0, first.rect.1 - 4.0);
        kit::boxed(&mut pm, (x, y, first.rect.2 + 8.0, last.rect.1 + last.rect.3 - first.rect.1 + 8.0), 6.0, sky.background, 1.0, sky.border, dpr);
    }
    for item in &scene.chooser {
        let look = Look { hover: menu.hover == Some(item.hit), focus: menu.focus == Some(item.hit), ..Look::default() };
        kit::control(&mut pm, item.rect, 4.0, sky.surface, look, &sky, dpr);
        if let Hit::Choose(n) = item.hit { kit::text(ui, &mut pm, &if n == 0 { "—".into() } else { n.to_string() }, item.label, Align::Centre, &normal); }
    }
    Some(pm)
}
