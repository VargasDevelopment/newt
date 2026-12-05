use newt_core::add_books::{Outcome, SummaryGroup, summary_active, summary_overflow};

fn group_counts(attempts: &[(&[u8], Option<Outcome>)]) -> [usize; 4] {
    let mut counts = [0usize; 4];
    for (index, &(_, outcome)) in attempts.iter().enumerate() {
        if summary_active(attempts, index, |a| a.0, |a| a.1) {
            if let Some(outcome) = outcome {
                counts[SummaryGroup::of(outcome) as usize] += 1;
            }
        }
    }
    counts
}

#[test]
fn path2b_retries_and_same_visit_duplicate_do_not_inflate_summary() {
    // Mirrors the 13-attempt Path 2b visit: 9 distinct Added books, 2 earlier
    // Interrupted uploads that succeeded on retry, 1 re-send of an Added book,
    // and 1 InvalidEpub.
    let attempts: &[(&[u8], Option<Outcome>)] = &[
        (b"ap-chr-fresh-desktop-a.epub", Some(Outcome::Added)),
        (b"ap-chr-fresh-desktop-b.epub", Some(Outcome::Added)),
        (b"ap-chr-fresh-desktop-a.epub", Some(Outcome::AlreadyOnNewt)),
        (b"ap-chr-bad-desktop.epub", Some(Outcome::InvalidEpub)),
        (b"ap-chr-drop-desktop.epub", Some(Outcome::Interrupted)),
        (b"ap-chr-drop-desktop.epub", Some(Outcome::Added)),
        (b"ap-chr-ambig-desktop.epub", Some(Outcome::Added)),
        (b"ap-chr-extra-desktop.epub", Some(Outcome::Added)),
        (b"ap-saf-fresh-desktop-a.epub", Some(Outcome::Added)),
        (b"ap-saf-fresh-desktop-b.epub", Some(Outcome::Added)),
        (b"ap-saf-drop-desktop.epub", Some(Outcome::Interrupted)),
        (b"ap-saf-drop-desktop.epub", Some(Outcome::Added)),
        (b"ap-saf-ambig-desktop.epub", Some(Outcome::Added)),
    ];
    let counts = group_counts(attempts);
    assert_eq!(counts[SummaryGroup::Added as usize], 9);
    assert_eq!(counts[SummaryGroup::AlreadyOnNewt as usize], 0);
    assert_eq!(counts[SummaryGroup::NotConfirmed as usize], 0);
    assert_eq!(counts[SummaryGroup::NotAdded as usize], 1);
    // With 6 Added titles listed, the Added group overflow is 3 (6 + 3 == 9),
    // never 7 (13 - 6).
    assert_eq!(summary_overflow(counts[SummaryGroup::Added as usize], 6), 3);
    assert_eq!(summary_overflow(counts[SummaryGroup::NotAdded as usize], 1), 0);
}

#[test]
fn retry_resolution_and_distinct_outcomes_behave_per_book() {
    let attempts: &[(&[u8], Option<Outcome>)] = &[
        // Pre-existing duplicate sent twice -> counted once under AlreadyOnNewt.
        (b"existing.epub", Some(Outcome::AlreadyOnNewt)),
        (b"EXISTING.EPUB", Some(Outcome::AlreadyOnNewt)),
        // Unconfirmed save resolved by retry -> moves out of NotConfirmed.
        (b"unsure-ok.epub", Some(Outcome::NotConfirmed)),
        (b"unsure-ok.epub", Some(Outcome::AlreadyOnNewt)),
        // Unconfirmed save never retried -> stays in NotConfirmed.
        (b"unsure-left.epub", Some(Outcome::NotConfirmed)),
        // Added then different file with same name -> both outcomes kept.
        (b"clash.epub", Some(Outcome::Added)),
        (b"clash.epub", Some(Outcome::DifferentCopy)),
        // Invalid book fixed and re-sent successfully -> superseded by Added.
        (b"fixed.epub", Some(Outcome::InvalidEpub)),
        (b"fixed.epub", Some(Outcome::Added)),
        // Incomplete attempt with no result -> ignored.
        (b"pending.epub", None),
    ];
    let counts = group_counts(attempts);
    assert_eq!(counts[SummaryGroup::Added as usize], 2);
    assert_eq!(counts[SummaryGroup::AlreadyOnNewt as usize], 2);
    assert_eq!(counts[SummaryGroup::NotConfirmed as usize], 1);
    assert_eq!(counts[SummaryGroup::NotAdded as usize], 1);
}

#[test]
fn group_overflow_never_exceeds_group_count_or_prints_when_none_shown() {
    assert_eq!(summary_overflow(9, 6), 3);
    assert_eq!(summary_overflow(6, 6), 0);
    assert_eq!(summary_overflow(3, 0), 0);
    assert_eq!(summary_overflow(2, 5), 0);
}
