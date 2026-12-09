/* Host POSIX layer for the production native_io.c leaves: each call keeps the
 * FatFs call and errno mapping of ESP-IDF vfs_fat.c (release/v5.5, the pinned
 * FatFs source) for the "/newt-sd" mount. Not modelled: the readdir stat cache
 * (reading state never stats a listed name) and the firmware's diskio retry
 * wrapper, so a sector fault reaches the owner as a hard failure.
 */
#define _POSIX_C_SOURCE 200809L
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <unistd.h>
#include "ff.h"

enum { STATE_FILES = 8 };
static FIL files[STATE_FILES];
static bool used[STATE_FILES];

typedef struct {
    FF_DIR dir;
    struct dirent entry;
} StateDir;

static int fresult_to_errno(FRESULT fr) {
    switch (fr) {
    case FR_DISK_ERR: case FR_INT_ERR: return EIO;
    case FR_NOT_READY: return ENODEV;
    case FR_NO_FILE: case FR_NO_PATH: return ENOENT;
    case FR_INVALID_NAME: return EINVAL;
    case FR_DENIED: return EACCES;
    case FR_EXIST: return EEXIST;
    case FR_INVALID_OBJECT: return EBADF;
    case FR_WRITE_PROTECTED: return EACCES;
    case FR_INVALID_DRIVE: return ENXIO;
    case FR_NOT_ENABLED: case FR_NO_FILESYSTEM: return ENODEV;
    case FR_MKFS_ABORTED: return EINTR;
    case FR_TIMEOUT: return ETIMEDOUT;
    case FR_LOCKED: return EACCES;
    case FR_NOT_ENOUGH_CORE: return ENOMEM;
    case FR_TOO_MANY_OPEN_FILES: return ENFILE;
    case FR_INVALID_PARAMETER: return EINVAL;
    case FR_OK: return 0;
    }
    return ENOTSUP;
}

static int fail(FRESULT fr) {
    errno = fresult_to_errno(fr);
    return -1;
}

/* esp_vfs translate_path then prepend_drive_to_path: "/newt-sd" is "0:/". */
static bool fat_path(const char *path, char out[300], const char **relative) {
    static const char mount[] = "/newt-sd";
    const size_t n = sizeof(mount) - 1;
    if (strncmp(path, mount, n) != 0 || (path[n] != '\0' && path[n] != '/')) {
        errno = ENOENT;
        return false;
    }
    *relative = path[n] ? path + n : "/";
    if (snprintf(out, 300, "0:%s", *relative) >= 300) {
        errno = ENAMETOOLONG;
        return false;
    }
    return true;
}

static BYTE fat_mode_conv(int m) {
    BYTE res = 0;
    const int acc = m & O_ACCMODE;
    if (acc == O_RDONLY) res |= FA_READ;
    else if (acc == O_WRONLY) res |= FA_WRITE;
    else if (acc == O_RDWR) res |= FA_READ | FA_WRITE;
    if ((m & O_CREAT) && (m & O_EXCL)) res |= FA_CREATE_NEW;
    else if ((m & O_CREAT) && (m & O_TRUNC)) res |= FA_CREATE_ALWAYS;
    else if ((m & O_APPEND) || (m & O_CREAT)) res |= FA_OPEN_ALWAYS;
    else res |= FA_OPEN_EXISTING;
    return res;
}

static FIL *file_of(int fd) {
    return fd >= 0 && fd < STATE_FILES && used[fd] ? &files[fd] : NULL;
}

static int h_open(const char *path, int flags, int mode) {
    (void)mode;
    char fat[300];
    const char *relative;
    if (!fat_path(path, fat, &relative)) return -1;
    int fd = 0;
    while (fd < STATE_FILES && used[fd]) ++fd;
    if (fd == STATE_FILES) {
        errno = ENFILE;
        return -1;
    }
    /* CONFIG_FATFS_USE_FASTSEEK is off; O_NONBLOCK means nothing to FatFs. */
    const FRESULT res = f_open(&files[fd], fat, fat_mode_conv(flags));
    if (res != FR_OK) return fail(res);
    used[fd] = true;
    return fd;
}

