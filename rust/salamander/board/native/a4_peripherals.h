// SPDX-License-Identifier: MIT
#pragma once

#include "a4_i2c.h"

namespace salamander::a4 {

struct ClockTime {
    uint16_t year;
    uint8_t month, day, weekday, hour, minute, second;
};

void discard_boot_clock();
esp_err_t begin_clock();
esp_err_t read_clock(ClockTime& out);
esp_err_t write_clock(const ClockTime& time);

// The boot probe's answer about the CW2015 fuel gauge. Unidentified is a bus
// fault, which cannot tell whether GPIO6 drives the ADC divider or the card.
enum class GaugePresence : uint8_t { Unidentified, Absent, Present };

// Boot task, from begin_board_bus with the probe's result, before any other
// client starts. A present gauge gets stock's one-time setup.
void begin_gauge(esp_err_t probe);
GaugePresence gauge_presence();

// Mirrors hardware.h's nb_a4_gauge_status.
enum class GaugeRead : uint8_t { Registers, Failed, Deferred, Unidentified };
// CW2015 VCELL..CONFIG (0x02..0x08), then MODE (0x0A).
constexpr size_t GaugeRegisters = 8;
// UI task. Without a present gauge it answers Unidentified or Failed with no
// bus traffic, and it defers rather than wait out the touch upload's lease.
// Zeroed unless read.
GaugeRead read_gauge(uint8_t (&registers)[GaugeRegisters]);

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

// Boot task only, before starting the input producer. Arms touch; the
// firmware upload waits for start_touch.
esp_err_t begin_touch();
// UI task. Starts the ~1.2 s upload of armed touch on the other core. Other
// I2C clients wait for it through the bus lease, except the gauge read, which
// defers instead. Later calls do nothing.
void start_touch();
// UI task, before bus teardown or restart. Disarms touch that never started
// loading, or waits for a running upload to finish.
void join_touch();
// UI task. Starts any armed upload and waits for it to end.
void finish_touch();
// Invalid until the upload is verified.
Contact poll_touch(TouchPoint& point);

}  // namespace salamander::a4
