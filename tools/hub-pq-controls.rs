// SPDX-License-Identifier: MIT
//! Host test of the real `rust/salamander/board/hub_pq.rs` + `nb_pq_mlkem.c`
//! combined with pinned `x25519-dalek 3.0.0` for all 80/80 NIST ACVP ML-KEM-768
//! KATs, all 3/3 official IETF X-Wing (0x647a) KATs, and all 5/5 X-Wing
//! negative controls (including small-order pkX=[0;32] Encaps & ctX=[0;32] Decaps).

use std::{env, fs::File, io::Read};
use x25519_dalek::{PublicKey, StaticSecret};

#[path = "/*HUB_PQ*/"]
mod hub_pq;

use hub_pq::{
    CT_BYTES, DK_BYTES, EK_BYTES, PqError, SCRATCH_CHECK_PK_ALIGNED, SCRATCH_CHECK_SK_ALIGNED,
    SCRATCH_DECAPS_ALIGNED, SCRATCH_DECAPS_SEED_ALIGNED, SCRATCH_EK_ALIGNED,
    SCRATCH_ENCAPS_ALIGNED, SCRATCH_KEYGEN_ALIGNED, SCRATCH_MIN_RAW, SS_BYTES,
};

const XWING_LABEL: [u8; 6] = [0x5c, 0x2e, 0x2f, 0x2f, 0x5e, 0x5c];

fn read_exact<const N: usize>(f: &mut File) -> [u8; N] {
    let mut b = [0u8; N];
    f.read_exact(&mut b).expect("truncated KAT file");
    b
}

fn read_u32_le(f: &mut File) -> u32 {
    u32::from_le_bytes(read_exact::<4>(f))
}

fn xwing_combiner(
    ss_m: &[u8; 32],
    ss_x: &[u8; 32],
    ct_x: &[u8; 32],
    pk_x: &[u8; 32],
) -> Result<[u8; 32], PqError> {
    let mut buf = [0u8; 134];
    buf[0..32].copy_from_slice(ss_m);
    buf[32..64].copy_from_slice(ss_x);
    buf[64..96].copy_from_slice(ct_x);
    buf[96..128].copy_from_slice(pk_x);
    buf[128..134].copy_from_slice(&XWING_LABEL);
    let mut ss = [0u8; 32];
    let res = hub_pq::sha3_256(&buf, &mut ss);
    hub_pq::zeroize(&mut buf);
    res?;
    Ok(ss)
}

fn xwing_keygen(seed: &[u8; 32], scratch: &mut [u8]) -> Result<[u8; 1216], PqError> {
    let mut expanded = [0u8; 96];
    hub_pq::shake256(seed, &mut expanded)?;
    let mlk_seed: &[u8; 64] = expanded[0..64].try_into().unwrap();
    let x_seed: [u8; 32] = expanded[64..96].try_into().unwrap();
    let mut pk = [0u8; 1216];
    let res = hub_pq::mlkem768_ek_from_seed(
        mlk_seed,
        (&mut pk[0..EK_BYTES]).try_into().unwrap(),
        scratch,
    );
    if res.is_ok() {
        let sk_x = StaticSecret::from(x_seed);
        let pk_x = PublicKey::from(&sk_x);
        pk[EK_BYTES..1216].copy_from_slice(pk_x.as_bytes());
    } else {
        hub_pq::zeroize(&mut pk);
    }
    hub_pq::zeroize(&mut expanded);
    res?;
    Ok(pk)
}

fn xwing_encaps(
    pk: &[u8; 1216],
    eseed: &[u8; 64],
    scratch: &mut [u8],
) -> Result<([u8; 1120], [u8; 32]), PqError> {
    let pk_m: &[u8; EK_BYTES] = pk[0..EK_BYTES].try_into().unwrap();
    let pk_x_bytes: [u8; 32] = pk[EK_BYTES..1216].try_into().unwrap();
    let m_seed: &[u8; 32] = eseed[0..32].try_into().unwrap();
    let x_seed: [u8; 32] = eseed[32..64].try_into().unwrap();
    let mut ct = [0u8; 1120];
    let mut ss_m = [0u8; 32];
    let res = hub_pq::mlkem768_encaps_from_seed(
        pk_m,
        m_seed,
        (&mut ct[0..CT_BYTES]).try_into().unwrap(),
        &mut ss_m,
        scratch,
    );
    if let Err(err) = res {
        hub_pq::zeroize(&mut ct);
        hub_pq::zeroize(&mut ss_m);
        return Err(err);
    }
    let ek_x = StaticSecret::from(x_seed);
    let ct_x = *PublicKey::from(&ek_x).as_bytes();
    ct[CT_BYTES..1120].copy_from_slice(&ct_x);
    let ss_x = ek_x.diffie_hellman(&PublicKey::from(pk_x_bytes)).to_bytes();
    let ss = xwing_combiner(&ss_m, &ss_x, &ct_x, &pk_x_bytes)?;
    hub_pq::zeroize(&mut ss_m);
    Ok((ct, ss))
}

