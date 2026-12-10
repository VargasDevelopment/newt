// SPDX-License-Identifier: MIT
#include <cassert>
#include <cstring>
#include <Arduino.h>
#include <driver/gpio.h>
#include <freertos/queue.h>

bool light_on;
bool touch_released;
void pinMode(int pin, int mode) { assert((pin == 3 || pin == 12) && mode == OUTPUT); }
void digitalWrite(int pin, int value) {
    assert(pin == 3 || pin == 12);
    if (pin == 12) light_on = value == HIGH;
    if (pin == 3) touch_released = value == HIGH;
}
void delay(unsigned long) {}
esp_err_t gpio_hold_dis(gpio_num_t pin) {
    assert(pin == 3);
    return ESP_OK;
}

void portENTER_CRITICAL(portMUX_TYPE* lock) { assert(!*lock); *lock = true; }
void portEXIT_CRITICAL(portMUX_TYPE* lock) { assert(*lock); *lock = false; }

QueueHandle_t xQueueCreateStatic(size_t capacity, size_t stride, uint8_t* bytes, StaticQueue_t* queue) {
    assert(capacity && stride && bytes);
    *queue = {capacity, stride, 0, 0, bytes};
    return queue;
}
bool xQueueSend(QueueHandle_t queue, const void* event, TickType_t ticks) {
    assert(ticks == 0);
    if (queue->count == queue->capacity) return false;
    const size_t tail = (queue->head + queue->count) % queue->capacity;
    std::memcpy(queue->bytes + tail * queue->stride, event, queue->stride);
    ++queue->count;
    return pdPASS;
}
bool xQueueReceive(QueueHandle_t queue, void* event, TickType_t ticks) {
    assert(ticks == 0);
    if (!queue->count) return false;
    std::memcpy(event, queue->bytes + queue->head * queue->stride, queue->stride);
    queue->head = (queue->head + 1) % queue->capacity;
    --queue->count;
    return pdPASS;
}
bool xQueueReset(QueueHandle_t queue) {
    queue->head = 0;
    queue->count = 0;
    return pdPASS;
}

size_t uxQueueMessagesWaiting(QueueHandle_t queue) { return queue->count; }
