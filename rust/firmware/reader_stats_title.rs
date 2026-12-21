// SPDX-License-Identifier: MIT
//! Optional history metadata. Only a verified, already-open source can supply
//! the OPF. The index retains a title but has no author.
use super::*;
use newt_reader_ui::ReaderSource;
use newt_core::{
    admission::Yield, producer_policy::ProducerReceipt, reading_stats::StatsState,
    reading_stats_store::{StatsBackend, StatsLoad, StatsSave, StatsStore, StatsTitle},
    tracker::TitleCapture, xml_session::SourcePolicy, zip_window::source::BookSource,
};

#[derive(Clone, Copy)]
pub(super) enum TitleWork<'a> {
    Label,
    Backfill(Yield<'a>),
}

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
    pub(super) fn retain_title<'io, P: CardPort>(
        &mut self, io: &'io UiIo, card: &mut P,
        resources: &mut Resources<'_, '_, '_, '_, '_, P::Port<'io>>,
        source: &mut impl newt_reader_ui::SourceOperations, digest: &Digest, request: &BookRequest<'_>,
        work: TitleWork<'_>,
    ) -> TitleCapture {
        if request.cancelled() || self.facts.barrier_owed() || !source.source_verified() || source.digest() != *digest
            || self.checkpoint.acknowledged_for(digest).is_none() { return TitleCapture::Settled; }
        let mut capture = |book: Source<'_, '_>| {
            self.capture(io, card, resources, book, digest, request, work)
        };
        source.with_producer_source(|s| s.map(|s| capture(Source::Reader(s))))
            .unwrap_or_else(|| capture(Source::Strict(source)))
    }

    // One implementation for all three source routes through the reader loop.
    #[inline(never)]
    fn capture<'io, P: CardPort>(
        &mut self, io: &'io UiIo, card: &mut P,
        resources: &mut Resources<'_, '_, '_, '_, '_, P::Port<'io>>,
        book: Source<'_, '_>, digest: &Digest, request: &BookRequest<'_>, work: TitleWork<'_>,
    ) -> TitleCapture {
        // Index queries use the same Pages owner between the two state loans.
        if !resources.pages.0.access().release_for_state() { return TitleCapture::Settled; }
        let mut medium = MountedStateMedium::<P::Port<'io>>::new(io, None);
        let mut native = card.port(io);
        let mut store = ReadingStateRouter::new(NvsBlobBackend::new(&mut *self.nvs),
            &mut *self.facts, &mut medium, &mut native);
        let mut stats = StatsStore::new(&mut store);
        let mut title = StatsTitle::new(digest, b"", b"");
        let work = match stats.load_title_record(digest, &mut title) {
            StatsLoad::Absent => TitleWork::Label,
            StatsLoad::Loaded if !title.has_identity() => match work {
                TitleWork::Label => return TitleCapture::Pending,
                TitleWork::Backfill(_) => work,
            },
            StatsLoad::Unavailable => return TitleCapture::Settled,
            _ => return TitleCapture::Checked,
        };
        if request.cancelled() || !leased(&mut stats, digest) { return TitleCapture::Settled; }

        // Save the label in its own turn. Only an idle pass over an
        // already durable label may walk the spine for its optional ID.
        let stop = Stop(&|| request.cancelled() || (request.input_pending)());
        let result = resources.storage.with_frame_scratch(|scratch| {
            book.verified_read(|source| {
                let TitleWork::Backfill(on_yield) = work else {
                    return newt_phased_reader::phase_storage::book_metadata(&mut MetadataSource(source, &stop),
                        &mut resources.parser, &stop, scratch,
                        |t, a| title = StatsTitle::new(digest, t, a)).is_some() && title.has_title();
                };
                let Some(id) = compute_id(source, digest, resources.pages, &mut resources.parser,
                    &stop, on_yield, scratch) else { return false; };
                title.set_content_id_v2(&id);
                true
            })
        });
        if stop.cancelled() { return TitleCapture::Settled; }
        if result != Ok(true) { return TitleCapture::Checked; }
        if !resources.pages.0.access().release_for_state() || !persist(&mut stats, &mut title, request) {
            return TitleCapture::Settled;
        }
        match work { TitleWork::Label => TitleCapture::Pending, TitleWork::Backfill(_) => TitleCapture::Checked }
    }
}

enum Source<'a, 's> {
    Reader(&'a mut ReaderSource<'s>),
    Strict(&'a mut dyn BookSource),
}

impl Source<'_, '_> {
    // Receipt-backed reads check every consumed block and close their read
    // scope before a result can escape. Strict opens already hashed this FD.
    fn verified_read(self, read: impl FnOnce(&mut dyn BookSource) -> bool) -> bool {
        match self {
            Self::Strict(raw) => read(raw),
            Self::Reader(source) => {
                let (status, fresh) = source.with_producer_read(|revision| {
                    if read(revision) && revision.producer_receipt_live() { Status::Ok } else { Status::Stale }
                });
                status == Status::Ok && fresh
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
    parser: &mut Expat, stop: &Stop<'_>, on_yield: Yield<'_>, scratch: &mut [u8],
) -> Option<Digest> {
    // SAFETY: the reader holds the live Board on the UI task under the pinned
    // SDK. This independent context is dropped before persistence.
    let mut hash = unsafe { crate::reader_hash::MbedHasher::new(None) };
    newt_phased_reader::phase_storage::content_id_v2(&mut MetadataSource(source, stop),
        digest, pages, parser, stop, on_yield, scratch, &mut hash).ok()
}
