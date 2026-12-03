// SPDX-License-Identifier: MIT
//! Focused unit tests for whole-chapter cached anchor replay (#237).
extern crate std;
use super::*;
use newt_core::{
    cache_names::segment::{ChapterSegment, SegmentAnchor},
    chapter_layout::types::{Bytes, Page, Run},
    page_cache::{Anchor, CacheStorage, IndexChunk, PageCacheWriter, Profile, WriterMemory},
    zip_container::hash_path,
};
use newt_phased_sink::{FRAME_BYTES, Plan, RUNS, Run as SinkRun, TEXT};
use newt_reader_navigation::{
    AMBIGUOUS_ANCHOR, BookView, Declaration, Item, Member, RECORD_OVERFLOW,
};
use std::{boxed::Box, vec, vec::Vec};

#[repr(align(16))]
struct TestBank([u8; crate::phase_storage::BANK_BYTES]);

struct TestLoan(Vec<u8>);
impl BuildLoan for TestLoan {
    fn with_parse<R>(&mut self, work: impl for<'a> FnOnce(&'a mut [u8]) -> R) -> Result<R, Status> {
        Ok(work(&mut self.0))
    }
}

struct MockBook {
    spines: Vec<&'static [u8]>,
    toc: Vec<(&'static [u8], &'static [u8], &'static [u8], u8)>,
}
impl BookView for MockBook {
    fn spine_count(&self) -> usize { self.spines.len() }
    fn spine_item(&self, index: usize) -> Option<Item<'_>> {
        self.spines.get(index).map(|&href| Item { href: Some(href), media: Some(b"application/xhtml+xml") })
    }
    fn toc_count(&self) -> usize { self.toc.len() }
    fn toc_entry(&self, index: usize) -> Option<Declaration<'_>> {
        self.toc.get(index).map(|&(title, href, fragment, depth)| Declaration { title, href, fragment, depth })
    }
    fn member(&self, _: &[u8]) -> Option<Member> { Some(Member { method: 0, uncompressed: 1024 }) }
}

struct MemStore {
    bytes: Vec<u8>,
    finish: bool,
    read_failure: usize,
    reads: usize,
}
impl MemStore {
    fn from_anchors(generation: u32, pages: u32, anchors: &[(u32, u32)]) -> Self {
        let mut store = Self { bytes: Vec::new(), finish: true, read_failure: 0, reads: 0 };
        let mut chunks = [IndexChunk::default(), IndexChunk::default()];
        let mut buf = [Anchor::default(); 192];
        let mut mem = WriterMemory { chunks: &mut chunks, anchors: &mut buf };
        let mut writer = PageCacheWriter::new(Profile::Small);
        assert!(writer.begin(&mut store, b"cache.fibp", generation, &mem));
        for index in 0..pages {
            let runs = [Run { text: Bytes { start: 0, len: 1 }, x: 3, baseline: 21, size: 18, flags: 0 }];
            let page = Page { bytes: b"x", runs: &runs, images: &[], links: &[], index, char_start: index * 40 };
            assert!(writer.on_page(&mut store, &mut mem, &page));
        }
        for &(h, ch) in anchors {
            writer.on_anchor(&mut mem, h, ch);
        }
        writer.set_total_chars(pages * 40);
        assert!(writer.finish(&mut store, b"cache.fibp", &mem));
        store
    }
}
impl CacheStorage for MemStore {
    fn file_size(&mut self, _: &[u8]) -> i64 { self.bytes.len() as i64 }
    fn read_at(&mut self, _: &[u8], at: u32, out: &mut [u8]) -> i32 {
        self.reads += 1;
        if self.reads == self.read_failure { return -1; }
        let Some(slice) = self.bytes.get(at as usize..) else { return -1; };
        let n = slice.len().min(out.len());
        out[..n].copy_from_slice(&slice[..n]);
        n as i32
    }
    fn remove(&mut self, _: &[u8]) -> bool { self.bytes.clear(); true }
    fn begin_write(&mut self, _: &[u8]) -> bool { self.bytes.clear(); true }
    fn write(&mut self, bytes: &[u8]) -> bool { self.bytes.extend_from_slice(bytes); true }
    fn end_write(&mut self) -> bool { true }
}
impl CachePresence for MemStore {
    fn with_index<R>(&mut self, _: &[u8; 32], _: impl FnOnce(&mut dyn crate::index_build::Store) -> R) -> Option<R> { None }
    fn present(&mut self, _: &[u8], _: bool) -> bool { !self.bytes.is_empty() }
}
impl ReadScope for MemStore {
    fn query<R>(&mut self, _: &[u8], _: bool, _: &mut [u8],
        source_live: &mut dyn FnMut() -> bool,
        read: impl FnOnce(&mut dyn CacheStorage) -> R,
    ) -> Result<(R, bool), Status> {
        if !source_live() { return Err(Status::Stale); }
        let r = read(self);
        let fresh = source_live();
        Ok((r, fresh && self.finish))
    }
}

