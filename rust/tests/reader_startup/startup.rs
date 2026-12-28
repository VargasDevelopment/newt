// SPDX-License-Identifier: MIT
//! Cold component reset through the shipped Home restore, over existing Board/FAT ports.
extern crate alloc;
pub use newt_native_storage::{Directory, Error, Kind, Native, Open, Result, Stat};
#[path = "../../firmware/board_clock.rs"] pub mod board_clock;
#[path = "../../firmware/nvs/nvs.rs"] pub mod nvs;
#[path = "../../firmware/home_startup.rs"] pub mod home_startup;
#[path = "../../firmware/reader_exit_metadata.rs"] pub mod reader_exit_metadata;
#[path = "../../firmware/stats_clock.rs"] pub mod stats_clock;
#[path = "../sd_reading_state/model.rs"] pub mod model;
#[path = "../quick_start_ports/transport.rs"] pub mod transport;
pub mod flash;
use flash::Flash;
use home_startup::HomeRuntime;
use newt_c3_board::Board;
use newt_core::{preferences::{Orientation, Preferences, ReadingFont, TextSize, ViewSettings}, wire::{crc32, put32},
    progress::{Progress, Locator}, external_progress_store::ExternalProgressStore,
    durable::{Codec, Commit, Load, ReadingFontCodec}, save_notice::ReadingSaveNotice,
    sleep_intent::{SleepResumeIntent, SleepResumeStore, progress_checkpoint}};
use std::collections::BTreeMap;
use transport::Card;

