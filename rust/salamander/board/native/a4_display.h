// SPDX-License-Identifier: MIT
#pragma once

namespace freeink { class FreeInkDisplay; }

namespace salamander::a4 {

// Serializes the UI's controller operations with the idle task. Framebuffer
// bytes stay with the UI; idle only touches the controller and its power state.
class DisplayLock {
public:
    DisplayLock();
    ~DisplayLock();
    DisplayLock(const DisplayLock&) = delete;
    DisplayLock& operator=(const DisplayLock&) = delete;
};

bool begin_display(freeink::FreeInkDisplay& display);
void schedule_idle();
void service_idle();
bool sleep_display();

}  // namespace salamander::a4
