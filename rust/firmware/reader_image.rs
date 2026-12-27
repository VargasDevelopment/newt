// SPDX-License-Identifier: MIT
//! Persistent selection/source state with reader backing admitted per open.
//! Physical helpers borrow app_image's one display receipt; no view retains
//! the Board, a parser, a backend or a policy callback between operations.
use core::ffi::CStr;
use newt_c3_board::reader_memory::{ReaderMemory, View};
use newt_core::{durable::Load,
    progress::Progress, sd_resume::SdResumeRecord,
    selection_authority::SelectionAuthority};
use newt_device_ui::HomeData;
use newt_sdk_heap::Fixed;
use crate::reader_book::{ReaderCheckpoint, ReadingStatsRuntime};
use crate::retained_runtime::wake::WakeEvidence;
use newt_core::{reader_scheduler::YieldCadence, save_notice::ReadingSaveNotice};
use newt_core::{reading_stats::{BookFacts, BookFinish, book_finish},
    reading_stats_service::{StatsResult, stored_book_facts}, reading_stats_store::StatsBackend};
use crate::reader_selected_source as selected;
#[path = "reader_image_session.rs"]
mod session;
#[path = "reader_image_memory.rs"]
mod memory;
use memory::{ReaderBacking, ReadingView};

// A newly moved place saves 5 s after its last attempt; an unmoved or already-tried place waits 30 s.
const POSITION_CHECKPOINT_MS: u32 = 5000;
const PERIODIC_CHECKPOINT_MS: u32 = 30000;
// The least time between deferred rewrites of Home's chapter and progress
// records after idle reading saves: rewriting them after every 5 s save would
// hold back page building. An explicit save writes them at once, as may the
// first save after an open made by page building. It does not bound their
// age. A refused rewrite waits for the next reading save, so they can stay
// older for as long as writes fail. Leaving the book and sleep also try once,
// after the place.
const HOME_METADATA_MS: u32 = 30000;
#[path = "reader_image_sample.rs"]
#[cfg(feature = "embedded-sample")]
mod sample;
#[path = "reader_image_sample_action.rs"]
#[cfg(feature = "embedded-sample")]
mod sample_action;
#[path = "reader_image_sample_paint.rs"]
#[cfg(feature = "embedded-sample")]
mod sample_paint;
#[path = "reader_image_boot.rs"]
mod boot;
#[cfg(feature = "hub")]
#[path = "reader_image_hub.rs"]
mod hub;
#[cfg(feature = "hub")]
#[path = "reader_image_hub_demo.rs"]
mod hub_demo;
#[path = "reader_image_home.rs"]
mod projection;
#[path = "reader_image_exit.rs"]
mod exit;
#[path = "reader_image_checkpoint.rs"]
mod checkpoint;
#[path = "reader_image_metadata.rs"]
mod metadata;
#[path = "reader_image_home_stats.rs"]
mod home_stats;
#[path = "reader_image_hash.rs"]
mod crossink_hash;
#[path = "reader_image_producer.rs"]
mod producer;
#[path = "reader_image_index.rs"]
mod index;
#[path = "reader_image_sources.rs"]
mod sources;
#[path = "reader_image_operation.rs"]
mod operation;
#[path = "reader_image_idle_save.rs"]
mod idle_save;
#[path = "reader_image_drive.rs"]
mod drive;
#[path = "reader_image_hints.rs"]
mod hints;
#[path = "reader_index_invalidation.rs"]
mod index_invalidation;
#[path = "reader_image_verification.rs"]
mod verification;
#[path = "reader_image_changed.rs"]
mod changed;
#[path = "reader_image_action.rs"]
mod action;
#[path = "reader_image_preferences.rs"]
mod preferences;
#[path = "reader_image_profile.rs"]
mod profile;
#[path = "reader_image_wake.rs"]
mod wake;
#[path = "reader_image_picture.rs"]
mod picture;
#[path = "reader_image_picture_native.rs"]
mod picture_native;
#[path = "reader_image_picture_work.rs"]
mod picture_work;
#[path = "reader_standalone_open.rs"]
mod standalone_open;
#[path = "reader_book_titles.rs"]
mod book_titles;
#[path = "reader_book_details.rs"]
pub(crate) mod book_details;
pub(crate) use book_titles::resolve_titles;
#[path = "reader_image_open.rs"]
mod open;
use open::OpenOrigin;
#[path = "reader_image_work.rs"]
mod work;
#[path = "reader_image_paint.rs"]
mod paint;
#[path = "reader_image_purge.rs"]
mod purge;
#[path = "reader_cover_idle.rs"]
pub mod cover_idle;
#[path = "cover_resume.rs"]
mod cover_resume;
#[path = "reader_cover_producer.rs"]
mod cover_producer;
#[path = "reader_image_app.rs"]
mod app;
#[path = "reader_image_picture_slot.rs"]
mod picture_slot;

