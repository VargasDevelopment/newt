// SPDX-License-Identifier: MIT
// The one place Newt starts the Wi-Fi radio. The board's transmit-power
// ceiling (BoardProfile::wifiMaxTxPower) only takes effect after
// esp_wifi_start, so it is applied here, before any caller can scan, join or
// serve. A refused ceiling stops the radio again and reports a failed start:
// every caller already cleans up a failed start as a radio that is not
// running, so the board never stays on the air above its ceiling.
#pragma once
#include <BoardConfig.h>
#include <esp_wifi.h>

namespace salamander {

// Each Newt image builds one board, so the build's default profile is the one
// that runs. The X3's UC8279d sibling, selected at boot, must share its cap.
inline constexpr uint8_t kWifiMaxTxPower = BoardConfig::DEFAULT_DEVICE.wifiMaxTxPower;
#if FREEINK_DEVICE_X3
static_assert(BoardConfig::XTEINK_X3_UC8279.wifiMaxTxPower == kWifiMaxTxPower);
#endif
static_assert(kWifiMaxTxPower == 0 || (kWifiMaxTxPower >= 8 && kWifiMaxTxPower <= 84),
              "esp_wifi_set_max_tx_power takes 0.25 dBm steps in [8, 84]");

#if FREEINK_DEVICE_EEGO_A4
namespace a4 { void finish_touch(); }
#endif

inline esp_err_t start_wifi() {
#if FREEINK_DEVICE_EEGO_A4
    // The touch firmware upload ends before the radio starts.
    a4::finish_touch();
#endif
    const esp_err_t started = esp_wifi_start();
    // 0 keeps the radio default and compiles to the bare start.
    if constexpr (kWifiMaxTxPower != 0) {
        if (started != ESP_OK) return started;
        const esp_err_t capped = esp_wifi_set_max_tx_power(kWifiMaxTxPower);
        if (capped != ESP_OK) {
            // If this stop also fails, the caller's deinit is refused and its
            // stuck-radio path restarts the chip, which also ends transmission.
            esp_wifi_stop();
            return capped;
        }
    }
    return started;
}

}  // namespace salamander
