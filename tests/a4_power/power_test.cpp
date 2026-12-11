// SPDX-License-Identifier: MIT
// The A4 sleep-tail Power capture (a4_power.cpp) over fake IDF GPIO, RTC IO
// and sleep calls. Each ISR dispatch runs the handler the port registered.
#include "a4_power.h"
#include "board.h"
#include "sleep_power_edge.h"

#include <cassert>
#include <cstdio>
#include <driver/gpio.h>
#include <driver/rtc_io.h>
#include <esp_sleep.h>
#include <esp_timer.h>
#include <freertos/FreeRTOS.h>
#include <hal/gpio_ll.h>

using namespace salamander::a4;

gpio_dev_t GPIO;

namespace {

bool lock_held;
uint32_t level;
int64_t now_us;
esp_err_t service_result = ESP_OK;
esp_err_t add_result = ESP_OK;
gpio_isr_t handler;
gpio_isr_t stale_handler;
gpio_int_type_t interrupt = GPIO_INTR_DISABLE;
bool routed;
uint64_t ext1_mask;
void (*while_enabling)();

void lock(portMUX_TYPE *mutex) {
    assert(!*mutex && !lock_held && "power words raced");
    *mutex = lock_held = true;
}

void unlock(portMUX_TYPE *mutex) {
    assert(*mutex && lock_held);
    *mutex = lock_held = false;
}

// The key changes at `us`; an installed handler sees the edge.
void key(uint32_t pressed, int64_t us) {
    level = pressed;
    now_us = us;
    if (handler && interrupt == GPIO_INTR_ANYEDGE) handler(nullptr);
}

// Each tail starts after nb_wait_power_release: the initiating hold is up.
void begin_tail(int64_t us = 0) {
    level = 0;
    now_us = us;
    assert(nb_capture_power_press(nullptr) == 1 && handler);
}

void end_tail(bool expected, const char *witness) {
    stale_handler = handler;
    const bool captured = nb_finish_power_capture(nullptr) != 0;
    if (captured != expected) {
        std::fprintf(stderr, "%s\n", witness);
        assert(false);
    }
    assert(!handler && interrupt == GPIO_INTR_DISABLE && "finish left the handler");
}

}  // namespace

void portENTER_CRITICAL(portMUX_TYPE *mutex) { lock(mutex); }
void portEXIT_CRITICAL(portMUX_TYPE *mutex) { unlock(mutex); }
void portENTER_CRITICAL_ISR(portMUX_TYPE *mutex) { lock(mutex); }
void portEXIT_CRITICAL_ISR(portMUX_TYPE *mutex) { unlock(mutex); }

uint32_t gpio_ll_get_level(gpio_dev_t *hw, uint32_t pin) {
    assert(hw == &GPIO && pin == 8);
    assert(lock_held && "sampled without the lock");
    assert(!routed && "sampled an RTC-routed pad");
    return level;
}

int64_t esp_timer_get_time() { return now_us; }

esp_err_t gpio_install_isr_service(int flags) {
    assert(flags == 0);
    return service_result;
}

esp_err_t gpio_set_intr_type(gpio_num_t pin, gpio_int_type_t type) {
    assert(pin == 8);
    interrupt = type;
    if (type == GPIO_INTR_ANYEDGE && while_enabling) while_enabling();
    return ESP_OK;
}

esp_err_t gpio_isr_handler_add(gpio_num_t pin, gpio_isr_t isr, void *context) {
    assert(pin == 8 && !handler && !context);
    if (add_result == ESP_OK) handler = isr;
    return add_result;
}

esp_err_t gpio_isr_handler_remove(gpio_num_t pin) {
    assert(pin == 8);
    handler = nullptr;
    return ESP_OK;
}

esp_err_t rtc_gpio_init(gpio_num_t pin) {
    assert(pin == 8 && !handler && "arm moved the pin under the capture");
    routed = true;
    return ESP_OK;
}
esp_err_t rtc_gpio_set_direction(gpio_num_t pin, rtc_gpio_mode_t) { assert(pin == 8 && routed); return ESP_OK; }
esp_err_t rtc_gpio_pullup_dis(gpio_num_t pin) { assert(pin == 8 && routed); return ESP_OK; }
esp_err_t rtc_gpio_pulldown_en(gpio_num_t pin) { assert(pin == 8 && routed); return ESP_OK; }

esp_err_t esp_sleep_enable_ext1_wakeup(uint64_t mask, esp_sleep_ext1_wakeup_mode_t mode) {
    assert(mode == ESP_EXT1_WAKEUP_ANY_HIGH);
    ext1_mask = mask;
    return ESP_OK;
}

int main() {
    // Bounce while releasing the initiating hold stays asleep.
    begin_tail();
    key(1, 1000);
    key(0, 2000);
    key(1, 2500);
    key(0, 3000);
    now_us = 200000;
    assert(!nb_power_press_requested(nullptr));
    end_tail(false, "initiating-hold bounce woke the device");

    // A deliberate press bounces on contact and on release; it is kept.
    begin_tail(1000000);
    key(1, 1020000);
    key(0, 1020200);
    key(1, 1020400);
    key(0, 1120000);
    end_tail(true, "a deliberate press was lost to its bounce");

    // A held tap finishes debouncing without another interrupt, and the
    // optional work asking between edges sees it.
    begin_tail(2000000);
    assert(!nb_power_press_requested(nullptr) && "stale capture woke the next tail");
    key(1, 2020000);
    now_us = 2024000;
    assert(!nb_power_press_requested(nullptr));
    now_us = 2030000;
    assert(nb_power_press_requested(nullptr) && "held tap never captured");
    // Arming EXT1 leaves the pad in the GPIO matrix, where the handler still runs.
    assert(nb_arm_power_wake() == 1 && ext1_mask == (1ULL << 8) && !routed && "arm moved the pin");
    end_tail(true, "a held tap was not kept");
    // A dispatch that read the handler before its removal touches only the port's words.
    stale_handler(nullptr);
    route_power_wake();
    assert(routed);
    routed = false;

    // The release can land before the handler exists; the second sample sees it.
    level = 1;
    now_us = 4000000;
    while_enabling = [] { level = 0; now_us = 4001000; };
    assert(nb_capture_power_press(nullptr) == 1);
    while_enabling = nullptr;
    key(1, 4020000);
    key(0, 4120000);
    end_tail(true, "missed a release before the handler");

    // The panel's BUSY interrupt may already own the shared service.
    service_result = ESP_ERR_INVALID_STATE;
    assert(nb_capture_power_press(nullptr) == 1 && handler && "shared ISR service refused");
    end_tail(false, "a quiet tail woke the device");
    service_result = ESP_FAIL;
    assert(nb_capture_power_press(nullptr) == 0 && !handler && interrupt == GPIO_INTR_DISABLE);
    service_result = ESP_OK;
    add_result = ESP_FAIL;
    assert(nb_capture_power_press(nullptr) == 0 && !handler && interrupt == GPIO_INTR_DISABLE);

    std::puts("PASS A4 sleep-tail Power capture: hold bounce, deliberate and held taps, late dispatch, arm order");
}
