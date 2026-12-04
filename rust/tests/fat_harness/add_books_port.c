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
    if (taken_at_rename && strcmp(path, taken_at_rename) == 0) return FR_NO_FILE;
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
#define host_readdir fh_readdir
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
static uint64_t first_disk_fault;

static DRESULT record_disk_result(DRESULT result) {
    if (result != RES_OK && first_disk_fault == UINT64_MAX) {
        first_disk_fault = sector_disk_active()->write_calls;
    }
    return result;
}

DRESULT __real_ff_disk_read(BYTE drive, BYTE *data, LBA_t sector, UINT count);
DRESULT __real_ff_disk_write(BYTE drive, const BYTE *data, LBA_t sector, UINT count);
DRESULT __real_ff_disk_ioctl(BYTE drive, BYTE cmd, void *data);

static DRESULT measured_disk_read(BYTE drive, BYTE *data, LBA_t sector, UINT count) {
    return record_disk_result(__real_ff_disk_read(drive, data, sector, count));
}

static DRESULT measured_disk_write(BYTE drive, const BYTE *data, LBA_t sector, UINT count) {
    return record_disk_result(__real_ff_disk_write(drive, data, sector, count));
}

static DRESULT measured_disk_ioctl(BYTE drive, BYTE cmd, void *data) {
    DRESULT result = __real_ff_disk_ioctl(drive, cmd, data);
    return cmd == CTRL_SYNC ? record_disk_result(result) : result;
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

static bool no_writes_after_fault(void) {
    const FHOpLog *log = &fh_ctx_active()->log;
    uint64_t first = first_disk_fault;
    for (uint32_t i = 0; i < log->count; ++i) {
        const FHOpEntry *op = &log->entries[i];
        if (op->kind == FH_OP_STAT && (op->result == FR_NO_FILE || op->result == FR_NO_PATH)) continue;
        if (op->kind == FH_OP_OPEN && (op->mode & FA_CREATE_NEW) && op->result == FR_EXIST) continue;
        if (op->result == FR_OK && !(op->kind == FH_OP_WRITE && op->actual < op->requested)) continue;
        if (op->disk_writes_after < first) first = op->disk_writes_after;
        break;
    }
    const uint64_t writes = sector_disk_active()->write_calls;
    if (writes <= first) return true;
    fprintf(stderr, "FAIL production wrote to the card after a fault (write calls: %llu -> %llu)\n",
            (unsigned long long)first, (unsigned long long)writes);
    return false;
}

uint8_t add_books_transfer(const char *name, const uint8_t *payload, uint32_t size,
                          const uint32_t *stems, uint32_t stem_count, uint32_t reserve,
                          bool *latched);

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
    first_disk_fault = UINT64_MAX;
    newt_add_watch_disk(true);
    taken_at_rename = spec->skip_compare_for_w5_race ? spec->dest_path : NULL;
    const char *name = strrchr(spec->dest_path, '/') + 1;
    if (strcmp(name, "COLLIDE.EPB") == 0) name = "COLLIDE.EPUB";
    bool latched = false;
    uint8_t result = add_books_transfer(name, spec->payload, spec->payload_len, stems,
                                        spec->stem_count, 0, &latched);
    newt_add_watch_disk(false);
    if (!no_writes_after_fault()) exit(1);
    taken_at_rename = NULL;
    switch (result) {
        case 0: return FH_OUTCOME_ADDED;
        case 1: return FH_OUTCOME_ALREADY_ON_NEWT;
        case 2: return FH_OUTCOME_DIFFERENT_COPY;
        case 4: return FH_OUTCOME_CAP_REFUSED;
        default: {
            // The frozen acceptance fixture names the first, read-only listing
            // failure X2c. Real uploads signal Not confirmed and latch.
            const FHContext *ctx = fh_ctx_active();
            const FHOpLog *log = &ctx->log;
            if (log->count && latched) {
                const FHOpEntry *last = &log->entries[log->count - 1];
                if (strcmp(last->path, "0:/Newt/Incoming") == 0 &&
                    (last->kind == FH_OP_STAT || last->kind == FH_OP_OPENDIR ||
                     last->kind == FH_OP_CLOSEDIR)) return FH_OUTCOME_PAUSED_X2C;
            }
            return FH_OUTCOME_NOT_CONFIRMED;
        }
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

uint32_t add_operation_count(void) {
    return fh_ctx_active()->log.count;
}

bool production_card_ready(void);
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
        good = production_transfer(&spec) == FH_OUTCOME_NOT_CONFIRMED
            && ctx.fault.triggered && ctx.fault.op_counts[FH_OP_CLOSE] == 1;
        f_mount(NULL, "0:", 0);
        if (!good) break;
    }
    fh_ctx_free(&ctx);
    sector_disk_free(&disk);
    seed_free(&seed);
    puts(good ? "PASS production dirty close after a card fault"
              : "FAIL production dirty close after a card fault");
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
    good = good && production_card_ready();
    fh_fault_set(&ctx, FH_OP_READDIR, 0, FH_INJECT_ERROR, FR_INT_ERR);
    good = good && !production_card_ready() && ctx.fault.triggered;
    fh_ctx_reset(&ctx);
    fail_space = true;
    good = good && !production_card_ready();
    fail_space = false;

    fh_ctx_reset(&ctx);
    fh_fault_set(&ctx, FH_OP_STAT, 0, FH_INJECT_ERROR, FR_INT_ERR);
    good = good && production_integrity_fault() && ctx.fault.triggered;
    fh_ctx_reset(&ctx);

    const uint8_t payload[] = {1, 2, 3, 4};
    const uint32_t stems[] = {0};
    bool latched = false;
    good = good && add_books_transfer("Budget.epub", payload, sizeof(payload), stems,
                                      1, UINT32_MAX, &latched) == 5 && !latched;
    good = good && disk.sector_writes_attempted == before;
    newt_add_watch_disk(true);
    good = good && production_recover_transfers();
    newt_add_watch_disk(false);
    f_mount(NULL, "0:", 0);
    fh_ctx_free(&ctx);
    sector_disk_free(&disk);
    seed_free(&seed);
    puts(good ? "PASS production X2 faults, integrity latch and rounded space budget"
              : "FAIL production X2 faults, integrity latch or rounded space budget");
    return good;
}
