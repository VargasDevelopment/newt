// SPDX-License-Identifier: MIT
#pragma once
#include "esp_crt_bundle.h"
#include <cstdint>

struct esp_timer;
typedef struct esp_timer* esp_timer_handle_t;
typedef void (*esp_timer_cb_t)(void* arg);
struct esp_timer_create_args_t {
    esp_timer_cb_t callback;
    void* arg;
    const char* name;
};
esp_err_t esp_timer_create(const esp_timer_create_args_t* args, esp_timer_handle_t* out);
esp_err_t esp_timer_start_periodic(esp_timer_handle_t timer, std::uint64_t period_us);
esp_err_t esp_timer_stop(esp_timer_handle_t timer);
esp_err_t esp_timer_delete(esp_timer_handle_t timer);
