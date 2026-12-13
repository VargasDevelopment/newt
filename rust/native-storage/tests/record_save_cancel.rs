// SPDX-License-Identifier: MIT
//! Cancellation and cleanup at the FAT replacement boundary.
extern crate alloc;

use newt_core::cache_names::{
    namespace::Form,
    short_name::{ShortKind, ShortName, parse_hex_digest},
};
use newt_native_storage::{
    Authority, Directory, Error, FilePort, FilePortState, Kind, Native, Open, ProducerPolicy,
    ReaderSourceHints, ReaderSourceHintsState, Result, RouteState, SourceChangeHints, Stat,
};
use std::cell::Cell;

#[allow(dead_code)] // The same FAT model drives larger fault matrices elsewhere.
#[path = "../../tests/sd_reading_state/model.rs"]
mod model;

const ROOT: &str = "/sd/Cache";
const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

thread_local! {
    static MOVED_ASIDE: Cell<bool> = const { Cell::new(false) };
    static REPLACEMENT_STARTED: Cell<bool> = const { Cell::new(false) };
    static POLLS_BEFORE_CANCEL: Cell<Option<u8>> = const { Cell::new(None) };
    static STAT_AFTER_CANCEL: Cell<bool> = const { Cell::new(false) };
    static ROLLBACK_STAT_FAILED: Cell<bool> = const { Cell::new(false) };
}

struct CancelAfterBackup;
impl Authority for CancelAfterBackup {
    fn cancelled(&self) -> bool {
        MOVED_ASIDE.get()
    }
}

fn hints_short(form: Form) -> ShortName {
    let mut key = [0u8; 32];
    assert!(parse_hex_digest(KEY.as_bytes(), &mut key));
    ShortName::for_imported(&key, ShortKind::SourceHints, form).unwrap()
}

fn observe_backup_move(line: &str) {
    if line.starts_with("rename ") && line.ends_with(".HBK = 0") {
        MOVED_ASIDE.set(true);
    }
}

#[test]
fn cancelled_replacement_restores_the_canonical_record() {
    MOVED_ASIDE.set(false);
    let mut card = model::Model::default();
    card.dirs.extend(["/sd".into(), ROOT.into()]);
    let route = RouteState::new(ROOT, KEY);
    let cancel = CancelAfterBackup;
    let route = route.lend(&cancel, || 0);
    let mut state = ReaderSourceHintsState::new(&mut card, &route);
    let canonical = format!("{ROOT}/Imported/{}", hints_short(Form::Canonical).as_str());
    let backup = format!("{ROOT}/Imported/{}", hints_short(Form::Backup).as_str());
    let digest = [0xa5; 32];
    let initial = SourceChangeHints {
        bytes: 256,
        modified: 1,
    };
    assert!(ReaderSourceHints::lend(&mut state, &mut card, &route)
        .unwrap()
        .save(&digest, initial));
    let old = card.files[&canonical].durable.clone();

    card.sink = Some(observe_backup_move);
    let replacement = SourceChangeHints {
        modified: 2,
        ..initial
    };
    assert!(!ReaderSourceHints::lend(&mut state, &mut card, &route)
        .unwrap()
        .save(&digest, replacement));
    assert!(MOVED_ASIDE.get(), "the backup rename succeeded before cancellation");
    assert_eq!(
        card.files.get(&canonical).map(|file| file.durable.as_slice()),
        Some(old.as_slice()),
        "cancelled replacement must restore the old canonical record",
    );
    assert!(!card.files.contains_key(&backup));
    assert_eq!(card.files.len(), 1, "the provisional file must be removed");
}

struct Never;
impl Authority for Never {
    fn cancelled(&self) -> bool { false }
}

fn producer_replace(card: &mut model::Model, policy: &ProducerPolicy<'_>) -> (String, String) {
    let canonical = format!("{ROOT}/Imported/{}", hints_short(Form::Canonical).as_str());
    let backup = format!("{ROOT}/Imported/{}", hints_short(Form::Backup).as_str());
    card.dirs.extend(["/sd".into(), ROOT.into(), format!("{ROOT}/Imported")]);
    card.files.insert(canonical.clone(), model::File {
        durable: vec![1],
        readable: vec![1],
    });
    let route = RouteState::new(ROOT, KEY);
    let route = route.lend(&Never, || 0);
    let (mut state, named) =
        FilePortState::new_imported(card, &route, ShortKind::SourceHints);
    assert!(named);
    let mut port = FilePort::lend(&mut state, card, &route).unwrap();
    let mut op = port.attach_producer(policy).unwrap();
    assert!(op.begin(1, true) && op.write(0, &[2], false) && op.sync());
    assert!(!op.commit(1, false), "the replacement must not report success");
    (canonical, backup)
}

