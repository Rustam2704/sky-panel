//! The workspace strip (STR-010..012, step 1.4 part): the six digits as the static layer, the fire and the two spinners of the
//! active digit as the dynamic layer, the 60 ms fire tick with damage of the sprites only (M6).
//!
//! Placement and sizes are the QML expressions of `indicator main.qml:657-713` (reference px, `itemScale`, `sheetScale`, /1.4).
//! What the strip is told by others is [`StripModel`] (step 3.5):
//!
//! * `active` per cell: `current[<this panel's REAL output name>]` of `org.sky.WindowMemory /org/sky/Genmon/desktops` `Json`
//!   (`data::desktops`, P50: the applet's `Screen.name` was `Virtual-0` for every panel; the name here comes from the panel's
//!   own `wl_output`), fed by `Feed::Desktops`;
//! * `lit` per cell: the `HoverHandler` of each cell (`opacity: active || hovered ? 1 : 0.62`), fed by the input model (`set_lit_cell`);
//! * `occupied` / `urgent` per cell: NOT in that Json. In the original they come from a `TaskManager.TasksModel` over every window
//!   (`main.qml:377-429`, `windowItems` delegates: `VirtualDesktops`, `IsDemandingAttention`), and the cell count (`min(6, desktopIds.length)`)
//!   and the fallback current desktop from `TaskManager.VirtualDesktopInfo`. Those are the window model of step 3.1: NAMED SEAM
//!   (`StripModel::occupied/urgent` stay false, every layout cell is shown, desktop 1 is the fallback current: `data::desktops::FALLBACK_CURRENT`).
//!
//! No glyph is rasterised per tick: the digits live in the scene's static layer and the sprite frames are cut and scaled to
//! device size once when the fire index, the active digit or the output scale changes. `static_paints` counts the former so the
//! tests can prove it.

use std::collections::HashMap;
use std::sync::Arc;

use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

use super::scene::FireAssets;
use super::{Feed, Item, StaticCx};
use crate::data::desktops::{self, Feed as DesktopsFeed};
use crate::data::fire::{self, SpriteSheet};
use crate::layout::{REF, Rect as LRect, js_round};
use crate::render::frame::{IRect, blit_over, merge};
use crate::render::text::{Raster, TextEngine, TextStyle};
use crate::theme::{Palette, Rgb};

/// `danger` from the panel theme, also used by the battery's critical state.
const URGENT_RED: Rgb = Rgb(0xff, 0x5f, 0x57);

fn digit_centre_x(cell: LRect) -> f64 {
    cell.x + cell.w / 2.0
}

fn digit_origin_x(cell: LRect, ink_left: f64, ink_right: f64) -> f64 {
    let local = digit_centre_x(cell) - cell.x - (ink_left + ink_right) / 2.0;
    f64::from(cell.x as f32) + f64::from(local as f32)
}

fn digit_origin_y(cell: LRect, ink_top: f64, ink_bottom: f64) -> f64 {
    cell.y + cell.h / 2.0 - (ink_top + ink_bottom) / 2.0
}

/// The facts the strip draws besides time: which desktops exist, which is current on this output, which have windows or
/// want attention. Step 3.5 feeds `active` from `org.sky.WindowMemory`; `occupied`/`urgent` stay the placeholder until step 3.1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StripModel {
    pub active: Option<usize>,
    pub occupied: Vec<bool>,
    pub urgent: Vec<bool>,
    /// the pointer is over the cell (`HoverHandler`)
    pub lit: Vec<bool>,
}

impl StripModel {
    /// Desktop 1 current, nothing occupied, nothing urgent (the bench has one desktop and no windows).
    pub fn placeholder(cells: usize) -> StripModel {
        StripModel {
            active: (cells > 0).then_some(0),
            occupied: vec![false; cells],
            urgent: vec![false; cells],
            lit: vec![false; cells],
        }
    }
}

/// What the window model says about the desktops (`TaskManager.VirtualDesktopInfo` + the `TasksModel` of the workspace models, IND:377-429):
/// the cell count `min(6, desktopIds.length)`, per desktop whether a window is on it and whether one of them wants attention, and the
/// global current desktop (1-based), which is `active` when the helper's Json has no entry for the output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StripWindows {
    pub count: usize,
    pub occupied: Vec<bool>,
    pub urgent: Vec<bool>,
    pub current: Option<usize>,
}

/// `frameWidth x frameHeight` frames of one sheet, already at device size.
struct Frames {
    frames: Vec<Pixmap>,
}

impl Frames {
    fn get(&self, tick: u32) -> Option<&Pixmap> {
        self.frames.get(tick as usize % self.frames.len().max(1))
    }
}

/// The sprites of the active digit: where they go (device px) and their frames.
struct Sprites {
    fire: Arc<Frames>,
    fire_at: (i32, i32),
    spin: Option<Arc<Frames>>,
    spin_at: [(i32, i32); 2],
    /// union of every rectangle the animation touches: the damage of one tick
    union: IRect,
}

pub struct StripItem {
    cells: Vec<LRect>,
    scale: f64,
    dpr: f64,
    size: (u32, u32),
    palette: Palette,
    model: StripModel,
    cell_bounds: IRect,
    family: String,
    sprites: Option<Sprites>,
    /// cached pre-scaled device frames per digit (keyed by digit cell index)
    fire_cache: HashMap<usize, Option<Arc<Frames>>>,
    /// cached pre-scaled device frames for spin.png (shared across all digits)
    spin_cache: Option<Option<Arc<Frames>>>,
    /// `fireVisible` of step 1.7
    visible: bool,
    /// The machine saves power (the profile in force is the saver's): the fire stands on the frame it reached and asks for no
    /// clock, so the screens are not redrawn 16 times a second for it (owner 25.12).
    still: bool,
    /// `fireTick` (kept while the clock is stopped, like the QML property)
    tick: u32,
    /// how many times the digits were drawn (not per tick)
    pub static_paints: u32,
    /// the connector name of this panel's output (`None` until the compositor says it); the lookup key into the desktops Json
    output: Option<String>,
    /// the last `Json` of the helper (`None` = `desktopState === null`)
    desktops: DesktopsFeed,
    /// `VirtualDesktopInfo.currentDesktop` as a cell index: the active cell while the Json has no entry for this output
    fallback_current: usize,
    /// the fire directory the sprites are cut from (kept so a new active digit can load its sheet)
    assets: Option<FireAssets>,
    /// cells whose digit looks different now and is not yet redrawn into the static layer (`repaint_static`)
    dirty: Vec<usize>,
}

