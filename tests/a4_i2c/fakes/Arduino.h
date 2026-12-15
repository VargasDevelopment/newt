// SPDX-License-Identifier: MIT
#pragma once
#include <stddef.h>
#include <stdint.h>
enum { LOW, HIGH, INPUT, OUTPUT, INPUT_PULLUP, INPUT_PULLDOWN };
void pinMode(int pin, int mode);
void digitalWrite(int pin, int value);
void delay(unsigned long ms);
struct HWCDC { static bool isPlugged() { return false; } };
struct FakeSerial { explicit operator bool() const { return false; } };
inline FakeSerial Serial;
inline uint64_t esp_sleep_get_ext1_wakeup_status() { return 0; }
