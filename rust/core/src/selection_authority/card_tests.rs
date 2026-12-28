extern crate std;
use super::*;
use crate::durable::{BlobRead, DurableWrite, StorageOpen};
use std::vec::Vec;

/// A mounted card's `newt_selected` slots; `silent` models an absent card,
/// `damaged` a file whose read-only open, like a missing one, loads Empty.
#[derive(Default)]
struct Card {
    slots: [Option<Vec<u8>>; 2],
    unreadable: bool,
    silent: bool,
    damaged: bool,
}
impl Backend for Card {
    fn begin(&mut self, _: &str, _: bool) -> StorageOpen {
        if self.unreadable { StorageOpen::Failed } else { StorageOpen::Opened }
    }
    fn end(&mut self) {}
    fn read_blob(&mut self, key: &str, output: &mut [u8]) -> BlobRead {
        let Some(bytes) = &self.slots[usize::from(key == "slot1")] else { return BlobRead::Missing; };
        output[..bytes.len()].copy_from_slice(bytes);
        BlobRead::Present(bytes.len())
    }
    fn put_bytes(&mut self, _: DurableWrite, key: &str, bytes: &[u8]) -> usize {
        self.slots[usize::from(key == "slot1")] = Some(bytes.to_vec());
        bytes.len()
    }
    fn readback_durable(&self) -> bool { true }
}

fn book(name: &core::ffi::CStr, byte: u8) -> SdResumeRecord {
    SdResumeRecord::new(name, [byte; 32]).unwrap()
}

fn card_with(selected: Option<SdResumeRecord>) -> Card {
    let mut card = Card::default();
    if let Some(selected) = selected {
        assert_eq!(SelectedBookStore::new(&mut card).save(selected), crate::durable::Commit::Saved);
    }
    card
}

/// Boot's restore of the warm copy `warm`, then its check against `card`.
/// Boot carries the sleep's owed commit first; a card that lacks the book
/// arrives here as not `pending`.
fn wake(warm: SdResumeRecord, pending: bool, card: &mut Card) -> (WarmCheck, u16) {
    let mut selection = SelectionAuthority::new();
    assert!(selection.restore_identity(&warm, &mut || {}, &mut || {}));
    *selection.flags_mut() |= flag::UNCONFIRMED | flag::COMMIT_OWED;
    let silent = card.silent;
    let mut observe = CardObservation {
        reading_state_unavailable: &mut |_| silent,
        card_absent: &mut |_| silent,
        count_denied_if_session: &mut |_| {},
        home_cover_changed: &mut |_| {},
    };
    let check = selection.check_warm_selection(card, pending, &mut observe,
        &mut |card| !card.silent && !card.damaged && card.slots.iter().all(Option::is_none));
    (check, selection.flags())
}

fn name(text: &str) -> [u8; crate::library_name::FILENAME_BYTES] {
    let mut name = [0; crate::library_name::FILENAME_BYTES];
    name[..text.len()].copy_from_slice(text.as_bytes());
    name
}

/// Releases `removed` from a selection of `live` (its commit `owed` or not);
/// the card refuses to remove the `refused` record, or reports the selection's
/// removal failed after it happened (`LOST`).
fn release(live: Option<SdResumeRecord>, owed: bool, card: &mut Card, removed: &str,
    refused: &str) -> (bool, Vec<&'static str>, SelectionAuthority) {
    let mut selection = SelectionAuthority::new();
    if let Some(live) = live { assert!(selection.restore_identity(&live, &mut || {}, &mut || {})); }
    if owed { *selection.flags_mut() |= flag::COMMIT_OWED; }
    let mut cleared = Vec::new();
    let released = selection.release_book(card, &name(removed), &mut |card, record| {
        if record == refused { return false; }
        if record == SELECTION { card.slots = [None, None]; }
        if refused == LOST && record == SELECTION { return false; }
        cleared.push(record);
        true
    });
    (released, cleared, selection)
}
const RESUME: &str = "newt_resume";
const SELECTION: &str = "newt_selected";
const LOST: &str = "lost";

#[test]
fn releasing_the_current_book_owes_its_commit_until_the_card_takes_it() {
    let a = book(c"a.epub", 1);
    for (refused, released, cleared) in [("", true, &[RESUME, SELECTION][..]), (LOST, false, &[RESUME])] {
        let mut card = card_with(Some(a));
        let answer = release(Some(a), false, &mut card, "A.EPUB", refused);
        assert_eq!((answer.0, answer.1.as_slice()), (released, cleared), "{refused}");
        let mut selection = answer.2;
        assert!(selection.commit_pending() && !selection.selection_verified(&mut || true), "{refused}");
        // The book stayed after all: the ordinary commit puts it back.
        assert!(selection.commit_selection(&mut card, &mut || true, 0, None));
        assert!(!selection.commit_pending() && selection.selection_verified(&mut || true));
        assert_eq!(SelectedBookStore::new(&mut card).load(), Load::Loaded(a));
    }
    // A record the card refused to remove still holds the book: nothing is owed.
    for (refused, expected_cleared) in [(SELECTION, &[RESUME][..]), (RESUME, &[][..])] {
        let (released, cleared, selection) = release(Some(a), false, &mut card_with(Some(a)), "a.epub", refused);
        assert_eq!((released, cleared.as_slice(), selection.flags()), (false, expected_cleared, flag::ACTIVE), "{refused}");
    }
    // It holds only the removed book as its newest: the live one, in the older
    // slot, no longer has the resume record to restore it.
    let b = book(c"b.epub", 2);
    for (refused, target) in [(SELECTION, "a.epub"), (RESUME, "a.epub"), (RESUME, "c.epub")] {
        let mut card = card_with(Some(b));
        assert_eq!(SelectedBookStore::new(&mut card).save(a), crate::durable::Commit::Saved);
        let (released, _, mut selection) = release(Some(b), false, &mut card, target, refused);
        assert!(!released && selection.commit_pending(), "{refused}/{target}");
        assert!(selection.commit_selection(&mut card, &mut || true, 0, None));
        assert_eq!(SelectedBookStore::new(&mut card).load(), Load::Loaded(b));
    }
}

