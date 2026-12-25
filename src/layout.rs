//! Panel layout engine (step 1.3a): the slot rectangles of the original panel computed from the same rules.
//!
//! Original, in the order the numbers flow:
//! 1. `sky-panel.js` declares the items (hidden ones skipped); every item with a native tray (`wifi`, `battery`,
//!    `audio`) is preceded by a stock `systemtray` applet that draws nothing but occupies a slot (26 / 4 / 26 logical px,
//!    measured in 0.5).
//! 2. Each Sky indicator publishes `Layout.preferredWidth = kindWidth + (effectiveGap - trayComp) / 1.4`
//!    (indicator `main.qml:518-520`), `min = max = preferred`; the widths are reference px divided by the constant
//!    `PanelScale.referencePxPerLogicalPx = 1.4`, on every output (not the output's own scale).
//! 3. Plasma's panel containment is a `QQuickGridLayout` (plasma-desktop v6.8.2 `containments/panel/main.qml:405-445`): every
//!    applet sits in an `AppletContainer` whose `Layout.minimum/preferred/maximumWidth` come from the applet's hints by the
//!    `findPositive` rules of `main.qml:278-285` (`container_hints`), `columnSpacing` 4, the grid inset 8 px on both sides. The grid
//!    arithmetic is Qt 6.12.0's `QGridLayoutEngine` (`layout/qgrid.rs`, a translation of `calculateGeometries` with
//!    `snapToPixelGrid`): a fixed item's cell is `ceil(hint)` wide while the item keeps its fractional width (slot x are integers, the
//!    visible gap 4.0..5.0); a cell whose preferred width is mathematically an integer but is `55.00000000000001` in IEEE doubles
//!    (layout, power) takes the next pixel, so the expressions below keep the original's operand order.
//! 4. The spacer (`panelspacer`: minimum 1, preferred `optimalSize` = containment width minus every other child at its preferred width
//!    plus one `rowSpacing` each, the `Repeater` child included, `panel_spacer_optimal_sizes`) and the dock (minimum
//!    `max(60 + round(62/1.4), row)`, preferred 600) both fill the width; when the sum of the preferred sizes exceeds the grid, Qt
//!    shrinks them by `desired * (available / sumDesired) ^ (desired / sumDesired)` (`growthFactorBelowPreferredSize`).
//!    `lastSpacer` (visible when no applet fills the width) is a layout child too.
//! 5. Pictures and glyphs inside a slot are positioned by `QQuickAnchors` (`centerIn`: `qRound(parent/2) - qRound(item/2) +
//!    offset`), see `finish_slot`.
//!
//! Evidence: `oracle/geom-owner/` (0.5, owner config at scale 1.4 and 1.0) and `oracle/geom-owner/layout-hints.txt` (the container
//! hints of every layout child read in the bench, step 1.3a-fix); 0 px on all 21 slots of both panels (`tests/layout_owner.rs`).

use crate::settings::EffItem;

pub mod qgrid;
use qgrid::{SizeHints, arrange_row, q_round};

/// `Sky.PanelScale.referencePxPerLogicalPx`.
pub const REF: f64 = 1.4;
/// Layout inset left and right (`DeclarativeDropArea` 8 px).
pub const INSET: f64 = 8.0;
/// Top of every slot (`AppletContainer` y).
pub const SLOT_Y: f64 = 4.0;
/// Height of every slot.
pub const SLOT_H: f64 = 39.0;
/// `Kirigami.Units.smallSpacing` = `rowSpacing` of the containment layout.
pub const SPACING: f64 = 4.0;
/// Width of the blank stock kickoff slot (its compact item is a panel-high square, rule K keeps it).
pub const KICKOFF_W: f64 = 39.0;
/// Picture box of the hidden-tray button in the blank kickoff slot, reference px (0.13 mockup: the `blank.svg` picture of the 0.5
/// slot 1, 48 ref px = 34.29 logical). The box sits at the slot's top-left corner.
pub const TRAY_BUTTON_REF: f64 = 48.0;
/// Dock `Layout.preferredWidth`.
pub const DOCK_PREFERRED: f64 = 600.0;
/// Spacer `Layout.minimumWidth` outside edit mode.
pub const SPACER_MIN: f64 = 1.0;
/// Side of a dock slot at the dock's scale 1 (`iconSize` 44; slots are 44 x 44, y = 2).
pub const DOCK_ICON: f64 = 44.0;
/// Six equal workspace cells, with the original 472 reference px total.
pub const STRIP_CELLS: [f64; 6] = [472.0 / 6.0; 6];
/// Visible separation of the old drop-target frames (0fe6ba84 removed their 3.5 px side insets).
pub const STRIP_CELL_GAP: f64 = 6.0;

