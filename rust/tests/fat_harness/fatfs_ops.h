/* FatFs operation wrapper & v5 auditor (no automatic delete in Phase 1).
 * Logs every FatFs call with paths, injects call-level errors and positive short writes,
 * observes on-disk state side-effect-free via raw SectorDisk reads, and audits the log
 * and independent raw disk outcome against the v5 safety rules.
 */
#ifndef NEWT_FAT_HARNESS_FATFS_OPS_H
#define NEWT_FAT_HARNESS_FATFS_OPS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include "ff.h"
#include "sector_disk.h"

#define FH_PATH_MAX 300
#define FH_INCOMING_CAP 2u

typedef enum {
    FH_OP_OPEN = 0,
    FH_OP_READ,
    FH_OP_WRITE,
    FH_OP_SYNC,
    FH_OP_CLOSE,
    FH_OP_RENAME,
    FH_OP_UNLINK,
    FH_OP_STAT,
    FH_OP_MKDIR,
    FH_OP_OPENDIR,
    FH_OP_READDIR,
    FH_OP_CLOSEDIR,
    FH_OP_COUNT
} FHOpKind;

typedef enum {
    FH_INJECT_NONE = 0,
    FH_INJECT_ERROR,            /* fail call with error_result */
    FH_INJECT_SHORT_WRITE_OK,   /* write < btw bytes, return FR_OK with short *bw */
    FH_INJECT_SHORT_WRITE_ERR,  /* write positive short count, return error_result (F13) */
    FH_INJECT_RENAME_OVERWRITE, /* simulate POSIX-style rename replacing existing dest (no FH_OP_UNLINK) */
    FH_INJECT_CORRUPT_LAST_BYTE /* on FH_OP_READ, flip last returned byte while returning FR_OK */
} FHInjectMode;

typedef enum {
    FH_OUTCOME_ADDED = 0,
    FH_OUTCOME_ALREADY_ON_NEWT,
    FH_OUTCOME_DIFFERENT_COPY,
    FH_OUTCOME_CAP_REFUSED,
    FH_OUTCOME_PAUSED_X2C,
    FH_OUTCOME_NOT_CONFIRMED
} FHTransferOutcome;

typedef struct {
    FHOpKind kind;
    uint32_t seq;
    uint64_t disk_writes_after; /* Write calls at return, including writes inside close. */
    char     path[FH_PATH_MAX];
    char     path2[FH_PATH_MAX];
    BYTE     mode;
    UINT     requested;
    UINT     actual;
    FRESULT  result;
    bool     injected;
    bool     dest_existed_before;
    uint8_t *read_bytes; /* owned copy of `actual` bytes for FH_OP_READ; freed on reset/free */
} FHOpEntry;

typedef struct {
    FHOpEntry *entries;
    uint32_t count;
    uint32_t capacity;
} FHOpLog;

typedef struct {
    FHInjectMode mode;
    FHOpKind     target_op;
    int32_t      target_occurrence; /* 0-based count of target_op, -1 = none */
    FRESULT      error_result;
    uint32_t     op_counts[FH_OP_COUNT];
    bool         triggered;
} FHFaultConfig;

typedef struct {
    FHOpLog       log;
    FHFaultConfig fault;
} FHContext;

typedef struct {
    FIL  fil;
    char path[FH_PATH_MAX];
    bool is_open;
} FHFile;

typedef struct {
    FF_DIR dir;
    char   path[FH_PATH_MAX];
    bool   is_open;
} FHDir;

typedef struct {
    const char *destination_path;
    const char *const *preexisting_paths;
    uint32_t    preexisting_count;
    const uint8_t *expected_payload;
    uint32_t       expected_payload_len;
    const SectorDisk *disk;
    FHTransferOutcome outcome;
    bool        dest_existed_before;
    bool        dest_matched_before;
    uint32_t    preexisting_nxs_count; /* ground-truth NEWTxxxx.NXS count before transfer */
    bool        production_self_healing; /* true for production bounded-retry + stage-cleanup mode */
} FHSafetyPolicy;

typedef struct {
    bool ok;
    char reason[320];
    char code[64];
} FHAuditResult;

void fh_ctx_init(FHContext *ctx);
void fh_ctx_reset(FHContext *ctx);
void fh_ctx_free(FHContext *ctx);
void fh_ctx_set_active(FHContext *ctx);
FHContext *fh_ctx_active(void);

void fh_fault_clear(FHContext *ctx);
void fh_fault_set(FHContext *ctx, FHOpKind op, int32_t occurrence, FHInjectMode mode, FRESULT err);

const char *fh_op_name(FHOpKind kind);
const char *fh_outcome_name(FHTransferOutcome outcome);

/* Instrumented FatFs API wrappers. */
FRESULT fh_open(FHFile *fp, const char *path, BYTE mode);
FRESULT fh_read(FHFile *fp, void *buff, UINT btr, UINT *br);
FRESULT fh_write(FHFile *fp, const void *buff, UINT btw, UINT *bw);
FRESULT fh_sync(FHFile *fp);
FRESULT fh_close(FHFile *fp);
FRESULT fh_rename(const char *path_old, const char *path_new);
FRESULT fh_unlink(const char *path);
FRESULT fh_stat(const char *path, FILINFO *fno);
FRESULT fh_mkdir(const char *path);
FRESULT fh_opendir(FHDir *dp, const char *path);
FRESULT fh_readdir(FHDir *dp, FILINFO *fno);
FRESULT fh_closedir(FHDir *dp);

/* Audit the recorded operation log and independent raw outcome against v5 rules. */
FHAuditResult fh_audit_ops(const FHOpLog *log, const FHSafetyPolicy *policy);

#endif /* NEWT_FAT_HARNESS_FATFS_OPS_H */
