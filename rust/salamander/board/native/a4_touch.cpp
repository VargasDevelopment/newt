// SPDX-License-Identifier: MIT
#include "a4_peripherals.h"

#include <Arduino.h>
#include <driver/gpio.h>

#include "BoardConfig.h"
#include "gsl/EegoA4GslFirmware.h"

namespace salamander::a4 {
namespace {

constexpr auto Touch = a4_i2c::Peripheral::Touch;
constexpr auto& Board = BoardConfig::EEGO_A4;
constexpr auto ResetPin = Board.touch.reset;
static_assert(ResetPin >= 0);
bool ready;
// Maximum digitizer coordinates from the pinned SDK's GSL calibration.
constexpr unsigned RawXMax = 920;
constexpr unsigned RawYMax = 680;

struct Step {
    uint8_t reg;
    uint8_t value;
    uint8_t wait_ms;
    uint8_t bytes = 1;
};

constexpr Step Reset[] = {{0xe0, 0x88, 20}, {0x80, 3, 5}, {0xe4, 4, 5}, {0xe0, 0, 20}};
constexpr Step Clear[] = {{0xe0, 0x88, 20}, {0xe4, 4, 10}, {0xbc, 0, 10, 4}};
constexpr Step Start[] = {{0xe0, 0, 10}};

template <size_t N>
esp_err_t run(const Step (&steps)[N]) {
    for (const auto& step : steps) {
        const uint8_t packet[] = {step.reg, step.value, 0, 0, 0};
        const auto result = a4_i2c::write(Touch, packet, 1 + step.bytes);
        if (result != ESP_OK) return result;
        delay(step.wait_ms);
    }
    return ESP_OK;
}

esp_err_t upload() {
    for (const auto& entry : freeink::EEGO_A4_GSL_FIRMWARE) {
        const uint8_t packet[] = {
            entry.reg, uint8_t(entry.value), uint8_t(entry.value >> 8),
            uint8_t(entry.value >> 16), uint8_t(entry.value >> 24),
        };
        const auto result = a4_i2c::write(Touch, packet, entry.reg == 0xf0 ? 2 : 5);
        if (result != ESP_OK) return result;
    }
    return ESP_OK;
}

esp_err_t verify() {
    uint8_t status[4];
    const auto result = a4_i2c::read_register(Touch, 0xb0, status, sizeof(status));
    if (result != ESP_OK) return result;
    for (const auto byte : status) {
        if (byte != 0x5a) return ESP_ERR_INVALID_RESPONSE;
    }
    return ESP_OK;
}

esp_err_t load_firmware() {
    auto result = a4_i2c::probe(Touch);
    if (result != ESP_OK) return result;

    // Pinned FreeInk InputManager's GSLX680 reset/upload/start sequence.
    if ((result = run(Reset)) != ESP_OK || (result = run(Clear)) != ESP_OK ||
        (result = run(Clear)) != ESP_OK || (result = run(Reset)) != ESP_OK ||
        (result = run(Clear)) != ESP_OK || (result = upload()) != ESP_OK ||
        (result = run(Start)) != ESP_OK || (result = run(Clear)) != ESP_OK ||
        (result = run(Start)) != ESP_OK) return result;
    delay(30);
    result = verify();
    if (result != ESP_ERR_INVALID_RESPONSE) return result;
    if ((result = run(Clear)) != ESP_OK || (result = run(Start)) != ESP_OK) return result;
    return verify();
}

}  // namespace

esp_err_t begin_touch() {
    if (ready) return ESP_ERR_INVALID_STATE;
    auto result = a4_i2c::begin();
    if (result != ESP_OK) return result;

    result = gpio_hold_dis(static_cast<gpio_num_t>(ResetPin));
    if (result != ESP_OK) return result;
    pinMode(ResetPin, OUTPUT);
    digitalWrite(ResetPin, LOW);
    delay(20);
    digitalWrite(ResetPin, HIGH);
    delay(50);

    result = load_firmware();
    ready = result == ESP_OK;
    if (!ready) digitalWrite(ResetPin, LOW);
    return result;
}

Contact poll_touch(TouchPoint& point) {
    point = {};
    if (!ready) return Contact::Invalid;
    uint8_t frame[24];
    if (a4_i2c::read_register(Touch, 0x80, frame, sizeof(frame)) != ESP_OK) return Contact::Invalid;
    if (frame[0] == 0) return Contact::Lift;
    if (frame[0] != 1) return Contact::Invalid;

    const uint16_t y_word = uint16_t(frame[5]) << 8 | frame[4];
    const uint16_t x_word = uint16_t(frame[7]) << 8 | frame[6];
    if (x_word == 0x03a0 && y_word == 0x1020) return Contact::HomeKey;
    const uint16_t x = x_word & 0xfff;
    const uint16_t y = y_word & 0xfff;
    const auto clamped_x = x > RawXMax ? RawXMax : x;
    const auto clamped_y = y > RawYMax ? RawYMax : y;
    point.x = (RawXMax - clamped_x) * (Board.displayWidth - 1) / RawXMax;
    point.y = (Board.displayHeight - 1) - clamped_y * unsigned(Board.displayHeight - 1) / RawYMax;
    return Contact::Panel;
}

}  // namespace salamander::a4
