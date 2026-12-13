// SPDX-License-Identifier: MIT
#pragma once

#include "a4_i2c.h"

namespace salamander::a4 {

struct ClockTime {
    uint16_t year;
    uint8_t month, day, weekday, hour, minute, second;
};

esp_err_t begin_clock();
esp_err_t read_clock(ClockTime& out);
esp_err_t write_clock(const ClockTime& time);

// Mirrors Core's frontlight::Capability and nb_frontlight_capability.
enum class FrontlightCapability : uint8_t { None = 0, BrightnessOnly = 1, DualBankWarmth = 2 };

// The boot task owns the frontlight enable pin and all frontlight calls.
esp_err_t probe_frontlight(bool& present);
FrontlightCapability frontlight_capability();
// Percentages. Disabled or zero brightness cuts the enable pin; an absent
// light accepts only that. Warmth mixes the warm and cool banks.
esp_err_t set_frontlight(bool enabled, uint8_t brightness, uint8_t warmth);

enum class Contact : uint8_t { Invalid, ReadError, Filtered, Lift, Panel, HomeKey };

// Panel-native landscape coordinates, before Newt's orientation transform.
struct TouchPoint {
    uint16_t x, y;
};

// Boot task only, before starting the input producer.
esp_err_t begin_touch();
Contact poll_touch(TouchPoint& point);

}  // namespace salamander::a4
