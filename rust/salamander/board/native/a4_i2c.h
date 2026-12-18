// SPDX-License-Identifier: MIT
#pragma once

#if !defined(FREEINK_DEVICE_EEGO_A4) || !FREEINK_DEVICE_EEGO_A4 || (defined(FREEINK_DEVICE_X3) && FREEINK_DEVICE_X3)
#error "Salamander's A4 I2C port requires an A4 build"
#endif
#include "../../device/native/target_contract.h"
#include <stddef.h>
#include <stdint.h>
#include <esp_err.h>
#include <freertos/FreeRTOS.h>
#include <freertos/task.h>

namespace salamander::a4_i2c {

enum class Peripheral : uint8_t { Touch, Clock, Frontlight, BatteryGauge };

// Call on the boot task before starting clients. All A4 traffic on this
// controller goes through this port, including SDK driver register accesses.
esp_err_t begin();

// The UI task must not park the panel producer while it owns the bus.
void suspend_panel_task(TaskHandle_t task);

// Committed sleep only. All clients are retired or suspended.
void end_for_sleep();

// Reserve the bus for one peripheral's long multi-transaction sequence.
// Calls for other peripherals wait for end_lease instead of interleaving
// with it or timing out against it. Lease on the task that makes those
// calls, so none is already waiting for the mutex when the lease begins.
void lease(Peripheral peripheral);
void end_lease();
// Waits out another peripheral's lease. Every transfer does; a client also
// does before switching its own supply, which would glitch a transfer.
void await_lease(Peripheral peripheral);
// Whether another peripheral's lease would make that wait.
bool leased_away(Peripheral peripheral);

struct WriteStep {
    const uint8_t* bytes;
    size_t count;
};

// Task-only calls. ESP_ERR_TIMEOUT can mean the bus was occupied by another
// client. A read with valid storage clears its output on error. Writes are never replayed.
esp_err_t probe(Peripheral peripheral);
esp_err_t write(Peripheral peripheral, const uint8_t* bytes, size_t count);
// Execute a bounded sequence of writes under one bus lock without releasing
// the bus between steps; stops immediately on the first failing transfer.
esp_err_t write_sequence(Peripheral peripheral, const WriteStep* steps, size_t step_count);
esp_err_t read_register(Peripheral peripheral, uint8_t reg, uint8_t* bytes, size_t count);

}  // namespace salamander::a4_i2c
