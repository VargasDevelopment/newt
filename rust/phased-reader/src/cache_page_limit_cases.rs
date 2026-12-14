//! Cache limits apply before storage admission, never to source rendering.
extern crate std;
use super::*;
use crate::{OperationPhased, PhasedChapterCache, CachePresence, hash_provider::CacheHash,
    phase_storage::{BANK_BYTES, BuildLoan, ReadScope, Storage}, producer::Segments,
    producer_probe::ProducerProbe, producer_writer::CappedWriter};
use newt_core::{cache_names::{namespace::PageCacheNeed, segment::{MAX_PAGES, PAGES}},
    chapter_layout::types::{LineBreak, Page}, page_cache::{Anchor, CacheStorage, IndexChunk, WriterMemory},
    preferences::{Orientation, ViewSettings}, producer_policy::{Cancellation, Hooks, ProducerReceipt, Stop},
    producer_visit::MissingProbe, xml_session::ProducerBackend};
use std::{boxed::Box, vec::Vec};

#[test]
fn chapter_output_lends_scratch_only_after_the_last_successful_write() {
    struct Destination {
        writes: Vec<usize>,
        fail_at: usize,
        committed: bool,
    }
    impl CacheStorage for Destination {
        fn file_size(&mut self, _: &[u8]) -> i64 { unreachable!() }
        fn read_at(&mut self, _: &[u8], _: u32, _: &mut [u8]) -> i32 { unreachable!() }
        fn remove(&mut self, _: &[u8]) -> bool { unreachable!() }
        fn begin_write(&mut self, _: &[u8]) -> bool { unreachable!() }
        fn end_write(&mut self) -> bool { panic!("unchecked commit") }
        fn write(&mut self, bytes: &[u8]) -> bool {
            self.writes.push(bytes.len());
            self.writes.len() != self.fail_at
        }
        fn end_write_checked(&mut self, live: &mut dyn FnMut() -> bool, scratch: Option<&mut [u8; 4096]>) -> bool {
            scratch.expect("commit must not allocate").fill(0);
            self.committed = live();
            self.committed
        }
    }

    let payload = [2; 4096 + 11];
    for (size, fail_at, expected) in [
        (4096, 0, &[4096][..]),
        (payload.len(), 0, &[4096, 11][..]),
        (payload.len(), 1, &[4096][..]),
        (payload.len(), 2, &[4096, 11][..]),
    ] {
        let mut dest = Destination { writes: Vec::new(), fail_at, committed: false };
        let mut scratch = [0; 4096];
        let mut out = ChapterOutput { store: &mut dest, scratch: &mut scratch, used: 0 };
        assert!(out.write(&payload[..3]));
        let written = out.write(&payload[3..size]);
        assert_eq!(written, fail_at != 1);
        let sealed = written && out.end_write_checked(&mut || true, None);
        assert_eq!(sealed, fail_at == 0);
        assert_eq!(dest.committed, sealed);
        assert_eq!(dest.writes, expected);
    }
}

