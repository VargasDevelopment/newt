// SPDX-License-Identifier: MIT
#pragma once

#include "board.h"

namespace freeink { class FreeInkDisplay; }

namespace salamander::a4 {

// Joins initialization and serializes controller operations with idle.
// After begin, only the UI touches framebuffer bytes.
class DisplayLock {
public:
    DisplayLock();
    ~DisplayLock();
    bool owns(const void* display) const;
    int32_t frame(void* display, struct nb_frame& out) const;
    DisplayLock(const DisplayLock&) = delete;
    DisplayLock& operator=(const DisplayLock&) = delete;
};

bool begin_display(freeink::FreeInkDisplay& display);
// Start once after HSPI setup, or on the first display lock without a card.
void start_display();
void schedule_idle();
void service_idle();
bool sleep_display();

}  // namespace salamander::a4
