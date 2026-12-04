// SPDX-License-Identifier: MIT
// FatFs calls for the Add books storage port. The session is the sole writer.
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include "ff.h"

#ifndef ADD_BOOKS_FAT_CALL
#define ADD_BOOKS_FAT_CALL(op) f_##op
#define ADD_BOOKS_GET_FREE f_getfree
typedef FIL AddFile;
typedef FF_DIR AddDir;
#define ADD_BOOKS_FILE_SIZE(file) f_size(file)
#define ADD_BOOKS_FIRST_CLUSTER(file) ((file)->obj.sclust)
#endif

// Shared SD diskio retry + per-operation error check for FatFs.
// Arduino-ESP32 sd_diskio.cpp checks token == 0x0A instead of the SD SPI
// CRC-error token 0x0B, so its internal retry loop never runs for CRC
// glitches under active Wi-Fi. Retry transient RES_ERROR here for every
// FatFs caller (Add books, updates, reading). FatFs can also ignore a
// second-FAT write error, so track per-operation disk failure without a
// permanent session latch.
#if defined(ESP_PLATFORM) || defined(ADD_BOOKS_HOST_DISK)
#include "diskio.h"
enum { NEWT_SD_DISK_RETRIES = 3 };
static uint16_t sd_write_retries;
static uint8_t sd_read_retries;
static bool op_disk_failed;
#ifndef ADD_BOOKS_HOST_DISK
DRESULT __real_ff_disk_read(BYTE drive, BYTE *data, LBA_t sector, UINT count);
DRESULT __real_ff_disk_write(BYTE drive, const BYTE *data, LBA_t sector, UINT count);
DRESULT __real_ff_disk_ioctl(BYTE drive, BYTE cmd, void *data);
#define ADD_BOOKS_DISK_READ __real_ff_disk_read
#define ADD_BOOKS_DISK_WRITE __real_ff_disk_write
#define ADD_BOOKS_DISK_IOCTL __real_ff_disk_ioctl
#endif

DRESULT __wrap_ff_disk_read(BYTE drive, BYTE *data, LBA_t sector, UINT count) {
    // Retrying the whole single- or multi-sector read is idempotent:
    // same LBA sector(s), same count, same destination buffer.
    DRESULT result = ADD_BOOKS_DISK_READ(drive, data, sector, count);
    if (drive == 0) {
        for (unsigned attempt = 0; attempt < NEWT_SD_DISK_RETRIES && result == RES_ERROR; ++attempt) {
            if (sd_read_retries != UINT8_MAX) ++sd_read_retries;
            result = ADD_BOOKS_DISK_READ(drive, data, sector, count);
        }
        if (result != RES_OK) op_disk_failed = true;
    }
    return result;
}

DRESULT __wrap_ff_disk_write(BYTE drive, const BYTE *data, LBA_t sector, UINT count) {
    // Retrying the whole single- or multi-sector write is idempotent:
    // same data buffer, same LBA sector(s), same count.
    DRESULT result = ADD_BOOKS_DISK_WRITE(drive, data, sector, count);
    if (drive == 0) {
        for (unsigned attempt = 0; attempt < NEWT_SD_DISK_RETRIES && result == RES_ERROR; ++attempt) {
            if (sd_write_retries != UINT16_MAX) ++sd_write_retries;
            result = ADD_BOOKS_DISK_WRITE(drive, data, sector, count);
        }
        if (result != RES_OK) op_disk_failed = true;
    }
    return result;
}

DRESULT __wrap_ff_disk_ioctl(BYTE drive, BYTE cmd, void *data) {
    DRESULT result = ADD_BOOKS_DISK_IOCTL(drive, cmd, data);
    if (drive == 0 && cmd == CTRL_SYNC) {
        for (unsigned attempt = 0; attempt < NEWT_SD_DISK_RETRIES && result == RES_ERROR; ++attempt) {
            if (sd_write_retries != UINT16_MAX) ++sd_write_retries;
            result = ADD_BOOKS_DISK_IOCTL(drive, cmd, data);
        }
        if (result != RES_OK) op_disk_failed = true;
    }
    return result;
}

