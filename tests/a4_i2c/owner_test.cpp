// SPDX-License-Identifier: MIT
#include "../../rust/salamander/board/native/a4_i2c.h"

#include <algorithm>
#include <array>
#include <cassert>
#include <cstdio>
#include <utility>
#include <driver/i2c_master.h>
#include <freertos/semphr.h>
#include <freertos/task.h>
#include "BoardConfig.h"

using namespace salamander::a4_i2c;

struct FakeBus {};
struct FakeDevice { uint8_t address; };

namespace {

FakeBus bus;
std::array<FakeDevice, 3> devices;
SemaphoreHandle_t mutex;
unsigned opened;
unsigned registered;
unsigned add_failure_at = 1;
unsigned transfers;
unsigned resets;
unsigned time_us;
bool in_transfer;
bool in_isr;
bool damaged;
esp_err_t next_result = ESP_OK;
esp_err_t reset_result = ESP_OK;
void (*during_operation)();

constexpr uint8_t TouchReg = 0x80;
constexpr uint8_t ClockReg = 0x02;

esp_err_t transfer(unsigned us, int budget_ms) {
    assert(!in_transfer && "two transactions overlapped");
    assert(mutex->held && "transfer requires ownership");
    assert(!damaged && "transfer attempted before recovery");
    assert(budget_ms == 4 && "driver wait budget changed");
    in_transfer = true;
    ++transfers;
    if (during_operation) std::exchange(during_operation, nullptr)();
    time_us += us;
    in_transfer = false;
    const auto result = std::exchange(next_result, ESP_OK);
    damaged = result != ESP_OK && result != ESP_ERR_NOT_FOUND;
    return result;
}

void touch_during_busy_bus() {
    uint8_t sample[24]{};
    const auto started = time_us;
    const auto count = transfers;
    assert(read_register(Peripheral::Touch, TouchReg, sample, sizeof(sample)) == ESP_ERR_TIMEOUT);
    assert(time_us - started == 2000 && transfers == count);
}

void read_touch() {
    uint8_t sample[24]{};
    const auto started = time_us;
    assert(read_register(Peripheral::Touch, TouchReg, sample, sizeof(sample)) == ESP_OK);
    assert(time_us - started == 630 && sample[0] == 0x40 && sample[23] == 0x40);
}

}  // namespace

bool xPortInIsrContext() { return in_isr; }
TickType_t xTaskGetTickCount() { return time_us / 1000; }

SemaphoreHandle_t xSemaphoreCreateMutexStatic(StaticSemaphore_t* storage) {
    assert(!mutex && "one boot-owned mutex");
    return mutex = storage;
}

bool xSemaphoreTake(SemaphoreHandle_t handle, TickType_t ticks) {
    assert(handle == mutex && ticks == 2 && "ownership wait budget changed");
    if (handle->held) {
        time_us += 1000 * ticks;
        return false;
    }
    return handle->held = true;
}

void xSemaphoreGive(SemaphoreHandle_t handle) {
    assert(handle->held);
    handle->held = false;
}

esp_err_t i2c_new_master_bus(const i2c_master_bus_config_t* config, i2c_master_bus_handle_t* out) {
    assert(opened++ == 0);
    assert(config->i2c_port == 0 && config->sda_io_num == 2 && config->scl_io_num == 1);
    assert(config->trans_queue_depth == 0);
    *out = &bus;
    return ESP_OK;
}

esp_err_t i2c_del_master_bus(i2c_master_bus_handle_t handle) {
    assert(handle == &bus && registered == 0);
    --opened;
    return ESP_OK;
}

esp_err_t i2c_master_bus_add_device(i2c_master_bus_handle_t handle, const i2c_device_config_t* config,
                                   i2c_master_dev_handle_t* out) {
    assert(handle == &bus && config->scl_speed_hz == 400000 && config->scl_wait_us == 1000);
    if (registered == add_failure_at) return ESP_ERR_NO_MEM;
    constexpr uint8_t Expected[] = {BoardConfig::EEGO_A4.touch.i2cAddress, 0x51, 0x36};
    assert(registered < devices.size() && config->device_address == Expected[registered]);
    auto& device = devices[registered++];
    device.address = config->device_address;
    *out = &device;
    return ESP_OK;
}

esp_err_t i2c_master_bus_rm_device(i2c_master_dev_handle_t) {
    assert(registered > 0);
    --registered;
    return ESP_OK;
}

esp_err_t i2c_master_bus_reset(i2c_master_bus_handle_t handle) {
    assert(handle == &bus && mutex->held && !in_transfer && "recovery requires ownership");
    ++resets;
    if (during_operation) std::exchange(during_operation, nullptr)();
    if (reset_result == ESP_OK) damaged = false;
    return reset_result;
}