struct TestSource { probes: usize, fail_at: usize }
impl BookSource for TestSource {
    fn size(&self) -> u64 { 64 }
    fn read_at(&mut self, _: u64, _: &mut [u8]) -> i32 {
        self.probes += 1;
        if self.probes == self.fail_at { -1 } else { 0 }
    }
}
struct Noop;
impl crate::hash_provider::CacheHash for Noop {
    fn hash(&mut self, _: &[u8], _: &mut Digest) -> bool { false }
}
impl ParserBackend for Noop {
    fn create(&mut self) -> bool { false }
    fn feed(&mut self, _: &[u8], _: bool, _: &mut dyn xml_session::Handler) -> bool { false }
    fn close(&mut self) {}
}
impl LineBreak for Noop {
    fn breaks(&mut self, _: &[u8], _: Option<&core::ffi::CStr>, _: &mut [u8]) {}
}

fn single_frag_book() -> MockBook {
    MockBook {
        spines: vec![b"c00.xhtml", b"c01.xhtml"],
        toc: vec![(b"Alpha Dawn", b"c00.xhtml", b"", 0), (b"Beta Creek", b"c01.xhtml", b"ch2", 0)],
    }
}

struct PlanBuf {
    runs: Box<[SinkRun; RUNS]>,
    text: Box<[u8; TEXT]>,
}
impl PlanBuf {
    fn new() -> Self {
        Self { runs: Box::new([SinkRun::default(); RUNS]), text: Box::new([0; TEXT]) }
    }
    fn plan(&mut self) -> Plan<'_> {
        Plan::new(&mut self.runs, &mut self.text)
    }
}

fn setup_reader<'a, 'b>(
    selections: &'a mut [Selection; 2],
    plan: &'a mut Plan<'b>,
    book: &MockBook,
    active_spine: u32,
    staged_spine: Option<u32>,
) -> PhasedReader<'a, 'b> {
    assert!(selections[0].navigation.bind(book, active_spine));
    if let Some(sp) = staged_spine {
        assert!(selections[1].navigation.bind(book, sp));
    }
    let mut reader = PhasedReader::new(selections, Some(plan), PageLayout::PORTRAIT);
    reader.opened = true;
    reader.has_page = true;
    reader.source_bytes = 64;
    reader.info.spine = active_spine;
    reader
}

fn read_and_publish(
    reader: &mut PhasedReader<'_, '_>,
    store: &mut MemStore,
    source: &mut TestSource,
    generation: u32,
    request: CacheRequest,
    located: Option<SegmentAnchor>,
    publish: bool,
) -> Status {
    let mut shared = Box::new(TestBank([0; crate::phase_storage::BANK_BYTES]));
    let mut storage = Storage::new(&mut shared.0);
    let mut loan = TestLoan(vec![0; crate::phase_storage::BANK_BYTES + 16]);
    let (mut hash, mut parser, mut breaker) = (Noop, Noop, Noop);
    let mut op = OperationPhased::new(reader, &mut storage, &mut loan, &mut parser, &mut breaker);
    if request.staged {
        op.staged = Some((request.spine, 64, false, false));
    }
    let mut cache = PhasedChapterCache { store, hash: &mut hash, settings: ViewSettings::default() };
    let status = cache.read_entry(source, b"cache.fibp", generation, request, located, &mut op);
    if status != Status::Ok || !publish {
        return status;
    }
    let mut frame = Box::new([0u8; FRAME_BYTES]);
    reader.publish(source, &mut frame)
}

