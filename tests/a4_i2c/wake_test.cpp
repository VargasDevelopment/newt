// SPDX-License-Identifier: MIT
#include "a4_buttons.h"
#include "a4_display.h"
#include "a4_panel.h"
#include "a4_peripherals.h"
#include "a4_power.h"
#include "a4_wake_trace.h"
#include "frame_check.h"
#include "wake_test.h"
#include <initializer_list>
#include <future>
#include <thread>
#include <Arduino.h>
#include <FreeInkDisplay.h>
#include <driver/gpio.h>

using Display = freeink::FreeInkDisplay;
using namespace salamander::a4;

namespace {
bool up_pressed, restarted;
unsigned now;
unsigned millis() { return now; }
int digitalRead(int pin) {
    if (pin == BoardConfig::EEGO_A4.input.up) return up_pressed ? LOW : HIGH;
    return pin == BoardConfig::EEGO_A4.input.power ? LOW : HIGH;
}
void rtc_gpio_hold_dis(int) {}
void rtc_gpio_deinit(int) {}
void esp_restart() { assert(!loader_live); restarted = true; }
}

// Hold the actual idle task inside begin until a client takes the gate.
// No sleeps or scheduler timing determine this interleaving.
namespace {
std::promise<void> entered, resume;
std::thread worker;
TaskFunction_t idle_entry;
void* idle_argument;
bool fail_task, spi_ready, mount_fails;
struct Parked {};
constexpr int HSPI = 2;
struct SPIClass {
    explicit SPIClass(int bus) { assert(bus == HSPI); }
    bool begin(int, int, int, int) {
        assert(!worker.joinable());
        return spi_ready = true;
    }
    void end() {}
};
struct Card {
    bool begin(int, SPIClass&, unsigned, const char*, int, bool) {
        assert(spi_ready && worker.joinable() && "mount missed panel overlap");
        return !mount_fails;
    }
    void end() {}
} SD;
}
namespace newt::firmware { constexpr auto kSdMountPoint = "/sd"; }

#include "wake.inc"

SemaphoreHandle_t xSemaphoreCreateBinaryStatic(StaticSemaphore_t* storage) {
    assert(!display_mutex);
    storage->held = true;
    return display_mutex = storage;
}

void Display::begin() {
    assert(display_mutex->held && !ready);
    entered.set_value();
    resume.get_future().wait();
    ready = true;
}
TaskHandle_t xTaskCreateStaticPinnedToCore(TaskFunction_t entry, const char*, unsigned bytes,
        void* argument, unsigned, StackType_t*, StaticTask_t* storage, BaseType_t core) {
    assert(core == 0 && bytes == 3072 && !idle_entry);
    if (fail_task) return nullptr;
    idle_entry = entry;
    idle_argument = argument;
    return storage;
}
void xTaskNotifyGive(TaskHandle_t task) {
    assert(task && display_mutex->held);
    if (!idle_entry) return;
    worker = std::thread([] {
        try { idle_entry(idle_argument); } catch (Parked&) {}
    });
    entered.get_future().wait();
}
unsigned ulTaskNotifyTake(int, TickType_t ticks) {
    assert(ticks == portMAX_DELAY);
    static bool started;
    if (started) throw Parked{};
    started = true;
    return 1;
}
void join_display_worker() {
    if (!worker.joinable()) return;
    resume.set_value();
    worker.join();
    idle_entry = nullptr;
}

