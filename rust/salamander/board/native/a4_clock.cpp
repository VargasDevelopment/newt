// SPDX-License-Identifier: MIT
#include "a4_peripherals.h"
#include "a4_wake_trace.h"
#include "board.h"

#include <cstring>

namespace salamander::a4 {
namespace {

// Only the UI reads or writes the RTC. The first snapshot can serve one
// more pre-paint consumer (Home composition or Reading's Stats day mark).
enum class BootRead { Done, First, Available };
BootRead boot_read;
uint32_t sampled_ms;
uint8_t calendar[7];

constexpr auto Clock = a4_i2c::Peripheral::Clock;
constexpr uint8_t Control1Register = 0x00;
constexpr uint8_t TimeRegister = 0x02;
constexpr uint8_t ClkoutRegister = 0x0d;
constexpr uint8_t ControlTest1 = 0x80;
constexpr uint8_t ControlStop = 0x20;
constexpr uint8_t ControlTestC = 0x08;
constexpr uint8_t ControlInvalidMask = ControlTest1 | ControlStop | ControlTestC;
constexpr uint8_t ClkoutDisabled = 0x00;
constexpr uint8_t VoltageLow = 0x80;
constexpr uint8_t Century1900 = 0x80;

uint8_t encode(uint8_t number) { return (number / 10) * 16 + number % 10; }

bool decode(uint8_t bcd, uint8_t& number) {
    if ((bcd >> 4) > 9 || (bcd & 15) > 9) return false;
    number = (bcd >> 4) * 10 + (bcd & 15);
    return true;
}

bool valid(const ClockTime& time) {
    if (time.year < 1900 || time.year > 2099 || time.month < 1 || time.month > 12 ||
        time.weekday > 6 || time.hour > 23 || time.minute > 59 || time.second > 59) return false;
    constexpr uint8_t Days[] = {31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31};
    const bool leap = time.year % 4 == 0 && time.year != 1900;
    return time.day >= 1 && time.day <= Days[time.month - 1] + (time.month == 2 && leap);
}

}  // namespace

void discard_boot_clock() { boot_read = BootRead::Done; }

esp_err_t begin_clock() {
    uint8_t control = 0;
    const auto read = a4_i2c::read_register(Clock, Control1Register, &control, 1);
    if (read != ESP_OK) return read;
    // PCF8563 powers up with 32.768 kHz CLKOUT enabled; A4 does not wire it.
    const uint8_t disable_clkout[] = {ClkoutRegister, ClkoutDisabled};
    return a4_i2c::write(Clock, disable_clkout, sizeof(disable_clkout));
}

esp_err_t read_clock(ClockTime& out) {
    discard_boot_clock();
    out = {};
    // Read Control_status_1..Years in one burst so STOP/test state and calendar
    // bytes come from one serialized I2C transaction.
    uint8_t raw[9];
    const auto result = a4_i2c::read_register(Clock, Control1Register, raw, sizeof(raw));
    if (result != ESP_OK) return result;
    if (raw[0] & ControlInvalidMask) return ESP_ERR_INVALID_RESPONSE;
    const uint8_t* cal = raw + TimeRegister;
    ClockTime time{};
    uint8_t year;
    if ((cal[0] & VoltageLow) || !decode(cal[0] & 0x7f, time.second) ||
        !decode(cal[1] & 0x7f, time.minute) || !decode(cal[2] & 0x3f, time.hour) ||
        !decode(cal[3] & 0x3f, time.day) ||
        !decode(cal[5] & 0x1f, time.month) || !decode(cal[6], year)) return ESP_ERR_INVALID_RESPONSE;
    time.weekday = cal[4] & 7;
    time.year = (cal[5] & Century1900 ? 1900 : 2000) + year;
    if (!valid(time)) return ESP_ERR_INVALID_RESPONSE;
    out = time;
    return ESP_OK;
}

esp_err_t write_clock(const ClockTime& time) {
    discard_boot_clock();
    if (!valid(time)) return ESP_ERR_INVALID_ARG;
    // Disable CLKOUT before stopping the divider so bus contention never
    // strands a previously working clock in STOP.
    const uint8_t disable_clkout[] = {ClkoutRegister, ClkoutDisabled};
    const auto clkout = a4_i2c::write(Clock, disable_clkout, sizeof(disable_clkout));
    if (clkout != ESP_OK) return clkout;
    // Hold one bus lease across STOP -> calendar -> run so touch polling
    // cannot preempt mid-update. If the calendar transfer itself fails on the
    // wire, STOP stays set (fail-closed).
    const uint8_t stop[] = {Control1Register, ControlStop};
    const uint8_t packet[] = {
        TimeRegister, encode(time.second), encode(time.minute), encode(time.hour),
        encode(time.day), time.weekday,
        uint8_t(encode(time.month) | (time.year < 2000 ? Century1900 : 0)),
        encode(time.year % 100),
    };
    const uint8_t run[] = {Control1Register, 0x00};
    const a4_i2c::WriteStep steps[] = {
        {stop, sizeof(stop)},
        {packet, sizeof(packet)},
        {run, sizeof(run)},
    };
    return a4_i2c::write_sequence(Clock, steps, sizeof(steps) / sizeof(steps[0]));
}

namespace {

// Project the PCF8563 calendar onto the 16-byte snapshot layout shared with
// firmware clock consumers (0x00..0x06 BCD calendar, zeroed tail).
esp_err_t read_clock_snapshot(uint8_t out[16]) {
    std::memset(out, 0, 16);
    ClockTime time{};
    const auto result = read_clock(time);
    if (result != ESP_OK) return result;
    if (time.year < 2000) return ESP_ERR_INVALID_RESPONSE;
    out[0] = encode(time.second);
    out[1] = encode(time.minute);
    out[2] = encode(time.hour);
    out[3] = encode(time.weekday + 1);
    out[4] = encode(time.day);
    out[5] = encode(time.month);
    out[6] = encode(time.year - 2000);
    return ESP_OK;
}

bool write_clock_snapshot(uint8_t first, const uint8_t* bytes, size_t count) {
    if (first != 0 || count != 7 || !bytes || bytes[3] < 1 || bytes[3] > 7) return false;
    uint8_t decoded[7];
    for (size_t i = 0; i < count; ++i) {
        if (!decode(bytes[i], decoded[i])) return false;
    }
    const ClockTime time{
        uint16_t(2000 + decoded[6]), decoded[5], decoded[4],
        uint8_t(decoded[3] - 1), decoded[2], decoded[1], decoded[0],
    };
    return write_clock(time) == ESP_OK;
}

}  // namespace

}  // namespace salamander::a4

