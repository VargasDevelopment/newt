// SPDX-License-Identifier: MIT
#pragma once
typedef int esp_err_t;
enum { ESP_OK = 0, ESP_FAIL = -1, ESP_ERR_INVALID_STATE = 0x103 };
esp_err_t esp_crt_bundle_attach(void* conf);
