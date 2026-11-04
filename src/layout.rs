//! Panel layout engine (step 1.3a): the slot rectangles of the original panel computed from the same rules.
//!
//! Original, in the order the numbers flow:
//! 1. `sky-panel.js` declares the items (hidden ones skipped); every item with a native tray (`wifi`, `battery`,
//!    `audio`) is preceded by a stock `systemtray` applet that draws nothing but occupies a slot (26 / 4 / 26 logical px,
//!    measured in 0.5).
//! 2. Each Sky indicator publishes `Layout.preferredWidth = kindWidth + (effectiveGap - trayComp) / 1.4`
//!    (indicator `main.qml:518-520`), `min = max = preferred`; the widths are reference px divided by the constant
//!    `PanelScale.referencePxPerLogicalPx = 1.4`, on every output (not the output's own scale).
//! 3. Plasma's panel containment is a `QQuickGridLayout`, 8 px inset on both sides, `rowSpacing` 4. Every cell of a
//!    fixed item is `ceil(preferred)` wide (the item itself keeps its fractional width), cells follow each other with the
//!    spacing, so slot x are integers and the visible gap is 4.0..5.0. A cell whose preferred width is mathematically an
//!    integer but is `55.00000000000001` in IEEE doubles (layout, power) takes the next pixel: the expressions below keep
//!    the original's operand order so the doubles are bit-equal.
//! 4. The spacer (`panelspacer`, preferred = `containment width - everything else`) and the dock (preferred 600, minimum
//!    `max(60 + round(62/1.4), row)`) share what is left.
//!
//! Evidence: `oracle/geom-owner/` (0.5, owner config at scale 1.4 and 1.0). Open: the exact split of the free width between
//! spacer and dock is Qt's shrink arithmetic; the model here (interpolation between minimum and preferred) is within 3 px
//! of the oracle on the two measured panels, see `50-done-1-3a.md`.

use crate::settings::EffItem;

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
/// Dock `Layout.preferredWidth`.
pub const DOCK_PREFERRED: f64 = 600.0;
/// Spacer `Layout.minimumWidth` outside edit mode.
pub const SPACER_MIN: f64 = 1.0;
/// Dock icon box (`iconSize` 44 at scale 1; slots are 44 x 44, y = 2).
pub const DOCK_ICON: f64 = 44.0;
/// Workspace strip cells in reference px (`stripCells`).
pub const STRIP_CELLS: [f64; 6] = [82.0, 82.0, 82.0, 82.0, 82.0, 62.0];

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
    /// Width of the dock's icon row (`row.width`), the dock's minimum width grows to it.
    pub dock_row_width: f64,
    /// Natural picture of an indicator by item key; `None` = not rendered yet.
    pub picture: &'a dyn Fn(&str) -> Option<Picture>,
    /// Implicit width of the fallback text (logical px) of an indicator without picture; 0 = nothing to show.
    pub fallback_width: &'a dyn Fn(&str) -> f64,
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
    /// Fixed glyph image: apple (70 ref px box over a 62 slot), power (65 ref px, overflows right), launcher icon.
    pub glyph: Option<Rect>,
    /// Where a click is taken (`MouseArea`).
    pub hit: Option<Rect>,
    /// Sub-areas: the workspace strip digits, the dock icons.
    pub cells: Vec<Rect>,
}

/// The result.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub slots: Vec<Slot>,
    /// Width of the grid (`window - 16`).
    pub grid_width: f64,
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

/// `stripPhysical - reclaimedBlank` in reference px.
fn workspace_ref_width(m: &Metrics) -> f64 {
    let strip: f64 = STRIP_CELLS.iter().map(|c| m.px(*c)).sum();
    strip - m.px(18.0)
}

/// The art slot width of an indicator (`artWidth` / fallback), logical px, and the picture it draws.
fn art_width(item: &EffItem, m: &Metrics, p: &Params) -> (f64, Option<Picture>) {
    let pic = (p.picture)(&item.key);
    let factor = |pic: &Picture| if pic.svg { m.scale } else { 1.0 };
    match pic {
        Some(pic) => (js_round(pic.w * factor(&pic)) / REF, Some(pic)),
        None => {
            // no picture: `useArtSlot` only when the fallback text is empty; width = absentArtWidth (date, battery) or 0
            let absent = if item.kind == "date" || item.kind == "battery" { 120.0 * m.scale / REF } else { 0.0 };
            let fb = (p.fallback_width)(&item.key);
            (if fb == 0.0 && absent > 0.0 { absent } else { fb }, None)
        }
    }
}

