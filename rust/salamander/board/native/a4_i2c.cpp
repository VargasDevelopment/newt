// SPDX-License-Identifier: MIT
#include "a4_i2c.h"

#include <atomic>
#include <cstring>
#include <driver/i2c_master.h>
#include <freertos/FreeRTOS.h>
#include <freertos/semphr.h>
#include <freertos/task.h>

#include "BoardConfig.h"
#include "a4_wake_trace.h"

namespace salamander::a4_i2c {
namespace {

constexpr auto& Board = BoardConfig::EEGO_A4;
constexpr uint8_t Addresses[] = {Board.touch.i2cAddress, Board.sensors.rtcAddr,
                                  Board.i2cFrontlight.address, Board.batteryGauge.gaugeAddr};
constexpr size_t DeviceCount = sizeof(Addresses) / sizeof(Addresses[0]);
static_assert(Board.touch.sda == Board.sensors.i2cSda && Board.touch.sda == Board.i2cFrontlight.sda);
static_assert(Board.touch.scl == Board.sensors.i2cScl && Board.touch.scl == Board.i2cFrontlight.scl);
static_assert(Board.sensors.i2cHz == Board.i2cFrontlight.i2cHz);
static_assert(Board.sensors.i2cBus == 0 && Board.sensors.i2cHz == 400000);
static_assert(Addresses[0] == 0x40 && Addresses[1] == 0x51 && Addresses[2] == 0x36 && Addresses[3] == 0x62);

constexpr TickType_t LockTicks = pdMS_TO_TICKS(2);
constexpr int TransferMs = 4;
static_assert(LockTicks >= 2 && pdMS_TO_TICKS(TransferMs) >= 4);
constexpr TickType_t ResetCooldown = pdMS_TO_TICKS(250);
constexpr size_t MaxWriteBytes = 8;  // PCF8563 register plus seven time bytes.
constexpr size_t MaxReadBytes = 24;  // One complete GSLX680 sample.

StaticSemaphore_t mutex_storage;
SemaphoreHandle_t mutex;
std::atomic<i2c_master_bus_handle_t> ready_bus;
i2c_master_dev_handle_t devices[DeviceCount];
bool needs_reset;
// The leased peripheral's index plus one, or 0.
std::atomic<uint8_t> lessee;
TickType_t reset_failed_at;

esp_err_t reset(i2c_master_bus_handle_t bus) {
    const auto result = i2c_master_bus_reset(bus);
    needs_reset = result != ESP_OK;
    if (needs_reset) reset_failed_at = xTaskGetTickCount();
    return result;
}

template <typename Transfer>
esp_err_t transact(Peripheral peripheral, Transfer transfer) {
    const auto index = static_cast<size_t>(peripheral);
    if (index >= DeviceCount) return ESP_ERR_INVALID_ARG;
    if (xPortInIsrContext()) return ESP_ERR_INVALID_STATE;
    // Wait out another peripheral's lease before reading the bus, which a
    // long wait must not leave stale.
    await_lease(peripheral);
    const auto bus = ready_bus.load(std::memory_order_acquire);
    if (!bus) return ESP_ERR_INVALID_STATE;
    if (xSemaphoreTake(mutex, LockTicks) != pdTRUE) return ESP_ERR_TIMEOUT;

    esp_err_t result = ESP_OK;
    if (needs_reset) {
        // Clearing a wedged line can occupy a core for 50 ms in this IDF.
        // Give other work time to run before trying another clear.
        const TickType_t elapsed = xTaskGetTickCount() - reset_failed_at;
        result = elapsed < ResetCooldown ? ESP_ERR_INVALID_STATE : reset(bus);
    }
    if (result == ESP_OK) {
        result = transfer(bus, devices[index], Addresses[index]);
        // Probe reports a missing optional device separately. IDF transfers
        // can report a stuck bus as INVALID_STATE as well as TIMEOUT.
        if (result != ESP_OK && result != ESP_ERR_NOT_FOUND) {
            reset(bus);
        }
    }

    xSemaphoreGive(mutex);
    return result;
}

}  // namespace

esp_err_t begin() {
    if (xPortInIsrContext()) return ESP_ERR_INVALID_STATE;
    if (ready_bus.load(std::memory_order_acquire)) return ESP_OK;
    if (!mutex) mutex = xSemaphoreCreateMutexStatic(&mutex_storage);
    if (!mutex) return ESP_ERR_NO_MEM;

    i2c_master_bus_config_t config{};
    config.i2c_port = Board.sensors.i2cBus;
    config.sda_io_num = static_cast<gpio_num_t>(Board.touch.sda);
    config.scl_io_num = static_cast<gpio_num_t>(Board.touch.scl);
    config.clk_source = I2C_CLK_SRC_DEFAULT;
    config.glitch_ignore_cnt = 7;
    config.flags.enable_internal_pullup = true;

    i2c_master_bus_handle_t new_bus = nullptr;
    esp_err_t result = i2c_new_master_bus(&config, &new_bus);
    if (result != ESP_OK) return result;

    i2c_master_dev_handle_t new_devices[DeviceCount];
    for (size_t index = 0; index < DeviceCount; ++index) {
        i2c_device_config_t device{};
        device.dev_addr_length = I2C_ADDR_BIT_LEN_7;
        device.device_address = Addresses[index];
        device.scl_speed_hz = Board.sensors.i2cHz;
        device.scl_wait_us = 1000;
        result = i2c_master_bus_add_device(new_bus, &device, &new_devices[index]);
        if (result != ESP_OK) {
            for (size_t added = 0; added < index; ++added) {
                i2c_master_bus_rm_device(new_devices[added]);
            }
            i2c_del_master_bus(new_bus);
            return result;
        }
    }

    std::memcpy(devices, new_devices, sizeof(devices));
    ready_bus.store(new_bus, std::memory_order_release);
    return ESP_OK;
}

void end_for_sleep() {
    const auto bus = ready_bus.exchange(nullptr, std::memory_order_acq_rel);
    if (!bus) return;
    for (auto device : devices) i2c_master_bus_rm_device(device);
    i2c_del_master_bus(bus);
}

void suspend_panel_task(TaskHandle_t task) {
    if (!ready_bus.load(std::memory_order_acquire)) {
        vTaskSuspend(task);
        return;
    }
    // Hold the mutex across suspension so the producer cannot be parked in
    // a transfer or recovery. The existing owner finishes before we take it.
    xSemaphoreTake(mutex, portMAX_DELAY);
    vTaskSuspend(task);
    xSemaphoreGive(mutex);
}

void lease(Peripheral peripheral) { lessee.store(static_cast<uint8_t>(peripheral) + 1, std::memory_order_release); }
void end_lease() { lessee.store(0, std::memory_order_release); }

void await_lease(Peripheral peripheral) {
    const auto self = static_cast<uint8_t>(peripheral) + 1;
    uint16_t waited = 0;  // Read only by the wake trace.
    for (auto owner = lessee.load(std::memory_order_acquire); owner && owner != self;
         owner = lessee.load(std::memory_order_acquire)) {
        vTaskDelay(1);
        if (waited != UINT16_MAX) ++waited;
    }
    if (waited && peripheral == Peripheral::Clock) {
        namespace trace = a4::wake_trace;
        trace::mark(trace::Event::ClockLeaseWait, waited);
    }
}

bool leased_away(Peripheral peripheral) {
    const auto owner = lessee.load(std::memory_order_acquire);
    return owner && owner != static_cast<uint8_t>(peripheral) + 1;
}

esp_err_t probe(Peripheral peripheral) {
    return transact(peripheral, [](i2c_master_bus_handle_t bus, i2c_master_dev_handle_t, uint8_t address) {
        return i2c_master_probe(bus, address, TransferMs);
    });
}

esp_err_t write(Peripheral peripheral, const uint8_t* bytes, size_t count) {
    const WriteStep step{bytes, count};
    return write_sequence(peripheral, &step, 1);
}

esp_err_t write_sequence(Peripheral peripheral, const WriteStep* steps, size_t step_count) {
    if (!steps || step_count == 0) return ESP_ERR_INVALID_ARG;
    for (size_t i = 0; i < step_count; ++i) {
        if (!steps[i].bytes || steps[i].count == 0 || steps[i].count > MaxWriteBytes) {
            return ESP_ERR_INVALID_ARG;
        }
    }
    return transact(peripheral, [&](i2c_master_bus_handle_t, i2c_master_dev_handle_t device, uint8_t) -> esp_err_t {
        for (size_t i = 0; i < step_count; ++i) {
            uint8_t packet[MaxWriteBytes];
            std::memcpy(packet, steps[i].bytes, steps[i].count);
            const auto result = i2c_master_transmit(device, packet, steps[i].count, TransferMs);
            if (result != ESP_OK) return result;
        }
        return ESP_OK;
    });
}

esp_err_t read_register(Peripheral peripheral, uint8_t reg, uint8_t* bytes, size_t count) {
    if (!bytes || count == 0 || count > MaxReadBytes) return ESP_ERR_INVALID_ARG;
    uint8_t sample[MaxReadBytes];
    const auto result = transact(peripheral, [&](i2c_master_bus_handle_t, i2c_master_dev_handle_t device, uint8_t) {
        return i2c_master_transmit_receive(device, &reg, 1, sample, count, TransferMs);
    });
    if (result == ESP_OK) {
        std::memcpy(bytes, sample, count);
    } else {
        std::memset(bytes, 0, count);
    }
    return result;
}

}  // namespace salamander::a4_i2c
