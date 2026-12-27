// SPDX-License-Identifier: MIT
//! Private Hub images only: P-256 over the SDK's mbedTLS. No Hub types cross
//! here; the signature profile and the nonces are the caller's.
use core::{ffi::{c_int, c_void}, ptr::from_mut, slice};

/// The SDK could not run the operation, for example without memory. It says
/// nothing about the input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unavailable;

/// The SDK's random callback shape. Nonzero ends the signature.
// SAFETY: a caller passes the closure the callback was made for, held by
// nothing else, and null or a writable extent of the length it gives.
type Fill = unsafe extern "C" fn(*mut c_void, *mut u8, usize) -> c_int;

// SAFETY: native/p256.h. Every call is synchronous, reads or writes the fixed
// extents of its Rust wrapper and keeps no pointer.
unsafe extern "C" {
    fn nb_p256_point(encoded: *const u8) -> c_int;
    fn nb_p256_verify(encoded: *const u8, digest: *const u8, signature: *const u8) -> c_int;
    fn nb_p256_sign(secret: *const u8, digest: *const u8, draw: Fill, nonces: *mut c_void,
        blind: Fill, blinding: *mut c_void, signature: *mut u8) -> bool;
    fn nb_p256_public(secret: *const u8, blind: Fill, context: *mut c_void, result: *mut u8) -> c_int;
    fn nb_p256_scrub();
}

fn answer(code: c_int) -> Result<bool, Unavailable> {
    match code {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(Unavailable),
    }
}

/// Whether `encoded` is an uncompressed point on the curve.
pub fn point(encoded: &[u8; 65]) -> Result<bool, Unavailable> {
    // SAFETY: one readable fixed extent.
    answer(unsafe { nb_p256_point(encoded.as_ptr()) })
}

/// Verify any ECDSA signature, high-s included. An invalid key is false.
pub fn verify(public: &[u8; 65], digest: &[u8; 32], signature: &[u8; 64]) -> Result<bool, Unavailable> {
    // SAFETY: three readable fixed extents.
    answer(unsafe { nb_p256_verify(public.as_ptr(), digest.as_ptr(), signature.as_ptr()) })
}

/// Derive the uncompressed public point using the caller's live blinding
/// entropy. False means the input scalar was out of range.
pub fn public<B: FnMut(&mut [u8]) -> bool>(
    secret: &[u8; 32], mut blind: B, point: &mut [u8; 65],
) -> Result<bool, Unavailable> {
    // SAFETY: fixed extents and the synchronous callback's exclusive context.
    answer(unsafe {
        nb_p256_public(secret.as_ptr(), blind_into::<B>, from_mut(&mut blind).cast(), point.as_mut_ptr())
    })
}

/// Sign with the first usable candidate `draw` writes, its arithmetic blinded
/// with the bytes of `blind`; s may be high. False from `blind` ends the
/// signature. `secret` never leaves this stack. Call `scrub` from the same depth or above
/// after.
pub fn sign<D, B>(secret: &[u8; 32], digest: &[u8; 32], mut draw: D, mut blind: B,
    signature: &mut [u8; 64],
) -> Result<(), Unavailable>
where D: FnMut(&mut [u8; 32]), B: FnMut(&mut [u8]) -> bool,
{
    // SAFETY: fixed extents, and each callback runs only inside this call, with
    // the closure it was monomorphized for.
    let signed = unsafe {
        nb_p256_sign(secret.as_ptr(), digest.as_ptr(), draw_into::<D>, from_mut(&mut draw).cast(),
            blind_into::<B>, from_mut(&mut blind).cast(), signature.as_mut_ptr())
    };
    if signed { Ok(()) } else { Err(Unavailable) }
}

// The Wi-Fi link proof follows SDK entropy callbacks to their real returns.
// Give both the same explicit text section so -Oz cannot outline their tails.
// SAFETY: called only inside nb_p256_sign, with the `draw` that `sign` pairs it
// with, held by nothing else, and null or a writable extent of `length` bytes,
// which may hold nothing yet.
#[unsafe(link_section = ".text.newt_p256_entropy")]
unsafe extern "C" fn draw_into<F: FnMut(&mut [u8; 32])>(closure: *mut c_void, out: *mut u8, length: usize) -> c_int {
    if closure.is_null() || out.is_null() || length != 32 { return -1; }
    // SAFETY: as above.
    unsafe {
        out.write_bytes(0, length);
        (*closure.cast::<F>())(&mut *out.cast());
    }
    0
}

// SAFETY: as for draw_into, with `blind`.
#[unsafe(link_section = ".text.newt_p256_entropy")]
unsafe extern "C" fn blind_into<F: FnMut(&mut [u8]) -> bool>(closure: *mut c_void, out: *mut u8, length: usize) -> c_int {
    if closure.is_null() || out.is_null() { return -1; }
    // SAFETY: as above.
    let filled = unsafe {
        out.write_bytes(0, length);
        (*closure.cast::<F>())(slice::from_raw_parts_mut(out, length))
    };
    if filled { 0 } else { -1 }
}

/// Wipe the stack below the caller, where `sign` ran. Inlined, so no frame of
/// its own hides what lies there.
#[inline(always)]
pub fn scrub() {
    // SAFETY: writes only its own frame.
    unsafe { nb_p256_scrub() }
}
