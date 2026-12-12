// SPDX-License-Identifier: MIT
extern crate std;

use std::vec::Vec;

use crate::rolling_window::{MAX_ROLLING_DAYS, RollingAverage, RollingSpan, RollingWindow};

#[test]
fn rolling_window_size_and_span_validation() {
    assert_eq!(MAX_ROLLING_DAYS, 14);
    assert_eq!(core::mem::size_of::<RollingWindow>(), 36);

    assert_eq!(RollingSpan::from_days(7), Some(RollingSpan::Days7));
    assert_eq!(RollingSpan::from_days(14), Some(RollingSpan::Days14));
    for invalid in [0u8, 1, 6, 8, 13, 15, 28, 30, 255] {
        assert_eq!(RollingSpan::from_days(invalid), None);
    }

    let mut w = RollingWindow::new(RollingSpan::Days7);
    assert_eq!(w.span(), RollingSpan::Days7);
    assert_eq!(w.window_days(), 7);
    assert_eq!(w.filled_days(), 0);
    assert!(!w.is_ready());
    assert_eq!(w.current(), None);

    for _ in 0..7 {
        w.push(Some(600));
    }
    assert!(w.is_ready());
    w.reconfigure(RollingSpan::Days14);
    assert_eq!(w.span(), RollingSpan::Days14);
    assert_eq!(w.window_days(), 14);
    assert_eq!(w.filled_days(), 0);
    assert!(!w.is_ready());
    assert_eq!(w.current(), None);
}

#[test]
fn subminute_59_and_60_seconds_both_contribute_without_thresholding() {
    let mut w = RollingWindow::new(RollingSpan::Days7);
    for day in 0..6 {
        assert_eq!(w.push(Some(59)), None, "warm-up day {day}");
    }
    let avg59 = w.push(Some(59)).expect("7th day fills window");
    assert_eq!(avg59.numerator_seconds(), 7 * 59);
    assert_eq!(avg59.span(), RollingSpan::Days7);
    assert_eq!(avg59.days(), 7);
    assert_eq!(avg59.mean_seconds_floor(), 59);
    assert_eq!(avg59.mean_seconds_rounded(), 59);
    assert_eq!(avg59.mean_minutes_floor(), 0);
    assert_eq!(avg59.mean_minutes_rounded(), 1);

    // Replace one 59 s day with a 60 s day: numerator rises by exactly 1 s.
    let mixed = w.push(Some(60)).expect("window remains full");
    assert_eq!(mixed.numerator_seconds(), 6 * 59 + 60);
    assert_eq!(mixed.mean_seconds_floor(), 59);
    assert_eq!(mixed.mean_seconds_rounded(), 59);

    for _ in 0..6 {
        w.push(Some(60));
    }
    let avg60 = w.current().expect("7 days of 60 s");
    assert_eq!(avg60.numerator_seconds(), 420);
    assert_eq!(avg60.mean_seconds_floor(), 60);
    assert_eq!(avg60.mean_seconds_rounded(), 60);
    assert_eq!(avg60.mean_minutes_floor(), 1);
    assert_eq!(avg60.mean_minutes_rounded(), 1);
}

#[test]
fn measured_zeros_advance_window_and_seven_zeros_yield_exact_zero() {
    let mut w = RollingWindow::new(RollingSpan::Days7);
    for _ in 0..6 {
        assert_eq!(w.push(Some(0)), None);
    }
    let seventh = w.push(Some(0)).expect("7 consecutive measured zeros are valid");
    assert_eq!(seventh.numerator_seconds(), 0);
    assert_eq!(seventh.days(), 7);
    assert_eq!(seventh.mean_seconds_floor(), 0);
    assert_eq!(seventh.mean_seconds_rounded(), 0);
    assert_eq!(seventh.mean_minutes_rounded(), 0);

    // Eighth measured zero replaces oldest zero and stays flat at exact zero.
    let eighth = w.push(Some(0)).expect("flat zero curve remains valid");
    assert_eq!(eighth.numerator_seconds(), 0);
    assert_eq!(eighth.mean_minutes_rounded(), 0);
}

