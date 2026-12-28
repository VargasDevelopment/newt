/* SPDX-License-Identifier: MIT */
/* Single-CU wrapper around verbatim upstream mlkem-native v2.1.0 (ML-KEM-768).
 * Compiled only into Hub firmware builds (NEWT_HUB_ENABLED) or explicit host
 * test harnesses (NB_PQ_HOST_TEST); Hub-off firmware never compiles this unit. */

#if defined(ESP_PLATFORM) && defined(NB_PQ_HOST_TEST)
#error "NB_PQ_HOST_TEST is host-only"
#endif
#if !defined(NEWT_HUB_ENABLED) && !defined(NB_PQ_HOST_TEST)
#error "nb_pq_mlkem.c requires NEWT_HUB_ENABLED (or NB_PQ_HOST_TEST on host)"
#endif

#include "nb_pq_mlkem.h"

#define MLK_CONFIG_FILE "nb_pq_mlkem_config.h"
#define MLK_CONFIG_MONOBUILD_KEEP_SHARED_HEADERS
#include "mlkem/mlkem_native.c"
#define MLK_CONFIG_CONSTANTS_ONLY
#include "mlkem/mlkem_native.h"
#undef MLK_CONFIG_CONSTANTS_ONLY

_Static_assert(NB_MLKEM768_ARENA_ALIGN == MLK_DEFAULT_ALIGN,
               "arena alignment must match mlkem-native MLK_DEFAULT_ALIGN");
_Static_assert((NB_MLKEM768_DK_BYTES % NB_MLKEM768_ARENA_ALIGN) == 0u &&
               (NB_MLKEM768_EK_BYTES % NB_MLKEM768_ARENA_ALIGN) == 0u,
               "key sizes must preserve 32-byte arena alignment");
_Static_assert(NB_MLKEM768_ARENA_KEYGEN_BYTES == MLK_TOTAL_ALLOC_768_KEYPAIR &&
               NB_MLKEM768_ARENA_ENCAPS_BYTES == MLK_TOTAL_ALLOC_768_ENCAPS &&
               NB_MLKEM768_ARENA_DECAPS_BYTES == MLK_TOTAL_ALLOC_768_DECAPS,
               "arena bounds must match mlkem-native");
_Static_assert(NB_MLKEM768_SCRATCH_DECAPS_SEED_ALIGNED == 17920u &&
               NB_MLKEM768_SCRATCH_DECAPS_SEED_RAW == 17951u,
               "Decaps-from-seed scratch constants must match 17,920 / 17,951 B");
_Static_assert(NB_PQ_ERR_FAIL == MLK_ERR_FAIL &&
               NB_PQ_ERR_OOM == MLK_ERR_OUT_OF_MEMORY &&
               NB_PQ_ERR_INVALID_PK == MLK_ERR_INVALID_PK &&
               NB_PQ_ERR_INVALID_SK == MLK_ERR_INVALID_SK,
               "error codes must stay aligned with mlkem-native");

#ifdef NB_PQ_HOST_TEST
#define NB_PQ_ARENA_LINKAGE
static uint32_t g_test_fail_on_alloc = 0u;
static nb_mlk_arena_t g_test_last_arena;

void nb_pq_test_set_fail_on_alloc(uint32_t nth) { g_test_fail_on_alloc = nth; }
nb_mlk_arena_t nb_pq_test_last_arena(void) { return g_test_last_arena; }
#else
#define NB_PQ_ARENA_LINKAGE static
#endif

#define NB_PQ_MAX_FIPS202_BYTES (SIZE_MAX >> 12)

typedef struct {
    const void *ptr;
    size_t len;
} nb_span_t;

static int span_valid(const void *ptr, size_t len) {
    return ptr != NULL && len <= (size_t)(UINTPTR_MAX - (uintptr_t)ptr);
}

