// SPDX-License-Identifier: MIT
// One scan per fresh station and default event loop. No stack pointer is
// exposed to the event task, even if observer removal fails.
#pragma once
#include <atomic>
#include <cstdint>
#include <esp_event.h>
#include <esp_wifi.h>

// Xtensa retains .eh_frame entries even for discarded functions. These
// C ABI leaves cannot unwind. Keep the SDK's flags for all other code.
#ifdef __XTENSA__
#pragma GCC push_options
#pragma GCC optimize ("no-exceptions")
#endif

namespace {
std::atomic<std::int32_t> scan_status{0};

void note_scan(void*, esp_event_base_t, std::int32_t, void* data) {
  auto* done = static_cast<const wifi_event_sta_scan_done_t*>(data);
  scan_status.store(done && done->status == 0 ? 1 : -1);
}
}

extern "C" std::int32_t newt_wifi_scan_observe() {
  scan_status.store(0);
  return esp_event_handler_register(WIFI_EVENT, WIFI_EVENT_SCAN_DONE, note_scan, nullptr);
}
extern "C" std::int32_t newt_wifi_scan_begin() {
  wifi_scan_config_t cfg{};
  // Leave room for a full channel sweep in the short discovery window.
  cfg.scan_time.active.max = 30;
  return esp_wifi_scan_start(&cfg, false);
}
extern "C" std::int32_t newt_wifi_scan_status() { return scan_status.load(); }
extern "C" std::int32_t newt_wifi_scan_stop() { return esp_wifi_scan_stop(); }
extern "C" std::int32_t newt_wifi_scan_unobserve() {
  return esp_event_handler_unregister(WIFI_EVENT, WIFI_EVENT_SCAN_DONE, note_scan);
}

#ifdef __XTENSA__
#pragma GCC pop_options
#endif
