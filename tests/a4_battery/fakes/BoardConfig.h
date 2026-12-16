// SPDX-License-Identifier: MIT
#pragma once
#include <cstdint>

namespace BoardConfig {
enum class Board { EegoA4 };
struct Profile {
    Board board;
    int8_t batteryAdc;
    int8_t batteryChargeStatus;
    float batteryDividerMultiplier;
    bool batteryChargeStatusActiveHigh;
};
constexpr Profile EEGO_A4 = {Board::EegoA4, 10, 11, 1.559f, true};
constexpr Profile DEFAULT_DEVICE = EEGO_A4;
constexpr uint32_t MAX_FRAMEBUFFER_BYTES = 96 * 552;
}  // namespace BoardConfig
