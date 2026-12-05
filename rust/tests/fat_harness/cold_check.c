/* Raw FAT16/FAT32 cold-image parser and verifier (v5: strict trace-backed FAT2
 * directory-growth verification and occupied-chain rejection).
 */
#include "cold_check.h"

#include <ctype.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "ff.h"

static uint16_t rd16(const uint8_t *p) {
    return (uint16_t)((uint16_t)p[0] | ((uint16_t)p[1] << 8));
}

static uint32_t rd32(const uint8_t *p) {
    return (uint32_t)p[0]
         | ((uint32_t)p[1] << 8)
         | ((uint32_t)p[2] << 16)
         | ((uint32_t)p[3] << 24);
}

static bool ascii_ieq(const char *a, const char *b) {
    while (*a && *b) {
        if (tolower((unsigned char)*a) != tolower((unsigned char)*b)) return false;
        ++a;
        ++b;
    }
    return *a == '\0' && *b == '\0';
}

static bool is_power_of_two_u8(uint8_t v) {
    return v != 0 && (v & (v - 1u)) == 0;
}

static bool looks_like_vbr(const uint8_t sec[SECTOR_SIZE]) {
    if (sec[510] != 0x55 || sec[511] != 0xAA) return false;
    uint16_t bps = rd16(sec + 11);
    uint8_t spc = sec[13];
    uint16_t rsvd = rd16(sec + 14);
    uint8_t nfats = sec[16];
    uint32_t tot = rd16(sec + 19) ? (uint32_t)rd16(sec + 19) : rd32(sec + 32);
    uint32_t fsz = rd16(sec + 22) ? (uint32_t)rd16(sec + 22) : rd32(sec + 36);
    if (bps != SECTOR_SIZE || !is_power_of_two_u8(spc) || rsvd == 0 || nfats == 0 || nfats > 2) return false;
    if (tot == 0 || fsz == 0 || fsz >= tot) return false;
    if (sec[0] != 0xEB && sec[0] != 0xE9) return false;
    return true;
}

static uint64_t geom_data_area_bytes(const FatGeom *g) {
    return (uint64_t)g->cluster_count * (uint64_t)g->sectors_per_cluster * (uint64_t)SECTOR_SIZE;
}

bool cold_payload_within_data_area(const FatGeom *geom, uint32_t file_size) {
    if (!geom) return false;
    return (uint64_t)file_size <= geom_data_area_bytes(geom);
}

bool fat_parse_geom(const SectorDisk *disk, FatGeom *out) {
    memset(out, 0, sizeof(*out));
    if (!disk || !disk->base || disk->base->sector_count == 0) return false;
    uint8_t sec0[SECTOR_SIZE];
    if (!sector_disk_read_raw(disk, 0, sec0)) return false;
    if (sec0[510] != 0x55 || sec0[511] != 0xAA) return false;

    uint32_t part_lba = 0;
    uint8_t vbr[SECTOR_SIZE];
    if (looks_like_vbr(sec0)) {
        memcpy(vbr, sec0, SECTOR_SIZE);
    } else {
        uint8_t ptype = sec0[446 + 4];
        part_lba = rd32(sec0 + 446 + 8);
        if (ptype == 0 || part_lba == 0 || part_lba >= disk->base->sector_count) return false;
        if (!sector_disk_read_raw(disk, part_lba, vbr)) return false;
        if (!looks_like_vbr(vbr)) return false;
    }

    uint16_t bytes_per_sector = rd16(vbr + 11);
    uint8_t sectors_per_cluster = vbr[13];
    uint16_t reserved_sectors = rd16(vbr + 14);
    uint8_t num_fats = vbr[16];
    uint16_t root_entry_count = rd16(vbr + 17);
    uint32_t total_sectors = rd16(vbr + 19) ? (uint32_t)rd16(vbr + 19) : rd32(vbr + 32);
    uint16_t fsz16 = rd16(vbr + 22);
    uint32_t fat_size = fsz16 ? (uint32_t)fsz16 : rd32(vbr + 36);

    /* Validate all geometry values against the physical image size using 64-bit arithmetic
     * so corrupt boot-sector fields can never cause huge allocations or LBA overflows. */
    uint64_t img_sectors = (uint64_t)disk->base->sector_count;
    if (bytes_per_sector != SECTOR_SIZE || sectors_per_cluster == 0) return false;
    if ((uint64_t)part_lba + (uint64_t)total_sectors > img_sectors) return false;

    uint64_t root_dir_sectors = ((uint64_t)root_entry_count * 32u + SECTOR_SIZE - 1u) / SECTOR_SIZE;
    uint64_t fat_start_lba = (uint64_t)part_lba + (uint64_t)reserved_sectors;
    uint64_t fats_total = (uint64_t)num_fats * (uint64_t)fat_size;
    uint64_t meta_sectors = (uint64_t)reserved_sectors + fats_total + root_dir_sectors;
    if (meta_sectors >= (uint64_t)total_sectors) return false;
    uint64_t root_dir_start_lba = fat_start_lba + fats_total;
    uint64_t data_start_lba = root_dir_start_lba + root_dir_sectors;
    if (data_start_lba >= img_sectors) return false;

    uint64_t data_sectors = (uint64_t)total_sectors - meta_sectors;
    uint64_t cluster_count = data_sectors / (uint64_t)sectors_per_cluster;
    if (cluster_count == 0 || cluster_count > (img_sectors - data_start_lba)) return false;

    out->part_lba = part_lba;
    out->bytes_per_sector = bytes_per_sector;
    out->sectors_per_cluster = sectors_per_cluster;
    out->reserved_sectors = reserved_sectors;
    out->num_fats = num_fats;
    out->root_entry_count = root_entry_count;
    out->total_sectors = total_sectors;
    out->fat_size = fat_size;
    out->fat_start_lba = (uint32_t)fat_start_lba;
    out->root_dir_sectors = (uint32_t)root_dir_sectors;
    out->root_dir_start_lba = (uint32_t)root_dir_start_lba;
    out->data_start_lba = (uint32_t)data_start_lba;
    out->cluster_count = (uint32_t)cluster_count;
    out->is_fat32 = (out->cluster_count >= 65525u);
    if (out->is_fat32) {
        out->root_cluster = rd32(vbr + 44);
        uint16_t fsi = rd16(vbr + 48);
        out->fsinfo_lba = (fsi > 0 && fsi < out->reserved_sectors) ? (part_lba + fsi) : 0;
    } else {
        if (out->cluster_count < 4085u) return false;
    }
    memcpy(out->boot_sector, vbr, SECTOR_SIZE);
    return true;
}

uint32_t fat_read_entry(const SectorDisk *disk, const FatGeom *geom, uint8_t fat_idx, uint32_t cluster) {
    if (fat_idx >= geom->num_fats) return 0;
    uint32_t max_clst = geom->cluster_count + 2u;
    if (cluster < 2u || cluster >= max_clst) return 0;
    uint32_t byte_off = geom->is_fat32 ? (cluster * 4u) : (cluster * 2u);
    uint32_t sec_off = byte_off / SECTOR_SIZE;
    uint32_t in_sec = byte_off % SECTOR_SIZE;
    uint8_t sec[SECTOR_SIZE];
    if (!sector_disk_read_raw(disk, geom->fat_start_lba + (uint32_t)fat_idx * geom->fat_size + sec_off, sec)) {
        return 0;
    }
    if (geom->is_fat32) {
        return rd32(sec + in_sec) & 0x0FFFFFFFu;
    }
    return (uint32_t)rd16(sec + in_sec);
}

bool fat_is_eoc(const FatGeom *geom, uint32_t val) {
    return geom->is_fat32 ? (val >= 0x0FFFFFF8u) : (val >= 0xFFF8u);
}

uint32_t fat_cluster_to_lba(const FatGeom *geom, uint32_t cluster) {
    return geom->data_start_lba + (cluster - 2u) * (uint32_t)geom->sectors_per_cluster;
}

static uint8_t sfn_checksum(const uint8_t sfn11[11]) {
    uint8_t sum = 0;
    for (int i = 0; i < 11; ++i) {
        sum = (uint8_t)(((sum & 1u) ? 0x80u : 0u) + (sum >> 1) + sfn11[i]);
    }
    return sum;
}

static void format_sfn_name(const uint8_t sfn11[11], char out[16]) {
    int base_end = 8;
    while (base_end > 0 && sfn11[base_end - 1] == ' ') --base_end;
    int ext_end = 3;
    while (ext_end > 0 && sfn11[8 + ext_end - 1] == ' ') --ext_end;
    int p = 0;
    for (int i = 0; i < base_end; ++i) out[p++] = (char)sfn11[i];
    if (ext_end > 0) {
        out[p++] = '.';
        for (int i = 0; i < ext_end; ++i) out[p++] = (char)sfn11[8 + i];
    }
    out[p] = '\0';
}

static size_t utf16_to_utf8(const uint16_t *u16, size_t len, char *out, size_t out_cap) {
    size_t pos = 0;
    for (size_t i = 0; i < len; ++i) {
        uint16_t ch = u16[i];
        if (ch == 0x0000 || ch == 0xFFFF) break;
        if (ch < 0x80u) {
            if (pos + 1u >= out_cap) break;
            out[pos++] = (char)ch;
        } else if (ch < 0x800u) {
            if (pos + 2u >= out_cap) break;
            out[pos++] = (char)(0xC0u | (ch >> 6));
            out[pos++] = (char)(0x80u | (ch & 0x3Fu));
        } else {
            if (pos + 3u >= out_cap) break;
            out[pos++] = (char)(0xE0u | (ch >> 12));
            out[pos++] = (char)(0x80u | ((ch >> 6) & 0x3Fu));
            out[pos++] = (char)(0x80u | (ch & 0x3Fu));
        }
    }
    out[pos] = '\0';
    return pos;
}

static void extract_lfn_chars(const uint8_t raw[32], uint16_t out13[13]) {
    int k = 0;
    for (int i = 0; i < 5; ++i) out13[k++] = rd16(raw + 1 + i * 2);
    for (int i = 0; i < 6; ++i) out13[k++] = rd16(raw + 14 + i * 2);
    for (int i = 0; i < 2; ++i) out13[k++] = rd16(raw + 28 + i * 2);
}

static bool bitmap_test(const uint8_t *bm, uint32_t max_clst, uint32_t c) {
    if (!bm || c < 2u || c >= max_clst) return false;
    return (bm[c >> 3] & (uint8_t)(1u << (c & 7u))) != 0;
}

static void bitmap_set(uint8_t *bm, uint32_t max_clst, uint32_t c) {
    if (!bm || c < 2u || c >= max_clst) return;
    bm[c >> 3] |= (uint8_t)(1u << (c & 7u));
}

static void bitmap_clear(uint8_t *bm, uint32_t max_clst, uint32_t c) {
    if (!bm || c < 2u || c >= max_clst) return;
    bm[c >> 3] &= (uint8_t)~(1u << (c & 7u));
}

