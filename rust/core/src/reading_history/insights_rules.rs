// SPDX-License-Identifier: MIT
//! Compact evaluation of the 15 library-record Insights rules (`FINAL-STATS-UX-SPEC` §5).
//! Split into `evaluate_month` (9 rules, linked in Phase 2A) and `evaluate_year` (6 rules).
#![forbid(unsafe_code)]

use super::{
    CandList, InsightCandidate, InsightCode, InsightScope, InsightsReducer, MonthInsights,
    PeriodLabel, QuarterStats, WindowStats,
    math::{frac_diff_ge, frac_ratio_ge, ratio_band, round_pct_half_up, s2_adjusted_band, share_diff_band},
};

#[inline]
const fn p5(cond: bool) -> u8 { if cond { 5 } else { 0 } }

#[inline(never)]
fn ab_ready(r: &MonthInsights, bucket_mode: bool) -> bool {
    if bucket_mode && !r.plan.whole_months { return false; }
    if r.plan.a_range.is_none() || r.plan.b_range.is_none() { return false; }
    let multi = r.plan.multi_month_ab;
    r.a.base_supported(multi) && r.b.base_supported(multi)
        && if bucket_mode { !r.a.has_bucket_cap && !r.b.has_bucket_cap }
           else { !r.a.has_day_cap && !r.b.has_day_cap }
}

#[inline(never)]
fn p_ready(r: &MonthInsights, need_day_uncapped: bool) -> bool {
    r.plan.p_range.is_some()
        && r.p.base_supported(r.plan.full_year)
        && (!need_day_uncapped || !r.p.has_day_cap)
}

pub(super) fn evaluate_month(r: &mut MonthInsights, out: &mut CandList<'_>) {
    eval_s1(r, out);
    eval_s3(r, out);
    eval_s2(r, out);
    eval_t5(r, out);
    eval_t4(r, out);
    eval_r4(r, out);
    eval_m1(r, out);
    eval_t1(r, out);
    eval_k1(r, out);
}

pub(super) fn evaluate_year(r: &InsightsReducer, out: &mut CandList<'_>) {
    eval_s4(r, out);
    eval_t6(r, out);
    eval_t2(r, out);
    eval_t3(r, out);
    eval_m2(r, out);
    eval_k2(r, out);
}

#[inline(never)]
fn bucket_tier(v: u32, sum: u32) -> u8 {
    if u64::from(v) * 5 >= u64::from(sum) { 2 }
    else if u64::from(v) * 10 <= u64::from(sum) { 0 }
    else { 1 }
}

#[inline(never)]
fn bucket_leader(w: &WindowStats) -> Option<(usize, u32)> {
    let sum = w.bucket_sum()?;
    if sum == 0 { return None; }
    let (mut best_i, mut best_v, mut second_v, mut tied) = (0usize, 0u32, 0u32, false);
    for (i, &v) in w.buckets.iter().enumerate() {
        if v > best_v { second_v = best_v; best_v = v; best_i = i; tied = false; }
        else if v == best_v { tied = true; }
        else if v > second_v { second_v = v; }
    }
    if tied || best_v == 0 { return None; }
    let ok = u64::from(best_v) * 5 >= u64::from(sum) * 2
        && u64::from(best_v - second_v) * 10 >= u64::from(sum);
    ok.then_some((best_i, sum))
}

#[inline(never)]
fn eval_s1(r: &MonthInsights, out: &mut CandList<'_>) {
    if !ab_ready(r, true) { return; }
    let (Some((la, sum_a)), Some((lb, sum_b))) = (bucket_leader(&r.a), bucket_leader(&r.b)) else { return; };
    if la == lb { return; }
    if r.plan.multi_month_ab && (u16::from(r.a.month_leader_votes[la]) * 3 < u16::from(r.a.bucket_months) * 2
        || u16::from(r.b.month_leader_votes[lb]) * 3 < u16::from(r.b.bucket_months) * 2)
    { return; }
    let (fb, fp) = share_diff_band(r.a.buckets[la], sum_a, r.b.buckets[la], sum_b);
    let (gb, gp) = share_diff_band(r.b.buckets[lb], sum_b, r.a.buckets[lb], sum_a);
    let band = if fp && gp { fb.min(gb) } else { 0 };
    let (Some((pa, _)), Some((pb, _))) = (round_pct_half_up(r.a.buckets[la], sum_a), round_pct_half_up(r.b.buckets[lb], sum_b)) else { return; };
    if band > 0 { out.push_ab(r, InsightCode::S1, band, la as u8, lb as u8, u32::from(pa), u32::from(pb)); }
}

