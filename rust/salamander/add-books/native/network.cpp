// SPDX-License-Identifier: MIT
// SDK network and HTTP ports. Rust owns the visit, storage and presentation.
#include "join_qr.h"
#include <atomic>
#include <cstdlib>
#include <new>
#include <esp_event.h>
#include <esp_http_server.h>
#include <esp_netif.h>
#include <esp_private/phy.h>
#include <esp_random.h>
#include <esp_wifi.h>
#include <freertos/FreeRTOS.h>
#include <freertos/queue.h>
#include <freertos/task.h>

extern "C" void newt_wifi_fence(uint8_t raised);
extern "C" void esp_restart();

namespace {
struct Join {
    char ssid[10];
    char password[11];
    uint8_t qr[newt::add_books::kJoinQrBytes];
};
struct Network {
    QueueHandle_t requests = nullptr;
    httpd_handle_t server = nullptr;
    esp_netif_t *ap = nullptr;
    bool loop = false;
    bool initialized = false;
    bool running = false;
    std::atomic<bool> closing{false};
    std::atomic<bool> handling{false};
};

char letter() {
    constexpr char alphabet[] = "abcdefghjkmnpqrstuvwxyz";
    constexpr unsigned count = sizeof(alphabet) - 1;
    unsigned draw;
    do { draw = esp_random() & 255; } while (draw >= (256 / count) * count);
    return alphabet[draw % count];
}

esp_err_t request(httpd_req_t *req) {
    auto *network = static_cast<Network *>(req->user_ctx);
    network->handling = true;
    struct Handler {
        Network *network;
        ~Handler() { network->handling = false; }
    } handling{network};
    if (network->closing || uxQueueSpacesAvailable(network->requests) == 0) {
        return httpd_resp_send_err(req, HTTPD_500_INTERNAL_SERVER_ERROR, nullptr);
    }
    httpd_req_t *copy = nullptr;
    if (httpd_req_async_handler_begin(req, &copy) != ESP_OK) {
        return httpd_resp_send_err(req, HTTPD_500_INTERNAL_SERVER_ERROR, nullptr);
    }
    if (xQueueSend(network->requests, &copy, 0) != pdTRUE) {
        httpd_req_async_handler_complete(copy);
        return ESP_FAIL;
    }
    return ESP_OK;
}

bool open(Network &net, Join &join) {
    net.requests = xQueueCreate(1, sizeof(httpd_req_t *));
    if (!net.requests) return false;
    net.loop = esp_event_loop_create_default() == ESP_OK;
    if (!net.loop || esp_netif_init() != ESP_OK) return false;
    net.ap = esp_netif_create_default_wifi_ap();
    if (!net.ap) return false;
    // The default ESP32 SoftAP address is 192.168.4.1. Confirm before serving it.
    esp_netif_ip_info_t address{};
    if (esp_netif_get_ip_info(net.ap, &address) != ESP_OK ||
        address.ip.addr != ESP_IP4TOADDR(192, 168, 4, 1)) return false;
    wifi_init_config_t init = WIFI_INIT_CONFIG_DEFAULT();
    init.nvs_enable = 0;
    net.initialized = esp_wifi_init(&init) == ESP_OK;
    if (!net.initialized || esp_wifi_set_storage(WIFI_STORAGE_RAM) != ESP_OK) return false;
    phy_bbpll_en_usb(true);
    // Unassociated station mode supplies RF entropy before either secret leaves RAM.
    if (esp_wifi_set_mode(WIFI_MODE_STA) != ESP_OK || esp_wifi_start() != ESP_OK) return false;
    net.running = true;
    std::memcpy(join.ssid, "Newt-", 5);
    for (unsigned index = 5; index < 9; ++index) join.ssid[index] = letter();
    for (unsigned index = 0; index < 10; ++index) join.password[index] = letter();
    if (esp_wifi_stop() != ESP_OK) return false;
    net.running = false;
    wifi_config_t config{};
    std::memcpy(config.ap.ssid, join.ssid, sizeof(join.ssid));
    std::memcpy(config.ap.password, join.password, sizeof(join.password));
    config.ap.ssid_len = 9;
    config.ap.channel = 1;
    config.ap.authmode = WIFI_AUTH_WPA2_PSK;
    config.ap.max_connection = 1;
    const bool configured = esp_wifi_set_mode(WIFI_MODE_AP) == ESP_OK
        && esp_wifi_set_config(WIFI_IF_AP, &config) == ESP_OK;
    mbedtls_platform_zeroize(&config, sizeof(config));
    if (!configured || esp_wifi_start() != ESP_OK) return false;
    net.running = true;
    if (!newt::add_books::join_qr(join.ssid, join.password, join.qr)) return false;

    httpd_config_t config_http = HTTPD_DEFAULT_CONFIG();
    config_http.stack_size = 5120;
    config_http.max_uri_handlers = 2;
    config_http.max_open_sockets = 3;
    config_http.recv_wait_timeout = 1;
    config_http.send_wait_timeout = 2;
    config_http.lru_purge_enable = true;
    config_http.uri_match_fn = httpd_uri_match_wildcard;
    if (httpd_start(&net.server, &config_http) != ESP_OK) return false;
    httpd_uri_t route{};
    route.uri = "/*";
    route.method = HTTP_GET;
    route.handler = request;
    route.user_ctx = &net;
    if (httpd_register_uri_handler(net.server, &route) != ESP_OK) return false;
    route.method = HTTP_POST;
    return httpd_register_uri_handler(net.server, &route) == ESP_OK;
}
}