#[test]
fn whole_chapter_replay_resolves_staged_and_stays_idempotent_across_live_and_cached() {
    let book = single_frag_book();
    let mut selections = [Selection::default(), Selection::default()];
    let mut plan_buf = PlanBuf::new();
    let mut plan = plan_buf.plan();
    let mut reader = setup_reader(&mut selections, &mut plan, &book, 0, Some(1));
    let mut store = MemStore::from_anchors(17, 2, &[(hash_path(b"ch2"), 0)]);
    let mut source = TestSource { probes: 0, fail_at: 0 };

    // 1. Staged whole-chapter cache hit resolves #ch2 -> "Beta Creek"
    let req_staged = CacheRequest { spine: 1, target: 0, anchor: false, staged: true, build_on_miss: false, cache_only: true };
    assert_eq!(read_and_publish(&mut reader, &mut store, &mut source, 17, req_staged, None, true), Status::Ok);
    assert_eq!(reader.current_section().label, b"Beta Creek");
    assert!(!reader.current_section().generic);
    assert_eq!(reader.selection().navigation.issues(), 0);

    // 2. Same-spine cached turn (copies active Selection) -> still "Beta Creek", NOT AMBIGUOUS
    let req_same = CacheRequest { spine: 1, target: 1, anchor: false, staged: false, build_on_miss: false, cache_only: true };
    assert_eq!(read_and_publish(&mut reader, &mut store, &mut source, 17, req_same, None, true), Status::Ok);
    assert_eq!(reader.current_section().label, b"Beta Creek");
    assert_eq!(reader.selection().navigation.issues(), 0);

    // 3. Simulated live pass -> cached turn -> live pass stays resolved, never AMBIGUOUS
    let nav = &mut reader.selections[reader.active].navigation;
    nav.begin_anchors();
    nav.observe_anchor(hash_path(b"ch2"), 0);
    assert_eq!(read_and_publish(&mut reader, &mut store, &mut source, 17, req_same, None, true), Status::Ok);
    assert_eq!(reader.current_section().label, b"Beta Creek");
    assert_eq!(reader.selection().navigation.issues(), 0);
    let nav = &mut reader.selections[reader.active].navigation;
    nav.begin_anchors();
    nav.observe_anchor(hash_path(b"ch2"), 0);
    assert_eq!(reader.current_section().label, b"Beta Creek");
    assert_eq!(reader.selection().navigation.issues(), 0);
}

#[test]
fn duplicate_id_and_same_position_distinct_titles_stay_ambiguous_on_replay() {
    let book = single_frag_book();
    let mut selections = [Selection::default(), Selection::default()];
    let mut plan_buf = PlanBuf::new();
    let mut plan = plan_buf.plan();
    let mut reader = setup_reader(&mut selections, &mut plan, &book, 0, Some(1));
    let mut store = MemStore::from_anchors(17, 2, &[(hash_path(b"ch2"), 0), (hash_path(b"ch2"), 40)]);
    let mut source = TestSource { probes: 0, fail_at: 0 };
    let req = CacheRequest { spine: 1, target: 0, anchor: false, staged: true, build_on_miss: false, cache_only: true };
    assert_eq!(read_and_publish(&mut reader, &mut store, &mut source, 17, req, None, true), Status::Ok);
    assert!(reader.current_section().generic);
    assert_eq!(reader.current_section().label, b"Section 2");
    assert_ne!(reader.selection().navigation.issues() & AMBIGUOUS_ANCHOR, 0);

    let two_book = MockBook {
        spines: vec![b"c00.xhtml", b"c01.xhtml"],
        toc: vec![(b"One", b"c01.xhtml", b"a", 0), (b"Two", b"c01.xhtml", b"b", 0)],
    };
    let mut sel2 = [Selection::default(), Selection::default()];
    let mut r2 = setup_reader(&mut sel2, &mut plan, &two_book, 0, Some(1));
    let mut st2 = MemStore::from_anchors(17, 2, &[(hash_path(b"a"), 0), (hash_path(b"b"), 0)]);
    assert_eq!(read_and_publish(&mut r2, &mut st2, &mut source, 17, req, None, true), Status::Ok);
    assert!(r2.current_section().generic);
    assert_ne!(r2.selection().navigation.issues() & AMBIGUOUS_ANCHOR, 0);
}

