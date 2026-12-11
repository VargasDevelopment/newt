// SPDX-License-Identifier: MIT
// The A4's Power key (GPIO8, active high) during the sleep tail: board.h's
// nb_*power* calls, UI task only while input is quiesced. The debounce is the
// X3's (sleep_power_edge.h). The ISR may run on either S3 core, so it keeps its
// own words under a spinlock where the C3 masks its only core's interrupts;
// the caller's state words go unused.
#if !FREEINK_DEVICE_EEGO_A4
#error "A4 power port requires an A4 build"
#endif
#include "a4_power.h"
#include "board.h"

#include <Arduino.h>
#include <BoardConfig.h>
#include <driver/gpio.h>
#include <driver/rtc_io.h>
#include <esp_sleep.h>
#include <esp_timer.h>
#include <freertos/FreeRTOS.h>
#include <hal/gpio_ll.h>

#include "sleep_power_edge.h"

namespace {

constexpr auto power_pin = static_cast<gpio_num_t>(BoardConfig::EEGO_A4.input.power);
static_assert(BoardConfig::EEGO_A4.input.powerActiveHigh);
portMUX_TYPE power_lock = portMUX_INITIALIZER_UNLOCKED;
// A dispatch that read the handler before its removal can still run on the
// other core after finish returns; it can only reach these words.
volatile uint32_t power_state[2];

// With power_lock held.
void ARDUINO_ISR_ATTR sample() {
    nb_sample_power_edge(power_state, gpio_ll_get_level(&GPIO, power_pin), esp_timer_get_time());
}

void ARDUINO_ISR_ATTR capture_power_edge(void *) {
    portENTER_CRITICAL_ISR(&power_lock);
    sample();
    portEXIT_CRITICAL_ISR(&power_lock);
}

bool sample_captured() {
    portENTER_CRITICAL(&power_lock);
    sample();
    const bool captured = power_state[0] == NB_POWER_CAPTURED;
    portEXIT_CRITICAL(&power_lock);
    return captured;
}

}  // namespace

uint32_t nb_capture_power_press(uint32_t *) {
    // Borrow the shared service the panel's BUSY interrupt uses. Only this
    // pin's handler is ours.
    const auto service = gpio_install_isr_service(ARDUINO_ISR_FLAG);
    if (service != ESP_OK && service != ESP_ERR_INVALID_STATE) return 0;
    portENTER_CRITICAL(&power_lock);
    power_state[0] = NB_POWER_HELD;
    power_state[1] = 0;
    sample();
    portEXIT_CRITICAL(&power_lock);
    if (gpio_set_intr_type(power_pin, GPIO_INTR_ANYEDGE) != ESP_OK ||
        gpio_isr_handler_add(power_pin, capture_power_edge, nullptr) != ESP_OK) {
        gpio_set_intr_type(power_pin, GPIO_INTR_DISABLE);
        return 0;
    }
    // Reconcile a release between the first sample and enabling the handler.
    sample_captured();
    return 1;
}

// A held tap can finish debouncing without another interrupt.
uint32_t nb_power_press_requested(uint32_t *) { return sample_captured(); }

uint32_t nb_finish_power_capture(uint32_t *) {
    gpio_isr_handler_remove(power_pin);
    gpio_set_intr_type(power_pin, GPIO_INTR_DISABLE);
    return sample_captured();
}

// EXT1 on the key's high level. The pin stays in the GPIO matrix, where the
// capture's interrupt still sees it, until route_power_wake.
uint32_t nb_arm_power_wake(void) {
    return esp_sleep_enable_ext1_wakeup(1ULL << power_pin, ESP_EXT1_WAKEUP_ANY_HIGH) == ESP_OK;
}

void salamander::a4::route_power_wake() {
    rtc_gpio_init(power_pin);
    rtc_gpio_set_direction(power_pin, RTC_GPIO_MODE_INPUT_ONLY);
    rtc_gpio_pullup_dis(power_pin);
    rtc_gpio_pulldown_en(power_pin);
}
