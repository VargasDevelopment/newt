// SPDX-License-Identifier: MIT
#pragma once
#include <cstdint>
#include <mutex>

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
using portMUX_TYPE = std::mutex;
#define portMUX_INITIALIZER_UNLOCKED {}
inline void portENTER_CRITICAL(portMUX_TYPE* lock) { lock->lock(); }
inline void portEXIT_CRITICAL(portMUX_TYPE* lock) { lock->unlock(); }