impl StripItem {
    pub fn new(
        cells: Vec<LRect>,
        item_scale: f64,
        dpr: f64,
        size: (u32, u32),
        palette: Palette,
        model: StripModel,
    ) -> StripItem {
        let cell_bounds = cells
            .iter()
            .map(|c| IRect::covering(c.x, c.y, c.w, c.h, dpr))
            .fold(IRect::new(0, 0, 0, 0), IRect::union)
            .clip_to(size);
        StripItem {
            cells,
            scale: if item_scale > 0.0 { item_scale } else { 1.0 },
            dpr,
            size,
            palette,
            model,
            cell_bounds,
            family: fire::DEFAULT_FAMILY.to_string(),
            sprites: None,
            fire_cache: HashMap::new(),
            spin_cache: None,
            visible: true,
            still: false,
            tick: 0,
            static_paints: 0,
            output: None,
            desktops: None,
            fallback_current: desktops::FALLBACK_CURRENT,
            assets: None,
            dirty: Vec::new(),
        }
    }

    pub fn model(&self) -> &StripModel {
        &self.model
    }

    /// `font.pointSize: 18 * digitScale(1.25) * itemScale` in logical px (pt * 96 / 72).
    fn digit_px(&self) -> f32 {
        (18.0 * 1.25 * self.scale * 96.0 / 72.0) as f32
    }

    fn style_of(&self, i: usize) -> TextStyle {
        let active = self.model.active == Some(i);
        let urgent = self.model.urgent.get(i).copied().unwrap_or(false);
        let occupied = self.model.occupied.get(i).copied().unwrap_or(false);
        // Active black (the background colour), urgent danger red, occupied text, else dim.
        let Rgb(r, g, b) = if active {
            self.palette.background
        } else if urgent {
            URGENT_RED
        } else if occupied {
            self.palette.text
        } else {
            self.palette.dim
        };
        TextStyle {
            family: self.family.clone(),
            size_px: self.digit_px(),
            colour: [r, g, b, 255],
            tabular_figures: true,
            bold: active || urgent,
            dpr: self.dpr,
            // IND:661: `opacity: cell.active || cellHover.hovered ? 1 : 0.62`
            opacity: if active || self.model.lit.get(i).copied().unwrap_or(false) {
                1.0
            } else {
                0.62
            },
        }
    }

    /// (Re)build the sprites of the active digit from the index and the sheets on disk (`AnimatedSprite`, IND:679-713).
    /// A missing sheet hides the sprite (IND:680): then there is nothing to animate.
    fn load_sprites(&mut self, assets: &FireAssets) {
        self.sprites = None;
        self.family = assets.index.family.clone();
        let Some(active) = self.model.active else {
            return;
        };
        let Some(cell) = self.cells.get(active).copied() else {
            return;
        };
        let name = fire::sheet_name(active as u32 + 1);
        let Some(sheet) = assets.index.sheet(&name).copied() else {
            self.fire_cache.insert(active, None);
            return;
        };
        let (s, ss) = (self.scale, assets.index.scale);
        // fireScale is 1 (IND:649)
        let (wl, hl) = (sheet.width * s / ss / REF, sheet.height * s / ss / REF);
        let digit_x = digit_centre_x(cell);
        let (xl, yl) = (
            digit_x - s * (sheet.digit_width / 2.0 + sheet.hole_x) / ss / REF,
            cell.y + (23.0 * s - s * sheet.above / ss) / REF,
        );
        let dev = |v: f64| (v * self.dpr).round() as i32;
        let fire_frames = match self.fire_cache.get(&active) {
            Some(cached) => cached.clone(),
            None => {
                let loaded = SpriteSheet::load(
                    &assets.dir,
                    &name,
                    assets.index.frames,
                    sheet.width as u32,
                    sheet.height as u32,
                )
                .ok()
                .and_then(|fire_sheet| device_frames(&fire_sheet, dev(wl), dev(hl)))
                .map(Arc::new);
                self.fire_cache.insert(active, loaded.clone());
                loaded
            }
        };
        let Some(fire_frames) = fire_frames else {
            return;
        };
        let fire_at = (dev(xl), dev(yl));
        let mut union = rect_at(fire_at, &fire_frames);

        // two spinners (IND:696-713): frame size `spin.size || 21`, drawn size px(size) / sheetScale / 1.4
        let spin_size = assets.index.spin_size;
        let dw = js_round(spin_size * s) / ss / REF;
        let sy = cell.y
            + (23.0 * s + s * 1.25 * (sheet.digit_height / 2.0 - spin_size / 2.0) / ss) / REF;
        let spin_x = |i: usize| {
            let dx = if i == 0 {
                -sheet.digit_width / 2.0 - 27.0
            } else {
                sheet.digit_width / 2.0 + 6.0
            };
            digit_x + s * 1.25 * dx / ss / REF
        };
        let spin_at = [(dev(spin_x(0)), dev(sy)), (dev(spin_x(1)), dev(sy))];
        let spin = match &self.spin_cache {
            Some(cached) => cached.clone(),
            None => {
                let loaded = SpriteSheet::load(
                    &assets.dir,
                    "spin.png",
                    fire::SPIN_FRAMES,
                    spin_size as u32,
                    spin_size as u32,
                )
                .ok()
                .and_then(|sheet| device_frames(&sheet, dev(dw), dev(dw)))
                .map(Arc::new);
                self.spin_cache = Some(loaded.clone());
                loaded
            }
        };
        if let Some(spin) = &spin {
            for at in spin_at {
                union = union.union(rect_at(at, spin));
            }
        }
        self.sprites = Some(Sprites {
            fire: fire_frames,
            fire_at,
            spin,
            spin_at,
            union: union.clip_to(self.size),
        });
    }

