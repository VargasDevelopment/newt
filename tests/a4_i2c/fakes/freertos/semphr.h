// SPDX-License-Identifier: MIT
#pragma once
#include "FreeRTOS.h"

struct StaticSemaphore_t { bool held; };
using SemaphoreHandle_t = StaticSemaphore_t*;

SemaphoreHandle_t xSemaphoreCreateBinaryStatic(StaticSemaphore_t*);
SemaphoreHandle_t xSemaphoreCreateMutexStatic(StaticSemaphore_t*);
bool xSemaphoreTake(SemaphoreHandle_t, TickType_t);
void xSemaphoreGive(SemaphoreHandle_t);
