//! The tooltip of the panel's items (plan step 2.5a): one own surface with the protocol the original uses (probe 0.9, `oracle/probes/
//! README.md` (b)): `xdg_toplevel` (title `plasmashell`, app id `org.kde.plasmashell`) + `org_kde_plasma_surface.set_role(5)` +
//! `set_position(x, 47)`, a blur region and an `org_kde_kwin_shadow` of 10 px, one `wl_surface` reused for every show; hide =
//! `xdg_toplevel.destroy`, `xdg_surface.destroy`, `wl_surface.attach(nil)`.
//!
//! The rules are libplasma 6.8.2's, translated: `ToolTipArea` (`tooltiparea.cpp:hoverEnterEvent/hoverLeaveEvent/showToolTip/
//! hideToolTip`, delay `PlasmaToolTips/Delay` of `plasmarc`, default 700 ms, 0 = tooltips off), `ToolTipDialog` (`dismiss()` = a 200 ms
//! hide timer, `keepalive()`), `PopupPlasmaWindow::updatePosition` + `TransientPlacementHelper::popupRect` (`transientplacementhint.cpp`)
//! for the position, `DefaultToolTip.qml` for the contents (a `Kirigami.Heading` level 3 with the item's `<tool>` text, 8 px margins).
//!
//! This file has the pure parts (the timing model, the placement, the text layout, the picture) and the window; the loop timers and the
//! events of the seat are the glue's (`surfaces.rs`).

use smithay_client_toolkit::compositor::{CompositorState, Region};
use smithay_client_toolkit::shm::slot::Buffer;
use tiny_skia::Pixmap;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Proxy, QueueHandle};
use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface;
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;

use super::app::{App, Globals, Plain};
use super::protocols::plasma_shell::client::org_kde_plasma_surface::OrgKdePlasmaSurface;
use super::protocols::shadow::client::org_kde_kwin_shadow::OrgKdeKwinShadow;
use super::surfaces::{self, Kind, SurfaceData, Ui};
use crate::data::proc::LiveKind;
use crate::render::text::Raster;

/// `plasmarc` `[PlasmaToolTips] Delay` default (`ToolTipArea::loadSettings`).
pub const DELAY_MS: u32 = 700;
/// `ToolTipDialog::dismiss()`: the hide timer.
pub const HIDE_MS: u32 = 200;
/// `org_kde_plasma_surface.role.tooltip`.
pub const ROLE_TOOLTIP: u32 = 5;
/// The shadow of the original's tooltip: 10 px on every side.
pub const SHADOW: (u32, u32, u32, u32) = (10, 10, 10, 10);
/// `DefaultToolTip.qml`: `Kirigami.Units.largeSpacing` (8) on each side, the heading is `level 3` (`Kirigami.Heading`: 1.15 x the font).
pub const LARGE_SPACING: f64 = 8.0;
pub const HEADING_FACTOR: f64 = 1.15;
/// `preferredTextWidth: gridUnit * 20` (`gridUnit` 18 px at the default font): the text column never grows past it.
pub const MAX_TEXT_WIDTH: f64 = 360.0;
/// The frame's own margins (`ToolTipDialog::padding()` = the 4 px of the dialog frame on each side).
pub const FRAME_MARGIN: f64 = 4.0;
/// Panel height: the tooltip hangs under it (`parentAnchorRect.setBottom(windowVisibleRect.bottom() + 1)`).
pub const PANEL_HEIGHT: i32 = 47;

// ----------------------------------------------------------------------------------------------------------------------------------
// the timing model

/// An area that can own the tooltip: a panel and the key of its item (a tray cell's key is `tray/<service/path>`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Owner {
    pub panel: u32,
    pub key: String,
}

/// What the glue has to do (timers are the loop's).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// start (restart) the show timer: `ToolTipArea::m_showTimer.start(interval)`
    ArmShow(u32),
    CancelShow,
    /// `ToolTipDialog::dismiss()`: `m_hideTimer.start(200)`
    ArmHide(u32),
    CancelHide,
    /// `showToolTip()`: show (or move) the tooltip of this owner now
    Show(Owner),
    /// `setVisible(false)`
    Hide,
}

/// `ToolTipArea` + `ToolTipDialog` state: who owns the dialog, whether it is shown, which timers run.
#[derive(Debug)]
pub struct TipModel {
    delay_ms: u32,
    /// `s_dialog->owner()`: kept after the dialog hides
    owner: Option<Owner>,
    visible: bool,
}

impl TipModel {
    pub fn new(delay_ms: u32) -> TipModel {
        TipModel { delay_ms, owner: None, visible: false }
    }

