// SPDX-License-Identifier: MIT
// GPIO recorder for the actual Salamander profile and SDK rail operations.
#include <cassert>
#include <cstdint>
#include <cstdio>
#include <array>
enum { LOW, HIGH, OUTPUT };
using gpio_num_t=int;
using esp_err_t=int;
constexpr int ESP_OK=0,ESP_ERR_NOT_FOUND=1;
struct Gpio { int level=-1; bool held=false; };
std::array<Gpio, 48> gpio;
void pinMode(int, int) {}
void digitalWrite(int pin, int level) {
    assert(!gpio[pin].held);
    gpio[pin].level=level;
}
void gpio_hold_dis(int pin) { gpio[pin].held=false; }
void gpio_hold_en(int pin) { gpio[pin].held=true; }
void delay(int) {}
namespace BoardConfig {
constexpr int PIN_UNASSIGNED=-1;
struct Profile {
    struct { int8_t powerEnable=6,rst=13; } display;
    struct { int8_t powerEnable=-1,cs=47; bool powerActiveHigh=true; } sd;
    struct { int8_t powerEnable=-1; bool powerEnableActiveHigh=true; } touch;
    struct { int8_t enable=-1; bool enableActiveHigh=true; } mic;
} ACTIVE;
}

#include "a4_rail_program.inc"

int main() {
    for (const bool cw2015 : {false,true}) {
        gpio={}; BoardConfig::ACTIVE={};
        gpio[6].held=true; gpio[6].level=cw2015 ? HIGH : LOW;
        select_gpio6(cw2015 ? ESP_OK : ESP_ERR_NOT_FOUND);
        BoardConfig::releaseSdRail();
        beginDisplay();
        assert(!gpio[6].held && gpio[47].level==HIGH);
        assert(gpio[6].level==(cw2015 ? LOW : HIGH) && "GPIO6 live SD/display polarity");
        powerDownRailsForSleep();
        assert(gpio[6].held && gpio[6].level==(cw2015 ? HIGH : LOW) && "GPIO6 sleep polarity");
        assert(gpio[13].held && gpio[13].level==(cw2015 ? HIGH : LOW) && "sleep RESET rail tracking");
    }
    std::puts("PASS A4 GPIO6 release, initial display, SD and held sleep levels on both CW2015 variants");
}