static int spans_valid(const nb_span_t *rw, size_t n_rw,
                       const nb_span_t *ro, size_t n_ro) {
    for (size_t i = 0u; i < n_rw; ++i) {
        if (!span_valid(rw[i].ptr, rw[i].len)) return 0;
    }
    for (size_t i = 0u; i < n_ro; ++i) {
        if (!span_valid(ro[i].ptr, ro[i].len)) return 0;
    }
    return 1;
}

static int ranges_overlap(const void *a, size_t alen, const void *b, size_t blen) {
    if (!a || !b || alen == 0u || blen == 0u) return 0;
    uintptr_t a0 = (uintptr_t)a;
    uintptr_t b0 = (uintptr_t)b;
    return a0 <= b0 ? (size_t)(b0 - a0) < alen : (size_t)(a0 - b0) < blen;
}

/* Reject any overlap between writable buffers or between writable and read-only buffers. */
static int any_writable_overlap(const nb_span_t *rw, size_t n_rw,
                                const nb_span_t *ro, size_t n_ro) {
    for (size_t i = 0u; i < n_rw; ++i) {
        for (size_t j = i + 1u; j < n_rw; ++j) {
            if (ranges_overlap(rw[i].ptr, rw[i].len, rw[j].ptr, rw[j].len)) return 1;
        }
        for (size_t j = 0u; j < n_ro; ++j) {
            if (ranges_overlap(rw[i].ptr, rw[i].len, ro[j].ptr, ro[j].len)) return 1;
        }
    }
    return 0;
}

__attribute__((noinline))
void nb_pq_zeroize(void *ptr, size_t len) {
    if (!ptr || len == 0u) return;
    volatile uint8_t *p = (volatile uint8_t *)ptr;
    while (len--) {
        *p++ = 0u;
    }
    __asm__ __volatile__("" : : "r"(ptr) : "memory");
}

/* Scrub stack bytes left below the caller by secret-bearing inner calls
 * (RV32IMC compiler spills in Keccak-f[1600] [256 B] and ML-KEM inner frames
 * [up to 1,728 B]). Runs after the inner chain unwinds so peak stack stays bounded. */
enum {
    NB_PQ_MLKEM_STACK_SCRUB_WORDS = 464u,   /* 1,856 B >= 1,728 B RV32IMC inner chain */
    NB_PQ_FIPS202_STACK_SCRUB_WORDS = 160u, /* 640 B >= 576 B RV32IMC inner chain */
};

__attribute__((noinline))
static void nb_pq_scrub_stack_mlkem(void) {
    volatile uint32_t below[NB_PQ_MLKEM_STACK_SCRUB_WORDS];
    for (size_t i = 0u; i < NB_PQ_MLKEM_STACK_SCRUB_WORDS; ++i) below[i] = 0u;
    __asm__ __volatile__("" : : "r"(below) : "memory");
}

__attribute__((noinline))
static void nb_pq_scrub_stack_fips202(void) {
    volatile uint32_t below[NB_PQ_FIPS202_STACK_SCRUB_WORDS];
    for (size_t i = 0u; i < NB_PQ_FIPS202_STACK_SCRUB_WORDS; ++i) below[i] = 0u;
    __asm__ __volatile__("" : : "r"(below) : "memory");
}

#ifdef NB_PQ_HOST_TEST
void nb_pq_test_scrub_mlkem(void) { nb_pq_scrub_stack_mlkem(); }
void nb_pq_test_scrub_fips202(void) { nb_pq_scrub_stack_fips202(); }

__attribute__((noinline))
int nb_pq_verify_all_zero(const void *ptr, size_t len) {
    if (!ptr && len != 0u) return 0;
    volatile const uint8_t *p = (volatile const uint8_t *)ptr;
    uint8_t acc = 0u;
    for (size_t i = 0u; i < len; ++i) acc |= p[i];
    return acc == 0u ? 1 : 0;
}
#endif

