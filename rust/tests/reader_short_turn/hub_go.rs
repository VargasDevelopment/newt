// SPDX-License-Identifier: MIT
//! The private Hub demo's Go through the real driver, parser and canvas: it
//! lands only on the page that holds the offered place, gives that page's
//! end, and a miss keeps the page shown and lets reading time go on. A miss
//! that cannot read its way back stops in the reader's failure, not on Stay.
use super::*;
use newt_core::{hub_rules::Page, progress::Locator};
use std::{cell::Cell, rc::Rc};

/// The book's bytes, failing every read from `fail_from` on.
struct Flaky {
    bytes: Vec<u8>,
    reads: Rc<Cell<u32>>,
    fail_from: Rc<Cell<u32>>,
}
impl BookSource for Flaky {
    fn size(&self) -> u64 { self.bytes.len() as u64 }
    fn read_at(&mut self, at: u64, out: &mut [u8]) -> i32 {
        let read = self.reads.get();
        self.reads.set(read + 1);
        if read >= self.fail_from.get() {
            return -1;
        }
        let Some(bytes) = usize::try_from(at).ok().and_then(|at| self.bytes.get(at..)) else { return -1; };
        let count = bytes.len().min(out.len());
        out[..count].copy_from_slice(&bytes[..count]);
        count as i32
    }
}

pub fn check(bytes: Vec<u8>, lantern: Vec<u8>) {
    check_dense(bytes);
    check_lantern_holding(lantern);
}