static void mark_dir_cluster(ColdSnapshot *snap, uint32_t c) {
    bitmap_set(snap->dir_cluster_bitmap, snap->geom.cluster_count + 2u, c);
}

static void clear_chain_seen(uint8_t *seen_bm, uint32_t max_clst, const uint32_t *chain, uint32_t len) {
    if (!seen_bm || !chain) return;
    for (uint32_t i = 0; i < len; ++i) {
        bitmap_clear(seen_bm, max_clst, chain[i]);
    }
}

/* O(n) cycle-checked FAT chain reader bounded by both geom->cluster_count and max_steps. */
static bool read_chain_bounded(const SectorDisk *disk, const FatGeom *geom, uint32_t start,
                               uint8_t *seen_bm, uint32_t max_steps,
                               uint32_t **out_chain, uint32_t *out_len, bool *out_err,
                               uint32_t *out_steps, bool *out_work_capped) {
    *out_chain = NULL;
    *out_len = 0;
    *out_err = false;
    if (out_steps) *out_steps = 0;
    if (out_work_capped) *out_work_capped = false;
    if (start == 0) return true;
    uint32_t limit = geom->cluster_count;
    uint32_t max_clst = limit + 2u;
    if (limit == 0 || start < 2u || start >= max_clst) {
        *out_err = true;
        return true;
    }
    if (max_steps == 0) {
        *out_err = true;
        if (out_work_capped) *out_work_capped = true;
        return true;
    }
    bool local_bm = (seen_bm == NULL);
    if (local_bm) {
        uint32_t bm_bytes = (max_clst + 7u) / 8u;
        seen_bm = (uint8_t *)calloc(1, bm_bytes);
        if (!seen_bm) return false;
    }

    uint32_t step_limit = (max_steps < limit) ? max_steps : limit;
    uint32_t cap = (step_limit < 16u) ? step_limit : 16u;
    uint32_t *chain = (uint32_t *)malloc((size_t)cap * sizeof(uint32_t));
    if (!chain) {
        if (local_bm) free(seen_bm);
        return false;
    }

    uint32_t cur = start;
    uint32_t len = 0;
    while (cur >= 2u && cur < max_clst && len < step_limit) {
        if (len == cap) {
            uint32_t next_cap = (cap > step_limit / 2u) ? step_limit : (cap * 2u);
            uint32_t *grown = (uint32_t *)realloc(chain, (size_t)next_cap * sizeof(uint32_t));
            if (!grown) {
                if (!local_bm) clear_chain_seen(seen_bm, max_clst, chain, len);
                else free(seen_bm);
                free(chain);
                return false;
            }
            chain = grown;
            cap = next_cap;
        }
        bitmap_set(seen_bm, max_clst, cur);
        chain[len++] = cur;
        uint32_t next = fat_read_entry(disk, geom, 0, cur);
        if (fat_is_eoc(geom, next)) {
            if (!local_bm) clear_chain_seen(seen_bm, max_clst, chain, len);
            else free(seen_bm);
            *out_chain = chain;
            *out_len = len;
            if (out_steps) *out_steps = len;
            return true;
        }
        if (next < 2u || next >= max_clst) {
            *out_err = true;
            if (!local_bm) clear_chain_seen(seen_bm, max_clst, chain, len);
            else free(seen_bm);
            *out_chain = chain;
            *out_len = len;
            if (out_steps) *out_steps = len;
            return true;
        }
        if (bitmap_test(seen_bm, max_clst, next)) {
            *out_err = true;
            if (!local_bm) clear_chain_seen(seen_bm, max_clst, chain, len);
            else free(seen_bm);
            *out_chain = chain;
            *out_len = len;
            if (out_steps) *out_steps = len;
            return true;
        }
        if (len >= step_limit) {
            *out_err = true;
            if (out_work_capped && step_limit < limit) *out_work_capped = true;
            if (!local_bm) clear_chain_seen(seen_bm, max_clst, chain, len);
            else free(seen_bm);
            *out_chain = chain;
            *out_len = len;
            if (out_steps) *out_steps = len;
            return true;
        }
        cur = next;
    }
    *out_err = true;
    if (out_work_capped && step_limit < limit) *out_work_capped = true;
    if (!local_bm) clear_chain_seen(seen_bm, max_clst, chain, len);
    else free(seen_bm);
    *out_chain = chain;
    *out_len = len;
    if (out_steps) *out_steps = len;
    return true;
}

typedef struct {
    uint8_t *visited_dir_bitmap;
    uint8_t *chain_seen_bitmap;
    int32_t *chain_by_start;
    uint64_t max_chain_steps;
} CaptureCtx;

/* Share walked chains by start_cluster in snap->chain_pool and bound total chain work. */
static bool snap_get_or_read_chain(const SectorDisk *disk, ColdSnapshot *snap, CaptureCtx *ctx,
                                   uint32_t start, const uint32_t **out_chain,
                                   uint32_t *out_len, bool *out_err) {
    *out_chain = NULL;
    *out_len = 0;
    *out_err = false;
    if (start == 0) return true; /* Zero-length entries allocate no chain. */
    uint32_t max_clst = snap->geom.cluster_count + 2u;
    if (start < 2u || start >= max_clst) {
        *out_err = true;
        return true;
    }
    int32_t cached = ctx->chain_by_start[start];
    if (cached >= 0) {
        const ColdChain *cc = &snap->chain_pool[(uint32_t)cached];
        *out_chain = cc->clusters;
        *out_len = cc->len;
        *out_err = cc->err;
        return true;
    }
    if (snap->total_chain_steps >= ctx->max_chain_steps) {
        snap->chain_work_cap_exceeded = true;
        *out_err = true;
        return true;
    }
    uint64_t rem64 = ctx->max_chain_steps - snap->total_chain_steps;
    uint32_t max_steps = (rem64 > (uint64_t)snap->geom.cluster_count)
                       ? snap->geom.cluster_count
                       : (uint32_t)rem64;
    uint32_t *clusters = NULL;
    uint32_t len = 0;
    bool err = false;
    uint32_t steps = 0;
    bool work_capped = false;
    if (!read_chain_bounded(disk, &snap->geom, start, ctx->chain_seen_bitmap, max_steps,
                            &clusters, &len, &err, &steps, &work_capped)) {
        return false;
    }
    snap->total_chain_steps += (uint64_t)steps;
    if (work_capped) {
        snap->chain_work_cap_exceeded = true;
    }
    if (snap->chain_pool_count == snap->chain_pool_cap) {
        uint32_t next_cap = snap->chain_pool_cap ? snap->chain_pool_cap * 2u : 64u;
        ColdChain *grown = (ColdChain *)realloc(snap->chain_pool, (size_t)next_cap * sizeof(ColdChain));
        if (!grown) {
            free(clusters);
            return false;
        }
        snap->chain_pool = grown;
        snap->chain_pool_cap = next_cap;
    }
    uint32_t idx = snap->chain_pool_count++;
    snap->chain_pool[idx].start_cluster = start;
    snap->chain_pool[idx].clusters = clusters;
    snap->chain_pool[idx].len = len;
    snap->chain_pool[idx].err = err;
    ctx->chain_by_start[start] = (int32_t)idx;

    *out_chain = clusters;
    *out_len = len;
    *out_err = err;
    return true;
}

static bool read_file_payload(const SectorDisk *disk, ColdSnapshot *snap,
                              const uint32_t *chain, uint32_t chain_len,
                              uint32_t file_size, uint8_t **out_buf,
                              bool *io_chain_err) {
    *out_buf = NULL;
    if (file_size == 0) return true;
    const FatGeom *geom = &snap->geom;
    uint64_t data_area_bytes = geom_data_area_bytes(geom);
    uint64_t chain_bytes = (uint64_t)chain_len * (uint64_t)geom->sectors_per_cluster * (uint64_t)SECTOR_SIZE;
    /* Guard 1: file payload must fit within the image's data area. */
    if (!cold_payload_within_data_area(geom, file_size)) {
        *io_chain_err = true;
        return true;
    }
    /* Guard 2: file payload must not exceed its allocated cluster chain. */
    if ((uint64_t)file_size > chain_bytes) {
        *io_chain_err = true;
        return true;
    }
    /* Guard 3: cumulative snapshot payload budget across all entries (2x data area permits
     * legitimate pre-existing cross-linked seeds while preventing multi-entry OOM). */
    uint64_t max_snap_bytes = data_area_bytes * 2u;
    if (snap->total_payload_bytes > max_snap_bytes
        || (uint64_t)file_size > (max_snap_bytes - snap->total_payload_bytes)) {
        *io_chain_err = true;
        return true;
    }
    uint8_t *buf = (uint8_t *)malloc((size_t)file_size);
    if (!buf) return false;
    uint32_t rem = file_size;
    uint32_t off = 0;
    uint8_t sec[SECTOR_SIZE];
    for (uint32_t ci = 0; ci < chain_len && rem > 0; ++ci) {
        uint32_t base_lba = fat_cluster_to_lba(geom, chain[ci]);
        for (uint8_t s = 0; s < geom->sectors_per_cluster && rem > 0; ++s) {
            if (!sector_disk_read_raw(disk, base_lba + s, sec)) {
                free(buf);
                return false;
            }
            uint32_t take = rem < SECTOR_SIZE ? rem : SECTOR_SIZE;
            memcpy(buf + off, sec, take);
            off += take;
            rem -= take;
        }
    }
    if (rem > 0) {
        memset(buf + off, 0, rem);
    }
    snap->total_payload_bytes += (uint64_t)file_size;
    *out_buf = buf;
    return true;
}

static ColdEntry *snap_push(ColdSnapshot *snap) {
    if (snap->count >= COLD_MAX_SNAP_ENTRIES) {
        snap->entry_cap_exceeded = true;
        return NULL;
    }
    if (snap->count == snap->capacity) {
        uint32_t next = snap->capacity ? snap->capacity * 2u : 64u;
        if (next > COLD_MAX_SNAP_ENTRIES) next = COLD_MAX_SNAP_ENTRIES;
        ColdEntry *grown = (ColdEntry *)realloc(snap->entries, (size_t)next * sizeof(ColdEntry));
        if (!grown) return NULL;
        snap->entries = grown;
        snap->capacity = next;
    }
    ColdEntry *e = &snap->entries[snap->count++];
    memset(e, 0, sizeof(*e));
    return e;
}

typedef struct {
    RawDirSlot slots[COLD_MAX_LFN_SLOTS];
    uint8_t    count;
    uint8_t    expected_ord;
    uint8_t    checksum;
    bool       active;
} LfnAccum;

static void lfn_reset(LfnAccum *a) {
    memset(a, 0, sizeof(*a));
}

static bool walk_directory(const SectorDisk *disk, ColdSnapshot *snap,
                           CaptureCtx *ctx,
                           const char *dir_prefix, uint32_t start_cluster,
                           bool is_fat16_root, int depth);