static int align_scratch(uint8_t *raw, size_t raw_len, size_t min_aligned,
                         uint8_t **out_buf, size_t *out_cap) {
    if (!span_valid(raw, raw_len) || !out_buf || !out_cap) return NB_PQ_ERR_ARGS;
    if (raw_len == 0u) return NB_PQ_ERR_OOM;
    uintptr_t base = (uintptr_t)raw;
    uintptr_t mask = (uintptr_t)(NB_MLKEM768_ARENA_ALIGN - 1u);
    if (base > UINTPTR_MAX - mask) return NB_PQ_ERR_OOM;
    uintptr_t aligned = (base + mask) & ~mask;
    size_t pad = (size_t)(aligned - base);
    if (pad >= raw_len || (raw_len - pad) < min_aligned) return NB_PQ_ERR_OOM;
    *out_buf = raw + pad;
    *out_cap = raw_len - pad;
    return NB_PQ_OK;
}

NB_PQ_ARENA_LINKAGE int nb_mlk_arena_init(nb_mlk_arena_t *a, uint8_t *raw_buf, size_t raw_cap) {
    if (!a) {
        return NB_PQ_ERR_ARGS;
    }
    *a = (nb_mlk_arena_t){0};
#ifdef NB_PQ_HOST_TEST
    a->fail_on_alloc = g_test_fail_on_alloc;
#endif
    uint8_t *aligned = NULL;
    size_t cap = 0u;
    int rc = align_scratch(raw_buf, raw_cap, 1u, &aligned, &cap);
    if (rc != NB_PQ_OK) {
        return rc;
    }
    a->buf = aligned;
    a->cap = cap;
    return NB_PQ_OK;
}

static int prepare_scratch_arena(uint8_t *scratch, size_t scratch_len,
                                 size_t min_aligned, size_t prefix_bytes,
                                 uint8_t **out_prefix, nb_mlk_arena_t *arena) {
    uint8_t *aligned = NULL;
    size_t cap = 0u;
    int rc = align_scratch(scratch, scratch_len, min_aligned, &aligned, &cap);
    if (rc != NB_PQ_OK) {
        return rc;
    }
    if (out_prefix) {
        *out_prefix = aligned;
    }
    return nb_mlk_arena_init(arena, aligned + prefix_bytes, cap - prefix_bytes);
}

static int arena_ready(const nb_mlk_arena_t *arena) {
    return arena && span_valid(arena->buf, arena->cap) &&
           (((uintptr_t)arena->buf & (uintptr_t)(NB_MLKEM768_ARENA_ALIGN - 1u)) == 0u) &&
           arena->pos == 0u && arena->in_flight == 0u &&
           arena->lifo_faults == 0u && arena->pos <= arena->cap;
}

static int finalize_arena_rc(int rc, const nb_mlk_arena_t *arena) {
#ifdef NB_PQ_HOST_TEST
    g_test_last_arena = *arena;
#endif
    if (arena->lifo_faults != 0u || arena->in_flight != 0u || arena->pos != 0u) {
        return NB_PQ_ERR_LIFO;
    }
    return rc;
}

NB_PQ_ARENA_LINKAGE int nb_mlkem768_keypair_arena(
    uint8_t ek[NB_MLKEM768_EK_BYTES], uint8_t dk[NB_MLKEM768_DK_BYTES],
    const uint8_t coins[NB_MLKEM768_KEYGEN_COINS_BYTES], nb_mlk_arena_t *arena) {
    if (!ek || !dk || !coins || !arena || !arena->buf) {
        return NB_PQ_ERR_ARGS;
    }
    if (!arena_ready(arena)) {
        return NB_PQ_ERR_LIFO;
    }
    const nb_span_t rw[] = {
        {ek, NB_MLKEM768_EK_BYTES}, {dk, NB_MLKEM768_DK_BYTES}, {arena->buf, arena->cap},
    };
    const nb_span_t ro[] = {{coins, NB_MLKEM768_KEYGEN_COINS_BYTES}};
    if (any_writable_overlap(rw, 3u, ro, 1u)) {
        return NB_PQ_ERR_ALIAS;
    }
    int rc = finalize_arena_rc(nb_mlk768_int_keypair_derand(ek, dk, coins, arena), arena);
    if (rc != NB_PQ_OK) {
        nb_pq_zeroize(ek, NB_MLKEM768_EK_BYTES);
        nb_pq_zeroize(dk, NB_MLKEM768_DK_BYTES);
    }
    return rc;
}

