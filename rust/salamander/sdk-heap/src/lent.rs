// SPDX-License-Identifier: MIT
//! A typed value in bytes someone else lends, such as the display frame.
use core::{mem::{MaybeUninit, needs_drop}, sync::atomic::{Ordering, compiler_fence}};

/// The bytes are zero, and initialized, once this is dropped.
struct Cleared<'a>(&'a mut [MaybeUninit<u8>]);
impl Drop for Cleared<'_> {
    fn drop(&mut self) {
        for byte in self.0.iter_mut() {
            // SAFETY: an exclusive, live, aligned byte. Volatile: the zeros
            // must be there although nothing may read them.
            unsafe { core::ptr::from_mut(byte).write_volatile(MaybeUninit::new(0)) };
        }
        compiler_fence(Ordering::SeqCst);
    }
}

/// Bytes that hold one `T` wherever they start.
pub const fn lent_size<T>() -> usize {
    size_of::<Option<T>>() + align_of::<Option<T>>() - 1
}

/// Run `operation` on an empty `T` in `bytes`, which are all zero after.
/// None: `T` may not fit, and nothing ran. A closure, not a guard: a guard
/// that is forgotten would leave uninitialized padding in the lent bytes.
pub fn with_lent<T, R>(bytes: &mut [u8], operation: impl FnOnce(&mut Option<T>) -> R) -> Option<R> {
    const { assert!(!needs_drop::<T>(), "the value is not dropped") };
    if bytes.len() < lent_size::<T>() {
        return None;
    }
    let length = bytes.len();
    // SAFETY: the same bytes, borrowed exclusively for this whole call. They
    // may become uninitialized here only, and `Cleared` initializes every one
    // again before this borrow ends, also when `operation` unwinds.
    let lent = Cleared(unsafe { core::slice::from_raw_parts_mut(bytes.as_mut_ptr().cast(), length) });
    let start = lent.0.as_mut_ptr();
    let offset = start.align_offset(align_of::<Option<T>>());
    if offset >= align_of::<Option<T>>() {
        return None;
    }
    // SAFETY: aligned by `offset`, which is below the alignment, so the value
    // ends within the length checked above. `lent` is not used again before
    // it is dropped, which is after `operation`.
    let value = unsafe { &mut *start.add(offset).cast::<MaybeUninit<Option<T>>>() };
    Some(operation(value.write(None)))
}