/// Axis-aligned rectangle in panel-window logical px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn right(&self) -> f64 {
        self.x + self.w
    }
}

/// Widths of the three stock `systemtray` slots (0.5: 26 / 4 / 26 at both scales; the battery tray is 4 in the bench, which
/// has no UPower: «не проверено» on the live machine, so the values are parameters, not constants of the algorithm).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrayWidths {
    pub network: f64,
    pub battery: f64,
    pub volume: f64,
}

impl Default for TrayWidths {
    fn default() -> Self {
        Self { network: 26.0, battery: 4.0, volume: 26.0 }
    }
}

/// The dock's row of icons. The one geometry of its slots: the dock draws its icons in [`DockRow::cells`], and the same rectangles are
/// the mouse areas (light, tooltip, the place of a slot's window list, the drag).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockRow {
    /// the shown slots
    pub count: usize,
    /// a slot is a square of `iconSize` = `px(44)` at the dock's scale (`items::dock::Settings::row`)
    pub side: f64,
}

impl DockRow {
    /// `row.width`
    pub fn width(&self) -> f64 {
        self.count as f64 * self.side
    }

    /// The slots, left to right, in the dock's applet rectangle: right-aligned without spacing (`layoutDirection: RightToLeft`,
    /// `anchors.right`), centred vertically (`anchors.verticalCenter`: `qRound(parent / 2) - qRound(item / 2)`).
    pub fn cells(&self, dock: &Rect) -> Vec<Rect> {
        let y = dock.y + js_round(dock.h / 2.0) - js_round(self.side / 2.0);
        (0..self.count).map(|i| Rect { x: dock.right() - (self.count - i) as f64 * self.side, y, w: self.side, h: self.side }).collect()
    }
}

/// The picture an indicator shows (natural size in reference px as `<size>` or the file header says).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Picture {
    pub w: f64,
    pub h: f64,
    /// `.svg`: the item scale is applied by the indicator (`artFactor`); PNG renderers (weather, gpu) apply it themselves.
    pub svg: bool,
}

/// Everything the layout needs besides the items.
pub struct Params<'a> {
    /// Logical width of the panel window (`wp_viewport` destination: 2057 at 1.4 for a 2880 px output, 2880 at 1.0).
    pub window_width: f64,
    pub trays: TrayWidths,
    /// `skyNoTrays` (bench): no stock tray slots and `trayComp` = 0.
    pub no_trays: bool,
    /// The dock's icon row: the dock's minimum width grows to its width, its slots are the dock's cells.
    pub dock_row: DockRow,
    /// Natural picture of an indicator by item key; `None` = not rendered yet.
    pub picture: &'a dyn Fn(&str) -> Option<Picture>,
    /// Implicit width of the fallback text (logical px) of an indicator without picture; 0 = nothing to show.
    pub fallback_width: &'a dyn Fn(&str) -> f64,
    /// Cells the workspace strip shows: `Math.min(6, stripDesktopIds.length)` (IND:644); the slot keeps its full width. 6 until the
    /// window model has said how many desktops there are.
    pub strip_cells: usize,
    /// Logical size of the pinned application indicator, from the dock's Settings::icon_size.
    pub sni_icon_size: f64,
}

/// What a slot is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotKind {
    /// A Sky item (`kind` of the effective panel: apple, kickoff, spacer, dock, ... command, launcher, gap).
    Item(String),
    /// Stock `systemtray` applet hosting one popup (plugin name: `org.kde.plasma.networkmanagement`, ...).
    Tray(&'static str),
}

/// One laid-out slot.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub key: String,
    pub kind: SlotKind,
    /// `Layout.preferredWidth` as the original publishes it (exact double).
    pub hint: f64,
    /// Width of the grid cell (`ceil(hint)`; for the stretch items the width they were given).
    pub cell: f64,
    /// The slot rectangle: x integer, width fractional for fixed items.
    pub rect: Rect,
    pub stretch: bool,
    /// The drawn picture (art slot).
    pub picture: Option<Rect>,
    /// Fixed glyph image: apple (70 ref px box over a 62 slot), power (60 ref px, overflows right), launcher icon. Also the place of
    /// the wifi item's text glyph in the phone state: as wide as the text, as high as the slot.
    pub glyph: Option<Rect>,
    /// Where a click is taken (`MouseArea`): the slot, for an item with a stock tray slot in front of it from that slot's left edge.
    pub hit: Option<Rect>,
    /// Sub-areas: the workspace strip digits, the dock icons.
    pub cells: Vec<Rect>,
    /// `popupAnchor().x` before `Math.round` (IND:298-301), panel-local logical px: `slot.x + (slot.width + (effectiveGap - trayComp) / 1.4) / 2`.
    /// Sky items only; the menus hang at it.
    pub anchor_x: Option<f64>,
}

