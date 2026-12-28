// SPDX-License-Identifier: MIT
//! Private Hub images only: FIPS 203 ML-KEM-768 and shared serial FIPS-202
//! (`SHAKE256`, `SHA3-256`) over formally verified `mlkem-native v2.1.0`.
//!
//! All ML-KEM operations run with `0 B` heap and `0 B` static RAM using a
//! strict LIFO 32-byte-aligned bump arena inside caller-lent scratch memory
//! (for example `hub_loan::REPLY` between HTTP calls). Every entrypoint wipes
//! the full caller-lent scratch slice via non-elided volatile stores on every
//! return path (both success and error) and wipes output buffers on error.

use core::ffi::c_int;

/// FIPS 203 ML-KEM-768 encapsulation key length in bytes.
pub const EK_BYTES: usize = 1184;
/// FIPS 203 ML-KEM-768 decapsulation key length in bytes.
pub const DK_BYTES: usize = 2400;
/// FIPS 203 ML-KEM-768 ciphertext length in bytes.
pub const CT_BYTES: usize = 1088;
/// FIPS 203 ML-KEM-768 shared secret length in bytes.
pub const SS_BYTES: usize = 32;
/// Deterministic ML-KEM-768 KeyGen seed `(d || z)` length in bytes.
pub const KEYGEN_SEED_BYTES: usize = 64;
/// Deterministic ML-KEM-768 Encaps randomness `m` length in bytes.
pub const ENCAPS_SEED_BYTES: usize = 32;

/// Required bump-arena alignment matching `mlkem-native` `MLK_DEFAULT_ALIGN`.
pub const ARENA_ALIGN: usize = 32;
/// Minimum 32-byte-aligned scratch for `mlkem768_keypair_from_seed`.
pub const SCRATCH_KEYGEN_ALIGNED: usize = 10_176;
/// Minimum 32-byte-aligned scratch for `mlkem768_ek_from_seed` (`dk_tmp` + arena).
pub const SCRATCH_EK_ALIGNED: usize = DK_BYTES + SCRATCH_KEYGEN_ALIGNED;
/// Minimum 32-byte-aligned scratch for `mlkem768_encaps_from_seed`.
pub const SCRATCH_ENCAPS_ALIGNED: usize = 13_248;
/// Minimum 32-byte-aligned scratch for `mlkem768_decaps`.
pub const SCRATCH_DECAPS_ALIGNED: usize = 14_336;
/// Minimum 32-byte-aligned scratch for `mlkem768_decaps_from_seed` (`dk` + `ek_tmp` + arena).
pub const SCRATCH_DECAPS_SEED_ALIGNED: usize = DK_BYTES + EK_BYTES + SCRATCH_DECAPS_ALIGNED;
/// Minimum 32-byte-aligned scratch for `mlkem768_check_pk`.
pub const SCRATCH_CHECK_PK_ALIGNED: usize = 2_688;
/// Minimum 32-byte-aligned scratch for `mlkem768_check_sk`.
pub const SCRATCH_CHECK_SK_ALIGNED: usize = 32;
/// Worst-case raw unaligned scratch needed to guarantee `17,920 B` 32-byte aligned.
pub const SCRATCH_MIN_RAW: usize = SCRATCH_DECAPS_SEED_ALIGNED + (ARENA_ALIGN - 1);

const _: () = {
    assert!(SCRATCH_DECAPS_SEED_ALIGNED == 17_920);
    assert!(SCRATCH_MIN_RAW == 17_951);
};

/// Errors returned by the Salamander ML-KEM-768 / FIPS-202 leaf.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PqError {
    /// Caller scratch buffer could not satisfy the operation's aligned arena bound.
    ScratchTooSmall,
    /// Public key failed the FIPS 203 Section 7.2 modulus check.
    InvalidPublicKey,
    /// Secret key failed the FIPS 203 Section 7.3 public-key hash check.
    InvalidSecretKey,
    /// Invalid pointer or length argument rejected at the C boundary.
    InvalidArgs,
    /// Internal LIFO bump-arena invariant fault.
    ArenaFault,
    /// Input/output/scratch buffers overlapped.
    BufferAlias,
    /// Unclassified native failure (fail closed).
    Fail,
}

