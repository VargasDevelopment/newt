// SPDX-License-Identifier: MIT
#pragma once
#include "driver/gpio.h"
enum rtc_gpio_mode_t { RTC_GPIO_MODE_INPUT_ONLY };
esp_err_t rtc_gpio_init(gpio_num_t pin);
esp_err_t rtc_gpio_set_direction(gpio_num_t pin, rtc_gpio_mode_t mode);
esp_err_t rtc_gpio_pullup_dis(gpio_num_t pin);
esp_err_t rtc_gpio_pulldown_en(gpio_num_t pin);
