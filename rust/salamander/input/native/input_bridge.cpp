// SPDX-License-Identifier: MIT
#include "input_bridge.h"
#if FREEINK_DEVICE_EEGO_A4
#include "a4_input_compile_contract.h"
#else
#include "x3_input_compile_contract.h"
#include <InputManager.h>
#endif
#include <freertos/FreeRTOS.h>
#include <freertos/queue.h>
#include <freertos/task.h>
#include "press_event.h"
#if NEWT_DEV_USB
#include "dev_gate.h"
using PressEvent = newt::dev::ButtonEvent;
#else
using PressEvent = uint8_t;
#endif
#if FREEINK_DEVICE_EEGO_A4
#include "a4_buttons.h"
#include "../../board/native/a4_wake_trace.h"
#include <driver/rtc_io.h>
using salamander::a4::Buttons;
namespace {
constexpr auto Pins = BoardConfig::EEGO_A4.input;
}
void Buttons::begin() {
    pinMode(Pins.up, INPUT_PULLUP);
    pinMode(Pins.down, INPUT_PULLUP);
    const auto power = static_cast<gpio_num_t>(Pins.power);
    // EXT1 can leave this pad held across both wake and rejected sleep.
    rtc_gpio_hold_dis(power);
    rtc_gpio_deinit(power);
    pinMode(Pins.power, INPUT_PULLDOWN);
}
bool Buttons::physical_power() { return digitalRead(Pins.power) == HIGH; }
void Buttons::update() {
    const uint32_t now = millis();
    const uint8_t sample = (digitalRead(Pins.up) == LOW ? 1 : 0) |
        (digitalRead(Pins.down) == LOW ? 2 : 0) | (physical_power() ? Power : 0);
    edges = 0;
    if (sample != previous) {
        previous = sample;
        changed_at = now;
    } else if (now - changed_at >= 10) {
        edges = sample & ~stable;
        salamander::a4::wake_trace::buttons(stable, sample);
        stable = sample;
    }
}
void np_update(void *input) { static_cast<Buttons*>(input)->update(); }
uint8_t np_physical_power(void *) { return Buttons::physical_power(); }
uint8_t np_logical_power(void *input) { return static_cast<Buttons*>(input)->power(); }
uint8_t np_confirm_down(void *) { return 0; }
uint8_t np_pressed(void *input, uint8_t button) { return static_cast<Buttons*>(input)->pressed(button); }
#else
static_assert(InputManager::BTN_BACK == 0 && InputManager::BTN_CONFIRM == 1 &&
    InputManager::BTN_LEFT == 2 && InputManager::BTN_RIGHT == 3 &&
    InputManager::BTN_UP == 4 && InputManager::BTN_DOWN == 5 && InputManager::BTN_POWER == 6);
void np_update(void *input) { static_cast<InputManager*>(input)->update(); }
uint8_t np_physical_power(void *input) {
    return static_cast<InputManager*>(input)->isPowerButtonPhysicallyPressed();
}
uint8_t np_logical_power(void *input) {
    return static_cast<InputManager*>(input)->isPressed(InputManager::BTN_POWER);
}
uint8_t np_confirm_down(void *input) {
    return static_cast<InputManager*>(input)->isPressed(InputManager::BTN_CONFIRM);
}
uint8_t np_pressed(void *input, uint8_t button) {
    return static_cast<InputManager*>(input)->wasPressed(button);
}
#endif
#if NEWT_DEV_USB
bool *np_gate_enter(void *pointer) {
    return np_port_gate_enter(*static_cast<np_dev_gate*>(pointer));
}
void np_gate_exit(void *pointer) {
    np_port_gate_exit(*static_cast<np_dev_gate*>(pointer));
}
#endif
static PressEvent eventFor(uint8_t button) {
#if NEWT_DEV_USB
    return {0, button};
#else
    return button;
#endif
}
uint8_t np_tail(void *queue, uint8_t button) {
    const auto event = eventFor(button);
    return xQueueSend(static_cast<QueueHandle_t>(queue), &event, 0) == pdTRUE;
}
uint8_t np_front_wait(void *queue, uint8_t button) {
    const auto event = eventFor(button);
    return xQueueSendToFront(static_cast<QueueHandle_t>(queue), &event, portMAX_DELAY) == pdTRUE;
}
static void exportEvent(const PressEvent& event, struct np_event *out) {
#if NEWT_DEV_USB
    *out = {event.ticket, event.button};
#else
    *out = {0, event};
#endif
}
uint8_t np_receive(void *queue, struct np_event *out) {
    PressEvent event;
    if (xQueueReceive(static_cast<QueueHandle_t>(queue), &event, 0) != pdTRUE) return 0;
    exportEvent(event, out);
    return 1;
}
uint8_t np_peek(void *queue, struct np_event *out) {
    PressEvent event;
    if (xQueuePeek(static_cast<QueueHandle_t>(queue), &event, 0) != pdTRUE) return 0;
    exportEvent(event, out);
    return 1;
}
uint8_t np_pending(void *queue) {
    return uxQueueMessagesWaiting(static_cast<QueueHandle_t>(queue)) != 0;
}
void np_delay_ms(uint32_t ms) { vTaskDelay(pdMS_TO_TICKS(ms)); }

#if NEWT_DEV_USB
uint8_t np_send_ticket(void *queue, uint32_t ticket, uint8_t button) {
    const PressEvent event{ticket, button};
    return xQueueSend(static_cast<QueueHandle_t>(queue), &event, 0) == pdTRUE;
}
#endif