#[inline(never)]
fn eval_t5(r: &MonthInsights, out: &mut CandList<'_>) {
    if !ab_ready(r, true) { return; }
    let (Some(sum_a), Some(sum_b)) = (r.a.bucket_sum(), r.b.bucket_sum()) else { return; };
    if sum_a == 0 || sum_b == 0 { return; }
    let (mut cnt_a, mut cnt_b, mut max_band) = (0u8, 0u8, 0u8);
    for (&ba, &bb) in r.a.buckets.iter().zip(&r.b.buckets) {
        let (ta, tb) = (bucket_tier(ba, sum_a), bucket_tier(bb, sum_b));
        cnt_a += u8::from(ta == 2);
        cnt_b += u8::from(tb == 2);
        if (ta == 2) != (tb == 2) {
            if (ta == 2 && tb != 0) || (tb == 2 && ta != 0) { return; }
            max_band = max_band.max(share_diff_band(ba, sum_a, bb, sum_b).0);
        }
    }
    if cnt_a != cnt_b && max_band > 0 {
        out.push_ab(r, InsightCode::T5, max_band, u8::from(cnt_b > cnt_a), 0, u32::from(cnt_a), u32::from(cnt_b));
    }
}

#[inline(never)]
fn eval_t1(r: &MonthInsights, out: &mut CandList<'_>) {
    if !ab_ready(r, false) { return; }
    let (ta, da, tb, db) = (r.a.total_seconds, u32::from(r.a.covered_days), r.b.total_seconds, u32::from(r.b.covered_days));
    if ta == 0 || tb == 0 || da == 0 || db == 0 { return; }
    let b_hi = u64::from(tb) * u64::from(da) >= u64::from(ta) * u64::from(db);
    let (ht, hd, lt, ld) = if b_hi { (tb, db, ta, da) } else { (ta, da, tb, db) };
    let band = ratio_band(ht, hd, lt, ld);
    if band == 0 || !frac_diff_ge(ht, hd, lt, ld, 3600, 28) { return; }
    let (ra, rb) = (ta / da, tb / db);
    if ra / 60 != rb / 60 && (rb / 60 > ra / 60) == b_hi {
        out.push_ab(r, InsightCode::T1, band, u8::from(b_hi), 0, ra, rb);
    }
}

#[inline(never)]
fn eval_s3(r: &MonthInsights, out: &mut CandList<'_>) {
    if !ab_ready(r, false) { return; }
    let (qa, da, ua) = (u32::from(r.a.qual_days), u32::from(r.a.covered_days), r.a.qual_seconds);
    let (qb, db, ub) = (u32::from(r.b.qual_days), u32::from(r.b.covered_days), r.b.qual_seconds);
    if qa == 0 || qb == 0 || ua == 0 || ub == 0 { return; }
    let (f_band, f_rose) = share_diff_band(qb, db, qa, da);
    let (lhs, rhs) = (u64::from(ub) * u64::from(qa), u64::from(ua) * u64::from(qb));
    let m_rose = lhs > rhs;
    if f_band == 0 || lhs == rhs || m_rose == f_rose { return; }
    let (hu, hq, lu, lq) = if m_rose { (ub, qb, ua, qa) } else { (ua, qa, ub, qb) };
    let m_band = ratio_band(hu, hq, lu, lq);
    if m_band == 0 || !frac_diff_ge(hu, hq, lu, lq, 600, 1) { return; }
    let (ma, mb) = (ua / qa, ub / qb);
    let (Some((fa, _)), Some((fb, _))) = (round_pct_half_up(qa, da), round_pct_half_up(qb, db)) else { return; };
    if ma / 60 != mb / 60 && (mb / 60 > ma / 60) == m_rose && fa != fb && (fb > fa) == f_rose {
        out.push_ab(r, InsightCode::S3, f_band.min(m_band), u8::from(f_rose), 0, ma, mb);
    }
}

