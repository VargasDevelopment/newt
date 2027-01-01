// SPDX-License-Identifier: MIT
use super::*;
use crate::{
    app::Action,
    reading_history::{HistoryDispatch, HistoryTap, X3_SYSTEM_DAYS},
    reading_stats::{DAY_UNDATED, DAY_UNKNOWN, MANUAL_FINISHED, StatsSeed, seed_ledger},
};

// Pick two windows inside one resident block. Archive boundaries are tested separately.
const START: u16 = 170 * BOOK_BLOCK_DAYS as u16;

fn scan(bytes: &mut [u8; BOOK_LOAN]) -> BookScan<'_> {
    BookScan {
        first: START, split: START + 30, end: START + 60, today: START + 61,
        focal: START + 30, quarter: START + 30, quarter_end: START + 60,
        ..BookScan::new(bytes)
    }
}

fn result(scan: &mut BookScan, finished_books: u32) -> BookSummary {
    let ledger = seed_ledger(&StatsSeed { finished_books, ..StatsSeed::default() });
    let BookResult::Summary(s) = scan.finish(&ledger) else { panic!() };
    s
}

fn read(scan: &mut BookScan, id: u8, start: u16, seconds: &[u16], finished: bool) {
    let day = START + start;
    let last = day + seconds.len() as u16 - 1;
    let facts = BookFacts {
        first_day: day, last_day: last, start_permille: 100,
        end_day: if finished { last } else { DAY_UNSET }, ..BookFacts::default()
    };
    let mut head = BookDays { since_day: day, ..BookDays::default() };
    head.current.block = book_block(day);
    head.current.seconds[usize::from(start)..][..seconds.len()].copy_from_slice(seconds);
    let mut digest = [1; 32];
    digest[31] = id;
    let span = scan.facts(&digest, &facts).unwrap();
    scan.book(&digest, id == 0, span, &head, &mut |_, _| panic!("resident block"));
}

#[test]
fn active_manual_marks_and_automatic_ends_count_once_and_reconcile() {
    let mut bytes = [0; BOOK_LOAN];
    let mut s = scan(&mut bytes);
    s.eligible = true;
    let marked = BookFacts { manual_finish_day: START + 32, flags: MANUAL_FINISHED, ..BookFacts::default() };
    s.facts(&[1; 32], &marked);
    s.facts(&[1; 32], &BookFacts { end_day: START + 46, ..marked });
    s.facts(&[1; 32], &BookFacts { flags: 0, ..marked });
    s.facts(&[1; 32], &BookFacts { flags: MANUAL_FINISHED | CROSS_INK_FINISHED, ..marked });
    let b = result(&mut s, 2);
    assert_eq!((b.count, b.latest, b.markers), (2, [START + 46, START + 32], 4 | 1 << 16));
    assert_eq!((b.observation, b.counts), (Observation::TwoDates, [3, 14]));
    let mut bytes = [0; BOOK_LOAN];
    let mut mismatch = scan(&mut bytes);
    mismatch.facts(&[1; 32], &marked);
    assert!(result(&mut mismatch, 2).partial);
}

#[test]
fn unknown_undated_and_future_ends_cannot_fall_back_to_manual_dates() {
    for end_day in [DAY_UNKNOWN, DAY_UNDATED, START + 62] {
        let mut bytes = [0; BOOK_LOAN];
        let mut s = scan(&mut bytes);
        s.facts(&[1; 32], &BookFacts { end_day, manual_finish_day: START + 40, flags: MANUAL_FINISHED, ..BookFacts::default() });
        let b = result(&mut s, 1);
        assert!(b.partial);
        assert_eq!((b.markers, b.latest, b.observation), (0, [0; 2], Observation::None));
    }
}

