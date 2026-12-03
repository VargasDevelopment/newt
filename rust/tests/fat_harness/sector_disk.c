/* Sector-backed virtual SD card + FatFs diskio implementation. */
#include "sector_disk.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "ff.h"
#include "diskio.h"

static SectorDisk *g_active_disk = NULL;

const char *reorder_mode_name(ReorderMode mode) {
    switch (mode) {
        case REORDER_DATA_ONLY: return "data_only";
        case REORDER_META_ONLY: return "meta_only";
        case REORDER_FAT1_ONLY: return "fat1_only";
        case REORDER_FAT2_ONLY: return "fat2_only";
        default:                return "unknown";
    }
}

bool sector_image_alloc(SectorImage *img, uint32_t sector_count) {
    memset(img, 0, sizeof(*img));
    if (sector_count == 0 || (size_t)sector_count > (SIZE_MAX / SECTOR_SIZE)) return false;
    size_t bytes = (size_t)sector_count * SECTOR_SIZE;
    img->data = (uint8_t *)calloc(1, bytes);
    if (!img->data) return false;
    img->sector_count = sector_count;
    return true;
}

void sector_image_free(SectorImage *img) {
    free(img->data);
    img->data = NULL;
    img->sector_count = 0;
}

bool sector_image_save_file(const SectorImage *img, const char *path) {
    FILE *fp = fopen(path, "wb");
    if (!fp) return false;
    size_t bytes = (size_t)img->sector_count * SECTOR_SIZE;
    bool ok = fwrite(img->data, 1, bytes, fp) == bytes;
    if (fclose(fp) != 0) ok = false;
    return ok;
}

bool sector_image_load_file(SectorImage *img, const char *path) {
    FILE *fp = fopen(path, "rb");
    if (!fp) return false;
    if (fseek(fp, 0, SEEK_END) != 0) {
        fclose(fp);
        return false;
    }
    long len = ftell(fp);
    if (len <= 0 || (len % (long)SECTOR_SIZE) != 0 || fseek(fp, 0, SEEK_SET) != 0) {
        fclose(fp);
        return false;
    }
    uint32_t count = (uint32_t)((size_t)len / SECTOR_SIZE);
    if (!sector_image_alloc(img, count)) {
        fclose(fp);
        return false;
    }
    bool ok = fread(img->data, 1, (size_t)len, fp) == (size_t)len;
    fclose(fp);
    if (!ok) sector_image_free(img);
    return ok;
}

void write_log_init(WriteLog *log) {
    memset(log, 0, sizeof(*log));
}

void write_log_reset(WriteLog *log) {
    log->count = 0;
    log->sync_windows = 0;
}

void write_log_free(WriteLog *log) {
    free(log->entries);
    memset(log, 0, sizeof(*log));
}

static bool write_log_append(WriteLog *log, uint32_t seq, uint32_t lba, uint32_t sync_window,
                             const uint8_t prev[SECTOR_SIZE], const uint8_t data[SECTOR_SIZE]) {
    if (log->count == log->capacity) {
        uint32_t next = log->capacity ? log->capacity * 2u : 256u;
        WriteLogEntry *grown = (WriteLogEntry *)realloc(log->entries, (size_t)next * sizeof(WriteLogEntry));
        if (!grown) return false;
        log->entries = grown;
        log->capacity = next;
    }
    WriteLogEntry *e = &log->entries[log->count++];
    e->seq = seq;
    e->lba = lba;
    e->sync_window = sync_window;
    memcpy(e->prev, prev, SECTOR_SIZE);
    memcpy(e->data, data, SECTOR_SIZE);
    return true;
}

static uint32_t hash_lba(uint32_t lba) {
    uint32_t x = lba;
    x ^= x >> 16;
    x *= 0x7feb352du;
    x ^= x >> 15;
    x *= 0x846ca68bu;
    x ^= x >> 16;
    return x;
}

static bool dirty_rehash(SectorDisk *disk, uint32_t new_table_cap) {
    uint32_t *slots = (uint32_t *)calloc(new_table_cap, sizeof(uint32_t));
    if (!slots) return false;
    uint32_t mask = new_table_cap - 1u;
    for (uint32_t i = 0; i < disk->dirty_count; ++i) {
        uint32_t idx = hash_lba(disk->dirty[i].lba) & mask;
        while (slots[idx] != 0u) {
            idx = (idx + 1u) & mask;
        }
        slots[idx] = i + 1u;
    }
    free(disk->hash_slots);
    disk->hash_slots = slots;
    disk->hash_mask = mask;
    return true;
}

