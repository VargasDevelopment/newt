#include "FreeInkDisplay.h"
#include "lut/Uc8279X3Luts.h"
#include "salamander/board.h"
#include <algorithm>
#include <cstdio>
#include <cstring>
#include "driver/Uc8279Driver.h"
#include <vector>

extern "C" {
int32_t nb_gray_base(void* pointer, uint32_t mode, uint32_t binary, uint32_t refresh, uint32_t off, uint32_t* accepted);
int32_t nb_gray_copy(void* pointer, uint32_t plane, const uint8_t* bytes, size_t length);
int32_t nb_gray_display(void* pointer, uint32_t off);
int32_t nb_gray_cleanup_frame(void* pointer);
}

using freeink::FreeInkDisplay;
using freeink::GrayscaleMode;
using freeink::GrayscaleRegion;
using freeink::BinaryGrayRegion;
void require(bool okay, const char* message);
unsigned refreshes(const freeink::EpdBus& bus);

void salamanderDirectConditioning(bool uc8279) {
  FreeInkDisplay display(0, 0, 0, 0, 0, 0);
  display.setDisplayX3();
  display.begin();
  auto& bus = *freeink::EpdBus::recording;
  const auto size = display.getBufferSize();
  const auto direct = static_cast<uint32_t>(GrayscaleMode::Direct);
  std::vector<uint8_t> frame(size), lsb(size), msb(size);
  for (size_t i = 0; i < size; ++i) {
    frame[i] = static_cast<uint8_t>(i * 19 + i / 99);
    lsb[i] = static_cast<uint8_t>(i / 99);
    msb[i] = static_cast<uint8_t>(~lsb[i]);
  }
  const auto onWire = [&](const std::vector<uint8_t>& plane) {
    std::vector<uint8_t> bytes(size);
    for (unsigned y = 0; y < 528; ++y)
      std::copy_n(plane.data() + y * 99, 99, bytes.data() + (527 - y) * 99);
    return bytes;
  };
  auto paint = [&](FreeInkDisplay::RefreshMode mode, bool off = false) {
    std::copy(frame.begin(), frame.end(), display.getFrameBuffer());
    display.displayBuffer(mode, off);
  };
  auto base = [&](bool bound = false) {
    uint32_t accepted = 0;
    require(nb_gray_base(&display, direct, bound, 0, 0, &accepted) == NB_OK && accepted,
            "conditioner test accepts Direct base");
  };
  auto upload = [&](unsigned plane, const std::vector<uint8_t>& bytes) {
    return nb_gray_copy(&display, plane, bytes.data(), size);
  };
  auto finish = [&] {
    require(upload(0, lsb) == NB_OK && upload(1, msb) == NB_OK && nb_gray_display(&display, 1) == NB_OK,
            "complete Direct selectors are accepted");
  };
  auto fast = [&](bool off = false, bool async = false) {
    paint(FreeInkDisplay::FULL_REFRESH);
    paint(FreeInkDisplay::FULL_REFRESH);
    frame[17] ^= 0xff;
    bus.clear();
    if (async) {
      std::copy(frame.begin(), frame.end(), display.getFrameBuffer());
      display.triggerDisplay(FreeInkDisplay::FAST_REFRESH, off);
      delay(40);
      display.waitRefreshComplete();
    } else {
      paint(FreeInkDisplay::FAST_REFRESH, off);
    }
    if (uc8279) {
      const auto* du = freeink::kUc8279X3_BwDu[0] + 1;
      require(std::any_of(bus.writes.begin(), bus.writes.end(), [&](const auto& write) {
        return write.command == 0x20 && write.bytes == std::vector<uint8_t>(du, du + 42);
      }), "Fast really selected DU");
      const auto old = std::find_if(bus.writes.rbegin(), bus.writes.rend(),
                                    [](const auto& write) { return write.command == 0x10; });
      require(old != bus.writes.rend() && old->bytes == onWire(frame),
              "confirmed Fast synchronized the real OLD frame");
    }
  };
  fast();
  if (!uc8279) {
    bus.clear();
    base();
    finish();
    require(refreshes(bus) == 1, "UC8253 retains its single Direct activation after Fast");
    display.releaseBuffers();
    return;
  }

  const std::vector<uint8_t> fullPtl{0, 0, 3, 23, 0, 0, 2, 15, 1};
  auto checkGc = [&](bool pon) {
    std::vector<uint8_t> expected{0x91, 0x90, 0x10, 0x11, 0x13, 0x11, 0x50, 0x20, 0x21, 0x22, 0x23, 0x24};
    if (pon) expected.push_back(0x04);
    expected.insert(expected.end(), {0x12, 0x92});
    require(bus.writes.size() > expected.size() && refreshes(bus) == 1,
            "white GC runs before gray upload");
    for (size_t i = 0; i < expected.size(); ++i)
      require(bus.writes[i].command == expected[i], "balanced white GC precedes every LSB write");
    require(bus.writes[1].bytes == fullPtl && bus.writes[2].bytes == std::vector<uint8_t>(size, 0xff) &&
            bus.writes[4].bytes == std::vector<uint8_t>(size, 0xff) &&
            bus.writes[6].bytes == std::vector<uint8_t>{0xd7}, "white GC uses full PTL, two white planes and normal CDI");
    for (unsigned i = 0; i < 5; ++i) {
      const auto* row = freeink::kUc8279X3_BwGc[i] + 1;
      require(bus.writes[7 + i].bytes == std::vector<uint8_t>(row, row + 42), "conditioner loads stock GC");
    }
    require(std::strcmp(Serial.lastWait, " 8279_DIRECT_WHITE_GC_DRF") == 0,
            "completed white GC emits the bench BUSY label");
    return expected.size();
  };
  auto checkGray = [&](size_t start) {
    constexpr uint8_t commands[]{0x91,0x90,0x20,0x24,0x22,0x23,0x21,0x50,0x12,0x02,0x92};
    require(bus.writes.size() == start + std::size(commands), "Direct preserves the warm power sequence");
    for (size_t i = 0; i < std::size(commands); ++i)
      require(bus.writes[start+i].command == commands[i], "Direct retains XTH4 register order");
    require(bus.writes[start+1].bytes == fullPtl && bus.writes[start+7].bytes == std::vector<uint8_t>{0xd7},
            "Direct retains full PTL and normal CDI");
    for (unsigned i = 0; i < 5; ++i) {
      const auto* row = freeink::kUc8279X3_Xth4[i];
      require(bus.writes[start+2+i].bytes == std::vector<uint8_t>(row, row+49), "Direct retains stock XTH4 bytes");
    }
  };
  for (unsigned pass = 0; pass < 3; ++pass) {
    const bool strips = pass == 2;
    if (pass) fast(strips, pass == 1);
    bus.clear();
#if defined(FREEINK_EXPERIMENTAL_REGIONAL_GRAY) && FREEINK_EXPERIMENTAL_REGIONAL_GRAY
    require(!display.displayGrayscaleBase(GrayscaleMode::Direct, GrayscaleRegion{8,8,16,16}),
            "region binding rejects against a mono baseline");
    freeink::Uc8279Driver lowLevel;
    constexpr BinaryGrayRegion invalid[]{{1,0,8,1}};
    const freeink::BinaryGrayRegionPlan plan{invalid,1};
    require(!lowLevel.beginGrayscaleWithBinaryRegions(bus, display.getFrameBuffer(),
                GrayscaleMode::Direct, plan, freeink::RefreshMode::Full, false),
            "invalid plan rejects against a mono baseline");
    base(pass == 1);
#else
    base();
#endif
    require(bus.writes.empty(), "rejects and valid Direct bind leave OLD untouched");
    if (strips) {
      display.writeGrayscalePlaneStrip(FreeInkDisplay::GRAY_PLANE_LSB, lsb.data(), 0, 264);
      const auto first = checkGc(true);
      require(bus.writes[first+2].command == 0x10, "first validated LSB strip follows white GC");
      display.writeGrayscalePlaneStrip(FreeInkDisplay::GRAY_PLANE_LSB, lsb.data()+264*99, 264, 264);
      display.writeGrayscalePlaneStrip(FreeInkDisplay::GRAY_PLANE_MSB, msb.data(), 0, 528);
      require(refreshes(bus) == 1, "all strips share one conditioning decision");
    } else {
      require(upload(0, lsb) == NB_OK, "conditioned LSB succeeds");
      const auto first = checkGc(false);
      require(upload(1, msb) == NB_OK, "conditioned MSB succeeds");
      require(bus.writes[first+2].command == 0x10 && bus.writes[first+2].bytes == onWire(lsb) &&
              bus.writes[first+7].command == 0x13 && bus.writes[first+7].bytes == onWire(msb),
              "original full selectors follow the white GC unchanged");
    }
    const auto start = bus.writes.size();
    require(nb_gray_display(&display, 1) == NB_OK, "conditioned Direct commits");
    checkGray(start);
  }

  // A Fast request can select GC. Finish after the async BUSY pulse has ended.
  display.requestResync();
  std::copy(frame.begin(), frame.end(), display.getFrameBuffer());
  display.triggerDisplay(FreeInkDisplay::FAST_REFRESH);
  delay(40);
  display.waitRefreshComplete();
  bus.clear();
  base();
  finish();
  require(refreshes(bus) == 1, "actual resync GC bypasses the conditioner");

  fast();
  bus.clear();
  base();
  require(upload(0, lsb) == NB_OK, "white GC can complete before the second plane fails");
  checkGc(false);
  require(nb_gray_copy(&display, 1, msb.data(), size - 1) == NB_LENGTH &&
          nb_gray_display(&display, 1) == NB_IO && refreshes(bus) == 1,
          "failed MSB leaves only white GC and the facade rejects incomplete Direct");
  bus.clear();
  paint(FreeInkDisplay::FAST_REFRESH);
  require(refreshes(bus) == 1, "interrupted Direct recovers through the full B/W path");
  bus.clear();
  base(); finish();
  require(refreshes(bus) == 1, "recovered GC permits a Direct retry without conditioning");

  for (auto failure : {freeink::EpdBus::MissingLow, freeink::EpdBus::StuckLow}) {
    fast();
    bus.clear();
    base();
    bus.nextRefresh = failure;
    require(upload(0, lsb) == NB_IO, "ambiguous BUSY must reject conditioned LSB");
    const auto stopped = bus.writes.size();
    require(upload(1, msb) == NB_IO && nb_gray_display(&display, 1) == NB_IO &&
            bus.writes.size() == stopped && bus.writes.back().command == 0x12,
            "failed white GC issues no PTOUT, selectors or Direct activation");
    for (unsigned bound : {0u, 1u}) {
      uint32_t accepted = 1;
      require(nb_gray_base(&display, direct, bound, 0, 0, &accepted) == NB_OK && !accepted &&
              bus.writes.size() == stopped, "failed gray path declines a retry so the caller can repaint");
    }
    if (failure == freeink::EpdBus::StuckLow) {
      paint(FreeInkDisplay::FULL_REFRESH);
      require(!display.displayCommitted() && bus.writes.size() == stopped, "fallback cannot write while BUSY is low");
      delay(100000);
    }
    paint(FreeInkDisplay::FULL_REFRESH);
    require(display.displayCommitted(), "full fallback can recover once idle");
    bus.clear();
    base(); finish();
    require(refreshes(bus) == 1, "confirmed recovery GC bypasses the conditioner");
  }

  fast();
  bus.clear();
  base();
  require(upload(0, lsb) == NB_OK && upload(1, msb) == NB_OK, "XTH4 timeout test stages both planes");
  bus.nextRefresh = freeink::EpdBus::StuckLow;
  require(nb_gray_display(&display, 1) == NB_IO && refreshes(bus) == 2 &&
          bus.writes.back().command == 0x12, "an unconfirmed XTH4 cannot commit or issue POF and PTOUT");
  delay(100000);

  auto& driver = freeink::uc8279Driver();
  using OpticalState = freeink::Uc8279Driver::OpticalState;
  for (bool strip : {false, true}) {
    fast();
    require(driver._oldPlaneValid, "Fast certifies binary OLD before legacy upload");
    if (strip)
      display.writeGrayscalePlaneStrip(FreeInkDisplay::GRAY_PLANE_LSB, lsb.data(), 2, 3);
    else
      display.copyGrayscaleLsbBuffers(lsb.data());
    display.requestResync();
    require(!driver._oldPlaneValid, "legacy gray LSB invalidates binary OLD across resync");
    bus.clear();
    base(); finish();
    require(refreshes(bus) == 1, "Direct bypasses conditioning if selectors replaced OLD");
  }
  fast();
  require(nb_gray_cleanup_frame(&display) == NB_OK, "RAM-only cleanup succeeds");
  require(driver._opticalState == OpticalState::MonoDU, "RAM cleanup cannot certify optical GC");
  bus.clear();
  base(); finish();
  require(refreshes(bus) == 1, "synthetic OLD cannot qualify the conditioner");
  fast();
  display.deepSleep();
  display.begin();
  display.skipInitialResync();
  require(driver._opticalState == OpticalState::Unknown, "no-paint resume cannot certify optical GC");
  bus.clear();
  base(); finish();
  require(refreshes(bus) == 1, "sleep, reset and no-paint resume do not inherit MonoDU");
  display.releaseBuffers();
  std::puts("PASS: UC8279 conditions only confirmed full DU before Direct and rejects unconfirmed BUSY");
}

