/* Drive the same FatFs port through the frozen operation recorder. */
#include <openssl/evp.h>
#include <stdio.h>
#include <string.h>
#include "fatfs_ops.h"
#include "diskio.h"
#include "ref_transfer.h"
#include "seeds.h"

static const char *taken_at_rename;
// The frozen sentinel uses .EPB to occupy exactly one short entry.
static const char *seed_path(const char *path) {
    return strcmp(path, "0:/Newt/Books/COLLIDE.EPUB") == 0 ? "0:/Newt/Books/COLLIDE.EPB" : path;
}

static FRESULT transfer_stat(const char *path, FILINFO *info) {
    path = seed_path(path);
    if (taken_at_rename && strcmp(path, taken_at_rename) == 0) {
        taken_at_rename = NULL;
        return FR_NO_FILE;
    }
    return fh_stat(path, info);
}

static bool fail_space;
static FRESULT transfer_space(const char *path, DWORD *clusters, FATFS **fs) {
    return fail_space ? FR_DISK_ERR : f_getfree(path, clusters, fs);
}

#define ADD_BOOKS_GET_FREE transfer_space
#define ADD_BOOKS_FAT_CALL(op) host_##op
#define host_stat transfer_stat
#define host_opendir fh_opendir
static uint32_t books_readdir_calls;
static FRESULT host_readdir(FHDir *dp, FILINFO *fno) {
    if (strcmp(dp->path, "0:/Newt/Books") == 0) books_readdir_calls++;
    return fh_readdir(dp, fno);
}
#define host_closedir fh_closedir
#define host_mkdir fh_mkdir
#define host_unlink fh_unlink
static FRESULT host_rename(const char *from, const char *to) {
    return fh_rename(from, seed_path(to));
}
static FRESULT host_open(FHFile *file, const char *path, BYTE mode) {
    return fh_open(file, seed_path(path), mode);
}
#define host_read fh_read
#define host_write fh_write
#define host_sync fh_sync
#define host_close fh_close
static FRESULT host_lseek(FHFile *file, FSIZE_t at) { return f_lseek(&file->fil, at); }
#define ADD_BOOKS_FIRST_CLUSTER(file) ((file)->fil.obj.sclust)
#define ADD_BOOKS_FILE_SIZE(file) f_size(&(file)->fil)
static uint32_t fail_lba_start = UINT32_MAX;
static uint32_t fail_lba_end = 0;
static uint32_t fail_lba_remaining = 0;

DRESULT __real_ff_disk_read(BYTE drive, BYTE *data, LBA_t sector, UINT count);
DRESULT __real_ff_disk_write(BYTE drive, const BYTE *data, LBA_t sector, UINT count);
DRESULT __real_ff_disk_ioctl(BYTE drive, BYTE cmd, void *data);

static DRESULT measured_disk_read(BYTE drive, BYTE *data, LBA_t sector, UINT count) {
    return __real_ff_disk_read(drive, data, sector, count);
}

static DRESULT measured_disk_write(BYTE drive, const BYTE *data, LBA_t sector, UINT count) {
    if (drive == 0 && fail_lba_remaining > 0 && sector >= fail_lba_start && sector < fail_lba_end) {
        fail_lba_remaining--;
        return RES_ERROR;
    }
    return __real_ff_disk_write(drive, data, sector, count);
}

static DRESULT measured_disk_ioctl(BYTE drive, BYTE cmd, void *data) {
    return __real_ff_disk_ioctl(drive, cmd, data);
}

#define ADD_BOOKS_HOST_DISK
#define ADD_BOOKS_DISK_READ measured_disk_read
#define ADD_BOOKS_DISK_WRITE measured_disk_write
#define ADD_BOOKS_DISK_IOCTL measured_disk_ioctl
typedef FHFile AddFile;
typedef FHDir AddDir;
#ifndef ADD_BOOKS_FAT_SOURCE
#define ADD_BOOKS_FAT_SOURCE "../../salamander/native_io/native/add_books_fat.c"
#endif
#include ADD_BOOKS_FAT_SOURCE

