// SPDX-License-Identifier: MIT
//! Focused host proof for PhysicalOwner `cache_only` probes, cancelled live
//! turn/jump verified exits (#103) and cancelled Contents jumps (#199).
use super::*;
use newt_core::{
    durable::{Commit, Load},
    external_progress_store::ExternalProgressStore,
    progress::Locator,
    selection_authority::SelectionAuthority,
    zip_container::Status,
};
use newt_native_storage::{
    Authority, RouteState,
    chapter_cache::{ChapterCacheState, ChapterCacheStorage},
};
use newt_phased_reader::{
    PhasedChapterCache,
    imported_revision::{BLOCK_BYTES, Digest, ImportedRevision, RevisionHasher},
};
use newt_reader_ui::{
    Composed, PhysicalOwner, ReaderOwnerState, ReaderPanelLoan, ReaderSource, ReaderUiNotice, ReaderUiWork,
};
use upgrade::with_router;

#[derive(Default)]
struct ShaHasher(Vec<u8>);
impl RevisionHasher for ShaHasher {
    fn begin(&mut self) -> bool {
        self.0.clear();
        true
    }
    fn update(&mut self, input: &[u8]) -> bool {
        self.0.extend_from_slice(input);
        true
    }
    fn finish(&mut self, output: &mut Digest) -> bool {
        hash(&self.0, output)
    }
    fn hash(&mut self, input: &[u8], output: &mut Digest) -> bool {
        hash(input, output)
    }
}

/// The operation's cancel: the shared flag, which the source also obeys, or
/// a route-only cancel that leaves the source readable. A nonzero count lands
/// the route cancel on that many more queries, as a deadline that runs out
/// between two checks.
struct FlagCancel<'a>(&'a core::cell::Cell<bool>, &'a core::cell::Cell<bool>, &'a core::cell::Cell<u32>);
impl Authority for FlagCancel<'_> {
    fn cancelled(&self) -> bool {
        let left = self.2.get();
        if left > 0 {
            self.2.set(left - 1);
            if left == 1 {
                self.1.set(true);
            }
        }
        self.0.get() || self.1.get()
    }
}

struct CancelSource<'a> {
    bytes: Vec<u8>,
    cancel: &'a core::cell::Cell<bool>,
    cancel_after: &'a core::cell::Cell<u32>,
    reads: &'a core::cell::Cell<u32>,
    /// A source offset whose byte reads back flipped, as a corrupt SD block.
    corrupt_at: &'a core::cell::Cell<Option<usize>>,
}
impl BookSource for CancelSource<'_> {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }
    fn read_at(&mut self, at: u64, out: &mut [u8]) -> i32 {
        if !out.is_empty() {
            self.reads.set(self.reads.get().saturating_add(1));
        }
        let left = self.cancel_after.get();
        if left > 0 && !out.is_empty() {
            if left == 1 {
                self.cancel_after.set(0);
                self.cancel.set(true);
            } else {
                self.cancel_after.set(left - 1);
            }
        }
        if self.cancel.get() {
            return -1;
        }
        let Ok(at) = usize::try_from(at) else { return -1 };
        let Some(bytes) = self.bytes.get(at..) else { return -1 };
        let count = bytes.len().min(out.len());
        out[..count].copy_from_slice(&bytes[..count]);
        if let Some(byte) = self.corrupt_at.get().and_then(|bad| bad.checked_sub(at))
            .and_then(|offset| out[..count].get_mut(offset))
        {
            *byte ^= 0x20;
        }
        count as i32
    }
}

/// Menu, Contents, then "Middle Section" (c0.xhtml#mid). `$arm` runs once
/// Contents is open, so a fault or cancel lands in the jump, not the list.
macro_rules! jump_to_middle {
    ($owner:ident, $reader:ident, $source:ident, $ui:ident, $settings:ident, $ports:ident, $at:expr $(, $arm:block)?) => {{
        let at: u32 = $at;
        for (panel, at) in [(ReaderPanel::Menu, at), (ReaderPanel::Chapters, at + 1)] {
            if panel == ReaderPanel::Menu {
                $ui.panel = ReaderPanel::Menu;
            } else {
                $($arm)?
            }
            assert_eq!($ui.panel, panel);
            $ui.selected = 1;
            let handled = $owner.handle_ui_physical(
                &mut $reader, &mut $source, &mut $ui, $settings, Action::Activate, at, &mut $ports,
            );
            let _ = $owner.complete_ui_physical(&mut $reader, &mut $source, &mut $ui, handled, at, &mut $ports);
        }
    }};
}

/// What final composition does with a paint: a cancelled one composes
/// nothing, so neither the display nor a resume picture publishes (#199).
macro_rules! compose {
    ($ports:ident, $reader:ident, $owner:ident, $ui:ident, $settings:ident, $painted:expr) => {
        $ports.compose_native(&$reader, &$owner, &$ui, $settings, &DeviceInfo::default(),
            &Progress::default(), $painted, None)
    };
}

/// The paint that would draw a Contents list a press recovered, cancelled at
/// each route query in turn. None publishes a frame, so a Select after each
/// opens no row. Nor does a paint that composed the list but never reached
/// the display (#199). Firmware marks the list shown only once a frame
/// showing it is published, which the last paint stands in for.
macro_rules! cancelled_list_paints_keep_unshown {
    ($owner:ident, $reader:ident, $source:ident, $ui:ident, $settings:ident, $ports:ident,
     $route_cancel:ident, $route_queries:ident, $shown:expr, $at:expr) => {{
        let at: u32 = $at;
        let mut landed = 0;
        for n in 1.. {
            $route_queries.set(n);
            let painted = $ports.paint_ui(&mut $reader, &mut $source, &mut $owner, &mut $ui, at);
            if !$route_cancel.replace(false) {
                $route_queries.set(0);
                assert!(painted.ready() && $reader.info() == $shown, "the recovered list paints ({n})");
                break;
            }
            landed += 1;
            assert_eq!(compose!($ports, $reader, $owner, $ui, $settings, painted), Ok(Composed::Cancelled),
                "a cancelled list paint composes nothing ({n})");
            select_keeps_page!($owner, $reader, $source, $ui, $settings, $ports, $shown, at,
                "a Select after an unpublished list paint opens no row (cancelled at query {n})");
        }
        assert!(landed > 0, "the route cancel must land inside the list paints");
        let painted = $ports.paint_ui(&mut $reader, &mut $source, &mut $owner, &mut $ui, at);
        assert_eq!(compose!($ports, $reader, $owner, $ui, $settings, painted), Ok(Composed::Drawn));
        assert!($ui.chapters_unshown, "a composed paint is not yet on the display");
        select_keeps_page!($owner, $reader, $source, $ui, $settings, $ports, $shown, at,
            "a Select after an unpublished list paint opens no row (composed, never published)");
        $ui.shown();
    }};
}

macro_rules! select_keeps_page {
    ($owner:ident, $reader:ident, $source:ident, $ui:ident, $settings:ident, $ports:ident,
     $shown:expr, $at:expr, $($message:tt)+) => {{
        let handled = $owner.handle_ui_physical(
            &mut $reader, &mut $source, &mut $ui, $settings, Action::Activate, $at, &mut $ports,
        );
        let _ = $owner.complete_ui_physical(&mut $reader, &mut $source, &mut $ui, handled, $at, &mut $ports);
        assert!($ui.panel == ReaderPanel::Chapters && $reader.info() == $shown, $($message)+);
    }};
}

/// Every book index file on the card, with its durable bytes.
fn index_files(card: &card::Card) -> Vec<(String, Vec<u8>)> {
    card.0.borrow().model.files.iter().filter(|(path, _)| path.contains("/Index/"))
        .map(|(path, file)| (path.clone(), file.durable.clone())).collect()
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut local = Vec::new();
    let mut central = Vec::new();
    for &(name, data) in entries {
        let offset = local.len() as u32;
        let crc = crc32(data);
        let len = data.len() as u32;
        let nlen = name.len() as u16;
        local.extend_from_slice(&0x04034b50u32.to_le_bytes());
        local.extend_from_slice(&20u16.to_le_bytes());
        local.extend_from_slice(&[0u8; 8]);
        local.extend_from_slice(&crc.to_le_bytes());
        local.extend_from_slice(&len.to_le_bytes());
        local.extend_from_slice(&len.to_le_bytes());
        local.extend_from_slice(&nlen.to_le_bytes());
        local.extend_from_slice(&0u16.to_le_bytes());
        local.extend_from_slice(name.as_bytes());
        local.extend_from_slice(data);

        central.extend_from_slice(&0x02014b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&[0u8; 8]);
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&nlen.to_le_bytes());
        central.extend_from_slice(&[0u8; 12]);
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = local.len() as u32;
    let cd_size = central.len() as u32;
    let count = entries.len() as u16;
    let mut out = local;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&[0u8; 4]);
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn synthetic_fragment_epub() -> Vec<u8> {
    synthetic_epub(None)
}

