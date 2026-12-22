// SPDX-License-Identifier: MIT
// Host driver for real hardware.cpp (A4 branch) and a4_gauge.cpp + Rust
// nb_a4_battery_stabilize / nb_a4_battery_gauge across real process restarts
// with persisted RTC_NOINIT_ATTR storage, over a fake CW2015 on the A4 bus.
#include "hardware.h"
#include "a4_peripherals.h"

#include <Arduino.h>
#include <BoardConfig.h>
#include <Esp.h>
#include <esp_attr.h>
#include <esp_mac.h>
#include <esp_random.h>
#include <esp_system.h>
#include <freertos/FreeRTOS.h>
#include <freertos/task.h>
#include <sdkconfig.h>

#include <algorithm>
#include <cassert>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <vector>

FakeEsp ESP;

extern "C" uint32_t __start_newt_test_rtc[];
extern "C" uint32_t __stop_newt_test_rtc[];

namespace {

// FreeInk BatteryMonitor.cpp's CW2015_BATINFO, extracted by a4_battery_test.py.
constexpr uint8_t StockProfile[64] = {
#include "stock_profile.inc"
};

namespace a4 = salamander::a4;
namespace i2c = salamander::a4_i2c;

esp_reset_reason_t g_reset = ESP_RST_POWERON;
bool g_charge_pin_configured = false;
int g_charge_levels[NB_A4_BATTERY_SAMPLES] = {};
size_t g_charge_index = 0;
uint32_t g_adc_samples[NB_A4_BATTERY_SAMPLES] = {};
size_t g_adc_index = 0;

// One gauge bus operation or delay, in order. Failed operations are kept.
struct Op {
    char kind;  // 'r' read (value: byte count), 'w' write (value: byte), 'd' delay (value: ms)
    uint8_t reg;
    unsigned value;
    bool ok;
    bool operator==(const Op &o) const { return kind == o.kind && reg == o.reg && value == o.value && ok == o.ok; }
};
using Trace = std::vector<Op>;

// A CW2015 register file. Bus operation number `fail_op` fails, as does
// every one from number `fail_from` on.
struct FakeGauge {
    uint8_t registers[256] = {};
    size_t fail_op = SIZE_MAX;
    size_t fail_from = SIZE_MAX;
    bool leased = false;
    Trace trace;
    size_t traffic() const {
        return size_t(std::count_if(trace.begin(), trace.end(), [](const Op &op) { return op.kind != 'd'; }));
    }
    // Records the next bus operation and says whether it succeeds.
    bool next(char kind, uint8_t reg, unsigned value) {
        const size_t index = traffic();
        const bool ok = index != fail_op && index < fail_from;
        trace.push_back({kind, reg, value, ok});
        return ok;
    }
} g_gauge;

void reset_gauge() { g_gauge = FakeGauge{}; }

void set_sample(uint16_t soc_q8, uint16_t millivolts, uint8_t mode = 0x00) {
    // The smallest VCELL count that decodes to `millivolts` at 305 uV per count.
    uint32_t vcell = (uint32_t(millivolts) * 1000 - 500 + 304) / 305;
    assert((vcell * 305 + 500) / 1000 == millivolts && vcell < 0x4000);
    auto* r = g_gauge.registers;
    r[0x02] = uint8_t(vcell >> 8);
    r[0x03] = uint8_t(vcell);
    r[0x04] = uint8_t(soc_q8 >> 8);
    r[0x05] = uint8_t(soc_q8);
    r[0x0a] = mode;
}

esp_reset_reason_t parse_reset(const char *name) {
    if (std::strcmp(name, "poweron") == 0) return ESP_RST_POWERON;
    if (std::strcmp(name, "brownout") == 0) return ESP_RST_BROWNOUT;
    if (std::strcmp(name, "sw") == 0) return ESP_RST_SW;
    if (std::strcmp(name, "deepsleep") == 0) return ESP_RST_DEEPSLEEP;
    if (std::strcmp(name, "panic") == 0) return ESP_RST_PANIC;
    std::fprintf(stderr, "unknown reset reason: %s\n", name);
    std::exit(2);
}

// The boot probe's answer: adc (no gauge), gauge (CW2015) or fault (transport error).
esp_err_t parse_board(const char *name) {
    if (std::strcmp(name, "adc") == 0) return ESP_ERR_NOT_FOUND;
    if (std::strcmp(name, "gauge") == 0) return ESP_OK;
    if (std::strcmp(name, "fault") == 0) return ESP_ERR_TIMEOUT;
    std::fprintf(stderr, "unknown board: %s\n", name);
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

// `<soc_q8>/<mV>`, `asleep` (MODE sleep bits set), `fail` (bus error) or
// `lease` (the touch upload holds the bus).
void parse_gauge_read(const char *spec) {
    g_gauge.fail_from = SIZE_MAX;
    g_gauge.leased = false;
    if (std::strcmp(spec, "fail") == 0) {
        g_gauge.fail_from = g_gauge.traffic();
    } else if (std::strcmp(spec, "lease") == 0) {
        g_gauge.leased = true;
    } else if (std::strcmp(spec, "asleep") == 0) {
        set_sample(0x4000, 3800, 0xc0);
    } else {
        char *end = nullptr;
        const unsigned long soc = std::strtoul(spec, &end, 0);
        assert(*end == '/');
        const unsigned long mv = std::strtoul(end + 1, &end, 10);
        assert(*end == '\0');
        set_sample(uint16_t(soc), uint16_t(mv));
    }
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

void put_profile(const uint8_t (&profile)[64]) { std::memcpy(g_gauge.registers + 0x10, profile, 64); }

bool resident_profile_is_stock() { return std::memcmp(g_gauge.registers + 0x10, StockProfile, 64) == 0; }

void expect_trace(const Trace &expected, const char *what) {
    const auto &got = g_gauge.trace;
    if (got == expected) return;
    size_t at = 0;
    while (at < got.size() && at < expected.size() && got[at] == expected[at]) ++at;
    std::fprintf(stderr, "%s: gauge trace differs at op %zu (%zu ops, stock %zu)\n", what, at, got.size(),
                 expected.size());
    std::abort();
}

void profile_reads(Trace &trace) {
    for (uint8_t offset = 0; offset < 64; offset += 8) trace.push_back({'r', uint8_t(0x10 + offset), 8, true});
}

// Stock's check on a gauge whose profile matches: MODE, then BATINFO in
// 8-byte bursts, with a wake between them when both sleep bits are set.
Trace stock_check(bool wake) {
    Trace trace{{'r', 0x0a, 1, true}};
    if (wake) trace.push_back({'w', 0x0a, 0x00, true});
    profile_reads(trace);
    return trace;
}

// Stock's setup on a gauge holding another profile, with MODE `mode` and
// CONFIG `config` as the upload reads them: the check, then the profile,
// CONFIG |= UFG, MODE |= POR, 20 ms, MODE &= 0xf0, and the read-back.
Trace stock_upload(uint8_t mode, uint8_t config, bool wake = false) {
    Trace trace = stock_check(wake);
    trace.insert(trace.end(), {{'r', 0x08, 1, true}, {'r', 0x0a, 1, true}});
    for (uint8_t i = 0; i < 64; ++i) trace.push_back({'w', uint8_t(0x10 + i), StockProfile[i], true});
    trace.insert(trace.end(), {{'w', 0x08, unsigned(config | 0x02), true},
                               {'w', 0x0a, unsigned(mode | 0x0f), true},
                               {'d', 0, 20, true},
                               {'w', 0x0a, unsigned(mode & 0xf0), true}});
    profile_reads(trace);
    trace.push_back({'r', 0x08, 1, true});
    return trace;
}

// Stock's one-time setup: wake, profile check, and an upload only when
// needed. Every case checks the whole ordered bus trace.
void check_setup() {
    // Either sleep bit alone is awake; both wake, whatever the low bits.
    for (const uint8_t mode : {uint8_t(0x00), uint8_t(0x40), uint8_t(0x80), uint8_t(0xc0), uint8_t(0xcf)}) {
        reset_gauge();
        put_profile(StockProfile);
        g_gauge.registers[0x0a] = mode;
        a4::begin_gauge(ESP_OK);
        const bool asleep = (mode & 0xc0) == 0xc0;
        expect_trace(stock_check(asleep), mode == 0x00 ? "matching profile re-uploaded"
                                          : asleep    ? "sleeping gauge was not woken"
                                                      : "awake gauge was woken");
        assert(a4::gauge_presence() == a4::GaugePresence::Present);
    }

    // Another profile is uploaded exactly as stock does, then left alone.
    reset_gauge();
    g_gauge.registers[0x08] = 0x01;
    g_gauge.registers[0x0a] = 0x2c;
    a4::begin_gauge(ESP_OK);
    expect_trace(stock_upload(0x2c, 0x01), "profile upload differs from stock");
    assert(resident_profile_is_stock());
    g_gauge.trace.clear();
    a4::begin_gauge(ESP_OK);
    expect_trace(stock_check(false), "warm wake re-uploaded the profile");

    // A sleeping gauge with another profile still uploads after the wake.
    reset_gauge();
    g_gauge.registers[0x0a] = 0xc0;
    a4::begin_gauge(ESP_OK);
    expect_trace(stock_upload(0x00, 0x00, true), "sleeping gauge was not woken");

    // A difference in the last profile byte alone still uploads.
    reset_gauge();
    put_profile(StockProfile);
    g_gauge.registers[0x10 + 63] ^= 1;
    a4::begin_gauge(ESP_OK);
    expect_trace(stock_upload(0x00, 0x00), "last profile byte difference not uploaded");

    // One failed operation anywhere stops the setup there. Only the first
    // MODE read may fail on: it skips the wake check, not the upload.
    const Trace stock = stock_upload(0x2c, 0x01);
    size_t bus_index = 0;
    for (size_t at = 0; at < stock.size(); ++at) {
        if (stock[at].kind == 'd') continue;
        reset_gauge();
        g_gauge.registers[0x08] = 0x01;
        g_gauge.registers[0x0a] = 0x2c;
        g_gauge.fail_op = bus_index++;
        a4::begin_gauge(ESP_OK);
        Trace expected = at == 0 ? stock : Trace(stock.begin(), stock.begin() + at + 1);
        expected[at].ok = false;
        expect_trace(expected, at == 0 ? "failed MODE read changed the setup"
                              : at <= 8 ? "uploaded after a failed profile read"
                              : stock[at].kind == 'w' ? "upload continued after a failed write"
                              : "upload continued after a failed read");
        assert(a4::gauge_presence() == a4::GaugePresence::Present);
    }

    // No gauge, or a probe fault: no bus traffic at all, and reads answer
    // without any traffic.
    for (const auto probe : {ESP_ERR_NOT_FOUND, ESP_ERR_TIMEOUT, ESP_ERR_INVALID_STATE}) {
        reset_gauge();
        a4::begin_gauge(probe);
        uint8_t registers[a4::GaugeRegisters];
        std::memset(registers, 0xa5, sizeof(registers));
        assert(a4::read_gauge(registers) ==
               (probe == ESP_ERR_NOT_FOUND ? a4::GaugeRead::Failed : a4::GaugeRead::Unidentified) &&
           "probe fault taken as an answer");
        assert(g_gauge.trace.empty() && registers[0] == 0 && registers[7] == 0);
        assert(a4::gauge_presence() ==
                   (probe == ESP_ERR_NOT_FOUND ? a4::GaugePresence::Absent : a4::GaugePresence::Unidentified) &&
               "probe fault taken as an answer");
    }

    // Reads: stock's 7-byte VCELL..CONFIG burst, then MODE.
    reset_gauge();
    put_profile(StockProfile);
    a4::begin_gauge(ESP_OK);
    set_sample(0x5700, 3950);
    g_gauge.registers[0x08] = 0x02;
    uint8_t registers[a4::GaugeRegisters];
    g_gauge.trace.clear();
    assert(a4::read_gauge(registers) == a4::GaugeRead::Registers);
    expect_trace({{'r', 0x02, 7, true}, {'r', 0x0a, 1, true}}, "gauge read skipped MODE");
    assert(std::memcmp(registers, g_gauge.registers + 0x02, 7) == 0 && registers[7] == 0x00);
    // A lease defers without touching the bus.
    g_gauge.leased = true;
    assert(a4::read_gauge(registers) == a4::GaugeRead::Deferred && g_gauge.traffic() == 2);
    g_gauge.leased = false;
    // A failure in either read stops there and publishes no bytes.
    for (size_t failing = 0; failing < 2; ++failing) {
        g_gauge.trace.clear();
        g_gauge.fail_op = failing;
        assert(a4::read_gauge(registers) == a4::GaugeRead::Failed);
        for (const auto byte : registers) assert(byte == 0 && "failed gauge read kept stale bytes");
        Trace expected{{'r', 0x02, 7, failing != 0}};
        if (failing) expected.push_back({'r', 0x0a, 1, false});
        expect_trace(expected, "gauge read continued after a failed read");
    }
    g_gauge.fail_op = SIZE_MAX;
    std::printf("PASS A4 CW2015 setup: wake, profile skip, stock upload, every failure point, absence and probe faults\n");
}

}  // namespace

namespace salamander::a4_i2c {

esp_err_t write(Peripheral peripheral, const uint8_t *bytes, size_t count) {
    assert(peripheral == Peripheral::BatteryGauge && count == 2);
    if (!g_gauge.next('w', bytes[0], bytes[1])) return ESP_ERR_TIMEOUT;
    g_gauge.registers[bytes[0]] = bytes[1];
    return ESP_OK;
}

esp_err_t read_register(Peripheral peripheral, uint8_t reg, uint8_t *bytes, size_t count) {
    assert(peripheral == Peripheral::BatteryGauge && count > 0 && count <= 24);
    assert(!g_gauge.leased && "gauge read waited out the touch lease");
    if (!g_gauge.next('r', reg, unsigned(count))) {
        std::memset(bytes, 0, count);
        return ESP_ERR_TIMEOUT;
    }
    std::memcpy(bytes, g_gauge.registers + reg, count);
    return ESP_OK;
}

bool leased_away(Peripheral peripheral) {
    assert(peripheral == Peripheral::BatteryGauge);
    return g_gauge.leased;
}

}  // namespace salamander::a4_i2c

void delay(unsigned long ms) { g_gauge.trace.push_back({'d', 0, unsigned(ms), true}); }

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
    if (argc == 2 && std::strcmp(argv[1], "setup") == 0) {
        check_setup();
        return 0;
    }
    if (argc < 6 || ((argc - 4) % 2) != 0) {
        std::fprintf(stderr, "usage: battery_test setup | <rtc_file> <reset> <adc|gauge|fault> (<charge_bits> <sample>)+\n");
        return 2;
    }
    load_rtc(argv[1]);
    g_reset = parse_reset(argv[2]);
    // Every boot finds the stock profile resident, as after a first upload.
    put_profile(StockProfile);
    const auto probe = parse_board(argv[3]);
    a4::begin_gauge(probe);
    const bool adc = probe == ESP_ERR_NOT_FOUND;

    assert(nb_hw_read_battery(nullptr) == NB_HW_NULL);

    for (int i = 4; i < argc; i += 2) {
        parse_charge_bits(argv[i]);
        if (adc) {
            parse_samples(argv[i + 1]);
        } else {
            parse_gauge_read(argv[i + 1]);
        }
        g_adc_index = 0;
        g_charge_index = 0;
        g_charge_pin_configured = false;
        const size_t traffic = g_gauge.traffic();

        nb_hw_battery out{};
        const int32_t rc = nb_hw_read_battery(&out);
        assert(rc == NB_HW_OK);
        assert(g_charge_pin_configured);
        assert(g_charge_index == NB_A4_BATTERY_SAMPLES);
        // GPIO10 is read only on a unit the probe found gauge-less.
        assert(g_adc_index == (adc ? NB_A4_BATTERY_SAMPLES : 0) && "GPIO10 read on a gauged or unidentified unit");
        std::printf("pct=%u mv=%u pk=%u mk=%u ck=%u ch=%u i2c=%u\n",
                    unsigned(out.percentage), unsigned(out.millivolts),
                    unsigned(out.percentage_known), unsigned(out.millivolts_known),
                    unsigned(out.charging_known), unsigned(out.charging),
                    unsigned(g_gauge.traffic() - traffic));
    }

    save_rtc(argv[1]);
    return 0;
}
