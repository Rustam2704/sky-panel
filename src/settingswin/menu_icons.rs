//! The «Menu icons» section of the Icons page (the details of the `battery` and `audio` items) and the dialog that changes one row's
//! picture. The data rules are in `models.rs` (`menu_icon_slots`, `menu_icon_call`); the pictures are those of `render::menu_icons`,
//! drawn here in the menus' colours on a small dark swatch, as they look in the menu.

use serde_json::Value;
use tiny_skia::Pixmap;

use super::composite::FIELD_H;
use super::dialogs::DialogOut;
use super::geom::Rect;
use super::kit::{Align, Gui, T};
use super::models::{self, ScreenEntry, SlotName};
use super::scrollbar::ScrollLook;
use crate::data::strings::Strings;
use crate::render::menu_icons::{self as pictures, Glyph, Source};

/// A line of the section: the swatch, the name over the choice, the two buttons.
pub const ROW: f64 = 38.0;
/// The «Menu icons:» line above the rows.
const HEAD_H: f64 = 26.0;
const SWATCH: f64 = 32.0;
const PREVIEW: u32 = 24;
const CHANGE_W: f64 = 92.0;
const RESET_W: f64 = 70.0;
/// The bar of the scrolled section sits at the right edge, the buttons stay clear of it.
const BAR_GAP: f64 = 10.0;

/// What the user did in the section.
pub enum Out {
    /// `Change…` of this slot, under this name
    Change { slot: String, title: String },
    /// `Reset` of this slot
    Reset(String),
}

/// The name a slot is shown under.
pub fn slot_title(strings: &Strings, name: &SlotName) -> String {
    match name {
        SlotName::Key(k) => strings.t(k).to_string(),
        SlotName::Plain(s) => s.clone(),
    }
}

/// What a stored choice is called in the list: the panel's glyph by its id, a theme icon by its name, a file by its file name.
fn choice_text(value: &str) -> String {
    match pictures::parse(value) {
        Some(Source::Builtin(g)) => g.id().to_string(),
        Some(Source::File(p)) => p.file_name().map_or_else(|| value.to_string(), |n| n.to_string_lossy().into_owned()),
        Some(Source::Theme(_)) | None => value.to_string(),
    }
}

impl Gui<'_> {
    /// The picture of a row at `px` logical px with its corner at (`x`, `y`): the chosen one (a glyph of the panel, a theme icon, a
    /// file), else the `auto` glyph. Pictures are kept between passes (a glyph is rasterised once, not on every pointer move).
    pub fn menu_picture(&mut self, chosen: Option<&str>, auto: Glyph, px: u32, x: f64, y: f64) {
        if !self.paint {
            return;
        }
        let key = (format!("menu-picture|{}|{}", chosen.unwrap_or(""), auto.id()), px, self.dpr.to_bits());
        if !self.st.icons.contains_key(&key) {
            let made = self.make_menu_picture(chosen, auto, px);
            self.st.icons.insert(key.clone(), made);
        }
        if let Some(Some(pm)) = self.st.icons.get(&key).cloned() {
            self.picture(&pm, x, y);
        }
    }

    /// As the menus take it (`row_icon` of the power and sound menus): the choice, or the `auto` glyph when there is none or it cannot be made.
    fn make_menu_picture(&mut self, chosen: Option<&str>, auto: Glyph, px: u32) -> Option<Pixmap> {
        let sky = &self.ui.sky;
        let pal = pictures::Palette { light: sky.light, secondary: crate::wayland::wifi_popup::kit::secondary(sky), foreground: sky.foreground, warning: sky.warning };
        let side = (f64::from(px) * self.dpr).round() as u32;
        let picked = match chosen.and_then(pictures::parse) {
            Some(Source::Builtin(g)) => pictures::builtin(g, &pal, side),
            Some(Source::Theme(name)) => self.ui.icon_from(None, &name, px, self.dpr),
            Some(Source::File(path)) => std::fs::read(&path)
                .ok()
                .and_then(|bytes| crate::render::icons::rasterize_svg(&bytes, side, side))
                .or_else(|| crate::render::icons::icon_pixmap(&path, side, side)),
            None => None,
        };
        picked.or_else(|| pictures::builtin(auto, &pal, side))
    }

    /// A dark rounded swatch (the menu's black) with a picture centred in it.
    fn swatch(&mut self, r: Rect, chosen: Option<&str>, auto: Glyph, px: u32) {
        self.fill(r, 4.0, self.pal.field);
        self.stroke(r, 4.0, self.pal.border, 1.0);
        let side = f64::from(px);
        self.menu_picture(chosen, auto, px, r.x + ((r.w - side) / 2.0).trunc(), r.y + ((r.h - side) / 2.0).trunc());
    }
}

