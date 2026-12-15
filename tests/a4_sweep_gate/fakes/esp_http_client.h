// SPDX-License-Identifier: MIT
#pragma once
#include "esp_crt_bundle.h"
#include <cstdint>

struct esp_http_client;
typedef struct esp_http_client* esp_http_client_handle_t;
enum esp_http_client_event_id_t { HTTP_EVENT_ON_HEADER = 3 };
enum esp_http_client_method_t { HTTP_METHOD_GET = 0, HTTP_METHOD_POST = 1 };
struct esp_http_client_event_t {
    esp_http_client_event_id_t event_id;
    void* user_data;
    const char* header_key;
    const char* header_value;
};
typedef esp_err_t (*http_event_handle_cb)(esp_http_client_event_t* evt);
struct esp_http_client_config_t {
    const char* url;
    int timeout_ms;
    bool disable_auto_redirect;
    int buffer_size;
    int buffer_size_tx;
    const char* user_agent;
    http_event_handle_cb event_handler;
    esp_err_t (*crt_bundle_attach)(void* conf);
};
esp_http_client_handle_t esp_http_client_init(const esp_http_client_config_t* config);
esp_err_t esp_http_client_open(esp_http_client_handle_t client, int write_len);
esp_err_t esp_http_client_get_and_clear_last_tls_error(esp_http_client_handle_t client, int* code, int* flags);
esp_err_t esp_http_client_set_user_data(esp_http_client_handle_t client, void* user_data);
esp_err_t esp_http_client_set_method(esp_http_client_handle_t client, esp_http_client_method_t method);
esp_err_t esp_http_client_set_header(esp_http_client_handle_t client, const char* key, const char* value);
int esp_http_client_write(esp_http_client_handle_t client, const char* buffer, int len);
std::int64_t esp_http_client_fetch_headers(esp_http_client_handle_t client);
int esp_http_client_get_status_code(esp_http_client_handle_t client);
int esp_http_client_read(esp_http_client_handle_t client, char* buffer, int len);
bool esp_http_client_is_complete_data_received(esp_http_client_handle_t client);
esp_err_t esp_http_client_close(esp_http_client_handle_t client);
esp_err_t esp_http_client_cleanup(esp_http_client_handle_t client);
