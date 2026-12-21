// SPDX-License-Identifier: MIT
#pragma once

#include "a4_i2c.h"

enum class A4PanelKind : uint8_t { Cancel = 1, Down, Up, HomeTap, HomeHold };

// Private scalar ABI shared with input/a4_panel.rs.
struct A4PanelEvent {
    uint32_t at_ms;
    uint32_t generation;
    uint16_t x;
    uint16_t y;
    uint8_t orientation;
    A4PanelKind kind;
};
static_assert(sizeof(A4PanelEvent) == 16);

extern "C" {
// Call once on the boot task before launching either endpoint.
esp_err_t np_a4_panel_begin();
uint8_t np_a4_panel_ready();
// Sole producer. Never call from an ISR.
void np_a4_panel_poll(uint32_t now);
// Sole consumer.
void np_a4_panel_publish(uint32_t generation, uint8_t orientation,
                         uint32_t preserved_generation, uint8_t has_preserved,
                         uint32_t armed_generation, uint32_t armed_from_ms,
                         uint8_t armed_orientation, uint8_t has_armed);
uint8_t np_a4_panel_pending();
uint8_t np_a4_panel_receive(A4PanelEvent* event);
}
