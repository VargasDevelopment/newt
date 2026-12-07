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

static bool fail_space, zero_cluster_bytes;
static FRESULT transfer_space(const char *path, DWORD *clusters, FATFS **fs) {
    static FATFS no_geometry;
    if (fail_space) return FR_DISK_ERR;
    if (zero_cluster_bytes) {
        *clusters = 0;
        *fs = &no_geometry;
        return FR_OK;
    }
    return f_getfree(path, clusters, fs);
}

#define ADD_BOOKS_GET_FREE transfer_space
#define ADD_BOOKS_FAT_CALL(op) host_##op
#define host_stat transfer_stat
#define host_opendir fh_opendir
static uint32_t incoming_readdir_calls;
static uint32_t books_readdir_calls;
static FRESULT host_readdir(FHDir *dp, FILINFO *fno) {
    if (strcmp(dp->path, "0:/Newt/Books") == 0) books_readdir_calls++;
    if (strcmp(dp->path, "0:/Newt/Incoming") == 0) incoming_readdir_calls++;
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
static LBA_t fail_read_lba;
static unsigned disk_sectors_read, failed_sector_reads;

DRESULT __real_ff_disk_read(BYTE drive, BYTE *data, LBA_t sector, UINT count);
DRESULT __real_ff_disk_write(BYTE drive, const BYTE *data, LBA_t sector, UINT count);
DRESULT __real_ff_disk_ioctl(BYTE drive, BYTE cmd, void *data);

static DRESULT measured_disk_read(BYTE drive, BYTE *data, LBA_t sector, UINT count) {
    disk_sectors_read += count;
    if (drive == 0 && fail_read_lba && sector == fail_read_lba) {
        ++failed_sector_reads;
        return RES_ERROR;
    }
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
bool production_admission_cleanup_fault(void);

static bool card_readiness_checks(void) {
    const char *dirs[] = {"0:/Newt/Books", "0:/Newt/Incoming"};
    const char *backups[] = {"0:/Newt/OldBooks", "0:/Newt/OldIncoming"};
    for (unsigned d = 0; d < 2; ++d) {
        if (f_rename(dirs[d], backups[d]) != FR_OK || !production_card_ready()) return false;
        FIL file;
        if (f_open(&file, dirs[d], FA_CREATE_NEW | FA_WRITE) != FR_OK || f_close(&file) != FR_OK
            || production_card_ready() || f_unlink(dirs[d]) != FR_OK
            || f_mkdir(dirs[d]) != FR_OK) return false;
        FF_DIR dir;
        if (f_opendir(&dir, dirs[d]) != FR_OK) return false;
        LBA_t first_sector = dir.sect;
        if (f_closedir(&dir) != FR_OK) return false;
        fail_read_lba = first_sector;
        failed_sector_reads = 0;
        bool rejected = !production_card_ready();
        fail_read_lba = 0;
        if (!rejected || failed_sector_reads == 0) return false;
    }

    fail_space = true;
    bool space_error_rejected = !production_card_ready();
    fail_space = false;
    zero_cluster_bytes = true;
    bool zero_geometry_rejected = !production_card_ready();
    zero_cluster_bytes = false;
    if (!space_error_rejected || !zero_geometry_rejected) return false;

    // The last case leaves 500 deleted entries in each empty directory. Even
    // one f_readdir can scan those entries before returning.
    const struct { unsigned start, end; bool deleting; } cases[] = {
        {0, 0, false}, {0, 1, false}, {1, 500, false}, {0, 500, true},
    };
    for (unsigned c = 0; c < sizeof(cases) / sizeof(*cases); ++c) {
        for (unsigned d = 0; d < 2; ++d) {
            for (unsigned i = cases[c].start; i < cases[c].end; ++i) {
                char path[40];
                snprintf(path, sizeof(path), "%s/B%03u.EPB", dirs[d], i);
                if (cases[c].deleting) {
                    if (f_unlink(path) != FR_OK) return false;
                } else {
                    FIL file;
                    if (f_open(&file, path, FA_CREATE_NEW | FA_WRITE) != FR_OK
                        || f_close(&file) != FR_OK) return false;
                }
            }
        }
        books_readdir_calls = incoming_readdir_calls = 0;
        unsigned before = disk_sectors_read;
        if (!production_card_ready() || disk_sectors_read - before > 6
            || books_readdir_calls || incoming_readdir_calls) return false;
    }
    return true;
}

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

bool production_read_and_sweep_checks(void) {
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
    if (good) {
        step = "admission_cleanup_fault";
        const char *stage = "0:/Newt/Incoming/NEWT0000.NXS";
        FILINFO info;
        fh_fault_set(&ctx, FH_OP_UNLINK, 0, FH_INJECT_ERROR, FR_INT_ERR);
        good = production_admission_cleanup_fault() && ctx.fault.triggered
            && f_stat(stage, &info) == FR_OK && info.fsize == 4
            && f_stat("0:/Newt/Books/Timeout.epub", &info) == FR_NO_FILE;
        fh_ctx_reset(&ctx);
        good = good && f_unlink(stage) == FR_OK;
    }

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

    // Startup only unlinks empty, chainless stage files. Count directories
    // against the scan budget, including directories with stage-like names.
    if (good) {
        step = "sweep_empty_chainless_only";
        const char *empty = "0:/Newt/Incoming/NEWT1111.NXS";
        const char *nonempty = "0:/Newt/Incoming/NEWT2222.NXS";
        const char *allocated_empty = "0:/Newt/Incoming/NEWT3333.NXS";
        const char *directory = "0:/Newt/Incoming/NEWT4444.NXS";
        FIL f;
        FILINFO info;
        UINT bw;
        uint32_t swept = 0;
        good = f_open(&f, empty, FA_CREATE_NEW | FA_WRITE) == FR_OK && f_close(&f) == FR_OK
            && f_open(&f, nonempty, FA_CREATE_NEW | FA_WRITE) == FR_OK
            && f_write(&f, payload, sizeof(payload), &bw) == FR_OK && bw == sizeof(payload) && f_close(&f) == FR_OK
            && f_open(&f, allocated_empty, FA_CREATE_NEW | FA_WRITE) == FR_OK
            && f_write(&f, payload, sizeof(payload), &bw) == FR_OK && bw == sizeof(payload)
            && f.obj.sclust > 1;
        if (good) {
            // Write a zero length to the directory entry while keeping its chain.
            f.obj.objsize = 0;
            good = f_close(&f) == FR_OK && f_mkdir(directory) == FR_OK;
        }
        books_readdir_calls = 0;
        good = good && production_sweep_incoming(&swept) && swept == 1
            && books_readdir_calls == 0
            && f_stat(empty, &info) == FR_NO_FILE
            && f_stat(nonempty, &info) == FR_OK && info.fsize == sizeof(payload)
            && f_stat(allocated_empty, &info) == FR_OK && info.fsize == 0
            && f_stat(directory, &info) == FR_OK && (info.fattrib & AM_DIR)
            && f_stat(seed.foreign_incoming_path, &info) == FR_OK;
    }
    if (good) {
        step = "sweep_incoming_budget";
        char path[64];
        for (unsigned i = 0; good && i < 260; ++i) {
            snprintf(path, sizeof(path), "0:/Newt/Incoming/Folder%03u", i);
            good = f_mkdir(path) == FR_OK;
        }
        uint32_t swept = 0;
        incoming_readdir_calls = 0;
        good = good && production_sweep_incoming(&swept) && swept == 0
            && incoming_readdir_calls == 256;
    }
    if (good) { step = "card_readiness"; good = card_readiness_checks(); }

    f_mount(NULL, "0:", 0);
    fh_ctx_free(&ctx);
    sector_disk_free(&disk);
    seed_free(&seed);

    if (good) {
        puts("PASS production self-healing, bounded retry, FAT2 guard, and empty-stage sweep");
    } else {
        fprintf(stderr, "FAIL production self-healing check at step=%s\n", step);
    }
    return good;
}