#[test]
fn spec_feb_7_to_10_and_jan_may_2028_missing_march_recovery() {
    // Reproducible Feb 1-10 check: Feb 1-7 are 42 min; Feb 8-10 are measured zeros.
    let mut feb = RollingWindow::new(RollingSpan::Days7);
    for _ in 0..6 {
        assert_eq!(feb.push(Some(42 * 60)), None);
    }
    let means: Vec<(u32, u32)> = [Some(42 * 60), Some(0), Some(0), Some(0)]
        .into_iter()
        .map(|s| {
            let avg = feb.push(s).expect("window full across Feb 7-10");
            (avg.numerator_seconds(), avg.mean_minutes_rounded())
        })
        .collect();
    assert_eq!(
        means,
        std::vec![
            (17_640, 42), // Feb 7: 7 * 42 / 7 = 42 min
            (15_120, 36), // Feb 8: 6 * 42 / 7 = 36 min
            (12_600, 30), // Feb 9: 5 * 42 / 7 = 30 min
            (10_080, 24), // Feb 10: 4 * 42 / 7 = 24 min
        ]
    );

    // Full 152-day Jan-May 2028 leap-year stream with 31 missing March days:
    // Jan (31) + Feb (29) = 60 trusted days -> 54 means
    // Mar (31) = None -> 0 means, resets window
    // Apr (30) + May (31) = 61 trusted days -> 55 means (total 109 means)
    let mut stream = Vec::with_capacity(152);
    for d in 0..60 {
        // Alternate measured zeros and 30 min days across Jan-Feb.
        stream.push(Some(if d % 2 == 0 { 0 } else { 30 * 60 }));
    }
    for _ in 0..31 {
        stream.push(None);
    }
    // April 1-7 exact spec minutes: 57, 35, 49, 46, 44, 47, 62 -> sum = 340 min = 20,400 s.
    for mins in [57u16, 35, 49, 46, 44, 47, 62] {
        stream.push(Some(mins * 60));
    }
    for _ in 7..61 {
        stream.push(Some(15 * 60));
    }
    assert_eq!(stream.len(), 152);

    let mut w = RollingWindow::new(RollingSpan::Days7);
    let mut outputs = Vec::with_capacity(152);
    for sample in stream {
        outputs.push(w.push(sample));
    }

    let valid_count = outputs.iter().filter(|o| o.is_some()).count();
    assert_eq!(valid_count, 109);
    // March (indices 60..91) and April 1-6 warm-up (indices 91..97) all produce None.
    assert!(outputs[60..97].iter().all(|o| o.is_none()));
    // April 7 (index 97) yields (57+35+49+46+44+47+62)/7 = 48.5714... min = 20,400 / 7 s.
    let apr7 = outputs[97].expect("April 7 completes post-gap warm-up");
    assert_eq!(apr7.numerator_seconds(), 20_400);
    assert_eq!(apr7.days(), 7);
    assert_eq!(apr7.mean_seconds_floor(), 2_914);
    assert_eq!(apr7.mean_seconds_rounded(), 2_914);
    assert_eq!(apr7.mean_minutes_floor(), 48);
    assert_eq!(apr7.mean_minutes_rounded(), 49);

    // Non-uniform FIFO eviction order: April 8 evicts April 1 (57 min) and inserts 15 min;
    // April 9 evicts April 2 (35 min) and inserts 15 min.
    let apr8 = outputs[98].expect("April 8 evicts April 1");
    assert_eq!(apr8.numerator_seconds(), 20_400 - 57 * 60 + 15 * 60);
    let apr9 = outputs[99].expect("April 9 evicts April 2");
    assert_eq!(apr9.numerator_seconds(), 17_880 - 35 * 60 + 15 * 60);
}

#[test]
fn fourteen_day_variant_gap_recovery_and_u16_max_overflow_safety() {
    let mut w = RollingWindow::new(RollingSpan::Days14);

    // Fill with maximum possible u16 values (14 * 65,535 = 917,490 s).
    for _ in 0..13 {
        assert_eq!(w.push(Some(u16::MAX)), None);
    }
    let peak = w.push(Some(u16::MAX)).expect("14th day ready");
    assert_eq!(peak.numerator_seconds(), 14 * u32::from(u16::MAX));
    assert_eq!(peak.days(), 14);
    assert_eq!(peak.mean_seconds_floor(), u32::from(u16::MAX));
    assert_eq!(peak.mean_seconds_rounded(), u32::from(u16::MAX));

    // Evict all 14 u16::MAX slots with measured zeros down to exact 0.
    for step in 1..=14u32 {
        let avg = w.push(Some(0)).expect("zero keeps 14-day window full");
        assert_eq!(avg.numerator_seconds(), (14 - step) * u32::from(u16::MAX));
    }
    assert_eq!(w.current().expect("exact zero").numerator_seconds(), 0);

    // Interior None resets and requires 14 consecutive trusted days to recover.
    assert_eq!(w.push(None), None);
    assert_eq!(w.filled_days(), 0);
    for day in 1..=13u8 {
        assert_eq!(w.push(Some(120)), None);
        assert_eq!(w.filled_days(), day);
    }
    let recovered = w.push(Some(120)).expect("14th post-gap day ready");
    assert_eq!(recovered.numerator_seconds(), 14 * 120);
    assert_eq!(recovered.mean_seconds_rounded(), 120);
    assert_eq!(recovered.mean_minutes_rounded(), 2);

    // A missing day during warm-up (before is_ready()) must also reset both 7-day and 14-day spans.
    for (span, prefix) in [(RollingSpan::Days7, 3u8), (RollingSpan::Days14, 6u8)] {
        let mut partial = RollingWindow::new(span);
        for d in 1..=prefix {
            assert_eq!(partial.push(Some(600)), None);
            assert_eq!(partial.filled_days(), d);
            assert!(!partial.is_ready());
        }
        assert_eq!(partial.push(None), None);
        assert_eq!(partial.filled_days(), 0);
        for d in 1..span.days() {
            assert_eq!(partial.push(Some(300)), None);
            assert_eq!(partial.filled_days(), d);
        }
        let full = partial
            .push(Some(300))
            .expect("full span required after warm-up gap");
        assert_eq!(full.numerator_seconds(), u32::from(span.days()) * 300);
    }

    // Half-up rounding boundary for seconds (6/14 vs 7/14) and minutes (209/420 vs 210/420
    // on Days7; 419/840 vs 420/840 on Days14).
    for (span, sec_below, sec_half, min_below, min_half) in [
        (RollingSpan::Days7, 3u16, 4u16, 209u16, 210u16),
        (RollingSpan::Days14, 6u16, 7u16, 419u16, 420u16),
    ] {
        let mut rw = RollingWindow::new(span);
        for _ in 0..(span.days() - 1) {
            rw.push(Some(0));
        }
        let s_lo = rw.push(Some(sec_below)).expect("ready");
        assert_eq!(s_lo.mean_seconds_floor(), 0);
        assert_eq!(s_lo.mean_seconds_rounded(), 0);

        rw.reset();
        for _ in 0..(span.days() - 1) {
            rw.push(Some(0));
        }
        let s_hi = rw.push(Some(sec_half)).expect("ready");
        assert_eq!(s_hi.mean_seconds_floor(), 0);
        assert_eq!(s_hi.mean_seconds_rounded(), 1);

        rw.reset();
        for _ in 0..(span.days() - 1) {
            rw.push(Some(0));
        }
        let m_lo = rw.push(Some(min_below)).expect("ready");
        assert_eq!(m_lo.mean_minutes_floor(), 0);
        assert_eq!(m_lo.mean_minutes_rounded(), 0);

        rw.reset();
        for _ in 0..(span.days() - 1) {
            rw.push(Some(0));
        }
        let m_hi = rw.push(Some(min_half)).expect("ready");
        assert_eq!(m_hi.mean_minutes_floor(), 0);
        assert_eq!(m_hi.mean_minutes_rounded(), 1);
    }
}

