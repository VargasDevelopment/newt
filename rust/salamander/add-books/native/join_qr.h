// SPDX-License-Identifier: MIT
#pragma once

#include <cstddef>
#include <cstring>
#include <mbedtls/platform_util.h>

#include "../vendor/qrcodegen/qrcodegen.c"

namespace newt::add_books {
constexpr int kJoinQrVersion = 4;
constexpr int kJoinQrBytes = qrcodegen_BUFFER_LEN_FOR_VERSION(kJoinQrVersion);

inline bool join_qr(const char* ssid, const char* password, uint8_t (&qr)[kJoinQrBytes]) {
  // Wi-Fi QR fields escape backslash, semicolon, comma, colon and quotes.
  char payload[112] = "WIFI:T:WPA;S:";
  size_t length = sizeof("WIFI:T:WPA;S:") - 1;
  auto field = [&](const char* value, const char* suffix) {
    for (; *value; ++value) {
      const bool escape = std::strchr("\\;,:\"", *value) != nullptr;
      if (length + (escape ? 2 : 1) >= sizeof(payload)) return false;
      if (escape) payload[length++] = '\\';
      payload[length++] = *value;
    }
    const auto suffix_length = std::strlen(suffix);
    if (length + suffix_length >= sizeof(payload)) return false;
    std::memcpy(payload + length, suffix, suffix_length + 1);
    length += suffix_length;
    return true;
  };
  uint8_t scratch[kJoinQrBytes]{};
  const bool encoded = field(ssid, ";P:") && field(password, ";;")
      && qrcodegen_encodeText(payload, scratch, qr, qrcodegen_Ecc_QUARTILE,
          kJoinQrVersion, kJoinQrVersion, qrcodegen_Mask_AUTO, false);
  mbedtls_platform_zeroize(payload, sizeof(payload));
  mbedtls_platform_zeroize(scratch, sizeof(scratch));
  return encoded;
}
}