void newt_sd_disk_retries(uint32_t *reads, uint32_t *writes) {
    if (reads) *reads = sd_read_retries;
    if (writes) *writes = sd_write_retries;
}
#define ADD_BOOKS_RESET_DISK_ERR() (op_disk_failed = false)
#define ADD_BOOKS_TAKE_DISK_ERR() (op_disk_failed ? ((op_disk_failed = false), true) : false)
#else
void newt_sd_disk_retries(uint32_t *reads, uint32_t *writes) {
    if (reads) *reads = 0;
    if (writes) *writes = 0;
}
#define ADD_BOOKS_RESET_DISK_ERR() ((void)0)
#define ADD_BOOKS_TAKE_DISK_ERR() (false)
#endif

// A read-only pass never creates missing directories.
enum { CARD_ERROR = -1, CARD_OK, CARD_MISSING, CARD_TAKEN, CARD_DIRECTORY, CARD_FILE };

static int32_t status(FRESULT result) {
    bool disk_failed = ADD_BOOKS_TAKE_DISK_ERR();
    return (result == FR_OK && !disk_failed) ? CARD_OK : CARD_ERROR;
}

int32_t newt_add_space(uint32_t *free_clusters, uint32_t *cluster_bytes) {
    FATFS *fs;
    DWORD clusters;
    ADD_BOOKS_RESET_DISK_ERR();
    if (status(ADD_BOOKS_GET_FREE("0:", &clusters, &fs))) return CARD_ERROR;
    *free_clusters = clusters;
    *cluster_bytes = (uint32_t)fs->csize * FF_SS_SDCARD;
    return CARD_OK;
}

int32_t newt_add_stat(const char *path, uint64_t *bytes) {
    FILINFO info;
    ADD_BOOKS_RESET_DISK_ERR();
    FRESULT result = ADD_BOOKS_FAT_CALL(stat)(path, &info);
    if (ADD_BOOKS_TAKE_DISK_ERR()) return CARD_ERROR;
    if (result == FR_NO_FILE || result == FR_NO_PATH) return CARD_MISSING;
    if (result != FR_OK) return CARD_ERROR;
    if (info.fattrib & AM_DIR) return CARD_DIRECTORY;
    *bytes = info.fsize;
    return CARD_FILE;
}

int32_t newt_add_list(const char *path, bool with_cluster,
                      bool (*visit_entry)(const uint8_t *, size_t, uint32_t, void *),
                      void *context) {
    uint64_t bytes;
    int32_t kind = newt_add_stat(path, &bytes);
    if (kind == CARD_MISSING) return CARD_MISSING;
    if (kind != CARD_DIRECTORY) return CARD_ERROR;

    AddFile *file = NULL;
    if (with_cluster) {
        file = calloc(1, sizeof(*file));
        if (!file) return CARD_ERROR;
    }
    AddDir directory;
    ADD_BOOKS_RESET_DISK_ERR();
    if (status(ADD_BOOKS_FAT_CALL(opendir)(&directory, path))) {
        free(file);
        return CARD_ERROR;
    }

    size_t path_len = strlen(path);
    FILINFO info;
    int32_t result;
    for (;;) {
        ADD_BOOKS_RESET_DISK_ERR();
        result = status(ADD_BOOKS_FAT_CALL(readdir)(&directory, &info));
        if (result != CARD_OK || info.fname[0] == '\0') break;
        if (info.fattrib & AM_DIR) continue;
        size_t length = 0;
        while (info.fname[length] != '\0') length++;
        uint32_t first_cluster = 0;
        if (with_cluster && length > 0 && length < 96) {
            char child[128];
            if (path_len + 1 + length >= sizeof(child)) {
                result = CARD_ERROR;
                break;
            }
            memcpy(child, path, path_len);
            child[path_len] = '/';
            memcpy(child + path_len + 1, info.fname, length + 1);
            ADD_BOOKS_RESET_DISK_ERR();
            result = status(ADD_BOOKS_FAT_CALL(open)(file, child, FA_READ));
            if (result != CARD_OK) break;
            first_cluster = ADD_BOOKS_FIRST_CLUSTER(file);
            ADD_BOOKS_RESET_DISK_ERR();
            result = status(ADD_BOOKS_FAT_CALL(close)(file));
            if (result != CARD_OK) break;
        }
        if (!visit_entry((const uint8_t *)info.fname, length, first_cluster, context)) break;
    }
    ADD_BOOKS_RESET_DISK_ERR();
    int32_t closed = status(ADD_BOOKS_FAT_CALL(closedir)(&directory));
    free(file);
    return result == CARD_OK ? closed : result;
}