unsafe extern "C" {
    fn fixture_fault(value: u32);
    fn checkpoint_cold_reset();
}
fn start<'a>(tokens: &'a mut [u8; 2], flash: Flash, card: Card, present: bool)
    -> HomeRuntime<'a, String, Flash, Card> {
    let [display, input] = tokens;
    // SAFETY: the existing host Board fake owns these distinct test tokens;
    // all retained/global test state is discarded before every startup.
    let (board, pending, _) = unsafe {
        checkpoint_cold_reset();
        fixture_fault(if present { 0 } else { 24 });
        Board::acquire_x3_optional_sd((display as *mut u8).cast(), (input as *mut u8).cast())
    }.unwrap();
    drop(pending);
    HomeRuntime::restore_durable(board_clock::BoardBus { board, log: String::new() }, flash, card)
}
/// One durable choice across cold resets. Each row starts from durable bytes
/// alone, as a cold boot does. `older` is the newest version that cannot hold `choice`.
fn durable_choice(tokens: &mut [u8; 2], choice: ViewSettings, fallback: ViewSettings, older: u32, what: &str) {
    assert!(choice != ViewSettings::default() && fallback != ViewSettings::default(), "{what}: defaults would hide a lost record");
    let durable = Preferences { sequence: 4, settings: choice }.encode().unwrap();
    let mut downgraded = durable;
    put32(&mut downgraded, 4, older);
    let checksum = crc32(&downgraded[..20]);
    put32(&mut downgraded, 20, checksum);
    for case in ["saved", "failed-commit", "older-header", "unavailable"] {
        let mut flash = Flash { free_entries: 16, unavailable: case == "unavailable", ..Flash::default() };
        let bytes = if case == "older-header" { downgraded } else { durable };
        flash.spaces.insert("newt_prefs".into(), BTreeMap::from([("slot0".into(), bytes.to_vec())]));
        let mut home = start(tokens, flash, Card::new(), true);
        if matches!(case, "older-header" | "unavailable") {
            assert_eq!(home.preferences.settings(), ViewSettings::default(), "{what}: {case} must use defaults");
            assert!(!home.preferences.writable());
            continue;
        }
        assert_eq!(home.preferences.settings(), choice, "durable {what} choice must survive a cold reset");
        home.nvs.fail_commit = case == "failed-commit";
        assert_eq!(home.preferences.save(&mut home.nvs, fallback).confirmed(), case == "saved");
        // The runtime keeps the old choice until the commit verifies.
        assert_eq!(home.preferences.settings(), if case == "saved" { fallback } else { choice });
        let flash = core::mem::take(&mut home.nvs);
        let card = home.card.clone();
        drop(home);
        let restored = start(tokens, flash, card, true).preferences.settings();
        if case == "saved" {
            assert_eq!(restored, fallback, "explicit fallback must replace the {what} choice");
        } else {
            assert!([choice, fallback].contains(&restored));
        }
    }
}
/// #107: the durable preferences win over a resume target saved under other
/// settings (a save with no page turn after it), which then reopens at its
/// anchor. Each row cold-boots from durable bytes alone.
fn resume_target(tokens: &mut [u8; 2]) {
    let portrait = ViewSettings { orientation: Orientation::Portrait, ..ViewSettings::default() };
    let landscape = ViewSettings { orientation: Orientation::LandscapeCcw, ..portrait };
    let clockwise = ViewSettings { orientation: Orientation::LandscapeCw, ..portrait };
    let size = |text_size| ViewSettings { text_size, ..portrait };
    let digest = [17; 32];
    for case in ["same", "stale-size", "stale", "explicit-fallback", "failed-commit", "prefs-missing",
        "prefs-corrupt", "target-missing", "target-corrupt"] {
        // The page was saved under `under`, then `chosen` was saved with no page turn.
        let (under, chosen) = match case {
            "stale" | "failed-commit" => (landscape, portrait),
            "prefs-corrupt" => (landscape, landscape),
            // 27 -> 30 -> 24 px (#41): the middle save is also stale.
            "stale-size" => (size(TextSize::Px27), size(TextSize::Px24)),
            "explicit-fallback" => (portrait, clockwise),
            _ => (portrait, portrait),
        };
        let mut home = start(tokens, Flash { free_entries: 32, ..Flash::default() }, Card::new(), true);
        assert!(home.preferences.save(&mut home.nvs, under).confirmed());
        let mut saved = Progress { book: u64::from_le_bytes(digest[..8].try_into().unwrap()),
            locator: Locator { spine: 2, character: 21 }, ..Progress::default() };
        home.with_state_store(|_, store| {
            assert_eq!(ExternalProgressStore::new(store, Some(&digest)).save(&mut saved, None, None, false, None), Commit::Saved);
            if case != "target-missing" {
                let intent = SleepResumeIntent { book: saved.book, checkpoint: progress_checkpoint(&saved),
                    settings: under.packed() | 4 };
                assert_eq!(SleepResumeStore::new(store).save(intent), Commit::Saved);
            }
        });
        if case == "stale-size" { assert!(home.preferences.save(&mut home.nvs, size(TextSize::Px30)).confirmed()); }
        home.nvs.fail_commit = case == "failed-commit";
        if chosen != under { assert_eq!(home.preferences.save(&mut home.nvs, chosen).confirmed(), case != "failed-commit"); }
        let mut flash = core::mem::take(&mut home.nvs);
        flash.fail_commit = false;
        let card = home.card.clone();
        match case {
            "prefs-missing" => { flash.spaces.remove("newt_prefs"); }
            "prefs-corrupt" => for bytes in flash.spaces.get_mut("newt_prefs").expect("NVS preferences").values_mut() {
                bytes[8] ^= 1;
            },
            // The resume target routes to SD.
            "target-corrupt" => {
                let mut model = card.0.borrow_mut();
                let mut records = model.files.iter_mut().filter(|(path, _)| path.ends_with("/newt-resume.nrs")).peekable();
                assert!(records.peek().is_some(), "SD resume target");
                for (_, file) in records { file.durable[8] ^= 1; }
            }
            _ => {}
        }
        drop(home);
        card.0.borrow_mut().power();
        let mut home = start(tokens, flash, card, true);
        let durable = home.preferences.settings();
        let mut target = home.load_boot_resume(true, &mut ReadingSaveNotice::default());
        let reopened = home.with_state_store(|_, store| {
            let mut progress = Progress::default();
            let ready = ExternalProgressStore::new(store, Some(&digest)).load(&mut progress) == Load::Loaded(());
            target.load_committed(store, true, true, &mut progress, ready, true,
                |store, out, at| ExternalProgressStore::new(store, Some(&digest)).load_checkpoint(out, at))
                .map(|target| (target.settings, target.anchor, progress.locator))
        });
        let expected = match case {
            // Card already ran Newt (/Newt/State exists), so missing newt_prefs keeps Landscape right;
            // corrupt newt_prefs falls back to ViewSettings::default().
            "prefs-missing" => landscape,
            "prefs-corrupt" => ViewSettings::default(),
            "failed-commit" => durable,
            _ => chosen,
        };
        assert_eq!(durable, expected, "{case}: cold preferences");
        if case == "failed-commit" { assert!([under, chosen].contains(&durable)); }
        match case {
            "target-missing" | "target-corrupt" => assert_eq!(reopened, None, "{case}: no resume target"),
            _ => assert_eq!(reopened, Some((durable, durable != under, saved.locator)),
                "{case}: durable preferences must win over a stale resume target"),
        }
    }
}
fn sealed_nwtp(version: u32, sequence: u32, orientation: u8, slim: u8, refresh: u8, text_size: u8) -> [u8; 24] {
    let mut bytes = [0; 24];
    bytes[..4].copy_from_slice(b"NWTP");
    put32(&mut bytes, 4, version);
    put32(&mut bytes, 8, sequence);
    bytes[12] = orientation;
    bytes[13] = slim;
    bytes[14] = refresh;
    bytes[15] = text_size;
    let checksum = crc32(&bytes[..20]);
    put32(&mut bytes, 20, checksum);
    bytes
}
fn card_with_state() -> Card {
    let card = Card::new();
    card.0.borrow_mut().dirs.insert("/newt-sd/Newt/State".into());
    card
}
/// Fresh devices default to Portrait; every existing 0.9.0/0.10.1 saved record stays byte-identical.
fn orientation_upgrade_and_fresh_device(tokens: &mut [u8; 2]) {
    // 1. Fresh NVS + fresh card: starts Portrait and writes NWTP v2 with byte 12 = 0.
    let home = start(tokens, Flash { free_entries: 16, ..Flash::default() }, Card::new(), true);
    assert_eq!(home.preferences.settings().orientation, Orientation::Portrait,
        "fresh device must default to portrait");
    assert!(!home.preferences.orientation_pending());
    let written = home.nvs.spaces.get("newt_prefs").and_then(|s| s.get("slot0")).expect("fresh slot0");
    assert_eq!(written[12], Orientation::Portrait as u8, "fresh device must persist portrait");
    drop(home);

    // 2. Fresh NVS + no SD card: defaults to Portrait while deferring history check;
    // an unrelated view choice cannot lock in Portrait while history is unknown.
    let mut home = start(tokens, Flash { free_entries: 16, ..Flash::default() }, Card::new(), false);
    assert_eq!(home.preferences.settings().orientation, Orientation::Portrait,
        "fresh device must default to portrait");
    assert!(home.preferences.orientation_pending());
    let mut resized = home.preferences.settings();
    resized.text_size = TextSize::Px24;
    assert!(home.preferences.save_choice(&mut home.nvs, resized, false, false)
        == home_startup::preferences::SaveResult::NotSaved,
        "unrelated view save must wait until orientation history resolves");
    assert!(!home.preferences.save(&mut home.nvs, resized).confirmed(),
        "reading settings text-size save must wait until orientation history resolves");
    assert!(!home.nvs.spaces.contains_key("newt_prefs"));
    drop(home);

    // 3. Fresh NVS + existing card (/Newt/State without newt_prefs): preserves prior Landscape right,
    // even if the first NVS commit fails and a later non-orientation view save runs.
    let home = start(tokens, Flash { free_entries: 16, ..Flash::default() }, card_with_state(), true);
    assert_eq!(home.preferences.settings().orientation, Orientation::LandscapeCcw,
        "existing card without newt_prefs must keep Landscape right");
    drop(home);
    let mut home = start(tokens, Flash { free_entries: 16, fail_commit: true, ..Flash::default() }, card_with_state(), true);
    assert_eq!(home.preferences.settings().orientation, Orientation::LandscapeCcw,
        "failed first write on existing card must keep Landscape right active");
    home.nvs.fail_commit = false;
    let mut resized = home.preferences.settings();
    resized.text_size = TextSize::Px24;
    assert!(home.preferences.save_choice(&mut home.nvs, resized, false, false)
        == home_startup::preferences::SaveResult::Saved);
    let flash = core::mem::take(&mut home.nvs);
    let card = home.card.clone();
    drop(home);
    let restored = start(tokens, flash, card, true);
    assert_eq!(restored.preferences.settings().orientation, Orientation::LandscapeCcw,
        "later non-orientation save must not flip existing card to Portrait");
    assert_eq!(restored.preferences.settings().text_size, TextSize::Px24);
    drop(restored);

    // 4. Existing 0.9.0 and 0.10.1 saved records (v1/v2/v3/v4, every orientation, with/without
    // 0.10.1 Serif font, on both fresh and existing cards) stay byte-identical and keep their orientation.
    let records = [
        ("v0.9.0-v1-landscape", sealed_nwtp(1, 1, 1, 1, 0, 0), Orientation::LandscapeCcw, false),
        ("v0.9.0-v2-portrait", sealed_nwtp(2, 2, 0, 1, 5, 0), Orientation::Portrait, false),
        ("v0.9.0-v2-landscape", sealed_nwtp(2, 3, 1, 1, 5, 0), Orientation::LandscapeCcw, false),
        ("v0.9.0-v3-clockwise", sealed_nwtp(3, 4, 2, 0, 10, 0), Orientation::LandscapeCw, false),
        ("v0.9.0-v4-landscape-size", sealed_nwtp(4, 5, 1, 1, 5, 24), Orientation::LandscapeCcw, false),
        ("v0.10.1-v2-landscape-serif", sealed_nwtp(2, 6, 1, 1, 5, 0), Orientation::LandscapeCcw, true),
        ("v0.10.1-v4-portrait-serif", sealed_nwtp(4, 7, 0, 0, 1, 34), Orientation::Portrait, true),
    ];
    for (label, bytes, expected_orientation, serif) in records {
        for has_state in [false, true] {
            let mut flash = Flash { free_entries: 16, ..Flash::default() };
            flash.spaces.insert("newt_prefs".into(), BTreeMap::from([("slot0".into(), bytes.to_vec())]));
            if serif {
                let mut font = [0u8; 20];
                assert!(ReadingFontCodec::encode(ReadingFont::Serif as u32, 1, &mut font));
                flash.spaces.insert("newt_font".into(), BTreeMap::from([("slot0".into(), font.to_vec())]));
            }
            let prefs_before = flash.spaces.get("newt_prefs").cloned();
            let font_before = flash.spaces.get("newt_font").cloned();
            let card = if has_state { card_with_state() } else { Card::new() };
            let home = start(tokens, flash, card, true);
            assert_eq!(home.preferences.settings().orientation, expected_orientation,
                "{label} (state={has_state}): saved orientation must survive upgrade");
            assert_eq!(home.preferences.settings().font,
                if serif { ReadingFont::Serif } else { ReadingFont::Lexend });
            assert!(!home.preferences.orientation_pending());
            assert_eq!(home.nvs.spaces.get("newt_prefs"), prefs_before.as_ref(),
                "{label} (state={has_state}): existing newt_prefs must stay byte-identical on upgrade");
            assert_eq!(home.nvs.spaces.get("newt_font"), font_before.as_ref(),
                "{label} (state={has_state}): existing newt_font must stay byte-identical on upgrade");
        }
    }
}
fn exit_metadata_guard_and_steps() {
    use core::cell::Cell;
    use newt_core::progress_store::PeerLocators;
    use newt_reader_navigation::{Estimate, Section};
    use reader_exit_metadata::ExitMetadata;

    let digest_a = [0x42; 32];
    let digest_b = [0x99; 32];
    let at = Locator { spine: 1, character: 120 };
    let est = Estimate { before: 1000, current: 500, total: 2000, spine: 1, chapter_chars: 500 };

    // 1. Stale selection / locator / sequence guard and slot reuse clearing stale estimate.
    let mut capture = ExitMetadata::new();
    capture.keep_identity(&digest_a, at, 7, Some(b"Chapter 2"), &PeerLocators::default(), |_| Section::default());
    capture.keep_estimate(est);
    assert!(capture.matches_saved(true, &digest_a, at, 7));
    assert!(!capture.matches_saved(false, &digest_a, at, 7),
        "stale exit_metadata must be discarded when selection is inactive");
    assert!(!capture.matches_saved(true, &digest_b, at, 7),
        "stale exit_metadata must be discarded when selection changes");
    assert!(!capture.matches_saved(true, &digest_a, Locator { spine: 2, character: 0 }, 7),
        "stale exit_metadata must be discarded when saved place changes");
    assert!(!capture.matches_saved(true, &digest_a, Locator { spine: 1, character: 121 }, 7),
        "stale exit_metadata must be discarded when saved place changes");
    assert!(!capture.matches_saved(true, &digest_a, at, 8),
        "stale exit_metadata must be discarded when saved sequence changes at same locator");

    // Reusing the same ExitMetadata allocation clears any prior estimate.
    capture.keep_identity(&digest_a, Locator { spine: 2, character: 0 }, 8, Some(b"Chapter 3"),
        &PeerLocators::default(), |_| Section::default());
    assert!(!capture.estimated, "keep_identity must clear stale estimate when reusing slot");

    // 2. publish_steps writes estimate first, retains unwritten work on cancel, and completes on retry.
    capture.keep_identity(&digest_a, at, 7, Some(b"Chapter 2"), &PeerLocators::default(), |_| Section::default());
    capture.keep_estimate(est);
    let stopped = Cell::new(false);
    let mut order = Vec::new();
    let keep = capture.publish_steps(
        &mut order,
        &|| stopped.get(),
        |order, digest, estimate, _| {
            assert_eq!(digest, &digest_a);
            assert_eq!(estimate, est);
            order.push("estimate");
            stopped.set(true);
            true
        },
        |order, _, _| { order.push("identity"); true },
    );
    assert_eq!(order, ["estimate"], "estimate must publish before identity");
    assert!(keep && !capture.estimated && capture.identified,
        "cancelled identity after estimate must stay pending for retry");
    stopped.set(false);
    let keep = capture.publish_steps(
        &mut order,
        &|| stopped.get(),
        |order, _, _, _| { order.push("estimate"); true },
        |order, c, _| {
            assert_eq!(c.section_at(at).label, b"Chapter 2");
            order.push("identity");
            true
        },
    );
    assert_eq!(order, ["estimate", "identity"]);
    assert!(!keep && !capture.estimated && !capture.identified);

    // 3. Cancellation during estimate retains estimate; non-cancelled SD refusal drops it (no spin).
    capture.keep_identity(&digest_a, at, 7, Some(b"Chapter 2"), &PeerLocators::default(), |_| Section::default());
    capture.keep_estimate(est);
    let stopped = Cell::new(false);
    let keep = capture.publish_steps(
        &mut (),
        &|| stopped.get(),
        |_, _, _, _| { stopped.set(true); false },
        |_, _, _| panic!("identity must not run once cancelled"),
    );
    assert!(keep && capture.estimated && capture.identified,
        "cancelled estimate must stay pending for retry");

    let keep = capture.publish_steps(
        &mut (),
        &|| false,
        |_, _, _, _| false,
        |_, _, _| false,
    );
    assert!(!keep && !capture.estimated && !capture.identified,
        "non-cancelled storage refusal must not spin");
}
/// Reader boot never touches Hub key material (TEST-S7-01): a planted
/// sealing key and journal stay unopened through the shipped cold restore
/// and a Home state transaction.
fn hub_canary(tokens: &mut [u8; 2]) {
    use newt_core::durable::Backend;
    const JOURNAL: &str = "/newt-sd/Newt/State/newt-hub.nhj";
    let key = vec![0x5a; 32];
    let mut flash = Flash { free_entries: 16, ..Flash::default() };
    flash.spaces.insert("newt_hub".into(), BTreeMap::from([("key".into(), key.clone())]));
    let card = Card::new();
    {
        let mut model = card.0.borrow_mut();
        model.dirs.insert("/newt-sd/Newt/State".into());
        let bytes = vec![0xa5; 4096];
        model.files.insert(JOURNAL.into(), model::File { durable: bytes.clone(), readable: bytes });
    }
    let mut home = start(tokens, flash, card.clone(), true);
    home.with_state_store(|_, store| {
        let _ = store.begin("newt_prefs", true);
        store.end();
    });
    assert!(!home.nvs.opened.iter().any(|name| name == "newt_hub"), "reader boot opened the Hub key namespace");
    assert_eq!(home.nvs.spaces["newt_hub"]["key"], key, "reader boot changed the Hub key");
    drop(home);
    let model = card.0.borrow();
    assert!(!model.trace.iter().any(|line| line.contains("newt-hub") && !line.starts_with("readdir")),
        "reader boot touched the Hub journal");
    assert_eq!(model.files[JOURNAL].durable, vec![0xa5; 4096], "reader boot changed the Hub journal");
}
fn main() {
    let tokens = &mut [0; 2];
    hub_canary(tokens);
    // Each fallback must differ from defaults, or a lost record would pass:
    // a full bar for the landscapes and the 30 px fallback (a v2 record).
    let counterclockwise = ViewSettings { orientation: Orientation::LandscapeCcw, slim_progress_bar: false, ..Default::default() };
    let clockwise = ViewSettings { orientation: Orientation::LandscapeCw, ..counterclockwise };
    durable_choice(tokens, clockwise, counterclockwise, 2, "clockwise");
    let small = ViewSettings { text_size: TextSize::Px22, ..counterclockwise };
    durable_choice(tokens, small, counterclockwise, 3, "text size");
    resume_target(tokens);
    orientation_upgrade_and_fresh_device(tokens);
    exit_metadata_guard_and_steps();
}
