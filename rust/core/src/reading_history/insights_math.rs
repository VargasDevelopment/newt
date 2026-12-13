// SPDX-License-Identifier: MIT
//! Exact integer cross-product and half-up percentage arithmetic for Insights (`FINAL-STATS-UX-SPEC` §5).
//!
//! Zero floating point, zero 128-bit division, and shared `#[inline(never)]` 96-bit
//! cross-product helpers used by every ratio and share rule.
#![forbid(unsafe_code)]

pub(super) fn add_checked(dst: &mut u32, val: u32, overflow: &mut bool) {
    match dst.checked_add(val) {
        Some(sum) => *dst = sum,
        None => {
            *dst = u32::MAX;
            *overflow = true;
        }
    }
}

/// Exact `a * b` (`64 x 32 -> 96` bit, overflow-free by construction).
#[inline(never)]
fn mul_u64_u32(a: u64, b: u32) -> u128 {
    u128::from(a) * u128::from(b)
}

/// Exact `a * b >= c * d` (`64 x 32 -> 96` bit, overflow-free by construction).
#[inline(never)]
fn mul_cmp(a: u64, b: u32, c: u64, d: u32) -> bool {
    mul_u64_u32(a, b) >= mul_u64_u32(c, d)
}

/// Exact test `(hi_n / hi_d) / (lo_n / lo_d) >= num / den`, fail-closed on zero.
#[inline(never)]
pub(super) fn frac_ratio_ge(
    hi_n: u32, hi_d: u32, lo_n: u32, lo_d: u32, num: u32, den: u32,
) -> bool {
    if hi_d == 0 || lo_n == 0 || lo_d == 0 || den == 0 {
        return false;
    }
    mul_cmp(u64::from(hi_n) * u64::from(lo_d), den, u64::from(lo_n) * u64::from(hi_d), num)
}

/// Effect band (`0`, `15`, `25`, `35`) for ratio `(hi_n / hi_d) / (lo_n / lo_d)`.
#[inline(never)]
pub(crate) fn ratio_band(hi_n: u32, hi_d: u32, lo_n: u32, lo_d: u32) -> u8 {
    for (num, den, pts) in [(5u32, 2u32, 35u8), (7, 4, 25), (7, 5, 15)] {
        if frac_ratio_ge(hi_n, hi_d, lo_n, lo_d, num, den) {
            return pts;
        }
    }
    0
}

/// Compare a measured share to each threshold plus the calendar adjustment.
/// In twentieths, n/d - shift/days >= k/20 exactly when
/// n * (20 * days) >= d * (k * days + 20 * shift).
/// Calendar factors are at most 366², so each multiplier fits in u32.
#[inline(never)]
fn share_band(n: u64, d: u64, days: u32, shift: u32) -> u8 {
    if d == 0 || days == 0 { return 0; }
    for (k, points) in [(8, 35), (5, 25), (3, 15)] {
        if mul_cmp(n, 20 * days, d, k * days + 20 * shift) { return points; }
    }
    0
}

pub(crate) fn share_band_u64(diff: u64, denom: u64) -> u8 {
    share_band(diff, denom, 1, 0)
}

/// Signed share difference `x/u - y/v`: returns `(effect_band, x/u >= y/v)`.
#[inline(never)]
pub(super) fn share_diff_band(x: u32, u: u32, y: u32, v: u32) -> (u8, bool) {
    if u == 0 || v == 0 {
        return (0, false);
    }
    let a = u64::from(x) * u64::from(v);
    let b = u64::from(y) * u64::from(u);
    (share_band_u64(a.abs_diff(b), u64::from(u) * u64::from(v)), a >= b)
}

/// Exact test `|hi_n/hi_d - lo_n/lo_d| >= min_num / min_den` (with `hi >= lo`).
#[inline(never)]
pub(crate) fn frac_diff_ge(
    hi_n: u32, hi_d: u32, lo_n: u32, lo_d: u32, min_num: u32, min_den: u32,
) -> bool {
    if hi_d == 0 || lo_d == 0 || min_den == 0 {
        return false;
    }
    let a = u64::from(hi_n) * u64::from(lo_d);
    let b = u64::from(lo_n) * u64::from(hi_d);
    a >= b && mul_cmp(a - b, min_den, u64::from(hi_d) * u64::from(lo_d), min_num)
}

/// S2 uses the smaller of raw and calendar-adjusted effects. A calendar
/// change against the observed direction cannot increase that smaller band.
#[inline(never)]
pub(super) fn weekend_band(
    a: (u32, u32, u16, u16),
    b: (u32, u32, u16, u16),
) -> (u8, bool) {
    let ((wa, ta, ja, da), (wb, tb, jb, db)) = (a, b);
    let x = u64::from(wb) * u64::from(ta);
    let y = u64::from(wa) * u64::from(tb);
    let ca = u32::from(ja) * u32::from(db);
    let cb = u32::from(jb) * u32::from(da);
    let shift = if x >= y { cb.saturating_sub(ca) } else { ca.saturating_sub(cb) };
    let points = share_band(x.abs_diff(y), u64::from(ta) * u64::from(tb),
        u32::from(da) * u32::from(db), shift);
    (points, x >= y)
}

/// Half-up rounded whole percentage `0..=100` plus exactness flag. Pure `u64` (zero `u128` division).
#[inline(never)]
pub(crate) fn round_pct_half_up(num: u32, den: u32) -> Option<(u8, bool)> {
    if den == 0 || num > den {
        return None;
    }
    // A u32 percentage numerator fits in u64 even after scaling.
    let (n, d) = (u64::from(num) * 100, u64::from(den));
    let pct = (n + d / 2) / d;
    Some((pct as u8, pct * d == n))
}

#[test]
fn calendar_adjustment_preserves_exact_share_thresholds_in_both_directions() {
    for (amount, points) in [(199, 0), (200, 15), (299, 15), (300, 25), (449, 25), (450, 35)] {
        let a = (100, 1000, 5, 20);
        let b = (100 + amount, 1000, 6, 20);
        assert_eq!(weekend_band(a, b), (points, true));
        assert_eq!(weekend_band(b, a), (points, false));
    }
}
