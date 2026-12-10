// SPDX-License-Identifier: MIT
#pragma once
#include <stdint.h>

enum { NB_POWER_HELD, NB_POWER_RELEASED, NB_POWER_PRESSING, NB_POWER_CAPTURED };
enum { NB_POWER_DEBOUNCE_US = 5000 };

static inline __attribute__((always_inline)) void nb_sample_power_edge(
    volatile uint32_t state[2], uint32_t pressed, uint32_t now
) {
    const uint32_t before = state[0];
    if (before == NB_POWER_CAPTURED) return;
    const uint32_t elapsed = now - state[1];
    // Both the release and the next press must pass the SDK's 5 ms debounce.
    if (before == NB_POWER_PRESSING && elapsed > NB_POWER_DEBOUNCE_US) {
        state[0] = NB_POWER_CAPTURED;
        return;
    }
    if (!pressed) {
        if (before != NB_POWER_RELEASED) {
            state[1] = now;
            state[0] = NB_POWER_RELEASED;
        }
    } else if (before == NB_POWER_RELEASED) {
        state[1] = now;
        state[0] = elapsed > NB_POWER_DEBOUNCE_US ? NB_POWER_PRESSING : NB_POWER_HELD;
    }
}
