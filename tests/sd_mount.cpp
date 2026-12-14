// SPDX-License-Identifier: MIT
// Run board.cpp's two mount entry points against an SDK with no writable card.
#include "../rust/salamander/board/native/board.h"
#include "../rust/salamander/board/native/a4_wake_trace.h"
#include "../rust/salamander/board/native/sd_shared_bus.h"
#include "../rust/salamander/native_io/native/sd_card_paths.h"
#include <cassert>
#include <cstring>
#include <initializer_list>

namespace wake_trace = salamander::a4::wake_trace;
namespace salamander::a4 { void start_display() {} }
namespace BoardConfig {
enum class Board { XteinkX3, XteinkX3Uc8279, EegoA4 };
constexpr struct {
    Board board;
    struct { int cs, sclk, mosi; } display;
    struct { int cs, sclk, miso, mosi; uint32_t spiHz; int powerEnable; } sd;
} ACTIVE{FREEINK_DEVICE_EEGO_A4 ? Board::EegoA4 : Board::XteinkX3, {1, 2, 3}, {4, 2, 5, 3, 0, -1}};
void releaseSdRail() {}
}
enum { HSPI, OUTPUT, HIGH };
void pinMode(int, int) {}
void digitalWrite(int, int) {}
void delay(int) {}
struct SPIClass {
    explicit SPIClass(int = 0) {}
    bool begin(int, int, int, int) { return true; }
    void end() {}
} SPI;
struct {
    bool mounted;
    unsigned calls;
    bool begin(int cs, SPIClass&, uint32_t, const char* path, int slots, bool format) {
        assert(cs == 4 && !std::strcmp(path, "/newt-sd") && slots == 3 && !format);
        ++calls;
        return mounted;
    }
    void end() {}
} SD;

unsigned folders;
int mkdir(const char*, int) { ++folders; return -1; }
#include "mount.inc"

int main() {
    for (auto mount : {nb_mount_sd, nb_mount_add_books_sd}) {
        for (bool mounted : {false, true}) {
            SD = {mounted, 0};
            assert(mount() == (mounted ? NB_OK : NB_IO));
            assert(SD.calls == 1);
            assert(folders == 0 && "mount attempted mkdir");
        }
    }
}
