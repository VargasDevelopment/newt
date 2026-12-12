// SPDX-License-Identifier: MIT
//! Reusable `no_std` 1-bit E Ink chart drawing primitives:
//! - Read-only 8x8 MSB-first pattern tiles with panel-aligned phase `(x & 7, y & 7)`
//! - Clipped patterned horizontal span
//! - Endpoint-inclusive Bresenham line with bounded square brush
//! - Scan-converted annular wedge between half-open clockwise Q14 rays
//!
//! Zero floating point, zero heap allocation, zero writable static RAM.

use crate::UiCanvas;

/// Full clockwise turn in 1/65,536-turn units (0 = noon / 12 o'clock).
pub const FULL_TURN: u32 = 65_536;
/// Maximum supported outer radius for annular wedges, in logical pixels.
pub const MAX_WEDGE_RADIUS: u16 = 255;
/// Maximum supported squared outer radius (`255 * 255 = 65,025`).
pub const MAX_WEDGE_RADIUS_SQ: u32 = (MAX_WEDGE_RADIUS as u32) * (MAX_WEDGE_RADIUS as u32);
/// Maximum square brush side length for [`UiCanvas::line`].
pub const MAX_LINE_BRUSH: u8 = 16;
/// Maximum absolute logical coordinate accepted by [`UiCanvas::line`].
pub const MAX_LINE_COORD: i32 = 16_384;

/// Largest sweep guaranteed to have strictly positive Q14 cross product `s x t > 0`
/// for all 65,536 starting turns (sweep 32,767 can quantize to antiparallel rays).
const MAX_CONVEX_SWEEP: u32 = 32_766;

/// An 8x8 MSB-first 1-bit pattern tile.
///
/// Row index is `y & 7`; bit mask within the row is `0x80 >> (x & 7)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pattern(pub [u8; 8]);

impl Pattern {
    /// Returns the 8-bit row mask for logical panel row `y`.
    #[inline]
    pub const fn row(self, y: i32) -> u8 {
        self.0[(y & 7) as usize]
    }

    /// Returns whether logical panel pixel `(x, y)` receives ink.
    #[inline]
    pub const fn ink_at(self, x: i32, y: i32) -> bool {
        (self.row(y) & (0x80u8 >> (x & 7))) != 0
    }
}

/// Solid black fill (100% coverage).
pub const SOLID: Pattern = Pattern([0xFF; 8]);
/// 12.5% fine stipple (`88 00 22 00` repeated).
pub const FINE_STIPPLE: Pattern = Pattern([0x88, 0x00, 0x22, 0x00, 0x88, 0x00, 0x22, 0x00]);
/// 25% ordered Bayer stipple (`AA 00` repeated).
pub const LIGHT_STIPPLE: Pattern = Pattern([0xAA, 0x00, 0xAA, 0x00, 0xAA, 0x00, 0xAA, 0x00]);
/// 50% ordered Bayer checker (`55 AA` repeated).
pub const MEDIUM_STIPPLE: Pattern = Pattern([0x55, 0xAA, 0x55, 0xAA, 0x55, 0xAA, 0x55, 0xAA]);
/// 45-degree forward diagonal hatch (`11 22 44 88` repeated).
pub const HATCH_FWD: Pattern = Pattern([0x11, 0x22, 0x44, 0x88, 0x11, 0x22, 0x44, 0x88]);
/// 135-degree reverse diagonal hatch (`88 44 22 11` repeated).
pub const HATCH_REV: Pattern = Pattern([0x88, 0x44, 0x22, 0x11, 0x88, 0x44, 0x22, 0x11]);
/// 14/64 crosshatch (`80 41 22 14 08 14 22 41`).
pub const CROSSHATCH: Pattern = Pattern([0x80, 0x41, 0x22, 0x14, 0x08, 0x14, 0x22, 0x41]);

/// Internal Q14 integer unit vector (`|v| ~= 16,384`) in screen coordinates (`+x` right, `+y` down).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ray {
    pub(crate) x: i32,
    pub(crate) y: i32,
}

