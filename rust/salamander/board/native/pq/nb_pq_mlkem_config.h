/* SPDX-License-Identifier: MIT */
#ifndef NEWT_NB_PQ_MLKEM_CONFIG_H
#define NEWT_NB_PQ_MLKEM_CONFIG_H

#include "nb_pq_mlkem.h"

#if defined(MLK_CONFIG_NO_ASM) || defined(MLK_CONFIG_NO_ASM_VALUE_BARRIER) || \
    defined(MLK_CONFIG_USE_NATIVE_BACKEND_ARITH) || \
    defined(MLK_CONFIG_USE_NATIVE_BACKEND_FIPS202)
#error "Newt requires portable C99 mlkem-native without MLK_CONFIG_NO_ASM, MLK_CONFIG_NO_ASM_VALUE_BARRIER, or native backends"
#endif
#if !defined(__GNUC__) && !defined(__clang__)
#error "Newt requires GCC or Clang inline-asm value barriers for 0 B .bss"
#endif

#define MLK_CONFIG_PARAMETER_SET 768
#define MLK_CONFIG_NAMESPACE_PREFIX nb_mlk768_int
#define MLK_CONFIG_NO_RANDOMIZED_API
/* Keep native backends disabled (portable C99 on RV32IMC), while omitting
 * MLK_CONFIG_NO_ASM so GCC uses the empty inline-asm value barrier instead of
 * emitting an 8 B global mlk_ct_opt_blocker_u64 in .dram0.bss (strict 0 B RAM). */
#define MLK_CONFIG_SERIAL_FIPS202_ONLY
#define MLK_CONFIG_CONTEXT_PARAMETER
#define MLK_CONFIG_CONTEXT_PARAMETER_TYPE nb_mlk_arena_t *
#define MLK_CONFIG_CUSTOM_ALLOC_FREE
#define MLK_CONFIG_CUSTOM_ZEROIZE
#define MLK_CONFIG_INTERNAL_API_QUALIFIER static
#define MLK_CONFIG_EXTERNAL_API_QUALIFIER static

#ifndef __ASSEMBLER__
static inline void mlk_zeroize(void *ptr, size_t len) {
    nb_pq_zeroize(ptr, len);
}

static inline int nb_mlk_checked_aligned_size(size_t elem_size, size_t count,
                                              size_t *out_aligned) {
    if (elem_size == 0u || count == 0u) {
        return 0;
    }
    if (count > (SIZE_MAX / elem_size)) {
        return 0;
    }
    size_t sz = elem_size * count;
    if (sz > SIZE_MAX - (NB_MLKEM768_ARENA_ALIGN - 1u)) {
        return 0;
    }
    *out_aligned =
        (sz + (NB_MLKEM768_ARENA_ALIGN - 1u)) & ~(size_t)(NB_MLKEM768_ARENA_ALIGN - 1u);
    return 1;
}

static inline void *nb_mlk_arena_alloc(nb_mlk_arena_t *a, size_t elem_size,
                                       size_t count) {
    if (!a || !a->buf || a->lifo_faults != 0u ||
        (((uintptr_t)a->buf & (uintptr_t)(NB_MLKEM768_ARENA_ALIGN - 1u)) != 0u)) {
        return NULL;
    }
    size_t aligned_sz = 0u;
    if (!nb_mlk_checked_aligned_size(elem_size, count, &aligned_sz)) {
        a->oom_count++;
        return NULL;
    }
    a->alloc_count++;
#ifdef NB_PQ_HOST_TEST
    if (a->fail_on_alloc != 0u && a->alloc_count == a->fail_on_alloc) {
        a->oom_count++;
        return NULL;
    }
#endif
    if (a->pos > a->cap || aligned_sz > a->cap - a->pos) {
        a->oom_count++;
        return NULL;
    }
    void *p = a->buf + a->pos;
    a->pos += aligned_sz;
    if (a->pos > a->peak) {
        a->peak = a->pos;
    }
    a->in_flight++;
    return p;
}

static inline void nb_mlk_arena_free(nb_mlk_arena_t *a, void *p,
                                     size_t elem_size, size_t count) {
    if (!p) {
        return;
    }
    if (!a || !a->buf || a->in_flight == 0u ||
        (((uintptr_t)a->buf & (uintptr_t)(NB_MLKEM768_ARENA_ALIGN - 1u)) != 0u)) {
        if (a) {
            a->lifo_faults++;
        }
        return;
    }
    size_t aligned_sz = 0u;
    if (!nb_mlk_checked_aligned_size(elem_size, count, &aligned_sz)) {
        a->lifo_faults++;
        return;
    }
    uintptr_t ptr = (uintptr_t)p;
    uintptr_t base = (uintptr_t)a->buf;
    if (ptr < base) {
        a->lifo_faults++;
        return;
    }
    size_t off = (size_t)(ptr - base);
    if (off > a->pos || (a->pos - off) != aligned_sz) {
        a->lifo_faults++;
        return;
    }
    a->pos = off;
    a->in_flight--;
    a->free_count++;
}

#define MLK_CUSTOM_ALLOC(v, T, N, ctx) \
    T *(v) = (T *)nb_mlk_arena_alloc((ctx), sizeof(T), (size_t)(N))

#define MLK_CUSTOM_FREE(v, T, N, ctx)                                   \
    do {                                                                \
        nb_mlk_arena_free((ctx), (v), sizeof(T), (size_t)(N));          \
        (v) = NULL;                                                     \
    } while (0)
#endif /* !__ASSEMBLER__ */

#endif /* NEWT_NB_PQ_MLKEM_CONFIG_H */