#[derive(Default)]
struct Files { names: Vec<Vec<u8>>, writes: usize, probes: usize }
impl CacheStorage for Files {
    fn file_size(&mut self, _: &[u8]) -> i64 { panic!("uncacheable chapter must not read files") }
    fn read_at(&mut self, _: &[u8], _: u32, _: &mut [u8]) -> i32 { panic!("unexpected cache read") }
    fn remove(&mut self, _: &[u8]) -> bool { panic!("uncacheable chapter must not remove files") }
    fn begin_write(&mut self, name: &[u8]) -> bool { self.names.push(name.to_vec()); true }
    fn write(&mut self, _: &[u8]) -> bool { self.writes += 1; true }
    fn end_write(&mut self) -> bool { true }
}
impl CachePresence for Files {
    fn with_index<R>(&mut self, _: &[u8; 32], _: impl FnOnce(&mut dyn crate::index_build::Store) -> R) -> Option<R> { None }
    fn present(&mut self, _: &[u8], _: bool) -> bool { panic!("unexpected presence probe") }
}
impl ReadScope for Files {
    fn query<R>(&mut self, _: &[u8], _: bool, _: &mut [u8], _: &mut dyn FnMut() -> bool,
        _: impl FnOnce(&mut dyn CacheStorage) -> R,
    ) -> Result<(R, bool), Status> { panic!("uncacheable chapter must not query SD") }
}
impl ProducerProbe for Files {
    fn producer_probe(&mut self, _: &[u8], _: &dyn Fn() -> bool) -> MissingProbe {
        self.probes += 1;
        MissingProbe::Ready
    }
    fn release_for_admission(&mut self) -> bool { true }
}
struct Source;
impl BookSource for Source {
    fn size(&self) -> u64 { 0 }
    fn read_at(&mut self, _: u64, _: &mut [u8]) -> i32 { 0 }
}
impl ProducerReceipt for Source { fn producer_receipt_live(&mut self) -> bool { true } }
#[repr(align(16))]
struct Bank([u8; newt_phased_sink::FRAME_BYTES]);
impl BuildLoan for Bank {
    fn with_parse<R>(&mut self, operation: impl for<'a> FnOnce(&'a mut [u8]) -> R) -> Result<R, Status> {
        Ok(operation(&mut self.0))
    }
}
struct Parser;
impl ParserBackend for Parser {
    fn create(&mut self) -> bool { panic!("uncacheable chapter must not parse") }
    fn feed(&mut self, _: &[u8], _: bool, _: &mut dyn Handler) -> bool { panic!("unexpected parse") }
    fn close(&mut self) {}
}
impl ProducerBackend for Parser {
    fn create_producer(&mut self) -> bool { panic!("uncacheable chapter must not start producer parsing") }
    fn current_byte_index(&self) -> i64 { 0 }
}
struct Breaks;
impl LineBreak for Breaks {
    fn breaks(&mut self, _: &[u8], _: Option<&core::ffi::CStr>, _: &mut [u8]) { panic!("unexpected layout") }
}
#[derive(Default)]
struct Hash(usize);
impl CacheHash for Hash {
    fn hash(&mut self, _: &[u8], out: &mut [u8; 32]) -> bool { self.0 += 1; out.fill(17); true }
}
fn settings() -> ViewSettings { ViewSettings { orientation: Orientation::Portrait, ..Default::default() } }

#[test]
fn exact_cache_page_boundary_does_not_wrap_or_expand_segments() {
    let mut selections = [Selection::default(), Selection::default()];
    let mut reader = PhasedReader::new(&mut selections, None, PageLayout::PORTRAIT);
    reader.has_page = true;
    reader.info.page_count = MAX_PAGES;
    assert_eq!(Segments::new(MAX_PAGES).count, 32);
    assert_eq!(cache_show::segment_of(&reader, 0, MAX_PAGES - 1).unwrap().index, 31);
    for pages in [MAX_PAGES + 1, 4250, 50_000, u32::MAX] {
        reader.info.page_count = pages;
        assert_eq!(Segments::new(pages).count, 0);
        assert_eq!(cache_show::segment_of(&reader, 0, MAX_PAGES), None);
    }
    let cancel = Cancellation::new(Hooks::<()> { context: &(), stop: Some(|_| Stop::None), yield_now: None, pause: None });
    let mut starts = [0; 32];
    let mut writer = CappedWriter::new(&cancel, &mut starts);
    writer.segmented = true;
    writer.open = true;
    writer.first = MAX_PAGES - 1;
    writer.seen = MAX_PAGES - 1;
    let mut chunks = [IndexChunk::default()];
    let mut anchors = [Anchor::default(); 192];
    let mut memory = WriterMemory { chunks: &mut chunks, anchors: &mut anchors };
    let mut files = Files::default();
    assert!(writer.cache.begin(&mut files, b"last-segment", 1, &memory));
    let page = |index| Page { bytes: b"", runs: &[], images: &[], links: &[], index, char_start: index };
    assert!(writer.on_page(&mut files, &mut memory, &page(MAX_PAGES - 1)));
    let writes = files.writes;
    assert!(!writer.on_page(&mut files, &mut memory, &page(MAX_PAGES)));
    assert!(writer.refused);
    assert_eq!(files.writes, writes);
    assert_eq!(files.names.len(), 1);
    assert_eq!(writer.seen, MAX_PAGES);
    assert_eq!(PAGES, 128);
}

