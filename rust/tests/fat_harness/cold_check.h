/* Raw FAT16/FAT32 cold-image parser, pre-mount comparator (including strict
 * FAT1/FAT2 mirror checks for files, subdirectories, and FAT32 root with
 * write-trace-verified growth and occupied-chain rejection, plus FSInfo checks),
 * mounted byte-for-byte verifier, and next-allocation non-reuse verifier.
 */
#ifndef NEWT_FAT_HARNESS_COLD_CHECK_H
#define NEWT_FAT_HARNESS_COLD_CHECK_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include "sector_disk.h"

#define COLD_PATH_MAX 300
#define COLD_MAX_LFN_SLOTS 20
#define COLD_MAX_DIR_GROWTH_EDGES 64
#define COLD_MAX_DIR_DEPTH 16
#define COLD_MAX_SNAP_ENTRIES 4096u

typedef struct {
    uint32_t part_lba;
    uint16_t bytes_per_sector;
    uint8_t  sectors_per_cluster;
    uint16_t reserved_sectors;
    uint8_t  num_fats;
    uint16_t root_entry_count;
    uint32_t total_sectors;
    uint32_t fat_size;
    uint32_t fat_start_lba;
    uint32_t root_dir_start_lba;
    uint32_t root_dir_sectors;
    uint32_t data_start_lba;
    uint32_t cluster_count;
    uint32_t root_cluster;
    uint32_t fsinfo_lba;
    bool     is_fat32;
    uint8_t  boot_sector[SECTOR_SIZE];
} FatGeom;

typedef struct {
    uint32_t lba;
    uint16_t offset;
    uint8_t  raw[32];
} RawDirSlot;

typedef struct {
    uint32_t  start_cluster;
    uint32_t *clusters;
    uint32_t  len;
    bool      err;
} ColdChain;

typedef struct {
    char            full_path[COLD_PATH_MAX];
    char            parent_path[COLD_PATH_MAX];
    uint32_t        parent_cluster; /* 0 for FAT16 fixed root; cluster number for FAT32 root or subdir */
    bool            is_dir;
    uint8_t         attr;
    uint32_t        start_cluster;
    uint32_t        file_size;
    RawDirSlot      sfn;
    uint8_t         lfn_count;
    RawDirSlot      lfn[COLD_MAX_LFN_SLOTS];
    const uint32_t *chain; /* borrowed from snap->chain_pool; NULL for zero-length entries */
    uint32_t        chain_len;
    uint8_t        *payload; /* file_size bytes for regular files; NULL for dirs */
    bool            chain_error;
} ColdEntry;

typedef struct {
    FatGeom    geom;
    ColdEntry *entries;
    uint32_t   count;
    uint32_t   capacity;
    ColdChain *chain_pool;
    uint32_t   chain_pool_count;
    uint32_t   chain_pool_cap;
    uint8_t   *dir_cluster_bitmap;
    uint32_t   bitmap_bytes;
    uint32_t  *root_chain;
    uint32_t   root_chain_len;
    bool       root_chain_error;
    uint64_t   total_payload_bytes;
    uint64_t   total_chain_steps;
    bool       dir_cycle_detected;
    bool       dir_depth_exceeded;
    uint32_t   dir_revisit_count;
    uint32_t   last_revisit_cluster;
    bool       entry_cap_exceeded;
    bool       chain_work_cap_exceeded;
} ColdSnapshot;

/* Exact known-open directory tail alias exemption (single exact-shape description for
 * H3 at dir_boundary_frag_fat32 w=0 K=256):
 * - Identifies both allowed owners by verified on-disk directory slot (sfn_lba, sfn_offset),
 *   directory attributes (is_dir && AM_DIR), parent identity (parent_path, parent_cluster),
 *   start_cluster, full_path, and tail_cluster — NEVER by path name alone.
 * - Requires shared_cluster to be EOC in BOTH FAT1 and FAT2, with zero other referrers in
 *   the entire FAT1/FAT2 tables and zero other owners in the entire snapshot.
 */
typedef struct {
    const char *full_path;
    const char *parent_path;
    uint32_t    parent_cluster;
    uint32_t    sfn_lba;
    uint16_t    sfn_offset;
    uint32_t    start_cluster;
    uint32_t    tail_cluster;
} ColdAllowedDirOwner;

typedef struct {
    ColdAllowedDirOwner owner_a;
    ColdAllowedDirOwner owner_b;
    uint32_t            shared_cluster;
    bool                observed_a;
    bool                observed_b;
    bool                observed_eoc_both;
} ColdAllowedDirAlias;

/* Exact directory tail-cluster extensions recorded from a run's write trace.
 * Only (tail_cluster -> ext_cluster) edges present here (and pointing to a non-occupied
 * cluster) are accepted as legitimate mid-mirror directory-growth divergence.
 */
typedef struct {
    uint32_t tail_cluster;
    uint32_t ext_cluster;
} DirGrowthEdge;