static int32_t dirty_find(const SectorDisk *disk, uint32_t lba) {
    if (!disk->hash_slots || disk->dirty_count == 0u) return -1;
    uint32_t mask = disk->hash_mask;
    uint32_t idx = hash_lba(lba) & mask;
    for (;;) {
        uint32_t slot = disk->hash_slots[idx];
        if (slot == 0u) return -1;
        if (disk->dirty[slot - 1u].lba == lba) return (int32_t)(slot - 1u);
        idx = (idx + 1u) & mask;
    }
}

static bool dirty_put(SectorDisk *disk, uint32_t lba, const uint8_t data[SECTOR_SIZE]) {
    int32_t existing = dirty_find(disk, lba);
    if (existing >= 0) {
        memcpy(disk->dirty[existing].data, data, SECTOR_SIZE);
        return true;
    }
    if ((disk->dirty_count + 1u) * 2u >= (disk->hash_mask + 1u)) {
        uint32_t next_table = disk->hash_slots ? (disk->hash_mask + 1u) * 2u : 1024u;
        if (!dirty_rehash(disk, next_table)) return false;
    }
    if (disk->dirty_count == disk->dirty_cap) {
        uint32_t next_cap = disk->dirty_cap ? disk->dirty_cap * 2u : 256u;
        DirtySector *grown = (DirtySector *)realloc(disk->dirty, (size_t)next_cap * sizeof(DirtySector));
        if (!grown) return false;
        disk->dirty = grown;
        disk->dirty_cap = next_cap;
    }
    uint32_t pos = disk->dirty_count++;
    disk->dirty[pos].lba = lba;
    memcpy(disk->dirty[pos].data, data, SECTOR_SIZE);
    uint32_t idx = hash_lba(lba) & disk->hash_mask;
    while (disk->hash_slots[idx] != 0u) {
        idx = (idx + 1u) & disk->hash_mask;
    }
    disk->hash_slots[idx] = pos + 1u;
    return true;
}

static bool sector_disk_init_common(SectorDisk *disk, const SectorImage *base, SectorImage *mutable_base, bool wt) {
    memset(disk, 0, sizeof(*disk));
    disk->base = base;
    disk->mutable_base = mutable_base;
    disk->write_through_base = wt;
    disk->cut_after_writes = -1;
    disk->fail_write_once_at = -1;
    disk->tear_at_write = -1;
    disk->fail_read_at = -1;
    disk->fail_sync_at = -1;
    if (!wt) {
        if (!dirty_rehash(disk, 1024u)) return false;
    }
    return true;
}

bool sector_disk_init(SectorDisk *disk, const SectorImage *base) {
    return sector_disk_init_common(disk, base, NULL, false);
}

bool sector_disk_init_mutable(SectorDisk *disk, SectorImage *base) {
    return sector_disk_init_common(disk, base, base, true);
}

void sector_disk_free(SectorDisk *disk) {
    if (g_active_disk == disk) g_active_disk = NULL;
    free(disk->dirty);
    free(disk->hash_slots);
    memset(disk, 0, sizeof(*disk));
}

void sector_disk_reset_overlay(SectorDisk *disk) {
    if (disk->hash_slots && disk->dirty_count > 0u) {
        memset(disk->hash_slots, 0, (size_t)(disk->hash_mask + 1u) * sizeof(uint32_t));
    }
    disk->dirty_count = 0u;
    disk->read_calls = 0u;
    disk->write_calls = 0u;
    disk->sector_writes_attempted = 0u;
    disk->sector_writes_committed = 0u;
    disk->sync_calls = 0u;
    disk->current_sync_window = 0u;
    disk->cut_triggered = false;
    disk->sticky_write_or_sync_error = false;
}

void sector_disk_reset_faults(SectorDisk *disk) {
    disk->cut_after_writes = -1;
    disk->cut_returns_error = false;
    disk->fail_write_once_at = -1;
    disk->tear_at_write = -1;
    disk->tear_bytes = 0u;
    disk->fail_read_at = -1;
    disk->fail_sync_at = -1;
    disk->cut_triggered = false;
}

void sector_disk_clear_sticky_error(SectorDisk *disk) {
    if (disk) disk->sticky_write_or_sync_error = false;
}

bool sector_disk_had_write_or_sync_error(const SectorDisk *disk) {
    return disk ? disk->sticky_write_or_sync_error : false;
}

void sector_disk_bind_active(SectorDisk *disk) {
    g_active_disk = disk;
}

SectorDisk *sector_disk_active(void) {
    return g_active_disk;
}

bool sector_disk_read_raw(const SectorDisk *disk, uint32_t lba, uint8_t out[SECTOR_SIZE]) {
    if (!disk || !disk->base || lba >= disk->base->sector_count) return false;
    if (!disk->write_through_base) {
        int32_t pos = dirty_find(disk, lba);
        if (pos >= 0) {
            memcpy(out, disk->dirty[pos].data, SECTOR_SIZE);
            return true;
        }
    }
    memcpy(out, disk->base->data + (size_t)lba * SECTOR_SIZE, SECTOR_SIZE);
    return true;
}