    /// Device rectangle of one cell (clipped to the picture).
    fn cell_rect(&self, i: usize) -> Option<IRect> {
        self.cells
            .get(i)
            .map(|c| IRect::covering(c.x, c.y, c.w, c.h, self.dpr).clip_to(self.size))
    }

    fn mark_dirty(&mut self, i: usize) {
        if i < self.cells.len() && !self.dirty.contains(&i) {
            self.dirty.push(i);
        }
    }

    /// `active` of every cell from the helper's Json and this panel's real output name; a change redraws the two digits and moves the
    /// fire (a new sheet for the new active digit). Answers with the device rectangle that looks different now.
    fn recompute_active(&mut self) -> Option<IRect> {
        let name = self.output.as_deref().unwrap_or("");
        let now = desktops::active_cell(
            &self.desktops,
            name,
            self.cells.len(),
            Some(self.fallback_current),
        );
        if now == self.model.active {
            return None;
        }
        let before = self.animation_rect();
        let old = self.model.active;
        self.model.active = now;
        let mut damage = None;
        for cell in [old, now].into_iter().flatten() {
            self.mark_dirty(cell);
            damage = merge(damage, self.cell_rect(cell));
        }
        if let Some(assets) = self.assets.take() {
            self.load_sprites(&assets);
            self.assets = Some(assets);
        }
        merge(merge(damage, before), self.animation_rect())
    }

    /// The window model's facts arrived (cell count is the layout's: a different count rebuilds the scene): occupied, urgent, the global
    /// current desktop. Answers with the device rectangle of the digits that look different.
    pub fn set_windows(&mut self, w: &StripWindows) -> Option<IRect> {
        let n = self.cells.len();
        let fit = |v: &[bool]| {
            (0..n)
                .map(|i| v.get(i).copied().unwrap_or(false))
                .collect::<Vec<_>>()
        };
        let (occupied, urgent) = (fit(&w.occupied), fit(&w.urgent));
        let mut damage = None;
        for i in 0..n {
            if self.model.occupied[i] != occupied[i] || self.model.urgent[i] != urgent[i] {
                self.mark_dirty(i);
                damage = merge(damage, self.cell_rect(i));
            }
        }
        self.model.occupied = occupied;
        self.model.urgent = urgent;
        let current = w
            .current
            .and_then(|c| c.checked_sub(1))
            // not known just now (KWin starts again): the desktop does not change by that
            .unwrap_or(self.fallback_current);
        if current != self.fallback_current {
            self.fallback_current = current;
            damage = merge(damage, self.recompute_active());
        }
        damage
    }

    /// The helper's Json arrived (`setDesktops`).
    pub fn set_desktops(&mut self, desktops: &DesktopsFeed) -> Option<IRect> {
        if &self.desktops == desktops {
            return None;
        }
        self.desktops.clone_from(desktops);
        self.recompute_active()
    }

    /// The tallest nominal Diablo numeral is the shared visible height. Synthetic bold
    /// changes its ink box, but never changes the height chosen by the font's regular digits.
    fn digit_ink_height(&self, text: &mut TextEngine) -> f64 {
        let mut style = self.style_of(0);
        style.size_px = self.digit_px();
        style.bold = false;
        (0..=9)
            .filter_map(|digit| {
                let run = text.shape(&digit.to_string(), &style);
                text.ink_bounds(&run)
                    .map(|(_, top, _, bottom)| bottom - top)
            })
            .fold(0.0, f64::max)
    }

    /// Draw digit `i` into `layer`. Scale the outline by changing the font size, then centre its measured ink.
    fn paint_digit(&self, i: usize, digit: u8, target_height: f64, cx: &mut StaticCx<'_>) {
        let Some(text) = cx.text.as_deref_mut() else {
            return;
        };
        let Some(cell) = self.cells.get(i) else {
            return;
        };
        let mut style = self.style_of(i);
        let label = digit.to_string();
        let nominal = text.shape(&label, &style);
        let Some((_, top, _, bottom)) = text.ink_bounds(&nominal) else {
            return;
        };
        let height = bottom - top;
        if height <= 0.0 {
            return;
        }
        style.size_px *= (target_height / height) as f32;
        let run = text.shape(&label, &style);
        let Some((left, top, right, bottom)) = text.ink_bounds(&run) else {
            return;
        };
        let (x, y) = (
            digit_origin_x(*cell, left, right),
            digit_origin_y(*cell, top, bottom),
        );
        // Place the real FreeType coverage, using the same raster geometry as the draw call.
        let Some((x0, y0, x1, y1)) = text.freetype_ink_bounds(&run, &style, x, y) else {
            return;
        };
        let centre_x = (x0 + x1) as f64 / 2.0;
        let centre_y = (y0 + y1) as f64 / 2.0;
        let dx = ((digit_centre_x(*cell) * self.dpr) - centre_x).round();
        let dy = (((cell.y + cell.h / 2.0) * self.dpr) - centre_y).round();
        text.draw(
            cx.layer,
            &run,
            &style,
            x + dx / self.dpr,
            y + dy / self.dpr,
            Raster::Freetype,
        );
    }

    /// The damage of one tick: the rectangle the animation touches.
    pub fn animation_rect(&self) -> Option<IRect> {
        self.sprites
            .as_ref()
            .map(|s| s.union)
            .filter(|r| !r.is_empty())
    }

