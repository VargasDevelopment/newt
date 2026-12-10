// SPDX-License-Identifier: MIT
#pragma once
#include <stdint.h>

namespace BoardConfig {

struct Profile {
    struct { int sda, scl; uint8_t i2cAddress; } touch;
    struct { int i2cSda, i2cScl; uint8_t rtcAddr, i2cBus; uint32_t i2cHz; } sensors;
    struct { int sda, scl; uint8_t address; uint32_t i2cHz; } i2cFrontlight;
};

constexpr Profile EEGO_A4{{2, 1, 0x40}, {2, 1, 0x51, 0, 400000}, {2, 1, 0x36, 400000}};

}  // namespace BoardConfig
