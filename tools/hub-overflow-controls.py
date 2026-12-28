#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Drive the real TLS loan callbacks on the host and break the spill bounds."""
import argparse
from pathlib import Path
import subprocess
import tempfile

from wifi_lent_heap import tlsf_block


ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / 'rust/salamander/board/hub_tls_frame.rs'
RUSTC = ROOT / '.toolchain/rust/toolchain/bin/rustc'
CAP = '        if self.live().checked_add(charge)? > HUB_SPILL_CAP { return None; }\n'
REFUND = '            *spill = VACANT;'
ROUNDING = 'bytes.checked_add(bytes / 8)?'
# The arena starts after Books. Starting it at Books hands the spill table to
# the SDK allocator, the Virtual X3 failure the layout test guards.
LAYOUT = 'let arena = books.add(1).cast::<u8>();'

BOUND_TEST = r'''
pub(super) fn live(frame: *mut Frame) -> usize {
    unsafe { (*loan(frame.cast()).books).live() }
}
pub(super) fn vacant(frame: *mut Frame) -> bool {
    unsafe { (*loan(frame.cast()).books).spills.iter().all(|spill| spill.block.is_null() && spill.charge == 0) }
}
pub(super) fn books(frame: *mut Frame) -> (usize, usize) {
    let books = loan(frame.cast()).books;
    (books as usize, unsafe { books.add(1) } as usize)
}
pub(super) const CAP: usize = HUB_SPILL_CAP;
pub(super) fn charge(bytes: usize) -> usize { spill_charge(bytes).unwrap() }

#[test]
fn spill_charge_covers_the_pinned_heap() {
    const FOOTPRINT: [usize; 4096] = include!("footprint.rs");
    for (index, footprint) in FOOTPRINT.into_iter().enumerate() {
        let bytes = index + 1;
        let charge = spill_charge(bytes).unwrap();
        assert!(charge >= footprint, "allocator overhead undercharged for {bytes}: {charge} < {footprint}");
    }
}
'''

