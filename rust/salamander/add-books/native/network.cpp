// SPDX-License-Identifier: MIT
// SDK network and HTTP ports. Rust owns the visit, storage and presentation.
#include "../../board/native/wifi_start.h"
#include "join_qr.h"
#include "request.h"
#include "response.h"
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
#if FREEINK_DEVICE_EEGO_A4
    bool configured = false;
    bool sta = false;
    bool init_failed = false;
#endif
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
    // Require the SDK SoftAP default used by the HTTP Host and Origin checks.
    esp_netif_ip_info_t address{};
    if (esp_netif_get_ip_info(net.ap, &address) != ESP_OK ||
        address.ip.addr != ESP_IP4TOADDR(192, 168, 4, 1)) return false;
    wifi_init_config_t init = WIFI_INIT_CONFIG_DEFAULT();
    init.nvs_enable = 0;
    net.initialized = esp_wifi_init(&init) == ESP_OK;
    if (!net.initialized) {
#if FREEINK_DEVICE_EEGO_A4
        net.init_failed = true;
#endif
        return false;
    }
    if (esp_wifi_set_storage(WIFI_STORAGE_RAM) != ESP_OK) return false;
    phy_bbpll_en_usb(true);
    // Unassociated station mode supplies RF entropy before either secret leaves RAM.
    if (esp_wifi_set_mode(WIFI_MODE_STA) != ESP_OK || salamander::start_wifi() != ESP_OK) return false;
    net.running = true;
    std::memcpy(join.ssid, "Newt-", 5);
    for (unsigned index = 5; index < 9; ++index) join.ssid[index] = letter();
    for (unsigned index = 0; index < 10; ++index) join.password[index] = letter();
    join.ssid[9] = join.password[10] = 0;
    if (esp_wifi_stop() != ESP_OK) return false;
    net.running = false;
    wifi_config_t config{};
    std::memcpy(config.ap.ssid, join.ssid, sizeof(join.ssid));
    std::memcpy(config.ap.password, join.password, sizeof(join.password));
    config.ap.ssid_len = 9;
    config.ap.channel = 1;
    config.ap.authmode = WIFI_AUTH_WPA2_PSK;
    config.ap.max_connection = 1;
    const bool mode_ok = esp_wifi_set_mode(WIFI_MODE_AP) == ESP_OK;
#if FREEINK_DEVICE_EEGO_A4
    if (mode_ok) net.configured = true;
#endif
    const bool configured = mode_ok && esp_wifi_set_config(WIFI_IF_AP, &config) == ESP_OK;
    mbedtls_platform_zeroize(&config, sizeof(config));
    if (!configured || salamander::start_wifi() != ESP_OK) return false;
    net.running = true;
    if (!newt::add_books::join_qr(join.ssid, join.password, join.qr)) return false;

    net.listener = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    sockaddr_in local{};
    local.sin_family = AF_INET;
    local.sin_port = htons(80);
    local.sin_addr.s_addr = address.ip.addr;
#if FREEINK_DEVICE_EEGO_A4
    const int reuse = 1;
    return net.listener >= 0
        && setsockopt(net.listener, SOL_SOCKET, SO_REUSEADDR, &reuse, sizeof(reuse)) == 0
        && lwip_fcntl(net.listener, F_SETFL, O_NONBLOCK) == 0
        && bind(net.listener, reinterpret_cast<const sockaddr *>(&local), sizeof(local)) == 0
        && listen(net.listener, 3) == 0;
#else
    return net.listener >= 0 && lwip_fcntl(net.listener, F_SETFL, O_NONBLOCK) == 0
        && bind(net.listener, reinterpret_cast<const sockaddr *>(&local), sizeof(local)) == 0
        && listen(net.listener, 3) == 0;
#endif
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

#if FREEINK_DEVICE_EEGO_A4
extern "C" void newt_add_net_close_sockets(Network *network) {
    close_stream(network->request);
    if (network->listener >= 0) {
        close(network->listener);
        network->listener = -1;
    }
}

