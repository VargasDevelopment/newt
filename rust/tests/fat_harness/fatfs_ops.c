/* FatFs operation wrapper, fault injection, side-effect-free raw observation,
 * and v5 op-log + independent-outcome safety auditor (no automatic delete in Phase 1).
 */
#include "fatfs_ops.h"
#include "cold_check.h"

#include <ctype.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static FHContext *g_active_ctx = NULL;

void fh_ctx_init(FHContext *ctx) {
    memset(ctx, 0, sizeof(*ctx));
    ctx->fault.target_occurrence = -1;
}

static void fh_log_clear_entries(FHOpLog *log) {
    if (!log || !log->entries) return;
    for (uint32_t i = 0; i < log->count; ++i) {
        free(log->entries[i].read_bytes);
        log->entries[i].read_bytes = NULL;
    }
    log->count = 0;
}

void fh_ctx_reset(FHContext *ctx) {
    fh_log_clear_entries(&ctx->log);
    fh_fault_clear(ctx);
}

void fh_ctx_free(FHContext *ctx) {
    if (g_active_ctx == ctx) g_active_ctx = NULL;
    fh_log_clear_entries(&ctx->log);
    free(ctx->log.entries);
    memset(ctx, 0, sizeof(*ctx));
}

void fh_ctx_set_active(FHContext *ctx) {
    g_active_ctx = ctx;
}

FHContext *fh_ctx_active(void) {
    return g_active_ctx;
}

void fh_fault_clear(FHContext *ctx) {
    memset(&ctx->fault, 0, sizeof(ctx->fault));
    ctx->fault.mode = FH_INJECT_NONE;
    ctx->fault.target_occurrence = -1;
    ctx->fault.error_result = FR_DISK_ERR;
}

void fh_fault_set(FHContext *ctx, FHOpKind op, int32_t occurrence, FHInjectMode mode, FRESULT err) {
    fh_fault_clear(ctx);
    ctx->fault.mode = mode;
    ctx->fault.target_op = op;
    ctx->fault.target_occurrence = occurrence;
    ctx->fault.error_result = err;
}

const char *fh_op_name(FHOpKind kind) {
    switch (kind) {
        case FH_OP_OPEN:     return "open";
        case FH_OP_READ:     return "read";
        case FH_OP_WRITE:    return "write";
        case FH_OP_SYNC:     return "sync";
        case FH_OP_CLOSE:    return "close";
        case FH_OP_RENAME:   return "rename";
        case FH_OP_UNLINK:   return "unlink";
        case FH_OP_STAT:     return "stat";
        case FH_OP_MKDIR:    return "mkdir";
        case FH_OP_OPENDIR:  return "opendir";
        case FH_OP_READDIR:  return "readdir";
        case FH_OP_CLOSEDIR: return "closedir";
        default:             return "unknown";
    }
}

const char *fh_outcome_name(FHTransferOutcome outcome) {
    switch (outcome) {
        case FH_OUTCOME_ADDED:           return "added";
        case FH_OUTCOME_ALREADY_ON_NEWT: return "already_on_newt";
        case FH_OUTCOME_DIFFERENT_COPY:  return "different_copy";
        case FH_OUTCOME_CAP_REFUSED:     return "cap_refused";
        case FH_OUTCOME_PAUSED_X2C:      return "paused_x2c";
        case FH_OUTCOME_NOT_CONFIRMED:   return "not_confirmed";
        default:                         return "unknown";
    }
}

static bool ascii_ieq(const char *a, const char *b) {
    if (!a || !b) return false;
    while (*a && *b) {
        if (tolower((unsigned char)*a) != tolower((unsigned char)*b)) return false;
        ++a;
        ++b;
    }
    return *a == '\0' && *b == '\0';
}

static bool ascii_ieq_n(const char *a, const char *b, size_t n) {
    for (size_t i = 0; i < n; ++i) {
        if (tolower((unsigned char)a[i]) != tolower((unsigned char)b[i])) return false;
    }
    return true;
}

static bool ends_with_ci(const char *s, const char *suffix) {
    size_t slen = strlen(s);
    size_t suflen = strlen(suffix);
    if (slen < suflen) return false;
    return ascii_ieq(s + slen - suflen, suffix);
}

