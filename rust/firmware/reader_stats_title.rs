// SPDX-License-Identifier: MIT
//! Optional history metadata. Only a verified, already-open source can supply
//! the OPF. The index retains a title but has no author.
use super::*;
use newt_core::{
    reading_stats::{StatsState, finished, DAY_UNSET},
    reading_stats_store::{StatsBackend, StatsLoad, StatsStore},
    xml_session::SourcePolicy, zip_window::source::BookSource,
};

struct Stop<'a>(&'a dyn StatsRequest);
impl SourcePolicy for Stop<'_> {
    fn cancelled(&self) -> bool { self.0.cancelled() }
    fn result(&self, ok: bool) -> bool { ok && !self.cancelled() }
}

impl<N: nvs::Native> MountedCheckpoint<'_, N> {
    #[inline(never)]
    pub(crate) fn retain_title<'io, P: CardPort>(
        &mut self, io: &'io UiIo, card: &mut P,
        resources: &mut Resources<'_, '_, '_, '_, '_, P::Port<'io>>,
        source: &mut dyn BookSource, digest: &Digest, request: &dyn StatsRequest,
    ) {
        if request.cancelled() || self.facts.barrier_owed()
            || self.checkpoint.acknowledged_for(digest).is_none() { return; }
        let mut access = resources.pages.0.access();
        let mut medium = MountedStateMedium::new(io, Some(&mut access));
        let mut native = card.port(io);
        let mut store = ReadingStateRouter::new(NvsBlobBackend::new(&mut *self.nvs),
            &mut *self.facts, &mut medium, &mut native);
        capture(&mut store, resources.storage, &mut resources.parser, source, digest, request);
    }
}

#[inline(never)]
fn capture<B: StatsBackend>(
    store: &mut B, storage: &mut Storage<'_>, parser: &mut Expat,
    source: &mut dyn BookSource, digest: &Digest, request: &dyn StatsRequest,
) {
    let mut stats = StatsStore::new(store);
    // A change to OPF metadata changes the full digest. A matching record
    // never needs another parse or write, even across cold boots.
    if stats.load_title(digest, |_, _| {}) != StatsLoad::Absent || request.cancelled() { return; }
    let mut state = StatsState::default();
    if stats.load_ledger(&mut state) != StatsLoad::Loaded || request.cancelled() { return; }
    let Some(ledger) = state.seeded().filter(|l| l.leases(digest)) else { return };
    let facts = ledger.lease_facts();
    if facts.first_day == DAY_UNSET && !finished(facts) { return; }

    // Keep both the native display and the retained stylesheet intact.
    let _ = storage.with_frame_scratch(|scratch| {
        newt_phased_reader::phase_storage::book_metadata(source, parser, &Stop(request), scratch,
            |title, author| {
                if let Some(effects) = StatsStore::<B>::begin_effects(Some(&mut || request.cancelled())) {
                    let _ = stats.save_title(&effects, digest, title, author);
                }
            })
    });
}
