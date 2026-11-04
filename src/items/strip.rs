//! The workspace strip (STR-010..012, step 1.4 part): the six digits as the static layer, the fire and the two spinners of the
//! active digit as the dynamic layer, the 60 ms fire tick with damage of the sprites only (M6).
//!
//! Placement and sizes are the QML expressions of `indicator main.qml:657-713` (reference px, `itemScale`, `sheetScale`, /1.4).
//! What the strip is told by others (the current desktop, occupied/urgent flags: `org.sky.WindowMemory`, step 3.5) is
//! [`StripModel`]; today it is a placeholder with desktop 1 active.
//!
//! No glyph is rasterised per tick: the digits live in the scene's static layer and the sprite frames are cut and scaled to
//! device size once when the fire index, the active digit or the output scale changes. `static_paints` counts the former so the
//! tests can prove it.

use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

use super::scene::FireAssets;
use super::{Item, StaticCx};
use crate::data::fire::{self, SpriteSheet};
use crate::layout::{js_round, Rect as LRect, REF};
use crate::render::frame::{blit_over, merge, IRect};
use crate::render::text::{Raster, TextStyle};
use crate::theme::{Palette, Rgb};

/// The facts the strip draws besides time: which desktops exist, which is current on this output, which have windows or
/// want attention. Step 3.5 feeds it from `org.sky.WindowMemory`; until then [`StripModel::placeholder`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StripModel {
    pub active: Option<usize>,
    pub occupied: Vec<bool>,
    pub urgent: Vec<bool>,
}

impl StripModel {
    /// Desktop 1 current, nothing occupied, nothing urgent (the bench has one desktop and no windows).
    pub fn placeholder(cells: usize) -> StripModel {
        StripModel { active: (cells > 0).then_some(0), occupied: vec![false; cells], urgent: vec![false; cells] }
    }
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
    fire: Frames,
    fire_at: (i32, i32),
    spin: Option<Frames>,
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
    /// `fireVisible` of step 1.7
    visible: bool,
    /// `fireTick` (kept while the clock is stopped, like the QML property)
    tick: u32,
    /// how many times the digits were drawn (not per tick)
    pub static_paints: u32,
}

impl StripItem {
    pub fn new(cells: Vec<LRect>, item_scale: f64, dpr: f64, size: (u32, u32), palette: Palette, model: StripModel) -> StripItem {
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
            visible: true,
            tick: 0,
            static_paints: 0,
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
        // IND:677: active black (the background colour), urgent accent, occupied text, else dim; opacity 1 for the active cell
        let Rgb(r, g, b) = if active {
            self.palette.background
        } else if urgent {
            self.palette.accent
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
            opacity: if active { 1.0 } else { 0.62 },
        }
    }

    /// (Re)build the sprites of the active digit from the index and the sheets on disk (`AnimatedSprite`, IND:679-713).
    /// A missing sheet hides the sprite (IND:680): then there is nothing to animate.
    fn load_sprites(&mut self, assets: &FireAssets) {
        self.sprites = None;
        self.family = assets.index.family.clone();
        let Some(active) = self.model.active else { return };
        let Some(cell) = self.cells.get(active).copied() else { return };
        let name = fire::sheet_name(active as u32 + 1);
        let Some(sheet) = assets.index.sheet(&name).copied() else { return };
        let (s, ss) = (self.scale, assets.index.scale);
        // fireScale is 1 (IND:649)
        let (wl, hl) = (sheet.width * s / ss / REF, sheet.height * s / ss / REF);
        let (xl, yl) = (
            cell.x + (32.0 * s - s * (sheet.digit_width / 2.0 + sheet.hole_x) / ss) / REF,
            cell.y + (23.0 * s - s * sheet.above / ss) / REF,
        );
        let dev = |v: f64| (v * self.dpr).round() as i32;
        let Ok(fire_sheet) = SpriteSheet::load(&assets.dir, &name, assets.index.frames, sheet.width as u32, sheet.height as u32) else { return };
        let Some(fire_frames) = device_frames(&fire_sheet, dev(wl), dev(hl)) else { return };
        let fire_at = (dev(xl), dev(yl));
        let mut union = rect_at(fire_at, &fire_frames);

        // two spinners (IND:696-713): frame size `spin.size || 21`, drawn size px(size) / sheetScale / 1.4
        let spin_size = assets.index.spin_size;
        let dw = js_round(spin_size * s) / ss / REF;
        let sy = cell.y + (23.0 * s + s * 1.25 * (sheet.digit_height / 2.0 - spin_size / 2.0) / ss) / REF;
        let spin_x = |i: usize| {
            let dx = if i == 0 { -sheet.digit_width / 2.0 - 27.0 } else { sheet.digit_width / 2.0 + 6.0 };
            cell.x + (32.0 * s + s * 1.25 * dx / ss) / REF
        };
        let spin_at = [(dev(spin_x(0)), dev(sy)), (dev(spin_x(1)), dev(sy))];
        let spin = SpriteSheet::load(&assets.dir, "spin.png", fire::SPIN_FRAMES, spin_size as u32, spin_size as u32)
            .ok()
            .and_then(|sheet| device_frames(&sheet, dev(dw), dev(dw)));
        if let Some(spin) = &spin {
            for at in spin_at {
                union = union.union(rect_at(at, spin));
            }
        }
        self.sprites = Some(Sprites { fire: fire_frames, fire_at, spin, spin_at, union: union.clip_to(self.size) });
    }