    pub fn set_delay(&mut self, ms: u32) {
        self.delay_ms = ms;
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    pub fn owner(&self) -> Option<&Owner> {
        self.owner.as_ref()
    }

    /// `hoverEnterEvent`: `has_text` = `isValid()` (a non-empty main text).
    pub fn enter(&mut self, who: Owner, has_text: bool) -> Vec<Act> {
        if self.delay_ms == 0 || !has_text {
            return Vec::new(); // `m_tooltipsEnabledGlobally` false, or an invalid area: nothing
        }
        if self.visible {
            // "potentially interested, keep it open so other items can update the content": keepalive(), then showToolTip()
            self.owner = Some(who.clone());
            return vec![Act::CancelHide, Act::Show(who)];
        }
        vec![Act::ArmShow(self.delay_ms)]
    }

    /// `hoverLeaveEvent` -> `setContainsMouse(false)`: the owner dismisses (200 ms), the show timer stops.
    pub fn leave(&mut self, who: &Owner) -> Vec<Act> {
        let mut acts = Vec::new();
        if self.owner.as_ref() == Some(who) {
            acts.push(Act::ArmHide(HIDE_MS));
        }
        acts.push(Act::CancelShow);
        acts
    }

    /// `childMouseEventFilter` on a button press (`hideOnClick`): `hideToolTip()` = stop the show timer, `dismiss()`.
    pub fn press(&mut self) -> Vec<Act> {
        vec![Act::CancelShow, Act::ArmHide(HIDE_MS)]
    }

    /// The show timer fired for `who` (the area the pointer is on).
    pub fn show_fired(&mut self, who: Owner) -> Vec<Act> {
        self.owner = Some(who.clone());
        // `dlg->keepalive()` with `hideTimeout` -1: the hide timer stops. `visible` is set by `shown()` once the window IS up
        // (review R-25: a show that fails to make a window must not leave the model believing one is there)
        vec![Act::CancelHide, Act::Show(who)]
    }

    /// The hide timer fired.
    pub fn hide_fired(&mut self) -> Vec<Act> {
        if !self.visible {
            return Vec::new();
        }
        self.visible = false;
        vec![Act::Hide]
    }

    /// `setMainText("")` of the owner while its tooltip is up: `s_dialog->setVisible(false)` at once.
    pub fn text_emptied(&mut self, who: &Owner) -> Vec<Act> {
        if self.visible && self.owner.as_ref() == Some(who) {
            self.visible = false;
            return vec![Act::CancelHide, Act::Hide];
        }
        Vec::new()
    }

    /// A `Show` was executed: the window is up (`ToolTipDialog::setVisible(true)` happened).
    pub fn shown(&mut self) {
        self.visible = true;
    }

    /// A `Show` could not make a window (no text, no geometry, no font, no buffer): nobody owns a dialog, nothing is visible, and
    /// the next hover waits for the full delay again (review R-25). The window of an earlier owner may still be up (a show at once on
    /// the next item, a redraw): it goes too, since a model that sees nothing would never hide it.
    #[must_use]
    pub fn show_failed(&mut self) -> Vec<Act> {
        self.owner = None;
        self.visible = false;
        vec![Act::CancelHide, Act::Hide]
    }

    /// The panel of the owner went away: the dialog goes with it.
    pub fn panel_gone(&mut self, panel: u32) -> Vec<Act> {
        if self.owner.as_ref().is_some_and(|o| o.panel == panel) {
            self.owner = None;
            if self.visible {
                self.visible = false;
                return vec![Act::CancelShow, Act::CancelHide, Act::Hide];
            }
            return vec![Act::CancelShow, Act::CancelHide];
        }
        Vec::new()
    }
}

// ----------------------------------------------------------------------------------------------------------------------------------
// the live refresh (owner 25.11: the cpu, gpu and memory tooltips show fresh numbers every 0.5 s while they are up)

/// The refresh step of a live tooltip.
pub const LIVE_MS: u64 = 500;

/// What the glue does with the one refresh timer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveAct {
    /// insert the repeating [`LIVE_MS`] timer
    Arm,
    /// remove it
    Disarm,
    Nothing,
}

/// Whether the tooltip on screen is a live one, and whose: the timer exists exactly while this holds an owner.
#[derive(Debug, Default)]
pub struct LiveRefresh {
    on: Option<(Owner, LiveKind)>,
}

impl LiveRefresh {
    /// The tooltip of `owner` is up (a first show, a move to another item, or a redraw); `kind` = it is a live item's.
    pub fn shown(&mut self, owner: &Owner, kind: Option<LiveKind>) -> LiveAct {
        let was = self.on.is_some();
        self.on = kind.map(|k| (owner.clone(), k));
        match (was, self.on.is_some()) {
            (false, true) => LiveAct::Arm,
            (true, false) => LiveAct::Disarm,
            _ => LiveAct::Nothing,
        }
    }

    /// The tooltip went away (hidden, failed, its panel gone).
    pub fn hidden(&mut self) -> LiveAct {
        if self.on.take().is_some() { LiveAct::Disarm } else { LiveAct::Nothing }
    }

