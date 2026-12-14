// SPDX-License-Identifier: MIT
#include "a4_wake_trace.h"

#if NEWT_A4_WAKE_TRACE
#include "a4_display.h"
#include <atomic>
#include <esp_sleep.h>
#include <esp_system.h>
#include <esp_timer.h>
#include <freertos/FreeRTOS.h>
#include <freertos/task.h>

namespace salamander::a4::wake_trace {
namespace {

struct Record {
    uint32_t at_us;
    uint16_t event;
    uint16_t arg;
};
static_assert(sizeof(Record) == 8);

// Preallocated, never wrapped: a full ring drops later records and says so.
template <size_t Capacity>
struct Stream {
    const char* name;
    Record records[Capacity]{};
    std::atomic<size_t> count{0};
    std::atomic<TaskHandle_t> owner{nullptr};
    std::atomic<bool> overflow{false};
    std::atomic<bool> foreign{false};
    // Set before the freeze is published: a writer preempted past the frozen
    // check can still append, but never into the dump.
    size_t sealed = 0;

    bool owned_by(TaskHandle_t task) {
        TaskHandle_t claimed = nullptr;
        return owner.compare_exchange_strong(claimed, task) || claimed == task;
    }

    void append(Event event, uint16_t arg) {
        if (!owned_by(xTaskGetCurrentTaskHandle())) {
            foreign.store(true, std::memory_order_relaxed);
            return;
        }
        const auto n = count.load(std::memory_order_relaxed);
        if (n == Capacity) {
            overflow.store(true, std::memory_order_relaxed);
            return;
        }
        records[n] = {uint32_t(esp_timer_get_time()), uint16_t(event), arg};
        count.store(n + 1, std::memory_order_release);
    }

    void seal() { sealed = count.load(std::memory_order_acquire); }
};

// A restored-reader wake records about 60 UI events; each extra paint or
// open-route tag adds a few. 2.5 KiB in all, and only in the trace build.
Stream<256> ui{"ui"};
Stream<32> loader{"loader"};
Stream<32> input{"input"};
// The display worker owns these two timestamps. Only the UI merges them,
// after the ready barrier, preserving the existing on-wire ring and order.
Stream<2> panel{"panel"};

void merge_panel() {
    panel.seal();
    if (panel.overflow.load()) ui.overflow.store(true);
    if (panel.foreign.load()) ui.foreign.store(true);
    for (size_t i = 0; i < panel.sealed; ++i) {
        const auto n = ui.count.load();
        if (n == sizeof(ui.records) / sizeof(Record)) {
            ui.overflow.store(true);
            return;
        }
        size_t pos = n;
        while (pos && ui.records[pos - 1].at_us > panel.records[i].at_us) {
            ui.records[pos] = ui.records[pos - 1];
            --pos;
        }
        ui.records[pos] = panel.records[i];
        ui.count.store(n + 1);
    }
}

// UI-task state. The window closes once an accepted action has a committed
// paint and any paint role around that paint has ended, so the dump never
// ends inside a bracket.
struct Window {
    bool acted, answered, painting, role;

