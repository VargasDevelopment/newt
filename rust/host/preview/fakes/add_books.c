// SPDX-License-Identifier: MIT
// Card and HTTP ports for the firmware preview. Requests use the CC0 fixture.
#include "fixture.h"
#include "add_books_http.h"
#include "native_io.h"
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "../../../salamander/add-books/vendor/qrcodegen/qrcodegen.c"

extern int32_t nb_mount_sd(void);
extern void preview_advance(uint32_t ms);
extern void nb_delay_ms(uint32_t ms);
extern uint32_t nb_millis(void);
extern uint8_t np_tail(void *queue, uint8_t button);
extern void newt_wifi_fence(uint8_t raised);
int32_t nb_mount_add_books_sd(void) { return nb_mount_sd(); }
void nb_unmount_add_books_sd(void) { preview_update_trace("add-books", "unmount"); }
void newt_sd_disk_retries(uint32_t *reads, uint32_t *writes) {
    if (reads) *reads = 0;
    if (writes) *writes = 0;
}

static bool freeze_refresh;
static bool confirm_prompted, confirm_queued;

static long confirm_key_setting(void) {
    return preview_conf_long("add-books.confirm-key", -1);
}
/* "add-books.sync-keys=001": these keys land at once while the book is
 * staged, in place of the confirm key. Nothing is pressed after them, so the
 * visit closes, and Results restarts, at once only if those keys did it. */
static const char *sync_keys(void) { return preview_conf("add-books.sync-keys"); }

static bool scenario(const char *value) {
    const char *setting = getenv("NEWT_PREVIEW_ADD_BOOKS");
    return setting && strcmp(setting, value) == 0;
}

/* "touch": the visit waits for the reader's scripted steps. One upload of the
 * fixture starts once "add-books.upload-at" steps have played, and its body
 * arrives once "add-books.body-at" steps have played; until then it stalls as
 * a slow phone would, so taps land on Join, Receiving and the Stop prompt.
 * "add-books.tail-ms" holds the last bytes that long, so a step lands while
 * the book is checked, and "add-books.reply-ms" holds the book's reply, so a
 * step lands as it is sent. */
static bool played(const char *key) {
    long step = preview_conf_long(key, -1);
    return step >= 0 && (long)preview_script_step() >= step;
}