NB_PQ_ARENA_LINKAGE int nb_mlkem768_enc_arena(
    uint8_t ct[NB_MLKEM768_CT_BYTES], uint8_t ss[NB_MLKEM768_SS_BYTES],
    const uint8_t ek[NB_MLKEM768_EK_BYTES],
    const uint8_t coins[NB_MLKEM768_ENCAPS_COINS_BYTES], nb_mlk_arena_t *arena) {
    if (!ct || !ss || !ek || !coins || !arena || !arena->buf) {
        return NB_PQ_ERR_ARGS;
    }
    if (!arena_ready(arena)) {
        return NB_PQ_ERR_LIFO;
    }
    const nb_span_t rw[] = {
        {ct, NB_MLKEM768_CT_BYTES}, {ss, NB_MLKEM768_SS_BYTES}, {arena->buf, arena->cap},
    };
    const nb_span_t ro[] = {
        {ek, NB_MLKEM768_EK_BYTES}, {coins, NB_MLKEM768_ENCAPS_COINS_BYTES},
    };
    if (any_writable_overlap(rw, 3u, ro, 2u)) {
        return NB_PQ_ERR_ALIAS;
    }
    int rc = finalize_arena_rc(nb_mlk768_int_enc_derand(ct, ss, ek, coins, arena), arena);
    if (rc != NB_PQ_OK) {
        nb_pq_zeroize(ct, NB_MLKEM768_CT_BYTES);
        nb_pq_zeroize(ss, NB_MLKEM768_SS_BYTES);
    }
    return rc;
}

NB_PQ_ARENA_LINKAGE int nb_mlkem768_dec_arena(
    uint8_t ss[NB_MLKEM768_SS_BYTES], const uint8_t ct[NB_MLKEM768_CT_BYTES],
    const uint8_t dk[NB_MLKEM768_DK_BYTES], nb_mlk_arena_t *arena) {
    if (!ss || !ct || !dk || !arena || !arena->buf) {
        return NB_PQ_ERR_ARGS;
    }
    if (!arena_ready(arena)) {
        return NB_PQ_ERR_LIFO;
    }
    const nb_span_t rw[] = {{ss, NB_MLKEM768_SS_BYTES}, {arena->buf, arena->cap}};
    const nb_span_t ro[] = {{ct, NB_MLKEM768_CT_BYTES}, {dk, NB_MLKEM768_DK_BYTES}};
    if (any_writable_overlap(rw, 2u, ro, 2u)) {
        return NB_PQ_ERR_ALIAS;
    }
    int rc = finalize_arena_rc(nb_mlk768_int_dec(ss, ct, dk, arena), arena);
    if (rc != NB_PQ_OK) {
        nb_pq_zeroize(ss, NB_MLKEM768_SS_BYTES);
    }
    return rc;
}

NB_PQ_ARENA_LINKAGE int nb_mlkem768_check_pk_arena(
    const uint8_t ek[NB_MLKEM768_EK_BYTES], nb_mlk_arena_t *arena) {
    if (!ek || !arena || !arena->buf) {
        return NB_PQ_ERR_ARGS;
    }
    if (!arena_ready(arena)) {
        return NB_PQ_ERR_LIFO;
    }
    if (ranges_overlap(ek, NB_MLKEM768_EK_BYTES, arena->buf, arena->cap)) {
        return NB_PQ_ERR_ALIAS;
    }
    return finalize_arena_rc(nb_mlk768_int_check_pk(ek, arena), arena);
}

