/* SPDX-License-Identifier: MIT
 * HOST PREVIEW FAKE ONLY. Input, NVS, serial and card-listing natives for the
 * real firmware, over one preview folder ($NEWT_PREVIEW_DIR):
 *
 *   script.txt    codes still to play: buttons 0-6, 7 (a minute with no press),
 *                 8 then a queued button, or 9 then a button during page caching
 *   fixture.conf  key=value lines (fixture.c)
 *   card/         the SD card, as /newt-sd
 *   nvs/NS/KEY    one NVS blob per file
 *   panel.bin     the panel's last native frame (e-ink keeps it over a boot)
 *   frame.pbm     that frame as the firmware's logical picture
 *   receipt.txt   the firmware's own DEV USB replies at the end of the run
 *   exit.txt      why the run ended: idle, sleep, restart, freeze or power-cut
 *
 * Input runs the firmware's real producer task as a coroutine: a scripted
 * press is one input poll that sees that button held. Ordinary presses wait
 * for SETTLE_MS with no refresh, press or card I/O; code 9 waits for a page
 * producer yield. After the last press settles, the fake connects as a DEV USB host
 * and asks the firmware for its DIAG, STATUS and FRAME replies, as tools/dev-usb.py
 * does on a device, then ends the run. Nothing here decides what a screen is.
 *
 * "usb.live=PORT" instead joins the DEV USB wire to a loopback host for the
 * whole boot, paced by real time; the run ends when that host hangs up.
 */
#include <arpa/inet.h>
#include <dirent.h>
#include <malloc.h>
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <ucontext.h>
#include <unistd.h>
#include "native_io.h"
#include "fixture.h"
#include "display_dimensions.h"

#define SETTLE_MS 4000u
/* Fake time a step may take to settle before the run is a fake bug. */
#define RUN_LIMIT_MS (30u * 60u * 1000u)
#define WAIT_MINUTE 7
#define QUEUED 8
#define DURING_PRODUCER 9

uint32_t nb_millis(void);
void preview_advance(uint32_t ms);
const uint8_t *preview_panel(int *valid);
void preview_save_retained(void);

char *fixture_path(const char *path) {
    static char mapped[4][4096];
    static unsigned next;
    if (strncmp(path, "/newt-sd", 8) != 0) { fprintf(stderr, "path outside the card: %s\n", path); abort(); }
    char *out = mapped[next++ % 4];
    snprintf(out, 4096, "%s%s", preview_path("card"), path + 8);
    return out;
}
void fixture_unexpected(const char *name) {
    fprintf(stderr, "unexpected host peripheral: %s\n", name);
    abort();
}

/* ---- the script ---- */
static uint8_t script[1024];
static size_t script_count, script_next;
static int card_out, card_returned;
static int script_loaded, producer_active;
static FILE *serial_log;
enum work_operation {
    CARD_OPEN, CARD_READ, CARD_WRITE, CARD_SYNC, PANEL_REFRESH,
    CARD_LIST, CARD_ENTRY, WORK_OPERATIONS
};
static unsigned work[WORK_OPERATIONS];

static void trace_card_work(const char *phase, const unsigned *before) {
    fprintf(serial_log, "Preview card: phase=%s step=%zu reads=%u opens=%u lists=%u entries=%u\n",
            phase, script_next, work[CARD_READ] - before[CARD_READ], work[CARD_OPEN] - before[CARD_OPEN],
            work[CARD_LIST] - before[CARD_LIST], work[CARD_ENTRY] - before[CARD_ENTRY]);
}
void preview_title_lookup(uint32_t begin) {
    static unsigned before[WORK_OPERATIONS];
    if (!serial_log || !preview_conf_is("card.work", "1")) return;
    if (begin) memcpy(before, work, sizeof before);
    else trace_card_work("title", before);
}
static void trace_work_through_paint(void) {
    if (work[PANEL_REFRESH] == 1 && serial_log && preview_conf_is("work.trace.first-paint", "1"))
        fprintf(serial_log, "Preview first paint: step=%zu opens=%u reads=%u writes=%u syncs=%u refreshes=%u\n",
                script_next, work[CARD_OPEN], work[CARD_READ], work[CARD_WRITE], work[CARD_SYNC], work[PANEL_REFRESH]);
}

static void trace_work(void) {
    static const unsigned zero[WORK_OPERATIONS];
    if (serial_log && preview_conf_is("card.work", "1")) trace_card_work("step", zero);
    if (serial_log && preview_conf_is("work.trace", "1"))
        fprintf(serial_log, "Preview work: step=%zu opens=%u reads=%u writes=%u syncs=%u refreshes=%u\n",
                script_next, work[CARD_OPEN], work[CARD_READ], work[CARD_WRITE], work[CARD_SYNC], work[PANEL_REFRESH]);
    memset(work, 0, sizeof work);
}
static void load_script(void) {
    if (script_loaded) return;
    script_loaded = 1;
    FILE *file = fopen(preview_path("script.txt"), "r");
    unsigned code;
    while (file && script_count < sizeof script && fscanf(file, "%u", &code) == 1) script[script_count++] = (uint8_t)code;
    if (file) fclose(file);
}

/* ---- ending a run ---- */
static void write_file(const char *name, const void *data, size_t length) {
    FILE *file = fopen(preview_path(name), "wb");
    if (!file || fwrite(data, 1, length, file) != length || fclose(file) != 0) { perror(name); exit(70); }
}
/* frame.pbm: the panel as the firmware's logical frame (one is black), in
 * the orientation its last DEV FRAME reply named; portrait when the run ended
 * without one (sleep, restart, freeze), as every system screen is. */
enum { PORTRAIT, LANDSCAPE_CCW, LANDSCAPE_CW };
static int shown = PORTRAIT;
static uint8_t reversed_bits(uint8_t byte) {
    uint8_t out = 0;
    for (int bit = 0; bit < 8; ++bit) if (byte & (1u << bit)) out |= (uint8_t)(0x80u >> bit);
    return out;
}
static void write_frame(const uint8_t *panel) {
    static uint8_t logical[PREVIEW_FRAME_BYTES];
    unsigned width = PREVIEW_NATIVE_WIDTH, height = PREVIEW_NATIVE_HEIGHT;
    if (shown == LANDSCAPE_CCW) {
        for (size_t i = 0; i < sizeof logical; ++i) logical[i] = (uint8_t)~panel[i];
    } else if (shown == LANDSCAPE_CW) {
        /* frame.rs: clockwise is the native raster turned half a turn. */
        for (size_t i = 0; i < sizeof logical; ++i) logical[i] = (uint8_t)~reversed_bits(panel[sizeof logical - 1 - i]);
    } else {
        width = PREVIEW_NATIVE_HEIGHT;
        height = PREVIEW_NATIVE_WIDTH;
        memset(logical, 0, sizeof logical);
        /* frame.rs to_native_frame: logical (x, y) is native (y, height - 1 - x). */
        for (size_t row = 0; row < PREVIEW_NATIVE_HEIGHT; ++row)
            for (size_t column = 0; column < PREVIEW_NATIVE_WIDTH; ++column)
                if (!(panel[row * PREVIEW_STRIDE + column / 8] & (0x80 >> (column % 8)))) {
                    size_t at = column * width + (width - 1 - row);
                    logical[at / 8] |= (uint8_t)(0x80 >> (at % 8));
                }
    }
    FILE *file = fopen(preview_path("frame.pbm"), "wb");
    if (!file || fprintf(file, "P4\n%u %u\n", width, height) < 0 || fwrite(logical, 1, sizeof logical, file) != sizeof logical || fclose(file) != 0) {
        perror("frame.pbm");
        exit(70);
    }
}
void preview_finish(int code, const char *reason) {
    int valid;
    const uint8_t *panel = preview_panel(&valid);
    if (valid) { write_file("panel.bin", panel, PREVIEW_FRAME_BYTES); write_frame(panel); }
    preview_save_retained();
    trace_work();
    FILE *rest = fopen(preview_path("script.txt"), "w");
    for (size_t i = script_next; rest && i < script_count; ++i) fprintf(rest, "%u\n", script[i]);
    if (rest) fclose(rest);
    write_file("exit.txt", reason, strlen(reason));
    fflush(NULL);
    exit(code);
}
/* A worker's freeze point: the panel shows an in-flight page. */
void preview_freeze(void) { preview_finish(0, "freeze"); }

/* ---- the input owner: native atoms, queue and the producer coroutine ---- */
struct event { uint32_t ticket; uint8_t button; };
static struct owner {
    uint32_t atoms[2];
    struct event queue[32];
    size_t head, count;
    uint8_t gate_pending;
} owner;
static ucontext_t ui_context, task_context;
static int task_started, task_suspended, in_task, held = -1;
static uint32_t settled;