#[test]
fn cap_192_over_128_pages_and_segments_never_replay_and_preserve_live_selection() {
    let book = single_frag_book();
    let mut anchors = vec![(hash_path(b"ch2"), 0)];
    for i in 1..192u32 {
        anchors.push((0x9000_0000 + i, i));
    }
    let mut store192 = MemStore::from_anchors(17, 2, &anchors);
    let mut source = TestSource { probes: 0, fail_at: 0 };
    let mut plan_buf = PlanBuf::new();
    let mut plan = plan_buf.plan();

    // 1. Fresh staged spine with 192 anchors -> cap skips replay -> stays generic
    let mut sel = [Selection::default(), Selection::default()];
    let mut reader = setup_reader(&mut sel, &mut plan, &book, 0, Some(1));
    let req_staged = CacheRequest { spine: 1, target: 0, anchor: false, staged: true, build_on_miss: false, cache_only: true };
    assert_eq!(read_and_publish(&mut reader, &mut store192, &mut source, 17, req_staged, None, true), Status::Ok);
    assert!(reader.current_section().generic);

    // 2. Same-spine cached turn after live pass with 192 anchors -> skips replay, keeps live resolution
    reader.selections[reader.active].navigation.observe_anchor(hash_path(b"ch2"), 0);
    assert_eq!(reader.current_section().label, b"Beta Creek");
    let req_same = CacheRequest { spine: 1, target: 1, anchor: false, staged: false, build_on_miss: false, cache_only: true };
    assert_eq!(read_and_publish(&mut reader, &mut store192, &mut source, 17, req_same, None, true), Status::Ok);
    assert_eq!(reader.current_section().label, b"Beta Creek");

    // 3. Base-name file at exact 128-page boundary replays; 129-page base-name file stays generic
    let mut store128 = MemStore::from_anchors(17, 128, &[(hash_path(b"ch2"), 0)]);
    let mut sel128 = [Selection::default(), Selection::default()];
    let mut r128 = setup_reader(&mut sel128, &mut plan, &book, 0, Some(1));
    assert_eq!(read_and_publish(&mut r128, &mut store128, &mut source, 17, req_staged, None, true), Status::Ok);
    assert_eq!(r128.current_section().label, b"Beta Creek");

    let mut store129 = MemStore::from_anchors(17, 129, &[(hash_path(b"ch2"), 0)]);
    let mut sel129 = [Selection::default(), Selection::default()];
    let mut r129 = setup_reader(&mut sel129, &mut plan, &book, 0, Some(1));
    assert_eq!(read_and_publish(&mut r129, &mut store129, &mut source, 17, req_staged, None, true), Status::Ok);
    assert!(r129.current_section().generic);
    assert_eq!(r129.current_section().label, b"Section 2");

    // 4. Located segment hit (located=Some) never replays even with 1 anchor and <=128 pages
    let mut store1 = MemStore::from_anchors(17, 2, &[(hash_path(b"ch2"), 0)]);
    let mut sel_loc = [Selection::default(), Selection::default()];
    let mut r_loc = setup_reader(&mut sel_loc, &mut plan, &book, 0, Some(1));
    let loc = SegmentAnchor { segment: ChapterSegment { index: 0, pages: 2, chars: 80 }, start: 0 };
    assert_eq!(read_and_publish(&mut r_loc, &mut store1, &mut source, 17, req_staged, Some(loc), true), Status::Ok);
    assert!(r_loc.current_section().generic);
}