// SAFETY: `native/pq/nb_pq_mlkem.c` (compiled only into Hub images or host PQ
// tests). Every call is synchronous, operates solely on the caller-supplied
// extents, retains no pointers, allocates no heap, and wipes caller scratch via
// `nb_pq_zeroize` before returning on every post-validation path.
unsafe extern "C" {
    fn nb_pq_zeroize(ptr: *mut u8, len: usize);
    fn nb_mlkem768_keypair_from_seed(
        ek: *mut u8,
        dk: *mut u8,
        coins: *const u8,
        scratch: *mut u8,
        scratch_len: usize,
    ) -> c_int;
    fn nb_mlkem768_ek_from_seed(
        ek: *mut u8,
        coins: *const u8,
        scratch: *mut u8,
        scratch_len: usize,
    ) -> c_int;
    fn nb_mlkem768_encaps_from_seed(
        ct: *mut u8,
        ss: *mut u8,
        ek: *const u8,
        coins: *const u8,
        scratch: *mut u8,
        scratch_len: usize,
    ) -> c_int;
    fn nb_mlkem768_decaps_from_seed(
        ss: *mut u8,
        ct: *const u8,
        coins: *const u8,
        scratch: *mut u8,
        scratch_len: usize,
    ) -> c_int;
    fn nb_mlkem768_decaps(
        ss: *mut u8,
        ct: *const u8,
        dk: *const u8,
        scratch: *mut u8,
        scratch_len: usize,
    ) -> c_int;
    fn nb_mlkem768_check_pk(ek: *const u8, scratch: *mut u8, scratch_len: usize) -> c_int;
    fn nb_mlkem768_check_sk(dk: *const u8, scratch: *mut u8, scratch_len: usize) -> c_int;
    fn nb_fips202_shake256(out: *mut u8, outlen: usize, input: *const u8, inlen: usize) -> c_int;
    fn nb_fips202_sha3_256(out: *mut u8, input: *const u8, inlen: usize) -> c_int;
}

fn map_status(rc: c_int) -> Result<(), PqError> {
    match rc {
        0 => Ok(()),
        -2 => Err(PqError::ScratchTooSmall),
        -4 => Err(PqError::InvalidPublicKey),
        -5 => Err(PqError::InvalidSecretKey),
        -10 => Err(PqError::InvalidArgs),
        -11 => Err(PqError::ArenaFault),
        -12 => Err(PqError::BufferAlias),
        _ => Err(PqError::Fail),
    }
}

/// Compiler-resistant volatile zeroization backed by `nb_pq_zeroize`.
pub fn zeroize(buf: &mut [u8]) {
    if buf.is_empty() {
        return;
    }
    // SAFETY: `buf` is a live, uniquely borrowed, writable byte slice.
    unsafe { nb_pq_zeroize(buf.as_mut_ptr(), buf.len()) }
}

/// Deterministic FIPS 203 ML-KEM-768 keypair generation from 64-byte `(d || z)`.
pub fn mlkem768_keypair_from_seed(
    seed: &[u8; KEYGEN_SEED_BYTES],
    ek: &mut [u8; EK_BYTES],
    dk: &mut [u8; DK_BYTES],
    scratch: &mut [u8],
) -> Result<(), PqError> {
    // SAFETY: Rust references guarantee disjoint, valid fixed extents for `ek`,
    // `dk`, and `seed`, plus a disjoint writable `scratch` slice for this
    // synchronous call; the C wrapper wipes `scratch` before returning.
    map_status(unsafe {
        nb_mlkem768_keypair_from_seed(
            ek.as_mut_ptr(),
            dk.as_mut_ptr(),
            seed.as_ptr(),
            scratch.as_mut_ptr(),
            scratch.len(),
        )
    })
}

/// Deterministic ML-KEM-768 encapsulation key derivation from 64-byte `(d || z)`,
/// keeping the transient 2,400-byte decapsulation key inside `scratch` and
/// wiping it before returning.
pub fn mlkem768_ek_from_seed(
    seed: &[u8; KEYGEN_SEED_BYTES],
    ek: &mut [u8; EK_BYTES],
    scratch: &mut [u8],
) -> Result<(), PqError> {
    // SAFETY: disjoint valid fixed extents (`ek`, `seed`) and writable `scratch`.
    map_status(unsafe {
        nb_mlkem768_ek_from_seed(
            ek.as_mut_ptr(),
            seed.as_ptr(),
            scratch.as_mut_ptr(),
            scratch.len(),
        )
    })
}

