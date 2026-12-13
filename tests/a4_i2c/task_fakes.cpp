// SPDX-License-Identifier: MIT
// Fake FreeRTOS tasks for the touch firmware loader.
#include <cassert>
#include <string>
#include <freertos/task.h>

#ifdef NEWT_PREVIEW_A4
// The preview runs one task at a time, so the loader runs inline.
BaseType_t xPortGetCoreID() { return 1; }
void vTaskDelay(TickType_t) { assert(!"the preview has no task to wait for"); }
void vTaskDelete(TaskHandle_t task) { assert(!task); }
BaseType_t xTaskCreatePinnedToCore(TaskFunction_t entry, const char*, uint32_t, void* argument, UBaseType_t,
                                   TaskHandle_t*, BaseType_t) {
    entry(argument);
    return pdPASS;
}
#else
#include <freertos/semphr.h>
#include <condition_variable>
#include <mutex>
#include <thread>
#include <utility>

// owner_test.cpp's clock.
void wait_ticks(TickType_t ticks);

extern SemaphoreHandle_t display_mutex;
bool loader_live;
// The next loader creation fails.
bool create_fails;

namespace {

// Fake tasks take turns on host threads, so the test picks each interleaving.
int ui_task, loader_task;
thread_local TaskHandle_t current = &ui_task;
std::mutex turn_lock;
std::condition_variable turn_changed;
TaskHandle_t turn = &ui_task;
std::thread loader;
bool loader_deleted;

void give_turn(TaskHandle_t next) {
    std::lock_guard<std::mutex> lock(turn_lock);
    turn = next;
    turn_changed.notify_all();
}

void await_turn() {
    std::unique_lock<std::mutex> lock(turn_lock);
    turn_changed.wait(lock, [] { return turn == current; });
}

void switch_to(TaskHandle_t next) {
    give_turn(next);
    await_turn();
}

// The UI gets its turn back when the loader yields or deletes itself.
void run_loader() {
    switch_to(&loader_task);
    if (!loader_live && loader.joinable()) loader.join();
}

}  // namespace

bool on_loader() { return current == &loader_task; }
void yield_to_ui() { switch_to(&ui_task); }

BaseType_t xPortGetCoreID() { return current == &ui_task ? 1 : 0; }

void vTaskDelay(TickType_t ticks) {
    assert(current == &ui_task && loader_live && "waited for a task that cannot run");
    wait_ticks(ticks);
    run_loader();
}

void vTaskDelete(TaskHandle_t task) {
    assert(!task && current == &loader_task);
    loader_live = false;
    loader_deleted = true;
    give_turn(&ui_task);
}

BaseType_t xTaskCreatePinnedToCore(TaskFunction_t entry, const char* name, uint32_t stack_bytes, void* argument,
                                   UBaseType_t priority, TaskHandle_t* created, BaseType_t core) {
    assert(std::string(name) == "newt_gsl" && stack_bytes == 4096 && priority == 1 && !created);
    assert(core == 0 && "loader shares the UI core");
    assert(!loader_live && "two touch loaders");
    assert((!display_mutex || display_mutex->held) && "paint started touch outside display lock");
    if (std::exchange(create_fails, false)) return 0;
    loader_live = true;
    loader_deleted = false;
    loader = std::thread([entry, argument] {
        current = &loader_task;
        await_turn();
        entry(argument);
        assert(loader_deleted && "loader returned without deleting itself");
    });
    return pdPASS;
}
#endif
