// SPDX-License-Identifier: MIT
#pragma once
#include <esp_err.h>
#include <stdint.h>
inline uint32_t fake_mac_uid = 0xBB0409;
inline esp_err_t esp_efuse_mac_get_default(uint8_t mac[6]) {
    mac[3] = static_cast<uint8_t>(fake_mac_uid >> 16);
    mac[4] = static_cast<uint8_t>(fake_mac_uid >> 8);
    mac[5] = static_cast<uint8_t>(fake_mac_uid);
    return ESP_OK;
}