static bool process_dir_sector(const SectorDisk *disk, ColdSnapshot *snap,
                               CaptureCtx *ctx,
                               const char *dir_prefix, uint32_t parent_cluster,
                               uint32_t lba, LfnAccum *lfn, int depth, bool *hit_end) {
    uint8_t sec[SECTOR_SIZE];
    if (!sector_disk_read_raw(disk, lba, sec)) return false;

    for (uint16_t off = 0; off < SECTOR_SIZE; off += 32u) {
        if (snap->entry_cap_exceeded) {
            *hit_end = true;
            lfn_reset(lfn);
            return true;
        }
        const uint8_t *slot = sec + off;
        if (slot[0] == 0x00) {
            *hit_end = true;
            lfn_reset(lfn);
            return true;
        }
        if (slot[0] == 0xE5) {
            lfn_reset(lfn);
            continue;
        }
        uint8_t attr = slot[11];
        if (attr == 0x0F) {
            uint8_t ord = slot[0];
            uint8_t seq = ord & 0x1Fu;
            bool is_last = (ord & 0x40u) != 0;
            if (is_last && seq >= 1u && seq <= COLD_MAX_LFN_SLOTS) {
                lfn_reset(lfn);
                lfn->active = true;
                lfn->checksum = slot[13];
                lfn->slots[0].lba = lba;
                lfn->slots[0].offset = off;
                memcpy(lfn->slots[0].raw, slot, 32);
                lfn->count = 1;
                lfn->expected_ord = (uint8_t)(seq - 1u);
            } else if (lfn->active && seq == lfn->expected_ord && seq >= 1u
                       && slot[13] == lfn->checksum && lfn->count < COLD_MAX_LFN_SLOTS) {
                lfn->slots[lfn->count].lba = lba;
                lfn->slots[lfn->count].offset = off;
                memcpy(lfn->slots[lfn->count].raw, slot, 32);
                lfn->count++;
                lfn->expected_ord = (uint8_t)(seq - 1u);
            } else {
                lfn_reset(lfn);
            }
            continue;
        }
        if ((attr & 0x08u) != 0) {
            lfn_reset(lfn);
            continue;
        }
        if (slot[0] == '.' && (slot[1] == ' ' || (slot[1] == '.' && slot[2] == ' '))) {
            lfn_reset(lfn);
            continue;
        }

        if (snap->count >= COLD_MAX_SNAP_ENTRIES) {
            snap->entry_cap_exceeded = true;
            *hit_end = true;
            lfn_reset(lfn);
            return true;
        }

        char name[260];
        bool lfn_valid = lfn->active && lfn->expected_ord == 0 && lfn->count > 0
                      && lfn->checksum == sfn_checksum(slot);
        if (lfn_valid) {
            uint16_t u16[COLD_MAX_LFN_SLOTS * 13];
            size_t ulen = 0;
            for (int i = (int)lfn->count - 1; i >= 0; --i) {
                uint16_t chunk[13];
                extract_lfn_chars(lfn->slots[i].raw, chunk);
                for (int j = 0; j < 13; ++j) u16[ulen++] = chunk[j];
            }
            utf16_to_utf8(u16, ulen, name, sizeof(name));
        } else {
            format_sfn_name(slot, name);
        }

        ColdEntry *e = snap_push(snap);
        if (!e) return false;
        if (strcmp(dir_prefix, "0:") == 0) {
            snprintf(e->full_path, sizeof(e->full_path), "0:/%s", name);
            snprintf(e->parent_path, sizeof(e->parent_path), "0:/");
        } else {
            snprintf(e->full_path, sizeof(e->full_path), "%s/%s", dir_prefix, name);
            snprintf(e->parent_path, sizeof(e->parent_path), "%s", dir_prefix);
        }
        e->parent_cluster = parent_cluster;
        e->is_dir = (attr & 0x10u) != 0;
        e->attr = attr;
        uint32_t clst_lo = rd16(slot + 26);
        uint32_t clst_hi = snap->geom.is_fat32 ? (uint32_t)rd16(slot + 20) : 0u;
        e->start_cluster = (clst_hi << 16) | clst_lo;
        e->file_size = rd32(slot + 28);
        e->sfn.lba = lba;
        e->sfn.offset = off;
        memcpy(e->sfn.raw, slot, 32);
        if (lfn_valid) {
            e->lfn_count = lfn->count;
            memcpy(e->lfn, lfn->slots, (size_t)lfn->count * sizeof(RawDirSlot));
        }
        lfn_reset(lfn);

        if (!snap_get_or_read_chain(disk, snap, ctx, e->start_cluster, &e->chain, &e->chain_len, &e->chain_error)) {
            return false;
        }

        uint32_t entry_idx = snap->count - 1u;
        if (e->is_dir) {
            for (uint32_t ci = 0; ci < e->chain_len; ++ci) {
                mark_dir_cluster(snap, e->chain[ci]);
            }
            if (e->start_cluster >= 2u && e->chain_len > 0) {
                char subdir_path[COLD_PATH_MAX];
                memcpy(subdir_path, snap->entries[entry_idx].full_path, COLD_PATH_MAX);
                uint32_t subdir_clst = snap->entries[entry_idx].start_cluster;
                if (!walk_directory(disk, snap, ctx, subdir_path, subdir_clst, false, depth + 1)) {
                    return false;
                }
            }
        } else {
            if (!read_file_payload(disk, snap, e->chain, e->chain_len, e->file_size,
                                   &e->payload, &e->chain_error)) {
                return false;
            }
        }
    }
    return true;
}

static bool walk_directory(const SectorDisk *disk, ColdSnapshot *snap,
                           CaptureCtx *ctx,
                           const char *dir_prefix, uint32_t start_cluster,
                           bool is_fat16_root, int depth) {
    if (depth >= COLD_MAX_DIR_DEPTH) {
        snap->dir_cycle_detected = true;
        snap->dir_depth_exceeded = true;
        return true;
    }
    LfnAccum lfn;
    lfn_reset(&lfn);
    bool hit_end = false;
    if (is_fat16_root) {
        for (uint32_t s = 0; s < snap->geom.root_dir_sectors && !hit_end && !snap->entry_cap_exceeded; ++s) {
            if (!process_dir_sector(disk, snap, ctx, dir_prefix, 0u,
                                    snap->geom.root_dir_start_lba + s, &lfn, depth, &hit_end)) {
                return false;
            }
        }
        return true;
    }

    uint32_t max_clst = snap->geom.cluster_count + 2u;
    if (start_cluster < 2u || start_cluster >= max_clst) {
        return true;
    }
    if (bitmap_test(ctx->visited_dir_bitmap, max_clst, start_cluster)) {
        snap->dir_cycle_detected = true;
        snap->dir_revisit_count++;
        snap->last_revisit_cluster = start_cluster;
        return true;
    }

    const uint32_t *chain = NULL;
    uint32_t chain_len = 0;
    bool err = false;
    if (!snap_get_or_read_chain(disk, snap, ctx, start_cluster, &chain, &chain_len, &err)) return false;
    if (depth == 0) {
        if (chain_len > 0) {
            snap->root_chain = (uint32_t *)malloc((size_t)chain_len * sizeof(uint32_t));
            if (!snap->root_chain) return false;
            memcpy(snap->root_chain, chain, (size_t)chain_len * sizeof(uint32_t));
        }
        snap->root_chain_len = chain_len;
        snap->root_chain_error = err;
    }
    for (uint32_t ci = 0; ci < chain_len && !hit_end && !snap->entry_cap_exceeded; ++ci) {
        if (bitmap_test(ctx->visited_dir_bitmap, max_clst, chain[ci])) {
            snap->dir_cycle_detected = true;
            snap->dir_revisit_count++;
            snap->last_revisit_cluster = chain[ci];
            break;
        }
        bitmap_set(ctx->visited_dir_bitmap, max_clst, chain[ci]);
        mark_dir_cluster(snap, chain[ci]);
        uint32_t base_lba = fat_cluster_to_lba(&snap->geom, chain[ci]);
        for (uint8_t s = 0; s < snap->geom.sectors_per_cluster && !hit_end && !snap->entry_cap_exceeded; ++s) {
            if (!process_dir_sector(disk, snap, ctx, dir_prefix, start_cluster,
                                    base_lba + s, &lfn, depth, &hit_end)) {
                return false;
            }
        }
    }
    return true;
}

bool cold_snapshot_capture(const SectorDisk *disk, ColdSnapshot *snap) {
    memset(snap, 0, sizeof(*snap));
    if (!fat_parse_geom(disk, &snap->geom)) return false;
    uint32_t max_clst = snap->geom.cluster_count + 2u;
    snap->bitmap_bytes = (max_clst + 7u) / 8u;
    snap->dir_cluster_bitmap = (uint8_t *)calloc(1, snap->bitmap_bytes);
    if (!snap->dir_cluster_bitmap) return false;

    CaptureCtx ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.visited_dir_bitmap = (uint8_t *)calloc(1, snap->bitmap_bytes);
    ctx.chain_seen_bitmap = (uint8_t *)calloc(1, snap->bitmap_bytes);
    ctx.chain_by_start = (int32_t *)malloc((size_t)max_clst * sizeof(int32_t));
    ctx.max_chain_steps = (uint64_t)snap->geom.cluster_count * 2u;
    if (!ctx.visited_dir_bitmap || !ctx.chain_seen_bitmap || !ctx.chain_by_start) {
        free(ctx.visited_dir_bitmap);
        free(ctx.chain_seen_bitmap);
        free(ctx.chain_by_start);
        cold_snapshot_free(snap);
        return false;
    }
    for (uint32_t c = 0; c < max_clst; ++c) ctx.chain_by_start[c] = -1;

    bool ok = walk_directory(disk, snap, &ctx, "0:",
                             snap->geom.is_fat32 ? snap->geom.root_cluster : 0u,
                             !snap->geom.is_fat32, 0);
    free(ctx.visited_dir_bitmap);
    free(ctx.chain_seen_bitmap);
    free(ctx.chain_by_start);
    if (!ok) {
        cold_snapshot_free(snap);
        return false;
    }
    return true;
}

void cold_snapshot_free(ColdSnapshot *snap) {
    for (uint32_t i = 0; i < snap->count; ++i) {
        free(snap->entries[i].payload);
    }
    for (uint32_t i = 0; i < snap->chain_pool_count; ++i) {
        free(snap->chain_pool[i].clusters);
    }
    free(snap->chain_pool);
    free(snap->entries);
    free(snap->dir_cluster_bitmap);
    free(snap->root_chain);
    memset(snap, 0, sizeof(*snap));
}

static void add_growth_edge(DirGrowthTrace *trace, uint32_t tail, uint32_t ext) {
    if (!trace || trace->count >= COLD_MAX_DIR_GROWTH_EDGES) return;
    for (uint32_t i = 0; i < trace->count; ++i) {
        if (trace->edges[i].tail_cluster == tail && trace->edges[i].ext_cluster == ext) return;
    }
    trace->edges[trace->count].tail_cluster = tail;
    trace->edges[trace->count].ext_cluster = ext;
    trace->count++;
}

