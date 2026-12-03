/* ESP-IDF vfs_fat-compatible adapter over fatfs_ops.h (models F13 positive short write). */
#include "vfs_adapter.h"

#include <errno.h>

static int fresult_to_errno(FRESULT fr) {
    switch (fr) {
        case FR_OK:           return 0;
        case FR_NO_FILE:
        case FR_NO_PATH:      return ENOENT;
        case FR_EXIST:        return EEXIST;
        case FR_DENIED:
        case FR_WRITE_PROTECTED: return EACCES;
        case FR_INVALID_NAME: return EINVAL;
        default:              return EIO;
    }
}

int vfs_open(VfsFile *f, const char *path, int oflags, int *out_errno) {
    BYTE mode = 0;
    if (oflags & VFS_O_RDONLY) mode |= FA_READ;
    if (oflags & VFS_O_WRONLY) mode |= FA_WRITE;
    if ((oflags & (VFS_O_CREAT | VFS_O_EXCL)) == (VFS_O_CREAT | VFS_O_EXCL)) {
        mode |= FA_CREATE_NEW;
    } else if ((oflags & (VFS_O_CREAT | VFS_O_TRUNC)) == (VFS_O_CREAT | VFS_O_TRUNC)) {
        mode |= FA_CREATE_ALWAYS;
    } else if (oflags & VFS_O_CREAT) {
        mode |= FA_OPEN_ALWAYS;
    }
    FRESULT fr = fh_open(&f->fh, path, mode);
    if (out_errno) *out_errno = fresult_to_errno(fr);
    return fr == FR_OK ? 0 : -1;
}

int64_t vfs_write(VfsFile *f, const void *buf, size_t len, int *out_errno) {
    UINT bw = 0;
    FRESULT fr = fh_write(&f->fh, buf, (UINT)len, &bw);
    /* ESP-IDF vfs_fat_write F13 semantics: if FatFs wrote any bytes before failing
     * (bw > 0), VFS returns the positive short byte count rather than -1!
     * Callers MUST compare return value against requested length, never just `ret < 0`. */
    if (bw > 0u) {
        if (out_errno) *out_errno = 0;
        return (int64_t)bw;
    }
    if (fr != FR_OK) {
        if (out_errno) *out_errno = fresult_to_errno(fr);
        return -1;
    }
    if (out_errno) *out_errno = 0;
    return 0;
}

int64_t vfs_read(VfsFile *f, void *buf, size_t len, int *out_errno) {
    UINT br = 0;
    FRESULT fr = fh_read(&f->fh, buf, (UINT)len, &br);
    if (br > 0u) {
        if (out_errno) *out_errno = 0;
        return (int64_t)br;
    }
    if (fr != FR_OK) {
        if (out_errno) *out_errno = fresult_to_errno(fr);
        return -1;
    }
    if (out_errno) *out_errno = 0;
    return 0;
}

int vfs_fsync(VfsFile *f, int *out_errno) {
    FRESULT fr = fh_sync(&f->fh);
    if (out_errno) *out_errno = fresult_to_errno(fr);
    return fr == FR_OK ? 0 : -1;
}

int vfs_close(VfsFile *f, int *out_errno) {
    FRESULT fr = fh_close(&f->fh);
    if (out_errno) *out_errno = fresult_to_errno(fr);
    return fr == FR_OK ? 0 : -1;
}

int vfs_rename(const char *old_path, const char *new_path, int *out_errno) {
    FRESULT fr = fh_rename(old_path, new_path);
    if (out_errno) *out_errno = fresult_to_errno(fr);
    return fr == FR_OK ? 0 : -1;
}

int vfs_unlink(const char *path, int *out_errno) {
    FRESULT fr = fh_unlink(path);
    if (out_errno) *out_errno = fresult_to_errno(fr);
    return fr == FR_OK ? 0 : -1;
}
