// SPDX-License-Identifier: MIT
// Host driver for real hardware.cpp (A4 branch) + Rust nb_a4_battery_stabilize
// across real process restarts with persisted RTC_NOINIT_ATTR storage.
#include "hardware.h"

#include <BoardConfig.h>
#include <Esp.h>
#include <esp_attr.h>
#include <esp_mac.h>
#include <esp_random.h>
#include <esp_system.h>
#include <freertos/FreeRTOS.h>
#include <freertos/task.h>
#include <sdkconfig.h>

#include <cassert>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>

FakeEsp ESP;

extern "C" uint32_t __start_newt_test_rtc[];
extern "C" uint32_t __stop_newt_test_rtc[];

namespace {

esp_reset_reason_t g_reset = ESP_RST_POWERON;
bool g_charge_pin_configured = false;
int g_charge_levels[NB_A4_BATTERY_SAMPLES] = {};
size_t g_charge_index = 0;
uint32_t g_adc_samples[NB_A4_BATTERY_SAMPLES] = {};
size_t g_adc_index = 0;

esp_reset_reason_t parse_reset(const char *name) {
    if (std::strcmp(name, "poweron") == 0) return ESP_RST_POWERON;
    if (std::strcmp(name, "brownout") == 0) return ESP_RST_BROWNOUT;
    if (std::strcmp(name, "sw") == 0) return ESP_RST_SW;
    if (std::strcmp(name, "deepsleep") == 0) return ESP_RST_DEEPSLEEP;
    if (std::strcmp(name, "panic") == 0) return ESP_RST_PANIC;
    std::fprintf(stderr, "unknown reset reason: %s\n", name);
    std::exit(2);
}

void parse_charge_bits(const char *bits) {
    const size_t len = std::strlen(bits);
    if (len == 1) {
        assert(bits[0] == '0' || bits[0] == '1');
        const int level = (bits[0] == '1') ? HIGH : LOW;
        for (auto &slot : g_charge_levels) slot = level;
        return;
    }
    assert(len == NB_A4_BATTERY_SAMPLES);
    for (size_t i = 0; i < NB_A4_BATTERY_SAMPLES; ++i) {
        assert(bits[i] == '0' || bits[i] == '1');
        g_charge_levels[i] = (bits[i] == '1') ? HIGH : LOW;
    }
}

void parse_samples(const char *csv) {
    size_t count = 0;
    const char *p = csv;
    while (*p && count < NB_A4_BATTERY_SAMPLES) {
        char *end = nullptr;
        unsigned long val = std::strtoul(p, &end, 10);
        assert(end != p);
        g_adc_samples[count++] = uint32_t(val);
        if (*end == ',') {
            p = end + 1;
        } else {
            assert(*end == '\0');
            p = end;
        }
    }
    assert(count == NB_A4_BATTERY_SAMPLES);
}

void load_rtc(const char *path) {
    const auto start = reinterpret_cast<uintptr_t>(__start_newt_test_rtc);
    const auto stop = reinterpret_cast<uintptr_t>(__stop_newt_test_rtc);
    assert(stop >= start && (stop - start) == NB_A4_BATTERY_RTC_WORDS * sizeof(uint32_t));
    std::memset(__start_newt_test_rtc, 0, NB_A4_BATTERY_RTC_WORDS * sizeof(uint32_t));
    if (FILE *f = std::fopen(path, "rb")) {
        const size_t got = std::fread(__start_newt_test_rtc, sizeof(uint32_t), NB_A4_BATTERY_RTC_WORDS, f);
        assert(got == NB_A4_BATTERY_RTC_WORDS);
        std::fclose(f);
    }
}

void save_rtc(const char *path) {
    FILE *f = std::fopen(path, "wb");
    assert(f != nullptr);
    const size_t wrote = std::fwrite(__start_newt_test_rtc, sizeof(uint32_t), NB_A4_BATTERY_RTC_WORDS, f);
    assert(wrote == NB_A4_BATTERY_RTC_WORDS);
    std::fclose(f);
}

}  // namespace

void pinMode(uint8_t pin, uint8_t mode) {
    assert(pin == uint8_t(BoardConfig::EEGO_A4.batteryChargeStatus) && mode == INPUT);
    g_charge_pin_configured = true;
}

int digitalRead(uint8_t pin) {
    assert(pin == uint8_t(BoardConfig::EEGO_A4.batteryChargeStatus) && g_charge_pin_configured);
    assert(g_charge_index < NB_A4_BATTERY_SAMPLES);
    return g_charge_levels[g_charge_index++];
}

uint32_t analogReadMilliVolts(uint8_t pin) {
    assert(pin == uint8_t(BoardConfig::EEGO_A4.batteryAdc));
    assert(g_adc_index < NB_A4_BATTERY_SAMPLES);
    return g_adc_samples[g_adc_index++];
}

esp_reset_reason_t esp_reset_reason() { return g_reset; }

int main(int argc, char **argv) {
    if (argc < 5 || ((argc - 3) % 2) != 0) {
        std::fprintf(stderr, "usage: battery_test <rtc_file> <reset> (<charge_bits> <s1,..,s7>)+\n");
        return 2;
    }
    load_rtc(argv[1]);
    g_reset = parse_reset(argv[2]);

    assert(nb_hw_read_battery(nullptr) == NB_HW_NULL);

    for (int i = 3; i < argc; i += 2) {
        parse_charge_bits(argv[i]);
        parse_samples(argv[i + 1]);
        g_adc_index = 0;
        g_charge_index = 0;
        g_charge_pin_configured = false;

        nb_hw_battery out{};
        const int32_t rc = nb_hw_read_battery(&out);
        assert(rc == NB_HW_OK);
        assert(g_charge_pin_configured);
        assert(g_adc_index == NB_A4_BATTERY_SAMPLES);
        assert(g_charge_index == NB_A4_BATTERY_SAMPLES);
        std::printf("pct=%u mv=%u pk=%u mk=%u ck=%u ch=%u\n",
                    unsigned(out.percentage), unsigned(out.millivolts),
                    unsigned(out.percentage_known), unsigned(out.millivolts_known),
                    unsigned(out.charging_known), unsigned(out.charging));
    }

    save_rtc(argv[1]);
    return 0;
}