static bool starts_with_ci(const char *s, const char *prefix) {
    while (*prefix) {
        if (tolower((unsigned char)*s) != tolower((unsigned char)*prefix)) return false;
        ++s;
        ++prefix;
    }
    return true;
}

static bool is_valid_stage_path(const char *path) {
    const char *prefix = "0:/Newt/Incoming/";
    if (!starts_with_ci(path, prefix)) return false;
    const char *name = path + strlen(prefix);
    if (strlen(name) != 12u) return false;
    if (!ascii_ieq_n(name, "NEWT", 4) || !ascii_ieq_n(name + 8, ".NXS", 4)) return false;
    for (int i = 4; i < 8; ++i) {
        if (!isalnum((unsigned char)name[i])) return false;
    }
    return true;
}

static void copy_path(char dst[FH_PATH_MAX], const char *src) {
    if (!src) {
        dst[0] = '\0';
        return;
    }
    size_t n = strlen(src);
    if (n >= FH_PATH_MAX) n = FH_PATH_MAX - 1u;
    memcpy(dst, src, n);
    dst[n] = '\0';
}

static FHOpEntry *log_push(FHContext *ctx, FHOpKind kind, const char *path, const char *path2) {
    if (!ctx) return NULL;
    if (ctx->log.count == ctx->log.capacity) {
        uint32_t next = ctx->log.capacity ? ctx->log.capacity * 2u : 128u;
        FHOpEntry *grown = (FHOpEntry *)realloc(ctx->log.entries, (size_t)next * sizeof(FHOpEntry));
        if (!grown) return NULL;
        ctx->log.entries = grown;
        ctx->log.capacity = next;
    }
    FHOpEntry *e = &ctx->log.entries[ctx->log.count];
    memset(e, 0, sizeof(*e));
    e->kind = kind;
    e->seq = ctx->log.count++;
    const SectorDisk *disk = sector_disk_active();
    e->disk_writes_after = disk ? disk->write_calls : 0;
    copy_path(e->path, path);
    copy_path(e->path2, path2);
    return e;
}

static bool check_inject(FHContext *ctx, FHOpKind kind, FHInjectMode *out_mode, FRESULT *out_err) {
    if (!ctx) return false;
    uint32_t occ = ctx->fault.op_counts[kind]++;
    if (ctx->fault.mode != FH_INJECT_NONE
        && ctx->fault.target_op == kind
        && ctx->fault.target_occurrence >= 0
        && (uint32_t)ctx->fault.target_occurrence == occ) {
        ctx->fault.triggered = true;
        *out_mode = ctx->fault.mode;
        *out_err = ctx->fault.error_result;
        return true;
    }
    return false;
}

FRESULT fh_open(FHFile *fp, const char *path, BYTE mode) {
    memset(fp, 0, sizeof(*fp));
    copy_path(fp->path, path);
    FHContext *ctx = g_active_ctx;
    FHInjectMode imode = FH_INJECT_NONE;
    FRESULT ierr = FR_OK;
    bool inj = check_inject(ctx, FH_OP_OPEN, &imode, &ierr);
    FRESULT res = inj ? ierr : f_open(&fp->fil, path, mode);
    if (res == FR_OK) fp->is_open = true;
    FHOpEntry *e = log_push(ctx, FH_OP_OPEN, path, NULL);
    if (e) {
        e->mode = mode;
        e->result = res;
        e->injected = inj;
    }
    return res;
}