static unsigned refreshes, first_refresh_after_open_back, physical_received;
uint8_t np_send_ticket(void *queue, uint32_t ticket, uint8_t button);
static uint32_t final_press_paint_at;
static uint32_t step_paint_at;
static int step_painted;
static void press_buttons(void);
#ifdef NEWT_PREVIEW_A4
static int play_touch_step(void);
#endif
static void trace_card(const char *operation, const char *path);
void preview_trace_panel(const char *operation);
/* "refresh.press=N": refresh N of this boot also presses "card.button", as a
 * hand would while the panel updates. On A4, "refresh.touch=N" plays the next
 * scripted touch step during refresh N instead. */
void preview_settle_reset(void) {
    settled = 0;
    ++refreshes;
    ++work[PANEL_REFRESH];
    trace_work_through_paint();
    if (!step_painted) step_painted = 1, step_paint_at = nb_millis();
    if (!final_press_paint_at && script_next && script_next == script_count)
        final_press_paint_at = nb_millis();
    if (preview_conf_is("card.trace.paint", "1")) trace_card("paint", "/newt-sd/Newt");
    preview_trace_panel("refresh");
    if (refreshes == (unsigned)preview_conf_long("refresh.press", 0)) press_buttons();
#ifdef NEWT_PREVIEW_A4
    if (refreshes == (unsigned)preview_conf_long("refresh.touch", 0)) {
        const long delay_ms = preview_conf_long("refresh.touch-delay-ms", 0);
        if (delay_ms > 0) preview_advance((uint32_t)delay_ms);
        load_script();
        play_touch_step();
    }
#endif
    if (refreshes == (unsigned)preview_conf_long("refresh.synthetic", 0))
        np_send_ticket(NULL, 1, 1);
    if (refreshes == (unsigned)preview_conf_long("refresh.freeze", 0)) preview_freeze();
    if (refreshes == (unsigned)preview_conf_long("refresh.delay-at", 0))
        preview_advance((uint32_t)preview_conf_long("refresh.delay-ms", 0));
    /* "freeze=open.back": the first refresh after open.back's press. */
    if (first_refresh_after_open_back && refreshes >= first_refresh_after_open_back) preview_freeze_at("open.back");
}

uint32_t np_owner_with_deferred(uint32_t (*body)(void *, void *), void *argument) { return body(&owner, argument); }
uint8_t np_owner_create_queue(void *o) { (void)o; return 1; }
uint32_t np_owner_with(uint32_t (*body)(void *, void *), void *argument) { return body(&owner, argument); }
void *np_owner_state(void *o) { return ((struct owner *)o)->atoms; }
void *np_owner_dropped(void *o) { return ((struct owner *)o)->atoms + 1; }
void *np_owner_queue(void *o) { return &((struct owner *)o)->queue; }
void *np_owner_gate(void *o) { return &((struct owner *)o)->gate_pending; }
uint8_t np_owner_start(void *o, void (*entry)(void *), void *context) {
    (void)o;
    static uint8_t stack[1 << 20];
    if (getcontext(&task_context)) return 0;
    task_context.uc_stack.ss_sp = stack;
    task_context.uc_stack.ss_size = sizeof stack;
    task_context.uc_link = NULL; /* The producer never returns. */
    makecontext(&task_context, (void (*)(void))entry, 1, context);
    task_started = 1;
    in_task = 1;
    swapcontext(&ui_context, &task_context); /* Its first poll, nothing held. */
    return 1;
}
uint8_t np_owner_suspend(void *o) { (void)o; task_suspended = 1; return 1; }
void np_owner_resume(void *o) { (void)o; task_suspended = 0; }
uint32_t np_atomic_load(uint32_t *a) { return *a; }
uint32_t np_atomic_exchange(uint32_t *a, uint32_t b) { uint32_t old = *a; *a = b; return old; }
uint32_t np_atomic_add(uint32_t *a, uint32_t b) { uint32_t old = *a; *a += b; return old; }
uint32_t np_atomic_sub(uint32_t *a, uint32_t b) { uint32_t old = *a; *a -= b; return old; }
uint32_t np_atomic_or(uint32_t *a, uint32_t b) { uint32_t old = *a; *a |= b; return old; }
uint32_t np_atomic_and(uint32_t *a, uint32_t b) { uint32_t old = *a; *a &= b; return old; }
uint8_t np_atomic_cas_weak(uint32_t *a, uint32_t *expected, uint32_t b) {
    if (*a == *expected) { *a = b; return 1; }
    *expected = *a;
    return 0;
}
uint8_t *np_gate_enter(void *gate) { return gate; }
void np_gate_exit(void *gate) { (void)gate; }

/* The producer's view of the buttons: only the scripted one is held. */
void np_update(void *input) { (void)input; }
uint8_t np_physical_power(void *input) { (void)input; return 0; }
uint8_t np_logical_power(void *input) { (void)input; return 0; }
uint8_t np_confirm_down(void *input) { (void)input; return held == 1 || held == 254; }
uint8_t np_pressed(void *input, uint8_t button) { (void)input; return held == button; }
static uint8_t push(struct event event, int front) {
    if (owner.count == 32) return 0;
    if (front) { owner.head = (owner.head + 31) % 32; owner.queue[owner.head] = event; }
    else owner.queue[(owner.head + owner.count) % 32] = event;
    owner.count++;
    return 1;
}
uint8_t np_tail(void *queue, uint8_t button) { (void)queue; return push((struct event){0, button}, 0); }
uint8_t np_front_wait(void *queue, uint8_t button) { (void)queue; return push((struct event){0, button}, 1); }
uint8_t np_send_ticket(void *queue, uint32_t ticket, uint8_t button) { (void)queue; return push((struct event){ticket, button}, 0); }
uint8_t np_receive(void *queue, struct event *event) {
    (void)queue;
    if (!owner.count) return 0;
    *event = owner.queue[owner.head];
    owner.head = (owner.head + 1) % 32;
    owner.count--;
    if (event->ticket == 0) physical_received++;
    if (event->ticket == 0 && preview_conf_is("card.trace.time", "1"))
        trace_card("physical", preview_conf("card.trace"));
    return 1;
}
uint8_t np_peek(void *queue, struct event *event) {
    (void)queue;
    if (!owner.count) return 0;
    *event = owner.queue[owner.head];
    return 1;
}
uint8_t np_pending(void *queue) { (void)queue; return owner.count != 0; }

/* ---- DEV USB host: HELLO, then DIAG, STATUS and FRAME, as tools/dev-usb.py asks ---- */
static int connected;
/* Optional wire input. While RX is masked these bytes are in the hardware
 * path, so a regression to the SDK queue cannot accidentally pass the test. */
