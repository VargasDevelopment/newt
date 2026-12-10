// SPDX-License-Identifier: MIT
#pragma once
#include <stddef.h>
#include <stdint.h>
#include "FreeRTOS.h"
struct StaticQueue_t {
    size_t capacity, stride, head, count;
    uint8_t* bytes;
};
using QueueHandle_t = StaticQueue_t*;
QueueHandle_t xQueueCreateStatic(size_t, size_t, uint8_t*, StaticQueue_t*);
bool xQueueSend(QueueHandle_t, const void*, TickType_t);
bool xQueueReceive(QueueHandle_t, void*, TickType_t);
bool xQueueReset(QueueHandle_t);
size_t uxQueueMessagesWaiting(QueueHandle_t);
