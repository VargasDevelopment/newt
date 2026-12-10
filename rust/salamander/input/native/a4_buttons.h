// SPDX-License-Identifier: MIT
#pragma once
#include "a4_input_compile_contract.h"

namespace salamander::a4 {
struct Buttons {
    void begin();
    void update();
    bool power() const { return stable & Power; }
    bool pressed(uint8_t button) const {
        return button >= 4 && button <= 6 && (edges & (1u << (button - 4)));
    }
    static bool physical_power();

private:
    static constexpr uint8_t Power = 4;
    uint8_t previous = 0;
    uint8_t stable = 0;
    uint8_t edges = 0;
    uint32_t changed_at = 0;
};
}
