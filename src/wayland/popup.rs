//! The right-click menu of the panel's items (plan step 2.5b): one `xdg_popup` with a grab, parented to the panel's layer surface, with
//! one entry "Configure Sky Panel…" (S1 section 4, the LOCKED panel: 192 x 37; the stock containment entries "Add or Manage Widgets…" /
//! "Show Panel Configuration" exist only while the panel is unlocked, which the owner's panel never is: D-4).
//!
//! The wire is the original's (probe 0.9 (e), `oracle/probes/rclick/`): `xdg_positioner` with `set_anchor_rect(x, y, 1, 1)` at the click,
//! `set_anchor(7)`, `set_gravity(8)`, `set_size(w, h)`, `set_constraint_adjustment(3)`, `set_offset(0, 0)`; `xdg_surface.get_popup(nil,
//! positioner)`, `xdg_popup.grab(seat, serial)`, `zwlr_layer_surface_v1.get_popup`; KWin answers `configure(x + 1, 47, w, h)` (it slides
//! the popup out from under the panel). The client shifts the anchor left when the menu would pass the output's right edge (clock click at
//! 2782 -> anchor x 2662 = 2880 - 218; locked: 2688 = 2880 - 192). Dismissal: `xdg_popup.popup_done` (a click elsewhere), then
//! `xdg_popup.destroy`, `xdg_surface.destroy`, `attach(nil)`, `wl_surface.destroy`.
//!
//! Sizes and positions are the Breeze widget style's rules for a `QMenu` (see the constants below; checked against the bench's oracle
//! crop `oracle/probes/rclick/rclick-clock.png`: rows 29 px, 4 px above the first and below the last, the icon at x 18, the text at
//! x 38); the frame and colours are the Sky theme's.

use smithay_client_toolkit::shm::slot::Buffer;
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform};
use wayland_client::protocol::{wl_seat::WlSeat, wl_surface::WlSurface};
use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::xdg::shell::client::xdg_popup::XdgPopup;
use wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface;
use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor, ConstraintAdjustment, Gravity};

use super::app::Plain;
use super::input::{Button, Ev};
use super::protocols::shadow::client::org_kde_kwin_shadow::OrgKdeKwinShadow;
use super::surfaces::{Env, Kind, PanelGeom, PopupData, SurfaceData, Ui};
use crate::log;
use crate::render::text::Raster;

/// The menu's shadow offsets (left, top, right, bottom) as the original's `org_kde_kwin_shadow` set them.
pub const SHADOW: (u32, u32, u32, u32) = (26, 21, 26, 31);
/// y of the anchor rectangle's top is the click's; its size is 1 x 1.
pub const ANCHOR_SIZE: (i32, i32) = (1, 1);
// The menu is a `QMenu` (Qt Widgets) drawn by the Breeze widget style, not a Qt Quick menu: `ContainmentItem::mouseReleaseEvent`
// (libplasma `plasmaquick/plasmoid/containmentitem.cpp:847`, `new QMenu`). Its sizes are the Breeze rules (kstyle/breezemetrics.h,
// breezestyle.cpp at v6.8.2: `menuItemSizeFromContents` :3602, `drawMenuItemControl` :5951, `pixelMetric(PM_MenuHMargin)` :649) and
// QMenu's (`QMenuPrivate::updateActionRects`: `maxIconWidth = PM_SmallIconSize + 4`). A Qt Widgets program with the Breeze style and
// Noto Sans 10 gives 192 x 37 for this entry and 218 x 100 for the unlocked menu = the bench's two sizes.
/// `PM_MenuHMargin` = `PM_MenuVMargin` = `MenuItem_HighlightGap`: the space between the menu's edge and its items.
pub const MENU_MARGIN: f64 = 4.0;
/// `MenuItem_MarginWidth` / `MenuItem_MarginHeight` (`expandSize` of the item).
pub const ITEM_MARGIN_W: f64 = 4.0;
pub const ITEM_MARGIN_H: f64 = 4.0;
/// `MenuItem_ItemSpacing`, `MenuItem_TextLeftMargin`, `MenuButton_IndicatorWidth`, `CheckBox_Size`.
pub const ITEM_SPACING: f64 = 2.0;
pub const TEXT_LEFT_MARGIN: f64 = 8.0;
pub const INDICATOR: f64 = 20.0;
/// `PM_SmallIconSize` (the icon drawn) and `maxIconWidth` (the icon's column: `PM_SmallIconSize + 4`).
pub const ICON_BOX: u32 = 16;
pub const ICON_COLUMN: f64 = 20.0;

