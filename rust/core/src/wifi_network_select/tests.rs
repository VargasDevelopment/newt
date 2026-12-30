// SPDX-License-Identifier: MIT
use super::*;
use Failure::*;

const HOME: Saved = Saved {
    index: 0, ssid: [0xf1; 32], ssid_len: 32, secured: true, conflicting: false,
};
const PHONE: Saved = Saved { index: 2, ssid: [0xfe; 32], ..HOME };
const OPEN: Saved = Saved { index: 1, ssid: [0x81; 32], secured: false, ..HOME };
const AUTO: Purpose = Purpose::Headless { outer_ms: 4_500 };

#[derive(Default)]
struct Fake {
    now: u32,
    joins: [Option<(u8, u32)>; 2],
    scans: u8,
    first: Option<Failure>,
    second: Option<Failure>,
    dirty: bool,
    fenced: bool,
    dirty_scan: bool,
    join_ms: u32,
    scan_ms: u32,
    records: &'static [(Saved, i32)],
    noise: u16,
}

impl Radio for Fake {
    fn millis(&self) -> u32 { self.now }

    fn join(&mut self, member: &Saved, window: Window) -> Report {
        let i = usize::from(self.joins[0].is_some());
        assert!(self.joins[i].is_none());
        self.joins[i] = Some((member.index, window.remaining(self.now)));
        if i == 0 { self.now = self.now.wrapping_add(self.join_ms); }
        Report {
            result: [self.first, self.second][i].map_or(Ok(()), Err),
            clean_teardown: !self.dirty, fenced: self.fenced,
        }
    }

    fn scan(&mut self, window: Window, candidates: &mut Candidates<'_>) -> Report {
        self.scans += 1;
        assert_eq!(self.scans, 1);
        assert!(window.remaining(self.now) > 0 && window.remaining(self.now) <= 3_000);
        self.now = self.now.wrapping_add(self.scan_ms);
        for _ in 0..self.noise { candidates.observe(b"unsaved", -1, true); }
        for (ap, rssi) in self.records {
            candidates.observe(&ap.ssid[..usize::from(ap.ssid_len)], *rssi, ap.secured);
        }
        Report { result: Ok(()), clean_teardown: !self.dirty_scan, fenced: false }
    }
}

#[test]
fn direct_hint_and_stale_hint_need_no_scan() {
    for (hint, index) in [(Some(2), 2), (Some(7), 0), (None, 0)] {
        let mut radio = Fake::default();
        assert_eq!(select(&mut radio, 0, Purpose::Manual, &[PHONE, HOME], hint, false), Ok(index));
        assert_eq!(radio.joins, [Some((index, 6_000)), None]);
        assert_eq!(radio.scans, 0);
    }
}

#[test]
fn pinned_test_uses_only_the_exact_member_and_remaining_time() {
    let mut radio = Fake { now: 700, first: Some(WrongPassword), ..Fake::default() };
    for (index, expected) in [(7, NoAp), (1, WrongPassword)] {
        assert_eq!(select(&mut radio, 0, Purpose::Test(index), &[HOME, OPEN], Some(0), true), Err(expected));
    }
    assert_eq!(radio.joins, [Some((1, 18_300)), None]);
    assert_eq!(radio.scans, 0);
}

#[test]
fn wrap_and_storage_reduce_the_window_without_spending_teardown() {
    let start = u32::MAX - 200;
    for (elapsed, expected) in [(18_999, Ok(0)), (19_000, Err(Timeout)), (20_000, Err(Timeout))] {
        let mut radio = Fake { now: start.wrapping_add(elapsed), ..Fake::default() };
        assert_eq!(select(&mut radio, start, Purpose::Manual, &[HOME], None, false), expected);
        assert_eq!(radio.joins[0], expected.ok().map(|i| (i, 1)));
    }
    let phase = Window { start_ms: start, limit_ms: 600 };
    assert_eq!(phase.remaining(398), 1);
    assert_eq!(phase.remaining(399), 0);
}