int32_t newt_add_mkdir(const char *path) {
    ADD_BOOKS_RESET_DISK_ERR();
    return status(ADD_BOOKS_FAT_CALL(mkdir)(path));
}
int32_t newt_add_unlink(const char *path) {
    ADD_BOOKS_RESET_DISK_ERR();
    return status(ADD_BOOKS_FAT_CALL(unlink)(path));
}
int32_t newt_add_rename(const char *from, const char *to) {
    ADD_BOOKS_RESET_DISK_ERR();
    return status(ADD_BOOKS_FAT_CALL(rename)(from, to));
}

int32_t newt_add_open(const char *path, bool create, void **out, uint64_t *bytes, uint32_t *first_cluster) {
    AddFile *file = calloc(1, sizeof(*file));
    if (!file) return CARD_ERROR;
    ADD_BOOKS_RESET_DISK_ERR();
    FRESULT result = ADD_BOOKS_FAT_CALL(open)(file, path, create ? FA_CREATE_NEW | FA_WRITE : FA_READ);
    bool disk_failed = ADD_BOOKS_TAKE_DISK_ERR();
    if (create && result == FR_EXIST && !disk_failed) {
        free(file);
        return CARD_TAKEN;
    }
    if (result == FR_OK && !disk_failed) {
        *out = file;
        *bytes = ADD_BOOKS_FILE_SIZE(file);
        *first_cluster = ADD_BOOKS_FIRST_CLUSTER(file);
        return CARD_OK;
    }
    if (result == FR_OK) (void)ADD_BOOKS_FAT_CALL(close)(file);
    free(file);
    return CARD_ERROR;
}

int32_t newt_add_read(void *file, uint8_t *data, uint32_t length) {
    UINT count;
    ADD_BOOKS_RESET_DISK_ERR();
    if (status(ADD_BOOKS_FAT_CALL(read)(file, data, length, &count))) return CARD_ERROR;
    return (int32_t)count;
}

int32_t newt_add_write(void *file, const uint8_t *data, uint32_t length) {
    UINT count;
    ADD_BOOKS_RESET_DISK_ERR();
    if (status(ADD_BOOKS_FAT_CALL(write)(file, data, length, &count))) return CARD_ERROR;
    if (count != length) return CARD_ERROR;
    return (int32_t)count;
}

int32_t newt_add_sync(void *file) {
    // CTRL_SYNC waits for card readiness. It has no card-cache flush guarantee.
    ADD_BOOKS_RESET_DISK_ERR();
    return status(ADD_BOOKS_FAT_CALL(sync)(file));
}

int32_t newt_add_close(void *file) {
    ADD_BOOKS_RESET_DISK_ERR();
    int32_t result = status(ADD_BOOKS_FAT_CALL(close)(file));
    free(file);
    return result;
}

int32_t newt_add_seek(void *file, uint32_t at) {
    ADD_BOOKS_RESET_DISK_ERR();
    return status(ADD_BOOKS_FAT_CALL(lseek)(file, at));
}
