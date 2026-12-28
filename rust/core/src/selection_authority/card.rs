//! Frozen cardSilent/checkSelection; physical effects are short required loans.
use super::{SelectionAuthority, flag};
use crate::{durable::{Backend, Codec, Load}, library_name::name_bytes, sd_resume::SdResumeRecord,
    selected_book::{SelectedBookCodec, SelectedBookStore}, sleep_intent::SleepResumeCodec};

/// Boot's answer for a warm RTC selection checked against the mounted card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarmCheck {
    /// The warm copy stays, with the card's verdict in the flags.
    Kept,
    /// The card's own answer is authority: its book, or `Empty` for none.
    Replaced(Load<SdResumeRecord>),
}

fn same_selection(a: &SdResumeRecord, b: &SdResumeRecord) -> bool {
    name_bytes(&a.filename) == name_bytes(&b.filename) && a.digest == b.digest
}

/// Real reading-state/card/session observations, supplied per operation. No
/// fallback when allocation/mount/session is absent: caller implements the
/// frozen actual test. count_denied_if_session checks the OPTIONAL session.
pub struct CardObservation<'op, B> {
    pub reading_state_unavailable: &'op mut dyn FnMut(&B) -> bool,
    pub card_absent: &'op mut dyn FnMut(&mut B) -> bool,
    pub count_denied_if_session: &'op mut dyn FnMut(&mut B),
    pub home_cover_changed: &'op mut dyn FnMut(&mut B),
}

impl SelectionAuthority {
    fn deny_page_cache<B>(&mut self, backend: &mut B, card: &mut CardObservation<'_, B>) {
        // PageCacheAdmission::Denied == 1; Pending == 0, Spent == 2, Granted == 3.
        self.flags = (self.flags & !flag::PAGE_CACHE_MASK) | (1 << 9);
        if self.has(flag::PAGE_CACHE_VISIT) { (card.count_denied_if_session)(backend); }
    }
    /// Frozen cardAbsent: a gone card also denies page production and makes
    /// Home forget its cover facts.
    pub fn card_absent<B>(&mut self, backend: &mut B, card: &mut CardObservation<'_, B>) -> bool {
        let absent = (card.card_absent)(backend);
        if absent {
            self.deny_page_cache(backend, card);
            (card.home_cover_changed)(backend);
        }
        absent
    }
    fn card_silent<B, V>(&mut self, result: &Load<V>, backend: &mut B,
        card: &mut CardObservation<'_, B>) -> bool {
        if !matches!(result, Load::Loaded(_) | Load::Empty) { self.deny_page_cache(backend, card); }
        !matches!(result, Load::Loaded(_)) && (card.reading_state_unavailable)(backend)
            && (matches!(result, Load::Empty) || self.card_absent(backend, card))
    }
    pub fn check_selection<B: Backend>(&mut self, backend: &mut B,
        verification_pending: &mut dyn FnMut() -> bool, card: &mut CardObservation<'_, B>) -> bool {
        if verification_pending() { return true; }
        if !self.has(flag::UNCONFIRMED) { return true; }
        let result = SelectedBookStore::new(backend).load();
        self.check_loaded(&result, backend, card)
    }
    /// Boot's check of the warm RTC copy it restored, from one read of the
    /// card's record. RTC is only a checked copy: unless its commit was still
    /// `pending` at sleep, it yields to a card that names another book, or
    /// that answers it holds no selection file (`no_file`), as after a swap
    /// while asleep. A pending choice keeps its commit owed, stays and is
    /// reported as not verified; a silent card or a damaged, unreadable or
    /// corrupt record keeps the warm copy too.
    pub fn check_warm_selection<B: Backend>(&mut self, backend: &mut B, pending: bool,
        card: &mut CardObservation<'_, B>, no_file: &mut dyn FnMut(&mut B) -> bool) -> WarmCheck {
        self.set(flag::COMMIT_OWED, pending);
        let result = SelectedBookStore::new(backend).load();
        let replaced = !pending && match &result {
            Load::Loaded(durable) => !same_selection(&self.identity, durable),
            Load::Empty => no_file(backend),
            _ => false,
        };
        if replaced { return WarmCheck::Replaced(result); }
        if !self.check_loaded(&result, backend, card) { self.set(flag::CARD_MISSING, true); }
        // The card holds the choice: no commit stays owed.
        if !self.has(flag::UNCONFIRMED) { self.set(flag::COMMIT_OWED, false); }
        WarmCheck::Kept
    }
    fn check_loaded<B: Backend>(&mut self, result: &Load<SdResumeRecord>, backend: &mut B,
        card: &mut CardObservation<'_, B>) -> bool {
        let silent = self.card_silent(result, backend, card);
        let matching = !silent && matches!(result, Load::Loaded(durable) if same_selection(&self.identity, durable));
        self.set(flag::SAVE_FAILED, !silent && !matching);
        self.set(flag::UNCONFIRMED, silent || self.has(flag::SAVE_FAILED));
        if !self.has(flag::UNCONFIRMED) && !backend.readback_durable() {
            self.set(flag::UNCONFIRMED | flag::COMMIT_OWED, true);
        }
        !silent
    }
    /// Whether the live selection is the book file `name`; FAT ignores case.
    pub fn selects(&self, name: &[u8]) -> bool {
        self.active() && self.identity.filename.eq_ignore_ascii_case(name)
    }
    /// Clears the card's records of book file `name` before the file goes, so a
    /// power cut cannot leave them naming a missing book. False when the card
    /// does not answer or refuses: the file must stay.
    ///
    /// The card's newest selection decides, not the live choice: they differ
    /// after a refused save or an interrupted open. Only the resume record can
    /// reach an older selection, so it always goes; without it, the next cold
    /// boot opens Home. When the newest no longer holds the live book, its
    /// commit is owed, so a removal the card refuses next does not lose it.
    pub fn release_book<B: Backend>(&mut self, backend: &mut B, name: &[u8],
        remove: &mut dyn FnMut(&mut B, &'static str) -> bool) -> bool {
        let loaded = SelectedBookStore::new(backend).load();
        let named = match &loaded {
            Load::Loaded(newest) => newest.filename.eq_ignore_ascii_case(name),
            Load::Failed => return false,
            _ => self.selects(name),
        };
        let resume_removed = remove(backend, SleepResumeCodec::NAMESPACE);
        let removed = resume_removed && (!named || remove(backend, SelectedBookCodec::NAMESPACE));
        // Without a guaranteed resume record, only a matching newest slot can restore the live book.
        if self.active() && ((named && removed) || !matches!(
            if named && resume_removed { SelectedBookStore::new(backend).load() } else { loaded },
            Load::Loaded(newest) if same_selection(&self.identity, &newest))) {
            self.set(flag::COMMIT_OWED | flag::UNCONFIRMED, true);
        }
        removed
    }
    pub fn matches_durable_selection<B: Backend>(&self, backend: &mut B) -> bool {
        self.active() && matches!(SelectedBookStore::new(backend).load_book(self.book_id()),
            Load::Loaded(value) if value.digest == self.identity.digest)
    }
    pub fn reconcile_verified_selection<B: Backend>(&mut self, backend: &mut B,
        verified: &mut dyn FnMut() -> bool, pending: &mut dyn FnMut() -> bool,
        card: &mut CardObservation<'_, B>) -> bool {
        if !self.active() { return !self.selection_blocked(); }
        if !verified() { return false; }
        self.check_selection(backend, pending, card);
        self.selection_verified(verified)
    }
}

#[cfg(test)]
#[path = "card_tests.rs"]
mod tests;
