// SPDX-License-Identifier: MIT
// The pinned IDF Wi-Fi calls the start helper makes, recorded by start_test.cpp.
#pragma once
#include <stdint.h>
typedef int esp_err_t;
#define ESP_OK 0
#define ESP_ERR_INVALID_ARG 0x102
#define ESP_ERR_WIFI_NOT_INIT 0x3001
esp_err_t esp_wifi_start();
esp_err_t esp_wifi_stop();
esp_err_t esp_wifi_set_max_tx_power(int8_t power);