uint8_t add_books_transfer(const char *name, const uint8_t *payload, uint32_t size,
                          const uint32_t *stems, uint32_t stem_count, uint32_t reserve);

FHTransferOutcome production_transfer(const RefTransferSpec *spec) {
    uint32_t stems[REF_MAX_STEM_ATTEMPTS];
    for (uint32_t i = 0; i < spec->stem_count; ++i) {
        uint32_t digit_place = 1;
        stems[i] = 0;
        for (int j = 4; j < 8; ++j) {
            unsigned char c = spec->stems[i][j];
            stems[i] += digit_place * (c <= '9' ? c - '0' : c - 'A' + 10);
            digit_place *= 36;
        }
    }
    taken_at_rename = spec->skip_compare_for_w5_race ? spec->dest_path : NULL;
    const char *name = strrchr(spec->dest_path, '/') + 1;
    if (strcmp(name, "COLLIDE.EPB") == 0) name = "COLLIDE.EPUB";
    uint8_t result = add_books_transfer(name, spec->payload, spec->payload_len, stems,
                                        spec->stem_count, 0);
    taken_at_rename = NULL;
    switch (result) {
        case 0: return FH_OUTCOME_ADDED;
        case 1: return FH_OUTCOME_ALREADY_ON_NEWT;
        case 2: return FH_OUTCOME_DIFFERENT_COPY;
        default: return FH_OUTCOME_NOT_CONFIRMED;
    }
}

void *add_hash_start(void) {
    EVP_MD_CTX *ctx = EVP_MD_CTX_new();
    if (!ctx || EVP_DigestInit_ex(ctx, EVP_sha256(), NULL) != 1) {
        EVP_MD_CTX_free(ctx);
        return NULL;
    }
    return ctx;
}
bool add_hash_update(void *ctx, const uint8_t *bytes, size_t length) {
    return EVP_DigestUpdate(ctx, bytes, length) == 1;
}
bool add_hash_finish(void *ctx, uint8_t *output) {
    return EVP_DigestFinal_ex(ctx, output, NULL) == 1;
}
void add_hash_drop(void *ctx) {
    EVP_MD_CTX_free(ctx);
}

bool production_card_ready(void);
bool production_sweep_incoming(uint32_t *removed);
bool production_integrity_fault(void);
bool production_recover_transfers(void);

bool production_fault_close_checks(void) {
    SeedBundle seed;
    SectorDisk disk;
    FHContext ctx;
    if (!seed_build(SEED_LFN_BOUNDARIES_FAT32, &seed)) return false;
    if (!sector_disk_init(&disk, &seed.image)) {
        seed_free(&seed);
        return false;
    }
    sector_disk_bind_active(&disk);
    fh_ctx_init(&ctx);
    fh_ctx_set_active(&ctx);
    static const uint8_t payload[3072] = {1};
    const char *stems[] = {"NEWT0000"};
    const RefTransferSpec spec = {.stems = stems, .stem_count = 1, .dest_path = "0:/Newt/Books/Fault.epub",
        .payload = payload, .payload_len = sizeof(payload)};
    const struct { FHOpKind op; unsigned occurrence; FHInjectMode mode; FRESULT result; } cases[] = {
        {FH_OP_WRITE, 1, FH_INJECT_ERROR, FR_INT_ERR},
        {FH_OP_WRITE, 1, FH_INJECT_ERROR, FR_DISK_ERR},
        {FH_OP_WRITE, 1, FH_INJECT_SHORT_WRITE_OK, FR_OK},
        {FH_OP_SYNC, 0, FH_INJECT_ERROR, FR_DISK_ERR},
    };
    bool good = true;
    for (size_t i = 0; i < sizeof(cases) / sizeof(*cases); ++i) {
        FATFS fs;
        sector_disk_reset_overlay(&disk);
        sector_disk_reset_faults(&disk);
        fh_ctx_reset(&ctx);
        if (f_mount(&fs, "0:", 1) != FR_OK) { good = false; break; }
        fh_fault_set(&ctx, cases[i].op, cases[i].occurrence, cases[i].mode, cases[i].result);
        // Failing one transfer closes + unlinks its stage file, then the very
        // next transfer in the same session succeeds cleanly!
        bool first_failed = production_transfer(&spec) == FH_OUTCOME_NOT_CONFIRMED
            && ctx.fault.triggered && ctx.fault.op_counts[FH_OP_CLOSE] == 1
            && ctx.fault.op_counts[FH_OP_UNLINK] == 1;
        fh_ctx_reset(&ctx);
        bool retry_added = production_transfer(&spec) == FH_OUTCOME_ADDED;
        good = first_failed && retry_added;
        f_mount(NULL, "0:", 0);
        if (!good) break;
    }
    fh_ctx_free(&ctx);
    sector_disk_free(&disk);
    seed_free(&seed);
    puts(good ? "PASS production fault cleanup and in-place retry"
              : "FAIL production fault cleanup or in-place retry");
    return good;
}

