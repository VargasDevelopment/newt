// SPDX-License-Identifier: MIT
#include "a4_peripherals.h"
#include "a4_panel.h"
#include "a4_startup.h"
#include "board.h"
#ifndef NEWT_PREVIEW_A4
#include "frame_check.h"
#include "wake_test.h"
#endif
#include "gsl/EegoA4GslFirmware.h"

#include <algorithm>
#include <array>
#include <cassert>
#include <cstdio>
#include <string>
#include <utility>
#include <driver/i2c_master.h>
#include <freertos/semphr.h>
#include <freertos/task.h>
#include "BoardConfig.h"
#include <esp_mac.h>
#ifndef NEWT_PREVIEW_A4
#include <sys/wait.h>
#include <unistd.h>
#endif

using namespace salamander::a4_i2c;
using namespace salamander::a4;
extern bool light_on;
extern bool touch_released;
extern bool latch_high, latch_output, latch_held, latch_released;
extern std::string sleep_steps;
#ifndef NEWT_PREVIEW_A4
// task_fakes.cpp's touch loader.
extern bool loader_live;
extern bool create_fails;
bool on_loader();
void yield_to_ui();
SemaphoreHandle_t display_mutex;
#endif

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
esp_err_t add_failure_result = ESP_ERR_NO_MEM;
unsigned transfers;
unsigned lock_takes;
unsigned clock_stop_lease;
unsigned resets;
unsigned time_us;
bool in_transfer;
bool in_isr;
bool damaged;
bool clients;
std::array<uint8_t, 24> touch_frame;
// Full PCF8563 register bank (0x00..0x0f); POR sets CLKOUT=0x80 (32.768 kHz on).
std::array<uint8_t, 16> clock_registers{0x00, 0x00, 0x59, 0x58, 0x23, 0x29, 4, 2, 0x24, 0, 0, 0, 0, 0x80, 0, 0};
int clock_refused_register = -1;
// The LM3630A resets asleep: SLEEP_CMD and SLEEP_STATUS set.
std::array<uint8_t, 256> light_registers{0xc0};
// Control reads that still report sleep after SLEEP_CMD clears.
unsigned light_wake_reads;
// A CW2015 awake with stock's profile (FreeInk CW2015_BATINFO, checked by
// the battery test) resident, as on every boot after the first upload.
const std::array<uint8_t, 256> gauge_registers = [] {
    constexpr uint8_t profile[64] = {
        0x15, 0x7e, 0x7c, 0x5c, 0x64, 0x6a, 0x65, 0x5c, 0x55, 0x53, 0x56, 0x61, 0x6f, 0x66, 0x50, 0x48,
        0x43, 0x42, 0x40, 0x43, 0x4b, 0x5f, 0x75, 0x7d, 0x52, 0x44, 0x07, 0xae, 0x11, 0x22, 0x40, 0x56,
        0x6c, 0x7c, 0x85, 0x86, 0x3d, 0x19, 0x8d, 0x1b, 0x06, 0x34, 0x46, 0x79, 0x8d, 0x90, 0x90, 0x46,
        0x67, 0x80, 0x97, 0xaf, 0x80, 0x9f, 0xae, 0xcb, 0x2f, 0x00, 0x64, 0xa5, 0xb5, 0x11, 0xd0, 0x11};
    std::array<uint8_t, 256> registers{};
    std::copy(std::begin(profile), std::end(profile), registers.begin() + 0x10);
    return registers;
}();
unsigned bad_firmware_checks;
unsigned firmware_writes;
bool touch_asleep;
// The next write to this LM3630A register lands, then reports a timeout.
int landed_failure = -1;
// The next write to this register fails without landing.
int refused_register = -1;
// Virtual A4: the LM3630A refuses this many writes after its probe.
unsigned refused_light_writes;
esp_err_t next_result = ESP_OK;
esp_err_t frontlight_probe_result = ESP_OK;
esp_err_t gauge_probe_result = ESP_OK;
esp_err_t reset_result = ESP_OK;
void (*during_operation)();
#ifndef NEWT_PREVIEW_A4
// The loader gives the UI a turn inside this touch write, holding the bus.
unsigned yield_at_write = ~0u;
// The light's supply when this upload began, or -1 before its first write.
int upload_light = -1;
#endif


#ifdef NEWT_PREVIEW_A4
extern "C" void preview_trace_panel(const char* operation);
extern "C" int preview_conf_is(const char* key, const char* value);
extern "C" const char* preview_path(const char* relative);

bool preview_clock_absent;
bool preview_clock_write_fail;
bool preview_clock_mismatch;

void load_preview_clock() {
    clock_registers = {0x00, 0x00, 0x80, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0, 0, 0, 0, 0x80, 0, 0};
    FILE* file = std::fopen(preview_path("pcf8563.bin"), "rb");
    if (file) {
        if (std::fread(clock_registers.data(), 1, clock_registers.size(), file) != clock_registers.size()) {
            clock_registers = {0x00, 0x00, 0x80, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0, 0, 0, 0, 0x80, 0, 0};
        }
        std::fclose(file);
    }
}

void save_preview_clock() {
    FILE* file = std::fopen(preview_path("pcf8563.bin"), "wb");
    assert(file);
    assert(std::fwrite(clock_registers.data(), 1, clock_registers.size(), file) == clock_registers.size());
    assert(std::fclose(file) == 0);
}

extern "C" uint32_t nb_millis(void);

// Each line ends with the fake clock's milliseconds, so tests can time a ramp.
template <typename... Args>
void trace_light(const char* format, Args... args) {
    FILE* file = std::fopen(preview_path("frontlight.log"), "a");
    assert(file);
    std::fprintf(file, format, args...);
    std::fclose(file);
}
#endif

constexpr uint8_t TouchReg = 0x80;
constexpr uint8_t ClockControl1Reg = 0x00;
constexpr uint8_t ClockReg = 0x02;
constexpr uint8_t ClockClkoutReg = 0x0d;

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
// task_fakes.cpp's waits pass this clock.
unsigned fake_time_us() { return time_us; }
void wait_ticks(TickType_t ticks) { time_us += 1000 * ticks; }

SemaphoreHandle_t xSemaphoreCreateMutexStatic(StaticSemaphore_t* storage) {
    assert(!mutex && "one boot-owned mutex");
    return mutex = storage;
}