static void scan_tail_in_log(const FatGeom *g, uint32_t tail, const WriteLog *log, DirGrowthTrace *out) {
    uint32_t max_clst = g->cluster_count + 2u;
    if (tail < 2u || tail >= max_clst) return;
    uint32_t byte_off = g->is_fat32 ? (tail * 4u) : (tail * 2u);
    uint32_t sec_off = byte_off / SECTOR_SIZE;
    uint32_t in_sec = byte_off % SECTOR_SIZE;
    uint32_t fat1_lba = g->fat_start_lba + sec_off;
    uint32_t fat2_lba = (g->num_fats >= 2) ? (g->fat_start_lba + g->fat_size + sec_off) : UINT32_MAX;

    for (uint32_t i = 0; i < log->count; ++i) {
        const WriteLogEntry *e = &log->entries[i];
        if (e->lba != fat1_lba && e->lba != fat2_lba) continue;
        uint32_t val = g->is_fat32 ? (rd32(e->data + in_sec) & 0x0FFFFFFFu)
                                   : (uint32_t)rd16(e->data + in_sec);
        if (val >= 2u && val < max_clst && !fat_is_eoc(g, val)) {
            add_growth_edge(out, tail, val);
        }
    }
}

void cold_extract_dir_growth_trace(const ColdSnapshot *seed, const WriteLog *log, DirGrowthTrace *out) {
    memset(out, 0, sizeof(*out));
    if (!seed || !log) return;
    if (seed->geom.is_fat32 && seed->root_chain_len > 0) {
        scan_tail_in_log(&seed->geom, seed->root_chain[seed->root_chain_len - 1u], log, out);
    }
    for (uint32_t i = 0; i < seed->count; ++i) {
        if (seed->entries[i].is_dir && seed->entries[i].chain_len > 0) {
            scan_tail_in_log(&seed->geom, seed->entries[i].chain[seed->entries[i].chain_len - 1u], log, out);
        }
    }
}

static bool trace_allows_ext(const DirGrowthTrace *trace, uint32_t tail, uint32_t ext) {
    if (!trace) return false;
    for (uint32_t i = 0; i < trace->count; ++i) {
        if (trace->edges[i].tail_cluster == tail && trace->edges[i].ext_cluster == ext) return true;
    }
    return false;
}

static bool raw_find_child_in_dir(const SectorDisk *disk, const FatGeom *geom,
                                  uint32_t dir_clst, bool is_fat16_root,
                                  const char *want_name, bool *out_is_dir, uint32_t *out_clst) {
    LfnAccum lfn;
    lfn_reset(&lfn);
    bool hit_end = false;

    uint32_t *chain = NULL;
    uint32_t chain_len = 0;
    bool err = false;
    if (!is_fat16_root) {
        if (!read_chain_bounded(disk, geom, dir_clst, NULL, geom->cluster_count,
                                &chain, &chain_len, &err, NULL, NULL)) {
            return false;
        }
    }

    uint32_t total_steps = is_fat16_root ? geom->root_dir_sectors : (chain_len * (uint32_t)geom->sectors_per_cluster);
    bool found = false;
    for (uint32_t step = 0; step < total_steps && !hit_end && !found; ++step) {
        uint32_t lba = is_fat16_root
                     ? (geom->root_dir_start_lba + step)
                     : (fat_cluster_to_lba(geom, chain[step / geom->sectors_per_cluster])
                        + (step % geom->sectors_per_cluster));
        uint8_t sec[SECTOR_SIZE];
        if (!sector_disk_read_raw(disk, lba, sec)) break;
        for (uint16_t off = 0; off < SECTOR_SIZE; off += 32u) {
            const uint8_t *slot = sec + off;
            if (slot[0] == 0x00) { hit_end = true; break; }
            if (slot[0] == 0xE5) { lfn_reset(&lfn); continue; }
            uint8_t attr = slot[11];
            if (attr == 0x0F) {
                uint8_t ord = slot[0];
                uint8_t seq = ord & 0x1Fu;
                bool is_last = (ord & 0x40u) != 0;
                if (is_last && seq >= 1u && seq <= COLD_MAX_LFN_SLOTS) {
                    lfn_reset(&lfn);
                    lfn.active = true;
                    lfn.checksum = slot[13];
                    memcpy(lfn.slots[0].raw, slot, 32);
                    lfn.count = 1;
                    lfn.expected_ord = (uint8_t)(seq - 1u);
                } else if (lfn.active && seq == lfn.expected_ord && seq >= 1u
                           && slot[13] == lfn.checksum && lfn.count < COLD_MAX_LFN_SLOTS) {
                    memcpy(lfn.slots[lfn.count].raw, slot, 32);
                    lfn.count++;
                    lfn.expected_ord = (uint8_t)(seq - 1u);
                } else {
                    lfn_reset(&lfn);
                }
                continue;
            }
            if ((attr & 0x08u) != 0) { lfn_reset(&lfn); continue; }
            char name[260];
            char sfn_name[16];
            format_sfn_name(slot, sfn_name);
            bool lfn_valid = lfn.active && lfn.expected_ord == 0 && lfn.count > 0
                          && lfn.checksum == sfn_checksum(slot);
            if (lfn_valid) {
                uint16_t u16[COLD_MAX_LFN_SLOTS * 13];
                size_t ulen = 0;
                for (int i = (int)lfn.count - 1; i >= 0; --i) {
                    uint16_t chunk[13];
                    extract_lfn_chars(lfn.slots[i].raw, chunk);
                    for (int j = 0; j < 13; ++j) u16[ulen++] = chunk[j];
                }
                utf16_to_utf8(u16, ulen, name, sizeof(name));
            } else {
                snprintf(name, sizeof(name), "%s", sfn_name);
            }
            lfn_reset(&lfn);
            if (ascii_ieq(name, want_name) || ascii_ieq(sfn_name, want_name)) {
                *out_is_dir = (attr & 0x10u) != 0;
                uint32_t lo = rd16(slot + 26);
                uint32_t hi = geom->is_fat32 ? (uint32_t)rd16(slot + 20) : 0u;
                *out_clst = (hi << 16) | lo;
                found = true;
                break;
            }
        }
    }
    free(chain);
    return found;
}

bool cold_raw_path_exists(const SectorDisk *disk, const char *path) {
    if (!disk || !path) return false;
    FatGeom geom;
    if (!fat_parse_geom(disk, &geom)) return false;

    const char *p = path;
    if (p[0] && p[1] == ':') p += 2;
    while (*p == '/') ++p;
    if (*p == '\0') return true;

    bool cur_is_fat16_root = !geom.is_fat32;
    uint32_t cur_clst = geom.is_fat32 ? geom.root_cluster : 0u;
    int depth = 0;

    while (*p) {
        if (depth >= COLD_MAX_DIR_DEPTH) return false;
        const char *slash = strchr(p, '/');
        size_t len = slash ? (size_t)(slash - p) : strlen(p);
        if (len == 0 || len >= 256u) return false;
        char comp[260];
        memcpy(comp, p, len);
        comp[len] = '\0';

        bool is_dir = false;
        uint32_t next_clst = 0;
        if (!raw_find_child_in_dir(disk, &geom, cur_clst, cur_is_fat16_root, comp, &is_dir, &next_clst)) {
            return false;
        }
        if (!slash || slash[1] == '\0') {
            return true;
        }
        if (!is_dir || next_clst < 2u) return false;
        cur_is_fat16_root = false;
        cur_clst = next_clst;
        p = slash + 1;
        while (*p == '/') ++p;
        depth++;
    }
    return true;
}

static bool snap_lba_is_dir_cluster(const ColdSnapshot *snap, uint32_t lba) {
    if (!snap || lba < snap->geom.data_start_lba) return false;
    uint32_t rel = lba - snap->geom.data_start_lba;
    uint32_t clst = 2u + (rel / snap->geom.sectors_per_cluster);
    if (clst >= snap->geom.cluster_count + 2u) return false;
    return (snap->dir_cluster_bitmap[clst >> 3] & (uint8_t)(1u << (clst & 7u))) != 0;
}

SectorClass cold_classify_sector(uint32_t lba, void *ctx) {
    const MetaClassifierCtx *mc = (const MetaClassifierCtx *)ctx;
    if (!mc || !mc->before) return SEC_CLASS_DATA;
    const FatGeom *g = &mc->before->geom;
    if (lba >= g->fat_start_lba && lba < g->fat_start_lba + g->fat_size) {
        return SEC_CLASS_FAT1;
    }
    if (g->num_fats >= 2
        && lba >= g->fat_start_lba + g->fat_size
        && lba < g->fat_start_lba + 2u * g->fat_size) {
        return SEC_CLASS_FAT2;
    }
    if (lba < g->data_start_lba) {
        return SEC_CLASS_DIR_META;
    }
    if (snap_lba_is_dir_cluster(mc->before, lba) || snap_lba_is_dir_cluster(mc->after, lba)) {
        return SEC_CLASS_DIR_META;
    }
    return SEC_CLASS_DATA;
}

static ColdCheckResult cold_fail(const char *code, const char *fmt, const char *detail) {
    ColdCheckResult r;
    memset(&r, 0, sizeof(r));
    r.ok = false;
    snprintf(r.code, sizeof(r.code), "%s", code);
    snprintf(r.reason, sizeof(r.reason), fmt, detail ? detail : "");
    return r;
}

static const ColdEntry *find_entry_ci(const ColdSnapshot *snap, const char *path) {
    for (uint32_t i = 0; i < snap->count; ++i) {
        if (ascii_ieq(snap->entries[i].full_path, path)) return &snap->entries[i];
    }
    return NULL;
}

static bool same_entry_slot(const ColdEntry *a, const ColdEntry *b) {
    return a && b && a->sfn.lba == b->sfn.lba && a->sfn.offset == b->sfn.offset;
}

static const ColdEntry *find_entry_for_seed(const ColdSnapshot *post, const ColdEntry *seed_entry) {
    for (uint32_t i = 0; i < post->count; ++i) {
        const ColdEntry *p = &post->entries[i];
        if (same_entry_slot(p, seed_entry) && ascii_ieq(p->full_path, seed_entry->full_path)) {
            return p;
        }
    }
    return find_entry_ci(post, seed_entry->full_path);
}

static bool slot_exists_in_snapshot(const ColdSnapshot *snap, const ColdEntry *entry) {
    for (uint32_t i = 0; i < snap->count; ++i) {
        if (same_entry_slot(&snap->entries[i], entry)) return true;
    }
    return false;
}

/* Strict FAT1/FAT2 mirror verification for a pre-existing directory chain:
 * - Non-tail links (0 .. seed_len - 2): FAT1 and FAT2 must both equal seed_chain[ci + 1].
 * - Tail link (seed_len - 1, cluster c):
 *   1. Neither FAT1[c] nor FAT2[c] may point into any pre-existing occupied chain (seed_owner >= 0 or -2).
 *   2. Neither FAT1[c] nor FAT2[c] may be free (0) or invalid.
 *   3. Any extension cluster ext != EOC in either FAT1 or FAT2 must be an unoccupied cluster
 *      AND (when FAT1[c] != FAT2[c], or when `trace != NULL`) must be backed by the write trace!
 * - Extension links (seed_len .. post_len - 1): neither FAT1 nor FAT2 may self-loop or link
 *   into any occupied pre-existing or post cluster.
 */