/// One chapter, or two with `second` paragraphs in the second.
fn synthetic_epub(second: Option<usize>) -> Vec<u8> {
    let two_chapters = second.is_some();
    let mut ch = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>Ch 1</title></head><body><h1>Chapter 1</h1>",
    );
    for i in 0..45 {
        if i == 25 {
            ch.push_str("<h2 id=\"mid\">Middle Section</h2>");
        }
        ch.push_str(&format!(
            "<p>Paragraph {i}: A lantern glowed beside the quiet harbor path while cedar boats rocked along the wooden pier.</p>"
        ));
    }
    ch.push_str("</body></html>");
    let mut ch1 = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>Ch 2</title></head><body><h1>Chapter 2</h1>",
    );
    for i in 0..second.unwrap_or(0) {
        ch1.push_str(&format!(
            "<p>Second chapter paragraph {i}: Morning light crossed the breakwater and warmed the stone quay.</p>"
        ));
    }
    ch1.push_str("</body></html>");
    let nav: &[u8] = if two_chapters {
        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
        <html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\">\
        <head><title>Contents</title></head><body><nav epub:type=\"toc\"><ol>\
        <li><a href=\"c0.xhtml\">Chapter 1</a></li>\
        <li><a href=\"c0.xhtml#mid\">Middle Section</a></li>\
        <li><a href=\"c1.xhtml\">Chapter 2</a></li>\
        </ol></nav></body></html>"
    } else {
        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
        <html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\">\
        <head><title>Contents</title></head><body><nav epub:type=\"toc\"><ol>\
        <li><a href=\"c0.xhtml\">Chapter 1</a></li>\
        <li><a href=\"c0.xhtml#mid\">Middle Section</a></li>\
        </ol></nav></body></html>"
    };
    let container = b"<?xml version=\"1.0\"?><container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\">\
        <rootfiles><rootfile full-path=\"OEBPS/content.opf\" media-type=\"application/oebps-package+xml\"/></rootfiles></container>";
    let opf: &[u8] = if two_chapters {
        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
        <package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"u\">\
        <metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\
        <dc:identifier id=\"u\">urn:newt-test:103-cancel-cc0</dc:identifier>\
        <dc:title>Harbor Cancel</dc:title><dc:language>en</dc:language></metadata>\
        <manifest>\
        <item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\
        <item id=\"c0\" href=\"c0.xhtml\" media-type=\"application/xhtml+xml\"/>\
        <item id=\"c1\" href=\"c1.xhtml\" media-type=\"application/xhtml+xml\"/>\
        </manifest><spine><itemref idref=\"c0\"/><itemref idref=\"c1\"/></spine></package>"
    } else {
        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
        <package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"u\">\
        <metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\
        <dc:identifier id=\"u\">urn:newt-test:103-cancel-cc0</dc:identifier>\
        <dc:title>Harbor Cancel</dc:title><dc:language>en</dc:language></metadata>\
        <manifest>\
        <item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\
        <item id=\"c0\" href=\"c0.xhtml\" media-type=\"application/xhtml+xml\"/>\
        </manifest><spine><itemref idref=\"c0\"/></spine></package>"
    };
    if two_chapters {
        stored_zip(&[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container),
            ("OEBPS/content.opf", opf),
            ("OEBPS/nav.xhtml", nav),
            ("OEBPS/c0.xhtml", ch.as_bytes()),
            ("OEBPS/c1.xhtml", ch1.as_bytes()),
        ])
    } else {
        stored_zip(&[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container),
            ("OEBPS/content.opf", opf),
            ("OEBPS/nav.xhtml", nav),
            ("OEBPS/c0.xhtml", ch.as_bytes()),
        ])
    }
}

/// Invariant A's sibling: a card consumer written against the native handle,
/// knowing nothing of the latch, gets Closed from every call while a cancel
/// holds the latch, and from none once it opens or a deadline's reload runs (#199).
fn new_card_consumer_refused_while_latched() {
    use newt_native_storage::{Directory, Error, Native, Open, card_latch};
    fn consumer<N: Native + Directory>(native: &mut N) -> [bool; 7] {
        let missing = "/newt-sd/latch-missing/a/b";
        let mut byte = [0u8; 1];
        let closed = |result: core::result::Result<(), Error>| result == Err(Error::Closed);
        [
            closed(native.open(missing, Open::SourceReadOnly).map(drop)),
            closed(native.read(-1, &mut byte).map(drop)),
            closed(native.stat(missing, false).map(drop)),
            closed(native.mkdir(missing)),
            closed(native.unlink(missing)),
            closed(native.rename(missing, "/newt-sd/latch-missing/c")),
            closed(native.open_dir(missing).map(|listing| { let _ = native.close_dir(listing); })),
        ]
    }
    // SAFETY: the host test is the sole owner of the POSIX card fakes.
    let io = unsafe { newt_native_io::UiIo::acquire() };
    let mut native = io.port();
    card_latch::set_closed(true);
    assert_eq!(consumer(&mut native), [true; 7], "a new card consumer is refused while the latch is closed");
    let deadline = card_latch::Deadline::start(|| 0, 1, &|| false);
    assert_eq!(deadline.reload(|_| consumer(&mut native)), [false; 7], "the deadline's reload reaches the card");
    assert_eq!(consumer(&mut native), [true; 7], "the latch closes again after the reload");
    card_latch::set_closed(false);
    assert_eq!(consumer(&mut native), [false; 7], "an open latch refuses nothing");
}