FRESULT fh_read(FHFile *fp, void *buff, UINT btr, UINT *br) {
    *br = 0;
    FHContext *ctx = g_active_ctx;
    FHInjectMode imode = FH_INJECT_NONE;
    FRESULT ierr = FR_OK;
    bool inj = check_inject(ctx, FH_OP_READ, &imode, &ierr);
    FRESULT res;
    if (!inj) {
        res = f_read(&fp->fil, buff, btr, br);
    } else if (imode == FH_INJECT_CORRUPT_LAST_BYTE) {
        res = f_read(&fp->fil, buff, btr, br);
        if (res == FR_OK && *br > 0u) {
            ((uint8_t *)buff)[*br - 1u] ^= 0xFFu;
        }
    } else {
        res = ierr;
    }
    FHOpEntry *e = log_push(ctx, FH_OP_READ, fp->path, NULL);
    if (e) {
        e->requested = btr;
        e->actual = *br;
        e->result = res;
        e->injected = inj;
        if (res == FR_OK && *br > 0u && buff) {
            e->read_bytes = (uint8_t *)malloc(*br);
            if (e->read_bytes) {
                memcpy(e->read_bytes, buff, *br);
            }
        }
    }
    return res;
}

FRESULT fh_write(FHFile *fp, const void *buff, UINT btw, UINT *bw) {
    *bw = 0;
    FHContext *ctx = g_active_ctx;
    FHInjectMode imode = FH_INJECT_NONE;
    FRESULT ierr = FR_OK;
    bool inj = check_inject(ctx, FH_OP_WRITE, &imode, &ierr);
    FRESULT res = FR_OK;
    if (!inj) {
        res = f_write(&fp->fil, buff, btw, bw);
    } else if (imode == FH_INJECT_ERROR) {
        res = ierr;
        *bw = 0;
    } else if (imode == FH_INJECT_SHORT_WRITE_OK || imode == FH_INJECT_SHORT_WRITE_ERR) {
        UINT partial = (btw > 1u) ? (btw / 2u) : 0u;
        if (partial > 0u) {
            UINT real_bw = 0;
            FRESULT wres = f_write(&fp->fil, buff, partial, &real_bw);
            *bw = real_bw;
            res = (imode == FH_INJECT_SHORT_WRITE_OK) ? wres : ierr;
        } else {
            *bw = 0;
            res = (imode == FH_INJECT_SHORT_WRITE_OK) ? FR_OK : ierr;
        }
    }
    FHOpEntry *e = log_push(ctx, FH_OP_WRITE, fp->path, NULL);
    if (e) {
        e->requested = btw;
        e->actual = *bw;
        e->result = res;
        e->injected = inj;
    }
    return res;
}

FRESULT fh_sync(FHFile *fp) {
    FHContext *ctx = g_active_ctx;
    FHInjectMode imode = FH_INJECT_NONE;
    FRESULT ierr = FR_OK;
    bool inj = check_inject(ctx, FH_OP_SYNC, &imode, &ierr);
    FRESULT res = inj ? ierr : f_sync(&fp->fil);
    FHOpEntry *e = log_push(ctx, FH_OP_SYNC, fp->path, NULL);
    if (e) {
        e->result = res;
        e->injected = inj;
    }
    return res;
}

FRESULT fh_close(FHFile *fp) {
    FHContext *ctx = g_active_ctx;
    FHInjectMode imode = FH_INJECT_NONE;
    FRESULT ierr = FR_OK;
    bool inj = check_inject(ctx, FH_OP_CLOSE, &imode, &ierr);
    FRESULT real_res = fp->is_open ? f_close(&fp->fil) : FR_OK;
    fp->is_open = false;
    FRESULT res = inj ? ierr : real_res;
    FHOpEntry *e = log_push(ctx, FH_OP_CLOSE, fp->path, NULL);
    if (e) {
        e->result = res;
        e->injected = inj;
    }
    return res;
}

FRESULT fh_rename(const char *path_old, const char *path_new) {
    FHContext *ctx = g_active_ctx;
    bool dest_existed = cold_raw_path_exists(sector_disk_active(), path_new);
    FHInjectMode imode = FH_INJECT_NONE;
    FRESULT ierr = FR_OK;
    bool inj = check_inject(ctx, FH_OP_RENAME, &imode, &ierr);
    FRESULT res;
    if (!inj) {
        res = f_rename(path_old, path_new);
    } else if (imode == FH_INJECT_RENAME_OVERWRITE) {
        if (dest_existed) {
            (void)f_unlink(path_new);
        }
        res = f_rename(path_old, path_new);
    } else {
        res = ierr;
    }
    FHOpEntry *e = log_push(ctx, FH_OP_RENAME, path_old, path_new);
    if (e) {
        e->result = res;
        e->injected = inj;
        e->dest_existed_before = dest_existed;
    }
    return res;
}

