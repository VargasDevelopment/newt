// SPDX-License-Identifier: MIT
#pragma once
#include <stddef.h>
#include <stdint.h>
enum { LOW, HIGH, OUTPUT };
void pinMode(int pin, int mode);
void digitalWrite(int pin, int value);
void delay(unsigned long ms);