/// The result.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub slots: Vec<Slot>,
    /// Width of the grid (`window - 16`).
    pub grid_width: f64,
}

impl Layout {
    /// The slot that carries the hidden-tray button (the blank kickoff slot) and its picture box; `None` when the panel has no
    /// visible kickoff item.
    pub fn tray_button(&self) -> Option<TrayButtonRects> {
        let slot = self.slots.iter().find(|s| s.kind == SlotKind::Item("kickoff".to_string()))?;
        Some(TrayButtonRects { slot: slot.rect, picture: slot.glyph? })
    }
}

/// Geometry of the hidden-tray button.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrayButtonRects {
    /// The kickoff slot (x 57, y 4, 39 x 39 on the owner's panel).
    pub slot: Rect,
    /// Where the chevron's picture box sits (34.29 x 34.29 at the slot's top-left).
    pub picture: Rect,
}

/// JavaScript `Math.round` (half toward +inf): the original's `px()` and `Math.round(natural * factor)`.
pub fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

fn tray_slot(plugin: &'static str, key: &str, width: f64) -> Slot {
    Slot {
        key: key.to_string(),
        kind: SlotKind::Tray(plugin),
        hint: width,
        cell: width.ceil(),
        rect: Rect { x: 0.0, y: SLOT_Y, w: width, h: SLOT_H },
        stretch: false,
        picture: None,
        glyph: None,
        hit: None,
        cells: Vec::new(),
        anchor_x: None,
    }
}

fn native_tray(kind: &str) -> Option<(&'static str, &'static str)> {
    match kind {
        "wifi" => Some(("org.kde.plasma.networkmanagement", "tray-network")),
        "battery" => Some(("org.kde.plasma.battery", "tray-battery")),
        "audio" => Some(("org.kde.plasma.volume", "tray-volume")),
        _ => None,
    }
}

/// Per-item geometry inputs derived once (all in the original's units: reference px, `itemScale`).
struct Metrics {
    scale: f64,
    effective_gap: f64,
    tray_comp: f64,
}

impl Metrics {
    fn of(item: &EffItem, no_trays: bool) -> Self {
        // indicator(kind, leading, trayWidth): gap -> leadingGap; tray only for the three tray kinds; own kinds have none
        let tray = if no_trays { 0.0 } else { item.tray.unwrap_or(0) as f64 };
        let leading = if matches!(item.kind.as_str(), "gap") { 0.0 } else { item.gap as f64 };
        let effective_gap = if item.kind == "power" { leading - 7.0 } else { (leading - 7.0).max(0.0) };
        let scale = if item.scale > 0.0 { item.scale } else { 1.0 };
        Self { scale, effective_gap, tray_comp: tray }
    }

    /// `px(v) = Math.round(v * itemScale)`.
    fn px(&self, v: f64) -> f64 {
        js_round(v * self.scale)
    }

    /// `(effectiveGap - trayComp) / 1.4`
    fn gap_term(&self) -> f64 {
        (self.effective_gap - self.tray_comp) / REF
    }
}

/// The strip's six visible areas occupy their full reference width.
fn workspace_ref_width(m: &Metrics) -> f64 {
    m.px(STRIP_CELLS.iter().sum())
}

/// Single source of the strip's digit, pointer, and exported drop-target areas.
fn workspace_areas(slot: Rect, m: &Metrics, count: usize) -> Vec<Rect> {
    let total = workspace_ref_width(m) / REF;
    let width = (total - (STRIP_CELLS.len() - 1) as f64 * STRIP_CELL_GAP) / STRIP_CELLS.len() as f64;
    let left = slot.x + (slot.w - total) / 2.0;
    (0..count.min(STRIP_CELLS.len()))
        .map(|i| Rect { x: left + i as f64 * (width + STRIP_CELL_GAP), y: slot.y, w: width, h: slot.h })
        .collect()
}