pub(crate) type MemoryLoan<'m, 'p> = newt_c3_board::reader_memory::Loan<'m, 'p>;

fn millis() -> u32 {
    // SAFETY: image operations run only after SDK startup has initialized the
    // program-lifetime `esp_timer` runtime (independent of Board's UI loan).
    unsafe { newt_c3_board::millis() }
}

/// Frozen SdLibrary::sameBook: two current stats and two existing hint records,
/// one at a time. A miss never falls back to hashing either book's contents.
pub fn same_books(io: &newt_native_io::UiIo, kept: &[u8], copy: &[u8]) -> bool {
    // Frozen cacheRoute(...,{}) supplies no cancellation hook for sameBook.
    struct LibraryScan;
    impl newt_native_storage::Authority for LibraryScan { fn cancelled(&self) -> bool { false } }
    let mut digests = [[0; 32]; 2];
    for (name, digest) in [kept, copy].into_iter().zip(&mut digests) {
        let mut buf = [0; BOOK_PATH_BYTES];
        let Some(path) = book_path(name, &mut buf) else { return false };
        if !verified_name_digest(io, name, path, &LibraryScan, digest) { return false; }
    }
    digests[0] == digests[1]
}

const BOOK_PATH_BYTES: usize = b"/newt-sd/Newt/Books".len() + 2 + newt_core::library_name::FILENAME_BYTES;

#[inline(never)]
fn book_path<'a>(name: &[u8], buf: &'a mut [u8; BOOK_PATH_BYTES]) -> Option<&'a str> {
    if !newt_library_current::library_book_path(Some(b"/newt-sd/Newt/Books\0"), Some(name), Some(buf)) {
        return None;
    }
    core::ffi::CStr::from_bytes_until_nul(buf).ok()?.to_str().ok()
}

pub(crate) fn book_route_key<'a>(name: &[u8], key: &'a mut [u8; 64]) -> Option<&'a str> {
    let filename = newt_core::library_name::name_bytes(name)
        .and_then(|name| core::str::from_utf8(name).ok())?;
    let mut hash = crate::reader_hash::PackageHasher::from_live_sdk();
    crate::reader_book::route_key(filename, &mut hash, key)
}

#[inline(never)]
pub(crate) fn lookup_name_digest(io: &newt_native_io::UiIo, name: &[u8], path: &str,
    cancel: &dyn newt_native_storage::Authority, digest: &mut [u8; 32],
) -> newt_native_storage::SourceHintLookup {
    use newt_native_storage::{Kind, Native, ReaderSourceHints,
        ReaderSourceHintsState, RouteState, SourceChangeHints, SourceHintLookup};
    let mut key = [0; 64];
    let Some(key) = book_route_key(name, &mut key) else { return SourceHintLookup::Error; };
    let mut native = io.port();
    let Ok(stat) = native.stat(path, false) else { return SourceHintLookup::Error; };
    if stat.kind != Kind::Regular || stat.size < 0 { return SourceHintLookup::Error; }
    let hints = SourceChangeHints { bytes: stat.size as u64, modified: stat.seconds };
    let state = RouteState::new(crate::reader_book::CACHE_ROOT, key);
    let route = state.lend(cancel, millis);
    let mut state = ReaderSourceHintsState::new(&mut native, &route);
    let lookup = match ReaderSourceHints::lend(&mut state, &mut native, &route) {
        Ok(mut record) => record.lookup(hints, digest),
        Err(_) => SourceHintLookup::Error,
    };
    let closed = state.close(&mut native, &route);
    if closed.is_ok_and(|outcome| outcome.clean) { lookup } else { SourceHintLookup::Error }
}