    /// The damage of one tick: the rectangle the animation touches.
    pub fn animation_rect(&self) -> Option<IRect> {
        self.sprites.as_ref().map(|s| s.union).filter(|r| !r.is_empty())
    }

    pub fn tick(&self) -> u32 {
        self.tick
    }
}

fn rect_at(at: (i32, i32), frames: &Frames) -> IRect {
    frames.frames.first().map_or(IRect::new(0, 0, 0, 0), |f| IRect::new(at.0, at.1, at.0 + f.width() as i32, at.1 + f.height() as i32))
}

/// Cut every frame out of the sheet and bring it to `target` device size (1:1 where the sizes agree: the reference factor 1.4
/// output; bilinear where they do not, as the scene graph samples a texture at another device pixel ratio).
fn device_frames(sheet: &SpriteSheet, tw: i32, th: i32) -> Option<Frames> {
    let (tw, th) = (u32::try_from(tw).ok().filter(|v| *v > 0)?, u32::try_from(th).ok().filter(|v| *v > 0)?);
    let (fw, fh) = (sheet.frame_width, sheet.frame_height);
    let mut frames = Vec::with_capacity(sheet.frames as usize);
    for k in 0..sheet.frames {
        let (ox, oy) = sheet.frame_origin(k);
        let mut cut = Pixmap::new(fw, fh)?;
        let stride = sheet.pixmap.width() as usize * 4;
        let src = sheet.pixmap.data();
        for row in 0..fh as usize {
            let from = (oy as usize + row) * stride + ox as usize * 4;
            cut.data_mut()[row * fw as usize * 4..(row + 1) * fw as usize * 4].copy_from_slice(&src[from..from + fw as usize * 4]);
        }
        if (tw, th) == (fw, fh) {
            frames.push(cut);
        } else {
            let mut scaled = Pixmap::new(tw, th)?;
            let paint = PixmapPaint { quality: FilterQuality::Bilinear, ..PixmapPaint::default() };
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

    /// The six digits, each at `x = px(32)/1.4 - implicitWidth/2` of its cell and vertically centred in the 39 px slot, under the
    /// fire (z 0), Diablo 22.5 pt with `tnum`, bold when active or urgent. Positions go through f32 like the scene graph's matrices.
    fn paint_static(&mut self, cx: &mut StaticCx<'_>) {
        self.static_paints += 1;
        let Some(text) = cx.text.as_deref_mut() else { return };
        for (i, cell) in self.cells.iter().enumerate() {
            let style = self.style_of(i);
            let run = text.shape(&(i + 1).to_string(), &style);
            let lx = js_round(32.0 * self.scale) / REF - run.width / 2.0;
            let ly = js_round(cell.h / 2.0) - js_round(run.height / 2.0);
            let origin_x = f64::from(cell.x as f32) + f64::from(lx as f32);
            text.draw(cx.layer, &run, &style, origin_x, cell.y + ly, Raster::Freetype);
        }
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
        self.visible && self.sprites.is_some()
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
        let before = self.animation_rect();
        self.load_sprites(assets);
        merge(before, self.animation_rect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::fire::FireIndex;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Scratch {
            static N: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!("sky-panel-strip-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
            std::fs::create_dir_all(&dir).expect("dir");
            Scratch(dir)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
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
        sheet.save_png(dir.0.join("flame1-digit1.png")).expect("png");
        if spin {
            let mut sp = Pixmap::new(26, 26 * 8).expect("spin");
            sp.fill(tiny_skia::Color::from_rgba8(0, 200, 0, 255));
            sp.save_png(dir.0.join("spin.png")).expect("png");
        }
        let index = FireIndex::parse(
            r#"{"frames":15,"spin":{"size":26},"sheets":{"flame1-digit1.png":{"width":35,"height":61,"above":30,"hole_x":10,"digit_width":10,"digit_height":28}}}"#,
        );
        let assets = FireAssets { dir: dir.0.clone(), index };
        (dir, assets)
    }

    fn cells() -> Vec<LRect> {
        // owner panel at 2057 px: the strip starts at x = 927
        let mut x = 927.0;
        [82.0f64, 82.0, 82.0, 82.0, 82.0, 62.0]
            .iter()
            .map(|c| {
                let r = LRect { x, y: 4.0, w: c / 1.4, h: 39.0 };
                x += c / 1.4;
                r
            })
            .collect()
    }

    fn strip(dpr: f64) -> StripItem {
        let size = ((2057.0 * dpr).ceil() as u32, (47.0 * dpr).ceil() as u32);
        StripItem::new(cells(), 1.0, dpr, size, Palette { background: Rgb(0, 0, 0), text: Rgb(0xc6, 0xd0, 0xd9), dim: Rgb(0x3f, 0x4a, 0x52), accent: Rgb(0x0d, 0x8e, 0xcb) }, StripModel::placeholder(6))
    }

    // parity: STR-010 parity: STR-012
    #[test]
    fn the_sprites_sit_where_the_qml_expressions_put_them() {
        let (_d, assets) = fire_dir(true);
        let mut s = strip(1.4);
        s.set_fire(&assets, 1.4);
        let sp = s.sprites.as_ref().expect("sprites");
        // fire: x = (32 - (10/2 + 10)) / 1.4 + cell.x = 17/1.4 + 927 = 939.14 -> 1314.8 device; y = 4 + (23 - 30)/1.4 = -1 -> -1.4 -> -1
        assert_eq!(sp.fire_at, ((939.142_857_f64 * 1.4).round() as i32, (-1.4f64).round() as i32));
        assert_eq!((sp.fire.frames[0].width(), sp.fire.frames[0].height()), (35, 61), "1:1 at the reference factor");
        // spinners: left at 32 + 1.25 * (-5 - 27) = -8 ref px from the cell, right at 32 + 1.25 * 11 = 45.75
        assert_eq!(sp.spin_at[0].0, ((927.0 + (32.0 + 1.25 * -32.0) / 1.4) * 1.4f64).round() as i32);
        assert_eq!(sp.spin_at[1].0, ((927.0 + (32.0 + 1.25 * 11.0) / 1.4) * 1.4f64).round() as i32);
        let u = s.animation_rect().expect("union");
        assert!(u.contains(&rect_at(sp.fire_at, &sp.fire).clip_to(s.size)), "the damage covers the (clipped) flame");
        assert!(u.width() < 82, "the animation is far smaller than the panel: {u:?}");
    }

    // parity: STR-012 parity: LIF-007
    #[test]
    fn a_tick_changes_the_frame_and_damages_the_animation_rect_only() {
        let (_d, assets) = fire_dir(true);
        let mut s = strip(1.4);
        s.set_fire(&assets, 1.4);
        let rect = s.animation_rect().expect("rect");
        for want in 1..=40u32 {
            assert_eq!(s.on_fire_tick(), Some(rect), "every tick damages the same rectangle");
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
        assert_eq!(s.tick(), 2, "fireTick survives a pause like the QML property");
        s.set_fire_visible(true);
        assert!(s.fire_running());
    }

    // parity: STR-008 parity: STR-010
    #[test]
    fn no_sheet_means_no_animation() {
        let mut s = strip(1.4);
        // the index names no sheet for digit 1
        s.set_fire(&FireAssets { dir: PathBuf::from("/nonexistent"), index: FireIndex::default() }, 1.4);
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
        assert_eq!((f.width(), f.height()), (25, 44), "35/1.4 x 61/1.4 logical px at dpr 1");
    }
}