    pub fn tick(&self) -> u32 {
        self.tick
    }
}

fn rect_at(at: (i32, i32), frames: &Frames) -> IRect {
    frames.frames.first().map_or(IRect::new(0, 0, 0, 0), |f| {
        IRect::new(
            at.0,
            at.1,
            at.0 + f.width() as i32,
            at.1 + f.height() as i32,
        )
    })
}

/// Cut every frame out of the sheet and bring it to `target` device size (1:1 where the sizes agree: the reference factor 1.4
/// output; bilinear where they do not, as the scene graph samples a texture at another device pixel ratio).
fn device_frames(sheet: &SpriteSheet, tw: i32, th: i32) -> Option<Frames> {
    let (tw, th) = (
        u32::try_from(tw).ok().filter(|v| *v > 0)?,
        u32::try_from(th).ok().filter(|v| *v > 0)?,
    );
    let (fw, fh) = (sheet.frame_width, sheet.frame_height);
    let mut frames = Vec::with_capacity(sheet.frames as usize);
    for k in 0..sheet.frames {
        let (ox, oy) = sheet.frame_origin(k);
        let mut cut = Pixmap::new(fw, fh)?;
        let stride = sheet.pixmap.width() as usize * 4;
        let src = sheet.pixmap.data();
        for row in 0..fh as usize {
            let from = (oy as usize + row) * stride + ox as usize * 4;
            cut.data_mut()[row * fw as usize * 4..(row + 1) * fw as usize * 4]
                .copy_from_slice(&src[from..from + fw as usize * 4]);
        }
        if (tw, th) == (fw, fh) {
            frames.push(cut);
        } else {
            let mut scaled = Pixmap::new(tw, th)?;
            let paint = PixmapPaint {
                quality: FilterQuality::Bilinear,
                ..PixmapPaint::default()
            };
            let transform = Transform::from_scale(tw as f32 / fw as f32, th as f32 / fh as f32);
            scaled.draw_pixmap(0, 0, cut.as_ref(), &paint, transform, None);
            frames.push(scaled);
        }
    }
    Some(Frames { frames })
}

impl Item for StripItem {
    fn kind(&self) -> &str {
        "workspace"
    }

    fn bounds(&self) -> IRect {
        merge(Some(self.cell_bounds), self.animation_rect()).unwrap_or(self.cell_bounds)
    }

    /// The six digits, each with the same visible height and centred ink, under the fire (z 0).
    /// Diablo starts at 22.5 pt with `tnum`; active and urgent digits are bold.
    fn paint_static(&mut self, cx: &mut StaticCx<'_>) {
        self.static_paints += 1;
        self.dirty.clear();
        let target_height = cx
            .text
            .as_deref_mut()
            .map(|text| self.digit_ink_height(text))
            .unwrap_or(0.0);
        for i in 0..self.cells.len() {
            self.paint_digit(i, (i + 1) as u8, target_height, cx);
        }
    }

    /// The digits whose look changed (active moved, the pointer entered or left): background over the cell, then the digit again.
    fn repaint_static(&mut self, cx: &mut StaticCx<'_>) -> Option<IRect> {
        if self.dirty.is_empty() {
            return None;
        }
        let dirty = std::mem::take(&mut self.dirty);
        let target_height = cx
            .text
            .as_deref_mut()
            .map(|text| self.digit_ink_height(text))
            .unwrap_or(0.0);
        let mut damage = None;
        let bg = self.palette.background;
        for i in dirty {
            let Some(rect) = self.cell_rect(i) else {
                continue;
            };
            if rect.is_empty() {
                continue;
            }
            let Rgb(r, g, b) = bg;
            let mut paint = tiny_skia::Paint::default();
            paint.set_color_rgba8(r, g, b, 255);
            if let Some(fill) = tiny_skia::Rect::from_ltrb(
                rect.x0 as f32,
                rect.y0 as f32,
                rect.x1 as f32,
                rect.y1 as f32,
            ) {
                // the cell clears with the SOURCE operator: the layer is opaque, the background replaces what the old digit left
                paint.blend_mode = tiny_skia::BlendMode::Source;
                cx.layer
                    .fill_rect(fill, &paint, Transform::identity(), None);
            }
            self.paint_digit(i, (i + 1) as u8, target_height, cx);
            damage = merge(damage, Some(rect));
        }
        self.static_paints += 1;
        damage
    }

    fn set_lit_cell(&mut self, cell: usize, lit: bool) -> Option<IRect> {
        let slot = self.model.lit.get_mut(cell)?;
        if *slot == lit {
            return None;
        }
        *slot = lit;
        // the digit's opacity changes only when the cell is not the active one (active is always 1)
        if self.model.active == Some(cell) {
            return None;
        }
        self.mark_dirty(cell);
        self.cell_rect(cell)
    }

    /// The panel's real output name (`Screen.name` of the original, but the right one: P50). Answers with the changed rectangle.
    fn set_output(&mut self, name: Option<&str>) -> Option<IRect> {
        if self.output.as_deref() == name {
            return None;
        }
        self.output = name.map(str::to_string);
        self.recompute_active()
    }

    fn feed(&mut self, feed: &Feed, _now_ms: i64) -> Option<IRect> {
        match feed {
            Feed::Desktops(d) => self.set_desktops(d),
            Feed::StripWindows(w) => self.set_windows(w),
            // nothing to repaint: the frame that is shown stays
            Feed::PowerMode(mode) => {
                self.still = *mode == Some(crate::data::power_menu::Mode::PowerSaver);
                None
            }
            _ => None,
        }
    }

    fn cells(&self) -> Option<&[LRect]> {
        Some(&self.cells)
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        let mut v = vec![("cells", self.cell_bounds)];
        if let Some(r) = self.animation_rect() {
            v.push(("fire", r));
        }
        v
    }

