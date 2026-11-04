//! Translation of Qt's grid layout arithmetic as `QQuickGridLayout` uses it (Qt 6.12.0, tag v6.12.0, read at
//! `work/2026-11-04-panel-rust/src-qt/`):
//!
//! * `qtdeclarative/src/quicklayouts/qquicklayout.cpp` `QQuickLayout::effectiveSizeHints_helper` (explicit hints only;
//!   the containment's `AppletContainer` sets all three of minimum/preferred/maximum, so no implicit source is read),
//!   `effectiveSizePolicy_helper` (`Layout.fillWidth: true` -> `QLayoutPolicy::Preferred` = grow + shrink flags),
//!   `qquickgridlayoutengine_p.h` (`QQuickGridLayoutEngine` = `QGridLayoutEngine(AlignVCenter, snapToPixelGrid = true)`);
//! * `qtbase/src/gui/util/qgridlayoutengine.cpp`: `QGridLayoutItem::box`, `QGridLayoutBox::{add,combine,normalize}`,
//!   `QGridLayoutRowData::{totalBox,stealBox,calculateGeometries}`, `QGridLayoutItem::geometryWithin`,
//!   `QGridLayoutEngine::setGeometries`, `fillRowData` (stretch of a row, spacings).
//!
//! Only the horizontal axis of a single-row grid is needed (the panel is a `GridLayout` with `rows: 1`), so one "row" of
//! `QGridLayoutRowData` here is one column of cells. Everything else (multi-cell spans, baselines, ignore flags: no panel
//! item is ignored, invisible ones are dropped before the engine like `shouldIgnoreItem` does) is not reachable from the
//! panel and is not translated; the 64-bit doubles of Qt's `qreal` are Rust `f64`.

/// `FLT_MAX` of C (`QGridLayoutBox` default maximum).
pub const FLT_MAX: f64 = f32::MAX as f64;
/// `LAYOUTITEMSIZE_MAX = 1 << 24`.
const LAYOUTITEMSIZE_MAX: f64 = (1u32 << 24) as f64;

/// `QGridLayoutBox` (descent/ascent are baseline data, unused for the horizontal axis).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridBox {
    pub min: f64,
    pub pref: f64,
    pub max: f64,
}

impl Default for GridBox {
    fn default() -> Self {
        Self { min: 0.0, pref: 0.0, max: FLT_MAX }
    }
}

impl GridBox {
    /// `QGridLayoutBox::add` (`stretch == 0` -> the preferred size stands in for the maximum).
    fn add(&mut self, other: &GridBox, stretch: i32, spacing: f64) {
        self.min += other.min + spacing;
        self.pref += other.pref + spacing;
        self.max += (if stretch == 0 { other.pref } else { other.max }) + spacing;
    }

    /// `QGridLayoutBox::combine` (minimum descent / ascent omitted).
    fn combine(&mut self, other: &GridBox) {
        self.min = self.min.max(other.min);
        let max_max = if self.max == FLT_MAX && other.max != FLT_MAX {
            other.max
        } else if other.max == FLT_MAX && self.max != FLT_MAX {
            self.max
        } else {
            self.max.max(other.max)
        };
        self.max = self.min.max(max_max);
        self.pref = qbound(self.min, self.pref.max(other.pref), self.max);
    }
}

/// `qBound(min, v, max)` = `qMax(min, qMin(max, v))`.
fn qbound(min: f64, v: f64, max: f64) -> f64 {
    min.max(max.min(v))
}

/// Qt's local `qround` of `qgridlayoutengine.cpp` (does not return int): `floor(f + 0.5)`.
pub fn qround(f: f64) -> f64 {
    (f + 0.5).floor()
}

/// `qRound` of `qglobal.h`/`qnumeric.h` as `QQuickAnchors` uses it for `hcenter`/`vcenter`: half away from zero.
pub fn q_round(d: f64) -> f64 {
    if d >= 0.0 { (d + 0.5).trunc() } else { (d - 0.5).trunc() }
}

/// What `QQuickLayout::effectiveSizeHints_helper` returns for one item of the panel layout: the explicit
/// `Layout.minimumWidth/preferredWidth/maximumWidth`. Negative = "not set" (as in Qt).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SizeHints {
    pub min: f64,
    pub pref: f64,
    pub max: f64,
}

