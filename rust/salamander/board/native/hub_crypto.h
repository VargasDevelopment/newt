// SPDX-License-Identifier: MIT
// Included once by hardware.cpp in private Hub images.
#pragma once
#ifndef NEWT_HUB_ENABLED
#error "hub_crypto.h requires NEWT_HUB_ENABLED"
#endif

#include <cstddef>
#include <cstring>
#include <new>
#include <mbedtls/aes.h>
#include <mbedtls/platform_util.h>
#include <mbedtls/sha256.h>

#ifndef MBEDTLS_AES_ALT
#error "Hub GCM requires the pinned hardware AES block engine"
#endif
#if FREEINK_DEVICE_EEGO_A4
#if CONFIG_FREERTOS_UNICORE || !CONFIG_MBEDTLS_HARDWARE_AES || !CONFIG_MBEDTLS_HARDWARE_SHA || !CONFIG_MBEDTLS_HARDWARE_MPI
#error "A4 Founder requires dual-core S3 with the SDK hardware AES, SHA and MPI backends"
#endif
#endif

static_assert(sizeof(mbedtls_sha256_context) == 116);
static_assert(alignof(mbedtls_sha256_context) == 4);

extern "C" {
int nb_hub_sha_init(void* opaque) {
    auto* state = new (opaque) mbedtls_sha256_context;
    mbedtls_sha256_init(state);
    return mbedtls_sha256_starts(state, 0);
}

int nb_hub_sha_update(void* state, const unsigned char* bytes, std::size_t size) {
    // ESP-IDF uses programmed I/O through 128 complete bytes and DMA above
    // that. This keeps secret inputs out of the SDK's DMA bounce allocator.
    constexpr std::size_t step = 128;
    auto* sha = static_cast<mbedtls_sha256_context*>(state);
    while (size > step) {
        const int result = mbedtls_sha256_update(sha, bytes, step);
        if (result) return result;
        bytes += step;
        size -= step;
    }
    return mbedtls_sha256_update(sha, bytes, size);
}

int nb_hub_sha_finish(void* state, unsigned char* digest) {
    return mbedtls_sha256_finish(static_cast<mbedtls_sha256_context*>(state), digest);
}

void nb_hub_sha_free(void* state) {
    mbedtls_sha256_free(static_cast<mbedtls_sha256_context*>(state));
}

struct NbHubBytes {
    const unsigned char* data;
    std::size_t length;
};

int nb_hub_hmac(const unsigned char* key, std::size_t key_len, const NbHubBytes* parts,
                std::size_t count, unsigned char* output) {
    // Keep the generic digest dispatch and HMAC context allocations off the
    // RFC 6979 callback stack. The SDK SHA engine handles fixed RFC 2104 pads.
    unsigned char pad[64] = {};
    unsigned char inner[32];
    int result = 0;
    mbedtls_sha256_context state;
    mbedtls_sha256_init(&state);
    if (key_len > sizeof(pad)) {
        result = mbedtls_sha256_starts(&state, 0);
        if (!result) result = nb_hub_sha_update(&state, key, key_len);
        if (!result) result = mbedtls_sha256_finish(&state, pad);
    } else if (key_len) {
        std::memcpy(pad, key, key_len);
    }
    for (auto& byte : pad) byte ^= 0x36;
    if (!result) result = mbedtls_sha256_starts(&state, 0);
    if (!result) result = mbedtls_sha256_update(&state, pad, sizeof(pad));
    for (std::size_t i = 0; !result && i < count; ++i) {
        result = nb_hub_sha_update(&state, parts[i].data, parts[i].length);
    }
    if (!result) result = mbedtls_sha256_finish(&state, inner);
    for (auto& byte : pad) byte ^= 0x6a;
    if (!result) result = mbedtls_sha256_starts(&state, 0);
    if (!result) result = mbedtls_sha256_update(&state, pad, sizeof(pad));
    if (!result) result = mbedtls_sha256_update(&state, inner, sizeof(inner));
    if (!result) result = mbedtls_sha256_finish(&state, output);
    mbedtls_sha256_free(&state);
    mbedtls_platform_zeroize(pad, sizeof(pad));
    mbedtls_platform_zeroize(inner, sizeof(inner));
    if (result) mbedtls_platform_zeroize(output, 32);
    return result;
}
}  // extern "C"

namespace {
int nb_hub_aes_block_bits(const unsigned char* key, unsigned int bits,
                          const unsigned char* input, unsigned char* output) {
    if (!key || !input || !output) {
        if (output) mbedtls_platform_zeroize(output, 16);
        return -1;
    }
    // Stage both blocks on the DRAM stack so Flash .rodata constants (e.g. zero
    // blocks) or RTC buffers never trigger esp_aes_process_dma's recursive heap
    // bounce allocator (which frees without zeroizing) and aliased buffers work.
    unsigned char in_block[16];
    unsigned char out_block[16];
    std::memcpy(in_block, input, sizeof(in_block));
    mbedtls_aes_context aes;
    mbedtls_aes_init(&aes);
    int result = mbedtls_aes_setkey_enc(&aes, key, bits);
    if (!result) result = mbedtls_aes_crypt_ecb(&aes, MBEDTLS_AES_ENCRYPT, in_block, out_block);
    mbedtls_aes_free(&aes);
    mbedtls_platform_zeroize(&aes, sizeof(aes));
    mbedtls_platform_zeroize(in_block, sizeof(in_block));
    if (!result) {
        std::memcpy(output, out_block, sizeof(out_block));
    } else {
        mbedtls_platform_zeroize(output, 16);
    }
    mbedtls_platform_zeroize(out_block, sizeof(out_block));
    return result;
}
}  // namespace

extern "C" {
int nb_hub_aes128_block(const unsigned char* key, const unsigned char* input, unsigned char* output) {
    return nb_hub_aes_block_bits(key, 128, input, output);
}

int nb_hub_aes256_block(const unsigned char* key, const unsigned char* input, unsigned char* output) {
    return nb_hub_aes_block_bits(key, 256, input, output);
}
}
