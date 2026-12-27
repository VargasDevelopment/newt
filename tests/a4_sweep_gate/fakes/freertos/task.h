// SPDX-License-Identifier: MIT
#pragma once
#include "FreeRTOS.h"
typedef void (*TaskFunction_t)(void*);
TaskHandle_t xTaskGetCurrentTaskHandle();
BaseType_t xTaskCreatePinnedToCore(TaskFunction_t fn, const char* name, std::uint32_t stack,
                                   void* param, UBaseType_t priority, TaskHandle_t* out, BaseType_t core);
BaseType_t xTaskNotify(TaskHandle_t task, std::uint32_t value, eNotifyAction action);
BaseType_t xTaskNotifyWait(std::uint32_t clear_entry, std::uint32_t clear_exit,
                           std::uint32_t* value, TickType_t ticks);