static const char *path_on_card(const char *path) {
    static char mounted[128];
    if (strncmp(path, "0:/", 3) != 0) abort();
    const int size = snprintf(mounted, sizeof(mounted), "/newt-sd%s", path + 2);
    if (size < 0 || (size_t)size >= sizeof(mounted)) abort();
    return mounted;
}
int32_t newt_add_space(uint32_t *free_clusters, uint32_t *cluster_bytes) {
    if (scenario("paused") || (long)preview_script_step() == preview_conf_long("add-books.space-fail-step", -1)) return -1;
    *free_clusters = 1024 * 1024;
    *cluster_bytes = 4096;
    return 0;
}
int32_t newt_add_stat(const char *path, uint64_t *bytes) {
    struct newt_io_stat info;
    int32_t result = newt_io_stat(path_on_card(path), 0, &info);
    if (result == N_MISSING) return 1;
    if (result != N_OK || info.size < 0) return -1;
    *bytes = (uint64_t)info.size;
    return info.kind == 2 ? 3 : info.kind == 1 ? 4 : -1;
}
int32_t newt_add_check_dir(const char *path) {
    void *dir;
    int32_t status = newt_io_opendir(path_on_card(path), &dir);
    if (status == N_MISSING) return 0;
    if (status != N_OK) return -1;
    return newt_io_closedir(dir) == N_OK ? 0 : -1;
}
int32_t newt_add_list(const char *path,
                      bool (*visit_entry)(const uint8_t *, size_t, bool, void *),
                      void *context) {
    void *dir;
    int32_t status = newt_io_opendir(path_on_card(path), &dir);
    if (status == N_MISSING) return 1;
    if (status != N_OK) return -1;
    const char *name;
    uint32_t kind;
    while ((status = newt_io_readdir_entry(dir, &name, &kind)) == 0 && name) {
        if (!visit_entry((const uint8_t *)name, strlen(name), kind == 1, context)) break;
    }
    return newt_io_closedir(dir) || status ? -1 : 0;
}
int32_t newt_add_unlink(const char *path) {
    return newt_io_unlink(path_on_card(path)) == N_OK ? 0 : -1;
}
int32_t newt_add_mkdir(const char *path) { return newt_io_mkdir(path_on_card(path)) == N_OK ? 0 : -1; }
int32_t newt_add_rename(const char *from, const char *to) {
    char source[128];
    strcpy(source, path_on_card(from));
    if (scenario("problems")) return -1;
    const int result = newt_io_rename(source, path_on_card(to));
    if (result == N_OK && scenario("finishing")) {
        preview_advance(600000);
        freeze_refresh = true;
    }
    return result == N_OK ? 0 : -1;
}
int32_t newt_add_open(const char *path, bool create, void **out, uint64_t *bytes, uint32_t *first_cluster) {
    if (!create && !strncmp(path, "0:/Newt/Books/", sizeof("0:/Newt/Books/") - 1)) {
        preview_advance((uint32_t)preview_conf_long("add-books.destination-read-ms", 0));
    }
    int32_t fd;
    int32_t result = newt_io_open(path_on_card(path), create ? 5 : 0, &fd);
    if (result == N_EXISTS) return 2;
    if (result != N_OK) return -1;
    struct newt_io_stat info;
    if (newt_io_fstat(fd, &info) != N_OK || info.size < 0) {
        newt_io_close(fd);
        return -1;
    }
    *out = (void *)(uintptr_t)(fd + 1);
    *bytes = (uint64_t)info.size;
    *first_cluster = 0;
    return 0;
}
static int32_t descriptor(void *file) { return (int32_t)(uintptr_t)file - 1; }
int32_t newt_add_seek(void *file, uint32_t at) {
    // Admission uses positioned reads. Staging and digest read-back are sequential.
    FILE *injection = fopen(preview_path("add-books-admission.txt"), "r");
    if (injection) {
        const int fault = fgetc(injection);
        fclose(injection);
        remove(preview_path("add-books-admission.txt"));
        if (fault == 'f') return -1;
        if (fault == 't') preview_advance(30000);
    }
    uint64_t result;
    return newt_io_seek(descriptor(file), at, &result) == N_OK && result == at ? 0 : -1;
}
int32_t newt_add_read(void *file, uint8_t *out, uint32_t length) {
    size_t bytes;
    return newt_io_read(descriptor(file), out, length, &bytes) == N_OK ? (int32_t)bytes : -1;
}
int32_t newt_add_write(void *file, const uint8_t *data, uint32_t length) {
    size_t bytes;
    return newt_io_write(descriptor(file), data, length, &bytes) == N_OK ? (int32_t)bytes : -1;
}
int32_t newt_add_sync(void *file) {
    int32_t result = newt_io_sync(descriptor(file)) == N_OK ? 0 : -1;
    long key = confirm_key_setting();
    if (result == 0 && key >= 0 && confirm_prompted && !confirm_queued) {
        confirm_queued = true;
        const char *keys = sync_keys();
        if (!keys) np_tail(NULL, (uint8_t)key);
        for (; keys && *keys; keys++) np_tail(NULL, (uint8_t)(*keys - '0'));
    }
    return result;
}
int32_t newt_add_close(void *file) { return newt_io_close(descriptor(file)) == N_OK ? 0 : -1; }

struct Join {
    char ssid[10], password[11];
    uint8_t qr[qrcodegen_BUFFER_LEN_FOR_VERSION(4)];
};
static struct Request req;
static bool live;
static uint8_t epub[32768];
static size_t epub_bytes;
static unsigned request_number;
static unsigned visit_number;

/* "add-books.radio=stuck": the radio never stops, so every close fails. The
 * firmware must restart at once; a later paint freezes so a test sees it. */
static bool radio_stuck(void) { return preview_conf_is("add-books.radio", "stuck"); }
static bool fail_kind(const char *kind) {
    return preview_conf_is("add-books.fail", kind) || preview_conf_is("wifi.fail", kind);
}