HARNESS = r'''
extern crate self as newt_c3_board;
extern crate self as newt_core;
use core::{ffi::c_void, ptr};

mod frame {
    pub const FRAME_BYTES: usize = 512;
    pub type Frame = [u8; FRAME_BYTES];
}
mod app_frame {
    use super::frame::{FRAME_BYTES, Frame};
    static mut FRAME: Frame = [0xaa; FRAME_BYTES];
    pub unsafe fn logical_address() -> *mut Frame { &raw mut FRAME }
    pub fn logical_addr() -> usize { (&raw const FRAME).addr() }
}
mod tls_frame_native {
    use super::*;
    use std::sync::Mutex;

    pub type Calloc = unsafe extern "C" fn(usize, usize) -> *mut c_void;
    pub type Free = unsafe extern "C" fn(*mut c_void);
    pub type Callbacks = (Calloc, Free);
    pub static CALLBACKS: Mutex<Option<Callbacks>> = Mutex::new(None);
    pub static STATE: Mutex<State> = Mutex::new(State::NEW);
    pub struct State {
        pub owner: bool,
        pub start: usize,
        pub length: usize,
        pub live: bool,
        pub default_fails: bool,
        pub requests: usize,
        pub frame_frees: usize,
        pub default_frees: usize,
    }
    impl State {
        const NEW: Self = Self {
            owner: true, start: 0, length: 0, live: false, default_fails: false,
            requests: 0, frame_frees: 0, default_frees: 0,
        };
    }
    pub fn reset() { *STATE.lock().unwrap() = State::NEW; }

    pub const HEADER_BYTES: usize = 32;
    pub unsafe fn nh_tls_header_bytes() -> usize { HEADER_BYTES }
    pub unsafe fn nh_tls_construct(header: *mut c_void) { unsafe { header.write_bytes(0, HEADER_BYTES) } }
    pub unsafe fn nh_tls_bind_task_lock(_: *mut c_void) {}
    // TLSF may write control data anywhere in its region, so poison all of it.
    pub unsafe fn nh_tls_register(_: *mut c_void, start: *mut u8, length: usize) -> bool {
        unsafe { start.write_bytes(0x5a, length) }
        let mut state = STATE.lock().unwrap();
        state.start = start as usize;
        state.length = length;
        true
    }
    pub unsafe fn nh_tls_owner_is_current(_: *mut c_void) -> bool { STATE.lock().unwrap().owner }
    pub unsafe fn nh_tls_malloc(_: *mut c_void, bytes: usize) -> *mut c_void {
        let mut state = STATE.lock().unwrap();
        if bytes > state.length || state.live { return ptr::null_mut(); }
        state.live = true;
        state.start as *mut c_void
    }
    pub unsafe fn nh_tls_free(_: *mut c_void, _: *mut c_void) {
        let mut state = STATE.lock().unwrap();
        state.live = false;
        state.frame_frees += 1;
    }
    pub unsafe fn nh_tls_info(_: *mut c_void, live: *mut usize, lowest: *mut usize) {
        unsafe {
            *live = usize::from(STATE.lock().unwrap().live);
            *lowest = 0;
        }
    }
    pub unsafe fn nh_tls_install(allocate: Calloc, release: Free) -> i32 {
        *CALLBACKS.lock().unwrap() = Some((allocate, release));
        0
    }
    pub unsafe fn nh_tls_restore() -> i32 {
        *CALLBACKS.lock().unwrap() = None;
        0
    }
    pub unsafe fn nh_tls_default_calloc(count: usize, size: usize) -> *mut c_void {
        let mut state = STATE.lock().unwrap();
        state.requests += 1;
        if state.default_fails { return ptr::null_mut(); }
        unsafe { calloc(count, size) }
    }
    pub unsafe fn nh_tls_default_free(block: *mut c_void) {
        STATE.lock().unwrap().default_frees += 1;
        unsafe { free(block); }
    }
    unsafe extern "C" {
        fn calloc(count: usize, size: usize) -> *mut c_void;
        fn free(block: *mut c_void);
    }
}

#[path = "update_tls_frame.rs"]
mod tls;

use tls_frame_native as native;
type Calloc = native::Calloc;
type Free = native::Free;

// The fake arena holds one block, so a second owner block always spills.
fn lend_hub() -> (Calloc, Free, *mut frame::Frame) {
    native::reset();
    let frame = unsafe { app_frame::logical_address() };
    assert!(tls::matches(frame) && unsafe { tls::lend_hub(frame) });
    let (calloc, free) = native::CALLBACKS.lock().unwrap().unwrap();
    (calloc, free, frame)
}
fn reclaim(frame: *mut frame::Frame) -> bool { unsafe { tls::reclaim(frame, &mut usize::MAX.clone()) } }
fn owner(is: bool) { native::STATE.lock().unwrap().owner = is; }

#[test]
fn books_survive_arena_setup() {
    let (_, _, frame) = lend_hub();
    let (start, length) = { let state = native::STATE.lock().unwrap(); (state.start, state.length) };
    let (books, end) = tls::books(frame);
    assert!(tls::vacant(frame), "Books overwritten by arena setup");
    assert!(books < end && end <= start, "Books overlap the arena");
    assert_eq!(start + length, frame as usize + frame::FRAME_BYTES);
    assert!(reclaim(frame));
}

#[test]
fn churn_far_above_the_cap_cumulatively_passes() {
    let (calloc, free, frame) = lend_hub();
    unsafe {
        let arena = calloc(1, 32);
        assert!(!arena.is_null() && arena as usize == native::STATE.lock().unwrap().start);
        let mut cumulative = 0;
        for _ in 0..100 {
            let spill = calloc(1, 1044);
            assert!(!spill.is_null(), "churn refused after {cumulative} B cumulative");
            assert_eq!(*spill.cast::<u8>(), 0);
            free(spill);
            cumulative += tls::charge(1044);
        }
        assert!(cumulative > 10 * tls::CAP);
        assert_eq!(tls::live(frame), 0, "a freed spill kept its charge");
        free(arena);
    }
    assert!(reclaim(frame), "a clean session must reclaim");
    assert_eq!(native::STATE.lock().unwrap().requests, 100);
}

#[test]
fn live_spill_above_the_cap_is_refused_and_the_failed_session_ends_at_zero() {
    let (calloc, free, frame) = lend_hub();
    unsafe {
        let arena = calloc(1, 32);
        let fits = tls::CAP / tls::charge(1044);
        let spills: Vec<_> = (0..fits).map(|_| calloc(1, 1044)).collect();
        assert!(spills.iter().all(|spill| !spill.is_null()));
        let requests = native::STATE.lock().unwrap().requests;
        let refused = calloc(1, 1044);
        if !refused.is_null() { free(refused); }
        assert!(refused.is_null(), "overflow cap bypass");
        assert_eq!(native::STATE.lock().unwrap().requests, requests, "a refusal reached the heap");
        assert!(tls::live(frame) <= tls::CAP);
        // Another task neither spills nor charges.
        owner(false);
        let other = calloc(1, 4096);
        assert!(!other.is_null());
        free(other);
        owner(true);
        assert_eq!(tls::live(frame), fits * tls::charge(1044));
        // A refund makes room again.
        free(spills[0]);
        let again = calloc(1, 1044);
        assert!(!again.is_null());
        // The failed handshake frees what it holds.
        free(again);
        for spill in &spills[1..] { free(*spill); }
        free(arena);
    }
    assert_eq!(tls::live(frame), 0);
    assert!(reclaim(frame), "a failed session must reclaim");
}

#[test]
fn a_full_table_refuses_and_a_failed_spill_charges_nothing() {
    let (calloc, free, frame) = lend_hub();
    unsafe {
        let arena = calloc(1, 32);
        assert!(calloc(usize::MAX, 2).is_null() && calloc(0, 32).is_null());
        native::STATE.lock().unwrap().default_fails = true;
        assert!(calloc(1, 64).is_null());
        native::STATE.lock().unwrap().default_fails = false;
        assert_eq!(tls::live(frame), 0);
        let mut spills = Vec::new();
        loop {
            let spill = calloc(1, 1);
            if spill.is_null() { break; }
            spills.push(spill);
        }
        assert!(spills.len() * tls::charge(1) < tls::CAP, "refused by the cap, not the table");
        for spill in spills { free(spill); }
        free(arena);
    }
    assert!(reclaim(frame));
}

#[test]
fn a_live_spill_keeps_the_loan_until_its_free_refunds_it() {
    let (calloc, free, frame) = lend_hub();
    unsafe {
        let arena = calloc(1, 32);
        let spill = calloc(1, 100);
        free(arena);
        assert!(!reclaim(frame), "a live spill must keep the loan");
        // Unknown and null pointers refund nothing.
        free(ptr::null_mut());
        owner(false);
        let other = calloc(1, 8);
        owner(true);
        free(other);
        assert_eq!(tls::live(frame), tls::charge(100));
        free(spill);
    }
    assert!(reclaim(frame));
}

#[test]
fn a_spill_freed_by_another_task_keeps_the_loan() {
    // Sessions free on the lending task. If another task ever frees an owner
    // spill, the books overcount and reclaim fails safe (Kept, restart).
    let (calloc, free, frame) = lend_hub();
    unsafe {
        let arena = calloc(1, 32);
        let spill = calloc(1, 100);
        free(arena);
        owner(false);
        free(spill);
        owner(true);
    }
    assert_eq!(tls::live(frame), tls::charge(100));
    assert!(!reclaim(frame), "an unrefunded spill must keep the loan");
}

#[test]
fn growth_across_the_arena_boundary_keeps_exact_books() {
    // mbedTLS has no realloc: a bignum grows by calloc, copy, free.
    let (calloc, free, frame) = lend_hub();
    unsafe {
        let small = calloc(1, 32);
        let grown = calloc(1, 64);
        assert!(!tls::books(frame).0.eq(&(grown as usize)) && tls::live(frame) == tls::charge(64));
        free(small);
        assert_eq!(tls::live(frame), tls::charge(64), "an arena free touched the spill books");
        let shrunk = calloc(1, 16);
        assert_eq!(shrunk as usize, native::STATE.lock().unwrap().start);
        free(grown);
        assert_eq!(tls::live(frame), 0);
        free(shrunk);
        let state = native::STATE.lock().unwrap();
        assert_eq!((state.frame_frees, state.default_frees), (2, 1));
    }
    assert!(reclaim(frame));
}

#[test]
fn the_updater_keeps_its_unbounded_fallback() {
    let (_, _, frame) = lend_hub();
    assert!(reclaim(frame));
    assert!(unsafe { tls::lend(frame) });
    let (calloc, free) = native::CALLBACKS.lock().unwrap().unwrap();
    unsafe {
        let arena = calloc(1, 32);
        let updater: Vec<_> = (0..10).map(|_| calloc(1, 4097)).collect();
        assert!(updater.iter().all(|block| !block.is_null()));
        for block in updater { free(block); }
        free(arena);
    }
    assert!(reclaim(frame));
}
'''


