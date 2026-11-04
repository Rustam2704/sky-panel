//! Byte-exact Rust translation of Qt 6.12.0 `qgrayraster.c` (src/gui/painting, derived from FreeType ftgrays.c):
//! the antialiased scan converter behind every antialiased `QPainter` path fill of the raster engine.
//!
//! Translated line by line, in the configuration Qt uses: `QT_FT_RASTER_FLAG_AA | DIRECT | CLIP`, i.e. spans go to a
//! callback and the clip box is given. Omitted on purpose: the bitmap-target path (`gray_render_span`, used only
//! without DIRECT), monochrome mode (`black_spans`, rejected by the C code too), the `#else` branch of
//! `gray_render_line` (compiled out in Qt: `#if 1`), `DEBUG_GRAYS` and the `band_shoot` counter (its only use is
//! halving `band_size` for the *next* render call, and the C code reloads `band_size` from the raster object at the
//! start of every render, so it has no observable effect; the test `bottom - top >= band_size` is even always false).
//!
//! `render` reproduces `QRasterPaintEnginePrivate::rasterize` (qpaintengine_raster.cpp 3577-3667) too: the cell pool
//! starts at 8192 bytes (`MINIMUM_POOL_SIZE`), the band splitting of `gray_convert_glyph` happens against that pool,
//! and on `ErrRaster_OutOfMemory` the pool doubles (up to 1 MiB) and the render restarts with `skip_spans` = the
//! number of spans already delivered. The delivered span sequence and its batching therefore equal Qt's.
//!
//! C types are kept: `QT_FT_Pos` and the vector members are 32-bit `int` (NOT `long`), `TCoord`/`TPos`/`TArea` are
//! 64-bit `long`, `cover` is `int`, the Bezier stacks hold 32-bit vectors (so `UPSCALE` results are truncated
//! to `int` there, as in C). Signed overflow wraps (the reference build uses `-fwrapv`).
//!
//! Safety valves the C code does not have (it would read out of bounds): contour ends must be strictly increasing
//! and inside the point array, `tags` must be as long as `points`; otherwise `Error::InvalidOutline`.

pub const FLAG_EVEN_ODD_FILL: u32 = 2;
pub const TAG_ON: u8 = 1;
pub const TAG_CONIC: u8 = 0;
pub const TAG_CUBIC: u8 = 2;

/// `QT_FT_Vector`: 26.6 fixed point, members are C `int` (`QT_FT_Pos` is `signed int`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Vector {
    pub x: i32,
    pub y: i32,
}

/// `QT_FT_Outline`: `contours[i]` is the index of the last point of contour `i`; only tag bits 0..1 are used.
pub struct Outline<'a> {
    pub points: &'a [Vector],
    pub tags: &'a [u8],
    pub contours: &'a [i32],
    pub flags: u32,
}

/// `QT_FT_Span` (C member order x, len, y, coverage; `len` is always positive).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Span {
    pub x: i32,
    pub y: i32,
    pub len: u32,
    pub coverage: u8,
}

/// `QT_FT_BBox` as Qt builds it: `{x, y, x + width, y + height}` of the device rect (C `int`).
#[derive(Clone, Copy, Debug)]
pub struct ClipBox {
    pub x_min: i32,
    pub y_min: i32,
    pub x_max: i32,
    pub y_max: i32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Qt gave up: the 1 MiB pool is still too small ("Rasterization of primitive failed") or the band stack ran out.
    OutOfMemory,
    /// Malformed outline (any non-memory error code of the C code, or a precondition the C code leaves to UB).
    InvalidOutline,
}

const PIXEL_BITS: u32 = 8;
const ONE_PIXEL: i64 = 1 << PIXEL_BITS;
const MAX_GRAY_SPANS: usize = 256;
const MINIMUM_POOL_SIZE: usize = 8192;
const MAX_POOL_SIZE: usize = 1024 * 1024;
// sizeof on the reference LP64 build (printed by the harness): TWorker 4584, TCell 24, PCell 8.
const SIZEOF_TWORKER: usize = 4584;
const SIZEOF_TCELL: usize = 24;
const SIZEOF_PCELL: usize = 8;

/// `(1 << 23)`: limit applied to span coordinates and the point at which cubic arcs are bisected.
const COORD_LIMIT: i64 = 1 << 23;

#[inline]
fn trunc(x: i64) -> i64 {
    x >> PIXEL_BITS
}
#[inline]
fn fract(x: i64) -> i64 {
    x & (ONE_PIXEL - 1)
}
#[inline]
fn upscale(x: i32) -> i64 {
    i64::from(x) * (ONE_PIXEL >> 6)
}

/// `QT_FT_DIV_MOD( TCoord, dividend, divisor, quotient, remainder )`
#[inline]
fn div_mod(dividend: i64, divisor: i64) -> (i64, i64) {
    let mut q = dividend / divisor;
    let mut r = dividend % divisor;
    if r < 0 {
        q -= 1;
        r += divisor;
    }
    (q, r)
}

