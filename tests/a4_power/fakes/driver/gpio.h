// SPDX-License-Identifier: MIT
#pragma once
#include "esp_err.h"
enum gpio_num_t { GPIO_NUM_8 = 8 };
enum gpio_int_type_t { GPIO_INTR_DISABLE, GPIO_INTR_ANYEDGE = 3 };
using gpio_isr_t = void (*)(void *);
esp_err_t gpio_install_isr_service(int flags);
esp_err_t gpio_set_intr_type(gpio_num_t pin, gpio_int_type_t type);
esp_err_t gpio_isr_handler_add(gpio_num_t pin, gpio_isr_t handler, void *context);
esp_err_t gpio_isr_handler_remove(gpio_num_t pin);
