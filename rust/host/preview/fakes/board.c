/* SPDX-License-Identifier: MIT
 * HOST PREVIEW FAKE ONLY. The X3 board natives the real firmware calls, over
 * one preview folder ($NEWT_PREVIEW_DIR). Never compiled into firmware.
 *
 * The panel keeps the last refreshed native frame; boot facts, the clock and
 * battery come from files the driver (tools/rust_preview.py) writes; retained
 * words survive a restart or a sleep through retained.bin, as RTC memory does.
 * Sleep and restart end this process; the driver relaunches it as the next boot.
 */
#include "board.h"
#include "hardware.h"
#include "frame_check.h"
#include "sleep_power_edge.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "fixture.h"
#include "display_dimensions.h"

/* ports.c */
void preview_settle_reset(void);
void preview_trace_panel(const char *operation);
void preview_finish(int code, const char *reason);

static uint8_t pixels[PREVIEW_FRAME_BYTES]; /* The panel's native frame buffer. */
static uint8_t shown[PREVIEW_FRAME_BYTES];  /* What the last refresh put on glass. */
static int lent, refreshed, gray_failed;
static unsigned binary_updates;
static uint32_t millis_value = 1000;

/* Every refresh is a capture point: the preview shows the last one. */
const uint8_t *preview_panel(int *valid) { *valid = refreshed; return shown; }
void preview_advance(uint32_t ms) { millis_value += ms; }

