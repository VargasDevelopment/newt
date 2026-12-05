/* Reference v5 Add Books transfer over FatFs (and optional VFS F13 adapter):
 * no automatic delete in Phase 1 (W0, W3, .NXO, .NXM, W6 retired).
 *
 * Sequence per book:
 *   X2 cap check (count NEWTxxxx.NXS in /Newt/Incoming/; >= 2 refuses; listing error pauses X2c)
 *   -> Compare before staging (taken destination matching incoming bytes => Already on your Newt, nothing written)
 *   -> W1 ensure /Newt, /Newt/Books, /Newt/Incoming exist
 *   -> W2 stage NEWTxxxx.NXS (create-new with stem retry up to 8, write, sync, close, staged read-back)
 *   -> W5 rename into /Newt/Books/<name> (refuses taken destination)
 *   -> Destination read-back ("Added" requires successful W5 + matching whole-file read-back)
 */
#ifndef NEWT_FAT_HARNESS_REF_TRANSFER_H
#define NEWT_FAT_HARNESS_REF_TRANSFER_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include "fatfs_ops.h"

#define REF_MAX_STEM_ATTEMPTS 8u

typedef enum {
    MUT_NONE = 0,
    MUT_UNLINK_ANYTHING,           /* calls fh_unlink on a leftover/incoming file (forbidden in v5) */
    MUT_SKIP_COMPARE_ON_DUPLICATE, /* skips compare-before-stage and writes stage even when dest matches */
    MUT_SKIP_COMPARE_MEMCMP,       /* skips byte comparison in compare_file_bytes (checks length only) */
    MUT_CREATE_NOT_CREATE_NEW,     /* opens stage with FA_CREATE_ALWAYS instead of FA_CREATE_NEW */
    MUT_RENAME_OVERWRITES_DEST,    /* skips compare and overwrites existing destination via rename */
    MUT_IGNORE_FAILED_SYNC,        /* ignores f_sync error on staged file and proceeds to W5 */
    MUT_ACCEPT_SHORT_WRITE,        /* accepts bw < btw or positive short write on error (FatFs level) */
    MUT_VFS_ACCEPT_POSITIVE_SHORT, /* naive VFS writer checking only ret < 0 (breaks on F13) */
    MUT_SKIP_STAGED_READBACK,      /* skips pre-W5 staged read-back and proceeds directly to W5 */
    MUT_IGNORE_STAGED_MISMATCH,    /* checks stage_cmp < 0 instead of stage_cmp != 1 (ignores mismatch) */
    MUT_ADDED_WITHOUT_READBACK,    /* reports Added right after W5 without destination read-back */
    MUT_ADDED_AFTER_FAILED_W5,     /* reports Added even when W5 rename failed */
    MUT_IGNORE_INCOMING_CAP,       /* ignores >= 2 NEWTxxxx.NXS cap and proceeds to stage */
    MUT_IGNORE_LISTING_ERROR,      /* ignores X2 listing error instead of pausing (X2c) */
    MUT_CONTINUE_AFTER_ERROR,      /* ignores card error latch and continues issuing calls */
    MUT_IGNORE_DISK_STICKY_ERROR,  /* ignores diskio sticky write/sync error flag (e.g. FAT2 RES_ERROR) */
    MUT_COUNT
} RefMutation;

typedef struct {
    const char *const *stems;       /* candidate 8-char stems e.g. {"NEWT0001", "NEWT0002", ...} */
    uint32_t           stem_count;
    const char        *dest_path;
    const uint8_t     *payload;
    uint32_t           payload_len;
    RefMutation        mutation;
    bool               use_vfs_adapter;
    bool               skip_compare_for_w5_race; /* test helper: simulates destination appearing between compare and W5 */
} RefTransferSpec;

const char *ref_mutation_name(RefMutation mut);

/* Count visible NEWTxxxx.NXS files in /Newt/Incoming/ (missing folder => 0, not created).
 * Returns false on listing/stat error (caller must pause X2c). */
bool ref_x2_count_incoming(uint32_t *out_count);

/* Run one v5 book transfer. */
FHTransferOutcome ref_transfer_run(const RefTransferSpec *spec);

#endif /* NEWT_FAT_HARNESS_REF_TRANSFER_H */