fn xwing_decaps(
    ct: &[u8; 1120],
    seed: &[u8; 32],
    scratch: &mut [u8],
) -> Result<[u8; 32], PqError> {
    let mut expanded = [0u8; 96];
    hub_pq::shake256(seed, &mut expanded)?;
    let mlk_seed: &[u8; 64] = expanded[0..64].try_into().unwrap();
    let x_seed: [u8; 32] = expanded[64..96].try_into().unwrap();
    let ct_m: &[u8; CT_BYTES] = ct[0..CT_BYTES].try_into().unwrap();
    let ct_x: [u8; 32] = ct[CT_BYTES..1120].try_into().unwrap();
    let mut ss_m = [0u8; 32];
    let res = hub_pq::mlkem768_decaps_from_seed(ct_m, mlk_seed, &mut ss_m, scratch);
    let out = if res.is_ok() {
        let sk_x = StaticSecret::from(x_seed);
        let pk_x = *PublicKey::from(&sk_x).as_bytes();
        let ss_x = sk_x.diffie_hellman(&PublicKey::from(ct_x)).to_bytes();
        xwing_combiner(&ss_m, &ss_x, &ct_x, &pk_x)
    } else {
        Err(res.unwrap_err())
    };
    hub_pq::zeroize(&mut expanded);
    hub_pq::zeroize(&mut ss_m);
    out
}

#[repr(C, align(32))]
struct AlignedBuf([u8; 32 + 24576 + 32]);

fn assert_canaries_and_zero(buf: &AlignedBuf, len: usize) {
    assert!(buf.0[0..32].iter().all(|&b| b == 0x5A), "leading canary corrupted");
    assert!(buf.0[32..32 + len].iter().all(|&b| b == 0), "scratch not wiped to 0x00");
    assert!(
        buf.0[32 + len..64 + len].iter().all(|&b| b == 0x5A),
        "trailing canary corrupted"
    );
}

fn poison(buf: &mut AlignedBuf, len: usize) {
    buf.0[0..32].fill(0x5A);
    buf.0[32..32 + len].fill(0xA5);
    buf.0[32 + len..64 + len].fill(0x5A);
}