/// The art slot width of an indicator (`artWidth` / fallback), logical px, and the picture it draws.
fn art_width(item: &EffItem, m: &Metrics, p: &Params) -> (f64, Option<Picture>) {
    let pic = (p.picture)(&item.key);
    let factor = |pic: &Picture| if pic.svg { m.scale } else { 1.0 };
    match pic {
        Some(pic) if item.kind == "sni" => (p.sni_icon_size, Some(pic)),
        Some(pic) => (js_round(pic.w * factor(&pic)) / REF, Some(pic)),
        None => {
            // no picture: `useArtSlot` only when the fallback text is empty; width = absentArtWidth (date, battery) or 0
            let absent = if item.kind == "date" || item.kind == "battery" { 120.0 * m.scale / REF } else { 0.0 };
            let fb = (p.fallback_width)(&item.key);
            (if fb == 0.0 && absent > 0.0 { absent } else { fb }, None)
        }
    }
}

/// `Layout.preferredWidth` of one Sky item (the doubles of the original, same operand order). Never below 0: the tray slot in front
/// can be wider than all the item needs (a small picture with a small gap, the phone glyph), and the containment takes a negative
/// width for "not set" and gives the slot the panel's height (`find_positive`): 39 px of nothing.
fn preferred_width(item: &EffItem, m: &Metrics, p: &Params) -> (f64, Option<Picture>) {
    let (base, pic) = match item.kind.as_str() {
        "workspace" => (workspace_ref_width(m) / REF, None),
        "gap" => (item.width.unwrap_or(44) as f64 / REF, None),
        "launcher" => (m.px(44.0) / REF, None),
        "power" => (m.px(60.0) / REF, None),
        "apple" => (m.px(62.0) / REF, None),
        _ => art_width(item, m, p),
    };
    ((base + m.gap_term()).max(0.0), pic)
}

/// `Layout.*` of the applet (`PlasmoidItem`), as `libplasma` propagates the representation's hints. Negative = the QML
/// default (`preferredWidth -1`); the maximum defaults to infinity.
#[derive(Clone, Copy, Debug, PartialEq)]
struct AppletHints {
    min: f64,
    pref: f64,
    max: f64,
    fill: bool,
}

impl AppletHints {
    /// A Sky indicator: `Layout.minimumWidth = maximumWidth = preferredWidth` (indicator `main.qml:19-21`).
    fn fixed(w: f64) -> Self {
        Self { min: w, pref: w, max: w, fill: false }
    }
}

/// `findPositive(first, second)` of the containment's `AppletContainer`.
fn find_positive(first: f64, second: f64) -> f64 {
    if first > 0.0 { first } else { second }
}

/// The three `Layout.*Width` values of the `AppletContainer` that wraps an applet (containment `main.qml:278-285`, horizontal).
fn container_hints(a: &AppletHints, avail_height: f64, root_width: f64) -> SizeHints {
    let min = find_positive(a.min, avail_height);
    let pref = find_positive(a.pref, min);
    let max = if a.fill { find_positive(a.max, root_width) } else { a.max.min(pref) };
    SizeHints { min, pref, max }
}

struct Draft {
    slot: Slot,
    metrics: Option<Metrics>,
    pic: Option<Picture>,
    item: Option<EffItem>,
    applet: AppletHints,
    /// `panelspacer` with `expanding` true: its preferred width is `optimalSize`.
    expanding_spacer: bool,
}