#[test]
fn failed_wrong_gen_unfinished_and_discarded_reads_leave_active_selection_unchanged() {
    let book = single_frag_book();
    let mut plan_buf = PlanBuf::new();
    let mut plan = plan_buf.plan();
    let req = CacheRequest { spine: 1, target: 0, anchor: false, staged: true, build_on_miss: false, cache_only: true };

    // Wrong generation -> Stale, active selection ("Alpha Dawn") and staged nav unchanged
    let mut sel = [Selection::default(), Selection::default()];
    let mut reader = setup_reader(&mut sel, &mut plan, &book, 0, Some(1));
    let mut store = MemStore::from_anchors(17, 2, &[(hash_path(b"ch2"), 0)]);
    let mut source = TestSource { probes: 0, fail_at: 0 };
    assert_eq!(read_and_publish(&mut reader, &mut store, &mut source, 99, req, None, true), Status::Stale);
    assert_eq!(reader.current_section().label, b"Alpha Dawn");
    assert!(reader.staged_selection().navigation.section(0).generic);

    // Unfinished scope (finish=false) -> Stale, active and staged nav unchanged
    store.finish = false;
    assert_eq!(read_and_publish(&mut reader, &mut store, &mut source, 17, req, None, true), Status::Stale);
    assert_eq!(reader.current_section().label, b"Alpha Dawn");
    assert!(reader.staged_selection().navigation.section(0).generic);
    store.finish = true;

    // Read failure mid-query -> IoError, active and staged nav unchanged
    store.read_failure = 4;
    store.reads = 0;
    assert_eq!(read_and_publish(&mut reader, &mut store, &mut source, 17, req, None, true), Status::IoError);
    assert_eq!(reader.current_section().label, b"Alpha Dawn");
    assert!(reader.staged_selection().navigation.section(0).generic);
    store.read_failure = 0;

    // Failed prepare_cached (source fails on 3rd probe, right inside prepare_cached after with_parse)
    let mut failing_src = TestSource { probes: 0, fail_at: 3 };
    assert_eq!(read_and_publish(&mut reader, &mut store, &mut failing_src, 17, req, None, true), Status::IoError);
    assert_eq!(reader.current_section().label, b"Alpha Dawn");
    assert!(reader.staged_selection().navigation.section(0).generic);

    // Discarded candidate after capture: discard_candidate clears pending/staged without leaking into next turn
    let mut ok_src = TestSource { probes: 0, fail_at: 0 };
    {
        let mut shared = Box::new(TestBank([0; crate::phase_storage::BANK_BYTES]));
        let mut storage = Storage::new(&mut shared.0);
        let mut loan = TestLoan(vec![0; crate::phase_storage::BANK_BYTES + 16]);
        let (mut hash, mut parser, mut breaker) = (Noop, Noop, Noop);
        let mut op = OperationPhased::new(&mut reader, &mut storage, &mut loan, &mut parser, &mut breaker);
        op.staged = Some((1, 64, false, false));
        let mut cache = PhasedChapterCache { store: &mut store, hash: &mut hash, settings: ViewSettings::default() };
        assert_eq!(cache.read_entry(&mut ok_src, b"cache.fibp", 17, req, None, &mut op), Status::Ok);
        assert_eq!(op.discard_candidate(Status::Stale), Status::Stale);
        assert!(op.staged.is_none());
    }
    assert!(reader.pending.is_none());
    assert_eq!(reader.current_section().label, b"Alpha Dawn");

    // Subsequent successful same-spine turn on spine 0 keeps "Alpha Dawn" cleanly
    let mut store0 = MemStore::from_anchors(17, 2, &[]);
    let req_s0 = CacheRequest { spine: 0, target: 1, anchor: false, staged: false, build_on_miss: false, cache_only: true };
    assert_eq!(read_and_publish(&mut reader, &mut store0, &mut ok_src, 17, req_s0, None, true), Status::Ok);
    assert_eq!(reader.current_section().label, b"Alpha Dawn");
    assert_eq!(reader.selection().navigation.issues(), 0);
}

