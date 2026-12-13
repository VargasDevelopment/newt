// SPDX-License-Identifier: MIT
#include "a4_buttons.h"
#include "a4_display.h"
#include "a4_panel.h"
#include "a4_peripherals.h"
#include "a4_wake_trace.h"
#include "frame_check.h"
#include <initializer_list>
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

// Board and button entry points without the unrelated SD and ESP dependencies.
#include "wake.inc"

TaskHandle_t xTaskCreateStatic(TaskFunction_t, const char*, unsigned, void*, unsigned,
                              StackType_t*, StaticTask_t* storage) { return storage; }
void xTaskNotifyGive(TaskHandle_t) { assert(display_mutex->held); }
unsigned ulTaskNotifyTake(int, TickType_t) { assert(false); }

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

void reading_wake(bool gray) {
    Display panel;
    Buttons buttons;
    struct nb_probe probe{};
    assert(nb_acquire_panel(&panel, &probe) == NB_OK);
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