/// `Layout.preferredWidth` of one Sky item (the doubles of the original, same operand order).
fn preferred_width(item: &EffItem, m: &Metrics, p: &Params) -> (f64, Option<Picture>) {
    let (base, pic) = match item.kind.as_str() {
        "workspace" => (workspace_ref_width(m) / REF, None),
        "gap" => (item.width.unwrap_or(44) as f64 / REF, None),
        "launcher" => (m.px(44.0) / REF, None),
        "power" => (m.px(60.0) / REF, None),
        "apple" => (m.px(62.0) / REF, None),
        _ => art_width(item, m, p),
    };
    (base + m.gap_term(), pic)
}

struct Draft {
    slot: Slot,
    metrics: Option<Metrics>,
    pic: Option<Picture>,
    item: Option<EffItem>,
}

/// Lay out `items` (hidden ones are skipped here, like the JS does).
pub fn layout(items: &[EffItem], p: &Params) -> Layout {
    let mut drafts: Vec<Draft> = Vec::new();
    for item in items.iter().filter(|i| i.visible) {
        let kind = item.kind.as_str();
        match kind {
            "kickoff" => drafts.push(fixed_draft(item, KICKOFF_W, None, None)),
            "spacer" => {
                let mut d = fixed_draft(item, SPACER_MIN, None, None);
                d.slot.stretch = true;
                drafts.push(d);
            }
            "dock" => {
                let mut d = fixed_draft(item, DOCK_PREFERRED, None, None);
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
                    drafts.push(Draft { slot: tray_slot(plugin, key, w), metrics: None, pic: None, item: None });
                }
                let m = Metrics::of(item, p.no_trays);
                let (hint, pic) = preferred_width(item, &m, p);
                drafts.push(fixed_draft(item, hint, Some(m), pic));
            }
        }
    }

    let n = drafts.len();
    let grid_width = p.window_width - 2.0 * INSET;
    let gaps = SPACING * n.saturating_sub(1) as f64;
    let fixed_cells: f64 = drafts.iter().filter(|d| !d.slot.stretch).map(|d| d.slot.cell).sum();
    let free = grid_width - fixed_cells - gaps;
    distribute_stretch(&mut drafts, free, p);

    // positions: x of the first cell = inset, every next = ceil of the previous end plus spacing (cells are integers)
    let mut x = INSET;
    let mut slots = Vec::with_capacity(n);
    for mut d in drafts {
        d.slot.rect.x = x;
        if !d.slot.stretch {
            d.slot.rect.w = d.slot.hint;
        }
        x += d.slot.cell + SPACING;
        finish_slot(&mut d, p);
        slots.push(d.slot);
    }
    Layout { slots, grid_width }
}

fn fixed_draft(item: &EffItem, hint: f64, m: Option<Metrics>, pic: Option<Picture>) -> Draft {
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
        },
        metrics: m,
        pic,
        item: Some(item.clone()),
    }
}

/// Spacer + dock share `free`: the spacer's preferred width is what the panel width leaves after every other item at its
/// preferred width and the spacings (`panelspacer/main.qml optimalSize`), both shrink between preferred and minimum in
/// proportion to `preferred - minimum` (Qt Quick Layouts), the dock is rounded to whole px and the spacer takes the rest.
fn distribute_stretch(drafts: &mut [Draft], free: f64, p: &Params) {
    let spacer = drafts.iter().position(|d| d.slot.stretch && d.slot.key == "spacer");
    let dock = drafts.iter().position(|d| d.slot.stretch && d.slot.key == "dock");
    let dock_min = dock.map(|_| (60.0 + js_round(62.0 / REF)).max(p.dock_row_width));
    match (spacer, dock) {
        (Some(s), Some(d)) => {
            let dmin = dock_min.unwrap_or(0.0);
            let dpref = DOCK_PREFERRED.max(dmin);
            let n = drafts.len() as f64;
            let others: f64 = drafts.iter().filter(|x| x.slot.key != "spacer" && x.slot.key != "dock").map(|x| x.slot.hint).sum();
            let spacer_pref = (p.window_width - (others + dpref + SPACING * (n - 1.0))).max(0.0);
            let min_sum = SPACER_MIN + dmin;
            let (dock_w, spacer_w) = if free <= min_sum {
                (dmin, SPACER_MIN)
            } else {
                let span = (dpref - dmin) + (spacer_pref - SPACER_MIN);
                let f = if span > 0.0 { ((free - min_sum) / span).min(1.0) } else { 0.0 };
                let dw = js_round(dmin + (dpref - dmin) * f);
                (dw, free - dw)
            };
            drafts[d].slot.rect.w = dock_w;
            drafts[d].slot.cell = dock_w;
            drafts[s].slot.rect.w = spacer_w.max(0.0);
            drafts[s].slot.cell = spacer_w.max(0.0);
        }
        (Some(i), None) | (None, Some(i)) => {
            let min = if Some(i) == dock { dock_min.unwrap_or(0.0) } else { SPACER_MIN };
            let w = free.floor().max(min);
            drafts[i].slot.rect.w = w;
            drafts[i].slot.cell = w;
        }
        (None, None) => {}
    }
}

