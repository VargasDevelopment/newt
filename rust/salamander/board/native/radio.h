// SPDX-License-Identifier: MIT
// Private Hub images only: Wi-Fi power saving, for hub_radio.rs. Included
// once, by hardware.cpp.
#pragma once
#ifndef NEWT_HUB_ENABLED
#error "radio.h is Hub code: include it only where NEWT_HUB_ENABLED (newt_hub.h)"
#endif
#include <esp_wifi.h>
#include <cstdint>

// Off for the rest of the join. Whether the C3's generator is still a true
// source under power saving is open, so the Hub draws only with it off.
extern "C" std::int32_t nb_wifi_power_save_off() { return esp_wifi_set_ps(WIFI_PS_NONE); }
