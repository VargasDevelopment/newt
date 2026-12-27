// SPDX-License-Identifier: MIT
//! Private Hub images only: hardware AES-256 ECB block leaf over ESP-IDF
//! `esp_aes` (`mbedtls_aes_setkey_enc` + `mbedtls_aes_crypt_ecb` in
//! `native/hub_crypto.h`).
//!
//! Each block call stages inputs/outputs on the DRAM stack (avoiding ESP-IDF's
//! non-DRAM DMA bounce heap allocator), initializes, uses, frees, and wipes its
//! stack `mbedtls_aes_context` and staging buffers (no software key copy
//! retained past return), and fails closed with zeroized output on any SDK error.

use core::{
    cell::Cell,
    ffi::c_int,
    sync::atomic::{Ordering, compiler_fence},
};

/// AES-256 key length in bytes.
pub const KEY_BYTES: usize = 32;
/// AES block length in bytes.
pub const BLOCK_BYTES: usize = 16;

/// Hardware AES-256 engine error (fail closed; output is zeroized).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AesError;

// SAFETY: `native/hub_crypto.h` (`NEWT_HUB_ENABLED` + `MBEDTLS_AES_ALT`).
// `nb_hub_aes256_block` synchronously reads 32 bytes from `key` and 16 bytes
// from `input`, writes 16 bytes to `output`, retains no caller pointers, frees
// and wipes its local `mbedtls_aes_context`, and wipes `output` on error.
unsafe extern "C" {
    fn nb_hub_aes256_block(key: *const u8, input: *const u8, output: *mut u8) -> c_int;
}

#[inline(never)]
fn wipe_bytes(buf: &mut [u8]) {
    for byte in buf {
        // SAFETY: `byte` is a valid, aligned, uniquely borrowed `u8`.
        unsafe { core::ptr::write_volatile(byte, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

struct WipeBlockOnDrop<'a>(&'a mut [u8; BLOCK_BYTES]);
impl Drop for WipeBlockOnDrop<'_> {
    fn drop(&mut self) {
        wipe_bytes(self.0);
    }
}

/// Encrypt one 16-byte block with AES-256 via hardware `esp_aes`, retaining no
/// key copy past return. Wipes `output` and returns `Err(AesError)` on failure.
pub fn encrypt_block_into(
    key: &[u8; KEY_BYTES],
    input: &[u8; BLOCK_BYTES],
    output: &mut [u8; BLOCK_BYTES],
) -> Result<(), AesError> {
    // SAFETY: Rust references guarantee valid, disjoint fixed extents for
    // `key` (32 B), `input` (16 B), and writable `output` (16 B) for this
    // synchronous call.
    let rc = unsafe { nb_hub_aes256_block(key.as_ptr(), input.as_ptr(), output.as_mut_ptr()) };
    if rc == 0 {
        Ok(())
    } else {
        wipe_bytes(output);
        Err(AesError)
    }
}

/// Stateless one-shot hardware AES-256 ECB block encryption.
/// Callers deriving secret subkeys or keystream into a caller-wiped buffer
/// should prefer `encrypt_block_into`.
pub fn encrypt_block(
    key: &[u8; KEY_BYTES],
    input: &[u8; BLOCK_BYTES],
) -> Result<[u8; BLOCK_BYTES], AesError> {
    let mut output = [0u8; BLOCK_BYTES];
    let guard = WipeBlockOnDrop(&mut output);
    encrypt_block_into(key, input, guard.0)?;
    Ok(*guard.0)
}

/// Scoped RAII handle for hardware AES-256 block encryption with fail-closed
/// error latching and volatile key zeroization on `Drop`.
///
/// `!Send` and `!Sync` via `Cell<bool>`, matching X3's single-core `loopTask`.
/// Once any hardware call fails, `failed()` stays `true` and all subsequent
/// encrypt calls refuse to run, zeroize their output, and return `Err(AesError)`.
pub struct Aes256 {
    key: [u8; KEY_BYTES],
    failed: Cell<bool>,
}

impl Aes256 {
    /// Construct a scoped AES-256 handle owning a copy of `key` that is wiped
    /// with volatile stores on `Drop`.
    pub fn new(key: &[u8; KEY_BYTES]) -> Self {
        Self {
            key: *key,
            failed: Cell::new(false),
        }
    }

    /// Whether any hardware AES-256 block call on this handle has failed.
    pub fn failed(&self) -> bool {
        self.failed.get()
    }

    /// Encrypt `input` into `output`, failing closed if the handle already
    /// latched an error or if the hardware returns a nonzero status.
    pub fn encrypt_block_into(
        &self,
        input: &[u8; BLOCK_BYTES],
        output: &mut [u8; BLOCK_BYTES],
    ) -> Result<(), AesError> {
        if self.failed.get() {
            wipe_bytes(output);
            return Err(AesError);
        }
        if encrypt_block_into(&self.key, input, output).is_err() {
            self.failed.set(true);
            return Err(AesError);
        }
        Ok(())
    }

    /// Encrypt `input` and return the 16-byte ciphertext block, failing closed
    /// on any latched or new hardware error. Callers deriving secret subkeys or
    /// keystream should prefer `encrypt_block_into` into a caller-wiped buffer.
    pub fn encrypt_block(&self, input: &[u8; BLOCK_BYTES]) -> Result<[u8; BLOCK_BYTES], AesError> {
        let mut output = [0u8; BLOCK_BYTES];
        let guard = WipeBlockOnDrop(&mut output);
        self.encrypt_block_into(input, guard.0)?;
        Ok(*guard.0)
    }

    /// Encrypt `input` into `output` while propagating hardware faults into a
    /// caller-owned scoped `latch` (for void-returning cipher backend traits
    /// such as `BlockCipherEncBackend`). Never leaves ciphertext on fault.
    pub fn encrypt_block_with_latch(
        &self,
        input: &[u8; BLOCK_BYTES],
        output: &mut [u8; BLOCK_BYTES],
        latch: &Cell<bool>,
    ) {
        if latch.get() || self.failed.get() {
            wipe_bytes(output);
            latch.set(true);
            self.failed.set(true);
            return;
        }
        if self.encrypt_block_into(input, output).is_err() {
            latch.set(true);
        }
    }
}

impl Drop for Aes256 {
    fn drop(&mut self) {
        wipe_bytes(&mut self.key);
    }
}
