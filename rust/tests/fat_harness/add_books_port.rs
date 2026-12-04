//! Exercise the firmware's transfer and card adapter over the sector harness.
use std::{ffi::{CStr, c_char, c_void}, ptr::NonNull, slice};
use newt_core::add_books::{CardError, Outcome, Sha256, Visit, check_card};
use newt_native_io::add_books::FatCard;

unsafe extern "C" {
    fn add_hash_start() -> *mut c_void;
    fn add_hash_update(ctx: *mut c_void, bytes: *const u8, length: usize) -> bool;
    fn add_hash_finish(ctx: *mut c_void, output: *mut u8) -> bool;
    fn add_hash_drop(ctx: *mut c_void);
    fn add_operation_count() -> u32;
}

struct Hash(NonNull<c_void>);
impl Drop for Hash {
    fn drop(&mut self) {
        unsafe { add_hash_drop(self.0.as_ptr()) };
    }
}
impl Sha256 for Hash {
    fn start() -> Result<Self, CardError> {
        NonNull::new(unsafe { add_hash_start() }).map(Self).ok_or(CardError)
    }
    fn update(&mut self, bytes: &[u8]) -> Result<(), CardError> {
        unsafe { add_hash_update(self.0.as_ptr(), bytes.as_ptr(), bytes.len()) }
            .then_some(()).ok_or(CardError)
    }
    fn finish(self) -> Result<[u8; 32], CardError> {
        let mut output = [0; 32];
        unsafe { add_hash_finish(self.0.as_ptr(), output.as_mut_ptr()) }
            .then_some(output).ok_or(CardError)
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn add_books_transfer(
    name: *const c_char, payload: *const u8, size: u32,
    stems: *const u32, stem_count: u32, reserve: u32, latched: *mut bool,
) -> u8 {
    let name = unsafe { CStr::from_ptr(name) }.to_bytes();
    let mut payload = unsafe { slice::from_raw_parts(payload, size as usize) };
    let mut stems = unsafe { slice::from_raw_parts(stems, stem_count as usize) }.iter().copied();
    let mut visit = Visit::default();
    // The frozen sector matrix uses synthetic payloads to reach each storage
    // boundary. EPUB admission has its own reader tests.
    let mut card = unsafe { FatCard::<Hash, _>::new(|_: &CStr, _| Ok(true)) };
    let result = visit.add(&mut card, name, size, reserve, &mut [0; 1536],
        || stems.next().unwrap_or(0),
        |buffer| {
            let count = payload.len().min(buffer.len());
            let (next, tail) = payload.split_at(count);
            buffer[..count].copy_from_slice(next);
            payload = tail;
            Some(count)
        }, |_| true);
    unsafe { *latched = visit.card_fault() };
    if visit.card_fault() {
        let before = unsafe { add_operation_count() };
        assert_eq!(visit.add(&mut card, name, size, reserve, &mut [0; 1536],
            || unreachable!(), |_| unreachable!(), |_| unreachable!()), Outcome::NotConfirmed);
        assert_eq!(unsafe { add_operation_count() }, before);
    }
    result as u8
}

#[unsafe(no_mangle)]
extern "C" fn production_card_ready() -> bool {
    let mut card = unsafe { FatCard::<Hash, _>::new(|_: &CStr, _| Ok(true)) };
    check_card(&mut card).is_ok()
}

#[unsafe(no_mangle)]
extern "C" fn production_integrity_fault() -> bool {
    let mut card = unsafe { FatCard::<Hash, _>::new(|_: &CStr, _| Ok(true)) };
    let mut visit = Visit::default();
    let outcome = visit.preflight(&mut card, b"Integrity.epub", 512, 0);
    let before = unsafe { add_operation_count() };
    outcome == Some(Outcome::NotConfirmed)
        && visit.preflight(&mut card, b"Next.epub", 512, 0) == Some(Outcome::NotConfirmed)
        && unsafe { add_operation_count() } == before
}

#[unsafe(no_mangle)]
extern "C" fn production_recover_transfers() -> bool {
    let mut visit = Visit::default();
    let mut card = unsafe { FatCard::<Hash, _>::new(|_: &CStr, _| Ok(true)) };
    let size = 3072;
    for _ in 0..3 {
        let mut reads = 0;
        let interrupted = visit.add(&mut card, b"Recovery.epub", size, 0, &mut [0; 1536],
            || 0, |buffer| {
                reads += 1;
                if reads > 1 { return None; }
                buffer.fill(7);
                Some(buffer.len())
            }, |_| true);
        if interrupted != Outcome::Interrupted || check_card(&mut card).ok() != Some(0) {
            return false;
        }
    }
    let rejected = visit.add(&mut card, b"Recovery.epub", size, 0, &mut [0; 1536], || 0,
        |buffer| {
            buffer.fill(7);
            Some(buffer.len())
        }, |_| false);
    if rejected != Outcome::Interrupted || check_card(&mut card).ok() != Some(0) {
        return false;
    }
    visit.add(&mut card, b"Recovery.epub", size, 0, &mut [0; 1536], || 0,
        |buffer| {
            buffer.fill(7);
            Some(buffer.len())
        }, |_| true) == Outcome::Added
}