int32_t nb_select_x3(void *d) {
    if (!d) return NB_NULL;
#ifdef NEWT_PREVIEW_A4
    extern void preview_a4_select(void);
    preview_a4_select();
#endif
    return NB_OK;
}
void nb_release_sd(void) {}
#ifdef NEWT_PREVIEW_A4
uint8_t nb_a4_sample_vcom(void *display) {
    (void)display;
    if (preview_conf_is("a4.boot.trace", "1")) preview_trace_panel("sample");
    const uint8_t sample = (uint8_t)preview_conf_long("a4.vcom", 0);
    if (preview_conf("a4.vcom")) {
        FILE *file = fopen(preview_path("vcom.txt"), "a");
        if (file) { fprintf(file, "sample %u\n", sample); fclose(file); }
    }
    return sample;
}
void nb_a4_set_vcom(void *display, uint8_t value) {
    (void)display;
    if (preview_conf_is("a4.boot.trace", "1")) preview_trace_panel("vcom");
    if (preview_conf("a4.vcom")) {
        FILE *file = fopen(preview_path("vcom.txt"), "a");
        if (file) { fprintf(file, "apply %u\n", value); fclose(file); }
    }
}
void nb_a4_controller_idle(void) {}
void preview_a4_paint(void);
#endif
/* E-ink keeps its picture without power: a boot starts with the last one. */
int32_t nb_acquire_panel(void *d, struct nb_probe *p) {
    if (!d || !p) return NB_NULL;
    *p = (struct nb_probe){{0xa1, 0xb2, 0xc3}, 0xfe, 1, 0, 0};
    FILE *file = fopen(preview_path("panel.bin"), "rb");
    if (file) { refreshed = fread(shown, sizeof shown, 1, file) == 1; fclose(file); }
    return NB_OK;
}
void preview_io_call(const char *operation, int32_t fd, const char *path);
int32_t nb_mount_sd(void) {
    preview_io_call("card-mount", -1, "/newt-sd/");
    if (preview_conf_is("card.mount.trace", "1")) {
        FILE *file = fopen(preview_path("mounts.txt"), "a");
        if (file) { fputs("mount\n", file); fclose(file); }
    }
    if ((long)preview_script_step() < preview_conf_long("card.insert-at", 0)) return NB_IO;
    if (preview_conf_long("card.remove-at", -1) >= 0
        && (long)preview_script_step() >= preview_conf_long("card.remove-at", -1)) return NB_IO;
    return preview_conf_is("card.absent", "1") ? NB_IO : NB_OK;
}
int32_t nb_input_begin(void *i) {
    if (!i) return NB_NULL;
#ifdef NEWT_PREVIEW_A4
    extern int preview_a4_begin(void);
    if (!preview_conf_is("a4.touch.degraded", "1")) (void)preview_a4_begin();
#endif
    return NB_OK;
}
int32_t nb_frame(void *d, struct nb_frame *out) {
    if (!out) return NB_NULL;
    *out = (struct nb_frame){0};
    if (!d || lent) return NB_NULL;
    preview_trace_panel("frame");
    *out = (struct nb_frame){pixels, sizeof pixels, PREVIEW_NATIVE_WIDTH, PREVIEW_NATIVE_HEIGHT, PREVIEW_STRIDE};
    return NB_OK;
}
int32_t nb_lend_build(void *d, struct nb_storage *out) {
    if (!out) return NB_NULL;
    *out = (struct nb_storage){0};
    if (!d || lent) return NB_NULL;
    preview_trace_panel("lend");
    lent = 1;
    *out = (struct nb_storage){pixels, sizeof pixels};
    return NB_OK;
}
void nb_return_build(void *d) {
    (void)d;
    memset(pixels, 0xff, sizeof pixels);
    lent = 0;
}
int32_t nb_update(void *d, uint32_t mode, uint32_t off) {
    if (!d || lent) return NB_NULL;
#ifdef NEWT_PREVIEW_A4
    if (mode == 3) {
        preview_trace_panel("reading-wake");
        mode = 0;
    }
#endif
    if (mode > 2 || off > 1) return NB_MODE;
    ++binary_updates;
    const long fail_at = preview_conf_long("panel.update.fail-at", 0);
    if (fail_at > 0 && binary_updates == (unsigned)fail_at) return NB_IO;
#ifdef NEWT_PREVIEW_A4
    preview_a4_paint();
    preview_trace_panel(mode == 2 ? "binary-fast" : mode == 1 ? "binary-half" : "binary-full");
#endif
    if (preview_conf_long("cover.usb.pause_ms", 0))
        preview_advance((uint32_t)preview_conf_long("cover.paint_ms", 400));
    memcpy(shown, pixels, sizeof shown);
    refreshed = 1;
    gray_failed = 0;
    preview_settle_reset();
    extern void preview_add_books_refresh(void) __attribute__((weak));
    if (preview_add_books_refresh) preview_add_books_refresh();
    return NB_OK;
}
/* "panel.sleep=io" fails the deep sleep, as a panel whose BUSY timed out does. */
int32_t nb_panel_sleep(void *d) {
    if (!d) return NB_NULL;
    preview_trace_panel("sleep");
    return preview_conf_is("panel.sleep", "io") ? NB_IO : NB_OK;
}
/* Binary-only by default. gray.direct.fail=copy-lsb|copy-msb|display injects
 * an unconfirmed transaction to exercise caller B/W recovery. */
