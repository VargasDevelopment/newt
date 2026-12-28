/* SPDX-License-Identifier: MIT
 * Host ASan+UBSan verification harness for rust/salamander/board/native/pq/nb_pq_mlkem.c.
 * Reads flat binary KATs prepared by tools/hub-pq-controls.py from tests/fixtures/pq/. */
#include "nb_pq_mlkem.h"

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static const char *g_case = "init";

static void need(int cond, const char *msg) {
    if (!cond) {
        fprintf(stderr, "FAIL %s: %s\n", g_case, msg);
        exit(1);
    }
}

static void read_exact(FILE *f, void *buf, size_t n) {
    need(fread(buf, 1u, n, f) == n, "truncated KAT file");
}

static uint32_t read_u32_le(FILE *f) {
    uint8_t b[4];
    read_exact(f, b, 4u);
    return (uint32_t)b[0] | ((uint32_t)b[1] << 8) |
           ((uint32_t)b[2] << 16) | ((uint32_t)b[3] << 24);
}

static void check_canaries(const uint8_t *buf, size_t len) {
    for (size_t i = 0u; i < 32u; ++i) {
        need(buf[i] == 0x5Au, "leading guard canary corrupted");
        need(buf[32u + len + i] == 0x5Au, "trailing guard canary corrupted");
    }
}

static void poison_with_canaries(uint8_t *buf, size_t len) {
    memset(buf, 0x5Au, 32u);
    memset(buf + 32u, 0xA5u, len);
    memset(buf + 32u + len, 0x5Au, 32u);
}

static void verify_oom_cleanup(const uint8_t *guarded, const uint8_t *scratch, size_t slen,
                               const void *out1, size_t n1, const void *out2, size_t n2) {
    nb_mlk_arena_t st = nb_pq_test_last_arena();
    need(st.pos == 0u && st.in_flight == 0u && st.lifo_faults == 0u, "OOM leaked arena");
    if (out1 && n1) need(nb_pq_verify_all_zero(out1, n1) == 1, "OOM did not wipe output1");
    if (out2 && n2) need(nb_pq_verify_all_zero(out2, n2) == 1, "OOM did not wipe output2");
    need(nb_pq_verify_all_zero(scratch, slen) == 1, "OOM did not wipe scratch");
    check_canaries(guarded, slen);
}