#[test]
fn fallback_keeps_the_original_deadline_across_wrap() {
    let start = u32::MAX - 300;
    // Storage + direct + scan leaving partial budget still attempts alternate with exact remainder;
    // exhausting the full deadline fails closed with Timeout.
    for (storage, scan_ms, expected, alt_budget) in [
        (100, 501, Ok(2), Some((2, 899))),
        (1_000, 500, Err(Timeout), None),
    ] {
        let mut radio = Fake {
            now: start.wrapping_add(storage), first: Some(Timeout), join_ms: 1_000,
            scan_ms, records: &[(PHONE, -60)], ..Fake::default()
        };
        assert_eq!(select(&mut radio, start, AUTO, &[HOME, PHONE], None, false), expected);
        assert_eq!(radio.joins, [Some((0, 1_000)), alt_budget]);
    }
    // Manual fallback with storage/teardown overhead uses remaining deadline instead of cliffing at 10 s.
    let mut manual = Fake {
        now: start.wrapping_add(50), first: Some(Timeout), join_ms: 6_050,
        scan_ms: 2_910, records: &[(PHONE, -60)], ..Fake::default()
    };
    assert_eq!(select(&mut manual, start, Purpose::Manual, &[HOME, PHONE], None, false), Ok(2));
    assert_eq!(manual.joins, [Some((0, 6_000)), Some((2, 9_990))]);
}

#[test]
fn headless_reserves_online_and_cleanup_even_with_a_larger_outer_cap() {
    for (outer_ms, elapsed, expected, budget) in [
        (2_000, 0, Err(Timeout), None),
        (2_500, 0, Ok(0), Some((0, 500))),
        (4_500, 0, Ok(0), Some((0, 2_500))),
        (9_000, 3_000, Err(Timeout), None),
        (9_000, 2_000, Ok(0), Some((0, 1_000))),
    ] {
        let mut radio = Fake { now: elapsed, ..Fake::default() };
        assert_eq!(select(&mut radio, 0, Purpose::Headless { outer_ms }, &[HOME], None, false), expected);
        assert_eq!(radio.joins[0], budget);
    }
}

#[test]
fn one_scan_after_a_miss_scores_below_the_display_cutoff() {
    for error in [NoAp, WrongPassword, Disconnected, NoAddress, Timeout] {
        let mut radio = Fake {
            first: Some(error), noise: 11, records: &[(HOME, -1), (PHONE, -95)], ..Fake::default()
        };
        assert_eq!(select(&mut radio, 0, Purpose::Manual, &[HOME, PHONE], None, false), Ok(2));
        assert_eq!(radio.joins, [Some((0, 6_000)), Some((2, 19_000))]);
        assert_eq!(radio.scans, 1);
    }
    let mut radio = Fake {
        first: Some(NoAddress), second: Some(WrongPassword), records: &[(PHONE, -50)],
        ..Fake::default()
    };
    assert_eq!(select(&mut radio, 0, AUTO, &[HOME, PHONE], None, false), Err(WrongPassword));
    assert_eq!(radio.scans, 1);
}

#[test]
fn scan_first_ranks_best_bssid_then_hint_then_stable_index() {
    for (hint, expected) in [(Some(2), 2), (None, 0), (Some(7), 0)] {
        let mut radio = Fake {
            records: &[(PHONE, -35), (HOME, -60), (HOME, -35), (PHONE, -90)], ..Fake::default()
        };
        assert_eq!(select(&mut radio, 0, AUTO, &[PHONE, HOME], hint, true), Ok(expected));
        assert_eq!(radio.joins, [Some((expected, 2_500)), None]);
    }
}

#[test]
fn scan_stops_after_64_records_or_expiry() {
    for (noise, scan_ms, expected) in [(63, 599, Ok(2)), (64, 10, Err(NoAp)), (1, 600, Err(Timeout))] {
        let mut radio = Fake { noise, scan_ms, records: &[(PHONE, -40)], ..Fake::default() };
        assert_eq!(select(&mut radio, 0, AUTO, &[PHONE], None, true), expected);
        assert_eq!(radio.joins[0].is_some(), expected.is_ok());
    }
}