/// Lay out `items` (hidden ones are skipped here, like the JS does).
pub fn layout(items: &[EffItem], p: &Params) -> Layout {
    let mut drafts: Vec<Draft> = Vec::new();
    let dock_min = (60.0 + js_round(62.0 / REF)).max(p.dock_row.width());
    for item in items.iter().filter(|i| i.visible) {
        let kind = item.kind.as_str();
        // A pinned SNI has no container until its host record exists. A zero-width
        // container would still inherit SLOT_H as its minimum width.
        if kind == "sni" && (p.picture)(&item.key).is_none() {
            continue;
        }
        match kind {
            // the stock kickoff applet: Layout.minimumWidth = preferredWidth = panel height, maximum default (measured 0.5/1.3a-fix)
            "kickoff" => {
                let a = AppletHints { min: KICKOFF_W, pref: KICKOFF_W, max: f64::INFINITY, fill: false };
                drafts.push(fixed_draft(item, KICKOFF_W, None, None, a, false));
            }
            // panelspacer: min 1 (edit mode off), preferred = optimalSize (filled in below), fillWidth = `expanding`
            "spacer" => {
                let a = AppletHints { min: SPACER_MIN, pref: 0.0, max: f64::INFINITY, fill: true };
                let mut d = fixed_draft(item, SPACER_MIN, None, None, a, true);
                d.slot.stretch = true;
                drafts.push(d);
            }
            "dock" => {
                let a = AppletHints { min: dock_min, pref: DOCK_PREFERRED, max: f64::INFINITY, fill: true };
                let mut d = fixed_draft(item, DOCK_PREFERRED, None, None, a, false);
                d.slot.stretch = true;
                drafts.push(d);
            }
            _ => {
                if let (false, Some((plugin, key))) = (p.no_trays, native_tray(kind)) {
                    let w = match plugin {
                        "org.kde.plasma.networkmanagement" => p.trays.network,
                        "org.kde.plasma.battery" => p.trays.battery,
                        _ => p.trays.volume,
                    };
                    // the stock system tray: Layout.minimumWidth = content + smallSpacing, preferred unset, maximum default
                    let a = AppletHints { min: w, pref: -1.0, max: f64::INFINITY, fill: false };
                    drafts.push(Draft { slot: tray_slot(plugin, key, w), metrics: None, pic: None, item: None, applet: a, expanding_spacer: false });
                }
                let m = Metrics::of(item, p.no_trays);
                let (hint, pic) = preferred_width(item, &m, p);
                drafts.push(fixed_draft(item, hint, Some(m), pic, AppletHints::fixed(hint), false));
            }
        }
    }

    let n = drafts.len();
    let grid_width = p.window_width - 2.0 * INSET;
    let root_width = p.window_width;

    // the containers' own hints (everything except the expanding spacers, whose preferred width depends on them)
    let mut containers: Vec<SizeHints> = drafts.iter().map(|d| container_hints(&d.applet, SLOT_H, root_width)).collect();
    let optimal = panel_spacer_optimal_sizes(&drafts, &containers, root_width, !has_fill(&drafts));
    let mut next_spacer = 0;
    for (i, d) in drafts.iter_mut().enumerate() {
        if d.expanding_spacer {
            d.applet.pref = optimal[next_spacer];
            d.slot.hint = optimal[next_spacer];
            next_spacer += 1;
            containers[i] = container_hints(&d.applet, SLOT_H, root_width);
        }
    }

    // the children of the containment's GridLayout that take part: every visible container, plus `lastSpacer` (visible when no
    // applet fills the width; hints: minimum 0, preferred unset -> fallback width 0, maximum default, fillWidth)
    let mut hints: Vec<SizeHints> = containers.iter().map(|c| c.effective()).collect();
    let last_spacer = !has_fill(&drafts);
    if last_spacer {
        hints.push(LAST_SPACER_HINTS.effective());
    }
    let cells = arrange_row(&hints, SPACING, grid_width);

    let mut slots: Vec<Slot> = Vec::with_capacity(n);
    for (mut d, c) in drafts.into_iter().zip(&cells) {
        d.slot.rect.x = INSET + c.x;
        d.slot.rect.w = c.width;
        d.slot.cell = c.cell;
        // the stock tray slot of an item stands right before it
        let tray = slots.last().filter(|s| matches!(s.kind, SlotKind::Tray(_))).map(|s| s.rect);
        finish_slot(&mut d, tray, p);
        slots.push(d.slot);
    }
    Layout { slots, grid_width }
}

/// `Layout.fillWidth` of at least one applet (`checkLastSpacer`: `hasSpacer`).
fn has_fill(drafts: &[Draft]) -> bool {
    drafts.iter().any(|d| d.applet.fill)
}

/// The `lastSpacer` item of the containment (`Layout.fillWidth: true`, nothing else set).
const LAST_SPACER_HINTS: SizeHints = SizeHints { min: 0.0, pref: -1.0, max: f64::INFINITY };

fn fixed_draft(item: &EffItem, hint: f64, m: Option<Metrics>, pic: Option<Picture>, applet: AppletHints, expanding_spacer: bool) -> Draft {
    Draft {
        slot: Slot {
            key: item.key.clone(),
            kind: SlotKind::Item(item.kind.clone()),
            hint,
            cell: hint.ceil(),
            rect: Rect { x: 0.0, y: SLOT_Y, w: hint, h: SLOT_H },
            stretch: false,
            picture: None,
            glyph: None,
            hit: None,
            cells: Vec::new(),
            anchor_x: None,
        },
        metrics: m,
        pic,
        item: Some(item.clone()),
        applet,
        expanding_spacer,
    }
}