impl Ray {
    /// Computes the Q14 direction vector for a clockwise angle from noon (`turn / 65,536` turns)
    /// using 16 integer CORDIC steps.
    pub(crate) const fn from_turn(turn: u16) -> Self {
        const ROT: [i32; 16] = [
            134_217_728,
            79_233_351,
            41_864_727,
            21_251_189,
            10_666_833,
            5_338_616,
            2_669_960,
            1_335_061,
            667_541,
            333_772,
            166_886,
            83_443,
            41_722,
            20_861,
            10_430,
            5_215,
        ];
        let mut z = ((turn as i32) & 0x3FFF) << 14;
        let mut x: i32 = 0;
        // Pre-scaled by 2^26 / K_16 (~40,752,055) so 16 CORDIC rotations land on |v| = 2^26.
        // Cardinal turns (z == 0) bypass rotation to keep axis vectors exact at +/-16,384.
        let mut y: i32 = -40_752_055;
        if z == 0 {
            y = -(1 << 26);
        } else {
            let mut i = 0;
            while i < ROT.len() {
                let a = ROT[i];
                if z >= 0 {
                    (x, y, z) = (x - (y >> i), y + (x >> i), z - a);
                } else {
                    (x, y, z) = (x + (y >> i), y - (x >> i), z + a);
                }
                i += 1;
            }
        }
        let a = (x + 2048) >> 12;
        let b = (y + 2048) >> 12;
        let (rx, ry) = match turn >> 14 {
            0 => (a, b),
            1 => (-b, a),
            2 => (-a, -b),
            _ => (b, -a),
        };
        Self { x: rx, y: ry }
    }
}

/// Validated annular wedge specification with squared radii `inner_r2 <= x^2 + y^2 < outer_r2`
/// and half-open clockwise sweep `[start_turn, start_turn + sweep)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnnularWedge {
    pub(crate) cx: i32,
    pub(crate) cy: i32,
    pub(crate) inner_r2: u32,
    pub(crate) outer_r2: u32,
    pub(crate) start_turn: u16,
    pub(crate) sweep: u32,
}

impl AnnularWedge {
    /// Constructs a validated annular wedge from squared radii.
    ///
    /// Returns `None` if `inner_r2 >= outer_r2`, `outer_r2 > MAX_WEDGE_RADIUS_SQ`,
    /// `sweep == 0` (empty sweep), or `sweep > FULL_TURN`.
    pub const fn new(
        cx: i32,
        cy: i32,
        inner_r2: u32,
        outer_r2: u32,
        start_turn: u16,
        sweep: u32,
    ) -> Option<Self> {
        if inner_r2 >= outer_r2
            || outer_r2 > MAX_WEDGE_RADIUS_SQ
            || sweep == 0
            || sweep > FULL_TURN
        {
            return None;
        }
        Some(Self {
            cx,
            cy,
            inner_r2,
            outer_r2,
            start_turn,
            sweep,
        })
    }

    /// Constructs a validated annular wedge from linear pixel radii (`inner_r < outer_r <= 255`).
    pub const fn from_radii(
        cx: i32,
        cy: i32,
        inner_r: u16,
        outer_r: u16,
        start_turn: u16,
        sweep: u32,
    ) -> Option<Self> {
        let inner_r2 = (inner_r as u32) * (inner_r as u32);
        let outer_r2 = (outer_r as u32) * (outer_r as u32);
        Self::new(cx, cy, inner_r2, outer_r2, start_turn, sweep)
    }
}

/// Exact integer square root for `0 <= v <= 65,535` (8 iterations suffice for radius <= 255).
#[inline]
fn isqrt_u16(v: i32) -> i32 {
    let mut r = 0;
    let mut bit = 128;
    while bit > 0 {
        let t = r | bit;
        if t * t <= v {
            r = t;
        }
        bit >>= 1;
    }
    r
}

/// Restricts integer interval `[lo, hi]` to `a * x >= b` using positive divisors throughout.
#[inline]
fn restrict_half_plane(a: i32, b: i32, lo: &mut i32, hi: &mut i32) {
    if a > 0 {
        *lo = (*lo).max(-(-b).div_euclid(a));
    } else if a < 0 {
        *hi = (*hi).min((-b).div_euclid(-a));
    } else if b > 0 {
        *hi = *lo - 1;
    }
}