typedef struct {
    DirGrowthEdge edges[COLD_MAX_DIR_GROWTH_EDGES];
    uint32_t      count;
} DirGrowthTrace;

typedef struct {
    bool ok;
    char code[64];
    char reason[320];
} ColdCheckResult;

bool fat_parse_geom(const SectorDisk *disk, FatGeom *out);
uint32_t fat_read_entry(const SectorDisk *disk, const FatGeom *geom, uint8_t fat_idx, uint32_t cluster);
bool fat_is_eoc(const FatGeom *geom, uint32_t val);
uint32_t fat_cluster_to_lba(const FatGeom *geom, uint32_t cluster);
bool cold_payload_within_data_area(const FatGeom *geom, uint32_t file_size);

bool cold_snapshot_capture(const SectorDisk *disk, ColdSnapshot *snap);
void cold_snapshot_free(ColdSnapshot *snap);

/* Independent mandatory check: verifies EVERY pre-existing regular file in `seed`
 * (existence, metadata, SFN/LFN, chain, FAT1==FAT2, bytes, and zero cross-links onto
 * pre-existing file clusters), never short-circuited by directory mirror warnings. */
ColdCheckResult cold_verify_preexisting_files_only(const SectorDisk *disk, const ColdSnapshot *seed,
                                                   bool allow_seed_internal_crosslinks);

/* Extract all directory tail->extension FAT edges written in `log` relative to `seed`. */
void cold_extract_dir_growth_trace(const ColdSnapshot *seed, const WriteLog *log, DirGrowthTrace *out);

/* Pure read-only raw lookup on SectorDisk (never touches FatFs or disk_read counters). */
bool cold_raw_path_exists(const SectorDisk *disk, const char *path);

typedef struct {
    const ColdSnapshot *before;
    const ColdSnapshot *after;
} MetaClassifierCtx;
SectorClass cold_classify_sector(uint32_t lba, void *ctx);

/* Phase 1 (cold, pre-mount): verify boot sector, FSInfo, FAT32 root + subdir chains & mirrors
 * (with `trace` bounding permitted mid-mirror directory extensions and rejecting occupied links),
 * pre-existing files (SFN/LFN/chains/FAT1==FAT2/bytes), and zero cross-links onto pre-existing
 * chains (with optional `allowed_shared_path` for pre-existing cross-linked v4 seeds).
 */
ColdCheckResult cold_verify_raw_with_alias(const SectorDisk *disk, const ColdSnapshot *seed,
                                           const DirGrowthTrace *trace,
                                           bool allow_seed_internal_crosslinks,
                                           ColdAllowedDirAlias *allowed_alias);
ColdCheckResult cold_verify_raw_ex(const SectorDisk *disk, const ColdSnapshot *seed,
                                   const DirGrowthTrace *trace,
                                   bool allow_seed_internal_crosslinks);
ColdCheckResult cold_verify_raw(const SectorDisk *disk, const ColdSnapshot *seed,
                                const DirGrowthTrace *trace);

/* Phase 2 & 3 (mount + readback + next allocation + re-verify raw). */
ColdCheckResult cold_verify_mounted_and_next_alloc_with_alias(SectorDisk *disk, const ColdSnapshot *seed,
                                                              const DirGrowthTrace *trace,
                                                              bool allow_seed_internal_crosslinks,
                                                              ColdAllowedDirAlias *allowed_alias,
                                                              DirGrowthTrace *out_combined_trace);
ColdCheckResult cold_verify_mounted_and_next_alloc_logged(SectorDisk *disk, const ColdSnapshot *seed,
                                                          const DirGrowthTrace *trace,
                                                          WriteLog *out_probe_log);
ColdCheckResult cold_verify_mounted_and_next_alloc_ex(SectorDisk *disk, const ColdSnapshot *seed,
                                                      const DirGrowthTrace *trace,
                                                      bool allow_seed_internal_crosslinks);
ColdCheckResult cold_verify_mounted_and_next_alloc(SectorDisk *disk, const ColdSnapshot *seed,
                                                   const DirGrowthTrace *trace);

/* Full 3-phase check: raw cold -> mount readback -> next-alloc non-reuse. */
ColdCheckResult cold_verify_all_ex(SectorDisk *disk, const ColdSnapshot *seed,
                                   const DirGrowthTrace *trace,
                                   bool allow_seed_internal_crosslinks);
ColdCheckResult cold_verify_all(SectorDisk *disk, const ColdSnapshot *seed,
                                const DirGrowthTrace *trace);

/* Independent raw verification of a transfer that reported Added:
 * verifies destination exists with exact payload and stage was moved out.
 */
ColdCheckResult cold_verify_transfer_added(const SectorDisk *disk,
                                           const char *dest_path,
                                           const uint8_t *expected_payload,
                                           uint32_t expected_len,
                                           const char *nxs_path);

#endif /* NEWT_FAT_HARNESS_COLD_CHECK_H */
