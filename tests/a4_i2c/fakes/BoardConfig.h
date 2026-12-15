// SPDX-License-Identifier: MIT
#pragma once
#include <stdint.h>

namespace BoardConfig {

inline constexpr int PIN_UNASSIGNED = -1;

enum class DisplayController { UC8279, UC8279C };
enum class Board { EegoA4 };
struct Profile {
    int displayWidth, displayHeight;
    struct { int sda, scl; uint8_t i2cAddress; int reset; uint16_t rawMinX, rawMaxX, rawMinY, rawMaxY; } touch;
    struct { int i2cSda, i2cScl; uint8_t rtcAddr, i2cBus; uint32_t i2cHz; } sensors;
    struct { int sda, scl; uint8_t address; uint32_t i2cHz; int enable; } i2cFrontlight;
    struct { int latch0; } power;
    struct { uint8_t gaugeAddr; } batteryGauge;
    struct { int powerEnable = 6; } display;
    struct { int powerEnable = PIN_UNASSIGNED; bool powerActiveHigh = true;
             int sclk = 1, miso = 2, mosi = 3, cs = 4; uint32_t spiHz = 0; } sd;
    struct { int up, down, power; } input{5, 7, 8};
    int batteryChargeStatus = 10;
    bool batteryChargeStatusActiveHigh = true;
    DisplayController displayController = DisplayController::UC8279C;
    Board board = Board::EegoA4;
};

constexpr Profile EEGO_A4{768, 552, {2, 1, 0x40, 3, 12, 779, 28, 553}, {2, 1, 0x51, 0, 400000}, {2, 1, 0x36, 400000, 12}, {4}, {0x62}, {}, {}};
inline constexpr auto DEFAULT_DEVICE = EEGO_A4;
inline constexpr int MAX_FRAMEBUFFER_BYTES = 96 * 552;
inline Profile ACTIVE = EEGO_A4;

}  // namespace BoardConfig