def run(directory, source, *only):
    (directory / 'update_tls_frame.rs').write_text(source + BOUND_TEST)
    test = directory / 'test'
    subprocess.run([RUSTC, '--edition=2024', '--test', '--cfg', 'feature="hub"',
                    directory / 'main.rs', '-o', test], check=True)
    # The callbacks share one static frame, so tests run one at a time.
    return subprocess.run([test, '--test-threads=1', *only], capture_output=True, text=True, timeout=30)


def expect_failure(directory, source, old, new, message, *only):
    result = run(directory, source.replace(old, new), *only)
    assert result.returncode and message in result.stdout, result.stdout + result.stderr


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('scratch_root', type=Path, nargs='?', default=ROOT / '.build')
    scratch = parser.parse_args().scratch_root
    scratch.mkdir(parents=True, exist_ok=True)
    source = SOURCE.read_text()
    for anchor in (CAP, REFUND, ROUNDING, LAYOUT):
        assert source.count(anchor) == 1, anchor
    with tempfile.TemporaryDirectory(dir=scratch, prefix='hub-overflow-') as tmp:
        directory = Path(tmp)
        (directory / 'main.rs').write_text(HARNESS)
        # C3 light poisoning adds 12 B of canaries. Use the coarsest TLSF
        # classes, then allow for a 4 B header and up to 12 B of unsplit tail.
        footprints = [tlsf_block((size + 12 + 3) & ~3, 16384) + 16 for size in range(1, 4097)]
        (directory / 'footprint.rs').write_text(str(footprints))
        result = run(directory, source)
        assert result.returncode == 0, result.stdout + result.stderr
        print('PASS: churn, live cap, full table, session-end books, cross-task free keeps the loan, arena-boundary growth, updater fallback')
        expect_failure(directory, source, REFUND, '            let _ = spill;', 'churn refused')
        print('PASS: removing the refund (cumulative charging) fails the churn test')
        expect_failure(directory, source, CAP, '', 'overflow cap bypass')
        print('PASS: removing the cap check fails the live cap test')
        expect_failure(directory, source, ROUNDING, 'bytes', 'allocator overhead undercharged')
        print('PASS: all spill charges cover the TLSF model; removing class rounding fails')
        # Only the layout test: a poisoned table can abort any allocator callback.
        expect_failure(directory, source, LAYOUT, 'let arena = books.cast::<u8>();', 'Books overwritten by arena setup',
                       '--exact', 'books_survive_arena_setup')
        print('PASS: Books survive arena setup; overlapping them with the arena fails')


if __name__ == '__main__':
    main()