fn main() {
    let path = env::args().nth(1).expect("usage: hub-pq-rust <kats.bin>");
    let mut f = File::open(&path).expect("open kats.bin");
    assert_eq!(&read_exact::<8>(&mut f), b"NBKAT001");
    let (kg_n, enc_n, dec_n, pk_n, sk_n, xw_n) = (
        read_u32_le(&mut f),
        read_u32_le(&mut f),
        read_u32_le(&mut f),
        read_u32_le(&mut f),
        read_u32_le(&mut f),
        read_u32_le(&mut f),
    );
    assert_eq!((kg_n, enc_n, dec_n, pk_n, sk_n, xw_n), (25, 25, 10, 10, 10, 3));

    let mut scratch = AlignedBuf([0u8; 32 + 24576 + 32]);
    let mut bad_pk_m = [0u8; EK_BYTES];
    let mut bad_sk_dk = [0u8; DK_BYTES];
    let mut have_bad_pk = false;
    let mut have_bad_sk = false;
    let mut dec0_c = [0u8; CT_BYTES];

    // 1. 80/80 NIST ACVP ML-KEM-768 KATs through safe Rust hub_pq API
    for _ in 0..kg_n {
        let coins = read_exact::<64>(&mut f);
        let want_ek = read_exact::<EK_BYTES>(&mut f);
        let want_dk = read_exact::<DK_BYTES>(&mut f);
        let mut ek = [0u8; EK_BYTES];
        let mut dk = [0u8; DK_BYTES];
        poison(&mut scratch, SCRATCH_KEYGEN_ALIGNED);
        hub_pq::mlkem768_keypair_from_seed(
            &coins,
            &mut ek,
            &mut dk,
            &mut scratch.0[32..32 + SCRATCH_KEYGEN_ALIGNED],
        )
        .expect("rust keypair_from_seed");
        assert_eq!(ek, want_ek);
        assert_eq!(dk, want_dk);
        assert_canaries_and_zero(&scratch, SCRATCH_KEYGEN_ALIGNED);

        let mut ek2 = [0u8; EK_BYTES];
        poison(&mut scratch, SCRATCH_EK_ALIGNED);
        hub_pq::mlkem768_ek_from_seed(&coins, &mut ek2, &mut scratch.0[32..32 + SCRATCH_EK_ALIGNED])
            .expect("rust ek_from_seed");
        assert_eq!(ek2, want_ek);
        assert_canaries_and_zero(&scratch, SCRATCH_EK_ALIGNED);
    }

    for _ in 0..enc_n {
        let ek = read_exact::<EK_BYTES>(&mut f);
        let m = read_exact::<32>(&mut f);
        let want_c = read_exact::<CT_BYTES>(&mut f);
        let want_k = read_exact::<SS_BYTES>(&mut f);
        let mut ct = [0u8; CT_BYTES];
        let mut ss = [0u8; SS_BYTES];
        poison(&mut scratch, SCRATCH_ENCAPS_ALIGNED);
        hub_pq::mlkem768_encaps_from_seed(
            &ek,
            &m,
            &mut ct,
            &mut ss,
            &mut scratch.0[32..32 + SCRATCH_ENCAPS_ALIGNED],
        )
        .expect("rust encaps_from_seed");
        assert_eq!(ct, want_c);
        assert_eq!(ss, want_k);
        assert_canaries_and_zero(&scratch, SCRATCH_ENCAPS_ALIGNED);
    }

    for i in 0..dec_n {
        let dk = read_exact::<DK_BYTES>(&mut f);
        let c = read_exact::<CT_BYTES>(&mut f);
        let want_k = read_exact::<SS_BYTES>(&mut f);
        if i == 0 {
            dec0_c = c;
        }
        let mut ss = [0u8; SS_BYTES];
        poison(&mut scratch, SCRATCH_DECAPS_ALIGNED);
        hub_pq::mlkem768_decaps(
            &c,
            &dk,
            &mut ss,
            &mut scratch.0[32..32 + SCRATCH_DECAPS_ALIGNED],
        )
        .expect("rust decaps");
        assert_eq!(ss, want_k);
        assert_canaries_and_zero(&scratch, SCRATCH_DECAPS_ALIGNED);
    }

    for _ in 0..pk_n {
        let ek = read_exact::<EK_BYTES>(&mut f);
        let valid = read_exact::<1>(&mut f)[0] != 0;
        if !valid && !have_bad_pk {
            bad_pk_m = ek;
            have_bad_pk = true;
        }
        poison(&mut scratch, SCRATCH_CHECK_PK_ALIGNED);
        let r = hub_pq::mlkem768_check_pk(&ek, &mut scratch.0[32..32 + SCRATCH_CHECK_PK_ALIGNED]);
        assert_eq!(r.is_ok(), valid, "check_pk InvalidPublicKey mismatch");
        if !valid {
            assert_eq!(r, Err(PqError::InvalidPublicKey));
        }
        assert_canaries_and_zero(&scratch, SCRATCH_CHECK_PK_ALIGNED);
    }
    assert!(have_bad_pk);

    for _ in 0..sk_n {
        let dk = read_exact::<DK_BYTES>(&mut f);
        let valid = read_exact::<1>(&mut f)[0] != 0;
        if !valid && !have_bad_sk {
            bad_sk_dk = dk;
            have_bad_sk = true;
        }
        poison(&mut scratch, SCRATCH_CHECK_SK_ALIGNED);
        let r = hub_pq::mlkem768_check_sk(&dk, &mut scratch.0[32..32 + SCRATCH_CHECK_SK_ALIGNED]);
        assert_eq!(r.is_ok(), valid);
        if !valid {
            assert_eq!(r, Err(PqError::InvalidSecretKey));
        }
        assert_canaries_and_zero(&scratch, SCRATCH_CHECK_SK_ALIGNED);
    }
    assert!(have_bad_sk);

    // Malformed dk rejected by Rust mlkem768_decaps with ss & scratch zeroized
    let mut bad_dk_ss = [0xCCu8; SS_BYTES];
    poison(&mut scratch, SCRATCH_DECAPS_ALIGNED);
    assert_eq!(
        hub_pq::mlkem768_decaps(
            &dec0_c,
            &bad_sk_dk,
            &mut bad_dk_ss,
            &mut scratch.0[32..32 + SCRATCH_DECAPS_ALIGNED],
        ),
        Err(PqError::InvalidSecretKey)
    );
    assert_eq!(bad_dk_ss, [0u8; SS_BYTES], "invalid dk did not wipe ss");
    assert_canaries_and_zero(&scratch, SCRATCH_DECAPS_ALIGNED);

    // 2. 3/3 official IETF X-Wing (0x647a) KATs over hub_pq + x25519-dalek 3.0.0
    let mut xw0 = ([0u8; 32], [0u8; 64], [0u8; 1216], [0u8; 1120], [0u8; 32]);
    for i in 0..xw_n {
        let seed = read_exact::<32>(&mut f);
        let eseed = read_exact::<64>(&mut f);
        let want_pk = read_exact::<1216>(&mut f);
        let want_ct = read_exact::<1120>(&mut f);
        let want_ss = read_exact::<32>(&mut f);
        if i == 0 {
            xw0 = (seed, eseed, want_pk, want_ct, want_ss);
        }

        poison(&mut scratch, SCRATCH_DECAPS_SEED_ALIGNED);
        let pk = xwing_keygen(&seed, &mut scratch.0[32..32 + SCRATCH_DECAPS_SEED_ALIGNED])
            .expect("xwing keygen");
        assert_eq!(pk, want_pk);
        assert_canaries_and_zero(&scratch, SCRATCH_DECAPS_SEED_ALIGNED);

        poison(&mut scratch, SCRATCH_DECAPS_SEED_ALIGNED);
        let (ct, ss) =
            xwing_encaps(&want_pk, &eseed, &mut scratch.0[32..32 + SCRATCH_DECAPS_SEED_ALIGNED])
                .expect("xwing encaps");
        assert_eq!(ct, want_ct);
        assert_eq!(ss, want_ss);
        assert_canaries_and_zero(&scratch, SCRATCH_DECAPS_SEED_ALIGNED);

        poison(&mut scratch, SCRATCH_DECAPS_SEED_ALIGNED);
        let dec_ss =
            xwing_decaps(&want_ct, &seed, &mut scratch.0[32..32 + SCRATCH_DECAPS_SEED_ALIGNED])
                .expect("xwing decaps");
        assert_eq!(dec_ss, want_ss);
        assert_canaries_and_zero(&scratch, SCRATCH_DECAPS_SEED_ALIGNED);
    }

    // Read 4 independently computed expected negative-control digests from kats.bin
    let want_bad_ctm = read_exact::<32>(&mut f);
    let want_bad_ctx = read_exact::<32>(&mut f);
    let want_small_ctx = read_exact::<32>(&mut f);
    let want_small_pkx = read_exact::<32>(&mut f);

    // 3. 5/5 IETF X-Wing negative controls (incl. x25519-dalek small-order pkX=[0;32] Encaps!)
    let (seed0, eseed0, pk0, ct0, _) = xw0;

    // (1) bad ctM (1-bit flip -> implicit rejection)
    let mut bad_ctm = ct0;
    bad_ctm[0] ^= 0x01;
    poison(&mut scratch, SCRATCH_DECAPS_SEED_ALIGNED);
    let ss_bad_ctm =
        xwing_decaps(&bad_ctm, &seed0, &mut scratch.0[32..32 + SCRATCH_DECAPS_SEED_ALIGNED])
            .expect("bad ctM must implicitly reject with Ok");
    assert_eq!(ss_bad_ctm, want_bad_ctm);
    assert_canaries_and_zero(&scratch, SCRATCH_DECAPS_SEED_ALIGNED);

    // (2) bad ctX (1-bit flip)
    let mut bad_ctx = ct0;
    bad_ctx[CT_BYTES] ^= 0x80;
    poison(&mut scratch, SCRATCH_DECAPS_SEED_ALIGNED);
    let ss_bad_ctx =
        xwing_decaps(&bad_ctx, &seed0, &mut scratch.0[32..32 + SCRATCH_DECAPS_SEED_ALIGNED])
            .expect("bad ctX decaps");
    assert_eq!(ss_bad_ctx, want_bad_ctx);
    assert_canaries_and_zero(&scratch, SCRATCH_DECAPS_SEED_ALIGNED);

    // (3) small-order ctX = [0; 32] in Decaps
    let mut small_ctx = ct0;
    small_ctx[CT_BYTES..1120].fill(0);
    poison(&mut scratch, SCRATCH_DECAPS_SEED_ALIGNED);
    let ss_small_ctx =
        xwing_decaps(&small_ctx, &seed0, &mut scratch.0[32..32 + SCRATCH_DECAPS_SEED_ALIGNED])
            .expect("small-order ctX decaps");
    assert_eq!(ss_small_ctx, want_small_ctx);
    assert_canaries_and_zero(&scratch, SCRATCH_DECAPS_SEED_ALIGNED);

    // (4) small-order pkX = [0; 32] in Encaps (proves x25519-dalek 3.0.0 follows RFC 7748 / X-Wing)
    let mut small_pkx = pk0;
    small_pkx[EK_BYTES..1216].fill(0);
    poison(&mut scratch, SCRATCH_DECAPS_SEED_ALIGNED);
    let (_, ss_small_pkx) =
        xwing_encaps(&small_pkx, &eseed0, &mut scratch.0[32..32 + SCRATCH_DECAPS_SEED_ALIGNED])
            .expect("small-order pkX encaps");
    assert_eq!(ss_small_pkx, want_small_pkx);
    assert_canaries_and_zero(&scratch, SCRATCH_DECAPS_SEED_ALIGNED);

    // (5) malformed pkM (>= q) in Encaps -> rejected with outputs and scratch zeroized
    let mut bad_pk = pk0;
    bad_pk[0..EK_BYTES].copy_from_slice(&bad_pk_m);
    let mut out_ct = [0xCCu8; CT_BYTES];
    let mut out_ss = [0xCCu8; SS_BYTES];
    poison(&mut scratch, SCRATCH_ENCAPS_ALIGNED);
    let res = hub_pq::mlkem768_encaps_from_seed(
        (&bad_pk[0..EK_BYTES]).try_into().unwrap(),
        (&eseed0[0..32]).try_into().unwrap(),
        &mut out_ct,
        &mut out_ss,
        &mut scratch.0[32..32 + SCRATCH_ENCAPS_ALIGNED],
    );
    assert_eq!(res, Err(PqError::InvalidPublicKey));
    assert!(out_ct.iter().all(|&b| b == 0), "ct not zeroized on invalid pkM");
    assert!(out_ss.iter().all(|&b| b == 0), "ss not zeroized on invalid pkM");
    assert_canaries_and_zero(&scratch, SCRATCH_ENCAPS_ALIGNED);

    // 4. Rust-layer short/empty scratch (17,919 B & &mut []), empty FIPS-202 slices, and 32/32 unaligned
    poison(&mut scratch, 17_919);
    assert_eq!(
        xwing_decaps(&ct0, &seed0, &mut scratch.0[32..32 + 17_919]),
        Err(PqError::ScratchTooSmall)
    );
    assert_canaries_and_zero(&scratch, 17_919);
    let mut empty_ss = [0xCCu8; SS_BYTES];
    assert_eq!(
        hub_pq::mlkem768_decaps_from_seed(
            (&ct0[0..CT_BYTES]).try_into().unwrap(),
            &[0u8; 64],
            &mut empty_ss,
            &mut [],
        ),
        Err(PqError::ScratchTooSmall)
    );
    assert_eq!(empty_ss, [0u8; SS_BYTES], "empty scratch did not wipe ss");
    let mut sha3_empty = [0u8; 32];
    hub_pq::sha3_256(&[], &mut sha3_empty).expect("empty sha3_256");
    assert_eq!(sha3_empty[0..4], [0xa7, 0xff, 0xc6, 0xf8]);
    hub_pq::shake256(&[], &mut []).expect("empty shake256");

    let mut zero_probe = [0xAAu8; 64];
    hub_pq::zeroize(&mut zero_probe);
    assert_eq!(zero_probe, [0u8; 64], "rust_zeroize: hub_pq::zeroize did not wipe buffer");

    for off in 0..32usize {
        scratch.0[0..32 + off].fill(0x5A);
        scratch.0[32 + off..32 + off + SCRATCH_MIN_RAW].fill(0xA5);
        scratch.0[32 + off + SCRATCH_MIN_RAW..64 + off + SCRATCH_MIN_RAW].fill(0x5A);
        let ss = xwing_decaps(&ct0, &seed0, &mut scratch.0[32 + off..32 + off + SCRATCH_MIN_RAW])
            .expect("unaligned xwing decaps");
        assert_eq!(ss, xw0.4);
        assert!(
            scratch.0[0..32 + off].iter().all(|&b| b == 0x5A),
            "unaligned leading canary corrupted"
        );
        assert!(
            scratch.0[32 + off..32 + off + SCRATCH_MIN_RAW].iter().all(|&b| b == 0),
            "unaligned scratch not wiped"
        );
        assert!(
            scratch.0[32 + off + SCRATCH_MIN_RAW..64 + off + SCRATCH_MIN_RAW]
                .iter()
                .all(|&b| b == 0x5A),
            "unaligned trailing canary corrupted"
        );
    }

    println!("PASS Rust hub_pq + x25519-dalek 3.0.0: 80/80 ACVP + 3/3 X-Wing + 5/5 neg + 32/32 unalign + canaries");
}