fn verified_name_digest(io: &newt_native_io::UiIo, name: &[u8], path: &str,
    cancel: &dyn newt_native_storage::Authority, digest: &mut [u8; 32],
) -> bool {
    lookup_name_digest(io, name, path, cancel, digest) == newt_native_storage::SourceHintLookup::Matched
}

/// RAM-only reading position preserved across back-to-back layout reflows.
#[derive(Clone, Copy, Eq, PartialEq)]
struct ReflowAnchor {
    book: core::num::NonZeroU64,
    locator: newt_core::progress::Locator,
}

/// A live turn or jump stopped and closed the owner, but its progress stays
/// savable: the next Back, Sleep or auto-sleep exit checkpoints the retained
/// position through the closed owner (#103).
#[derive(Clone, Copy, Eq, PartialEq)]
enum ClosedExit {
    None,
    /// Back or Power cancelled the action; only that queued exit runs next.
    Cancelled,
    /// The action timed out; Back and Sleep exit without the live-reader loan.
    TimedOut,
}

/// The four reader allocations exist only while an admitted reader owns them.
/// Nothing in this owner borrows the Board, panel, native backend or authority.
pub struct Runtime {
    memory: ReaderBacking,
    // Frozen main's readerUi survives SampleReader::close and failed admission.
    reader_ui: newt_reader_ui::ReaderUiState,
    pub(crate) selection: SelectionAuthority,
    pub(crate) saved: Progress,
    projection: projection::Projection,
    picture: &'static mut newt_core::resume_picture::Mark,
    source: Option<Fixed<selected::SelectedSource>>,
    session: Option<Fixed<session::Session>>,
    checkpoint: ReaderCheckpoint,
    statistics: ReadingStatsRuntime,
    crosspoint_mount: u16,
    recovery: Option<crate::reader_book::PendingRecovery>,
    receipt_rebuilds: open::ReceiptRebuilds,
    reflow_anchor: Option<ReflowAnchor>,
    #[cfg(feature = "embedded-sample")]
    sample_kept: bool,
    saves: ReadingSaveNotice,
    cadence: YieldCadence,
    wake: WakeEvidence,
    cover_generation: u32,
    reading_refresh: newt_core::refresh::ReadingRefresh,
    standalone_status: newt_core::zip_container::Status,
    restore_failure: newt_reader_ui::RestoreFailure,
    progress_ready: bool,
    index_trim_owed: bool,
    legacy_sweep: newt_native_storage::page_entry_census::LegacySweep,
    /// One immediate publication attempt. The selection flag owns later retries.
    accept_open: bool,
    closed_exit: ClosedExit,
    /// An action timed out over a live book: the next operation reloads the
    /// receipt its refused reads invalidated (#228).
    receipt_reload_owed: bool,
    #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
    first_paint: bool,
    exit_metadata_idle_timeouts: u8,
    exit_metadata: Option<Fixed<crate::reader_exit_metadata::ExitMetadata>>,
    settings: newt_reader_ui::ViewSettings,
    last_progress: core::cell::Cell<u32>,
    metadata_at: u32,
    idle: cover_idle::CoverIdleState,
    #[cfg(feature = "hub")]
    hub: hub_demo::Demo,
    #[cfg(feature="dev-usb")]
    cover_observation: cover_producer::observation::Pending,
}