extern "C" bool newt_add_net_stop_wifi(Network *network) {
    if (!network->running) return true;
#ifdef NEWT_DEV_ADD_BOOKS_STA
    if (network->sta) (void)esp_wifi_disconnect();
#endif
    const bool stopped = esp_wifi_stop() == ESP_OK;
    if (stopped) network->running = false;
    return stopped;
}

extern "C" bool newt_add_net_clear_config(Network *network) {
    if (!network->initialized || !network->configured) return true;
    wifi_config_t empty{};
#ifdef NEWT_DEV_ADD_BOOKS_STA
    const wifi_interface_t iface = network->sta ? WIFI_IF_STA : WIFI_IF_AP;
#else
    const wifi_interface_t iface = WIFI_IF_AP;
#endif
    if (iface == WIFI_IF_AP) {
        empty.ap.channel = 1;
        empty.ap.authmode = WIFI_AUTH_OPEN;
        empty.ap.max_connection = 1;
    }
    const bool cleared = esp_wifi_set_config(iface, &empty) == ESP_OK;
    mbedtls_platform_zeroize(&empty, sizeof(empty));
    if (cleared) network->configured = false;
    return cleared;
}

extern "C" bool newt_add_net_deinit_wifi(Network *network) {
    if (!network->initialized) return true;
    const bool deinitialized = esp_wifi_deinit() == ESP_OK;
    if (deinitialized) network->initialized = false;
    return deinitialized;
}

extern "C" bool newt_add_net_destroy_netif(Network *network) {
    if (network->ap) {
        esp_netif_destroy_default_wifi(network->ap);
        network->ap = nullptr;
    }
#ifdef NEWT_DEV_ADD_BOOKS_STA
    const char *ifkey = network->sta ? "WIFI_STA_DEF" : "WIFI_AP_DEF";
#else
    const char *ifkey = "WIFI_AP_DEF";
#endif
    return esp_netif_get_handle_from_ifkey(ifkey) == nullptr;
}

extern "C" bool newt_add_net_delete_loop(Network *network) {
    if (!network->loop) return true;
    const bool deleted = esp_event_loop_delete_default() == ESP_OK;
    if (deleted) network->loop = false;
    return deleted;
}

extern "C" void newt_add_net_release(Network *network, bool free_object) {
    if (free_object) {
        mbedtls_platform_zeroize(network, sizeof(*network));
        delete network;
    } else {
        mbedtls_platform_zeroize(&network->request, sizeof(network->request));
    }
}

extern "C" Network *newt_add_net_open_a4(Join *join, bool *ready, bool *init_failed) {
    *ready = false;
    *init_failed = false;
    auto *network = new(std::nothrow) Network{};
    if (!network) return nullptr;
    newt_wifi_fence(1);
    *ready = open(*network, *join);
    *init_failed = network->init_failed;
    return network;
}
#else
// False means the radio did not stop. Only a chip restart recovers it, and the
// caller owns that restart so the panel powers off first. Teardown stops here.
extern "C" bool newt_add_net_close(Network *network) {
    if (!network) return true;
    close_stream(network->request);
    if (network->listener >= 0) close(network->listener);
    if ((network->running && esp_wifi_stop() != ESP_OK) ||
        (network->initialized && esp_wifi_deinit() != ESP_OK)) return false;
    if (network->ap) esp_netif_destroy_default_wifi(network->ap);
    if (network->loop) esp_event_loop_delete_default();
    newt_wifi_fence(0);
    mbedtls_platform_zeroize(network, sizeof(*network));
    delete network;
    return true;
}

extern "C" Network *newt_add_net_open(Join *join, bool *stuck) {
    auto *network = new(std::nothrow) Network{};
    if (!network) return nullptr;
    newt_wifi_fence(1);
    if (open(*network, *join)) return network;
    *stuck = !newt_add_net_close(network);
    return nullptr;
}
#endif