esp_err_t i2c_master_probe(i2c_master_bus_handle_t handle, uint16_t address, int budget_ms) {
    assert(handle == &bus && address == 0x36);
    return transfer(48, budget_ms);
}

esp_err_t i2c_master_transmit(i2c_master_dev_handle_t device, const uint8_t* bytes, size_t count, int budget_ms) {
    assert(device->address == 0x36 && bytes[0] == 0x03 && count == 2);
    return transfer(70, budget_ms);
}

esp_err_t i2c_master_transmit_receive(i2c_master_dev_handle_t device, const uint8_t* reg, size_t sent,
                                    uint8_t* data, size_t received, int budget_ms) {
    assert(sent == 1);
    if (device->address == 0x40) {
        assert(*reg == TouchReg && received == 24);
    } else {
        assert(device->address == 0x51 && *reg == ClockReg && received == 7);
    }
    const auto result = transfer(received == 24 ? 630 : 235, budget_ms);
    if (result == ESP_OK) {
        std::fill_n(data, received, device->address);
    } else {
        data[0] = 0xff;  // The real driver can write part of a failed read.
    }
    return result;
}

int main() {
    const uint8_t brightness[] = {0x03, 0x88};
    uint8_t clock[7]{};
    assert(read_register(Peripheral::Clock, ClockReg, clock, sizeof(clock)) == ESP_ERR_INVALID_STATE);
    assert(begin() == ESP_ERR_NO_MEM && registered == 0 && opened == 0);
    add_failure_at = devices.size();
    assert(begin() == ESP_OK && registered == devices.size() && opened == 1);
    assert(begin() == ESP_OK && opened == 1);

    in_isr = true;
    assert(probe(Peripheral::Frontlight) == ESP_ERR_INVALID_STATE);
    assert(transfers == 0);
    in_isr = false;

    // Competing task attempts during each UI client's transfer. The next poll
    // can use the bus, and the previous client's RX cannot be overwritten.
    during_operation = touch_during_busy_bus;
    assert(read_register(Peripheral::Clock, ClockReg, clock, sizeof(clock)) == ESP_OK);
    read_touch();
    assert(clock[0] == 0x51 && clock[6] == 0x51);
    during_operation = touch_during_busy_bus;
    assert(write(Peripheral::Frontlight, brightness, sizeof(brightness)) == ESP_OK);
    read_touch();

    next_result = ESP_ERR_NOT_FOUND;
    assert(probe(Peripheral::Frontlight) == ESP_ERR_NOT_FOUND && resets == 0);

    next_result = ESP_ERR_TIMEOUT;
    reset_result = ESP_ERR_INVALID_STATE;
    const auto count = transfers;
    assert(write(Peripheral::Frontlight, brightness, sizeof(brightness)) == ESP_ERR_TIMEOUT);
    assert(transfers == count + 1 && resets == 1 && damaged);
    assert(probe(Peripheral::Frontlight) == ESP_ERR_INVALID_STATE);
    assert(transfers == count + 1 && resets == 1 && damaged);
    assert(read_register(Peripheral::Clock, ClockReg, clock, sizeof(clock)) == ESP_ERR_INVALID_STATE);
    assert(std::all_of(std::begin(clock), std::end(clock), [](uint8_t value) { return value == 0; })
           && "failed read retained stale bytes");
    time_us += 249000;
    assert(probe(Peripheral::Frontlight) == ESP_ERR_INVALID_STATE && resets == 1 && "reset ran within cooldown");
    time_us += 1000;
    assert(probe(Peripheral::Frontlight) == ESP_ERR_INVALID_STATE);
    assert(transfers == count + 1 && resets == 2 && damaged);
    reset_result = ESP_OK;
    time_us += 250000;
    during_operation = touch_during_busy_bus;
    assert(read_register(Peripheral::Clock, ClockReg, clock, sizeof(clock)) == ESP_OK);
    assert(transfers == count + 2 && resets == 3 && !damaged);

    next_result = ESP_ERR_INVALID_STATE;
    assert(read_register(Peripheral::Clock, ClockReg, clock, sizeof(clock)) == ESP_ERR_INVALID_STATE);
    assert(std::all_of(std::begin(clock), std::end(clock), [](uint8_t value) { return value == 0; })
           && "failed read leaked partial bytes");
    assert(resets == 4 && !damaged);
    read_touch();
    std::puts("PASS A4 I2C ownership, competing touch polls, timeout and recovery");
}