bool xSemaphoreTake(SemaphoreHandle_t handle, TickType_t ticks) {
#ifndef NEWT_PREVIEW_A4
    if (handle == display_mutex) {
        join_display_worker();
        assert(ticks == portMAX_DELAY && !handle->held);
        return handle->held = true;
    }
#endif
    assert(handle == mutex && (ticks == 2 || ticks == portMAX_DELAY) && "ownership wait budget changed");
    if (handle->held) {
        time_us += 1000 * ticks;
        return false;
    }
    ++lock_takes;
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
    if (registered == add_failure_at) return add_failure_result;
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
    if (address == 0x36 && frontlight_probe_result != ESP_OK) {
        next_result = std::exchange(frontlight_probe_result, ESP_OK);
    }
    if (address == 0x62 && gauge_probe_result != ESP_OK) next_result = std::exchange(gauge_probe_result, ESP_OK);
    return transfer(48, budget_ms);
}

esp_err_t i2c_master_transmit(i2c_master_dev_handle_t device, const uint8_t* bytes, size_t count, int budget_ms) {
    if (!clients) {
        assert(device->address == 0x36 && bytes[0] == 0x03 && count == 2);
    } else if (device->address == 0x40) {
        assert(count == 2 || count == 5);
        ++firmware_writes;
#ifndef NEWT_PREVIEW_A4
        if (on_loader()) {
            if (upload_light < 0) upload_light = light_on;
            assert(upload_light == light_on && "the frontlight switched power under the touch upload");
            if (firmware_writes == yield_at_write) during_operation = yield_to_ui;
        }
#endif
        touch_asleep = count == 2 && bytes[0] == 0xe0 && bytes[1] == 0x88;
        if (touch_asleep) sleep_steps += "touch asleep; ";
    } else if (device->address == 0x51) {
        const uint8_t reg = bytes[0];
        assert((reg == ClockControl1Reg && count == 2) || (reg == ClockClkoutReg && count == 2) ||
               (reg == ClockReg && count == 8));
        if (reg == ClockControl1Reg && (bytes[1] & 0x20)) {
            clock_stop_lease = lock_takes;
        }
        if (reg == ClockReg) {
            assert((clock_registers[ClockControl1Reg] & 0x20) && "calendar written while clock running");
            assert(clock_stop_lease == lock_takes && "clock write released bus lock while STOP was set");
        }
        if (reg == ClockControl1Reg && bytes[1] == 0x00) {
            assert(clock_stop_lease == lock_takes && "clock write released bus lock while STOP was set");
        }
        if (reg == clock_refused_register) {
            clock_refused_register = -1;
            next_result = ESP_ERR_TIMEOUT;
        }
#ifdef NEWT_PREVIEW_A4
        if (preview_clock_absent) {
            next_result = ESP_ERR_INVALID_RESPONSE;
        } else if (preview_clock_write_fail && reg != ClockClkoutReg) {
            next_result = ESP_ERR_TIMEOUT;
        }
#endif
        if (next_result == ESP_OK) {
#ifdef NEWT_PREVIEW_A4
            if (!(preview_clock_mismatch && reg == ClockReg)) {
                std::copy_n(bytes + 1, count - 1, clock_registers.begin() + reg);
                save_preview_clock();
            }
#else
            std::copy_n(bytes + 1, count - 1, clock_registers.begin() + reg);
#endif
        }
    } else {
        assert(device->address == 0x36 && count == 2);
        assert(light_on && "wrote a powered-down light");
        if (refused_light_writes) {
            --refused_light_writes;
            next_result = ESP_ERR_TIMEOUT;
        }
        if (bytes[0] == refused_register) {
            refused_register = -1;
            next_result = ESP_ERR_TIMEOUT;
        }
        const bool landed = bytes[0] == landed_failure;
        if (landed) {
            landed_failure = -1;
            next_result = ESP_ERR_TIMEOUT;
        }
        if (next_result == ESP_OK || landed) {
            auto& status = light_registers[0x00];
            if (bytes[0] == 0x00) {
                const bool asleep = (bytes[1] & 0x80) || light_wake_reads;
                status = uint8_t((bytes[1] & ~0x40) | (asleep ? 0x40 : 0));
            } else if ((bytes[0] != 0x03 && bytes[0] != 0x04) || !(status & 0x40)) {
                light_registers[bytes[0]] = bytes[1];  // A sleeping chip drops brightness.
            }
            char step[16];
            std::snprintf(step, sizeof(step), "%02x=%02x; ", bytes[0], bytes[1]);
            sleep_steps += step;
#ifdef NEWT_PREVIEW_A4
            trace_light("reg %02x %02x %u\n", bytes[0], bytes[1], nb_millis());
#endif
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
        assert(received == 1 && light_on && "read a powered-down light");
    } else if (clients && device->address == 0x62) {
        // Boot setup: MODE, then the profile in 8-byte bursts.
        assert(((*reg == 0x0a && received == 1) || (*reg >= 0x10 && *reg < 0x50 && received == 8)) &&
               "gauge setup read outside MODE and the profile");
    } else {
        assert(device->address == 0x51 &&
               ((!clients && *reg == ClockReg && received == 7) ||
                (*reg == ClockControl1Reg && (received == 1 || received == 9))));
#ifdef NEWT_PREVIEW_A4
        if (received == 9 && preview_conf_is("a4.boot.trace", "1")) preview_trace_panel("rtc");
        if (preview_clock_absent) next_result = ESP_ERR_INVALID_RESPONSE;
#endif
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
            auto& status = light_registers[0x00];
            if (*reg == 0x00 && !(status & 0x80) && light_wake_reads && --light_wake_reads == 0) status &= uint8_t(~0x40);
        } else if (device->address == 0x62) {
            std::copy_n(gauge_registers.begin() + *reg, received, data);
        } else {
            std::copy_n(clock_registers.begin() + *reg, received, data);
        }
    } else {
        data[0] = 0xff;  // The real driver can write part of a failed read.
    }
    return result;
}

#ifdef NEWT_PREVIEW_A4
// Virtual A4's LM3630A. Fixture a4.frontlight=absent NACKs its probe,
// =fault times it out and =flaky refuses its first write. frontlight.log records every enable-pin change and
// accepted register write, in order, each with the fake clock's milliseconds.
extern "C" void preview_a4_select() {
    clients = true;
    add_failure_at = devices.size();
    frontlight_probe_result = ESP_OK;
    if (preview_conf_is("a4.frontlight", "absent")) frontlight_probe_result = ESP_ERR_NOT_FOUND;
    if (preview_conf_is("a4.frontlight", "fault")) frontlight_probe_result = ESP_ERR_TIMEOUT;
    if (preview_conf_is("a4.frontlight", "flaky")) refused_light_writes = 1;
    preview_clock_absent = preview_conf_is("a4.clock", "absent") != 0;
    preview_clock_write_fail = preview_conf_is("a4.clock", "write-fail") != 0;
    preview_clock_mismatch = preview_conf_is("a4.clock", "mismatch") != 0;
    load_preview_clock();
    begin_board_bus();
    assert(gauge_presence() == GaugePresence::Present && "virtual A4 lost its gauge");
}