#[inline(never)]
fn eval_s2(r: &MonthInsights, out: &mut CandList<'_>) {
    if !ab_ready(r, false) || r.a.weekend_qual_days < 3 || r.a.weekday_qual_days < 3
        || r.b.weekend_qual_days < 3 || r.b.weekday_qual_days < 3
    { return; }
    let (raw_band, raw_pos) = share_diff_band(r.b.weekend_seconds, r.b.total_seconds, r.a.weekend_seconds, r.a.total_seconds);
    if raw_band == 0 { return; }
    let adj_band = s2_adjusted_band(
        (r.a.weekend_seconds, r.a.total_seconds, r.a.weekend_days, r.a.covered_days),
        (r.b.weekend_seconds, r.b.total_seconds, r.b.weekend_days, r.b.covered_days),
        raw_pos,
    );
    let (Some((pa, ea)), Some((pb, eb))) = (
        round_pct_half_up(r.a.weekend_seconds, r.a.total_seconds),
        round_pct_half_up(r.b.weekend_seconds, r.b.total_seconds),
    ) else { return; };
    if adj_band > 0 && pa != pb && (pb > pa) == raw_pos {
        out.push_ab(r, InsightCode::S2, raw_band.min(adj_band), u8::from(raw_pos), (u8::from(ea) << 1) | u8::from(eb), u32::from(pa), u32::from(pb));
    }
}

#[inline(never)]
fn eval_t4(r: &MonthInsights, out: &mut CandList<'_>) {
    if !p_ready(r, true) || r.p.weekend_qual_days < 6 || r.p.distinct_wknd_weeks < 3 { return; }
    let (band, pos) = share_diff_band(r.p.weekend_seconds, r.p.total_seconds, u32::from(r.p.weekend_days), u32::from(r.p.covered_days));
    let (Some((pw, exact)), Some((pj, _))) = (
        round_pct_half_up(r.p.weekend_seconds, r.p.total_seconds),
        round_pct_half_up(u32::from(r.p.weekend_days), u32::from(r.p.covered_days)),
    ) else { return; };
    if pos && band > 0 && pw > pj
        && (r.p.weekend_seconds == r.p.total_seconds
            || r.p.weekend_seconds / 60 != r.p.total_seconds / 60)
    {
        out.push_p(r, InsightCode::T4, band, r.p.qual_days >= 16, u8::from(exact), pw, r.p.weekend_seconds, r.p.total_seconds);
    }
}

#[inline(never)]
fn eval_k1(r: &MonthInsights, out: &mut CandList<'_>) {
    if !p_ready(r, false) || !r.plan.k1_possible || r.k1_covered_days != 28 { return; }
    let (mut lo, mut hi, mut sum) = (u8::MAX, 0u8, 0u16);
    for &w in &r.k1_week_qual {
        if w == 0 { return; }
        lo = lo.min(w); hi = hi.max(w); sum += u16::from(w);
    }
    let range = hi - lo;
    if range <= 1 {
        out.push_p(r, InsightCode::K1, if range == 0 { 25 } else { 15 }, sum >= 16, range, lo, u32::from(lo), u32::from(hi));
    }
}

#[inline(never)]
fn eval_r4(r: &mut MonthInsights, out: &mut CandList<'_>) {
    if !r.plan.closed_p || !r.plan.single_month_p || r.month_qual_len < 12 || !p_ready(r, true) { return; }
    let n = usize::from(r.month_qual_len);
    for i in 1..n {
        let key = r.month_qual_secs[i];
        let mut j = i;
        while j > 0 && r.month_qual_secs[j - 1] > key { r.month_qual_secs[j] = r.month_qual_secs[j - 1]; j -= 1; }
        r.month_qual_secs[j] = key;
    }
    let med2 = if n % 2 == 1 { u32::from(r.month_qual_secs[n / 2]) * 2 }
        else { u32::from(r.month_qual_secs[n / 2 - 1]) + u32::from(r.month_qual_secs[n / 2]) };
    if med2 == 0 { return; }
    let long_count = r.month_qual_secs[..n].iter().filter(|&&s| u32::from(s) * 4 >= med2 * 5).count() as u8;
    let max_s = u32::from(r.month_qual_secs[n - 1]);
    if (long_count != 1 && long_count != 2) || max_s * 2 < med2 + 7200 { return; }
    let reached = if long_count == 2 { u32::from(r.month_qual_secs[n - 2]) } else { max_s };
    if reached / 60 > med2 / 120 {
        out.push_p(r, InsightCode::R4, 35, r.p.qual_days >= 16, long_count, 0, med2 / 2, reached);
    }
}