bool sector_disk_write_raw(SectorDisk *disk, uint32_t lba, const uint8_t in[SECTOR_SIZE]) {
    if (!disk || !disk->base || lba >= disk->base->sector_count) return false;
    if (disk->write_through_base) {
        if (!disk->mutable_base) return false;
        memcpy(disk->mutable_base->data + (size_t)lba * SECTOR_SIZE, in, SECTOR_SIZE);
        return true;
    }
    return dirty_put(disk, lba, in);
}

bool sector_disk_apply_cut(SectorDisk *disk, const WriteLog *log, uint32_t n_writes) {
    sector_disk_reset_overlay(disk);
    if (n_writes > log->count) n_writes = log->count;
    for (uint32_t i = 0; i < n_writes; ++i) {
        if (!sector_disk_write_raw(disk, log->entries[i].lba, log->entries[i].data)) return false;
    }
    return true;
}

bool sector_disk_apply_tear(SectorDisk *disk, const WriteLog *log, uint32_t write_idx, uint32_t tear_bytes) {
    if (write_idx >= log->count || tear_bytes > SECTOR_SIZE) return false;
    if (!sector_disk_apply_cut(disk, log, write_idx)) return false;
    uint8_t torn[SECTOR_SIZE];
    if (!sector_disk_read_raw(disk, log->entries[write_idx].lba, torn)) return false;
    if (tear_bytes > 0u) {
        memcpy(torn, log->entries[write_idx].data, tear_bytes);
    }
    return sector_disk_write_raw(disk, log->entries[write_idx].lba, torn);
}

static bool reorder_keeps(ReorderMode mode, SectorClass cls) {
    switch (mode) {
        case REORDER_DATA_ONLY:
            return cls == SEC_CLASS_DATA;
        case REORDER_META_ONLY:
            return cls != SEC_CLASS_DATA;
        case REORDER_FAT1_ONLY:
            return cls == SEC_CLASS_FAT1 || cls == SEC_CLASS_DATA;
        case REORDER_FAT2_ONLY:
            return cls == SEC_CLASS_FAT2 || cls == SEC_CLASS_DATA;
        default:
            return false;
    }
}

bool sector_disk_apply_reorder_range(SectorDisk *disk, const WriteLog *log,
                                     uint32_t win_start, uint32_t win_end,
                                     ReorderMode mode, SectorClassifyFn classify, void *ctx) {
    sector_disk_reset_overlay(disk);
    for (uint32_t i = 0; i < log->count; ++i) {
        const WriteLogEntry *e = &log->entries[i];
        if (e->sync_window < win_start) {
            if (!sector_disk_write_raw(disk, e->lba, e->data)) return false;
        } else if (e->sync_window <= win_end) {
            SectorClass cls = classify ? classify(e->lba, ctx) : SEC_CLASS_DATA;
            if (reorder_keeps(mode, cls)) {
                if (!sector_disk_write_raw(disk, e->lba, e->data)) return false;
            }
        } else {
            break;
        }
    }
    return true;
}

bool sector_disk_apply_cross_window_drop(SectorDisk *disk, const WriteLog *log,
                                         uint32_t drop_write_idx, uint32_t keep_through_idx) {
    if (drop_write_idx >= log->count || keep_through_idx >= log->count) return false;
    sector_disk_reset_overlay(disk);
    for (uint32_t i = 0; i <= keep_through_idx; ++i) {
        if (i == drop_write_idx) continue;
        if (!sector_disk_write_raw(disk, log->entries[i].lba, log->entries[i].data)) return false;
    }
    return true;
}

/*--------------------------------------------------------------------------
 * FatFs diskio callbacks (ff_disk_* via ffconf.h macros)
 *--------------------------------------------------------------------------*/

DSTATUS disk_status(BYTE pdrv) {
    if (pdrv != 0 || !g_active_disk || !g_active_disk->base) return STA_NOINIT;
    return 0;
}

DSTATUS disk_initialize(BYTE pdrv) {
    return disk_status(pdrv);
}

DRESULT disk_read(BYTE pdrv, BYTE *buff, LBA_t sector, UINT count) {
    if (pdrv != 0 || !g_active_disk || !g_active_disk->base) return RES_NOTRDY;
    SectorDisk *d = g_active_disk;
    uint64_t call_idx = d->read_calls++;
    if (d->fail_read_at >= 0 && (int64_t)call_idx == d->fail_read_at) {
        return RES_ERROR;
    }
    if ((uint64_t)sector + (uint64_t)count > (uint64_t)d->base->sector_count) {
        return RES_PARERR;
    }
    for (UINT i = 0; i < count; ++i) {
        if (!sector_disk_read_raw(d, (uint32_t)(sector + i), buff + (size_t)i * SECTOR_SIZE)) {
            return RES_ERROR;
        }
    }
    return RES_OK;
}