    pub fn current(&self) -> Option<(&Owner, LiveKind)> {
        self.on.as_ref().map(|(o, k)| (o, *k))
    }

    /// `true` when `owner`'s tooltip of `kind` is the live one now (a redraw keeps its sampler and reserved width).
    pub fn is(&self, owner: &Owner, kind: LiveKind) -> bool {
        self.current() == Some((owner, kind))
    }
}

// ----------------------------------------------------------------------------------------------------------------------------------
// the shown tooltip follows its item (libplasma `ToolTipArea`: `mainTextChanged` updates the dialog that is up)

/// What the tooltip owner does when an item's data changed (a fact of a source, a wall second, a tray fact).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Follow {
    /// no tooltip is up, or the item's text is the one on screen: nothing is drawn
    Keep,
    /// the item's text changed: the window is drawn again with it, at the item's anchor
    Redraw(Owner),
    /// the item's text went empty (`setMainText("")`): the tooltip hides at once
    Empty(Owner),
}

/// `shown` = the owner and text on screen ([`TipWindow::shown`]); `now` = the owner's text as its item gives it now.
pub fn follow(shown: Option<&(Owner, String)>, now: &str) -> Follow {
    match shown {
        None => Follow::Keep,
        Some((_, on_screen)) if on_screen == now => Follow::Keep,
        Some((owner, _)) if now.is_empty() => Follow::Empty(owner.clone()),
        Some((owner, _)) => Follow::Redraw(owner.clone()),
    }
}

// ----------------------------------------------------------------------------------------------------------------------------------
// placement

/// An integer rectangle in global logical px, Qt semantics (`right = x + w - 1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IRectQ {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl IRectQ {
    pub fn right(&self) -> i32 {
        self.x + self.w - 1
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h - 1
    }
}

/// `qRound`: half away from zero.
pub fn q_round(v: f64) -> i32 {
    if v >= 0.0 { (v + 0.5).floor() as i32 } else { (v - 0.5).ceil() as i32 }
}

/// `QRectF::toRect()` (Qt 6.12, `qrect.h:888`).
pub fn to_rect(x: f64, y: f64, w: f64, h: f64) -> IRectQ {
    let nx = q_round(x);
    let ny = q_round(y);
    IRectQ { x: nx, y: ny, w: q_round(w + (x - f64::from(nx)) / 2.0), h: q_round(h + (y - f64::from(ny)) / 2.0) }
}

/// Where the tooltip of an item goes: `PopupPlasmaWindowPrivate::updatePosition` for a non-floating popup with `popupDirection`
/// BottomEdge (the panel is on the top edge) + `TransientPlacementHelper::popupRect` with `constrainByAnchorWindow` and the default
/// slide adjustments. `slot` = the item's rectangle in the panel window (logical px), `panel` = the panel window in global px, `screen` =
/// the output's geometry in global px, `size` = the tooltip's size. Returns the top-left in global px.
pub fn place(slot: (f64, f64, f64, f64), panel: IRectQ, screen: IRectQ, size: (i32, i32)) -> (i32, i32) {
    // the anchor rect: the item's x range, padded to the panel window's height (windowVisibleRect = the whole panel window)
    let local = to_rect(slot.0, 0.0, slot.2, f64::from(panel.h));
    let anchor = IRectQ { x: local.x + panel.x, y: local.y + panel.y, w: local.w, h: local.h };
    place_under(anchor, panel, screen, size)
}

/// The same placement for an anchor rectangle given in global px (a cell of the tray's popup: the tooltip hangs under the cell, as
/// `ToolTipArea`'s dialog hangs under its `visualParent` item of the hidden-items view).
pub fn place_under(anchor: IRectQ, panel: IRectQ, screen: IRectQ, size: (i32, i32)) -> (i32, i32) {
    // popupPosition(): parentAnchor BottomEdge (x: centre, y: bottom), popupAnchor TopEdge (x: -w/2 centred, y: 0)
    let ax = q_round(f64::from(anchor.x) + f64::from(anchor.w) / 2.0);
    let ay = anchor.y + anchor.h;
    let mut popup = IRectQ { x: ax + q_round(-f64::from(size.0) / 2.0), y: ay, w: size.0, h: size.1 };
    // constrainByAnchorWindow: the area is the anchor window widened to the popup and clamped to the screen, the screen's whole height
    let mut parent = panel;
    if popup.w > parent.w {
        parent.x = parent.x + parent.w / 2 - popup.w / 2;
        parent.w = popup.w;
    }
    if parent.x < screen.x {
        parent.x = screen.x;
    }
    if parent.right() > screen.right() {
        parent.x = screen.right() - parent.w + 1;
    }
    parent.y = screen.y;
    parent.h = screen.h;
    let area = parent;
    let inside = |r: &IRectQ| r.x >= area.x && r.y >= area.y && r.right() <= area.right() && r.bottom() <= area.bottom();
    if inside(&popup) {
        return (popup.x, popup.y);
    }
    // slide (horizontal, then vertical): the flips are off for a panel popup
    if popup.x < area.x {
        popup.x = area.x;
    }
    if popup.right() > area.right() {
        popup.x = area.right() - popup.w + 1;
    }
    if popup.y < area.y {
        popup.y = area.y;
    }
    if popup.bottom() > area.bottom() {
        popup.y = area.bottom() - popup.h + 1;
    }
    (popup.x, popup.y)
}

