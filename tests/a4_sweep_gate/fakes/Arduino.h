// SPDX-License-Identifier: MIT
#pragma once
#include <cstdio>

struct FakeSerial {
    char line[128]{};
    template<typename... Args>
    void printf(const char* format, Args... args) {
        std::snprintf(line, sizeof(line), format, args...);
    }
};
inline FakeSerial Serial;
