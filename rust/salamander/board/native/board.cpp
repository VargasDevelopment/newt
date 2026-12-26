// SPDX-License-Identifier: MIT
#include "board.h"
#include "frame_check.h"
// Shared mount and loan paths mark too; off builds see empty inline calls.
#include "a4_wake_trace.h"
#if FREEINK_DEVICE_EEGO_A4
#include "../../input/native/a4_buttons.h"
#include "a4_display.h"
#include "a4_panel.h"
#include "a4_peripherals.h"
#include "a4_startup.h"
#else
#include "clock_transaction.h"
#include <InputManager.h>
#include "../../input/native/x3_input_compile_contract.h"
#include <XteinkDetect.h>
#include <Wire.h>
#endif
#include <FreeInkDisplay.h>
#include <PowerManager.h>
#include <SPI.h>
#include <SD.h>
#include "sd_shared_bus.h"
#include "../../native_io/native/sd_card_paths.h"
#include <driver/gpio.h>
#include <esp_sleep.h>
#include <esp_system.h>
#include <esp_timer.h>
#if !FREEINK_DEVICE_EEGO_A4
#include <hal/gpio_ll.h>
#include "sleep_power_edge.h"
#endif
#if FREEINK_DEVICE_EEGO_A4
static_assert(EINK_DISPLAY_SINGLE_BUFFER_MODE);
static_assert(ESP_RST_POWERON == 1 && ESP_RST_SW == 3 && ESP_SLEEP_WAKEUP_EXT1 == 3);
static_assert(BoardConfig::EEGO_A4.displayWidth == 768 && BoardConfig::EEGO_A4.displayHeight == 552);
static_assert(BoardConfig::EEGO_A4.sd.separateSpi);
static_assert(BoardConfig::EEGO_A4.input.powerActiveHigh);
#else
#if !FREEINK_DEVICE_X3 || FREEINK_DEVICE_X4 || !EINK_DISPLAY_SINGLE_BUFFER_MODE
#error "This boundary requires X3-only single-buffer firmware flags"
#endif
static_assert(BoardConfig::XTEINK_X3.inputStyle == BoardConfig::InputStyle::XteinkAdcLadder);
static_assert(BoardConfig::XTEINK_X3_UC8279.inputStyle == BoardConfig::InputStyle::XteinkAdcLadder);
static_assert(freeink::FreeInkDisplay::X3_BUFFER_SIZE == 99 * 528);
static_assert(ESP_RST_POWERON == 1 && ESP_RST_SW == 3 && ESP_SLEEP_WAKEUP_GPIO == 7);
static_assert(InputManager::BTN_BACK == 0 && InputManager::BTN_CONFIRM == 1 &&
              InputManager::BTN_LEFT == 2 && InputManager::BTN_RIGHT == 3 &&
              InputManager::BTN_UP == 4 && InputManager::BTN_DOWN == 5 &&
              InputManager::BTN_POWER == 6);
#endif
// BootSnapshot::reason names these resets for Diagnostics.
static_assert(ESP_RST_PANIC == 4 && ESP_RST_INT_WDT == 5 && ESP_RST_TASK_WDT == 6 && ESP_RST_WDT == 7 &&
              ESP_RST_BROWNOUT == 9 && ESP_RST_PWR_GLITCH == 14 && ESP_RST_CPU_LOCKUP == 15);