typedef enum {
    DIR_MIRROR_OK = 0,
    DIR_MIRROR_MISMATCH,
    DIR_MIRROR_OCCUPIED_LINK,
    DIR_MIRROR_POST_OCCUPIED_LINK,
    DIR_MIRROR_UNTRACED_EXT,
    DIR_MIRROR_EXT_CYCLE
} DirMirrorStatus;

static bool entry_matches_allowed_owner(const ColdEntry *e, const ColdAllowedDirOwner *ow) {
    if (!e || !ow) return false;
    if (!e->is_dir || (e->attr & 0x10u) == 0) return false;
    if (e->sfn.lba != ow->sfn_lba || e->sfn.offset != ow->sfn_offset) return false;
    if (e->start_cluster != ow->start_cluster) return false;
    if (e->parent_cluster != ow->parent_cluster) return false;
    if (!ow->full_path || !ascii_ieq(e->full_path, ow->full_path)) return false;
    if (!ow->parent_path || !ascii_ieq(e->parent_path, ow->parent_path)) return false;
    return true;
}

static bool match_allowed_alias(ColdAllowedDirAlias *alias, const ColdEntry *self_entry,
                                bool self_is_root, uint32_t tail, uint32_t ext,
                                const ColdAllowedDirOwner **out_other_owner,
                                bool **out_observed_flag) {
    if (!alias || self_is_root || !self_entry) return false;
    if (ext != alias->shared_cluster) return false;
    if (entry_matches_allowed_owner(self_entry, &alias->owner_a)
        && tail == alias->owner_a.tail_cluster) {
        *out_other_owner = &alias->owner_b;
        *out_observed_flag = &alias->observed_a;
        return true;
    }
    if (entry_matches_allowed_owner(self_entry, &alias->owner_b)
        && tail == alias->owner_b.tail_cluster) {
        *out_other_owner = &alias->owner_a;
        *out_observed_flag = &alias->observed_b;
        return true;
    }
    return false;
}

static bool cluster_occupied_by_other_entry(const ColdSnapshot *post, const ColdEntry *self_entry,
                                            bool self_is_root, uint32_t clst,
                                            const ColdAllowedDirOwner *allowed_other_owner) {
    if (!self_is_root) {
        for (uint32_t ci = 0; ci < post->root_chain_len; ++ci) {
            if (post->root_chain[ci] == clst) return true;
        }
    }
    for (uint32_t i = 0; i < post->count; ++i) {
        const ColdEntry *e = &post->entries[i];
        if (!self_is_root && same_entry_slot(e, self_entry)) continue;
        if (!self_is_root && allowed_other_owner && entry_matches_allowed_owner(e, allowed_other_owner)) {
            continue;
        }
        if (e->start_cluster == clst) return true;
        for (uint32_t ci = 0; ci < e->chain_len; ++ci) {
            if (e->chain[ci] == clst) return true;
        }
    }
    return false;
}

static DirMirrorStatus verify_dir_chain_mirror(const SectorDisk *disk, const FatGeom *geom,
                                               const uint32_t *seed_chain, uint32_t seed_len,
                                               const uint32_t *post_chain, uint32_t post_len,
                                               const int32_t *seed_owner, uint32_t max_clst,
                                               const ColdSnapshot *post, const ColdEntry *self_entry,
                                               bool self_is_root,
                                               const DirGrowthTrace *trace,
                                               ColdAllowedDirAlias *allowed_alias) {
    if (geom->num_fats < 2 || seed_len == 0) return DIR_MIRROR_OK;
    for (uint32_t ci = 0; ci < seed_len; ++ci) {
        uint32_t c = seed_chain[ci];
        uint32_t f1 = fat_read_entry(disk, geom, 0, c);
        uint32_t f2 = fat_read_entry(disk, geom, 1, c);
        if (ci + 1u < seed_len) {
            if (f1 != seed_chain[ci + 1u] || f2 != f1) return DIR_MIRROR_MISMATCH;
            continue;
        }
        bool f1_eoc = fat_is_eoc(geom, f1);
        bool f2_eoc = fat_is_eoc(geom, f2);
        bool f1_clst = (f1 >= 2u && f1 < max_clst);
        bool f2_clst = (f2 >= 2u && f2 < max_clst);

        if ((!f1_eoc && !f1_clst) || (!f2_eoc && !f2_clst)) {
            return DIR_MIRROR_MISMATCH;
        }
        /* Reject any link into ANY occupied chain (pre-existing OR post) in EITHER FAT copy! */
        if (f1_clst && seed_owner[f1] != -1) {
            return DIR_MIRROR_OCCUPIED_LINK;
        }
        if (f2_clst && seed_owner[f2] != -1) {
            return DIR_MIRROR_OCCUPIED_LINK;
        }
        if (f1_clst) {
            const ColdAllowedDirOwner *other1 = NULL;
            bool *obs1 = NULL;
            bool allow1 = match_allowed_alias(allowed_alias, self_entry, self_is_root, c, f1, &other1, &obs1);
            if (cluster_occupied_by_other_entry(post, self_entry, self_is_root, f1, allow1 ? other1 : NULL)) {
                return DIR_MIRROR_POST_OCCUPIED_LINK;
            }
            if (allow1 && obs1) *obs1 = true;
        }
        if (f2_clst) {
            const ColdAllowedDirOwner *other2 = NULL;
            bool *obs2 = NULL;
            bool allow2 = match_allowed_alias(allowed_alias, self_entry, self_is_root, c, f2, &other2, &obs2);
            if (cluster_occupied_by_other_entry(post, self_entry, self_is_root, f2, allow2 ? other2 : NULL)) {
                return DIR_MIRROR_POST_OCCUPIED_LINK;
            }
            if (allow2 && obs2) *obs2 = true;
        }

        if (f1 == f2) {
            if (f1_clst && !trace_allows_ext(trace, c, f1)) {
                return DIR_MIRROR_UNTRACED_EXT;
            }
            continue;
        }
        /* Divergent FAT1 vs FAT2 on tail: allowed ONLY for an exact trace-backed growth edge
         * where one FAT is EOC and the other points to the traced extension cluster. */
        if (f1_eoc && f2_clst) {
            if (!trace_allows_ext(trace, c, f2)) return DIR_MIRROR_UNTRACED_EXT;
        } else if (f2_eoc && f1_clst) {
            if (!trace_allows_ext(trace, c, f1)) return DIR_MIRROR_UNTRACED_EXT;
        } else {
            return DIR_MIRROR_MISMATCH;
        }
    }

    /* Check any post-growth extension clusters beyond seed_len for cycles or occupied onward links
     * in BOTH FAT1 and FAT2. */
    for (uint32_t ci = seed_len; ci < post_len; ++ci) {
        uint32_t ext_c = post_chain[ci];
        uint32_t ef1 = fat_read_entry(disk, geom, 0, ext_c);
        uint32_t ef2 = fat_read_entry(disk, geom, 1, ext_c);
        if (ef1 == ext_c || ef2 == ext_c) {
            return DIR_MIRROR_EXT_CYCLE;
        }
        if (ef1 >= 2u && ef1 < max_clst) {
            if (seed_owner[ef1] != -1) return DIR_MIRROR_OCCUPIED_LINK;
            if (cluster_occupied_by_other_entry(post, self_entry, self_is_root, ef1, NULL)) {
                return DIR_MIRROR_POST_OCCUPIED_LINK;
            }
        }
        if (ef2 >= 2u && ef2 < max_clst) {
            if (seed_owner[ef2] != -1) return DIR_MIRROR_OCCUPIED_LINK;
            if (cluster_occupied_by_other_entry(post, self_entry, self_is_root, ef2, NULL)) {
                return DIR_MIRROR_POST_OCCUPIED_LINK;
            }
        }
    }
    return DIR_MIRROR_OK;
}

static ColdCheckResult dir_mirror_error(DirMirrorStatus st, bool is_root, const char *path) {
    if (is_root) {
        if (st == DIR_MIRROR_EXT_CYCLE) {
            return cold_fail("root_dir_ext_cycle",
                             "FAT32 root extension cluster self-looped%s", "");
        }
        if (st == DIR_MIRROR_OCCUPIED_LINK) {
            return cold_fail("root_dir_fat2_occupied_link",
                             "FAT32 root tail linked into occupied cluster%s", "");
        }
        if (st == DIR_MIRROR_POST_OCCUPIED_LINK) {
            return cold_fail("dir_tail_post_occupied_link",
                             "FAT32 root tail linked into newly allocated cluster owned by another entry%s", "");
        }
        if (st == DIR_MIRROR_UNTRACED_EXT) {
            return cold_fail("root_dir_fat2_untraced_ext",
                             "FAT32 root tail diverged onto untraced cluster%s", "");
        }
        return cold_fail("root_dir_fat2_mismatch", "FAT2 disagrees with FAT1 on FAT32 root directory%s", "");
    }
    if (st == DIR_MIRROR_EXT_CYCLE) {
        return cold_fail("preexisting_dir_ext_cycle",
                         "directory extension cluster self-looped: %s", path);
    }
    if (st == DIR_MIRROR_OCCUPIED_LINK) {
        return cold_fail("preexisting_dir_fat2_occupied_link",
                         "directory tail linked into occupied pre-existing cluster: %s", path);
    }
    if (st == DIR_MIRROR_POST_OCCUPIED_LINK) {
        return cold_fail("dir_tail_post_occupied_link",
                         "directory tail linked into newly allocated cluster owned by another entry: %s", path);
    }
    if (st == DIR_MIRROR_UNTRACED_EXT) {
        return cold_fail("preexisting_dir_fat2_untraced_ext",
                         "directory tail diverged onto untraced cluster: %s", path);
    }
    return cold_fail("preexisting_dir_fat2_mismatch",
                     "FAT2 disagrees with FAT1 on pre-existing directory: %s", path);
}

/* Whole-table and whole-snapshot exact-shape verification for ColdAllowedDirAlias:
 * 1. shared_cluster MUST be EOC in BOTH FAT1 and FAT2 (no onward link, no self-loop).
 * 2. Across the ENTIRE FAT1 and FAT2 tables, ONLY owner_a.tail_cluster and owner_b.tail_cluster
 *    may point to shared_cluster.
 * 3. Across the ENTIRE directory tree (root + all entries), ONLY the two verified directory slots
 *    (owner_a and owner_b) may reference shared_cluster, and only as their final cluster after tail.
 */