void display_scenario(PanelCase scenario) {
    Display panel;
    struct nb_probe probe{};
    struct nb_frame frame{};
    struct nb_storage storage{};
    fail_task = scenario == PanelCase::NoTask;
    if (fail_task) {
        assert(nb_acquire_panel(&panel, &probe) == NB_IO);
        assert(nb_frame(&panel, &frame) == NB_IO && sleep_display());
        return;
    }
    assert(nb_acquire_panel(&panel, &probe) == NB_OK);
    panel.no_frame = scenario == PanelCase::NoFrame;
    panel.committed = scenario != PanelCase::Uncommitted;
    mount_fails = scenario == PanelCase::NoCard;
    if (scenario != PanelCase::Update) assert(nb_mount_sd() == (mount_fails ? NB_IO : NB_OK));
    switch (scenario) {
    case PanelCase::NoTask: assert(false); break;
    case PanelCase::Paint:
        assert(begin_touch() == ESP_OK);
        assert(nb_update(&panel, 0, 0) == NB_OK);
        finish_touch();
        break;
    case PanelCase::NoFrame:
    case PanelCase::Uncommitted: {
        uint32_t result{};
        assert(nb_frame(&panel, &frame) == NB_IO && !frame.data && "failed panel published");
        assert(nb_lend_build(&panel, &storage) == NB_IO && !storage.data);
        assert(nb_update(&panel, 0, 0) == NB_IO);
        nb_a4_sample_vcom(&panel);
        nb_a4_set_vcom(&panel, 0x32);
        nb_return_build(&panel);
        service_idle();
        assert(nb_gray_encoding(&panel, 2, &result) == NB_IO);
        assert(nb_gray_base(&panel, 2, 0, 0, 0, &result) == NB_IO);
        assert(nb_gray_copy(&panel, 0, nullptr, 0) == NB_IO);
        assert(nb_gray_display(&panel, 1) == NB_IO);
        assert(nb_gray_binary_focus(&panel, 1, 0, &result) == NB_IO);
        assert(nb_gray_cleanup_frame(&panel) == NB_IO);
        assert(!panel.sampled && sleep_display() && !panel.asleep);
        break;
    }
    case PanelCase::NoCard: assert(nb_frame(&panel, &frame) == NB_OK && "frame missed display barrier"); break;
    case PanelCase::Update:  // Update boot, no card
    case PanelCase::Sample:
        nb_a4_sample_vcom(&panel);
        assert(panel.sampled && "VCOM missed display barrier");
        break;
    case PanelCase::Loan: assert(nb_lend_build(&panel, &storage) == NB_OK); nb_return_build(&panel); break;
    case PanelCase::Idle: service_idle(); break;
    case PanelCase::Sleep: assert(sleep_display() && panel.asleep); break;
    case PanelCase::Gray: assert(nb_gray_cleanup_frame(&panel) == NB_OK); break;
    }
    assert(panel.ready && !worker.joinable() && "display barrier skipped");
}

static void press_up(Buttons& buttons) {
    for (bool down : {true, false}) {
        up_pressed = down;
        buttons.update();
        now += 10;
        buttons.update();
        assert(buttons.pressed(4) == down);
    }
}

unsigned fake_time_us();
void wait_ticks(TickType_t ticks);
uint32_t nb_millis() { return fake_time_us() / 1000; }

void clock_scenario(ClockCase scenario, uint8_t* registers) {
    Display panel;
    if (scenario != ClockCase::Update) nb_a4_share_boot_clock();
    registers[2] = scenario == ClockCase::Minute ? 0x59 : scenario == ClockCase::Invalid ? 0x80 : 0x15;
    uint8_t raw[16]{};
    auto snapshot = [&] { return nb_clock_snapshot(raw, sizeof(raw)); };
    assert(snapshot() == (scenario == ClockCase::Invalid ? NB_IO : NB_OK) && "accepted VL");
    registers[2] = 0x16;
    switch (scenario) {
    case ClockCase::Reuse: {
        const auto before = fake_time_us();
        assert(snapshot() == NB_OK && raw[0] == 0x15 && fake_time_us() == before && "boot read repeated");
        break;
    }
    case ClockCase::Minute: registers[3] = 0x59; break;  // New minute, no full tick required.
    case ClockCase::Update:
    case ClockCase::Invalid: break;
    case ClockCase::Expired: wait_ticks(900); break;
    case ClockCase::SlowRead: wait_ticks(899); break; // The first burst spent another tick waiting.
    case ClockCase::Paint:
    case ClockCase::GrayPaint: {
        struct nb_probe probe{};
        assert(nb_acquire_panel(&panel, &probe) == NB_OK && begin_touch() == ESP_OK);
        if (scenario == ClockCase::Paint) assert(nb_update(&panel, 0, 0) == NB_OK && "display barrier skipped");
        else assert(nb_gray_display(&panel, 1) == NB_OK);
        finish_touch();
        break;
    }
    case ClockCase::Write: {
        const uint8_t change[]{0x16, 0x58, 0x23, 5, 0x29, 2, 0x24};
        assert(nb_clock_write(0, change, sizeof(change)));
        break;
    }
    case ClockCase::Refused: assert(!nb_clock_write(1, raw, 7)); break;
    case ClockCase::Sleep: assert(sleep_display()); break;
    case ClockCase::Raw: assert(nb_clock_read(raw, sizeof(raw)) == NB_OK); break;
    }
    const auto before = fake_time_us();
    assert(snapshot() == NB_OK && raw[0] == 0x16 && fake_time_us() == before + 235 && "stale boot clock");
}