/// `longjmp( ras.jump_buffer )`: the cell pool is full.
struct Overflow;

enum Abort {
    Overflow,
    Invalid,
}

impl From<Overflow> for Abort {
    fn from(_: Overflow) -> Self {
        Abort::Overflow
    }
}

type R = Result<(), Overflow>;

#[derive(Clone, Copy)]
struct Cell {
    x: i32,
    cover: i32,
    area: i64,
    /// Index of the next cell of the row (ascending x), -1 for none.
    next: i32,
}

#[derive(Clone, Copy, Default)]
struct Band {
    min: i64,
    max: i64,
}

/// `TWorker` plus the pool geometry of `TRaster`.
struct Worker<'a, 'b> {
    ex: i64,
    ey: i64,
    min_ex: i64,
    max_ex: i64,
    min_ey: i64,
    max_ey: i64,
    count_ex: i64,
    count_ey: i64,

    area: i64,
    cover: i32,
    invalid: bool,

    cells: Vec<Cell>,
    max_cells: usize,
    ycells: Vec<i32>,

    x: i64,
    y: i64,

    outline: &'a Outline<'a>,
    clip_box: ClipBox,

    gray_spans: Vec<Span>,

    render_span: &'b mut dyn FnMut(&[Span]),
    skip_spans: i64,

    band_size: i64,
    buffer_size: usize,
}

