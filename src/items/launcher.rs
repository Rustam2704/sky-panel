//! The launcher item (step 2.1a, inventory ITM-019, LAY-019, IND:589-596, S1-193): an own item of `panel.json` showing the icon of a
//! `.desktop` file as a `Kirigami.Icon` (`px(40)/1.4` logical box centred in the `px(44)/1.4` slot). The icon NAME is `Icon=` of
//! `<app>.desktop` (`settings::effective` resolves it and falls back to `application-x-executable`, critique #19); the click runs
//! `gtk-launch <app>` (INP-006, step 2.4a).
//!
//! The picture is the `Kirigami.Icon` path (step 2.R2, `render/icons/{kicontheme,kirigami}.rs`): KIconLoader lookup at the rounded logical
//! size and the window's scale, the QIcon pixmap at `size * dpr`, Kirigami's own scene graph node with the snapping vertex shader of
//! `icon.vert`; byte-equal to the original panel's pictures (tests/launcher_oracle.rs, bench `pixels`).

use std::path::PathBuf;

use tiny_skia::Pixmap;

use super::apple::GlyphPicture;
use super::clock::{picture_box, Placed};
use super::Item;
use crate::render::frame::IRect;
use crate::render::icons::{IconThemes, FALLBACK_ICON};

/// The icon theme chain Kirigami uses: `kdeglobals [Icons] Theme=` (the owner's is `Sky-Dark-Icons`, which inherits Papirus-Dark and
/// hicolor), else KDE's default `breeze`. `config_home` is `$XDG_CONFIG_HOME` or `~/.config`.
pub fn theme_chain(env: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let config = env("XDG_CONFIG_HOME").filter(|s| !s.is_empty()).map(PathBuf::from).or_else(|| env("HOME").filter(|h| !h.is_empty()).map(|h| PathBuf::from(h).join(".config")));
    let theme = config.and_then(|c| std::fs::read_to_string(c.join("kdeglobals")).ok()).and_then(|text| icons_theme(&text));
    vec![theme.unwrap_or_else(|| "breeze".to_string())]
}

/// `[Icons]` `Theme=` of a `kdeglobals` text.
pub fn icons_theme(text: &str) -> Option<String> {
    let mut in_icons = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(group) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            in_icons = group == "Icons";
        } else if in_icons && let Some(value) = line.strip_prefix("Theme=") {
            let value = value.trim();
            return (!value.is_empty()).then(|| value.to_string());
        }
    }
    None
}

/// `Kirigami.Icon { source: name || "application-x-executable" }` at the logical box of `placed`, as a pixmap and where it sits (the
/// device rectangle its snapped quad covers). `None` when the icon is of a kind the port does not translate (`render::icons::kirigami`).
pub fn icon_picture(themes: &mut IconThemes, chain: &[String], name: &str, placed: &Placed, dpr: f64) -> Option<(IRect, Pixmap)> {
    let chain: Vec<&str> = chain.iter().map(String::as_str).collect();
    let name = if name.is_empty() { FALLBACK_ICON } else { name };
    let view = placed.view_at(dpr);
    let ((x0, y0, x1, y1), pixmap) = match themes.kirigami_icon_at(&chain, name, (placed.picture.w, placed.picture.h), placed.node, dpr, &view) {
        Ok(drawn) => drawn,
        Err(why) => {
            // nothing is drawn for this launcher (an icon file of a kind the port does not translate): say so, never silently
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