#[test]
fn a_released_book_is_named_by_no_record_whatever_the_live_choice() {
    let (a, b) = (book(c"a.epub", 1), book(c"b.epub", 2));
    for (case, live, owed, on_card, clears) in [
        ("an owed choice over the removed book", Some(b), true, Some(a), true),
        ("no live selection", None, false, Some(a), true),
        // An interrupted open of a.epub: the card's newest record names it,
        // but boot restored the older one.
        ("a confirmed older record", Some(b), false, Some(a), true),
        ("the card's own choice", Some(b), false, Some(b), false),
        ("a removed owed choice over another book", Some(a), true, Some(b), false),
        ("another book on the card", Some(b), true, Some(book(c"c.epub", 3)), false),
        ("a confirmed older record over another book", Some(b), false, Some(book(c"c.epub", 3)), false),
        ("an empty card", Some(b), true, None, false),
        ("a confirmed live choice on an empty card", Some(b), false, None, false),
    ] {
        let (released, cleared, selection) = release(live, owed, &mut card_with(on_card), "a.epub", "");
        // The resume record can reach an older selection of a.epub, so it goes
        // even when the newest names another book.
        assert_eq!((released, cleared.as_slice()),
            (true, if clears { &[RESUME, SELECTION][..] } else { &[RESUME] }), "{case}");
        let matches_live = live.is_some() && on_card == live;
        assert_eq!(selection.commit_pending(), live.is_some() && (owed || clears || !matches_live), "{case}");
    }
}

#[test]
fn a_silent_card_keeps_the_book_and_its_selection() {
    let b = book(c"b.epub", 2);
    let mut unread = Card { unreadable: true, ..Card::default() };
    for refused in [RESUME, ""] {
        let answer = release(Some(b), false, &mut unread, "a.epub", refused);
        assert_eq!((answer.0, answer.1.as_slice(), answer.2.flags()), (false, &[][..], flag::ACTIVE));
    }
}

#[test]
fn a_confirmed_warm_copy_yields_to_the_cards_own_selection() {
    let warm = book(c"a.epub", 1);
    for (case, selected) in [
        ("another card's book", Some(book(c"b.epub", 2))),
        ("same name, other bytes", Some(book(c"a.epub", 2))),
        ("a card with no current book", None),
    ] {
        let mut card = card_with(selected);
        let answer = selected.map_or(Load::Empty, Load::Loaded);
        assert_eq!(wake(warm, false, &mut card).0, WarmCheck::Replaced(answer), "{case}");
        // Negative control: a choice whose commit was owed is kept, still
        // owed, and reported as not verified, exactly as before.
        let (check, flags) = wake(warm, true, &mut card);
        assert_eq!(check, WarmCheck::Kept, "{case}");
        assert_eq!(flags & (flag::SAVE_FAILED | flag::COMMIT_OWED), flag::SAVE_FAILED | flag::COMMIT_OWED, "{case}");
    }
    // Only the newest slot answers: an older one naming the warm book is
    // history, not the card's current choice.
    let newer = book(c"b.epub", 2);
    let mut history = card_with(Some(warm));
    assert_eq!(SelectedBookStore::new(&mut history).save(newer), crate::durable::Commit::Saved);
    assert_eq!(wake(warm, false, &mut history).0, WarmCheck::Replaced(Load::Loaded(newer)));
    let (check, flags) = wake(warm, true, &mut history);
    assert_eq!(check, WarmCheck::Kept);
    assert_eq!(flags & (flag::SAVE_FAILED | flag::COMMIT_OWED), flag::SAVE_FAILED | flag::COMMIT_OWED);
}

#[test]
fn the_same_selection_or_an_inconclusive_card_keeps_the_warm_copy() {
    let warm = book(c"a.epub", 1);
    for pending in [false, true] {
        // The card holds the choice: verified, so nothing stays owed.
        let (check, flags) = wake(warm, pending, &mut card_with(Some(warm)));
        assert_eq!(check, WarmCheck::Kept);
        assert_eq!(flags & (flag::SAVE_FAILED | flag::UNCONFIRMED | flag::COMMIT_OWED), 0);

        // No answer: the card is missing, and a pending commit stays owed
        // for the next sleep.
        let (check, flags) = wake(warm, pending, &mut Card { silent: true, ..Card::default() });
        assert_eq!(check, WarmCheck::Kept);
        assert_ne!(flags & flag::CARD_MISSING, 0);
        assert_eq!(flags & flag::COMMIT_OWED != 0, pending);

        let mut damaged = Card { damaged: true, ..Card::default() };
        let mut unreadable = Card { unreadable: true, ..Card::default() };
        let mut corrupt = card_with(Some(book(c"b.epub", 2)));
        for slot in corrupt.slots.iter_mut().flatten() { slot[140] ^= 1; }
        for (case, card) in [("damaged", &mut damaged), ("unreadable", &mut unreadable), ("corrupt", &mut corrupt)] {
            let (check, flags) = wake(warm, pending, card);
            assert_eq!(check, WarmCheck::Kept, "{case}");
            assert_ne!(flags & flag::SAVE_FAILED, 0, "{case}");
            assert_eq!(flags & flag::CARD_MISSING, 0, "{case}");
            assert_eq!(flags & flag::COMMIT_OWED != 0, pending, "{case}");
        }
    }
}