/// One entry of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: &'static str,
}

/// The entries of an own item's menu on the locked panel (CTX-002): the one the plasmoid adds (`Plasmoid.internalAction("configure")`
/// named "Configure Sky Panel…", IND:365-373). Its action opens the settings window (step 4.2).
pub const ENTRIES: [Entry; 1] = [Entry { id: "configure", label: "Configure Sky Panel…", icon: "configure" }];

/// The menu laid out.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuLayout {
    pub size: (i32, i32),
    /// row rectangles (x, y, w, h), logical px
    pub rows: Vec<(f64, f64, f64, f64)>,
    pub baseline_offset: f64,
}

/// `MenuLayout` of the entries at `dpr`. Positions are logical px from the menu's top-left corner.
pub fn layout(ui: &mut Ui, dpr: f64) -> MenuLayout {
    let style = ui.style(1.0, dpr);
    let mut text_w = 0.0f64;
    let mut text_h = 0.0f64;
    let mut ascent = 0.0;
    for e in &ENTRIES {
        let run = ui.shape(e.label, &style);
        // `QFontMetrics::boundingRect(...).width()` / `.height()`: `QRectF::toAlignedRect`, whole pixels, rounded outwards
        text_w = text_w.max(run.width.ceil());
        text_h = run.height.ceil();
        ascent = run.baseline;
    }
    // menuItemSizeFromContents: text + left column (icon column + spacing) + right column (arrow + spacing), the height at least the
    // arrow / check box / icon column, one pixel more (QQC2), then `expandSize(MarginWidth, MarginHeight)`
    let left = ICON_COLUMN + ITEM_SPACING;
    let right = INDICATOR + ITEM_SPACING;
    let inner_h = text_h.max(INDICATOR).max(INDICATOR).max(ICON_COLUMN) + 1.0;
    let row_w = text_w + left + right + 2.0 * ITEM_MARGIN_W;
    let row_h = inner_h + 2.0 * ITEM_MARGIN_H;
    let width = row_w + 2.0 * MENU_MARGIN;
    let height = row_h * ENTRIES.len() as f64 + 2.0 * MENU_MARGIN;
    let rows = (0..ENTRIES.len()).map(|i| (MENU_MARGIN, MENU_MARGIN + row_h * i as f64, row_w, row_h)).collect();
    // drawMenuItemControl: the text rectangle is `centerRect` (integer halves) of the contents rectangle (row inside the item margins)
    // for the text's height; the line's baseline is the ascent below its top
    let text_top = ITEM_MARGIN_H + ((inner_h - text_h) / 2.0).trunc();
    MenuLayout { size: (width as i32, height as i32), rows, baseline_offset: text_top + ascent }
}

/// x of the icon and of the text inside a row of the menu (`drawMenuItemControl`): the contents rectangle starts `MarginWidth` +
/// `TextLeftMargin` in; the icon is centred in its column of `maxIconWidth`; the text follows after the column's right edge, the spacing
/// and one more pixel.
fn row_x() -> (f64, f64) {
    let contents_left = MENU_MARGIN + ITEM_MARGIN_W + TEXT_LEFT_MARGIN;
    let icon = contents_left + ((ICON_COLUMN - f64::from(ICON_BOX)) / 2.0).trunc();
    let text = contents_left + ICON_COLUMN - 1.0 + ITEM_SPACING + 1.0;
    (icon, text)
}

/// The light of the row under the pointer, of 255 (owner 18.12: half as strong again as Breeze's 77).
const HOVER: u8 = 116;

