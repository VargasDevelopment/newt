/* SPDX-License-Identifier: MIT */
#ifndef NEWT_NB_PQ_MLKEM_H
#define NEWT_NB_PQ_MLKEM_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* FIPS 203 ML-KEM-768 byte sizes. */
#define NB_MLKEM768_EK_BYTES 1184u
#define NB_MLKEM768_DK_BYTES 2400u
#define NB_MLKEM768_CT_BYTES 1088u
#define NB_MLKEM768_SS_BYTES 32u
#define NB_MLKEM768_KEYGEN_COINS_BYTES 64u
#define NB_MLKEM768_ENCAPS_COINS_BYTES 32u

/* Exact 32-byte-aligned mlkem-native v2.1.0 bump-arena bounds for ML-KEM-768. */
#define NB_MLKEM768_ARENA_ALIGN 32u
#define NB_MLKEM768_ARENA_KEYGEN_BYTES 10176u
#define NB_MLKEM768_ARENA_ENCAPS_BYTES 13248u
#define NB_MLKEM768_ARENA_DECAPS_BYTES 14336u
#define NB_MLKEM768_ARENA_CHECK_PK_BYTES 2688u
#define NB_MLKEM768_ARENA_CHECK_SK_BYTES 32u

/* Exact 32-byte-aligned total caller scratch budgets (all multiples of 32 B).
 * Seed-expanded Decaps places dk (2,400) + ek_tmp (1,184) + decaps arena
 * (14,336) = 17,920 B inside caller scratch; 17,951 B raw guarantees 17,920 B
 * at any input alignment 0..31. */
#define NB_MLKEM768_SCRATCH_KEYGEN_ALIGNED NB_MLKEM768_ARENA_KEYGEN_BYTES
#define NB_MLKEM768_SCRATCH_EK_ALIGNED \
    (NB_MLKEM768_DK_BYTES + NB_MLKEM768_ARENA_KEYGEN_BYTES)
#define NB_MLKEM768_SCRATCH_ENCAPS_ALIGNED NB_MLKEM768_ARENA_ENCAPS_BYTES
#define NB_MLKEM768_SCRATCH_DECAPS_ALIGNED NB_MLKEM768_ARENA_DECAPS_BYTES
#define NB_MLKEM768_SCRATCH_DECAPS_SEED_ALIGNED \
    (NB_MLKEM768_DK_BYTES + NB_MLKEM768_EK_BYTES + NB_MLKEM768_ARENA_DECAPS_BYTES)
#define NB_MLKEM768_SCRATCH_CHECK_PK_ALIGNED NB_MLKEM768_ARENA_CHECK_PK_BYTES
#define NB_MLKEM768_SCRATCH_CHECK_SK_ALIGNED NB_MLKEM768_ARENA_CHECK_SK_BYTES
#define NB_MLKEM768_SCRATCH_DECAPS_SEED_RAW \
    (NB_MLKEM768_SCRATCH_DECAPS_SEED_ALIGNED + (NB_MLKEM768_ARENA_ALIGN - 1u))

/* Error codes mirroring mlkem-native plus arena/argument/aliasing guards. */
#define NB_PQ_OK 0
#define NB_PQ_ERR_FAIL (-1)
#define NB_PQ_ERR_OOM (-2)
#define NB_PQ_ERR_INVALID_PK (-4)
#define NB_PQ_ERR_INVALID_SK (-5)
#define NB_PQ_ERR_ARGS (-10)
#define NB_PQ_ERR_LIFO (-11)
#define NB_PQ_ERR_ALIAS (-12)

/* Strict LIFO, 32-byte-aligned bump allocator over caller-lent scratch RAM. */
typedef struct {
    uint8_t *buf;         /* 32-byte aligned base inside caller scratch. */
    size_t cap;           /* Usable capacity from `buf` in bytes. */
    size_t pos;           /* Current bump cursor (0 when balanced). */
    size_t peak;          /* High-water mark across calls since init. */
    uint32_t in_flight;   /* Outstanding allocations (must be 0 on return). */
    uint32_t alloc_count; /* Total allocations requested. */
    uint32_t free_count;  /* Total non-NULL frees observed. */
    uint32_t oom_count;   /* Allocation refusals (bounds/overflow/injected). */
    uint32_t lifo_faults; /* Non-zero if LIFO or bounds invariant violated. */
#ifdef NB_PQ_HOST_TEST
    uint32_t fail_on_alloc; /* Host-only 1-based OOM injection (0 = off). */
#endif
} nb_mlk_arena_t;

/* Compiler-resistant volatile zeroization with memory barrier. */
void nb_pq_zeroize(void *ptr, size_t len);

