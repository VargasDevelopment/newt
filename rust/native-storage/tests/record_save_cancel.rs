// SPDX-License-Identifier: MIT
//! Cancel a real source-hints save after FAT moves the old record aside.
extern crate alloc;

use newt_native_storage::{
    Authority, Directory, Error, Kind, Native, Open, ReaderSourceHints, ReaderSourceHintsState,
    Result, RouteState, SourceChangeHints, Stat,
};
use std::cell::Cell;

#[allow(dead_code)] // The same FAT model drives larger fault matrices elsewhere.
#[path = "../../tests/sd_reading_state/model.rs"]
mod model;

const ROOT: &str = "/sd/Cache";
const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

thread_local! {
    static MOVED_ASIDE: Cell<bool> = const { Cell::new(false) };
}

struct CancelAfterBackup;
impl Authority for CancelAfterBackup {
    fn cancelled(&self) -> bool {
        MOVED_ASIDE.get()
    }
}

#[test]
fn cancelled_replacement_restores_the_canonical_record() {
    let mut card = model::Model::default();
    card.dirs.extend(["/sd".into(), ROOT.into()]);
    let route = RouteState::new(ROOT, KEY);
    let cancel = CancelAfterBackup;
    let route = route.lend(&cancel, || 0);
    let mut state = ReaderSourceHintsState::new(&mut card, &route);
    let canonical = format!("{ROOT}/Imported/{KEY}.source-hints");
    let backup = format!("{canonical}.bak");
    let digest = [0xa5; 32];
    let initial = SourceChangeHints {
        bytes: 256,
        modified: 1,
    };
    assert!(ReaderSourceHints::lend(&mut state, &mut card, &route)
        .unwrap()
        .save(&digest, initial));
    let old = card.files[&canonical].durable.clone();

    card.sink = Some(|line| {
        if line.starts_with("rename ") && line.ends_with(".source-hints.bak = 0") {
            MOVED_ASIDE.set(true);
        }
    });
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
}
