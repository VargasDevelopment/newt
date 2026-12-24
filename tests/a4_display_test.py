#!/usr/bin/env python3
"""Exercise the composed UC8279C driver over a clocked recording bus."""
from pathlib import Path
import hashlib
import shutil
import subprocess
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
from gate_tier import negative_controls
from host_common import COMPILER, SANITIZERS, fixture_build_root

def replace(source, old, new):
    assert source.count(old) == 1, old
    return source.replace(old, new)


def recording_bus(library, source):
    stub = (library / "test/host/pro_stubs/EpdBus.h").read_text()
    stub = stub.replace("#include <vector>", '#include <vector>\n#include "Arduino.h"')
    stub = replace(stub, "  void cmd(uint8_t c) { assert(!transaction); writes.push_back({c,{}}); }", """
  int fail = -1;
  bool stuck = false;
  bool powered = false;
  unsigned long asserted = 0, released = 0, measure_duration = 9400;
  uint8_t measure_value = 0x3a;
  unsigned reads = 0;
  void cmd(uint8_t c) {
    assert(!transaction);
    if (c == 0x04 || c == 0x12 || c == 0x02) {
      asserted = fakeMillis + 1;
      released = fakeMillis + (fail != c ? 8 : stuck ? 40000 : 0);
    }
    if (c == 0x04) {
      assert(!powered);
      powered = fakePowered = true;
    }
    if (c == 0x02) {
      assert(powered);
      powered = fakePowered = false;
    }
    if (c == 0x12) assert(powered && "DRF while parked");
    if (c == 0x07) assert(!powered && "DSLP while powered");
    if (c == 0x80) {
      asserted = fakeMillis + (measure_duration ? 2 : 60);
      released = fakeMillis + measure_duration;
    }
    writes.push_back({c,{}});
  }
  void readHalfDuplex(uint8_t command, uint8_t* result, uint16_t size) {
    assert(!isBusy() && command == 0x81 && size == 1 && "VV wire contract");
    cmd(command);
    ++reads;
    *result = measure_value;
  }""")
    stub = replace(stub, "bool isBusy() const { return false; }",
                   "bool isBusy() const { return fakeMillis >= asserted && fakeMillis < released; }")
    stub = stub.replace("++waits;", "++waits; if (isBusy()) fakeMillis = std::min(released, fakeMillis + 30001);")
    (source / "bus/EpdBus.h").write_text(stub)