/* Narrow FIPS 203 ML-KEM-768 entrypoints over caller-lent scratch RAM.
 * After argument and non-aliasing validation passes, every entrypoint wipes
 * the ENTIRE [scratch, scratch + scratch_len) region via nb_pq_zeroize on
 * every return path (both success and error), and wipes output buffers on any
 * error. On NB_PQ_ERR_ARGS or NB_PQ_ERR_ALIAS, returns immediately without
 * modifying caller buffers. */
int nb_mlkem768_keypair_from_seed(uint8_t ek[NB_MLKEM768_EK_BYTES],
                                  uint8_t dk[NB_MLKEM768_DK_BYTES],
                                  const uint8_t coins[NB_MLKEM768_KEYGEN_COINS_BYTES],
                                  uint8_t *scratch, size_t scratch_len);

int nb_mlkem768_ek_from_seed(uint8_t ek[NB_MLKEM768_EK_BYTES],
                             const uint8_t coins[NB_MLKEM768_KEYGEN_COINS_BYTES],
                             uint8_t *scratch, size_t scratch_len);

int nb_mlkem768_encaps_from_seed(uint8_t ct[NB_MLKEM768_CT_BYTES],
                                 uint8_t ss[NB_MLKEM768_SS_BYTES],
                                 const uint8_t ek[NB_MLKEM768_EK_BYTES],
                                 const uint8_t coins[NB_MLKEM768_ENCAPS_COINS_BYTES],
                                 uint8_t *scratch, size_t scratch_len);

int nb_mlkem768_decaps_from_seed(uint8_t ss[NB_MLKEM768_SS_BYTES],
                                 const uint8_t ct[NB_MLKEM768_CT_BYTES],
                                 const uint8_t coins[NB_MLKEM768_KEYGEN_COINS_BYTES],
                                 uint8_t *scratch, size_t scratch_len);

int nb_mlkem768_decaps(uint8_t ss[NB_MLKEM768_SS_BYTES],
                       const uint8_t ct[NB_MLKEM768_CT_BYTES],
                       const uint8_t dk[NB_MLKEM768_DK_BYTES],
                       uint8_t *scratch, size_t scratch_len);

int nb_mlkem768_check_pk(const uint8_t ek[NB_MLKEM768_EK_BYTES],
                         uint8_t *scratch, size_t scratch_len);

int nb_mlkem768_check_sk(const uint8_t dk[NB_MLKEM768_DK_BYTES],
                         uint8_t *scratch, size_t scratch_len);

/* Narrow FIPS 202 primitives backed by mlkem-native's already-linked serial
 * Keccak-f1600 (zero duplicate SHA-3 code). Input and output MUST NOT alias. */
int nb_fips202_shake256(uint8_t *out, size_t outlen,
                        const uint8_t *in, size_t inlen);

int nb_fips202_sha3_256(uint8_t out[32], const uint8_t *in, size_t inlen);

#ifdef NB_PQ_HOST_TEST
/* Host-only test hooks for exhaustive OOM injection, dirty-arena checks,
 * stack-scrub proof, and wipe verification. Rejected on ESP_PLATFORM. */
int nb_pq_verify_all_zero(const void *ptr, size_t len);
void nb_pq_test_scrub_mlkem(void);
void nb_pq_test_scrub_fips202(void);
int nb_mlk_arena_init(nb_mlk_arena_t *a, uint8_t *raw_buf, size_t raw_cap);
void nb_pq_test_set_fail_on_alloc(uint32_t nth);
nb_mlk_arena_t nb_pq_test_last_arena(void);
int nb_mlkem768_keypair_arena(uint8_t ek[NB_MLKEM768_EK_BYTES],
                              uint8_t dk[NB_MLKEM768_DK_BYTES],
                              const uint8_t coins[NB_MLKEM768_KEYGEN_COINS_BYTES],
                              nb_mlk_arena_t *arena);
int nb_mlkem768_enc_arena(uint8_t ct[NB_MLKEM768_CT_BYTES],
                          uint8_t ss[NB_MLKEM768_SS_BYTES],
                          const uint8_t ek[NB_MLKEM768_EK_BYTES],
                          const uint8_t coins[NB_MLKEM768_ENCAPS_COINS_BYTES],
                          nb_mlk_arena_t *arena);
int nb_mlkem768_dec_arena(uint8_t ss[NB_MLKEM768_SS_BYTES],
                          const uint8_t ct[NB_MLKEM768_CT_BYTES],
                          const uint8_t dk[NB_MLKEM768_DK_BYTES],
                          nb_mlk_arena_t *arena);
int nb_mlkem768_check_pk_arena(const uint8_t ek[NB_MLKEM768_EK_BYTES],
                               nb_mlk_arena_t *arena);
int nb_mlkem768_check_sk_arena(const uint8_t dk[NB_MLKEM768_DK_BYTES],
                               nb_mlk_arena_t *arena);
#endif

#ifdef __cplusplus
}
#endif

#endif /* NEWT_NB_PQ_MLKEM_H */