#[test]
fn settled_oversize_chapters_are_denied_before_cache_io_or_writes() {
    for pages in [MAX_PAGES, MAX_PAGES + 1, 4250, 50_000, u32::MAX] {
        let mut selections = [Selection::default(), Selection::default()];
        let mut runs = [newt_phased_sink::Run::default(); newt_phased_sink::RUNS];
        let mut text = [0; newt_phased_sink::TEXT];
        let mut plan = Plan::new(&mut runs, &mut text);
        let mut reader = PhasedReader::new(&mut selections, Some(&mut plan), PageLayout::PORTRAIT);
        reader.opened = true;
        reader.has_page = true;
        reader.info.page_count = pages;
        let mut shared = Box::new([0; BANK_BYTES]);
        let mut storage = Storage::new(&mut shared);
        let mut loan = Box::new(Bank([0; newt_phased_sink::FRAME_BYTES]));
        let (mut files, mut hash, mut source, mut parser, mut breaker) =
            (Files::default(), Hash::default(), Source, Parser, Breaks);
        let mut need = PageCacheNeed::default();
        need.keep.add(b"existing-cache-entry");
        let before = need;
        let mut parsed = false;
        let found = {
            let mut operation = OperationPhased::new(&mut reader, &mut storage, &mut *loan, &mut parser, &mut breaker);
            let mut cache = PhasedChapterCache { store: &mut files, hash: &mut hash, settings: settings() };
            cache.producer_stored(&mut source, &[0; 32], u32::MAX, Some(&mut need),
                &|| false, &mut parsed, &mut operation)
        };
        if pages == MAX_PAGES {
            assert_eq!(found, MissingProbe::Ready);
            assert!(files.probes > 0);
            assert_eq!(need.files, 4);
            continue;
        }
        assert_eq!(found, MissingProbe::Denied);
        assert_eq!(need, before);
        assert!(!parsed);
        assert_eq!((hash.0, files.probes), (0, 0));
        let cancel = Cancellation::new(Hooks::<()> { context: &(), stop: Some(|_| Stop::None), yield_now: None, pause: None });
        let mut route = crate::producer::Route { settings: settings(), digest: &[0; 32], info: reader.info(), hash: &mut hash };
        let result = storage.with_producer(&mut *loan, &cancel, &mut files, &mut source, pages, None, |producer| {
            producer.with_unbuffered(|phase, _| {
                phase.defer(0)?;
                phase.edit_slot(|slot| slot.state = styles::State::Settled)?;
                assert!(phase.ready(0));
                Ok(())
            })?;
            Ok(producer.produce_current(&mut reader, &mut parser, &mut breaker, &mut route))
        });
        assert_eq!(result, Ok(newt_core::producer_visit::CurrentOutcome::NoProgress(Status::Unsupported)));
        assert!(files.names.is_empty(), "no segment file may begin");
        assert_eq!((files.writes, files.probes, hash.0), (0, 0, 0));
    }
}