#[inline(never)]
fn eval_m1(r: &MonthInsights, out: &mut CandList<'_>) {
    if !r.plan.closed_p || (r.plan.scope == InsightScope::AllTime && (r.p_partial_initial || r.p_gap_seen))
        || !p_ready(r, true) || r.p.qual_days < 12 || r.max1_tied || r.max2_sec == 0
    { return; }
    let band = ratio_band(r.max1_sec, 1, r.max2_sec, 1);
    if band > 0 && r.max1_sec >= r.max2_sec.saturating_add(1800) && r.max1_sec / 60 > r.max2_sec / 60 {
        out.push_p(r, InsightCode::M1, band, r.p.qual_days >= 16, 0, 0, u32::from(r.max1_day), r.max1_sec);
    }
}

// ---------- Year and All-time rules (shared by Phase 2B Compare & Phase 3A Retrospectives) ----------

fn eval_quarters_t3(qs: &[QuarterStats; 4]) -> Option<(usize, bool, u8, bool, u32)> {
    let (mut sum, mut all_ge16) = (0u32, true);
    let (mut hi_i, mut hi_v, mut hi_2, mut hi_tied) = (0usize, 0u32, 0u32, false);
    let (mut lo_i, mut lo_v, mut lo_2, mut lo_tied) = (0usize, u32::MAX, u32::MAX, false);
    for (i, q) in qs.iter().enumerate() {
        if !q.supported() || q.has_bucket_cap || q.bucket_seconds == 0 { return None; }
        let v = q.bucket_seconds;
        sum = sum.checked_add(v)?;
        all_ge16 &= q.qual_days >= 16;
        if v > hi_v { hi_2 = hi_v; hi_v = v; hi_i = i; hi_tied = false; }
        else if v == hi_v { hi_tied = true; } else if v > hi_2 { hi_2 = v; }
        if v < lo_v { lo_2 = lo_v; lo_v = v; lo_i = i; lo_tied = false; }
        else if v == lo_v { lo_tied = true; } else if v < lo_2 { lo_2 = v; }
    }
    if !hi_tied && hi_2 > 0 {
        let band = ratio_band(hi_v, 1, sum - hi_v, 3);
        if band > 0 && frac_ratio_ge(hi_v, 1, hi_2, 1, 23, 20) && hi_v / 60 > hi_2 / 60 {
            return Some((hi_i, true, band, all_ge16, sum));
        }
    }
    if !lo_tied && lo_v > 0 && lo_2 < u32::MAX {
        let band = ratio_band(sum - lo_v, 3, lo_v, 1);
        if band > 0 && frac_ratio_ge(lo_2, 1, lo_v, 1, 23, 20) && lo_2 / 60 > lo_v / 60 {
            return Some((lo_i, false, band, all_ge16, sum));
        }
    }
    None
}

fn eval_t3(r: &InsightsReducer, out: &mut CandList<'_>) {
    if !r.base.plan.full_year { return; }
    let (Some(p), Some((qi, is_high, band, all_ge16, total))) = (r.base.plan.p_range, eval_quarters_t3(&r.quarters_b)) else { return; };
    out.push(InsightCandidate {
        code: InsightCode::T3, score: 40 + band + p5(all_ge16), start_day: p.start, end_day: p.end,
        flag: u8::from(is_high), aux: qi as u8, val_a: r.quarters_b[qi].bucket_seconds, val_b: total,
        label_a: PeriodLabel::Quarter(r.base.plan.focal_year, qi as u8), label_b: r.base.plan.label_p,
    });
}

fn eval_t6(r: &InsightsReducer, out: &mut CandList<'_>) {
    if r.base.plan.scope != InsightScope::AllTime || r.base.plan.a_year == 0 || r.base.plan.b_year == 0 { return; }
    let (Some(a), Some(b)) = (r.base.plan.a_range, r.base.plan.b_range) else { return; };
    let (Some((qa, hi_a, ba, g_a, _)), Some((qb, hi_b, bb, g_b, _))) = (eval_quarters_t3(&r.quarters_a), eval_quarters_t3(&r.quarters_b)) else { return; };
    if hi_a && hi_b && qa == qb {
        out.push(InsightCandidate {
            code: InsightCode::T6, score: 40 + ba.min(bb) + p5(g_a && g_b), start_day: a.start, end_day: b.end,
            flag: qa as u8, aux: 0, val_a: r.quarters_a[qa].bucket_seconds, val_b: r.quarters_b[qb].bucket_seconds,
            label_a: r.base.plan.label_a, label_b: r.base.plan.label_b,
        });
    }
}