NB_PQ_ARENA_LINKAGE int nb_mlkem768_check_sk_arena(
    const uint8_t dk[NB_MLKEM768_DK_BYTES], nb_mlk_arena_t *arena) {
    if (!dk || !arena || !arena->buf) {
        return NB_PQ_ERR_ARGS;
    }
    if (!arena_ready(arena)) {
        return NB_PQ_ERR_LIFO;
    }
    if (ranges_overlap(dk, NB_MLKEM768_DK_BYTES, arena->buf, arena->cap)) {
        return NB_PQ_ERR_ALIAS;
    }
    return finalize_arena_rc(nb_mlk768_int_check_sk(dk, arena), arena);
}

int nb_mlkem768_keypair_from_seed(uint8_t ek[NB_MLKEM768_EK_BYTES],
                                  uint8_t dk[NB_MLKEM768_DK_BYTES],
                                  const uint8_t coins[NB_MLKEM768_KEYGEN_COINS_BYTES],
                                  uint8_t *scratch, size_t scratch_len) {
    const nb_span_t rw[] = {
        {ek, NB_MLKEM768_EK_BYTES}, {dk, NB_MLKEM768_DK_BYTES}, {scratch, scratch_len},
    };
    const nb_span_t ro[] = {{coins, NB_MLKEM768_KEYGEN_COINS_BYTES}};
    if (!spans_valid(rw, 3u, ro, 1u)) return NB_PQ_ERR_ARGS;
    if (any_writable_overlap(rw, 3u, ro, 1u)) return NB_PQ_ERR_ALIAS;
    nb_mlk_arena_t arena;
    int rc = prepare_scratch_arena(scratch, scratch_len, NB_MLKEM768_SCRATCH_KEYGEN_ALIGNED,
                                   0u, NULL, &arena);
    if (rc == NB_PQ_OK) {
        rc = nb_mlkem768_keypair_arena(ek, dk, coins, &arena);
        nb_pq_scrub_stack_mlkem();
    }
    if (rc != NB_PQ_OK) {
        nb_pq_zeroize(ek, NB_MLKEM768_EK_BYTES);
        nb_pq_zeroize(dk, NB_MLKEM768_DK_BYTES);
    }
    nb_pq_zeroize(scratch, scratch_len);
    return rc;
}

int nb_mlkem768_ek_from_seed(uint8_t ek[NB_MLKEM768_EK_BYTES],
                             const uint8_t coins[NB_MLKEM768_KEYGEN_COINS_BYTES],
                             uint8_t *scratch, size_t scratch_len) {
    const nb_span_t rw[] = {{ek, NB_MLKEM768_EK_BYTES}, {scratch, scratch_len}};
    const nb_span_t ro[] = {{coins, NB_MLKEM768_KEYGEN_COINS_BYTES}};
    if (!spans_valid(rw, 2u, ro, 1u)) return NB_PQ_ERR_ARGS;
    if (any_writable_overlap(rw, 2u, ro, 1u)) return NB_PQ_ERR_ALIAS;
    uint8_t *dk_tmp = NULL;
    nb_mlk_arena_t arena;
    int rc = prepare_scratch_arena(scratch, scratch_len, NB_MLKEM768_SCRATCH_EK_ALIGNED,
                                   NB_MLKEM768_DK_BYTES, &dk_tmp, &arena);
    if (rc == NB_PQ_OK) {
        rc = nb_mlkem768_keypair_arena(ek, dk_tmp, coins, &arena);
        nb_pq_scrub_stack_mlkem();
    }
    if (rc != NB_PQ_OK) nb_pq_zeroize(ek, NB_MLKEM768_EK_BYTES);
    nb_pq_zeroize(scratch, scratch_len);
    return rc;
}