impl Worker<'_, '_> {
    /// `gray_compute_cbox`
    fn compute_cbox(&mut self) {
        let pts = self.outline.points;
        let Some(first) = pts.first() else {
            self.min_ex = 0;
            self.max_ex = 0;
            self.min_ey = 0;
            self.max_ey = 0;
            return;
        };
        let (mut min_x, mut max_x) = (i64::from(first.x), i64::from(first.x));
        let (mut min_y, mut max_y) = (i64::from(first.y), i64::from(first.y));
        for v in &pts[1..] {
            let (x, y) = (i64::from(v.x), i64::from(v.y));
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
        self.min_ex = min_x >> 6;
        self.min_ey = min_y >> 6;
        self.max_ex = (max_x + 63) >> 6;
        self.max_ey = (max_y + 63) >> 6;
    }

    /// `gray_find_cell`: the cell at (`ex`, `ey`) of the current row, inserted in x order.
    fn find_cell(&mut self) -> Result<usize, Overflow> {
        let mut x = self.ex;
        if x > self.count_ex {
            x = self.count_ex;
        }
        let row = self.ey as usize;
        let mut prev: i32 = -1;
        let mut cur: i32 = self.ycells[row];
        while cur >= 0 {
            let c = &self.cells[cur as usize];
            if i64::from(c.x) > x {
                break;
            }
            if i64::from(c.x) == x {
                return Ok(cur as usize);
            }
            prev = cur;
            cur = c.next;
        }
        if self.cells.len() >= self.max_cells {
            return Err(Overflow);
        }
        let idx = self.cells.len() as i32;
        self.cells.push(Cell { x: x as i32, cover: 0, area: 0, next: cur });
        if prev < 0 {
            self.ycells[row] = idx;
        } else {
            self.cells[prev as usize].next = idx;
        }
        Ok(idx as usize)
    }

    /// `gray_record_cell`
    fn record_cell(&mut self) -> R {
        if self.area | i64::from(self.cover) != 0 {
            let i = self.find_cell()?;
            let (area, cover) = (self.area, self.cover);
            let cell = &mut self.cells[i];
            cell.area = cell.area.wrapping_add(area);
            cell.cover = cell.cover.wrapping_add(cover);
        }
        Ok(())
    }

    /// `gray_set_cell`
    fn set_cell(&mut self, mut ex: i64, mut ey: i64) -> R {
        ey -= self.min_ey;
        if ex > self.max_ex {
            ex = self.max_ex;
        }
        ex -= self.min_ex;
        if ex < 0 {
            ex = -1;
        }
        if ex != self.ex || ey != self.ey {
            if !self.invalid {
                self.record_cell()?;
            }
            self.area = 0;
            self.cover = 0;
            self.ex = ex;
            self.ey = ey;
        }
        // `(unsigned int)ey >= (unsigned int)ras.count_ey`: the casts truncate to 32 bits
        self.invalid = (ey as u32) >= (self.count_ey as u32) || ex >= self.count_ex;
        Ok(())
    }

    /// `gray_start_cell`
    fn start_cell(&mut self, mut ex: i64, ey: i64) -> R {
        if ex > self.max_ex {
            ex = self.max_ex;
        }
        if ex < self.min_ex {
            ex = self.min_ex - 1;
        }
        self.area = 0;
        self.cover = 0;
        self.ex = ex - self.min_ex;
        self.ey = ey - self.min_ey;
        self.invalid = false;
        self.set_cell(ex, ey)
    }

    #[inline]
    fn add_area(&mut self, a: i64) {
        self.area = self.area.wrapping_add(a);
    }
    /// `ras.cover += delta` (int += long: computed in long, stored back as int)
    #[inline]
    fn add_cover(&mut self, d: i64) {
        self.cover = i64::from(self.cover).wrapping_add(d) as i32;
    }

    /// `gray_render_scanline`
    fn render_scanline(&mut self, ey: i64, x1: i64, y1: i64, x2: i64, y2: i64) -> R {
        let mut y1 = y1;
        let mut ex1 = trunc(x1);
        let ex2 = trunc(x2);

        // trivial case.  Happens often
        if y1 == y2 {
            return self.set_cell(ex2, ey);
        }

        let mut fx1 = fract(x1);
        let fx2 = fract(x2);

        // everything is located in a single cell: goto End
        if ex1 != ex2 {
            // a run of adjacent cells on the same scanline
            let mut dx = x2 - x1;
            let dy = y2 - y1;
            let (p, first, incr);
            if dx > 0 {
                p = (ONE_PIXEL - fx1) * dy;
                first = ONE_PIXEL;
                incr = 1;
            } else {
                p = fx1 * dy;
                first = 0;
                incr = -1;
                dx = -dx;
            }

            let (mut delta, mut modv) = div_mod(p, dx);

            self.add_area((fx1 + first).wrapping_mul(delta));
            self.add_cover(delta);
            y1 += delta;
            ex1 += incr;
            self.set_cell(ex1, ey)?;

            if ex1 != ex2 {
                let p = ONE_PIXEL * dy;
                let (lift, rem) = div_mod(p, dx);
                loop {
                    delta = lift;
                    modv += rem;
                    if modv >= dx {
                        modv -= dx;
                        delta += 1;
                    }
                    self.add_area(ONE_PIXEL.wrapping_mul(delta));
                    self.add_cover(delta);
                    y1 += delta;
                    ex1 += incr;
                    self.set_cell(ex1, ey)?;
                    if ex1 == ex2 {
                        break;
                    }
                }
            }
            fx1 = ONE_PIXEL - first;
        }

        // End:
        let dy = y2 - y1;
        self.add_area((fx1 + fx2).wrapping_mul(dy));
        self.add_cover(dy);
        Ok(())
    }

    /// `gray_render_line`: from (ras.x, ras.y) to (`to_x`, `to_y`), 24.8 coordinates.
    fn render_line(&mut self, to_x: i64, to_y: i64) -> R {
        let r = self.render_line_body(to_x, to_y);
        // End: (not reached by a longjmp, as in C)
        if r.is_ok() {
            self.x = to_x;
            self.y = to_y;
        }
        r
    }

    fn render_line_body(&mut self, to_x: i64, to_y: i64) -> R {
        let mut ey1 = trunc(self.y);
        let ey2 = trunc(to_y);

        // perform vertical clipping
        if (ey1 >= self.max_ey && ey2 >= self.max_ey) || (ey1 < self.min_ey && ey2 < self.min_ey) {
            return Ok(());
        }

        let fy1 = fract(self.y);
        let fy2 = fract(to_y);

        // everything is on a single scanline
        if ey1 == ey2 {
            return self.render_scanline(ey1, self.x, fy1, to_x, fy2);
        }

        let dx = to_x - self.x;
        let mut dy = to_y - self.y;

        // vertical line - avoid calling gray_render_scanline
        if dx == 0 {
            let ex = trunc(self.x);
            let two_fx = fract(self.x) << 1;

            let first = if dy > 0 { ONE_PIXEL } else { 0 };

            let mut delta = first - fy1;
            self.add_area(two_fx.wrapping_mul(delta));
            self.add_cover(delta);

            delta = first + first - ONE_PIXEL;
            let area = two_fx.wrapping_mul(delta);
            let max_ey1 = self.count_ey + self.min_ey;
            if dy < 0 {
                if ey1 > max_ey1 {
                    ey1 = if max_ey1 > ey2 { max_ey1 } else { ey2 };
                    self.set_cell(ex, ey1)?;
                } else {
                    ey1 -= 1;
                    self.set_cell(ex, ey1)?;
                }
                while ey1 > ey2 && ey1 >= self.min_ey {
                    self.add_area(area);
                    self.add_cover(delta);
                    ey1 -= 1;
                    self.set_cell(ex, ey1)?;
                }
                if ey1 != ey2 {
                    ey1 = ey2;
                    self.set_cell(ex, ey1)?;
                }
            } else {
                if ey1 < self.min_ey {
                    ey1 = if self.min_ey < ey2 { self.min_ey } else { ey2 };
                    self.set_cell(ex, ey1)?;
                } else {
                    ey1 += 1;
                    self.set_cell(ex, ey1)?;
                }
                while ey1 < ey2 && ey1 < max_ey1 {
                    self.add_area(area);
                    self.add_cover(delta);
                    ey1 += 1;
                    self.set_cell(ex, ey1)?;
                }
                if ey1 != ey2 {
                    ey1 = ey2;
                    self.set_cell(ex, ey1)?;
                }
            }

            // `(int)( fy2 - ONE_PIXEL + first )`
            delta = i64::from((fy2 - ONE_PIXEL + first) as i32);
            self.add_area(two_fx.wrapping_mul(delta));
            self.add_cover(delta);
            return Ok(());
        }

        // ok, we have to render several scanlines
        let (p, first, incr);
        if dy > 0 {
            p = (ONE_PIXEL - fy1) * dx;
            first = ONE_PIXEL;
            incr = 1;
        } else {
            p = fy1 * dx;
            first = 0;
            incr = -1;
            dy = -dy;
        }

        // the fractional part of x-delta is mod/dy
        let (mut delta, mut modv) = div_mod(p, dy);

        let mut x = self.x + delta;
        self.render_scanline(ey1, self.x, fy1, x, first)?;

        ey1 += incr;
        self.set_cell(trunc(x), ey1)?;

        if ey1 != ey2 {
            let p = ONE_PIXEL * dx;
            let (lift, rem) = div_mod(p, dy);
            loop {
                delta = lift;
                modv += rem;
                if modv >= dy {
                    modv -= dy;
                    delta += 1;
                }
                let x2 = x + delta;
                self.render_scanline(ey1, x, ONE_PIXEL - first, x2, first)?;
                x = x2;

                ey1 += incr;
                self.set_cell(trunc(x), ey1)?;
                if ey1 == ey2 {
                    break;
                }
            }
        }

        self.render_scanline(ey1, x, ONE_PIXEL - first, to_x, fy2)
    }

    /// `gray_render_conic`: `control` and `to` are the 26.6 points straight from the outline.
    fn render_conic(&mut self, control: Vector, to: Vector) -> R {
        let mut stack = [Vector::default(); 16 * 2 + 1];
        let mut arc = 0usize;

        stack[0] = Vector { x: upscale(to.x) as i32, y: upscale(to.y) as i32 };
        stack[1] = Vector { x: upscale(control.x) as i32, y: upscale(control.y) as i32 };
        stack[2] = Vector { x: self.x as i32, y: self.y as i32 };

        let t = |v: i32| i64::from(v >> PIXEL_BITS);
        // short-cut the arc that crosses the current band
        if (t(stack[0].y) >= self.max_ey && t(stack[1].y) >= self.max_ey && t(stack[2].y) >= self.max_ey)
            || (t(stack[0].y) < self.min_ey && t(stack[1].y) < self.min_ey && t(stack[2].y) < self.min_ey)
        {
            self.x = i64::from(stack[0].x);
            self.y = i64::from(stack[0].y);
            return Ok(());
        }

        let iabs = |a: i32| i64::from(if a < 0 { a.wrapping_neg() } else { a });
        let mut dx = iabs(stack[2].x.wrapping_add(stack[0].x).wrapping_sub(stack[1].x.wrapping_mul(2)));
        let dy = iabs(stack[2].y.wrapping_add(stack[0].y).wrapping_sub(stack[1].y.wrapping_mul(2)));
        if dx < dy {
            dx = dy;
        }

        // each bisection predictably reduces deviation exactly 4-fold
        let mut draw: i64 = 1;
        while dx > ONE_PIXEL / 4 {
            dx >>= 2;
            draw <<= 1;
        }

        // decrement counter: split as many times as there are trailing zeros before each draw
        loop {
            let mut split: i64 = 1;
            while draw & split == 0 {
                if arc + 4 >= stack.len() {
                    return Ok(()); // C would write out of bounds here
                }
                split_conic(&mut stack[arc..arc + 5]);
                arc += 2;
                split <<= 1;
            }
            self.render_line(i64::from(stack[arc].x), i64::from(stack[arc].y))?;
            arc = arc.saturating_sub(2);
            draw -= 1;
            if draw == 0 {
                break;
            }
        }
        Ok(())
    }

    /// `gray_render_cubic`
    fn render_cubic(&mut self, control1: Vector, control2: Vector, to: Vector) -> R {
        let mut stack = [Vector::default(); 16 * 3 + 1];
        let mut arc = 0usize;

        stack[0] = Vector { x: upscale(to.x) as i32, y: upscale(to.y) as i32 };
        stack[1] = Vector { x: upscale(control2.x) as i32, y: upscale(control2.y) as i32 };
        stack[2] = Vector { x: upscale(control1.x) as i32, y: upscale(control1.y) as i32 };
        stack[3] = Vector { x: self.x as i32, y: self.y as i32 };

        let t = |v: i32| i64::from(v >> PIXEL_BITS);
        // short-cut the arc that crosses the current band
        if (t(stack[0].y) >= self.max_ey
            && t(stack[1].y) >= self.max_ey
            && t(stack[2].y) >= self.max_ey
            && t(stack[3].y) >= self.max_ey)
            || (t(stack[0].y) < self.min_ey
                && t(stack[1].y) < self.min_ey
                && t(stack[2].y) < self.min_ey
                && t(stack[3].y) < self.min_ey)
        {
            self.x = i64::from(stack[0].x);
            self.y = i64::from(stack[0].y);
            return Ok(());
        }

        loop {
            let a = &stack[arc..arc + 4];
            // dx and dy are x and y components of the P0-P3 chord vector (int subtraction, then widened)
            let dx = i64::from(a[3].x.wrapping_sub(a[0].x));
            let dy = i64::from(a[3].y.wrapping_sub(a[0].y));

            // L = QT_FT_HYPOT( dx_, dy_ ), alpha max plus beta min on the long copies
            let (hx, hy) = (dx.abs(), dy.abs());
            let l = if hx > hy { hx + ((3 * hy) >> 3) } else { hy + ((3 * hx) >> 3) };

            let split = 'decide: {
                // avoid possible arithmetic overflow below by splitting
                if l >= (1 << 23) {
                    break 'decide true;
                }
                // max deviation may be as much as (s/L) * 3/4 (if Hain's v = 1)
                let s_limit = l * (ONE_PIXEL / 6);

                // s is L * the perpendicular distance from P1 to the line P0-P3
                let dx1 = i64::from(a[1].x.wrapping_sub(a[0].x));
                let dy1 = i64::from(a[1].y.wrapping_sub(a[0].y));
                let s = dy.wrapping_mul(dx1).wrapping_sub(dx.wrapping_mul(dy1)).wrapping_abs();
                if s > s_limit {
                    break 'decide true;
                }

                // ... and from P2
                let dx2 = i64::from(a[2].x.wrapping_sub(a[0].x));
                let dy2 = i64::from(a[2].y.wrapping_sub(a[0].y));
                let s = dy.wrapping_mul(dx2).wrapping_sub(dx.wrapping_mul(dy2)).wrapping_abs();
                if s > s_limit {
                    break 'decide true;
                }

                // split super curvy segments where the angles P0-P1-P3 or P0-P2-P3 become acute
                dx1.wrapping_mul(dx1 - dx).wrapping_add(dy1.wrapping_mul(dy1 - dy)) > 0
                    || dx2.wrapping_mul(dx2 - dx).wrapping_add(dy2.wrapping_mul(dy2 - dy)) > 0
            };

            if split {
                if arc + 7 > stack.len() {
                    return Ok(()); // C would write out of bounds here
                }
                split_cubic(&mut stack[arc..arc + 7]);
                arc += 3;
                continue;
            }

            self.render_line(i64::from(stack[arc].x), i64::from(stack[arc].y))?;

            if arc == 0 {
                return Ok(());
            }
            arc -= 3;
        }
    }