fn eval_t2(r: &InsightsReducer, out: &mut CandList<'_>) {
    if !r.base.plan.full_year { return; }
    let Some(p) = r.base.plan.p_range else { return; };
    let mut all_ge16 = true;
    for q in &r.quarters_b {
        if !q.supported() || q.has_day_cap || q.total_seconds == 0 || q.covered_days == 0 { return; }
        all_ge16 &= q.qual_days >= 16;
    }
    let step = |hi: &QuarterStats, lo: &QuarterStats, num: u32, den: u32| {
        frac_ratio_ge(hi.total_seconds, u32::from(hi.covered_days), lo.total_seconds, u32::from(lo.covered_days), num, den)
    };
    let rising = (0..3).all(|i| step(&r.quarters_b[i + 1], &r.quarters_b[i], 21, 20));
    let falling = !rising && (0..3).all(|i| step(&r.quarters_b[i], &r.quarters_b[i + 1], 20, 19));
    if !rising && !falling { return; }
    let (q0, q3) = (&r.quarters_b[0], &r.quarters_b[3]);
    let band = if rising { ratio_band(q3.total_seconds, u32::from(q3.covered_days), q0.total_seconds, u32::from(q0.covered_days)) }
        else { ratio_band(q0.total_seconds, u32::from(q0.covered_days), q3.total_seconds, u32::from(q3.covered_days)) };
    let (r0, r3) = (q0.total_seconds / u32::from(q0.covered_days), q3.total_seconds / u32::from(q3.covered_days));
    if band > 0 && r0 / 60 != r3 / 60 && (r3 / 60 > r0 / 60) == rising {
        out.push(InsightCandidate {
            code: InsightCode::T2, score: 40 + band + p5(all_ge16), start_day: p.start, end_day: p.end,
            flag: u8::from(rising), aux: 0, val_a: r0, val_b: r3,
            label_a: r.base.plan.label_p, label_b: PeriodLabel::None,
        });
    }
}

fn eval_s4(r: &InsightsReducer, out: &mut CandList<'_>) {
    if !r.base.plan.full_year || r.year_month_ok != 0x0FFF || r.year_month_bucket_cap { return; }
    let Some(p) = r.base.plan.p_range else { return; };
    let mut best: Option<InsightCandidate> = None;
    for mid in [2usize, 1usize] {
        let (ql, qm, qr) = (&r.quarters_b[mid - 1], &r.quarters_b[mid], &r.quarters_b[mid + 1]);
        if !ql.supported() || !qm.supported() || !qr.supported() || qm.bucket_seconds == 0 { continue; }
        let (tl, tm, tr) = (ql.bucket_seconds, qm.bucket_seconds, qr.bucket_seconds);
        if tl < tm.saturating_mul(2) || tr < tm.saturating_mul(2) { continue; }
        let (omax, omin) = if tl >= tr { (tl, tr) } else { (tr, tl) };
        let base_m = (mid + 1) * 3;
        if u64::from(omax) * 4 > u64::from(omin) * 5
            || !(base_m..base_m + 3).all(|m| u64::from(r.year_months[m]) * 3 > u64::from(tm))
        { continue; }
        let band = ratio_band(omin, 1, tm, 1);
        if band == 0 || tr / 60 <= tm / 60 { continue; }
        let cand = InsightCandidate {
            code: InsightCode::S4, score: 40 + band + p5(ql.qual_days >= 16 && qm.qual_days >= 16 && qr.qual_days >= 16),
            start_day: p.start, end_day: p.end, flag: mid as u8, aux: (mid + 1) as u8, val_a: tm, val_b: tr,
            label_a: PeriodLabel::Quarter(r.base.plan.focal_year, mid as u8),
            label_b: PeriodLabel::Quarter(r.base.plan.focal_year, (mid + 1) as u8),
        };
        if best.is_none_or(|prev| cand.score > prev.score) { best = Some(cand); }
    }
    if let Some(c) = best { out.push(c); }
}