int nb_mlkem768_encaps_from_seed(uint8_t ct[NB_MLKEM768_CT_BYTES],
                                 uint8_t ss[NB_MLKEM768_SS_BYTES],
                                 const uint8_t ek[NB_MLKEM768_EK_BYTES],
                                 const uint8_t coins[NB_MLKEM768_ENCAPS_COINS_BYTES],
                                 uint8_t *scratch, size_t scratch_len) {
    const nb_span_t rw[] = {
        {ct, NB_MLKEM768_CT_BYTES}, {ss, NB_MLKEM768_SS_BYTES}, {scratch, scratch_len},
    };
    const nb_span_t ro[] = {
        {ek, NB_MLKEM768_EK_BYTES}, {coins, NB_MLKEM768_ENCAPS_COINS_BYTES},
    };
    if (!spans_valid(rw, 3u, ro, 2u)) return NB_PQ_ERR_ARGS;
    if (any_writable_overlap(rw, 3u, ro, 2u)) return NB_PQ_ERR_ALIAS;
    nb_mlk_arena_t arena;
    int rc = prepare_scratch_arena(scratch, scratch_len, NB_MLKEM768_SCRATCH_ENCAPS_ALIGNED,
                                   0u, NULL, &arena);
    if (rc == NB_PQ_OK) {
        rc = nb_mlkem768_enc_arena(ct, ss, ek, coins, &arena);
        nb_pq_scrub_stack_mlkem();
    }
    if (rc != NB_PQ_OK) {
        nb_pq_zeroize(ct, NB_MLKEM768_CT_BYTES);
        nb_pq_zeroize(ss, NB_MLKEM768_SS_BYTES);
    }
    nb_pq_zeroize(scratch, scratch_len);
    return rc;
}

int nb_mlkem768_decaps_from_seed(uint8_t ss[NB_MLKEM768_SS_BYTES],
                                 const uint8_t ct[NB_MLKEM768_CT_BYTES],
                                 const uint8_t coins[NB_MLKEM768_KEYGEN_COINS_BYTES],
                                 uint8_t *scratch, size_t scratch_len) {
    const nb_span_t rw[] = {{ss, NB_MLKEM768_SS_BYTES}, {scratch, scratch_len}};
    const nb_span_t ro[] = {
        {ct, NB_MLKEM768_CT_BYTES}, {coins, NB_MLKEM768_KEYGEN_COINS_BYTES},
    };
    if (!spans_valid(rw, 2u, ro, 2u)) return NB_PQ_ERR_ARGS;
    if (any_writable_overlap(rw, 2u, ro, 2u)) {
        return NB_PQ_ERR_ALIAS;
    }
    uint8_t *prefix = NULL;
    nb_mlk_arena_t arena;
    int rc = prepare_scratch_arena(scratch, scratch_len, NB_MLKEM768_SCRATCH_DECAPS_SEED_ALIGNED,
                                   NB_MLKEM768_DK_BYTES + NB_MLKEM768_EK_BYTES, &prefix, &arena);
    if (rc == NB_PQ_OK) {
        uint8_t *dk = prefix;
        uint8_t *ek_tmp = prefix + NB_MLKEM768_DK_BYTES;
        rc = nb_mlkem768_keypair_arena(ek_tmp, dk, coins, &arena);
        if (rc == NB_PQ_OK) rc = nb_mlkem768_dec_arena(ss, ct, dk, &arena);
        nb_pq_scrub_stack_mlkem();
    }
    if (rc != NB_PQ_OK) {
        nb_pq_zeroize(ss, NB_MLKEM768_SS_BYTES);
    }
    nb_pq_zeroize(scratch, scratch_len);
    return rc;
}

int nb_mlkem768_decaps(uint8_t ss[NB_MLKEM768_SS_BYTES],
                       const uint8_t ct[NB_MLKEM768_CT_BYTES],
                       const uint8_t dk[NB_MLKEM768_DK_BYTES],
                       uint8_t *scratch, size_t scratch_len) {
    const nb_span_t rw[] = {{ss, NB_MLKEM768_SS_BYTES}, {scratch, scratch_len}};
    const nb_span_t ro[] = {{ct, NB_MLKEM768_CT_BYTES}, {dk, NB_MLKEM768_DK_BYTES}};
    if (!spans_valid(rw, 2u, ro, 2u)) return NB_PQ_ERR_ARGS;
    if (any_writable_overlap(rw, 2u, ro, 2u)) return NB_PQ_ERR_ALIAS;
    nb_mlk_arena_t arena;
    int rc = prepare_scratch_arena(scratch, scratch_len, NB_MLKEM768_SCRATCH_DECAPS_ALIGNED,
                                   0u, NULL, &arena);
    if (rc == NB_PQ_OK) {
        rc = nb_mlkem768_dec_arena(ss, ct, dk, &arena);
        nb_pq_scrub_stack_mlkem();
    }
    if (rc != NB_PQ_OK) nb_pq_zeroize(ss, NB_MLKEM768_SS_BYTES);
    nb_pq_zeroize(scratch, scratch_len);
    return rc;
}