fn check_dense(bytes: Vec<u8>) {
    let mut tokens = [0u8; 2];
    // SAFETY: only the existing host Board fake sees these disjoint tokens.
    let (mut board, pending, _) = unsafe { newt_c3_board::Board::acquire_x3_optional_sd(
        (&mut tokens[0] as *mut u8).cast(), (&mut tokens[1] as *mut u8).cast()) }.unwrap();
    drop(pending);
    board.with_reader_io(|panel, io| {
        let mut card = card::Card::default();
        let mut native = card.port(io);
        let route_state = newt_native_storage::RouteState::new(reader_book::CACHE_ROOT,
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef");
        let route = route_state.lend(&Never, now);
        let mut page_state = newt_native_storage::chapter_cache::ChapterCacheState::new();
        let mut pages = reader_pages::ReaderPages(newt_native_storage::chapter_cache::ChapterCacheStorage::lend(
            &mut page_state, &mut native, &route).unwrap());
        let mut bank = [0; BANK_BYTES];
        let mut selections = [Selection::default(), Selection::default()];
        let mut runs = [Run::default(); RUNS]; let mut text = [0; TEXT];
        let mut plan = Plan::new(&mut runs, &mut text);
        let mut reader = PhasedReader::new(&mut selections, Some(&mut plan), PageLayout::PORTRAIT);
        let mut owner = ExternalOwner::default(); let mut ui = ReaderUiState::default();
        let mut resources = Resources { panel, pages: &mut pages, storage: &mut Storage::new(&mut bank),
            parser: newt_target_expat::Expat::default(), breaker: &mut linebreak::NativeBreak,
            hash: &mut Hash, settings: ViewSettings::default(), open: PhysicalOpen::Import, cache_only: false,
            recovery: None };
        let (reads, fail_from) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(u32::MAX)));
        let mut raw = Flaky { bytes, reads: reads.clone(), fail_from: fail_from.clone() };
        let mut digest = [0; 32]; assert!(hash(&raw.bytes, &mut digest));
        let mut authorize = |raw: &mut dyn BookSource, expected: &[u8;32], _: &mut [u8], allowed: &dyn Fn() -> bool| {
            let mut bytes = vec![0; raw.size() as usize]; let mut actual = [0;32];
            allowed() && raw.read_at(0, &mut bytes) == bytes.len() as i32 && hash(&bytes, &mut actual) && actual == *expected
        };
        let mut source = StrictSource::new(&mut raw, &digest).with_reopen_authorizer(&mut authorize, &|| true);
        let book = u64::from_le_bytes(digest[..8].try_into().unwrap());
        let info = DeviceInfo::default(); let saved = Progress { book, ..Progress::default() };
        let request = BookRequest {
            digest, opening_presence: None, identity: book, saved, policy: RestorePolicy::ExactPage,
            session_checkpoint: false, info: &info, cancel: &Never, input_pending: &|| false, now, sleep: None, zone: newt_core::time_zone::TimeZone::Utc };
        let mut prefs = home_startup::preferences::ReaderPreferences::default();
        let mut checkpoint = ReaderCheckpoint::new();
        let mut flash = Flash; let mut facts = newt_native_storage::reading_state::StateFacts::default();
        let mut mounted = MountedCheckpoint::new(&mut checkpoint, &mut flash, &mut facts);
        let mut statistics = ReadingStatsRuntime::default(); let mut accepted = false; let mut recovery = None;
        let producer_entry = |_| reader_book::ProducerEntry::Blocked;
        let callbacks = ProducerCallbacks { entry: &producer_entry, stop: &|_| Stop::Terminal,
            pause_request: &|_, _| Some(Stop::Terminal), yield_now: None, wait: None };
        let mut pause = |_: reader_book::ProducerPause<'_, '_, '_, '_, Flash, card::Card>,
            _: &dyn Fn() -> bool| (Stop::Terminal, false);
        let indexed = newt_phased_reader::index_build::open(&mut source, &digest, resources.storage,
            resources.panel, &mut resources.parser, resources.pages, None,
            newt_phased_reader::index_build::Verification::Verified).unwrap();
        // One loan of the driver, then the image loop's paint, as the firmware does.
        let mut step = |reader: &mut PhasedReader<'_, '_>, owner: &mut ExternalOwner, ui: &mut ReaderUiState,
            initialize: bool, action: Option<Action>| {
            let mut next = action.map(BookStep::Action);
            let mut drive = |reader: &mut PhasedReader<'_, '_>, owner: &mut ExternalOwner, ui: &mut ReaderUiState,
                initialize, paint_first| reader_book::run::drive(io, &mut card, &request, reader, owner, ui,
                    &mut source, &mut resources, &mut prefs, &mut mounted, &hash, &mut statistics,
                    &mut accepted, &mut recovery, &callbacks, None,
                    if initialize { Some(&indexed) } else { None }, paint_first, false, None, false, None, &mut false, None, |_, _, _| next.take(), &mut pause).unwrap();
            let exit = drive(reader, owner, ui, initialize, false);
            drive(reader, owner, ui, false, true);
            exit.intent
        };
        let shown = |reader: &PhasedReader<'_, '_>| reader.info();
        let place = |character| Locator { spine: 0, character };
        let tracked = |owner: &ExternalOwner| owner.tracker.snapshot(now()).locator;

        // Sync withholds an earlier place unless this open moved there: an
        // open never counts as a move, a turn always does.
        step(&mut reader, &mut owner, &mut ui, true, None);
        assert!(!owner.navigated(), "the open was a move");
        let first = shown(&reader);
        assert!(first.page_count >= 3, "the fixture needs a page with pages on both sides");
        let mut starts = vec![first.char_start];
        for _ in 1..first.page_count {
            assert_eq!(step(&mut reader, &mut owner, &mut ui, false, Some(Action::Next)), Some(ReaderUiIntent::Repaint));
            assert!(owner.navigated(), "a turn was not a move");
            starts.push(shown(&reader).char_start);
        }
        step(&mut reader, &mut owner, &mut ui, true, None);
        assert!(!owner.navigated(), "a reopen kept the last open's move");
        // A turn first, so the Go below must clear the move itself.
        assert_eq!(step(&mut reader, &mut owner, &mut ui, false, Some(Action::Next)), Some(ReaderUiIntent::Repaint));
        let total = shown(&reader).total_chars;
        let last = Page { start: place(starts[first.page_count as usize - 1]), end: None };

        // The offer is shown with reading paused, as the firmware's prompt does.
        let mut go = |reader: &mut PhasedReader<'_, '_>, owner: &mut ExternalOwner, ui: &mut ReaderUiState,
            target: Locator| {
            owner.pause(now());
            ui.panel = ReaderPanel::Offer; ui.selected = 0; ui.offered = target;
            step(reader, owner, ui, false, Some(Action::Activate))
        };

        // Inside a middle page, after its first character: that page, with the
        // next page's start as its end.
        let middle = place(starts[1] + 1);
        assert_eq!(go(&mut reader, &mut owner, &mut ui, middle), Some(ReaderUiIntent::HubGo),
            "Go lands inside a chapter");
        assert_eq!(ui.landed, Some(Page { start: place(starts[1]), end: Some(place(starts[2])) }),
            "Go gives the page's end");
        assert_eq!(shown(&reader).char_start, starts[1], "Go shows the page that holds the place");
        assert!(owner.tracker.reading() && tracked(&owner) == place(starts[1]), "reading goes on from the landed page");
        assert!(!owner.navigated(), "Go was the reader's own move");

        // The chapter's last character: its last page, which ends the book.
        assert_eq!(go(&mut reader, &mut owner, &mut ui, place(total - 1)), Some(ReaderUiIntent::HubGo),
            "Go lands on the last character");
        assert_eq!(ui.landed, Some(last), "the last page ends with the book");

        // One past the chapter's text: the last page does not hold it.
        assert_eq!(go(&mut reader, &mut owner, &mut ui, middle), Some(ReaderUiIntent::HubGo));
        let missed = go(&mut reader, &mut owner, &mut ui, place(total));
        assert_eq!(missed, Some(ReaderUiIntent::Repaint), "a place past the chapter's text is not on any page");
        assert_eq!(ui.landed, None, "a miss lands nowhere");
        assert_eq!(shown(&reader).char_start, starts[1], "a miss keeps the page shown before");
        let offered = ui.panel;
        // Back closes Stay-only; then a turn must move the tracker.
        if ui.panel == ReaderPanel::OfferMissing {
            assert_eq!(step(&mut reader, &mut owner, &mut ui, false, Some(Action::Back)), Some(ReaderUiIntent::Repaint));
        }
        assert_eq!(step(&mut reader, &mut owner, &mut ui, false, Some(Action::Next)), Some(ReaderUiIntent::Repaint));
        assert_eq!(tracked(&owner), place(starts[2]), "reading time goes on after a miss");
        assert_eq!(offered, ReaderPanel::OfferMissing, "a miss offers Stay only");

        // From the middle page, Go to the last character reads only the
        // anchor: the last page has no next page to read. A miss past the
        // text reads that anchor too, then the way back, which fails here.
        let mut go = |reader: &mut PhasedReader<'_, '_>, owner: &mut ExternalOwner, ui: &mut ReaderUiState,
            target: Locator| {
            owner.pause(now());
            ui.panel = ReaderPanel::Offer; ui.selected = 0; ui.offered = target;
            step(reader, owner, ui, false, Some(Action::Activate))
        };
        assert_eq!(go(&mut reader, &mut owner, &mut ui, middle), Some(ReaderUiIntent::HubGo));
        let at = reads.get();
        assert_eq!(go(&mut reader, &mut owner, &mut ui, place(total - 1)), Some(ReaderUiIntent::HubGo));
        let anchor = reads.get() - at;
        assert_eq!(go(&mut reader, &mut owner, &mut ui, middle), Some(ReaderUiIntent::HubGo));
        let kept = tracked(&owner);
        fail_from.set(reads.get() + anchor);
        let lost = go(&mut reader, &mut owner, &mut ui, place(total));
        assert!(reads.get() > fail_from.get(), "the way back read nothing");
        assert_eq!((lost, ui.landed), (Some(ReaderUiIntent::Repaint), None));
        assert_ne!(ui.panel, ReaderPanel::OfferMissing, "Stay is offered over a page that could not be read back");
        assert!(!owner.state.opened(), "a failed way back is left as a working page");
        assert!(!owner.tracker.reading() && tracked(&owner) == kept, "the saved place moved after a failed way back");
    }).unwrap();
    println!("PASS Go lands only on the page that holds the place, with its end; a miss keeps the page and reading; \
        a miss that cannot read back stops in the reader's failure");
}

