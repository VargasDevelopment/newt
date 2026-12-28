// SPDX-License-Identifier: MIT
#include "a4_peripherals.h"
#include "a4_panel.h"
#include "a4_wake_trace.h"

#include <freertos/FreeRTOS.h>
#include <freertos/queue.h>
#include <algorithm>
#include <cstdlib>

namespace {
using salamander::a4::Contact;
using salamander::a4::TouchPoint;

using Kind = A4PanelKind;
using Event = A4PanelEvent;
namespace wake_trace = salamander::a4::wake_trace;
struct PublishedFrame {
    uint32_t generation;
    uint32_t preserved_generation;
    uint32_t armed_generation;
    uint32_t armed_from_ms;
    uint8_t orientation;
    uint8_t has_preserved;
    uint8_t armed_orientation;
    uint8_t has_armed;
};

struct Frame {
    uint32_t generation;
    uint32_t preserved_generation;
    uint8_t orientation;
    uint8_t has_preserved;
};

bool reached(uint32_t now, uint32_t from_ms) {
    return (now - from_ms) < 0x80000000u;
}

Frame resolve_epoch(const PublishedFrame& published, uint32_t now) {
    if (published.has_armed && reached(now, published.armed_from_ms)) {
        const uint8_t keep = published.has_preserved &&
                             published.preserved_generation == published.generation &&
                             published.armed_orientation == published.orientation;
        return {
            published.armed_generation,
            keep ? published.preserved_generation : 0u,
            published.armed_orientation,
            keep,
        };
    }
    return {
        published.generation,
        published.preserved_generation,
        published.orientation,
        published.has_preserved,
    };
}

bool same_epoch(Frame a, Frame b) {
    return a.generation == b.generation && a.orientation == b.orientation;
}

bool preserves(Frame newer, Frame older) {
    return newer.has_preserved && newer.orientation == older.orientation &&
           newer.preserved_generation == older.generation;
}

bool panel_continues(Frame active, Frame current) {
    return same_epoch(active, current) || preserves(current, active);
}

constexpr uint32_t SampleMs = 8;
constexpr uint32_t HomeHoldMs = 700;
constexpr size_t Capacity = 32;
// Room to finish this swipe (peak, endpoint, lift), five more contacts
// (down, peak, endpoint, lift each) and Home while the display blocks.
constexpr size_t MotionLimit = Capacity - (3 + 5 * 4 + 1);
StaticQueue_t queue_storage;
alignas(Event) uint8_t events[Capacity * sizeof(Event)];
QueueHandle_t queue;
portMUX_TYPE frame_lock = portMUX_INITIALIZER_UNLOCKED;
PublishedFrame frame;

Frame captured{};
Contact previous = Contact::Invalid;
TouchPoint start_point{}, last_point{}, farthest{};
bool coalescing;
uint32_t last_poll;
uint32_t down_at;
bool held;
bool missed_read;
bool polled;

Frame capture(uint32_t now) {
    portENTER_CRITICAL(&frame_lock);
    const auto result = frame;
    portEXIT_CRITICAL(&frame_lock);
    return resolve_epoch(result, now);
}

void send(Kind kind, uint32_t now, TouchPoint point = {}) {
    Event event{now, captured.generation, point.x, point.y, captured.orientation, kind};
    if (xQueueSend(queue, &event, 0) == pdPASS) return;

    // Dropping one edge could turn a later lift into a tap. Discard the
    // backlog and wait for a clean lift before starting another contact.
    xQueueReset(queue);
    event.kind = Kind::Cancel;
    xQueueSend(queue, &event, 0);
    previous = Contact::Invalid;
}

bool different(TouchPoint a, TouchPoint b) {
    return a.x != b.x || a.y != b.y;
}

int travel(TouchPoint point) {
    return std::max(std::abs(point.x - start_point.x), std::abs(point.y - start_point.y));
}

// Keep both the excursion (no false tap on return) and endpoint.
void motion(TouchPoint point, uint32_t now, bool lift) {
    // Wake the Rust tracker once for a stationary finger, even without motion.
    const bool wake = !lift && !held && now - down_at >= 600;
    if (!wake && !coalescing && !different(point, last_point)) return;
    if (wake) held = true;
    if (!lift && uxQueueMessagesWaiting(queue) >= MotionLimit) {
        if (!coalescing || travel(point) > travel(farthest)) farthest = point;
        coalescing = true;
    } else {
        if (coalescing && different(farthest, point)) send(Kind::Down, now, farthest);
        if (previous != Contact::Invalid) send(Kind::Down, now, point);
        coalescing = false;
    }
    last_point = point;
}

}  // namespace

