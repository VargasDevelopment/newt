// SPDX-License-Identifier: MIT
#pragma once
#include <cstdint>

typedef int BaseType_t;
typedef unsigned UBaseType_t;
typedef std::uint32_t TickType_t;
enum { pdFALSE = 0, pdTRUE = 1, pdPASS = 1, pdFAIL = 0 };
constexpr TickType_t portMAX_DELAY = 0xffffffffu;
constexpr UBaseType_t tskIDLE_PRIORITY = 0;
enum eNotifyAction { eSetValueWithOverwrite = 3 };
struct FakeTask;
typedef FakeTask* TaskHandle_t;
struct StaticSemaphore_t {
    void* impl;
};
typedef StaticSemaphore_t* SemaphoreHandle_t;
