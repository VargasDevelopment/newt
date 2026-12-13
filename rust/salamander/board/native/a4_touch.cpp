// SPDX-License-Identifier: MIT
#include "a4_peripherals.h"

#include <Arduino.h>
#include <atomic>
#include <driver/gpio.h>

#include "BoardConfig.h"
#include "a4_wake_trace.h"
#include "gsl/EegoA4GslFirmware.h"

namespace salamander::a4 {
namespace {

constexpr auto Touch = a4_i2c::Peripheral::Touch;
using wake_trace::Event;
constexpr auto& Board = BoardConfig::EEGO_A4;
constexpr auto ResetPin = Board.touch.reset;
static_assert(ResetPin >= 0);
constexpr uint32_t LoaderStackBytes = 4096;

enum class Load : uint8_t { Off, Armed, Loading, Ready, Failed };
std::atomic<Load> state{Load::Off};
// Maximum digitizer coordinates from the pinned SDK's GSL calibration.
constexpr unsigned RawXMax = 920;
constexpr unsigned RawYMax = 680;

// FreeInk gslCalibrate first produces portrait pixels. Trim the rotated
// axes with the board fit before scaling them to the native raster.
uint16_t axis(unsigned value, unsigned low, unsigned high, unsigned extent) {
    if (value <= low) return 0;
    if (value >= high) return extent - 1;
    return (value - low) * (extent - 1) / (high - low);
}

TouchPoint calibrate(unsigned x, unsigned y) {
    const auto screen_x = (y > RawYMax ? RawYMax : y) * (Board.displayHeight - 1) / RawYMax;
    const auto screen_y = (RawXMax - x) * (Board.displayWidth - 1) / RawXMax;
    const auto& fit = Board.touch;
    return {axis(screen_y, fit.rawMinX, fit.rawMaxX, Board.displayWidth),
            axis(Board.displayHeight - 1 - screen_x, fit.rawMinY, fit.rawMaxY, Board.displayHeight)};
}

struct Step {
    uint8_t reg;
    uint8_t value;
    uint8_t wait_ms;
    uint8_t bytes = 1;
};

constexpr Step Reset[] = {{0xe0, 0x88, 20}, {0x80, 3, 5}, {0xe4, 4, 5}, {0xe0, 0, 20}};
constexpr Step Clear[] = {{0xe0, 0x88, 20}, {0xe4, 4, 10}, {0xbc, 0, 10, 4}};
constexpr Step Start[] = {{0xe0, 0, 10}};

template <size_t N>
esp_err_t run(const Step (&steps)[N]) {
    for (const auto& step : steps) {
        const uint8_t packet[] = {step.reg, step.value, 0, 0, 0};
        const auto result = a4_i2c::write(Touch, packet, 1 + step.bytes);
        if (result != ESP_OK) return result;
        delay(step.wait_ms);
    }
    return ESP_OK;
}

esp_err_t upload() {
    for (const auto& entry : freeink::EEGO_A4_GSL_FIRMWARE) {
        const uint8_t packet[] = {
            entry.reg, uint8_t(entry.value), uint8_t(entry.value >> 8),
            uint8_t(entry.value >> 16), uint8_t(entry.value >> 24),
        };
        const auto result = a4_i2c::write(Touch, packet, entry.reg == 0xf0 ? 2 : 5);
        if (result != ESP_OK) return result;
    }
    return ESP_OK;
}

esp_err_t verify() {
    uint8_t status[4];
    const auto result = a4_i2c::read_register(Touch, 0xb0, status, sizeof(status));
    if (result != ESP_OK) return result;
    for (const auto byte : status) {
        if (byte != 0x5a) return ESP_ERR_INVALID_RESPONSE;
    }
    return ESP_OK;
}

esp_err_t load_firmware() {
    auto result = gpio_hold_dis(static_cast<gpio_num_t>(ResetPin));
    if (result != ESP_OK) return result;
    pinMode(ResetPin, OUTPUT);
    digitalWrite(ResetPin, LOW);
    delay(20);
    digitalWrite(ResetPin, HIGH);
    delay(50);

    if ((result = a4_i2c::probe(Touch)) != ESP_OK) return result;

    // Pinned FreeInk InputManager's GSLX680 reset/upload/start sequence.
    if ((result = run(Reset)) != ESP_OK || (result = run(Clear)) != ESP_OK ||
        (result = run(Clear)) != ESP_OK || (result = run(Reset)) != ESP_OK ||
        (result = run(Clear)) != ESP_OK || (result = upload()) != ESP_OK ||
        (result = run(Start)) != ESP_OK || (result = run(Clear)) != ESP_OK ||
        (result = run(Start)) != ESP_OK) return result;
    delay(30);
    result = verify();
    if (result != ESP_ERR_INVALID_RESPONSE) return result;
    if ((result = run(Clear)) != ESP_OK || (result = run(Start)) != ESP_OK) return result;
    return verify();
}

// Runs under start_touch's lease. Until Ready, poll_touch stays off the bus
// and teardown joins first, so every Touch call meanwhile is this upload's.
void load() {
    wake_trace::gsl_load_begin();
    const auto result = load_firmware();
    if (result != ESP_OK) digitalWrite(ResetPin, LOW);
    a4_i2c::end_lease();
    state.store(result == ESP_OK ? Load::Ready : Load::Failed, std::memory_order_release);
    wake_trace::mark(Event::GslLoadEnd, result == ESP_OK);
}

void loader(void*) {
    load();
    vTaskDelete(nullptr);
}

}  // namespace

esp_err_t begin_touch() {
    if (state.load() != Load::Off) return ESP_ERR_INVALID_STATE;
    const auto result = a4_i2c::begin();
    if (result == ESP_OK) state.store(Load::Armed);
    return result;
}

void start_touch() {
    auto armed = Load::Armed;
    if (!state.compare_exchange_strong(armed, Load::Loading)) return;
    // Lease before the loader exists, so no client meets the bus between
    // this return and the loader's first transfer.
    a4_i2c::lease(Touch);
    wake_trace::mark(Event::GslStart);
    // The UI and the input producer share one core. A transient task on the
    // other core keeps the upload off both; without one, load here as before.
    const BaseType_t other_core = xPortGetCoreID() == 0 ? 1 : 0;
    if (xTaskCreatePinnedToCore(loader, "newt_gsl", LoaderStackBytes, nullptr, 1, nullptr, other_core) != pdPASS) {
        load();
    }
}

void join_touch() {
    auto armed = Load::Armed;
    if (state.compare_exchange_strong(armed, Load::Off)) return;
    while (state.load() == Load::Loading) vTaskDelay(1);
}

void finish_touch() {
    start_touch();
    join_touch();
}

Contact poll_touch(TouchPoint& point) {
    point = {};
    if (state.load(std::memory_order_acquire) != Load::Ready) return Contact::Invalid;
    uint8_t frame[24];
    if (a4_i2c::read_register(Touch, 0x80, frame, sizeof(frame)) != ESP_OK) return Contact::ReadError;
    const unsigned count = frame[0] < 5 ? frame[0] : 5;
    if (!count) return Contact::Lift;

    // The top nibble is not a coordinate. The key may follow its low-X
    // phantom, so classify the whole report before choosing a glass point.
    const auto coordinate = [](const uint8_t* data) {
        return unsigned(data[0]) | (unsigned(data[1] & 0x0f) << 8);
    };
    bool key = false;
    for (unsigned i = 0; i < count; ++i) {
        const auto* record = frame + 4 + 4 * i;
        if (coordinate(record + 2) == 0x03a0 && coordinate(record) == 0x0020) key = true;
    }
    bool glass = false;
    for (unsigned i = 0; i < count; ++i) {
        const auto* record = frame + 4 + 4 * i;
        const auto x = coordinate(record + 2);
        const auto y = coordinate(record);
        if (x >= RawXMax || (!x && !y) || (key && x < 64)) continue;
        // The records have no stable finger IDs. A change of primary
        // finger must not look like a swipe.
        if (glass) return Contact::Invalid;
        glass = true;
        point = calibrate(x, y);
    }
    if (glass) return Contact::Panel;
    return key ? Contact::HomeKey : Contact::Filtered;
}

}  // namespace salamander::a4