impl SizeHints {
    /// The gather steps of `effectiveSizeHints_helper` for one axis when all three are user-set: `normalizeHints`, then the
    /// maximum is raised to preferred and minimum, the minimum bounded by preferred and maximum (and at least 0), the
    /// preferred raised to the minimum and bounded by the maximum. Infinity as a maximum is a valid hint (`Layout.maximumWidth`
    /// default).
    pub fn effective(self) -> SizeHints {
        let (mut min, mut pref, mut max) = (self.min, self.pref, self.max);
        // normalizeHints
        if min >= 0.0 && max >= 0.0 && min > max {
            min = max;
        }
        if pref >= 0.0 {
            if min >= 0.0 && pref < min {
                pref = min;
            } else if max >= 0.0 && pref > max {
                pref = max;
            }
        }
        // maximum: unset -> infinity, never below preferred / minimum
        if max < 0.0 {
            max = f64::INFINITY;
        }
        if pref >= 0.0 && pref > max {
            max = pref;
        }
        if min >= 0.0 && min > max {
            max = min;
        }
        // minimum: unset -> 0, bounded by preferred and maximum
        if min < 0.0 {
            min = 0.0;
        }
        if pref >= 0.0 && pref < min {
            min = pref;
        }
        if max >= 0.0 && max < min {
            min = max;
        }
        // preferred: `expandSize(prefS, minS)`, `boundSize(prefS, maxS)`; an unset preferred stays -1 here (fallback width 0)
        if min > pref {
            pref = min;
        }
        if max >= 0.0 && max < pref {
            pref = max;
        }
        SizeHints { min, pref, max }
    }
}

/// `QGridLayoutItem::box(Qt::Horizontal, snapToPixelGrid = true)` for an item whose policy is `Preferred`
/// (`Layout.fillWidth: true`): minimum = `ceil(min hint)`, preferred, maximum = max hint.
pub fn item_box(h: &SizeHints) -> GridBox {
    GridBox { min: h.min.ceil(), pref: h.pref, max: h.max }
}

/// One column of the grid, as `QGridLayoutRowData` holds it.
struct ColumnData {
    boxes: Vec<GridBox>,
    stretches: Vec<i32>,
    spacings: Vec<f64>,
}

impl ColumnData {
    /// `QGridLayoutRowData::totalBox` (no ignored columns).
    fn total_box(&self) -> GridBox {
        let mut result = GridBox { max: 0.0, ..GridBox::default() };
        let mut next_spacing = 0.0;
        for i in 0..self.boxes.len() {
            result.add(&self.boxes[i], self.stretches[i], next_spacing);
            next_spacing = self.spacings[i];
        }
        result
    }

    /// `QGridLayoutRowData::stealBox`.
    fn steal_box(&self, which: Which, positions: &mut [f64], sizes: &mut [f64]) {
        let mut offset = 0.0;
        let mut next_spacing = 0.0;
        for i in 0..self.boxes.len() {
            let b = &self.boxes[i];
            let avail = match which {
                Which::Min => b.min,
                Which::Pref => b.pref,
                Which::Max => b.max,
            };
            offset += next_spacing;
            next_spacing = self.spacings[i];
            positions[i] = offset;
            sizes[i] = avail;
            offset += avail;
        }
    }
}

#[derive(Clone, Copy)]
enum Which {
    Min,
    Pref,
    Max,
}

/// `growthFactorBelowPreferredSize`.
fn growth_factor_below_preferred_size(desired: f64, sum_available: f64, sum_desired: f64) -> f64 {
    desired * (sum_available / sum_desired).powf(desired / sum_desired)
}

/// `qFuzzyIsNull` for doubles.
fn fuzzy_is_null(d: f64) -> bool {
    d.abs() <= 0.000000000001
}

