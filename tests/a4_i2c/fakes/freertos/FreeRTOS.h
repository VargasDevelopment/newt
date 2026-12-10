// SPDX-License-Identifier: MIT
#pragma once
using TickType_t = unsigned;
constexpr TickType_t pdMS_TO_TICKS(unsigned ms) { return ms; }
constexpr bool pdTRUE = true;
constexpr bool pdPASS = true;
using portMUX_TYPE = bool;
constexpr portMUX_TYPE portMUX_INITIALIZER_UNLOCKED = false;
void portENTER_CRITICAL(portMUX_TYPE*);
void portEXIT_CRITICAL(portMUX_TYPE*);
constexpr TickType_t portMAX_DELAY = ~TickType_t{0};