// ----------------------------------------------------------------------------------------------------------------------------------
// contents

/// The laid-out tooltip: wrapped lines, the heading's line height, and the window size in logical px.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub lines: Vec<String>,
    pub line_height: f64,
    pub baseline: f64,
    pub size: (i32, i32),
}

/// The most a tooltip shows: a program's title or a tray item's text can be of any length, the screen cannot.
const MAX_LINES: usize = 16;
const MAX_CHARS: usize = 2000;

/// Lay the text out (`DefaultToolTip.qml` + `ToolTipDialog::updateSize`): the heading wraps at 360 px; the layouts of the item
/// (`ColumnLayout` in `RowLayout`) round their size hints UP to whole logical px (measured in Qt 6.12: a `Text` of 218.70 px has a layout
/// `implicitWidth` of 219 and the item 235); the item is that plus `largeSpacing` on each side; the dialog grows it by the frame's margins
/// (`QSize::grownBy(padding())`, 4 px each side from the `hint-*-margin` of the theme's `widgets/tooltip` frame).
pub fn layout(ui: &mut Ui, text: &str, dpr: f64) -> Layout {
    layout_reserving(ui, text, None, dpr)
}

/// [`layout`] with the text column at least as wide as `reserve` (a live tooltip keeps the width of its widest value, so the window
/// does not move while the numbers change); the lines and the height are `text`'s.
pub fn layout_reserving(ui: &mut Ui, text: &str, reserve: Option<&str>, dpr: f64) -> Layout {
    let style = ui.style(HEADING_FACTOR, dpr);
    let mut lines = Vec::new();
    let mut max_w = 0.0f64;
    let mut line_height = 0.0;
    let mut baseline = 0.0;
    // what does not fit is neither wrapped nor measured
    let end = text.char_indices().nth(MAX_CHARS).map_or(text.len(), |(at, _)| at);
    for paragraph in text[..end].split('\n').take(MAX_LINES + 1) {
        for line in ui.wrap(paragraph, &style, MAX_TEXT_WIDTH) {
            let run = ui.engine.shape(&line, &style);
            max_w = max_w.max(run.width);
            line_height = run.height;
            baseline = run.baseline;
            lines.push(line);
        }
    }
    if lines.len() > MAX_LINES {
        lines.truncate(MAX_LINES);
        if let Some(last) = lines.last_mut() {
            last.push('…');
        }
    }
    if lines.is_empty() {
        return Layout { lines, line_height: 0.0, baseline: 0.0, size: (0, 0) };
    }
    for paragraph in reserve.unwrap_or_default().split('\n').filter(|p| !p.is_empty()) {
        for line in ui.wrap(paragraph, &style, MAX_TEXT_WIDTH) {
            max_w = max_w.max(ui.engine.shape(&line, &style).width);
        }
    }
    let text_w = max_w.min(MAX_TEXT_WIDTH).ceil();
    let text_h = (lines.len() as f64 * line_height).ceil();
    let item_w = text_w + 2.0 * LARGE_SPACING;
    let item_h = text_h + 2.0 * LARGE_SPACING;
    let margin = 2.0 * FRAME_MARGIN;
    Layout { lines, line_height, baseline, size: ((item_w + margin) as i32, (item_h + margin) as i32) }
}

/// The picture of a tooltip at `dpr`: the dialog frame (the theme's nine-patch), the lines in the theme's foreground.
pub fn paint(ui: &mut Ui, lay: &Layout, dpr: f64) -> Option<Pixmap> {
    let (w, h) = lay.size;
    let (dw, dh) = (((f64::from(w) * dpr).ceil()) as u32, ((f64::from(h) * dpr).ceil()) as u32);
    let mut pm = ui.frame(dw, dh, dpr)?;
    let style = ui.style(HEADING_FACTOR, dpr);
    let x = FRAME_MARGIN + LARGE_SPACING;
    let mut y = FRAME_MARGIN + LARGE_SPACING;
    for line in &lay.lines {
        let run = ui.engine.shape(line, &style);
        ui.engine.draw(&mut pm, &run, &style, x, y, Raster::Freetype);
        y += lay.line_height;
    }
    Some(pm)
}

