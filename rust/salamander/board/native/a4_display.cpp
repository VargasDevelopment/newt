// SPDX-License-Identifier: MIT
#include "a4_display.h"

#include <cstddef>
#include <FreeInkDisplay.h>
#include "a4_peripherals.h"
#include "frame_check.h"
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
bool pending;
StaticTask_t idle_task_storage;
constexpr std::size_t IdleStackBytes = 3072;
static_assert(sizeof(StackType_t) == 1);
StackType_t idle_stack[IdleStackBytes / sizeof(StackType_t)];

int32_t checked_frame(freeink::FreeInkDisplay& display, struct nb_frame& out) {
    const struct nb_frame frame{display.getFrameBuffer(), display.getBufferSize(),
        display.getDisplayWidth(), display.getDisplayHeight(), display.getDisplayWidthBytes()};
    const auto status = nb_check_frame(&frame);
    if (status == NB_OK) out = frame;
    return status;
}

void idle_loop(void* argument) {
    // The initially empty semaphore is the ready barrier. Publish either a
    // usable panel or failure before letting *any* display client through.
    ulTaskNotifyTake(pdTRUE, portMAX_DELAY);
    auto& display = *static_cast<freeink::FreeInkDisplay*>(argument);
#if NEWT_A4_WAKE_TRACE
    display.setBusyWaitHooks(wake_trace::busy_begin, wake_trace::busy_end);
#endif
    wake_trace::mark(wake_trace::Event::PanelBegin);
    display.begin();
    struct nb_frame frame{};
    if (checked_frame(display, frame) == NB_OK && display.displayCommitted()) {
        panel = &display;
        wake_trace::mark(wake_trace::Event::PanelReady);
    }
    xSemaphoreGive(lock);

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

// Only the UI can start the worker. It cannot service idle until the
// notification has been consumed and the first paint has scheduled it.
void start_display() {
    if (pending) {
        pending = false;
        xTaskNotifyGive(idle_task);
    }
}

DisplayLock::DisplayLock() {
    // Update, failed HSPI setup and early diagnostics skip the mount trigger.
    start_display();
    if (lock) xSemaphoreTake(lock, portMAX_DELAY);
}
DisplayLock::~DisplayLock() { if (lock) xSemaphoreGive(lock); }
bool DisplayLock::owns(const void* display) const { return panel && panel == display; }

int32_t DisplayLock::frame(void* display, struct nb_frame& out) const {
    return owns(display) ? checked_frame(*panel, out) : NB_IO;
}

bool begin_display(freeink::FreeInkDisplay& display) {
    lock = xSemaphoreCreateBinaryStatic(&lock_storage);
    if (!lock) return false;
    const BaseType_t other_core = xPortGetCoreID() == 0 ? 1 : 0;
    idle_task = xTaskCreateStaticPinnedToCore(idle_loop, "newt_epd_idle", IdleStackBytes,
                                              &display, 2, idle_stack, &idle_task_storage, other_core);
    if (!idle_task) {
        lock = nullptr;
        return false;
    }
    pending = true;
    return true;
}

void schedule_idle() { xTaskNotifyGive(idle_task); }

void service_idle() {
    DisplayLock guard;
    if (panel) panel->controllerIdle();
}

bool sleep_display() {
    // A restart mid-transfer could leave a slave holding SDA for the next boot.
    discard_boot_clock();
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