static int h_close(int fd) {
    FIL *file = file_of(fd);
    if (!file) {
        errno = EBADF;
        return -1;
    }
    const FRESULT res = f_close(file);
    used[fd] = false;
    return res == FR_OK ? 0 : fail(res);
}

static ssize_t h_read(int fd, void *dst, size_t size) {
    FIL *file = file_of(fd);
    UINT got = 0;
    if (!file) return fail(FR_INVALID_OBJECT);
    const FRESULT res = f_read(file, dst, (UINT)size, &got);
    if (res != FR_OK) {
        errno = fresult_to_errno(res);
        if (got == 0) return -1;
    }
    return (ssize_t)got;
}

static ssize_t h_write(int fd, const void *data, size_t size) {
    FIL *file = file_of(fd);
    UINT written = 0;
    if (!file) return fail(FR_INVALID_OBJECT);
    const FRESULT res = f_write(file, data, (UINT)size, &written);
    if (written == 0 && size != 0 && res == FR_OK) {
        errno = ENOSPC;
        return -1;
    }
    if (res != FR_OK) {
        errno = fresult_to_errno(res);
        if (written == 0) return -1;
    }
    /* CONFIG_FATFS_IMMEDIATE_FSYNC is off on X3. */
    return (ssize_t)written;
}

static off_t h_lseek(int fd, off_t offset, int whence) {
    FIL *file = file_of(fd);
    if (!file) return fail(FR_INVALID_OBJECT);
    off_t at;
    if (whence == SEEK_SET) at = offset;
    else if (whence == SEEK_CUR) at = (off_t)f_tell(file) + offset;
    else if (whence == SEEK_END) at = (off_t)f_size(file) + offset;
    else {
        errno = EINVAL;
        return -1;
    }
    const FRESULT res = f_lseek(file, (FSIZE_t)at);
    return res == FR_OK ? at : fail(res);
}

/* vfs_fat_ftruncate: growth zero-fills from the old end (f_write_zero_mem). */
static int h_ftruncate(int fd, off_t length) {
    FIL *file = file_of(fd);
    if (!file) {
        errno = EBADF;
        return -1;
    }
    if (length < 0) {
        errno = EINVAL;
        return -1;
    }
    const FSIZE_t at = f_tell(file), size = f_size(file);
    FRESULT res = f_lseek(file, (FSIZE_t)length);
    if (res != FR_OK) return fail(res);
    if (f_tell(file) != (FSIZE_t)length) {
        errno = ENOSPC;
        return -1;
    }
    if (size < (FSIZE_t)length) {
        /* f_write_zero_mem: 512-byte chunks, one total-length check. */
        static const BYTE zeros[512];
        if ((res = f_lseek(file, size)) != FR_OK) return fail(res);
        const FSIZE_t grow = (FSIZE_t)length - size;
        FSIZE_t written = 0;
        for (FSIZE_t done = 0; done < grow;) {
            const UINT chunk = grow - done < sizeof(zeros) ? (UINT)(grow - done) : (UINT)sizeof(zeros);
            UINT bw = 0;
            if ((res = f_write(file, zeros, chunk, &bw)) != FR_OK) return fail(res);
            written += bw;
            done += chunk;
        }
        if (written != grow) return fail(FR_DISK_ERR);
        if ((res = f_lseek(file, at)) != FR_OK) return fail(res);
        return 0;
    }
    res = f_truncate(file);
    return res == FR_OK ? 0 : fail(res);
}

static int h_fsync(int fd) {
    FIL *file = file_of(fd);
    if (!file) return fail(FR_INVALID_OBJECT);
    const FRESULT res = f_sync(file);
    return res == FR_OK ? 0 : fail(res);
}

static int h_fstat(int fd, struct stat *st) {
    FIL *file = file_of(fd);
    if (!file) return fail(FR_INVALID_OBJECT);
    memset(st, 0, sizeof(*st));
    st->st_size = (off_t)f_size(file);
    st->st_mode = S_IRWXU | S_IRWXG | S_IRWXO | S_IFREG;
    return 0;
}

