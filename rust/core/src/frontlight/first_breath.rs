// SPDX-License-Identifier: MIT
//! First Breath: two warm frontlight breaths as a fresh A4's welcome appears.
//!
//! A gentle rise and fall, then a fuller swell that settles to dark. Codes are
//! the warm bank's LM3630A codes, whose current is exponential in the code, so
//! an ease that is smooth in codes looks smooth to the eye.
#![forbid(unsafe_code)]

/// The breath advances at most once per frame (about 33 Hz).
pub const FRAME_MS: u32 = 30;

/// The driver's lowest lit code; lower nonzero codes leave a bank dark.
pub const MINIMUM_CODE: u8 = 4;

/// Each segment eases from the previous segment's code to its own, starting
/// dark. Breath 1 exhales to the faintest lit code, so the chip stays powered
/// between breaths; breath 2 settles fully dark.
const SEGMENTS: [(u32, u8); 4] = [
    (800, 104),         // Breath 1 rises.
    (800, MINIMUM_CODE), // Breath 1 falls.
    (1000, 152),        // Breath 2 swells.
    (1100, 0),          // Breath 2 settles dark.
];

pub const DURATION_MS: u32 = {
    let mut total = 0;
    let mut i = 0;
    while i < SEGMENTS.len() {
        total += SEGMENTS[i].0;
        i += 1;
    }
    total
};

/// The warm code `elapsed` ms into the breath; None once it has ended.
pub fn warm(elapsed: u32) -> Option<u8> {
    let mut start = 0;
    let mut from = 0;
    for (duration, to) in SEGMENTS {
        if elapsed < start + duration {
            return Some(ease(from, to, elapsed - start, duration));
        }
        start += duration;
        from = to;
    }
    None
}

// Half cosine via sin²(πt/2d), with Bhaskara's sine approximation
// sin(πt/2d) ≈ 4x / (5d² − x), x = t(2d − t). Integer only; every
// intermediate fits u64 for d up to 10 s.
fn ease(from: u8, to: u8, t: u32, d: u32) -> u8 {
    let (t, d) = (u64::from(t), u64::from(d));
    let x = t * (2 * d - t);
    let sine = (4 * x * 65536) / (5 * d * d - x);
    let weight = sine * sine;
    let code = (u64::from(from) * ((1 << 32) - weight) + u64::from(to) * weight + (1 << 31)) >> 32;
    match code as u8 {
        0 => 0,
        code => code.max(MINIMUM_CODE),
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    #[test]
    fn two_breaths_reach_their_peaks_and_end_dark() {
        assert_eq!(DURATION_MS, 3700);
        for (at, code) in [(0, 0), (800, 104), (1600, MINIMUM_CODE), (2600, 152), (3699, 0)] {
            assert_eq!(warm(at), Some(code), "at {at} ms");
        }
        assert_eq!(warm(DURATION_MS), None);
        assert_eq!(warm(u32::MAX), None);
    }

    #[test]
    fn each_segment_is_monotone_and_never_below_the_driver_floor() {
        let mut start = 0;
        let mut from = 0;
        for (duration, to) in SEGMENTS {
            let mut previous = from;
            for t in start..start + duration {
                let code = warm(t).unwrap();
                assert!(code == 0 || code >= MINIMUM_CODE, "code {code} at {t} ms");
                assert!(if to >= from { code >= previous } else { code <= previous }, "at {t} ms");
                previous = code;
            }
            start += duration;
            from = to;
        }
    }

    #[test]
    fn frames_change_gently() {
        // At the frame cadence no step exceeds a few percent of the swell.
        let frames: std::vec::Vec<u8> = (0..DURATION_MS).step_by(FRAME_MS as usize).map(|t| warm(t).unwrap()).collect();
        let steepest = frames.windows(2).map(|pair| pair[0].abs_diff(pair[1])).max().unwrap();
        assert!(steepest <= 8, "steepest frame step {steepest}");
    }
}
