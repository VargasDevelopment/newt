/* Programmatic FAT16/FAT32 seed image builders (generated via FatFs plus
 * targeted raw edits; no checked-in disk binaries).
 */
#ifndef NEWT_FAT_HARNESS_SEEDS_H
#define NEWT_FAT_HARNESS_SEEDS_H

#include <stdbool.h>
#include <stdint.h>
#include "sector_disk.h"
#include "cold_check.h"

typedef enum {
    SEED_EMPTY_FAT32 = 0,
    SEED_EMPTY_FAT16,
    SEED_DIR_BOUNDARY_FRAG_FAT32,
    SEED_DIR_BOUNDARY_FRAG_FAT16,
    SEED_LFN_BOUNDARIES_FAT32,
    SEED_FSINFO_MISMATCH_FAT32,
    SEED_V4_LOST_MARKER_CUT33_FAT16,
    SEED_V4_STALE_TAG_READER_FILE_FAT32,
    SEED_COUNT
} SeedKind;

typedef struct {
    SeedKind     kind;
    const char  *name;
    const char  *description;
    SectorImage  image;
    ColdSnapshot snapshot;
    char         existing_book_path[COLD_PATH_MAX];
    char         foreign_incoming_path[COLD_PATH_MAX];
    bool         has_seed_internal_crosslink;
} SeedBundle;

const char *seed_kind_name(SeedKind kind);
bool seed_build(SeedKind kind, SeedBundle *out);
void seed_free(SeedBundle *bundle);

#endif /* NEWT_FAT_HARNESS_SEEDS_H */