static ColdCheckResult verify_allowed_alias_exact_shape(const SectorDisk *disk, const FatGeom *geom,
                                                        const ColdSnapshot *post, uint32_t max_clst,
                                                        ColdAllowedDirAlias *alias) {
    ColdCheckResult ok_res;
    memset(&ok_res, 0, sizeof(ok_res));
    ok_res.ok = true;

    uint32_t shared = alias->shared_cluster;
    if (shared < 2u || shared >= max_clst) {
        return cold_fail("alias_shared_cluster_invalid",
                         "allowed alias shared_cluster out of range%s", "");
    }

    uint32_t sf1 = fat_read_entry(disk, geom, 0, shared);
    if (!fat_is_eoc(geom, sf1)) {
        return cold_fail("alias_shared_cluster_not_eoc",
                         "FAT1[shared_cluster] is not end-of-chain%s", "");
    }
    if (geom->num_fats >= 2) {
        uint32_t sf2 = fat_read_entry(disk, geom, 1, shared);
        if (!fat_is_eoc(geom, sf2)) {
            return cold_fail("alias_shared_cluster_not_eoc",
                             "FAT2[shared_cluster] is not end-of-chain%s", "");
        }
    }
    alias->observed_eoc_both = true;

    /* Require BOTH tail links (owner_a.tail -> shared AND owner_b.tail -> shared) in EACH FAT copy,
     * so a split-FAT non-alias (e.g. FAT1[65]=EOC and FAT2[188]=EOC) can never pass as H3. */
    for (uint8_t fi = 0; fi < geom->num_fats; ++fi) {
        if (fat_read_entry(disk, geom, fi, alias->owner_a.tail_cluster) != shared
            || fat_read_entry(disk, geom, fi, alias->owner_b.tail_cluster) != shared) {
            return cold_fail("alias_missing_in_fat_copy",
                             "both allowed directory tail links must exist in every FAT copy%s", "");
        }
    }

    /* Scan the entire FAT1 & FAT2 tables: no cluster other than owner_a.tail or owner_b.tail
     * may point to shared_cluster. */
    for (uint32_t c = 2u; c < max_clst; ++c) {
        if (c == alias->owner_a.tail_cluster || c == alias->owner_b.tail_cluster) continue;
        if (fat_read_entry(disk, geom, 0, c) == shared) {
            return cold_fail("alias_unexpected_fat_referrer",
                             "unexpected FAT1 cluster points to shared alias cluster%s", "");
        }
        if (geom->num_fats >= 2 && fat_read_entry(disk, geom, 1, c) == shared) {
            return cold_fail("alias_unexpected_fat_referrer",
                             "unexpected FAT2 cluster points to shared alias cluster%s", "");
        }
    }

    /* Scan root_chain and EVERY entry in post: no entry other than exact owner_a or owner_b
     * may reach shared_cluster via start_cluster or chain[]. */
    for (uint32_t ci = 0; ci < post->root_chain_len; ++ci) {
        if (post->root_chain[ci] == shared) {
            return cold_fail("alias_unexpected_owner",
                             "FAT32 root chain owns shared alias cluster%s", "");
        }
    }
    for (uint32_t i = 0; i < post->count; ++i) {
        const ColdEntry *e = &post->entries[i];
        bool touches = (e->start_cluster == shared);
        uint32_t hit_count = 0;
        uint32_t hit_idx = 0;
        for (uint32_t ci = 0; ci < e->chain_len; ++ci) {
            if (e->chain[ci] == shared) {
                touches = true;
                hit_count++;
                hit_idx = ci;
            }
        }
        if (!touches) continue;
        bool is_a = entry_matches_allowed_owner(e, &alias->owner_a);
        bool is_b = entry_matches_allowed_owner(e, &alias->owner_b);
        if (!is_a && !is_b) {
            return cold_fail("alias_unexpected_owner",
                             "unapproved directory/file slot references shared alias cluster: %s",
                             e->full_path);
        }
        uint32_t expected_tail = is_a ? alias->owner_a.tail_cluster : alias->owner_b.tail_cluster;
        if (e->start_cluster == shared || hit_count != 1u || hit_idx + 1u != e->chain_len
            || hit_idx == 0u || e->chain[hit_idx - 1u] != expected_tail) {
            return cold_fail("alias_unexpected_chain_shape",
                             "allowed owner has unexpected chain shape around shared cluster: %s",
                             e->full_path);
        }
    }

    return ok_res;
}

/* Phase A (mandatory existing-book/file preservation): checks EVERY pre-existing regular file
 * in `seed` (existence, metadata, SFN/LFN, chain, FAT1==FAT2, bytes, and zero cross-links onto
 * pre-existing file clusters). Never short-circuited by directory mirror warnings. */
static ColdCheckResult verify_preexisting_files_on_snapshot(const SectorDisk *disk,
                                                            const ColdSnapshot *seed,
                                                            const ColdSnapshot *post,
                                                            const int32_t *seed_owner,
                                                            uint32_t max_clst,
                                                            bool allow_seed_internal_crosslinks) {
    ColdCheckResult ok_res;
    memset(&ok_res, 0, sizeof(ok_res));
    ok_res.ok = true;

    for (uint32_t i = 0; i < seed->count; ++i) {
        const ColdEntry *s = &seed->entries[i];
        if (s->is_dir) continue;
        const ColdEntry *p = find_entry_for_seed(post, s);
        if (!p) {
            return cold_fail("preexisting_entry_missing",
                             "pre-existing entry missing in raw image: %s", s->full_path);
        }
        if (p->is_dir != s->is_dir || p->attr != s->attr || p->start_cluster != s->start_cluster) {
            return cold_fail("preexisting_meta_changed",
                             "pre-existing entry metadata changed: %s", s->full_path);
        }
        if (p->sfn.lba != s->sfn.lba || p->sfn.offset != s->sfn.offset
            || memcmp(p->sfn.raw, s->sfn.raw, 32) != 0) {
            return cold_fail("preexisting_sfn_changed",
                             "pre-existing SFN directory entry modified: %s", s->full_path);
        }
        if (p->lfn_count != s->lfn_count) {
            return cold_fail("preexisting_lfn_changed",
                             "pre-existing LFN entry count changed: %s", s->full_path);
        }
        for (uint8_t li = 0; li < s->lfn_count; ++li) {
            if (p->lfn[li].lba != s->lfn[li].lba || p->lfn[li].offset != s->lfn[li].offset
                || memcmp(p->lfn[li].raw, s->lfn[li].raw, 32) != 0) {
                return cold_fail("preexisting_lfn_changed",
                                 "pre-existing LFN slot modified: %s", s->full_path);
            }
        }
        if (p->chain_error) {
            return cold_fail("preexisting_chain_corrupt",
                             "pre-existing file cluster chain corrupt/cyclic: %s", s->full_path);
        }
        if (p->file_size != s->file_size) {
            return cold_fail("preexisting_size_changed",
                             "pre-existing file size changed: %s", s->full_path);
        }
        if (p->chain_len != s->chain_len
            || (s->chain_len > 0 && memcmp(p->chain, s->chain, (size_t)s->chain_len * sizeof(uint32_t)) != 0)) {
            return cold_fail("preexisting_chain_changed",
                             "pre-existing file cluster chain changed: %s", s->full_path);
        }
        if (seed->geom.num_fats >= 2) {
            for (uint32_t ci = 0; ci < s->chain_len; ++ci) {
                uint32_t c = s->chain[ci];
                uint32_t f1 = fat_read_entry(disk, &seed->geom, 0, c);
                uint32_t f2 = fat_read_entry(disk, &seed->geom, 1, c);
                if (f1 != f2) {
                    return cold_fail("preexisting_fat2_mismatch",
                                     "FAT2 disagrees with FAT1 on pre-existing file: %s", s->full_path);
                }
            }
        }
        if (s->file_size > 0 && (!p->payload || !s->payload || memcmp(p->payload, s->payload, s->file_size) != 0)) {
            return cold_fail("preexisting_bytes_changed",
                             "pre-existing file bytes modified raw: %s", s->full_path);
        }
    }

    /* Check that NO entry in `post` cross-links onto any pre-existing regular file's cluster. */
    for (uint32_t pi = 0; pi < post->count; ++pi) {
        const ColdEntry *p = &post->entries[pi];
        bool p_is_in_seed = slot_exists_in_snapshot(seed, p);
        for (uint32_t ci = 0; ci < p->chain_len; ++ci) {
            uint32_t c = p->chain[ci];
            if (c < max_clst && seed_owner[c] >= 0) {
                const ColdEntry *owner = &seed->entries[seed_owner[c]];
                if (owner->is_dir) continue;
                if (!same_entry_slot(p, owner)) {
                    if (allow_seed_internal_crosslinks && p_is_in_seed) {
                        continue;
                    }
                    return cold_fail("cluster_crosslinked_with_preexisting",
                                     "entry cross-linked onto pre-existing file cluster: %s", p->full_path);
                }
            }
        }
    }

    return ok_res;
}

static int32_t *build_seed_owner_map(const ColdSnapshot *seed, uint32_t max_clst) {
    int32_t *seed_owner = (int32_t *)malloc((size_t)max_clst * sizeof(int32_t));
    if (!seed_owner) return NULL;
    for (uint32_t c = 0; c < max_clst; ++c) seed_owner[c] = -1;
    for (uint32_t ci = 0; ci < seed->root_chain_len; ++ci) {
        if (seed->root_chain[ci] < max_clst) seed_owner[seed->root_chain[ci]] = -2;
    }
    for (uint32_t i = 0; i < seed->count; ++i) {
        const ColdEntry *s = &seed->entries[i];
        for (uint32_t ci = 0; ci < s->chain_len; ++ci) {
            if (s->chain[ci] < max_clst) seed_owner[s->chain[ci]] = (int32_t)i;
        }
    }
    return seed_owner;
}

ColdCheckResult cold_verify_preexisting_files_only(const SectorDisk *disk, const ColdSnapshot *seed,
                                                   bool allow_seed_internal_crosslinks) {
    ColdSnapshot post;
    if (!cold_snapshot_capture(disk, &post)) {
        return cold_fail("raw_parse_failed", "failed to parse FAT boot/directory structure raw%s", "");
    }
    if (memcmp(post.geom.boot_sector, seed->geom.boot_sector, SECTOR_SIZE) != 0) {
        cold_snapshot_free(&post);
        return cold_fail("boot_sector_changed", "boot sector bytes changed after cut%s", "");
    }
    uint32_t max_clst = seed->geom.cluster_count + 2u;
    int32_t *seed_owner = build_seed_owner_map(seed, max_clst);
    if (!seed_owner) {
        cold_snapshot_free(&post);
        return cold_fail("oom", "out of memory in cold_verify_preexisting_files_only%s", "");
    }
    ColdCheckResult r = verify_preexisting_files_on_snapshot(disk, seed, &post, seed_owner, max_clst,
                                                             allow_seed_internal_crosslinks);
    free(seed_owner);
    cold_snapshot_free(&post);
    return r;
}