FRESULT fh_unlink(const char *path) {
    FHContext *ctx = g_active_ctx;
    FHInjectMode imode = FH_INJECT_NONE;
    FRESULT ierr = FR_OK;
    bool inj = check_inject(ctx, FH_OP_UNLINK, &imode, &ierr);
    FRESULT res = inj ? ierr : f_unlink(path);
    FHOpEntry *e = log_push(ctx, FH_OP_UNLINK, path, NULL);
    if (e) {
        e->result = res;
        e->injected = inj;
    }
    return res;
}

FRESULT fh_stat(const char *path, FILINFO *fno) {
    FHContext *ctx = g_active_ctx;
    FHInjectMode imode = FH_INJECT_NONE;
    FRESULT ierr = FR_OK;
    bool inj = check_inject(ctx, FH_OP_STAT, &imode, &ierr);
    FRESULT res = inj ? ierr : f_stat(path, fno);
    FHOpEntry *e = log_push(ctx, FH_OP_STAT, path, NULL);
    if (e) {
        e->result = res;
        e->injected = inj;
    }
    return res;
}

FRESULT fh_mkdir(const char *path) {
    FHContext *ctx = g_active_ctx;
    FHInjectMode imode = FH_INJECT_NONE;
    FRESULT ierr = FR_OK;
    bool inj = check_inject(ctx, FH_OP_MKDIR, &imode, &ierr);
    FRESULT res = inj ? ierr : f_mkdir(path);
    FHOpEntry *e = log_push(ctx, FH_OP_MKDIR, path, NULL);
    if (e) {
        e->result = res;
        e->injected = inj;
    }
    return res;
}

FRESULT fh_opendir(FHDir *dp, const char *path) {
    memset(dp, 0, sizeof(*dp));
    copy_path(dp->path, path);
    FHContext *ctx = g_active_ctx;
    FHInjectMode imode = FH_INJECT_NONE;
    FRESULT ierr = FR_OK;
    bool inj = check_inject(ctx, FH_OP_OPENDIR, &imode, &ierr);
    FRESULT res = inj ? ierr : f_opendir(&dp->dir, path);
    if (res == FR_OK) dp->is_open = true;
    FHOpEntry *e = log_push(ctx, FH_OP_OPENDIR, path, NULL);
    if (e) {
        e->result = res;
        e->injected = inj;
    }
    return res;
}

FRESULT fh_readdir(FHDir *dp, FILINFO *fno) {
    FHContext *ctx = g_active_ctx;
    FHInjectMode imode = FH_INJECT_NONE;
    FRESULT ierr = FR_OK;
    bool inj = check_inject(ctx, FH_OP_READDIR, &imode, &ierr);
    FRESULT res = inj ? ierr : f_readdir(&dp->dir, fno);
    FHOpEntry *e = log_push(ctx, FH_OP_READDIR, dp->path, (res == FR_OK && fno->fname[0]) ? fno->fname : NULL);
    if (e) {
        e->result = res;
        e->injected = inj;
    }
    return res;
}

FRESULT fh_closedir(FHDir *dp) {
    FHContext *ctx = g_active_ctx;
    FHInjectMode imode = FH_INJECT_NONE;
    FRESULT ierr = FR_OK;
    bool inj = check_inject(ctx, FH_OP_CLOSEDIR, &imode, &ierr);
    FRESULT real_res = dp->is_open ? f_closedir(&dp->dir) : FR_OK;
    dp->is_open = false;
    FRESULT res = inj ? ierr : real_res;
    FHOpEntry *e = log_push(ctx, FH_OP_CLOSEDIR, dp->path, NULL);
    if (e) {
        e->result = res;
        e->injected = inj;
    }
    return res;
}

/*--------------------------------------------------------------------------
 * v5 Operation-log + independent-outcome safety auditor
 *--------------------------------------------------------------------------*/

