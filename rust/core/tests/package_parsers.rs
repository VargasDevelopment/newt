//! Focused package-mapping and exact-ID resolution tests for `package_parsers`.
use newt_core::member_check::Checked;
use newt_core::package_parsers::{
    ManifestItem, PackageResult, PackageStorage, Workflow, parse_package, parse_package_allocated,
};
use newt_core::xml_session::{Attributes, Handler, PARSE_CHUNK, ParserBackend};
use newt_core::zip_container::{Status, hash_path};
use newt_core::zip_window::{arena::Arena, source::BookSource};

// Two distinct ASCII IDs with identical 32-bit FNV-1a hash_path values.
const COLLIDE_A: &[u8] = b"ica4fef2f4f5e837e";
const COLLIDE_B: &[u8] = b"iebf558cad0143146";

struct SliceSource<'a>(&'a [u8]);
impl BookSource for SliceSource<'_> {
    fn size(&self) -> u64 {
        self.0.len() as u64
    }
    fn read_at(&mut self, at: u64, out: &mut [u8]) -> i32 {
        let tail = self.0.get(at as usize..).unwrap_or_default();
        let n = tail.len().min(out.len());
        out[..n].copy_from_slice(&tail[..n]);
        n as i32
    }
}

struct Attrs<'a> {
    pairs: &'a [(&'a [u8], &'a [u8])],
    cursor: usize,
}
impl Attributes for Attrs<'_> {
    fn next(&mut self) -> Option<(&[u8], &[u8])> {
        let value = self.pairs.get(self.cursor).copied();
        self.cursor += usize::from(value.is_some());
        value
    }
    fn local(&self, name: &[u8]) -> Option<&[u8]> {
        newt_core::xml_input::attr_local(self.pairs, name)
    }
    fn exact(&self, name: &[u8]) -> Option<&[u8]> {
        newt_core::xml_input::attr_exact(self.pairs, name)
    }
}

#[derive(Clone, Copy)]
enum Event<'a> {
    Start(&'a [u8], &'a [(&'a [u8], &'a [u8])]),
    End(&'a [u8]),
}

struct ScriptedBackend<'a> {
    events: &'a [Event<'a>],
    creates: usize,
    closes: usize,
    fail_on_pass: Option<usize>,
}
impl<'a> ScriptedBackend<'a> {
    fn new(events: &'a [Event<'a>]) -> Self {
        Self { events, creates: 0, closes: 0, fail_on_pass: None }
    }
}
impl ParserBackend for ScriptedBackend<'_> {
    fn create(&mut self) -> bool {
        self.creates += 1;
        true
    }
    fn close(&mut self) {
        self.closes += 1;
    }
    fn feed(&mut self, bytes: &[u8], final_chunk: bool, h: &mut dyn Handler) -> bool {
        if !bytes.is_empty() {
            for &event in self.events {
                match event {
                    Event::Start(name, pairs) => {
                        let mut attrs = Attrs { pairs, cursor: 0 };
                        h.start_element(name, &mut attrs);
                    }
                    Event::End(name) => h.end_element(name),
                }
            }
        }
        !(final_chunk && self.fail_on_pass == Some(self.creates))
    }
}

