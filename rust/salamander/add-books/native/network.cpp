// SPDX-License-Identifier: MIT
// SDK network and HTTP ports. Rust owns the visit, storage and presentation.
#include "join_qr.h"
#include "request.h"
#include <cerrno>
#include <cstdio>
#include <fcntl.h>
#include <new>
#include <esp_event.h>
#include <esp_netif.h>
#include <esp_private/phy.h>
#include <esp_random.h>
#include <esp_timer.h>
#include <esp_wifi.h>
#include <freertos/FreeRTOS.h>
#include <freertos/task.h>
#include <lwip/sockets.h>

extern "C" void newt_wifi_fence(uint8_t raised);
extern "C" void esp_restart();

namespace {
using newt::add_books::Request;
struct Join {
    char ssid[10];
    char password[11];
    uint8_t qr[newt::add_books::kJoinQrBytes];
};
struct Network {
    int listener = -1;
    Request request{};
    size_t head_bytes = 0;
    int64_t head_deadline = 0;
    esp_netif_t *ap = nullptr;
    bool loop = false;
    bool initialized = false;
    bool running = false;
};

char letter() {
    constexpr char alphabet[] = "abcdefghjkmnpqrstuvwxyz";
    constexpr unsigned count = sizeof(alphabet) - 1;
    unsigned draw;
    do { draw = esp_random() & 255; } while (draw >= (256 / count) * count);
    return alphabet[draw % count];
}

bool open(Network &net, Join &join) {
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

    net.listener = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    sockaddr_in local{};
    local.sin_family = AF_INET;
    local.sin_port = htons(80);
    local.sin_addr.s_addr = address.ip.addr;
    return net.listener >= 0 && lwip_fcntl(net.listener, F_SETFL, O_NONBLOCK) == 0
        && bind(net.listener, reinterpret_cast<const sockaddr *>(&local), sizeof(local)) == 0
        && listen(net.listener, 3) == 0;
}

bool configure_stream(int fd) {
    const timeval receive_timeout{1, 0}, send_timeout{2, 0};
    return lwip_fcntl(fd, F_SETFL, 0) == 0
        && setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &receive_timeout, sizeof(receive_timeout)) == 0
        && setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &send_timeout, sizeof(send_timeout)) == 0;
}

enum class Head { Waiting, Ready, Rejected };

Head read_head(Network &net) {
    if (esp_timer_get_time() >= net.head_deadline) return Head::Rejected;
    auto &request = net.request;
    auto &used = net.head_bytes;
    const int count = recv(request.socket, request.bytes + used, sizeof(request.bytes) - used, MSG_DONTWAIT);
    if (count < 0 && (errno == EAGAIN || errno == EINTR)) return Head::Waiting;
    if (count <= 0) return Head::Rejected;
    const size_t first = used < 3 ? 3 : used;
    used += count;
    for (size_t index = first; index < used; ++index) {
        if (std::memcmp(request.bytes + index - 3, "\r\n\r\n", 4) == 0) {
            return request.parse(index + 1, used) ? Head::Ready : Head::Rejected;
        }
    }
    return used == sizeof(request.bytes) ? Head::Rejected : Head::Waiting;
}

void close_stream(Request &request) {
    if (request.socket >= 0) close(request.socket);
    request.socket = -1;
}

bool send_all(int fd, const void *data, size_t length) {
    const char *bytes = static_cast<const char *>(data);
    while (length) {
        const int count = send(fd, bytes, length, 0);
        if (count <= 0) return false;
        bytes += count;
        length -= count;
    }
    return true;
}
}

extern "C" void newt_add_net_close(Network *network) {
    if (!network) return;
    close_stream(network->request);
    if (network->listener >= 0) close(network->listener);
    if (network->running && esp_wifi_stop() != ESP_OK) esp_restart();
    if (network->initialized && esp_wifi_deinit() != ESP_OK) esp_restart();
    if (network->ap) esp_netif_destroy_default_wifi(network->ap);
    if (network->loop) esp_event_loop_delete_default();
    newt_wifi_fence(0);
    mbedtls_platform_zeroize(network, sizeof(*network));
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

extern "C" Request *newt_add_net_next(Network *network) {
    auto &request = network->request;
    if (request.socket < 0) {
        request.socket = accept(network->listener, nullptr, nullptr);
        if (request.socket >= 0) {
            network->head_bytes = 0;
            network->head_deadline = esp_timer_get_time() + 1000000;
            if (!configure_stream(request.socket)) close_stream(request);
        }
    }
    // Poll a partial head without holding up Done or the visit's idle check.
    if (request.socket >= 0) {
        const Head head = read_head(*network);
        if (head == Head::Ready) return &request;
        if (head == Head::Rejected) close_stream(request);
    }
    vTaskDelay(pdMS_TO_TICKS(50));
    return nullptr;
}
extern "C" const char *newt_add_net_uri(Request *req) { return req->uri; }
extern "C" bool newt_add_net_post(Request *req) { return req->post; }
extern "C" size_t newt_add_net_size(Request *req) { return req->remaining; }
extern "C" bool newt_add_net_header(Request *req, const char *name, char *out, size_t length) {
    return req->header(name, out, length);
}
extern "C" int32_t newt_add_net_read(Request *req, uint8_t *out, size_t length) {
    if (length > req->remaining) length = req->remaining;
    int count;
    if (req->body_at < req->buffered) {
        const size_t available = req->buffered - req->body_at;
        count = length < available ? length : available;
        std::memcpy(out, req->bytes + req->body_at, count);
        req->body_at += count;
    } else {
        count = recv(req->socket, out, length, 0);
    }
    if (count > 0) req->remaining -= count;
    return count < 0 && (errno == EAGAIN || errno == EINTR) ? -2 : count;
}
extern "C" void newt_add_net_reply(Request *req, const char *status, const char *type,
                                  const uint8_t *body, size_t length, bool gzip) {
    char header[256];
    const int bytes = std::snprintf(header, sizeof(header),
        "HTTP/1.1 %s\r\nContent-Type: %s\r\nContent-Length: %zu\r\n"
        "Cache-Control: no-store\r\nContent-Security-Policy: default-src 'self'; frame-ancestors 'none'\r\n"
        "Connection: close\r\n%s\r\n", status, type, length, gzip ? "Content-Encoding: gzip\r\n" : "");
    if (bytes > 0 && static_cast<size_t>(bytes) < sizeof(header) && send_all(req->socket, header, bytes)) {
        send_all(req->socket, body, length);
    }
}
extern "C" void newt_add_net_complete(Request *req) {
    close_stream(*req);
}