// Call once on the boot task. Publish endpoints only after this succeeds.
extern "C" esp_err_t np_a4_panel_begin() {
    if (queue) return ESP_ERR_INVALID_STATE;
    const auto result = salamander::a4::begin_touch();
    if (result != ESP_OK) return result;
    queue = xQueueCreateStatic(Capacity, sizeof(Event), events, &queue_storage);
    return queue ? ESP_OK : ESP_ERR_NO_MEM;
}

extern "C" uint8_t np_a4_panel_ready() { return queue != nullptr; }

extern "C" void np_a4_panel_publish(uint32_t generation, uint8_t orientation,
                                    uint32_t preserved_generation, uint8_t has_preserved,
                                    uint32_t armed_generation, uint32_t armed_from_ms,
                                    uint8_t armed_orientation, uint8_t has_armed) {
    portENTER_CRITICAL(&frame_lock);
    frame = {generation, preserved_generation, armed_generation, armed_from_ms,
             orientation, has_preserved, armed_orientation, has_armed};
    portEXIT_CRITICAL(&frame_lock);
    wake_trace::mark(wake_trace::Event::TargetPublish, uint16_t(generation));
}

extern "C" uint8_t np_a4_panel_receive(Event* event) {
    return queue && event && xQueueReceive(queue, event, 0) == pdPASS;
}

extern "C" uint8_t np_a4_panel_pending() {
    return queue && uxQueueMessagesWaiting(queue) != 0;
}

// Call from the sole input producer, never from an ISR.
extern "C" void np_a4_panel_poll(uint32_t now) {
    if (!queue || (polled && now - last_poll < SampleMs)) return;
    polled = true;
    last_poll = now;

    const auto before = capture(now);
    TouchPoint point{};
    const auto current = salamander::a4::poll_touch(point);
    const auto after = capture(now);
    const bool contact_active = previous == Contact::Panel || previous == Contact::HomeKey;
    const bool stable = previous == Contact::Panel
        ? panel_continues(captured, before) && panel_continues(captured, after)
        : previous == Contact::HomeKey
            ? same_epoch(before, after) && same_epoch(captured, before)
            : same_epoch(before, after) || (current == Contact::Panel && preserves(after, before));
    // One missed bus slot need not split a contact. Corrupt reports, lost
    // continuity and a second miss still require a clean lift.
    if (stable && current == Contact::ReadError && !missed_read) {
        missed_read = true;
        return;
    }
    missed_read = false;
    // A pull can start or end beyond the glass. Only a zero count is a lift.
    if (stable && current == Contact::Filtered) return;
    if (!stable || current == Contact::Invalid || current == Contact::ReadError ||
        (contact_active && current != previous && current != Contact::Lift)) {
        if (previous == Contact::Panel) send(Kind::Cancel, now);
        previous = current == Contact::Lift ? Contact::Lift : Contact::Invalid;
        return;
    }
    if (!contact_active && current == Contact::Lift) {
        previous = Contact::Lift;
        return;
    }
    if (previous == Contact::Invalid) return;
    if (previous == Contact::Lift) {
        captured = before;
        down_at = now;
        held = false;
        if (current == Contact::HomeKey) wake_trace::mark(wake_trace::Event::TouchDown, 1);
    }

    const auto last = previous;
    previous = current;
    if (last == Contact::Panel) {
        const bool lift = current == Contact::Lift;
        motion(lift ? last_point : point, now, lift);
        if (lift && previous != Contact::Invalid) {
            send(Kind::Up, now);
            wake_trace::mark(wake_trace::Event::TouchUp);
        }
    } else if (current == Contact::Panel) {
        start_point = last_point = point;
        coalescing = false;
        send(Kind::Down, now, point);
        wake_trace::mark(wake_trace::Event::TouchDown);
    } else if (current == Contact::HomeKey && !held && now - down_at >= HomeHoldMs) {
        held = true;
        send(Kind::HomeHold, now);
    } else if (last == Contact::HomeKey && current == Contact::Lift && !held) {
        send(now - down_at >= HomeHoldMs ? Kind::HomeHold : Kind::HomeTap, now);
    }
}
