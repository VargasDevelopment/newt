// SPDX-License-Identifier: MIT
#pragma once
#include <cstdint>

namespace salamander::a4 {

// After nb_finish_power_capture: the RTC domain keeps the Power key pulled
// down for EXT1 wake.
void route_power_wake();

constexpr bool battery_power_wake(uint64_t pins, unsigned power, bool charging, bool connected) {
    return !charging && !connected && pins == (1ULL << power);
}

}  // namespace salamander::a4
