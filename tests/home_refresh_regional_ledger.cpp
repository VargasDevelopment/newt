#include "FreeInkDisplay.h"
#include "driver/Uc8279Driver.h"
#include "lut/Uc8279X3Luts.h"
#include "salamander/board.h"
#include <algorithm>
#include <array>
#include <cstdio>
#include <vector>

extern "C" {
int32_t nb_gray_base(void*, uint32_t, uint32_t, uint32_t, uint32_t, uint32_t*);
int32_t nb_gray_copy(void*, uint32_t, const uint8_t*, size_t);
int32_t nb_gray_display(void*, uint32_t);
}

void require(bool, const char*);

namespace {
using freeink::EpdBus;
using freeink::FreeInkDisplay;

// Decode all seven-byte groups, excluding the command byte. Stock groups
// have no repeated drive phases. The DU bank's last group has a zero
// in its final byte but still contains phase bytes.
int signedFrames(const std::vector<uint8_t>& row) {
  require(row.size() == 42 || row.size() == 49, "DRF has a complete LUT row");
  int frames = 0;
  for (size_t group = 0; group < row.size(); group += 7) {
    const auto phases = row.begin() + group + 1;
    if (std::all_of(phases, phases + 4, [](uint8_t phase) { return phase == 0; })) continue;
    require(row[group] == 1 && row[group + 5] == 1 && row[group + 6] <= 1,
            "ledger uses stock single-repeat LUT groups");
    for (unsigned phase = 1; phase <= 4; ++phase) {
      const auto byte = row[group + phase];
      const unsigned rail = byte >> 6;
      require(rail < 3, "LUT phase selects a known rail");
      if (rail == 1) frames += byte & 0x3f;
      if (rail == 2) frames -= byte & 0x3f;
    }
  }
  return frames;
}

struct Ledger {
  // Follow four pixels in the first byte on the wire. They represent a
  // stationary black glyph, white background, and both cursor/text changes.
  std::array<int, 4> frames{};
  std::array<std::vector<uint8_t>, 5> rows;
  uint8_t old = 0, next = 0;
  unsigned gc = 0, du = 0, xth4 = 0, powerOff = 0;

  void clearCounts() { gc = du = xth4 = powerOff = 0; }

  void observe(const EpdBus& bus, size_t planeSize) {
    for (const auto& write : bus.writes) {
      const auto command = write.command;
      const auto& bytes = write.bytes;
      if (command == 0x10 || command == 0x13) {
        require(bytes.size() == planeSize, "ledger expects whole B/W and Direct planes");
        (command == 0x10 ? old : next) = bytes.front();
      } else if (command >= 0x20 && command <= 0x24) {
        rows[command - 0x20] = bytes;
      } else if (command == 0x02) {
        ++powerOff;
      } else if (command == 0x12) {
        const auto& vcom = rows[0];
        if (vcom == std::vector<uint8_t>(freeink::kUc8279X3_BwGc[0] + 1,
                                        freeink::kUc8279X3_BwGc[0] + 43)) ++gc;
        else if (vcom == std::vector<uint8_t>(freeink::kUc8279X3_BwDu[0] + 1,
                                             freeink::kUc8279X3_BwDu[0] + 43)) ++du;
        else {
          require(vcom == std::vector<uint8_t>(freeink::kUc8279X3_Xth4[0],
                                              freeink::kUc8279X3_Xth4[0] + 49),
                  "ledger recognizes the waveform bank used by DRF");
          ++xth4;
        }
        constexpr unsigned selectors[]{4, 2, 3, 1}; // BB, BW, WB, WW
        for (unsigned pixel = 0; pixel < frames.size(); ++pixel) {
          const auto bit = 0x80 >> pixel;
          const unsigned pair = ((old & bit) ? 2 : 0) + ((next & bit) ? 1 : 0);
          frames[pixel] += signedFrames(rows[selectors[pair]]) - signedFrames(vcom);
        }
      }
    }
  }
};

void checkLedger(const Ledger& ledger, const std::array<int, 4>& expected,
                 const char* message) {
  const auto& f = ledger.frames;
  std::printf("%s [%d, %d, %d, %d]\n", message, f[0], f[1], f[2], f[3]);
  require(f == expected, message);
}
} // namespace