// ----------------------------------------------------------------------------------------------------------------------------------
// the window

/// The objects of the one reused tooltip surface (created at the first show, like the original's warm-up surface).
struct Base {
    surface: WlSurface,
    plasma: Option<OrgKdePlasmaSurface>,
    viewport: WpViewport,
    blur: Option<ExtBackgroundEffectSurfaceV1>,
    shadow: Option<OrgKdeKwinShadow>,
}

/// The role objects of one show.
struct Mapped {
    xdg: XdgSurface,
    toplevel: XdgToplevel,
    /// the first configure was acknowledged: the contents may be attached
    configured: bool,
}

/// What a show wants drawn (kept until the configure arrives).
struct Content {
    pixmap: Pixmap,
    size: (i32, i32),
}

/// Why a tooltip did not get on the screen: a show that failed ([`TipModel::show_failed`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsent {
    /// the compositor has no `xdg_wm_base`
    NoWindow,
    /// the shared memory gave no buffer for the picture
    NoBuffer,
    /// the buffer could not be attached to the surface
    NotAttached,
}

impl Unsent {
    /// The word of the journal line.
    pub fn word(self) -> &'static str {
        match self {
            Unsent::NoWindow => "no-window",
            Unsent::NoBuffer => "no-buffer",
            Unsent::NotAttached => "not-attached",
        }
    }
}

pub struct TipWindow {
    base: Option<Base>,
    mapped: Option<Mapped>,
    buffer: Option<Buffer>,
    pending: Option<Content>,
    /// the owner and text now on screen
    shown: Option<(Owner, String)>,
}

impl Default for TipWindow {
    fn default() -> Self {
        TipWindow::new()
    }
}

impl TipWindow {
    pub fn new() -> TipWindow {
        TipWindow { base: None, mapped: None, buffer: None, pending: None, shown: None }
    }

    pub fn is_mapped(&self) -> bool {
        self.mapped.is_some()
    }

    pub fn shown(&self) -> Option<&(Owner, String)> {
        self.shown.as_ref()
    }

    pub fn surface(&self) -> Option<&WlSurface> {
        self.base.as_ref().map(|b| &b.surface)
    }

    fn ensure_base(&mut self, g: &Globals, compositor: &CompositorState, shadow: Option<&surfaces::ShadowSet>, qh: &QueueHandle<App>) -> Option<&Base> {
        if self.base.is_none() {
            let surface = compositor.create_surface(qh);
            let plasma = g.plasma_shell.as_ref().map(|s| s.get_surface(&surface, qh, Plain));
            if let Some(p) = &plasma {
                p.set_role(ROLE_TOOLTIP);
                if p.version() >= 5 {
                    p.set_skip_switcher(1);
                }
                p.set_skip_taskbar(1);
                if p.version() >= 4 {
                    p.set_panel_takes_focus(0);
                }
            }
            let viewport = g.viewporter.get_viewport(&surface, qh, Plain);
            let blur = g.blur.as_ref().map(|m| m.get_background_effect(&surface, qh, Plain));
            let shadow_obj = match (g.shadow.as_ref(), shadow) {
                (Some(m), Some(set)) => Some(set.attach_to(m, &surface, qh)),
                _ => None,
            };
            // the tooltip never takes the pointer: an empty input region (the original's window gets the enter, but a non-interactive
            // tooltip does nothing with it and hides 200 ms after the area it hangs under lost the pointer anyway)
            if let Ok(region) = Region::new(compositor) {
                surface.set_input_region(Some(region.wl_region()));
            }
            self.base = Some(Base { surface, plasma, viewport, blur, shadow: shadow_obj });
        }
        self.base.as_ref()
    }

    /// Show (or move and redraw) the tooltip: map the role on first use of this show, else update in place. The picture is attached when
    /// the compositor's first `configure` is acknowledged (`configured`). An error is a failed show: nothing new is on the screen, and the
    /// caller hides the window.
    pub fn show(
        &mut self,
        env: &mut surfaces::Env<'_>,
        owner: Owner,
        text: &str,
        content: (Pixmap, (i32, i32)),
        position: (i32, i32),
    ) -> Result<(), Unsent> {
        let (pixmap, size) = content;
        let wm = env.globals.wm_base.as_ref().ok_or(Unsent::NoWindow)?;
        let base = self.ensure_base(env.globals, env.compositor, env.tip_shadow, env.qh).ok_or(Unsent::NoWindow)?;
        let (surface, plasma) = (base.surface.clone(), base.plasma.clone());
        if let Some(p) = &plasma {
            p.set_position(position.0, position.1);
        }
        self.shown = Some((owner, text.to_string()));
        if self.mapped.is_none() {
            let xdg = wm.get_xdg_surface(&surface, env.qh, SurfaceData { kind: Kind::Tooltip });
            let toplevel = xdg.get_toplevel(env.qh, Plain);
            toplevel.set_min_size(0, 0);
            toplevel.set_max_size(0, 0);
            toplevel.set_title("plasmashell".to_string());
            toplevel.set_app_id("org.kde.plasmashell".to_string());
            self.pending = Some(Content { pixmap, size });
            self.mapped = Some(Mapped { xdg, toplevel, configured: false });
            surface.commit();
            return Ok(());
        }
        let configured = self.mapped.as_ref().is_some_and(|m| m.configured);
        self.pending = Some(Content { pixmap, size });
        if configured { self.attach_pending(env) } else { Ok(()) }
    }