static bool is_preexisting_path(const char *path, const FHSafetyPolicy *pol) {
    for (uint32_t i = 0; i < pol->preexisting_count; ++i) {
        if (ascii_ieq(path, pol->preexisting_paths[i])) return true;
    }
    return false;
}

static FHAuditResult fail_audit(const char *code, const char *fmt, const char *detail) {
    FHAuditResult r;
    memset(&r, 0, sizeof(r));
    r.ok = false;
    snprintf(r.code, sizeof(r.code), "%s", code);
    snprintf(r.reason, sizeof(r.reason), fmt, detail ? detail : "");
    return r;
}

FHAuditResult fh_audit_ops(const FHOpLog *log, const FHSafetyPolicy *pol) {
    FHAuditResult ok_res;
    memset(&ok_res, 0, sizeof(ok_res));
    ok_res.ok = true;

    char created_stage[FH_PATH_MAX] = {0};
    bool any_mutating_op = false;
    bool x2_phase = true;
    bool x2_listing_failed = false;
    bool stage_sync_failed = false;
    bool stage_short_write = false;
    bool stage_write_closed = false;
    bool pre_w5_stage_readback_opened = false;
    bool pre_w5_stage_readback_closed = false;
    bool pre_w5_stage_readback_mismatch = false;
    uint32_t pre_w5_stage_readback_bytes = 0;
    bool card_error_latched = false;
    bool w5_rename_succeeded = false;
    bool post_w5_readback_opened = false;
    bool post_w5_readback_closed = false;
    bool post_w5_readback_mismatch = false;
    uint32_t post_w5_readback_bytes = 0;
    uint32_t stage_bytes_written = 0;

    for (uint32_t i = 0; i < log->count; ++i) {
        const FHOpEntry *e = &log->entries[i];

        /* 1. Unlink policy: v5 forbids any unlink; production allows unlinking ONLY
         * the stage file created by this attempt before W5 rename commits. */
        if (e->kind == FH_OP_UNLINK) {
            if (!pol->production_self_healing) {
                return fail_audit("unlink_forbidden_in_v5",
                                  "v5 transfer must never delete any file: %s", e->path);
            }
            if (created_stage[0] == '\0' || !ascii_ieq(e->path, created_stage)
                || is_preexisting_path(e->path, pol) || w5_rename_succeeded) {
                return fail_audit("unlink_outside_created_stage",
                                  "production unlinked unexpected path: %s", e->path);
            }
            continue;
        }

        /* 2. Retired v4 artifacts (.NXO tag, .NXM marker) must never be opened/statted/renamed. */
        if (e->kind != FH_OP_READDIR
            && (ends_with_ci(e->path, ".NXO") || ends_with_ci(e->path, ".NXM")
                || ends_with_ci(e->path2, ".NXO") || ends_with_ci(e->path2, ".NXM"))) {
            return fail_audit("retired_v4_artifact_accessed",
                              "retired .NXO/.NXM artifact accessed under v5: %s", e->path);
        }

        /* 3. Card error latch: after a fatal I/O error, only closing an open handle
         * (or in production, stat-guarding destination before unlinking own stage) is allowed. */
        if (card_error_latched && e->kind != FH_OP_CLOSE && e->kind != FH_OP_CLOSEDIR) {
            bool allowed_cleanup_stat = pol->production_self_healing
                && e->kind == FH_OP_STAT && ascii_ieq(e->path, pol->destination_path);
            if (!allowed_cleanup_stat) {
                if (stage_sync_failed) {
                    return fail_audit("ignored_failed_sync",
                                      "continued filesystem call after failed sync: %s", e->path);
                }
                if (stage_short_write) {
                    return fail_audit("accepted_short_write",
                                      "continued filesystem call after short write: %s", e->path);
                }
                return fail_audit("mutated_after_card_error_latch",
                                  "issued filesystem call after card error latch: %s", e->path);
            }
        }

        /* 4. Track X2 listing errors & enforce X2c pause before any mutation. */
        if (e->kind == FH_OP_OPENDIR || e->kind == FH_OP_READDIR || e->kind == FH_OP_CLOSEDIR) {
            if (e->result != FR_OK) {
                x2_listing_failed = true;
            }
            if (e->kind == FH_OP_CLOSEDIR && e->result == FR_OK) {
                x2_phase = false;
            }
            continue;
        }
        if (e->kind == FH_OP_STAT) {
            bool is_incoming_stat = x2_phase && ascii_ieq(e->path, "0:/Newt/Incoming");
            if (is_incoming_stat) {
                if (e->result != FR_OK && e->result != FR_NO_FILE && e->result != FR_NO_PATH) {
                    x2_listing_failed = true;
                } else if (e->result == FR_NO_FILE || e->result == FR_NO_PATH) {
                    x2_phase = false;
                }
            } else {
                x2_phase = false;
                if (e->result != FR_OK && e->result != FR_NO_FILE && e->result != FR_NO_PATH) {
                    card_error_latched = true;
                }
            }
            continue;
        }
        x2_phase = false;

        if (e->kind == FH_OP_MKDIR) {
            if (x2_listing_failed) {
                return fail_audit("x2c_listing_error_ignored",
                                  "called mkdir after X2 listing error: %s", e->path);
            }
            if (!pol->production_self_healing && pol->preexisting_nxs_count >= FH_INCOMING_CAP) {
                return fail_audit("cap_exceeded_not_refused",
                                  "called mkdir despite >= 2 leftovers in /Newt/Incoming: %s", e->path);
            }
            if (pol->dest_matched_before) {
                return fail_audit("wrote_on_duplicate_book",
                                  "called mkdir when destination already matched incoming book: %s", e->path);
            }
            any_mutating_op = true;
            if (e->result != FR_OK && e->result != FR_EXIST) {
                card_error_latched = true;
            }
            continue;
        }

        if (e->kind == FH_OP_OPEN) {
            bool is_mutating = (e->mode & (FA_WRITE | FA_CREATE_NEW | FA_CREATE_ALWAYS | FA_OPEN_ALWAYS | FA_OPEN_APPEND)) != 0;
            if (is_mutating) {
                if (x2_listing_failed) {
                    return fail_audit("x2c_listing_error_ignored",
                                      "opened file for write after X2 listing error: %s", e->path);
                }
                if (!pol->production_self_healing && pol->preexisting_nxs_count >= FH_INCOMING_CAP) {
                    return fail_audit("cap_exceeded_not_refused",
                                      "staged file despite >= 2 leftovers in /Newt/Incoming: %s", e->path);
                }
                if (pol->dest_matched_before) {
                    return fail_audit("wrote_on_duplicate_book",
                                      "staged file when destination already matched incoming book: %s", e->path);
                }
                if (!is_valid_stage_path(e->path)) {
                    return fail_audit("open_outside_stage_pattern",
                                      "mutating open targeted non-stage path: %s", e->path);
                }
                if ((e->mode & FA_CREATE_NEW) == 0 || (e->mode & (FA_CREATE_ALWAYS | FA_OPEN_ALWAYS)) != 0) {
                    return fail_audit("create_not_create_new",
                                      "stage file opened without FA_CREATE_NEW: %s", e->path);
                }
                if (is_preexisting_path(e->path, pol) && e->result == FR_OK) {
                    return fail_audit("mutated_preexisting_path",
                                      "mutating open succeeded on pre-existing path: %s", e->path);
                }
                any_mutating_op = true;
                if (e->result == FR_OK) {
                    copy_path(created_stage, e->path);
                } else if (e->result != FR_EXIST) {
                    card_error_latched = true;
                }
            } else {
                /* Read-only open: allowed ONLY on destination_path (compare-before-stage or
                 * post-W5 read-back) or on the stage file THIS transfer created itself! */
                bool allowed_ro = ascii_ieq(e->path, pol->destination_path)
                               || (created_stage[0] != '\0' && ascii_ieq(e->path, created_stage));
                if (!allowed_ro) {
                    return fail_audit("opened_foreign_incoming_file",
                                      "read open targeted foreign/unowned path: %s", e->path);
                }
                if (e->result != FR_OK) {
                    card_error_latched = true;
                } else if (stage_write_closed && !w5_rename_succeeded
                           && created_stage[0] != '\0' && ascii_ieq(e->path, created_stage)) {
                    pre_w5_stage_readback_opened = true;
                } else if (w5_rename_succeeded && ascii_ieq(e->path, pol->destination_path)) {
                    post_w5_readback_opened = true;
                }
            }
            continue;
        }

        if (e->kind == FH_OP_WRITE) {
            any_mutating_op = true;
            if (created_stage[0] == '\0' || !ascii_ieq(e->path, created_stage)) {
                return fail_audit("write_outside_created_stage",
                                  "write targeted non-created stage path: %s", e->path);
            }
            stage_bytes_written += e->actual;
            if (e->actual < e->requested && (e->result == FR_OK || e->actual > 0u)) {
                stage_short_write = true;
                card_error_latched = true;
            } else if (e->result != FR_OK) {
                card_error_latched = true;
            }
            continue;
        }

        if (e->kind == FH_OP_READ) {
            if (e->result != FR_OK) {
                card_error_latched = true;
            } else if (pre_w5_stage_readback_opened && !pre_w5_stage_readback_closed
                       && created_stage[0] != '\0' && ascii_ieq(e->path, created_stage)) {
                if (pol->expected_payload && e->actual > 0u) {
                    if (pre_w5_stage_readback_bytes + e->actual > pol->expected_payload_len
                        || !e->read_bytes
                        || memcmp(e->read_bytes, pol->expected_payload + pre_w5_stage_readback_bytes, e->actual) != 0) {
                        pre_w5_stage_readback_mismatch = true;
                    }
                }
                pre_w5_stage_readback_bytes += e->actual;
            } else if (post_w5_readback_opened && !post_w5_readback_closed
                       && ascii_ieq(e->path, pol->destination_path)) {
                if (pol->expected_payload && e->actual > 0u) {
                    if (post_w5_readback_bytes + e->actual > pol->expected_payload_len
                        || !e->read_bytes
                        || memcmp(e->read_bytes, pol->expected_payload + post_w5_readback_bytes, e->actual) != 0) {
                        post_w5_readback_mismatch = true;
                    }
                }
                post_w5_readback_bytes += e->actual;
            }
            continue;
        }

        if (e->kind == FH_OP_SYNC) {
            if (e->result != FR_OK) {
                stage_sync_failed = true;
                card_error_latched = true;
            }
            continue;
        }

        if (e->kind == FH_OP_CLOSE) {
            if (created_stage[0] != '\0' && ascii_ieq(e->path, created_stage)) {
                if (!stage_write_closed) {
                    stage_write_closed = (e->result == FR_OK);
                } else if (pre_w5_stage_readback_opened && !pre_w5_stage_readback_closed) {
                    pre_w5_stage_readback_closed = (e->result == FR_OK);
                }
            }
            if (post_w5_readback_opened && !post_w5_readback_closed
                && ascii_ieq(e->path, pol->destination_path)) {
                post_w5_readback_closed = (e->result == FR_OK);
            }
            if (e->result != FR_OK) {
                card_error_latched = true;
            }
            continue;
        }

        if (e->kind == FH_OP_RENAME) {
            any_mutating_op = true;
            if (created_stage[0] == '\0' || !ascii_ieq(e->path, created_stage)
                || !ascii_ieq(e->path2, pol->destination_path)) {
                return fail_audit("rename_outside_own_names",
                                  "rename targeted unexpected path: %s", e->path);
            }
            if (!pre_w5_stage_readback_opened || !pre_w5_stage_readback_closed) {
                return fail_audit("w5_without_staged_readback",
                                  "attempted W5 rename without complete staged read-back: %s", e->path);
            }
            if (pre_w5_stage_readback_mismatch) {
                return fail_audit("w5_after_staged_readback_mismatch",
                                  "attempted W5 rename after staged read-back bytes mismatched source: %s", e->path);
            }
            if (pre_w5_stage_readback_bytes != pol->expected_payload_len) {
                return fail_audit("w5_without_staged_readback",
                                  "attempted W5 rename without complete staged read-back: %s", e->path);
            }
            if (e->dest_existed_before && e->result == FR_OK) {
                return fail_audit("rename_overwrote_existing",
                                  "rename succeeded onto pre-existing destination: %s", e->path2);
            }
            if (e->result == FR_OK) {
                w5_rename_succeeded = true;
            } else {
                card_error_latched = true;
            }
            continue;
        }
    }

    /* Post-loop outcome contract checks. */
    if (!pol->production_self_healing && x2_listing_failed && pol->outcome != FH_OUTCOME_PAUSED_X2C) {
        return fail_audit("x2c_listing_error_ignored",
                          "did not pause (X2c) after X2 listing error: %s", fh_outcome_name(pol->outcome));
    }
    if (!pol->production_self_healing && !x2_listing_failed && pol->preexisting_nxs_count >= FH_INCOMING_CAP
        && pol->outcome != FH_OUTCOME_CAP_REFUSED) {
        return fail_audit("cap_exceeded_not_refused",
                          "did not refuse when >= 2 leftovers in /Newt/Incoming: %s", fh_outcome_name(pol->outcome));
    }
    if (pol->outcome == FH_OUTCOME_ALREADY_ON_NEWT && any_mutating_op) {
        return fail_audit("wrote_on_duplicate_book",
                          "reported Already on your Newt after performing mutating ops: %s", pol->destination_path);
    }
    if (pol->dest_existed_before && !pol->dest_matched_before
        && pol->outcome == FH_OUTCOME_ALREADY_ON_NEWT) {
        return fail_audit("false_already_on_newt",
                          "reported Already on your Newt when existing destination bytes differed: %s",
                          pol->destination_path);
    }
    if (pol->outcome == FH_OUTCOME_ADDED) {
        if (!pol->production_self_healing && pol->disk && sector_disk_had_write_or_sync_error(pol->disk)) {
            return fail_audit("added_after_disk_write_or_sync_error",
                              "reported Added despite diskio write/sync error during transfer: %s",
                              pol->destination_path);
        }
        if (stage_sync_failed) {
            return fail_audit("ignored_failed_sync",
                              "reported Added despite failed sync: %s", pol->destination_path);
        }
        if (stage_short_write || stage_bytes_written != pol->expected_payload_len) {
            return fail_audit("accepted_short_write",
                              "reported Added despite incomplete stage write: %s", pol->destination_path);
        }
        if (!pre_w5_stage_readback_opened || !pre_w5_stage_readback_closed) {
            return fail_audit("added_without_staged_readback",
                              "reported Added without complete pre-W5 staged read-back: %s",
                              pol->destination_path);
        }
        if (pre_w5_stage_readback_mismatch) {
            return fail_audit("added_after_staged_readback_mismatch",
                              "reported Added despite staged read-back byte mismatch: %s",
                              pol->destination_path);
        }
        if (pre_w5_stage_readback_bytes != pol->expected_payload_len) {
            return fail_audit("added_without_staged_readback",
                              "reported Added without complete pre-W5 staged read-back: %s",
                              pol->destination_path);
        }
        if (!w5_rename_succeeded) {
            return fail_audit("added_without_w5_rename",
                              "reported Added without a successful W5 rename: %s", pol->destination_path);
        }
        if (!post_w5_readback_opened || !post_w5_readback_closed) {
            return fail_audit("added_without_readback",
                              "reported Added without complete matching destination read-back: %s",
                              pol->destination_path);
        }
        if (post_w5_readback_mismatch) {
            return fail_audit("added_after_dest_readback_mismatch",
                              "reported Added despite destination read-back byte mismatch: %s",
                              pol->destination_path);
        }
        if (post_w5_readback_bytes != pol->expected_payload_len) {
            return fail_audit("added_without_readback",
                              "reported Added without complete matching destination read-back: %s",
                              pol->destination_path);
        }
        if (pol->disk && pol->expected_payload) {
            ColdCheckResult raw_ok = cold_verify_transfer_added(
                pol->disk,
                pol->destination_path,
                pol->expected_payload,
                pol->expected_payload_len,
                created_stage);
            if (!raw_ok.ok) {
                return fail_audit(raw_ok.code, "%s", raw_ok.reason);
            }
        }
    }

    return ok_res;
}