DRESULT disk_write(BYTE pdrv, const BYTE *buff, LBA_t sector, UINT count) {
    if (pdrv != 0 || !g_active_disk || !g_active_disk->base) return RES_NOTRDY;
    SectorDisk *d = g_active_disk;
    d->write_calls++;
    if ((uint64_t)sector + (uint64_t)count > (uint64_t)d->base->sector_count) {
        d->sticky_write_or_sync_error = true;
        return RES_PARERR;
    }
    for (UINT i = 0; i < count; ++i) {
        uint32_t lba = (uint32_t)(sector + i);
        const uint8_t *src = buff + (size_t)i * SECTOR_SIZE;
        uint64_t seq = d->sector_writes_attempted++;

        if (d->cut_triggered) {
            if (d->cut_returns_error) d->sticky_write_or_sync_error = true;
            return d->cut_returns_error ? RES_ERROR : RES_OK;
        }
        if (d->cut_after_writes >= 0 && (int64_t)seq >= d->cut_after_writes) {
            d->cut_triggered = true;
            if (d->cut_returns_error) d->sticky_write_or_sync_error = true;
            return d->cut_returns_error ? RES_ERROR : RES_OK;
        }
        /* Transient single-sector write error: drops this sector and returns RES_ERROR,
         * while allowing subsequent writes (including FatFs mirror retries or close) to proceed. */
        if (d->fail_write_once_at >= 0 && (int64_t)seq == d->fail_write_once_at) {
            d->sticky_write_or_sync_error = true;
            return RES_ERROR;
        }

        uint8_t prev[SECTOR_SIZE];
        if (!sector_disk_read_raw(d, lba, prev)) {
            d->sticky_write_or_sync_error = true;
            return RES_ERROR;
        }

        if (d->tear_at_write >= 0 && (int64_t)seq == d->tear_at_write) {
            uint8_t torn[SECTOR_SIZE];
            memcpy(torn, prev, SECTOR_SIZE);
            uint32_t k = d->tear_bytes <= SECTOR_SIZE ? d->tear_bytes : SECTOR_SIZE;
            if (k > 0u) memcpy(torn, src, k);
            if (!sector_disk_write_raw(d, lba, torn)) {
                d->sticky_write_or_sync_error = true;
                return RES_ERROR;
            }
            if (d->log) {
                if (!write_log_append(d->log, (uint32_t)seq, lba, d->current_sync_window, prev, torn)) {
                    d->sticky_write_or_sync_error = true;
                    return RES_ERROR;
                }
            }
            d->sector_writes_committed++;
            d->cut_triggered = true;
            if (d->cut_returns_error) d->sticky_write_or_sync_error = true;
            return d->cut_returns_error ? RES_ERROR : RES_OK;
        }

        if (!sector_disk_write_raw(d, lba, src)) {
            d->sticky_write_or_sync_error = true;
            return RES_ERROR;
        }
        if (d->log) {
            if (!write_log_append(d->log, (uint32_t)seq, lba, d->current_sync_window, prev, src)) {
                d->sticky_write_or_sync_error = true;
                return RES_ERROR;
            }
        }
        d->sector_writes_committed++;
    }
    return RES_OK;
}

DRESULT disk_ioctl(BYTE pdrv, BYTE cmd, void *buff) {
    if (pdrv != 0 || !g_active_disk || !g_active_disk->base) return RES_NOTRDY;
    SectorDisk *d = g_active_disk;
    switch (cmd) {
        case CTRL_SYNC: {
            uint64_t call_idx = d->sync_calls++;
            if (d->fail_sync_at >= 0 && (int64_t)call_idx == d->fail_sync_at) {
                d->sticky_write_or_sync_error = true;
                return RES_ERROR;
            }
            if (d->cut_triggered) {
                if (d->cut_returns_error) d->sticky_write_or_sync_error = true;
                return d->cut_returns_error ? RES_ERROR : RES_OK;
            }
            d->current_sync_window++;
            if (d->log) {
                d->log->sync_windows = d->current_sync_window;
            }
            return RES_OK;
        }
        case GET_SECTOR_COUNT:
            *(LBA_t *)buff = (LBA_t)d->base->sector_count;
            return RES_OK;
        case GET_SECTOR_SIZE:
            *(WORD *)buff = (WORD)SECTOR_SIZE;
            return RES_OK;
        case GET_BLOCK_SIZE:
            *(DWORD *)buff = 1u;
            return RES_OK;
        case CTRL_TRIM:
            return RES_OK;
        default:
            return RES_PARERR;
    }
}