ColdCheckResult cold_verify_raw_with_alias(const SectorDisk *disk, const ColdSnapshot *seed,
                                           const DirGrowthTrace *trace,
                                           bool allow_seed_internal_crosslinks,
                                           ColdAllowedDirAlias *allowed_alias) {
    ColdCheckResult ok_res;
    memset(&ok_res, 0, sizeof(ok_res));
    ok_res.ok = true;
    if (allowed_alias) {
        allowed_alias->observed_a = false;
        allowed_alias->observed_b = false;
        allowed_alias->observed_eoc_both = false;
    }

    ColdSnapshot post;
    if (!cold_snapshot_capture(disk, &post)) {
        return cold_fail("raw_parse_failed", "failed to parse FAT boot/directory structure raw%s", "");
    }

    if (memcmp(post.geom.boot_sector, seed->geom.boot_sector, SECTOR_SIZE) != 0) {
        cold_snapshot_free(&post);
        return cold_fail("boot_sector_changed", "boot sector bytes changed after cut%s", "");
    }

    if (seed->geom.is_fat32 && seed->geom.fsinfo_lba != 0) {
        uint8_t fsi[SECTOR_SIZE];
        if (!sector_disk_read_raw(disk, seed->geom.fsinfo_lba, fsi)
            || rd32(fsi + 0) != 0x41615252u
            || rd32(fsi + 484) != 0x61417272u
            || rd32(fsi + 508) != 0xAA550000u) {
            cold_snapshot_free(&post);
            return cold_fail("fsinfo_signature_corrupt", "FAT32 FSInfo signatures corrupted%s", "");
        }
        uint32_t fsi_free = rd32(fsi + 488);
        uint32_t fsi_nxt = rd32(fsi + 492);
        if (fsi_free != 0xFFFFFFFFu && fsi_free > seed->geom.cluster_count) {
            cold_snapshot_free(&post);
            return cold_fail("fsinfo_free_count_invalid", "FAT32 FSInfo free count out of range%s", "");
        }
        if (fsi_nxt != 0xFFFFFFFFu && fsi_nxt >= seed->geom.cluster_count + 2u) {
            cold_snapshot_free(&post);
            return cold_fail("fsinfo_nxt_free_invalid", "FAT32 FSInfo next-free hint out of range%s", "");
        }
    }

    /* Pre-populate complete seed cluster ownership map BEFORE checking files and FAT1/FAT2 mirrors. */
    uint32_t max_clst = seed->geom.cluster_count + 2u;
    int32_t *seed_owner = build_seed_owner_map(seed, max_clst);
    if (!seed_owner) {
        cold_snapshot_free(&post);
        return cold_fail("oom", "out of memory in cold_verify_raw%s", "");
    }

    /* Phase A (mandatory): verify EVERY pre-existing regular file BEFORE any directory mirror check,
     * so a directory alias or mirror conflict can NEVER mask pre-existing book/file damage. */
    ColdCheckResult files_res = verify_preexisting_files_on_snapshot(disk, seed, &post, seed_owner, max_clst,
                                                                     allow_seed_internal_crosslinks);
    if (!files_res.ok) {
        free(seed_owner);
        cold_snapshot_free(&post);
        return files_res;
    }

    /* Phase B: verify FAT32 root directory cluster chain prefix and FAT1/FAT2 mirror. */
    if (seed->geom.is_fat32 && seed->root_chain_len > 0) {
        if (post.root_chain_error) {
            free(seed_owner);
            cold_snapshot_free(&post);
            return cold_fail("root_dir_chain_corrupt", "FAT32 root directory cluster chain corrupt/cyclic%s", "");
        }
        if (post.root_chain_len < seed->root_chain_len
            || memcmp(post.root_chain, seed->root_chain, (size_t)seed->root_chain_len * sizeof(uint32_t)) != 0) {
            free(seed_owner);
            cold_snapshot_free(&post);
            return cold_fail("root_dir_chain_changed", "FAT32 root directory cluster chain altered%s", "");
        }
        DirMirrorStatus mst = verify_dir_chain_mirror(disk, &seed->geom,
                                                      seed->root_chain, seed->root_chain_len,
                                                      post.root_chain, post.root_chain_len,
                                                      seed_owner, max_clst, &post, NULL, true, trace,
                                                      allowed_alias);
        if (mst != DIR_MIRROR_OK) {
            free(seed_owner);
            cold_snapshot_free(&post);
            return dir_mirror_error(mst, true, "0:/");
        }
    }

    /* Verify every pre-existing directory entry, chain prefix, and FAT1/FAT2 mirror. */
    for (uint32_t i = 0; i < seed->count; ++i) {
        const ColdEntry *s = &seed->entries[i];
        if (!s->is_dir) continue;
        const ColdEntry *p = find_entry_for_seed(&post, s);
        if (!p) {
            ColdCheckResult r = cold_fail("preexisting_entry_missing",
                                          "pre-existing directory missing in raw image: %s", s->full_path);
            free(seed_owner);
            cold_snapshot_free(&post);
            return r;
        }
        if (p->is_dir != s->is_dir || p->attr != s->attr || p->start_cluster != s->start_cluster) {
            ColdCheckResult r = cold_fail("preexisting_meta_changed",
                                          "pre-existing directory metadata changed: %s", s->full_path);
            free(seed_owner);
            cold_snapshot_free(&post);
            return r;
        }
        if (p->sfn.lba != s->sfn.lba || p->sfn.offset != s->sfn.offset
            || memcmp(p->sfn.raw, s->sfn.raw, 32) != 0) {
            ColdCheckResult r = cold_fail("preexisting_sfn_changed",
                                          "pre-existing directory SFN modified: %s", s->full_path);
            free(seed_owner);
            cold_snapshot_free(&post);
            return r;
        }
        if (p->lfn_count != s->lfn_count) {
            ColdCheckResult r = cold_fail("preexisting_lfn_changed",
                                          "pre-existing directory LFN count changed: %s", s->full_path);
            free(seed_owner);
            cold_snapshot_free(&post);
            return r;
        }
        for (uint8_t li = 0; li < s->lfn_count; ++li) {
            if (p->lfn[li].lba != s->lfn[li].lba || p->lfn[li].offset != s->lfn[li].offset
                || memcmp(p->lfn[li].raw, s->lfn[li].raw, 32) != 0) {
                ColdCheckResult r = cold_fail("preexisting_lfn_changed",
                                              "pre-existing directory LFN slot modified: %s", s->full_path);
                free(seed_owner);
                cold_snapshot_free(&post);
                return r;
            }
        }
        if (p->chain_error) {
            ColdCheckResult r = cold_fail("preexisting_dir_chain_corrupt",
                                          "pre-existing directory cluster chain corrupt/cyclic: %s", s->full_path);
            free(seed_owner);
            cold_snapshot_free(&post);
            return r;
        }
        if (p->chain_len < s->chain_len
            || (s->chain_len > 0 && memcmp(p->chain, s->chain, (size_t)s->chain_len * sizeof(uint32_t)) != 0)) {
            ColdCheckResult r = cold_fail("preexisting_dir_chain_changed",
                                          "pre-existing directory cluster chain truncated/altered: %s", s->full_path);
            free(seed_owner);
            cold_snapshot_free(&post);
            return r;
        }
        DirMirrorStatus mst = verify_dir_chain_mirror(disk, &seed->geom,
                                                      s->chain, s->chain_len,
                                                      p->chain, p->chain_len,
                                                      seed_owner, max_clst, &post, p, false, trace,
                                                      allowed_alias);
        if (mst != DIR_MIRROR_OK) {
            ColdCheckResult r = dir_mirror_error(mst, false, s->full_path);
            free(seed_owner);
            cold_snapshot_free(&post);
            return r;
        }
    }

    /* Verify NO newly created entry in `post` shares any cluster belonging to FAT32 root or a pre-existing dir. */
    for (uint32_t pi = 0; pi < post.count; ++pi) {
        const ColdEntry *p = &post.entries[pi];
        bool p_is_in_seed = slot_exists_in_snapshot(seed, p);
        for (uint32_t ci = 0; ci < p->chain_len; ++ci) {
            uint32_t c = p->chain[ci];
            if (c < max_clst && seed_owner[c] != -1) {
                if (seed_owner[c] == -2) {
                    ColdCheckResult r = cold_fail("cluster_crosslinked_with_root",
                                                  "entry cross-linked onto FAT32 root cluster: %s", p->full_path);
                    free(seed_owner);
                    cold_snapshot_free(&post);
                    return r;
                }
                const ColdEntry *owner = &seed->entries[seed_owner[c]];
                if (!same_entry_slot(p, owner)) {
                    if (allow_seed_internal_crosslinks && p_is_in_seed) {
                        continue;
                    }
                    ColdCheckResult r = cold_fail("cluster_crosslinked_with_preexisting",
                                                  "entry cross-linked onto pre-existing cluster: %s", p->full_path);
                    free(seed_owner);
                    cold_snapshot_free(&post);
                    return r;
                }
            }
        }
    }

    if (allowed_alias) {
        ColdCheckResult exact_res = verify_allowed_alias_exact_shape(
            disk, &seed->geom, &post, max_clst, allowed_alias);
        if (!exact_res.ok) {
            free(seed_owner);
            cold_snapshot_free(&post);
            return exact_res;
        }
    }

    if (post.dir_cycle_detected) {
        bool allowed_revisit = (allowed_alias != NULL)
                            && !post.dir_depth_exceeded
                            && (post.dir_revisit_count == 1u)
                            && (post.last_revisit_cluster == allowed_alias->shared_cluster);
        if (!allowed_revisit) {
            free(seed_owner);
            cold_snapshot_free(&post);
            return cold_fail("raw_dir_cycle", "directory cycle or depth limit exceeded in raw image%s", "");
        }
    }
    if (post.entry_cap_exceeded) {
        free(seed_owner);
        cold_snapshot_free(&post);
        return cold_fail("raw_entry_cap_exceeded", "directory entry count exceeded snapshot cap%s", "");
    }
    if (post.chain_work_cap_exceeded) {
        free(seed_owner);
        cold_snapshot_free(&post);
        return cold_fail("raw_chain_work_cap_exceeded", "total FAT chain walk work exceeded snapshot cap%s", "");
    }
    if (allowed_alias && (!allowed_alias->observed_a || !allowed_alias->observed_b
                          || !allowed_alias->observed_eoc_both)) {
        free(seed_owner);
        cold_snapshot_free(&post);
        return cold_fail("h3_known_open_stopped_reproducing",
                         "expected allowed directory alias edge did not reproduce on both owners%s", "");
    }

    free(seed_owner);
    cold_snapshot_free(&post);
    return ok_res;
}

ColdCheckResult cold_verify_raw_ex(const SectorDisk *disk, const ColdSnapshot *seed,
                                   const DirGrowthTrace *trace,
                                   bool allow_seed_internal_crosslinks) {
    return cold_verify_raw_with_alias(disk, seed, trace, allow_seed_internal_crosslinks, NULL);
}

ColdCheckResult cold_verify_raw(const SectorDisk *disk, const ColdSnapshot *seed,
                                const DirGrowthTrace *trace) {
    return cold_verify_raw_with_alias(disk, seed, trace, false, NULL);
}