/// `panelspacer/main.qml` `optimalSize` for every expanding spacer, translated line by line (plasma-workspace v6.8.2). The
/// children visited are those of the containment's GridLayout in child order: the containers, then the `Repeater` (visible, its
/// attached `Layout` has minimum 0 / preferred -1 / maximum infinity, so it adds one `rowSpacing`), then `lastSpacer` when it
/// is visible. Measured: `oracle/geom-owner/layout-hints.txt` (spacer preferred 238.714 = 2057 - 1814.286 - 4).
fn panel_spacer_optimal_sizes(drafts: &[Draft], containers: &[SizeHints], root_width: f64, last_spacer: bool) -> Vec<f64> {
    let mut expanding_spacers = 0usize;
    let mut size_hints: Vec<f64> = vec![0.0];
    // (min, pref, max) as `child.Layout.*` read them
    let mut others: Vec<(f64, f64, f64)> = containers.iter().map(|c| (c.min, c.pref, c.max)).collect();
    others.push((0.0, -1.0, f64::INFINITY)); // Repeater
    if last_spacer {
        others.push((LAST_SPACER_HINTS.min, LAST_SPACER_HINTS.pref, LAST_SPACER_HINTS.max));
    }
    for (i, (min, pref, max)) in others.iter().enumerate() {
        if drafts.get(i).is_some_and(|d| d.expanding_spacer) {
            size_hints.push(0.0);
            expanding_spacers += 1;
        } else {
            let last = size_hints.len() - 1;
            size_hints[last] += max.min(min.max(*pref)) + SPACING;
        }
    }
    let last = size_hints.len() - 1;
    size_hints[0] *= 2.0;
    size_hints[last] *= 2.0;
    (0..expanding_spacers)
        .map(|idx| (root_width / expanding_spacers as f64 - size_hints[idx] / 2.0 - size_hints[idx + 1] / 2.0).max(0.0))
        .collect()
}