#[test]
fn over_twelve_targets_and_multi_entry_chapter_match_live_layout() {
    let mut plan_buf = PlanBuf::new();
    let mut plan = plan_buf.plan();
    let mut source = TestSource { probes: 0, fail_at: 0 };
    let req = CacheRequest { spine: 1, target: 0, anchor: false, staged: true, build_on_miss: false, cache_only: true };

    // >12 targets -> RECORD_OVERFLOW -> stays generic matching live layout
    let gt12 = MockBook {
        spines: vec![b"c00.xhtml", b"c01.xhtml"],
        toc: (0..13).map(|_| (b"Item".as_slice(), b"c01.xhtml".as_slice(), b"ch2".as_slice(), 0u8)).collect(),
    };
    let mut sel12 = [Selection::default(), Selection::default()];
    let mut r12 = setup_reader(&mut sel12, &mut plan, &gt12, 0, Some(1));
    let mut st12 = MemStore::from_anchors(17, 2, &[(hash_path(b"ch2"), 0)]);
    assert_eq!(read_and_publish(&mut r12, &mut st12, &mut source, 17, req, None, true), Status::Ok);
    assert!(r12.current_section().generic);
    assert_ne!(r12.selection().navigation.issues() & RECORD_OVERFLOW, 0);

    // Multi-entry chapter: Part One at 0, Part Two at 40
    let multi = MockBook {
        spines: vec![b"c00.xhtml", b"c01.xhtml"],
        toc: vec![
            (b"Alpha Dawn", b"c00.xhtml", b"", 0),
            (b"Part One", b"c01.xhtml", b"p1", 0),
            (b"Part Two", b"c01.xhtml", b"p2", 0),
        ],
    };
    let mut selm = [Selection::default(), Selection::default()];
    let mut rm = setup_reader(&mut selm, &mut plan, &multi, 0, Some(1));
    let mut stm = MemStore::from_anchors(17, 2, &[(hash_path(b"p1"), 0), (hash_path(b"p2"), 40)]);
    assert_eq!(read_and_publish(&mut rm, &mut stm, &mut source, 17, req, None, true), Status::Ok);
    assert_eq!(rm.current_section().label, b"Part One");
    let req_p1 = CacheRequest { spine: 1, target: 1, anchor: false, staged: false, build_on_miss: false, cache_only: true };
    assert_eq!(read_and_publish(&mut rm, &mut stm, &mut source, 17, req_p1, None, true), Status::Ok);
    assert_eq!(rm.current_section().label, b"Part Two");
}

#[test]
fn negative_control_removing_anchor_replay_leaves_cached_chapter_generic() {
    let book = single_frag_book();
    let mut selections = [Selection::default(), Selection::default()];
    let mut plan_buf = PlanBuf::new();
    let mut plan = plan_buf.plan();
    let mut reader = setup_reader(&mut selections, &mut plan, &book, 0, Some(1));
    let mut store = MemStore::from_anchors(17, 2, &[(hash_path(b"ch2"), 0)]);
    let mut source = TestSource { probes: 0, fail_at: 0 };
    let req = CacheRequest { spine: 1, target: 0, anchor: false, staged: true, build_on_miss: false, cache_only: true };

    let mut shared = Box::new(TestBank([0; crate::phase_storage::BANK_BYTES]));
    let mut storage = Storage::new(&mut shared.0);
    let mut loan = TestLoan(vec![0; crate::phase_storage::BANK_BYTES + 16]);
    let miss = crate::reader::cache_show::Miss::default();
    let status = storage.cache_page(
        &mut loan, &mut store, b"cache.fibp", false, 17, req, None, None,
        &mut source, 64, &miss, &mut reader,
        // Control: replay call removed; staged navigation receives no anchors.
        |_, _| {},
        |reader, source, page, pages, chars, end, _| {
            prepare_cached(reader, source, page, req.spine, pages, chars, end)
        },
    ).unwrap();
    assert_eq!(status, Status::Ok);
    let mut frame = Box::new([0u8; FRAME_BYTES]);
    assert_eq!(reader.publish(&mut source, &mut frame), Status::Ok);
    assert!(reader.current_section().generic);
    assert_eq!(reader.current_section().label, b"Section 2");
    assert_ne!(reader.current_section().label, b"Beta Creek");
}