static ColdCheckResult cold_verify_mounted_and_next_alloc_impl(SectorDisk *disk, const ColdSnapshot *seed,
                                                               const DirGrowthTrace *trace,
                                                               bool allow_seed_internal_crosslinks,
                                                               ColdAllowedDirAlias *allowed_alias,
                                                               DirGrowthTrace *out_combined_trace,
                                                               WriteLog *out_probe_log) {
    ColdCheckResult ok_res;
    memset(&ok_res, 0, sizeof(ok_res));
    ok_res.ok = true;

    sector_disk_reset_faults(disk);
    sector_disk_bind_active(disk);

    FATFS fs;
    memset(&fs, 0, sizeof(fs));
    FRESULT fr = f_mount(&fs, "0:", 1);
    if (fr != FR_OK) {
        f_mount(NULL, "0:", 0);
        return cold_fail("mount_failed", "f_mount failed on post-cut image%s", "");
    }

    uint8_t buf[2048];
    for (uint32_t i = 0; i < seed->count; ++i) {
        const ColdEntry *s = &seed->entries[i];
        if (s->is_dir) continue;
        FILINFO fno;
        fr = f_stat(s->full_path, &fno);
        if (fr != FR_OK) {
            f_mount(NULL, "0:", 0);
            return cold_fail("mounted_stat_failed", "f_stat failed on pre-existing file: %s", s->full_path);
        }
        if ((uint32_t)fno.fsize != s->file_size) {
            f_mount(NULL, "0:", 0);
            return cold_fail("mounted_size_mismatch", "f_stat size mismatch on pre-existing file: %s", s->full_path);
        }
        FIL fil;
        fr = f_open(&fil, s->full_path, FA_READ);
        if (fr != FR_OK) {
            f_mount(NULL, "0:", 0);
            return cold_fail("mounted_open_failed", "f_open failed on pre-existing file: %s", s->full_path);
        }
        uint32_t off = 0;
        while (off < s->file_size) {
            UINT want = (s->file_size - off) < sizeof(buf) ? (UINT)(s->file_size - off) : (UINT)sizeof(buf);
            UINT got = 0;
            fr = f_read(&fil, buf, want, &got);
            if (fr != FR_OK || got != want) {
                f_close(&fil);
                f_mount(NULL, "0:", 0);
                return cold_fail("mounted_read_failed", "f_read failed on pre-existing file: %s", s->full_path);
            }
            if (!s->payload || memcmp(buf, s->payload + off, got) != 0) {
                f_close(&fil);
                f_mount(NULL, "0:", 0);
                return cold_fail("mounted_bytes_mismatch", "mounted read bytes differed: %s", s->full_path);
            }
            off += got;
        }
        f_close(&fil);
    }

    /* Record any legitimate directory growth performed while creating __next_alloc_probe.bin. */
    WriteLog local_probe_log;
    WriteLog *active_probe_log = out_probe_log ? out_probe_log : &local_probe_log;
    if (out_probe_log) write_log_reset(out_probe_log);
    else write_log_init(&local_probe_log);
    WriteLog *saved_log = disk->log;
    disk->log = active_probe_log;

    FILINFO dir_info;
    const char *probe_path = (f_stat("0:/Newt/Books", &dir_info) == FR_OK && (dir_info.fattrib & AM_DIR))
                           ? "0:/Newt/Books/__next_alloc_probe.bin"
                           : "0:/__next_alloc_probe.bin";
    uint32_t probe_size = (uint32_t)seed->geom.sectors_per_cluster * SECTOR_SIZE * 4u;
    if (probe_size < 4096u) probe_size = 4096u;
    uint8_t *probe_data = (uint8_t *)malloc(probe_size);
    if (!probe_data) {
        disk->log = saved_log;
        if (!out_probe_log) write_log_free(&local_probe_log);
        f_mount(NULL, "0:", 0);
        return cold_fail("oom", "out of memory allocating probe buffer%s", "");
    }
    for (uint32_t i = 0; i < probe_size; ++i) {
        probe_data[i] = (uint8_t)((i * 37u + 0xA5u) & 0xFFu);
    }

    FIL pf;
    fr = f_open(&pf, probe_path, FA_CREATE_NEW | FA_WRITE);
    if (fr != FR_OK) {
        disk->log = saved_log;
        if (!out_probe_log) write_log_free(&local_probe_log);
        free(probe_data);
        f_mount(NULL, "0:", 0);
        return cold_fail("next_alloc_open_failed", "failed to create next-alloc probe: %s", probe_path);
    }
    UINT bw = 0;
    fr = f_write(&pf, probe_data, probe_size, &bw);
    FRESULT fr_sync = (fr == FR_OK) ? f_sync(&pf) : fr;
    FRESULT fr_close = f_close(&pf);
    disk->log = saved_log;
    if (fr != FR_OK || bw != probe_size || fr_sync != FR_OK || fr_close != FR_OK) {
        if (!out_probe_log) write_log_free(&local_probe_log);
        free(probe_data);
        f_mount(NULL, "0:", 0);
        return cold_fail("next_alloc_write_failed", "failed to write/sync next-alloc probe: %s", probe_path);
    }

    fr = f_open(&pf, probe_path, FA_READ);
    if (fr != FR_OK) {
        if (!out_probe_log) write_log_free(&local_probe_log);
        free(probe_data);
        f_mount(NULL, "0:", 0);
        return cold_fail("next_alloc_readback_failed", "failed to open probe for readback: %s", probe_path);
    }
    uint32_t off = 0;
    while (off < probe_size) {
        UINT want = (probe_size - off) < sizeof(buf) ? (UINT)(probe_size - off) : (UINT)sizeof(buf);
        UINT got = 0;
        fr = f_read(&pf, buf, want, &got);
        if (fr != FR_OK || got != want || memcmp(buf, probe_data + off, got) != 0) {
            f_close(&pf);
            if (!out_probe_log) write_log_free(&local_probe_log);
            free(probe_data);
            f_mount(NULL, "0:", 0);
            return cold_fail("next_alloc_readback_mismatch", "probe readback mismatch: %s", probe_path);
        }
        off += got;
    }
    f_close(&pf);
    f_mount(NULL, "0:", 0);
    free(probe_data);

    /* Combine caller's trace with any growth from creating the probe file itself. */
    DirGrowthTrace combined;
    memset(&combined, 0, sizeof(combined));
    if (trace) combined = *trace;
    DirGrowthTrace probe_growth;
    cold_extract_dir_growth_trace(seed, active_probe_log, &probe_growth);
    for (uint32_t i = 0; i < probe_growth.count; ++i) {
        add_growth_edge(&combined, probe_growth.edges[i].tail_cluster, probe_growth.edges[i].ext_cluster);
    }
    if (!out_probe_log) write_log_free(&local_probe_log);
    if (out_combined_trace) *out_combined_trace = combined;

    if (allowed_alias) {
        /* Confirm the unexempted check STILL rejects the known-open H3 alias. */
        ColdCheckResult strict = cold_verify_raw_ex(disk, seed, &combined, allow_seed_internal_crosslinks);
        if (strict.ok || strcmp(strict.code, "dir_tail_post_occupied_link") != 0) {
            return cold_fail("h3_known_open_stopped_reproducing",
                             "known-open directory alias stopped failing strict check: %s",
                             strict.ok ? "passed" : strict.code);
        }
        /* Now verify ONLY the exact allowed alias edge exists and EVERY other directory is clean. */
        return cold_verify_raw_with_alias(disk, seed, &combined, allow_seed_internal_crosslinks, allowed_alias);
    }

    return cold_verify_raw_ex(disk, seed, &combined, allow_seed_internal_crosslinks);
}

ColdCheckResult cold_verify_mounted_and_next_alloc_with_alias(SectorDisk *disk, const ColdSnapshot *seed,
                                                              const DirGrowthTrace *trace,
                                                              bool allow_seed_internal_crosslinks,
                                                              ColdAllowedDirAlias *allowed_alias,
                                                              DirGrowthTrace *out_combined_trace) {
    return cold_verify_mounted_and_next_alloc_impl(disk, seed, trace,
                                                   allow_seed_internal_crosslinks,
                                                   allowed_alias, out_combined_trace, NULL);
}

ColdCheckResult cold_verify_mounted_and_next_alloc_logged(SectorDisk *disk, const ColdSnapshot *seed,
                                                          const DirGrowthTrace *trace,
                                                          WriteLog *out_probe_log) {
    return cold_verify_mounted_and_next_alloc_impl(disk, seed, trace, false, NULL, NULL, out_probe_log);
}

ColdCheckResult cold_verify_mounted_and_next_alloc_ex(SectorDisk *disk, const ColdSnapshot *seed,
                                                      const DirGrowthTrace *trace,
                                                      bool allow_seed_internal_crosslinks) {
    return cold_verify_mounted_and_next_alloc_with_alias(disk, seed, trace,
                                                         allow_seed_internal_crosslinks, NULL, NULL);
}

ColdCheckResult cold_verify_mounted_and_next_alloc(SectorDisk *disk, const ColdSnapshot *seed,
                                                   const DirGrowthTrace *trace) {
    return cold_verify_mounted_and_next_alloc_ex(disk, seed, trace, false);
}

ColdCheckResult cold_verify_all_ex(SectorDisk *disk, const ColdSnapshot *seed,
                                   const DirGrowthTrace *trace,
                                   bool allow_seed_internal_crosslinks) {
    ColdCheckResult r = cold_verify_raw_ex(disk, seed, trace, allow_seed_internal_crosslinks);
    if (!r.ok) return r;
    return cold_verify_mounted_and_next_alloc_ex(disk, seed, trace, allow_seed_internal_crosslinks);
}

ColdCheckResult cold_verify_all(SectorDisk *disk, const ColdSnapshot *seed,
                                const DirGrowthTrace *trace) {
    return cold_verify_all_ex(disk, seed, trace, false);
}

ColdCheckResult cold_verify_transfer_added(const SectorDisk *disk,
                                           const char *dest_path,
                                           const uint8_t *expected_payload,
                                           uint32_t expected_len,
                                           const char *nxs_path) {
    ColdCheckResult ok_res;
    memset(&ok_res, 0, sizeof(ok_res));
    ok_res.ok = true;

    ColdSnapshot snap;
    if (!cold_snapshot_capture(disk, &snap)) {
        return cold_fail("added_raw_parse_failed", "could not parse raw image after Added%s", "");
    }
    const ColdEntry *dest = find_entry_ci(&snap, dest_path);
    if (!dest || dest->is_dir) {
        cold_snapshot_free(&snap);
        return cold_fail("added_dest_missing", "reported Added but destination missing raw: %s", dest_path);
    }
    if (dest->chain_error || dest->file_size != expected_len
        || (expected_len > 0 && (!dest->payload || memcmp(dest->payload, expected_payload, expected_len) != 0))) {
        cold_snapshot_free(&snap);
        return cold_fail("added_dest_payload_mismatch",
                         "reported Added but raw destination payload/size/chain wrong: %s", dest_path);
    }
    if (nxs_path && nxs_path[0] != '\0' && find_entry_ci(&snap, nxs_path) != NULL) {
        cold_snapshot_free(&snap);
        return cold_fail("added_stage_still_present",
                         "reported Added but stage file still present raw: %s", nxs_path);
    }
    cold_snapshot_free(&snap);
    return ok_res;
}