    /// `xdg_surface.configure` of the tooltip (already acknowledged by the dispatcher): the pending picture goes out. An error is a failed
    /// show, as that of [`TipWindow::show`].
    pub fn configured(&mut self, env: &mut surfaces::Env<'_>) -> Result<(), Unsent> {
        if let Some(m) = self.mapped.as_mut() {
            m.configured = true;
        }
        self.attach_pending(env)
    }

    /// The pending picture goes out; without one there is nothing to send (a second configure of the same show).
    fn attach_pending(&mut self, env: &mut surfaces::Env<'_>) -> Result<(), Unsent> {
        let Some(content) = self.pending.take() else { return Ok(()) };
        let sent = self.send(env, &content);
        self.sent(sent)
    }

    /// What became of the picture: its buffer is kept while the compositor reads it; a picture that was not sent leaves nothing on the
    /// screen to speak of, so the window names no owner and no text any more.
    fn sent(&mut self, sent: Result<Buffer, Unsent>) -> Result<(), Unsent> {
        match sent {
            Ok(buffer) => {
                self.buffer = Some(buffer);
                Ok(())
            }
            Err(why) => {
                self.shown = None;
                Err(why)
            }
        }
    }

    fn send(&self, env: &mut surfaces::Env<'_>, content: &Content) -> Result<Buffer, Unsent> {
        let (Some(base), Some(mapped)) = (self.base.as_ref(), self.mapped.as_ref()) else { return Err(Unsent::NoWindow) };
        let (w, h) = content.size;
        let buffer = surfaces::buffer_of(env.pool, &content.pixmap).ok_or(Unsent::NoBuffer)?;
        mapped.xdg.set_window_geometry(0, 0, w, h);
        base.viewport.set_destination(w, h);
        buffer.attach_to(&base.surface).map_err(|_| Unsent::NotAttached)?;
        base.surface.damage_buffer(0, 0, content.pixmap.width() as i32, content.pixmap.height() as i32);
        if let (Some(blur), Ok(region)) = (&base.blur, Region::new(env.compositor)) {
            region.add(0, 0, w, h);
            blur.set_blur_region(Some(region.wl_region()));
        }
        base.surface.commit();
        Ok(buffer)
    }

    /// Hide: the role objects go, the surface loses its buffer, the `wl_surface` stays for the next show (probe 0.9 (b)).
    pub fn hide(&mut self) {
        if let Some(m) = self.mapped.take() {
            m.toplevel.destroy();
            m.xdg.destroy();
        }
        self.pending = None;
        self.shown = None;
        if let Some(b) = &self.base {
            b.surface.attach(None, 0, 0);
            b.surface.commit();
        }
        self.buffer = None;
    }