/// Real CC0 book cross-orientation cases:
/// 1. At default text size (Px30), landscape page 3 of chapter 1 starts at
///    character 1030, which falls inside portrait page 2 of chapter 1.
/// 2. At Medium text size (Px27, slim bar on), landscape page 3 of chapter 1
///    starts at character 1287, which falls inside portrait page 2 of chapter 1.
///    A portrait page-2 receiver with its own owed place (`Pending::Rival`)
///    retires that rival silently through `Book::prompt` (gap or not) while
///    still asking at portrait page 3's start.
fn check_lantern_holding(bytes: Vec<u8>) {
    use newt_core::preferences::{Orientation, TextSize};
    let run_layout = |orientation: Orientation, text_size: TextSize, bytes: Vec<u8>,
                      probe: &mut dyn FnMut(&mut PhasedReader<'_, '_>, &mut ExternalOwner, &mut ReaderUiState,
                          &[u8; 32],
                          &mut dyn FnMut(&mut PhasedReader<'_, '_>, &mut ExternalOwner, &mut ReaderUiState,
                              bool, Option<BookStep>) -> Option<ReaderUiIntent>)| {
        let mut tokens = [0u8; 2];
        // SAFETY: only the existing host Board fake sees these disjoint tokens.
        let (mut board, pending, _) = unsafe { newt_c3_board::Board::acquire_x3_optional_sd(
            (&mut tokens[0] as *mut u8).cast(), (&mut tokens[1] as *mut u8).cast()) }.unwrap();
        drop(pending);
        board.with_reader_io(|panel, io| {
            let mut card = card::Card::default();
            let mut native = card.port(io);
            let route_state = newt_native_storage::RouteState::new(reader_book::CACHE_ROOT,
                "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210");
            let route = route_state.lend(&Never, now);
            let mut page_state = newt_native_storage::chapter_cache::ChapterCacheState::new();
            let mut pages = reader_pages::ReaderPages(newt_native_storage::chapter_cache::ChapterCacheStorage::lend(
                &mut page_state, &mut native, &route).unwrap());
            let mut bank = [0; BANK_BYTES];
            let mut selections = [Selection::default(), Selection::default()];
            let mut runs = [Run::default(); RUNS]; let mut text = [0; TEXT];
            let mut plan = Plan::new(&mut runs, &mut text);
            let settings = ViewSettings { orientation, text_size, ..ViewSettings::default() };
            let mut reader = PhasedReader::new(&mut selections, Some(&mut plan), settings.page_layout());
            let mut owner = ExternalOwner::default(); let mut ui = ReaderUiState::default();
            let mut resources = Resources { panel, pages: &mut pages, storage: &mut Storage::new(&mut bank),
                parser: newt_target_expat::Expat::default(), breaker: &mut linebreak::NativeBreak,
                hash: &mut Hash, settings, open: PhysicalOpen::Import, cache_only: false, recovery: None };
            let (reads, fail_from) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(u32::MAX)));
            let mut raw = Flaky { bytes, reads, fail_from };
            let mut digest = [0; 32]; assert!(hash(&raw.bytes, &mut digest));
            let mut authorize = |raw: &mut dyn BookSource, expected: &[u8; 32], _: &mut [u8], allowed: &dyn Fn() -> bool| {
                let mut buf = vec![0; raw.size() as usize]; let mut actual = [0; 32];
                allowed() && raw.read_at(0, &mut buf) == buf.len() as i32 && hash(&buf, &mut actual) && actual == *expected
            };
            let mut source = StrictSource::new(&mut raw, &digest).with_reopen_authorizer(&mut authorize, &|| true);
            let book = u64::from_le_bytes(digest[..8].try_into().unwrap());
            let info = DeviceInfo::default(); let saved = Progress { book, ..Progress::default() };
            let request = BookRequest {
                digest, opening_presence: None,
                identity: book, saved, policy: RestorePolicy::ExactPage, session_checkpoint: false,
                info: &info, cancel: &Never, input_pending: &|| false, now, sleep: None, zone: newt_core::time_zone::TimeZone::Utc };
            let mut prefs = home_startup::preferences::ReaderPreferences::default();
            let mut checkpoint = ReaderCheckpoint::new();
            let mut flash = Flash; let mut facts = newt_native_storage::reading_state::StateFacts::default();
            let mut mounted = MountedCheckpoint::new(&mut checkpoint, &mut flash, &mut facts);
            let mut statistics = ReadingStatsRuntime::default(); let mut accepted = false; let mut recovery = None;
            let producer_entry = |_| reader_book::ProducerEntry::Blocked;
            let callbacks = ProducerCallbacks { entry: &producer_entry, stop: &|_| Stop::Terminal,
                pause_request: &|_, _| Some(Stop::Terminal), yield_now: None, wait: None };
            let mut pause = |_: reader_book::ProducerPause<'_, '_, '_, '_, Flash, card::Card>,
                _: &dyn Fn() -> bool| (Stop::Terminal, false);
            let indexed = newt_phased_reader::index_build::open(&mut source, &digest, resources.storage,
                resources.panel, &mut resources.parser, resources.pages, None,
                newt_phased_reader::index_build::Verification::Verified).unwrap();
            let mut step = |reader: &mut PhasedReader<'_, '_>, owner: &mut ExternalOwner, ui: &mut ReaderUiState,
                            initialize: bool, next_step: Option<BookStep>| {
                let mut next = next_step;
                let exit = reader_book::run::drive(io, &mut card, &request, reader, owner, ui,
                    &mut source, &mut resources, &mut prefs, &mut mounted, &hash, &mut statistics,
                    &mut accepted, &mut recovery, &callbacks, None,
                    if initialize { Some(&indexed) } else { None }, false, false, None, false, None, &mut false, None, |_, _, _| next.take(), &mut pause).unwrap();
                exit.intent
            };
            probe(&mut reader, &mut owner, &mut ui, &digest, &mut step);
        }).unwrap();
    };

    let mut landscape_p3 = 0u32;
    run_layout(Orientation::LandscapeCcw, TextSize::Px30, bytes.clone(), &mut |reader, owner, ui, _, step| {
        step(reader, owner, ui, true, None);
        assert_eq!(reader.info().spine, 0);
        // Page 1 -> Page 2 -> Page 3 (0-indexed page 2).
        assert_eq!(step(reader, owner, ui, false, Some(BookStep::Action(Action::Next))), Some(ReaderUiIntent::Repaint));
        assert_eq!(step(reader, owner, ui, false, Some(BookStep::Action(Action::Next))), Some(ReaderUiIntent::Repaint));
        let p3 = reader.info();
        assert_eq!((p3.spine, p3.page), (0, 2));
        landscape_p3 = p3.char_start;
    });
    assert_eq!(landscape_p3, 1030, "CC0 chapter 1 landscape page 3 start");

    run_layout(Orientation::Portrait, TextSize::Px30, bytes.clone(), &mut |reader, owner, ui, digest, step| {
        step(reader, owner, ui, true, None);
        // Turn to page 2 (0-indexed page 1) of chapter 1.
        assert_eq!(step(reader, owner, ui, false, Some(BookStep::Action(Action::Next))), Some(ReaderUiIntent::Repaint));
        let p2 = reader.info();
        assert_eq!((p2.spine, p2.page), (0, 1));
        assert!(p2.char_start < landscape_p3, "portrait page 2 starts before 1030");

        // holding_physical finds portrait page 2 holds landscape page 3's start (1030).
        let target = Locator { spine: 0, character: landscape_p3 };
        step(reader, owner, ui, false, Some(BookStep::HubHolding(target)));
        let page = ui.landed.expect("portrait page 2 must hold character 1030");
        assert_eq!(page.start, Locator { spine: 0, character: p2.char_start });
        let end = page.end.expect("portrait page 2 has a next page");
        assert!(page.holds(&target));
        assert_eq!((reader.info().spine, reader.info().page, reader.info().char_start),
            (p2.spine, p2.page, p2.char_start), "holding leaves reader on portrait page 2");
        assert!(owner.state.opened());

        // Exact boundary (portrait page 3's start) is NOT held by page 2.
        step(reader, owner, ui, false, Some(BookStep::HubHolding(end)));
        assert_eq!(ui.landed, None, "next page start is outside portrait page 2");
        assert_eq!((reader.info().spine, reader.info().page, reader.info().char_start),
            (p2.spine, p2.page, p2.char_start), "boundary check keeps portrait page 2");

        // A reopen keeps a saved place inside page 2 while the tracker names
        // its start. Only the reader's own page check settles it there, and
        // the saved place stays the one Sync sends.
        let last = Locator { spine: 0, character: end.character - 1 };
        for kept in [target, last] {
            step(reader, owner, ui, false, Some(BookStep::HubHolding(kept)));
            let proved = ui.landed.expect("portrait page 2 holds the kept place");
            let settled = settle_kept(digest, page.start, kept, Some(&proved)).expect("settled inside page 2");
            assert_eq!((settled.record().locator, *settled.start()), (kept, page.start), "the kept place stays");
        }
        assert!(settle_kept(digest, page.start, end, Some(&page)).is_none(), "settled a place on the next page");
        assert!(settle_kept(digest, page.start, target, None).is_none(), "settled a place without the reader's check");
    });
    println!("PASS CC0 portrait page 2 of chapter 1 holds landscape page 3 start (1030) and rejects page end; \
        a kept place inside it settles only with that check");

    // Medium layout (Px27, slim bar on): bench repro where portrait page 2 has
    // its own owed place (Pending::Rival) and receives landscape page 3 (1287).
    let mut medium_landscape_p3 = 0u32;
    run_layout(Orientation::LandscapeCcw, TextSize::Px27, bytes.clone(), &mut |reader, owner, ui, _, step| {
        step(reader, owner, ui, true, None);
        assert_eq!(reader.info().spine, 0);
        assert_eq!(step(reader, owner, ui, false, Some(BookStep::Action(Action::Next))), Some(ReaderUiIntent::Repaint));
        assert_eq!(step(reader, owner, ui, false, Some(BookStep::Action(Action::Next))), Some(ReaderUiIntent::Repaint));
        let p3 = reader.info();
        assert_eq!((p3.spine, p3.page), (0, 2));
        medium_landscape_p3 = p3.char_start;
    });
    assert_eq!(medium_landscape_p3, 1287, "CC0 chapter 1 Medium landscape page 3 start");

    run_layout(Orientation::Portrait, TextSize::Px27, bytes, &mut |reader, owner, ui, digest, step| {
        step(reader, owner, ui, true, None);
        assert_eq!(step(reader, owner, ui, false, Some(BookStep::Action(Action::Next))), Some(ReaderUiIntent::Repaint));
        let p2 = reader.info();
        assert_eq!((p2.spine, p2.page), (0, 1));
        assert!(p2.char_start < medium_landscape_p3, "Medium portrait page 2 starts before 1287");

        let target = Locator { spine: 0, character: medium_landscape_p3 };
        step(reader, owner, ui, false, Some(BookStep::HubHolding(target)));
        let page = ui.landed.expect("Medium portrait page 2 must hold character 1287");
        assert_eq!(page.start, Locator { spine: 0, character: p2.char_start });
        let end = page.end.expect("Medium portrait page 2 has a next page");
        assert!(page.holds(&target));
        assert_eq!((reader.info().spine, reader.info().page, reader.info().char_start),
            (p2.spine, p2.page, p2.char_start), "holding leaves Medium reader on portrait page 2");
        assert!(owner.state.opened());

        // Exercise the real hub_rules::Book::prompt with a Pending::Rival
        // (portrait page-2 receiver with its own owed upload + passage).
        check_medium_rival_prompt(digest, p2.char_start, target, end, &page);
    });
    println!("PASS CC0 Medium portrait page 2 receiver retires rival landscape page 3 (1287) silently");
}

