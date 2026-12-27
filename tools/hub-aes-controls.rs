// SPDX-License-Identifier: MIT
//! Host test of real `rust/salamander/board/hub_aes.rs` linked against real
//! `hub_crypto.h` (`nb_hub_aes256_block`) + fault-injectable FIPS 197 stub.
//! Covers NIST FIPS 197, SP 800-38A, RFC 8452 Appendix C.2 AES-256-GCM-SIV
//! key derivation & AEAD encryption/decryption, sticky fail-closed latching,
//! caller-latch propagation, and volatile `Drop` key zeroization.

use core::{cell::Cell, ffi::c_int, mem::MaybeUninit};
use std::process;

#[path = "/*HUB_AES*/"]
mod hub_aes;

use hub_aes::{Aes256, AesError};

unsafe extern "C" {
    fn nb_aes_test_reset();
    fn nb_aes_test_set_fault(fail_setkey: c_int, fail_ecb: c_int, poison_ecb: c_int);
    fn nb_aes_test_live_ctx() -> c_int;
    fn nb_aes_test_ctx_zeroized() -> c_int;
    fn nb_aes_test_init_calls() -> c_int;
    fn nb_aes_test_ecb_calls() -> c_int;
}

fn need(case: &str, cond: bool, msg: &str) {
    if !cond {
        eprintln!("FAIL {case}: {msg}");
        process::exit(1);
    }
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn unhex_arr<const N: usize>(s: &str) -> [u8; N] {
    unhex(s).try_into().unwrap()
}

/// RFC 8452 §3 POLYVAL multiplication in GF(2^128) (dot(a, b) = a * b * x^-128).
fn polyval_mul(a: [u8; 16], b: [u8; 16]) -> [u8; 16] {
    let x = u128::from_le_bytes(a);
    let y = u128::from_le_bytes(b);
    let mut lo: u128 = 0;
    let mut hi: u128 = 0;
    for bit in 0..128u32 {
        if ((y >> bit) & 1) != 0 {
            if bit == 0 {
                lo ^= x;
            } else {
                lo ^= x << bit;
                hi ^= x >> (128 - bit);
            }
        }
    }
    // Multiply (hi * x^128 + lo) by x^-128 mod (x^128 + x^127 + x^126 + x^121 + 1).
    const INV_X: u128 = (1u128 << 127) | (1u128 << 126) | (1u128 << 125) | (1u128 << 120);
    let mut acc_lo = lo;
    let mut acc_hi = hi;
    for _ in 0..128 {
        let lsb = acc_lo & 1;
        acc_lo = (acc_lo >> 1) | ((acc_hi & 1) << 127);
        acc_hi >>= 1;
        if lsb != 0 {
            acc_lo ^= INV_X;
        }
    }
    acc_lo.to_le_bytes()
}

fn polyval_update(h: [u8; 16], s: &mut [u8; 16], data: &[u8]) {
    for chunk in data.chunks(16) {
        let mut blk = [0u8; 16];
        blk[..chunk.len()].copy_from_slice(chunk);
        for i in 0..16 {
            s[i] ^= blk[i];
        }
        *s = polyval_mul(*s, h);
    }
}

/// Complete RFC 8452 AES-256-GCM-SIV key derivation + encryption via `hub_aes::Aes256`.
fn gcm_siv_256_seal(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    pt: &[u8],
) -> Result<([u8; 16], [u8; 32], Vec<u8>), AesError> {
    let root = Aes256::new(key);
    let mut derived = [0u8; 48];
    for counter in 0u32..6u32 {
        let mut blk = [0u8; 16];
        blk[0..4].copy_from_slice(&counter.to_le_bytes());
        blk[4..16].copy_from_slice(nonce);
        let enc = root.encrypt_block(&blk)?;
        derived[(counter as usize) * 8..(counter as usize + 1) * 8].copy_from_slice(&enc[0..8]);
    }
    let auth_key: [u8; 16] = derived[0..16].try_into().unwrap();
    let enc_key: [u8; 32] = derived[16..48].try_into().unwrap();

    let mut s = [0u8; 16];
    polyval_update(auth_key, &mut s, aad);
    polyval_update(auth_key, &mut s, pt);
    let mut len_blk = [0u8; 16];
    len_blk[0..8].copy_from_slice(&((aad.len() as u64) * 8).to_le_bytes());
    len_blk[8..16].copy_from_slice(&((pt.len() as u64) * 8).to_le_bytes());
    polyval_update(auth_key, &mut s, &len_blk);
    for i in 0..12 {
        s[i] ^= nonce[i];
    }
    s[15] &= 0x7f;

    let enc = Aes256::new(&enc_key);
    let tag = enc.encrypt_block(&s)?;
    let mut ctr = tag;
    ctr[15] |= 0x80;
    let mut out = Vec::with_capacity(pt.len() + 16);
    for (idx, chunk) in pt.chunks(16).enumerate() {
        let mut c = ctr;
        let w = u32::from_le_bytes(c[0..4].try_into().unwrap()).wrapping_add(idx as u32);
        c[0..4].copy_from_slice(&w.to_le_bytes());
        let ks = enc.encrypt_block(&c)?;
        for (b, k) in chunk.iter().zip(ks.iter()) {
            out.push(b ^ k);
        }
    }
    out.extend_from_slice(&tag);
    Ok((auth_key, enc_key, out))
}

fn main() {
    // 1. NIST FIPS 197 Appendix C.3 + NIST SP 800-38A F.1.5 via Rust hub_aes
    let k197 = unhex_arr::<32>("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f");
    let pt197 = unhex_arr::<16>("00112233445566778899aabbccddeeff");
    let ct197 = unhex_arr::<16>("8ea2b7ca516745bfeafc49904b496089");
    unsafe { nb_aes_test_reset() };
    let got = hub_aes::encrypt_block(&k197, &pt197).expect("fips197 one-shot");
    need("fips197_rust", got == ct197, "FIPS 197 one-shot mismatch");
    need(
        "fips197_rust",
        unsafe { nb_aes_test_live_ctx() == 0 && nb_aes_test_ctx_zeroized() == 1 },
        "one-shot leaked or skipped ctx wipe",
    );

    let aes = Aes256::new(&k197);
    let mut out = [0xAAu8; 16];
    aes.encrypt_block_into(&pt197, &mut out).expect("Aes256::encrypt_block_into");
    need("fips197_rust", out == ct197 && !aes.failed(), "Aes256 FIPS 197 mismatch");

    // 2. Official RFC 8452 Appendix C.2 AES-256-GCM-SIV KATs (key derivation + 4 AEAD vectors)
    let k_siv = unhex_arr::<32>("0100000000000000000000000000000000000000000000000000000000000000");
    let n_siv = unhex_arr::<12>("030000000000000000000000");
    let want_auth = unhex_arr::<16>("b5d3c529dfafac43136d2d11be284d7f");
    let want_enc = unhex_arr::<32>("b914f4742be9e1d7a2f84addbf96dec3456e3c6c05ecc157cdbf0700fedad222");
    let rfc_cases = [
        ("", "", "07f5f4169bbf55a8400cd47ea6fd400f"),
        ("", "0100000000000000", "c2ef328e5c71c83b843122130f7364b761e0b97427e3df28"),
        ("", "010000000000000000000000", "9aab2aeb3faa0a34aea8e2b18ca50da9ae6559e48fd10f6e5c9ca17e"),
        (
            "010000000000000000000000",
            "02000000000000000000000000000000",
            "a463fcad737f8a3069d2b7575e79c6b7feae1d0f24321df9ccf01f22033a0b30",
        ),
    ];
    for (aad_h, pt_h, want_h) in rfc_cases {
        unsafe { nb_aes_test_reset() };
        let (ak, ek, ct) = gcm_siv_256_seal(&k_siv, &n_siv, &unhex(aad_h), &unhex(pt_h))
            .expect("RFC 8452 C.2 seal failed");
        need("rfc8452_gcm_siv", ak == want_auth, "RFC 8452 auth_key mismatch");
        need("rfc8452_gcm_siv", ek == want_enc, "RFC 8452 enc_key mismatch");
        need("rfc8452_gcm_siv", ct == unhex(want_h), "RFC 8452 ciphertext/tag mismatch");
        need(
            "rfc8452_gcm_siv",
            unsafe { nb_aes_test_live_ctx() == 0 },
            "RFC 8452 leaked ctx",
        );
    }

    // 3. Hardware fault -> fail closed with output wiped in Rust
    unsafe {
        nb_aes_test_reset();
        nb_aes_test_set_fault(0, -1, 1);
    }
    let mut fault_out = [0xCCu8; 16];
    let r = hub_aes::encrypt_block_into(&k197, &pt197, &mut fault_out);
    need("rust_fault_closed", r == Err(AesError), "ecb fault did not return Err(AesError)");
    need("rust_fault_closed", fault_out == [0u8; 16], "ecb fault left non-zero output");
    need(
        "rust_fault_closed",
        unsafe { nb_aes_test_live_ctx() == 0 && nb_aes_test_ctx_zeroized() == 1 },
        "ecb fault leaked or unwiped ctx",
    );

    // 4. Sticky Aes256::failed() latch refuses further encrypt calls even after HW recovers
    let latched = Aes256::new(&k197);
    unsafe {
        nb_aes_test_reset();
        nb_aes_test_set_fault(-0x0020, 0, 0);
    }
    fault_out = [0xCCu8; 16];
    need(
        "sticky_latch",
        latched.encrypt_block_into(&pt197, &mut fault_out) == Err(AesError),
        "first fault did not fail",
    );
    need("sticky_latch", latched.failed(), "Aes256::failed() did not latch");
    need("sticky_latch", fault_out == [0u8; 16], "first fault did not wipe output");
    unsafe {
        nb_aes_test_reset(); // Hardware fault cleared!
    }
    fault_out = [0xDDu8; 16];
    need(
        "sticky_latch",
        latched.encrypt_block_into(&pt197, &mut fault_out) == Err(AesError),
        "sticky latch allowed post-fault encrypt",
    );
    need("sticky_latch", fault_out == [0u8; 16], "sticky latch did not wipe output");
    need(
        "sticky_latch",
        unsafe { nb_aes_test_init_calls() == 0 && nb_aes_test_ecb_calls() == 0 },
        "sticky latch still called hardware",
    );

    // 5. Caller-latch propagation (`encrypt_block_with_latch` for void cipher backends)
    let caller = Aes256::new(&k197);
    let latch = Cell::new(false);
    unsafe { nb_aes_test_reset() };
    let mut l_out = [0u8; 16];
    caller.encrypt_block_with_latch(&pt197, &mut l_out, &latch);
    need("caller_latch", !latch.get() && !caller.failed() && l_out == ct197, "clean latch call failed");

    unsafe {
        nb_aes_test_reset();
        nb_aes_test_set_fault(0, -1, 1);
    }
    l_out = [0xEEu8; 16];
    caller.encrypt_block_with_latch(&pt197, &mut l_out, &latch);
    need("caller_latch", latch.get() && caller.failed(), "hardware fault did not set caller latch");
    need("caller_latch", l_out == [0u8; 16], "hardware fault left non-zero output");

    // Pre-latched caller latch on a fresh Aes256 refuses hardware & latches handle
    let fresh_aes = Aes256::new(&k197);
    let pre_latch = Cell::new(true);
    unsafe { nb_aes_test_reset() };
    l_out = [0xBBu8; 16];
    fresh_aes.encrypt_block_with_latch(&pt197, &mut l_out, &pre_latch);
    need(
        "caller_latch",
        pre_latch.get() && fresh_aes.failed() && l_out == [0u8; 16],
        "pre-latched caller did not fail closed",
    );
    need(
        "caller_latch",
        unsafe { nb_aes_test_init_calls() == 0 },
        "pre-latched caller still invoked hardware",
    );

    // Already-failed Aes256 handle with a fresh false caller latch refuses HW & propagates latch
    let fresh_latch = Cell::new(false);
    unsafe { nb_aes_test_reset() };
    l_out = [0xAAu8; 16];
    latched.encrypt_block_with_latch(&pt197, &mut l_out, &fresh_latch);
    need(
        "handle_to_caller_latch",
        fresh_latch.get() && latched.failed() && l_out == [0u8; 16],
        "already-failed handle did not propagate into fresh caller latch or wipe output",
    );
    need(
        "handle_to_caller_latch",
        unsafe { nb_aes_test_init_calls() == 0 && nb_aes_test_ecb_calls() == 0 },
        "already-failed handle still invoked hardware under encrypt_block_with_latch",
    );

    // 6. Drop volatile key zeroization proof
    let secret = [0x5Au8; 32];
    let mut slot = MaybeUninit::new(Aes256::new(&secret));
    let raw_len = core::mem::size_of::<Aes256>();
    let raw_ptr = slot.as_ptr() as *const u8;
    let mut before = vec![0u8; raw_len];
    for (i, dst) in before.iter_mut().enumerate() {
        *dst = unsafe { core::ptr::read_volatile(raw_ptr.add(i)) };
    }
    need(
        "drop_key_wipe",
        before.windows(32).any(|w| w == secret),
        "secret key not observable before Drop",
    );
    unsafe { core::ptr::drop_in_place(slot.as_mut_ptr()) };
    let mut after = vec![0u8; raw_len];
    for (i, dst) in after.iter_mut().enumerate() {
        *dst = unsafe { core::ptr::read_volatile(raw_ptr.add(i)) };
    }
    need(
        "drop_key_wipe",
        !after.windows(32).any(|w| w == secret) && after.iter().filter(|&&b| b == 0x5A).count() == 0,
        "Aes256::drop failed to wipe secret key bytes",
    );

    println!("PASS Rust hub_aes: FIPS 197 + 4/4 RFC 8452 C.2 AES-256-GCM-SIV + sticky/caller latch + Drop wipe");
}