#[test]
fn producer_rollback_failure_overrides_cancellation() {
    MOVED_ASIDE.set(false);
    let mut card = model::Model::default();
    card.sink = Some(observe_backup_move);
    // The temp-to-canonical attempt collides, the old record moves, then restore fails.
    card.faults.push(model::Fault::new(model::Op::Rename, 3, 1, model::Effect::Errno("EIO"), 0));
    let policy = ProducerPolicy::new(&CancelAfterBackup);
    let (_canonical, backup) = producer_replace(&mut card, &policy);
    assert!(MOVED_ASIDE.get() && policy.cancellation_observed());
    assert_eq!(card.files.len(), 1, "the provisional file must be removed");
    assert_eq!(card.files[&backup].durable, [1]);
    assert!(policy.failed(), "rollback I/O failure must override producer cancellation");
}

struct CancelBeforeMove;
impl Authority for CancelBeforeMove {
    fn cancelled(&self) -> bool {
        match POLLS_BEFORE_CANCEL.get() {
            Some(0) => true,
            Some(left) => {
                POLLS_BEFORE_CANCEL.set(Some(left - 1));
                false
            }
            None => false,
        }
    }
}

#[test]
fn producer_cancel_before_backup_rename_skips_rollback() {
    REPLACEMENT_STARTED.set(false);
    POLLS_BEFORE_CANCEL.set(None);
    STAT_AFTER_CANCEL.set(false);
    let mut card = model::Model::default();
    card.sink = Some(|line| {
        if line.starts_with("rename ") && line.ends_with(".SHN = EEXIST") {
            REPLACEMENT_STARTED.set(true);
        } else if REPLACEMENT_STARTED.get() && line.starts_with("stat ") {
            if line.ends_with(".HBK = ENOENT") {
                // Allow the backup check, then refuse the rename at its I/O boundary.
                POLLS_BEFORE_CANCEL.set(Some(1));
            } else if POLLS_BEFORE_CANCEL.get() == Some(0) {
                STAT_AFTER_CANCEL.set(true);
            }
        }
    });
    let policy = ProducerPolicy::new(&CancelBeforeMove);
    let (canonical, _backup) = producer_replace(&mut card, &policy);
    assert!(policy.cancellation_observed() && !policy.failed());
    assert_eq!(card.files.len(), 1, "the provisional file must be removed");
    assert_eq!(card.files[&canonical].durable, [1]);
    assert!(!STAT_AFTER_CANCEL.get(), "a refused backup rename must skip rollback");
}


#[test]
fn producer_cancelled_replacement_restores_the_canonical_record() {
    MOVED_ASIDE.set(false);
    let mut card = model::Model::default();
    card.sink = Some(observe_backup_move);
    let policy = ProducerPolicy::new(&CancelAfterBackup);
    let (canonical, _backup) = producer_replace(&mut card, &policy);
    assert!(MOVED_ASIDE.get() && policy.cancellation_observed());
    assert_eq!(
        card.files.get(&canonical).map(|file| file.durable.as_slice()),
        Some([1].as_slice()),
        "cancelled producer replacement must restore the old canonical record",
    );
    assert_eq!(card.files.len(), 1, "the backup and provisional files must be gone");
    assert!(!policy.failed(), "a clean rollback leaves only the cancellation");
}

#[test]
fn producer_backup_rename_failing_after_the_move_is_rolled_back() {
    let mut card = model::Model::default();
    // The temp-to-canonical attempt collides; the backup rename moves, then reports EIO.
    card.faults.push(model::Fault::new(model::Op::Rename, 2, 1, model::Effect::After("EIO"), 0));
    let policy = ProducerPolicy::new(&Never);
    let (canonical, _backup) = producer_replace(&mut card, &policy);
    assert_eq!(
        card.files.get(&canonical).map(|file| file.durable.as_slice()),
        Some([1].as_slice()),
        "a backup rename that fails after moving must be rolled back",
    );
    assert_eq!(card.files.len(), 1, "the backup and provisional files must be gone");
    assert!(policy.failed());
}

#[test]
fn producer_rollback_stat_failure_is_reported() {
    MOVED_ASIDE.set(false);
    ROLLBACK_STAT_FAILED.set(false);
    let mut card = model::Model::default();
    card.sink = Some(|line| {
        if MOVED_ASIDE.get() && line.starts_with("stat ") && line.ends_with(".SHN = EIO") {
            ROLLBACK_STAT_FAILED.set(true);
        }
        observe_backup_move(line);
    });
    // Stat 12 is rollback's check of the canonical name, right after the backup move.
    card.faults.push(model::Fault::new(model::Op::Stat, 12, 1, model::Effect::Errno("EIO"), 0));
    let policy = ProducerPolicy::new(&CancelAfterBackup);
    let (_canonical, backup) = producer_replace(&mut card, &policy);
    assert!(ROLLBACK_STAT_FAILED.get(), "the fault must hit rollback's canonical stat");
    assert!(policy.cancellation_observed());
    assert_eq!(card.files[&backup].durable, [1]);
    assert_eq!(card.files.len(), 1, "the provisional file must be removed");
    assert!(policy.failed(), "a rollback stat failure must be reported");
}