/// The app owns scalar selection/recovery state; each reader open admits its
/// existing four allocations, and close releases them before returning Home.
pub fn with_runtime<R>(title: &'static mut core::mem::MaybeUninit<[u8; 256]>,
    home: &'static mut core::mem::MaybeUninit<HomeData<'static>>,
    picture: &'static mut core::mem::MaybeUninit<newt_core::resume_picture::Mark>,
    work: impl FnOnce(&mut Runtime) -> R,
) -> R {
    work(&mut Runtime::new(title, home, picture))
}

impl Runtime {
    fn new(title: &'static mut core::mem::MaybeUninit<[u8; 256]>,
        home: &'static mut core::mem::MaybeUninit<HomeData<'static>>,
        picture: &'static mut core::mem::MaybeUninit<newt_core::resume_picture::Mark>,
    ) -> Self {
        Self { memory: ReaderBacking::Closed, reader_ui: newt_reader_ui::ReaderUiState::default(),
            selection: SelectionAuthority::new(), saved: Progress::default(),
            projection: projection::Projection::new(crate::reading_storage::initialize(title, || [0; 256]),
                crate::reading_storage::initialize(home, || HomeData { book_title: None,
                    reading_available: false, ..HomeData::default() })), source: None, session: None,
            picture: crate::reading_storage::initialize(picture, newt_core::resume_picture::Mark::new),
            checkpoint: ReaderCheckpoint::new(),
            statistics: ReadingStatsRuntime::default(), crosspoint_mount: 0, recovery: None,
            receipt_rebuilds: open::ReceiptRebuilds::default(), reflow_anchor: None,
            #[cfg(feature = "embedded-sample")]
            sample_kept: false,
            saves: ReadingSaveNotice::default(), cadence: YieldCadence::new(), wake: WakeEvidence::default(),
            cover_generation: 0, reading_refresh: newt_core::refresh::ReadingRefresh::default(),
            standalone_status: newt_core::zip_container::Status::NotFound,
            restore_failure: newt_reader_ui::RestoreFailure::None, progress_ready: false, index_trim_owed: false,
            legacy_sweep: newt_native_storage::page_entry_census::LegacySweep::new(),
            closed_exit: ClosedExit::None, receipt_reload_owed: false, accept_open: false,
            #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
            first_paint: false,
            exit_metadata_idle_timeouts: 0,
            exit_metadata: None, settings: newt_reader_ui::ViewSettings::default(),
            last_progress: core::cell::Cell::new(0), metadata_at: 0,
            #[cfg(feature = "hub")]
            hub: hub_demo::Demo::default(),
            #[cfg(feature="dev-usb")]
            cover_observation: cover_producer::observation::Pending::default(), idle: cover_idle::CoverIdleState::new() }
    }
    pub fn book(&self) -> Option<View<'_>> {
        self.memory.external().map(|memory| {
            let mut view = memory.view();
            view.ui = self.reader_ui;
            view
        })
    }
    fn unselected_book_id(&self) -> u64 {
        #[cfg(feature = "embedded-sample")]
        { crate::sample_epub::IDENTITY }
        #[cfg(not(feature = "embedded-sample"))]
        { 0 }
    }
    fn reading(&self) -> Option<ReadingView<'_>> { self.memory.reading(self.standalone_status) }
    // Read the tracker directly: reading() also builds a page view.
    fn checkpoint_interval(&self, now: u32) -> u32 {
        let live = match &self.memory {
            ReaderBacking::External(memory) => memory.view().owner.tracker.snapshot(now).locator,
            #[cfg(feature = "embedded-sample")]
            ReaderBacking::Sample(memory) => memory.view().tracker.snapshot(now).locator,
            _ => return PERIODIC_CHECKPOINT_MS,
        };
        // An unconfirmed save's place counts as tried, so a failing card retries every 30 s.
        let tried = self.recovery.as_ref().map_or(self.saved, |pending| *pending.progress());
        if live != tried.locator { POSITION_CHECKPOINT_MS } else { PERIODIC_CHECKPOINT_MS }
    }
    // Read the owner state directly: reading() also builds a page view.
    fn opened(&self) -> bool {
        match &self.memory {
            ReaderBacking::External(memory) => memory.view().owner.state.opened(),
            #[cfg(feature = "embedded-sample")]
            ReaderBacking::Sample(_) => self.standalone_status == newt_core::zip_container::Status::Ok,
            _ => false,
        }
    }
    fn keeps_saved_place(&self) -> bool {
        #[cfg(feature = "embedded-sample")]
        if self.memory.has_sample() { return self.sample_kept; }
        self.book().is_some_and(|book| book.owner.saved_place_fallback.is_some())
    }

    fn has_progress(&self) -> bool {
        match &self.memory {
            ReaderBacking::External(memory) => memory.view().owner.state.has_progress(),
            #[cfg(feature = "embedded-sample")]
            ReaderBacking::Sample(_) => true,
            _ => false,
        }
    }
    pub(super) fn reflow_anchor_for(
        &mut self,
        book: u64,
        fallback: newt_core::progress::Locator,
    ) -> newt_core::progress::Locator {
        let Some(book) = core::num::NonZeroU64::new(book) else { return fallback; };
        let anchor = self.reflow_anchor.filter(|saved| saved.book == book)
            .unwrap_or(ReflowAnchor { book, locator: fallback });
        self.reflow_anchor = Some(anchor);
        anchor.locator
    }
    pub fn progress(&self) -> &Progress { &self.saved }
    pub fn selection(&self) -> &SelectionAuthority { &self.selection }
    pub(crate) fn cover_generation(&self) -> u32 { self.cover_generation }
    pub(crate) fn progress_ready(&self) -> bool { self.progress_ready }
    pub(super) fn note_cover_publication(generation: &mut u32) {
        *generation = generation.wrapping_add(1);
    }
    fn note_home_cover_changed(&mut self) {
        Self::note_cover_publication(&mut self.cover_generation);
    }
    pub(crate) fn status(&self) -> newt_core::zip_container::Status {
        self.book().map_or(self.standalone_status, |book| book.owner.state.status())
    }
    #[inline(never)]
    pub(super) fn clear_exit_metadata(&mut self) {
        self.exit_metadata = None;
        self.exit_metadata_idle_timeouts = 0;
    }
    pub(super) fn exit_metadata_bits(&self) -> u8 {
        self.exit_metadata.as_ref().map_or(0, |c|
            u8::from(c.estimated) | (u8::from(c.identified) << 1) | (u8::from(!c.projected) << 2))
    }

    /// Boot identity is resume evidence only; open still verifies the source.
    /// Call once on this fresh epoch before native selection/session creation.
    pub fn restore_boot_identity(&mut self, identity: &SdResumeRecord) -> bool {
        self.selection.restore_identity(identity, &mut || {}, &mut || self.projection.clear_title())
    }

    /// The caller supplies Home's actual durable router after RTC arbitration.
    pub fn load_progress<B: StatsBackend>(&mut self, store: &mut B, trace: crate::reader_action::Trace<'_>,
        peer: Option<(u32, &mut Option<Progress>)>,
    ) -> Load<()> {
        let _action = trace.scope(crate::reader_action::ActionStage::ProgressLoad);
        let loaded = self.selection.load_progress_with_peer(store, &mut self.saved, peer);
        self.progress_ready = matches!(loaded, Load::Loaded(()) | Load::Empty);
        self.projection.set_reading_available(self.progress_ready);
        // Frozen loadReaderProgress: each load, boot's too, sets the notice.
        self.saves.set_progress_unavailable(!self.progress_ready);
        self.projection.clear_position();
        // Frozen noteHomeFinished (#319): the card's finish fact, never RAM's,
        // so a cold boot shows a finished book at 100%. A damaged record
        // reads finished (Unknown), as frozen; no record or no ledger, not.
        let mut facts = BookFacts::default();
        self.projection.set_finished(self.selection.active()
            && stored_book_facts(store, self.selection.digest(), &mut facts) == StatsResult::Done
            && book_finish(&facts) != BookFinish::No);
        loaded
    }
}