int nb_mlkem768_check_pk(const uint8_t ek[NB_MLKEM768_EK_BYTES],
                         uint8_t *scratch, size_t scratch_len) {
    if (!span_valid(ek, NB_MLKEM768_EK_BYTES) || !span_valid(scratch, scratch_len)) {
        return NB_PQ_ERR_ARGS;
    }
    if (ranges_overlap(ek, NB_MLKEM768_EK_BYTES, scratch, scratch_len)) return NB_PQ_ERR_ALIAS;
    nb_mlk_arena_t arena;
    int rc = prepare_scratch_arena(scratch, scratch_len, NB_MLKEM768_SCRATCH_CHECK_PK_ALIGNED,
                                   0u, NULL, &arena);
    if (rc == NB_PQ_OK) rc = nb_mlkem768_check_pk_arena(ek, &arena);
    nb_pq_zeroize(scratch, scratch_len);
    return rc;
}

int nb_mlkem768_check_sk(const uint8_t dk[NB_MLKEM768_DK_BYTES],
                         uint8_t *scratch, size_t scratch_len) {
    if (!span_valid(dk, NB_MLKEM768_DK_BYTES) || !span_valid(scratch, scratch_len)) {
        return NB_PQ_ERR_ARGS;
    }
    if (ranges_overlap(dk, NB_MLKEM768_DK_BYTES, scratch, scratch_len)) return NB_PQ_ERR_ALIAS;
    nb_mlk_arena_t arena;
    int rc = prepare_scratch_arena(scratch, scratch_len, NB_MLKEM768_SCRATCH_CHECK_SK_ALIGNED,
                                   0u, NULL, &arena);
    if (rc == NB_PQ_OK) {
        rc = nb_mlkem768_check_sk_arena(dk, &arena);
        nb_pq_scrub_stack_fips202();
    }
    nb_pq_zeroize(scratch, scratch_len);
    return rc;
}

int nb_fips202_shake256(uint8_t *out, size_t outlen,
                        const uint8_t *in, size_t inlen) {
    if (outlen > NB_PQ_MAX_FIPS202_BYTES || inlen > NB_PQ_MAX_FIPS202_BYTES ||
        (outlen != 0u && !span_valid(out, outlen)) ||
        (inlen != 0u && !span_valid(in, inlen))) {
        return NB_PQ_ERR_ARGS;
    }
    if (ranges_overlap(out, outlen, in, inlen)) return NB_PQ_ERR_ALIAS;
    if (outlen == 0u) return NB_PQ_OK;
    const uint8_t empty = 0u;
    nb_mlk768_int_shake256(out, outlen, inlen ? in : &empty, inlen);
    nb_pq_scrub_stack_fips202();
    return NB_PQ_OK;
}

int nb_fips202_sha3_256(uint8_t out[32], const uint8_t *in, size_t inlen) {
    if (inlen > NB_PQ_MAX_FIPS202_BYTES || !span_valid(out, 32u) ||
        (inlen != 0u && !span_valid(in, inlen))) {
        return NB_PQ_ERR_ARGS;
    }
    if (ranges_overlap(out, 32u, in, inlen)) return NB_PQ_ERR_ALIAS;
    const uint8_t empty = 0u;
    nb_mlk768_int_sha3_256(out, inlen ? in : &empty, inlen);
    nb_pq_scrub_stack_fips202();
    return NB_PQ_OK;
}
