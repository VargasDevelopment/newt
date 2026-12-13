// SPDX-License-Identifier: MIT
// The real Wi-Fi start helper over a recording IDF fake, built once per board.
#include "wifi_start.h"
#include <cstdio>
#include <cstdlib>
#include <string>

namespace {
std::string calls;
esp_err_t start_result = ESP_OK, cap_result = ESP_OK;

void expect(bool ok, const char* witness) {
    if (ok) return;
    std::fprintf(stderr, "%s (calls: %s)\n", witness, calls.c_str());
    std::exit(1);
}

esp_err_t run(esp_err_t start, esp_err_t cap) {
    calls.clear();
    start_result = start;
    cap_result = cap;
    return salamander::start_wifi();
}
}  // namespace

esp_err_t esp_wifi_start() { calls += "start "; return start_result; }
esp_err_t esp_wifi_stop() { calls += "stop "; return ESP_OK; }
#if FREEINK_DEVICE_EEGO_A4
// The X3 build leaves these undefined, so any X3 reference fails the link.
esp_err_t esp_wifi_set_max_tx_power(int8_t power) {
    calls += "cap:" + std::to_string(power) + " ";
    return cap_result;
}
void salamander::a4::finish_touch() { calls += "touch "; }
#endif

int main() {
#if FREEINK_DEVICE_EEGO_A4
    // Stock A4 V1.0.3 holds the radio at 15 dBm, 60 quarter-dBm steps.
    const esp_err_t started = run(ESP_OK, ESP_OK);
    expect(calls.rfind("touch ", 0) == 0, "Wi-Fi started beside the touch upload");
    expect(calls.rfind("touch start ", 0) == 0, "Wi-Fi capped before it started");
    expect(started == ESP_OK && calls == "touch start cap:60 ", "A4 radio started uncapped");
    const esp_err_t refused = run(ESP_OK, ESP_ERR_INVALID_ARG);
    expect(refused == ESP_ERR_INVALID_ARG, "refused cap reported as a started radio");
    expect(calls == "touch start cap:60 stop ", "refused cap left the radio running");
    expect(run(ESP_ERR_WIFI_NOT_INIT, ESP_OK) == ESP_ERR_WIFI_NOT_INIT && calls == "touch start ",
           "failed start was capped or stopped");
    std::puts("PASS A4 finishes the touch upload, starts Wi-Fi capped at 15 dBm and stops it when the cap is refused");
#else
    expect(run(ESP_OK, ESP_OK) == ESP_OK && calls == "start ", "X3 start changed");
    expect(run(ESP_ERR_WIFI_NOT_INIT, ESP_OK) == ESP_ERR_WIFI_NOT_INIT && calls == "start ", "X3 start failure changed");
    std::puts("PASS X3 starts Wi-Fi at the radio default without a cap call");
#endif
}
