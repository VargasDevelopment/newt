// SPDX-License-Identifier: MIT
#pragma once

namespace salamander::a4 {

// After nb_finish_power_capture: the RTC domain keeps the Power key pulled
// down for EXT1 wake.
void route_power_wake();

}  // namespace salamander::a4
