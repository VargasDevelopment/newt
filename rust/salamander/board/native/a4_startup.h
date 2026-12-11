// SPDX-License-Identifier: MIT
#pragma once
#include <Arduino.h>
#include <BoardConfig.h>
#include <driver/gpio.h>
#include "a4_peripherals.h"
#include "a4_power.h"

namespace salamander::a4 {

// A degraded bus leaves the display, card and physical keys usable.
inline void begin_board_bus() {
    if (a4_i2c::begin() != ESP_OK) return;
    bool present = false;
    probe_frontlight(present);
}

inline void prepare_peripherals_for_sleep() {
    constexpr auto& profile = BoardConfig::EEGO_A4;
    set_frontlight(false, 0, 0);
    constexpr uint8_t sleep[] = {0xe0, 0x88};
    a4_i2c::write(a4_i2c::Peripheral::Touch, sleep, sizeof(sleep));
    a4_i2c::end_for_sleep();
    pinMode(profile.touch.sda, INPUT);
    pinMode(profile.touch.scl, INPUT);
    pinMode(profile.touch.reset, OUTPUT);
    digitalWrite(profile.touch.reset, LOW);
    gpio_hold_en(static_cast<gpio_num_t>(profile.touch.reset));
    pinMode(profile.i2cFrontlight.enable, OUTPUT);
    digitalWrite(profile.i2cFrontlight.enable, LOW);
    gpio_hold_en(static_cast<gpio_num_t>(profile.i2cFrontlight.enable));
    // The sleep tail's key capture has ended; EXT1 now needs the RTC pad.
    route_power_wake();
    // Keep the S3 alive for EXT1 wake through the battery latch.
    gpio_hold_en(static_cast<gpio_num_t>(profile.power.latch0));
}

}