static struct usb_input {
    uint8_t bytes[4096];
    size_t length, next;
} first_input, later_input;
static uint32_t last_fixture_byte_ms;
static int usb_masked, usb_fixture, usb_result_sent;
static void load_usb(struct usb_input *input, const char *name) {
    FILE *file = fopen(preview_path(name), "rb");
    if (!file) return;
    input->length = fread(input->bytes, 1, sizeof input->bytes, file);
    fclose(file);
}
/* Fake time runs this many times faster than a live host's clock. */
#define LIVE_SPEED 10u
static int live = -1, live_ended;
static void open_live(void) {
    const long port = preview_conf_long("usb.live", 0);
    if (!port) return;
    struct sockaddr_in address = {
        .sin_family = AF_INET, .sin_port = htons((uint16_t)port), .sin_addr.s_addr = htonl(INADDR_LOOPBACK),
    };
    live = socket(AF_INET, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (live < 0 || connect(live, (struct sockaddr *)&address, sizeof address)) { perror("usb.live"); exit(70); }
}
static struct usb_input *live_wire(void) {
    static struct usb_input wire;
    if (wire.next < wire.length) return &wire;
    const ssize_t count = recv(live, wire.bytes, sizeof wire.bytes, MSG_DONTWAIT);
    wire.next = 0;
    wire.length = count > 0 ? (size_t)count : 0;
    if (count == 0 || (count < 0 && errno != EAGAIN && errno != EINTR)) live_ended = 1;
    return wire.length ? &wire : NULL;
}
static struct usb_input *wire_input(void) {
    if (live >= 0) return live_wire();
    if (first_input.next < first_input.length) return &first_input;
    if (later_input.next < later_input.length
        && physical_received >= (unsigned)preview_conf_long("usb.later-after", 0)
        && (later_input.next || nb_millis() - last_fixture_byte_ms
            >= (uint32_t)preview_conf_long("usb.later-gap-ms", 0))
        && nb_millis() >= (uint32_t)preview_conf_long("usb.later-ms", 0)) return &later_input;
    return NULL;
}
static void trace_usb_mask(const char *state) {
    if (!usb_fixture) return;
    FILE *trace = fopen(preview_path("usb-mask.txt"), "a");
    if (trace) { fprintf(trace, "%s\n", state); fclose(trace); }
}
static char request[128];
static size_t request_length, request_next;
static char line[1024];
static size_t line_length;
static unsigned long dev_boot, dev_session;
static int dev_step;
static uint32_t observed_at;
static FILE *receipt;
static void ask(const char *text) {
    snprintf(request, sizeof request, "%s\n", text);
    request_length = strlen(request);
    request_next = 0;
}
static void observe(void) {
    connected = 1;
    observed_at = nb_millis();
    receipt = fopen(preview_path("receipt.txt"), "w");
    if (!receipt) { perror("receipt.txt"); exit(70); }
    ask("N1 HELLO");
}
static void reply(const char *text) {
    unsigned long boot, session, id;
    int body = 0;
    if (sscanf(text, "!N1 %lu %lu %lu %n", &boot, &session, &id, &body) != 3 || !body) return;
    const char *checksum = strstr(text + body, " *");
    fprintf(receipt, "%.*s\n", checksum ? (int)(checksum - text - body) : (int)strlen(text + body), text + body);
    static const char *const asks[] = {"DIAG", "STATUS", "FRAME"};
    if (dev_step == 0 && strncmp(text + body, "HELLO ", 6) == 0) {
        dev_boot = boot;
        dev_session = session;
    } else if (dev_step == 0 || id != (unsigned long)dev_step) {
        return;
    }
    if (strncmp(text + body, "FRAME ", 6) == 0)
        shown = strstr(text + body, "orientation=landscape-ccw ") ? LANDSCAPE_CCW
                  : strstr(text + body, "orientation=landscape-cw ") ? LANDSCAPE_CW : PORTRAIT;
    if (dev_step < 3) {
        char next[96];
        snprintf(next, sizeof next, "N1 %lu %lu %d %s", dev_boot, dev_session, dev_step + 1, asks[dev_step]);
        ask(next);
    }
    dev_step++;
}
/* Line-buffered, so a run the firmware stops (abort) keeps its rows. */
void nsc_begin(void) {
    load_usb(&first_input, "usb-input.txt");
    load_usb(&later_input, "usb-later.txt");
    usb_fixture = first_input.length || later_input.length;
    open_live();
    serial_log = fopen(preview_path("serial.log"), "ab");
    if (serial_log) setvbuf(serial_log, NULL, _IOLBF, 0);
}
void nsc_set_tx_timeout_ms(uint32_t ms) { (void)ms; }
void nsc_flush(void) { if (serial_log) fflush(serial_log); }
static const char refusal_row[] = "{\"kind\":\"not-now\"}\n";
static const char asking_row[] = "{\"kind\":\"asking\"}\n";
static uint32_t tail_queued_ms;
static const char *held_setup_tail;
static void trace_refusal(void) {
    if (!preview_conf_is("usb.trace-refusal", "1")) return;
    FILE *trace = fopen(preview_path("usb-refusal-ms.txt"), "a");
    if (trace) { fprintf(trace, "%lu\n", (unsigned long)(nb_millis() - last_fixture_byte_ms)); fclose(trace); }
}
uint8_t nsc_wake_transmitter(void) {
    if (held_setup_tail) {
        if (nb_millis() == tail_queued_ms) return 0;
        if (serial_log) fputs(held_setup_tail, serial_log);
        if (held_setup_tail == refusal_row) trace_refusal();
        held_setup_tail = NULL;
    }
    return 1;
}
static uint32_t cover_usb_resume;
static int cover_usb_work, cover_monitor_active;
static size_t cover_usb_used;
static uint32_t cover_usb_drain, cover_input_begin, cover_input_end;
static int cover_usb_model(void) {
    const char *val = preview_conf("cover.usb.write_result");
    return preview_conf_long("cover.usb.pause_ms", 0) || (val && *val) || preview_conf_is("usb.ring", "1");
}
static int cover_input_pending(void) {
    return nb_millis() >= cover_input_begin && nb_millis() < cover_input_end;
}
static void cover_trace(const char *name) {
    FILE *trace = fopen(preview_path(name), "ab");
    if (trace) { fputs("tick\n", trace); fclose(trace); }
}
int32_t nsc_available_for_write(void) {
    if (usb_fixture && preview_conf_is("usb.stall", "1")) { preview_advance(1); return 0; }
    if (!cover_usb_model()) return 4096;
    /* A connected host drains a burst after four 1 ms polls. The fake clock
     * otherwise stands still during a bounded HWCDC wait. */
    if (cover_usb_used && preview_conf_is("usb.ring", "1")) preview_advance(1);
    if (nb_millis() < cover_usb_resume) return (int32_t)preview_conf_long("cover.usb.free", 200);
    if (nb_millis() >= cover_usb_drain) cover_usb_used = 0;
    return (int32_t)(256 - cover_usb_used);
}
uint8_t nsc_link_present(void) {
    if (usb_result_sent && preview_conf_is("usb.disconnect-on-result", "1")) return 0;
    if (usb_fixture && nb_millis() >= (uint32_t)preview_conf_long("usb.disconnect-ms", UINT32_MAX)) return 0;
    return (uint8_t)(connected || usb_fixture || (live >= 0 && !live_ended));
}
uint8_t nsc_connected(void) {
    if (preview_conf_is("usb.ring", "1")) return 1;
    static int missed_cdc_sample;
    if (!missed_cdc_sample && first_input.length && first_input.next == first_input.length
        && preview_conf_is("usb.cdc-miss-after-request", "1")) {
        missed_cdc_sample = 1;
        return 0;
    }
    return nsc_link_present();
}
int32_t nsc_available(void) {
    if (cover_input_pending()) { cover_trace("cover-input.txt"); return 1; }
    /* Input arriving inside prepare, before any cover handle opens. */
    if (preview_conf_long("cover.prepare.input", 0) && cover_monitor_active && !cover_usb_work
        && nb_millis() < cover_usb_resume) return 1;
    struct usb_input *input = usb_masked ? NULL : wire_input();
    return input ? (int32_t)(input->length - input->next) : (int32_t)(request_length - request_next);
}
int32_t nsc_read_byte(void) {
    struct usb_input *input = usb_masked ? NULL : wire_input();
    if (input) {
        last_fixture_byte_ms = nb_millis();
        return input->bytes[input->next++];
    }
    return request_next < request_length ? (uint8_t)request[request_next++] : -1;
}
uint32_t nsc_put_rx_begin(void) {
    uint32_t prior = !usb_masked;
    usb_masked = 1;
    trace_usb_mask("masked");
    return prior;
}
void nsc_put_rx_end(uint32_t previous) {
    usb_masked = !previous;
    trace_usb_mask(usb_masked ? "masked" : "restored");
}
size_t nsc_put_rx_read(uint8_t *out, size_t max_len, uint8_t *queue_empty) {
    if (!out || max_len == 0 || !usb_masked) return 0;
    struct usb_input *input = wire_input();
    if (input) {
        size_t count = input->length - input->next;
        if (count > max_len) count = max_len;
        memcpy(out, input->bytes + input->next, count);
        input->next += count;
        last_fixture_byte_ms = nb_millis();
        if (queue_empty) *queue_empty = 1;
        return count;
    }
    size_t available = request_next < request_length ? request_length - request_next : 0;
    size_t count = available < max_len ? available : max_len;
    if (count > 0) {
        memcpy(out, request + request_next, count);
        request_next += count;
    }
    if (queue_empty && request_next >= request_length) *queue_empty = 1;
    return count;
}
size_t nsc_write(const uint8_t *data, size_t length) {
    if (cover_usb_model()) {
        size_t free_bytes = (size_t)nsc_available_for_write();
        if (length >= 6 && memcmp(data, "COVER ", 6) == 0) {
            if (length > free_bytes) { cover_trace("cover-blocked.txt"); return 0; }
            cover_trace("cover-writes.txt");
            if (preview_conf_is("cover.usb.write_result", "zero")) return 0;
            if (preview_conf_is("cover.usb.write_result", "short")) length /= 2;
        }
        cover_usb_used = length > 256 - cover_usb_used ? 256 : cover_usb_used + length;
        cover_usb_drain = nb_millis() + (preview_conf_is("usb.ring", "1") ? 4 : 30);
    }
    if (usb_fixture && length >= 16 && memcmp(data, "{\"kind\":\"result\"", 16) == 0)
        usb_result_sent = 1;
    const int is_refusal = length == sizeof refusal_row - 1 && memcmp(data, refusal_row, length) == 0;
    const int is_asking = length == sizeof asking_row - 1 && memcmp(data, asking_row, length) == 0;
    // At a full packet boundary the IN FIFO only has room for a tail wake
    // on a later poll.
    if ((is_refusal && preview_conf_is("usb.hold-refusal-tail", "1"))
        || (is_asking && preview_conf_is("usb.hold-asking-tail", "1"))) {
        held_setup_tail = is_refusal ? refusal_row : asking_row;
        tail_queued_ms = nb_millis();
        return length;
    }
    if (is_refusal) {
        trace_refusal();
    }
    if (serial_log) fwrite(data, 1, length, serial_log);
    if (live >= 0 && send(live, data, length, MSG_NOSIGNAL) != (ssize_t)length) live_ended = 1;
    for (size_t i = 0; i < length; ++i) {
        if (data[i] == '\n') {
            line[line_length] = 0;
            if (strncmp(line, "PC start: ", 10) == 0) producer_active = 1;
            if (strncmp(line, "PC finish: ", 11) == 0) producer_active = 0;
            if (connected && strncmp(line, "!N1 ", 4) == 0) reply(line);
            line_length = 0;
        } else if (line_length + 1 < sizeof line) {
            line[line_length++] = (char)data[i];
        }
    }
    return length;
}

/* ---- time: every wait is fake time, and the idle hook ---- */
static void press(uint8_t button) {
    held = button == 254 ? 1 : button;
    in_task = 1;
    swapcontext(&ui_context, &task_context);
    if (button == 254) {
        held = 254;
        preview_advance(600);
        in_task = 1;
        swapcontext(&ui_context, &task_context);
    }
    held = -1;
    if (button == 1 || button == 254) {
        in_task = 1;
        swapcontext(&ui_context, &task_context);
    }
}
#ifdef NEWT_PREVIEW_A4
static void preview_a4_step(uint8_t code, unsigned step) {
    extern void preview_a4_sample(unsigned count, unsigned raw_x, unsigned raw_y);
    int valid;
    const uint8_t *panel = preview_panel(&valid);
    if (!valid) fixture_unexpected("A4 touch before first paint");
    char name[32];
    snprintf(name, sizeof name, "before-touch-%u.bin", step);
    write_file(name, panel, PREVIEW_FRAME_BYTES);

    unsigned x, y, duration;
    FILE *file = fopen(preview_path("touch.txt"), "r");
    if (!file) fixture_unexpected("A4 touch script missing");
    for (unsigned index = 10; index <= code; ++index)
        if (fscanf(file, "%u %u %u", &x, &y, &duration) != 3)
            fixture_unexpected("A4 touch script short");
    fclose(file);

    preview_advance(8);
    if (!duration) {
        // Single sample, so the UI can run between moves of the same contact.
        // The ordinary timed tap below still begins and ends at a clean lift.
        const unsigned count = x == UINT16_MAX ? 0 : x == UINT16_MAX - 1 ? 2 : 1;
        preview_a4_sample(count, x, y);
        press(UINT8_MAX);
        return;
    }
    preview_a4_sample(0, 0, 0);
    press(UINT8_MAX);
    preview_a4_sample(1, x, y);
    for (unsigned elapsed = 0; elapsed < duration; elapsed += 8) {
        preview_advance(8);
        press(UINT8_MAX);
    }
    preview_advance(8);
    preview_a4_sample(0, 0, 0);
    press(UINT8_MAX);
}
/* Script codes from 10 name touch.txt lines; plays the next if it is one.
 * "touch.queue=N" (with optional "touch.queue.count=K", default 1): steps
 * N+1..N+K follow step N before the UI drains any of them, as taps landing
 * faster than the reader's loop polls. */
static int play_touch_step(void) {
    if (script_next >= script_count || script[script_next] < 10) return 0;
    const uint8_t code = script[script_next++];
    preview_a4_step(code, (unsigned)script_next);
    const long start = preview_conf_long("touch.queue", 0);
    const long count = preview_conf_long("touch.queue.count", 1);
    if (start > 0 && (long)script_next >= start && (long)script_next < start + count) play_touch_step();
    return 1;
}
#endif

static uint32_t step_at;
void nb_delay_ms(uint32_t ms) {
    if (ms > 1 && cover_input_pending()) cover_trace("cover-input-delay.txt");
    preview_advance(ms ? ms : 1);
    if (live >= 0) usleep((ms ? ms : 1) * 1000u / LIVE_SPEED);
    settled += ms ? ms : 1;
    load_script();
    if (nb_millis() - step_at > RUN_LIMIT_MS) { fputs("preview never settled\n", stderr); preview_finish(71, "unsettled"); }
    if (owner.count) return;
    /* A producer yield is an input opportunity even while the card is busy. */
    if (script_next < script_count && script[script_next] == DURING_PRODUCER) {
        if (!producer_active) return;
        if (script_next + 1 >= script_count || !task_started || task_suspended)
            fixture_unexpected("producer press");
        trace_work();
        const uint8_t button = script[script_next + 1];
        script_next += 2;
        step_at = nb_millis();
        settled = 0;
        step_painted = 0;
        press(button);
        return;
    }
    /* End at the requested time after the first paint from the final press.
     * There is no firmware Back, Sleep, or restart on this path. */
    if (final_press_paint_at && script_next == script_count) {
        const long cut_ms = preview_conf_long("power-cut.after-paint-ms", -1);
        if (cut_ms >= 0 && nb_millis() - final_press_paint_at >= (uint32_t)cut_ms) {
            int valid;
            const uint8_t *panel = preview_panel(&valid);
            if (valid) write_file("panel.bin", panel, PREVIEW_FRAME_BYTES);
            write_file("script.txt", "", 0);
            write_file("exit.txt", "power-cut", sizeof("power-cut") - 1);
            _Exit(76);
        }
        if (cut_ms >= 0) return;
    }
    /* "script.press-after-paint-ms=N": from "script.next-press-after" on, a
     * press comes N ms after the last press's first paint, quiet or not, as a
     * reader who turns at a steady pace whatever the card is doing. */
    const long paced_ms = preview_conf_long("script.press-after-paint-ms", -1);
    const int paced = paced_ms >= 0 && script_next && script_next < script_count
        && (long)script_next >= preview_conf_long("script.next-press-after", 0);
    if (paced && (!step_painted || nb_millis() - step_paint_at < (uint32_t)paced_ms
                  || !task_started || task_suspended)) return;
    uint32_t settle_ms = (uint32_t)preview_conf_long(
        script_next < script_count ? "press.settle_ms" : "idle.settle_ms", SETTLE_MS);
    if (script_next == script_count) {
        settle_ms = (uint32_t)preview_conf_long("script.final-settle-ms", (long)settle_ms);
    } else if ((!script_next || script[script_next - 1] != WAIT_MINUTE)
        && (long)script_next >= preview_conf_long("script.next-press-after", 0)
        && (long)script_next != preview_conf_long("script.next-press-default-at", -1)) {
        settle_ms = (uint32_t)preview_conf_long("script.next-press-ms", (long)settle_ms);
    }
    if (!paced && settled < settle_ms) return;
    if (script_next < script_count) {
        trace_work();
        step_at = nb_millis();
        /* The reader keeps reading time across an idle minute, as on a device. */
        if (script[script_next] == WAIT_MINUTE) {
            ++script_next;
            preview_advance(60000);
            step_at = nb_millis();
            if (script_next == script_count || script[script_next] != WAIT_MINUTE) settled = 0;
            return;
        }
        if (!task_started || task_suspended) { fputs("no input task for a scripted press\n", stderr); preview_finish(72, "no-input"); }
        settled = 0;
        step_painted = 0;
        if (card_out && (long)script_next == preview_conf_long("card.return.press", -1)) {
            card_out = 0, card_returned = 1;
            /* "card.return.from=DIR" inserts that folder instead: another card. */
            const char *from = preview_conf("card.return.from");
            if (unlink(preview_path("card")) != 0
                || rename(preview_path(from && *from ? from : "removed-card"), preview_path("card")) != 0)
                fixture_unexpected("card return");
        }
#ifdef NEWT_PREVIEW_A4
        if (play_touch_step()) return;
#endif
        press(script[script_next++]);
        /* A queued press joins this one before the UI runs, so one input drain
         * sees both, as when a reader presses faster than the panel redraws. */
        while (script_next + 1 < script_count && script[script_next] == QUEUED) {
            press(script[script_next + 1]);
            script_next += 2;
        }
        return;
    }
    if (live >= 0) {
        step_at = nb_millis();
        if (live_ended) preview_finish(0, "idle");
        return;
    }
    if (!connected) { observe(); return; }
    /* Two settle windows without every reply: the bridge is not answering. */
    if (dev_step == 4 || nb_millis() - observed_at > 2 * SETTLE_MS) {
        fclose(receipt);
        preview_finish(0, "idle");
    }
}
void np_delay_ms(uint32_t ms) {
    if (!in_task) { nb_delay_ms(ms); return; }
    in_task = 0;
    swapcontext(&task_context, &ui_context);
}

/* ---- NVS: one file per blob under nvs/NAMESPACE/KEY ---- */
#define NVS_NOT_FOUND 0x1102
#define NVS_READ_ONLY 0x1104
#define NVS_INVALID_HANDLE 0x1107
#define NVS_INVALID_LENGTH 0x110c
#define NVS_FAIL 0x1106
struct preview_nvs_handle {
    uint32_t id;
    uint8_t readonly;
    char name[16];
};
static struct preview_nvs_handle nvs_handles[16];
static uint32_t next_nvs_handle = 1;
static struct preview_nvs_handle *find_nvs_handle(uint32_t handle) {
    if (handle == 0) return NULL;
    for (size_t i = 0; i < sizeof nvs_handles / sizeof nvs_handles[0]; ++i)
        if (nvs_handles[i].id == handle) return &nvs_handles[i];
    return NULL;
}
static const char *blob_path(const char *ns, const char *key) {
    static char path[4096];
    snprintf(path, sizeof path, "%s/%s/%s", preview_path("nvs"), ns, key);
    return path;
}
static const char *store_name(const char *operation, const char *ns) {
    static char name[64];
    snprintf(name, sizeof name, "%s:%s", operation, ns);
    return name;
}
uint8_t newt_nvs_ready(void) { return 1; }
uint8_t newt_nvs_issue(void) { return 0; }
int32_t newt_nvs_open(const char *name, uint8_t readonly, uint32_t *out) {
    if (strlen(name) >= 16) return NVS_FAIL;
    char folder[4096];
    snprintf(folder, sizeof folder, "%s/%s", preview_path("nvs"), name);
    struct stat info;
    if (stat(folder, &info) != 0) {
        if (readonly) return NVS_NOT_FOUND;
        mkdir(preview_path("nvs"), 0700);
        if (mkdir(folder, 0700) != 0) return NVS_FAIL;
    }
    for (size_t i = 0; i < sizeof nvs_handles / sizeof nvs_handles[0]; ++i) {
        if (nvs_handles[i].id == 0) {
            uint32_t id = next_nvs_handle++;
            if (id == 0) id = next_nvs_handle++;
            nvs_handles[i].id = id;
            nvs_handles[i].readonly = readonly != 0;
            strcpy(nvs_handles[i].name, name);
            *out = id;
            return 0;
        }
    }
    return NVS_FAIL;
}
void newt_nvs_close(uint32_t handle) {
    struct preview_nvs_handle *slot = find_nvs_handle(handle);
    if (slot) slot->id = 0;
}
int32_t newt_nvs_get(uint32_t handle, const char *key, void *out, size_t *length) {
    const struct preview_nvs_handle *slot = find_nvs_handle(handle);
    if (!slot) return NVS_INVALID_HANDLE;
    if (preview_store_fault(store_name("nvs-get", slot->name)) == 1) return NVS_FAIL;
    FILE *file = fopen(blob_path(slot->name, key), "rb");
    if (!file) return NVS_NOT_FOUND;
    uint8_t bytes[4096];
    size_t count = fread(bytes, 1, sizeof bytes, file);
    fclose(file);
    if (out) {
        if (*length < count) { *length = count; return NVS_INVALID_LENGTH; }
        memcpy(out, bytes, count);
    }
    *length = count;
    return 0;
}
int32_t newt_nvs_set(uint32_t handle, const char *key, const void *data, size_t length) {
    if (preview_conf_is("nvs.trace", "1")) trace_card("nvs-set", "/nvs");
    const struct preview_nvs_handle *slot = find_nvs_handle(handle);
    if (!slot) return NVS_INVALID_HANDLE;
    if (slot->readonly) return NVS_READ_ONLY;
    if (preview_store_fault(store_name("nvs-set", slot->name)) == 1) return NVS_FAIL;
    settled = 0;
    char temporary[4096];
    snprintf(temporary, sizeof temporary, "%s.tmp", blob_path(slot->name, key));
    FILE *file = fopen(temporary, "wb");
    if (!file || fwrite(data, 1, length, file) != length || fclose(file) != 0) return NVS_FAIL;
    return rename(temporary, blob_path(slot->name, key)) == 0 ? 0 : NVS_FAIL;
}
int32_t newt_nvs_commit(uint32_t handle) {
    if (preview_conf_is("nvs.trace", "1")) trace_card("nvs-commit", "/nvs");
    const struct preview_nvs_handle *slot = find_nvs_handle(handle);
    if (!slot) return NVS_INVALID_HANDLE;
    return preview_store_fault(store_name("nvs-commit", slot->name)) == 2 ? NVS_FAIL : 0;
}
int32_t newt_nvs_erase(uint32_t handle, const char *key) {
    if (preview_conf_is("nvs.trace", "1")) trace_card("nvs-erase", "/nvs");
    const struct preview_nvs_handle *slot = find_nvs_handle(handle);
    if (!slot) return NVS_INVALID_HANDLE;
    if (slot->readonly) return NVS_READ_ONLY;
    settled = 0;
    return unlink(blob_path(slot->name, key)) == 0 ? 0 : NVS_NOT_FOUND;
}
/* ---- the card: native_io.c's POSIX calls, relocated, plus these hooks ---- */
static char descriptors[256][4096];
static unsigned char cut_write_armed[256];
static int cover_heap_dropped;
/* "card.trace=TEXT": each file open, close or folder listing of a card path
 * holding TEXT appends "open PATH", "close PATH" (or "close-refused PATH") or
 * "list PATH" to card-trace.txt, so a test can see which card work a boot did;
 * "card.trace.stats=1" adds "stat PATH"; "card.trace.calls=1" adds a row as
 * each native card call starts ("card-open PATH", "card-write PATH", ...);
 * "card.trace.time=1" prefixes simulated milliseconds and includes physical
 * queue receives. */
static void trace_card(const char *operation, const char *path) {
    const char *trace = preview_conf("card.trace");
    if (!trace || !*trace || !strstr(path, trace)) return;
    FILE *file = fopen(preview_path("card-trace.txt"), "a");
    if (!file) return;
    if (preview_conf_is("card.trace.time", "1")) fprintf(file, "%u ", nb_millis());
    fprintf(file, "%s %s\n", operation, path);
    fclose(file);
}
/* Account for short reads and verification outside the Reader action profile. */
void preview_io_read_bytes(int32_t fd, size_t bytes) {
    if (fd < 0 || fd >= 256 || !preview_conf_is("card.trace.bytes", "1")) return;
    char row[40];
    snprintf(row, sizeof row, "read-bytes %zu", bytes);
    trace_card(row, descriptors[fd]);
}
void preview_io_list(const char *path) {
    ++work[CARD_LIST];
    trace_card("list", path);
}
void preview_io_entry(void) { ++work[CARD_ENTRY]; }
/* "card.trace.panel=1" adds a row for each panel refresh, frame buffer loan
 * ("frame") and parse loan of it ("lend") between the card work around it.
 * On A4, "frame.touch=N" plays the next scripted touch step on the Nth frame
 * buffer loan (during composition, before refresh kickoff). */
static unsigned frame_loans;
void preview_trace_panel(const char *operation) {
    if (preview_conf_is("card.trace.panel", "1")) trace_card(operation, "/newt-sd/ panel");
#ifdef NEWT_PREVIEW_A4
    if (strcmp(operation, "frame") == 0
        && ++frame_loans == (unsigned)preview_conf_long("frame.touch", 0)) {
        load_script();
        play_touch_step();
    }
#endif
}
/* "card.change=TEXT": the second open of a card path holding TEXT finds its
 * last byte changed, as if the file were replaced between two reads. */
static int change_opens;
static void change_file(const char *path) {
    const char *change = preview_conf("card.change");
    if (!change || !*change || !strstr(path, change) || ++change_opens != 2) return;
    FILE *file = fopen(fixture_path(path), "r+b");
    if (!file) return;
    if (fseek(file, -1, SEEK_END) == 0) {
        int last = fgetc(file);
        fseek(file, -1, SEEK_END);
        fputc(last ^ 1, file);
    }
    fclose(file);
}
/* "card.edit=PATH" with "card.edit.on=TEXT": the first open of a card path
 * holding TEXT flips the middle byte of PATH and keeps its size and times, as
 * a same-size copy within one FAT time step would. */
static int edit_used;
static void edit_file(const char *path) {
    const char *target = preview_conf("card.edit"), *on = preview_conf("card.edit.on");
    long after = preview_conf_long("card.edit.after_press", 0);
    if (after > 0 && (producer_active || (long)script_next < after)) return;
    long again = preview_conf_long("card.edit.again", -1);
    if ((edit_used && (edit_used != 1 || (long)script_next != again))
        || !target || !*target || !on || !*on || !strstr(path, on)) return;
    ++edit_used;
    const char *host = fixture_path(target);
    struct stat before;
    FILE *file = stat(host, &before) == 0 ? fopen(host, "r+b") : NULL;
    if (!file) return;
    long offset = preview_conf_long("card.edit.offset", before.st_size / 2);
    if (offset >= 0 && offset < before.st_size && fseek(file, offset, SEEK_SET) == 0) {
        int middle = fgetc(file);
        fseek(file, offset, SEEK_SET);
        fputc(middle ^ 1, file);
    }
    fclose(file);
    utimensat(AT_FDCWD, host, (struct timespec[2]){before.st_atim, before.st_mtim}, 0);
    if (after > 0) trace_card("edit", path);
}
/* The device mounts the card with three open files (board.cpp's SD.begin), so
 * FAT refuses a fourth open; the preview card refuses it too (#182). */
enum { CARD_FILES = 3 };
static int card_files;
/* Only a close of a counted descriptor frees a slot, so a double close or a
 * close of -1 cannot let a fourth file in. */
static unsigned char card_counted[256];
static unsigned char card_synced[256];
static int tamper_used;
static int is_temp_path(const char *path) {
    if (strstr(path, ".tmp")) return 1;
    size_t len = strlen(path);
    if (len < 4 || path[len - 4] != '.') return 0;
    const char *ext = path + len - 3;
    return strcmp(ext, "TMP") == 0 || strcmp(ext, "FTM") == 0
        || strcmp(ext, "PTM") == 0 || strcmp(ext, "STM") == 0
        || strcmp(ext, "CTM") == 0 || strcmp(ext, "RTM") == 0
        || strcmp(ext, "HTM") == 0;
}
static void tamper_synced_tmp(const char *path) {
    if (tamper_used) return;
    const char *replace = preview_conf("card.tamper.replace");
    const char *flip = preview_conf("card.tamper.flip");
    const char *pattern = (replace && *replace) ? replace : (flip && *flip) ? flip : NULL;
    if (!pattern || !strstr(path, pattern) || !is_temp_path(path)) return;
    const char *host = fixture_path(path);
    struct stat before;
    if (stat(host, &before) != 0 || before.st_size <= 0) return;
    tamper_used = 1;
    if (replace && *replace) {
        /* Unlink and recreate a brand-new inode at the same .tmp path while the
         * open fd still points to the old valid inode (so CRC read-back passes
         * and only the final pre-rename path/identity stat() can catch it). */
        char *buf = malloc((size_t)before.st_size);
        if (!buf) return;
        memset(buf, 0xA5, (size_t)before.st_size);
        unlink(host);
        FILE *f = fopen(host, "wb");
        if (f) {
            fwrite(buf, 1, (size_t)before.st_size, f);
            fclose(f);
        }
        free(buf);
        trace_card("tampered-replace", path);
    } else {
        /* Flip one byte in-place keeping the same inode, size, and mtime (so
         * path stat() alone cannot see it and only CRC read-back catches it). */
        FILE *f = fopen(host, "r+b");
        if (f) {
            int b = fgetc(f);
            if (b != EOF) {
                fseek(f, 0, SEEK_SET);
                fputc(b ^ 1, f);
            }
            fclose(f);
            utimensat(AT_FDCWD, host, (struct timespec[2]){before.st_atim, before.st_mtim}, 0);
            trace_card("tampered-flip", path);
        }
    }
}
int preview_io_admit(void) {
    ++work[CARD_OPEN];
    return card_files < CARD_FILES;
}
/* Truncate a cache file on its first matching open from the chosen press. */
static void truncate_index(const char *path) {
    static int used;
    const char *target = preview_conf("card.truncate");
    long after = preview_conf_long("card.truncate.after_press", 0);
    if (!used && (long)script_next >= after && target && *target && strstr(path, target)) {
        used = 1;
        if (truncate(fixture_path(path), 8192) == 0) trace_card("truncate", path);
    }
}
void preview_io_open(int32_t fd, const char *path) {
    const char *drop = preview_conf("cover.heap.drop.on");
    if (fd >= 0 && drop && *drop && strstr(path, drop)) cover_heap_dropped = 1;
    cover_usb_work = 1;
    if (fd >= 0 && fd < 256) { card_counted[fd] = 1; card_synced[fd] = 0; ++card_files; }
    if (fd >= 0 && fd < 256) snprintf(descriptors[fd], sizeof descriptors[fd], "%s", path);
    trace_card("open", path);
    change_file(path);
    edit_file(path);
    truncate_index(path);
}
/* "open.back=TEXT", "open.eio=TEXT" or "open.slow=TEXT": once a wake has
 * refreshed the panel (at least "open.after_refresh", default 1), the card read
 * of a path holding TEXT (after skipping "open.skip" matching reads, default 0)
 * presses Back (or "open.button=N", Confirm first with "open.confirm=1") as a
 * hand would while that open still reads the book, fails that one read with
 * EIO, or takes past the open's 20 s budget, as a stalled card would. */
static int open_fault_used;
static unsigned open_fault_seen;
static int open_fault(const char *path) {
    const char *after = preview_conf("open.after_refresh");
    unsigned need = after && *after ? (unsigned)atoi(after) : 1;
    if (open_fault_used || refreshes < need || preview_boot_kind() != 2) return 0;
    const char *back = preview_conf("open.back"), *eio = preview_conf("open.eio"),
        *slow = preview_conf("open.slow"), *confirm = preview_conf("open.confirm"),
        *button = preview_conf("open.button"), *skip = preview_conf("open.skip");
    unsigned skip_count = skip && *skip ? (unsigned)atoi(skip) : 0;
    const char *match = eio && *eio ? eio : slow && *slow ? slow : back;
    if (!match || !*match || !strstr(path, match)) return 0;
    if (open_fault_seen < skip_count) { ++open_fault_seen; return 0; }
    if (eio && *eio && strstr(path, eio)) { open_fault_used = 1; return 1; }
    if (slow && *slow && strstr(path, slow)) { open_fault_used = 1; preview_advance(20001); return 0; }
    if (!back || !*back || !strstr(path, back) || !task_started || task_suspended) return 0;
    open_fault_used = 1;
    first_refresh_after_open_back = refreshes + 1;
    if (confirm && strcmp(confirm, "1") == 0) press(1);
    press(button && *button ? atoi(button) : 0);
    return 0;
}
static void press_buttons(void) {
    const char *button = preview_conf("card.button");
    if (!button || !*button) { press(0); return; }
    for (char *end; *button; button = *end == ',' ? end + 1 : end) {
        const long code = strtol(button, &end, 10);
        if (end == button) break;
        press((uint8_t)code);
    }
}
/* "card.back=TEXT": the first card read of a path holding TEXT presses Back
 * (or "card.button=N", or "card.button=N,M,..." pressed in turn), optionally
 * once refreshes >= "card.after_refresh" and the script pressed
 * "card.after_press" keys, as a hand would while that work still reads, on any
 * boot. "card.back.count" allows one injection per matching open, up to
 * this total.
 * "card.slow=TEXT": stalls that read past the 20 s work budget first, so a
 * press on the same read comes as the stall ends. "card.slow.ms" overrides
 * the delay, "card.slow.skip" skips matching reads, and "card.slow.offset"
 * restricts the stall to reads starting at that offset. "card.slow.operation"
 * selects another native call by its card.trace.calls name (card-fstat,
 * card-write, card-mount, ...) instead of card-read, and "card.slow.press"
 * limits the stall to one script step. "card.slow.producer=1"
 * restricts it to look-ahead and "card.slow.every=1" stalls every matching read.
 * "card.back.close=TEXT": card.back waits for the first close of a path holding
 * TEXT after the stall, when the timed-out work has seen its clock. */
static int card_back_used, card_slow_used;
static int card_back_fd = -1;
static unsigned card_slow_seen;
static void card_back(const char *operation, int32_t fd, const char *path) {
    const char *text = preview_conf("card.back");
    const char *slow = preview_conf("card.slow");
    const char *after = preview_conf("card.after_refresh");
    const char *pressed = preview_conf("card.after_press");
    if (after && *after && refreshes < (unsigned)atoi(after)) return;
    if (pressed && *pressed && script_next < (size_t)atoi(pressed)) return;
    /* Snapshot the real panel while a named card read is in flight. */
    const char *freeze = preview_conf("card.freeze");
    if (freeze && *freeze && strcmp(operation, "card-read") == 0 && strstr(path, freeze))
        preview_freeze_at("card.read");
    const char *offset = preview_conf("card.slow.offset");
    const char *slow_operation = preview_conf("card.slow.operation");
    const long slow_press = preview_conf_long("card.slow.press", -1);
    if ((!card_slow_used || preview_conf_is("card.slow.every", "1"))
        && slow && *slow && strstr(path, slow)
        && (slow_press < 0 || script_next == (size_t)slow_press)
        && strcmp(operation, slow_operation && *slow_operation ? slow_operation : "card-read") == 0
        && (!preview_conf_is("card.slow.producer", "1") || producer_active)
        && (!offset || !*offset || lseek(fd, 0, SEEK_CUR) == (off_t)strtoul(offset, NULL, 10))) {
        const char *skip = preview_conf("card.slow.skip");
        if (!skip || card_slow_seen++ >= (unsigned)atoi(skip)) {
            card_slow_used = 1;
            trace_card("stall", path);
            preview_advance((uint32_t)preview_conf_long("card.slow.ms", 20001));
        }
    }
    const char *close = preview_conf("card.back.close");
    if ((close && *close) || strcmp(operation, "card-read") != 0) return;
    if (card_back_used >= preview_conf_long("card.back.count", 1) || card_back_fd == fd
        || !text || !*text || !strstr(path, text) || !task_started || task_suspended) return;
    ++card_back_used;
    card_back_fd = fd;
    if (preview_conf_is("card.trace.time", "1")) trace_card("inject", path);
#ifdef NEWT_PREVIEW_A4
    if (preview_conf_is("card.touch", "1")) {
        load_script();
        play_touch_step();
        return;
    }
#endif
    press_buttons();
}
/* Each native card call starts here. A NULL path names the descriptor's file.
 * Reads stall later, in preview_io_fault, after their own faults. */
void preview_io_call(const char *operation, int32_t fd, const char *path) {
    if (!path) path = fd >= 0 && fd < 256 ? descriptors[fd] : "";
    if (preview_conf_is("card.trace.calls", "1")) trace_card(operation, path);
    const char *wake_path = preview_conf("sleep.wake_on_path");
    const char *wake_operation = preview_conf("sleep.wake_on_operation");
    if (wake_path && *wake_path && wake_operation && strcmp(operation, wake_operation) == 0
        && strstr(path, wake_path) && preview_sleep_wake_tap()) {
        trace_card("wake-tap", path);
    }
    if (strcmp(operation, "card-read") != 0) card_back(operation, fd, path);
}
size_t preview_script_step(void) { return script_next; }
/* "xml.fail.after=N": parsers cannot be allocated once the script pressed N
 * keys. "xml.slow.after=N": from N keys they can be again, and the first one
 * takes past the 20 s work budget. */
int preview_xml_fail(void) {
    static int slow_used;
    const long slow = preview_conf_long("xml.slow.after", -1);
    if (slow >= 0 && (long)script_next >= slow) {
        if (!slow_used) { slow_used = 1; preview_advance(20001); }
        return 0;
    }
    long after = preview_conf_long("xml.fail.after", -1);
    return after >= 0 && (long)script_next >= after;
}

/* Fail each matching syscall at this index offset. */
int preview_index_error(int32_t fd, uint32_t offset, int seek) {
    const char *path = preview_conf("card.index.error");
    const char *at = preview_conf("card.index.error.offset");
    if (!path || !*path || !at || fd < 0 || fd >= 256
        || (preview_conf_is("card.index.error.producer", "1") && !producer_active)
        || !strstr(descriptors[fd], path)
        || (seek ? offset : (uint32_t)lseek(fd, 0, SEEK_CUR)) != strtoul(at, NULL, 10)) return 0;
    const char *kind = preview_conf("card.index.error.kind");
    if (!kind || seek != (strcmp(kind, "seek-eio") == 0)) return 0;
    trace_card(kind, descriptors[fd]);
    const char *delay = preview_conf("card.index.error.ms");
    if (delay && *delay) preview_advance((unsigned)atoi(delay));
    return strcmp(kind, "read-cancelled") == 0 ? ECANCELED : EIO;
}
/* "card.bad.inode=N[,M...]": every card read of a file whose host inode is
 * listed fails with EIO, as a bad sector does. The fault stays with the
 * file's bytes through a rename, so a new file under the same name reads. */
static int bad_inode(int32_t fd) {
    const char *list = preview_conf("card.bad.inode");
    struct stat info;
    if (!list || !*list || fstat(fd, &info) != 0) return 0;
    for (char *end; *list; list = *end == ',' ? end + 1 : end) {
        const unsigned long long inode = strtoull(list, &end, 10);
        if (end == list) break;
        if ((unsigned long long)info.st_ino == inode) return 1;
    }
    return 0;
}
/* "card.rename.fat=1": a card rename onto an existing name fails with EEXIST,
 * as the device's FAT does; the host's rename would replace that file. */
int preview_io_rename_exists(const char *to) {
    struct stat info;
    return preview_conf_is("card.rename.fat", "1") && stat(fixture_path(to), &info) == 0;
}
/* A file without the host's write bit is one a computer marked read-only:
 * FatFs refuses to remove it (ff.c f_unlink, AM_RDO), where the host would. */
int preview_io_readonly(const char *path) {
    struct stat info;
    return stat(fixture_path(path), &info) == 0 && S_ISREG(info.st_mode) && !(info.st_mode & S_IWUSR);
}
/* 0 go on, 1 refuse, 2 drop the sync, 3 short read, 4 full card. */
int preview_io_fault(const char *operation, int32_t fd) {
    settled = 0;
    if (strcmp(operation, "card-read") == 0) ++work[CARD_READ];
    else if (strcmp(operation, "card-write") == 0) {
        ++work[CARD_WRITE];
        if (fd >= 0 && fd < 256) card_synced[fd] = 0;
    } else if (strcmp(operation, "card-sync") == 0) {
        ++work[CARD_SYNC];
        if (fd >= 0 && fd < 256) card_synced[fd] = 1;
    }
    if (strcmp(operation, "card-read") == 0 && fd >= 0 && fd < 256 && open_fault(descriptors[fd])) return 1;
    if (strcmp(operation, "card-read") == 0 && fd >= 0 && fd < 256 && bad_inode(fd)) {
        trace_card("read-bad", descriptors[fd]);
        return 1;
    }
    int writing = strcmp(operation, "card-write") == 0;
    if (fd >= 0 && fd < 256 && (writing || strcmp(operation, "card-read") == 0)) {
        const char *remove = preview_conf(writing ? "card.remove.write" : "card.remove.read");
        const long after = preview_conf_long("card.remove.after_press", 0);
        if (remove && *remove && !card_returned && strstr(descriptors[fd], remove) && (long)script_next >= after
            && rename(preview_path("card"), preview_path("removed-card")) == 0) {
            trace_card("removed", descriptors[fd]);
            /* "card.return.press=N" puts the card back just before press N.
             * Until then a file in its place refuses every path on it. */
            if (preview_conf_long("card.return.press", -1) >= 0) {
                FILE *slot = fopen(preview_path("card"), "w");
                if (slot) fclose(slot);
                card_out = 1;
            }
            return 1;
        }
        const char *full = preview_conf("card.full");
        if (writing && full && *full && strstr(descriptors[fd], full)) {
            trace_card("full", descriptors[fd]);
            return 4;
        }
    }
    if (strcmp(operation, "card-read") == 0 && fd >= 0 && fd < 256) {
        if (preview_conf_is("card.trace.reads", "1")) trace_card("read", descriptors[fd]);
        /* "card.unlink.on_read=PATH": unlink this exact name while its open
         * descriptor can still return bytes. */
        const char *unlink_on_read = preview_conf("card.unlink.on_read");
        if (unlink_on_read && strcmp(descriptors[fd], unlink_on_read) == 0
            && unlink(fixture_path(descriptors[fd])) == 0) {
            trace_card("unlinked", descriptors[fd]);
        }
        if (preview_conf_long("card.edit.after_press", 0) > 0) edit_file(descriptors[fd]);
        if (card_synced[fd]) tamper_synced_tmp(descriptors[fd]);
        const int had_stall = card_slow_used;
        card_back(operation, fd, descriptors[fd]);
        if (!had_stall && card_slow_used && preview_conf_is("card.slow.eio", "1")) {
            trace_card("read-eio", descriptors[fd]);
            return 1;
        }
        if (!had_stall && card_slow_used && preview_conf_is("card.slow.short", "1")) {
            trace_card("read-short", descriptors[fd]);
            return 3;
        }
    }
    char what[4200];
    snprintf(what, sizeof what, "%s:%s", operation, fd >= 0 && fd < 256 ? descriptors[fd] : "");
    const int fault = preview_store_fault_at(what, script_next);
    if (!fault && writing && fd >= 0 && fd < 256) {
        /* Leave the bytes of the first matching write on disk, then lose
         * power before the next. Skip normal close, sync and retained save. */
        const char *cut = preview_conf("card.cut.write");
        if (cut && *cut && strstr(descriptors[fd], cut)) {
            if (cut_write_armed[fd]) {
                write_file("cut-path.txt", descriptors[fd], strlen(descriptors[fd]));
                write_file("exit.txt", "power-cut", sizeof "power-cut" - 1);
                _Exit(76);
            }
            cut_write_armed[fd] = 1;
        }
    }
    return fault;
}
/* A close frees its counted slot even when it fails; "card-close:PATH" in
 * store.refuse then reports the close failed, as a FAT close whose flush fails does. */
int preview_io_close(int32_t fd) {
    if (card_back_fd == fd) card_back_fd = -1;
    if (fd >= 0 && fd < 256 && card_counted[fd]) { card_counted[fd] = 0; card_synced[fd] = 0; --card_files; }
    const char *pressed = preview_conf("card.back.close");
    if (pressed && *pressed && card_slow_used && !card_back_used && fd >= 0 && fd < 256
        && strstr(descriptors[fd], pressed) && task_started && !task_suspended) {
        card_back_used = 1;
        press_buttons();
    }
    char what[4200];
    snprintf(what, sizeof what, "card-close:%s", fd >= 0 && fd < 256 ? descriptors[fd] : "");
    const int refused = preview_store_fault_at(what, script_next) == 1;
    if (fd >= 0 && fd < 256) {
        trace_card(refused ? "close-refused" : "close", descriptors[fd]);
        descriptors[fd][0] = 0;
        cut_write_armed[fd] = 0;
    }
    return refused;
}
/* "card-stat:PATH" in store.refuse fails every stat; "card.stat.once=TEXT"
 * fails only the first stat whose path holds TEXT (transient SD read glitch). */
static int card_stat_once_used;
int preview_stat_fault(const char *path) {
    if (preview_conf_is("card.trace.stats", "1")) trace_card("stat", path);
    if (!path) return 0;
    const char *once = preview_conf("card.stat.once");
    if (!card_stat_once_used && once && *once && strstr(path, once)) {
        card_stat_once_used = 1;
        return 1;
    }
    char what[4200];
    snprintf(what, sizeof what, "card-stat:%s", path);
    return preview_store_fault(what) == 1;
}

/* Library folders list in name order, so a preview never depends on the host
 * file system's directory order. A refused "card-list:PATH" fails the open.
 * "library.entry.ms" advances the clock for each directory entry.
 * Under the "library.scan" freeze point each entry takes a second, as on a
 * slow card, and the run freezes once a scan has refreshed the panel. */
struct folder { struct dirent **entries; int count, next; char path[4096]; };
struct folders { struct folder levels[8]; char name[256]; unsigned refreshes; };
static int listed(const struct dirent *entry) { return strcmp(entry->d_name, ".") && strcmp(entry->d_name, ".."); }
uint32_t newt_io_library_scope(uint32_t levels, newt_io_library_scope_callback callback, void *context) {
    if (levels > 8) return 0;
    struct folders folders;
    memset(&folders, 0, sizeof folders);
    folders.refreshes = refreshes;
    return callback(&folders, context);
}
uint32_t newt_io_library_open(void *scope, uint32_t depth, const char *path) {
    struct folders *f = scope;
    if (depth >= 8 || f->levels[depth].entries) return 0;
    ++work[CARD_LIST];
    char what[4200];
    snprintf(what, sizeof what, "card-list:%s", path);
    if (preview_store_fault(what) == 1) return 0;
    struct folder *level = &f->levels[depth];
    snprintf(level->path, sizeof level->path, "%s", fixture_path(path));
    level->count = scandir(level->path, &level->entries, listed, alphasort);
    level->next = 0;
    if (level->count < 0) { level->entries = NULL; return 0; }
    if (!level->entries) level->entries = malloc(1); /* an empty folder is still open */
    return 1;
}
uint32_t newt_io_library_next(void *scope, uint32_t depth, struct newt_io_library_entry *entry) {
    struct folders *f = scope;
    if (depth >= 8 || !f->levels[depth].entries) return 0;
    if (preview_conf_is("freeze", "library.scan")) {
        if (refreshes != f->refreshes) preview_freeze();
        preview_advance(1000);
    }
    struct folder *level = &f->levels[depth];
    if (level->next == level->count) return 1;
    const long entry_ms = preview_conf_long("library.entry.ms", 0);
    if (entry_ms > 0) preview_advance((uint32_t)entry_ms);
    const char *name = level->entries[level->next++]->d_name;
    preview_io_entry();
    char path[8192];
    struct stat s;
    snprintf(path, sizeof path, "%s/%s", level->path, name);
    if (stat(path, &s)) return 0;
    snprintf(f->name, sizeof f->name, "%s", name);
    *entry = (struct newt_io_library_entry){(const uint8_t *)f->name, strlen(f->name), (uint32_t)s.st_size, S_ISDIR(s.st_mode), 0};
    return 2;
}
uint32_t newt_io_library_close(void *scope, uint32_t depth) {
    struct folders *f = scope;
    if (depth >= 8 || !f->levels[depth].entries) return 0;
    struct folder *level = &f->levels[depth];
    for (int i = 0; i < level->count; ++i) free(level->entries[i]);
    free(level->entries);
    level->entries = NULL;
    return 1;
}
/* firmware/page_entry_directory.h's POSIX walker over the preview card: each
 * entry but "." and "..", then the end (a null name); size, time and type
 * only for a sized pass. The census counts on that end. */
int32_t newt_io_walk_pages(const char *folder, uint32_t sized,
                           uint32_t (*visit)(void *, const uint8_t *, size_t, uint64_t, int64_t, uint32_t), void *context) {
    if (!folder || sized > 1 || !visit || !context) return 0;
    ++work[CARD_LIST];
    char base[4096];
    snprintf(base, sizeof base, "%s", fixture_path(folder));
    DIR *d = opendir(base);
    if (!d) return 0;
    int good = 1;
    for (;;) {
        errno = 0;
        struct dirent *e = readdir(d);
        if (!e && errno) good = 0;
        if (e && (!strcmp(e->d_name, ".") || !strcmp(e->d_name, ".."))) continue;
        if (e) preview_io_entry();
        uint64_t bytes = 0;
        int64_t time = 0;
        uint32_t regular = 0;
        if (good && e && sized) {
            char path[8192];
            struct stat s;
            snprintf(path, sizeof path, "%s/%s", base, e->d_name);
            if (stat(path, &s)) good = 0;
            else { bytes = (uint64_t)s.st_size; time = s.st_mtime; regular = S_ISREG(s.st_mode) && s.st_size >= 0; }
        }
        good = good && visit(context, e ? (const uint8_t *)e->d_name : NULL, e ? strlen(e->d_name) : 0,
                             bytes, time, regular) == 1;
        if (!e || !good) break;
    }
    return closedir(d) == 0 && good;
}
struct cover_facts { int64_t size; uint64_t inode, device; int64_t seconds; uint64_t links; uint32_t mode; };
/* native/cover.cpp's host branches: this file system's lstat, fstat and rename. */
static int32_t cover_facts(int status, const struct stat *info, struct cover_facts *out) {
    if (status) return errno == EINTR ? 1 : errno == ENOENT ? 2 : errno == EEXIST ? 3 : errno == EIO ? 6 : 5;
    *out = (struct cover_facts){info->st_size, info->st_ino, info->st_dev, info->st_mtime, info->st_nlink, info->st_mode};
    return 0;
}
int32_t newt_cover_stat(const char *path, struct cover_facts *out) {
    if (preview_stat_fault(path)) { errno = EIO; return cover_facts(-1, NULL, out); }
    struct stat info;
    return cover_facts(lstat(fixture_path(path), &info), &info, out);
}
int32_t newt_cover_fstat(int32_t fd, struct cover_facts *out) {
    struct stat info;
    return cover_facts(fstat(fd, &info), &info, out);
}
_Bool newt_cover_complete_handle_metadata(void) { return 1; }
_Bool newt_cover_rename_replaces_destination(void) { return 1; }
int32_t newt_cover_heap_monitor_start(void) {
    if (cover_monitor_active) return -1;
    cover_usb_work = 0;
    cover_monitor_active = 1;
    return 0;
}
int32_t newt_cover_heap_monitor_stop(void) {
    if (!cover_monitor_active) return -1;
    cover_monitor_active = 0;
    /* A busy CDC send buffer after cover work; it drains on later UI passes. */
    if (cover_usb_work) {
        cover_usb_resume = nb_millis() + (uint32_t)preview_conf_long("cover.usb.pause_ms", 0);
        cover_input_begin = nb_millis() + (uint32_t)preview_conf_long("cover.paint_ms", 400) + 10;
        cover_input_end = cover_input_begin + (uint32_t)preview_conf_long("cover.drain.input_ms", 0);
    }
    return 0;
}
size_t newt_cover_heap_monitor_minimum(void) { return cover_monitor_active ? 150000 : 120000; }
size_t newt_cover_heap_monitor_largest(void) { return 110592; }
uint32_t newt_cover_stack_min_free(void) {
    if (cover_usb_model()) cover_trace("cover-formats.txt");
    return 4096;
}
/* The cover producer's heap, as native/cover.cpp over heap_caps: blocks up
 * to 64 KiB, charged their usable size plus the 16-byte block header. */
_Bool newt_cover_heap_supported(void) { return 1; }
/* "cover.heap.free=BYTES": the free heap cover work sees, so a test can make
 * Memory's live check refuse a large block. */
size_t newt_cover_heap_free_bytes(void) {
    preview_freeze_at("cover.work");
    /* A card open consumes heap after commit has begun, above the guard floor
     * but with too little spare room to admit another CRC block. */
    if (cover_heap_dropped) return 68 * 1024;
    const char *free_bytes = preview_conf("cover.heap.free");
    return free_bytes && *free_bytes ? (size_t)strtoul(free_bytes, NULL, 10) : 172032;
}
size_t newt_cover_heap_largest(void) { return 110592; }
size_t newt_cover_heap_charged(void *block) { return block ? malloc_usable_size(block) + 16 : SIZE_MAX; }
void newt_cover_heap_release(void *block) { free(block); }
void *newt_cover_heap_allocate(size_t bytes) {
    void *block = NULL;
    if (!bytes || bytes > 64 * 1024 || posix_memalign(&block, 16, bytes)) return NULL;
    if (newt_cover_heap_charged(block) > bytes + 128) { free(block); return NULL; }
    return block;
}
/* The DEV heap report's walk: this host heap has no blocks to visit. */
void newt_wifi_memory_report_walk(void *context, void (*visit)(void *, size_t, size_t, size_t, size_t, uint8_t)) {
    (void)context;
    (void)visit;
}