void salamanderDcLedger() {
  FreeInkDisplay display(0, 0, 0, 0, 0, 0);
  display.setDisplayX3();
  display.begin();
  auto& bus = *EpdBus::recording;
  auto& driver = freeink::uc8279Driver();
  const auto size = display.getBufferSize();
  std::vector<uint8_t> lsb(size, 0x33), msb(size, 0x55);

  Ledger ledger;
  const auto paint = [&](uint8_t pixels, uint32_t mode) {
    bus.clear();
    ledger.clearCounts();
    std::fill_n(display.getFrameBuffer(), size, pixels);
    require(nb_update(&display, mode, 0) == NB_OK, "ledger B/W repaint commits");
    ledger.observe(bus, size);
  };
  const auto idle = [&] {
    const auto refresh = std::find_if(bus.writes.rbegin(), bus.writes.rend(),
                                      [](const auto& write) { return write.command == 0x12; });
    const auto off = std::find_if(bus.writes.rbegin(), bus.writes.rend(),
                                  [](const auto& write) { return write.command == 0x02; });
    require(ledger.powerOff == 1 && off < refresh && !driver._isScreenOn,
            "published B/W refresh powers off at idle");
  };
  const auto home = [&](bool afterFast) {
    bus.clear();
    ledger.clearCounts();
    uint32_t accepted = 0;
    require(nb_gray_base(&display, static_cast<uint32_t>(freeink::GrayscaleMode::Direct),
                        0, 0, 0, &accepted) == NB_OK && accepted &&
            nb_gray_copy(&display, 0, lsb.data(), size) == NB_OK &&
            nb_gray_copy(&display, 1, msb.data(), size) == NB_OK &&
            nb_gray_display(&display, 1) == NB_OK, "ledger Direct Home commits");
    ledger.observe(bus, size);
    require(ledger.gc == unsigned(afterFast) && ledger.du == 0 && ledger.xth4 == 1 &&
            ledger.powerOff == 1 && !driver._isScreenOn, "Direct finishes powered off after XTH4");
  };

  paint(0x5f, 0);
  checkLedger(ledger, {0, 0, 0, 0}, "cold B/W GC balances an unknown old plane");
  idle();
  home(false);
  for (unsigned trip = 0; trip < 6; ++trip) {
    paint(0x5f, 0);
    checkLedger(ledger, {0, 0, 0, 0}, "B/W over Direct is DC-neutral");
    require(ledger.gc == 1 && ledger.du == 0, "B/W over Direct uses one GC");
    idle();
    home(false);
  }
  checkLedger(ledger, {0, 0, 0, 0}, "Case 1: six straight settings bounces");

  ledger.frames = {};
  for (unsigned trip = 0; trip < 6; ++trip) {
    paint(0x5f, 0);
    idle();
    paint(0x6f, 2);
    require(ledger.du == 1 && ledger.gc == 0, "cursor moves use DU");
    idle();
    home(true);
    require(ledger.frames[0] == 0, "cursor moves do not accumulate DC on stationary black");
  }
  checkLedger(ledger, {0, -6, -156, 156}, "Case 2: six settings bounces with cursor move");

  ledger.frames = {};
  paint(0x5f, 0);
  idle();
  for (unsigned turn = 0; turn < 5; ++turn) {
    paint(turn % 2 == 0 ? 0x6f : 0x5f, 2);
    require(ledger.du == 1 && ledger.gc == 0, "page turns use DU");
    idle();
  }
  home(true);
  checkLedger(ledger, {0, -5, -26, 26}, "Case 3: running header and five page turns");
  display.releaseBuffers();
}

void salamanderUc8253PowerPolicy() {
  FreeInkDisplay display(0, 0, 0, 0, 0, 0);
  display.setDisplayX3();
  display.begin();
  auto& bus = *EpdBus::recording;
  const auto hasPowerOff = [&] {
    return std::any_of(bus.writes.begin(), bus.writes.end(),
                       [](const auto& write) { return write.command == 0x02; });
  };
  bus.clear();
  require(nb_update(&display, 0, 0) == NB_OK, "UC8253 B/W update commits");
  require(!hasPowerOff(), "UC8253 preserves caller turn_off=0");
  bus.clear();
  require(nb_update(&display, 0, 1) == NB_OK, "UC8253 B/W update with turn_off=1 commits");
  require(hasPowerOff(), "UC8253 honors caller turn_off=1");
  display.releaseBuffers();
}
