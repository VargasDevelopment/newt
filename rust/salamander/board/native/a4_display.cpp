// SPDX-License-Identifier: MIT
#include "a4_display.h"

#include <cstddef>
#include <FreeInkDisplay.h>
#include "a4_peripherals.h"
#include "a4_wake_trace.h"
#include <freertos/FreeRTOS.h>
#include <freertos/semphr.h>
#include <freertos/task.h>
#if NEWT_A4_WAKE_TRACE
#include <Arduino.h>
#endif

namespace salamander::a4 {
namespace {

StaticSemaphore_t lock_storage;
SemaphoreHandle_t lock;
freeink::FreeInkDisplay* panel;
TaskHandle_t idle_task;
StaticTask_t idle_task_storage;
constexpr std::size_t IdleStackBytes = 3072;
static_assert(sizeof(StackType_t) == 1);
StackType_t idle_stack[IdleStackBytes / sizeof(StackType_t)];

void idle_loop(void*) {
    for (;;) {
        ulTaskNotifyTake(pdTRUE, portMAX_DELAY);
        // A later paint restarts the wait. Add 1 tick so FreeRTOS tick
        // rounding never wakes early before the driver's 500 ms threshold.
        while (ulTaskNotifyTake(pdTRUE, pdMS_TO_TICKS(500) + 1) != 0) {}
        service_idle();
#if NEWT_A4_WAKE_TRACE
        // A quiet panel follows the measured action, so serial output here
        // cannot delay it. Each line is one write, which HWCDC keeps whole.
        wake_trace::dump_settled([](const char* line, size_t length) {
            return Serial && Serial.write(line, length) == length;
        });
#endif
    }
}

}  // namespace

// Parser loans take this lock before Reading samples the RTC. Starting touch
// here would make that sample wait for the entire I2C upload.
DisplayLock::DisplayLock() { xSemaphoreTake(lock, portMAX_DELAY); }
DisplayLock::~DisplayLock() { xSemaphoreGive(lock); }

bool begin_display(freeink::FreeInkDisplay& display) {
    lock = xSemaphoreCreateMutexStatic(&lock_storage);
    idle_task = xTaskCreateStatic(idle_loop, "newt_epd_idle", IdleStackBytes,
                                  nullptr, 2, idle_stack, &idle_task_storage);
    if (!idle_task) return false;
    DisplayLock guard;
#if NEWT_A4_WAKE_TRACE
    display.setBusyWaitHooks(wake_trace::busy_begin, wake_trace::busy_end);
#endif
    wake_trace::mark(wake_trace::Event::PanelBegin);
    display.begin();
    wake_trace::mark(wake_trace::Event::PanelReady);
    panel = &display;
    return true;
}

void schedule_idle() { xTaskNotifyGive(idle_task); }

void service_idle() {
    DisplayLock guard;
    if (panel) panel->controllerIdle();
}

bool sleep_display() {
    // A restart mid-transfer could leave a slave holding SDA for the next boot.
    join_touch();
    if (!lock) return true;
    DisplayLock guard;
    if (!panel) return true;
    panel->deepSleep();
    const bool committed = panel->displayCommitted();
    panel = nullptr;
    return committed;
}

}  // namespace salamander::a4