/// Picture, glyph and hit rectangles of a slot whose rect is final. `tray`: the stock tray slot in front of the item.
fn finish_slot(d: &mut Draft, tray: Option<Rect>, p: &Params) {
    let r = d.slot.rect;
    let Some(item) = d.item.clone() else {
        d.slot.hit = Some(r);
        return;
    };
    let Some(m) = d.metrics.as_ref() else {
        // kickoff, spacer, dock
        match item.kind.as_str() {
            // the hidden-tray button lives in the blank kickoff slot (step 1.3b, decisions D4, mockup `oracle/tray-mockup`): the slot
            // keeps its 39 px and its x, only its picture box is new. `hit` stays the geometric slot; whether it answers a click
            // at all (no hit area while the tray is empty) is the item's state (`items::tray::TrayButton::hit`).
            "kickoff" => {
                let side = TRAY_BUTTON_REF / REF;
                d.slot.glyph = Some(Rect { x: r.x, y: r.y, w: side, h: side });
                d.slot.hit = Some(r);
            }
            "dock" => d.slot.cells = p.dock_row.cells(&r),
            _ => {}
        }
        return;
    };
    d.slot.anchor_x = Some(r.x + (r.w + m.gap_term()) / 2.0);
    let centre_off = m.gap_term() / 2.0; // anchors.horizontalCenterOffset = (effectiveGap - trayComp) / (2 * 1.4)
    // `anchors.centerIn` / `verticalCenter`: QQuickAnchors `hcenter`/`vcenter` use `qRound(size / 2)` of the parent and of the item
    // (qquickanchors.cpp:48-62, `alignWhenCentering` default true); the offset is added unrounded (centerInChanged, :188-197)
    let centre_y = |h: f64| r.y + q_round(r.h / 2.0) - q_round(h / 2.0);
    let centre_x = |w: f64| r.x + q_round(r.w / 2.0) - q_round(w / 2.0) + centre_off;
    match item.kind.as_str() {
        "apple" => {
            let appl_box = m.px(70.0);
            let x = m.px(-10.0) / REF;
            let side = appl_box / REF;
            d.slot.glyph = Some(Rect { x: r.x + x, y: centre_y(side), w: side, h: side });
            d.slot.hit = Some(r);
        }
        "power" => {
            // the disc of the 64 px drawing fills 58/64 of its box (the 48 px one of the original: 40/48 of a px(65) box with
            // rightMargin px(-9)); this box keeps the disc's size and right edge
            let side = m.px(60.0) / REF;
            let right_margin = m.px(-6.0) / REF;
            d.slot.glyph = Some(Rect { x: r.right() - side - right_margin, y: centre_y(side), w: side, h: side });
            d.slot.hit = Some(r);
        }
        "launcher" => {
            let side = m.px(40.0) / REF;
            d.slot.glyph = Some(Rect { x: centre_x(side), y: centre_y(side), w: side, h: side });
            d.slot.hit = Some(r);
        }
        "gap" => {}
        "workspace" => {
            d.slot.cells = workspace_areas(r, m, p.strip_cells);
        }
        _ => {
            if let Some(pic) = d.pic {
                let factor = if pic.svg { m.scale } else { 1.0 };
                let (w, h) = if item.kind == "sni" { (p.sni_icon_size, p.sni_icon_size) } else { (js_round(pic.w * factor) / REF, js_round(pic.h * factor) / REF) };
                d.slot.picture = Some(Rect { x: centre_x(w), y: centre_y(h), w, h });
            } else if item.kind == "wifi" {
                // the fallback `Text` is anchored like the picture (`centerIn` with the same offset), over the tray slot
                let w = (p.fallback_width)(&item.key);
                d.slot.glyph = (w > 0.0).then(|| Rect { x: centre_x(w), y: r.y, w, h: r.h });
            }
            // the shared MouseArea spans the tray slot to the left. The original adds the constant `trayComp / 1.4` (30 px, the wifi
            // item's 31.4: a tray slot of 26 and the 4 px between); without a battery its tray slot is 4 px and the constant reaches
            // over the item before it
            let left = tray.map_or(r.x, |t| t.x);
            d.slot.hit = Some(Rect { x: left, y: r.y, w: r.right() - left, h: r.h });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_round_is_half_up() {
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_round(-2.5), -2.0);
        assert_eq!(js_round(-10.0), -10.0);
        assert_eq!(js_round(44.2857), 44.0);
    }

    #[test]
    fn ieee_noise_takes_the_next_pixel() {
        // layout badge 67 ref px, gap 17: 47.857... + 10/1.4 is 55.00000000000001 in doubles, the cell is 56
        let hint = js_round(67.0) / REF + (10.0 - 0.0) / REF;
        assert!(hint > 55.0 && hint.ceil() == 56.0);
        // power: 60/1.4 + (3 - 7)/1.4
        let power = js_round(60.0) / REF + (-4.0 - 0.0) / REF;
        assert!(power > 40.0 && power.ceil() == 41.0);
    }

    #[test]
    fn dock_areas_are_right_aligned() {
        let cells = DockRow { count: 7, side: DOCK_ICON }.cells(&Rect { x: 334.0, y: 4.0, w: 589.0, h: 39.0 });
        assert_eq!(cells.len(), 7);
        assert_eq!(cells[0], Rect { x: 615.0, y: 2.0, w: 44.0, h: 44.0 });
        assert_eq!(cells[6].x, 879.0);
    }

    fn item(kind: &str, gap: i64, scale: f64) -> EffItem {
        let tray = match kind {
            "wifi" => Some(44),
            "battery" | "audio" => Some(42),
            _ => None,
        };
        EffItem {
            kind: kind.into(),
            sni_id: None,
            visible: true,
            gap,
            scale,
            key: kind.into(),
            tray,
            width: None,
            app: None,
            icon: None,
            click: None,
            period: None,
            by_screen: false,
            force_close: false,
            week_numbers: true,
            menu_icons: Default::default(),
        }
    }

    /// The pictures of the panel at scale 1; the wifi item has none in the phone state, its text glyph is 19.6 px wide.
    fn lay(items: &[EffItem], phone: bool, trays: TrayWidths) -> Layout {
        let picture = |key: &str| match key {
            "wifi" if !phone => Some(Picture { w: 52.0, h: 30.0, svg: true }),
            "battery" => Some(Picture { w: 57.0, h: 40.0, svg: true }),
            "weather" => Some(Picture { w: 92.0, h: 56.0, svg: false }),
            "ping" => Some(Picture { w: 40.0, h: 40.0, svg: true }),
            _ => None,
        };
        let text = |key: &str| if phone && key == "wifi" { 19.6 } else { 0.0 };
        layout(items, &Params { window_width: 2057.0, trays, no_trays: false, dock_row: DockRow { count: 0, side: DOCK_ICON }, picture: &picture, fallback_width: &text, strip_cells: 6, sni_icon_size: 44.0 })
    }

    fn slot<'a>(l: &'a Layout, key: &str) -> &'a Slot {
        l.slots.iter().find(|s| s.key == key).expect("slot")
    }

    /// 75 % and a gap of 11, 80 % and a gap of 8: the tray slot in front is wider than the picture and the gap need. The slot is 0 wide
    /// then, as at 75 % and 12, not as wide as the panel is high.
    #[test]
    fn a_smaller_gap_never_makes_an_item_wider() {
        for percent in (75..=150).step_by(5) {
            let mut before = 0.0;
            for gap in -20..=60 {
                let l = lay(&[item("wifi", gap, f64::from(percent) / 100.0), item("ping", 6, 1.0)], false, TrayWidths::default());
                let (wifi, next) = (slot(&l, "wifi"), slot(&l, "ping").rect.x);
                assert_eq!(wifi.rect.w, wifi.hint, "{percent} % gap {gap}: the slot is as wide as the item asks");
                assert!(next >= before, "{percent} % gap {gap}: the next item stands at {next}, with a gap 1 px smaller at {before}");
                before = next;
            }
        }
        let at = |gap| slot(&lay(&[item("wifi", gap, 0.75), item("ping", 6, 1.0)], false, TrayWidths::default()), "ping").rect.x;
        assert_eq!(at(11), at(12));
    }

    /// A phone on the cable: the glyph is narrower than the tray slot, so the item's own slot is 0 wide. The glyph stands in the place the
    /// two make, where the picture would stand, and nothing of it reaches under the next item.
    #[test]
    fn the_phone_glyph_has_a_place_as_wide_as_it_needs() {
        for gap in [0, 12, 40] {
            for scale in [0.75, 1.0, 1.5] {
                let l = lay(&[item("wifi", gap, scale), item("ping", 6, 1.0)], true, TrayWidths::default());
                let (tray, wifi, next) = (slot(&l, "tray-network").rect, slot(&l, "wifi"), slot(&l, "ping").rect.x);
                let glyph = wifi.glyph.expect("glyph");
                assert_eq!(glyph.w, 19.6);
                assert!(glyph.x >= tray.x && glyph.right() <= wifi.rect.right() + 0.5, "gap {gap} x{scale}: {glyph:?} between {} and {}", tray.x, wifi.rect.right());
                // the 4 px between two slots and, with a small gap, half of what the tray slot is wider than the glyph
                assert!(next - glyph.right() < 10.5, "gap {gap} x{scale}: {} px of nothing after the glyph", next - glyph.right());
                let hit = wifi.hit.expect("hit");
                assert!(hit.x <= glyph.x && hit.right() + 0.5 >= glyph.right());
            }
        }
    }

    /// The area of an item with a tray slot in front starts where that slot starts: 30 px before the item with a battery (what the
    /// original's constant is), 8 without one, so that the whole weather picture stays the weather's.
    #[test]
    fn the_area_of_the_battery_ends_where_the_item_before_it_begins() {
        use crate::wayland::input::HitTable;
        for (battery, reach) in [(26.0, 30.0), (4.0, 8.0)] {
            let l = lay(&[item("weather", 12, 1.0), item("battery", 12, 1.0), item("audio", 12, 1.0)], false, TrayWidths { battery, ..TrayWidths::default() });
            let (tray, slot_b) = (slot(&l, "tray-battery").rect, slot(&l, "battery"));
            let hit = slot_b.hit.expect("hit");
            assert_eq!((hit.x, slot_b.rect.x - hit.x), (tray.x, reach), "battery tray {battery}");
            assert!((hit.right() - slot_b.rect.right()).abs() < 1e-9);
            let table = HitTable::from_layout(&l.slots);
            let picture = slot(&l, "weather").picture.expect("picture");
            for i in 0..picture.w as usize {
                let at = table.at((picture.x + i as f64, 20.0)).map(|n| table.areas[n].key.as_str());
                assert_eq!(at, Some("weather"), "battery tray {battery}: {i} px into the picture");
            }
        }
    }

    #[test]
    fn a_dock_row_is_one_run_of_squares_at_every_size() {
        let dock = Rect { x: 300.0, y: 4.0, w: 700.5, h: 39.0 };
        for side in [22.0, 33.0, 44.0, 51.0, 66.0, 132.0] {
            for count in [0, 1, 8, 200] {
                let row = DockRow { count, side };
                let cells = row.cells(&dock);
                assert_eq!(cells.len(), count);
                assert!(cells.iter().all(|c| (c.w, c.h) == (side, side)));
                assert!(cells.windows(2).all(|p| p[0].right() == p[1].x));
                if let (Some(first), Some(last)) = (cells.first(), cells.last()) {
                    assert_eq!((last.right(), last.right() - first.x), (dock.right(), row.width()));
                }
            }
        }
    }
}
