// SPDX-License-Identifier: MIT
// Only what the pinned BoardConfig.h names; the Wi-Fi start never calls it.
#pragma once
#include <initializer_list>
#include <stdint.h>
enum { LOW, HIGH, INPUT, OUTPUT };
inline void pinMode(int, int) {}
inline void digitalWrite(int, int) {}
struct FakeSerial { template <typename... Args> void printf(const char*, Args...) {} };
inline FakeSerial Serial;
