// SPDX-License-Identifier: MIT
#include "a4_peripherals.h"
#include "a4_panel.h"
#ifndef NEWT_PREVIEW_A4
#include "a4_startup.h"
#include "frame_check.h"
#endif
#include "gsl/EegoA4GslFirmware.h"

#include <algorithm>
#include <array>
#include <cassert>
#include <cstdio>
#include <utility>
#include <driver/i2c_master.h>
#include <freertos/semphr.h>
#include <freertos/task.h>
#include "BoardConfig.h"
#include <esp_mac.h>

using namespace salamander::a4_i2c;
using namespace salamander::a4;
extern bool light_on;
extern bool touch_released;

struct FakeBus {};
struct FakeDevice { uint8_t address; };

namespace {

FakeBus bus;
std::array<FakeDevice, 4> devices;
SemaphoreHandle_t mutex;
unsigned opened;
unsigned open_attempts;
unsigned registered;
unsigned add_failure_at = 1;
unsigned transfers;
unsigned resets;
unsigned time_us;
bool in_transfer;
bool in_isr;
bool damaged;
bool clients;
std::array<uint8_t, 24> touch_frame;
std::array<uint8_t, 7> clock_frame{0x59, 0x58, 0x23, 0x29, 4, 2, 0x24};
uint8_t brightness_written;
std::array<uint8_t, 256> light_registers{};
unsigned bad_firmware_checks;
unsigned firmware_writes;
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

#ifndef NEWT_PREVIEW_A4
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
#endif

}  // namespace

bool xPortInIsrContext() { return in_isr; }
TickType_t xTaskGetTickCount() { return time_us / 1000; }

SemaphoreHandle_t xSemaphoreCreateMutexStatic(StaticSemaphore_t* storage) {
    assert(!mutex && "one boot-owned mutex");
    return mutex = storage;
}

