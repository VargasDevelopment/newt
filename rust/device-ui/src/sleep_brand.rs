// SPDX-License-Identifier: MIT
use super::{UiCanvas, kSleepBrand, kSleepBrandMaskRuns, MASK_FIRST};

/// The bitmap centres its letters without the full stop. The word is drawn
/// this far left, from this blank row down, so that the letters and the stop
/// together centre under the mascot.
const WORD_LEFT: i32 = 16;
const WORD_TOP: i32 = 308;
/// The wordmark's full stop: the master circle (crop centre 661.6,159.45,
/// diameter 47.1) at the scale and offset that fit the stamp's letters to the
/// crop's (0.4746; 2.85, 312.04), WORD_LEFT with them. Centre on a pixel
/// corner, diameter in pixels; the halo is the mask's 3 px.
const STOP_X: i32 = 317 - WORD_LEFT;
const STOP_Y: i32 = 388;
const STOP: i32 = 22;
const STOP_HALO: i32 = 3;
/// The top row of the stop's halo, in stamp coordinates: landscape's side
/// slips end above it.
pub(super) const STOP_TOP: i32 = STOP_Y - STOP / 2 - STOP_HALO;

/// The existing approved masked brand, borrowed for one synchronous paint.
/// Asset ownership and pixel/selector policy stay shared with Sleep.
pub fn draw_brand_stamp(c: &mut UiCanvas<'_>, left: i32, top: i32, selector: bool) {
        let mut run = 0;
        let mut remaining = kSleepBrandMaskRuns[0];
        let mut opaque = MASK_FIRST;
        for y in 0..416 {
            let left = if y < WORD_TOP { left } else { left - WORD_LEFT };
            for x in 0..304 {
                let index = (y * 304 + x) as usize;
                if remaining == 0 {
                    run += 1;
                    remaining = kSleepBrandMaskRuns[run];
                    opaque = !opaque;
                }
                remaining -= 1;
                if opaque {
                    let black = kSleepBrand[index / 8] & (0x80 >> (index & 7)) != 0;
                    c.pixel(left + x, top + y, black != selector);
                }
            }
        }
        // Drawn, not stored: a disc and its halo cost less than a wider bitmap.
        let r = STOP / 2 + STOP_HALO;
        for y in -r..r {
            for x in -r..r {
                let d = (2 * x + 1) * (2 * x + 1) + (2 * y + 1) * (2 * y + 1);
                if d <= 4 * r * r {
                    c.pixel(left + STOP_X + x, top + STOP_Y + y, (d <= STOP * STOP) != selector);
                }
            }
        }
}
