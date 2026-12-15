// SPDX-License-Identifier: MIT
//! Optional history metadata. Only a verified, already-open source can supply
//! the OPF. The index retains a title but has no author.
use super::*;
use newt_reader_ui::ReaderSource;
use newt_core::{
    producer_policy::{ProducerReceipt, Stop as ProducerStop}, reading_stats::StatsState,
    reading_stats_store::{StatsBackend, StatsLoad, StatsSave, StatsStore, StatsTitle},
    xml_session::SourcePolicy, zip_window::source::BookSource,
};

struct Stop<'a>(&'a dyn Fn() -> bool);
impl SourcePolicy for Stop<'_> {
    fn cancelled(&self) -> bool { (self.0)() }
    fn result(&self, ok: bool) -> bool { ok && !self.cancelled() }
}

// The selected file watches the reader deadline. A queued key must also
// stop an idle ZIP directory walk, before it reaches the XML parser.
struct MetadataSource<'a>(&'a mut dyn BookSource, &'a Stop<'a>);
impl BookSource for MetadataSource<'_> {
    fn size(&self) -> u64 { self.0.size() }
    fn read_at(&mut self, at: u64, out: &mut [u8]) -> i32 {
        if self.1.cancelled() { -1 } else { self.0.read_at(at, out) }
    }
}

impl<N: nvs::Native> MountedCheckpoint<'_, N> {
    #[inline(never)]
    pub(crate) fn retain_title<'io, P: CardPort>(
        &mut self, io: &'io UiIo, card: &mut P,
        resources: &mut Resources<'_, '_, '_, '_, '_, P::Port<'io>>,
        source: &mut impl newt_reader_ui::SourceOperations, digest: &Digest, request: &BookRequest<'_>,
        producer: &ProducerCallbacks<'_>,
    ) -> bool {
        if request.cancelled() || self.facts.barrier_owed() || !source.source_verified() || source.digest() != *digest
            || self.checkpoint.acknowledged_for(digest).is_none() { return false; }
        let mut capture = |book: Source<'_, '_>| {
            self.capture(io, card, resources, book, digest, request, producer)
        };
        source.with_producer_source(|s| s.map(|s| capture(Source::Reader(s))))
            .unwrap_or_else(|| capture(Source::Strict(source)))
    }

    // One implementation for all three source routes through the reader loop.
    #[inline(never)]
    fn capture<'io, P: CardPort>(
        &mut self, io: &'io UiIo, card: &mut P,
        resources: &mut Resources<'_, '_, '_, '_, '_, P::Port<'io>>,
        mut book: Source<'_, '_>, digest: &Digest, request: &BookRequest<'_>, producer: &ProducerCallbacks<'_>,
    ) -> bool {
        // Index queries use the same Pages owner between the two state loans.
        if !resources.pages.0.access().release_for_state() { return false; }
        let mut medium = MountedStateMedium::<P::Port<'io>>::new(io, None);
        let mut native = card.port(io);
        let mut store = ReadingStateRouter::new(NvsBlobBackend::new(&mut *self.nvs),
            &mut *self.facts, &mut medium, &mut native);
        let mut stats = StatsStore::new(&mut store);
        let mut title = StatsTitle::new(digest, b"", b"");
        let missing = match stats.load_title_record(digest, &mut title) {
            StatsLoad::Absent => true,
            StatsLoad::Loaded if !title.has_identity() => false,
            StatsLoad::Unavailable => return false,
            _ => return true,
        };
        if request.cancelled() || !leased(&mut stats, digest) { return false; }

        // Mark finished runs in a foreground duty. Poll queued input there
        // too, independently of the reader's existing deadline and Back key.
        let began = (request.now)();
        let stop = Stop(&|| request.cancelled() || (producer.stop)(began) == ProducerStop::Interrupted);
        let result = resources.storage.with_frame_scratch(|scratch| {
            if missing {
                let mut read = |raw: &mut dyn BookSource| {
                    newt_phased_reader::phase_storage::book_metadata(&mut MetadataSource(raw, &stop),
                        &mut resources.parser, &stop, scratch,
                        |t, a| title = StatsTitle::new(digest, t, a))
                };
                let parsed = match &mut book {
                    Source::Reader(s) => s.with_held_source(read).flatten(),
                    Source::Strict(s) => read(*s),
                };
                if parsed.is_none() { return false; }
            }
            if stop.cancelled() { return false; }
            let id = book.verified_read(|source| {
                compute_id(source, digest, resources.pages, &mut resources.parser, &stop, producer.yield_now, scratch)
            });
            if let Some(id) = id { title.set_content_id_v2(&id); }
            // An unreadable later chapter must not cost a new book its label.
            missing || title.has_identity()
        });
        if stop.cancelled() { return false; }
        if result != Ok(true) { return true; }
        if !resources.pages.0.access().release_for_state() { return false; }
        persist(&mut stats, &mut title, request)
    }
}

enum Source<'a, 's> {
    Reader(&'a mut ReaderSource<'s>),
    Strict(&'a mut dyn BookSource),
}

impl Source<'_, '_> {
    // Receipt-backed reads check every consumed block and close their read
    // scope before a result can escape. Strict opens already hashed this FD.
    fn verified_read(self, read: impl FnOnce(&mut dyn BookSource) -> Option<Digest>) -> Option<Digest> {
        match self {
            Self::Strict(raw) => read(raw),
            Self::Reader(source) => {
                let mut id = None;
                let (status, fresh) = source.with_producer_read(|revision| {
                    id = read(revision);
                    if id.is_some() && revision.producer_receipt_live() { Status::Ok } else { Status::Stale }
                });
                id.filter(|_| status == Status::Ok && fresh)
            }
        }
    }
}

// Release the ledger and its slot buffers before entering the ZIP parser.
#[inline(never)]
fn leased<B: StatsBackend>(stats: &mut StatsStore<'_, B>, digest: &Digest) -> bool {
    let mut state = StatsState::default();
    stats.load_ledger(&mut state) == StatsLoad::Loaded
        && state.seeded().is_some_and(|l| l.leases(digest))
}

#[inline(never)]
fn persist<B: StatsBackend>(stats: &mut StatsStore<'_, B>, title: &mut StatsTitle,
    request: &dyn StatsRequest) -> bool {
    let Some(effects) = StatsStore::<B>::begin_effects(Some(&mut || request.cancelled())) else { return false; };
    matches!(stats.save_title(&effects, title), StatsSave::Saved | StatsSave::Corrupt | StatsSave::Unsupported)
}

#[inline(never)]
fn compute_id(
    source: &mut dyn BookSource, digest: &Digest, pages: &mut impl newt_phased_reader::phase_storage::ReadScope,
    parser: &mut Expat, stop: &Stop<'_>, on_yield: newt_core::admission::Yield<'_>, scratch: &mut [u8],
) -> Option<Digest> {
    // SAFETY: the reader holds the live Board on the UI task under the pinned
    // SDK. This independent context is dropped before persistence.
    let mut hash = unsafe { crate::reader_hash::MbedHasher::new(None) };
    newt_phased_reader::phase_storage::content_id_v2(&mut MetadataSource(source, stop),
        digest, pages, parser, stop, on_yield, scratch, &mut hash).ok()
}
