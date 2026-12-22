// SPDX-License-Identifier: MIT
#pragma once
#include <Arduino.h>
#include <BoardConfig.h>
#include <driver/gpio.h>
#include "a4_peripherals.h"
#include "a4_power.h"

namespace salamander::a4 {

// A short Power tap may already be over. Keep any prior sleep hold on the
// battery latch until the reset GPIO is driving it high itself, then re-lock
// the RTC hold so warm restarts, panics, and sleep cannot drop the rail.
inline void assert_power_latch() {
    constexpr auto latch = static_cast<gpio_num_t>(BoardConfig::EEGO_A4.power.latch0);
    gpio_set_level(latch, HIGH);
    gpio_set_direction(latch, GPIO_MODE_OUTPUT);
    gpio_hold_dis(latch);
    gpio_hold_en(latch);
}

// GPIO6 enables the panel/ADC on one revision and powers SD on the other.
inline void select_gpio6(esp_err_t gauge) {
    auto& board = BoardConfig::ACTIVE;
    if (gauge == ESP_OK) {
        board.sd.powerEnable = board.display.powerEnable;
        board.sd.powerActiveHigh = false;
    }
    // A transport failure cannot identify which rail GPIO6 drives.
    if (gauge != ESP_ERR_NOT_FOUND) board.display.powerEnable = BoardConfig::PIN_UNASSIGNED;
}

inline void begin_board_bus() {
    const auto begun = a4_i2c::begin();
    // A bus that failed to start says nothing about the gauge, even when its
    // error is the ESP_ERR_NOT_FOUND a probe NACK would return.
    const auto gauge = begun == ESP_OK ? a4_i2c::probe(a4_i2c::Peripheral::BatteryGauge) : ESP_ERR_INVALID_STATE;
    select_gpio6(gauge);
    begin_gauge(gauge);
    if (begun != ESP_OK) return;
    begin_clock();
    bool present = false;
    probe_frontlight(present);
}

inline void prepare_peripherals_for_sleep() {
    constexpr auto& profile = BoardConfig::EEGO_A4;
    // A later upload would release touch reset and use the torn-down bus.
    discard_boot_clock();
    join_touch();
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