bool production_read_and_budget_checks(void) {
    SeedBundle seed;
    SectorDisk disk;
    FHContext ctx;
    if (!seed_build(SEED_LFN_BOUNDARIES_FAT32, &seed)) return false;
    if (!sector_disk_init(&disk, &seed.image)) {
        seed_free(&seed);
        return false;
    }
    sector_disk_bind_active(&disk);
    fh_ctx_init(&ctx);
    fh_ctx_set_active(&ctx);
    FATFS fs;
    bool good = f_mount(&fs, "0:", 1) == FR_OK;
    const uint64_t before = disk.sector_writes_attempted;
    const char *step = "mount";
    if (good) { step = "card_ready"; good = production_card_ready(); }
    if (good) {
        step = "card_ready_readdir_fault";
        fh_fault_set(&ctx, FH_OP_READDIR, 0, FH_INJECT_ERROR, FR_INT_ERR);
        good = !production_card_ready() && ctx.fault.triggered;
        fh_ctx_reset(&ctx);
    }
    if (good) {
        step = "card_ready_space_fault";
        fail_space = true;
        good = !production_card_ready();
        fail_space = false;
    }
    if (good) {
        step = "integrity_fault";
        fh_ctx_reset(&ctx);
        fh_fault_set(&ctx, FH_OP_STAT, 0, FH_INJECT_ERROR, FR_INT_ERR);
        good = production_integrity_fault() && ctx.fault.triggered;
        fh_ctx_reset(&ctx);
    }

    const uint8_t payload[] = {1, 2, 3, 4};
    const uint32_t stems[] = {0};
    if (good) {
        step = "budget_full";
        good = add_books_transfer("Budget.epub", payload, sizeof(payload), stems, 1, UINT32_MAX) == 4
            && disk.sector_writes_attempted == before;
    }
    if (good) { step = "recover_transfers"; good = production_recover_transfers(); }

    // 1. Transient 1-shot RES_ERROR on write recovers via shared diskio retry and increments retry counter.
    if (good) {
        step = "transient_retry";
        uint32_t r0 = 0, w0 = 0, r1 = 0, w1 = 0;
        newt_sd_disk_retries(&r0, &w0);
        disk.fail_write_once_at = (int64_t)disk.sector_writes_attempted + 1;
        good = add_books_transfer("RetryOk.epub", payload, sizeof(payload), stems, 1, 0) == 0;
        disk.fail_write_once_at = -1;
        newt_sd_disk_retries(&r1, &w1);
        good = good && (w1 > w0);
    }

    // 2. Persistent 4-attempt FAT2 RES_ERROR exhausts retries, fails THAT book (never Added),
    //    cleans up stage, and does NOT latch the session (next book succeeds).
    if (good) {
        step = "fat2_persistent_guard";
        const uint32_t fat2_start = seed.snapshot.geom.fat_start_lba + seed.snapshot.geom.fat_size;
        fail_lba_start = fat2_start;
        fail_lba_end = fat2_start + seed.snapshot.geom.fat_size;
        fail_lba_remaining = 8;
        good = add_books_transfer("Fat2Fail.epub", payload, sizeof(payload), stems, 1, 0) == 3;
        fail_lba_start = UINT32_MAX;
        fail_lba_end = 0;
        fail_lba_remaining = 0;
        if (good) {
            step = "after_fat2_unlatched";
            good = add_books_transfer("AfterFat2.epub", payload, sizeof(payload), stems, 1, 0) == 0;
        }
    }

    // 3. Startup sweep removes 0-byte and non-empty NEWT*.NXS leftovers while preserving foreign files.
    FILINFO info;
    if (good) {
        step = "sweep_incoming";
        FIL f;
        UINT bw = 0;
        uint32_t swept = 0;
        good = f_open(&f, "0:/Newt/Incoming/NEWT1111.NXS", FA_CREATE_NEW | FA_WRITE) == FR_OK && f_close(&f) == FR_OK
            && f_open(&f, "0:/Newt/Incoming/NEWT2222.NXS", FA_CREATE_NEW | FA_WRITE) == FR_OK && f_close(&f) == FR_OK
            && f_open(&f, "0:/Newt/Incoming/NEWT3333.NXS", FA_CREATE_NEW | FA_WRITE) == FR_OK
            && f_write(&f, payload, sizeof(payload), &bw) == FR_OK && bw == sizeof(payload) && f_close(&f) == FR_OK
            && production_sweep_incoming(&swept) && swept == 3
            && f_stat("0:/Newt/Incoming/NEWT1111.NXS", &info) == FR_NO_FILE
            && f_stat("0:/Newt/Incoming/NEWT2222.NXS", &info) == FR_NO_FILE
            && f_stat("0:/Newt/Incoming/NEWT3333.NXS", &info) == FR_NO_FILE
            && f_stat(seed.foreign_incoming_path, &info) == FR_OK;
    }

    // 3b. Oversized book filename (> FILENAME_BYTES) in Books must fail closed on non-empty stage.
    if (good) {
        step = "sweep_oversized_book_fail_closed";
        FIL f;
        UINT bw = 0;
        uint32_t swept = 99;
        const char *long_book = "0:/Newt/Books/0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789.epub";
        good = f_open(&f, long_book, FA_CREATE_NEW | FA_WRITE) == FR_OK
            && f_write(&f, payload, sizeof(payload), &bw) == FR_OK && bw == sizeof(payload) && f_close(&f) == FR_OK
            && f_open(&f, "0:/Newt/Incoming/NEWT4444.NXS", FA_CREATE_NEW | FA_WRITE) == FR_OK
            && f_write(&f, payload, sizeof(payload), &bw) == FR_OK && bw == sizeof(payload) && f_close(&f) == FR_OK
            && production_sweep_incoming(&swept) && swept == 0
            && f_stat("0:/Newt/Incoming/NEWT4444.NXS", &info) == FR_OK;
    }

    f_mount(NULL, "0:", 0);
    fh_ctx_free(&ctx);
    sector_disk_free(&disk);
    seed_free(&seed);

    // 4. Crosslink guard: sweep_incoming on torn-rename SEED_V4_LOST_MARKER_CUT33_FAT16
    //    MUST skip crosslinked NEWT0001.NXS so Crosslinked v4 Book.epub stays 100% intact.
    if (good) {
        step = "sweep_crosslink_guard";
        SeedBundle xseed;
        SectorDisk xdisk;
        FHContext xctx;
        if (!seed_build(SEED_V4_LOST_MARKER_CUT33_FAT16, &xseed)) return false;
        if (!sector_disk_init(&xdisk, &xseed.image)) { seed_free(&xseed); return false; }
        sector_disk_bind_active(&xdisk);
        fh_ctx_init(&xctx);
        fh_ctx_set_active(&xctx);
        FATFS xfs;
        uint32_t xswept = 99;
        good = f_mount(&xfs, "0:", 1) == FR_OK
            && production_sweep_incoming(&xswept) && xswept == 0
            && f_stat("0:/Newt/Incoming/NEWT0001.NXS", &info) == FR_OK
            && f_stat("0:/Newt/Books/Crosslinked v4 Book.epub", &info) == FR_OK
            && info.fsize == 5120u;
        f_mount(NULL, "0:", 0);
        fh_ctx_free(&xctx);
        sector_disk_free(&xdisk);
        seed_free(&xseed);
    }

    // 5. Bounded sweep: one pass over Books for many books + multiple stages, and
    //    fail-closed early stop when Books exceeds SWEEP_BOOKS_BUDGET (256).
    if (good) {
        SeedBundle bseed;
        SectorDisk bdisk;
        FHContext bctx;
        if (!seed_build(SEED_EMPTY_FAT32, &bseed)) return false;
        if (!sector_disk_init(&bdisk, &bseed.image)) { seed_free(&bseed); return false; }
        sector_disk_bind_active(&bdisk);
        fh_ctx_init(&bctx);
        fh_ctx_set_active(&bctx);
        FATFS bfs;
        good = f_mount(&bfs, "0:", 1) == FR_OK;
        if (good) {
            FRESULT r1 = f_mkdir("0:/Newt");
            FRESULT r2 = f_mkdir("0:/Newt/Books");
            FRESULT r3 = f_mkdir("0:/Newt/Incoming");
            good = (r1 == FR_OK || r1 == FR_EXIST)
                && (r2 == FR_OK || r2 == FR_EXIST)
                && (r3 == FR_OK || r3 == FR_EXIST);
        }
        FIL f;
        UINT bw = 0;
        char path[64];
        if (good) {
            step = "sweep_many_books_single_pass";
            for (unsigned i = 0; good && i < 60; ++i) {
                snprintf(path, sizeof(path), "0:/Newt/Books/b%03u.epub", i);
                good = f_open(&f, path, FA_CREATE_NEW | FA_WRITE) == FR_OK && f_close(&f) == FR_OK;
            }
            for (unsigned i = 1; good && i <= 6; ++i) {
                snprintf(path, sizeof(path), "0:/Newt/Incoming/NEWT000%u.NXS", i);
                good = f_open(&f, path, FA_CREATE_NEW | FA_WRITE) == FR_OK
                    && f_write(&f, payload, sizeof(payload), &bw) == FR_OK && bw == sizeof(payload) && f_close(&f) == FR_OK;
            }
            uint32_t swept = 0;
            books_readdir_calls = 0;
            good = good && production_sweep_incoming(&swept) && swept == 6
                && books_readdir_calls <= 65;
        }
        if (good) {
            step = "sweep_books_budget_fail_closed";
            // Push Books above SWEEP_BOOKS_BUDGET (256 -> 280 files).
            for (unsigned i = 60; good && i < 280; ++i) {
                snprintf(path, sizeof(path), "0:/Newt/Books/b%03u.epub", i);
                good = f_open(&f, path, FA_CREATE_NEW | FA_WRITE) == FR_OK && f_close(&f) == FR_OK;
            }
            for (unsigned i = 1; good && i <= 4; ++i) {
                snprintf(path, sizeof(path), "0:/Newt/Incoming/NEWT001%u.NXS", i);
                good = f_open(&f, path, FA_CREATE_NEW | FA_WRITE) == FR_OK
                    && f_write(&f, payload, sizeof(payload), &bw) == FR_OK && bw == sizeof(payload) && f_close(&f) == FR_OK;
            }
            for (unsigned i = 1; good && i <= 2; ++i) {
                snprintf(path, sizeof(path), "0:/Newt/Incoming/NEWT002%u.NXS", i);
                good = f_open(&f, path, FA_CREATE_NEW | FA_WRITE) == FR_OK && f_close(&f) == FR_OK;
            }
            uint32_t swept = 99;
            books_readdir_calls = 0;
            good = good && production_sweep_incoming(&swept) && swept == 2
                && books_readdir_calls <= 258;
            for (unsigned i = 1; good && i <= 4; ++i) {
                snprintf(path, sizeof(path), "0:/Newt/Incoming/NEWT001%u.NXS", i);
                good = f_stat(path, &info) == FR_OK;
            }
        }
        f_mount(NULL, "0:", 0);
        fh_ctx_free(&bctx);
        sector_disk_free(&bdisk);
        seed_free(&bseed);
    }

    if (good) {
        puts("PASS production self-healing, bounded retry, FAT2 guard, and crosslink sweep");
    } else {
        fprintf(stderr, "FAIL production self-healing check at step=%s\n", step);
    }
    return good;
}