static int direct_panel(void) {
    return preview_conf("gray.direct.fail") || preview_conf_is("gray.direct", "1");
}
int32_t nb_gray_encoding(void *display, uint32_t mode, uint32_t *out) {
    if (!display || !out || mode > 2) return NB_NULL;
    *out = (mode == 2 && direct_panel()) ? 2u : 0u;
    return NB_OK;
}
int32_t nb_gray_base(void *display, uint32_t mode, uint32_t binary, uint32_t refresh, uint32_t off, uint32_t *accepted) {
    if (!display || !accepted) return NB_NULL;
    if (mode > 2 || binary > 1 || refresh > 2 || off > 1) return NB_MODE;
    preview_trace_panel("gray-base");
    *accepted = (mode == 2 && direct_panel() && !gray_failed) ? 1u : 0u;
    return NB_OK;
}
int32_t nb_gray_copy(void *display, uint32_t plane, const uint8_t *bytes, size_t length) {
    if (!display) return NB_NULL;
    if (plane > 1) return NB_MODE;
    if (bytes && length != sizeof pixels) return NB_LENGTH;
#ifdef NEWT_PREVIEW_A4
    if (preview_conf_is("a4.gray.capture", "1")) {
        FILE *file = fopen(preview_path(plane ? "gray-msb.bin" : "gray-lsb.bin"), "wb");
        if (!file) return NB_IO;
        int copied = fwrite(bytes ? bytes : pixels, sizeof pixels, 1, file) == 1;
        if (fclose(file) != 0 || !copied) return NB_IO;
    }
#endif
    preview_trace_panel(plane == 0 ? "gray-copy-lsb" : "gray-copy-msb");
    if (gray_failed
        || (plane == 0 && preview_conf_is("gray.direct.fail", "copy-lsb"))
        || (plane == 1 && preview_conf_is("gray.direct.fail", "copy-msb"))) {
        gray_failed = 1;
        return NB_IO;
    }
    return NB_OK;
}
int32_t nb_gray_display(void *display, uint32_t off) {
    if (!display) return NB_NULL;
    if (off > 1) return NB_MODE;
#ifdef NEWT_PREVIEW_A4
    preview_a4_paint();
#endif
    preview_trace_panel("gray-display");
    if (gray_failed || preview_conf_is("gray.direct.fail", "display")) {
        gray_failed = 1;
        return NB_IO;
    }
    /* Home sends MSB last. Keep that plane for the binary preview. */
    memcpy(shown, pixels, sizeof shown);
    refreshed = 1;
    preview_settle_reset();
    return NB_OK;
}
int32_t nb_gray_binary_focus(void *display, uint32_t mask, uint32_t off, uint32_t *accepted) {
    (void)mask;
    if (!display || !accepted) return NB_NULL;
    if (off > 1) return NB_MODE;
    *accepted = 0;
    return NB_OK;
}
int32_t nb_gray_cleanup_frame(void *display) { return display ? NB_OK : NB_NULL; }

uint32_t nb_millis(void) { return millis_value; }
uint32_t nb_micros(void) { return millis_value * 1000u; }
void nb_delay_ms(uint32_t ms);  /* ports.c: the idle hook. */

#ifndef NEWT_PREVIEW_A4
/* Virtual A4 links the production nb_clock_* ABI directly from a4_clock.cpp.
 * X3's DS3231 registers (16 bytes, UTC) stay frozen for the whole run so a
 * preview never depends on how long its fake time ran. */
static int32_t clock_bytes(uint8_t *out, size_t len) {
    if (!out) return NB_NULL;
    if (len != 16) return NB_LENGTH;
    memset(out, 0, len);
    FILE *file = fopen(preview_path("clock.bin"), "rb");
    if (!file) return NB_IO;
    size_t got = fread(out, 1, len, file);
    fclose(file);
    return got == len ? NB_OK : NB_IO;
}
int32_t nb_clock_read(uint8_t *out, size_t len) { return clock_bytes(out, len); }
int32_t nb_clock_snapshot(uint8_t *out, size_t len) { return clock_bytes(out, len); }
/* A set clock (the online check's Date) lands in the same registers. */
uint8_t nb_clock_write(uint8_t first, const uint8_t *bytes, size_t count) {
    uint8_t registers[16];
    if (first + count > sizeof registers) return 0;
    if (clock_bytes(registers, sizeof registers) != NB_OK) memset(registers, 0, sizeof registers);
    memcpy(registers + first, bytes, count);
    FILE *file = fopen(preview_path("clock.bin"), "wb");
    if (!file) return 0;
    int written = fwrite(registers, sizeof registers, 1, file) == 1;
    return (uint8_t)((fclose(file) == 0) & written);
}
#endif

