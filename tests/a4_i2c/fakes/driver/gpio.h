// SPDX-License-Identifier: MIT
#pragma once
#include "i2c_master.h"
esp_err_t gpio_hold_dis(gpio_num_t pin);
esp_err_t gpio_hold_en(gpio_num_t pin);
