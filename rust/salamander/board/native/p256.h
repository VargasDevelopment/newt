// SPDX-License-Identifier: MIT
// Private Hub images only (tools/daily_firmware.py builds them): P-256
// over the SDK's mbedTLS, for hub_p256.rs. Included once, by hardware.cpp.
#pragma once
#ifndef NEWT_HUB_ENABLED
#error "p256.h is Hub code: include it only where NEWT_HUB_ENABLED (newt_hub.h)"
#endif
#include <mbedtls/ecdsa.h>
#include <mbedtls/platform_util.h>
#include <cstddef>
#include <cstdint>

namespace p256 {
enum : int { NO = 0, YES = 1, UNAVAILABLE = -1 };
constexpr std::size_t SCALAR = 32, POINT = 65;
constexpr std::size_t LIMBS = SCALAR / sizeof(mbedtls_mpi_uint);
// Over what tools/hub-p256-stack.py finds below ecdsa::sign in the image, which
// the rest leaves for ROM leaves and compiler drift.
constexpr std::size_t SCRUB = 2560;

struct Curve {
  mbedtls_ecp_group group;
  Curve() { mbedtls_ecp_group_init(&group); }
  ~Curve() { mbedtls_ecp_group_free(&group); }
  bool load() { return mbedtls_ecp_group_load(&group, MBEDTLS_ECP_DP_SECP256R1) == 0; }
};
struct Point {
  mbedtls_ecp_point value;
  Point() { mbedtls_ecp_point_init(&value); }
  ~Point() { mbedtls_ecp_point_free(&value); }
};
struct Number {
  mbedtls_mpi value;
  Number() { mbedtls_mpi_init(&value); }
  ~Number() { mbedtls_mpi_free(&value); }
  bool read(const std::uint8_t* bytes) { return mbedtls_mpi_read_binary(&value, bytes, SCALAR) == 0; }
  bool write(std::uint8_t* bytes) const { return mbedtls_mpi_write_binary(&value, bytes, SCALAR) == 0; }
};

// A scalar whose limbs stay on this stack and are wiped with it. mbedTLS only
// reads it; freeing it as an mpi would hand the stack to the allocator.
struct Secret {
  mbedtls_mpi_uint limbs[LIMBS];
  mbedtls_mpi value;
  explicit Secret(const std::uint8_t* bytes) {
    for (std::size_t at = 0; at < LIMBS; at++) {
      const std::uint8_t* end = bytes + SCALAR - at * sizeof(limbs[0]);
      limbs[at] = 0;
      for (std::size_t byte = sizeof(limbs[0]); byte > 0; byte--) limbs[at] = limbs[at] << 8 | *(end - byte);
    }
    mbedtls_mpi_init(&value);
    value.MBEDTLS_PRIVATE(s) = 1;
    value.MBEDTLS_PRIVATE(n) = LIMBS;
    value.MBEDTLS_PRIVATE(p) = limbs;
  }
  ~Secret() { mbedtls_platform_zeroize(limbs, sizeof(limbs)); }
};

inline int decode(Curve& curve, Point& point, const std::uint8_t* encoded) {
  if (encoded[0] != 4) return NO;
  if (!curve.load() || mbedtls_ecp_point_read_binary(&curve.group, &point.value, encoded, POINT) != 0)
    return UNAVAILABLE;
  switch (mbedtls_ecp_check_pubkey(&curve.group, &point.value)) {
    case 0: return YES;
    case MBEDTLS_ERR_ECP_INVALID_KEY: return NO;
    default: return UNAVAILABLE;
  }
}
}  // namespace p256

extern "C" {
int nb_p256_point(const std::uint8_t* encoded) {
  p256::Curve curve;
  p256::Point point;
  return p256::decode(curve, point, encoded);
}

int nb_p256_verify(const std::uint8_t* encoded, const std::uint8_t* digest, const std::uint8_t* signature) {
  p256::Curve curve;
  p256::Point point;
  const int decoded = p256::decode(curve, point, encoded);
  if (decoded != p256::YES) return decoded;
  p256::Number r, s;
  if (!r.read(signature) || !s.read(signature + p256::SCALAR)) return p256::UNAVAILABLE;
  switch (mbedtls_ecdsa_verify(&curve.group, digest, p256::SCALAR, &point.value, &r.value, &s.value)) {
    case 0: return p256::YES;
    case MBEDTLS_ERR_ECP_VERIFY_FAILED: return p256::NO;
    default: return p256::UNAVAILABLE;
  }
}

// `draw` writes the next nonce candidate and `blind` fresh random bytes, which
// only blind the arithmetic. Nonzero from either ends the signature.
using nb_p256_fill = int (*)(void*, unsigned char*, std::size_t);
// The scalar never leaves this stack; entropy blinds the multiplication.
int nb_p256_public(const std::uint8_t* secret, nb_p256_fill blind, void* context, std::uint8_t* result) {
  p256::Curve curve;
  p256::Point point;
  const p256::Secret d(secret);
  if (!curve.load()) return p256::UNAVAILABLE;
  const int checked = mbedtls_ecp_check_privkey(&curve.group, &d.value);
  if (checked == MBEDTLS_ERR_ECP_INVALID_KEY) return p256::NO;
  if (checked != 0 || mbedtls_ecp_mul_restartable(&curve.group, &point.value, &d.value, &curve.group.G, blind, context, nullptr) != 0)
    return p256::UNAVAILABLE;
  std::size_t size = 0;
  return mbedtls_ecp_point_write_binary(&curve.group, &point.value, MBEDTLS_ECP_PF_UNCOMPRESSED, &size,
                                       result, p256::POINT) == 0 && size == p256::POINT
      ? p256::YES : p256::UNAVAILABLE;
}

bool nb_p256_sign(const std::uint8_t* secret, const std::uint8_t* digest, nb_p256_fill draw, void* nonces,
                  nb_p256_fill blind, void* blinding, std::uint8_t* signature) {
  p256::Curve curve;
  p256::Number r, s;
  const p256::Secret d(secret);
  return curve.load() &&
         mbedtls_ecdsa_sign_restartable(&curve.group, &r.value, &s.value, &d.value, digest, p256::SCALAR, draw, nonces,
                                        blind, blinding, nullptr) == 0 &&
         r.write(signature) && s.write(signature + p256::SCALAR);
}

// A leaf with no register to save, so its frame is the whole wipe, from the
// caller's stack pointer down.
__attribute__((noinline)) void nb_p256_scrub() {
  volatile std::uint32_t below[p256::SCRUB / sizeof(std::uint32_t)];
  for (volatile std::uint32_t& word : below) word = 0;
}
}
