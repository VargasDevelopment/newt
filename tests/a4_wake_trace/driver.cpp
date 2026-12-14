// SPDX-License-Identifier: MIT
// Scripted A4 wakes through the real trace rings, dumped to stdout for
// tests/a4_wake_trace_test.py. Fake tasks and a fake microsecond clock stand
// in for FreeRTOS and esp_timer.
#include "a4_wake_trace.h"
#include "a4_display.h"

#include <cstdint>
#include <cstdio>
#include <cstring>
#include <initializer_list>
#include <utility>
#include <esp_timer.h>
#include <freertos/task.h>

using namespace salamander::a4::wake_trace;

namespace {
int ui_task, loader_task, input_task, idle_task;
TaskHandle_t current = &ui_task;
int64_t now;
int idle_notifications;
int writes_left = -1;  // Lines the serial port accepts before it drops; -1 is unlimited.

// A dropping port still sends part of the line it fails.
bool serial(const char* line, size_t length) {
    if (writes_left == 0) {
        std::fwrite(line, 1, length / 2, stdout);
        return false;
    }
    if (writes_left > 0) --writes_left;
    return std::fwrite(line, 1, length, stdout) == length;
}

void at(int64_t us, TaskHandle_t task = &ui_task) {
    now = us;
    current = task;
}

// One panel refresh: each wait is {begin, end} in µs. The SDK calls the BUSY
// hooks from the painting task.
void paint(uint16_t kind, int64_t begin, std::initializer_list<std::pair<int64_t, int64_t>> waits, int64_t end,
           bool committed = true) {
    at(begin);
    Paint bracket{kind};
    for (const auto& [from, to] : waits) {
        at(from);
        busy_begin();
        at(to);
        busy_end();
    }
    at(end);
    bracket.done(committed);
}

// A UI-task BUSY wait outside any paint, as VCOM sampling or a direct
// controller idle makes. It is not part of an attributed paint.
void unpainted_wait(int64_t from, int64_t to) {
    at(from);
    busy_begin();
    at(to);
    busy_end();
}

void boot(uint16_t destination = 1, int64_t mount_end = 240'000, bool mount_retry = false) {
    at(100'000);
    begin();
    at(110'000);
    mark(Event::BoardBus, 1);
    at(120'000, &idle_task);
    mark(Event::PanelBegin);
    unpainted_wait(130'000, 170'000);
    at(180'000, &idle_task);
    mark(Event::PanelReady);
    at(115'000);
    mark(Event::MountBegin);
    at(mount_end);
    mark(Event::MountEnd, mount_retry ? 4 : 0);  // NB_IO or NB_OK
    if (mount_retry) {
        at(190'000);
        mark(Event::MountBegin);
        at(240'000);
        mark(Event::MountEnd);
    }
    at(241'000);
    mark(Event::ClockBegin);
    at(242'000);
    mark(Event::ClockEnd, 1);
    at(250'000);
    nb_a4_wake_mark(uint16_t(Event::Destination), destination);
}

// The idle task's power-off wait is outside the wake window.
void idle_power_off(int64_t from, int64_t to) {
    at(from, &idle_task);
    busy_begin();
    at(to, &idle_task);
    busy_end();
}

// The upload's own task records concurrently with the UI; each ring only
// needs its own clock order.
void gsl(int64_t start, int64_t ready) {
    at(start);
    mark(Event::GslStart);
    at(start + 100, &loader_task);
    gsl_load_begin();
    at(ready, &loader_task);
    mark(Event::GslLoadEnd, 1);
    at(start);
}

void stats_clock(int64_t begin, uint16_t lease_ticks, int64_t end) {
    at(begin);
    nb_a4_wake_mark(uint16_t(Event::StatsClockBegin), 0);
    mark(Event::ClockBegin);
    at(end - 1'000);
    mark(Event::ClockLeaseWait, lease_ticks);
    mark(Event::ClockEnd, 1);
    at(end);
    nb_a4_wake_mark(uint16_t(Event::StatsClockEnd), 0);
}

void role(int64_t us, uint16_t kind) {
    at(us);
    nb_a4_wake_mark(uint16_t(Event::RoleBegin), kind);
}

void role_end(int64_t us) {
    at(us);
    nb_a4_wake_mark(uint16_t(Event::RoleEnd), 0);
}

// A page turn: the action's page paint closes the window once its role ends.
void touch_and_act(int64_t down) {
    at(down, &input_task);
    mark(Event::TouchDown);
    at(down + 80'000, &input_task);
    mark(Event::TouchUp);
    at(down + 90'000);
    nb_a4_wake_mark(uint16_t(Event::ActionAccepted), 0x100);
    role(down + 95'000, 2);
    paint(1, down + 100'000, {{down + 140'000, down + 400'000}}, down + 410'000);
    at(down + 412'000);
    mark(Event::TargetPublish, 6);  // Inside the role: still recorded.
    role_end(down + 415'000);
    at(down + 500'000);
    mark(Event::TargetPublish, 7);  // After the freeze: never recorded.
}

// A cold Opening card (PON, DRF1, DRF2) before a cached warm page: the case a
// first-paint or first-BUSY parser misattributes.
void opening() {
    boot();
    at(255'000, &input_task);
    buttons(0, 4);  // The power button wake press is not fresh input.
    gsl(260'000, 900'000);
    role(261'000, 1 | 1 << 8);  // Working, SlowWork::Opening.
    paint(0, 262'000, {{290'000, 330'000}, {350'000, 700'000}, {720'000, 1'300'000}}, 1'310'000);
    role_end(1'311'000);
    idle_power_off(1'820'000, 1'860'000);
    at(1'900'000);
    // The anchor probe misses; the mapped segment then hits.
    nb_a4_wake_mark(uint16_t(Event::OpenRoute), 14);
    nb_a4_wake_mark(uint16_t(Event::CacheMiss), 1);
    nb_a4_wake_mark(uint16_t(Event::OpenRoute), 16);
    nb_a4_wake_mark(uint16_t(Event::OpenRoute), 15);
    at(1'950'000);
    first_loan();
    at(1'960'000);
    first_loan();  // Later loans are not the first.
    stats_clock(2'000'000, 42, 2'050'000);
    at(2'080'000);
    nb_a4_wake_mark(uint16_t(Event::Composed), 1);
    role(2'090'000, 2);
    paint(1, 2'100'000, {{2'140'000, 2'600'000}}, 2'610'000);
    role_end(2'611'000);
    at(2'620'000);
    mark(Event::TargetPublish, 3);
    touch_and_act(3'000'000);
}

// No Opening card: the page paint itself is cold and drives twice.
void cold_page() {
    boot(1, 150'000);
    gsl(260'000, 900'000);
    at(300'000);
    first_loan();
    // The loop settles every idle pass; with nothing to drop, none is recorded.
    for (int pass = 0; pass < 300; ++pass) nb_a4_wake_mark(uint16_t(Event::ActionSettled), 0);
    at(380'000);
    nb_a4_wake_mark(uint16_t(Event::Composed), 1);
    role(390'000, 2);
    paint(0, 400'000, {{430'000, 800'000}, {820'000, 1'400'000}}, 1'410'000);
    role_end(1'411'000);
    touch_and_act(2'000'000);
}

// Home paints gray: its target has no B/W drive. A failed mount is retried
// first; the action opens a book whose loan and Stats read are not the wake's.
void home_gray() {
    boot(0, 150'000, true);
    paint(GrayPaint, 300'000, {{330'000, 900'000}}, 910'000);
    at(1'500'000, &input_task);
    buttons(0, 1);
    at(1'510'000);
    nb_a4_wake_mark(uint16_t(Event::ActionAccepted), 1);
    first_loan();
    stats_clock(1'512'000, 0, 1'515'000);
    paint(GrayPaint, 1'520'000, {{1'550'000, 2'000'000}}, 2'010'000);
}

// A failed gray attempt is not the target, and the B/W fallback stays cold.
// The first action settles unanswered, so a later battery repaint is not its
// response. The second action's gray paint fails and its fallback closes.
void gray_fallback() {
    boot(0);
    paint(GrayPaint, 300'000, {}, 310'000, false);
    paint(0, 320'000, {{350'000, 700'000}, {720'000, 1'200'000}}, 1'210'000);
    at(1'500'000, &input_task);
    mark(Event::TouchDown, 1);  // The Home key.
    at(1'510'000);
    nb_a4_wake_mark(uint16_t(Event::ActionAccepted), 0x100);
    nb_a4_wake_mark(uint16_t(Event::ActionSettled), 0);
    paint(1, 1'600'000, {{1'630'000, 1'900'000}}, 1'910'000);
    at(2'000'000, &input_task);
    buttons(0, 2);
    at(2'010'000);
    nb_a4_wake_mark(uint16_t(Event::ActionAccepted), 2);
    paint(GrayPaint, 2'015'000, {}, 2'018'000, false);
    paint(1, 2'020'000, {{2'050'000, 2'300'000}}, 2'310'000);
}

// A resume picture, then the composed page's check. Only a covered one
// (check 1) stands; a stale or unmarked one is replaced by the page.
void picture(uint16_t check) {
    boot();
    role(290'000, 3);
    paint(0, 300'000, {{330'000, 700'000}, {720'000, 1'200'000}}, 1'210'000);
    role_end(1'211'000);
    at(1'400'000);
    nb_a4_wake_mark(uint16_t(Event::Composed), 1);
    nb_a4_wake_mark(uint16_t(Event::PictureCheck), check);
    if (check != 1) {
        role(1'450'000, 2);
        paint(1, 1'500'000, {{1'540'000, 1'800'000}}, 1'810'000);
        role_end(1'811'000);
    }
    touch_and_act(2'500'000);
}

// The resume picture shows, then the restore fails: the unavailable screen
// replaces it under the page role.
void unavailable() {
    boot();
    role(290'000, 3);
    paint(0, 300'000, {{330'000, 700'000}, {720'000, 1'200'000}}, 1'210'000);
    role_end(1'211'000);
    at(1'400'000);
    nb_a4_wake_mark(uint16_t(Event::Composed), 0);
    nb_a4_wake_mark(uint16_t(Event::PictureCheck), 2);
    role(1'450'000, 2);
    paint(1, 1'500'000, {{1'540'000, 1'800'000}}, 1'810'000);
    role_end(1'811'000);
    touch_and_act(2'500'000);
}

// A slow Books scan shows a Loading card before the shelf.
void books_loading() {
    boot(2);
    role(290'000, 1 | 4 << 8);  // Working, SlowWork::Loading.
    paint(0, 300'000, {{330'000, 700'000}, {720'000, 1'200'000}}, 1'210'000);
    role_end(1'211'000);
    paint(1, 1'500'000, {{1'540'000, 1'900'000}}, 1'910'000);
    // Two presses drained in one pass: the paint answers the batch.
    at(2'400'000, &input_task);
    buttons(0, 2);
    at(2'410'000);
    nb_a4_wake_mark(uint16_t(Event::ActionAccepted), 2);
    at(2'420'000);
    nb_a4_wake_mark(uint16_t(Event::ActionAccepted), 2);
    nb_a4_wake_mark(uint16_t(Event::ActionSettled), 1);  // A paint follows: not recorded.
    paint(1, 2'500'000, {{2'540'000, 2'900'000}}, 2'910'000);
}
}  // namespace

void salamander::a4::schedule_idle() { ++idle_notifications; }

int64_t esp_timer_get_time() { return now; }
TaskHandle_t xTaskGetCurrentTaskHandle() { return current; }

int main(int argc, char** argv) {
    const char* scenario = argc > 1 ? argv[1] : "";
    if (!std::strcmp(scenario, "opening")) {
        opening();
    } else if (!std::strcmp(scenario, "cold-page")) {
        cold_page();
    } else if (!std::strcmp(scenario, "home-gray")) {
        home_gray();
    } else if (!std::strcmp(scenario, "books-loading")) {
        books_loading();
    } else if (!std::strcmp(scenario, "gray-fallback")) {
        gray_fallback();
    } else if (!std::strcmp(scenario, "picture-stale")) {
        picture(2);
    } else if (!std::strcmp(scenario, "picture-unmarked")) {
        picture(0);
    } else if (!std::strcmp(scenario, "picture-kept")) {
        picture(1);
    } else if (!std::strcmp(scenario, "unavailable")) {
        unavailable();
    } else if (!std::strcmp(scenario, "panel-overflow") || !std::strcmp(scenario, "panel-foreign")) {
        boot();
        at(260'000, !std::strcmp(scenario, "panel-overflow") ? &idle_task : &ui_task);
        mark(Event::PanelBegin);
        touch_and_act(1'000'000);
    } else if (!std::strcmp(scenario, "overflow")) {
        boot();
        for (int i = 0; i < 300; ++i) mark(Event::TargetPublish, uint16_t(i));
        touch_and_act(1'000'000);
    } else if (!std::strcmp(scenario, "foreign")) {
        boot();
        at(260'000, &input_task);
        mark(Event::TargetPublish);
        touch_and_act(1'000'000);
    } else if (!std::strcmp(scenario, "unsettled")) {
        boot();  // No accepted action: nothing may print.
    } else if (!std::strcmp(scenario, "retry")) {
        cold_page();
        const int frozen = idle_notifications;  // The freeze wakes idle once.
        writes_left = 5;  // The host detaches partway through the first dump.
        current = &idle_task;
        dump_settled(serial);
        writes_left = -1;
        dump_settled(serial);  // The next pass writes a whole copy.
        std::fputs("wt pass 0\n", stdout);
        // Nine quiet passes, then the tenth repeats it; the test checks where.
        for (int pass = 1; pass <= 10; ++pass) {
            dump_settled(serial);
            std::printf("wt pass %d\n", pass);
        }
        // Every pass schedules the next one.
        return frozen == 1 && idle_notifications == 13 ? 0 : 3;
    } else {
        std::fprintf(stderr, "unknown scenario %s\n", scenario);
        return 2;
    }
    current = &idle_task;
    dump_settled(serial);
    return 0;
}
