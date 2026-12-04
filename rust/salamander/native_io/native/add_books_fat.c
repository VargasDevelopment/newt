// SPDX-License-Identifier: MIT
// FatFs calls for the Add books storage port. The session is the sole writer.
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include "ff.h"

#ifndef ADD_BOOKS_FAT_CALL
#define ADD_BOOKS_FAT_CALL(op) f_##op
#define ADD_BOOKS_GET_FREE f_getfree
typedef FIL AddFile;
typedef FF_DIR AddDir;
#define ADD_BOOKS_FILE_SIZE(file) f_size(file)
#define ADD_BOOKS_FIRST_CLUSTER(file) ((file)->obj.sclust)
#endif

// FatFs can ignore an error from the second FAT copy. Observe diskio itself.
#if defined(ESP_PLATFORM) || defined(ADD_BOOKS_HOST_DISK)
#include "diskio.h"
static bool observe_disk;
static bool failed_disk;
#ifndef ADD_BOOKS_HOST_DISK
DRESULT __real_ff_disk_read(BYTE drive, BYTE *data, LBA_t sector, UINT count);
DRESULT __real_ff_disk_write(BYTE drive, const BYTE *data, LBA_t sector, UINT count);
DRESULT __real_ff_disk_ioctl(BYTE drive, BYTE cmd, void *data);
#define ADD_BOOKS_DISK_READ __real_ff_disk_read
#define ADD_BOOKS_DISK_WRITE __real_ff_disk_write
#define ADD_BOOKS_DISK_IOCTL __real_ff_disk_ioctl
#endif

DRESULT __wrap_ff_disk_read(BYTE drive, BYTE *data, LBA_t sector, UINT count) {
    DRESULT result = ADD_BOOKS_DISK_READ(drive, data, sector, count);
    if (observe_disk && drive == 0 && result != RES_OK) failed_disk = true;
    return result;
}

DRESULT __wrap_ff_disk_write(BYTE drive, const BYTE *data, LBA_t sector, UINT count) {
    if (!observe_disk || drive != 0) return ADD_BOOKS_DISK_WRITE(drive, data, sector, count);
    if (failed_disk) return RES_ERROR;
    DRESULT result = ADD_BOOKS_DISK_WRITE(drive, data, sector, count);
    failed_disk = result != RES_OK;
    return result;
}

DRESULT __wrap_ff_disk_ioctl(BYTE drive, BYTE cmd, void *data) {
    if (observe_disk && drive == 0 && cmd == CTRL_SYNC && failed_disk) return RES_ERROR;
    DRESULT result = ADD_BOOKS_DISK_IOCTL(drive, cmd, data);
    if (observe_disk && drive == 0 && cmd == CTRL_SYNC && result != RES_OK) failed_disk = true;
    return result;
}

void newt_add_watch_disk(bool enabled) {
    failed_disk = false;
    observe_disk = enabled;
}
#define ADD_BOOKS_DISK_FAILED() failed_disk
#endif

// A read-only pass never creates missing directories.
enum { CARD_ERROR = -1, CARD_OK, CARD_MISSING, CARD_TAKEN, CARD_DIRECTORY, CARD_FILE };

static int32_t card_error(void) {
    // f_close can retry f_sync. Latch before handing a fault back to Rust.
    if (observe_disk) failed_disk = true;
    return CARD_ERROR;
}

static int32_t status(FRESULT result) {
    return (result == FR_OK && !ADD_BOOKS_DISK_FAILED()) ? CARD_OK : card_error();
}

int32_t newt_add_space(uint32_t *free_clusters, uint32_t *cluster_bytes) {
    FATFS *fs;
    DWORD clusters;
    if (status(ADD_BOOKS_GET_FREE("0:", &clusters, &fs))) return CARD_ERROR;
    *free_clusters = clusters;
    *cluster_bytes = (uint32_t)fs->csize * FF_SS_SDCARD;
    return CARD_OK;
}

int32_t newt_add_stat(const char *path, uint64_t *bytes) {
    FILINFO info;
    FRESULT result = ADD_BOOKS_FAT_CALL(stat)(path, &info);
    if (ADD_BOOKS_DISK_FAILED()) return CARD_ERROR;
    if (result == FR_NO_FILE || result == FR_NO_PATH) return CARD_MISSING;
    if (status(result) != CARD_OK) return CARD_ERROR;
    if (info.fattrib & AM_DIR) return CARD_DIRECTORY;
    *bytes = info.fsize;
    return CARD_FILE;
}

int32_t newt_add_list(const char *path, bool (*count_name)(const uint8_t *, size_t, const void *),
                      const void *context, uint32_t *count) {
    uint64_t bytes;
    int32_t kind = newt_add_stat(path, &bytes);
    if (kind == CARD_MISSING) return CARD_MISSING;
    if (kind != CARD_DIRECTORY) return card_error();

    AddDir directory;
    if (status(ADD_BOOKS_FAT_CALL(opendir)(&directory, path))) return CARD_ERROR;

    FILINFO info;
    *count = 0;
    int32_t result;
    while ((result = status(ADD_BOOKS_FAT_CALL(readdir)(&directory, &info))) == CARD_OK
           && info.fname[0] != '\0') {
        if (info.fattrib & AM_DIR) continue;
        size_t length = 0;
        while (info.fname[length] != '\0') length++;
        if (count_name((const uint8_t *)info.fname, length, context) && *count != UINT32_MAX) ++*count;
    }
    int32_t closed = status(ADD_BOOKS_FAT_CALL(closedir)(&directory));
    return result == CARD_OK ? closed : result;
}

int32_t newt_add_mkdir(const char *path) { return status(ADD_BOOKS_FAT_CALL(mkdir)(path)); }
int32_t newt_add_unlink(const char *path) {
    if (ADD_BOOKS_DISK_FAILED()) return CARD_ERROR;
    return status(ADD_BOOKS_FAT_CALL(unlink)(path));
}
int32_t newt_add_rename(const char *from, const char *to) {
    return status(ADD_BOOKS_FAT_CALL(rename)(from, to));
}

int32_t newt_add_open(const char *path, bool create, void **out, uint64_t *bytes, uint32_t *first_cluster) {
    AddFile *file = calloc(1, sizeof(*file));
    if (!file) return CARD_ERROR;
    FRESULT result = ADD_BOOKS_FAT_CALL(open)(file, path, create ? FA_CREATE_NEW | FA_WRITE : FA_READ);
    if (create && result == FR_EXIST && !ADD_BOOKS_DISK_FAILED()) {
        free(file);
        return CARD_TAKEN;
    }
    if (status(result) == CARD_OK) {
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
    if (status(ADD_BOOKS_FAT_CALL(read)(file, data, length, &count))) return CARD_ERROR;
    return (int32_t)count;
}

int32_t newt_add_write(void *file, const uint8_t *data, uint32_t length) {
    UINT count;
    if (status(ADD_BOOKS_FAT_CALL(write)(file, data, length, &count))) return CARD_ERROR;
    if (count != length) return card_error();
    return (int32_t)count;
}

int32_t newt_add_sync(void *file) {
    // CTRL_SYNC waits for card readiness. It has no card-cache flush guarantee.
    return status(ADD_BOOKS_FAT_CALL(sync)(file));
}

int32_t newt_add_close(void *file) {
    int32_t result = status(ADD_BOOKS_FAT_CALL(close)(file));
    free(file);
    return result;
}

int32_t newt_add_seek(void *file, uint32_t at) {
    return status(ADD_BOOKS_FAT_CALL(lseek)(file, at));
}