#[test]
fn in_progress_needs_a_known_native_start_and_unfinished_status() {
    let mut bytes = [0; BOOK_LOAN];
    let mut s = scan(&mut bytes);
    s.view = HistoryView::AllTime;
    let read = BookFacts { first_day: START, last_day: START, ..BookFacts::default() };
    s.facts(&[1; 32], &read);
    s.facts(&[1; 32], &BookFacts::default());
    s.facts(&[1; 32], &BookFacts { flags: CROSS_INK_FINISHED, ..read });
    s.facts(&[1; 32], &BookFacts { flags: MANUAL_FINISHED, manual_finish_day: START, ..read });
    let b = result(&mut s, 1);
    assert!(!b.partial);
    assert_eq!(b.count, 1);
}

#[test]
fn examples_prioritize_the_active_lease_then_recency_and_full_digest() {
    let mut bytes = [0; BOOK_LOAN];
    let mut s = scan(&mut bytes);
    s.view = HistoryView::ByBook;
    s.end = START + 30;
    for id in [4, 3, 0, 2, 1] { read(&mut s, id, if id == 0 { 0 } else { 2 }, &[60 + u16::from(id)], false); }
    assert_eq!(s.title_digests().map(|d| d[31]), [0, 1, 2]);
    assert_eq!(&s.examples[1].row[..3], &[0, 0, 61]);
}

#[test]
fn a_one_second_excess_or_deficit_withholds_the_book_leader() {
    for seconds in [599, 600, 601] {
        let mut bytes = [0; BOOK_LOAN];
        let mut s = scan(&mut bytes);
        s.eligible = true;
        s.total = 6000;
        for c in &mut s.cells[30..40] { c[..2].copy_from_slice(&600u16.to_le_bytes()); }
        let mut row = [600; 10];
        row[3] = seconds;
        read(&mut s, 1, 30, &row, false);
        assert_eq!(result(&mut s, 0).observation,
            if seconds == 600 { Observation::OneBook } else { Observation::None });
    }
}

#[test]
fn a_missing_interior_block_or_an_unordered_span_withdraws_attribution() {
    for gap in [false, true] {
        let mut bytes = [0; BOOK_LOAN];
        let mut s = scan(&mut bytes);
        s.pair = true;
        s.end = START + 125;
        s.today = s.end;
        let facts = BookFacts { first_day: START, last_day: if gap { s.end } else { START - 1 }, ..BookFacts::default() };
        if let Some(span) = s.facts(&[1; 32], &facts) {
            let mut head = BookDays { since_day: START, ..BookDays::default() };
            head.current.block = book_block(s.end);
            s.book(&[1; 32], false, span, &head, &mut |k, b| {
                b.block = k;
                if k == book_block(START) { StatsLoad::Loaded } else { StatsLoad::Absent }
            });
        }
        assert!(!s.exact);
    }
}

#[test]
fn shared_dates_need_two_qualifying_contributors_on_the_same_day() {
    for seconds in [59u16, 60] {
        let mut bytes = [0; BOOK_LOAN];
        let mut s = scan(&mut bytes);
        s.pair = true;
        for w in &mut s.windows { w.days = 10; }
        for c in &mut s.cells[30..36] { c[..2].copy_from_slice(&(seconds + 60).to_le_bytes()); }
        read(&mut s, 1, 30, &[seconds; 6], false);
        read(&mut s, 2, 30, &[60; 6], false);
        assert_eq!(s.cells[30][2], 2);
        assert_eq!(result(&mut s, 0).observation,
            if seconds == 60 { Observation::Shared } else { Observation::None });
    }
}

#[test]
fn time_with_finished_books_uses_inclusive_attributed_time_only() {
    let mut bytes = [0; BOOK_LOAN];
    let mut s = scan(&mut bytes);
    s.pair = true;
    for i in 0..6 {
        let start = if i < 3 { i * 2 } else { 30 + i * 2 };
        let value = if i < 3 { 1800u16 } else { 3600 };
        for c in &mut s.cells[start..start + 2] { c[..2].copy_from_slice(&(value).to_le_bytes()); }
        read(&mut s, i as u8, start as u16, &[value; 2], true);
    }
    let b = result(&mut s, 6);
    assert_eq!((b.observation, b.values), (Observation::FinishTime, [3600, 7200]));
}