void reading_wake(bool gray) {
    Display panel;
    Buttons buttons;
    struct nb_probe probe{};
    assert(nb_acquire_panel(&panel, &probe) == NB_OK);
    assert(nb_mount_sd() == NB_OK);
    struct nb_frame frame{};
    assert(nb_frame(&panel, &frame) == NB_OK);
    assert(nb_input_begin(&buttons) == NB_OK && np_a4_panel_ready() && !loader_live);
    press_up(buttons);

    struct nb_storage loan{};
    assert(nb_lend_build(&panel, &loan) == NB_OK && loan.data == panel.frame);
    nb_return_build(&panel);
    assert(!loader_live && "build storage started touch");
    const auto before = fake_time_us();
    uint8_t clock[16]{};
    assert(nb_clock_read(clock, sizeof(clock)) == NB_OK && clock[4] == 0x29);
    // The fake PCF8563 burst takes 235 us. A lease wait adds at least one tick.
    assert(!loader_live && fake_time_us() == before + 235 && "RTC waited for touch");

    nb_a4_controller_idle();
    nb_a4_set_vcom(&panel, nb_a4_sample_vcom(&panel));
    uint32_t accepted = 0;
    if (gray) {
        assert(nb_gray_base(&panel, 2, 0, 0, 0, &accepted) == NB_OK && accepted);
        assert(nb_gray_copy(&panel, 0, nullptr, 0) == NB_OK);
        assert(nb_gray_copy(&panel, 1, nullptr, 0) == NB_OK);
        assert(!loader_live && "gray staging started touch");
        assert(nb_gray_display(&panel, 1) == NB_OK);
    } else {
        assert(nb_gray_base(&panel, 2, 1, 0, 0, &accepted) == NB_OK && !accepted);
        assert(nb_gray_binary_focus(&panel, 1, 0, &accepted) == NB_OK && !accepted);
        assert(nb_gray_cleanup_frame(&panel) == NB_OK);
        assert(!loader_live && "rejected gray path started touch");
        assert(nb_update(&panel, 0, 0) == NB_OK);
    }
    assert(panel.paints == 1);
    TouchPoint point{};
    assert(poll_touch(point) == (gray ? Contact::Lift : Contact::Invalid));
    press_up(buttons);
    assert(nb_update(&panel, 2, 0) == NB_OK && panel.paints == 2);
    assert(loader_live == !gray);
    finish_touch();
    assert(!loader_live && poll_touch(point) == Contact::Lift);
    press_up(buttons);
}

void restart_wake(bool paint) {
    Display panel;
    Buttons buttons;
    assert(begin_display(panel));
    assert(nb_input_begin(&buttons) == NB_OK);
    if (paint) assert(nb_update(&panel, 0, 0) == NB_OK && loader_live);
    nb_restart();
    if (!paint) start_touch();  // Shutdown must have disarmed the pending upload.
    assert(restarted && panel.asleep && !loader_live);
}