fn focus_row(pm: &mut Pixmap, row: (f64, f64, f64, f64), dpr: f64, focus: [u8; 3], text: [u8; 4], pressed: bool) {
    let (x, y, w, h) = (row.0 * dpr, row.1 * dpr, row.2 * dpr, row.3 * dpr);
    let radius = 3.0 * dpr;
    let mut path = PathBuilder::new();
    path.move_to((x + radius) as f32, y as f32);
    path.line_to((x + w - radius) as f32, y as f32);
    path.quad_to((x + w) as f32, y as f32, (x + w) as f32, (y + radius) as f32);
    path.line_to((x + w) as f32, (y + h - radius) as f32);
    path.quad_to((x + w) as f32, (y + h) as f32, (x + w - radius) as f32, (y + h) as f32);
    path.line_to((x + radius) as f32, (y + h) as f32);
    path.quad_to(x as f32, (y + h) as f32, x as f32, (y + h - radius) as f32);
    path.line_to(x as f32, (y + radius) as f32);
    path.quad_to(x as f32, y as f32, (x + radius) as f32, y as f32);
    path.close();
    let Some(path) = path.finish() else { return };
    let mut fill = Paint::default();
    fill.set_color(Color::from_rgba8(focus[0], focus[1], focus[2], if pressed { 255 } else { HOVER }));
    fill.anti_alias = true;
    pm.fill_path(&path, &fill, FillRule::Winding, Transform::identity(), None);
    let outline = if pressed { focus } else {
        std::array::from_fn(|i| (f64::from(focus[i]) * 0.85 + f64::from(text[i]) * 0.15).round() as u8)
    };
    let mut pen = Paint::default();
    pen.set_color(Color::from_rgba8(outline[0], outline[1], outline[2], 255));
    pen.anti_alias = true;
    pm.stroke_path(&path, &pen, &Stroke { width: dpr as f32, ..Stroke::default() }, Transform::identity(), None);
}