/// `QGridLayoutRowData::calculateGeometries` for the whole grid (`start = 0`, `end = n`, no descents) with
/// `snapToPixelGrid = true`. `row_info_boxes` is `QGridLayoutRowInfo::boxes` (all default boxes for the panel: no
/// `columnMinimumWidth`/`columnMaximumWidth` set). Returns (positions, sizes).
#[allow(clippy::needless_range_loop)] // index-parallel arrays kept as in the C++ original
fn calculate_geometries(data: &ColumnData, target_size: f64, total_box: &GridBox, row_info_boxes: &[GridBox]) -> (Vec<f64>, Vec<f64>) {
    let n = data.boxes.len();
    let mut positions = vec![0.0; n];
    let mut sizes = vec![0.0; n];
    let target_size = total_box.min.max(target_size);

    let mut new_sizes = vec![0.0; n];
    let mut factors = vec![0.0; n];
    let mut sum_factors = 0.0;
    let mut sum_stretches: i32 = 0;
    let sum_available;

    for &s in &data.stretches {
        if s > 0 {
            sum_stretches += s;
        }
    }

    if target_size < total_box.pref {
        data.steal_box(Which::Min, &mut positions, &mut sizes);
        sum_available = target_size - total_box.min;
        if sum_available > 0.0 {
            let total_pref = total_box.pref.min(LAYOUTITEMSIZE_MAX);
            let sum_desired = total_pref - total_box.min;
            for i in 0..n {
                let b = &data.boxes[i];
                let box_pref = b.pref.min(LAYOUTITEMSIZE_MAX);
                let desired = box_pref - b.min;
                factors[i] = growth_factor_below_preferred_size(desired, sum_available, sum_desired);
                sum_factors += factors[i];
            }
            for i in 0..n {
                let delta = sum_available * factors[i] / sum_factors;
                new_sizes[i] = sizes[i] + delta;
            }
        }
    } else {
        let is_larger_than_maximum = target_size > total_box.max;
        if is_larger_than_maximum {
            data.steal_box(Which::Max, &mut positions, &mut sizes);
            sum_available = target_size - total_box.max;
        } else {
            data.steal_box(Which::Pref, &mut positions, &mut sizes);
            sum_available = target_size - total_box.pref;
        }

        if sum_available > 0.0 {
            let mut sum_current_available = sum_available;
            let mut something_has_a_maximum_size = false;
            let sum_sizes: f64 = sizes.iter().sum();

            for i in 0..n {
                let b = &data.boxes[i];
                let (box_size, desired) = if is_larger_than_maximum {
                    let bs = b.max;
                    (bs, row_info_boxes.get(i).copied().unwrap_or_default().max - bs)
                } else {
                    (b.pref, b.max - b.pref)
                };
                if desired == 0.0 {
                    new_sizes[i] = sizes[i];
                    factors[i] = 0.0;
                } else {
                    let stretch = data.stretches[i];
                    if sum_stretches == 0 {
                        // hasIgnoreFlag is false for every panel item
                        factors[i] = if sizes[i] == 0.0 {
                            if stretch < 0 { 1.0 } else { 0.0 }
                        } else if stretch < 0 {
                            sizes[i]
                        } else {
                            0.0
                        };
                    } else if stretch == sum_stretches {
                        factors[i] = 1.0;
                    } else if stretch <= 0 {
                        factors[i] = 0.0;
                    } else {
                        let sumst = f64::from(sum_stretches);
                        let st = f64::from(stretch);
                        let x = (st * sum_sizes - sumst * box_size) / (sumst - st);
                        let (mut ultimate_size, mut ultimate_sum_sizes) =
                            if x >= 0.0 { (box_size + x, sum_sizes + x) } else { (box_size, sumst * box_size / st) };
                        // 1.5 for a smooth transition (comment of the original)
                        ultimate_size = ultimate_size * 3.0 / 2.0;
                        ultimate_sum_sizes = ultimate_sum_sizes * 3.0 / 2.0;
                        let beta = ultimate_sum_sizes - sum_sizes;
                        if fuzzy_is_null(beta) {
                            factors[i] = 1.0;
                        } else {
                            let alpha = sum_current_available.min(beta);
                            let ultimate_factor = st * ultimate_sum_sizes / sumst - box_size;
                            let transitional_factor = sum_current_available * (ultimate_size - box_size) / beta;
                            factors[i] = (alpha * ultimate_factor + (beta - alpha) * transitional_factor) / beta;
                        }
                    }
                    sum_factors += factors[i];
                    if desired < sum_current_available {
                        something_has_a_maximum_size = true;
                    }
                    new_sizes[i] = -1.0;
                }
            }

            let mut keep_going = something_has_a_maximum_size;
            while keep_going {
                // sumCurrentAvailable is so large that something *might* reach its maximum size
                keep_going = false;
                for i in 0..n {
                    if new_sizes[i] >= 0.0 {
                        continue;
                    }
                    let r_boxes: &[GridBox] = if is_larger_than_maximum { row_info_boxes } else { &data.boxes };
                    let bx = r_boxes.get(i).copied().unwrap_or_default();
                    let mut max_box_size = bx.max;
                    // snapToPixelGrid
                    max_box_size = bx.min.max(max_box_size.floor());
                    let avail = sum_current_available * factors[i] / sum_factors;
                    if sizes[i] + avail >= max_box_size {
                        new_sizes[i] = max_box_size;
                        sum_current_available -= max_box_size - sizes[i];
                        sum_factors -= factors[i];
                        keep_going = sum_current_available > 0.0;
                        if !keep_going {
                            break;
                        }
                    }
                }
            }
            for i in 0..n {
                if new_sizes[i] < 0.0 {
                    let delta = if sum_factors == 0.0 { 0.0 } else { sum_current_available * factors[i] / sum_factors };
                    new_sizes[i] = sizes[i] + delta;
                }
            }
        }
    }

    if sum_available > 0.0 {
        let mut offset = 0.0;
        for i in 0..n {
            let delta = new_sizes[i] - sizes[i];
            positions[i] += offset;
            sizes[i] += delta;
            offset += delta;
        }
    }

    // snapToPixelGrid
    for i in 0..n {
        let oldpos = positions[i];
        positions[i] = qround(oldpos);
        let delta = positions[i] - oldpos;
        sizes[i] -= delta;
        if i > 0 {
            sizes[i - 1] += delta;
        }
    }
    sizes[n - 1] = target_size - positions[n - 1];
    // "round off the small epsilons ... avoid a cell width smaller than its minimum constraint"
    for i in 0..n {
        sizes[i] = data.boxes[i].min.max(qround(sizes[i]));
    }
    (positions, sizes)
}

