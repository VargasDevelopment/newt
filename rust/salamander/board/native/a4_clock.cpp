// SPDX-License-Identifier: MIT
#include "a4_peripherals.h"

namespace salamander::a4 {
namespace {

constexpr auto Clock = a4_i2c::Peripheral::Clock;
constexpr uint8_t TimeRegister = 0x02;
constexpr uint8_t VoltageLow = 0x80;
constexpr uint8_t Century1900 = 0x80;

uint8_t encode(uint8_t number) { return (number / 10) * 16 + number % 10; }

bool decode(uint8_t bcd, uint8_t& number) {
    if ((bcd >> 4) > 9 || (bcd & 15) > 9) return false;
    number = (bcd >> 4) * 10 + (bcd & 15);
    return true;
}

bool valid(const ClockTime& time) {
    if (time.year < 1900 || time.year > 2099 || time.month < 1 || time.month > 12 ||
        time.weekday > 6 || time.hour > 23 || time.minute > 59 || time.second > 59) return false;
    constexpr uint8_t Days[] = {31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31};
    const bool leap = time.year % 4 == 0 && time.year != 1900;
    return time.day >= 1 && time.day <= Days[time.month - 1] + (time.month == 2 && leap);
}

}  // namespace

esp_err_t read_clock(ClockTime& out) {
    out = {};
    uint8_t raw[7];
    const auto result = a4_i2c::read_register(Clock, TimeRegister, raw, sizeof(raw));
    if (result != ESP_OK) return result;
    ClockTime time{};
    uint8_t year;
    if ((raw[0] & VoltageLow) || !decode(raw[0] & 0x7f, time.second) ||
        !decode(raw[1] & 0x7f, time.minute) || !decode(raw[2] & 0x3f, time.hour) ||
        !decode(raw[3] & 0x3f, time.day) ||
        !decode(raw[5] & 0x1f, time.month) || !decode(raw[6], year)) return ESP_ERR_INVALID_RESPONSE;
    time.weekday = raw[4] & 7;
    time.year = (raw[5] & Century1900 ? 1900 : 2000) + year;
    if (!valid(time)) return ESP_ERR_INVALID_RESPONSE;
    out = time;
    return ESP_OK;
}

esp_err_t write_clock(const ClockTime& time) {
    if (!valid(time)) return ESP_ERR_INVALID_ARG;
    const uint8_t packet[] = {
        TimeRegister, encode(time.second), encode(time.minute), encode(time.hour),
        encode(time.day), time.weekday,
        uint8_t(encode(time.month) | (time.year < 2000 ? Century1900 : 0)),
        encode(time.year % 100),
    };
    return a4_i2c::write(Clock, packet, sizeof(packet));
}

}  // namespace salamander::a4