/* boot.txt names this boot: power-on (default), software, or deep-sleep. */
int preview_boot_kind(void) {
    char kind[16] = {0};
    FILE *file = fopen(preview_path("boot.txt"), "r");
    if (file) { if (!fgets(kind, sizeof kind, file)) kind[0] = 0; fclose(file); }
    return strncmp(kind, "software", 8) == 0 ? 1 : strncmp(kind, "deep-sleep", 10) == 0 ? 2 : 0;
}
int32_t nb_boot(struct nb_boot *out) {
    if (!out) return NB_NULL;
    switch (preview_boot_kind()) {
    case 1: *out = (struct nb_boot){3, 0, 0, 0}; break;  /* ESP_RST_SW */
#ifdef NEWT_PREVIEW_A4
    case 2: *out = (struct nb_boot){8, (uint32_t)preview_conf_long("wake.cause", 3), 0, 1}; break;  /* ESP_RST_DEEPSLEEP, EXT1 wake */
#else
    case 2: *out = (struct nb_boot){8, 7, 0, 1}; break;  /* ESP_RST_DEEPSLEEP, GPIO wake */
#endif
    default: *out = (struct nb_boot){1, 0, 1, 0}; break; /* ESP_RST_POWERON */
    }
    return NB_OK;
}

/* RTC memory: zero after power-on, kept across restart and deep sleep. */
struct retained_regions { uint32_t *sleep; size_t sleep_words; uint32_t *sd; size_t sd_words; };
#ifdef NEWT_PREVIEW_A4
static uint32_t retained[17 + 35 + 2];
uint64_t nb_a4_exchange_sleep_frame(uint64_t value) {
    uint64_t previous;
    memcpy(&previous, retained + 52, sizeof previous);
    memcpy(retained + 52, &value, sizeof value);
    return previous;
}
#else
static uint32_t retained[17 + 35];
#endif
static int retained_loaded;
int32_t nb_retained_words(struct retained_regions *out) {
    if (!retained_loaded) {
        retained_loaded = 1;
        FILE *file = preview_boot_kind() ? fopen(preview_path("retained.bin"), "rb") : NULL;
        if (file) {
            if (fread(retained, sizeof retained, 1, file) != 1) memset(retained, 0, sizeof retained);
            fclose(file);
        }
    }
    *out = (struct retained_regions){retained, 17, retained + 17, 35};
    return NB_OK;
}
void preview_save_retained(void) {
    FILE *file = fopen(preview_path("retained.bin"), "wb");
    if (!file || fwrite(retained, sizeof retained, 1, file) != 1) { perror("retained.bin"); exit(70); }
    fclose(file);
}

size_t nsc_write(const uint8_t *data, size_t length);
static uint32_t *power_capture;
uint32_t nb_capture_power_press(uint32_t state[2]) {
    power_capture = state;
    return 1;
}
void nb_wait_power_release(void) {
    if (!power_capture || !preview_conf("sleep.power_edge")) return;
    nb_sample_power_edge(power_capture, 0, 10000);
    nb_sample_power_edge(power_capture, 1, 10500);
    nb_sample_power_edge(power_capture, 0, 11000);
}
uint32_t nb_arm_power_wake(void) {
    if (preview_conf_is("sleep.refuse_wake", "1")) {
        static const uint8_t line[] = "Preview wake arm: refused\n";
        nsc_write(line, sizeof(line) - 1);
        return 0;
    }
    const int tap_bounce = preview_conf_is("sleep.power_edge", "tap-bounce");
    if (power_capture && (tap_bounce || preview_conf_is("sleep.power_edge", "tap"))) {
        nb_sample_power_edge(power_capture, 1, 50000);
        if (tap_bounce) {
            nb_sample_power_edge(power_capture, 0, 50200);
            nb_sample_power_edge(power_capture, 1, 50400);
        }
        nb_sample_power_edge(power_capture, 0, 100000);
    }
    return 1;
}
int preview_sleep_wake_tap(void) {
    if (!power_capture || power_capture[0] == NB_POWER_CAPTURED) return 0;
    nb_sample_power_edge(power_capture, 0, 10000);
    nb_sample_power_edge(power_capture, 1, 20000);
    nb_sample_power_edge(power_capture, 0, 30000);
    return power_capture[0] == NB_POWER_CAPTURED;
}
uint32_t nb_power_press_requested(uint32_t state[2]) {
    return state[0] == NB_POWER_CAPTURED;
}
uint32_t nb_finish_power_capture(uint32_t state[2]) {
    power_capture = NULL;
    return state[0] == NB_POWER_CAPTURED;
}
#if defined(NEWT_DEV_USB) && NEWT_DEV_USB
int32_t nb_dev_sleep_timer(void) {
    static const uint8_t line[] = "Preview sleep timer armed\n";
    nsc_write(line, sizeof(line) - 1);
    return 0;
}
#endif
void nb_power_down_rails(void) {
#ifdef NEWT_PREVIEW_A4
    extern void preview_a4_sleep(void);
    preview_a4_sleep();
#endif
}
/* Battery sleep is a power-off on the X3; the driver's "wake" is the next boot. */
int32_t nb_try_sleep(void) { preview_finish(0, "sleep"); return 0; }
void nb_restart(void) { preview_finish(75, "restart"); }