/// One laid-out item of the grid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    /// `geom.moveLeft(qround(x))` (relative to the layout's left edge).
    pub x: f64,
    /// Width of the column.
    pub cell: f64,
    /// Width of the item (`geometryWithin`: the maximum size hint bounded by the cell).
    pub width: f64,
}

/// `QGridLayoutEngine::setGeometries` for a one-row grid: `items` are the effective hints of the visible layout children in
/// order, `spacing` the `columnSpacing`, `width` the layout width.
pub fn arrange_row(items: &[SizeHints], spacing: f64, width: f64) -> Vec<Cell> {
    if items.is_empty() {
        return Vec::new();
    }
    let n = items.len();
    // fillRowData: one item per column, policy Preferred -> item stretch -1 (grow only, "because we max it up"); the column's
    // stretch starts at -1 (QStretchParameter default) and becomes max(-1, -1)
    let mut data = ColumnData { boxes: Vec::with_capacity(n), stretches: vec![-1; n], spacings: vec![spacing; n] };
    for h in items {
        let mut column_box = GridBox::default();
        column_box.combine(&item_box(h));
        data.boxes.push(column_box);
    }
    let total = data.total_box();
    let info_boxes = vec![GridBox::default(); n];
    let (positions, sizes) = calculate_geometries(&data, width, &total, &info_boxes);
    (0..n)
        .map(|i| {
            // geometryWithin: size = effectiveMaxSize (the maximum hint, policy has the grow flag) bounded to the cell
            let w = items[i].max.min(sizes[i]);
            Cell { x: qround(positions[i]), cell: sizes[i], width: w }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed(w: f64) -> SizeHints {
        SizeHints { min: w, pref: w, max: w }.effective()
    }

    #[test]
    fn fixed_item_takes_the_ceiled_cell_and_keeps_its_fraction() {
        let last = SizeHints { min: 0.0, pref: -1.0, max: f64::INFINITY }.effective();
        let cells = arrange_row(&[fixed(44.285714285714285), fixed(39.0), last], 4.0, 200.0);
        assert_eq!((cells[0].x, cells[0].cell, cells[0].width), (0.0, 45.0, 44.285714285714285));
        assert_eq!((cells[1].x, cells[2].x, cells[2].cell), (49.0, 92.0, 108.0));
    }

    #[test]
    fn q_round_is_half_away_from_zero() {
        assert_eq!(q_round(19.5), 20.0);
        assert_eq!(q_round(-0.5), -1.0);
        assert_eq!(q_round(16.07), 16.0);
    }

    #[test]
    fn the_last_spacer_takes_what_fixed_items_leave() {
        // lastSpacer: Layout.minimumWidth 0 / preferred unset (fallback width 0) / maximum default, fillWidth
        let last = SizeHints { min: 0.0, pref: -1.0, max: f64::INFINITY }.effective();
        assert_eq!(last.pref, 0.0);
        let cells = arrange_row(&[fixed(10.0), fixed(10.0), last], 4.0, 200.0);
        assert_eq!((cells[0].cell, cells[1].cell, cells[2].cell), (10.0, 10.0, 172.0));
        assert_eq!(cells[2].x, 28.0);
    }
}