#[test]
fn similar_library_totals_allow_a_facts_only_comparison_at_ten_percent() {
    for later in [11000, 11001] {
        let mut bytes = [0; BOOK_LOAN];
        let mut s = scan(&mut bytes);
        s.pair = true;
        s.windows[0].seconds = 10000;
        s.windows[1].seconds = later;
        for n in 0..8 { s.facts(&[1; 32], &BookFacts { end_day: START + n * 5 + 15, ..BookFacts::default() }); }
        s.missing_days();
        assert_eq!(result(&mut s, 8).observation,
            if later == 11000 { Observation::Finishes } else { Observation::None });
    }
}

/// The observations rest on this card's reading, so another Newt's finish or
/// day ends them. The counts stay.
#[cfg(feature = "hub")]
#[test]
fn books_of_other_newts_count_and_prove_nothing_here() {
    use crate::reading_stats::books::{Books, Part, Speaker};
    let facts = |n: u16| BookFacts { first_day: START, end_day: START + n * 5 + 15, ..BookFacts::default() };
    let digest = |n: u16| [n as u8 + 1; 32];
    // The other Newt has the same, an earlier day, or one more book.
    for (theirs, count) in [((0, facts(0)), 5), ((7, facts(6)), 5), ((8, facts(7)), 6)] {
        let mut parts: [Part; 1] = [[0; 512]];
        let mut books = Books { parts: &mut parts, used: 0 };
        books.say(Speaker { me: 3, before: 0, fresh: false }, &digest(theirs.0), &theirs.1).unwrap();
        let mut peers = Some(PeerBooks { books, mine: 1 });
        let mut bytes = [0; BOOK_LOAN];
        let mut s = scan(&mut bytes);
        (s.pair, s.windows[0].seconds, s.windows[1].seconds) = (true, 10000, 10000);
        for n in 0..8 { s.shared_facts(&mut peers, &digest(n), &mut facts(n)); }
        s.shared_rest(peers.as_ref().unwrap());
        s.missing_days();
        let got = result(&mut s, 8);
        assert_eq!((got.count, got.partial), (count, false), "{}", theirs.0);
        assert_eq!(got.observation, if theirs.0 == 0 { Observation::Finishes } else { Observation::None }, "{}", theirs.0);
    }
}

