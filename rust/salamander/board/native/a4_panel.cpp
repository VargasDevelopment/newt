// SPDX-License-Identifier: MIT
#include "a4_peripherals.h"
#include "a4_panel.h"

#include <freertos/FreeRTOS.h>
#include <freertos/queue.h>

namespace {
using salamander::a4::Contact;

using Kind = A4PanelKind;
using Event = A4PanelEvent;
struct Frame {
    uint32_t generation;
    uint8_t orientation;
};

bool same_frame(Frame a, Frame b) {
    return a.generation == b.generation && a.orientation == b.orientation;
}

constexpr uint32_t SampleMs = 8;
constexpr uint32_t HomeHoldMs = 700;
constexpr size_t Capacity = 16;
StaticQueue_t queue_storage;
alignas(Event) uint8_t events[Capacity * sizeof(Event)];
QueueHandle_t queue;
portMUX_TYPE frame_lock = portMUX_INITIALIZER_UNLOCKED;
Frame frame;

Frame captured{};
Contact previous = Contact::Invalid;
salamander::a4::TouchPoint last_point{};
uint32_t last_poll;
uint32_t down_at;
bool held;
bool polled;

Frame capture() {
    portENTER_CRITICAL(&frame_lock);
    const auto result = frame;
    portEXIT_CRITICAL(&frame_lock);
    return result;
}

void send(Kind kind, uint32_t now, salamander::a4::TouchPoint point = {}) {
    Event event{now, captured.generation, point.x, point.y, captured.orientation, kind};
    if (xQueueSend(queue, &event, 0) == pdPASS) return;

    // Dropping one edge could turn a later lift into a tap. Discard the
    // backlog and wait for a clean lift before starting another contact.
    xQueueReset(queue);
    event.kind = Kind::Cancel;
    xQueueSend(queue, &event, 0);
    previous = Contact::Invalid;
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

extern "C" void np_a4_panel_publish(uint32_t generation, uint8_t orientation) {
    portENTER_CRITICAL(&frame_lock);
    frame = {generation, orientation};
    portEXIT_CRITICAL(&frame_lock);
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

    const auto before = capture();
    salamander::a4::TouchPoint point{};
    const auto current = salamander::a4::poll_touch(point);
    const auto after = capture();
    const bool contact_active = previous == Contact::Panel || previous == Contact::HomeKey;
    const bool switched_contact = contact_active && current != previous && current != Contact::Lift;
    if (current == Contact::Invalid || !same_frame(before, after) || switched_contact ||
        (contact_active && !same_frame(captured, before))) {
        if (previous == Contact::Panel) send(Kind::Cancel, now);
        previous = Contact::Invalid;
        return;
    }
    if (current == Contact::Lift && (previous == Contact::Invalid || previous == Contact::Lift)) {
        captured = before;
        previous = Contact::Lift;
        return;
    }
    if (previous == Contact::Invalid || (previous == Contact::Lift && !same_frame(captured, before))) {
        previous = Contact::Invalid;
        return;
    }
    if (previous == Contact::Lift) {
        down_at = now;
        held = false;
    }

    const auto last = previous;
    previous = current;
    if (current == Contact::Panel) {
        if (last != Contact::Panel || point.x != last_point.x || point.y != last_point.y) {
            last_point = point;
            send(Kind::Down, now, point);
        }
    } else if (last == Contact::Panel) {
        send(Kind::Up, now);
    } else if (current == Contact::HomeKey && !held && now - down_at >= HomeHoldMs) {
        held = true;
        send(Kind::HomeHold, now);
    } else if (last == Contact::HomeKey && current == Contact::Lift && !held) {
        send(now - down_at >= HomeHoldMs ? Kind::HomeHold : Kind::HomeTap, now);
    }
}
