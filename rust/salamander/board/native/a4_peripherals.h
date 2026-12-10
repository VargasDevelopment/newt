// SPDX-License-Identifier: MIT
#pragma once

#include "a4_i2c.h"

namespace salamander::a4 {

struct ClockTime {
    uint16_t year;
    uint8_t month, day, weekday, hour, minute, second;
};

esp_err_t read_clock(ClockTime& out);
esp_err_t write_clock(const ClockTime& time);

// The boot task owns the frontlight enable pin and all frontlight calls.
esp_err_t probe_frontlight(bool& present);
// Use after a successful presence probe. Zero cuts the enable pin.
esp_err_t set_frontlight(uint8_t percent);

enum class Contact : uint8_t { Invalid, Lift, Panel, HomeKey };

// Panel-native landscape coordinates, before Newt's orientation transform.
struct TouchPoint {
    uint16_t x, y;
};

// Boot task only, before starting the input producer.
esp_err_t begin_touch();
Contact poll_touch(TouchPoint& point);

}  // namespace salamander::a4