/// Settled after a reopen that kept `kept`, saved in this reader's counting
/// model, while the tracker names the shown page's `start`.
fn settle_kept(digest: &[u8; 32], start: Locator, kept: Locator, page: Option<&Page>)
    -> Option<newt_core::hub_rules::Settled>
{
    use newt_core::hub_rules::{Facts, Settled};
    use newt_core::save_notice::ReadingSaveNotice;
    use newt_core::selection_authority::flag;
    use newt_core::sleep_intent::{SleepResumeIntent, progress_checkpoint};
    let book = u64::from_le_bytes(digest[..8].try_into().unwrap());
    let record = Progress {
        sequence: 17,
        book,
        locator: kept,
        counting_model: newt_core::progress::COUNTING_MODEL,
        forward_pages: 1,
        ..Progress::default()
    };
    let shown = Progress { locator: start, ..record };
    let resume = SleepResumeIntent {
        book, checkpoint: progress_checkpoint(&record), settings: 4 | ViewSettings::default().packed(),
    };
    Settled::new(&Facts {
        digest,
        verified: true,
        recovering: false,
        notice: ReadingSaveNotice::default(),
        selection: flag::ACTIVE,
        newest: Some(record),
        acknowledged: Some(record),
        resume: Some(resume),
        shown: &shown,
        page,
        navigated: false,
    })
}