using Display = freeink::FreeInkDisplay;
namespace wake_trace = salamander::a4::wake_trace;
int32_t nb_select_x3(void *display) {
    if (!display) return NB_NULL;
#if FREEINK_DEVICE_EEGO_A4
    // The SDK selects UC8279C from the active profile at begin().
    salamander::a4::begin_board_bus();
    wake_trace::mark(wake_trace::Event::BoardBus, BoardConfig::ACTIVE.sd.powerEnable >= 0);
#else
    static_cast<Display*>(display)->setDisplayX3();
#endif
    return NB_OK;
}
void nb_release_sd(void) { BoardConfig::releaseSdRail(); }
// Reading wake shares this mount. Writers own their directories.
static int32_t mount_sd() {
    const auto& board = BoardConfig::ACTIVE;
#if FREEINK_DEVICE_EEGO_A4
    if (board.board != BoardConfig::Board::EegoA4 || board.sd.sclk < 0 ||
        board.sd.miso < 0 || board.sd.mosi < 0 || board.sd.cs < 0) return NB_MODE;
    static SPIClass sdSpi(HSPI);
    if (!sdSpi.begin(board.sd.sclk, board.sd.miso, board.sd.mosi, board.sd.cs)) {
        sdSpi.end();
        return NB_IO;
    }
    // Both SPI.begin calls register Arduino bus callbacks. Finish HSPI
    // setup first, then overlap only SD.begin with the separate panel bus.
    salamander::a4::start_display();
    // GPIO6 can switch the card rail. Give it the shared-bus settling
    // interval even though panel reset no longer delays card traffic.
    if (board.sd.powerEnable >= 0) delay(10);
#else
    if (board.board != BoardConfig::Board::XteinkX3 &&
        board.board != BoardConfig::Board::XteinkX3Uc8279) return NB_MODE;
    struct Pins {
        void deselect(int pin) { pinMode(pin, OUTPUT); digitalWrite(pin, HIGH); }
        void releaseSdRail() { BoardConfig::releaseSdRail(); }
        void settle() { delay(10); }
    } pins;
    if (!newt::firmware::prepareSharedSdBus(SPI, pins, board)) return NB_IO;
    auto& sdSpi = SPI;
#endif
    const uint32_t hz = board.sd.spiHz != 0 ? board.sd.spiHz : 40000000u;
    return SD.begin(board.sd.cs, sdSpi, hz, newt::firmware::kSdMountPoint, 3, false) ? NB_OK : NB_IO;
}
int32_t nb_mount_sd(void) {
    wake_trace::mark(wake_trace::Event::MountBegin);
    const auto status = mount_sd();
    wake_trace::mark(wake_trace::Event::MountEnd, uint16_t(status));
    return status;
}
int32_t nb_mount_add_books_sd(void) { return mount_sd(); }
void nb_unmount_add_books_sd(void) { SD.end(); }
int32_t nb_frame(void *display, struct nb_frame *out) {
    if (!out) return NB_NULL;
    *out = {}; // Failed calls never publish a stale pointer.
    if (!display) return NB_NULL;
#if FREEINK_DEVICE_EEGO_A4
    salamander::a4::DisplayLock lock;
    return lock.frame(display, *out);
#else
    auto& d = *static_cast<Display*>(display);
    const struct nb_frame f{d.getFrameBuffer(), d.getBufferSize(),
        d.getDisplayWidth(), d.getDisplayHeight(), d.getDisplayWidthBytes()};
    const auto status = nb_check_frame(&f);
    if (status == NB_OK) *out = f;
    return status;
#endif
}
int32_t nb_lend_build(void *display, struct nb_storage *out) {
    if (!out) return NB_NULL;
    *out = {};
    if (!display) return NB_NULL;
    struct nb_frame before{};
#if FREEINK_DEVICE_EEGO_A4
    salamander::a4::DisplayLock lock;
    const auto status = lock.frame(display, before);
#else
    const auto status = nb_frame(display, &before);
#endif
    if (status != NB_OK) return status;
    auto& d = *static_cast<Display*>(display);
    uint32_t bytes = 0; // Match SDK declaration, not host unsigned-long width.
    auto* data = d.lendBuildStorage(&bytes);
    if (!data) return NB_IO; // SDK failed acquisition; nothing to return.
    if (data != before.data || bytes != before.len) {
        d.returnBuildStorage(); // A successful but invalid loan still needs return.
        return NB_FRAME;
    }
    *out = {data, size_t(bytes)};
    wake_trace::first_loan();
    return NB_OK;
}
void nb_return_build(void *display) {
#if FREEINK_DEVICE_EEGO_A4
    salamander::a4::DisplayLock lock;
    if (!lock.owns(display)) return;
#endif
    if (display) static_cast<Display*>(display)->returnBuildStorage();
}
int32_t nb_acquire_panel(void *display, struct nb_probe *out) {
    if (!display || !out) return NB_NULL;
#if FREEINK_DEVICE_EEGO_A4
    *out = {};
    return salamander::a4::begin_display(*static_cast<Display*>(display)) ? NB_OK : NB_IO;
#else
    const bool promoted = freeink::applyXteinkDisplayController();
    const auto& probe = freeink::getXteinkDisplayProbeDiag();
    *out = {{probe.ver[0], probe.ver[1], probe.ver[2]}, probe.verdict,
            uint8_t(probe.valid), uint8_t(probe.busyTimedOut), uint8_t(promoted)};

    auto& panel = *static_cast<Display*>(display);
    const auto& pins = BoardConfig::ACTIVE.display;
    // The X3 probe has just pulsed RST and read only VER. Preload HIGH
    // while RST is still an input so EpdBus can enable output without a glitch.
    if (promoted && probe.valid && probe.verBytesRead == 3 && probe.ver[2] == 0x66 &&
        !probe.busyTimedOut && pins.rst >= 0 && pins.powerEnable < 0 &&
        gpio_set_level(static_cast<gpio_num_t>(pins.rst), HIGH) == ESP_OK) {
        panel.beginAfterUc8279Probe();
    } else {
        panel.begin();
    }
    struct nb_frame f{};
    return nb_frame(display, &f);
#endif
}
int32_t nb_update(void *display, uint32_t mode, uint32_t turn_off) {
    if (!display) return NB_NULL;
#if FREEINK_DEVICE_EEGO_A4
    const bool reading_wake = mode == 3;
    if (reading_wake) mode = 0;  // Every refusal falls back to full conditioning.
#endif
    if (mode > 2 || turn_off > 1) return NB_MODE;
    struct nb_frame f{};
#if FREEINK_DEVICE_EEGO_A4
    salamander::a4::DisplayLock lock;
    const auto status = lock.frame(display, f);
#else
    const auto status = nb_frame(display, &f);
#endif
    if (status != NB_OK) return status;
    const Display::RefreshMode modes[]{Display::FULL_REFRESH,
        Display::HALF_REFRESH, Display::FAST_REFRESH};
    auto& panel = *static_cast<Display*>(display);
#if FREEINK_DEVICE_EEGO_A4
    auto refresh = modes[mode];
    if (reading_wake) {
        const auto pin = BoardConfig::EEGO_A4.batteryChargeStatus;
        static_assert(BoardConfig::EEGO_A4.batteryChargeStatusActiveHigh);
        pinMode(pin, INPUT);
        if (salamander::a4::battery_power_wake(esp_sleep_get_ext1_wakeup_status(),
                BoardConfig::EEGO_A4.input.power, digitalRead(pin) != LOW, HWCDC::isPlugged() || bool(Serial))) {
            refresh = Display::READING_WAKE;
        }
    }
    wake_trace::Paint paint{uint16_t(refresh)};
    salamander::a4::discard_boot_clock();
    salamander::a4::start_touch();
    panel.displayBuffer(refresh, false);
    salamander::a4::schedule_idle();
    return paint.done(panel.displayCommitted()) ? NB_OK : NB_IO;
#else
    // Avoid holding UC8279d's booster on while a B/W screen idles.
    const bool turnOff = turn_off != 0 ||
        BoardConfig::ACTIVE.displayController == BoardConfig::DisplayController::UC8279;
    panel.displayBuffer(modes[mode], turnOff);
    return panel.displayCommitted() ? NB_OK : NB_IO;
#endif
}
int32_t nb_panel_sleep(void *display) {
    if (!display) return NB_NULL;
#if FREEINK_DEVICE_EEGO_A4
    return salamander::a4::sleep_display() ? NB_OK : NB_IO;
#else
    auto& panel = *static_cast<Display*>(display);
    panel.deepSleep();
    return panel.displayCommitted() ? NB_OK : NB_IO;
#endif
}
#if FREEINK_DEVICE_EEGO_A4
extern "C" void nb_a4_controller_idle() { salamander::a4::service_idle(); }
extern "C" uint8_t nb_a4_sample_vcom(void* display) {
    salamander::a4::DisplayLock lock;
    if (!lock.owns(display)) return 0;
    // Sampling begins the controller again, so the next B/W paint is cold.
    wake_trace::mark(wake_trace::Event::VcomSample);
    return static_cast<Display*>(display)->measureA4Vcom();
}
extern "C" void nb_a4_set_vcom(void* display, uint8_t value) {
    salamander::a4::DisplayLock lock;
    if (lock.owns(display)) static_cast<Display*>(display)->setA4Vcom(value);
}
#endif
int32_t nb_input_begin(void *input) {
    if (!input) return NB_NULL;
#if FREEINK_DEVICE_EEGO_A4
    static_cast<salamander::a4::Buttons*>(input)->begin();
    // Failed init leaves no queue, a failed later upload a silent one. Buttons work.
    np_a4_panel_begin();
#else
    static_cast<InputManager*>(input)->begin();
#endif
    return NB_OK;
}
uint32_t nb_millis(void) { return millis(); }
uint32_t nb_micros(void) { return micros(); }
#if !FREEINK_DEVICE_EEGO_A4
// The A4's PCF8563 clock ABI is in a4_clock.cpp.
int32_t nb_clock_read(uint8_t *out, size_t len) {
    return nb_clock_registers(Wire, BoardConfig::ACTIVE.sensors.rtcAddr, out, len, false);
}
int32_t nb_clock_snapshot(uint8_t *out, size_t len) {
    return nb_clock_registers(Wire, BoardConfig::ACTIVE.sensors.rtcAddr, out, len, true);
}
extern "C" uint8_t nb_clock_write(uint8_t first, const uint8_t* bytes, size_t count) {
    const auto timeout = Wire.getTimeOut();
    Wire.setTimeOut(10);
    Wire.beginTransmission(BoardConfig::ACTIVE.sensors.rtcAddr);
    bool queued = Wire.write(first) == 1;
    for (size_t i = 0; i < count; ++i) queued = Wire.write(bytes[i]) == 1 && queued;
    const bool sent = Wire.endTransmission(true) == 0;
    Wire.setTimeOut(timeout);
    return queued && sent;
}
#endif
int32_t nb_boot(struct nb_boot *out) {
    if (!out) return NB_NULL;
    const auto reset = esp_reset_reason();
    *out = {uint32_t(reset), uint32_t(esp_sleep_get_wakeup_cause()),
            uint32_t(reset == ESP_RST_POWERON), uint32_t(reset == ESP_RST_DEEPSLEEP)};
    return NB_OK;
}
void nb_wait_power_release(void) { freeink::PowerManager::waitForPowerButtonRelease(); }
#if !FREEINK_DEVICE_EEGO_A4
namespace {
constexpr gpio_num_t power_pin = static_cast<gpio_num_t>(BoardConfig::XTEINK_X3.input.power);
constexpr bool power_active_high = BoardConfig::XTEINK_X3.input.powerActiveHigh;
static_assert(power_pin == GPIO_NUM_3 &&
              BoardConfig::XTEINK_X3_UC8279.input.power == power_pin &&
              BoardConfig::XTEINK_X3_UC8279.input.powerActiveHigh == power_active_high);
void ARDUINO_ISR_ATTR capture_power_edge(void *context) {
    nb_sample_power_edge(static_cast<volatile uint32_t *>(context),
        gpio_ll_get_level(&GPIO, power_pin) == power_active_high, esp_timer_get_time());
}
}
// The A4's sleep-tail capture and wake arming are in a4_power.cpp.
uint32_t nb_capture_power_press(uint32_t state[2]) {
    // Borrow the shared service EpdBus uses for panel BUSY. A polling panel
    // may not have installed it yet. Only this pin's handler is ours.
    const auto service = gpio_install_isr_service(ARDUINO_ISR_FLAG);
    if (service != ESP_OK && service != ESP_ERR_INVALID_STATE) return 0;
    capture_power_edge(state);
    if (gpio_set_intr_type(power_pin, GPIO_INTR_ANYEDGE) != ESP_OK ||
        gpio_isr_handler_add(power_pin, capture_power_edge, state) != ESP_OK) {
        gpio_set_intr_type(power_pin, GPIO_INTR_DISABLE);
        return 0;
    }
    // Reconcile a release between the first sample and enabling the handler.
    const auto mask = portSET_INTERRUPT_MASK_FROM_ISR();
    capture_power_edge(state);
    portCLEAR_INTERRUPT_MASK_FROM_ISR(mask);
    return 1;
}
uint32_t nb_power_press_requested(uint32_t state[2]) {
    // A held tap can finish debouncing without another GPIO interrupt.
    const auto mask = portSET_INTERRUPT_MASK_FROM_ISR();
    capture_power_edge(state);
    const bool requested = static_cast<volatile uint32_t *>(state)[0] == NB_POWER_CAPTURED;
    portCLEAR_INTERRUPT_MASK_FROM_ISR(mask);
    return requested;
}
uint32_t nb_finish_power_capture(uint32_t state[2]) {
    gpio_isr_handler_remove(power_pin);
    gpio_set_intr_type(power_pin, GPIO_INTR_DISABLE);
    return nb_power_press_requested(state);
}
#endif
#if defined(NEWT_DEV_USB) && NEWT_DEV_USB
int32_t nb_dev_sleep_timer(void) { return esp_sleep_enable_timer_wakeup(5'000'000); }
#endif
#if !FREEINK_DEVICE_EEGO_A4
uint32_t nb_arm_power_wake(void) { return freeink::PowerManager::armPowerButtonWakeup(); }
#endif
void nb_power_down_rails(void) {
#if FREEINK_DEVICE_EEGO_A4
    salamander::a4::prepare_peripherals_for_sleep();
#endif
    freeink::PowerManager::powerDownRailsForSleep();
}
int32_t nb_try_sleep(void) {
    esp_sleep_config_gpio_isolate();
    gpio_deep_sleep_hold_en();
    return esp_deep_sleep_try_to_start();
}
void nb_restart(void) {
#if FREEINK_DEVICE_EEGO_A4
    salamander::a4::sleep_display();
#endif
    esp_restart();
}
void nb_delay_ms(uint32_t ms) { delay(ms); }