/// Picture, glyph and hit rectangles of a slot whose rect is final.
fn finish_slot(d: &mut Draft, p: &Params) {
    let r = d.slot.rect;
    let Some(item) = d.item.clone() else {
        d.slot.hit = Some(r);
        return;
    };
    let Some(m) = d.metrics.as_ref() else {
        // kickoff, spacer, dock
        match item.kind.as_str() {
            "kickoff" => d.slot.hit = Some(r),
            "dock" => d.slot.cells = dock_cells(r, p.dock_row_width),
            _ => {}
        }
        return;
    };
    let centre_off = m.gap_term() / 2.0; // anchors.horizontalCenterOffset = (effectiveGap - trayComp) / (2 * 1.4)
    let local_y = |h: f64| (SLOT_H - h) / 2.0; // anchors.centerIn
    let ceil_y = |h: f64| r.y + local_y(h).ceil(); // Qt snaps the centred y up to a whole logical px
    match item.kind.as_str() {
        "apple" => {
            let appl_box = m.px(70.0);
            let x = m.px(-10.0) / REF;
            let y = js_round(-3.0 + (70.0 - appl_box) / 2.0) / REF;
            d.slot.glyph = Some(Rect { x: r.x + x, y: r.y + y, w: appl_box / REF, h: appl_box / REF });
            d.slot.hit = Some(r);
        }
        "power" => {
            let side = m.px(65.0) / REF;
            let right_margin = m.px(-9.0) / REF;
            d.slot.glyph = Some(Rect { x: r.right() - side - right_margin, y: ceil_y(side), w: side, h: side });
            d.slot.hit = Some(r);
        }
        "launcher" => {
            let side = m.px(40.0) / REF;
            d.slot.glyph = Some(Rect { x: r.x + (r.w - side) / 2.0 + centre_off, y: ceil_y(side), w: side, h: side });
            d.slot.hit = Some(r);
        }
        "gap" => {}
        "workspace" => {
            let off = -m.effective_gap.min(m.px(6.0));
            let mut x = r.x + (m.effective_gap + off) / REF;
            let cells = STRIP_CELLS
                .iter()
                .map(|c| {
                    let w = m.px(*c) / REF;
                    let cell = Rect { x, y: r.y, w, h: SLOT_H };
                    x += w;
                    cell
                })
                .collect();
            d.slot.cells = cells;
        }
        _ => {
            if let Some(pic) = d.pic {
                let factor = if pic.svg { m.scale } else { 1.0 };
                let w = js_round(pic.w * factor) / REF;
                let h = js_round(pic.h * factor) / REF;
                d.slot.picture = Some(Rect { x: r.x + (r.w - w) / 2.0 + centre_off, y: ceil_y(h), w, h });
            }
            // the shared MouseArea spans the tray slot to the left (`width: compact.width + trayComp / 1.4`)
            let tray = m.tray_comp / REF;
            d.slot.hit = Some(Rect { x: r.x - tray, y: r.y, w: r.w + tray, h: r.h });
        }
    }
}

/// The dock's icon areas: 44 x 44 at y = 2, right-aligned, one per shown slot (count = `row_width / 44`).
pub fn dock_cells(dock: Rect, row_width: f64) -> Vec<Rect> {
    let count = (row_width / DOCK_ICON).round().max(0.0) as usize;
    (0..count)
        .map(|i| Rect { x: dock.right() - (count - i) as f64 * DOCK_ICON, y: 2.0, w: DOCK_ICON, h: DOCK_ICON })
        .collect()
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
        let cells = dock_cells(Rect { x: 334.0, y: 4.0, w: 589.0, h: 39.0 }, 308.0);
        assert_eq!(cells.len(), 7);
        assert_eq!(cells[0].x, 615.0);
        assert_eq!(cells[6].x, 879.0);
    }
}