fn eval_m2(r: &InsightsReducer, out: &mut CandList<'_>) {
    if !r.base.plan.full_year || r.year_month_ok != 0x0FFF || r.year_month_bucket_cap
        || !r.base.p.base_supported(true) || r.year_months.iter().any(|&v| v == 0)
    { return; }
    let Some(p) = r.base.plan.p_range else { return; };
    let (mut hi_i, mut hi_v, mut hi_2, mut hi_tied) = (0usize, 0u32, 0u32, false);
    let (mut lo_i, mut lo_v, mut lo_2, mut lo_tied) = (0usize, u32::MAX, u32::MAX, false);
    for (i, &v) in r.year_months.iter().enumerate() {
        if v > hi_v { hi_2 = hi_v; hi_v = v; hi_i = i; hi_tied = false; }
        else if v == hi_v { hi_tied = true; } else if v > hi_2 { hi_2 = v; }
        if v < lo_v { lo_2 = lo_v; lo_v = v; lo_i = i; lo_tied = false; }
        else if v == lo_v { lo_tied = true; } else if v < lo_2 { lo_2 = v; }
    }
    let p5_pts = p5(r.base.p.qual_days >= 16);
    if !hi_tied && hi_v >= hi_2.saturating_add(3600) && hi_v / 60 > hi_2 / 60 {
        let band = ratio_band(hi_v, 1, hi_2, 1);
        if band > 0 {
            out.push(InsightCandidate {
                code: InsightCode::M2, score: 40 + band + p5_pts, start_day: p.start, end_day: p.end,
                flag: 1, aux: hi_i as u8, val_a: hi_v, val_b: hi_2,
                label_a: PeriodLabel::Month(r.base.plan.focal_year * 12 + hi_i as u16), label_b: r.base.plan.label_p,
            });
            return;
        }
    }
    if !lo_tied && lo_2 >= lo_v.saturating_add(3600) && lo_2 / 60 > lo_v / 60 {
        let band = ratio_band(lo_2, 1, lo_v, 1);
        if band > 0 {
            out.push(InsightCandidate {
                code: InsightCode::M2, score: 40 + band + p5_pts, start_day: p.start, end_day: p.end,
                flag: 0, aux: lo_i as u8, val_a: lo_v, val_b: lo_2,
                label_a: PeriodLabel::Month(r.base.plan.focal_year * 12 + lo_i as u16), label_b: r.base.plan.label_p,
            });
        }
    }
}

fn eval_k2(r: &InsightsReducer, out: &mut CandList<'_>) {
    let (year, range, qual_ge16) = if r.base.plan.full_year {
        let Some(p) = r.base.plan.p_range else { return; };
        if !r.base.p.base_supported(true) { return; }
        (r.base.plan.focal_year, p, r.base.p.qual_days >= 16)
    } else if r.base.plan.scope == InsightScope::AllTime && r.base.plan.b_year != 0 {
        let year = r.base.plan.b_year;
        let Some(range) = super::year::span_months(year * 12, year * 12 + 11) else { return; };
        let (mut tot_cov, mut tot_sec, mut tot_qual) = (0u16, 0u32, 0u16);
        for q in &r.quarters_b {
            if q.incomplete || q.months_seen != 3 || q.has_bucket_cap { return; }
            tot_cov = tot_cov.saturating_add(q.covered_days);
            tot_sec = tot_sec.saturating_add(q.total_seconds);
            tot_qual = tot_qual.saturating_add(q.qual_days);
        }
        // Annual eligibility matching Year K2 (12 months >= 4 qual days implies >= 12 distinct weeks).
        if tot_cov < 14 || tot_qual < 8 || tot_sec < 3600 { return; }
        (year, range, tot_qual >= 16)
    } else { return; };
    if r.year_month_ok != 0x0FFF || r.year_month_bucket_cap { return; }
    let (mut lo, mut hi) = (u32::MAX, 0u32);
    for i in 0..12 {
        let v = r.year_months[i];
        if v == 0 || r.year_month_qual[i] < 4 { return; }
        lo = lo.min(v); hi = hi.max(v);
    }
    if u64::from(hi) * 10 > u64::from(lo) * 11 || (lo != hi && lo / 60 == hi / 60) { return; }
    let band = if u64::from(hi) * 20 <= u64::from(lo) * 21 { 25 } else { 15 };
    out.push(InsightCandidate {
        code: InsightCode::K2, score: 30 + band + p5(qual_ge16),
        start_day: range.start, end_day: range.end, flag: u8::from(lo == hi), aux: 0,
        val_a: lo, val_b: hi, label_a: PeriodLabel::Year(year), label_b: PeriodLabel::None,
    });
}
