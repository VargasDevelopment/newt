// SPDX-License-Identifier: MIT
// EEGO A4's optional CW2015 fuel gauge on the shared A4 bus. The setup
// sequence, profile and register layout follow the pinned FreeInk
// BatteryMonitor.cpp, which recovered them from EEGO's stock V1.0.3 image.
#include "a4_peripherals.h"

#include <Arduino.h>
#include <cstring>

namespace salamander::a4 {
namespace {

constexpr auto Gauge = a4_i2c::Peripheral::BatteryGauge;
constexpr uint8_t VcellRegister = 0x02;  // VCELL..CONFIG is 0x02..0x08.
constexpr size_t SampleBytes = 7;
constexpr uint8_t ConfigRegister = 0x08;
constexpr uint8_t ModeRegister = 0x0a;
constexpr uint8_t ProfileRegister = 0x10;  // BATINFO is 0x10..0x4F.
constexpr uint8_t ConfigUpdateFlag = 0x02;
constexpr uint8_t ModeSleep = 0xc0;
constexpr uint8_t ModePowerOnReset = 0x0f;
constexpr size_t ProfileBurst = 8;  // Stock reads the profile in 8-byte bursts.
static_assert(SampleBytes + 1 == GaugeRegisters);

// The profile stock uploads ("3.7V 2000mAh target profile").
constexpr uint8_t Profile[64] = {
    0x15, 0x7e, 0x7c, 0x5c, 0x64, 0x6a, 0x65, 0x5c, 0x55, 0x53, 0x56, 0x61, 0x6f, 0x66, 0x50, 0x48,
    0x43, 0x42, 0x40, 0x43, 0x4b, 0x5f, 0x75, 0x7d, 0x52, 0x44, 0x07, 0xae, 0x11, 0x22, 0x40, 0x56,
    0x6c, 0x7c, 0x85, 0x86, 0x3d, 0x19, 0x8d, 0x1b, 0x06, 0x34, 0x46, 0x79, 0x8d, 0x90, 0x90, 0x46,
    0x67, 0x80, 0x97, 0xaf, 0x80, 0x9f, 0xae, 0xcb, 0x2f, 0x00, 0x64, 0xa5, 0xb5, 0x11, 0xd0, 0x11};
static_assert(sizeof(Profile) % ProfileBurst == 0);

// Written once on the boot task before the UI task reads it.
GaugePresence presence = GaugePresence::Unidentified;

bool read(uint8_t reg, uint8_t* bytes, size_t count) {
    return a4_i2c::read_register(Gauge, reg, bytes, count) == ESP_OK;
}

bool write(uint8_t reg, uint8_t value) {
    const uint8_t packet[] = {reg, value};
    return a4_i2c::write(Gauge, packet, sizeof(packet)) == ESP_OK;
}

bool read_profile(uint8_t (&out)[sizeof(Profile)]) {
    for (size_t offset = 0; offset < sizeof(Profile); offset += ProfileBurst) {
        if (!read(uint8_t(ProfileRegister + offset), out + offset, ProfileBurst)) return false;
    }
    return true;
}

// Stock's upload: the profile one register at a time, CONFIG |= UFG, then a
// MODE power-on reset and back 20 ms later, then a read-back. Like stock,
// nothing depends on the read-back: a later boot that still finds a
// different profile uploads again.
void upload_profile() {
    uint8_t config = 0;
    uint8_t mode = 0;
    if (!read(ConfigRegister, &config, 1) || !read(ModeRegister, &mode, 1)) return;
    for (size_t i = 0; i < sizeof(Profile); ++i) {
        if (!write(uint8_t(ProfileRegister + i), Profile[i])) return;
    }
    if (!write(ConfigRegister, config | ConfigUpdateFlag) || !write(ModeRegister, mode | ModePowerOnReset)) return;
    delay(20);  // Stock waits two RTOS ticks; FreeInk uses the longer 100 Hz reading.
    if (!write(ModeRegister, mode & 0xf0)) return;
    uint8_t stored[sizeof(Profile)];
    if (read_profile(stored)) read(ConfigRegister, &config, 1);
}

}  // namespace

void begin_gauge(esp_err_t probe) {
    presence = probe == ESP_OK ? GaugePresence::Present
             : probe == ESP_ERR_NOT_FOUND ? GaugePresence::Absent
             : GaugePresence::Unidentified;
    if (presence != GaugePresence::Present) return;
    // Wake a gauge left asleep, then upload the profile only when the
    // resident one was read and differs, as stock does.
    uint8_t mode = 0;
    if (read(ModeRegister, &mode, 1) && (mode & ModeSleep) == ModeSleep) write(ModeRegister, 0x00);
    uint8_t resident[sizeof(Profile)];
    if (!read_profile(resident)) return;
    if (std::memcmp(resident, Profile, sizeof(Profile)) != 0) upload_profile();
}

GaugePresence gauge_presence() { return presence; }

GaugeRead read_gauge(uint8_t (&registers)[GaugeRegisters]) {
    std::memset(registers, 0, sizeof(registers));
    if (presence == GaugePresence::Unidentified) return GaugeRead::Unidentified;
    if (presence != GaugePresence::Present) return GaugeRead::Failed;
    // The UI task starts the ~1.2 s touch upload's lease itself, so none can
    // begin between this check and the reads.
    if (a4_i2c::leased_away(Gauge)) return GaugeRead::Deferred;
    if (read(VcellRegister, registers, SampleBytes) && read(ModeRegister, registers + SampleBytes, 1)) {
        return GaugeRead::Registers;
    }
    std::memset(registers, 0, sizeof(registers));
    return GaugeRead::Failed;
}

}  // namespace salamander::a4