    /// Destroy everything (the process stops).
    pub fn destroy(&mut self) {
        self.hide();
        if let Some(b) = self.base.take() {
            if let Some(s) = b.shadow {
                s.destroy();
            }
            if let Some(bl) = b.blur {
                bl.destroy();
            }
            if let Some(p) = b.plasma {
                p.destroy();
            }
            b.viewport.destroy();
            b.surface.destroy();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn who(key: &str) -> Owner {
        Owner { panel: 1, key: key.into() }
    }

    #[test]
    fn a_shown_tooltip_follows_its_items_text_once_per_change_and_a_hidden_one_does_nothing() {
        // the battery's tooltip is up with 41 %; UPower says 42 %: one redraw with the new text
        let mut on_screen = Some((who("battery"), "Battery: 41%".to_string()));
        assert_eq!(follow(on_screen.as_ref(), "Battery: 42%"), Follow::Redraw(who("battery")));
        // the window now holds the new text (`TipWindow::show` records it): the same fact again draws nothing
        on_screen = Some((who("battery"), "Battery: 42%".to_string()));
        assert_eq!(follow(on_screen.as_ref(), "Battery: 42%"), Follow::Keep);
        // the text went away: the tooltip hides, it is not drawn empty
        assert_eq!(follow(on_screen.as_ref(), ""), Follow::Empty(who("battery")));
        // no tooltip is up: a changed item draws nothing
        assert_eq!(follow(None, "Battery: 43%"), Follow::Keep);
    }

    /// A tray cell's text changes under a still pointer (`TipChange::Text`: the stored text, then `follow`).
    #[test]
    fn a_new_text_redraws_a_shown_owner_and_leaves_the_timer_of_a_waiting_one() {
        let mut m = TipModel::new(DELAY_MS);
        let mut w = TipWindow::new();
        assert_eq!(m.enter(who("steam"), true), vec![Act::ArmShow(700)]);
        assert_eq!(follow(w.shown(), "4 unread"), Follow::Keep, "it only waits: no second timer, no early show");
        assert_eq!(m.show_fired(who("steam")), vec![Act::CancelHide, Act::Show(who("steam"))]);
        m.shown();
        w.shown = Some((who("steam"), "4 unread".to_string()));
        assert_eq!(follow(w.shown(), "5 unread"), Follow::Redraw(who("steam")));
        assert_eq!(follow(w.shown(), ""), Follow::Empty(who("steam")));
        assert_eq!(m.text_emptied(&who("steam")), vec![Act::CancelHide, Act::Hide], "at once, not after 200 ms");
    }

    // parity: TIP-001
    #[test]
    fn the_first_show_waits_for_the_delay_and_leaving_cancels_it() {
        let mut m = TipModel::new(DELAY_MS);
        assert_eq!(m.enter(who("gpu"), true), vec![Act::ArmShow(700)]);
        assert_eq!(m.leave(&who("gpu")), vec![Act::CancelShow], "nobody owns the dialog yet: no hide timer");
        assert_eq!(m.enter(who("gpu"), true), vec![Act::ArmShow(700)]);
        assert_eq!(m.show_fired(who("gpu")), vec![Act::CancelHide, Act::Show(who("gpu"))]);
        assert!(!m.visible(), "not before the window exists");
        m.shown();
        assert!(m.visible());
        // R-25: a show that made no window leaves nothing behind: the next enter waits the full delay
        assert_eq!(m.show_failed(), vec![Act::CancelHide, Act::Hide]);
        assert!(!m.visible() && m.owner().is_none());
        assert_eq!(m.enter(who("gpu"), true), vec![Act::ArmShow(700)]);
    }

    #[test]
    fn a_failed_show_on_the_next_item_takes_the_previous_window_down() {
        let mut m = TipModel::new(DELAY_MS);
        m.show_fired(who("gpu"));
        m.shown();
        assert_eq!(m.leave(&who("gpu")), vec![Act::ArmHide(200), Act::CancelShow]);
        assert_eq!(m.enter(who("cpu"), true), vec![Act::CancelHide, Act::Show(who("cpu"))]);
        // the hide timer is already stopped and the window of "gpu" is still up: the failure itself has to hide it
        assert_eq!(m.show_failed(), vec![Act::CancelHide, Act::Hide]);
        assert!(!m.visible() && m.owner().is_none());
        assert_eq!(m.enter(who("cpu"), true), vec![Act::ArmShow(700)]);
    }

    /// Without a compositor there is no buffer to fail: the test starts at the answer of the send.
    #[test]
    fn a_picture_that_was_not_sent_is_a_failed_show_and_the_window_names_no_text() {
        let mut m = TipModel::new(DELAY_MS);
        let mut w = TipWindow::new();
        m.show_fired(who("gpu"));
        w.shown = Some((who("gpu"), "GPU: 41%".to_string()));
        m.shown();
        assert_eq!(w.sent(Err(Unsent::NoBuffer)), Err(Unsent::NoBuffer), "the owner of the window is told");
        assert_eq!(w.shown(), None, "nothing of this text is on the screen");
        assert_eq!(m.show_failed(), vec![Act::CancelHide, Act::Hide]);
        assert_eq!(m.enter(who("gpu"), true), vec![Act::ArmShow(700)], "the next hover starts anew");
    }

    // parity: TIP-001
    #[test]
    fn leaving_hides_after_200_ms_and_a_quick_second_enter_re_shows_at_once() {
        let mut m = TipModel::new(DELAY_MS);
        m.show_fired(who("gpu"));
        m.shown();
        assert_eq!(m.leave(&who("gpu")), vec![Act::ArmHide(200), Act::CancelShow]);
        // another item within the 200 ms: keepalive + showToolTip at once, no 700 ms wait
        assert_eq!(m.enter(who("cpu"), true), vec![Act::CancelHide, Act::Show(who("cpu"))]);
        assert_eq!(m.owner(), Some(&who("cpu")));
        // the old owner's late leave does not dismiss the new owner's tooltip
        assert_eq!(m.leave(&who("gpu")), vec![Act::CancelShow]);
        assert_eq!(m.leave(&who("cpu")), vec![Act::ArmHide(200), Act::CancelShow]);
        assert_eq!(m.hide_fired(), vec![Act::Hide]);
        assert!(!m.visible());
        assert!(m.hide_fired().is_empty(), "a second timer fire on a hidden dialog does nothing");
        // hidden again: the next enter waits for the delay
        assert_eq!(m.enter(who("cpu"), true), vec![Act::ArmShow(700)]);
    }

    // parity: TIP-003 (an item without text has no tooltip), D-5
    #[test]
    fn an_area_without_text_or_with_the_delay_off_does_nothing() {
        let mut m = TipModel::new(DELAY_MS);
        assert!(m.enter(who("telegram"), false).is_empty());
        let mut off = TipModel::new(0);
        assert!(off.enter(who("gpu"), true).is_empty());
    }

    // parity: TIP-001
    #[test]
    fn a_press_dismisses_and_stops_the_show_timer() {
        let mut m = TipModel::new(DELAY_MS);
        assert_eq!(m.press(), vec![Act::CancelShow, Act::ArmHide(200)]);
    }

    #[test]
    fn an_emptied_text_of_the_owner_hides_at_once_and_a_gone_panel_takes_the_dialog() {
        let mut m = TipModel::new(DELAY_MS);
        m.show_fired(who("battery"));
        m.shown();
        assert_eq!(m.text_emptied(&who("cpu")), Vec::<Act>::new());
        assert_eq!(m.text_emptied(&who("battery")), vec![Act::CancelHide, Act::Hide]);
        m.show_fired(who("battery"));
        m.shown();
        assert_eq!(m.panel_gone(1), vec![Act::CancelShow, Act::CancelHide, Act::Hide]);
        assert!(m.owner().is_none());
    }

    // parity: TIP-002 (S1 section 3: clock (2637,47) 243 wide at the right screen edge; gpu centred under the item)
    #[test]
    fn the_placement_is_libplasmas_centred_under_the_item_and_slid_into_the_screen() {
        let screen = IRectQ { x: 0, y: 0, w: 2880, h: 1800 };
        let panel = IRectQ { x: 0, y: 0, w: 2880, h: 47 };
        // a 243 px wide tooltip under an item at the right edge: slid left until its right edge is the screen's
        let (x, y) = place((2700.0, 4.0, 148.0, 39.0), panel, screen, (243, 45));
        assert_eq!((x, y), (2637, 47));
        // the same item with a narrow tooltip: centred
        let (x, _) = place((2300.0, 4.0, 100.0, 39.0), panel, screen, (134, 129));
        assert_eq!(x, 2350 - 67);
        // the left edge
        let (x, _) = place((0.0, 4.0, 62.0, 39.0), panel, screen, (206, 63));
        assert_eq!(x, 0);
        // the second output: global coordinates, the clamp is that output's
        let second = IRectQ { x: 2880, y: 0, w: 2057, h: 1286 };
        let panel2 = IRectQ { x: 2880, y: 0, w: 2057, h: 47 };
        let (x, y) = place((1900.0, 4.0, 150.0, 39.0), panel2, second, (243, 45));
        assert_eq!((x, y), (2880 + 2057 - 243, 47));
    }

    #[test]
    fn the_live_timer_exists_only_while_a_live_tooltip_is_shown() {
        let mut l = LiveRefresh::default();
        assert_eq!(l.shown(&who("clock"), None), LiveAct::Nothing, "a plain tooltip arms nothing");
        assert_eq!(l.shown(&who("cpu"), Some(LiveKind::Cpu)), LiveAct::Arm);
        assert!(l.is(&who("cpu"), LiveKind::Cpu));
        assert_eq!(l.shown(&who("cpu"), Some(LiveKind::Cpu)), LiveAct::Nothing, "a redraw keeps the one timer");
        assert_eq!(l.shown(&who("gpu"), Some(LiveKind::Gpu)), LiveAct::Nothing, "cpu -> gpu inside the 200 ms: the timer stays");
        assert!(l.is(&who("gpu"), LiveKind::Gpu) && !l.is(&who("cpu"), LiveKind::Cpu));
        assert_eq!(l.shown(&who("clock"), None), LiveAct::Disarm, "gpu -> clock: the timer goes");
        assert_eq!(l.current(), None);
        assert_eq!(l.shown(&who("memory"), Some(LiveKind::Memory)), LiveAct::Arm);
        assert_eq!(l.hidden(), LiveAct::Disarm);
        assert_eq!(l.hidden(), LiveAct::Nothing, "a second hide does nothing");
    }

    #[test]
    fn qt_rounding_of_the_anchor_rect_and_of_negative_halves() {
        assert_eq!(q_round(-121.5), -122);
        assert_eq!(q_round(121.5), 122);
        assert_eq!(to_rect(10.4, 0.0, 20.2, 47.0), IRectQ { x: 10, y: 0, w: 20, h: 47 });
    }
}