#[test]
fn manual_open_direct_only_and_no_unattended_open_fallback() {
    let mut manual = Fake::default();
    assert_eq!(select(&mut manual, 0, Purpose::Manual, &[OPEN], None, false), Ok(1));
    for purpose in [AUTO, Purpose::Manual] {
        let mut radio = Fake {
            first: Some(NoAp), records: &[(OPEN, -1), (PHONE, -90)], ..Fake::default()
        };
        assert_eq!(select(&mut radio, 0, purpose, &[OPEN, HOME, PHONE], None, false), Ok(2));
        assert_eq!(radio.joins[0].unwrap().0, 0);
    }
    let mut auto = Fake::default();
    assert_eq!(select(&mut auto, 0, AUTO, &[OPEN], Some(1), false), Err(NoAp));
    assert_eq!(auto.joins, [None, None]);
}

#[test]
fn manual_prefers_secured_over_open_even_with_lower_index_or_hint() {
    let open0 = Saved { index: 0, ..OPEN };
    let home1 = Saved { index: 1, ..HOME };
    for hint in [None, Some(0)] {
        let mut radio = Fake::default();
        assert_eq!(select(&mut radio, 0, Purpose::Manual, &[open0, home1], hint, false), Ok(1));
        assert_eq!(radio.joins, [Some((1, 19_000)), None]);
    }
}

#[test]
fn no_downgrade_or_prefix_match() {
    let mut radio = Fake {
        first: Some(WrongPassword), records: &[
            (Saved { secured: false, ..PHONE }, -1), (Saved { ssid_len: 31, ..PHONE }, -2),
            (Saved { ssid_len: 0, ..PHONE }, -3),
        ], ..Fake::default()
    };
    assert_eq!(select(&mut radio, 0, AUTO, &[HOME, PHONE], None, false), Err(WrongPassword));
    assert_eq!(radio.joins[1], None);
}

#[test]
fn invalid_and_conflicting_members_cannot_be_selected() {
    for bad in [
        Saved { ssid_len: 0, ..HOME }, Saved { ssid_len: 33, ..HOME },
        Saved { ssid: [0; 32], ..HOME }, Saved { conflicting: true, ..HOME },
        Saved { index: 8, ..HOME },
    ] {
        let mut radio = Fake::default();
        assert_eq!(select(&mut radio, 0, AUTO, &[bad, PHONE], Some(bad.index), false), Ok(2));
    }
    for duplicate in [Saved { index: 3, ..HOME }, Saved { index: 0, ..PHONE }] {
        let mut radio = Fake::default();
        assert_eq!(select(&mut radio, 0, AUTO, &[HOME, duplicate], None, false), Err(NoAp));
        assert_eq!(radio.joins, [None, None]);
    }
}

#[test]
fn teardown_or_fence_is_terminal_after_each_phase() {
    for (dirty, fenced, dirty_scan) in [(true, false, false), (false, true, false), (false, false, true)] {
        let mut radio = Fake { dirty, fenced, dirty_scan, first: Some(NoAp),
            records: &[(PHONE, -10)], ..Fake::default() };
        assert_eq!(select(&mut radio, 0, AUTO, &[HOME, PHONE], None, false), Err(Teardown));
        assert_eq!(radio.scans, u8::from(dirty_scan));
        assert_eq!(radio.joins[1], None);
    }
}

#[test]
fn post_address_service_failure_and_cancel_never_replay() {
    for error in [Service, Cancelled, Driver] {
        let mut radio = Fake { first: Some(error), ..Fake::default() };
        assert_eq!(select(&mut radio, 0, AUTO, &[HOME, PHONE], None, false), Err(error));
        assert_eq!(radio.scans, 0);
        assert_eq!(radio.joins[1], None);
    }
}
