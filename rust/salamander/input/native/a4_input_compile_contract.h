// SPDX-License-Identifier: MIT
#pragma once
#include "../../device/native/target_contract.h"
#include <BoardConfig.h>
#include <sdkconfig.h>
#if FREEINK_DEVICE_EEGO_A4 != 1 || !CONFIG_IDF_TARGET_ESP32S3 || \
    !FREEINK_DRIVER_UC8279C || !FREEINK_CAP_TOUCH || FREEINK_BATTERY_I2C_GAUGE
#error "Newt A4 input requires the A4-only ESP32-S3 SDK profile"
#endif
static_assert(BoardConfig::DEFAULT_DEVICE.board == BoardConfig::Board::EegoA4);
static_assert(BoardConfig::MAX_FRAMEBUFFER_BYTES == 96 * 552);
