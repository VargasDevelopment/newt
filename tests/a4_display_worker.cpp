// SPDX-License-Identifier: MIT
#include "a4_display.h"
#include "a4_peripherals.h"

#include <FreeInkDisplay.h>
#include <freertos/semphr.h>
#include <freertos/task.h>

#include <cassert>
#include <cstdio>

namespace {
unsigned ms, notices, timed_waits, touch_joins;
bool held, restarted;
freeink::FreeInkDisplay* panel;
void (*worker)(void*);
struct EndWorker {};

void display_work(freeink::FreeInkDisplay& display) {
    // The work itself never calls the display idle service.
    salamander::a4::DisplayLock lock;
    display.paint(ms);
    salamander::a4::schedule_idle();
}
}

SemaphoreHandle_t xSemaphoreCreateBinaryStatic(StaticSemaphore_t* storage) { held = true; return storage; }
void xSemaphoreTake(SemaphoreHandle_t, TickType_t) { assert(!held); held = true; }
void xSemaphoreGive(SemaphoreHandle_t) { assert(held); held = false; }
TaskHandle_t xTaskCreateStaticPinnedToCore(void (*entry)(void*), const char*, unsigned, void* arg, unsigned,
                              StackType_t*, StaticTask_t* storage, int) {
    panel = static_cast<freeink::FreeInkDisplay*>(arg);
    worker = entry;
    return storage;
}
void xTaskNotifyGive(TaskHandle_t task) { assert(task && held); ++notices; }
unsigned ulTaskNotifyTake(int, TickType_t ticks) {
    if (ticks == portMAX_DELAY && !held && !ms && !notices) display_work(*panel);
    if (notices) {
        notices = 0;
        return 1;
    }
    if (ticks == portMAX_DELAY) throw EndWorker{};
    ++timed_waits;
    ms += ticks;
    if (timed_waits == 1) return 1;  // A fresh paint cancels the first deadline.
    return 0;
}

void freeink::FreeInkDisplay::controllerIdle() {
    assert(held && ms >= last_paint + 500);
    if (powered) {
        powered = false;
        ++parks;
    }
}

void freeink::FreeInkDisplay::deepSleep() {
    assert(held);
    powered = false;
    ++sleeps;
}

void salamander::a4::discard_boot_clock() {}
void salamander::a4::start_touch() {
    assert(false && "display lock started touch without a paint");
}
void salamander::a4::join_touch() {
    assert(!held && "touch joined under the panel lock");
    ++touch_joins;
}

void esp_restart() { restarted = true; }
void nb_restart();

int main() {
    freeink::FreeInkDisplay display;
    assert(salamander::a4::begin_display(display));
    salamander::a4::start_display();
    // Run the real task entry over fake RTOS waits while the UI is blocked.
    try { worker(panel); } catch (EndWorker&) {}
    assert(timed_waits == 2 && display.parks == 1 && !display.powered &&
           "blocking work left the booster on");
    display_work(display);
    nb_restart();
    assert(restarted && display.sleeps == 1 && !display.powered && "restart skipped display sleep");
    assert(touch_joins == 1 && "restart left the touch upload running");
    nb_restart();
    assert(display.sleeps == 1 && "restart sent duplicate sleep");
    std::puts("PASS Salamander A4 background idle service and restart join");
}
