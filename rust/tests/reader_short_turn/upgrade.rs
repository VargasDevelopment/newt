// SPDX-License-Identifier: MIT
//! Cold resume with an old Pages envelope over the firmware's real cache and State ports.
use super::*;
use newt_core::{
    durable::{Commit, Load}, external_progress_store::ExternalProgressStore, page_envelope,
    producer_visit::MissingProbe, progress::Locator, zip_container::Status,
};
use newt_native_io::UiIo;
use newt_native_storage::{chapter_cache::{ChapterCacheState, ChapterCacheStorage},
    reading_state::{ReadingStateRouter, StateFacts}, Route, RouteState};
use newt_phased_reader::{CacheRequest, OperationPhased, PhasedChapterCache,
    imported_revision::session::{Build, Cache}};
use newt_phased_sink::{FRAME_BYTES, Target};
use reading_state_medium::MountedStateMedium;
use std::collections::BTreeMap;
#[path = "../reader_startup/flash.rs"]
mod flash;

type FixtureState<'s, 'io> = ReadingStateRouter<'s, nvs::NvsBlobBackend<'s, flash::Flash>,
    card::Port<'io>, MountedStateMedium<'s, 's, 's, 'io, card::Port<'io>>>;

/// The firmware's State router over this card; its NVS side starts empty each call.
pub(super) fn with_router<R>(card: &mut card::Card, io: &UiIo,
    work: impl FnOnce(&mut FixtureState<'_, '_>) -> R,
) -> R {
    let mut flash = flash::Flash::default();
    let mut state = StateFacts::default();
    let mut medium = MountedStateMedium::<card::Port<'_>>::new(io, None);
    let mut native = card.port(io);
    let mut store = ReadingStateRouter::new(nvs::NvsBlobBackend::new(&mut flash),
        &mut state, &mut medium, &mut native);
    work(&mut store)
}

