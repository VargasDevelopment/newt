// SPDX-License-Identifier: MIT
#pragma once

#include <cstddef>
#include <cstring>
#include <mbedtls/platform_util.h>

// Keep newlib's assertion checks, source line and expression. The separate
// function strings repeat names already available in the linked symbols.
#pragma push_macro("__ASSERT_FUNC")
#undef __ASSERT_FUNC
#define __ASSERT_FUNC "qrcodegen"
#include "../vendor/qrcodegen/qrcodegen.c"
#pragma pop_macro("__ASSERT_FUNC")

namespace newt::add_books {
constexpr int kJoinQrVersion = 4;
constexpr int kJoinQrBytes = qrcodegen_BUFFER_LEN_FOR_VERSION(kJoinQrVersion);

inline bool join_qr(const char (&ssid)[10], const char (&password)[11], uint8_t (&qr)[kJoinQrBytes]) {
  // Both fields are generated here from letters and a fixed "Newt-" prefix,
  // so neither needs the Wi-Fi QR escape characters.
  constexpr char pattern[] = "WIFI:T:WPA;S:.........;P:..........;;";
  constexpr size_t ssid_at = sizeof("WIFI:T:WPA;S:") - 1;
  constexpr size_t password_at = ssid_at + sizeof(ssid) - 1 + sizeof(";P:") - 1;
  uint8_t payload[kJoinQrBytes]{};
  std::memcpy(payload, pattern, sizeof(pattern) - 1);
  std::memcpy(payload + ssid_at, ssid, sizeof(ssid) - 1);
  std::memcpy(payload + password_at, password, sizeof(password) - 1);
  const bool encoded = qrcodegen_encodeBinary(payload, sizeof(pattern) - 1, qr,
      qrcodegen_Ecc_QUARTILE, kJoinQrVersion, kJoinQrVersion, qrcodegen_Mask_AUTO, false);
  mbedtls_platform_zeroize(payload, sizeof(payload));
  return encoded;
}
}
