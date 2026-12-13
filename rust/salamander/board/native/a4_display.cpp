// SPDX-License-Identifier: MIT
#include "a4_display.h"

#include <cstddef>
#include <FreeInkDisplay.h>
#include "a4_peripherals.h"
#include <freertos/FreeRTOS.h>
#include <freertos/semphr.h>
#include <freertos/task.h>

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
    }
}

}  // namespace

// Panel work never uses I2C, so the first frame after touch is armed is the
// stretch the firmware upload overlaps. Every frame takes this lock, so touch
// cannot stay armed past the first one.
DisplayLock::DisplayLock() {
    xSemaphoreTake(lock, portMAX_DELAY);
    start_touch();
}
DisplayLock::~DisplayLock() { xSemaphoreGive(lock); }

bool begin_display(freeink::FreeInkDisplay& display) {
    lock = xSemaphoreCreateMutexStatic(&lock_storage);
    idle_task = xTaskCreateStatic(idle_loop, "newt_epd_idle", IdleStackBytes,
                                  nullptr, 2, idle_stack, &idle_task_storage);
    if (!idle_task) return false;
    DisplayLock guard;
    display.begin();
    panel = &display;
    return true;
}

void schedule_idle() { xTaskNotifyGive(idle_task); }

void service_idle() {
    DisplayLock guard;
    if (panel) panel->controllerIdle();
}

bool sleep_display() {
    // Before the lock, so shutdown never starts the upload. A restart
    // mid-transfer could leave a slave holding SDA for the next boot.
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