    /// `gray_move_to`
    fn move_to(&mut self, to: Vector) -> R {
        // record current cell, if any
        if !self.invalid {
            self.record_cell()?;
        }
        // start to a new position
        let x = upscale(to.x);
        let y = upscale(to.y);
        self.start_cell(trunc(x), trunc(y))?;
        self.x = x;
        self.y = y;
        Ok(())
    }

    /// `gray_hline`
    fn hline(&mut self, x: i64, y: i64, area: i64, acount: i32) {
        // the coverage percentage is area/(PIXEL_BITS*PIXEL_BITS*2); use range 0..256
        let mut coverage = (area >> (PIXEL_BITS * 2 + 1 - 8)) as i32;
        if coverage < 0 {
            coverage = coverage.wrapping_neg();
        }

        if self.outline.flags & FLAG_EVEN_ODD_FILL != 0 {
            coverage &= 511;
            if coverage > 256 {
                coverage = 512 - coverage;
            } else if coverage == 256 {
                coverage = 255;
            }
        } else if coverage >= 256 {
            // normal non-zero winding rule
            coverage = 255;
        }

        let mut y = y + self.min_ey;
        let mut x = x + self.min_ex;

        // QT_FT_Span.x and .y are ints, so limit our coordinates appropriately
        if x >= COORD_LIMIT {
            x = COORD_LIMIT - 1;
        }
        if y >= COORD_LIMIT {
            y = COORD_LIMIT - 1;
        }

        if coverage != 0 {
            // see whether we can add this span to the current list
            if let Some(last) = self.gray_spans.last_mut()
                && i64::from(last.y) == y
                && i64::from((last.x).wrapping_add(last.len as i32)) == x
                && i32::from(last.coverage) == coverage
            {
                last.len = (last.len as i32).wrapping_add(acount) as u32;
                return;
            }

            if self.gray_spans.len() >= MAX_GRAY_SPANS {
                self.flush_spans();
            }

            // add a gray span to the current list
            self.gray_spans.push(Span { x: x as i32, y: y as i32, len: acount as u32, coverage: coverage as u8 });
        }
    }