pub fn paint(ui: &mut Ui, lay: &MenuLayout, dpr: f64, pointer: &Pointer) -> Option<Pixmap> {
    let (w, h) = lay.size;
    let mut pm = ui.frame(((f64::from(w)) * dpr).ceil() as u32, ((f64::from(h)) * dpr).ceil() as u32, dpr)?;
    let style = ui.style(1.0, dpr);
    let (icon_x, text_x) = row_x();
    for (i, (e, row)) in ENTRIES.iter().zip(&lay.rows).enumerate() {
        if pointer.pressed_row == Some(i) || pointer.hovered_row == Some(i) {
            focus_row(&mut pm, *row, dpr, ui.sky.accent, ui.fg, pointer.pressed_row == Some(i));
        }
        if let Some(icon) = ui.icon(e.icon, ICON_BOX, dpr) {
            let ix = (icon_x * dpr).round() as i32;
            // the icon column is centred in the contents height (integer halves), the icon in the column
            let contents_h = row.3 - 2.0 * ITEM_MARGIN_H;
            let iy = row.1 + ITEM_MARGIN_H + ((contents_h - ICON_COLUMN) / 2.0).trunc() + ((ICON_COLUMN - f64::from(ICON_BOX)) / 2.0).trunc();
            let iy = (iy * dpr).round() as i32;
            pm.draw_pixmap(ix, iy, icon.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        let run = ui.shape(e.label, &style);
        // `draw` takes the top of the line; the baseline is `baseline_offset` below the row's top
        ui.engine.draw(&mut pm, &run, &style, text_x, row.1 + lay.baseline_offset - run.baseline, Raster::Freetype);
    }
    Some(pm)
}

/// The anchor x in panel-window px: the click's, shifted left so the menu stays on the output (the client does it, not KWin: the wire
/// shows `anchor_rect x = 2880 - width`).
pub fn anchor_x(click_x: i32, panel_width: i32, menu_width: i32) -> i32 {
    click_x.min(panel_width - menu_width).max(0)
}

/// Which row (an index of [`ENTRIES`]) holds the point.
pub fn row_at(lay: &MenuLayout, p: (f64, f64)) -> Option<usize> {
    lay.rows.iter().position(|r| p.0 >= r.0 && p.0 < r.0 + r.2 && p.1 >= r.1 && p.1 < r.1 + r.3)
}

/// What an event on the menu surface asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Nothing,
    Redraw,
    /// the entry (index of [`ENTRIES`]) was activated: its action runs and the menu closes
    Activate(usize),
}

/// The pointer on the menu: a press that started inside and a release on the same row activates it (Qt `MenuItem` = a `AbstractButton`).
#[derive(Debug, Default)]
pub struct Pointer {
    hovered_row: Option<usize>,
    pressed_row: Option<usize>,
}

impl Pointer {
    pub fn handle(&mut self, lay: &MenuLayout, ev: Ev) -> Outcome {
        match ev {
            Ev::Enter(pos) | Ev::Motion(pos) => {
                let hovered = row_at(lay, pos);
                if std::mem::replace(&mut self.hovered_row, hovered) != hovered { Outcome::Redraw } else { Outcome::Nothing }
            }
            Ev::Button { button: Button::Left, down: true, pos } => {
                let pressed = row_at(lay, pos);
                if std::mem::replace(&mut self.pressed_row, pressed) != pressed { Outcome::Redraw } else { Outcome::Nothing }
            }
            Ev::Button { button: Button::Left, down: false, pos } => {
                let started = self.pressed_row.take();
                match (started, row_at(lay, pos)) {
                    (Some(a), Some(b)) if a == b => Outcome::Activate(a),
                    (Some(_), _) => Outcome::Redraw,
                    _ => Outcome::Nothing,
                }
            }
            Ev::Leave | Ev::Cancel => {
                let hover_changed = self.hovered_row.take().is_some();
                let pressed_changed = self.pressed_row.take().is_some();
                let changed = hover_changed || pressed_changed;
                if changed { Outcome::Redraw } else { Outcome::Nothing }
            }
            _ => Outcome::Nothing,
        }
    }
}

struct Open {
    generation: u32,
    panel: u32,
    surface: WlSurface,
    xdg: XdgSurface,
    popup: XdgPopup,
    viewport: WpViewport,
    blur: Option<ExtBackgroundEffectSurfaceV1>,
    shadow: Option<OrgKdeKwinShadow>,
    dpr: f64,
    lay: MenuLayout,
    content: Option<Pixmap>,
    buffer: Option<Buffer>,
    configured: bool,
    pointer: Pointer,
}

/// The menu window (at most one open).
#[derive(Default)]
pub struct Menu {
    open: Option<Open>,
    generation: u32,
}

impl Menu {
    pub fn panel(&self) -> Option<u32> {
        self.open.as_ref().map(|o| o.panel)
    }

    pub fn surface(&self) -> Option<&WlSurface> {
        self.open.as_ref().map(|o| &o.surface)
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Open the menu of the item the pointer is on: the positioner, the grab, the parent. The picture goes out at the first configure.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        &mut self,
        env: &mut Env<'_>,
        ui: &mut Ui,
        panel: u32,
        layer: &super::protocols::layer_shell::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        pos: (f64, f64),
        geom: PanelGeom,
        seat: &WlSeat,
        serial: u32,
    ) {
        // a menu is open: the new right click replaces it (Qt: the grab breaks, the old popup is done)
        self.close();
        let Some(wm) = env.globals.wm_base.as_ref() else { return };
        let dpr = geom.dpr();
        let lay = layout(ui, dpr);
        let pointer = Pointer::default();
        let content = paint(ui, &lay, dpr, &pointer);
        let (w, h) = lay.size;
        let surface = env.compositor.create_surface(env.qh);
        let viewport = env.globals.viewporter.get_viewport(&surface, env.qh, Plain);
        let blur = env.globals.blur.as_ref().map(|m| m.get_background_effect(&surface, env.qh, Plain));
        let shadow = match (env.globals.shadow.as_ref(), env.menu_shadow) {
            (Some(m), Some(set)) => Some(set.attach_to(m, &surface, env.qh)),
            _ => None,
        };
        viewport.set_destination(w, h);
        self.generation = self.generation.wrapping_add(1);
        let xdg = wm.get_xdg_surface(&surface, env.qh, SurfaceData { kind: Kind::Menu });
        let positioner = wm.create_positioner(env.qh, Plain);
        let ax = anchor_x(pos.0.round() as i32, geom.window.w, w);
        let ay = pos.1.round() as i32;
        positioner.set_anchor_rect(ax, ay, ANCHOR_SIZE.0, ANCHOR_SIZE.1);
        positioner.set_anchor(Anchor::TopRight);
        positioner.set_gravity(Gravity::BottomRight);
        positioner.set_size(w, h);
        positioner.set_constraint_adjustment(ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY);
        positioner.set_offset(0, 0);
        let popup = xdg.get_popup(None, &positioner, env.qh, PopupData { generation: self.generation });
        positioner.destroy();
        popup.grab(seat, serial);
        layer.get_popup(&popup);
        surface.commit();
        log::info("menu", &[("state", "open"), ("anchor", &format!("{ax},{ay}")), ("size", &format!("{w}x{h}"))]);
        self.open = Some(Open {
            generation: self.generation,
            panel,
            surface,
            xdg,
            popup,
            viewport,
            blur,
            shadow,
            dpr,
            lay,
            content,
            buffer: None,
            configured: false,
            pointer,
        });
    }

    /// The compositor answered with the popup's place (`xdg_popup.configure`).
    pub fn popup_configure(&mut self, generation: u32, rect: (i32, i32, i32, i32)) {
        if self.open.as_ref().is_some_and(|o| o.generation == generation) {
            log::info("menu", &[("state", "placed"), ("x", &rect.0.to_string()), ("y", &rect.1.to_string()), ("size", &format!("{}x{}", rect.2, rect.3))]);
        }
    }

    /// `xdg_surface.configure` was acknowledged: the picture goes out.
    pub fn configured(&mut self, env: &mut Env<'_>) {
        let Some(o) = self.open.as_mut() else { return };
        o.configured = true;
        self.present(env);
    }

    fn present(&mut self, env: &mut Env<'_>) {
        let Some(o) = self.open.as_mut().filter(|o| o.configured) else { return };
        let (w, h) = o.lay.size;
        let Some(pm) = o.content.as_ref() else { return };
        let Some(buffer) = super::surfaces::buffer_of(env.pool, pm) else { return };
        o.xdg.set_window_geometry(0, 0, w, h);
        o.viewport.set_destination(w, h);
        if buffer.attach_to(&o.surface).is_err() {
            return;
        }
        o.surface.damage_buffer(0, 0, pm.width() as i32, pm.height() as i32);
        if let (Some(blur), Ok(region)) = (&o.blur, smithay_client_toolkit::compositor::Region::new(env.compositor)) {
            region.add(0, 0, w, h);
            blur.set_blur_region(Some(region.wl_region()));
        }
        o.surface.commit();
        o.buffer = Some(buffer);
    }

    /// An event of the pointer on the menu surface; `Activate` is returned to the caller, which runs the action and closes.
    pub fn input(&mut self, env: &mut Env<'_>, ui: Option<&mut Ui>, ev: Ev) -> Outcome {
        let Some(o) = self.open.as_mut() else { return Outcome::Nothing };
        let outcome = o.pointer.handle(&o.lay, ev);
        if outcome == Outcome::Redraw
            && let Some(ui) = ui {
            o.content = paint(ui, &o.lay, o.dpr, &o.pointer);
            self.present(env);
        }
        outcome
    }

    /// `xdg_popup.popup_done` (the grab ended: a click elsewhere): the menu goes.
    pub fn popup_done(&mut self, generation: u32) {
        if self.open.as_ref().is_some_and(|o| o.generation == generation) {
            log::info("menu", &[("state", "done")]);
            self.close();
        }
    }

    pub fn close_if_panel(&mut self, panel: u32) {
        if self.open.as_ref().is_some_and(|o| o.panel == panel) {
            self.close();
        }
    }

    /// Destroy the menu: the popup, its xdg_surface, the contents, then the surface (the wire's order).
    pub fn close(&mut self) {
        let Some(o) = self.open.take() else { return };
        o.popup.destroy();
        o.xdg.destroy();
        o.surface.attach(None, 0, 0);
        o.surface.commit();
        o.viewport.destroy();
        if let Some(b) = o.blur {
            b.destroy();
        }
        if let Some(s) = o.shadow {
            s.destroy();
        }
        o.surface.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lay() -> MenuLayout {
        MenuLayout { size: (192, 37), rows: vec![(4.0, 4.0, 184.0, 29.0)], baseline_offset: 19.0 }
    }

    // parity: CTX-002
    #[test]
    fn the_anchor_is_shifted_left_to_keep_the_menu_on_the_output() {
        // S1 section 4: clock click at 2782 -> anchor x 2662 (unlocked 218) / 2688 (locked 192); the second output: 2057 - 218 = 1839
        assert_eq!(anchor_x(2782, 2880, 218), 2662);
        assert_eq!(anchor_x(2782, 2880, 192), 2688);
        assert_eq!(anchor_x(1914, 2057, 218), 1839, "1914 + 218 > 2057: shifted");
        assert_eq!(anchor_x(30, 2880, 192), 30, "the click's own x when it fits");
        assert_eq!(anchor_x(-3, 2880, 192), 0);
    }

    #[test]
    fn a_left_press_and_release_on_the_row_activates_it_and_anything_else_does_not() {
        let mut p = Pointer::default();
        let on = (50.0, 10.0);
        assert_eq!(p.handle(&lay(), Ev::Button { button: Button::Left, down: true, pos: on }), Outcome::Redraw);
        assert_eq!(p.handle(&lay(), Ev::Button { button: Button::Left, down: false, pos: on }), Outcome::Activate(0));
        // a release without a press inside (the opening right click's button, a press on the border)
        assert_eq!(p.handle(&lay(), Ev::Button { button: Button::Left, down: false, pos: on }), Outcome::Nothing);
        p.handle(&lay(), Ev::Button { button: Button::Left, down: true, pos: (50.0, 1.0) });
        assert_eq!(p.handle(&lay(), Ev::Button { button: Button::Left, down: false, pos: on }), Outcome::Nothing);
        // a right release never activates
        p.handle(&lay(), Ev::Button { button: Button::Left, down: true, pos: on });
        assert_eq!(p.handle(&lay(), Ev::Button { button: Button::Right, down: false, pos: on }), Outcome::Nothing);
        // the pointer leaving cancels the press
        assert_eq!(p.handle(&lay(), Ev::Leave), Outcome::Redraw);
        assert_eq!(p.handle(&lay(), Ev::Button { button: Button::Left, down: false, pos: on }), Outcome::Nothing);
    }

    #[test]
    fn hover_and_press_redraw_only_when_the_pointer_state_changes() {
        let mut p = Pointer::default();
        let on = (50.0, 10.0);
        let off = (2.0, 10.0);
        assert_eq!(p.handle(&lay(), Ev::Enter(on)), Outcome::Redraw);
        assert_eq!(p.handle(&lay(), Ev::Motion(on)), Outcome::Nothing);
        assert_eq!(p.handle(&lay(), Ev::Button { button: Button::Left, down: true, pos: on }), Outcome::Redraw);
        assert_eq!(p.handle(&lay(), Ev::Motion(off)), Outcome::Redraw);
        assert_eq!(p.handle(&lay(), Ev::Button { button: Button::Left, down: false, pos: off }), Outcome::Redraw);
        assert_eq!(p.handle(&lay(), Ev::Leave), Outcome::Nothing);
        assert_eq!(p.handle(&lay(), Ev::Enter(on)), Outcome::Redraw);
        assert_eq!(p.handle(&lay(), Ev::Cancel), Outcome::Redraw);
        assert_eq!(p.handle(&lay(), Ev::Cancel), Outcome::Nothing);
    }

    #[test]
    fn hovered_row_changes_its_centre_pixel() {
        let session = super::super::surfaces::SessionConfig {
            font_family: "Noto Sans".into(), font_pt: 10.0, icon_theme: "breeze".into(),
            theme_name: "default".into(), tooltip_delay_ms: 700, startup: Default::default(),
        };
        let theme = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let mut ui = Ui::load(&|_| None, theme, &session).expect("font and theme");
        let lay = layout(&mut ui, 1.0);
        let mut pointer = Pointer::default();
        let plain = paint(&mut ui, &lay, 1.0, &pointer).expect("plain paint");
        pointer.handle(&lay, Ev::Enter((50.0, 10.0)));
        let hovered = paint(&mut ui, &lay, 1.0, &pointer).expect("hover paint");
        assert_ne!(plain.pixel(170, 18), hovered.pixel(170, 18));
        pointer.handle(&lay, Ev::Button { button: Button::Left, down: true, pos: (50.0, 10.0) });
        let pressed = paint(&mut ui, &lay, 1.0, &pointer).expect("pressed paint");
        assert_ne!(hovered.pixel(170, 18), pressed.pixel(170, 18));
    }

    #[test]
    fn rows_are_found_by_their_rectangle() {
        assert_eq!(row_at(&lay(), (10.0, 4.0)), Some(0));
        assert_eq!(row_at(&lay(), (2.0, 10.0)), None); // the menu's own margin is no item
        assert_eq!(row_at(&lay(), (10.0, 33.0)), None);
        assert_eq!(row_at(&lay(), (192.0, 10.0)), None);
    }
}
