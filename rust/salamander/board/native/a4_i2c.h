// SPDX-License-Identifier: MIT
#pragma once

#if !defined(FREEINK_DEVICE_EEGO_A4) || !FREEINK_DEVICE_EEGO_A4 || (defined(FREEINK_DEVICE_X3) && FREEINK_DEVICE_X3)
#error "Salamander's A4 I2C port requires an A4 build"
#endif
#include <stddef.h>
#include <stdint.h>
#include <esp_err.h>

namespace salamander::a4_i2c {

enum class Peripheral : uint8_t { Touch, Clock, Frontlight };

// Call on the boot task before starting clients. All A4 traffic on this
// controller goes through this port, including SDK driver register accesses.
esp_err_t begin();

// Task-only calls. ESP_ERR_TIMEOUT can mean the bus was occupied by another
// client. A read with valid storage clears its output on error. Writes are never replayed.
esp_err_t probe(Peripheral peripheral);
esp_err_t write(Peripheral peripheral, const uint8_t* bytes, size_t count);
esp_err_t read_register(Peripheral peripheral, uint8_t reg, uint8_t* bytes, size_t count);

}  // namespace salamander::a4_i2c
