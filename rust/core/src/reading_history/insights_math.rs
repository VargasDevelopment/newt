// SPDX-License-Identifier: MIT
//! Exact integer cross-product and half-up percentage arithmetic for Insights (`FINAL-STATS-UX-SPEC` §5).
//!
//! Zero floating point, zero 128-bit division, and shared `#[inline(never)]` 96-bit
//! cross-product helpers used by every ratio and share rule.
#![forbid(unsafe_code)]

#[inline(never)]
pub(super) fn gcd_u32(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

#[inline]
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

#[inline(never)]
fn mul_u128_small(mut a: u128, mut m: u8) -> u128 {
    let mut acc = 0u128;
    while m != 0 {
        if (m & 1) != 0 { acc += a; }
        a <<= 1;
        m >>= 1;
    }
    acc
}

/// Effect band (`0`, `15`, `25`, `35`) for non-negative share difference `diff / denom`
/// where `diff, denom < 2^120` (so `* 20` never overflows `u128`).
/// Exact reduced thresholds: `2/5` (40%), `1/4` (25%), `3/20` (15%).
#[inline(never)]
fn share_band_u128(diff: u128, denom: u128) -> u8 {
    if denom == 0 || diff == 0 {
        return 0;
    }
    for (mul_diff, mul_den, pts) in [(5u8, 2u8, 35u8), (4, 1, 25), (20, 3, 15)] {
        if mul_u128_small(diff, mul_diff) >= mul_u128_small(denom, mul_den) {
            return pts;
        }
    }
    0
}

/// Effect band (`0`, `15`, `25`, `35`) for `u64` share difference `diff / denom`.
#[inline(never)]
pub(crate) fn share_band_u64(diff: u64, denom: u64) -> u8 {
    share_band_u128(u128::from(diff), u128::from(denom))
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
pub(super) fn frac_diff_ge(
    hi_n: u32, hi_d: u32, lo_n: u32, lo_d: u32, min_num: u32, min_den: u32,
) -> bool {
    if hi_d == 0 || lo_d == 0 || min_den == 0 {
        return false;
    }
    let a = u64::from(hi_n) * u64::from(lo_d);
    let b = u64::from(lo_n) * u64::from(hi_d);
    a >= b && mul_cmp(a - b, min_den, u64::from(hi_d) * u64::from(lo_d), min_num)
}

/// Calendar-adjusted weekend share shift for S2: `(wb/tb - wa/ta) - (jb/db - ja/da)`.
/// Returns effect band (`0`, `15`, `25`, `35`) only if non-zero and same sign as `want_pos`.
///
/// Bound proof: `raw_abs, raw_den < 2^64` and `cal_abs, cal_den <= 366^2 < 2^18`, so
/// `t1, t2, denom < 2^82` and `diff < 2^83 << 2^120` (overflow-free by construction).
#[inline(never)]
pub(super) fn s2_adjusted_band(
    a: (u32, u32, u16, u16),
    b: (u32, u32, u16, u16),
    want_pos: bool,
) -> u8 {
    let ((wa, ta, ja, da), (wb, tb, jb, db)) = (a, b);
    if ta == 0 || tb == 0 || da == 0 || db == 0 {
        return 0;
    }
    let (r1, r2) = (u64::from(wb) * u64::from(ta), u64::from(wa) * u64::from(tb));
    let (raw_pos, raw_abs, raw_den) = (r1 >= r2, r1.abs_diff(r2), u64::from(tb) * u64::from(ta));
    let (c1, c2) = (u32::from(jb) * u32::from(da), u32::from(ja) * u32::from(db));
    let (cal_pos, cal_abs, cal_den) = (c1 >= c2, c1.abs_diff(c2), u32::from(db) * u32::from(da));
    let t1 = mul_u64_u32(raw_abs, cal_den);
    let t2 = mul_u64_u32(raw_den, cal_abs);
    let (adj_pos, diff) = if raw_pos == cal_pos {
        (if t1 >= t2 { raw_pos } else { !raw_pos }, t1.abs_diff(t2))
    } else {
        (raw_pos, t1 + t2)
    };
    if diff == 0 || adj_pos != want_pos {
        return 0;
    }
    share_band_u128(diff, mul_u64_u32(raw_den, cal_den))
}

/// Half-up rounded whole percentage `0..=100` plus exactness flag. Pure `u64` (zero `u128` division).
#[inline(never)]
pub(crate) fn round_pct_half_up(num: u32, den: u32) -> Option<(u8, bool)> {
    if den == 0 || num > den {
        return None;
    }
    let g = gcd_u32(num, den);
    let (n, d) = (u64::from(num / g), u64::from(den / g));
    let exact = (n * 100) % d == 0;
    let pct = (n * 200 + d) / (d * 2);
    Some((pct.min(100) as u8, exact))
}
