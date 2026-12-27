// SPDX-License-Identifier: MIT
// Host ASan+UBSan verification harness and FIPS 197 reference mbedTLS stub for
// rust/salamander/board/native/hub_crypto.h (nb_hub_aes128_block / nb_hub_aes256_block).
// Build with -DNB_AES_LIB_ONLY=1 to link with tools/hub-aes-controls.rs.
#include "hub_crypto.h"

#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>

namespace {
struct StubStats {
    int init_calls = 0;
    int free_calls = 0;
    int setkey_calls = 0;
    int ecb_calls = 0;
    int live_ctx = 0;
    int ctx_zeroized = 0;
    int in_zeroized = 0;
    int out_zeroized = 0;
    unsigned int last_bits = 0;
    int last_mode = -1;
    int fail_setkey = 0;
    int fail_ecb = 0;
    int poison_on_ecb_fail = 0;
    const void* last_ctx = nullptr;
    const void* last_ecb_in = nullptr;
    const void* last_ecb_out = nullptr;
};

StubStats g_st;

// Standard FIPS 197 AES S-box (verified against NIST FIPS 197 Appendix B & C.3).
static const std::uint8_t SBOX[256] = {
    0x63,0x7c,0x77,0x7b,0xf2,0x6b,0x6f,0xc5,0x30,0x01,0x67,0x2b,0xfe,0xd7,0xab,0x76,
    0xca,0x82,0xc9,0x7d,0xfa,0x59,0x47,0xf0,0xad,0xd4,0xa2,0xaf,0x9c,0xa4,0x72,0xc0,
    0xb7,0xfd,0x93,0x26,0x36,0x3f,0xf7,0xcc,0x34,0xa5,0xe5,0xf1,0x71,0xd8,0x31,0x15,
    0x04,0xc7,0x23,0xc3,0x18,0x96,0x05,0x9a,0x07,0x12,0x80,0xe2,0xeb,0x27,0xb2,0x75,
    0x09,0x83,0x2c,0x1a,0x1b,0x6e,0x5a,0xa0,0x52,0x3b,0xd6,0xb3,0x29,0xe3,0x2f,0x84,
    0x53,0xd1,0x00,0xed,0x20,0xfc,0xb1,0x5b,0x6a,0xcb,0xbe,0x39,0x4a,0x4c,0x58,0xcf,
    0xd0,0xef,0xaa,0xfb,0x43,0x4d,0x33,0x85,0x45,0xf9,0x02,0x7f,0x50,0x3c,0x9f,0xa8,
    0x51,0xa3,0x40,0x8f,0x92,0x9d,0x38,0xf5,0xbc,0xb6,0xda,0x21,0x10,0xff,0xf3,0xd2,
    0xcd,0x0c,0x13,0xec,0x5f,0x97,0x44,0x17,0xc4,0xa7,0x7e,0x3d,0x64,0x5d,0x19,0x73,
    0x60,0x81,0x4f,0xdc,0x22,0x2a,0x90,0x88,0x46,0xee,0xb8,0x14,0xde,0x5e,0x0b,0xdb,
    0xe0,0x32,0x3a,0x0a,0x49,0x06,0x24,0x5c,0xc2,0xd3,0xac,0x62,0x91,0x95,0xe4,0x79,
    0xe7,0xc8,0x37,0x6d,0x8d,0xd5,0x4e,0xa9,0x6c,0x56,0xf4,0xea,0x65,0x7a,0xae,0x08,
    0xba,0x78,0x25,0x2e,0x1c,0xa6,0xb4,0xc6,0xe8,0xdd,0x74,0x1f,0x4b,0xbd,0x8b,0x8a,
    0x70,0x3e,0xb5,0x66,0x48,0x03,0xf6,0x0e,0x61,0x35,0x57,0xb9,0x86,0xc1,0x1d,0x9e,
    0xe1,0xf8,0x98,0x11,0x69,0xd9,0x8e,0x94,0x9b,0x1e,0x87,0xe9,0xce,0x55,0x28,0xdf,
    0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16,
};

static const std::uint8_t RCON[11] = {
    0x00, 0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36,
};

static std::uint8_t xtime(std::uint8_t x) {
    return static_cast<std::uint8_t>((x << 1) ^ ((x & 0x80u) ? 0x1bu : 0x00u));
}

static void aes_encrypt_ref(const std::uint8_t* key, unsigned int key_bytes,
                            const std::uint8_t in[16], std::uint8_t out[16]) {
    const unsigned int nk = key_bytes / 4u;
    const unsigned int nr = nk + 6u;  // 10 for AES-128, 14 for AES-256
    std::uint8_t rk[240];
    std::memcpy(rk, key, key_bytes);
    for (unsigned int i = nk; i < 4u * (nr + 1u); ++i) {
        std::uint8_t t[4];
        std::memcpy(t, rk + 4u * (i - 1u), 4u);
        if (i % nk == 0u) {
            std::uint8_t tmp = t[0];
            t[0] = static_cast<std::uint8_t>(SBOX[t[1]] ^ RCON[i / nk]);
            t[1] = SBOX[t[2]];
            t[2] = SBOX[t[3]];
            t[3] = SBOX[tmp];
        } else if (nk > 6u && (i % nk) == 4u) {
            for (int j = 0; j < 4; ++j) t[j] = SBOX[t[j]];
        }
        for (int j = 0; j < 4; ++j) {
            rk[4u * i + j] = static_cast<std::uint8_t>(rk[4u * (i - nk) + j] ^ t[j]);
        }
    }

    std::uint8_t s[16];
    for (int i = 0; i < 16; ++i) s[i] = static_cast<std::uint8_t>(in[i] ^ rk[i]);
    for (unsigned int r = 1u; r <= nr; ++r) {
        std::uint8_t t[16];
        for (int i = 0; i < 16; ++i) s[i] = SBOX[s[i]];
        // ShiftRows (column-major FIPS 197 layout)
        t[0] = s[0];  t[4] = s[4];  t[8]  = s[8];  t[12] = s[12];
        t[1] = s[5];  t[5] = s[9];  t[9]  = s[13]; t[13] = s[1];
        t[2] = s[10]; t[6] = s[14]; t[10] = s[2];  t[14] = s[6];
        t[3] = s[15]; t[7] = s[3];  t[11] = s[7];  t[15] = s[11];
        if (r < nr) {
            for (int c = 0; c < 4; ++c) {
                std::uint8_t* col = t + 4 * c;
                std::uint8_t a0 = col[0], a1 = col[1], a2 = col[2], a3 = col[3];
                std::uint8_t u = static_cast<std::uint8_t>(a0 ^ a1 ^ a2 ^ a3);
                col[0] ^= static_cast<std::uint8_t>(u ^ xtime(static_cast<std::uint8_t>(a0 ^ a1)));
                col[1] ^= static_cast<std::uint8_t>(u ^ xtime(static_cast<std::uint8_t>(a1 ^ a2)));
                col[2] ^= static_cast<std::uint8_t>(u ^ xtime(static_cast<std::uint8_t>(a2 ^ a3)));
                col[3] ^= static_cast<std::uint8_t>(u ^ xtime(static_cast<std::uint8_t>(a3 ^ a0)));
            }
        }
        const std::uint8_t* rkp = rk + 16u * r;
        for (int i = 0; i < 16; ++i) s[i] = static_cast<std::uint8_t>(t[i] ^ rkp[i]);
    }
    std::memcpy(out, s, 16u);
}
}  // namespace

