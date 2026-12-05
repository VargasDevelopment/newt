/* Sector-backed virtual SD card with COW overlay, write logging, cut, tear,
 * multi-window/FAT-split reorder, and disk-level error injection for FatFs host testing.
 *
 * Model vs device evidence boundary:
 *   - Modelled here: 512 B sector reads/writes, instant power cuts, partial-sector tears,
 *     single- and two-window sync reordering (including separate FAT1/FAT2 mirror classes),
 *     and transient/persistent diskio errors.
 *   - Device reality on X3: Arduino-ESP32's sd_diskio.cpp (ff_sd_ioctl CTRL_SYNC) only calls
 *     sdSelectCard()/sdDeselectCard() to wait for the card to be ready; it does NOT flush the
 *     card's write cache. `sector_disk_apply_cross_window_drop` models this (a successful FAT
 *     disk_write before CTRL_SYNC can still be lost on power loss under Decision 33).
 *   - FAT2 mirror loss: in `fat2_lost_mirror` cases (where FAT1 survived but FAT2 lost the new
 *     book's allocation sector), redundancy is lost — copying the stale FAT2 sector over FAT1
 *     (as a filesystem repair tool might do) makes the added book unreadable.
 *   - Explicit disk_write/CTRL_SYNC errors: FatFs (`ff.c:1071`) ignores `disk_write` errors on
 *     the FAT2 mirror copy; `SectorDisk.sticky_write_or_sync_error` latches any non-RES_OK
 *     write/sync at the diskio boundary so the transfer refuses to report Added.
 */
#ifndef NEWT_FAT_HARNESS_SECTOR_DISK_H
#define NEWT_FAT_HARNESS_SECTOR_DISK_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#define SECTOR_SIZE 512u

typedef struct {
    uint32_t sector_count;
    uint8_t *data; /* sector_count * SECTOR_SIZE bytes */
} SectorImage;

typedef struct {
    uint32_t seq;
    uint32_t lba;
    uint32_t sync_window;
    uint8_t  prev[SECTOR_SIZE];
    uint8_t  data[SECTOR_SIZE];
} WriteLogEntry;

typedef struct {
    WriteLogEntry *entries;
    uint32_t count;
    uint32_t capacity;
    uint32_t sync_windows; /* total CTRL_SYNC boundaries observed */
} WriteLog;

typedef struct {
    uint32_t lba;
    uint8_t  data[SECTOR_SIZE];
} DirtySector;

typedef struct {
    const SectorImage *base;
    SectorImage *mutable_base;
    bool write_through_base;

    /* Copy-on-write dirty overlay (open-addressed hash table -> dirty[]). */
    DirtySector *dirty;
    uint32_t dirty_count;
    uint32_t dirty_cap;
    uint32_t *hash_slots; /* stores index+1 into dirty[], 0 = empty */
    uint32_t hash_mask;   /* capacity - 1 (power of two) */

    /* Write log (optional). */
    WriteLog *log;

    /* Fault injection controls (-1 = disabled). */
    int64_t  cut_after_writes;     /* cut all writes from seq >= N onward */
    bool     cut_returns_error;
    int64_t  fail_write_once_at;   /* transient failure on exact write seq == N; later writes succeed */
    int64_t  tear_at_write;
    uint32_t tear_bytes;
    int64_t  fail_read_at;         /* transient failure on exact disk_read call N */
    int64_t  fail_sync_at;         /* transient failure on exact CTRL_SYNC call N */

    /* Runtime counters. */
    uint64_t read_calls;
    uint64_t write_calls;
    uint64_t sector_writes_attempted;
    uint64_t sector_writes_committed;
    uint64_t sync_calls;
    uint32_t current_sync_window;
    bool     cut_triggered;
    bool     sticky_write_or_sync_error; /* latched on any non-RES_OK disk_write or CTRL_SYNC */
} SectorDisk;

typedef enum {
    SEC_CLASS_DATA = 0,     /* non-directory file cluster data */
    SEC_CLASS_DIR_META,     /* boot, reserved, FSInfo, FAT16 root, directory clusters */
    SEC_CLASS_FAT1,         /* primary FAT table */
    SEC_CLASS_FAT2          /* mirror FAT table */
} SectorClass;

typedef enum {
    REORDER_DATA_ONLY = 0,  /* DATA persists; FAT1, FAT2, DIR_META of target window(s) lost */
    REORDER_META_ONLY = 1,  /* FAT1, FAT2, DIR_META persist; DATA of target window(s) lost */
    REORDER_FAT1_ONLY = 2,  /* FAT1 + DATA persist; FAT2 + DIR_META of target window(s) lost */
    REORDER_FAT2_ONLY = 3   /* FAT2 + DATA persist; FAT1 + DIR_META of target window(s) lost */
} ReorderMode;

typedef SectorClass (*SectorClassifyFn)(uint32_t lba, void *ctx);

/* Base image lifecycle + optional file persistence. */
bool sector_image_alloc(SectorImage *img, uint32_t sector_count);
void sector_image_free(SectorImage *img);
bool sector_image_save_file(const SectorImage *img, const char *path);
bool sector_image_load_file(SectorImage *img, const char *path);

/* WriteLog lifecycle. */
void write_log_init(WriteLog *log);
void write_log_reset(WriteLog *log);
void write_log_free(WriteLog *log);

/* SectorDisk lifecycle & binding to FatFs drive 0. */
bool sector_disk_init(SectorDisk *disk, const SectorImage *base);
bool sector_disk_init_mutable(SectorDisk *disk, SectorImage *base);
void sector_disk_free(SectorDisk *disk);
void sector_disk_reset_overlay(SectorDisk *disk);
void sector_disk_reset_faults(SectorDisk *disk);
void sector_disk_clear_sticky_error(SectorDisk *disk);
bool sector_disk_had_write_or_sync_error(const SectorDisk *disk);
void sector_disk_bind_active(SectorDisk *disk);
SectorDisk *sector_disk_active(void);

/* Raw sector access (bypasses FatFs, reads/writes through COW overlay without touching counters). */
bool sector_disk_read_raw(const SectorDisk *disk, uint32_t lba, uint8_t out[SECTOR_SIZE]);
bool sector_disk_write_raw(SectorDisk *disk, uint32_t lba, const uint8_t in[SECTOR_SIZE]);

/* Deterministic replay helpers from a recorded WriteLog. */
bool sector_disk_apply_cut(SectorDisk *disk, const WriteLog *log, uint32_t n_writes);
bool sector_disk_apply_tear(SectorDisk *disk, const WriteLog *log, uint32_t write_idx, uint32_t tear_bytes);
bool sector_disk_apply_reorder_range(SectorDisk *disk, const WriteLog *log,
                                     uint32_t win_start, uint32_t win_end,
                                     ReorderMode mode, SectorClassifyFn classify, void *ctx);
/* Cross-window unflushed reorder (models X3 CTRL_SYNC sending no cache flush):
 * replays writes [0..keep_through_idx] while dropping `drop_write_idx` (e.g., an allocation
 * write >= 3 sync windows earlier than a surviving late directory write). */
bool sector_disk_apply_cross_window_drop(SectorDisk *disk, const WriteLog *log,
                                         uint32_t drop_write_idx, uint32_t keep_through_idx);

const char *reorder_mode_name(ReorderMode mode);

#endif /* NEWT_FAT_HARNESS_SECTOR_DISK_H */