    /// The `render_span` call plus `skip_spans` bookkeeping shared by `gray_hline` and `gray_convert_glyph`.
    fn flush_spans(&mut self) {
        let n = self.gray_spans.len() as i64;
        if n > self.skip_spans {
            let skip = self.skip_spans.max(0) as usize;
            (self.render_span)(&self.gray_spans[skip..]);
        }
        self.skip_spans -= n;
        self.gray_spans.clear();
    }

    /// `gray_sweep`
    fn sweep(&mut self) {
        if self.cells.is_empty() {
            return;
        }
        for yindex in 0..self.ycells.len() {
            let mut cell = self.ycells[yindex];
            let mut cover: i64 = 0;
            let mut x: i64 = 0;

            while cell >= 0 {
                let c = self.cells[cell as usize];
                let cx = i64::from(c.x);

                if cx > x && cover != 0 {
                    self.hline(x, yindex as i64, cover.wrapping_mul(ONE_PIXEL * 2), (cx - x) as i32);
                }

                cover += i64::from(c.cover);
                let area = cover.wrapping_mul(ONE_PIXEL * 2).wrapping_sub(c.area);

                if area != 0 && cx >= 0 {
                    self.hline(cx, yindex as i64, area, 1);
                }

                x = cx + 1;
                cell = c.next;
            }

            if self.count_ex > x && cover != 0 {
                self.hline(x, yindex as i64, cover.wrapping_mul(ONE_PIXEL * 2), (self.count_ex - x) as i32);
            }
        }
    }