def run(root):
    library_path = "libs/display/FreeInkDisplay"
    sdk = root / "sdk"
    sdk.mkdir()
    archive = root / "sdk.tar"
    subprocess.run(["git", "-C", ROOT / "vendor/freeink-sdk", "archive",
                    "-o", archive, "HEAD"], check=True)
    subprocess.run(["tar", "-xf", archive, "-C", sdk], check=True)
    subprocess.run(["patch", "--batch", "--forward", "-p1",
                    "-i", ROOT / "patches/freeink-regional-gray.patch"], check=True, cwd=sdk)
    library = sdk / library_path
    source = root / "src"
    for folder in ("driver", "bus", "lut"):
        (source / folder).mkdir(parents=True)
    (root / "include").mkdir()
    shutil.copyfile(library / "include/GrayscaleCapabilities.h", root / "include/GrayscaleCapabilities.h")
    for name in ("PanelDriver.h", "Uc8279cA4Driver.h", "Uc8279cA4Driver.cpp", "UcVcom.h", "UcVcom.cpp"):
        shutil.copyfile(library / "src/driver" / name, source / "driver" / name)
    shutil.copyfile(library / "src/lut/Uc8279cA4Luts.h", source / "lut/Uc8279cA4Luts.h")
    (root / "Arduino.h").write_text("""#pragma once
#include <cassert>
#include <cstdio>
#include <cstdint>
#include <cstddef>
#define HIGH 1
#define LOW 0
#define PROGMEM
inline unsigned long fakeMillis;
inline bool fakePowered;
inline unsigned long millis() { return fakeMillis; }
inline void delay(unsigned long ms) { fakeMillis += ms; }
inline void digitalWrite(int, int level) { assert((level != LOW || !fakePowered) && "reset while powered"); }
struct FakeSerial {
  template <class... T> void printf(const char*, T...) {}
};
inline FakeSerial Serial;
""")
    (root / "BoardConfig.h").write_text("""#pragma once
namespace BoardConfig {
inline constexpr struct { unsigned short displayWidth=768, displayHeight=552; unsigned displaySpiHz=20000000; } ACTIVE;
}
""")
    # Production C++ only allocates grayscale buffers. Free them at process end
    # like controller RAM so the leak sanitizer still checks the test.
    (root / "esp_heap_caps.h").write_text("""#pragma once
#include <cstdlib>
#include <memory>
#include <vector>
#define MALLOC_CAP_SPIRAM 1
#define MALLOC_CAP_8BIT 2
inline std::vector<std::unique_ptr<void, decltype(&std::free)>> allocations;
inline void* heap_caps_malloc(size_t size, int) {
  void* data = std::malloc(size);
  allocations.emplace_back(data, &std::free);
  return data;
}
""")
    (root / "nvs.h").write_text("""#pragma once
#include <cstdint>
#include <cstddef>
using nvs_handle_t = unsigned;
enum { ESP_OK, NVS_READWRITE, NVS_READONLY, NVS_UNAVAILABLE };
inline int nvs_open(const char*, int, nvs_handle_t*) { return NVS_UNAVAILABLE; }
inline int nvs_get_blob(nvs_handle_t, const char*, void*, size_t*) { return NVS_UNAVAILABLE; }
inline int nvs_set_blob(nvs_handle_t, const char*, const void*, size_t) { return NVS_UNAVAILABLE; }
inline int nvs_get_u8(nvs_handle_t, const char*, uint8_t*) { return NVS_UNAVAILABLE; }
inline int nvs_set_u8(nvs_handle_t, const char*, uint8_t) { return NVS_UNAVAILABLE; }
inline int nvs_commit(nvs_handle_t) { return NVS_UNAVAILABLE; }
inline void nvs_close(nvs_handle_t) {}
""")
    recording_bus(library, source)
    driver = source / "driver/Uc8279cA4Driver.cpp"
    vcom = source / "driver/UcVcom.cpp"
    program = root / "ledger"
    compile_test = [COMPILER, "--no-default-config", "-std=c++17", "-Wall", "-Wextra",
                    "-Werror", "-Wno-unused-parameter", *SANITIZERS, "-I", str(root), "-I", str(source),
                    "-I", str(ROOT / "rust/salamander/board/native"),
                    str(ROOT / "tests/a4_display_ledger.cpp"), str(driver), str(vcom), "-o", str(program)]

    subprocess.run(compile_test, check=True, cwd=ROOT)
    subprocess.run([program], check=True, cwd=root)
    for bank, expected in (
        ("gc", "1ed90690ea30f78caf3e89c96693314e60023dcb9bc0257099d56fadc0ae1ed0"),
        ("half", "a75544ecb058a2a84b22646e07f8d98b781fbc60eadb6b2dbe865c258ea640c6"),
        ("gray", "c38ac9c0085d1fe35c50d3632e8d58474a59093a9b03ce25adc84929ffab731b"),
    ):
        assert hashlib.sha256((root / f"{bank}.lut").read_bytes()).hexdigest() == expected, bank
        print(f"PASS UC8279C {bank} LUT bytes")
    if not negative_controls(__file__):
        return
    for file, old, new, message in (
        (driver, "0x03, 0x00, 0x72, 0x72", "0x43, 0x00, 0x78, 0x78", "stock rails"),
        (driver, "interval[] = {0x00, 0x00, 0x00, 0x00}", "interval[] = {0x00, 0x00, 0x20, 0x00}", "stock GSST"),
        (driver, "  bus.cmdData(CMD_VCOM_DC, &_vcom, 1);\n  bus.cmdData(CMD_PLL_CONTROL",
         "  const uint8_t stock = 0x32;\n  bus.cmdData(CMD_VCOM_DC, &stock, 1);\n  bus.cmdData(CMD_PLL_CONTROL",
         "restored VCOM"),
        (driver, "  if (bwBaseline) writeFrame(bus, CMD_DTM1, bwBaseline);", "  (void)bwBaseline;", "missing post-DRF DTM1 mirror"),
        (driver, "  } else if (!fast) {\n    // Equal planes", "  } else if (false) {\n    // Equal planes", "full refresh OLD = NEW"),
        (driver, "A4_UC8279C_FAST_LUT_23, A4_UC8279C_FAST_LUT_24",
         "A4_UC8279C_FAST_LUT_23, A4_UC8279C_FAST_LUT_21", "Books ink overlap or clearing"),
        (driver, "frames = pulse + tail", "frames = pulse + tail + 14", "Books Fast duration"),
        (driver, "record[3] = frames -", "record[3] = frames + 1 -", "group differs from VCOM"),
        (driver, "RefreshMode::Fast && !_firstRefreshPending &&", "RefreshMode::Fast &&", "cold requires GC"),
        (driver, "_consecutiveFast < MAX_CONSECUTIVE_FAST", "true", "stationary black Fast cadence"),
        (driver, "!_redriveAfterGray && !afterGray3 &&", "!afterGray3 &&", "gray-to-B/W is a full bipolar refresh"),
        (driver, "A4_UC8279C_GRAY_LUT + i * A4_UC8279C_GRAY_RECORD_LENGTH, A4_UC8279C_GRAY_RECORD_LENGTH);",
         "A4_UC8279C_GRAY_LUT + i * A4_UC8279C_GRAY_RECORD_LENGTH, A4_UC8279C_GRAY_RECORD_LENGTH - 1);", "LUT record size"),
        (driver, "  powerOff(bus);\n  if (_fault) return;\n  // EpdBus", "  // EpdBus", "reset while powered"),
        (driver, "  powerOff(bus);\n}\n\nvoid Uc8279cA4Driver::deepSleep", "}\n\nvoid Uc8279cA4Driver::deepSleep", "missing idle POF"),
        (driver, "  powerOff(bus);\n  if (_fault) return;\n  const uint8_t check", "  const uint8_t check", "DSLP while powered"),
        (driver, "mode == RefreshMode::ReadingWake && ", "", "cold B/W conditioning pair"),
        (driver, "_firstRefreshPending && !single", "_firstRefreshPending || single", "wake DRF count"),
        (driver, "!_uncertainBoot &&", "", "ineligible wake"),
        (driver.with_suffix(".h"), "_displayCommitted && !_fault", "_displayCommitted", "BUSY fault accepted"),
        (driver, "  if (!completed(bus, \" A4 refresh\")) return;\n  refresh(bus);",
         "  if (!completed(bus, \" A4 refresh\")) return;", "Home or Sleep DRF count"),
        (driver, "A4_UC8279C_LUT_24};\n  for (uint8_t i = 0; i < 5; ++i) {\n    uint8_t record",
         "A4_UC8279C_LUT_23};\n  for (uint8_t i = 0; i < 5; ++i) {\n    uint8_t record",
         "stock pre-clear over paper and ink"),
        (driver, "clearInterval = 0x97;", "clearInterval = 0x00;", "pre-clear B/W selectors"),
        (vcom, "return ucvcom::validReading(value, runMs) ? value : 0;", "(void)runMs; return value;", "invalid AMV sample validated"),
    ):
        original = file.read_text()
        try:
            file.write_text(replace(original, old, new))
            subprocess.run(compile_test, check=True, cwd=ROOT)
            failed = subprocess.run([program], cwd=root, text=True, capture_output=True)
            assert failed.returncode != 0 and message in failed.stderr, failed.stderr
        finally:
            file.write_text(original)
        print(f"PASS A4 negative control: {message}", flush=True)


