// SPDX-License-Identifier: MIT
#pragma once
#include <stdint.h>
#include "FreeRTOS.h"

bool xPortInIsrContext();
TickType_t xTaskGetTickCount();

using BaseType_t = int;
using UBaseType_t = unsigned;
using TaskHandle_t = void*;
using TaskFunction_t = void (*)(void*);
void vTaskSuspend(TaskHandle_t task);
BaseType_t xPortGetCoreID();
void vTaskDelay(TickType_t ticks);
void vTaskDelete(TaskHandle_t task);
BaseType_t xTaskCreatePinnedToCore(TaskFunction_t entry, const char* name, uint32_t stack_bytes, void* argument,
                                   UBaseType_t priority, TaskHandle_t* created, BaseType_t core);