    /// `QT_FT_Outline_Decompose` (SCALED is the identity), calling the renderer directly.
    fn decompose(&mut self) -> Result<(), Abort> {
        let outline = self.outline;
        let pts = outline.points;
        let tags = outline.tags;
        let mut first: isize = 0;

        for &last_i in outline.contours {
            if last_i < 0 {
                return Err(Abort::Invalid);
            }
            let last = last_i as isize;
            if last < first || last as usize >= pts.len() {
                return Err(Abort::Invalid); // C: reads out of bounds
            }
            let mut limit = last;

            let mut v_start = pts[first as usize];
            let v_last = pts[last as usize];
            let mut v_control;

            let mut point = first;
            let tag = tags[first as usize] & 3;

            // a contour cannot start with a cubic control point!
            if tag == TAG_CUBIC {
                return Err(Abort::Invalid);
            }

            // check first point to determine origin
            if tag == TAG_CONIC {
                // first point is conic control.  Yes, this happens.
                if tags[last as usize] & 3 == TAG_ON {
                    // start at last point if it is on the curve
                    v_start = v_last;
                    limit -= 1;
                } else {
                    // both first and last points are conic: start at their middle and record it for closure
                    v_start.x = v_start.x.wrapping_add(v_last.x) / 2;
                    v_start.y = v_start.y.wrapping_add(v_last.y) / 2;
                    // (C also sets v_last = v_start here; v_last is not read afterwards)
                }
                point -= 1;
            }

            self.move_to(v_start)?;

            // `Close:` is reached directly (skipping the closing line) after a curve that ended at v_start
            let mut closed_by_curve = false;
            while point < limit {
                point += 1;
                let tag = tags[point as usize] & 3;
                match tag {
                    TAG_ON => {
                        // emit a single line_to
                        let v = pts[point as usize];
                        self.render_line(upscale(v.x), upscale(v.y))?;
                    }
                    TAG_CONIC => {
                        // consume conic arcs
                        v_control = pts[point as usize];
                        loop {
                            // Do_Conic:
                            if point < limit {
                                point += 1;
                                let tag = tags[point as usize] & 3;
                                let vec = pts[point as usize];

                                if tag == TAG_ON {
                                    self.render_conic(v_control, vec)?;
                                    break;
                                }
                                if tag != TAG_CONIC {
                                    return Err(Abort::Invalid);
                                }
                                let v_middle = Vector {
                                    x: v_control.x.wrapping_add(vec.x) / 2,
                                    y: v_control.y.wrapping_add(vec.y) / 2,
                                };
                                self.render_conic(v_control, v_middle)?;
                                v_control = vec;
                                continue;
                            }
                            self.render_conic(v_control, v_start)?;
                            closed_by_curve = true;
                            break;
                        }
                        if closed_by_curve {
                            break;
                        }
                    }
                    _ => {
                        // TAG_CUBIC
                        if point + 1 > limit || tags[(point + 1) as usize] & 3 != TAG_CUBIC {
                            return Err(Abort::Invalid);
                        }
                        point += 2;
                        let vec1 = pts[(point - 2) as usize];
                        let vec2 = pts[(point - 1) as usize];
                        if point <= limit {
                            let vec = pts[point as usize];
                            self.render_cubic(vec1, vec2, vec)?;
                            continue;
                        }
                        self.render_cubic(vec1, vec2, v_start)?;
                        closed_by_curve = true;
                        break;
                    }
                }
            }

            if !closed_by_curve {
                // close the contour with a line segment
                self.render_line(upscale(v_start.x), upscale(v_start.y))?;
            }
            // Close:
            first = last + 1;
        }
        Ok(())
    }

