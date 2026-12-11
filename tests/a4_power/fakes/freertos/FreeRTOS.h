// SPDX-License-Identifier: MIT
#pragma once
using portMUX_TYPE = bool;
constexpr portMUX_TYPE portMUX_INITIALIZER_UNLOCKED = false;
void portENTER_CRITICAL(portMUX_TYPE *lock);
void portEXIT_CRITICAL(portMUX_TYPE *lock);
void portENTER_CRITICAL_ISR(portMUX_TYPE *lock);
void portEXIT_CRITICAL_ISR(portMUX_TYPE *lock);
