// SPDX-License-Identifier: MIT
#include "a4_peripherals.h"

#include <Arduino.h>

#include "BoardConfig.h"
#include <EegoDeviceId.h>
#include <EegoUnlitUnits.h>

namespace salamander::a4 {
namespace {

constexpr auto Frontlight = a4_i2c::Peripheral::Frontlight;
constexpr auto Enable = BoardConfig::EEGO_A4.i2cFrontlight.enable;
bool configured;
bool available;

void power_off() {
    digitalWrite(Enable, LOW);
    configured = false;
}

esp_err_t write_register(uint8_t reg, uint8_t value) {
    const uint8_t packet[] = {reg, value};
    return a4_i2c::write(Frontlight, packet, sizeof(packet));
}

// Full masks are whole registers. Partial masks preserve the SDK's
// feedback, reserved and current-register bits.
esp_err_t configure_bank_a(uint8_t level) {
    struct Setting { uint8_t reg, mask, value; };
    const Setting settings[] = {
        {0x50, 0xff, 3}, {0x01, 0x07, 0}, {0x02, 0xff, 0x38},
        {0x05, 0x1f, 0x10}, {0x00, 0x9f, 0},
        {0x03, 0xff, level}, {0x04, 0xff, 0}, {0x00, 0x04, 0x04},
    };
    for (const auto& setting : settings) {
        uint8_t value = setting.value;
        if (setting.mask != 0xff) {
            uint8_t old = 0;
            const auto result = a4_i2c::read_register(Frontlight, setting.reg, &old, 1);
            if (result != ESP_OK) return result;
            value |= old & ~setting.mask;
        }
        const auto result = write_register(setting.reg, value);
        if (result != ESP_OK) return result;
        if (setting.mask == 0x9f) delay(2);  // Settle after exiting software sleep.
    }
    return ESP_OK;
}

}  // namespace

esp_err_t probe_frontlight(bool& present) {
    present = false;
    const auto begun = a4_i2c::begin();
    if (begun != ESP_OK) return begun;
#ifdef ESP_PLATFORM
    gpio_hold_dis(static_cast<gpio_num_t>(Enable));
#endif
    pinMode(Enable, OUTPUT);
    digitalWrite(Enable, HIGH);
    delay(2);
    const auto result = a4_i2c::probe(Frontlight);
    power_off();
    uint32_t uid = 0;
    present = available = result == ESP_OK &&
        !(freeink::readEegoA4Uid(uid) && freeink::eegoA4UidHasNoFrontlight(uid));
    return result == ESP_ERR_NOT_FOUND ? ESP_OK : result;
}

esp_err_t set_frontlight(uint8_t percent) {
    if (percent > 100) return ESP_ERR_INVALID_ARG;
    if (!available) return percent == 0 ? ESP_OK : ESP_ERR_NOT_FOUND;
    if (percent == 0) {
        power_off();
        return ESP_OK;
    }

    const auto level = uint8_t(percent == 1 ? 4 : percent * 255u / 100);
    // A missed update can be retried without extinguishing the current light.
    if (configured) return write_register(0x03, level);
    digitalWrite(Enable, HIGH);
    delay(2);
    const auto result = configure_bank_a(level);
    if (result == ESP_OK) configured = true;
    else power_off();
    return result;
}

}  // namespace salamander::a4
