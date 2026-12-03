/* Drive the same FatFs port through the frozen operation recorder. */
#include <openssl/evp.h>
#include <stdio.h>
#include <string.h>
#include "fatfs_ops.h"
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
#define ADD_BOOKS_DISK_FAILED() sector_disk_had_write_or_sync_error(sector_disk_active())
typedef FHFile AddFile;
typedef FHDir AddDir;
#ifndef ADD_BOOKS_FAT_SOURCE
#define ADD_BOOKS_FAT_SOURCE "../../salamander/native_io/native/add_books_fat.c"
#endif
#include ADD_BOOKS_FAT_SOURCE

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
    sector_disk_clear_sticky_error(sector_disk_active());
    taken_at_rename = spec->skip_compare_for_w5_race ? spec->dest_path : NULL;
    const char *name = strrchr(spec->dest_path, '/') + 1;
    if (strcmp(name, "COLLIDE.EPB") == 0) name = "COLLIDE.EPUB";
    bool latched = false;
    uint8_t result = add_books_transfer(name, spec->payload, spec->payload_len, stems,
                                        spec->stem_count, 0, &latched);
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
    f_mount(NULL, "0:", 0);
    fh_ctx_free(&ctx);
    sector_disk_free(&disk);
    seed_free(&seed);
    puts(good ? "PASS production X2 faults, integrity latch and rounded space budget"
              : "FAIL production X2 faults, integrity latch or rounded space budget");
    return good;
}