/* --telemetry sample is an invented battery; unknown reads nothing. */
int32_t nb_hw_read_battery(struct nb_hw_battery *out) {
    if (!out) return NB_HW_NULL;
    *out = (struct nb_hw_battery){0};
#ifdef NEWT_PREVIEW_A4
    if (preview_conf("a4.battery.sequence")) {
        static size_t seq_step;
        const char *seq = preview_conf("a4.battery.sequence");
        long percentage = -1;
        size_t index = 0;
        const char *p = seq;
        while (*p) {
            char *end = NULL;
            long value = strtol(p, &end, 10);
            if (end == p) break;
            percentage = value;
            if (index == seq_step) break;
            ++index;
            if (*end != ',') break;
            p = end + 1;
        }
        ++seq_step;
        *out = (struct nb_hw_battery){(uint16_t)(percentage >= 0 ? percentage : 0), 0,
            percentage >= 0, 0, 1, preview_conf_is("add-books.charging", "on")};
        return NB_HW_OK;
    }
#endif
    if (preview_conf("add-books.battery")) {
        long percentage = preview_conf_long("add-books.battery", -1);
        FILE *gauge = fopen(preview_path("add-books-gauge.txt"), "r");
        if (gauge) {
            long sample;
            if (fscanf(gauge, "%ld", &sample) == 1) percentage = sample;
            fclose(gauge);
        }
        *out = (struct nb_hw_battery){(uint16_t)percentage, 0, percentage >= 0, 0, 1,
            preview_conf_is("add-books.charging", "on")};
    } else if (getenv("NEWT_PREVIEW_ADD_BOOKS")) {
        *out = (struct nb_hw_battery){73, 0, 1, 0, 1, 0};
    } else if (preview_conf_is("telemetry", "sample"))
        *out = (struct nb_hw_battery){73, 3990, 1, 1, 1, 0};
    return NB_HW_OK;
}
int32_t nb_hw_free_heap(uint32_t *out) { *out = (uint32_t)preview_conf_long("heap.free", 172032); return NB_HW_OK; }
int32_t nb_hw_min_free_heap(uint32_t *out) { *out = 150000; return NB_HW_OK; }
int32_t nb_hw_largest_heap_block(uint32_t *out) {
    long after = preview_conf_long("heap.largest.after", 0);
    *out = (uint32_t)((long)preview_script_step() >= after ? preview_conf_long("heap.largest", 110592) : 110592);
    return NB_HW_OK;
}
int32_t nb_hw_current_task_stack_low(uint32_t *out) { *out = 4096; return NB_HW_OK; }
int32_t nb_hw_factory_mac(struct nb_hw_factory_mac *out) {
    *out = (struct nb_hw_factory_mac){0, {0x02, 0x4e, 0x45, 0x57, 0x54, 0x01}};
    return NB_HW_OK;
}
int32_t nb_hw_random_word(uint32_t *out) { *out = 42; return NB_HW_OK; }
/* Console gates: the host serial stays one log either way. */
void nb_allow_reading_crash_output(void) { preview_update_trace("console", "allow"); }
void nb_withhold_console(void) { preview_update_trace("console", "withhold"); }