    bool note(Event event, uint16_t arg) {
        switch (event) {
        case Event::ActionAccepted: acted = true; break;
        case Event::ActionSettled: acted = false; break;
        case Event::PaintBegin: painting = true; break;
        case Event::PaintEnd: painting = false; answered = acted && arg; break;
        case Event::RoleBegin: role = true; break;
        case Event::RoleEnd: role = false; break;
        default: return false;
        }
        return answered && !role;
    }
} window;
std::atomic<bool> frozen{false};
// Idle passes from one whole copy of the dump to the next: about 5 s.
constexpr unsigned ReplayPasses = 10;
unsigned replay_wait;
bool loaned;

class Line {
public:
    explicit Line(const char* text) { add(text); }
    Line& add(const char* text) {
        while (*text && length < sizeof(bytes)) bytes[length++] = *text++;
        return *this;
    }
    Line& hex(uint32_t value, unsigned digits) {
        add(" ");
        while (digits-- && length < sizeof(bytes)) bytes[length++] = "0123456789abcdef"[(value >> (4 * digits)) & 15];
        return *this;
    }
    bool write(Writer out) {
        add("\n");
        return out(bytes, length);
    }

private:
    char bytes[48];
    size_t length = 0;
};

template <size_t Capacity>
bool dump(Writer out, Stream<Capacity>& stream) {
    const auto n = stream.sealed;
    if (!Line("wt ring ").add(stream.name).hex(n, 4).hex(Capacity, 4)
             .hex(stream.overflow.load(), 1).hex(stream.foreign.load(), 1).write(out)) return false;
    for (size_t i = 0; i < n; ++i) {
        const auto& record = stream.records[i];
        if (!Line("wt rec ").add(stream.name).hex(record.at_us, 8).hex(record.event, 4)
                 .hex(record.arg, 4).write(out)) return false;
    }
    return true;
}

}  // namespace

void begin() {
    mark(Event::Setup, uint16_t(esp_reset_reason() << 8 | esp_sleep_get_wakeup_cause()));
}

void mark(Event event, uint16_t arg) {
    if (frozen.load(std::memory_order_acquire)) return;
    if (event == Event::PanelBegin || event == Event::PanelReady) return panel.append(event, arg);
    switch (uint16_t(event) >> 4) {
    case 2: loader.append(event, arg); return;
    case 3: input.append(event, arg); return;
    default: break;
    }
    // A foreign writer only flags the ring; it must not touch UI state.
    if (!ui.owned_by(xTaskGetCurrentTaskHandle())) return ui.append(event, arg);
    // The loop settles every pass; only a settle that drops an unanswered
    // action (arg 0: no paint follows) is worth a record.
    if (event == Event::ActionSettled && (arg || !window.acted)) return;
    ui.append(event, arg);
    if (!window.note(event, arg)) return;
    merge_panel();
    ui.seal();
    loader.seal();
    input.seal();
    frozen.store(true, std::memory_order_release);
    schedule_idle();
}

// Loans run on the UI task only, so the flag needs no synchronization.
void first_loan() {
    if (loaned) return;
    loaned = true;
    mark(Event::Loan);
}

void buttons(uint8_t stable, uint8_t sample) {
    if (const uint8_t down = sample & ~stable) mark(Event::ButtonDown, down);
    if (const uint8_t up = stable & ~sample) mark(Event::ButtonUp, up);
}

void gsl_load_begin() {
    mark(Event::GslLoadBegin, ui.owner.load() != xTaskGetCurrentTaskHandle());
}

// The owner check comes first: only the UI task may read the window.
void busy_begin() {
    if (ui.owner.load() == xTaskGetCurrentTaskHandle() && window.painting) mark(Event::BusyBegin);
}

void busy_end() {
    if (ui.owner.load() == xTaskGetCurrentTaskHandle() && window.painting) mark(Event::BusyEnd);
}

void dump_settled(Writer out) {
    if (!frozen.load(std::memory_order_acquire)) return;
    // A failed copy is retried on the next pass and a whole one repeats every
    // ReplayPasses, so a host attached late or a transfer cut short still gets
    // a whole copy; the parser reads the last. The leading newline ends any
    // line a failed attempt left short.
    if (replay_wait) {
        --replay_wait;
    } else if (Line("\nwt begin 1").write(out) && dump(out, ui) && dump(out, loader) &&
               dump(out, input) && Line("wt end").write(out)) {
        replay_wait = ReplayPasses - 1;
    }
    schedule_idle();
}

}  // namespace salamander::a4::wake_trace

extern "C" void nb_a4_wake_mark(uint16_t event, uint16_t arg) {
    salamander::a4::wake_trace::mark(salamander::a4::wake_trace::Event(event), arg);
}
#endif