#ifdef NEWT_DEV_ADD_BOOKS_STA
#include <atomic>
namespace {
struct StaSync {
    std::atomic<bool> got_ip{false};
    std::atomic<uint16_t> disc_reason{0};
};
void sta_event_cb(void *arg, esp_event_base_t base, int32_t id, void *data) {
    auto *sync = static_cast<StaSync *>(arg);
    if (base == IP_EVENT && id == IP_EVENT_STA_GOT_IP) sync->got_ip.store(true);
    else if (base == WIFI_EVENT && id == WIFI_EVENT_STA_DISCONNECTED) {
        auto *ev = static_cast<const wifi_event_sta_disconnected_t *>(data);
        sync->disc_reason.store(ev->reason ? ev->reason : 1);
    }
}
bool listen_sta(Network &net, esp_netif_t *station, Join &join, char *ip_out, size_t ip_cap) {
    esp_netif_ip_info_t info{};
    if (esp_netif_get_ip_info(station, &info) != ESP_OK || info.ip.addr == 0) return false;
    const uint32_t ip = info.ip.addr;
    std::snprintf(ip_out, ip_cap, "%u.%u.%u.%u",
                  unsigned(ip & 255), unsigned((ip >> 8) & 255),
                  unsigned((ip >> 16) & 255), unsigned((ip >> 24) & 255));
    std::memcpy(join.ssid, "DevSTA   ", 10);
    std::memcpy(join.password, "devsta0000", 11);
    std::memset(join.qr, 0, sizeof(join.qr));
    net.listener = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    sockaddr_in local{};
    local.sin_family = AF_INET;
    local.sin_port = htons(80);
    local.sin_addr.s_addr = info.ip.addr;
#if FREEINK_DEVICE_EEGO_A4
    const int reuse = 1;
    return net.listener >= 0
        && setsockopt(net.listener, SOL_SOCKET, SO_REUSEADDR, &reuse, sizeof(reuse)) == 0
        && lwip_fcntl(net.listener, F_SETFL, O_NONBLOCK) == 0
        && bind(net.listener, reinterpret_cast<const sockaddr *>(&local), sizeof(local)) == 0
        && listen(net.listener, 3) == 0;
#else
    return net.listener >= 0 && lwip_fcntl(net.listener, F_SETFL, O_NONBLOCK) == 0
        && bind(net.listener, reinterpret_cast<const sockaddr *>(&local), sizeof(local)) == 0
        && listen(net.listener, 3) == 0;
#endif
}

bool open_sta(Network &net, const uint8_t *ssid, size_t ssid_len, const uint8_t *pass, size_t pass_len,
              Join &join, char *ip_out, size_t ip_cap) {
#if FREEINK_DEVICE_EEGO_A4
    net.sta = true;
#endif
    net.loop = esp_event_loop_create_default() == ESP_OK;
    if (!net.loop || esp_netif_init() != ESP_OK) return false;
    net.ap = esp_netif_create_default_wifi_sta();
    if (!net.ap) return false;
    wifi_init_config_t init = WIFI_INIT_CONFIG_DEFAULT();
    init.nvs_enable = 0;
    net.initialized = esp_wifi_init(&init) == ESP_OK;
    if (!net.initialized) {
#if FREEINK_DEVICE_EEGO_A4
        net.init_failed = true;
#endif
        return false;
    }
    if (esp_wifi_set_storage(WIFI_STORAGE_RAM) != ESP_OK) return false;
    phy_bbpll_en_usb(true);
    StaSync sync{};
    if (esp_event_handler_register(WIFI_EVENT, WIFI_EVENT_STA_DISCONNECTED, sta_event_cb, &sync) != ESP_OK) return false;
    if (esp_event_handler_register(IP_EVENT, IP_EVENT_STA_GOT_IP, sta_event_cb, &sync) != ESP_OK) {
        esp_event_handler_unregister(WIFI_EVENT, WIFI_EVENT_STA_DISCONNECTED, sta_event_cb);
        return false;
    }
    wifi_config_t config{};
    if (ssid_len >= sizeof(config.sta.ssid) || pass_len >= sizeof(config.sta.password)) {
        esp_event_handler_unregister(IP_EVENT, IP_EVENT_STA_GOT_IP, sta_event_cb);
        esp_event_handler_unregister(WIFI_EVENT, WIFI_EVENT_STA_DISCONNECTED, sta_event_cb);
        return false;
    }
    std::memcpy(config.sta.ssid, ssid, ssid_len);
    std::memcpy(config.sta.password, pass, pass_len);
    const bool mode_ok = esp_wifi_set_mode(WIFI_MODE_STA) == ESP_OK;
#if FREEINK_DEVICE_EEGO_A4
    if (mode_ok) net.configured = true;
#endif
    bool ok = mode_ok && esp_wifi_set_config(WIFI_IF_STA, &config) == ESP_OK;
    mbedtls_platform_zeroize(&config, sizeof(config));
    if (ok) {
        ok = salamander::start_wifi() == ESP_OK;
        net.running = ok;
    }
    if (ok) ok = esp_wifi_connect() == ESP_OK;
    const int64_t deadline = esp_timer_get_time() + 15000000LL;
    while (ok && !sync.got_ip.load() && !sync.disc_reason.load() && esp_timer_get_time() < deadline) {
        vTaskDelay(pdMS_TO_TICKS(50));
    }
    esp_event_handler_unregister(IP_EVENT, IP_EVENT_STA_GOT_IP, sta_event_cb);
    esp_event_handler_unregister(WIFI_EVENT, WIFI_EVENT_STA_DISCONNECTED, sta_event_cb);
    if (!ok || !sync.got_ip.load()) return false;
    return listen_sta(net, net.ap, join, ip_out, ip_cap);
}
}
// The bounded firmware join owns Wi-Fi. This handle owns only HTTP sockets.
extern "C" void newt_add_net_end_sta(Network *network) {
    close_stream(network->request);
    if (network->listener >= 0) close(network->listener);
    mbedtls_platform_zeroize(network, sizeof(*network));
    delete network;
}
extern "C" Network *newt_add_net_listen_sta(Join *join, char *ip_out, size_t ip_cap) {
    auto *station = esp_netif_get_handle_from_ifkey("WIFI_STA_DEF");
    if (!station) return nullptr;
    auto *network = new(std::nothrow) Network{};
    if (!network) return nullptr;
    if (listen_sta(*network, station, *join, ip_out, ip_cap)) return network;
    newt_add_net_end_sta(network);
    return nullptr;
}
#if FREEINK_DEVICE_EEGO_A4
extern "C" Network *newt_add_net_open_sta_a4(const uint8_t *ssid, size_t ssid_len,
                                             const uint8_t *pass, size_t pass_len,
                                             Join *join, char *ip_out, size_t ip_cap,
                                             bool *ready, bool *init_failed) {
    *ready = false;
    *init_failed = false;
    auto *network = new(std::nothrow) Network{};
    if (!network) return nullptr;
    newt_wifi_fence(1);
    *ready = open_sta(*network, ssid, ssid_len, pass, pass_len, *join, ip_out, ip_cap);
    *init_failed = network->init_failed;
    return network;
}
#else
extern "C" Network *newt_add_net_open_sta(const uint8_t *ssid, size_t ssid_len,
                                          const uint8_t *pass, size_t pass_len,
                                          Join *join, char *ip_out, size_t ip_cap,
                                          bool *stuck) {
    auto *network = new(std::nothrow) Network{};
    if (!network) return nullptr;
    newt_wifi_fence(1);
    if (open_sta(*network, ssid, ssid_len, pass, pass_len, *join, ip_out, ip_cap)) return network;
    *stuck = !newt_add_net_close(network);
    return nullptr;
}
#endif
#endif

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
    char header[NEWT_ADD_BOOKS_REPLY_HEADER_CAP];
    const int bytes = std::snprintf(header, sizeof(header), NEWT_ADD_BOOKS_REPLY_HEADER_FMT,
        status, type, length, gzip ? "Content-Encoding: gzip\r\n" : "");
    if (bytes > 0 && static_cast<size_t>(bytes) < sizeof(header) && send_all(req->socket, header, bytes)) {
        send_all(req->socket, body, length);
    }
}
extern "C" void newt_add_net_complete(Request *req) {
    close_stream(*req);
}
