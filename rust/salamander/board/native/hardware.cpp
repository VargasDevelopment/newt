// SPDX-License-Identifier: MIT
#include "hardware.h"

#if !FREEINK_DEVICE_EEGO_A4
#include <BatteryMonitor.h>
#endif
#include <BoardConfig.h>
#include <Esp.h>
#include <esp_mac.h>
#include <esp_random.h>
#include <freertos/FreeRTOS.h>
#include <freertos/task.h>
#ifdef NEWT_HUB_ENABLED
#include "p256.h"
#include "hub_crypto.h"
#include "radio.h"
#endif

#if FREEINK_DEVICE_EEGO_A4
#include <esp_attr.h>
#include <esp_system.h>
#include "../../input/native/a4_input_compile_contract.h"
#include "a4_peripherals.h"
#else
static_assert(FREEINK_DEVICE_X3 && !FREEINK_DEVICE_X4);
#endif
#if !FREEINK_DEVICE_EEGO_A4
static_assert(sizeof(BatteryMonitor) == 12 && alignof(BatteryMonitor) == 4,
              "same pinned SDK owner as frozen main.cpp");
#endif
static_assert(sizeof(StackType_t) == 1 && sizeof(UBaseType_t) == sizeof(uint32_t),
              "pinned ESP-IDF stack watermark is already bytes");
static_assert(sizeof(esp_err_t) == sizeof(int32_t));
#if defined(CONFIG_SOC_IEEE802154_SUPPORTED) && CONFIG_SOC_IEEE802154_SUPPORTED
#error "X3 factory identity uses the pinned C3 six-byte MAC"
#endif
namespace {
// The one boot-lifetime SDK instance replaces main.cpp's owner in Y only.
// Its SDK-owned Wire initialization/state is not copied or wrapped here.
#if FREEINK_DEVICE_EEGO_A4
static_assert(BoardConfig::EEGO_A4.batteryChargeStatusActiveHigh);
RTC_NOINIT_ATTR uint32_t a4BatteryWords[NB_A4_BATTERY_RTC_WORDS];
static_assert(sizeof(a4BatteryWords) == 16);
bool a4BatteryBootChecked = false;
using salamander::a4::GaugeRead;
static_assert(salamander::a4::GaugeRegisters == NB_A4_GAUGE_REGISTERS);
static_assert(uint8_t(GaugeRead::Registers) == NB_A4_GAUGE_READ &&
              uint8_t(GaugeRead::Failed) == NB_A4_GAUGE_FAILED &&
              uint8_t(GaugeRead::Deferred) == NB_A4_GAUGE_DEFERRED &&
              uint8_t(GaugeRead::Unidentified) == NB_A4_GAUGE_UNIDENTIFIED);

bool a4_reset_preserves_battery() {
    const auto reason = esp_reset_reason();
    return reason == ESP_RST_SW || reason == ESP_RST_DEEPSLEEP;
}

uint16_t a4_sample_millivolts() {
    constexpr auto& profile = BoardConfig::EEGO_A4;
    const float scaled = float(analogReadMilliVolts(profile.batteryAdc)) * profile.batteryDividerMultiplier;
    if (scaled <= 0.0f) return 0;
    if (scaled >= 65535.0f) return 65535;
    return uint16_t(scaled + 0.5f);
}
#else
BatteryMonitor battery;
#endif
}

int32_t nb_hw_read_battery(struct nb_hw_battery *out) {
    if (!out) return NB_HW_NULL;
#if FREEINK_DEVICE_EEGO_A4
    constexpr auto& profile = BoardConfig::EEGO_A4;
    pinMode(profile.batteryChargeStatus, INPUT);
    const auto charging = [] { return uint8_t(digitalRead(profile.batteryChargeStatus) == HIGH); };
    const bool discard_retained = !a4BatteryBootChecked && !a4_reset_preserves_battery();
    a4BatteryBootChecked = true;
    uint8_t charging_high = 0;
    // Only on a gauge-less unit does GPIO6 power the GPIO10 divider. A gauged
    // unit's GPIO6 powers the card, and a boot probe fault cannot tell which,
    // so neither reads the ADC: a failed or unidentified gauge is unknown.
    if (salamander::a4::gauge_presence() == salamander::a4::GaugePresence::Absent) {
        uint16_t samples[NB_A4_BATTERY_SAMPLES];
        for (auto& sample : samples) {
            sample = a4_sample_millivolts();
            charging_high += charging();
        }
        return nb_a4_battery_stabilize(samples, charging_high, uint8_t(discard_retained), a4BatteryWords, out);
    }
    for (int i = 0; i < NB_A4_BATTERY_SAMPLES; ++i) charging_high += charging();
    uint8_t registers[NB_A4_GAUGE_REGISTERS];
    const auto read = salamander::a4::read_gauge(registers);
    return nb_a4_battery_gauge(registers, uint8_t(read), charging_high, uint8_t(discard_retained),
                               a4BatteryWords, out);
#else
    const auto status = battery.readStatus();
    *out = {status.percentage, status.millivolts,
            uint8_t(status.percentageKnown), uint8_t(status.millivoltsKnown),
            uint8_t(status.chargingKnown), uint8_t(status.charging)};
    return NB_HW_OK;
#endif
}

int32_t nb_hw_free_heap(uint32_t *out) {
    if (!out) return NB_HW_NULL;
    *out = ESP.getFreeHeap();
    return NB_HW_OK;
}

int32_t nb_hw_min_free_heap(uint32_t *out) {
    if (!out) return NB_HW_NULL;
    *out = ESP.getMinFreeHeap();
    return NB_HW_OK;
}

int32_t nb_hw_largest_heap_block(uint32_t *out) {
    if (!out) return NB_HW_NULL;
    *out = ESP.getMaxAllocHeap();
    return NB_HW_OK;
}

int32_t nb_hw_current_task_stack_low(uint32_t *out) {
    if (!out) return NB_HW_NULL;
#if INCLUDE_uxTaskGetStackHighWaterMark == 1
    *out = uxTaskGetStackHighWaterMark(nullptr);
    return NB_HW_OK;
#else
    return NB_HW_UNAVAILABLE;
#endif
}

int32_t nb_hw_factory_mac(struct nb_hw_factory_mac *out) {
    if (!out) return NB_HW_NULL;
    // Initialize primitive bytes even if the SDK fails without writing them.
    // Rust checks sdk_status before returning any identity bytes to its caller.
    *out = {};
    out->sdk_status = esp_efuse_mac_get_default(out->bytes);
    return NB_HW_OK;
}

int32_t nb_hw_random_word(uint32_t *out) {
    if (!out) return NB_HW_NULL;
    *out = esp_random();
    return NB_HW_OK;
}