fn check_medium_rival_prompt(
    digest: &[u8; 32],
    p2_char_start: u32,
    offered: Locator,
    next_page_start: Locator,
    shown: &Page,
) {
    use core::num::NonZeroU32;
    use newt_core::hub_book_state::{
        self, BookState, Envelope, Locator as WireLocator, Mark, Offer, Owner, PREFIX, Parts,
        Passage, Pending, Read, RemoteVersion, Upload,
    };
    use newt_core::hub_roster_state::{self as roster, PART, Work};
    use newt_core::hub_rules::{Book, Facts, Gate, Prompt, Settled};
    use newt_core::hub_slots::{Begin, Digest, Hash as HubHash, SECTOR, Sector, SlotFile};
    use newt_core::hub_wire::{Body, Header, PairStart, Place, Wire, Writer};
    use newt_core::save_notice::ReadingSaveNotice;
    use newt_core::selection_authority::flag;
    use newt_core::sleep_intent::{SleepResumeIntent, progress_checkpoint};

    const MODEL: u64 = newt_core::progress::COUNTING_MODEL as u64;
    const COLLECTION: HubHash = [0xc1; 32];
    const HEAD: HubHash = [0x44; 32];
    const OFFER_DIGEST: HubHash = [0x17; 32];
    const PRIOR_DIGEST: HubHash = [0x16; 32];

    #[derive(Default)]
    struct Sha(Vec<u8>);
    impl Digest for Sha {
        fn update(&mut self, bytes: &[u8]) { self.0.extend_from_slice(bytes); }
        fn finish(&mut self) -> HubHash {
            let mut out = [0; 32];
            assert!(hash(&self.0, &mut out));
            self.0.clear();
            out
        }
    }
    struct PinWire;
    impl Wire for PinWire {
        type Digest = Sha;
        fn locator(&self, bytes: &[u8]) -> Option<Place> {
            let [m, s, o] = [
                u64::from_le_bytes(bytes.get(0..8)?.try_into().ok()?),
                u64::from_le_bytes(bytes.get(8..16)?.try_into().ok()?),
                u64::from_le_bytes(bytes.get(16..24)?.try_into().ok()?),
            ];
            (bytes.len() == 24).then_some(Place { text_model: m, spine: s, offset: o })
        }
        fn envelope(&self, bytes: &[u8]) -> Option<Header> {
            (bytes == b"ENV17").then_some(Header {
                collection: COLLECTION,
                book: [0xb0; 16],
                revision: NonZeroU32::new(17)?,
                epoch: 0,
                predecessor: Some(PRIOR_DIGEST),
                writer: Some(Writer { version: 1, head: HEAD }),
            })
        }
        fn genesis(&self, _: &[u8]) -> bool { false }
        fn body(&self, _: &[u8]) -> Option<Body> { None }
        fn authority(&self, _: &[u8]) -> Option<[u8; 16]> { None }
        fn successor<'b>(&self, _: &'b [u8]) -> Option<&'b [u8]> { None }
        fn transcript(&self, _: &[u8]) -> Option<PairStart> { None }
        fn wrap(&self, _: &[u8]) -> bool { false }
    }
    struct EmptyFile;
    impl SlotFile for EmptyFile {
        fn begin(&mut self, _: bool) -> Begin { Begin::Missing }
        fn end(&mut self) {}
        fn read(&mut self, _: usize, _: &mut Sector) -> bool { false }
        fn make(&mut self, _: &Sector) -> bool { false }
        fn write(&mut self, _: usize, _: &Sector) -> bool { false }
        fn commit(&mut self) -> bool { false }
        fn durable(&self) -> bool { true }
    }

    let encode_loc = |model: u64, loc: Locator| -> [u8; 24] {
        let mut out = [0u8; 24];
        out[0..8].copy_from_slice(&model.to_le_bytes());
        out[8..16].copy_from_slice(&u64::from(loc.spine).to_le_bytes());
        out[16..24].copy_from_slice(&u64::from(loc.character).to_le_bytes());
        out
    };

    let wire = PinWire;
    let roster_read = roster::read(
        &mut EmptyFile,
        &wire,
        &COLLECTION,
        &mut Work { part: &mut [0; PART], sector: &mut [0; SECTOR] },
    );
    let gate = Gate::open(Some(&COLLECTION), &roster_read).unwrap();
    let owner = Owner { collection: COLLECTION, digest: *digest };
    let book_id = u64::from_le_bytes(digest[..8].try_into().unwrap());
    let record = Progress {
        sequence: 17,
        book: book_id,
        locator: Locator { spine: 0, character: p2_char_start },
        active_milliseconds: 1_000,
        forward_pages: 1,
        qualified_sessions: 1,
        ..Progress::default()
    };
    let resume = Some(SleepResumeIntent {
        book: book_id,
        checkpoint: progress_checkpoint(&record),
        settings: 4 | ViewSettings::default().packed(),
    });
    let settled = Settled::new(&Facts {
        navigated: false,
        digest,
        verified: true,
        recovering: false,
        notice: ReadingSaveNotice::default(),
        selection: flag::ACTIVE,
        newest: Some(record),
        acknowledged: Some(record),
        resume,
        shown: &record,
        page: None,
    }).expect("portrait page 2 must be settled");

    let prior = RemoteVersion {
        revision: NonZeroU32::new(16).unwrap(),
        digest: PRIOR_DIGEST,
        roster_version: 1,
        epoch: 0,
        head: HEAD,
    };
    let offer_version = RemoteVersion {
        revision: NonZeroU32::new(17).unwrap(),
        digest: OFFER_DIGEST,
        roster_version: 1,
        epoch: 0,
        head: HEAD,
    };
    let own_loc_bytes = encode_loc(MODEL, record.locator);
    let own_loc = WireLocator::new(&wire, &own_loc_bytes).unwrap();
    let env = Envelope::new(&wire, b"ENV17").unwrap();
    let prompt_rival = |loc_bytes: &[u8; 24], gap: bool| {
        let mut prefix = [0u8; PREFIX];
        let mut sector = [0u8; SECTOR];
        let Read::Empty(base) = hub_book_state::read(&mut EmptyFile, &wire, &owner, &mut prefix, &mut sector)
        else { panic!("empty book read") };
        let parts = Parts {
            observed: Some(prior),
            mark: Some(Mark { record: Progress { sequence: 15, ..record }, owed: true }),
            passage: Some(Passage { record, locator: own_loc }),
            pending: Pending::Rival {
                offer: Offer {
                    version: offer_version,
                    locator: WireLocator::new(&wire, loc_bytes).unwrap(),
                    gap,
                },
                upload: Upload { record, writer: [1; 16], locator: own_loc, envelope: env },
            },
        };
        let state = BookState::new(owner, parts).unwrap();
        let book = Book::open(&gate, digest, Read::Ours(state, base)).unwrap();
        match book.prompt(&wire, &settled, MODEL, Some(shown)) {
            Prompt::AlreadyThere(change) => Ok((
                change.parts().pending == Pending::None,
                change.parts().passage.is_none(),
                change.parts().observed,
                change.parts().mark,
            )),
            Prompt::Ask(ask) => Err(ask.rival()),
            Prompt::Nothing(_) => panic!("unexpected Prompt::Nothing"),
        }
    };

    // 1. Rival at landscape page 3 (character 1287) inside Medium portrait page 2 -> AlreadyThere.
    let offer_bytes = encode_loc(MODEL, offered);
    match prompt_rival(&offer_bytes, false) {
        Ok((pending_none, passage_none, observed, mark)) => {
            assert!(pending_none, "rival upload must be dropped");
            assert!(passage_none, "rival passage must be dropped");
            assert_eq!(observed, Some(offer_version), "observed becomes the offer");
            assert_eq!(mark, Some(Mark { record, owed: false }), "mark is settled and not owed");
        }
        Err(rival) => panic!("inside-page rival must retire silently (rival={rival})"),
    }

    // 2. Rival at portrait page 3's exact start -> still Ask.
    let boundary_bytes = encode_loc(MODEL, next_page_start);
    assert_eq!(prompt_rival(&boundary_bytes, false), Err(true), "rival at next page start must still Ask");

    // 3. Rival with a gap inside portrait page 2 -> AlreadyThere.
    match prompt_rival(&offer_bytes, true) {
        Ok((pending_none, passage_none, observed, mark)) => {
            assert!(pending_none, "rival gap upload must be dropped");
            assert!(passage_none, "rival gap passage must be dropped");
            assert_eq!(observed, Some(offer_version), "observed becomes the gap offer");
            assert_eq!(mark, Some(Mark { record, owed: false }), "mark is settled and not owed");
        }
        Err(rival) => panic!("inside-page rival gap must retire silently (rival={rival})"),
    }

    // 4. Rival with a gap at portrait page 3's exact start -> still Ask.
    assert_eq!(prompt_rival(&boundary_bytes, true), Err(true), "rival gap at next page start must still Ask");

    // 5. Foreign model-1 rival inside portrait page 2 -> NEVER retired, still Ask.
    let model1_bytes = encode_loc(1, offered);
    assert_eq!(prompt_rival(&model1_bytes, false), Err(true), "model-1 rival inside page must never retire");
    let model1_start = encode_loc(1, record.locator);
    assert_eq!(prompt_rival(&model1_start, false), Err(true), "model-1 rival at exact start must never retire");
}