// a4.frontlight.trace=1 also puts each enable-pin change in the card and panel trace.
extern "C" void preview_a4_light_pin(int high) {
    trace_light("hwen %d %u\n", high, nb_millis());
    if (preview_conf_is("a4.frontlight.trace", "1")) preview_trace_panel(high ? "light-on" : "light-off");
}

extern "C" void preview_a4_paint() { discard_boot_clock(); }
extern "C" void preview_a4_sleep() { prepare_peripherals_for_sleep(); }

extern "C" int preview_a4_begin() {
    const auto result = np_a4_panel_begin();
    // The preview bypasses native paints, so load at once.
    start_touch();
    return result;
}

extern "C" void preview_a4_sample(unsigned count, unsigned raw_x, unsigned raw_y) {
    if (count == 2) {
        // The preview's cancellation marker means two real fingers.
        touch_frame = {2, 0, 0, 0, 100, 0, 100, 0, 200, 0, 200, 0};
        return;
    }
    touch_frame = {uint8_t(count), 0, 0, 0, uint8_t(raw_y), uint8_t(raw_y >> 8),
                   uint8_t(raw_x), uint8_t(raw_x >> 8)};
}
#else
namespace {

void expect(A4PanelKind kind, uint32_t generation = 7) {
    A4PanelEvent event{};
    assert(np_a4_panel_receive(&event) && "expected a panel event");
    assert(event.kind == kind && event.generation == generation && "wrong panel event");
    if (kind == A4PanelKind::Down) assert(event.x == 754 && event.y == 548);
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

constexpr unsigned Upload = freeink::EEGO_A4_GSL_FIRMWARE_LEN + 22;

// Each scenario needs touch from Off, so it runs in a child process.
template <typename Scenario>
void isolated(Scenario scenario) {
    std::fflush(nullptr);
    const pid_t child = fork();
    assert(child >= 0);
    if (child == 0) {
        clients = true;
        scenario();
        std::fflush(nullptr);
        _exit(0);
    }
    int status = 0;
    assert(waitpid(child, &status, 0) == child);
    assert(WIFEXITED(status) && WEXITSTATUS(status) == 0 && "touch loader scenario failed");
}

// Begin arms touch only: no loader, reset release or bus traffic yet.
void arm() {
    const auto before = transfers;
    upload_light = -1;
    assert(np_a4_panel_begin() == ESP_OK && np_a4_panel_ready() && !np_a4_panel_pending());
    assert(transfers == before && !touch_released && !loader_live && "begin loaded touch on the boot task");
}

void loader_scenarios() {
    // A failed upload holds touch in reset, never polls it and frees the bus.
    isolated([] {
        bad_firmware_checks = 2;
        arm();
        start_touch();
        join_touch();
        assert(!loader_live && !touch_released && "touch left out of reset");
        assert(firmware_writes == Upload + 4);
        const auto after_failure = transfers;
        TouchPoint unavailable{1, 1};
        assert(poll_touch(unavailable) == Contact::Invalid && transfers == after_failure &&
               unavailable.x == 0 && unavailable.y == 0 && "unverified touch used bus");
        ClockTime clock{};
        assert(read_clock(clock) == ESP_OK);
    });
    // Network boots finish the upload before the radio starts.
    isolated([] {
        arm();
        finish_touch();
        TouchPoint point{};
        assert(!loader_live && poll_touch(point) == Contact::Lift && np_a4_panel_ready());
    });
    // Without a loader task, the caller uploads.
    isolated([] {
        create_fails = true;
        arm();
        start_touch();
        TouchPoint point{};
        assert(!loader_live && poll_touch(point) == Contact::Lift && "failed task creation left touch dead");
    });
    // A light change mid-upload waits to switch the LM3630A's supply.
    isolated([] {
        bool present = false;
        assert(probe_frontlight(present) == ESP_OK && present && !light_on);
        arm();
        start_touch();
        yield_at_write = 100;
        vTaskDelay(1);
        assert(loader_live && firmware_writes == 100);
        assert(set_frontlight(true, 50, 50) == ESP_OK && light_on && !loader_live &&
               "a light change failed against the touch upload");
    });
    // Sleep waits for a loader that has not run yet...
    isolated([] {
        arm();
        start_touch();
        prepare_peripherals_for_sleep();
        assert(!loader_live && "sleep left the touch loader running");
        assert(firmware_writes == Upload + 1 && "sleep wrote touch before its upload ended");
    });
    // ...and disarms touch that never started loading.
    isolated([] {
        arm();
        prepare_peripherals_for_sleep();
        start_touch();
        assert(!loader_live && firmware_writes == 1 && "sleep left the touch loader running");
    });
}

void clients_test() {
    clients = true;
    bad_firmware_checks = 1;
    const auto before_begin = transfers;
    arm();
    assert(np_a4_panel_begin() == ESP_ERR_INVALID_STATE);
    // The first refresh starts the upload on the other core and returns.
    start_touch();
    start_touch();
    TouchPoint unavailable{1, 1};
    assert(poll_touch(unavailable) == Contact::Invalid && transfers == before_begin &&
           unavailable.x == 0 && unavailable.y == 0 && "unverified touch used bus");
    // A clock read before the loader's first turn, given turns again while the
    // loader holds the bus mid-upload, waits for the whole upload instead of
    // failing on the short lock budget.
    yield_at_write = 100;
    ClockTime clock{};
    assert(read_clock(clock) == ESP_OK && "a client failed against the touch upload");
    assert(!loader_live && firmware_writes == Upload + 4 && "a client passed the touch upload barrier");
    assert(touch_released);
    np_a4_panel_publish(7, 0, 0, 0, 0, 0, 0, 0);

    assert(clock_registers[ClockClkoutReg] == 0x80);
    assert(begin_clock() == ESP_OK && clock_registers[ClockClkoutReg] == 0x00 && "CLKOUT stayed enabled");
    assert(read_clock(clock) == ESP_OK && clock.year == 2024 && clock.month == 2 && clock.day == 29);
    clock_registers[ClockControl1Reg] = 0x20;
    assert(read_clock(clock) == ESP_ERR_INVALID_RESPONSE && clock.year == 0 && "accepted STOP");
    clock_registers[ClockControl1Reg] = 0x80;
    assert(read_clock(clock) == ESP_ERR_INVALID_RESPONSE && clock.year == 0 && "accepted TEST1");
    clock_registers[ClockControl1Reg] = 0x08;
    assert(read_clock(clock) == ESP_ERR_INVALID_RESPONSE && clock.year == 0 && "accepted TESTC");
    clock_registers[ClockControl1Reg] = 0x00;
    clock_registers[ClockReg] = 0xd9;
    assert(read_clock(clock) == ESP_ERR_INVALID_RESPONSE && clock.year == 0 && "accepted VL");
    clock_registers[ClockReg] = 0x0a;
    assert(read_clock(clock) == ESP_ERR_INVALID_RESPONSE && clock.year == 0 && "accepted invalid BCD");
    const ClockTime valid{1996, 2, 29, 4, 23, 58, 59};
    // An early failure disabling CLKOUT happens before STOP and leaves a working clock readable.
    clock_registers = {0x00, 0x00, 0x59, 0x58, 0x23, 0x29, 4, 2, 0x24, 0, 0, 0, 0, 0x80, 0, 0};
    clock_refused_register = ClockClkoutReg;
    assert(write_clock(valid) == ESP_ERR_TIMEOUT && !(clock_registers[ClockControl1Reg] & 0x20));
    assert(read_clock(clock) == ESP_OK && clock.year == 2024 && "early CLKOUT failure stopped working clock");
    clock_registers[ClockClkoutReg] = 0x80;
    // A failed calendar write leaves STOP set so subsequent reads refuse the chip.
    clock_refused_register = ClockReg;
    assert(write_clock(valid) == ESP_ERR_TIMEOUT && (clock_registers[ClockControl1Reg] & 0x20));
    assert(read_clock(clock) == ESP_ERR_INVALID_RESPONSE && "failed write left clock readable");
    assert(write_clock(valid) == ESP_OK && clock_registers[ClockControl1Reg] == 0x00 &&
           clock_registers[ClockClkoutReg] == 0x00 &&
           clock_registers[ClockReg + 5] == 0x82 && clock_registers[ClockReg + 6] == 0x96);
    assert(read_clock(clock) == ESP_OK && clock.year == valid.year);
    uint8_t snapshot[16]{};
    assert(nb_clock_read(nullptr, 16) == NB_NULL && nb_clock_snapshot(nullptr, 16) == NB_NULL);
    assert(nb_clock_read(snapshot, 15) == NB_LENGTH && nb_clock_snapshot(snapshot, 17) == NB_LENGTH);
    assert(nb_clock_read(snapshot, sizeof(snapshot)) == NB_IO && "snapshot accepted 1996");
    const uint8_t net_bytes[7] = {0x30, 0x45, 0x23, 0x05, 0x20, 0x11, 0x26};
    assert(!nb_clock_write(1, net_bytes, sizeof(net_bytes)) && !nb_clock_write(0, net_bytes, 6));
    assert(!nb_clock_write(0, nullptr, sizeof(net_bytes)));
    assert(nb_clock_write(0, net_bytes, sizeof(net_bytes)) == 1);
    assert(nb_clock_snapshot(snapshot, sizeof(snapshot)) == NB_OK &&
           snapshot[0] == 0x30 && snapshot[1] == 0x45 && snapshot[2] == 0x23 &&
           snapshot[3] == 0x05 && snapshot[4] == 0x20 && snapshot[5] == 0x11 && snapshot[6] == 0x26);
    clock.year = 1900;
    assert(write_clock(clock) == ESP_ERR_INVALID_ARG);

    bool present = true;
    next_result = ESP_ERR_NOT_FOUND;
    const auto reset_count = resets;
    assert(probe_frontlight(present) == ESP_OK && !present && !light_on && resets == reset_count
           && "optional absence was an error");
    assert(frontlight_capability() == FrontlightCapability::None);
    const auto before_absent = transfers;
    assert(set_frontlight(true, 50, 50) == ESP_ERR_NOT_FOUND && set_frontlight(false, 50, 50) == ESP_OK
           && transfers == before_absent && !light_on && "absent light was written");
    for (uint32_t uid : {0xBB0408u, 0xBB040Cu, 0xBB0418u}) {
        fake_mac_uid = uid;
        assert(probe_frontlight(present) == ESP_OK && !present && !light_on && "unlit UID enabled frontlight");
        assert(frontlight_capability() == FrontlightCapability::None);
    }
    fake_mac_uid = 0xBB0409;
    assert(probe_frontlight(present) == ESP_OK && present && !light_on);
    assert(frontlight_capability() == FrontlightCapability::DualBankWarmth);
    // First Breath waits out another peripheral's lease, never its own.
    lease(Peripheral::Touch);
    assert(!nb_frontlight_bus_free() && "a leased bus looked free");
    lease(Peripheral::Frontlight);
    assert(nb_frontlight_bus_free());
    end_lease();
    assert(nb_frontlight_bus_free());
    // Raw bank codes under the floor are refused before the pin or the bus.
    for (const auto [warm, cool] : {std::pair<uint8_t, uint8_t>{1, 0}, {0, 3}, {3, 200}}) {
        const auto before_codes = transfers;
        assert(nb_frontlight_banks(warm, cool) == NB_IO && transfers == before_codes && !light_on
               && "a bank code under the floor was written");
    }
    assert(set_frontlight(true, 101, 0) == ESP_ERR_INVALID_ARG && !light_on && "brightness outside bounds");
    assert(set_frontlight(true, 50, 101) == ESP_ERR_INVALID_ARG && !light_on && "warmth outside bounds");
    next_result = ESP_ERR_TIMEOUT;
    const auto before_failure = resets;
    assert(set_frontlight(true, 1, 0) == ESP_ERR_TIMEOUT && !light_on && resets == before_failure + 1);
    light_registers[0x01] = 0x1f;
    light_registers[0x00] = 0xc0;
    light_registers[0x05] = 0xe0;
    light_registers[0x06] = 0xe0;
    // 1% fully cool is level 2, raised to the floor on the cool bank alone.
    assert(set_frontlight(true, 1, 0) == ESP_OK && light_on);
    assert(light_registers[0x03] == 0 && light_registers[0x04] == 4 && "1% stayed dark");
    assert(light_registers[0x00] == 0x02 && "dark bank enabled");
    assert(light_registers[0x01] == 0x18 && light_registers[0x05] == 0xf0 && light_registers[0x06] == 0xf0);
    assert(light_registers[0x50] == 3 && light_registers[0x02] == 0x38);
    // 40% and 60% of full current: 255 - 35.8 ln(2.5) and 255 - 35.8 ln(5/3).
    assert(set_frontlight(true, 100, 40) == ESP_OK && light_registers[0x03] == 222 &&
           light_registers[0x04] == 237 && light_registers[0x00] == 0x06 && "warmth dimmed the light");
    // 1% to 99% warm swaps (90, 255) for (255, 90). A missed second write must
    // not leave both banks at 255.
    assert(set_frontlight(true, 100, 1) == ESP_OK && light_registers[0x03] == 90 && light_registers[0x04] == 255);
    refused_register = 0x04;
    assert(set_frontlight(true, 100, 99) == ESP_ERR_TIMEOUT &&
           !(light_registers[0x03] == 255 && light_registers[0x04] == 255) && "a missed write doubled the light");
    // The refused bank still holds 255, so it is lowered first again.
    refused_register = 0x04;
    assert(set_frontlight(true, 100, 99) == ESP_ERR_TIMEOUT &&
           !(light_registers[0x03] == 255 && light_registers[0x04] == 255) && "a missed write doubled the light");
    assert(set_frontlight(true, 100, 99) == ESP_OK && light_registers[0x03] == 255 && light_registers[0x04] == 90);
    // A raise that lands but reports a timeout counts as raised.
    landed_failure = 0x04;
    assert(set_frontlight(true, 100, 1) == ESP_ERR_TIMEOUT && light_registers[0x04] == 255);
    refused_register = 0x04;
    assert(set_frontlight(true, 100, 99) == ESP_ERR_TIMEOUT &&
           !(light_registers[0x03] == 255 && light_registers[0x04] == 255) && "a missed write doubled the light");
    assert(set_frontlight(true, 100, 99) == ESP_OK && light_registers[0x03] == 255 && light_registers[0x04] == 90);
    // A missed Control write is rewritten even when the same mask is asked again.
    refused_register = 0x00;
    assert(set_frontlight(true, 100, 100) == ESP_ERR_TIMEOUT && light_registers[0x00] == 0x06);
    assert(set_frontlight(true, 100, 100) == ESP_OK && light_registers[0x00] == 0x04
           && "a missed Control write left a bank enabled");
    assert(set_frontlight(true, 100, 40) == ESP_OK && light_registers[0x00] == 0x06);
    landed_failure = 0x00;
    assert(set_frontlight(true, 100, 100) == ESP_ERR_TIMEOUT && light_registers[0x00] == 0x04);
    // The retry rewrites Control alone: a setup write that would fail now
    // must not cut the lit chip's power.
    refused_register = 0x50;
    assert(set_frontlight(true, 100, 40) == ESP_OK && light_on && light_registers[0x00] == 0x06
           && "a landed failed write left a bank disabled");
    refused_register = -1;
    assert(set_frontlight(true, 100, 100) == ESP_OK && light_registers[0x03] == 255 &&
           light_registers[0x04] == 0 && light_registers[0x00] == 0x04 && "dark bank enabled");
    during_operation = [] {
        assert(set_frontlight(true, 50, 50) == ESP_ERR_TIMEOUT && light_on && light_registers[0x03] == 255
               && "a missed update changed the light");
    };
    TouchPoint point{};
    assert(poll_touch(point) == Contact::Lift);
    assert(set_frontlight(true, 0, 40) == ESP_OK && !light_on);
    assert(set_frontlight(true, 60, 40) == ESP_OK && light_on);
    // Off is stock's order, and one refused write skips no later step.
    sleep_steps.clear();
    refused_register = 0x03;
    assert(set_frontlight(false, 60, 40) == ESP_OK && !light_on);
    assert(sleep_steps == "04=00; 00=00; 00=80; light off; wait 1; " && "off cut a running light");
    sleep_steps.clear();
    assert(set_frontlight(false, 60, 40) == ESP_OK && sleep_steps == "light off; " && "a dark light was written");
    // The ramps are set before the chip wakes, and the banks only once it has:
    // a sleeping chip drops them.
    sleep_steps.clear();
    light_wake_reads = 3;
    assert(set_frontlight(true, 100, 100) == ESP_OK && light_registers[0x03] == 255 && "banks written to a sleeping light");
    assert(sleep_steps == "light on; wait 2; 50=03; 01=18; 02=38; 05=f0; 06=f0; 07=09; 08=09; 00=40; "
                          "wait 1; wait 1; wait 1; 04=00; 03=ff; 00=04; " && "the light came on without its soft ramp");
    assert(set_frontlight(false, 0, 0) == ESP_OK);
    // A chip that never wakes is refused, in bounded time, for the caller to retry.
    light_wake_reads = 100;
    assert(set_frontlight(true, 100, 100) == ESP_ERR_TIMEOUT && !light_on && "a sleeping light was called lit");
    assert(light_wake_reads == 90 && "a stuck light was polled past its bound");
    light_wake_reads = 0;
    assert(set_frontlight(true, 60, 40) == ESP_OK && light_on);
    assert(set_frontlight(false, 60, 40) == ESP_OK && !light_on);

    // A raw centre report maps to native (371,260), portrait (291,371).
    touch_frame = {1, 0, 0, 0, 0x54, 0xa1, 0xcc, 0x31};
    assert(poll_touch(point) == Contact::Panel && point.x == 371 && point.y == 260 && "wrong board fit");
    touch_frame = {2, 0, 0, 0, 120, 0, 51, 0, 0x20, 0x70, 0xa0, 0xb3};
    assert(poll_touch(point) == Contact::HomeKey && "missed masked key after phantom");
    touch_frame[0] = 1;
    assert(poll_touch(point) == Contact::Panel && point.x == 712 && point.y == 447 && "lost bottom edge");
    touch_frame = {255, 0, 0, 0, 0x20, 0, 0xa0, 3, 0, 0, 0, 0, 8, 0, 0x98, 3,
                   1, 0, 63, 0, 0x54, 1, 0xcc, 1};
    assert(poll_touch(point) == Contact::Panel && point.x == 371 && point.y == 260 && "glass must win");
    touch_frame = {1};
    assert(poll_touch(point) == Contact::Filtered && "padding was a tap");
    touch_frame = {1, 0, 0, 0, 1, 0, 0x98, 3};
    assert(poll_touch(point) == Contact::Filtered && "past the glass");
    touch_frame = {0, 0, 0, 0, 0, 0, 1};
    np_a4_panel_poll(0);  // establish a clean lift
    touch_frame[0] = 1;
    during_operation = [] { np_a4_panel_poll(8); empty(); };
    const auto time_before_clock = time_us;
    assert(read_clock(clock) == ESP_OK);
    assert(time_us - time_before_clock == 2235);
    during_operation = [] { np_a4_panel_poll(16); empty(); };
    assert(probe_frontlight(present) == ESP_OK && present);
    during_operation = [] { np_a4_panel_poll(24); empty(); };
    assert(set_frontlight(true, 100, 40) == ESP_OK);
    // Sustained bus contention requires a clean lift.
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
    touch_frame[0] = 2;  // second record is empty
    np_a4_panel_poll(64);
    empty();
    touch_frame[0] = 1;
    np_a4_panel_poll(72);
    empty();
    touch_frame[0] = 0;
    np_a4_panel_poll(80);
    expect(A4PanelKind::Up);

    touch_frame[0] = 1;
    np_a4_panel_poll(88);
    expect(A4PanelKind::Down);
    during_operation = [] { np_a4_panel_poll(96); };
    assert(read_clock(clock) == ESP_OK);
    empty();
    touch_frame[0] = 0;
    np_a4_panel_poll(104);
    expect(A4PanelKind::Up);
    touch_frame[0] = 1;
    np_a4_panel_poll(112);
    expect(A4PanelKind::Down);
    next_result = ESP_ERR_TIMEOUT;
    reset_result = ESP_ERR_TIMEOUT;
    np_a4_panel_poll(120);
    empty();
    const auto before_cooldown = transfers;
    np_a4_panel_poll(128);
    assert(transfers == before_cooldown);
    expect(A4PanelKind::Cancel);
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
    np_a4_panel_publish(8, 1, 0, 0, 0, 0, 0, 0);
    np_a4_panel_poll(1620);
    touch_frame[0] = 0;
    np_a4_panel_poll(1628);
    empty();

    touch_frame = {1, 0, 0, 0, 0, 0, 1};
    // Edges alone can still overflow the bounded queue (Capacity + 2).
    unsigned now = 1628;
    for (unsigned i = 0; i < 34; ++i) {
        touch_frame[0] = 1 - i % 2;
        np_a4_panel_poll(now += 8);
    }
    expect(A4PanelKind::Cancel, 8);
    touch_frame[0] = 0;
    np_a4_panel_poll(now += 8);
    empty();
    touch_frame = {1, 0, 0, 0, 0, 0, 1};
    np_a4_panel_poll(now += 8);
    assert(!np_a4_panel_receive(nullptr));
    expect(A4PanelKind::Down, 8);

    touch_frame = {1, 0, 0, 0, 0x20, 0x10, 0xa0, 0x03};
    np_a4_panel_poll(now += 8);
    expect(A4PanelKind::Cancel, 8);
    np_a4_panel_poll(now += 704);
    empty();
    touch_frame[0] = 0;
    np_a4_panel_poll(now += 8);
    np_a4_panel_publish(9, 1, 0, 0, 0, 0, 0, 0);
    touch_frame[0] = 1;
    np_a4_panel_poll(now += 8);
    touch_frame[0] = 0;
    np_a4_panel_poll(now += 8);
    expect(A4PanelKind::HomeTap, 9);

    touch_frame = {1, 0, 0, 0, 0, 0, 1};
    during_operation = [] { np_a4_panel_publish(10, 1, 0, 0, 0, 0, 0, 0); };
    np_a4_panel_poll(now += 8);
    touch_frame[0] = 0;
    np_a4_panel_poll(now += 8);
    empty();

    np_a4_panel_publish(11, 1, 0, 0, 0, 0, 0, 0);
    touch_frame = {1, 0, 0, 0, 0xad, 0x02, 0x9e, 0x03};
    np_a4_panel_poll(now += 8);
    empty();
    touch_frame[6] = 0x97;
    np_a4_panel_poll(now += 8);
    A4PanelEvent edge{};
    assert(np_a4_panel_receive(&edge) && edge.kind == A4PanelKind::Down && edge.x == 0 && edge.y == 0);
    for (unsigned i = 1; i <= 18; ++i) np_a4_panel_poll(now += 8);
    touch_frame = {1};
    np_a4_panel_poll(now += 8);
    empty();
    touch_frame[0] = 0;
    np_a4_panel_poll(now += 8);
    expect(A4PanelKind::Up, 11);

    touch_frame = {1, 0, 0, 0, 0, 0, 1, 0, 200, 0, 200, 0};
    np_a4_panel_poll(now += 8);
    expect(A4PanelKind::Down, 11);
    touch_frame[0] = 2;
    np_a4_panel_poll(now += 8);
    expect(A4PanelKind::Cancel, 11);
    touch_frame = {1, 0, 0, 0, 200, 0, 200, 0};
    np_a4_panel_poll(now += 8);
    touch_frame[0] = 0;
    np_a4_panel_poll(now += 8);
    empty();

    // A blocked consumer still gets the earlier tap, swipe excursion,
    // return to the starting point, lift and Home, in order.
    touch_frame = {1, 0, 0, 0, 0, 0, 1};
    np_a4_panel_poll(now += 8);
    touch_frame[0] = 0;
    np_a4_panel_poll(now += 8);
    touch_frame[0] = 1;
    for (unsigned i = 0; i <= 20; ++i) {
        touch_frame[4] = i * 10;
        np_a4_panel_poll(now += 8);
    }
    touch_frame[4] = 0;
    np_a4_panel_poll(now += 8);
    touch_frame[0] = 0;
    np_a4_panel_poll(now += 8);
    touch_frame = {1, 0, 0, 0, 0x20, 0, 0xa0, 3};
    np_a4_panel_poll(now += 8);
    touch_frame[0] = 0;
    np_a4_panel_poll(now += 8);
    expect(A4PanelKind::Down, 11);
    expect(A4PanelKind::Up, 11);
    expect(A4PanelKind::Down, 11);
    bool swiped = false;
    uint16_t end = 0;
    while (np_a4_panel_receive(&edge) && edge.kind == A4PanelKind::Down) {
        swiped |= edge.y < 400;
        end = edge.y;
    }
    assert(swiped && end == 548 && edge.kind == A4PanelKind::Up && "lost swipe under load");
    expect(A4PanelKind::HomeTap, 11);
    empty();

    // Even six rolling contacts leave room for the Home override.
    for (int finger = 0; finger < 6; ++finger) {
        touch_frame = {1, 0, 0, 0, 0, 0, 1};
        for (int i = 0; i < 20; ++i) {
            touch_frame[4] = i < 19 ? i * 10 : 0;
            np_a4_panel_poll(now += 8);
        }
        touch_frame[0] = 0;
        np_a4_panel_poll(now += 8);
    }
    touch_frame = {1, 0, 0, 0, 0x20, 0, 0xa0, 3};
    np_a4_panel_poll(now += 8);
    touch_frame[0] = 0;
    np_a4_panel_poll(now += 8);
    unsigned lifts = 0;
    while (np_a4_panel_receive(&edge) && edge.kind != A4PanelKind::HomeTap) {
        if (edge.kind == A4PanelKind::Up) ++lifts;
    }
    assert(lifts == 6 && edge.kind == A4PanelKind::HomeTap && "burst displaced Home");
    empty();

    // Panel contacts survive one same-orientation preserved transition (including
    // a touch-down overlapping publish), not two, rotation or HomeKey.
    for (auto [g0, g1, o1, twice, want] : {
             std::tuple{11u, 12u, 1u, false, A4PanelKind::Up},
             std::tuple{12u, 13u, 1u, true, A4PanelKind::Cancel},
             std::tuple{14u, 15u, 2u, false, A4PanelKind::Cancel}}) {
        np_a4_panel_publish(g0, 1, 0, 0, 0, 0, 0, 0);
        touch_frame = {1, 0, 0, 0, 0, 0, 1}; np_a4_panel_poll(now += 8); expect(A4PanelKind::Down, g0);
        np_a4_panel_publish(g1, o1, g0, 1, 0, 0, 0, 0); if (twice) np_a4_panel_publish(g1 + 1, o1, g1, 1, 0, 0, 0, 0);
        touch_frame[0] = 0; np_a4_panel_poll(now += 8); expect(want, g0); empty();
    }
    np_a4_panel_publish(16, 1, 0, 0, 0, 0, 0, 0); touch_frame = {1, 0, 0, 0, 0x20, 0, 0xa0, 3}; np_a4_panel_poll(now += 8);
    np_a4_panel_publish(17, 1, 16, 1, 0, 0, 0, 0); touch_frame[0] = 0; np_a4_panel_poll(now += 8); empty();
    touch_frame = {1, 0, 0, 0, 0, 0, 1}; during_operation = [] { np_a4_panel_publish(18, 1, 17, 1, 0, 0, 0, 0); };
    np_a4_panel_poll(now += 8); expect(A4PanelKind::Down, 17);
    touch_frame[0] = 0; np_a4_panel_poll(now += 8); expect(A4PanelKind::Up, 17); empty();

    // Armed frame capture: switches epoch and orientation at exact from_ms,
    // survives completed() publishing the same generation, and cancels old
    // contacts crossing from_ms (unless partially preserved).
    const auto expect_orient = [](A4PanelKind kind, uint32_t gen, uint8_t orient) {
        A4PanelEvent event{};
        assert(np_a4_panel_receive(&event) && "expected an armed panel event");
        assert(event.kind == kind && event.generation == gen && event.orientation == orient && "wrong armed panel event");
    };
    const uint32_t from = now + 24;
    np_a4_panel_publish(20, 0, 0, 0, 21, from, 2, 1);
    // Before from_ms (now == from - 1): captures old epoch/orientation.
    touch_frame = {1, 0, 0, 0, 0, 0, 1};
    np_a4_panel_poll(from - 1);
    expect_orient(A4PanelKind::Down, 20, 0);
    // Old-epoch contact crossing from_ms cancels cleanly and requires clean lift.
    np_a4_panel_poll(from + 8);
    expect_orient(A4PanelKind::Cancel, 20, 0);
    touch_frame[0] = 0;
    np_a4_panel_poll(from + 16);
    empty();

    // Contact down at exact from_ms captures armed generation and armed orientation.
    now = from + 32;
    const uint32_t from2 = now + 16;
    np_a4_panel_publish(22, 0, 0, 0, 23, from2, 2, 1);
    touch_frame = {1, 0, 0, 0, 0, 0, 1};
    np_a4_panel_poll(from2);
    expect_orient(A4PanelKind::Down, 23, 2);
    // Armed contact survives completed() publishing the same generation & orientation.
    np_a4_panel_publish(23, 2, 0, 0, 0, 0, 0, 0);
    touch_frame[0] = 0;
    np_a4_panel_poll(from2 + 8);
    expect_orient(A4PanelKind::Up, 23, 2);
    empty();

    // Armed contact overlapping completed() mid-poll also continues cleanly.
    const uint32_t from3 = from2 + 24;
    np_a4_panel_publish(24, 0, 0, 0, 25, from3, 1, 1);
    touch_frame = {1, 0, 0, 0, 0, 0, 1};
    during_operation = [] { np_a4_panel_publish(25, 1, 0, 0, 0, 0, 0, 0); };
    np_a4_panel_poll(from3);
    expect_orient(A4PanelKind::Down, 25, 1);
    touch_frame[0] = 0;
    np_a4_panel_poll(from3 + 8);
    expect_orient(A4PanelKind::Up, 25, 1);
    empty();

    // Partial-layout armed contact: pre-from_ms contact survives crossing from_ms and completed().
    const uint32_t from4 = from3 + 24;
    np_a4_panel_publish(26, 0, 26, 1, 27, from4, 0, 1);
    touch_frame = {1, 0, 0, 0, 0, 0, 1};
    np_a4_panel_poll(from4 - 8);
    expect_orient(A4PanelKind::Down, 26, 0);
    np_a4_panel_poll(from4);
    empty();
    np_a4_panel_publish(27, 0, 26, 1, 0, 0, 0, 0);
    touch_frame[0] = 0;
    np_a4_panel_poll(from4 + 8);
    expect_orient(A4PanelKind::Up, 26, 0);
    empty();

    // Wraparound across UINT32_MAX: now < from_ms before wrap, now >= from_ms at wrap target.
    const uint32_t wrap_from = 0x00000010u;
    np_a4_panel_publish(28, 0, 0, 0, 29, wrap_from, 2, 1);
    touch_frame = {1, 0, 0, 0, 0, 0, 1};
    np_a4_panel_poll(0xFFFFFFF8u);
    expect_orient(A4PanelKind::Down, 28, 0);
    touch_frame[0] = 0;
    np_a4_panel_poll(0x00000000u);
    expect_orient(A4PanelKind::Up, 28, 0);
    // One tick before wrap_from is still pre-armed; crossing wrap_from cancels old contact.
    touch_frame[0] = 1;
    np_a4_panel_poll(0x0000000Fu);
    expect_orient(A4PanelKind::Down, 28, 0);
    touch_frame[0] = 0;
    np_a4_panel_poll(0x00000017u);
    expect_orient(A4PanelKind::Cancel, 28, 0);
    touch_frame[0] = 1;
    np_a4_panel_poll(0x00000020u);
    expect_orient(A4PanelKind::Down, 29, 2);
    touch_frame[0] = 0;
    np_a4_panel_poll(0x00000028u);
    expect_orient(A4PanelKind::Up, 29, 2);
    empty();
}

}  // namespace

int main() {
    assert_power_latch();
    assert(latch_high && latch_output && latch_held && "cold boot missed or left unheld the battery latch");
    const uint8_t brightness[] = {0x03, 0x88};
    uint8_t clock[7]{};
    assert(read_register(Peripheral::Clock, ClockReg, clock, sizeof(clock)) == ESP_ERR_INVALID_STATE);
    begin_gauge(ESP_ERR_NOT_FOUND);
    // A bus that did not start cannot say whether a gauge is fitted, even
    // when its own error is the one a probe NACK reports.
    const auto boot_profile = BoardConfig::ACTIVE;
    BoardConfig::ACTIVE = BoardConfig::EEGO_A4;
    add_failure_result = ESP_ERR_NOT_FOUND;
    begin_board_bus();
    add_failure_result = ESP_ERR_NO_MEM;
    assert(registered == 0 && opened == 0 && open_attempts == 1 && !light_on && "started a client before bus");
    assert(gauge_presence() == GaugePresence::Unidentified && "board bus kept a stale gauge answer");
    assert(BoardConfig::ACTIVE.display.powerEnable == -1 && BoardConfig::ACTIVE.sd.powerEnable == -1 &&
           "failed bus start assigned GPIO6");
    BoardConfig::ACTIVE = boot_profile;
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
    loader_scenarios();
    for (auto test : {ClockCase::Reuse, ClockCase::Minute, ClockCase::Invalid, ClockCase::Expired,
                      ClockCase::SlowRead, ClockCase::Paint, ClockCase::GrayPaint,
                      ClockCase::Write, ClockCase::Refused, ClockCase::Sleep, ClockCase::Raw, ClockCase::Update}) {
        isolated([test] {
            yield_at_write = 100;
            if (test == ClockCase::SlowRead) during_operation = [] { wait_ticks(1); };
            clock_scenario(test, clock_registers.data());
        });
    }
    isolated([] {
        uint8_t snapshot[16]{};
        clock_registers[2] = 0x15;
        nb_a4_share_boot_clock();
        assert(nb_clock_snapshot(snapshot, sizeof(snapshot)) == NB_OK);
        prepare_peripherals_for_sleep();
        assert(nb_clock_snapshot(snapshot, sizeof(snapshot)) == NB_IO && "sleep kept the bus published or clock cached");
    });
    std::puts("PASS A4 one-use boot snapshot, expiry, minute, write, sleep and failure");
    // On a started bus the gauge probe's answer picks the GPIO6 rail and the
    // battery source together.
    for (const auto answer : {ESP_OK, ESP_ERR_NOT_FOUND, ESP_ERR_TIMEOUT}) {
        isolated([answer] {
            BoardConfig::ACTIVE = BoardConfig::EEGO_A4;
            gauge_probe_result = answer;
            begin_board_bus();
            const auto& board = BoardConfig::ACTIVE;
            const auto presence = gauge_presence();
            if (answer == ESP_OK) {
                assert(presence == GaugePresence::Present && board.sd.powerEnable == 6 &&
                       board.display.powerEnable == -1 && "probe ACK did not select the gauge and SD rail");
            } else if (answer == ESP_ERR_NOT_FOUND) {
                assert(presence == GaugePresence::Absent && board.display.powerEnable == 6 &&
                       board.sd.powerEnable == -1 && "probe NACK did not select the ADC rail");
            } else {
                assert(presence == GaugePresence::Unidentified && board.display.powerEnable == -1 &&
                       board.sd.powerEnable == -1 && "probe timeout taken as an answer");
            }
        });
    }
    for (auto test : {PanelCase::NoTask, PanelCase::Sample, PanelCase::NoFrame, PanelCase::Uncommitted,
                      PanelCase::NoCard,
                      PanelCase::Update, PanelCase::Loan, PanelCase::Idle, PanelCase::Sleep, PanelCase::Gray,
                      PanelCase::Paint}) {
        isolated([test] { yield_at_write = 100; display_scenario(test); });
    }
    std::puts("PASS A4 HSPI overlap, display barriers, Update and failed startup");
    isolated([] { restart_wake(false); });
    isolated([] {
        yield_at_write = 100;
        restart_wake(true);
        assert(firmware_writes == Upload);
    });
    for (bool gray : {false, true}) {
        isolated([gray] {
            yield_at_write = 100;
            reading_wake(gray);
            assert(firmware_writes == Upload && "expected one touch upload");
        });
    }
    std::puts("PASS A4 Reading loan, RTC, B/W and gray paint, buttons and restart");
    clients_test();
    assert(light_on);
    isolated([] {
        next_result = reset_result = ESP_ERR_TIMEOUT;
        prepare_peripherals_for_sleep();
        assert(!light_on && "a dead bus: sleep left the light on");
    });
    sleep_steps.clear();
    prepare_peripherals_for_sleep();
    assert(!light_on && "sleep left the light on");
    assert(touch_asleep && "sleep left touch awake");
    const std::string shutdown = "03=00; 04=00; 00=00; 00=80; light off; wait 1; touch asleep; ";
    assert(sleep_steps.rfind(shutdown, 0) == 0 && "sleep cut a running light");
    assert(sleep_steps == shutdown + "hold 3; light off; hold 12; route; hold 4; " && "sleep routed the wake pad out of order");
    assert(latch_held && latch_high && latch_output);
    latch_output = latch_high = latch_released = false;
    assert_power_latch();
    assert(latch_released && latch_held && latch_high && latch_output && "wake failed to take over and hold the battery latch");
    assert(opened == 0 && registered == 0 && "sleep kept I2C devices open");
    uint8_t after_sleep[9]{};
    assert(read_register(Peripheral::Clock, ClockControl1Reg, after_sleep, sizeof(after_sleep)) == ESP_ERR_INVALID_STATE
           && "sleep kept the bus published");
    std::puts("PASS A4 shared-bus ownership, client contention, clock, frontlight and panel transport");
}

#endif