fn with_state<R>(card: &mut card::Card, io: &UiIo, digest: &[u8; 32],
    work: impl FnOnce(&mut ExternalProgressStore<'_, FixtureState<'_, '_>>) -> R,
) -> R {
    with_router(card, io, |store| work(&mut ExternalProgressStore::new(store, Some(digest))))
}

pub(super) fn with_pages(card: &mut card::Card, io: &UiIo, route: &Route<'_>,
    work: impl FnOnce(&mut reader_pages::ReaderPages<'_, card::Port<'_>>),
) {
    let mut native = card.port(io);
    let mut state = ChapterCacheState::new();
    let mut pages = reader_pages::ReaderPages(ChapterCacheStorage::lend(&mut state, &mut native, route).unwrap());
    work(&mut pages);
    pages.0.access().close();
}

fn card_files(card: &card::Card) -> BTreeMap<String, Vec<u8>> {
    card.0.borrow().model.files.iter()
        .map(|(name, file)| (name.clone(), file.durable.clone())).collect()
}

fn seed_old_pages(card: &card::Card, files: &BTreeMap<String, Vec<u8>>, version: u32) -> (String, Vec<u8>) {
    let (path, current) = files.iter().find(|(path, _)| path.ends_with(".FBP")).unwrap();
    assert!(path.contains("/Pages/"));
    let mut old = current.clone();
    let manifest = old.len() - page_envelope::MANIFEST_BYTES as usize;
    assert_eq!(&old[manifest..manifest + 4], b"NTBE");
    // Valid older envelope, including the checksum. Keep the exact filename.
    old[manifest + 4..manifest + 8].copy_from_slice(&version.to_le_bytes());
    let checksum = page_envelope::crc(u32::MAX, &old[manifest..manifest + 60]) ^ u32::MAX;
    old[manifest + 60..].copy_from_slice(&checksum.to_le_bytes());
    card.seed(path, old.clone());
    (format!("{}.FBK", &path[..path.len() - 4]), old)
}

fn seed_old_index(card: &card::Card, files: &BTreeMap<String, Vec<u8>>, version: u32) -> (String, Vec<u8>) {
    let (path, current) = files
        .iter()
        .find(|(path, _)| path.contains("/Index/") && path.ends_with(".IDX"))
        .unwrap();
    let mut old = current.clone();
    let manifest = old.len() - page_envelope::MANIFEST_BYTES as usize;
    assert_eq!(&old[manifest..manifest + 4], b"NTBE");
    old[manifest + 4..manifest + 8].copy_from_slice(&version.to_le_bytes());
    let checksum = page_envelope::crc(u32::MAX, &old[manifest..manifest + 60]) ^ u32::MAX;
    old[manifest + 60..].copy_from_slice(&checksum.to_le_bytes());
    card.seed(path, old.clone());
    (path.clone(), old)
}

/// The names earlier releases gave this fixture's one Pages file, for the
/// generated book and the portrait settings below: v0.7.2 (engine revision 4)
/// and v0.8.0 (revision 5, which also named the slim bar and refresh cadence).
/// They are pinned, not derived, so a build that still uses either revision
/// finds a valid file here and fails the expected miss.
const PREVIOUS_PAGES: [&str; 2] = [
    "/newt-sd/Newt/Cache/Pages/\
    0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef-\
    fbb5de215d61f9b3efb01fe306f23259b893d12c6c1e23501ca5c6caf6e417cd.fibp",
    "/newt-sd/Newt/Cache/Pages/\
    0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef-\
    03d5fcd9133b273e7dac135c7def36f80e591b4e4e7dea05f9b1fadab0c497b2.fibp",
];

/// Earlier releases wrote current-format Pages under their own names. Move
/// this build's Pages file to `name`; its bytes stay as written.
fn seed_previous_names(card: &card::Card, name: &str) -> BTreeMap<String, Vec<u8>> {
    let pages: Vec<String> = card.0.borrow().model.files.keys()
        .filter(|path| path.contains("/Pages/")).cloned().collect();
    let [path] = pages.as_slice() else { panic!("expected one Pages file, found {pages:?}") };
    let file = card.0.borrow_mut().model.files.remove(path).unwrap();
    card.seed(name, file.durable.clone());
    BTreeMap::from([(name.to_owned(), file.durable)])
}

#[derive(Clone, Copy)]
enum Previous { Envelope(u32), Names(&'static str) }

pub fn resume(bytes: Vec<u8>) {
    for old_version in 1..page_envelope::VERSION {
        resume_from(bytes.clone(), Previous::Envelope(old_version));
    }
    println!("PASS old Pages data misses, saved content resumes, and only Pages rebuilds");
    for name in PREVIOUS_PAGES {
        resume_from(bytes.clone(), Previous::Names(name));
    }
    println!("PASS v0.7.2 and v0.8.0 Pages stay untouched, saved content resumes, and Pages rebuild under new names");
}

fn resume_from(bytes: Vec<u8>, previous: Previous) {
    let mut tokens = [0u8; 2];
    // SAFETY: the existing host Board fake treats these as disjoint tokens.
    let (mut board, pending, _) = unsafe { newt_c3_board::Board::acquire_x3_optional_sd(
        (&mut tokens[0] as *mut u8).cast(), (&mut tokens[1] as *mut u8).cast()) }.unwrap();
    drop(pending);
    board.with_reader_io(|panel, io| {
        let mut source = Source(bytes);
        let mut digest = [0; 32];
        assert!(hash(&source.0, &mut digest));
        let book = u64::from_le_bytes(digest[..8].try_into().unwrap());
        let mut card = card::Card::default();
        let mut bank = [0; BANK_BYTES];
        let mut storage = Storage::new(&mut bank);
        let mut parser = newt_target_expat::Expat::default();
        let mut breaker = linebreak::NativeBreak;
        let route = RouteState::new(reader_book::CACHE_ROOT,
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef");
        let route = route.lend(&Never, now);
        let settings = ViewSettings { orientation: newt_core::preferences::Orientation::Portrait,
            ..ViewSettings::default() };
        let mut selections = [Selection::default(), Selection::default()];
        let mut runs = [Run::default(); RUNS];
        let mut text = [0; TEXT];
        let mut plan = Plan::new(&mut runs, &mut text);
        let mut reader = PhasedReader::new(&mut selections, Some(&mut plan), PageLayout::PORTRAIT);
        let mut frame = [0; FRAME_BYTES];

        assert_eq!(reader.open_phased(&mut source, &mut storage, panel, &mut parser), Status::Ok);
        assert_eq!(reader.capture_phased(&mut source, 0, 2, Target::Page, &mut storage,
            panel, &mut parser, &mut breaker), Status::Ok);
        assert_eq!(reader.publish(&mut source, &mut frame), Status::Ok);
        let page = reader.info();
        let expected_text = reader.page_plan().unwrap().text().to_vec();
        let mut saved = Progress { book, locator: Locator { spine: 0, character: page.char_start + 1 },
            ..Progress::default() };

        assert_eq!(with_state(&mut card, io, &digest, |state|
            state.save(&mut saved, None, None, false, None)), Commit::Saved);
        with_pages(&mut card, io, &route, |pages| {
            // The initial open owns the index, so the later Pages-only
            // upgrade starts from the same durable precondition as firmware.
            newt_phased_reader::index_build::open(&mut source, &digest, &mut storage,
                panel, &mut parser, pages, None,
                newt_phased_reader::index_build::Verification::Verified).unwrap();
            let mut cache = PhasedChapterCache { store: pages, hash: &mut Hash, settings };
            assert_eq!(reader.open_phased(&mut source, &mut storage, panel, &mut parser), Status::Ok);
            let mut operation = OperationPhased::new(&mut reader, &mut storage, panel, &mut parser, &mut breaker);
            assert_eq!(cache.build(&mut source, &digest, 0, &mut operation), Build::Ready);
        });
        let mut files = card_files(&card);
        assert!(files.keys().any(|path| path.contains("/State/")));
        let (index_version, backup) = match previous {
            Previous::Envelope(old_version) => {
                let index_version = if old_version >= 4 { old_version } else { 3 };
                let (index_path, old_index) = seed_old_index(&card, &files, index_version);
                files.insert(index_path, old_index);
                let backup = seed_old_pages(&card, &files, old_version);
                assert_ne!(card_files(&card), files);
                (index_version, Some(backup))
            }
            Previous::Names(name) => {
                // The index name and format did not change with the revision.
                files.retain(|path, _| !path.contains("/Pages/"));
                files.extend(seed_previous_names(&card, name));
                assert_eq!(card_files(&card), files);
                (newt_core::page_envelope::VERSION, None)
            }
        };

        // Recreate the card owners from durable bytes only.
        let mut card = card.cold_bytes();
        let mut restored = Progress::default();
        assert_eq!(with_state(&mut card, io, &digest, |state| state.load(&mut restored)), Load::Loaded(()));
        assert_eq!(restored.locator, saved.locator);
        with_pages(&mut card, io, &route, |pages| {
            use newt_reader_ui::{PhysicalOwner, RestoreFailure, SavedPlaceFallback};
            let mut owner = ExternalOwner::default();
            let mut authorize = |raw: &mut dyn BookSource, expected: &[u8; 32], _: &mut [u8], allowed: &dyn Fn() -> bool| {
                let mut bytes = vec![0; raw.size() as usize];
                let mut actual = [0; 32];
                allowed() && raw.read_at(0, &mut bytes) == bytes.len() as i32
                    && hash(&bytes, &mut actual) && &actual == expected
            };
            let mut source = StrictSource::new(&mut source, &digest).with_reopen_authorizer(&mut authorize, &|| true);
            let mut ports = PhysicalOwner { storage: &mut storage, panel, backend: &mut parser, breaker: &mut breaker,
                cache: PhasedChapterCache { store: pages, hash: &mut Hash, settings },
                open: PhysicalOpen::Import, opening_presence: None, cache_only: false };
            let indexed = newt_phased_reader::index_build::open(&mut source, &digest, ports.storage,
                ports.panel, ports.backend, ports.cache.store, None,
                newt_phased_reader::index_build::Verification::Verified).unwrap();
            assert!(!indexed.built(), "v{index_version} .IDX book index must stay admitted, not rebuild");
            assert!(!owner.open_physical(&indexed, &mut reader, &mut source, book, restored,
                RestorePolicy::ExactPage, now(), &mut ports));
            assert_eq!(owner.restore_failure, RestoreFailure::InvalidCheckpoint);
            let cold = reader_restore_policy::boot_restore_policy(
                Some(reader_restore_policy::DurableCheckpoint::PageStart), None, settings);
            for policy in [RestorePolicy::Validated, cold] {
                assert!(owner.open_physical(&indexed, &mut reader, &mut source, book, restored, policy, now(), &mut ports));
                assert_eq!(reader.page_plan().unwrap().text(), expected_text);
                assert_eq!(reader.info().char_start, page.char_start);
            }
            let outside = Progress { locator: Locator { character: u32::MAX, ..restored.locator }, ..restored };
            assert!(owner.open_physical(&indexed, &mut reader, &mut source, book, outside,
                cold, now(), &mut ports));
            assert_eq!(owner.restore_failure, RestoreFailure::None);
            assert_eq!(owner.saved_place_fallback, Some(SavedPlaceFallback::Chapter));
            assert_eq!((reader.info().spine, reader.info().page), (outside.locator.spine, 0));
        });
        with_pages(&mut card, io, &route, |pages| {
            let mut cache = PhasedChapterCache { store: pages, hash: &mut Hash, settings };
            assert_eq!(reader.open_phased(&mut source, &mut storage, panel, &mut parser), Status::Ok);
            let mut op = OperationPhased::new(&mut reader, &mut storage, panel, &mut parser, &mut breaker);
            let request = CacheRequest { spine: restored.locator.spine, target: restored.locator.character,
                anchor: true, staged: false, build_on_miss: false, cache_only: false };
            let mut parsed = false;
            assert_eq!(cache.producer_stored(&mut source, &digest, 0, None, &|| false, &mut parsed, &mut op),
                MissingProbe::Ready, "old Pages version must be missing for the producer");
            let started = std::time::Instant::now();
            let shown = cache.capture(&mut source, &digest, request, &mut op);
            let miss = started.elapsed();
            assert_eq!(shown.status, Status::Ok);
            assert!(!shown.hit, "old Pages envelope was accepted");
            assert_eq!(reader.publish(&mut source, &mut frame), Status::Ok);
            assert_eq!(reader.info().char_start, page.char_start);
            assert_eq!(reader.page_plan().unwrap().text(), expected_text);
            assert_eq!(reader.open_phased(&mut source, &mut storage, panel, &mut parser), Status::Ok);
            let mut op = OperationPhased::new(&mut reader, &mut storage, panel, &mut parser, &mut breaker);
            let started = std::time::Instant::now();
            assert_eq!(cache.build(&mut source, &digest, 0, &mut op), Build::Ready);
            let rebuild = started.elapsed();
            assert_eq!(cache.producer_stored(&mut source, &digest, 0, None, &|| false, &mut parsed, &mut op),
                MissingProbe::Complete, "new Pages version is ready for the producer");
            let started = std::time::Instant::now();
            assert!(cache.capture(&mut source, &digest, request, &mut op).hit);
            println!("host layout capture: miss={}us hit={}us rebuild={}us",
                miss.as_micros(), started.elapsed().as_micros(), rebuild.as_micros());
        });
        // The normal Pages transaction keeps the previous NTBE as a backup.
        // Previous-revision files are never opened, so only new Pages appear.
        if let Some((backup, legacy)) = backup {
            assert!(files.insert(backup, legacy).is_none());
        }
        let rebuilt = card_files(&card);
        let changed: Vec<_> = files.iter().filter(|(name, bytes)| rebuilt.get(*name) != Some(*bytes))
            .map(|(name, _)| name).collect();
        let added: Vec<_> = rebuilt.keys().filter(|name| !files.contains_key(*name)).collect();
        let added_ok = match previous {
            Previous::Envelope(_) => added.is_empty(),
            Previous::Names(_) => !added.is_empty() && added.iter().all(|name| name.contains("/Pages/")),
        };
        assert!(changed.is_empty() && added_ok, "unexpected card changes: {changed:?}, added: {added:?}");
    }).unwrap();
}