def check_worker(root):
    native = ROOT / "rust/salamander/board/native"
    freertos = root / "freertos"
    freertos.mkdir()
    (freertos / "FreeRTOS.h").write_text("""#pragma once
using TickType_t = unsigned;
constexpr unsigned portMAX_DELAY = ~0u;
constexpr int pdTRUE = 1;
constexpr TickType_t pdMS_TO_TICKS(unsigned ms) { return ms; }
""")
    (freertos / "task.h").write_text("""#pragma once
#include "FreeRTOS.h"
using StackType_t = unsigned char;
struct StaticTask_t {};
using TaskHandle_t = StaticTask_t*;
using BaseType_t = int;
inline int xPortGetCoreID() { return 1; }
TaskHandle_t xTaskCreateStaticPinnedToCore(void (*)(void*), const char*, unsigned, void*, unsigned,
                              StackType_t*, StaticTask_t*, int);
void xTaskNotifyGive(TaskHandle_t);
unsigned ulTaskNotifyTake(int, TickType_t);
""")
    (freertos / "semphr.h").write_text("""#pragma once
#include "FreeRTOS.h"
struct StaticSemaphore_t {};
using SemaphoreHandle_t = StaticSemaphore_t*;
SemaphoreHandle_t xSemaphoreCreateBinaryStatic(StaticSemaphore_t*);
void xSemaphoreTake(SemaphoreHandle_t, TickType_t);
void xSemaphoreGive(SemaphoreHandle_t);
""")
    (root / "esp_err.h").write_text("#pragma once\nusing esp_err_t = int;\n")
    (root / "FreeInkDisplay.h").write_text("""#pragma once
namespace freeink {
class FreeInkDisplay {
public:
    unsigned last_paint = 0, parks = 0, sleeps = 0;
    bool powered = false;
    unsigned char frame;
    unsigned char* getFrameBuffer() { return &frame; }
    unsigned getBufferSize() { return 96 * 552; }
    unsigned short getDisplayWidth() { return 768; }
    unsigned short getDisplayHeight() { return 552; }
    unsigned short getDisplayWidthBytes() { return 96; }
    void begin() {}
    void paint(unsigned ms) { last_paint = ms; powered = true; }
    void controllerIdle();
    void deepSleep();
    bool displayCommitted() { return true; }
};
}
""")
    board = (native / "board.cpp").read_text()
    restart = root / "restart.cpp"
    restart.write_text('#include "a4_display.h"\nvoid esp_restart();\n' +
                       board[board.index("void nb_restart("):board.index("void nb_delay_ms(")])
    program = root / "display-worker"
    worker = root / "a4_display.cpp"
    shutil.copyfile(native / worker.name, worker)
    compile_test = [COMPILER, "--no-default-config", "-std=c++17", "-Wall", "-Wextra", "-Werror",
                    *SANITIZERS, "-DFREEINK_DEVICE_EEGO_A4=1", "-I", str(root), "-I", str(native),
                    str(worker), str(restart), str(ROOT / "tests/a4_display_worker.cpp"), "-o", str(program)]
    subprocess.run(compile_test, check=True, cwd=ROOT)
    subprocess.run([program], check=True, cwd=root)
    if negative_controls(__file__):
        for source, old, new, message in (
            (worker, "        service_idle();", "", "blocking work left the booster on"),
            (worker, "xSemaphoreTake(lock, portMAX_DELAY);", "xSemaphoreTake(lock, portMAX_DELAY); start_touch();",
             "display lock started touch without a paint"),
            (worker, "    join_touch();\n", "", "restart left the touch upload running"),
            (restart, "    salamander::a4::sleep_display();", "", "restart skipped display sleep"),
        ):
            original = source.read_text()
            source.write_text(replace(original, old, new))
            subprocess.run(compile_test, check=True, cwd=ROOT)
            failed = subprocess.run([program], cwd=root, text=True, capture_output=True)
            assert failed.returncode != 0 and message in failed.stderr, failed.stderr
            source.write_text(original)
            print(f"PASS A4 negative control: {message}", flush=True)