bool xSemaphoreTake(SemaphoreHandle_t handle, TickType_t ticks) {
    assert(handle == mutex && (ticks == 2 || ticks == portMAX_DELAY) && "ownership wait budget changed");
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

void vTaskSuspend(TaskHandle_t task) {
    assert(task == &bus && mutex->held && "panel suspended without bus exclusion");
}

esp_err_t i2c_new_master_bus(const i2c_master_bus_config_t* config, i2c_master_bus_handle_t* out) {
    ++open_attempts;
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
    constexpr uint8_t Expected[] = {BoardConfig::EEGO_A4.touch.i2cAddress, 0x51, 0x36, 0x62};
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
    assert(handle == &bus && (address == 0x36 || address == 0x62 || (clients && address == 0x40)));
    return transfer(48, budget_ms);
}

esp_err_t i2c_master_transmit(i2c_master_dev_handle_t device, const uint8_t* bytes, size_t count, int budget_ms) {
    if (!clients) {
        assert(device->address == 0x36 && bytes[0] == 0x03 && count == 2);
    } else if (device->address == 0x40) {
        assert(count == 2 || count == 5);
        ++firmware_writes;
    } else if (device->address == 0x51) {
        assert(bytes[0] == ClockReg && count == 8);
        std::copy_n(bytes + 1, clock_frame.size(), clock_frame.begin());
    } else {
        assert(device->address == 0x36 && count == 2);
        if (next_result == ESP_OK) {
            light_registers[bytes[0]] = bytes[1];
            if (bytes[0] == 0x03) brightness_written = bytes[1];
        }
    }
    return transfer(70, budget_ms);
}

esp_err_t i2c_master_transmit_receive(i2c_master_dev_handle_t device, const uint8_t* reg, size_t sent,
                                    uint8_t* data, size_t received, int budget_ms) {
    assert(sent == 1);
    if (device->address == 0x40) {
        assert((*reg == TouchReg && received == 24) || (clients && *reg == 0xb0 && received == 4));
    } else if (clients && device->address == 0x36) {
        assert(received == 1);
    } else {
        assert(device->address == 0x51 && *reg == ClockReg && received == 7);
    }
    const auto result = transfer(received == 24 ? 630 : 235, budget_ms);
    if (result == ESP_OK) {
        if (!clients) {
            std::fill_n(data, received, device->address);
        } else if (*reg == 0xb0) {
            assert(firmware_writes >= freeink::EEGO_A4_GSL_FIRMWARE_LEN + 22);
            std::fill_n(data, received, bad_firmware_checks ? 0 : 0x5a);
            if (bad_firmware_checks) --bad_firmware_checks;
        } else if (device->address == 0x40) {
            std::copy(touch_frame.begin(), touch_frame.end(), data);
        } else if (device->address == 0x36) {
            *data = light_registers[*reg];
        } else {
            std::copy(clock_frame.begin(), clock_frame.end(), data);
        }
    } else {
        data[0] = 0xff;  // The real driver can write part of a failed read.
    }
    return result;
}

#ifdef NEWT_PREVIEW_A4
extern "C" int preview_a4_begin() {
    clients = true;
    add_failure_at = devices.size();
    return np_a4_panel_begin();
}

extern "C" void preview_a4_sample(unsigned count, unsigned raw_x, unsigned raw_y) {
    touch_frame = {uint8_t(count), 0, 0, 0, uint8_t(raw_y), uint8_t(raw_y >> 8),
                   uint8_t(raw_x), uint8_t(raw_x >> 8)};
}
#else
namespace {

void expect(A4PanelKind kind, uint32_t generation = 7) {
    A4PanelEvent event{};
    assert(np_a4_panel_receive(&event) && "expected a panel event");
    assert(event.kind == kind && event.generation == generation && "wrong panel event");
    if (kind == A4PanelKind::Down) assert(event.x == 767 && event.y == 551);
}

void empty() {
    A4PanelEvent event{};
    assert(!np_a4_panel_receive(&event) && "phantom panel event");
}

void board_frame_test() {
    uint8_t data = 0;
    const struct nb_frame frame{&data, 52992, 768, 552, 96};
    assert(nb_check_frame(&frame) == NB_OK && "rejected A4 panel");
    const struct nb_frame x3{&data, 52272, 792, 528, 99};
    assert(nb_check_frame(&x3) == NB_FRAME && "accepted X3 geometry on A4");
}

void clients_test() {
    clients = true;
    bad_firmware_checks = 2;
    assert(np_a4_panel_begin() == ESP_ERR_INVALID_RESPONSE && !np_a4_panel_pending());
    assert(!touch_released && "touch left out of reset");
    const auto after_failure = transfers;
    TouchPoint unavailable{1, 1};
    assert(poll_touch(unavailable) == Contact::Invalid && transfers == after_failure &&
           unavailable.x == 0 && unavailable.y == 0 && "unverified touch used bus");
    const auto failed_upload = firmware_writes;
    assert(failed_upload == freeink::EEGO_A4_GSL_FIRMWARE_LEN + 26);
    bad_firmware_checks = 1;
    assert(np_a4_panel_begin() == ESP_OK && touch_released);
    const auto uploaded = firmware_writes;
    assert(uploaded - failed_upload == freeink::EEGO_A4_GSL_FIRMWARE_LEN + 26);
    assert(np_a4_panel_begin() == ESP_ERR_INVALID_STATE && firmware_writes == uploaded);
    np_a4_panel_publish(7, 0);

    ClockTime clock{};
    assert(read_clock(clock) == ESP_OK && clock.year == 2024 && clock.month == 2 && clock.day == 29);
    clock_frame[0] = 0xd9;
    assert(read_clock(clock) == ESP_ERR_INVALID_RESPONSE && clock.year == 0 && "accepted VL");
    clock_frame[0] = 0x0a;
    assert(read_clock(clock) == ESP_ERR_INVALID_RESPONSE && clock.year == 0 && "accepted invalid BCD");
    const ClockTime valid{1996, 2, 29, 4, 23, 58, 59};
    assert(write_clock(valid) == ESP_OK && clock_frame[5] == 0x82 && clock_frame[6] == 0x96);
    assert(read_clock(clock) == ESP_OK && clock.year == valid.year);
    clock.year = 1900;
    assert(write_clock(clock) == ESP_ERR_INVALID_ARG);

    bool present = true;
    next_result = ESP_ERR_NOT_FOUND;
    const auto reset_count = resets;
    assert(probe_frontlight(present) == ESP_OK && !present && !light_on && resets == reset_count
           && "optional absence was an error");
    const auto before_absent = transfers;
    assert(set_frontlight(50) == ESP_ERR_NOT_FOUND && transfers == before_absent && !light_on);
    for (uint32_t uid : {0xBB0408u, 0xBB040Cu, 0xBB0418u}) {
        fake_mac_uid = uid;
        assert(probe_frontlight(present) == ESP_OK && !present && !light_on && "unlit UID enabled frontlight");
    }
    fake_mac_uid = 0xBB0409;
    assert(probe_frontlight(present) == ESP_OK && present && !light_on);
    assert(set_frontlight(101) == ESP_ERR_INVALID_ARG && !light_on && "brightness outside bounds");
    next_result = ESP_ERR_TIMEOUT;
    const auto before_failure = resets;
    assert(set_frontlight(1) == ESP_ERR_TIMEOUT && !light_on && resets == before_failure + 1);
    light_registers[0x01] = 0x1f;
    light_registers[0x00] = 0xc0;
    light_registers[0x05] = 0xe0;
    assert(set_frontlight(1) == ESP_OK && brightness_written == 4 && light_on);
    assert(light_registers[0x01] == 0x18 && light_registers[0x00] == 0x44 && light_registers[0x05] == 0xf0);
    assert(light_registers[0x50] == 3 && light_registers[0x02] == 0x38 && light_registers[0x04] == 0);
    assert(set_frontlight(100) == ESP_OK && brightness_written == 255);
    during_operation = [] {
        assert(set_frontlight(50) == ESP_ERR_TIMEOUT && light_on && brightness_written == 255);
    };
    TouchPoint point{};
    assert(poll_touch(point) == Contact::Lift);
    assert(set_frontlight(0) == ESP_OK && !light_on);

    np_a4_panel_poll(0);  // establish a clean lift
    touch_frame[0] = 1;
    during_operation = [] { np_a4_panel_poll(8); empty(); };
    const auto time_before_clock = time_us;
    assert(read_clock(clock) == ESP_OK);
    assert(time_us - time_before_clock == 2235);
    during_operation = [] { np_a4_panel_poll(16); empty(); };
    assert(probe_frontlight(present) == ESP_OK && present);
    during_operation = [] { np_a4_panel_poll(24); empty(); };
    assert(set_frontlight(100) == ESP_OK);
    // Failed polls fence an in-progress contact until a valid lift.
    touch_frame[0] = 0;
    np_a4_panel_poll(32);
    touch_frame[0] = 1;
    np_a4_panel_poll(40);
    assert(np_a4_panel_pending());
    expect(A4PanelKind::Down);
    assert(!np_a4_panel_pending());
    touch_frame[0] = 0;
    np_a4_panel_poll(48);
    expect(A4PanelKind::Up);
    empty();

    touch_frame[0] = 1;
    np_a4_panel_poll(56);
    expect(A4PanelKind::Down);
    touch_frame[0] = 2;
    np_a4_panel_poll(64);
    expect(A4PanelKind::Cancel);
    touch_frame[0] = 1;
    np_a4_panel_poll(72);
    empty();
    touch_frame[0] = 0;
    np_a4_panel_poll(80);
    empty();

    touch_frame[0] = 1;
    np_a4_panel_poll(88);
    expect(A4PanelKind::Down);
    during_operation = [] { np_a4_panel_poll(96); };
    assert(read_clock(clock) == ESP_OK);
    expect(A4PanelKind::Cancel);
    touch_frame[0] = 0;
    np_a4_panel_poll(104);
    touch_frame[0] = 1;
    np_a4_panel_poll(112);
    expect(A4PanelKind::Down);
    next_result = ESP_ERR_TIMEOUT;
    reset_result = ESP_ERR_TIMEOUT;
    np_a4_panel_poll(120);
    expect(A4PanelKind::Cancel);
    const auto before_cooldown = transfers;
    np_a4_panel_poll(128);
    assert(transfers == before_cooldown);
    empty();
    reset_result = ESP_OK;
    time_us += 250000;
    touch_frame[0] = 0;
    np_a4_panel_poll(136);
    empty();

    touch_frame = {1, 0, 0, 0, 0x20, 0x10, 0xa0, 0x03};
    np_a4_panel_poll(144);
    empty();
    touch_frame[0] = 0;
    np_a4_panel_poll(152);
    expect(A4PanelKind::HomeTap);
    touch_frame[0] = 1;
    np_a4_panel_poll(200);
    np_a4_panel_poll(892);
    empty();
    np_a4_panel_poll(900);
    expect(A4PanelKind::HomeHold);
    touch_frame[0] = 0;
    np_a4_panel_poll(908);
    empty();

    touch_frame[0] = 1;
    np_a4_panel_poll(916);
    np_a4_panel_publish(8, 1);
    np_a4_panel_poll(1620);
    touch_frame[0] = 0;
    np_a4_panel_poll(1628);
    empty();

    touch_frame = {1};
    for (unsigned i = 0; i < 18; ++i) {
        touch_frame[4] = i * 8;
        np_a4_panel_poll(1636 + 8 * i);
    }
    expect(A4PanelKind::Cancel, 8);
    touch_frame[0] = 0;
    np_a4_panel_poll(1800);
    empty();
    touch_frame = {1};
    np_a4_panel_poll(1808);
    assert(!np_a4_panel_receive(nullptr));
    expect(A4PanelKind::Down, 8);

    touch_frame = {1, 0, 0, 0, 0x20, 0x10, 0xa0, 0x03};
    np_a4_panel_poll(1816);
    expect(A4PanelKind::Cancel, 8);
    np_a4_panel_poll(2520);
    empty();
    touch_frame[0] = 0;
    np_a4_panel_poll(2528);
    np_a4_panel_publish(9, 1);
    touch_frame[0] = 1;
    np_a4_panel_poll(2536);
    touch_frame[0] = 0;
    np_a4_panel_poll(2544);
    empty();

    touch_frame = {1};
    during_operation = [] { np_a4_panel_publish(10, 1); };
    np_a4_panel_poll(2552);
    touch_frame[0] = 0;
    np_a4_panel_poll(2560);
    empty();

    touch_frame = {1, 0, 0, 0, 0xad, 0x02, 0x9e, 0x03};
    np_a4_panel_poll(2568);
    A4PanelEvent edge{};
    assert(np_a4_panel_receive(&edge) && edge.kind == A4PanelKind::Down && edge.x == 0 && edge.y == 0);
    for (unsigned i = 1; i <= 20; ++i) np_a4_panel_poll(2568 + i * 8);
    empty();
    touch_frame[0] = 0;
    np_a4_panel_poll(2736);
    expect(A4PanelKind::Up, 10);
}

}  // namespace

int main() {
    const uint8_t brightness[] = {0x03, 0x88};
    uint8_t clock[7]{};
    assert(read_register(Peripheral::Clock, ClockReg, clock, sizeof(clock)) == ESP_ERR_INVALID_STATE);
    begin_board_bus();
    assert(registered == 0 && opened == 0 && open_attempts == 1 && !light_on && "started a client before bus");
    board_frame_test();
    auto& profile = BoardConfig::ACTIVE;
    profile = BoardConfig::EEGO_A4;
    select_gpio6(ESP_OK);
    assert(profile.display.powerEnable == -1 && profile.sd.powerEnable == 6 &&
           !profile.sd.powerActiveHigh && "CW2015 SD rail must be active-low");
    profile = BoardConfig::EEGO_A4;
    select_gpio6(ESP_ERR_NOT_FOUND);
    assert(profile.display.powerEnable == 6 && profile.sd.powerEnable == -1 &&
           "gauge-less hardware must retain display/ADC rail");
    select_gpio6(ESP_ERR_TIMEOUT);
    assert(profile.display.powerEnable == -1 && profile.sd.powerEnable == -1 &&
           "indeterminate GPIO6 should remain unassigned");
    add_failure_at = devices.size();
    assert(begin() == ESP_OK && registered == devices.size() && opened == 1);
    assert(begin() == ESP_OK && opened == 1);
    suspend_panel_task(&bus);
    assert(!mutex->held);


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
    clients_test();
    end_for_sleep();
    assert(opened == 0 && registered == 0 && "sleep kept I2C devices open");
    assert(read_register(Peripheral::Clock, ClockReg, clock, sizeof(clock)) == ESP_ERR_INVALID_STATE
           && "sleep kept the bus published");
    std::puts("PASS A4 shared-bus ownership, client contention, clock, frontlight and panel transport");
}

#endif
