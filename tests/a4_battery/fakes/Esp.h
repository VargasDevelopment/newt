// SPDX-License-Identifier: MIT
#pragma once
#include <cstdint>

constexpr uint8_t INPUT = 1;
constexpr uint8_t LOW = 0;
constexpr uint8_t HIGH = 1;

void pinMode(uint8_t pin, uint8_t mode);
int digitalRead(uint8_t pin);
uint32_t analogReadMilliVolts(uint8_t pin);

struct FakeEsp {
    uint32_t getFreeHeap() const { return 0; }
    uint32_t getMinFreeHeap() const { return 0; }
    uint32_t getMaxAllocHeap() const { return 0; }
};
extern FakeEsp ESP;