extern "C" {
void mbedtls_sha256_init(mbedtls_sha256_context*) {}
void mbedtls_sha256_free(mbedtls_sha256_context*) {}
int mbedtls_sha256_starts(mbedtls_sha256_context*, int) { return 0; }
int mbedtls_sha256_update(mbedtls_sha256_context*, const unsigned char*, std::size_t) { return 0; }
int mbedtls_sha256_finish(mbedtls_sha256_context*, unsigned char*) { return 0; }

void mbedtls_aes_init(mbedtls_aes_context* ctx) {
    std::memset(ctx, 0, sizeof(*ctx));
    ctx->live = 1;
    g_st.init_calls++;
    g_st.live_ctx++;
    g_st.last_ctx = ctx;
}

void mbedtls_aes_free(mbedtls_aes_context* ctx) {
    if (ctx->live) {
        ctx->live = 0;
        g_st.live_ctx--;
    }
    g_st.free_calls++;
}

int mbedtls_aes_setkey_enc(mbedtls_aes_context* ctx, const unsigned char* key, unsigned int keybits) {
    g_st.setkey_calls++;
    g_st.last_bits = keybits;
    if (g_st.fail_setkey) return g_st.fail_setkey;
    if (keybits != 128u && keybits != 256u) return -0x0020;
    ctx->key_bytes = keybits / 8u;
    std::memcpy(ctx->key, key, ctx->key_bytes);
    return 0;
}

int mbedtls_aes_crypt_ecb(mbedtls_aes_context* ctx, int mode,
                          const unsigned char input[16], unsigned char output[16]) {
    g_st.ecb_calls++;
    g_st.last_mode = mode;
    g_st.last_ecb_in = input;
    g_st.last_ecb_out = output;
    if (g_st.fail_ecb) {
        if (g_st.poison_on_ecb_fail) std::memset(output, 0xEE, 16u);
        return g_st.fail_ecb;
    }
    if (mode != MBEDTLS_AES_ENCRYPT || (ctx->key_bytes != 16u && ctx->key_bytes != 32u)) {
        return -1;
    }
    aes_encrypt_ref(ctx->key, ctx->key_bytes, input, output);
    return 0;
}

void mbedtls_platform_zeroize(void* buf, std::size_t len) {
    if (!buf || len == 0u) return;
    if (buf == g_st.last_ctx && len == sizeof(mbedtls_aes_context)) {
        g_st.ctx_zeroized++;
    }
    if (buf == g_st.last_ecb_in && len == 16u) {
        g_st.in_zeroized++;
    }
    if (buf == g_st.last_ecb_out && len == 16u) {
        g_st.out_zeroized++;
    }
    volatile unsigned char* p = static_cast<volatile unsigned char*>(buf);
    while (len--) *p++ = 0u;
}

void nb_aes_test_reset(void) { g_st = StubStats{}; }
void nb_aes_test_set_fault(int fail_setkey, int fail_ecb, int poison_ecb) {
    g_st.fail_setkey = fail_setkey;
    g_st.fail_ecb = fail_ecb;
    g_st.poison_on_ecb_fail = poison_ecb;
}
int nb_aes_test_live_ctx(void) { return g_st.live_ctx; }
int nb_aes_test_ctx_zeroized(void) { return g_st.ctx_zeroized; }
int nb_aes_test_init_calls(void) { return g_st.init_calls; }
int nb_aes_test_ecb_calls(void) { return g_st.ecb_calls; }
}  // extern "C"