    /// `gray_convert_glyph_inner`
    fn convert_glyph_inner(&mut self) -> Result<(), Abort> {
        let decomposed = match self.decompose() {
            Err(Abort::Overflow) => return Err(Abort::Overflow), // longjmp: skips the record below
            other => other,
        };
        if !self.invalid {
            self.record_cell()?;
        }
        decomposed
    }

    /// The body of the `while ( band >= bands )` loop up to `gray_sweep`: set up the pool for `band` and render it.
    fn try_band(&mut self, cur: Band) -> Result<bool, Error> {
        let ycount = cur.max - cur.min;
        let mut cell_start = SIZEOF_PCELL as i64 * ycount;
        let cell_mod = cell_start % SIZEOF_TCELL as i64;
        if cell_mod > 0 {
            cell_start += SIZEOF_TCELL as i64 - cell_mod;
        }
        let mut cell_end = self.buffer_size as i64;
        cell_end -= cell_end % SIZEOF_TCELL as i64;

        if cell_start >= cell_end {
            return Ok(false);
        }
        let max_cells = (cell_end - cell_start) / SIZEOF_TCELL as i64;
        if max_cells < 2 {
            return Ok(false);
        }
        self.max_cells = max_cells as usize;
        self.ycells.clear();
        self.ycells.resize(ycount as usize, -1);

        self.cells.clear();
        self.invalid = true;
        self.min_ey = cur.min;
        self.max_ey = cur.max;
        self.count_ey = cur.max - cur.min;

        match self.convert_glyph_inner() {
            Ok(()) => {
                self.sweep();
                Ok(true)
            }
            Err(Abort::Overflow) => Ok(false),
            Err(Abort::Invalid) => Err(Error::InvalidOutline),
        }
    }

    /// `gray_convert_glyph`
    fn convert_glyph(&mut self) -> Result<(), Error> {
        let mut bands = [Band::default(); 40];

        self.gray_spans.clear();

        // set up state in the raster object
        self.compute_cbox();

        // clip to target bitmap, exit if nothing to do
        let clip = self.clip_box;
        let (cx0, cy0, cx1, cy1) =
            (i64::from(clip.x_min), i64::from(clip.y_min), i64::from(clip.x_max), i64::from(clip.y_max));
        if self.max_ex <= cx0 || self.min_ex >= cx1 || self.max_ey <= cy0 || self.min_ey >= cy1 {
            return Ok(());
        }

        self.min_ex = self.min_ex.max(cx0);
        self.min_ey = self.min_ey.max(cy0);
        self.max_ex = self.max_ex.min(cx1);
        self.max_ey = self.max_ey.min(cy1);

        self.count_ex = self.max_ex - self.min_ex;
        self.count_ey = self.max_ey - self.min_ey;

        // set up vertical bands
        let mut num_bands = (self.max_ey - self.min_ey) / self.band_size;
        if num_bands == 0 {
            num_bands = 1;
        }
        if num_bands >= 39 {
            num_bands = 39;
        }

        let mut min = self.min_ey;
        let max_y = self.max_ey;
        let mut max;

        for n in 0..num_bands {
            max = min + self.band_size;
            if n == num_bands - 1 || max > max_y {
                max = max_y;
            }

            bands[0] = Band { min, max };
            let mut band: isize = 0;

            while band >= 0 {
                let cur = bands[band as usize];

                // Ok(true): band rendered; Ok(false): `goto ReduceBands`
                if self.try_band(cur)? {
                    band -= 1;
                    continue;
                }

                {
                    // render pool overflow; we will reduce the render band by half
                    let bottom = cur.min;
                    let top = cur.max;
                    let middle = bottom + ((top - bottom) >> 1);

                    // this is too complex for a single scanline; there must be some problems
                    if middle == bottom {
                        return Err(Error::OutOfMemory);
                    }
                    if band as usize + 1 >= bands.len() {
                        return Err(Error::OutOfMemory); // C would write past `bands`
                    }
                    bands[band as usize + 1] = Band { min: bottom, max: middle };
                    bands[band as usize] = Band { min: middle, max: top };
                    band += 1;
                }
            }
            min = max;
        }

        // the final `render_span` call (same condition and `skip_spans` update as in `gray_hline`)
        self.flush_spans();
        Ok(())
    }
}

