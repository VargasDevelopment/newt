// SPDX-License-Identifier: MIT
extern crate std;
use super::*;
use std::boxed::Box;

#[repr(align(16))]
struct Bank([u8; LAYOUT_BYTES]);

#[test]
fn sample_lends_a_table_journal_only_after_the_mandatory_page() {
    let mut bank = Box::new(Bank([0; LAYOUT_BYTES]));
    let base = bank.0.as_ptr() as usize;
    let mut parts = Parts(&mut bank.0);
    let room = storage(&mut parts).unwrap();
    let page_end = room.page.as_ptr() as usize - base + room.page.len();
    assert_eq!(room.page.as_ptr() as usize % 16, 0);
    assert_eq!(room.style_text.len(), TABLE_SCRATCH_BYTES);

    // Simulate a loan with no room after the image prescan and required
    // page. Losing the journal only takes away grid layout.
    let mut tight = Parts(&mut bank.0[..page_end + TABLE_SCRATCH_BYTES - 1]);
    let room = storage(&mut tight).unwrap();
    assert_eq!(room.page.len(), 7168);
    assert!(room.style_text.is_empty());
    let mut short = Parts(&mut bank.0[..page_end - 1]);
    assert!(matches!(storage(&mut short), Err(Status::OutOfMemory)));
}
