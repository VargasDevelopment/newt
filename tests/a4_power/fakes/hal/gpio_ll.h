// SPDX-License-Identifier: MIT
#pragma once
#include <stdint.h>
struct gpio_dev_t {};
extern gpio_dev_t GPIO;
uint32_t gpio_ll_get_level(gpio_dev_t *hw, uint32_t pin);