pub fn check() {
    new_card_consumer_refused_while_latched();
    let epub = synthetic_fragment_epub();
    let mut digest = [0u8; 32];
    assert!(hash(&epub, &mut digest));
    let book = u64::from_le_bytes(digest[..8].try_into().unwrap());

    let mut tokens = [0u8; 2];
    // SAFETY: the existing host Board fake treats these as disjoint tokens.
    let (mut board, pending, _) = unsafe {
        newt_c3_board::Board::acquire_x3_optional_sd(
            (&mut tokens[0] as *mut u8).cast(),
            (&mut tokens[1] as *mut u8).cast(),
        )
    }
    .unwrap();
    drop(pending);

    board
        .with_reader_io(|panel, io| {
            let mut card = card::Card::default();
            let cancel_flag = core::cell::Cell::new(false);
            let cancel_after = core::cell::Cell::new(0u32);
            let reads = core::cell::Cell::new(0u32);
            let corrupt_at = core::cell::Cell::new(None);
            let route_cancel = core::cell::Cell::new(false);
            let route_queries = core::cell::Cell::new(0u32);
            let cancel_auth = FlagCancel(&cancel_flag, &route_cancel, &route_queries);
            let route_state = RouteState::new(
                reader_book::CACHE_ROOT,
                "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            );
            let route = route_state.lend(&cancel_auth, now);

            let mut native_pages = card.port(io);
            let mut pages_state = ChapterCacheState::new();
            let mut pages = reader_pages::ReaderPages(
                ChapterCacheStorage::lend(&mut pages_state, &mut native_pages, &route).unwrap(),
            );

            let mut native_receipt = card.port(io);
            let mut receipt_state = sd_revision::SdRevisionState::new(&mut native_receipt, &route);
            let mut receipt = sd_revision::SdRevisionStorage::lend(
                &mut receipt_state,
                &mut native_receipt,
                &route,
            )
            .unwrap();

            let mut rev_hash = ShaHasher::default();
            let mut rev_scratch = [0u8; BLOCK_BYTES];
            let mut raw = CancelSource {
                bytes: epub.clone(), cancel: &cancel_flag, cancel_after: &cancel_after, reads: &reads,
                corrupt_at: &corrupt_at,
            };
            let mut revision = ImportedRevision::full(&mut receipt, &mut rev_hash, &mut rev_scratch);
            assert!(revision.begin_import(&mut raw));
            let mut source = ReaderSource::new(revision);

            let mut bank = [0u8; BANK_BYTES];
            let mut storage = Storage::new(&mut bank);
            let mut parser = newt_target_expat::Expat::default();
            let mut breaker = linebreak::NativeBreak;
            let mut selections = [Selection::default(), Selection::default()];
            let mut runs = [Run::default(); RUNS];
            let mut text = [0u8; TEXT];
            let mut plan = Plan::new(&mut runs, &mut text);
            let settings = ViewSettings {
                orientation: newt_core::preferences::Orientation::Portrait,
                ..ViewSettings::default()
            };
            let mut reader = PhasedReader::new(&mut selections, Some(&mut plan), settings.page_layout());
            let mut owner = ExternalOwner::default();
            let mut ui = ReaderUiState::default();
            let saved = Progress { book, ..Progress::default() };

            // Open with PhysicalOpen::Prepared so the receipt seals on SD.
            let mut ports = PhysicalOwner {
                storage: &mut storage,
                panel,
                backend: &mut parser,
                breaker: &mut breaker,
                cache: PhasedChapterCache { store: &mut pages, hash: &mut Hash, settings },
                open: PhysicalOpen::Prepared,
                cache_only: false,
            };
            let indexed = newt_phased_reader::index_build::open(
                &mut source,
                &digest,
                ports.storage,
                ports.panel,
                ports.backend,
                ports.cache.store,
                None,
                newt_phased_reader::index_build::Verification::Verified,
            )
            .unwrap();
            assert!(owner.open_physical(
                &indexed,
                &mut reader,
                &mut source,
                book,
                saved,
                RestorePolicy::AllowInitialFallback,
                1_000,
                &mut ports,
            ));
            let page0 = reader.info();
            assert!(page0.page_count >= 4, "expected multi-page chapter, got {}", page0.page_count);

            // 1a. cache_only cold miss on Revision mode must not lay out or advance.
            reader.reset_layout_pages();
            ports.cache_only = true;
            let handled = owner.handle_ui_physical(
                &mut reader, &mut source, &mut ui, settings, Action::Next, 1_100, &mut ports,
            );
            let done = owner.complete_ui_physical(
                &mut reader, &mut source, &mut ui, handled, 1_100, &mut ports,
            );
            assert_eq!(
                done.work,
                ReaderUiWork::Intent(ReaderUiIntent::None),
                "cache_only cold miss must not publish a turn"
            );
            assert_eq!(reader.info(), page0, "cache_only cold miss must preserve current page");
            assert_eq!(reader.last_layout_pages(), 0, "cache_only cold miss must lay out zero pages");
            assert!(owner.state.opened(), "cache_only cold miss must keep reader open");

            // 1b. cache_only cold miss on PendingReaderSource must neither lay out nor finish verification.
            let mut finish_called = false;
            {
                let mut finish = |_: &mut dyn BookSource, _: &Digest, _: &mut [u8], _: &dyn Fn() -> bool| {
                    finish_called = true;
                    true
                };
                let mut pending = source.with_verification_gate(0, &mut finish, &|| true);
                reader.reset_layout_pages();
                let handled = owner.handle_ui_physical(
                    &mut reader, &mut pending, &mut ui, settings, Action::Next, 1_200, &mut ports,
                );
                let done = owner.complete_ui_physical(
                    &mut reader, &mut pending, &mut ui, handled, 1_200, &mut ports,
                );
                assert_eq!(
                    done.work,
                    ReaderUiWork::Intent(ReaderUiIntent::None),
                    "pending cache_only cold miss must defer without layout"
                );
                assert_eq!(reader.info(), page0);
                assert_eq!(reader.last_layout_pages(), 0, "pending cache_only cold miss must lay out zero pages");
                assert!(!finish_called, "pending cache_only cold miss must not run full-source verification");
            }

            // 1c. cache_only cold miss on StrictSource must not lay out or advance.
            {
                let mut selection = SelectionAuthority::new();
                assert!(selection.publish_candidate(c"generated.epub", digest, &mut || {}, &mut || {}));
                let mut raw_strict = Source(epub.clone());
                let mut authorize = |_: &mut dyn BookSource, _: &Digest, _: &mut [u8], _: &dyn Fn() -> bool| true;
                let mut strict = StrictSource::for_live_reader(&mut raw_strict, &selection, &owner, &mut reader)
                    .expect("live strict source")
                    .with_reopen_authorizer(&mut authorize, &|| true);
                reader.reset_layout_pages();
                let handled = owner.handle_ui_physical(
                    &mut reader, &mut strict, &mut ui, settings, Action::Next, 1_250, &mut ports,
                );
                let done = owner.complete_ui_physical(
                    &mut reader, &mut strict, &mut ui, handled, 1_250, &mut ports,
                );
                assert_eq!(
                    done.work,
                    ReaderUiWork::Intent(ReaderUiIntent::None),
                    "strict cache_only cold miss must not lay out"
                );
                assert_eq!(reader.info(), page0);
                assert_eq!(reader.last_layout_pages(), 0, "strict cache_only cold miss must lay out zero pages");
            }

            // 1d. Populate chapter 0 page cache via the real producer; cache_only hit must advance
            //     with 0 layout pages for both PendingReaderSource (without verifying) and Revision mode.
            {
                use newt_core::producer_policy::{Cancellation, Hooks, Stop};
                fn never_stop(_: &()) -> Stop { Stop::None }
                let cancel = Cancellation::new(Hooks {
                    context: &(),
                    stop: Some(never_stop),
                    yield_now: None,
                    pause: None,
                });
                let info = reader.info();
                let mut route = newt_phased_reader::producer::Route {
                    settings,
                    digest: &digest,
                    info,
                    hash: ports.cache.hash,
                };
                let produced = ports.storage.with_producer(
                    ports.panel,
                    &cancel,
                    ports.cache.store,
                    &mut source,
                    info.page_count,
                    None,
                    |producer| {
                        Ok(producer.produce_current(&mut reader, ports.backend, ports.breaker, &mut route))
                    },
                ).unwrap();
                assert_eq!(produced, newt_core::producer_visit::CurrentOutcome::Done);
            }
            {
                let mut finish_called = false;
                let mut finish = |_: &mut dyn BookSource, _: &Digest, _: &mut [u8], _: &dyn Fn() -> bool| {
                    finish_called = true;
                    true
                };
                let mut pending = source.with_verification_gate(0, &mut finish, &|| true);
                reader.reset_layout_pages();
                let handled = owner.handle_ui_physical(
                    &mut reader, &mut pending, &mut ui, settings, Action::Next, 1_300, &mut ports,
                );
                let done = owner.complete_ui_physical(
                    &mut reader, &mut pending, &mut ui, handled, 1_300, &mut ports,
                );
                assert_eq!(
                    done.work,
                    ReaderUiWork::Intent(ReaderUiIntent::Repaint),
                    "pending cache_only hit must advance"
                );
                assert_eq!(reader.info().page, 1);
                assert_eq!(reader.last_layout_pages(), 0, "pending cache_only hit must lay out zero pages");
                assert!(!finish_called);
            }
            reader.reset_layout_pages();
            let handled = owner.handle_ui_physical(
                &mut reader, &mut source, &mut ui, settings, Action::Next, 1_400, &mut ports,
            );
            let done = owner.complete_ui_physical(
                &mut reader, &mut source, &mut ui, handled, 1_400, &mut ports,
            );
            assert_eq!(
                done.work,
                ReaderUiWork::Intent(ReaderUiIntent::Repaint),
                "revision cache_only hit must advance"
            );
            let page2 = reader.info();
            assert_eq!(page2.page, 2);
            assert!(page2.char_start > 0, "page 2 must have nonzero char_start");
            assert_eq!(reader.last_layout_pages(), 0, "revision cache_only hit must lay out zero pages");

            // 2. A cancelled Contents jump to a fragment (#199). The cancel refuses the
            //    final freshness read, which says nothing about the book: the reader keeps
            //    its page and book index, and remembers no chapter failure.
            ports.cache_only = false;
            let index = index_files(&card);
            assert_eq!(index.len(), 1, "the open built one book index");
            // 2m. A cancelled Contents list load latches nothing: the reader keeps
            //     its page and the receipt waits for a reload.
            ui.panel = ReaderPanel::Menu;
            ui.selected = 1;
            cancel_after.set(2);
            let handled = owner.handle_ui_physical(
                &mut reader, &mut source, &mut ui, settings, Action::Activate, 1_900, &mut ports,
            );
            let _ = owner.complete_ui_physical(&mut reader, &mut source, &mut ui, handled, 1_900, &mut ports);
            assert!(cancel_flag.replace(false), "the Contents list load must be cancelled");
            assert!(owner.state.status() == Status::Ok && reader.opened() && reader.info() == page2,
                "a cancelled Contents list load keeps the reader and its page");
            assert_eq!((ui.panel, ui.notice), (ReaderPanel::Chapters, ReaderUiNotice::ChapterJumpFailed),
                "a cancelled Contents list load stays on Contents with the jump notice");
            assert_eq!(source.digest(), None, "a cancelled Contents list load closes the receipt");
            // 2t. Firmware words that cancel as a timeout. Its notice paints from
            //     memory: no book read and no reload, so the receipt stays closed.
            ui.notice = ReaderUiNotice::ChapterJumpTimedOut;
            reads.set(0);
            let painted = ports.paint_ui(&mut reader, &mut source, &mut owner, &mut ui, 1_920);
            assert!(painted.ready() && reads.get() == 0 && source.digest().is_none() && reader.info() == page2,
                "a timed-out Contents notice paints without reading the book");
            assert_eq!(compose!(ports, reader, owner, ui, settings, painted), Ok(Composed::Drawn));
            // 2l. The next press on Contents reloads the receipt and builds its list.
            //     That Select only shows the list, which the reader never saw.
            reads.set(0);
            let handled = owner.handle_ui_physical(
                &mut reader, &mut source, &mut ui, settings, Action::Activate, 1_950, &mut ports,
            );
            let _ = owner.complete_ui_physical(&mut reader, &mut source, &mut ui, handled, 1_950, &mut ports);
            assert!(reads.get() > 0, "Contents after a cancelled list load reloads the receipt and rebuilds the list");
            assert_eq!(source.digest(), Some(digest), "Contents reloaded the receipt under its digest");
            assert!(ui.panel == ReaderPanel::Chapters && ui.notice == ReaderUiNotice::None
                && reader.chapter_menu().info().valid && reader.info() == page2,
                "the Select that loads a timed-out Contents list only shows it");
            // A Select queued behind it, before the list's paint, opens no row
            // either. The paint that draws the list lets the next one (#199).
            let handled = owner.handle_ui_physical(
                &mut reader, &mut source, &mut ui, settings, Action::Activate, 1_960, &mut ports,
            );
            let _ = owner.complete_ui_physical(&mut reader, &mut source, &mut ui, handled, 1_960, &mut ports);
            assert!(ui.panel == ReaderPanel::Chapters && reader.info() == page2,
                "a Select queued behind the one that loaded a timed-out Contents list opens no row");
            cancelled_list_paints_keep_unshown!(owner, reader, source, ui, settings, ports,
                route_cancel, route_queries, page2, 1_970);
            // 2n. A Contents list load cancelled at any route query keeps only a
            //     list its final check confirmed. One cancelled at that check is
            //     dropped, so the next Select loads it again and only shows it,
            //     rather than open the row the sentinel focus clamps to (#199).
            // Each load builds the list again rather than reuse the last one,
            // so every load makes the same route queries.
            let open_contents = |ui: &mut ReaderUiState, reader: &mut PhasedReader<'_, '_>| {
                reader.discard_chapter_menu();
                ui.panel = ReaderPanel::Menu;
                ui.selected = 1;
            };
            // Route queries vary with what earlier loads left, so each dropped
            // list gets its Select at once rather than in a replay.
            let mut dropped = 0;
            for n in 1.. {
                if source.digest().is_none() { assert!(source.reload_after_cancel(&|| true)); }
                open_contents(&mut ui, &mut reader);
                route_queries.set(n);
                let handled = owner.handle_ui_physical(
                    &mut reader, &mut source, &mut ui, settings, Action::Activate, 1_980, &mut ports,
                );
                let _ = owner.complete_ui_physical(&mut reader, &mut source, &mut ui, handled, 1_980, &mut ports);
                route_queries.set(0);
                if !route_cancel.replace(false) {
                    assert!(ui.notice == ReaderUiNotice::None && reader.chapter_menu().info().valid,
                        "a Contents list load the cancel missed builds the list ({n})");
                    break;
                }
                // A cancel after the final check passed keeps the list it confirmed.
                let kept = reader.chapter_menu().info().valid;
                assert!(owner.state.status() == Status::Ok && reader.opened() && reader.info() == page2
                    && ui.panel == ReaderPanel::Chapters && kept == (ui.notice == ReaderUiNotice::None),
                    "a cancelled Contents list load keeps only a list its final check confirmed ({n})");
                if kept { continue; }
                dropped += 1;
                // Worded as a timeout, the next Select loads the list and only shows it.
                ui.notice = ReaderUiNotice::ChapterJumpTimedOut;
                let handled = owner.handle_ui_physical(
                    &mut reader, &mut source, &mut ui, settings, Action::Activate, 1_990, &mut ports,
                );
                let _ = owner.complete_ui_physical(&mut reader, &mut source, &mut ui, handled, 1_990, &mut ports);
                assert!(ui.panel == ReaderPanel::Chapters && reader.chapter_menu().info().valid && reader.info() == page2,
                    "the Select after a cancelled list load loads the list and only shows it ({n})");
                let painted = ports.paint_ui(&mut reader, &mut source, &mut owner, &mut ui, 1_995);
                assert_eq!(compose!(ports, reader, owner, ui, settings, painted), Ok(Composed::Drawn));
                ui.shown();
            }
            assert!(dropped > 0, "the route cancel must land inside the list loads");
            let painted = ports.paint_ui(&mut reader, &mut source, &mut owner, &mut ui, 1_995);
            assert_eq!(compose!(ports, reader, owner, ui, settings, painted), Ok(Composed::Drawn));
            ui.shown();
            // Cancel mid-jump, after the first reads set deferred_fresh.
            jump_to_middle!(owner, reader, source, ui, settings, ports, 2_000, { cancel_after.set(2); });
            assert!(cancel_flag.get(), "mid-jump cancel must fire");
            cancel_flag.set(false);
            assert!(owner.state.opened() && reader.opened(), "a cancelled fragment jump keeps the reader open");
            assert_eq!(reader.info(), page2, "a cancelled fragment jump keeps the shown page");
            assert_eq!((ui.panel, ui.notice), (ReaderPanel::Chapters, ReaderUiNotice::ChapterJumpFailed),
                "a cancelled fragment jump stays on Contents with a failed-jump notice");
            assert_eq!(index_files(&card), index, "a cancelled fragment jump keeps the book index");
            assert_eq!(source.digest(), None, "a cancelled fragment jump closes the receipt");

            // 2s. After a cancel a Page paint draws from memory: it reads nothing,
            //     so a second stall can't block the next press, and the receipt
            //     stays closed (#199). A press or a due checkpoint reloads it.
            ui.panel = ReaderPanel::Page;
            ui.notice = ReaderUiNotice::None;
            reads.set(0);
            cancel_flag.set(true);
            let painted = ports.paint_ui(&mut reader, &mut source, &mut owner, &mut ui, 2_300);
            cancel_flag.set(false);
            assert!(painted.ready() && reads.get() == 0 && source.digest().is_none()
                && owner.state.status() == Status::Ok && reader.info() == page2,
                "a Page paint after a cancel draws from memory without reading the book");
            assert_eq!(compose!(ports, reader, owner, ui, settings, painted), Ok(Composed::Drawn));

            // 2v. A pending-verification paint after a cancel draws from memory too:
            //     it neither reloads nor runs the check against a closed source.
            let mut checked = None;
            {
                let mut finish = |_: &mut dyn BookSource, expected: &Digest, _: &mut [u8], _: &dyn Fn() -> bool| {
                    checked = Some(*expected);
                    *expected == digest
                };
                // Another chapter, so a paint from the book must finish the check before it draws.
                let mut pending = source.with_verification_gate(page2.spine + 1, &mut finish, &|| true);
                let painted = ports.paint_ui(&mut reader, &mut pending, &mut owner, &mut ui, 2_400);
                assert!(painted.ready() && owner.state.opened() && reader.info() == page2,
                    "a pending-verification paint after a cancel draws from memory");
            }
            assert_eq!((checked, source.digest()), (None, None),
                "a paint after a cancel runs no check and reloads nothing");
            // 2u. A press that runs no book action, Back on the menu, still
            //     reloads the receipt first, so the paint after it draws from
            //     the book and the pending check runs under the book's digest.
            //     A cancel during that reload latches nothing and leaves it closed.
            //     (Back on an empty Contents would load the list, which reloads too.)
            let on_menu = |ui: &mut ReaderUiState| {
                ui.panel = ReaderPanel::Menu;
                ui.notice = ReaderUiNotice::None;
            };
            on_menu(&mut ui);
            cancel_flag.set(true);
            let handled = owner.handle_ui_physical(
                &mut reader, &mut source, &mut ui, settings, Action::Back, 2_402, &mut ports,
            );
            let _ = owner.complete_ui_physical(&mut reader, &mut source, &mut ui, handled, 2_402, &mut ports);
            cancel_flag.set(false);
            assert!(owner.state.status() == Status::Ok && reader.opened() && reader.info() == page2
                && source.digest().is_none(),
                "a cancel during a press's reload latches nothing and keeps the reader");
            on_menu(&mut ui);
            {
                let mut finish = |_: &mut dyn BookSource, expected: &Digest, _: &mut [u8], _: &dyn Fn() -> bool| {
                    checked = Some(*expected);
                    *expected == digest
                };
                let mut pending = source.with_verification_gate(page2.spine + 1, &mut finish, &|| true);
                let handled = owner.handle_ui_physical(
                    &mut reader, &mut pending, &mut ui, settings, Action::Back, 2_405, &mut ports,
                );
                let _ = owner.complete_ui_physical(&mut reader, &mut pending, &mut ui, handled, 2_405, &mut ports);
                assert_eq!(ui.panel, ReaderPanel::Page);
                let painted = ports.paint_ui(&mut reader, &mut pending, &mut owner, &mut ui, 2_408);
                assert!(painted.ready() && owner.state.opened() && reader.info() == page2,
                    "the paint after a press draws the page");
            }
            ui.shown();
            assert_eq!(source.digest(), Some(digest), "a press that runs no book action reloads the receipt, pending verification too");
            assert_eq!(checked, Some(digest), "the pending check ran under the book's digest");

            // 2f. A cancel that refuses the repaint's own reads latches nothing either.
            cancel_flag.set(true);
            let painted = ports.paint_ui(&mut reader, &mut source, &mut owner, &mut ui, 2_420);
            cancel_flag.set(false);
            assert!(owner.state.status() == Status::Ok && reader.opened()
                && reader.info() == page2 && source.digest().is_none(),
                "a cancelled repaint latches nothing and keeps the reader");
            let before = ports.panel.with_frame(|frame| frame.to_vec()).unwrap();
            let composed = compose!(ports, reader, owner, ui, settings, painted);
            assert_eq!(composed, Ok(Composed::Cancelled), "a cancelled repaint composes nothing");
            // Its firmware consumer: no panel byte written, and no frame for the
            // display or the resume picture to publish.
            let native = ports.panel.with_frame(|frame| frame.to_vec()).unwrap();
            let mut logical = vec![0x5a; native.len()];
            assert!(native == before && !reader_book::take_frame(composed.ok(), &native, &mut logical)
                && logical.iter().all(|byte| *byte == 0x5a),
                "a cancelled paint writes no panel byte and publishes no frame");
            // 2h. A cancel anywhere in a Contents paint, including its retried
            //     Contents load after the page drew, stays cancelled: no pixel
            //     restore or fallback after it reports a frame. Each paint lands
            //     the route cancel one query later. A cancel inside the book
            //     index read leaves nothing that refuses the next paint's read
            //     of it, so the first paint the cancel misses draws Contents.
            //     Each paint starts from a reloaded receipt, as after a press:
            //     a paint never reloads one itself.
            let (mut landed, mut after_page) = (0, 0);
            for at in 1.. {
                ui.panel = ReaderPanel::Chapters;
                ui.notice = ReaderUiNotice::None;
                if source.digest().is_none() { assert!(source.reload_after_cancel(&|| true)); }
                route_queries.set(at);
                let painted = ports.paint_ui(&mut reader, &mut source, &mut owner, &mut ui, 2_420 + at);
                if !route_cancel.replace(false) {
                    route_queries.set(0);
                    assert!(painted.ready() && owner.state.status() == Status::Ok && reader.info() == page2,
                        "a Contents paint after cancelled ones draws ({at})");
                    break;
                }
                landed += 1;
                after_page += usize::from(reader.has_retained_page_plan());
                assert!(owner.state.status() == Status::Ok && reader.opened() && reader.info() == page2,
                    "a cancelled Contents paint latches nothing and keeps the reader ({at})");
                assert_eq!(compose!(ports, reader, owner, ui, settings, painted), Ok(Composed::Cancelled),
                    "a cancelled Contents paint composes nothing ({at})");
            }
            assert!(landed > 1 && after_page > 0,
                "the route cancel must land inside the Contents paints, also after the page drew");
            ui.panel = ReaderPanel::Page;
            ui.notice = ReaderUiNotice::None;
            // As 2f, a cancelled repaint drops the retained plan for 2g.
            cancel_flag.set(true);
            let _ = ports.paint_ui(&mut reader, &mut source, &mut owner, &mut ui, 2_430);
            cancel_flag.set(false);
            assert!(!reader.has_retained_page_plan() && source.digest().is_none(),
                "a cancelled repaint drops the retained plan and closes the receipt");
            // 2g. That cancel dropped the retained plan, so the next paint is the owner's
            //     page action, which reads only the Pages cache. Reload as a press does,
            //     then cancel that action: it drew nothing, so the paint must not report
            //     a ready frame. (Its control pins that this paint takes the fallback.)
            assert!(source.reload_after_cancel(&|| true), "the press's reload restores the receipt");
            cancel_flag.set(true);
            let painted = ports.paint_ui(&mut reader, &mut source, &mut owner, &mut ui, 2_440);
            cancel_flag.set(false);
            assert!(owner.state.status() == Status::Ok && reader.opened() && reader.info() == page2,
                "a cancelled fallback paint latches nothing and keeps the reader");
            assert_eq!(compose!(ports, reader, owner, ui, settings, painted), Ok(Composed::Cancelled),
                "a cancelled fallback paint never reports a ready frame");

            // 2p. A repaint after that cancel draws from memory, where the plan is
            //     gone. The page would be blank, so Contents shows the timeout
            //     notice instead, read from nothing. A due checkpoint reloads the
            //     receipt and still lays nothing out: only a press does (#199).
            reads.set(0);
            let painted = ports.paint_ui(&mut reader, &mut source, &mut owner, &mut ui, 2_450);
            assert!(painted.ready() && reads.get() == 0 && source.digest().is_none() && reader.info() == page2,
                "a repaint after a cancel reads nothing until a press or checkpoint reloads");
            assert_eq!((ui.panel, ui.notice), (ReaderPanel::Chapters, ReaderUiNotice::ChapterJumpTimedOut),
                "a memory paint with no plan shows the timeout notice, never a blank page");
            let composed = compose!(ports, reader, owner, ui, settings, painted);
            let native = ports.panel.with_frame(|frame| frame.to_vec()).unwrap();
            assert!(reader_book::take_frame(composed.ok(), &native, &mut logical)
                && logical.iter().any(|byte| *byte != logical[0]),
                "the timeout notice publishes a frame that shows it");
            assert!(source.reload_after_cancel(&|| true), "a due checkpoint reloads the receipt");
            assert_eq!(source.digest(), Some(digest), "the checkpoint reloaded the receipt under its digest");
            reads.set(0);
            let painted = ports.paint_ui(&mut reader, &mut source, &mut owner, &mut ui, 2_455);
            assert!(painted.ready() && reads.get() == 0 && !reader.has_retained_page_plan(),
                "the paint after a checkpoint reload still lays nothing out");
            assert_eq!(compose!(ports, reader, owner, ui, settings, painted), Ok(Composed::Drawn));
            // Back from the notice is a press: its paint draws the page.
            ui.panel = ReaderPanel::Page;
            ui.notice = ReaderUiNotice::None;
            let painted = ports.paint_ui(&mut reader, &mut source, &mut owner, &mut ui, 2_460);
            assert!(painted.ready() && owner.state.opened() && reader.info() == page2,
                "the paint after a press draws the page");
            let composed = compose!(ports, reader, owner, ui, settings, painted);
            let native = ports.panel.with_frame(|frame| frame.to_vec()).unwrap();
            assert!(reader_book::take_frame(composed.ok(), &native, &mut logical)
                && logical.iter().zip(&native).all(|(out, byte)| *out == !*byte),
                "a drawn paint gives its frame to publish");
            // 2v. Firmware reaches the held bytes outside a page operation, as a
            //     verification pass does, only through the gate: it reloads
            //     what a cancel closed before the work reads.
            cancel_flag.set(true);
            let _ = ports.paint_ui(&mut reader, &mut source, &mut owner, &mut ui, 2_462);
            cancel_flag.set(false);
            assert!(source.digest().is_none(), "the cancelled repaint closed the receipt");
            assert_eq!(source.with_checked_source(|raw, checked| (*checked, raw.size())),
                Ok((digest, epub.len() as u64)), "a firmware read through the gate reloads the receipt first");
            assert_eq!(source.digest(), Some(digest));

            // 2w. A cancel during a pending verification is a cancel, not a missing
            //     page: a repaint latches nothing and composes nothing, and a turn
            //     keeps its page. Each cancel leaves the receipt to reload.
            {
                let mut finish = |_: &mut dyn BookSource, _: &Digest, _: &mut [u8], _: &dyn Fn() -> bool| {
                    cancel_flag.set(true);
                    false
                };
                let allowed = || !cancel_flag.get();
                let mut pending = source.with_verification_gate(page2.spine + 1, &mut finish, &allowed);
                let painted = ports.paint_ui(&mut reader, &mut pending, &mut owner, &mut ui, 2_405);
                cancel_flag.set(false);
                assert!(owner.state.status() == Status::Ok && reader.opened() && reader.info() == page2,
                    "a cancel during a pending verification latches nothing");
                assert_eq!(compose!(ports, reader, owner, ui, settings, painted), Ok(Composed::Cancelled),
                    "a repaint cancelled during its verification composes nothing");
                let handled = owner.handle_ui_physical(&mut reader, &mut pending, &mut ui, settings,
                    Action::Next, 2_410, &mut ports);
                let _ = owner.complete_ui_physical(&mut reader, &mut pending, &mut ui, handled, 2_410, &mut ports);
                cancel_flag.set(false);
                assert!(owner.state.status() == Status::Ok && reader.opened() && reader.info() == page2,
                    "a turn cancelled during its verification keeps the reader and its page");
            }
            assert_eq!(source.digest(), None, "a cancelled verification leaves the receipt to reload");

            // 2t. A turn reads and moves.
            for (action, at, page) in [(Action::Next, 2_500, page2.page + 1), (Action::Previous, 2_600, page2.page)] {
                let handled = owner.handle_ui_physical(&mut reader, &mut source, &mut ui, settings, action, at, &mut ports);
                let _ = owner.complete_ui_physical(&mut reader, &mut source, &mut ui, handled, at, &mut ports);
                assert_eq!((owner.state.status(), reader.info().page), (Status::Ok, page),
                    "a turn after a cancelled jump reloads the receipt and moves");
            }
            assert_eq!(reader.info(), page2);

            // 2r. The same jump then runs: the cancel was not kept as a chapter failure.
            jump_to_middle!(owner, reader, source, ui, settings, ports, 3_000);
            let mid = reader.info();
            assert_eq!(ui.notice, ReaderUiNotice::None, "the jump after a cancelled one moves");
            assert!(mid.spine == page2.spine && mid.char_start > page2.char_start,
                "the jump after a cancelled one lands on the fragment, not page 2");

            // 2k. A jump whose route is cancelled during its final check, after it
            //     published its target: the deadline running out between the
            //     producer and that check. The shown page stays authoritative: the
            //     cancel discards the target, never reads as a changed book, and the
            //     next repaint reloads and draws the shown page. Each jump starts one
            //     page off the target, so a kept target would show.
            //     The action's last cancel query comes after that check, so the
            //     route cancel lands one query before it.
            let mut shown = None;
            let mut queries = 0;
            for (at, cancel_at) in [(4_000, None), (4_200, Some(0)), (4_400, Some(1))] {
                let handled = owner.handle_ui_physical(&mut reader, &mut source, &mut ui, settings, Action::Next, at, &mut ports);
                let _ = owner.complete_ui_physical(&mut reader, &mut source, &mut ui, handled, at, &mut ports);
                let page = reader.info();
                assert!(owner.state.status() == Status::Ok && page.spine == mid.spine && page.page == mid.page + 1,
                    "a turn moves off the jump's target");
                assert!(*shown.get_or_insert(page) == page);
                let Some(before_last) = cancel_at else {
                    jump_to_middle!(owner, reader, source, ui, settings, ports, at + 100, { route_queries.set(u32::MAX); });
                    queries = u32::MAX - route_queries.replace(0);
                    assert_eq!(reader.info(), mid, "a clean jump from the next page lands on the target");
                    continue;
                };
                jump_to_middle!(owner, reader, source, ui, settings, ports, at + 100,
                    { route_queries.set(queries - before_last); });
                assert!(route_cancel.get() && route_queries.get() == 0,
                    "the route cancel must land inside the jump");
                route_cancel.set(false);
                if before_last == 0 {
                    // A cancel after the final check passed keeps the checked target.
                    assert!(owner.state.status() == Status::Ok && reader.opened() && reader.info() == mid,
                        "a jump cancelled after its final check keeps the checked target");
                }
            }
            let shown = shown.unwrap();
            assert!(owner.state.status() == Status::Ok && reader.opened() && reader.info() == shown,
                "a jump cancelled at its final check keeps the shown page");
            assert_eq!((ui.panel, ui.notice), (ReaderPanel::Chapters, ReaderUiNotice::ChapterJumpFailed),
                "a jump cancelled at its final check stays on Contents with a failed-jump notice");
            assert_eq!(source.digest(), None, "a jump cancelled at its final check leaves the receipt to reload");
            // As 2t and 2l, for a timed-out jump: the notice reads nothing, and
            // the Select that loads the list the jump left empty only shows it.
            // Even once a due checkpoint reloaded the receipt, the notice paint
            // loads no list: only a press does.
            ui.notice = ReaderUiNotice::ChapterJumpTimedOut;
            assert!(source.reload_after_cancel(&|| true), "a due checkpoint reloads the receipt");
            reads.set(0);
            let painted = ports.paint_ui(&mut reader, &mut source, &mut owner, &mut ui, 5_010);
            assert!(painted.ready() && reads.get() == 0 && reader.info() == shown,
                "a timed-out Contents notice paints without reading the book, after a checkpoint reload too");
            assert_eq!(compose!(ports, reader, owner, ui, settings, painted), Ok(Composed::Drawn));
            assert!(!reader.chapter_menu().info().valid, "the timed-out jump left no list");
            let handled = owner.handle_ui_physical(
                &mut reader, &mut source, &mut ui, settings, Action::Activate, 5_020, &mut ports,
            );
            let _ = owner.complete_ui_physical(&mut reader, &mut source, &mut ui, handled, 5_020, &mut ports);
            assert!(ui.panel == ReaderPanel::Chapters && ui.notice == ReaderUiNotice::None
                && reader.chapter_menu().info().valid && reader.info() == shown,
                "the Select that loads a timed-out Contents list only shows it");
            let handled = owner.handle_ui_physical(
                &mut reader, &mut source, &mut ui, settings, Action::Activate, 5_030, &mut ports,
            );
            let _ = owner.complete_ui_physical(&mut reader, &mut source, &mut ui, handled, 5_030, &mut ports);
            assert!(ui.panel == ReaderPanel::Chapters && reader.info() == shown,
                "a Select queued behind the one that loaded a timed-out Contents list opens no row");
            // Back to Menu, whose frame publishes, then Contents again: Menu's
            // frame never showed the list, so the Select after it still opens
            // no row. Only a frame that draws the list marks it seen (#199).
            for (action, at) in [(Action::Back, 5_032), (Action::Next, 5_034)] {
                let handled = owner.handle_ui_physical(&mut reader, &mut source, &mut ui, settings, action, at, &mut ports);
                let _ = owner.complete_ui_physical(&mut reader, &mut source, &mut ui, handled, at, &mut ports);
                let painted = ports.paint_ui(&mut reader, &mut source, &mut owner, &mut ui, at);
                assert_eq!(compose!(ports, reader, owner, ui, settings, painted), Ok(Composed::Drawn));
                ui.shown();
            }
            assert!(ui.panel == ReaderPanel::Menu && ui.selected == 1 && ui.chapters_unshown,
                "a published Menu frame leaves the list unseen");
            let handled = owner.handle_ui_physical(&mut reader, &mut source, &mut ui, settings, Action::Activate, 5_036, &mut ports);
            let _ = owner.complete_ui_physical(&mut reader, &mut source, &mut ui, handled, 5_036, &mut ports);
            select_keeps_page!(owner, reader, source, ui, settings, ports, shown, 5_038,
                "a Select after Back, a published Menu frame and Contents again opens no row");
            cancelled_list_paints_keep_unshown!(owner, reader, source, ui, settings, ports,
                route_cancel, route_queries, shown, 5_040);
            ui.panel = ReaderPanel::Page;
            ui.notice = ReaderUiNotice::None;
            let painted = ports.paint_ui(&mut reader, &mut source, &mut owner, &mut ui, 5_050);
            assert!(painted.ready() && owner.state.opened() && reader.info() == shown,
                "the repaint after a jump cancelled at its final check draws the shown page");
            assert_eq!(source.digest(), Some(digest), "the press that loaded the list reloaded the receipt");
            // A cancelled repaint closes the receipt again, as the exit below expects.
            cancel_flag.set(true);
            let _ = ports.paint_ui(&mut reader, &mut source, &mut owner, &mut ui, 5_060);
            cancel_flag.set(false);
            assert!(reader.info() == shown && source.digest().is_none());

            // Mirror cancel_live_action_image: end reading interval at action_at and mark IoError
            // while retaining has_progress.
            owner.leave(5_000);
            owner.state = ReaderOwnerState::from_open(
                owner.state.has_progress(),
                Status::IoError,
                owner.state.readable_spines(),
            );
            assert!(!owner.state.opened() && owner.state.has_progress());

            // 2a. StrictSource::for_live_reader refuses cancelled state; for_cancelled_exit accepts it.
            let mut selection = SelectionAuthority::new();
            assert!(selection.publish_candidate(c"generated.epub", digest, &mut || {}, &mut || {}));
            let mut raw_strict = Source(epub.clone());
            assert!(
                StrictSource::for_live_reader(&mut raw_strict, &selection, &owner, &mut reader).is_none(),
                "for_live_reader must reject cancelled owner state"
            );
            assert!(
                StrictSource::for_cancelled_exit(&mut raw_strict, &selection, &owner, &mut reader).is_some(),
                "for_cancelled_exit must accept cancelled owner state with progress"
            );

            // 2b. The budgeted reload reopens a source a cancel closed (#199).
            //     A changed receipt refuses it (6_200 below).
            assert_eq!(source.digest(), None);
            assert!(source.reload_after_cancel(&|| true), "the budgeted reload restores the matching stored receipt");
            assert_eq!(source.digest(), Some(digest));

            // Seed selection on SD so MountedCheckpoint can commit progress + stats.
            let selected_record = newt_core::sd_resume::SdResumeRecord::new(c"generated.epub", digest).unwrap();
            let mut checkpoint = ReaderCheckpoint::new(CheckpointRestore::Latest);
            with_router(&mut card, io, |store| {
                assert_eq!(
                    newt_core::selected_book::SelectedBookStore::new(store).save(selected_record),
                    Commit::Saved
                );
                checkpoint.selection_committed(store, &digest, false, false);
            });

            // 2c. Negative control: allow_cancelled = false refuses to save cancelled owner state.
            let mut flash = Flash;
            let mut facts = newt_native_storage::reading_state::StateFacts::default();
            let mut statistics = ReadingStatsRuntime::default();
            let mut accepted_owed = true;
            let cancel_exit = reader_book::ExitRequest {
                zone: newt_core::time_zone::TimeZone::Utc,
                cancel: &Never,
            };
            drop(ports);
            let mut resources = Resources {
                panel,
                pages: &mut pages,
                storage: &mut storage,
                parser: newt_target_expat::Expat::default(),
                breaker: &mut breaker,
                hash: &mut Hash,
                settings,
                open: PhysicalOpen::Selected { digest, spine: shown.spine },
                cache_only: false,
                recovery: None,
            };
            {
                let mut mounted = MountedCheckpoint::new(&mut checkpoint, &mut flash, &mut facts);
                mounted.finish_exit_captured(
                    io, &mut card, &mut resources, &reader, &source,
                    &mut owner, &mut ui, digest, &cancel_exit, &hash,
                    &mut statistics, 5_000, &mut accepted_owed, false, false, None,
                );
            }
            assert_ne!(
                checkpoint.result().progress,
                reader_book::checkpoint::Outcome::Verified,
                "allow_cancelled=false must not commit a cancelled owner state"
            );

            // 2d. Positive: allow_cancelled = true commits unsaved page 2 to durable SD!
            checkpoint.begin_operation();
            {
                let mut mounted = MountedCheckpoint::new(&mut checkpoint, &mut flash, &mut facts);
                mounted.finish_exit_captured(
                    io, &mut card, &mut resources, &reader, &source,
                    &mut owner, &mut ui, digest, &cancel_exit, &hash,
                    &mut statistics, 5_000, &mut accepted_owed, false, true, None,
                );
            }
            assert_eq!(
                checkpoint.result().progress,
                reader_book::checkpoint::Outcome::Verified,
                "cancelled live exit must verify and commit unsaved progress"
            );
            drop(resources);
            // 2x. A receipt that no longer validates after a cancel is a changed
            //     book: the next action gives Stale and closes the reader.
            let mut ports = PhysicalOwner {
                storage: &mut storage,
                panel,
                backend: &mut parser,
                breaker: &mut breaker,
                cache: PhasedChapterCache { store: &mut pages, hash: &mut Hash, settings },
                open: PhysicalOpen::Loaded { digest, spine: page2.spine },
                cache_only: false,
            };
            let at_page2 = Progress { book, locator: Locator { spine: page2.spine, character: page2.char_start }, ..saved };
            assert!(owner.open_physical(&indexed, &mut reader, &mut source, book, at_page2,
                RestorePolicy::AllowInitialFallback, 6_000, &mut ports), "reopen: {:?}", owner.state.status());
            assert_eq!(reader.info(), page2, "the reopen lands on page 2");
            jump_to_middle!(owner, reader, source, ui, settings, ports, 6_100, { cancel_after.set(2); });
            assert!(cancel_flag.replace(false), "the jump after the reopen must be cancelled");
            assert!(reader.opened() && source.digest().is_none(), "the cancel left the receipt to reload");
            let receipt_path = card.0.borrow().model.files.keys()
                .find(|path| path.contains("/Imported/")).cloned().expect("the sealed receipt");
            let sealed = card.0.borrow().model.files[&receipt_path].clone();
            {
                let mut state = card.0.borrow_mut();
                let file = state.model.files.get_mut(&receipt_path).unwrap();
                for bytes in [&mut file.durable, &mut file.readable] {
                    bytes[0] ^= 0xff;
                }
            }
            // A due idle checkpoint can't reload the changed receipt. The source
            // stays closed by the cancel, so the next press decides (#199).
            assert!(!source.reload_after_cancel(&|| true), "a checkpoint reload of a changed receipt fails");
            assert_eq!(source.digest(), None, "a failed checkpoint reload leaves the source closed");
            ui.panel = ReaderPanel::Page;
            ui.notice = ReaderUiNotice::None;
            let handled = owner.handle_ui_physical(&mut reader, &mut source, &mut ui, settings, Action::Next, 6_200, &mut ports);
            let _ = owner.complete_ui_physical(&mut reader, &mut source, &mut ui, handled, 6_200, &mut ports);
            assert!(owner.state.status() == Status::Stale && !owner.state.opened() && !reader.opened(),
                "a changed receipt after a cancel gives Stale and closes the reader");
            assert_eq!(source.with_checked_source(|_, _| unreachable!("a closed gate lent the source")),
                Err(newt_reader_ui::Interrupted::Changed), "a firmware read through the gate stays refused");
            drop(ports);
            card.0.borrow_mut().model.files.insert(receipt_path, sealed);
            drop(source);
            drop(receipt);
            let _ = receipt_state.close(&mut native_receipt, &route);
            pages.0.access().close();
            drop(pages);
            let _ = pages_state.close(&mut native_pages, &route);
            let mut cold = card.cold_bytes();
            let mut restored = Progress::default();
            assert_eq!(
                with_router(&mut cold, io, |store| {
                    ExternalProgressStore::new(store, Some(&digest)).load(&mut restored)
                }),
                Load::Loaded(()),
                "unsaved progress must survive cold reload after cancelled exit"
            );
            assert_eq!(
                restored.locator,
                Locator { spine: shown.spine, character: shown.char_start },
                "cancelled live exit must persist exact unsaved pre-turn locator"
            );
        })
        .unwrap();

    // A short cached chapter turns at once; a long one defers to Loading.
    // About 57 KB: many blocks, still under QUICK_VERIFY_BYTES.
    check_cross_chapter_cache_only(600, false);
    check_cross_chapter_cache_only(600, true);
    check_cross_chapter_cache_only(1_600, false);
    check_strict_cancel();

    println!("PASS cache_only cold-miss/hit and cancelled live exit save/reload");
    println!("PASS a cancelled Contents load or jump keeps the reader, its page and book index; paints draw from memory; the next press or due checkpoint reloads the receipt (or hashes a strict fallback again) and runs; a changed receipt after a cancel closes");
}

/// #199: the strict fallback opens when the receipt can't seal, so it has no
/// receipt to reload after a cancel. Its reload hashes the held book again.
fn check_strict_cancel() {
    let epub = synthetic_fragment_epub();
    let mut digest = [0u8; 32];
    assert!(hash(&epub, &mut digest));
    let book = u64::from_le_bytes(digest[..8].try_into().unwrap());

    let mut tokens = [0u8; 2];
    // SAFETY: the existing host Board fake treats these as disjoint tokens.
    let (mut board, pending, _) = unsafe {
        newt_c3_board::Board::acquire_x3_optional_sd(
            (&mut tokens[0] as *mut u8).cast(),
            (&mut tokens[1] as *mut u8).cast(),
        )
    }
    .unwrap();
    drop(pending);

    board
        .with_reader_io(|panel, io| {
            let mut card = card::Card::default();
            let cancel_flag = core::cell::Cell::new(false);
            let cancel_after = core::cell::Cell::new(0u32);
            let reads = core::cell::Cell::new(0u32);
            let corrupt_at = core::cell::Cell::new(None);
            let route_cancel = core::cell::Cell::new(false);
            let route_queries = core::cell::Cell::new(0u32);
            let cancel_auth = FlagCancel(&cancel_flag, &route_cancel, &route_queries);
            let route_state = RouteState::new(
                reader_book::CACHE_ROOT,
                "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            );
            let route = route_state.lend(&cancel_auth, now);
            let mut native_pages = card.port(io);
            let mut pages_state = ChapterCacheState::new();
            let mut pages = reader_pages::ReaderPages(
                ChapterCacheStorage::lend(&mut pages_state, &mut native_pages, &route).unwrap(),
            );
            let mut native_receipt = card.port(io);
            let mut receipt_state = sd_revision::SdRevisionState::new(&mut native_receipt, &route);
            let mut receipt = sd_revision::SdRevisionStorage::lend(
                &mut receipt_state, &mut native_receipt, &route).unwrap();
            let mut rev_hash = ShaHasher::default();
            let mut rev_scratch = [0u8; BLOCK_BYTES];
            let mut raw = CancelSource {
                bytes: epub.clone(), cancel: &cancel_flag, cancel_after: &cancel_after, reads: &reads,
                corrupt_at: &corrupt_at,
            };
            let mut revision = ImportedRevision::full(&mut receipt, &mut rev_hash, &mut rev_scratch);
            assert!(revision.begin_import(&mut raw));
            let mut source = ReaderSource::new(revision);

            let mut bank = [0u8; BANK_BYTES];
            let mut storage = Storage::new(&mut bank);
            let mut parser = newt_target_expat::Expat::default();
            let mut breaker = linebreak::NativeBreak;
            let mut selections = [Selection::default(), Selection::default()];
            let mut runs = [Run::default(); RUNS];
            let mut text = [0u8; TEXT];
            let mut plan = Plan::new(&mut runs, &mut text);
            let settings = ViewSettings {
                orientation: newt_core::preferences::Orientation::Portrait,
                ..ViewSettings::default()
            };
            let mut reader = PhasedReader::new(&mut selections, Some(&mut plan), settings.page_layout());
            let mut owner = ExternalOwner::default();
            let mut ui = ReaderUiState::default();
            let mut ports = PhysicalOwner {
                storage: &mut storage,
                panel,
                backend: &mut parser,
                breaker: &mut breaker,
                cache: PhasedChapterCache { store: &mut pages, hash: &mut Hash, settings },
                open: PhysicalOpen::Prepared,
                cache_only: false,
            };
            let indexed = newt_phased_reader::index_build::open(
                &mut source, &digest, ports.storage, ports.panel, ports.backend, ports.cache.store,
                None, newt_phased_reader::index_build::Verification::Verified,
            ).unwrap();
            // The receipt's next write fails, so it can't seal and the open takes
            // the strict fallback. Later writes work again.
            let receipt_path = card.0.borrow().model.files.keys()
                .find(|path| path.contains("/Imported/")).cloned().expect("the receipt being imported");
            card.0.borrow_mut().io_fault = Some((receipt_path, model::Op::Write));
            let saved = Progress { book, ..Progress::default() };
            assert!(owner.open_physical(&indexed, &mut reader, &mut source, book, saved,
                RestorePolicy::AllowInitialFallback, 1_000, &mut ports),
                "the strict fallback opens: {:?}", owner.state.status());
            assert!(card.0.borrow().io_fault_seen, "the receipt write failed");
            card.0.borrow_mut().model.faults.clear();
            let page0 = reader.info();
            assert_eq!(source.digest(), Some(digest), "the strict fallback opened under the book's digest");

            jump_to_middle!(owner, reader, source, ui, settings, ports, 2_000, { cancel_after.set(2); });
            assert!(cancel_flag.replace(false), "the strict jump must be cancelled");
            assert!(owner.state.status() == Status::Ok && reader.opened() && reader.info() == page0
                && source.digest().is_none(),
                "a cancelled jump over the strict fallback keeps the reader and its page");
            ui.panel = ReaderPanel::Page;
            ui.notice = ReaderUiNotice::None;
            let handled = owner.handle_ui_physical(&mut reader, &mut source, &mut ui, settings, Action::Next, 2_100, &mut ports);
            let _ = owner.complete_ui_physical(&mut reader, &mut source, &mut ui, handled, 2_100, &mut ports);
            assert!(owner.state.status() == Status::Ok && reader.info().page == page0.page + 1
                && source.digest() == Some(digest),
                "a turn after a cancelled strict jump hashes the book again and moves");
            drop(ports);
            drop(source);
            drop(receipt);
            let _ = receipt_state.close(&mut native_receipt, &route);
            pages.0.access().close();
            drop(pages);
            let _ = pages_state.close(&mut native_pages, &route);
        })
        .unwrap();
}

fn check_cross_chapter_cache_only(paragraphs: usize, corrupt: bool) {
    let epub = synthetic_epub(Some(paragraphs));
    // About 100 stored bytes a paragraph.
    let long = paragraphs * 100 > newt_phased_reader::QUICK_VERIFY_BYTES as usize;
    let mut digest = [0u8; 32];
    assert!(hash(&epub, &mut digest));
    let book = u64::from_le_bytes(digest[..8].try_into().unwrap());

    let mut tokens = [0u8; 2];
    // SAFETY: the existing host Board fake treats these as disjoint tokens.
    let (mut board, pending, _) = unsafe {
        newt_c3_board::Board::acquire_x3_optional_sd(
            (&mut tokens[0] as *mut u8).cast(),
            (&mut tokens[1] as *mut u8).cast(),
        )
    }
    .unwrap();
    drop(pending);

    board
        .with_reader_io(|panel, io| {
            let mut card = card::Card::default();
            let cancel_flag = core::cell::Cell::new(false);
            let cancel_after = core::cell::Cell::new(0u32);
            let reads = core::cell::Cell::new(0u32);
            let corrupt_at = core::cell::Cell::new(None);
            // Shared with the card, which can cancel the route at a faulted read.
            let route_cancel = std::rc::Rc::new(core::cell::Cell::new(false));
            let route_queries = core::cell::Cell::new(0u32);
            let cancel_auth = FlagCancel(&cancel_flag, &route_cancel, &route_queries);
            let route_state = RouteState::new(
                reader_book::CACHE_ROOT,
                "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210",
            );
            let route = route_state.lend(&cancel_auth, now);

            let mut native_pages = card.port(io);
            let mut pages_state = ChapterCacheState::new();
            let mut pages = reader_pages::ReaderPages(
                ChapterCacheStorage::lend(&mut pages_state, &mut native_pages, &route).unwrap(),
            );

            let mut native_receipt = card.port(io);
            let mut receipt_state = sd_revision::SdRevisionState::new(&mut native_receipt, &route);
            let mut receipt = sd_revision::SdRevisionStorage::lend(
                &mut receipt_state,
                &mut native_receipt,
                &route,
            )
            .unwrap();

            let mut rev_hash = ShaHasher::default();
            let mut rev_scratch = [0u8; BLOCK_BYTES];
            let mut raw = CancelSource {
                bytes: epub.clone(), cancel: &cancel_flag, cancel_after: &cancel_after, reads: &reads,
                corrupt_at: &corrupt_at,
            };
            let mut revision = ImportedRevision::full(&mut receipt, &mut rev_hash, &mut rev_scratch);
            assert!(revision.begin_import(&mut raw));
            let mut source = ReaderSource::new(revision);

            let mut bank = [0u8; BANK_BYTES];
            let mut storage = Storage::new(&mut bank);
            let mut parser = newt_target_expat::Expat::default();
            let mut breaker = linebreak::NativeBreak;
            let mut selections = [Selection::default(), Selection::default()];
            let mut runs = [Run::default(); RUNS];
            let mut text = [0u8; TEXT];
            let mut plan = Plan::new(&mut runs, &mut text);
            let settings = ViewSettings {
                orientation: newt_core::preferences::Orientation::Portrait,
                ..ViewSettings::default()
            };
            let mut reader = PhasedReader::new(&mut selections, Some(&mut plan), settings.page_layout());
            let mut owner = ExternalOwner::default();
            let mut ui = ReaderUiState::default();
            let saved = Progress { book, ..Progress::default() };

            let mut ports = PhysicalOwner {
                storage: &mut storage,
                panel,
                backend: &mut parser,
                breaker: &mut breaker,
                cache: PhasedChapterCache { store: &mut pages, hash: &mut Hash, settings },
                open: PhysicalOpen::Prepared,
                cache_only: false,
            };
            let indexed = newt_phased_reader::index_build::open(
                &mut source,
                &digest,
                ports.storage,
                ports.panel,
                ports.backend,
                ports.cache.store,
                None,
                newt_phased_reader::index_build::Verification::Verified,
            )
            .unwrap();
            assert!(owner.open_physical(
                &indexed, &mut reader, &mut source, book, saved,
                RestorePolicy::AllowInitialFallback, 1_000, &mut ports,
            ));

            // Advance into chapter 1 and populate chapter 1's page cache on SD.
            while reader.info().spine == 0 {
                let h = owner.handle_ui_physical(
                    &mut reader, &mut source, &mut ui, settings, Action::Next, 1_100, &mut ports,
                );
                let _ = owner.complete_ui_physical(
                    &mut reader, &mut source, &mut ui, h, 1_100, &mut ports,
                );
            }
            assert_eq!(reader.info().spine, 1);
            {
                use newt_core::producer_policy::{Cancellation, Hooks, Stop};
                fn never_stop(_: &()) -> Stop { Stop::None }
                let cancel = Cancellation::new(Hooks {
                    context: &(), stop: Some(never_stop), yield_now: None, pause: None,
                });
                let ch1_info = reader.info();
                let mut route = newt_phased_reader::producer::Route {
                    settings, digest: &digest, info: ch1_info, hash: ports.cache.hash,
                };
                let produced = ports.storage.with_producer(
                    ports.panel, &cancel, ports.cache.store, &mut source, ch1_info.page_count, None,
                    |producer| Ok(producer.produce_current(&mut reader, ports.backend, ports.breaker, &mut route)),
                ).unwrap();
                assert_eq!(produced, newt_core::producer_visit::CurrentOutcome::Done);
            }
            // Return to the last page of chapter 0.
            let h = owner.handle_ui_physical(
                &mut reader, &mut source, &mut ui, settings, Action::Previous, 1_200, &mut ports,
            );
            let _ = owner.complete_ui_physical(
                &mut reader, &mut source, &mut ui, h, 1_200, &mut ports,
            );
            let last_ch0 = reader.info();
            assert_eq!(last_ch0.spine, 0);
            assert_eq!(last_ch0.page + 1, last_ch0.page_count);

            // A cache_only probe turns into a short cached chapter at once, and
            // defers a long one before verifying its range, until Loading shows.
            ports.cache_only = true;
            if corrupt {
                // The quick path still verifies the whole range: a corrupt
                // block mid-chapter, which publishing page 0 never reads,
                // keeps chapter 0 shown.
                let interior = epub.windows(29).position(|w| w == b"Second chapter paragraph 300:")
                    .expect("chapter 2 is stored");
                corrupt_at.set(Some(interior));
                let h = owner.handle_ui_physical(
                    &mut reader, &mut source, &mut ui, settings, Action::Next, 1_250, &mut ports,
                );
                let refused = owner.complete_ui_physical(
                    &mut reader, &mut source, &mut ui, h, 1_250, &mut ports,
                );
                assert_ne!(refused.work, ReaderUiWork::Intent(ReaderUiIntent::Repaint),
                    "a corrupt short chapter must not publish from the probe");
                assert_eq!(reader.info(), last_ch0, "a corrupt short chapter keeps chapter 0 shown");
            } else {
                reader.reset_layout_pages();
                // #199: a cancel anywhere in the probe, staging included, is a
                // cancel: chapter 0 stays, the receipt closes for a reload, and
                // no work is left pending. Each probe cancels one read later;
                // the first that reads past its cancel point is the clean probe.
                let mut cancelled = 0;
                let probed = loop {
                    reads.set(0);
                    cancel_after.set(cancelled + 1);
                    let h = owner.handle_ui_physical(
                        &mut reader, &mut source, &mut ui, settings, Action::Next, 1_300, &mut ports,
                    );
                    let probed = owner.complete_ui_physical(
                        &mut reader, &mut source, &mut ui, h, 1_300, &mut ports,
                    );
                    if !cancel_flag.replace(false) {
                        cancel_after.set(0);
                        break probed;
                    }
                    cancelled += 1;
                    assert!(owner.state.status() == Status::Ok && reader.opened() && reader.info() == last_ch0
                        && source.digest().is_none(),
                        "a cancelled cache-only turn keeps chapter 0 and closes the receipt ({cancelled})");
                };
                assert!(cancelled > 0, "the cancel must land inside the cache-only turn");
                assert_eq!(reader.last_layout_pages(), 0, "a cache_only probe never lays out");
                if !long {
                    assert_eq!(probed.work, ReaderUiWork::Intent(ReaderUiIntent::Repaint),
                        "a short cached chapter must turn without deferring to Loading");
                    assert_eq!((reader.info().spine, reader.info().page), (1, 0));
                    assert!(reads.get() > 0, "the short chapter's range is verified before it publishes");
                } else {
                    assert_eq!(probed.work, ReaderUiWork::Intent(ReaderUiIntent::None),
                        "a long cross-chapter cache_only probe must defer until Loading is shown");
                    assert_eq!(reader.info(), last_ch0, "a deferred probe keeps chapter 0 shown");
                    let chapter_blocks = (paragraphs * 100 / BLOCK_BYTES) as u32;
                    assert!(reads.get() < chapter_blocks / 4,
                        "a deferred probe must not verify the long chapter's range ({} reads)", reads.get());

                    // After Loading is acknowledged (cache_only = false), the range IS
                    // verified before the cached page publishes (still 0 layout pages).
                    ports.cache_only = false;
                    reads.set(0);
                    let h = owner.handle_ui_physical(
                        &mut reader, &mut source, &mut ui, settings, Action::Next, 1_400, &mut ports,
                    );
                    let published = owner.complete_ui_physical(
                        &mut reader, &mut source, &mut ui, h, 1_400, &mut ports,
                    );
                    assert_eq!(published.work, ReaderUiWork::Intent(ReaderUiIntent::Repaint),
                        "cross-chapter retry after Loading must publish chapter 1");
                    assert_eq!((reader.info().spine, reader.info().page), (1, 0));
                    assert!(reads.get() >= chapter_blocks,
                        "cross-chapter retry must verify the target chapter range before publishing");
                    assert_eq!(reader.last_layout_pages(), 0, "verified cross-chapter retry must hit page cache");
                }
            }

            // A Contents jump back to chapter 1 reads the book index. A cancel that
            // lands on a failed index read keeps the index: the failure says nothing
            // about the file, and the route refuses the removal (#199). The same
            // failure without a cancel removes it, so the check can see a removal.
            if !long && !corrupt {
                ports.cache_only = false;
                // #199: a Contents load publishes no page, so a cancel anywhere
                // in it, even inside its final check, has none to roll back: the
                // reader keeps its page and that chapter's selection. Chapter 1
                // shows; the other selection holds chapter 0. Each load lands the
                // route cancel one query later.
                let here = reader.info();
                let href = reader.selection().href().to_vec();
                let mut landed = 0;
                for at in 1.. {
                    ui.panel = ReaderPanel::Menu;
                    ui.selected = 1;
                    ui.notice = ReaderUiNotice::None;
                    route_queries.set(at);
                    let h = owner.handle_ui_physical(
                        &mut reader, &mut source, &mut ui, settings, Action::Activate, 1_450, &mut ports,
                    );
                    let _ = owner.complete_ui_physical(&mut reader, &mut source, &mut ui, h, 1_450, &mut ports);
                    if !route_cancel.replace(false) {
                        route_queries.set(0);
                        break;
                    }
                    landed += 1;
                    assert!(owner.state.status() == Status::Ok && reader.opened() && reader.info() == here
                        && reader.selection().href() == href.as_slice(),
                        "a cancelled Contents load keeps the page and its selection ({at})");
                }
                assert!(landed > 1, "the route cancel must land inside the Contents loads");
                ui.panel = ReaderPanel::Page;
                ui.notice = ReaderUiNotice::None;
                let index = index_files(&card);
                assert_eq!(index.len(), 1, "the open built one book index");
                let here = reader.info();
                for cancelled in [true, false] {
                    jump_to_middle!(owner, reader, source, ui, settings, ports, if cancelled { 1_500 } else { 1_600 }, {
                        let mut state = card.0.borrow_mut();
                        state.io_fault = Some((index[0].0.clone(), model::Op::Read));
                        state.io_fault_seen = false;
                        state.fault_cancels = cancelled.then(|| route_cancel.clone());
                    });
                    let mut state = card.0.borrow_mut();
                    assert!(core::mem::take(&mut state.io_fault_seen), "the jump must read the book index");
                    state.fault_cancels = None;
                    drop(state);
                    if cancelled {
                        assert!(route_cancel.replace(false), "the faulted index read must cancel the route");
                        assert_eq!(index_files(&card), index, "a cancel at a failed index read keeps the book index");
                        assert!(owner.state.opened() && reader.opened() && reader.info() == here,
                            "a cancel at a failed index read keeps the reader and its page");
                    } else {
                        assert!(index_files(&card).is_empty(),
                            "a failed index read with no cancel removes the book index");
                    }
                }
            }

            drop(ports);
            drop(source);
            drop(receipt);
            let _ = receipt_state.close(&mut native_receipt, &route);
            pages.0.access().close();
            drop(pages);
            let _ = pages_state.close(&mut native_pages, &route);
        })
        .unwrap();
}