static int h_stat(const char *path, struct stat *st) {
    char fat[300];
    const char *relative;
    if (!fat_path(path, fat, &relative)) return -1;
    memset(st, 0, sizeof(*st));
    if (strcmp(relative, "/") == 0) {
        st->st_mode = S_IRWXU | S_IRWXG | S_IRWXO | S_IFDIR;
        return 0;
    }
    FILINFO info;
    const FRESULT res = f_stat(fat, &info);
    if (res != FR_OK) return fail(res);
    st->st_size = (off_t)info.fsize;
    st->st_mode = S_IRWXU | S_IRWXG | S_IRWXO | ((info.fattrib & AM_DIR) ? S_IFDIR : S_IFREG);
    return 0;
}

static int h_mkdir(const char *path, mode_t mode) {
    (void)mode;
    char fat[300];
    const char *relative;
    if (!fat_path(path, fat, &relative)) return -1;
    const FRESULT res = f_mkdir(fat);
    return res == FR_OK ? 0 : fail(res);
}

static int h_unlink(const char *path) {
    char fat[300];
    const char *relative;
    if (!fat_path(path, fat, &relative)) return -1;
    const FRESULT res = f_unlink(fat);
    return res == FR_OK ? 0 : fail(res);
}

static int h_rename(const char *from, const char *to) {
    char fat_from[300], fat_to[300];
    const char *relative;
    if (!fat_path(from, fat_from, &relative) || !fat_path(to, fat_to, &relative)) return -1;
    const FRESULT res = f_rename(fat_from, fat_to);
    return res == FR_OK ? 0 : fail(res);
}

static int open_dirs = 0;

static DIR *h_opendir(const char *path) {
    char fat[300];
    const char *relative;
    if (!fat_path(path, fat, &relative)) return NULL;
    StateDir *dir = calloc(1, sizeof(*dir));
    if (!dir) {
        errno = ENOMEM;
        return NULL;
    }
    const FRESULT res = f_opendir(&dir->dir, fat);
    if (res != FR_OK) {
        free(dir);
        fail(res);
        return NULL;
    }
    open_dirs++;
    return (DIR *)dir;
}

static struct dirent *h_readdir(DIR *handle) {
    StateDir *dir = (StateDir *)handle;
    FILINFO info;
    const FRESULT res = f_readdir(&dir->dir, &info);
    if (res != FR_OK) {
        fail(res);
        return NULL;
    }
    if (info.fname[0] == 0) return NULL;
    snprintf(dir->entry.d_name, sizeof(dir->entry.d_name), "%s", info.fname);
    return &dir->entry;
}

static int h_closedir(DIR *handle) {
    StateDir *dir = (StateDir *)handle;
    if (open_dirs > 0) open_dirs--;
    const FRESULT res = f_closedir(&dir->dir);
    free(dir);
    return res == FR_OK ? 0 : fail(res);
}

/* The leaves keep their own source; only their POSIX calls are redirected. */
#define open(path, flags, mode) h_open(path, flags, mode)
#define close(fd) h_close(fd)
#define read(fd, data, size) h_read(fd, data, size)
#define write(fd, data, size) h_write(fd, data, size)
#define lseek(fd, at, whence) h_lseek(fd, at, whence)
#define ftruncate(fd, size) h_ftruncate(fd, size)
#define fsync(fd) h_fsync(fd)
#define fstat(fd, info) h_fstat(fd, info)
#define stat(path, info) h_stat(path, info)
#define lstat(path, info) h_stat(path, info)
#define mkdir(path, mode) h_mkdir(path, mode)
#define unlink(path) h_unlink(path)
#define rmdir(path) h_unlink(path)
#define rename(from, to) h_rename(from, to)
#define opendir(path) h_opendir(path)
#define readdir(dir) h_readdir(dir)
#define closedir(dir) h_closedir(dir)
#include "../../salamander/native_io/native/native_io.c"

void state_vfs_reset(void) {
    memset(used, 0, sizeof(used));
    open_dirs = 0;
}

int state_vfs_open_files(void) {
    int open_files = open_dirs;
    for (int fd = 0; fd < STATE_FILES; ++fd) open_files += used[fd];
    return open_files;
}