#[test]
fn known_oversize_chapter_skips_all_cache_queries() {
    let mut selections = [Selection::default(), Selection::default()];
    let mut runs = [newt_phased_sink::Run::default(); newt_phased_sink::RUNS];
    let mut text = [0; newt_phased_sink::TEXT];
    let mut plan = Plan::new(&mut runs, &mut text);
    let mut reader = PhasedReader::new(&mut selections, Some(&mut plan), PageLayout::PORTRAIT);
    reader.opened = true;
    reader.has_page = true;
    reader.info.page_count = MAX_PAGES + 1;
    let mut shared = Box::new([0; BANK_BYTES]);
    let mut storage = Storage::new(&mut shared);
    let mut loan = Box::new(Bank([0; newt_phased_sink::FRAME_BYTES]));
    let (mut files, mut hash, mut source, mut parser, mut breaker) =
        (Files::default(), Hash::default(), Source, Parser, Breaks);
    let mut operation = OperationPhased::new(&mut reader, &mut storage, &mut *loan, &mut parser, &mut breaker);
    let result = PhasedChapterCache { store: &mut files, hash: &mut hash, settings: settings() }.capture(
        &mut source, &[0; 32], CacheRequest { spine: 0, target: MAX_PAGES, anchor: false,
            staged: false, build_on_miss: false, cache_only: true }, &mut operation);
    assert_eq!(result, ShowResult { status: Status::NotFound, hit: false });
    assert_eq!((files.probes, hash.0), (0, 0));
}

