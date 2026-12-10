// SPDX-License-Identifier: MIT
#pragma once
#include "FreeRTOS.h"

bool xPortInIsrContext();
TickType_t xTaskGetTickCount();

using TaskHandle_t = void*;
void vTaskSuspend(TaskHandle_t task);