impl<'a> UiCanvas<'a> {
    /// Deposits black ink over clipped horizontal span `[x0, x1)` on row `y` using
    /// panel-aligned 8x8 phase `(x & 7, y & 7)`. Paper bits in the pattern are left untouched.
    pub fn span(&mut self, y: i32, x0: i32, x1: i32, pattern: &Pattern) {
        if !self.has_frame() {
            return;
        }
        let clip = self.clip_rect();
        if y < clip.top || y >= clip.bottom {
            return;
        }
        let left = x0.max(clip.left);
        let right = x1.min(clip.right);
        if left >= right {
            return;
        }
        let row_mask = pattern.row(y);
        if row_mask == 0 {
            return;
        }
        for x in left..right {
            if (row_mask & (0x80u8 >> (x & 7))) != 0 {
                self.pixel(x, y, true);
            }
        }
    }

    /// Draws an endpoint-inclusive Bresenham line from `(x0, y0)` to `(x1, y1)` with a
    /// bounded square brush (`0` draws nothing; values above [`MAX_LINE_BRUSH`] clamp).
    ///
    /// Endpoints outside `[-MAX_LINE_COORD, MAX_LINE_COORD]` are ignored cleanly so
    /// 32-bit Bresenham arithmetic and brush placement never overflow or panic.
    pub fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, brush: u8, black: bool) {
        let clip = self.clip_rect();
        if brush == 0 || !self.has_frame() || clip.left >= clip.right || clip.top >= clip.bottom {
            return;
        }
        let bound = -MAX_LINE_COORD..=MAX_LINE_COORD;
        if !bound.contains(&x0)
            || !bound.contains(&y0)
            || !bound.contains(&x1)
            || !bound.contains(&y1)
        {
            return;
        }
        let w = i32::from(brush.min(MAX_LINE_BRUSH));
        let half = w / 2;
        let tail = w - 1 - half;
        if x0.max(x1) < clip.left - tail
            || x0.min(x1) > clip.right - 1 + half
            || y0.max(y1) < clip.top - tail
            || y0.min(y1) > clip.bottom - 1 + half
        {
            return;
        }

        let dx = (x1 - x0).abs();
        let dy = -(y1 - y0).abs();
        let sx = (x1 - x0).signum();
        let sy = (y1 - y0).signum();
        let mut error = dx + dy;
        let (mut x, mut y) = (x0, y0);
        loop {
            self.rect(x - half, y - half, w, w, black);
            if x == x1 && y == y1 {
                break;
            }
            let e2 = 2 * error;
            if e2 >= dy {
                error += dy;
                x += sx;
            }
            if e2 <= dx {
                error += dx;
                y += sy;
            }
        }
    }

    /// Scan-converts an [`AnnularWedge`] with an optional 8x8 [`Pattern`] (`None` = [`SOLID`]).
    ///
    /// Sweeps larger than `MAX_CONVEX_SWEEP` (including exact half-turns and >180-degree arcs)
    /// are split into disjoint half-open convex sub-wedges reusing shared boundary rays so
    /// adjacent sectors partition any annulus (`inner_r2 > 0`) without gaps or overlaps.
    /// When `inner_r2 == 0`, partial wedges (`sweep < FULL_TURN`) exclude the center pixel
    /// `(cx, cy)` because its angle is undefined; a single `FULL_TURN` disk includes `(cx, cy)`.
    pub fn annular_wedge(&mut self, wedge: AnnularWedge, pattern: Option<&Pattern>) {
        let clip = self.clip_rect();
        if !self.has_frame() || clip.left >= clip.right || clip.top >= clip.bottom {
            return;
        }
        let ro = isqrt_u16((wedge.outer_r2 - 1) as i32);
        // Reject off-screen wedges before scan conversion so cx/cy +/- ro stay safely within i32.
        if wedge.cx < clip.left - ro
            || wedge.cx >= clip.right + ro
            || wedge.cy < clip.top - ro
            || wedge.cy >= clip.bottom + ro
        {
            return;
        }
        let pattern = pattern.unwrap_or(&SOLID);
        if wedge.sweep == FULL_TURN {
            self.draw_full_annulus(wedge, ro, pattern);
            return;
        }

        let mut turn = wedge.start_turn;
        let mut rem = wedge.sweep;
        let mut s = Ray::from_turn(turn);
        while rem > 0 {
            let step = if rem > MAX_CONVEX_SWEEP {
                (rem / 2).min(MAX_CONVEX_SWEEP)
            } else {
                rem
            };
            turn = turn.wrapping_add(step as u16);
            let t = Ray::from_turn(turn);
            self.draw_convex_wedge(wedge, ro, s, t, pattern);
            s = t;
            rem -= step;
        }
    }

    fn draw_full_annulus(&mut self, wedge: AnnularWedge, ro: i32, pattern: &Pattern) {
        let clip = self.clip_rect();
        let y_lo = (clip.top - wedge.cy).max(-ro);
        let y_hi = (clip.bottom - 1 - wedge.cy).min(ro);
        let outer_lim = (wedge.outer_r2 - 1) as i32;
        let inner_lim = wedge.inner_r2 as i32 - 1;

        for y in y_lo..=y_hi {
            let y2 = y * y;
            let dx = isqrt_u16(outer_lim - y2);
            self.emit_annulus_row(wedge.cx, wedge.cy + y, -dx, dx, inner_lim - y2, pattern);
        }
    }

    fn draw_convex_wedge(&mut self, wedge: AnnularWedge, ro: i32, s: Ray, t: Ray, pattern: &Pattern) {
        let clip = self.clip_rect();
        let ri = isqrt_u16(wedge.inner_r2 as i32);
        let small = s.y.min(t.y);
        let big = s.y.max(t.y);
        // Bound candidate rows to endpoint projections and vertical extrema with 2 px rounding allowance.
        let arc_lo = if s.x <= 0 && t.x > 0 {
            -ro
        } else {
            (((small * if small < 0 { ro } else { ri }) >> 14) - 2).max(-ro)
        };
        let arc_hi = if s.x >= 0 && t.x < 0 {
            ro
        } else {
            (((big * if big > 0 { ro } else { ri }) >> 14) + 2).min(ro)
        };
        let y_lo = (clip.top - wedge.cy).max(arc_lo);
        let y_hi = (clip.bottom - 1 - wedge.cy).min(arc_hi);
        let outer_lim = (wedge.outer_r2 - 1) as i32;
        let inner_lim = wedge.inner_r2 as i32 - 1;

        for y in y_lo..=y_hi {
            let (mut lo, mut hi) = (-ro, ro);
            restrict_half_plane(-s.y, -s.x * y, &mut lo, &mut hi);
            restrict_half_plane(t.y, 1 + t.x * y, &mut lo, &mut hi);
            if lo > hi {
                continue;
            }
            let y2 = y * y;
            let dx = isqrt_u16(outer_lim - y2);
            lo = lo.max(-dx);
            hi = hi.min(dx);
            if lo > hi {
                continue;
            }
            self.emit_annulus_row(wedge.cx, wedge.cy + y, lo, hi, inner_lim - y2, pattern);
        }
    }

    /// Emits up to two horizontal spans on screen row `py` for relative x interval
    /// `[lo, hi]` minus the central hole `x^2 <= hole`.
    fn emit_annulus_row(
        &mut self,
        cx: i32,
        py: i32,
        lo: i32,
        hi: i32,
        hole: i32,
        pattern: &Pattern,
    ) {
        if hole < 0 {
            self.span(py, cx + lo, cx + hi + 1, pattern);
        } else {
            let d = isqrt_u16(hole);
            if lo < -d {
                self.span(py, cx + lo, cx + hi.min(-d - 1) + 1, pattern);
            }
            if hi > d {
                self.span(py, cx + lo.max(d + 1), cx + hi + 1, pattern);
            }
        }
    }
}