/// The section in `region` (a scrolled area: the rows keep their size, the bar and the wheel move them). `sel` is the selected item.
#[allow(clippy::too_many_arguments)]
pub fn section(g: &mut Gui, region: Rect, strings: &Strings, sel: &Value, slots: &[(String, SlotName)], screens: &[ScreenEntry], enabled: bool) -> Option<Out> {
    let content = HEAD_H + ROW * slots.len() as f64;
    let id = g.id("icons.micons");
    let look = ScrollLook::sky(g.pal);
    let track = look.track(region);
    let mut off = g.scroll_offset(id, region, content);
    off = g.scrollbar_input(id ^ 0x5b, track, content, region.h, off, &look);
    g.st.scroll.insert(id, off);
    let mut out = None;
    let (x0, right) = (region.x + 16.0, region.right() - 16.0 - if content > region.h { BAR_GAP } else { 0.0 });
    g.clipped(region, |g| {
        let head = format!("{}:", strings.t("settings.menu_icons"));
        g.text_in(Rect::new(x0, region.y - off, right - x0, HEAD_H), &head, T::NORMAL, Align::Left);
        for (i, (slot, name)) in slots.iter().enumerate() {
            let y = region.y + HEAD_H + i as f64 * ROW - off;
            if y + ROW < region.y || y > region.bottom() {
                continue;
            }
            let chosen = models::menu_icon_of(sel, slot);
            g.swatch(Rect::new(x0, y + 3.0, SWATCH, SWATCH), chosen, models::auto_glyph(slot, screens), PREVIEW);
            let reset_r = Rect::new(right - RESET_W, y + (ROW - FIELD_H) / 2.0, RESET_W, FIELD_H);
            let change_r = Rect::new(reset_r.x - 6.0 - CHANGE_W, reset_r.y, CHANGE_W, FIELD_H);
            let tx = x0 + SWATCH + 8.0;
            let tw = (change_r.x - 8.0 - tx).max(0.0);
            let title = slot_title(strings, name);
            g.text_in(Rect::new(tx, y + 1.0, tw, 18.0), &title, T::NORMAL, Align::Left);
            let (shown, t) = match chosen {
                Some(v) => (choice_text(v), T::SMALL.dim(1.4)),
                None => (strings.t("settings.menu_icons.auto").to_string(), T::SMALL),
            };
            g.text_in(Rect::new(tx, y + 19.0, tw, 16.0), &shown, t, Align::Left);
            if g.button(&format!("micons.change.{slot}"), change_r, None, strings.t("settings.menu_icons.change"), enabled) {
                out = Some(Out::Change { slot: slot.clone(), title });
            }
            if g.button(&format!("micons.reset.{slot}"), reset_r, None, strings.t("settings.menu_icons.reset"), enabled && chosen.is_some()) {
                out = Some(Out::Reset(slot.clone()));
            }
        }
    });
    g.paint_scrollbar(id ^ 0x5b, track, content, region.h, off, &look);
    out
}

// =====================================================================================================================================
// The dialog

const GLYPH_BOX: f64 = 48.0;
const GLYPH_GAP: f64 = 8.0;
const GLYPH_PX: u32 = 32;

/// The open dialog of one row.
pub struct IconChooser {
    /// the item (`battery` or `audio`) and the slot it changes
    pub item: String,
    pub slot: String,
    title: String,
    chosen: Option<String>,
    text: String,
}

impl IconChooser {
    pub fn open(item: &str, slot: &str, title: String, chosen: Option<&str>) -> IconChooser {
        // a theme icon or a file is shown in the field to be edited; a glyph of the panel is shown outlined in the grid
        let text = chosen.filter(|v| !matches!(pictures::parse(v), Some(Source::Builtin(_)))).unwrap_or("").to_string();
        IconChooser { item: item.to_string(), slot: slot.to_string(), title, chosen: chosen.map(str::to_string), text }
    }

    /// The value to store once the dialog is accepted, `None` while it is open or cancelled; the bool says whether it is closed.
    pub fn frame(&mut self, g: &mut Gui, win: Rect, strings: &Strings) -> (bool, Option<String>) {
        let grid_w = Glyph::ALL.len() as f64 * GLYPH_BOX + (Glyph::ALL.len() as f64 - 1.0) * GLYPH_GAP;
        let f = g.dialog_frame(win, (grid_w + 32.0, 250.0), &self.title);
        let x = f.x + 16.0;
        let mut picked = None;
        let mut hovered = None;
        let current = self.chosen.as_deref().and_then(pictures::parse);
        for (i, glyph) in Glyph::ALL.into_iter().enumerate() {
            let r = Rect::new(x + i as f64 * (GLYPH_BOX + GLYPH_GAP), f.y + 54.0, GLYPH_BOX, GLYPH_BOX);
            let (clicked, hit) = g.clickable(g.id(&format!("micons.glyph.{}", glyph.id())), r, true);
            g.swatch(r, Some(&pictures::value_of(glyph)), glyph, GLYPH_PX);
            if current == Some(Source::Builtin(glyph)) {
                g.stroke(r, 4.0, g.pal.light, 2.0);
            } else if hit {
                g.stroke(r, 4.0, g.pal.accent, 2.0);
            }
            if hit {
                hovered = Some(glyph);
            }
            if clicked {
                picked = Some(pictures::value_of(glyph));
            }
        }
        let caption = hovered.map_or_else(|| self.auto_caption(strings), |h| h.id().to_string());
        g.text_in(Rect::new(x, f.y + 54.0 + GLYPH_BOX + 6.0, f.w - 32.0, 20.0), &caption, T::SMALL, Align::Left);

        let y = f.y + 148.0;
        g.text_in(Rect::new(x, y, f.w - 32.0, 22.0), strings.t("settings.menu_icons.custom"), T::NORMAL, Align::Left);
        let field = Rect::new(x, y + 24.0, f.w - 32.0, FIELD_H);
        let finished = g.text_field("micons.custom", field, &mut self.text, "input-touchpad or ~/icons/touchpad.svg", true).finished;
        let valid = !self.text.trim().is_empty();
        let out = match g.dialog_buttons(f, valid) {
            DialogOut::None => g.dialog_keys_after_field(valid, finished),
            o => o,
        };
        if let Some(v) = picked {
            return (true, Some(v));
        }
        match out {
            DialogOut::Accept => (true, Some(self.text.trim().to_string())),
            DialogOut::Cancel => (true, None),
            DialogOut::None => (false, None),
        }
    }

    /// What the line under the grid says while no glyph is hovered.
    fn auto_caption(&self, strings: &Strings) -> String {
        match &self.chosen {
            Some(v) => choice_text(v),
            None => strings.t("settings.menu_icons.auto").to_string(),
        }
    }
}