int main(int argc, char **argv) {
    need(argc == 2, "usage: hub-pq-controls <kats.bin>");
    FILE *f = fopen(argv[1], "rb");
    need(f != NULL, "cannot open KAT file");

    uint8_t magic[8];
    read_exact(f, magic, 8u);
    need(memcmp(magic, "NBKAT001", 8u) == 0, "bad KAT magic");
    uint32_t kg_n = read_u32_le(f);
    uint32_t enc_n = read_u32_le(f);
    uint32_t dec_n = read_u32_le(f);
    uint32_t pk_n = read_u32_le(f);
    uint32_t sk_n = read_u32_le(f);
    uint32_t xw_n = read_u32_le(f);
    need(kg_n == 25u && enc_n == 25u && dec_n == 10u &&
         pk_n == 10u && sk_n == 10u && xw_n == 3u, "unexpected KAT counts");

    /* Buffer layout: 32 B leading canary | scratch up to 24576 B | 32 B trailing canary. */
    _Alignas(32) uint8_t guarded[32u + 24576u + 32u];
    uint8_t *scratch = guarded + 32u;

    /* Save vector 0 inputs for invariant & OOM stress tests below. */
    uint8_t kg0_coins[64], kg0_ek[1184], kg0_dk[2400];
    uint8_t enc0_ek[1184], enc0_m[32], enc0_c[1088], enc0_k[32];
    uint8_t dec0_dk[2400], dec0_c[1088], dec0_k[32];
    uint8_t bad_pk_ek[1184], bad_sk_dk[2400];
    int have_bad_pk = 0, have_bad_sk = 0;

    /* 1. 25/25 NIST ACVP ML-KEM-768 KeyGen KATs (both keypair_from_seed and ek_from_seed) */
    g_case = "acvp_keygen";
    for (uint32_t i = 0u; i < kg_n; ++i) {
        uint8_t coins[64], want_ek[1184], want_dk[2400], ek[1184], dk[2400];
        read_exact(f, coins, 64u);
        read_exact(f, want_ek, 1184u);
        read_exact(f, want_dk, 2400u);
        if (i == 0u) {
            memcpy(kg0_coins, coins, 64u);
            memcpy(kg0_ek, want_ek, 1184u);
            memcpy(kg0_dk, want_dk, 2400u);
        }
        poison_with_canaries(guarded, NB_MLKEM768_SCRATCH_KEYGEN_ALIGNED);
        need(nb_mlkem768_keypair_from_seed(ek, dk, coins, scratch,
                                           NB_MLKEM768_SCRATCH_KEYGEN_ALIGNED) == NB_PQ_OK,
             "keypair_from_seed failed");
        need(memcmp(ek, want_ek, 1184u) == 0 && memcmp(dk, want_dk, 2400u) == 0,
             "keypair_from_seed output mismatch");
        need(nb_pq_verify_all_zero(scratch, NB_MLKEM768_SCRATCH_KEYGEN_ALIGNED) == 1,
             "keypair_from_seed scratch not wiped");
        check_canaries(guarded, NB_MLKEM768_SCRATCH_KEYGEN_ALIGNED);

        memset(ek, 0xCC, sizeof(ek));
        poison_with_canaries(guarded, NB_MLKEM768_SCRATCH_EK_ALIGNED);
        need(nb_mlkem768_ek_from_seed(ek, coins, scratch,
                                      NB_MLKEM768_SCRATCH_EK_ALIGNED) == NB_PQ_OK,
             "ek_from_seed failed");
        need(memcmp(ek, want_ek, 1184u) == 0, "ek_from_seed output mismatch");
        need(nb_pq_verify_all_zero(scratch, NB_MLKEM768_SCRATCH_EK_ALIGNED) == 1,
             "ek_from_seed scratch not wiped");
        check_canaries(guarded, NB_MLKEM768_SCRATCH_EK_ALIGNED);
    }

    /* 2. 25/25 NIST ACVP ML-KEM-768 Encaps KATs */
    g_case = "acvp_encap";
    for (uint32_t i = 0u; i < enc_n; ++i) {
        uint8_t ek[1184], m[32], want_c[1088], want_k[32], ct[1088], ss[32];
        read_exact(f, ek, 1184u);
        read_exact(f, m, 32u);
        read_exact(f, want_c, 1088u);
        read_exact(f, want_k, 32u);
        if (i == 0u) {
            memcpy(enc0_ek, ek, 1184u);
            memcpy(enc0_m, m, 32u);
            memcpy(enc0_c, want_c, 1088u);
            memcpy(enc0_k, want_k, 32u);
        }
        poison_with_canaries(guarded, NB_MLKEM768_SCRATCH_ENCAPS_ALIGNED);
        need(nb_mlkem768_encaps_from_seed(ct, ss, ek, m, scratch,
                                          NB_MLKEM768_SCRATCH_ENCAPS_ALIGNED) == NB_PQ_OK,
             "encaps_from_seed failed");
        need(memcmp(ct, want_c, 1088u) == 0 && memcmp(ss, want_k, 32u) == 0,
             "encaps_from_seed output mismatch");
        need(nb_pq_verify_all_zero(scratch, NB_MLKEM768_SCRATCH_ENCAPS_ALIGNED) == 1,
             "encaps_from_seed scratch not wiped");
        check_canaries(guarded, NB_MLKEM768_SCRATCH_ENCAPS_ALIGNED);
    }

    /* 3. 10/10 NIST ACVP ML-KEM-768 Decaps KATs (5 valid + 5 corrupted-ct implicit rejection) */
    g_case = "acvp_decap";
    for (uint32_t i = 0u; i < dec_n; ++i) {
        uint8_t dk[2400], c[1088], want_k[32], ss[32];
        read_exact(f, dk, 2400u);
        read_exact(f, c, 1088u);
        read_exact(f, want_k, 32u);
        if (i == 0u) {
            memcpy(dec0_dk, dk, 2400u);
            memcpy(dec0_c, c, 1088u);
            memcpy(dec0_k, want_k, 32u);
        }
        poison_with_canaries(guarded, NB_MLKEM768_SCRATCH_DECAPS_ALIGNED);
        need(nb_mlkem768_decaps(ss, c, dk, scratch,
                                NB_MLKEM768_SCRATCH_DECAPS_ALIGNED) == NB_PQ_OK,
             "decaps failed");
        need(memcmp(ss, want_k, 32u) == 0, "decaps output mismatch");
        need(nb_pq_verify_all_zero(scratch, NB_MLKEM768_SCRATCH_DECAPS_ALIGNED) == 1,
             "decaps scratch not wiped");
        check_canaries(guarded, NB_MLKEM768_SCRATCH_DECAPS_ALIGNED);
    }

    /* 4. 10/10 NIST ACVP ML-KEM-768 encapsulationKeyCheck KATs */
    g_case = "acvp_check_pk";
    for (uint32_t i = 0u; i < pk_n; ++i) {
        uint8_t ek[1184], valid = 0u;
        read_exact(f, ek, 1184u);
        read_exact(f, &valid, 1u);
        if (!valid && !have_bad_pk) {
            memcpy(bad_pk_ek, ek, 1184u);
            have_bad_pk = 1;
        }
        poison_with_canaries(guarded, NB_MLKEM768_SCRATCH_CHECK_PK_ALIGNED);
        int rc = nb_mlkem768_check_pk(ek, scratch, NB_MLKEM768_SCRATCH_CHECK_PK_ALIGNED);
        need((rc == NB_PQ_OK) == (valid != 0u), "check_pk verdict mismatch");
        if (!valid) {
            need(rc == NB_PQ_ERR_INVALID_PK, "invalid pk must return NB_PQ_ERR_INVALID_PK");
        }
        need(nb_pq_verify_all_zero(scratch, NB_MLKEM768_SCRATCH_CHECK_PK_ALIGNED) == 1,
             "check_pk scratch not wiped");
        check_canaries(guarded, NB_MLKEM768_SCRATCH_CHECK_PK_ALIGNED);
    }
    need(have_bad_pk, "missing invalid pk vector");

    /* 5. 10/10 NIST ACVP ML-KEM-768 decapsulationKeyCheck KATs */
    g_case = "acvp_check_sk";
    for (uint32_t i = 0u; i < sk_n; ++i) {
        uint8_t dk[2400], valid = 0u;
        read_exact(f, dk, 2400u);
        read_exact(f, &valid, 1u);
        if (!valid && !have_bad_sk) {
            memcpy(bad_sk_dk, dk, 2400u);
            have_bad_sk = 1;
        }
        poison_with_canaries(guarded, NB_MLKEM768_SCRATCH_CHECK_SK_ALIGNED);
        int rc = nb_mlkem768_check_sk(dk, scratch, NB_MLKEM768_SCRATCH_CHECK_SK_ALIGNED);
        need((rc == NB_PQ_OK) == (valid != 0u), "check_sk verdict mismatch");
        if (!valid) {
            need(rc == NB_PQ_ERR_INVALID_SK, "invalid sk must return NB_PQ_ERR_INVALID_SK");
        }
        need(nb_pq_verify_all_zero(scratch, NB_MLKEM768_SCRATCH_CHECK_SK_ALIGNED) == 1,
             "check_sk scratch not wiped");
        check_canaries(guarded, NB_MLKEM768_SCRATCH_CHECK_SK_ALIGNED);
    }
    need(have_bad_sk, "missing invalid sk vector");

    /* 6. Seed-expanded Decaps + 17,920 B exact scratch + canaries + implicit rejection */
    g_case = "decaps_seed_wipe";
    uint8_t rt_ct[1088], rt_ss[32], rt_dec[32], bad_ct[1088], rej_ss[32], want_rej[32];
    uint8_t z_ct[32u + 1088u];
    poison_with_canaries(guarded, NB_MLKEM768_SCRATCH_ENCAPS_ALIGNED);
    need(nb_mlkem768_encaps_from_seed(rt_ct, rt_ss, kg0_ek, enc0_m, scratch,
                                      NB_MLKEM768_SCRATCH_ENCAPS_ALIGNED) == NB_PQ_OK,
         "encaps to kg0_ek failed");
    poison_with_canaries(guarded, NB_MLKEM768_SCRATCH_DECAPS_SEED_ALIGNED);
    need(nb_mlkem768_decaps_from_seed(rt_dec, rt_ct, kg0_coins, scratch,
                                      NB_MLKEM768_SCRATCH_DECAPS_SEED_ALIGNED) == NB_PQ_OK,
         "decaps_from_seed exact 17,920 B failed");
    need(memcmp(rt_dec, rt_ss, 32u) == 0, "decaps_from_seed roundtrip mismatch");
    need(nb_pq_verify_all_zero(scratch, NB_MLKEM768_SCRATCH_DECAPS_SEED_ALIGNED) == 1,
         "decaps_from_seed 17,920 B scratch not wiped");
    check_canaries(guarded, NB_MLKEM768_SCRATCH_DECAPS_SEED_ALIGNED);

    /* Corrupted ciphertext implicit rejection matches FIPS 203 J(z || c) = SHAKE256(z || c, 32) */
    memcpy(bad_ct, rt_ct, 1088u);
    bad_ct[0] ^= 0x01u;
    memcpy(z_ct, kg0_coins + 32u, 32u);
    memcpy(z_ct + 32u, bad_ct, 1088u);
    need(nb_fips202_shake256(want_rej, 32u, z_ct, sizeof(z_ct)) == NB_PQ_OK, "shake256 failed");
    poison_with_canaries(guarded, NB_MLKEM768_SCRATCH_DECAPS_SEED_ALIGNED);
    need(nb_mlkem768_decaps_from_seed(rej_ss, bad_ct, kg0_coins, scratch,
                                      NB_MLKEM768_SCRATCH_DECAPS_SEED_ALIGNED) == NB_PQ_OK,
         "implicit rejection decaps_from_seed failed");
    need(memcmp(rej_ss, want_rej, 32u) == 0, "implicit rejection J(z||c) mismatch");
    need(nb_pq_verify_all_zero(scratch, NB_MLKEM768_SCRATCH_DECAPS_SEED_ALIGNED) == 1,
         "implicit rejection scratch not wiped");
    check_canaries(guarded, NB_MLKEM768_SCRATCH_DECAPS_SEED_ALIGNED);

    /* 7. Malformed pkM rejected by encaps_from_seed with outputs & scratch zeroized */
    g_case = "encaps_bad_pk";
    uint8_t bad_out_ct[1088], bad_out_ss[32];
    memset(bad_out_ct, 0xCC, sizeof(bad_out_ct));
    memset(bad_out_ss, 0xCC, sizeof(bad_out_ss));
    poison_with_canaries(guarded, NB_MLKEM768_SCRATCH_ENCAPS_ALIGNED);
    need(nb_mlkem768_encaps_from_seed(bad_out_ct, bad_out_ss, bad_pk_ek, enc0_m, scratch,
                                      NB_MLKEM768_SCRATCH_ENCAPS_ALIGNED) == NB_PQ_ERR_INVALID_PK,
         "malformed pkM not rejected");
    need(nb_pq_verify_all_zero(bad_out_ct, 1088u) == 1 &&
             nb_pq_verify_all_zero(bad_out_ss, 32u) == 1,
         "malformed pkM did not wipe outputs");
    need(nb_pq_verify_all_zero(scratch, NB_MLKEM768_SCRATCH_ENCAPS_ALIGNED) == 1,
         "malformed pkM did not wipe scratch");
    check_canaries(guarded, NB_MLKEM768_SCRATCH_ENCAPS_ALIGNED);

    /* 7b. Malformed dk rejected by decaps with ss & scratch zeroized */
    g_case = "decaps_bad_sk";
    memset(bad_out_ss, 0xCC, sizeof(bad_out_ss));
    poison_with_canaries(guarded, NB_MLKEM768_SCRATCH_DECAPS_ALIGNED);
    need(nb_mlkem768_decaps(bad_out_ss, dec0_c, bad_sk_dk, scratch,
                            NB_MLKEM768_SCRATCH_DECAPS_ALIGNED) == NB_PQ_ERR_INVALID_SK,
         "malformed dk not rejected by decaps");
    need(nb_pq_verify_all_zero(bad_out_ss, 32u) == 1, "malformed dk did not wipe ss");
    need(nb_pq_verify_all_zero(scratch, NB_MLKEM768_SCRATCH_DECAPS_ALIGNED) == 1,
         "malformed dk did not wipe scratch");
    check_canaries(guarded, NB_MLKEM768_SCRATCH_DECAPS_ALIGNED);

    /* 8. Short scratch (17,919 B & 0 B) rejected fail-fast with outputs & full scratch wiped */
    g_case = "short_scratch";
    memset(rt_dec, 0xCC, sizeof(rt_dec));
    poison_with_canaries(guarded, 17919u);
    need(nb_pq_test_last_arena().oom_count == 0u, "unexpected prior oom_count");
    need(nb_mlkem768_decaps_from_seed(rt_dec, rt_ct, kg0_coins, scratch, 17919u) == NB_PQ_ERR_OOM,
         "17,919 B scratch was not rejected");
    need(nb_pq_test_last_arena().oom_count == 0u,
         "17,919 B reached mlkem allocator instead of fail-fast align_scratch");
    need(nb_pq_verify_all_zero(rt_dec, 32u) == 1, "short scratch did not wipe output");
    need(nb_pq_verify_all_zero(scratch, 17919u) == 1, "short scratch did not wipe scratch");
    check_canaries(guarded, 17919u);

    memset(rt_dec, 0xCC, sizeof(rt_dec));
    need(nb_mlkem768_decaps_from_seed(rt_dec, rt_ct, kg0_coins, scratch, 0u) == NB_PQ_ERR_OOM,
         "0 B scratch was not rejected");
    need(nb_pq_verify_all_zero(rt_dec, 32u) == 1, "0 B scratch did not wipe output");

    /* 9. 32/32 unaligned offsets inside 17,951 B raw scratch */
    g_case = "unalign";
    for (size_t off = 0u; off < 32u; ++off) {
        uint8_t *raw = scratch + off;
        memset(guarded, 0x5Au, 32u + off);
        memset(raw, 0xA5u, NB_MLKEM768_SCRATCH_DECAPS_SEED_RAW);
        memset(raw + NB_MLKEM768_SCRATCH_DECAPS_SEED_RAW, 0x5Au, 32u);
        need(nb_mlkem768_decaps_from_seed(rt_dec, rt_ct, kg0_coins, raw,
                                          NB_MLKEM768_SCRATCH_DECAPS_SEED_RAW) == NB_PQ_OK,
             "unaligned 17,951 B decaps_from_seed failed");
        need(memcmp(rt_dec, rt_ss, 32u) == 0, "unaligned decaps_from_seed mismatch");
        need(nb_pq_verify_all_zero(raw, NB_MLKEM768_SCRATCH_DECAPS_SEED_RAW) == 1,
             "unaligned 17,951 B scratch not fully wiped");
        for (size_t j = 0u; j < 32u + off; ++j) {
            need(guarded[j] == 0x5Au, "unaligned leading guard canary corrupted");
        }
        for (size_t j = 0u; j < 32u; ++j) {
            need(raw[NB_MLKEM768_SCRATCH_DECAPS_SEED_RAW + j] == 0x5Au,
                 "unaligned trailing guard canary corrupted");
        }
    }

    /* 10. Aliasing & null argument checks (must not corrupt caller inputs) */
    g_case = "alias";
    uint8_t saved_ct[1088];
    memcpy(saved_ct, rt_ct, 1088u);
    need(nb_mlkem768_decaps_from_seed(NULL, rt_ct, kg0_coins, scratch, 17920u) == NB_PQ_ERR_ARGS,
         "NULL ss accepted");
    need(nb_mlkem768_decaps_from_seed(rt_dec, rt_ct, kg0_coins, NULL, 17920u) == NB_PQ_ERR_ARGS,
         "NULL scratch accepted");
    need(nb_mlkem768_decaps_from_seed(scratch, rt_ct, kg0_coins, scratch, 17920u) == NB_PQ_ERR_ALIAS,
         "ss/scratch overlap accepted");
    need(nb_mlkem768_decaps_from_seed(rt_dec, scratch, kg0_coins, scratch, 17920u) == NB_PQ_ERR_ALIAS,
         "ct/scratch overlap accepted");
    need(nb_mlkem768_decaps_from_seed(rt_dec, rt_ct, scratch, scratch, 17920u) == NB_PQ_ERR_ALIAS,
         "coins/scratch overlap accepted");
    need(nb_mlkem768_decaps_from_seed(rt_ct, rt_ct, kg0_coins, scratch, 17920u) == NB_PQ_ERR_ALIAS,
         "ss/ct overlap accepted");
    need(memcmp(rt_ct, saved_ct, 1088u) == 0, "alias error corrupted caller ct");
    need(nb_fips202_shake256(rt_dec, 32u, rt_dec, 32u) == NB_PQ_ERR_ALIAS,
         "shake256 alias accepted");
    need(nb_fips202_sha3_256(rt_dec, rt_dec, 32u) == NB_PQ_ERR_ALIAS,
         "sha3_256 alias accepted");
    /* Empty-input FIPS-202 KATs: SHA3-256("") = a7ffc6f8bf1ed76651c14756a061d662f580ff4de43b49fa82d80a4b80f8434a */
    static const uint8_t WANT_SHA3_EMPTY[32] = {
        0xa7,0xff,0xc6,0xf8,0xbf,0x1e,0xd7,0x66,0x51,0xc1,0x47,0x56,0xa0,0x61,0xd6,0x62,
        0xf5,0x80,0xff,0x4d,0xe4,0x3b,0x49,0xfa,0x82,0xd8,0x0a,0x4b,0x80,0xf8,0x43,0x4a,
    };
    need(nb_fips202_sha3_256(rt_dec, NULL, 0u) == NB_PQ_OK &&
         memcmp(rt_dec, WANT_SHA3_EMPTY, 32u) == 0, "SHA3-256 empty failed");
    need(nb_fips202_shake256(NULL, 0u, NULL, 0u) == NB_PQ_OK, "SHAKE256 zero-len failed");
    need(nb_fips202_shake256(rt_dec, 32u, rt_ct, (SIZE_MAX >> 12) + 1u) == NB_PQ_ERR_ARGS,
         "SHAKE256 oversize inlen accepted");
    need(nb_fips202_sha3_256(rt_dec, rt_ct, (SIZE_MAX >> 12) + 1u) == NB_PQ_ERR_ARGS,
         "SHA3-256 oversize inlen accepted");

    /* 11. Dirty arena rejected with NB_PQ_ERR_LIFO */
    g_case = "dirty_arena";
    nb_mlk_arena_t arena;
    need(nb_mlk_arena_init(&arena, scratch, 14336u) == NB_PQ_OK, "arena init failed");
    arena.pos = 32u;
    need(nb_mlkem768_dec_arena(rt_dec, dec0_c, dec0_dk, &arena) == NB_PQ_ERR_LIFO,
         "dirty pos arena accepted");
    need(nb_mlk_arena_init(&arena, scratch, 14336u) == NB_PQ_OK, "arena re-init failed");
    arena.in_flight = 1u;
    need(nb_mlkem768_dec_arena(rt_dec, dec0_c, dec0_dk, &arena) == NB_PQ_ERR_LIFO,
         "dirty in_flight arena accepted");
    need(nb_mlk_arena_init(&arena, scratch, 14336u) == NB_PQ_OK, "arena re-init failed");
    arena.lifo_faults = 1u;
    need(nb_mlkem768_dec_arena(rt_dec, dec0_c, dec0_dk, &arena) == NB_PQ_ERR_LIFO,
         "dirty lifo_faults arena accepted");
    need(nb_mlk_arena_init(&arena, scratch, 14336u) == NB_PQ_OK, "arena re-init failed");
    arena.buf = scratch + 1u;
    need(nb_mlkem768_dec_arena(rt_dec, dec0_c, dec0_dk, &arena) == NB_PQ_ERR_LIFO,
         "unaligned arena buf accepted");
    poison_with_canaries(guarded, NB_MLKEM768_ARENA_DECAPS_BYTES - 32u);
    need(nb_mlk_arena_init(&arena, scratch, NB_MLKEM768_ARENA_DECAPS_BYTES - 32u) == NB_PQ_OK,
         "undersized arena init failed");
    need(nb_mlkem768_dec_arena(rt_dec, dec0_c, dec0_dk, &arena) == NB_PQ_ERR_OOM,
         "undersized arena accepted");
    check_canaries(guarded, NB_MLKEM768_ARENA_DECAPS_BYTES - 32u);

    /* 12. Exhaustive OOM fault injection across ALL 7 ML-KEM-768 entrypoints */
    g_case = "oom_output_wipe";
    uint8_t ek_tmp[1184], dk_tmp[2400];
    nb_pq_test_set_fail_on_alloc(0u);
    need(nb_mlkem768_keypair_from_seed(ek_tmp, dk_tmp, kg0_coins, scratch,
                                       NB_MLKEM768_SCRATCH_KEYGEN_ALIGNED) == NB_PQ_OK, "kg count");
    uint32_t kg_allocs = nb_pq_test_last_arena().alloc_count;
    need(kg_allocs > 0u, "zero kg allocs");
    for (uint32_t k = 1u; k <= kg_allocs; ++k) {
        memset(ek_tmp, 0xCC, sizeof(ek_tmp));
        memset(dk_tmp, 0xCC, sizeof(dk_tmp));
        poison_with_canaries(guarded, NB_MLKEM768_SCRATCH_KEYGEN_ALIGNED);
        nb_pq_test_set_fail_on_alloc(k);
        need(nb_mlkem768_keypair_from_seed(ek_tmp, dk_tmp, kg0_coins, scratch,
                                           NB_MLKEM768_SCRATCH_KEYGEN_ALIGNED) == NB_PQ_ERR_OOM, "kg OOM");
        verify_oom_cleanup(guarded, scratch, NB_MLKEM768_SCRATCH_KEYGEN_ALIGNED, ek_tmp, 1184u, dk_tmp, 2400u);
    }

    nb_pq_test_set_fail_on_alloc(0u);
    need(nb_mlkem768_ek_from_seed(ek_tmp, kg0_coins, scratch, NB_MLKEM768_SCRATCH_EK_ALIGNED) == NB_PQ_OK, "ek count");
    uint32_t ek_allocs = nb_pq_test_last_arena().alloc_count;
    for (uint32_t k = 1u; k <= ek_allocs; ++k) {
        memset(ek_tmp, 0xCC, sizeof(ek_tmp));
        poison_with_canaries(guarded, NB_MLKEM768_SCRATCH_EK_ALIGNED);
        nb_pq_test_set_fail_on_alloc(k);
        need(nb_mlkem768_ek_from_seed(ek_tmp, kg0_coins, scratch, NB_MLKEM768_SCRATCH_EK_ALIGNED) == NB_PQ_ERR_OOM, "ek OOM");
        verify_oom_cleanup(guarded, scratch, NB_MLKEM768_SCRATCH_EK_ALIGNED, ek_tmp, 1184u, NULL, 0u);
    }

    nb_pq_test_set_fail_on_alloc(0u);
    need(nb_mlkem768_encaps_from_seed(rt_ct, rt_ss, enc0_ek, enc0_m, scratch,
                                      NB_MLKEM768_SCRATCH_ENCAPS_ALIGNED) == NB_PQ_OK, "enc count");
    uint32_t enc_allocs = nb_pq_test_last_arena().alloc_count;
    for (uint32_t k = 1u; k <= enc_allocs; ++k) {
        memset(rt_ct, 0xCC, sizeof(rt_ct));
        memset(rt_ss, 0xCC, sizeof(rt_ss));
        poison_with_canaries(guarded, NB_MLKEM768_SCRATCH_ENCAPS_ALIGNED);
        nb_pq_test_set_fail_on_alloc(k);
        need(nb_mlkem768_encaps_from_seed(rt_ct, rt_ss, enc0_ek, enc0_m, scratch,
                                          NB_MLKEM768_SCRATCH_ENCAPS_ALIGNED) == NB_PQ_ERR_OOM, "enc OOM");
        verify_oom_cleanup(guarded, scratch, NB_MLKEM768_SCRATCH_ENCAPS_ALIGNED, rt_ct, 1088u, rt_ss, 32u);
    }

    nb_pq_test_set_fail_on_alloc(0u);
    need(nb_mlkem768_decaps_from_seed(rt_dec, dec0_c, kg0_coins, scratch,
                                      NB_MLKEM768_SCRATCH_DECAPS_SEED_ALIGNED) == NB_PQ_OK, "dec_seed count");
    uint32_t dec_seed_allocs = nb_pq_test_last_arena().alloc_count;
    for (uint32_t k = 1u; k <= dec_seed_allocs; ++k) {
        memset(rt_dec, 0xCC, sizeof(rt_dec));
        poison_with_canaries(guarded, NB_MLKEM768_SCRATCH_DECAPS_SEED_ALIGNED);
        nb_pq_test_set_fail_on_alloc(k);
        need(nb_mlkem768_decaps_from_seed(rt_dec, dec0_c, kg0_coins, scratch,
                                          NB_MLKEM768_SCRATCH_DECAPS_SEED_ALIGNED) == NB_PQ_ERR_OOM, "dec_seed OOM");
        verify_oom_cleanup(guarded, scratch, NB_MLKEM768_SCRATCH_DECAPS_SEED_ALIGNED, rt_dec, 32u, NULL, 0u);
    }

    nb_pq_test_set_fail_on_alloc(0u);
    need(nb_mlkem768_decaps(rt_dec, dec0_c, dec0_dk, scratch, NB_MLKEM768_SCRATCH_DECAPS_ALIGNED) == NB_PQ_OK, "dec count");
    uint32_t dec_allocs = nb_pq_test_last_arena().alloc_count;
    for (uint32_t k = 1u; k <= dec_allocs; ++k) {
        memset(rt_dec, 0xCC, sizeof(rt_dec));
        poison_with_canaries(guarded, NB_MLKEM768_SCRATCH_DECAPS_ALIGNED);
        nb_pq_test_set_fail_on_alloc(k);
        need(nb_mlkem768_decaps(rt_dec, dec0_c, dec0_dk, scratch, NB_MLKEM768_SCRATCH_DECAPS_ALIGNED) == NB_PQ_ERR_OOM, "dec OOM");
        verify_oom_cleanup(guarded, scratch, NB_MLKEM768_SCRATCH_DECAPS_ALIGNED, rt_dec, 32u, NULL, 0u);
    }

    nb_pq_test_set_fail_on_alloc(0u);
    need(nb_mlkem768_check_pk(enc0_ek, scratch, NB_MLKEM768_SCRATCH_CHECK_PK_ALIGNED) == NB_PQ_OK, "pk count");
    uint32_t pk_allocs = nb_pq_test_last_arena().alloc_count;
    for (uint32_t k = 1u; k <= pk_allocs; ++k) {
        poison_with_canaries(guarded, NB_MLKEM768_SCRATCH_CHECK_PK_ALIGNED);
        nb_pq_test_set_fail_on_alloc(k);
        need(nb_mlkem768_check_pk(enc0_ek, scratch, NB_MLKEM768_SCRATCH_CHECK_PK_ALIGNED) == NB_PQ_ERR_OOM, "pk OOM");
        verify_oom_cleanup(guarded, scratch, NB_MLKEM768_SCRATCH_CHECK_PK_ALIGNED, NULL, 0u, NULL, 0u);
    }

    nb_pq_test_set_fail_on_alloc(0u);
    need(nb_mlkem768_check_sk(dec0_dk, scratch, NB_MLKEM768_SCRATCH_CHECK_SK_ALIGNED) == NB_PQ_OK, "sk count");
    uint32_t sk_allocs = nb_pq_test_last_arena().alloc_count;
    for (uint32_t k = 1u; k <= sk_allocs; ++k) {
        poison_with_canaries(guarded, NB_MLKEM768_SCRATCH_CHECK_SK_ALIGNED);
        nb_pq_test_set_fail_on_alloc(k);
        need(nb_mlkem768_check_sk(dec0_dk, scratch, NB_MLKEM768_SCRATCH_CHECK_SK_ALIGNED) == NB_PQ_ERR_OOM, "sk OOM");
        verify_oom_cleanup(guarded, scratch, NB_MLKEM768_SCRATCH_CHECK_SK_ALIGNED, NULL, 0u, NULL, 0u);
    }
    nb_pq_test_set_fail_on_alloc(0u);

    fclose(f);
    printf("PASS C ASan+UBSan: 80/80 ACVP + OOM(7 ops:%u,%u,%u,%u,%u,%u,%u) + 32/32 unalign + canaries + alias + dirty-arena\n",
           kg_allocs, ek_allocs, enc_allocs, dec_seed_allocs, dec_allocs, pk_allocs, sk_allocs);
    return 0;
}