fn run_events(
    events: &[Event<'_>],
) -> (Status, Vec<String>, Vec<String>, Vec<bool>, usize, usize) {
    let mut source = SliceSource(b"x");
    let mut backend = ScriptedBackend::new(events);
    let mut buffer = [0u8; PARSE_CHUNK];
    let mut memory = vec![0u8; 4096];
    let mut arena = Arena::new(&mut memory);
    let mut manifest = vec![ManifestItem::default(); 32];
    let mut hashes = vec![0u32; 32];
    let mut spine = vec![0u16; 32];
    let mut out = PackageResult::default();
    let mut workflow = Workflow {
        policy: None,
        source: &mut source,
        backend: &mut backend,
        decoder: None,
        buffer: Some(&mut buffer),
        filter: None,
    };
    let status = parse_package(
        &mut workflow,
        &Checked::raw(1),
        b"OEBPS",
        &mut arena,
        PackageStorage {
            manifest: &mut manifest,
            spine_hashes: &mut hashes,
            spine: &mut spine,
        },
        &mut out,
    );
    assert_eq!(backend.creates, backend.closes);
    let chapters = spine[..out.spine_count]
        .iter()
        .map(|&idx| {
            let href = manifest[usize::from(idx)].href.unwrap();
            String::from_utf8(arena.c_string(href).unwrap().to_vec()).unwrap()
        })
        .collect();
    let manifest_ids = manifest[..out.manifest_count]
        .iter()
        .map(|m| String::from_utf8(arena.c_string(m.id.unwrap()).unwrap().to_vec()).unwrap())
        .collect();
    let covers = manifest[..out.manifest_count]
        .iter()
        .map(|m| m.is_cover_image)
        .collect();
    (status, chapters, manifest_ids, covers, backend.creates, arena.used())
}

#[test]
fn pinned_accepted_chapter_mapping_goldens() {
    use Event::*;
    // 1. Standard multi-chapter spine including linear="no".
    let standard = [
        Start(b"manifest", &[]),
        Start(b"item", &[(b"id", b"c0"), (b"href", b"c0.xhtml")]),
        End(b"item"),
        Start(b"item", &[(b"id", b"c1"), (b"href", b"c1.xhtml")]),
        End(b"item"),
        Start(b"item", &[(b"id", b"c2"), (b"href", b"c2.xhtml")]),
        End(b"item"),
        End(b"manifest"),
        Start(b"spine", &[]),
        Start(b"itemref", &[(b"idref", b"c0")]),
        End(b"itemref"),
        Start(b"itemref", &[(b"idref", b"c1"), (b"linear", b"no")]),
        End(b"itemref"),
        Start(b"itemref", &[(b"idref", b"c2")]),
        End(b"itemref"),
        End(b"spine"),
    ];
    let (status, chapters, _, _, passes, _) = run_events(&standard);
    assert_eq!(status, Status::Ok);
    assert_eq!(passes, 2);
    assert_eq!(chapters, ["OEBPS/c0.xhtml", "OEBPS/c1.xhtml", "OEBPS/c2.xhtml"]);

    // 2. Missing idref attribute and missing manifest attributes are omitted from
    // the chapter table; valid chapters keep 0-based compacted indices.
    let missing_attrs = [
        Start(b"manifest", &[]),
        Start(b"item", &[(b"href", b"no-id.xhtml")]),
        End(b"item"),
        Start(b"item", &[(b"id", b"no-href")]),
        End(b"item"),
        Start(b"item", &[(b"id", b"c0"), (b"href", b"c0.xhtml")]),
        End(b"item"),
        Start(b"item", &[(b"id", b"c1"), (b"href", b"c1.xhtml")]),
        End(b"item"),
        End(b"manifest"),
        Start(b"spine", &[]),
        Start(b"itemref", &[]),
        End(b"itemref"),
        Start(b"itemref", &[(b"idref", b"c0")]),
        End(b"itemref"),
        Start(b"itemref", &[]),
        End(b"itemref"),
        Start(b"itemref", &[(b"idref", b"c1")]),
        End(b"itemref"),
        End(b"spine"),
    ];
    let (status, chapters, manifest_ids, _, passes, _) = run_events(&missing_attrs);
    assert_eq!(status, Status::Ok);
    assert_eq!(passes, 2);
    assert_eq!(manifest_ids, ["c0", "c1"]);
    assert_eq!(chapters, ["OEBPS/c0.xhtml", "OEBPS/c1.xhtml"]);

    // 3. Unresolved idrefs before and between valid chapters are omitted from
    // the chapter table; resolved chapters keep 0-based compacted indices.
    let unresolved = [
        Start(b"manifest", &[]),
        Start(b"item", &[(b"id", b"c0"), (b"href", b"c0.xhtml")]),
        End(b"item"),
        Start(b"item", &[(b"id", b"c1"), (b"href", b"c1.xhtml")]),
        End(b"item"),
        End(b"manifest"),
        Start(b"spine", &[]),
        Start(b"itemref", &[(b"idref", b"missing-first")]),
        End(b"itemref"),
        Start(b"itemref", &[(b"idref", b"c0")]),
        End(b"itemref"),
        Start(b"itemref", &[(b"idref", b"missing-middle")]),
        End(b"itemref"),
        Start(b"itemref", &[(b"idref", b"c1")]),
        End(b"itemref"),
        End(b"spine"),
    ];
    let (status, chapters, _, _, passes, _) = run_events(&unresolved);
    assert_eq!(status, Status::Ok);
    assert_eq!(passes, 2);
    assert_eq!(chapters, ["OEBPS/c0.xhtml", "OEBPS/c1.xhtml"]);

    // 4. Duplicate manifest IDs: first in document order wins.
    let duplicate_ids = [
        Start(b"manifest", &[]),
        Start(b"item", &[(b"id", b"dup"), (b"href", b"first.xhtml")]),
        End(b"item"),
        Start(b"item", &[(b"id", b"dup"), (b"href", b"second.xhtml")]),
        End(b"item"),
        End(b"manifest"),
        Start(b"spine", &[]),
        Start(b"itemref", &[(b"idref", b"dup")]),
        End(b"itemref"),
        End(b"spine"),
    ];
    let (status, chapters, _, _, _, _) = run_events(&duplicate_ids);
    assert_eq!(status, Status::Ok);
    assert_eq!(chapters, ["OEBPS/first.xhtml"]);

    // 5. Out-of-order spine before manifest resolves to the matching manifest item.
    let early_spine = [
        Start(b"spine", &[]),
        Start(b"itemref", &[(b"idref", b"c0")]),
        End(b"itemref"),
        End(b"spine"),
        Start(b"manifest", &[]),
        Start(b"item", &[(b"id", b"c0"), (b"href", b"c0.xhtml")]),
        End(b"item"),
        End(b"manifest"),
    ];
    let (status, chapters, _, _, passes, _) = run_events(&early_spine);
    assert_eq!(status, Status::Ok);
    assert_eq!(passes, 3);
    assert_eq!(chapters, ["OEBPS/c0.xhtml"]);

    // 6. Last <meta name="cover" content="..."/> wins.
    let cover_meta = [
        Start(b"metadata", &[]),
        Start(b"meta", &[(b"name", b"cover"), (b"content", b"img1")]),
        End(b"meta"),
        Start(b"meta", &[(b"name", b"cover"), (b"content", b"img2")]),
        End(b"meta"),
        End(b"metadata"),
        Start(b"manifest", &[]),
        Start(b"item", &[(b"id", b"img1"), (b"href", b"1.jpg")]),
        End(b"item"),
        Start(b"item", &[(b"id", b"img2"), (b"href", b"2.jpg")]),
        End(b"item"),
        Start(b"item", &[(b"id", b"c0"), (b"href", b"c0.xhtml")]),
        End(b"item"),
        End(b"manifest"),
        Start(b"spine", &[]),
        Start(b"itemref", &[(b"idref", b"c0")]),
        End(b"itemref"),
        End(b"spine"),
    ];
    let (status, chapters, _, covers, _, _) = run_events(&cover_meta);
    assert_eq!(status, Status::Ok);
    assert_eq!(chapters, ["OEBPS/c0.xhtml"]);
    assert_eq!(covers, [false, true, false]);
}

#[test]
fn single_admission_rule_allocates_exact_counts_and_rejects_empty_in_one_pass() {
    use Event::*;
    // Allocation receives only admitted manifest items (2) and admitted itemrefs (3),
    // and final spine receives only resolved chapters (1).
    let mixed = [
        Start(b"manifest", &[]),
        Start(b"item", &[(b"href", b"no-id.xhtml")]),
        End(b"item"),
        Start(b"item", &[(b"id", b"no-href")]),
        End(b"item"),
        Start(b"item", &[(b"id", b"c0"), (b"href", b"c0.xhtml")]),
        End(b"item"),
        Start(b"item", &[(b"id", b"c1"), (b"href", b"c1.xhtml")]),
        End(b"item"),
        End(b"manifest"),
        Start(b"spine", &[]),
        Start(b"itemref", &[]),
        End(b"itemref"),
        Start(b"itemref", &[(b"idref", b"missing")]),
        End(b"itemref"),
        Start(b"itemref", &[(b"idref", b"c1")]),
        End(b"itemref"),
        Start(b"itemref", &[(b"idref", b"missing2")]),
        End(b"itemref"),
        End(b"spine"),
    ];
    let mut source = SliceSource(b"x");
    let mut backend = ScriptedBackend::new(&mixed);
    let mut buffer = [0u8; PARSE_CHUNK];
    let mut memory = [0u8; 256];
    let mut arena = Arena::new(&mut memory);
    let mut manifest = [ManifestItem::default(); 2];
    let mut hashes = [0u32; 3];
    let mut spine = [0u16; 1];
    let mut out = PackageResult::default();
    let mut workflow = Workflow {
        policy: None,
        source: &mut source,
        backend: &mut backend,
        decoder: None,
        buffer: Some(&mut buffer),
        filter: None,
    };
    let storage = parse_package_allocated(
        &mut workflow,
        &Checked::raw(1),
        b"",
        &mut arena,
        |_, manifest_count, spine_count| {
            assert_eq!((manifest_count, spine_count), (2, 3));
            Ok((&mut manifest[..], &mut hashes[..]))
        },
        |_, resolved_count| {
            assert_eq!(resolved_count, 1);
            Ok(&mut spine[..])
        },
        &mut out,
    )
    .unwrap();
    assert_eq!((out.manifest_count, out.spine_count), (2, 1));
    assert_eq!(storage.spine[0], 1);
    assert_eq!(backend.creates, 2);

    // Only missing-attribute items or itemrefs reject in pass 1 without allocating.
    let only_missing_idref = [
        Start(b"manifest", &[]),
        Start(b"item", &[(b"id", b"c0"), (b"href", b"c0.xhtml")]),
        End(b"item"),
        End(b"manifest"),
        Start(b"spine", &[]),
        Start(b"itemref", &[]),
        End(b"itemref"),
        End(b"spine"),
    ];
    let only_missing_manifest = [
        Start(b"manifest", &[]),
        Start(b"item", &[(b"href", b"c0.xhtml")]),
        End(b"item"),
        End(b"manifest"),
        Start(b"spine", &[]),
        Start(b"itemref", &[(b"idref", b"c0")]),
        End(b"itemref"),
        End(b"spine"),
    ];
    for events in [&only_missing_idref[..], &only_missing_manifest[..]] {
        let mut source = SliceSource(b"x");
        let mut backend = ScriptedBackend::new(events);
        let mut buffer = [0u8; PARSE_CHUNK];
        let mut memory = [0u8; 64];
        let mut arena = Arena::new(&mut memory);
        let mut out = PackageResult::default();
        let mut workflow = Workflow {
            policy: None,
            source: &mut source,
            backend: &mut backend,
            decoder: None,
            buffer: Some(&mut buffer),
            filter: None,
        };
        let result = parse_package_allocated(
            &mut workflow,
            &Checked::raw(1),
            b"",
            &mut arena,
            |_, _, _| -> Result<(&mut [ManifestItem], &mut [u32]), Status> {
                panic!("must reject in count pass before manifest allocation");
            },
            |_, _| -> Result<&mut [u16], Status> {
                panic!("must reject in count pass before spine allocation");
            },
            &mut out,
        );
        assert!(matches!(result, Err(Status::NotEpub)));
        assert_eq!(backend.creates, 1);
        assert_eq!(backend.closes, 1);
    }
}

#[test]
fn exact_id_resolution_distinguishes_32_bit_hash_collisions() {
    use Event::*;
    assert_ne!(COLLIDE_A, COLLIDE_B);
    assert_eq!(hash_path(COLLIDE_A), hash_path(COLLIDE_B));

    // Forward order: manifest before spine (2 passes, 0 extra arena bytes for spine).
    let forward = [
        Start(b"manifest", &[]),
        Start(b"item", &[(b"id", COLLIDE_A), (b"href", b"a.xhtml")]),
        End(b"item"),
        Start(b"item", &[(b"id", COLLIDE_B), (b"href", b"b.xhtml")]),
        End(b"item"),
        End(b"manifest"),
        Start(b"spine", &[]),
        Start(b"itemref", &[(b"idref", COLLIDE_B)]),
        End(b"itemref"),
        Start(b"itemref", &[(b"idref", COLLIDE_A)]),
        End(b"itemref"),
        End(b"spine"),
    ];
    let (status, chapters, _, _, passes, arena_forward) = run_events(&forward);
    assert_eq!(status, Status::Ok);
    assert_eq!(passes, 2);
    assert_eq!(chapters, ["OEBPS/b.xhtml", "OEBPS/a.xhtml"]);

    // Out-of-order: spine before manifest (3 passes, same arena usage as forward).
    let early_spine = [
        Start(b"spine", &[]),
        Start(b"itemref", &[(b"idref", COLLIDE_B)]),
        End(b"itemref"),
        Start(b"itemref", &[(b"idref", COLLIDE_A)]),
        End(b"itemref"),
        End(b"spine"),
        Start(b"manifest", &[]),
        Start(b"item", &[(b"id", COLLIDE_A), (b"href", b"a.xhtml")]),
        End(b"item"),
        Start(b"item", &[(b"id", COLLIDE_B), (b"href", b"b.xhtml")]),
        End(b"item"),
        End(b"manifest"),
    ];
    let (status, chapters, _, _, passes, arena_early) = run_events(&early_spine);
    assert_eq!(status, Status::Ok);
    assert_eq!(passes, 3);
    assert_eq!(chapters, ["OEBPS/b.xhtml", "OEBPS/a.xhtml"]);
    assert_eq!(arena_early, arena_forward);

    // Split manifest around spine: deferred pass still sees all items.
    let split_manifest = [
        Start(b"manifest", &[]),
        Start(b"item", &[(b"id", COLLIDE_A), (b"href", b"a.xhtml")]),
        End(b"item"),
        End(b"manifest"),
        Start(b"spine", &[]),
        Start(b"itemref", &[(b"idref", COLLIDE_B)]),
        End(b"itemref"),
        Start(b"itemref", &[(b"idref", COLLIDE_A)]),
        End(b"itemref"),
        End(b"spine"),
        Start(b"manifest", &[]),
        Start(b"item", &[(b"id", COLLIDE_B), (b"href", b"b.xhtml")]),
        End(b"item"),
        End(b"manifest"),
    ];
    let (status, chapters, _, _, passes, _) = run_events(&split_manifest);
    assert_eq!(status, Status::Ok);
    assert_eq!(passes, 3);
    assert_eq!(chapters, ["OEBPS/b.xhtml", "OEBPS/a.xhtml"]);

    // Unresolved colliding idref before a valid chapter must NOT bind to COLLIDE_A.
    let unresolved_collision = [
        Start(b"manifest", &[]),
        Start(b"item", &[(b"id", COLLIDE_A), (b"href", b"a.xhtml")]),
        End(b"item"),
        End(b"manifest"),
        Start(b"spine", &[]),
        Start(b"itemref", &[(b"idref", COLLIDE_B)]),
        End(b"itemref"),
        Start(b"itemref", &[(b"idref", COLLIDE_A)]),
        End(b"itemref"),
        End(b"spine"),
    ];
    let (status, chapters, _, _, passes, _) = run_events(&unresolved_collision);
    assert_eq!(status, Status::Ok);
    assert_eq!(passes, 2);
    assert_eq!(chapters, ["OEBPS/a.xhtml"]);

    // Only an unresolved colliding idref rejects as NotEpub.
    let only_unresolved_collision = [
        Start(b"manifest", &[]),
        Start(b"item", &[(b"id", COLLIDE_A), (b"href", b"a.xhtml")]),
        End(b"item"),
        End(b"manifest"),
        Start(b"spine", &[]),
        Start(b"itemref", &[(b"idref", COLLIDE_B)]),
        End(b"itemref"),
        End(b"spine"),
    ];
    let (status, chapters, _, _, passes, _) = run_events(&only_unresolved_collision);
    assert_eq!(status, Status::NotEpub);
    assert_eq!(passes, 2);
    assert!(chapters.is_empty());

    // Cover meta requires exact-ID equality and does not promote a hash-colliding item.
    let cover_collision = [
        Start(b"metadata", &[]),
        Start(b"meta", &[(b"name", b"cover"), (b"content", COLLIDE_B)]),
        End(b"meta"),
        End(b"metadata"),
        Start(b"manifest", &[]),
        Start(b"item", &[(b"id", COLLIDE_A), (b"href", b"a.jpg")]),
        End(b"item"),
        Start(b"item", &[(b"id", COLLIDE_B), (b"href", b"b.jpg")]),
        End(b"item"),
        End(b"manifest"),
        Start(b"spine", &[]),
        Start(b"itemref", &[(b"idref", COLLIDE_A)]),
        End(b"itemref"),
        End(b"spine"),
    ];
    let (status, _, _, covers, _, _) = run_events(&cover_collision);
    assert_eq!(status, Status::Ok);
    assert_eq!(covers, [false, true]);

    let cover_missing_collision = [
        Start(b"metadata", &[]),
        Start(b"meta", &[(b"name", b"cover"), (b"content", COLLIDE_B)]),
        End(b"meta"),
        End(b"metadata"),
        Start(b"manifest", &[]),
        Start(b"item", &[(b"id", COLLIDE_A), (b"href", b"a.jpg")]),
        End(b"item"),
        End(b"manifest"),
        Start(b"spine", &[]),
        Start(b"itemref", &[(b"idref", COLLIDE_A)]),
        End(b"itemref"),
        End(b"spine"),
    ];
    let (status, _, _, covers, _, _) = run_events(&cover_missing_collision);
    assert_eq!(status, Status::Ok);
    assert_eq!(covers, [false]);
}

#[test]
fn colliding_32_bit_id_migration_from_legacy_hash_matching() {
    use Event::*;
    // Pin main's pre-fix 32-bit hash resolution algorithm so this intentional
    // migration on the unindexed path is explicit and regression-tested.
    let legacy_32_bit_resolve = |manifest: &[(&[u8], &str)], idrefs: &[&[u8]]| -> Vec<String> {
        idrefs
            .iter()
            .filter_map(|idref| {
                let target = hash_path(idref);
                manifest
                    .iter()
                    .find(|(id, _)| hash_path(id) == target)
                    .map(|(_, href)| format!("OEBPS/{href}"))
            })
            .collect()
    };

    // Input 1: two manifest items share a 32-bit FNV-1a hash; spine names the second.
    // Legacy 32-bit hash resolution bound chapter 0 to a.xhtml; exact-ID binds b.xhtml.
    let legacy_in1 = legacy_32_bit_resolve(
        &[(COLLIDE_A, "a.xhtml"), (COLLIDE_B, "b.xhtml")],
        &[COLLIDE_B],
    );
    assert_eq!(legacy_in1, ["OEBPS/a.xhtml"]);
    let exact_in1 = [
        Start(b"manifest", &[]),
        Start(b"item", &[(b"id", COLLIDE_A), (b"href", b"a.xhtml")]),
        End(b"item"),
        Start(b"item", &[(b"id", COLLIDE_B), (b"href", b"b.xhtml")]),
        End(b"item"),
        End(b"manifest"),
        Start(b"spine", &[]),
        Start(b"itemref", &[(b"idref", COLLIDE_B)]),
        End(b"itemref"),
        End(b"spine"),
    ];
    let (status, chapters, _, _, _, _) = run_events(&exact_in1);
    assert_eq!(status, Status::Ok);
    assert_eq!(chapters, ["OEBPS/b.xhtml"]);
    assert_ne!(chapters, legacy_in1);

    // Input 2: manifest has only COLLIDE_A; spine has unresolved COLLIDE_B then COLLIDE_A.
    // Legacy 32-bit hash resolution produced 2 chapters (indices 0 and 1); exact-ID omits
    // unresolved COLLIDE_B and produces 1 chapter (index 1 is now out of range).
    let legacy_in2 = legacy_32_bit_resolve(
        &[(COLLIDE_A, "a.xhtml")],
        &[COLLIDE_B, COLLIDE_A],
    );
    assert_eq!(legacy_in2, ["OEBPS/a.xhtml", "OEBPS/a.xhtml"]);
    let exact_in2 = [
        Start(b"manifest", &[]),
        Start(b"item", &[(b"id", COLLIDE_A), (b"href", b"a.xhtml")]),
        End(b"item"),
        End(b"manifest"),
        Start(b"spine", &[]),
        Start(b"itemref", &[(b"idref", COLLIDE_B)]),
        End(b"itemref"),
        Start(b"itemref", &[(b"idref", COLLIDE_A)]),
        End(b"itemref"),
        End(b"spine"),
    ];
    let (status, chapters, _, _, _, _) = run_events(&exact_in2);
    assert_eq!(status, Status::Ok);
    assert_eq!(chapters, ["OEBPS/a.xhtml"]);
    assert_eq!((legacy_in2.len(), chapters.len()), (2, 1));
}

#[test]
fn deferred_spine_pass_error_and_manifest_u16_bound_do_not_publish() {
    use Event::*;
    // A parse error during deferred pass 3 must fail without allocating spine or publishing out.
    let early_spine = [
        Start(b"spine", &[]),
        Start(b"itemref", &[(b"idref", b"c0")]),
        End(b"itemref"),
        End(b"spine"),
        Start(b"manifest", &[]),
        Start(b"item", &[(b"id", b"c0"), (b"href", b"c0.xhtml")]),
        End(b"item"),
        End(b"manifest"),
    ];
    let mut source = SliceSource(b"x");
    let mut backend = ScriptedBackend::new(&early_spine);
    backend.fail_on_pass = Some(3);
    let mut buffer = [0u8; PARSE_CHUNK];
    let mut memory = [0u8; 256];
    let mut arena = Arena::new(&mut memory);
    let mut manifest = [ManifestItem::default(); 1];
    let mut hashes = [0u32; 1];
    let mut out = PackageResult { spine_count: 77, ..PackageResult::default() };
    let mut workflow = Workflow {
        policy: None,
        source: &mut source,
        backend: &mut backend,
        decoder: None,
        buffer: Some(&mut buffer),
        filter: None,
    };
    let result = parse_package_allocated(
        &mut workflow,
        &Checked::raw(1),
        b"",
        &mut arena,
        |_, _, _| Ok((&mut manifest[..], &mut hashes[..])),
        |_, _| -> Result<&mut [u16], Status> {
            panic!("spine allocation must not run after pass 3 failure");
        },
        &mut out,
    );
    assert!(matches!(result, Err(Status::ParseError)));
    assert_eq!(out.spine_count, 77);
    assert_eq!((backend.creates, backend.closes), (3, 3));

    // More than u16::MAX admitted manifest items fails explicitly instead of truncating u16 indices.
    struct ManyItems;
    impl ParserBackend for ManyItems {
        fn create(&mut self) -> bool { true }
        fn close(&mut self) {}
        fn feed(&mut self, bytes: &[u8], _: bool, h: &mut dyn Handler) -> bool {
            if !bytes.is_empty() {
                let mut empty = Attrs { pairs: &[], cursor: 0 };
                h.start_element(b"manifest", &mut empty);
                let item = [(b"id".as_slice(), b"a".as_slice()), (b"href", b"a")];
                for _ in 0..=usize::from(u16::MAX) {
                    let mut attrs = Attrs { pairs: &item, cursor: 0 };
                    h.start_element(b"item", &mut attrs);
                    h.end_element(b"item");
                }
                h.end_element(b"manifest");
                h.start_element(b"spine", &mut empty);
                let mut idref = Attrs { pairs: &[(b"idref", b"a")], cursor: 0 };
                h.start_element(b"itemref", &mut idref);
                h.end_element(b"itemref");
                h.end_element(b"spine");
            }
            true
        }
    }
    let mut source = SliceSource(b"x");
    let mut backend = ManyItems;
    let mut buffer = [0u8; PARSE_CHUNK];
    let mut memory = [0u8; 64];
    let mut arena = Arena::new(&mut memory);
    let mut out = PackageResult { spine_count: 77, ..PackageResult::default() };
    let mut workflow = Workflow {
        policy: None,
        source: &mut source,
        backend: &mut backend,
        decoder: None,
        buffer: Some(&mut buffer),
        filter: None,
    };
    let result = parse_package_allocated(
        &mut workflow,
        &Checked::raw(1),
        b"",
        &mut arena,
        |_, _, _| -> Result<(&mut [ManifestItem], &mut [u32]), Status> {
            panic!("must fail before allocating >u16::MAX manifest slots");
        },
        |_, _| -> Result<&mut [u16], Status> { unreachable!() },
        &mut out,
    );
    assert!(matches!(result, Err(Status::MetadataTooLarge)));
    assert_eq!(out.spine_count, 77);
}