def check_rails(root):
    def function(text, anchor):
        start = text.index(anchor)
        return text[start:text.index("\n}", start) + 2]

    sdk = ROOT / "vendor/freeink-sdk/libs"
    config = (sdk / "hardware/BoardConfig/include/BoardConfig.h").read_text()
    power = (sdk / "hardware/PowerManager/src/PowerManager.cpp").read_text()
    bus = (sdk / "display/FreeInkDisplay/src/bus/EpdBus.cpp").read_text()
    startup = (ROOT / "rust/salamander/board/native/a4_startup.h").read_text()
    start = bus.index("  if (pins.powerEnable >= 0) {", bus.index("void EpdBus::begin("))
    end = bus.index("\n  }", start) + 4
    program_source = "\n".join((
        "namespace BoardConfig {",
        function(config, "inline void driveReleasingHold(int8_t pin"),
        function(config, "inline void releaseSdRail() {"), "}",
        function(startup, "inline void select_gpio6(esp_err_t gauge)"),
        function(power, "void holdRailOff(int8_t pin"),
        function(power, "void PowerManager::powerDownRailsForSleep()").replace("PowerManager::", ""),
        "void beginDisplay() { const auto& pins = BoardConfig::ACTIVE.display;",
        bus[start:end], "}",
    ))
    included = root / "a4_rail_program.inc"
    program = root / "rail-ledger"
    included.write_text(program_source)
    command = [COMPILER, "--no-default-config", "-std=c++17", "-Wall", "-Wextra", "-Werror",
               *SANITIZERS, "-I", str(root), str(ROOT / "tests/a4_display_rails.cpp"), "-o", str(program)]
    subprocess.run(command, check=True, cwd=ROOT)
    subprocess.run([program], check=True, cwd=root)
    if negative_controls(__file__):
        included.write_text(replace(program_source, "board.sd.powerActiveHigh = false;",
                                    "board.sd.powerActiveHigh = true;"))
        subprocess.run(command, check=True, cwd=ROOT)
        failed = subprocess.run([program], cwd=root, text=True, capture_output=True)
        assert failed.returncode != 0 and "GPIO6 live SD/display polarity" in failed.stderr, failed.stderr
        print("PASS A4 negative control: inverted GPIO6 polarity", flush=True)


if __name__ == "__main__":
    with fixture_build_root("a4-display") as scratch:
        run(scratch)
        check_worker(scratch)
        check_rails(scratch)
