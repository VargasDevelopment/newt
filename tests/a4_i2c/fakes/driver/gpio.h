// SPDX-License-Identifier: MIT
#pragma once
#include "i2c_master.h"
enum gpio_mode_t { GPIO_MODE_OUTPUT };
esp_err_t gpio_set_level(gpio_num_t pin, uint32_t level);
esp_err_t gpio_set_direction(gpio_num_t pin, gpio_mode_t mode);
esp_err_t gpio_hold_dis(gpio_num_t pin);
esp_err_t gpio_hold_en(gpio_num_t pin);
