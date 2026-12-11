// SPDX-License-Identifier: MIT
#pragma once
#include <stdint.h>

namespace BoardConfig {

struct Profile {
    int displayWidth, displayHeight;
    struct { int sda, scl; uint8_t i2cAddress; int reset; } touch;
    struct { int i2cSda, i2cScl; uint8_t rtcAddr, i2cBus; uint32_t i2cHz; } sensors;
    struct { int sda, scl; uint8_t address; uint32_t i2cHz; int enable; } i2cFrontlight;
    struct { int latch0; } power;
};

constexpr Profile EEGO_A4{768, 552, {2, 1, 0x40, 3}, {2, 1, 0x51, 0, 400000}, {2, 1, 0x36, 400000, 12}, {4}};

}  // namespace BoardConfig