extern "C" void newt_add_net_close(Network *network) {
    if (!network) return;
    network->closing = true;
    // Wait for the handler that could already have taken a request copy.
    while (network->handling) vTaskDelay(1);
    httpd_req_t *request = nullptr;
    if (network->requests && xQueueReceive(network->requests, &request, 0) == pdTRUE) {
        httpd_req_async_handler_complete(request);
    }
    if (network->server && httpd_stop(network->server) != ESP_OK) esp_restart();
    if (network->requests) vQueueDelete(network->requests);
    if (network->running && esp_wifi_stop() != ESP_OK) esp_restart();
    if (network->initialized && esp_wifi_deinit() != ESP_OK) esp_restart();
    if (network->ap) esp_netif_destroy_default_wifi(network->ap);
    if (network->loop) esp_event_loop_delete_default();
    newt_wifi_fence(0);
    delete network;
}

extern "C" Network *newt_add_net_open(Join *join) {
    auto *network = new(std::nothrow) Network{};
    if (!network) return nullptr;
    newt_wifi_fence(1);
    if (open(*network, *join)) return network;
    newt_add_net_close(network);
    return nullptr;
}

extern "C" httpd_req_t *newt_add_net_next(Network *network) {
    httpd_req_t *req = nullptr;
    xQueueReceive(network->requests, &req, pdMS_TO_TICKS(50));
    return req;
}
extern "C" const char *newt_add_net_uri(httpd_req_t *req) { return req->uri; }
extern "C" bool newt_add_net_post(httpd_req_t *req) { return req->method == HTTP_POST; }
extern "C" size_t newt_add_net_size(httpd_req_t *req) { return req->content_len; }
extern "C" bool newt_add_net_header(httpd_req_t *req, const char *name, char *out, size_t length) {
    return httpd_req_get_hdr_value_str(req, name, out, length) == ESP_OK;
}
extern "C" int32_t newt_add_net_read(httpd_req_t *req, uint8_t *out, size_t length) {
    int count = httpd_req_recv(req, reinterpret_cast<char *>(out), length);
    return count == HTTPD_SOCK_ERR_TIMEOUT ? -2 : count < 0 ? -1 : count;
}
extern "C" void newt_add_net_reply(httpd_req_t *req, const char *status, const char *type,
                                  const uint8_t *body, size_t length) {
    httpd_resp_set_status(req, status);
    httpd_resp_set_type(req, type);
    httpd_resp_set_hdr(req, "Cache-Control", "no-store");
    httpd_resp_set_hdr(req, "Content-Security-Policy", "default-src 'self'; frame-ancestors 'none'");
    httpd_resp_set_hdr(req, "Connection", "close");
    httpd_resp_send(req, reinterpret_cast<const char *>(body), length);
}
extern "C" void newt_add_net_complete(httpd_req_t *req) {
    const auto server = req->handle;
    const auto socket = httpd_req_to_sockfd(req);
    httpd_req_async_handler_complete(req);
    httpd_sess_trigger_close(server, socket);
}
