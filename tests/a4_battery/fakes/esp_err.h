// SPDX-License-Identifier: MIT
#pragma once
#include <cstdint>
using esp_err_t = int32_t;
enum : esp_err_t { ESP_OK = 0, ESP_ERR_INVALID_STATE = 0x103, ESP_ERR_NOT_FOUND = 0x105, ESP_ERR_TIMEOUT = 0x107 };