#ifndef NB_AES_LIB_ONLY
namespace {
const char* g_case = "init";
void need(bool cond, const char* msg) {
    if (!cond) {
        std::fprintf(stderr, "FAIL %s: %s\n", g_case, msg);
        std::exit(1);
    }
}
bool is_all_zero(const unsigned char* p, std::size_t n) {
    for (std::size_t i = 0; i < n; ++i) {
        if (p[i] != 0u) return false;
    }
    return true;
}
}  // namespace

int main() {
    // 1. NIST FIPS 197 Appendix B AES-128 block vector
    g_case = "fips197_aes128";
    const unsigned char k128[16] = {
        0x00,0x01,0x02,0x03,0x04,0x05,0x06,0x07,0x08,0x09,0x0a,0x0b,0x0c,0x0d,0x0e,0x0f,
    };
    const unsigned char pt197[16] = {
        0x00,0x11,0x22,0x33,0x44,0x55,0x66,0x77,0x88,0x99,0xaa,0xbb,0xcc,0xdd,0xee,0xff,
    };
    const unsigned char ct128[16] = {
        0x69,0xc4,0xe0,0xd8,0x6a,0x7b,0x04,0x30,0xd8,0xcd,0xb7,0x80,0x70,0xb4,0xc5,0x5a,
    };
    unsigned char out[16];
    nb_aes_test_reset();
    need(nb_hub_aes128_block(k128, pt197, out) == 0, "aes128_block failed");
    need(std::memcmp(out, ct128, 16u) == 0, "FIPS 197 AES-128 mismatch");
    need(g_st.last_bits == 128u && g_st.last_mode == MBEDTLS_AES_ENCRYPT, "wrong AES-128 params");

    // 2. NIST FIPS 197 Appendix C.3 AES-256 block vector + in-place check
    g_case = "fips197_aes256";
    const unsigned char k256[32] = {
        0x00,0x01,0x02,0x03,0x04,0x05,0x06,0x07,0x08,0x09,0x0a,0x0b,0x0c,0x0d,0x0e,0x0f,
        0x10,0x11,0x12,0x13,0x14,0x15,0x16,0x17,0x18,0x19,0x1a,0x1b,0x1c,0x1d,0x1e,0x1f,
    };
    const unsigned char ct256[16] = {
        0x8e,0xa2,0xb7,0xca,0x51,0x67,0x45,0xbf,0xea,0xfc,0x49,0x90,0x4b,0x49,0x60,0x89,
    };
    nb_aes_test_reset();
    need(nb_hub_aes256_block(k256, pt197, out) == 0, "aes256_block failed");
    need(std::memcmp(out, ct256, 16u) == 0, "FIPS 197 AES-256 mismatch");
    need(g_st.last_bits == 256u && g_st.last_mode == MBEDTLS_AES_ENCRYPT, "wrong AES-256 params");

    // 3. Context free, explicit wipe, and DRAM stack staging verification
    g_case = "ctx_free";
    need(g_st.free_calls == 1 && g_st.live_ctx == 0, "mbedtls_aes_free not called");
    g_case = "ctx_wipe";
    need(g_st.ctx_zeroized == 1, "mbedtls_aes_context not zeroized");
    g_case = "dram_staging";
    need(g_st.last_ecb_in != pt197 && g_st.last_ecb_out != out &&
             g_st.last_ecb_in != g_st.last_ecb_out,
         "caller input/output reached crypt_ecb without DRAM staging");
    g_case = "staging_wipe";
    need(g_st.in_zeroized == 1 && g_st.out_zeroized == 1,
         "DRAM staging buffers were not zeroized");

    // In-place and partially overlapping block encryption
    g_case = "fips197_aes256";
    std::memcpy(out, pt197, 16u);
    nb_aes_test_reset();
    need(nb_hub_aes256_block(k256, out, out) == 0, "in-place aes256_block failed");
    need(std::memcmp(out, ct256, 16u) == 0, "in-place AES-256 mismatch");
    unsigned char overlap[20];
    std::memcpy(overlap, pt197, 16u);
    nb_aes_test_reset();
    need(nb_hub_aes256_block(k256, overlap, overlap + 4) == 0, "overlap aes256_block failed");
    need(std::memcmp(overlap + 4, ct256, 16u) == 0, "overlap AES-256 mismatch");

    // 4. NIST SP 800-38A F.1.5 AES-256 ECB (4 blocks)
    const unsigned char k38a[32] = {
        0x60,0x3d,0xeb,0x10,0x15,0xca,0x71,0xbe,0x2b,0x73,0xae,0xf0,0x85,0x7d,0x77,0x81,
        0x1f,0x35,0x2c,0x07,0x3b,0x61,0x08,0xd7,0x2d,0x98,0x10,0xa3,0x09,0x14,0xdf,0xf4,
    };
    const unsigned char pt38a[4][16] = {
        {0x6b,0xc1,0xbe,0xe2,0x2e,0x40,0x9f,0x96,0xe9,0x3d,0x7e,0x11,0x73,0x93,0x17,0x2a},
        {0xae,0x2d,0x8a,0x57,0x1e,0x03,0xac,0x9c,0x9e,0xb7,0x6f,0xac,0x45,0xaf,0x8e,0x51},
        {0x30,0xc8,0x1c,0x46,0xa3,0x5c,0xe4,0x11,0xe5,0xfb,0xc1,0x19,0x1a,0x0a,0x52,0xef},
        {0xf6,0x9f,0x24,0x45,0xdf,0x4f,0x9b,0x17,0xad,0x2b,0x41,0x7b,0xe6,0x6c,0x37,0x10},
    };
    const unsigned char ct38a[4][16] = {
        {0xf3,0xee,0xd1,0xbd,0xb5,0xd2,0xa0,0x3c,0x06,0x4b,0x5a,0x7e,0x3d,0xb1,0x81,0xf8},
        {0x59,0x1c,0xcb,0x10,0xd4,0x10,0xed,0x26,0xdc,0x5b,0xa7,0x4a,0x31,0x36,0x28,0x70},
        {0xb6,0xed,0x21,0xb9,0x9c,0xa6,0xf4,0xf9,0xf1,0x53,0xe7,0xb1,0xbe,0xaf,0xed,0x1d},
        {0x23,0x30,0x4b,0x7a,0x39,0xf9,0xf3,0xff,0x06,0x7d,0x8d,0x8f,0x9e,0x24,0xec,0xc7},
    };
    for (int i = 0; i < 4; ++i) {
        nb_aes_test_reset();
        need(nb_hub_aes256_block(k38a, pt38a[i], out) == 0, "SP 800-38A block failed");
        need(std::memcmp(out, ct38a[i], 16u) == 0, "SP 800-38A AES-256 mismatch");
        need(g_st.live_ctx == 0 && g_st.ctx_zeroized == 1, "SP 800-38A leaked/unwiped ctx");
    }

    // 5. crypt_ecb error (after partial 0xEE write) -> fail closed & wipe output
    g_case = "ecb_fault_output_wipe";
    nb_aes_test_reset();
    nb_aes_test_set_fault(0, -1, 1);
    std::memset(out, 0xCC, 16u);
    need(nb_hub_aes256_block(k256, pt197, out) == -1, "crypt_ecb error not propagated");
    need(g_st.free_calls == 1 && g_st.live_ctx == 0 && g_st.ctx_zeroized == 1,
         "ctx not freed/wiped on crypt_ecb error");
    need(is_all_zero(out, 16u), "output not zeroized on crypt_ecb error");

    // 6. setkey error -> fail closed, skip crypt_ecb, free+wipe ctx, zeroize output
    g_case = "setkey_fault";
    nb_aes_test_reset();
    nb_aes_test_set_fault(-0x0020, 0, 0);
    std::memset(out, 0xCC, 16u);
    need(nb_hub_aes256_block(k256, pt197, out) == -0x0020, "setkey error not propagated");
    need(g_st.ecb_calls == 0, "crypt_ecb ran after setkey error");
    need(g_st.free_calls == 1 && g_st.live_ctx == 0 && g_st.ctx_zeroized == 1,
         "ctx not freed/wiped on setkey error");
    need(is_all_zero(out, 16u), "output not zeroized on setkey error");

    // 7. NULL arguments -> fail closed (-1), zero SDK calls, wipe non-null output
    g_case = "null_args";
    nb_aes_test_reset();
    std::memset(out, 0xCC, 16u);
    need(nb_hub_aes256_block(nullptr, pt197, out) == -1, "NULL key accepted");
    need(g_st.init_calls == 0 && is_all_zero(out, 16u), "NULL key did not fail closed");
    std::memset(out, 0xCC, 16u);
    need(nb_hub_aes256_block(k256, nullptr, out) == -1, "NULL input accepted");
    need(g_st.init_calls == 0 && is_all_zero(out, 16u), "NULL input did not fail closed");
    need(nb_hub_aes256_block(k256, pt197, nullptr) == -1 && g_st.init_calls == 0,
         "NULL output accepted");

    std::puts("PASS C++ ASan+UBSan hub_crypto.h AES-128/256: FIPS 197 + SP 800-38A + fault/wipe/null");
    return 0;
}
#endif