#[test]
fn navigation_cancels_and_sleep_takes_precedence_over_lookup() {
    for action in [Action::Back, Action::Previous, Action::Next, Action::Sleep] {
        let mut visit = HistoryVisit::default();
        visit.observe_snapshot(1, true, None, None, X3_SYSTEM_DAYS);
        visit.offer_books(true);
        assert!(visit.select_tap(HistoryTap::Books.index(), X3_SYSTEM_DAYS));
        assert_eq!(visit.dispatch(Action::Activate, true, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
        assert!(visit.counting());
        let dispatch = visit.dispatch(action, false, X3_SYSTEM_DAYS);
        if action == Action::Sleep {
            assert_eq!(dispatch, HistoryDispatch::Sleep);
            assert_eq!(visit.lookup, Lookup::Hidden);
        } else {
            assert_eq!(dispatch, HistoryDispatch::Repaint);
            assert!(visit.can_request());
        }
    }
}

#[test]
fn unknown_prefix_is_not_proof_of_no_reading() {
    let mut bytes = [0; BOOK_LOAN];
    let mut s = scan(&mut bytes);
    s.pair = true;
    let facts = BookFacts { first_day: START, last_day: START + 10, ..BookFacts::default() };
    let mut head = BookDays { since_day: START + 1, ..BookDays::default() };
    head.current.block = book_block(START);
    let span = s.facts(&[1; 32], &facts).unwrap();
    s.book(&[1; 32], false, span, &head, &mut |_, _| panic!());
    assert!(!s.exact);
}

#[test]
fn undated_reading_cannot_hide_unrelated_dated_records() {
    for view in [HistoryView::AllTime, HistoryView::ByBook, HistoryView::Monthly] {
        let mut bytes = [0; BOOK_LOAN];
        let mut s = scan(&mut bytes);
        s.view = view;
        s.eligible = true;
        let undated = BookFacts { first_day: DAY_UNDATED, last_day: DAY_UNDATED, ..BookFacts::default() };
        assert!(s.facts(&[1; 32], &undated).is_none());
        assert!(s.exact && s.placed);
        if view == HistoryView::AllTime {
            s.facts(&[1; 32], &BookFacts { first_day: START, last_day: START, ..BookFacts::default() });
            // The undated book is begun too: only its day is unknown.
            assert_eq!(result(&mut s, 0).count, 2);
        } else if view == HistoryView::Monthly {
            for end_day in [START + 30, START + 44] {
                s.facts(&[1; 32], &BookFacts { end_day, ..undated });
            }
            assert_eq!(result(&mut s, 2).observation, Observation::TwoDates);
        }
    }
}

#[test]
fn corrupt_record_between_two_finishes_keeps_the_dates_but_withholds_the_claim() {
    let mut bytes = [0; BOOK_LOAN];
    let mut s = scan(&mut bytes);
    s.eligible = true;
    s.facts(&[1; 32], &BookFacts { end_day: START + 33, ..BookFacts::default() });
    s.unreadable();
    s.facts(&[1; 32], &BookFacts { end_day: START + 47, ..BookFacts::default() });
    let b = result(&mut s, 2);
    assert!(b.partial);
    assert_eq!(b.latest, [START + 47, START + 33]);
    assert_eq!(b.observation, Observation::None);
}

#[test]
fn higher_shared_fraction_must_itself_have_six_dates() {
    for higher in [0, 1] {
        let mut bytes = [0; BOOK_LOAN];
        let mut s = scan(&mut bytes);
        s.pair = true;
        s.windows[1 - higher].days = 30;
        s.windows[1 - higher].shared = 6;
        s.windows[higher].days = 8;
        s.windows[higher].shared = 5;
        assert_eq!(result(&mut s, 0).observation, Observation::None);
        s.windows[higher].shared = 6;
        assert_eq!(result(&mut s, 0).observation, Observation::Shared);
    }
}

#[test]
fn one_book_and_finishes_have_equal_contrast_weight_and_finishes_win_ties() {
    for (leader, expected) in [(6000, Observation::Finishes), (6250, Observation::OneBook)] {
        let mut bytes = [0; BOOK_LOAN];
        let mut s = scan(&mut bytes);
        s.pair = true;
        s.eligible = true;
        for w in &mut s.windows { w.seconds = 10000; w.days = 10; }
        s.windows[0].finishes = 3;
        s.windows[1].finishes = 5;
        s.finished = 8;
        s.period_days = 10;
        s.leader_supported = true;
        s.total = 10000;
        s.leader = leader;
        s.second = s.total - leader;
        assert_eq!(result(&mut s, 8).observation, expected);
    }
}

#[test]
fn finish_titles_stay_with_the_latest_dates_and_break_ties_by_full_digest() {
    let mut bytes = [0; BOOK_LOAN];
    let mut s = scan(&mut bytes);
    for (id, day) in [(4, 50), (3, 50), (1, 32), (2, 55)] {
        let mut digest = [1; 32];
        digest[31] = id;
        s.facts(&digest, &BookFacts { end_day: START + day, ..BookFacts::default() });
    }
    assert_eq!(result(&mut s, 4).latest, [START + 55, START + 50]);
    assert_eq!(s.title_digests().map(|d| d[31]), [2, 3, 0]);
}

#[test]
fn title_lines_keep_whole_characters_and_omit_an_absent_author() {
    let mut label = super::super::BookLabel::default();
    assert!(label.text().is_none());
    label.set(b"River", b"Coast");
    assert!(label.text().unwrap().starts_with("River · Coast\0".as_bytes()));
    label.set(b"River", b"");
    assert!(label.text().unwrap().starts_with(b"River\0"));
    label.set(&[b'a'; 122], "海".as_bytes());
    let bytes = label.text().unwrap().split(|b| *b == 0).next().unwrap();
    assert_eq!(bytes.len(), 126);
    assert!(core::str::from_utf8(bytes).is_ok());
}