/// `gray_split_conic` on `base[0..5]`
fn split_conic(base: &mut [Vector]) {
    base[4].x = base[2].x;
    let mut b = i64::from(base[1].x);
    base[3].x = ((i64::from(base[2].x) + b) / 2) as i32;
    let a = i64::from(base[3].x);
    b = (i64::from(base[0].x) + b) / 2;
    base[1].x = b as i32;
    b = i64::from(base[1].x);
    base[2].x = ((a + b) / 2) as i32;

    base[4].y = base[2].y;
    let mut b = i64::from(base[1].y);
    base[3].y = ((i64::from(base[2].y) + b) / 2) as i32;
    let a = i64::from(base[3].y);
    b = (i64::from(base[0].y) + b) / 2;
    base[1].y = b as i32;
    b = i64::from(base[1].y);
    base[2].y = ((a + b) / 2) as i32;
}

/// `gray_split_cubic` on `base[0..7]`
fn split_cubic(base: &mut [Vector]) {
    base[6].x = base[3].x;
    let mut c = i64::from(base[1].x);
    let d = i64::from(base[2].x);
    let mut a = (i64::from(base[0].x) + c) / 2;
    base[1].x = a as i32;
    let mut b = (i64::from(base[3].x) + d) / 2;
    base[5].x = b as i32;
    c = (c + d) / 2;
    a = (a + c) / 2;
    base[2].x = a as i32;
    b = (b + c) / 2;
    base[4].x = b as i32;
    base[3].x = ((a + b) / 2) as i32;

    base[6].y = base[3].y;
    let mut c = i64::from(base[1].y);
    let d = i64::from(base[2].y);
    let mut a = (i64::from(base[0].y) + c) / 2;
    base[1].y = a as i32;
    let mut b = (i64::from(base[3].y) + d) / 2;
    base[5].y = b as i32;
    c = (c + d) / 2;
    a = (a + c) / 2;
    base[2].y = a as i32;
    b = (b + c) / 2;
    base[4].y = b as i32;
    base[3].y = ((a + b) / 2) as i32;
}

/// `gray_raster_reset` + `gray_raster_render` for one pool size. Returns the worker's `skip_spans` after a run
/// that failed with `OutOfMemory`, which is all `q_gray_rendered_spans` reads.
fn raster_render(
    outline: &Outline<'_>,
    clip: ClipBox,
    pool_size: usize,
    skip_spans: i64,
    sink: &mut dyn FnMut(&[Span]),
) -> (Result<(), Error>, i64) {
    // gray_raster_reset: worker at the pool base, cells behind it (note: `& ~(sizeof(TCell) - 1)` is the C mask)
    let mask = !(SIZEOF_TCELL - 1);
    let buffer_off = (SIZEOF_TWORKER + SIZEOF_TCELL - 1) & mask;
    let buffer_size = (pool_size - buffer_off) & mask;
    let band_size = (buffer_size / (SIZEOF_TCELL * 8)) as i64;

    let mut ras = Worker {
        ex: 0,
        ey: 0,
        min_ex: 0,
        max_ex: 0,
        min_ey: 0,
        max_ey: 0,
        count_ex: 0,
        count_ey: 0,
        area: 0,
        cover: 0,
        invalid: true,
        cells: Vec::new(),
        max_cells: 0,
        ycells: Vec::new(),
        x: 0,
        y: 0,
        outline,
        clip_box: clip,
        gray_spans: Vec::with_capacity(MAX_GRAY_SPANS),
        render_span: sink,
        skip_spans,
        band_size,
        buffer_size,
    };

    // return immediately if the outline is empty
    if outline.points.is_empty() || outline.contours.is_empty() {
        return (Ok(()), ras.skip_spans);
    }
    let Some(&last_contour) = outline.contours.last() else {
        return (Ok(()), ras.skip_spans);
    };
    if outline.tags.len() < outline.points.len() || outline.points.len() as i64 != i64::from(last_contour) + 1 {
        return (Err(Error::InvalidOutline), ras.skip_spans);
    }

    let r = ras.convert_glyph();
    let skip = ras.skip_spans;
    (r, skip)
}

/// Qt's `QRasterPaintEnginePrivate::rasterize` for an antialiased fill: `sink` is called with the batches of spans
/// (at most 256, in scanline order, x ascending) exactly like the `ProcessSpans` callback.
/// Errors: `OutOfMemory` when even the 1 MiB pool does not suffice (Qt prints a warning and stops after the spans
/// already delivered), `InvalidOutline` for a malformed outline (Qt ignores the error code the same way).
pub fn render(outline: &Outline<'_>, clip: ClipBox, sink: &mut dyn FnMut(&[Span])) -> Result<(), Error> {
    let mut pool_size = MINIMUM_POOL_SIZE;
    let mut rendered_spans: i64 = 0;
    loop {
        let (result, skip_after) = raster_render(outline, clip, pool_size, rendered_spans, sink);
        match result {
            // error == -6: reallocate some more and try again
            Err(Error::OutOfMemory) => {
                pool_size *= 2;
                if pool_size > MAX_POOL_SIZE {
                    return Err(Error::OutOfMemory);
                }
                // q_gray_rendered_spans
                rendered_spans += if skip_after > 0 { 0 } else { -skip_after };
            }
            other => return other,
        }
    }
}