/// Deterministic FIPS 203 ML-KEM-768 encapsulation from `ek` and 32-byte `seed`.
/// Validates `ek` via the FIPS 203 Section 7.2 modulus check and wipes `ct`,
/// `ss`, and `scratch` on failure.
pub fn mlkem768_encaps_from_seed(
    ek: &[u8; EK_BYTES],
    seed: &[u8; ENCAPS_SEED_BYTES],
    ct: &mut [u8; CT_BYTES],
    ss: &mut [u8; SS_BYTES],
    scratch: &mut [u8],
) -> Result<(), PqError> {
    // SAFETY: disjoint valid fixed extents (`ct`, `ss`, `ek`, `seed`) and
    // writable `scratch` for this synchronous call.
    map_status(unsafe {
        nb_mlkem768_encaps_from_seed(
            ct.as_mut_ptr(),
            ss.as_mut_ptr(),
            ek.as_ptr(),
            seed.as_ptr(),
            scratch.as_mut_ptr(),
            scratch.len(),
        )
    })
}

/// Seed-expanded FIPS 203 ML-KEM-768 decapsulation from ciphertext `ct` and
/// 64-byte `(d || z)` seed. Uses `17,920 B` 32-byte-aligned scratch (`17,951 B`
/// raw covers any alignment) and wipes `scratch` before returning.
pub fn mlkem768_decaps_from_seed(
    ct: &[u8; CT_BYTES],
    seed: &[u8; KEYGEN_SEED_BYTES],
    ss: &mut [u8; SS_BYTES],
    scratch: &mut [u8],
) -> Result<(), PqError> {
    // SAFETY: disjoint valid fixed extents (`ss`, `ct`, `seed`) and writable
    // `scratch` for this synchronous call.
    map_status(unsafe {
        nb_mlkem768_decaps_from_seed(
            ss.as_mut_ptr(),
            ct.as_ptr(),
            seed.as_ptr(),
            scratch.as_mut_ptr(),
            scratch.len(),
        )
    })
}

/// FIPS 203 ML-KEM-768 decapsulation from ciphertext `ct` and expanded `dk`.
pub fn mlkem768_decaps(
    ct: &[u8; CT_BYTES],
    dk: &[u8; DK_BYTES],
    ss: &mut [u8; SS_BYTES],
    scratch: &mut [u8],
) -> Result<(), PqError> {
    // SAFETY: disjoint valid fixed extents (`ss`, `ct`, `dk`) and writable
    // `scratch` for this synchronous call.
    map_status(unsafe {
        nb_mlkem768_decaps(
            ss.as_mut_ptr(),
            ct.as_ptr(),
            dk.as_ptr(),
            scratch.as_mut_ptr(),
            scratch.len(),
        )
    })
}

/// FIPS 203 Section 7.2 ML-KEM-768 encapsulation key modulus check.
pub fn mlkem768_check_pk(ek: &[u8; EK_BYTES], scratch: &mut [u8]) -> Result<(), PqError> {
    // SAFETY: disjoint valid fixed `ek` extent and writable `scratch`.
    map_status(unsafe { nb_mlkem768_check_pk(ek.as_ptr(), scratch.as_mut_ptr(), scratch.len()) })
}

/// FIPS 203 Section 7.3 ML-KEM-768 decapsulation key hash check.
pub fn mlkem768_check_sk(dk: &[u8; DK_BYTES], scratch: &mut [u8]) -> Result<(), PqError> {
    // SAFETY: disjoint valid fixed `dk` extent and writable `scratch`.
    map_status(unsafe { nb_mlkem768_check_sk(dk.as_ptr(), scratch.as_mut_ptr(), scratch.len()) })
}

/// Narrow FIPS 202 `SHAKE256` backed by `mlkem-native`'s shared serial Keccak.
pub fn shake256(input: &[u8], output: &mut [u8]) -> Result<(), PqError> {
    // SAFETY: `input` and `output` are disjoint live slices for this synchronous
    // call; zero lengths are handled safely by `nb_fips202_shake256`.
    map_status(unsafe {
        nb_fips202_shake256(output.as_mut_ptr(), output.len(), input.as_ptr(), input.len())
    })
}

/// Narrow FIPS 202 `SHA3-256` backed by `mlkem-native`'s shared serial Keccak.
pub fn sha3_256(input: &[u8], output: &mut [u8; 32]) -> Result<(), PqError> {
    // SAFETY: `input` and 32-byte `output` are disjoint live slices for this
    // synchronous call; zero-length `input` is handled safely by C.
    map_status(unsafe { nb_fips202_sha3_256(output.as_mut_ptr(), input.as_ptr(), input.len()) })
}