extern "C" void nb_a4_share_boot_clock() {
    using namespace salamander::a4;
    boot_read = BootRead::First;
}

extern "C" int32_t nb_clock_read(uint8_t *out, size_t len) {
    if (!out) return NB_NULL;
    if (len != 16) return NB_LENGTH;
    namespace wake_trace = salamander::a4::wake_trace;
    wake_trace::mark(wake_trace::Event::ClockBegin);
    const bool read = salamander::a4::read_clock_snapshot(out) == ESP_OK;
    wake_trace::mark(wake_trace::Event::ClockEnd, read);
    return read ? NB_OK : NB_IO;
}

extern "C" int32_t nb_clock_snapshot(uint8_t *out, size_t len) {
    using namespace salamander::a4;
    if (boot_read == BootRead::Done || !out || len != 16) return nb_clock_read(out, len);
    const bool first = boot_read == BootRead::First;
    const uint32_t now = nb_millis();
    // Count from before the burst, including any lease wait. Never reuse
    // second 59: even a sub-second wait could cross midnight or a zone change.
    if (!first && now - sampled_ms < 900) {
        discard_boot_clock();
        std::memset(out, 0, len);
        std::memcpy(out, calendar, sizeof(calendar));
        return NB_OK;
    }
    const auto result = nb_clock_read(out, len);
    if (first && result == NB_OK && out[0] != 0x59) {
        sampled_ms = now;
        std::memcpy(calendar, out, sizeof(calendar));
        boot_read = BootRead::Available;
    }
    return result;
}

extern "C" uint8_t nb_clock_write(uint8_t first, const uint8_t *bytes, size_t count) {
    salamander::a4::discard_boot_clock();
    return salamander::a4::write_clock_snapshot(first, bytes, count) ? 1 : 0;
}
