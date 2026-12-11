// SPDX-License-Identifier: MIT
#pragma once
namespace BoardConfig {
struct Profile { struct { int power; bool powerActiveHigh; } input; };
constexpr Profile EEGO_A4{{8, true}};
}  // namespace BoardConfig