static bool open_session_state(struct Join *join) {
    request_number = 0;
    confirm_prompted = false;
    confirm_queued = false;
    freeze_refresh = false;
    epub_bytes = 0;
    visit_number++;
    if (preview_conf("add-books.battery")) {
        FILE *trace = fopen(preview_path("add-books-radio.txt"), "a");
        if (!trace) abort();
        fputs("open\n", trace);
        fclose(trace);
    }
    newt_wifi_fence(1);
    if (fail_kind("init") || scenario("failed")) return false;
    strcpy(join->ssid, "Newt-7K2Q");
    strcpy(join->password, "fkrwptajzq");
    uint8_t scratch[sizeof join->qr];
    if (!qrcodegen_encodeText("WIFI:T:WPA;S:Newt-7K2Q;P:fkrwptajzq;;", scratch, join->qr,
            qrcodegen_Ecc_QUARTILE, 4, 4, qrcodegen_Mask_AUTO, false)) abort();
    if (scenario("receiving") || scenario("results") || scenario("between")
        || scenario("stop") || scenario("finishing") || scenario("problems")
        || scenario("touch") || confirm_key_setting() >= 0) {
        FILE *file = fopen("tests/fixtures/the-small-lantern.epub", "rb");
        if (!file) abort();
        epub_bytes = fread(epub, 1, sizeof(epub), file);
        if (!feof(file) || ferror(file)) abort();
        fclose(file);
        /* "add-books.invalid=1": without its end-of-archive record the book
         * is no EPUB at all, so its check fails. */
        if (preview_conf_long("add-books.invalid", 0)) memset(epub + epub_bytes - 22, 0, 22);
    }
    live = scenario("http");
    if (live) preview_http_open();
    preview_update_trace("add-books", "open");
    return true;
}

void *newt_add_net_listen_sta(struct Join *join, char *ip, size_t length) {
    if (!open_session_state(join)) return NULL;
    snprintf(ip, length, "192.0.2.1");
    return &req;
}

void newt_add_net_end_sta(void *network) {
    (void)network;
    if (live) { preview_http_close(); live = false; }
    freeze_refresh = scenario("idle");
}

void *newt_add_net_open(struct Join *join, bool *stuck) {
    if (open_session_state(join)) return &req;
    freeze_refresh = scenario("failed");
    *stuck = radio_stuck();
    if (!*stuck) newt_wifi_fence(0);
    return NULL;
}

void *newt_add_net_open_a4(struct Join *join, bool *ready, bool *init_failed) {
    *ready = open_session_state(join);
    *init_failed = fail_kind("init");
    return &req;
}

void newt_add_net_close_sockets(void *network) {
    (void)network;
    if (live) { preview_http_close(); live = false; }
}

bool newt_add_net_stop_wifi(void *network) {
    (void)network;
    preview_update_trace("add-books", "stop");
    return !(radio_stuck() || fail_kind("stop"));
}

bool newt_add_net_clear_config(void *network) {
    (void)network;
    preview_update_trace("add-books", "wipe");
    return !fail_kind("wipe");
}

bool newt_add_net_deinit_wifi(void *network) {
    (void)network;
    preview_update_trace("add-books", "deinit");
    return !fail_kind("deinit");
}

bool newt_add_net_destroy_netif(void *network) {
    (void)network;
    preview_update_trace("add-books", "destroy");
    return !fail_kind("netif");
}

bool newt_add_net_delete_loop(void *network) {
    (void)network;
    preview_update_trace("add-books", "delete");
    return !fail_kind("loop");
}

void newt_add_net_release(void *network, bool free_object) {
    (void)network;
    (void)free_object;
    if (confirm_key_setting() >= 0) {
        FILE *file = fopen(preview_path("add-books-confirm-ms.txt"), "w");
        if (file) { fprintf(file, "%u\n", (unsigned)nb_millis()); fclose(file); }
        if (!sync_keys()) np_tail(NULL, 1);
    }
    freeze_refresh = radio_stuck() || scenario("results") || scenario("idle") || scenario("problems");
}

bool newt_add_net_close(void *network) {
    (void)network;
    if (radio_stuck()) { freeze_refresh = true; return false; }
    if (live) { preview_http_close(); live = false; }
    newt_wifi_fence(0);
    if (confirm_key_setting() >= 0) {
        FILE *file = fopen(preview_path("add-books-confirm-ms.txt"), "w");
        if (file) { fprintf(file, "%u\n", (unsigned)nb_millis()); fclose(file); }
        if (!sync_keys()) np_tail(NULL, 1);
    }
    freeze_refresh = scenario("results") || scenario("idle") || scenario("problems");
    return true;
}

