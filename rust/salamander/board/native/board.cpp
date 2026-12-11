// SPDX-License-Identifier: MIT
#include "board.h"
#include "frame_check.h"
#if FREEINK_DEVICE_EEGO_A4
#include "../../input/native/a4_buttons.h"
#include "a4_display.h"
#include "a4_panel.h"
#include "a4_startup.h"
#include <driver/rtc_io.h>
#include <cstring>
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
#include "sd_card_folders.h"
#include "../../native_io/native/sd_card_paths.h"
#include <sys/stat.h>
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
using Display = freeink::FreeInkDisplay;
int32_t nb_select_x3(void *display) {
    if (!display) return NB_NULL;
#if FREEINK_DEVICE_EEGO_A4
    // The SDK selects UC8279C from the active profile at begin().
    salamander::a4::begin_board_bus();
#else
    static_cast<Display*>(display)->setDisplayX3();
#endif
    return NB_OK;
}
void nb_release_sd(void) { BoardConfig::releaseSdRail(); }
// Same pinned SdLibrary::mount setup, then best-effort Update folder creation.
static int32_t mount_sd(bool prepare) {
    const auto& board = BoardConfig::ACTIVE;
#if FREEINK_DEVICE_EEGO_A4
    if (board.board != BoardConfig::Board::EegoA4 || board.sd.sclk < 0 ||
        board.sd.miso < 0 || board.sd.mosi < 0 || board.sd.cs < 0) return NB_MODE;
    static SPIClass sdSpi(HSPI);
    if (!sdSpi.begin(board.sd.sclk, board.sd.miso, board.sd.mosi, board.sd.cs)) {
        sdSpi.end();
        return NB_IO;
    }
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
    const bool mounted = SD.begin(board.sd.cs, sdSpi, hz, newt::firmware::kSdMountPoint, 3, false);
    if (!prepare) return mounted ? NB_OK : NB_IO;
    return newt::firmware::prepareSdFolders(mounted,
        newt::firmware::kSdMountPoint, newt::firmware::kSdUpdateDirectory,
        [](const char* path) { return ::mkdir(path, 0700); })
        ? NB_OK : NB_IO;
}
int32_t nb_mount_sd(void) { return mount_sd(true); }
int32_t nb_mount_add_books_sd(void) { return mount_sd(false); }
void nb_unmount_add_books_sd(void) { SD.end(); }
int32_t nb_frame(void *display, struct nb_frame *out) {
    if (!out) return NB_NULL;
    *out = {}; // Failed calls never publish a stale pointer.
    if (!display) return NB_NULL;
    auto& d = *static_cast<Display*>(display);
    const struct nb_frame f{d.getFrameBuffer(), d.getBufferSize(),
        d.getDisplayWidth(), d.getDisplayHeight(), d.getDisplayWidthBytes()};
    const auto status = nb_check_frame(&f);
    if (status == NB_OK) *out = f;
    return status;
}
int32_t nb_lend_build(void *display, struct nb_storage *out) {
    if (!out) return NB_NULL;
    *out = {};
    if (!display) return NB_NULL;
    struct nb_frame before{};
    const auto status = nb_frame(display, &before);
    if (status != NB_OK) return status;
    auto& d = *static_cast<Display*>(display);
#if FREEINK_DEVICE_EEGO_A4
    salamander::a4::DisplayLock lock;
#endif
    uint32_t bytes = 0; // Match SDK declaration, not host unsigned-long width.
    auto* data = d.lendBuildStorage(&bytes);
    if (!data) return NB_IO; // SDK failed acquisition; nothing to return.
    if (data != before.data || bytes != before.len) {
        d.returnBuildStorage(); // A successful but invalid loan still needs return.
        return NB_FRAME;
    }
    *out = {data, size_t(bytes)};
    return NB_OK;
}
void nb_return_build(void *display) {
    if (display) static_cast<Display*>(display)->returnBuildStorage();
}
int32_t nb_acquire_panel(void *display, struct nb_probe *out) {
    if (!display || !out) return NB_NULL;
#if FREEINK_DEVICE_EEGO_A4
    *out = {};
    if (!salamander::a4::begin_display(*static_cast<Display*>(display))) return NB_IO;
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
#endif
    struct nb_frame f{};
    return nb_frame(display, &f);
}
int32_t nb_update(void *display, uint32_t mode, uint32_t turn_off) {
    if (!display) return NB_NULL;
    if (mode > 2 || turn_off > 1) return NB_MODE;
    struct nb_frame f{};
    const auto status = nb_frame(display, &f);
    if (status != NB_OK) return status;
    const Display::RefreshMode modes[]{Display::FULL_REFRESH,
        Display::HALF_REFRESH, Display::FAST_REFRESH};
    auto& panel = *static_cast<Display*>(display);
#if FREEINK_DEVICE_EEGO_A4
    salamander::a4::DisplayLock lock;
    panel.displayBuffer(modes[mode], false);
    salamander::a4::schedule_idle();
#else
    // Avoid holding UC8279d's booster on while a B/W screen idles.
    const bool turnOff = turn_off != 0 ||
        BoardConfig::ACTIVE.displayController == BoardConfig::DisplayController::UC8279;
    panel.displayBuffer(modes[mode], turnOff);
#endif
    return panel.displayCommitted() ? NB_OK : NB_IO;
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
    return static_cast<Display*>(display)->measureA4Vcom();
}
extern "C" void nb_a4_set_vcom(void* display, uint8_t value) {
    salamander::a4::DisplayLock lock;
    static_cast<Display*>(display)->setA4Vcom(value);
}
#endif
int32_t nb_input_begin(void *input) {
    if (!input) return NB_NULL;
#if FREEINK_DEVICE_EEGO_A4
    static_cast<salamander::a4::Buttons*>(input)->begin();
    // A failed touch init leaves the queue unpublished and buttons usable.
    np_a4_panel_begin();
#else
    static_cast<InputManager*>(input)->begin();
#endif
    return NB_OK;
}
uint32_t nb_millis(void) { return millis(); }
uint32_t nb_micros(void) { return micros(); }
#if FREEINK_DEVICE_EEGO_A4
namespace {
uint8_t bcd(uint8_t value) { return (value / 10) * 16 + value % 10; }
uint8_t decimal(uint8_t value) { return (value >> 4) * 10 + (value & 15); }
}
int32_t nb_clock_read(uint8_t *out, size_t len) {
    if (!out) return NB_NULL;
    if (len != 16) return NB_LENGTH;
    std::memset(out, 0, len);
    salamander::a4::ClockTime time{};
    if (salamander::a4::read_clock(time) != ESP_OK || time.year < 2000) return NB_IO;
    // The firmware's clock consumer expects the existing calendar snapshot layout.
    out[0] = bcd(time.second);
    out[1] = bcd(time.minute);
    out[2] = bcd(time.hour);
    out[3] = bcd(time.weekday + 1);
    out[4] = bcd(time.day);
    out[5] = bcd(time.month);
    out[6] = bcd(time.year - 2000);
    return NB_OK;
}
int32_t nb_clock_snapshot(uint8_t *out, size_t len) { return nb_clock_read(out, len); }
extern "C" uint8_t nb_clock_write(uint8_t first, const uint8_t* bytes, size_t count) {
    if (first != 0 || count != 7 || !bytes || bytes[3] < 1 || bytes[3] > 7) return 0;
    for (size_t i = 0; i < count; ++i) {
        if ((bytes[i] >> 4) > 9 || (bytes[i] & 15) > 9) return 0;
    }
    const salamander::a4::ClockTime time{
        uint16_t(2000 + decimal(bytes[6])), decimal(bytes[5]), decimal(bytes[4]),
        uint8_t(bytes[3] - 1), decimal(bytes[2]), decimal(bytes[1]), decimal(bytes[0]),
    };
    return salamander::a4::write_clock(time) == ESP_OK;
}
#else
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
#endif
uint32_t nb_capture_power_press(uint32_t state[2]) {
#if FREEINK_DEVICE_EEGO_A4
    (void)state;
    return 1;
#else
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
#endif
}
uint32_t nb_power_press_requested(uint32_t state[2]) {
#if FREEINK_DEVICE_EEGO_A4
    (void)state;
    return 0;
#else
    // A held tap can finish debouncing without another GPIO interrupt.
    const auto mask = portSET_INTERRUPT_MASK_FROM_ISR();
    capture_power_edge(state);
    const bool requested = static_cast<volatile uint32_t *>(state)[0] == NB_POWER_CAPTURED;
    portCLEAR_INTERRUPT_MASK_FROM_ISR(mask);
    return requested;
#endif
}
uint32_t nb_finish_power_capture(uint32_t state[2]) {
#if !FREEINK_DEVICE_EEGO_A4
    gpio_isr_handler_remove(power_pin);
    gpio_set_intr_type(power_pin, GPIO_INTR_DISABLE);
#endif
    return nb_power_press_requested(state);
}
#if defined(NEWT_DEV_USB) && NEWT_DEV_USB
int32_t nb_dev_sleep_timer(void) { return esp_sleep_enable_timer_wakeup(5'000'000); }
#endif
uint32_t nb_arm_power_wake(void) {
#if FREEINK_DEVICE_EEGO_A4
    const auto pin = static_cast<gpio_num_t>(BoardConfig::EEGO_A4.input.power);
    const bool armed = rtc_gpio_init(pin) == ESP_OK &&
        rtc_gpio_set_direction(pin, RTC_GPIO_MODE_INPUT_ONLY) == ESP_OK &&
        rtc_gpio_pullup_dis(pin) == ESP_OK && rtc_gpio_pulldown_en(pin) == ESP_OK &&
        esp_sleep_enable_ext1_wakeup(1ULL << pin, ESP_EXT1_WAKEUP_ANY_HIGH) == ESP_OK;
    if (!armed) {
        rtc_gpio_deinit(pin);
        pinMode(pin, INPUT_PULLDOWN);
    }
    return armed;
#else
    return freeink::PowerManager::armPowerButtonWakeup();
#endif
}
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
