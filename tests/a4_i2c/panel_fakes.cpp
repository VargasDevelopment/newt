// SPDX-License-Identifier: MIT
#include <cassert>
#include <cstring>
#include <string>
#include <Arduino.h>
#include <driver/gpio.h>
#include <freertos/queue.h>

bool light_on;
#ifdef NEWT_PREVIEW_A4
extern "C" void preview_a4_light_pin(int high);
#endif
bool touch_released;
// Sleep preparation's pin holds and RTC routing, in order.
std::string sleep_steps;
void pinMode(int pin, int mode) {
    assert(((pin == 3 || pin == 12) && mode == OUTPUT) || ((pin == 1 || pin == 2) && mode == INPUT));
}
void digitalWrite(int pin, int value) {
    assert(pin == 3 || pin == 12);
    if (pin == 12) light_on = value == HIGH;
#ifdef NEWT_PREVIEW_A4
    if (pin == 12) preview_a4_light_pin(value == HIGH);
#endif
    if (pin == 3) touch_released = value == HIGH;
}
void delay(unsigned long) {}
esp_err_t gpio_hold_dis(gpio_num_t pin) {
    assert(pin == 3);
    return ESP_OK;
}
esp_err_t gpio_hold_en(gpio_num_t pin) {
    sleep_steps += "hold " + std::to_string(pin) + "; ";
    return ESP_OK;
}
namespace salamander::a4 {
void route_power_wake() { sleep_steps += "route; "; }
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
