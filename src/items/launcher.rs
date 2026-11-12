//! The launcher item (step 2.1a, inventory ITM-019, LAY-019, IND:589-596, S1-193): an own item of `panel.json` showing the icon of a
//! `.desktop` file as a `Kirigami.Icon` (`px(40)/1.4` logical box centred in the `px(44)/1.4` slot). The icon NAME is `Icon=` of
//! `<app>.desktop` (`settings::effective` resolves it and falls back to `application-x-executable`, critique #19); the click runs
//! `gtk-launch <app>` (INP-006, step 2.4a).
//!
//! The picture uses Kirigami's geometry and sampling, with a launcher-specific lookup at its drawn device size:
//! SVG first, else the nearest larger bitmap. An SVG is drawn by resvg, like every program icon in the dock and the tray
//! (owner 12.11). Oracle tests check the source and the rendered pixels.

use tiny_skia::Pixmap;

use super::apple::GlyphPicture;
use super::clock::{picture_box, Placed};
use super::Item;
use crate::render::frame::IRect;
use crate::render::icons::{IconThemes, FALLBACK_ICON};

/// `Kirigami.Icon { source: name || "application-x-executable" }` at the logical box of `placed`, as a pixmap and where it sits (the
/// device rectangle its snapped quad covers). `None` when no icon file is found or it cannot be read (`render::icons::kirigami`).
pub fn icon_picture(themes: &mut IconThemes, chain: &[String], name: &str, placed: &Placed, dpr: f64) -> Option<(IRect, Pixmap)> {
    let chain: Vec<&str> = chain.iter().map(String::as_str).collect();
    let name = if name.is_empty() { FALLBACK_ICON } else { name };
    let view = placed.view_at(dpr);
    let ((x0, y0, x1, y1), pixmap) = match themes.launcher_icon_at(&chain, name, (placed.picture.w, placed.picture.h), placed.node, dpr, &view) {
        Ok(drawn) => drawn,
        Err(why) => {
            // nothing is drawn for this launcher (no icon file, or one that cannot be read): say so, never silently
            crate::log::warn("launcher-icon-not-drawn", &[("icon", name), ("reason", &why)]);
            return None;
        }
    };
    Some((IRect::new(x0, y0, x1, y1), pixmap))
}

pub struct LauncherItem {
    glyph: GlyphPicture,
    app: String,
}

impl LauncherItem {
    /// `placed`: the layout's `Slot.glyph` (`px(40)` square); `icon`: what [`icon_picture`] made (`None`: the icon was not found, nothing
    /// is drawn); `app`: the desktop id (`gtk-launch <app>`).
    pub fn new(placed: impl Into<Placed>, dpr: f64, icon: Option<(IRect, Pixmap)>, app: &str) -> LauncherItem {
        let placed: Placed = placed.into();
        let glyph = match icon {
            Some((bounds, pixmap)) => GlyphPicture::from_pixmap(bounds, Some(pixmap)),
            None => GlyphPicture::from_pixmap(picture_box(placed, dpr).0, None),
        };
        LauncherItem { glyph, app: app.to_string() }
    }

    /// `gtk-launch <app>`: what a click runs (INP-006).
    pub fn command(&self) -> String {
        format!("gtk-launch {}", self.app)
    }

    pub fn app(&self) -> &str {
        &self.app
    }

    /// The picture on screen (premultiplied RGBA, before the item's opacity).
    pub fn drawn(&self) -> Option<&Pixmap> {
        self.glyph.drawn()
    }
}

impl Item for LauncherItem {
    fn kind(&self) -> &str {
        "launcher"
    }

    fn bounds(&self) -> IRect {
        self.glyph.bounds()
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("launcher", self.glyph.bounds())]
    }

    fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        self.glyph.set_lit(lit)
    }

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        self.glyph.paint(canvas, clip);
    }
}
