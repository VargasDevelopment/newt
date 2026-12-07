//! Exercise the firmware's transfer and card adapter over the sector harness.
use std::{ffi::{CStr, c_char, c_void}, ptr::NonNull, slice};
use newt_core::add_books::{Admission, Card, CardError, Entry, Outcome, Sha256, Visit, check_card, sweep_incoming};
use newt_native_io::add_books::FatCard;

unsafe extern "C" {
    fn add_hash_start() -> *mut c_void;
    fn add_hash_update(ctx: *mut c_void, bytes: *const u8, length: usize) -> bool;
    fn add_hash_finish(ctx: *mut c_void, output: *mut u8) -> bool;
    fn add_hash_drop(ctx: *mut c_void);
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
    stems: *const u32, stem_count: u32, reserve: u32,
) -> u8 {
    let name = unsafe { CStr::from_ptr(name) }.to_bytes();
    let mut payload = unsafe { slice::from_raw_parts(payload, size as usize) };
    let mut stems = unsafe { slice::from_raw_parts(stems, stem_count as usize) }.iter().copied();
    let mut visit = Visit::default();
    // The frozen sector matrix uses synthetic payloads to reach each storage
    // boundary. EPUB admission has its own reader tests.
    let mut card = unsafe { FatCard::<Hash, _>::new(|_: &CStr, _| Ok(Admission::Accepted)) };
    visit.add(&mut card, name, size, reserve, &mut [0; 1536],
        || stems.next().unwrap_or(0),
        |buffer| {
            let count = payload.len().min(buffer.len());
            let (next, tail) = payload.split_at(count);
            buffer[..count].copy_from_slice(next);
            payload = tail;
            Some(count)
        }, |_| true) as u8
}

#[unsafe(no_mangle)]
extern "C" fn production_card_ready() -> bool {
    let mut card = unsafe { FatCard::<Hash, _>::new(|_: &CStr, _| Ok(Admission::Accepted)) };
    check_card(&mut card).is_ok()
}

#[unsafe(no_mangle)]
extern "C" fn production_sweep_incoming(removed: *mut u32) -> bool {
    let mut card = unsafe { FatCard::<Hash, _>::new(|_: &CStr, _| Ok(Admission::Accepted)) };
    match sweep_incoming(&mut card) {
        Ok(n) => {
            if !removed.is_null() { unsafe { *removed = n }; }
            true
        }
        Err(_) => false,
    }
}

#[unsafe(no_mangle)]
extern "C" fn production_integrity_fault() -> bool {
    let mut card = unsafe { FatCard::<Hash, _>::new(|_: &CStr, _| Ok(Admission::Accepted)) };
    let mut visit = Visit::default();
    // Per-operation integrity fault fails this preflight without permanently
    // latching the session: a subsequent healthy preflight still runs.
    let first = visit.preflight(&mut card, b"Integrity.epub", 512, 0);
    let second = visit.preflight(&mut card, b"Next.epub", 512, 0);
    first == Some(Outcome::NotConfirmed) && second.is_none()
}

#[unsafe(no_mangle)]
extern "C" fn production_recover_transfers() -> bool {
    let mut visit = Visit::default();
    let mut card = unsafe { FatCard::<Hash, _>::new(|_: &CStr, _| Ok(Admission::Accepted)) };
    let size = 3072;
    let stage = c"0:/Newt/Incoming/NEWT0000.NXS";
    for _ in 0..3 {
        let mut reads = 0;
        let interrupted = visit.add(&mut card, b"Recovery.epub", size, 0, &mut [0; 1536],
            || 0, |buffer| {
                reads += 1;
                if reads > 1 { return None; }
                buffer.fill(7);
                Some(buffer.len())
            }, |_| true);
        if interrupted != Outcome::Interrupted || !matches!(card.stat(stage), Ok(Entry::Missing)) {
            return false;
        }
    }
    let rejected = visit.add(&mut card, b"Recovery.epub", size, 0, &mut [0; 1536], || 0,
        |buffer| {
            buffer.fill(7);
            Some(buffer.len())
        }, |_| false);
    if rejected != Outcome::Interrupted || !matches!(card.stat(stage), Ok(Entry::Missing)) {
        return false;
    }
    visit.add(&mut card, b"Recovery.epub", size, 0, &mut [0; 1536], || 0,
        |buffer| {
            buffer.fill(7);
            Some(buffer.len())
        }, |_| true) == Outcome::Added
}

#[unsafe(no_mangle)]
extern "C" fn production_admission_cleanup_fault() -> bool {
    let mut visit = Visit::default();
    let mut card = unsafe { FatCard::<Hash, _>::new(|_: &CStr, _| Ok(Admission::TimedOut)) };
    visit.add(&mut card, b"Timeout.epub", 4, 0, &mut [0; 4], || 0, |buffer| {
        buffer.fill(7);
        Some(buffer.len())
    }, |_| true) == Outcome::NotConfirmed
}