    fn static_paints(&self) -> u32 {
        self.static_paints
    }

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        let Some(sprites) = &self.sprites else { return };
        // z order of the QML: label (z 0), the two spinners (declared after, z 0), the fire (z 1)
        if let Some(spin) = &sprites.spin
            && let Some(frame) = spin.get(self.tick)
        {
            for at in sprites.spin_at {
                blit_over(canvas, frame, at.0, at.1, clip);
            }
        }
        if let Some(frame) = sprites.fire.get(self.tick) {
            blit_over(canvas, frame, sprites.fire_at.0, sprites.fire_at.1, clip);
        }
    }

    fn fire_running(&self) -> bool {
        self.visible && !self.still && self.sprites.is_some()
    }

    fn on_fire_tick(&mut self) -> Option<IRect> {
        if !self.fire_running() {
            return None;
        }
        self.tick = self.tick.wrapping_add(1);
        self.animation_rect()
    }

    fn set_fire_visible(&mut self, visible: bool) {
        self.visible = visible;
    }

    fn set_fire(&mut self, assets: &FireAssets, _dpr: f64) -> Option<IRect> {
        let mut before = self.animation_rect();
        // the digits are drawn in the fire's font: all of them change with it
        if self.family != assets.index.family {
            (0..self.cells.len()).for_each(|i| self.mark_dirty(i));
            before = merge(before, Some(self.cell_bounds));
        }
        self.assets = Some(assets.clone());
        self.fire_cache.clear();
        self.spin_cache = None;
        self.load_sprites(assets);
        merge(before, self.animation_rect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::fire::FireIndex;
    use std::path::PathBuf;

    struct Scratch(crate::scratch::ScratchDir);
    impl Scratch {
        fn new() -> Scratch { Scratch(crate::scratch::ScratchDir::new("strip")) }
    }

    /// A fire directory with a 35x61 digit-1 sheet (15 frames stacked, frame k filled with a colour that tells k apart) and a
    /// 26x26 spinner sheet (8 frames).
    fn fire_dir(spin: bool) -> (Scratch, FireAssets) {
        let dir = Scratch::new();
        let mut sheet = Pixmap::new(35, 61 * 15).expect("sheet");
        for (i, px) in sheet.pixels_mut().iter_mut().enumerate() {
            let k = (i / (35 * 61)) as u8;
            *px = tiny_skia::PremultipliedColorU8::from_rgba(k + 1, 0, 0, 255).expect("px");
        }
        sheet
            .save_png(dir.0.join("flame1-digit1.png"))
            .expect("png");
        sheet
            .save_png(dir.0.join("flame3-digit3.png"))
            .expect("png");
        if spin {
            let mut sp = Pixmap::new(26, 26 * 8).expect("spin");
            sp.fill(tiny_skia::Color::from_rgba8(0, 200, 0, 255));
            sp.save_png(dir.0.join("spin.png")).expect("png");
        }
        let index = FireIndex::parse(
            r#"{"frames":15,"spin":{"size":26},"sheets":{"flame1-digit1.png":{"width":35,"height":61,"above":30,"hole_x":10,"digit_width":10,"digit_height":28},"flame3-digit3.png":{"width":35,"height":61,"above":30,"hole_x":10,"digit_width":10,"digit_height":28}}}"#,
        );
        let assets = FireAssets {
            dir: dir.0.path().to_path_buf(),
            index,
        };
        (dir, assets)
    }

    fn cells() -> Vec<LRect> {
        // owner panel at 2057 px: the strip starts at x = 927
        let mut x = 927.0;
        let width = (472.0 / 1.4 - 5.0 * crate::layout::STRIP_CELL_GAP) / 6.0;
        (0..6)
            .map(|_| {
                let r = LRect {
                    x,
                    y: 4.0,
                    w: width,
                    h: 39.0,
                };
                x += width + crate::layout::STRIP_CELL_GAP;
                r
            })
            .collect()
    }

    fn strip(dpr: f64) -> StripItem {
        let size = ((2057.0 * dpr).ceil() as u32, (47.0 * dpr).ceil() as u32);
        StripItem::new(
            cells(),
            1.0,
            dpr,
            size,
            Palette {
                background: Rgb(0, 0, 0),
                text: Rgb(0xc6, 0xd0, 0xd9),
                dim: Rgb(0x3f, 0x4a, 0x52),
                accent: Rgb(0x0d, 0x8e, 0xcb),
            },
            StripModel::placeholder(6),
        )
    }

    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
    fn every_digit_ink_has_the_shared_height_and_cell_centre() {
        let mut text = engine();
        for dpr in [1.0, 1.4] {
            for bold in [false, true] {
                let mut s = strip(dpr);
                s.model.active = bold.then_some(0);
                let cell = s.cells[0];
                assert!(
                    s.cells
                        .iter()
                        .all(|c| (c.w - cell.w).abs() < 1e-9 && (c.y, c.h) == (cell.y, cell.h))
                );
                let height = s.digit_ink_height(&mut text);
                for digit in 0..=9 {
                    let mut layer = Pixmap::new(s.size.0, s.size.1).expect("layer");
                    s.paint_digit(
                        0,
                        digit,
                        height,
                        &mut StaticCx {
                            layer: &mut layer,
                            dpr,
                            text: Some(&mut text),
                        },
                    );
                    let mut ink = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
                    for (index, pixel) in layer.pixels().iter().enumerate() {
                        if pixel.alpha() == 0 {
                            continue;
                        }
                        let (x, y) = (
                            (index % s.size.0 as usize) as i32,
                            (index / s.size.0 as usize) as i32,
                        );
                        ink = (ink.0.min(x), ink.1.min(y), ink.2.max(x), ink.3.max(y));
                    }
                    assert!(ink.0 != i32::MAX, "digit {digit} produced ink");
                    let painted_height = f64::from(ink.3 - ink.1 + 1);
                    let centre = (
                        f64::from(ink.0 + ink.2 + 1) / 2.0,
                        f64::from(ink.1 + ink.3 + 1) / 2.0,
                    );
                    let want = ((cell.x + cell.w / 2.0) * dpr, (cell.y + cell.h / 2.0) * dpr);
                    assert!(
                        (painted_height - height * dpr).abs() <= 1.0,
                        "digit {digit}, bold {bold}, dpr {dpr}: height {painted_height}, target {}",
                        height * dpr
                    );
                    assert!(
                        (centre.0 - want.0).abs() <= 0.5 && (centre.1 - want.1).abs() <= 0.5,
                        "digit {digit}, bold {bold}, dpr {dpr}: centre {centre:?}, target {want:?}"
                    );
                }
            }
        }
    }

    // parity: STR-010 parity: STR-012
    #[test]
    fn the_sprites_sit_where_the_qml_expressions_put_them() {
        let (_d, assets) = fire_dir(true);
        let mut s = strip(1.4);
        s.set_fire(&assets, 1.4);
        let sp = s.sprites.as_ref().expect("sprites");
        let digit_x = digit_centre_x(s.cells[0]);
        // Fire and both spinners retain their offsets from the centred digit.
        assert_eq!(
            sp.fire_at,
            (
                ((digit_x - 15.0 / 1.4) * 1.4).round() as i32,
                (-1.4f64).round() as i32
            )
        );
        assert_eq!(
            (sp.fire.frames[0].width(), sp.fire.frames[0].height()),
            (35, 61),
            "1:1 at the reference factor"
        );
        assert_eq!(
            sp.spin_at[0].0,
            ((digit_x + 1.25 * -32.0 / 1.4) * 1.4f64).round() as i32
        );
        assert_eq!(
            sp.spin_at[1].0,
            ((digit_x + 1.25 * 11.0 / 1.4) * 1.4f64).round() as i32
        );
        let u = s.animation_rect().expect("union");
        assert!(
            u.contains(&rect_at(sp.fire_at, &sp.fire).clip_to(s.size)),
            "the damage covers the (clipped) flame"
        );
        assert!(
            u.width() < 82,
            "the animation is far smaller than the panel: {u:?}"
        );
    }

    // parity: STR-012 parity: LIF-007
    #[test]
    fn a_tick_changes_the_frame_and_damages_the_animation_rect_only() {
        let (_d, assets) = fire_dir(true);
        let mut s = strip(1.4);
        s.set_fire(&assets, 1.4);
        let rect = s.animation_rect().expect("rect");
        for want in 1..=40u32 {
            assert_eq!(
                s.on_fire_tick(),
                Some(rect),
                "every tick damages the same rectangle"
            );
            assert_eq!(s.tick(), want);
        }
        // frame = tick % 15: the fire frame at tick 16 is frame 1 again
        let mut a = Pixmap::new(2900, 66).expect("pixmap");
        let mut b = Pixmap::new(2900, 66).expect("pixmap");
        s.tick = 1;
        s.paint_dynamic(&mut a, rect);
        s.tick = 16;
        s.paint_dynamic(&mut b, rect);
        assert_eq!(a.data(), b.data());
        s.tick = 2;
        let mut c = Pixmap::new(2900, 66).expect("pixmap");
        s.paint_dynamic(&mut c, rect);
        assert_ne!(a.data(), c.data(), "another frame looks different");
        // nothing is drawn outside the rectangle
        for (i, p) in c.pixels().iter().enumerate() {
            if p.alpha() != 0 {
                let (x, y) = ((i % 2900) as i32, (i / 2900) as i32);
                assert!(rect.contains(&IRect::new(x, y, x + 1, y + 1)));
            }
        }
    }

    // parity: STR-012 parity: STR-007
    #[test]
    fn a_hidden_fire_stops_the_clock_and_keeps_the_tick() {
        let (_d, assets) = fire_dir(true);
        let mut s = strip(1.4);
        s.set_fire(&assets, 1.4);
        assert!(s.fire_running());
        s.on_fire_tick();
        s.on_fire_tick();
        s.set_fire_visible(false);
        assert!(!s.fire_running());
        assert_eq!(s.on_fire_tick(), None);
        assert_eq!(
            s.tick(),
            2,
            "fireTick survives a pause like the QML property"
        );
        s.set_fire_visible(true);
        assert!(s.fire_running());
    }

    #[test]
    fn the_fire_stands_still_while_the_machine_saves_power() {
        use crate::data::power_menu::Mode;
        let (_d, assets) = fire_dir(true);
        let mut s = strip(1.4);
        s.set_fire(&assets, 1.4);
        s.on_fire_tick();
        assert_eq!(s.feed(&Feed::PowerMode(Some(Mode::PowerSaver)), 0), None);
        assert!(!s.fire_running(), "no clock is asked for");
        assert_eq!(s.on_fire_tick(), None);
        assert_eq!(s.tick(), 1, "the frame it reached is the one that stays");
        for mode in [Some(Mode::Balanced), Some(Mode::Performance), None] {
            s.feed(&Feed::PowerMode(mode), 0);
            assert!(s.fire_running(), "{mode:?}");
        }
    }

    // parity: STR-008 parity: STR-010
    #[test]
    fn no_sheet_means_no_animation() {
        let mut s = strip(1.4);
        // the index names no sheet for digit 1
        s.set_fire(
            &FireAssets {
                dir: PathBuf::from("/nonexistent"),
                index: FireIndex::default(),
            },
            1.4,
        );
        assert!(!s.fire_running() && s.animation_rect().is_none());
        // a sheet entry whose png is missing hides the sprite too (IND:680)
        let (d, assets) = fire_dir(false);
        std::fs::remove_file(d.0.join("flame1-digit1.png")).expect("rm");
        s.set_fire(&assets, 1.4);
        assert!(!s.fire_running());
    }

    #[test]
    fn a_missing_spinner_sheet_leaves_the_flame() {
        let (_d, assets) = fire_dir(false);
        let mut s = strip(1.4);
        s.set_fire(&assets, 1.4);
        assert!(s.fire_running());
        assert!(s.sprites.as_ref().expect("sprites").spin.is_none());
    }

    #[test]
    fn at_the_reference_scale_ratio_other_than_1_4_the_frames_are_scaled() {
        let (_d, assets) = fire_dir(true);
        let mut s = strip(1.0);
        s.set_fire(&assets, 1.0);
        let f = &s.sprites.as_ref().expect("sprites").fire.frames[0];
        assert_eq!(
            (f.width(), f.height()),
            (25, 44),
            "35/1.4 x 61/1.4 logical px at dpr 1"
        );
    }

    fn engine() -> crate::render::text::TextEngine {
        let fonts = concat!(env!("CARGO_MANIFEST_DIR"), "/../setup/desktop/share/fonts");
        let (d, c) = (
            format!("{fonts}/Diablo.ttf"),
            format!("{fonts}/DiabloCyr.ttf"),
        );
        crate::render::text::TextEngine::new(&[std::path::Path::new(&d), std::path::Path::new(&c)])
            .expect("fonts")
    }

    fn json(text: &str) -> DesktopsFeed {
        desktops::Desktops::parse(text)
    }

    // parity: STR-008
    #[test]
    fn the_window_models_facts_colour_the_digits_and_move_the_fallback_current() {
        let mut s = strip(1.4);
        let facts = StripWindows {
            count: 6,
            occupied: vec![true, false, true, false, false, false],
            urgent: vec![false, false, true, false, false, false],
            current: Some(4),
        };
        let damage = s
            .set_windows(&facts)
            .expect("digits 1 and 3 look different, the fallback current moved to 4");
        assert_eq!(
            (s.model.occupied[0], s.model.occupied[2], s.model.urgent[2]),
            (true, true, true)
        );
        assert_eq!(
            s.model.active,
            Some(3),
            "no Json entry for the output: VirtualDesktopInfo.currentDesktop decides"
        );
        assert_eq!(
            s.style_of(2).colour,
            [0xff, 0x5f, 0x57, 255],
            "urgent uses the theme's danger red"
        );
        assert_eq!(
            s.style_of(3).colour,
            [0, 0, 0, 255],
            "active styling keeps priority"
        );
        for cell in [0usize, 2, 3] {
            assert!(
                damage.contains(&s.cell_rect(cell).expect("rect")),
                "damage covers cell {cell}"
            );
        }
        assert_eq!(s.set_windows(&facts), None, "the same facts again: nothing");
        // the helper's Json wins over the fallback
        s.set_output(Some("Virtual-0"));
        s.set_desktops(&json(r#"{"current":{"Virtual-0":2}}"#));
        assert_eq!(s.model.active, Some(1));
    }

    // parity: STR-005 parity: STR-006 parity: STR-010
    #[test]
    fn the_json_of_the_helper_moves_the_active_digit_and_the_fire_by_the_real_output_name() {
        let (_d, assets) = fire_dir(true);
        let mut s = strip(1.4);
        s.set_fire(&assets, 1.4);
        let first = s
            .sprites
            .as_ref()
            .map(|p| p.fire_at)
            .expect("sprites on digit 1");
        // before the output is named and before any document: the fallback (desktop 1)
        assert_eq!(s.model.active, Some(0));
        assert_eq!(
            s.set_output(Some("Virtual-0")),
            None,
            "the fallback is unchanged: nothing to redraw"
        );
        let doc = json(r#"{"active":"Virtual-0","current":{"Virtual-0":3,"Virtual-1":2}}"#);
        let damage = s
            .set_desktops(&doc)
            .expect("desktop 3 is now active on Virtual-0");
        assert_eq!(s.model.active, Some(2));
        let moved = s
            .sprites
            .as_ref()
            .map(|p| p.fire_at)
            .expect("sprites on digit 3");
        assert!(
            moved.0 > first.0,
            "the flame follows the digit: {first:?} -> {moved:?}"
        );
        for cell in [0usize, 2] {
            assert!(
                damage.contains(&s.cell_rect(cell).expect("rect")),
                "damage covers cell {cell}"
            );
        }
        assert!(damage.contains(&s.animation_rect().expect("fire")));
        assert_eq!(
            s.dirty,
            vec![0, 2],
            "the old and the new active digit are drawn again"
        );
        // the same document again: nothing
        assert_eq!(s.set_desktops(&doc), None);
        // another panel (output) of the same Json shows its own desktop
        let mut other = strip(1.4);
        other.set_fire(&assets, 1.4);
        other.set_output(Some("Virtual-1"));
        other.set_desktops(&doc);
        assert_eq!(other.model.active, Some(1));
        assert!(
            !other.fire_running() || other.sprites.is_none(),
            "digit 2 has no sheet in the fixture: no fire there"
        );
        // an unknown output falls back to the seam, `null` document too
        let mut third = strip(1.4);
        third.set_output(Some("DP-9"));
        third.set_desktops(&doc);
        assert_eq!(third.model.active, Some(0));
        s.set_desktops(&None);
        assert_eq!(
            s.model.active,
            Some(0),
            "no document: the fallback branch again"
        );
    }

    // parity: STR-004 parity: INP-026
    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
    fn redrawing_only_the_changed_digits_gives_the_picture_of_a_full_paint() {
        let mut text = engine();
        let size = (
            (2057.0f64 * 1.4).ceil() as u32,
            (47.0f64 * 1.4).ceil() as u32,
        );
        let bg = Rgb(0, 0, 0);
        let fresh = |s: &mut StripItem, text: &mut crate::render::text::TextEngine| {
            let mut layer = Pixmap::new(size.0, size.1).expect("layer");
            layer.fill(tiny_skia::Color::from_rgba8(bg.0, bg.1, bg.2, 255));
            s.paint_static(&mut StaticCx {
                layer: &mut layer,
                dpr: 1.4,
                text: Some(text),
            });
            layer
        };
        let mut s = strip(1.4);
        s.set_output(Some("Virtual-0"));
        let mut layer = fresh(&mut s, &mut text);
        let paints = s.static_paints;
        // desktop 4 becomes current, then the pointer enters cell 2 (lit) and leaves it
        s.set_desktops(&json(r#"{"current":{"Virtual-0":4}}"#));
        assert_eq!(s.set_lit_cell(1, true), s.cell_rect(1));
        let damage = s
            .repaint_static(&mut StaticCx {
                layer: &mut layer,
                dpr: 1.4,
                text: Some(&mut text),
            })
            .expect("redrawn");
        let mut reference = strip(1.4);
        reference.set_output(Some("Virtual-0"));
        reference.set_desktops(&json(r#"{"current":{"Virtual-0":4}}"#));
        reference.set_lit_cell(1, true);
        let expected = fresh(&mut reference, &mut text);
        assert_eq!(
            layer.data(),
            expected.data(),
            "incremental repaint == full paint"
        );
        for cell in [0usize, 1, 3] {
            assert!(
                damage.contains(&s.cell_rect(cell).expect("rect")),
                "cell {cell} in the damage {damage:?}"
            );
        }
        assert_eq!(
            s.static_paints,
            paints + 1,
            "one repaint pass, not a rasterisation per cell and tick"
        );
        // the pointer leaves: back to dim, still equal to a full paint of that state
        assert_eq!(s.set_lit_cell(1, false), s.cell_rect(1));
        s.repaint_static(&mut StaticCx {
            layer: &mut layer,
            dpr: 1.4,
            text: Some(&mut text),
        });
        reference.set_lit_cell(1, false);
        assert_eq!(layer.data(), fresh(&mut reference, &mut text).data());
        // nothing dirty: nothing drawn
        assert_eq!(
            s.repaint_static(&mut StaticCx {
                layer: &mut layer,
                dpr: 1.4,
                text: Some(&mut text)
            }),
            None
        );
    }

    // parity: INP-026
    #[test]
    fn the_active_digit_is_always_lit_and_the_others_light_with_the_pointer() {
        let mut s = strip(1.4);
        assert_eq!(s.style_of(0).opacity, 1.0, "active");
        assert_eq!(s.style_of(1).opacity, 0.62);
        assert_eq!(
            s.set_lit_cell(0, true),
            None,
            "the active cell is at 1 already: nothing changes"
        );
        assert!(s.set_lit_cell(1, true).is_some());
        assert_eq!(s.style_of(1).opacity, 1.0);
        assert_eq!(s.set_lit_cell(1, true), None, "same light: nothing");
        assert_eq!(s.set_lit_cell(9, true), None, "no such cell");
    }

    #[test]
    fn switching_workspaces_reuses_cached_device_frames_and_shares_spinners() {
        let (d, assets) = fire_dir(true);
        let mut s = strip(1.4);
        s.set_fire(&assets, 1.4);

        // Digit 1 is initially active. Both flame and spinner frames are loaded.
        let sp1 = s.sprites.as_ref().expect("sprites on digit 1");
        let flame1 = Arc::clone(&sp1.fire);
        let spin1 = Arc::clone(sp1.spin.as_ref().expect("spin on digit 1"));

        // Delete spin.png from disk to prove spinner frames are cached and shared across digits.
        std::fs::remove_file(d.0.join("spin.png")).expect("remove spin.png");

        // Switch to digit 3 (desktop 3): recompute_active must load flame3 from disk, but
        // reuse the cached spin.png frames (which no longer exists on disk!).
        s.set_output(Some("Virtual-0"));
        let doc3 = json(r#"{"current":{"Virtual-0":3}}"#);
        s.set_desktops(&doc3);
        assert_eq!(s.model.active, Some(2));

        let sp3 = s.sprites.as_ref().expect("sprites on digit 3");
        let flame3 = Arc::clone(&sp3.fire);
        let spin3 = Arc::clone(sp3.spin.as_ref().expect("spin on digit 3"));

        // Spin frames MUST be the exact same cached Arc allocation.
        assert!(
            Arc::ptr_eq(&spin1, &spin3),
            "spin frames must be shared across digits"
        );
        assert!(
            !Arc::ptr_eq(&flame1, &flame3),
            "flame frames differ per digit"
        );

        // Now delete flame1-digit1.png and flame3-digit3.png from disk.
        std::fs::remove_file(d.0.join("flame1-digit1.png")).expect("remove flame1");
        std::fs::remove_file(d.0.join("flame3-digit3.png")).expect("remove flame3");

        // Switch back to digit 1: no PNG files exist on disk, but frames must be cached!
        let doc1 = json(r#"{"current":{"Virtual-0":1}}"#);
        s.set_desktops(&doc1);
        assert_eq!(s.model.active, Some(0));

        let sp1_again = s.sprites.as_ref().expect("sprites on digit 1 from cache");
        assert!(
            Arc::ptr_eq(&sp1_again.fire, &flame1),
            "flame1 must be reused from cache"
        );
        assert!(
            Arc::ptr_eq(sp1_again.spin.as_ref().expect("spin1"), &spin1),
            "spin must be reused from cache"
        );

        // Switch back to digit 3: flame3 must also be reused from cache!
        s.set_desktops(&doc3);
        assert_eq!(s.model.active, Some(2));
        let sp3_again = s.sprites.as_ref().expect("sprites on digit 3 from cache");
        assert!(
            Arc::ptr_eq(&sp3_again.fire, &flame3),
            "flame3 must be reused from cache"
        );
        assert!(
            Arc::ptr_eq(sp3_again.spin.as_ref().expect("spin3"), &spin3),
            "spin must be reused from cache"
        );
    }
}