#[test]
fn segmented_chapter_falls_back_to_whole_base_cache_and_skips_when_complete() {
    use super::session_adapter::{cached_for_language_ordered, identity};
    use newt_core::cache_names::segment::{self, ChapterSegment};
    use std::vec;

    struct DistinctHash { fail_at: usize, calls: usize }
    impl CacheHash for DistinctHash {
        fn hash(&mut self, input: &[u8], out: &mut [u8; 32]) -> bool {
            self.calls += 1;
            if self.fail_at != 0 && self.calls == self.fail_at {
                return false;
            }
            let mut h = 0xcbf2_9ce4_8422_2325u64;
            for &b in input {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
            for chunk in out.chunks_exact_mut(8) {
                chunk.copy_from_slice(&h.to_le_bytes());
                h = h.rotate_left(13) ^ 0x9e37_79b9_7f4a_7c15;
            }
            true
        }
    }
    struct RoutingStore {
        present: Vec<[u8; 69]>,
        queried: Vec<[u8; 69]>,
        probed: Vec<[u8; 69]>,
    }
    impl CacheStorage for RoutingStore {
        fn file_size(&mut self, _: &[u8]) -> i64 { -1 }
        fn read_at(&mut self, _: &[u8], _: u32, _: &mut [u8]) -> i32 { -1 }
        fn remove(&mut self, _: &[u8]) -> bool { false }
        fn begin_write(&mut self, _: &[u8]) -> bool { false }
        fn write(&mut self, _: &[u8]) -> bool { false }
        fn end_write(&mut self) -> bool { false }
    }
    impl CachePresence for RoutingStore {
        fn with_index<R>(&mut self, _: &[u8; 32], _: impl FnOnce(&mut dyn crate::index_build::Store) -> R) -> Option<R> { None }
        fn present(&mut self, name: &[u8], _: bool) -> bool {
            self.present.iter().any(|p| p.as_slice() == name)
        }
    }
    impl ReadScope for RoutingStore {
        fn query<R>(&mut self, name: &[u8], _: bool, _: &mut [u8], _: &mut dyn FnMut() -> bool,
            _: impl FnOnce(&mut dyn CacheStorage) -> R,
        ) -> Result<(R, bool), Status> {
            let mut key = [0u8; 69];
            key.copy_from_slice(&name[..69]);
            self.queried.push(key);
            Err(Status::NotFound)
        }
    }
    impl ProducerProbe for RoutingStore {
        fn producer_probe(&mut self, name: &[u8], _: &dyn Fn() -> bool) -> MissingProbe {
            let mut key = [0u8; 69];
            key.copy_from_slice(&name[..69]);
            self.probed.push(key);
            if self.present.iter().any(|p| p == &key) {
                MissingProbe::Complete
            } else {
                MissingProbe::Ready
            }
        }
        fn release_for_admission(&mut self) -> bool { true }
    }

    let digest = [0x42u8; 32];
    let mut hash = DistinctHash { fail_at: 0, calls: 0 };
    let (base, _) = identity(settings(), &digest, 0, &mut hash, BookLanguage::default()).unwrap();
    let derive_seg = |index: u32, h: &mut DistinctHash| -> [u8; 69] {
        let mut buf = [0u8; 128];
        buf[..69].copy_from_slice(&base);
        let seg = ChapterSegment { index, pages: 129, chars: 129_000 };
        assert!(segment::segment_name(seg, &mut buf, &mut |b, d| h.hash(b, d)));
        let mut out = [0u8; 69];
        out.copy_from_slice(&buf[..69]);
        out
    };
    let seg0 = derive_seg(0, &mut hash);
    let seg1 = derive_seg(1, &mut hash);
    let map = {
        let mut buf = [0u8; 128];
        buf[..69].copy_from_slice(&base);
        assert!(segment::map_name(&mut buf, &mut |b, d| hash.hash(b, d)));
        let mut out = [0u8; 69];
        out.copy_from_slice(&buf[..69]);
        out
    };

    let mut selections = [Selection::default(), Selection::default()];
    let mut runs = [newt_phased_sink::Run::default(); newt_phased_sink::RUNS];
    let mut text = [0; newt_phased_sink::TEXT];
    let mut plan = Plan::new(&mut runs, &mut text);
    let mut reader = PhasedReader::new(&mut selections, Some(&mut plan), PageLayout::PORTRAIT);
    reader.opened = true;
    reader.has_page = true;
    reader.info.spine = 0;
    reader.info.page_count = 129;
    reader.info.total_chars = 129_000;
    let mut shared = Box::new([0; BANK_BYTES]);
    let mut storage = Storage::new(&mut shared);
    let mut loan = Box::new(Bank([0; newt_phased_sink::FRAME_BYTES]));
    let (mut source, mut parser, mut breaker) = (Source, Parser, Breaks);

    // 1. 129-page whole-only cache: !request.anchor misses seg0 and falls back to base .fibp,
    // and producer_stored recognizes complete base .fibp without scheduling production.
    let mut whole_only = RoutingStore { present: vec![base], queried: Vec::new(), probed: Vec::new() };
    {
        let mut op = OperationPhased::new(&mut reader, &mut storage, &mut *loan, &mut parser, &mut breaker);
        let mut cache = PhasedChapterCache { store: &mut whole_only, hash: &mut hash, settings: settings() };
        let req = CacheRequest { spine: 0, target: 1, anchor: false, staged: false, build_on_miss: false, cache_only: true };
        let _ = cache.capture(&mut source, &digest, req, &mut op);
        let mut parsed = false;
        let status = cache.producer_stored(&mut source, &digest, u32::MAX, None, &|| false, &mut parsed, &mut op);
        assert_eq!(status, MissingProbe::Complete);
    }
    assert_eq!(whole_only.queried, vec![seg0, base], "segment miss must fall back to base .fibp");
    assert_eq!(whole_only.probed.last(), Some(&base), "incomplete segments must check base .fibp");

    // 2. Complete segmented cache: producer_stored returns Complete with 0 base .fibp probes.
    let mut seg_complete = RoutingStore { present: vec![seg0, seg1, map], queried: Vec::new(), probed: Vec::new() };
    {
        let mut op = OperationPhased::new(&mut reader, &mut storage, &mut *loan, &mut parser, &mut breaker);
        let mut cache = PhasedChapterCache { store: &mut seg_complete, hash: &mut hash, settings: settings() };
        let mut parsed = false;
        let status = cache.producer_stored(&mut source, &digest, u32::MAX, None, &|| false, &mut parsed, &mut op);
        assert_eq!(status, MissingProbe::Complete);
    }
    assert!(!seg_complete.probed.contains(&base), "complete segmented chapter must not probe base .fibp");

    // 3. cached_for_language_ordered reports base (Some(false)) even when map_name hash fails.
    let mut flaky = DistinctHash { fail_at: 2, calls: 0 };
    let matched = cached_for_language_ordered(
        settings(), &digest, 0, &mut flaky, BookLanguage::default(), true,
        &mut |name| name == base.as_slice(),
    );
    assert_eq!(matched, Some(false), "base fallback after failed map hash must report is_map=false");
}