void *newt_add_net_next(void *network) {
    (void)network;
    if (live) return preview_http_next(&req) ? &req : NULL;
    if (confirm_key_setting() < 0 && (!getenv("NEWT_PREVIEW_ADD_BOOKS") || scenario("join") || preview_conf("add-books.battery"))) preview_freeze();
    if (scenario("idle")) { preview_advance(600000); return NULL; }
    if (scenario("touch") && request_number == 0 && !played("add-books.upload-at")) {
        nb_delay_ms(50);
        return NULL;
    }
    if (epub_bytes && request_number == 0) {
        static char named[128];
        const char *override = visit_number == 2 ? preview_conf("add-books.book-name-2") : NULL;
        if (!override) override = preview_conf("add-books.book-name");
        const char *chosen = override ? override : "The Small Lantern.epub";
        size_t len = strlen(chosen);
        if (len >= sizeof named) abort();
        memcpy(named, chosen, len + 1);
        req = (struct Request){"/books/names", (const uint8_t *)named, len, 0, true};
    } else if (epub_bytes && request_number == 1) {
        req = (struct Request){"/books/1", epub, epub_bytes, 0, true};
    } else if (epub_bytes && request_number == 2 && preview_conf_is("add-books.retry", "1")) {
        static char named2[128];
        const char *chosen = preview_conf("add-books.book-name");
        if (!chosen) chosen = "The Small Lantern.epub";
        size_t len = strlen(chosen);
        if (len >= sizeof named2) abort();
        memcpy(named2, chosen, len + 1);
        req = (struct Request){"/books/names", (const uint8_t *)named2, len, 0, true};
    } else if (epub_bytes && request_number == 3 && preview_conf_is("add-books.retry", "1")) {
        req = (struct Request){"/books/2", epub, epub_bytes, 0, true};
    } else {
        if (confirm_key_setting() >= 0) {
            if (sync_keys()) nb_delay_ms(50);
            else {
                np_tail(NULL, 0);
                np_tail(NULL, 1);
            }
            return NULL;
        }
        if (scenario("between")) preview_freeze();
        if (scenario("results") || scenario("problems")) preview_advance(600000);
        else nb_delay_ms(50);
        return NULL;
    }
    request_number++;
    return &req;
}

const char *newt_add_net_uri(struct Request *req) { return req->uri; }
bool newt_add_net_post(struct Request *req) { return req->post; }
size_t newt_add_net_size(struct Request *req) { return req->size; }
bool newt_add_net_header(struct Request *req, const char *name, char *out, size_t length) {
    (void)req;
    const char *value = NULL;
    char size[20];
    if (!strcmp(name, "Host")) value = "192.168.4.1";
    else if (!strcmp(name, "Origin")) value = "http://192.168.4.1";
    else if (!strcmp(name, "X-Newt-Session")) value = "00000000000000000000000000000000";
    else if (!strcmp(name, "X-Newt-Size")) {
        snprintf(size, sizeof size, "%zu", epub_bytes);
        value = size;
    } else if (!strcmp(name, "X-Newt-Position")) value = "2/5";
    if (live) return preview_http_header(name, out, length, value);
    if (!value || strlen(value) >= length) return false;
    strcpy(out, value);
    return true;
}
int32_t newt_add_net_read(struct Request *req, uint8_t *out, size_t length) {
    if (length > req->size - req->read) length = req->size - req->read;
    if (live) {
        int32_t count = preview_http_read(out, length);
        if (count > 0) req->read += (size_t)count;
        return count;
    }
    if (req->body == epub) {
        if (preview_conf_is("add-books.retry", "1") && request_number == 2 && req->read >= 1024) {
            return 0;
        }
        if (scenario("touch") && !played("add-books.body-at")) {
            nb_delay_ms(250);
            return -2;
        }
        const long tail_ms = preview_conf_long("add-books.tail-ms", 0);
        if (scenario("touch") && tail_ms > 0 && req->read + length == req->size) nb_delay_ms((uint32_t)tail_ms);
        if (scenario("receiving")) preview_freeze();
        if (scenario("stop")) {
            if (req->read) preview_freeze();
            nb_delay_ms(4000);
            req->read = 1;
            return -2;
        }
        if (confirm_key_setting() >= 0 && !confirm_prompted) {
            confirm_prompted = true;
            np_tail(NULL, 0);
            return -2;
        }
    }
    memcpy(out, req->body + req->read, length);
    req->read += length;
    return (int32_t)length;
}
void newt_add_net_reply(struct Request *req, const char *status, const char *mime, const uint8_t *body, size_t length, bool gzip) {
    if (gzip) abort();
    const long reply_ms = preview_conf_long("add-books.reply-ms", 0);
    if (scenario("touch") && reply_ms > 0 && req->body == epub) nb_delay_ms((uint32_t)reply_ms);
    if (live) preview_http_reply(status, mime, body, length);
    FILE *file = fopen(preview_path("http.txt"), "a");
    if (file) { fprintf(file, "%s %.*s\n", status, (int)length, body); fclose(file); }
}
void newt_add_net_complete(struct Request *req) { (void)req; if (live) preview_http_complete(); }
void preview_add_books_refresh(void) { if (freeze_refresh) preview_freeze(); }