fn verify_rolling_honesty<F>(mut run_stream: F) -> Result<(), &'static str>
where
    F: FnMut(&[Option<u16>]) -> Vec<Option<u32>>,
{
    // 7 days of 42 min, 1 measured zero, 1 absent day, then 7 days of 10 min.
    let mut input = Vec::new();
    for _ in 0..7 {
        input.push(Some(42 * 60));
    }
    input.push(Some(0)); // idx 7: measured zero -> 6*2520 = 15120
    input.push(None); // idx 8: absent day -> must reset
    for _ in 0..7 {
        input.push(Some(10 * 60)); // idx 9..15: warm-up 9..14 = None, idx 15 = 4200
    }
    let out = run_stream(&input);
    if out.len() != input.len() {
        return Err("output length mismatch");
    }
    if out[6] != Some(17_640) {
        return Err("initial 7-day numerator wrong");
    }
    if out[7] != Some(15_120) {
        return Err("measured zero did not advance window honestly");
    }
    if out[8].is_some() {
        return Err("absent day produced a value");
    }
    if out[9..15].iter().any(|v| v.is_some()) {
        return Err("window bridged across absent day instead of warming up");
    }
    if out[15] != Some(4_200) {
        return Err("post-gap recovery numerator wrong");
    }
    Ok(())
}

#[test]
fn negative_controls_catch_absent_as_zero_zero_reset_and_gap_bridge() {
    // Production implementation passes.
    assert_eq!(
        verify_rolling_honesty(|samples| {
            let mut w = RollingWindow::new(RollingSpan::Days7);
            samples
                .iter()
                .map(|&s| w.push(s).map(RollingAverage::numerator_seconds))
                .collect()
        }),
        Ok(())
    );

    // Control 1: converting absent day `None` to `Some(0)` must fail.
    let absent_as_zero = verify_rolling_honesty(|samples| {
        let mut w = RollingWindow::new(RollingSpan::Days7);
        samples
            .iter()
            .map(|&s| w.push(Some(s.unwrap_or(0))).map(RollingAverage::numerator_seconds))
            .collect()
    });
    assert_eq!(absent_as_zero, Err("absent day produced a value"));

    // Control 2: treating measured zero `Some(0)` as a reset must fail.
    let zero_resets = verify_rolling_honesty(|samples| {
        let mut w = RollingWindow::new(RollingSpan::Days7);
        samples
            .iter()
            .map(|&s| {
                let broken = match s {
                    Some(0) => None,
                    other => other,
                };
                w.push(broken).map(RollingAverage::numerator_seconds)
            })
            .collect()
    });
    assert_eq!(
        zero_resets,
        Err("measured zero did not advance window honestly")
    );

    // Control 3: bridging a gap (ignoring `None` without resetting) must fail.
    let bridged_gap = verify_rolling_honesty(|samples| {
        let mut w = RollingWindow::new(RollingSpan::Days7);
        samples
            .iter()
            .map(|&s| match s {
                None => None,
                Some(v) => w.push(Some(v)).map(RollingAverage::numerator_seconds),
            })
            .collect()
    });
    assert_eq!(
        bridged_gap,
        Err("window bridged across absent day instead of warming up")
    );
}
