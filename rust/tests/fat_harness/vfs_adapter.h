/* Thin VFS adapter matching ESP-IDF vfs_fat return semantics (specifically F13:
 * vfs_fat_write returning a positive short byte count on disk error when bw > 0),
 * illustrating and testing the exact boundary the Rust firmware storage port will see.
 */
#ifndef NEWT_FAT_HARNESS_VFS_ADAPTER_H
#define NEWT_FAT_HARNESS_VFS_ADAPTER_H

#include <stddef.h>
#include <stdint.h>
#include "fatfs_ops.h"

typedef struct {
    FHFile fh;
} VfsFile;

/* Portable POSIX-like open flags subset for the VFS boundary. */
#define VFS_O_RDONLY  0x01
#define VFS_O_WRONLY  0x02
#define VFS_O_CREAT   0x04
#define VFS_O_EXCL    0x08
#define VFS_O_TRUNC   0x10

int vfs_open(VfsFile *f, const char *path, int oflags, int *out_errno);
int64_t vfs_write(VfsFile *f, const void *buf, size_t len, int *out_errno);
int64_t vfs_read(VfsFile *f, void *buf, size_t len, int *out_errno);
int vfs_fsync(VfsFile *f, int *out_errno);
int vfs_close(VfsFile *f, int *out_errno);
int vfs_rename(const char *old_path, const char *new_path, int *out_errno);
int vfs_unlink(const char *path, int *out_errno);

#endif /* NEWT_FAT_HARNESS_VFS_ADAPTER_H */
