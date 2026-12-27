// SPDX-License-Identifier: MIT
// The A4's LM3630A: bank A drives the warm LEDs and bank B the cool ones, as
// the FreeInk SDK's FrontlightManager does for FREEINK_CAP_WARMLIGHT boards.
#include "a4_peripherals.h"

#include <Arduino.h>
#include <math.h>

#include "BoardConfig.h"
#include "board.h"
#include <EegoDeviceId.h>
#include <EegoUnlitUnits.h>

namespace salamander::a4 {
namespace {

constexpr auto Frontlight = a4_i2c::Peripheral::Frontlight;
constexpr auto Enable = BoardConfig::EEGO_A4.i2cFrontlight.enable;
constexpr uint8_t Control = 0x00, WarmBank = 0x03, CoolBank = 0x04;
constexpr uint8_t WarmEnable = 0x04, CoolEnable = 0x02;
constexpr uint8_t SleepCommand = 0x80, SleepStatus = 0x40;
// The SDK's floor: lower nonzero codes leave a bank visibly dark.
constexpr uint8_t MinimumCode = 4;
// Control bits 4 and 3 stay clear, so a bank's current is exponential in its
// code, I = Imax * 0.85^(44 - (code + 1) / 5.8181): lowering a code by
// CodesPerE * ln(r) divides the current by r.
constexpr float CodesPerE = 35.80f;
bool available;
bool configured;
// Register 0x00 as last written while configured; unknown after a failed
// write, which may still have landed.
uint8_t control;
bool control_known;
// Bank registers as last written: the higher candidate when a failed write
// may or may not have landed.
uint8_t warm_code = 255, cool_code = 255;

void power_off() {
    digitalWrite(Enable, LOW);
    configured = false;
}

esp_err_t write_register(uint8_t reg, uint8_t value) {
    const uint8_t packet[] = {reg, value};
    return a4_i2c::write(Frontlight, packet, sizeof(packet));
}

// Stock's order: dark banks, disabled outputs, then software sleep, so the
// boost is idle before HWEN cuts the chip. Best effort: the bus bounds every
// failed write, and the pin drops whatever the chip answered.
void shut_down() {
    if (!configured) return power_off();
    const auto dark = uint8_t(control & ~(WarmEnable | CoolEnable));
    const uint8_t steps[][2] = {
        {WarmBank, 0}, {CoolBank, 0}, {Control, dark}, {Control, uint8_t(dark | SleepCommand)},
    };
    for (const auto& step : steps) write_register(step[0], step[1]);
    power_off();
    // Let the shared bus settle before this task uses it again. A touch poll
    // may still land here: the panel rides out one missed read.
    delay(1);
}

esp_err_t write_bank(uint8_t reg, uint8_t value, uint8_t& cached) {
    const auto result = write_register(reg, value);
    cached = result == ESP_OK || value > cached ? value : cached;
    return result;
}

// Lower a bank before raising the other: a missed second write then leaves
// less current than either setting, never both banks' peaks at once.
esp_err_t write_banks(uint8_t warm, uint8_t cool) {
    if (cool < cool_code) {
        const auto result = write_bank(CoolBank, cool, cool_code);
        return result == ESP_OK ? write_bank(WarmBank, warm, warm_code) : result;
    }
    const auto result = write_bank(WarmBank, warm, warm_code);
    return result == ESP_OK ? write_bank(CoolBank, cool, cool_code) : result;
}

// The bank's share of the level's current, not of its code: a code split
// would dim a 50/50 mix to about 6%. Unlike the SDK, warmth keeps brightness.
uint8_t code(unsigned level, unsigned share) {
    if (share == 0) return 0;
    const auto scaled = lroundf(float(level) - CodesPerE * logf(100.0f / float(share)));
    return uint8_t(scaled < MinimumCode ? MinimumCode : scaled);
}

// Full masks are whole registers. Partial masks preserve the SDK's
// feedback, reserved and current-register bits. Leaves both banks disabled
// and the chip awake: it drops bank writes until SLEEP_STATUS clears.
esp_err_t configure() {
    struct Setting { uint8_t reg, mask, value; };
    const Setting settings[] = {
        {0x50, 0xff, 3}, {0x01, 0x07, 0}, {0x02, 0xff, 0x38},
        {0x05, 0x1f, 0x10}, {0x06, 0x1f, 0x10},
        // Stock's 261 ms ramps soften the boost's inrush: on/off, then changes.
        {0x07, 0xff, 0x09}, {0x08, 0xff, 0x09}, {Control, 0x9f, 0},
    };
    for (const auto& setting : settings) {
        uint8_t value = setting.value;
        if (setting.mask != 0xff) {
            uint8_t old = 0;
            const auto result = a4_i2c::read_register(Frontlight, setting.reg, &old, 1);
            if (result != ESP_OK) return result;
            value |= old & ~setting.mask;
        }
        const auto result = write_register(setting.reg, value);
        if (result != ESP_OK) return result;
    }
    for (int tries = 0; tries < 10; ++tries) {
        const auto result = a4_i2c::read_register(Frontlight, Control, &control, 1);
        if (result != ESP_OK) return result;
        control_known = !(control & SleepStatus);
        if (control_known) return ESP_OK;
        delay(1);
    }
    return ESP_ERR_TIMEOUT;
}

}  // namespace

esp_err_t probe_frontlight(bool& present) {
    present = false;
    const auto begun = a4_i2c::begin();
    if (begun != ESP_OK) return begun;
#ifdef ESP_PLATFORM
    gpio_hold_dis(static_cast<gpio_num_t>(Enable));
#endif
    pinMode(Enable, OUTPUT);
    digitalWrite(Enable, HIGH);
    delay(2);
    const auto result = a4_i2c::probe(Frontlight);
    power_off();
    uint32_t uid = 0;
    present = available = result == ESP_OK &&
        !(freeink::readEegoA4Uid(uid) && freeink::eegoA4UidHasNoFrontlight(uid));
    return result == ESP_ERR_NOT_FOUND ? ESP_OK : result;
}

FrontlightCapability frontlight_capability() {
    return available ? FrontlightCapability::DualBankWarmth : FrontlightCapability::None;
}

// Writes bank codes as given; (0, 0) powers the light down.
static esp_err_t set_banks(uint8_t warm, uint8_t cool) {
    // The enable pin powers a chip on the shared bus, so wait out any lease.
    a4_i2c::await_lease(Frontlight);
    if (!warm && !cool) {
        if (available) shut_down();
        return ESP_OK;
    }
    if (!available) return ESP_ERR_NOT_FOUND;

    const auto enables = uint8_t((warm ? WarmEnable : 0) | (cool ? CoolEnable : 0));
    if (!configured) {
        digitalWrite(Enable, HIGH);
        delay(2);
        const auto result = configure();
        if (result != ESP_OK) {
            power_off();
            return result;
        }
        configured = true;
    }
    // A missed update can be retried without extinguishing the current light.
    auto result = write_banks(warm, cool);
    const auto next = uint8_t((control & ~(WarmEnable | CoolEnable)) | enables);
    // Only the enable bits can differ, so an unknown Control is rewritten
    // without reconfiguring the lit chip.
    if (result == ESP_OK && (!control_known || next != control)) {
        result = write_register(Control, next);
        control = next;
        control_known = result == ESP_OK;
    }
    return result;
}

esp_err_t set_frontlight(bool enabled, uint8_t brightness, uint8_t warmth) {
    if (brightness > 100 || warmth > 100) return ESP_ERR_INVALID_ARG;
    if (!enabled || brightness == 0) return set_banks(0, 0);
    // Any lit level drives each bank with a share at MinimumCode or more.
    const auto level = brightness * 255u / 100;
    return set_banks(code(level, warmth), code(level, 100u - warmth));
}

}  // namespace salamander::a4

extern "C" uint8_t nb_frontlight_capability(void) {
    return uint8_t(salamander::a4::frontlight_capability());
}

extern "C" uint8_t nb_frontlight_bus_free(void) {
    return !salamander::a4_i2c::leased_away(salamander::a4::Frontlight);
}

// Raw codes from Rust: each is 0 or at least MinimumCode.
extern "C" int32_t nb_frontlight_banks(uint8_t warm, uint8_t cool) {
    using salamander::a4::MinimumCode;
    if ((warm && warm < MinimumCode) || (cool && cool < MinimumCode)) return NB_IO;
    return salamander::a4::set_banks(warm, cool) == ESP_OK ? NB_OK : NB_IO;
}

extern "C" int32_t nb_frontlight_apply(uint32_t enabled, uint8_t brightness, uint8_t warmth) {
    return salamander::a4::set_frontlight(enabled != 0, brightness, warmth) == ESP_OK ? NB_OK : NB_IO;
}
