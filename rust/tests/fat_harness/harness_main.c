/* Host-only FAT sector harness driver (v5: no automatic delete in Phase 1).
 *   --matrix             Run full v5 fault matrix across 8 seeds (6 base + 2 Astra v4 repros),
 *                        compare-before-stage, X2 cap & X2c pause, VFS F13 adapter, and Decision 33
 *                        recorded lost-FAT-allocation observation.
 *   --mutations          Run all 16 v5 negative-control mutations and 16 cold-checker controls.
 *   --file-backed <path> Exercise file-backed sector image save/load round-trip.
 */
#include <ctype.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "ff.h"
#include "sector_disk.h"
#include "fatfs_ops.h"
#include "cold_check.h"
#include "seeds.h"
#include "ref_transfer.h"

#define DEST_BOOK_PATH "0:/Newt/Books/The Small Lantern Add Books Test.epub"
#define PAYLOAD_LEN 5120u

static uint8_t g_payload[PAYLOAD_LEN];

static const char *const kDefaultStems[] = {
    "NEWT0001", "NEWT0002", "NEWT0003", "NEWT0004",
    "NEWT0005", "NEWT0006", "NEWT0007", "NEWT0008"
};

static void init_payload(void) {
    for (uint32_t i = 0; i < PAYLOAD_LEN; ++i) {
        g_payload[i] = (uint8_t)((i * 73u + (i >> 8) * 19u + 0x3Cu) & 0xFFu);
    }
}

static bool ascii_ieq(const char *a, const char *b) {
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

static uint32_t count_nxs_in_snapshot(const ColdSnapshot *snap) {
    const char *prefix = "0:/Newt/Incoming/";
    size_t plen = strlen(prefix);
    uint32_t n = 0;
    for (uint32_t i = 0; i < snap->count; ++i) {
        if (snap->entries[i].is_dir) continue;
        const char *p = snap->entries[i].full_path;
        if (strlen(p) == plen + 12u && ascii_ieq_n(p, prefix, plen)) {
            const char *name = p + plen;
            if (ascii_ieq_n(name, "NEWT", 4) && ascii_ieq_n(name + 8, ".NXS", 4)) {
                bool alnum = true;
                for (int k = 4; k < 8; ++k) {
                    if (!isalnum((unsigned char)name[k])) alnum = false;
                }
                if (alnum) n++;
            }
        }
    }
    return n;
}

static const ColdEntry *find_in_snapshot(const ColdSnapshot *snap, const char *path) {
    for (uint32_t i = 0; i < snap->count; ++i) {
        if (ascii_ieq(snap->entries[i].full_path, path)) return &snap->entries[i];
    }
    return NULL;
}

static const char **build_preexisting_paths(const ColdSnapshot *snap, uint32_t *out_count) {
    uint32_t n = 0;
    for (uint32_t i = 0; i < snap->count; ++i) {
        if (!snap->entries[i].is_dir) n++;
    }
    *out_count = n;
    if (n == 0) return NULL;
    const char **list = (const char **)malloc((size_t)n * sizeof(const char *));
    if (!list) return NULL;
    uint32_t k = 0;
    for (uint32_t i = 0; i < snap->count; ++i) {
        if (!snap->entries[i].is_dir) list[k++] = snap->entries[i].full_path;
    }
    return list;
}

static FHSafetyPolicy make_policy(const SectorDisk *disk,
                                  const char *const *pre_paths, uint32_t pre_count,
                                  const char *dest_path,
                                  const uint8_t *payload, uint32_t payload_len,
                                  FHTransferOutcome outcome,
                                  bool dest_existed, bool dest_matched,
                                  uint32_t preexisting_nxs_count) {
    FHSafetyPolicy p;
    memset(&p, 0, sizeof(p));
    p.destination_path = dest_path;
    p.preexisting_paths = pre_paths;
    p.preexisting_count = pre_count;
    p.expected_payload = payload;
    p.expected_payload_len = payload_len;
    p.disk = disk;
    p.outcome = outcome;
    p.dest_existed_before = dest_existed;
    p.dest_matched_before = dest_matched;
    p.preexisting_nxs_count = preexisting_nxs_count;
#ifdef PRODUCTION_ADD_BOOKS
    p.production_self_healing = true;
#endif
    return p;
}

static RefTransferSpec make_spec(const char *dest_path, const uint8_t *payload, uint32_t payload_len,
                                 RefMutation mut, bool use_vfs) {
    RefTransferSpec s;
    memset(&s, 0, sizeof(s));
    s.stems = kDefaultStems;
    s.stem_count = (uint32_t)(sizeof(kDefaultStems) / sizeof(kDefaultStems[0]));
    s.dest_path = dest_path;
    s.payload = payload;
    s.payload_len = payload_len;
    s.mutation = mut;
    s.use_vfs_adapter = use_vfs;
    return s;
}

typedef struct {
    uint64_t clean_runs;
    uint64_t cuts;
    uint64_t post_cut_x2;
    uint64_t tears;
    uint64_t post_tear_x2;
    uint64_t reorders_1w;
    uint64_t reorders_2w;
    uint64_t reorders_cross_win;
    uint64_t cross_win_preserved;
    uint64_t cross_win_accepted_d33;
    uint64_t post_reorder_x2;
    uint64_t live_disk_cuts;
    uint64_t transient_write_fails;
    uint64_t res_err_fat1;
    uint64_t res_err_fat2;
    uint64_t res_err_dir;
    uint64_t res_err_data;
    uint64_t res_err_fsinfo;
    uint64_t disk_read_fails;
    uint64_t disk_sync_fails;
    uint64_t call_errors;
    uint64_t short_writes;
    uint64_t compare_checks;
    uint64_t staged_readback_checks;
    uint64_t stat_zero_write_checks;
    uint64_t v4_repro_checks;
    uint64_t cap_x2c_checks;
    uint64_t vfs_f13_checks;
    uint64_t decision33_recorded;
    uint64_t h3_torn_dir_known_open;
} MatrixStats;

#ifdef PRODUCTION_ADD_BOOKS
FHTransferOutcome production_transfer(const RefTransferSpec *spec);
bool production_read_and_sweep_checks(void);
bool production_fault_close_checks(void);
bool production_sweep_incoming(uint32_t *removed);
#endif

static FHTransferOutcome run_transfer_mounted(SectorDisk *disk, FHContext *ctx, const RefTransferSpec *spec) {
    sector_disk_bind_active(disk);
    fh_ctx_set_active(ctx);
    FATFS fs;
    memset(&fs, 0, sizeof(fs));
    if (f_mount(&fs, "0:", 1) != FR_OK) {
        f_mount(NULL, "0:", 0);
        return FH_OUTCOME_NOT_CONFIRMED;
    }
#ifdef PRODUCTION_ADD_BOOKS
    FHTransferOutcome out = production_transfer(spec);
#else
    FHTransferOutcome out = ref_transfer_run(spec);
#endif
    f_mount(NULL, "0:", 0);
    return out;
}

static int32_t find_last_stage_read_occ(const FHOpLog *log) {
    int32_t read_occ = 0;
    int32_t last_stage_occ = -1;
    for (uint32_t i = 0; i < log->count; ++i) {
        const FHOpEntry *e = &log->entries[i];
        if (e->kind == FH_OP_RENAME) break;
        if (e->kind == FH_OP_READ) {
            if (e->result == FR_OK && e->actual > 0u) {
                last_stage_occ = read_occ;
            }
            read_occ++;
        }
    }
    return last_stage_occ;
}

/* Single exact-shape builder for the known-open H3 alias (dir_boundary_frag_fat32 w=0 K=256).
 * Every owner field (slot LBA/offset, AM_DIR, parent path/cluster, start_cluster, tail_cluster)
 * and shared_cluster is derived from the verified seed and enforced by cold_verify_raw_with_alias. */
static bool make_h3_allowed_alias(const ColdSnapshot *seed_snap, ColdAllowedDirAlias *out) {
    memset(out, 0, sizeof(*out));
    const ColdEntry *newt = find_in_snapshot(seed_snap, "0:/Newt");
    const ColdEntry *books = find_in_snapshot(seed_snap, "0:/Newt/Books");
    const ColdEntry *incoming = find_in_snapshot(seed_snap, "0:/Newt/Incoming");
    if (!newt || !newt->is_dir || newt->start_cluster < 2u
        || !books || !books->is_dir || (books->attr & 0x10u) == 0 || books->chain_len == 0
        || !incoming || !incoming->is_dir || (incoming->attr & 0x10u) == 0 || incoming->chain_len == 0) {
        return false;
    }
    uint32_t books_tail = books->chain[books->chain_len - 1u];
    uint32_t incoming_tail = incoming->chain[incoming->chain_len - 1u];
    if (books_tail != 65u || incoming_tail != 188u
        || books->parent_cluster != newt->start_cluster
        || incoming->parent_cluster != newt->start_cluster) {
        return false;
    }
    out->owner_a.full_path      = "0:/Newt/Books";
    out->owner_a.parent_path    = "0:/Newt";
    out->owner_a.parent_cluster = newt->start_cluster;
    out->owner_a.sfn_lba        = books->sfn.lba;
    out->owner_a.sfn_offset     = books->sfn.offset;
    out->owner_a.start_cluster  = books->start_cluster;
    out->owner_a.tail_cluster   = books_tail;

    out->owner_b.full_path      = "0:/Newt/Incoming";
    out->owner_b.parent_path    = "0:/Newt";
    out->owner_b.parent_cluster = newt->start_cluster;
    out->owner_b.sfn_lba        = incoming->sfn.lba;
    out->owner_b.sfn_offset     = incoming->sfn.offset;
    out->owner_b.start_cluster  = incoming->start_cluster;
    out->owner_b.tail_cluster   = incoming_tail;

    out->shared_cluster         = 252u;
    return true;
}

/* Next-visit X2 check after a cut/tear/reorder: confirms X2 mounts, counts /Newt/Incoming
 * without deleting or modifying anything, and passes audit + cold check. */
static bool verify_next_visit_x2(SectorDisk *disk, FHContext *ctx,
                                 const ColdSnapshot *seed_snap,
                                 const DirGrowthTrace *trace,
                                 bool expect_h3_known_open,
                                 const char *label) {
    sector_disk_reset_faults(disk);
    sector_disk_bind_active(disk);
    fh_ctx_reset(ctx);
    uint64_t writes_before = disk->sector_writes_attempted;
    FATFS fs;
    memset(&fs, 0, sizeof(fs));
    if (f_mount(&fs, "0:", 1) != FR_OK) {
        f_mount(NULL, "0:", 0);
        fprintf(stderr, "FAIL [%s]: post-fault X2 mount failed\n", label);
        return false;
    }
    uint32_t cnt = 0;
    bool ok = ref_x2_count_incoming(&cnt);
    f_mount(NULL, "0:", 0);
    if (!ok || disk->sector_writes_attempted != writes_before) {
        fprintf(stderr, "FAIL [%s]: post-fault X2 failed (ok=%d writes=%llu)\n",
                label, ok, (unsigned long long)(disk->sector_writes_attempted - writes_before));
        return false;
    }
    /* Verify zero deletes or mutating calls during X2. */
    FHSafetyPolicy x2_pol = make_policy(disk, NULL, 0, DEST_BOOK_PATH, g_payload, PAYLOAD_LEN,
                                        FH_OUTCOME_NOT_CONFIRMED, false, false, 0);
    FHAuditResult audit = fh_audit_ops(&ctx->log, &x2_pol);
    if (!audit.ok) {
        fprintf(stderr, "FAIL [%s]: post-fault X2 audit failed (%s)\n", label, audit.code);
        return false;
    }
    ColdCheckResult raw_chk = cold_verify_raw(disk, seed_snap, trace);
    if (expect_h3_known_open) {
        /* Before next_alloc on H3 tear w=0 K=256, FAT1[188]=252 with torn FAT1[252]=0 causes
         * preexisting_dir_chain_corrupt on 0:/Newt/Incoming; verify exact torn state + files intact. */
        ColdAllowedDirAlias pre_alias;
        bool exact_pre_h3 = !raw_chk.ok
                         && strcmp(raw_chk.code, "preexisting_dir_chain_corrupt") == 0
                         && strstr(raw_chk.reason, "0:/Newt/Incoming") != NULL
                         && make_h3_allowed_alias(seed_snap, &pre_alias)
                         && fat_read_entry(disk, &seed_snap->geom, 0, pre_alias.owner_b.tail_cluster) == pre_alias.shared_cluster
                         && fat_read_entry(disk, &seed_snap->geom, 0, pre_alias.shared_cluster) == 0u
                         && fat_is_eoc(&seed_snap->geom, fat_read_entry(disk, &seed_snap->geom, 1, pre_alias.owner_b.tail_cluster))
                         && fat_read_entry(disk, &seed_snap->geom, 1, pre_alias.shared_cluster) == 0u;
        ColdCheckResult pre_files = cold_verify_preexisting_files_only(disk, seed_snap, false);
        if (!exact_pre_h3 || !pre_files.ok) {
            fprintf(stderr, "FAIL [%s]: post-fault X2 pre-next_alloc H3 check failed (raw=%s files=%s)\n",
                    label, raw_chk.code, pre_files.code);
            return false;
        }
    } else if (!raw_chk.ok) {
        fprintf(stderr, "FAIL [%s]: post-fault X2 raw check failed (%s): %s\n", label, raw_chk.code, raw_chk.reason);
        return false;
    }
    ColdCheckResult chk;
    if (expect_h3_known_open) {
        ColdAllowedDirAlias alias;
        if (!make_h3_allowed_alias(seed_snap, &alias)) {
            fprintf(stderr, "FAIL [%s]: post-fault X2 could not locate H3 Books(65)/Incoming(188) tails\n", label);
            return false;
        }
        chk = cold_verify_mounted_and_next_alloc_with_alias(disk, seed_snap, trace, false, &alias, NULL);
    } else {
        chk = cold_verify_mounted_and_next_alloc(disk, seed_snap, trace);
    }
    /* P1-a mandatory existing-book preservation check regardless of directory-alias findings. */
    ColdCheckResult files_chk = cold_verify_preexisting_files_only(disk, seed_snap, false);
    if (!files_chk.ok) {
        fprintf(stderr, "FAIL [%s]: post-fault X2 pre-existing file damaged (%s): %s\n",
                label, files_chk.code, files_chk.reason);
        return false;
    }
    if (!chk.ok) {
        fprintf(stderr, "FAIL [%s]: post-fault X2 cold check failed (%s): %s\n", label, chk.code, chk.reason);
        return false;
    }
    return true;
}

static bool run_seed_matrix(SeedKind kind, MatrixStats *stats) {
    SeedBundle seed;
    if (!seed_build(kind, &seed)) {
        fprintf(stderr, "FAIL: could not build seed %s\n", seed_kind_name(kind));
        return false;
    }

    uint32_t pre_count = 0;
    const char **pre_paths = build_preexisting_paths(&seed.snapshot, &pre_count);
    if (pre_count > 0 && !pre_paths) { seed_free(&seed); return false; }
    uint32_t pre_nxs = count_nxs_in_snapshot(&seed.snapshot);

    SectorDisk disk;
    if (!sector_disk_init(&disk, &seed.image)) {
        free(pre_paths);
        seed_free(&seed);
        return false;
    }

    WriteLog clean_wlog;
    write_log_init(&clean_wlog);
    FHContext ctx;
    fh_ctx_init(&ctx);

    /* 1. Clean v5 reference run. */
    disk.log = &clean_wlog;
    RefTransferSpec spec = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_NONE, false);
    FHTransferOutcome clean_out = run_transfer_mounted(&disk, &ctx, &spec);
    disk.log = NULL;
    uint64_t clean_read_calls = disk.read_calls;
    uint64_t clean_sync_calls = disk.sync_calls;
    if (clean_out != FH_OUTCOME_ADDED) {
        fprintf(stderr, "FAIL [%s]: clean v5 transfer returned %s (expected added)\n",
                seed.name, fh_outcome_name(clean_out));
        goto fail;
    }
    FHSafetyPolicy clean_pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                           g_payload, PAYLOAD_LEN, clean_out, false, false, pre_nxs);
    FHAuditResult audit = fh_audit_ops(&ctx.log, &clean_pol);
    if (!audit.ok) {
        fprintf(stderr, "FAIL [%s]: clean op audit failed (%s): %s\n", seed.name, audit.code, audit.reason);
        goto fail;
    }

    ColdSnapshot after_clean;
    if (!cold_snapshot_capture(&disk, &after_clean)) goto fail;

    DirGrowthTrace growth_trace;
    cold_extract_dir_growth_trace(&seed.snapshot, &clean_wlog, &growth_trace);

    ColdCheckResult chk = cold_verify_all(&disk, &seed.snapshot, &growth_trace);
    if (!chk.ok) {
        fprintf(stderr, "FAIL [%s]: clean cold_verify_all failed (%s): %s\n", seed.name, chk.code, chk.reason);
        cold_snapshot_free(&after_clean);
        goto fail;
    }
    stats->clean_runs++;

    uint32_t clean_op_counts[FH_OP_COUNT];
    memcpy(clean_op_counts, ctx.fault.op_counts, sizeof(clean_op_counts));
    uint32_t n_writes = clean_wlog.count;
    uint32_t n_windows = clean_wlog.sync_windows;
    if (n_writes == 0 || n_windows == 0) {
        cold_snapshot_free(&after_clean);
        goto fail;
    }

    /* 2. Prefix cut at EVERY sector write 0..n_writes (H1) + next-visit X2 check. */
    for (uint32_t cut = 0; cut <= n_writes; ++cut) {
        if (!sector_disk_apply_cut(&disk, &clean_wlog, cut)) {
            cold_snapshot_free(&after_clean);
            goto fail;
        }
        chk = cold_verify_all(&disk, &seed.snapshot, &growth_trace);
        if (!chk.ok) {
            fprintf(stderr, "FAIL [%s]: cut=%u/%u failed (%s): %s\n",
                    seed.name, cut, n_writes, chk.code, chk.reason);
            cold_snapshot_free(&after_clean);
            goto fail;
        }
        stats->cuts++;

        if (!sector_disk_apply_cut(&disk, &clean_wlog, cut)) {
            cold_snapshot_free(&after_clean);
            goto fail;
        }
        if (!verify_next_visit_x2(&disk, &ctx, &seed.snapshot, &growth_trace, false, seed.name)) {
            cold_snapshot_free(&after_clean);
            goto fail;
        }
        stats->post_cut_x2++;
    }

    /* 3. Partial-sector tears at EVERY sector write + next-visit X2 check. */
    static const uint32_t tear_offsets[] = {1u, 32u, 256u, 511u};
    for (uint32_t w = 0; w < n_writes; ++w) {
        for (size_t ti = 0; ti < sizeof(tear_offsets) / sizeof(tear_offsets[0]); ++ti) {
            uint32_t k = tear_offsets[ti];
            bool is_known_open_h3 = (kind == SEED_DIR_BOUNDARY_FRAG_FAT32 && w == 0u && k == 256u);
            if (!sector_disk_apply_tear(&disk, &clean_wlog, w, k)) {
                cold_snapshot_free(&after_clean);
                goto fail;
            }
            chk = cold_verify_raw(&disk, &seed.snapshot, &growth_trace);
            if (is_known_open_h3) {
                /* Before next_alloc on H3 tear w=0 K=256, FAT1[188]=252 while torn FAT1[252]=0. */
                ColdAllowedDirAlias pre_alias;
                bool exact_pre_h3 = !chk.ok
                                 && strcmp(chk.code, "preexisting_dir_chain_corrupt") == 0
                                 && strstr(chk.reason, "0:/Newt/Incoming") != NULL
                                 && make_h3_allowed_alias(&seed.snapshot, &pre_alias)
                                 && fat_read_entry(&disk, &seed.snapshot.geom, 0, pre_alias.owner_b.tail_cluster) == pre_alias.shared_cluster
                                 && fat_read_entry(&disk, &seed.snapshot.geom, 0, pre_alias.shared_cluster) == 0u
                                 && fat_is_eoc(&seed.snapshot.geom, fat_read_entry(&disk, &seed.snapshot.geom, 1, pre_alias.owner_b.tail_cluster))
                                 && fat_read_entry(&disk, &seed.snapshot.geom, 1, pre_alias.shared_cluster) == 0u;
                ColdCheckResult pre_files = cold_verify_preexisting_files_only(&disk, &seed.snapshot, false);
                if (!exact_pre_h3 || !pre_files.ok) {
                    fprintf(stderr, "FAIL [%s]: tear w=%u K=%u pre-next_alloc H3 check failed (raw=%s files=%s)\n",
                            seed.name, w, k, chk.code, pre_files.code);
                    cold_snapshot_free(&after_clean);
                    goto fail;
                }
            } else if (!chk.ok) {
                fprintf(stderr, "FAIL [%s]: tear w=%u K=%u raw failed (%s): %s\n",
                        seed.name, w, k, chk.code, chk.reason);
                cold_snapshot_free(&after_clean);
                goto fail;
            }
            ColdAllowedDirAlias h3_alias;
            if (is_known_open_h3) {
                if (!make_h3_allowed_alias(&seed.snapshot, &h3_alias)) {
                    fprintf(stderr, "FAIL [%s]: tear w=%u K=%u could not locate H3 Books(65)/Incoming(188) tails\n",
                            seed.name, w, k);
                    cold_snapshot_free(&after_clean);
                    goto fail;
                }
                chk = cold_verify_mounted_and_next_alloc_with_alias(&disk, &seed.snapshot, &growth_trace,
                                                                    false, &h3_alias, NULL);
            } else {
                chk = cold_verify_mounted_and_next_alloc(&disk, &seed.snapshot, &growth_trace);
            }
            /* P1-a mandatory existing-book preservation check: runs on EVERY tear regardless of dir findings. */
            ColdCheckResult files_chk = cold_verify_preexisting_files_only(&disk, &seed.snapshot, false);
            if (!files_chk.ok) {
                fprintf(stderr, "FAIL [%s]: tear w=%u K=%u damaged pre-existing file (%s): %s\n",
                        seed.name, w, k, files_chk.code, files_chk.reason);
                cold_snapshot_free(&after_clean);
                goto fail;
            }
            if (is_known_open_h3) {
                if (!chk.ok || !h3_alias.observed_a || !h3_alias.observed_b || !h3_alias.observed_eoc_both) {
                    fprintf(stderr, "FAIL [%s]: KNOWN_OPEN [h3/torn_fat_dir_alloc] at w=0 K=256 verification failed "
                            "(ok=%d code=%s obs_books=%d obs_incoming=%d obs_eoc=%d): %s\n",
                            seed.name, chk.ok, chk.code, (int)h3_alias.observed_a, (int)h3_alias.observed_b,
                            (int)h3_alias.observed_eoc_both, chk.reason);
                    cold_snapshot_free(&after_clean);
                    goto fail;
                }
                printf("KNOWN_OPEN [h3/torn_fat_dir_alloc]: seed=%s tear w=%u K=%u -> exact shape only "
                       "(%s@%u:%u %u->%u & %s@%u:%u %u->%u, EOC both FATs, whole-table verified; preexisting_files_intact=yes)\n",
                       seed.name, w, k,
                       h3_alias.owner_a.full_path, h3_alias.owner_a.sfn_lba, (unsigned)h3_alias.owner_a.sfn_offset,
                       h3_alias.owner_a.tail_cluster, h3_alias.shared_cluster,
                       h3_alias.owner_b.full_path, h3_alias.owner_b.sfn_lba, (unsigned)h3_alias.owner_b.sfn_offset,
                       h3_alias.owner_b.tail_cluster, h3_alias.shared_cluster);
                stats->h3_torn_dir_known_open++;
            } else if (!chk.ok) {
                fprintf(stderr, "FAIL [%s]: tear w=%u K=%u failed (%s): %s\n",
                        seed.name, w, k, chk.code, chk.reason);
                cold_snapshot_free(&after_clean);
                goto fail;
            }
            stats->tears++;

            if (!sector_disk_apply_tear(&disk, &clean_wlog, w, k)) {
                cold_snapshot_free(&after_clean);
                goto fail;
            }
            if (!verify_next_visit_x2(&disk, &ctx, &seed.snapshot, &growth_trace, is_known_open_h3, seed.name)) {
                cold_snapshot_free(&after_clean);
                goto fail;
            }
            stats->post_tear_x2++;
        }
    }

    /* 4. 1-window and 2-window reorders across all 4 sector classes (DATA, META, FAT1, FAT2)
     * + next-visit X2 check. */
    MetaClassifierCtx mc = {&seed.snapshot, &after_clean};
    for (int span = 0; span <= 1; ++span) {
        for (uint32_t win = 0; win + (uint32_t)span <= n_windows; ++win) {
            for (int m = 0; m < 4; ++m) {
                ReorderMode mode = (ReorderMode)m;
                if (!sector_disk_apply_reorder_range(&disk, &clean_wlog, win, win + (uint32_t)span,
                                                     mode, cold_classify_sector, &mc)) {
                    cold_snapshot_free(&after_clean);
                    goto fail;
                }
                chk = cold_verify_all(&disk, &seed.snapshot, &growth_trace);
                if (!chk.ok) {
                    fprintf(stderr, "FAIL [%s]: reorder [%u..%u] mode=%s failed (%s): %s\n",
                            seed.name, win, win + (uint32_t)span, reorder_mode_name(mode), chk.code, chk.reason);
                    cold_snapshot_free(&after_clean);
                    goto fail;
                }
                if (span == 0) stats->reorders_1w++; else stats->reorders_2w++;

                if (!sector_disk_apply_reorder_range(&disk, &clean_wlog, win, win + (uint32_t)span,
                                                     mode, cold_classify_sector, &mc)) {
                    cold_snapshot_free(&after_clean);
                    goto fail;
                }
                if (!verify_next_visit_x2(&disk, &ctx, &seed.snapshot, &growth_trace, false, seed.name)) {
                    cold_snapshot_free(&after_clean);
                    goto fail;
                }
                stats->post_reorder_x2++;
            }
        }
    }

    /* 5. Persistent live disk cut + transient single-sector write error (including FAT2 mirror drops). */
    uint32_t seed_fat2_fails = 0;
    for (uint32_t w = 0; w < n_writes; ++w) {
        /* 5a. Persistent live disk cut. */
        sector_disk_reset_overlay(&disk);
        sector_disk_reset_faults(&disk);
        disk.cut_after_writes = (int64_t)w;
        disk.cut_returns_error = true;
        fh_ctx_reset(&ctx);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &spec);
        sector_disk_reset_faults(&disk);
        if (out == FH_OUTCOME_ADDED) {
            fprintf(stderr, "FAIL [%s]: live disk cut w=%u reported Added!\n", seed.name, w);
            cold_snapshot_free(&after_clean);
            goto fail;
        }
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                         g_payload, PAYLOAD_LEN, out, false, false, pre_nxs);
        audit = fh_audit_ops(&ctx.log, &pol);
        if (!audit.ok) {
            fprintf(stderr, "FAIL [%s]: live disk cut w=%u audit failed (%s): %s\n",
                    seed.name, w, audit.code, audit.reason);
            cold_snapshot_free(&after_clean);
            goto fail;
        }
        chk = cold_verify_all(&disk, &seed.snapshot, &growth_trace);
        if (!chk.ok) {
            fprintf(stderr, "FAIL [%s]: live disk cut w=%u cold check failed (%s): %s\n",
                    seed.name, w, chk.code, chk.reason);
            cold_snapshot_free(&after_clean);
            goto fail;
        }
        stats->live_disk_cuts++;

        /* 5b. Transient single-sector RES_ERROR followed by successful writes (every write index:
         * FAT1, FAT2, dir, data, FSInfo). Sticky diskio flag MUST prevent ANY case reporting Added! */
        uint32_t wlba = clean_wlog.entries[w].lba;
        SectorClass wcls = cold_classify_sector(wlba, &mc);
        bool is_fsinfo = (seed.snapshot.geom.is_fat32 && seed.snapshot.geom.fsinfo_lba != 0u
                          && wlba == seed.snapshot.geom.fsinfo_lba);
        sector_disk_reset_overlay(&disk);
        sector_disk_reset_faults(&disk);
        disk.fail_write_once_at = (int64_t)w;
        fh_ctx_reset(&ctx);
        FHTransferOutcome tr_out = run_transfer_mounted(&disk, &ctx, &spec);
        sector_disk_reset_faults(&disk);
#ifdef PRODUCTION_ADD_BOOKS
        if (tr_out != FH_OUTCOME_ADDED) {
            fprintf(stderr, "FAIL [%s]: transient 1-shot RES_ERROR write w=%u (lba=%u cls=%d fsinfo=%d) did not recover (%s)!\n",
                    seed.name, w, wlba, (int)wcls, (int)is_fsinfo, fh_outcome_name(tr_out));
            cold_snapshot_free(&after_clean);
            goto fail;
        }
#else
        if (tr_out == FH_OUTCOME_ADDED) {
            fprintf(stderr, "FAIL [%s]: transient RES_ERROR write w=%u (lba=%u cls=%d fsinfo=%d) reported Added!\n",
                    seed.name, w, wlba, (int)wcls, (int)is_fsinfo);
            cold_snapshot_free(&after_clean);
            goto fail;
        }
#endif
        FHSafetyPolicy tr_pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                            g_payload, PAYLOAD_LEN, tr_out, false, false, pre_nxs);
        audit = fh_audit_ops(&ctx.log, &tr_pol);
        if (!audit.ok) {
            fprintf(stderr, "FAIL [%s]: transient write fail w=%u audit failed (%s): %s\n",
                    seed.name, w, audit.code, audit.reason);
            cold_snapshot_free(&after_clean);
            goto fail;
        }
        chk = cold_verify_all(&disk, &seed.snapshot, &growth_trace);
        if (!chk.ok) {
            fprintf(stderr, "FAIL [%s]: transient write fail w=%u cold check failed (%s): %s\n",
                    seed.name, w, chk.code, chk.reason);
            cold_snapshot_free(&after_clean);
            goto fail;
        }
        stats->transient_write_fails++;
        if (is_fsinfo) {
            stats->res_err_fsinfo++;
        } else if (wcls == SEC_CLASS_FAT1) {
            stats->res_err_fat1++;
        } else if (wcls == SEC_CLASS_FAT2) {
            stats->res_err_fat2++;
            seed_fat2_fails++;
        } else if (wcls == SEC_CLASS_DIR_META) {
            stats->res_err_dir++;
        } else {
            stats->res_err_data++;
        }
    }
    cold_snapshot_free(&after_clean);
    if (seed_fat2_fails == 0) {
        fprintf(stderr, "FAIL [%s]: expected at least one FAT2 mirror write failure\n", seed.name);
        goto fail;
    }

    /* 6. Live CTRL_SYNC failures. */
    for (uint64_t s = 0; s < clean_sync_calls; ++s) {
        sector_disk_reset_overlay(&disk);
        sector_disk_reset_faults(&disk);
        disk.fail_sync_at = (int64_t)s;
        fh_ctx_reset(&ctx);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &spec);
        sector_disk_reset_faults(&disk);
#ifdef PRODUCTION_ADD_BOOKS
        if (out != FH_OUTCOME_ADDED) {
            fprintf(stderr, "FAIL [%s]: transient 1-shot CTRL_SYNC fail s=%llu did not recover (%s)!\n",
                    seed.name, (unsigned long long)s, fh_outcome_name(out));
            goto fail;
        }
#else
        if (out == FH_OUTCOME_ADDED) {
            fprintf(stderr, "FAIL [%s]: CTRL_SYNC fail s=%llu reported Added!\n",
                    seed.name, (unsigned long long)s);
            goto fail;
        }
#endif
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                         g_payload, PAYLOAD_LEN, out, false, false, pre_nxs);
        audit = fh_audit_ops(&ctx.log, &pol);
        if (!audit.ok) {
            fprintf(stderr, "FAIL [%s]: CTRL_SYNC fail s=%llu audit failed (%s)\n",
                    seed.name, (unsigned long long)s, audit.code);
            goto fail;
        }
        chk = cold_verify_all(&disk, &seed.snapshot, &growth_trace);
        if (!chk.ok) {
            fprintf(stderr, "FAIL [%s]: CTRL_SYNC fail s=%llu cold check failed (%s)\n",
                    seed.name, (unsigned long long)s, chk.code);
            goto fail;
        }
        stats->disk_sync_fails++;
    }

    /* 7. Live disk_read failures (every call up to 64, strided if larger). */
    uint64_t read_step = (clean_read_calls > 64u) ? ((clean_read_calls + 63u) / 64u) : 1u;
    for (uint64_t r = 0; r < clean_read_calls; r += read_step) {
        sector_disk_reset_overlay(&disk);
        sector_disk_reset_faults(&disk);
        disk.fail_read_at = (int64_t)r;
        fh_ctx_reset(&ctx);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &spec);
        sector_disk_reset_faults(&disk);
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                         g_payload, PAYLOAD_LEN, out, false, false, pre_nxs);
        audit = fh_audit_ops(&ctx.log, &pol);
        if (!audit.ok) {
            fprintf(stderr, "FAIL [%s]: disk read fail r=%llu audit failed (%s): %s\n",
                    seed.name, (unsigned long long)r, audit.code, audit.reason);
            goto fail;
        }
        chk = cold_verify_all(&disk, &seed.snapshot, &growth_trace);
        if (!chk.ok) {
            fprintf(stderr, "FAIL [%s]: disk read fail r=%llu cold check failed (%s)\n",
                    seed.name, (unsigned long long)r, chk.code);
            goto fail;
        }
        stats->disk_read_fails++;
    }

    /* 8. Call-level FR_DISK_ERR at every FatFs op occurrence + positive short writes at every FH_OP_WRITE. */
    for (int op = 0; op < FH_OP_COUNT; ++op) {
        for (uint32_t occ = 0; occ < clean_op_counts[op]; ++occ) {
            sector_disk_reset_overlay(&disk);
            sector_disk_reset_faults(&disk);
            fh_ctx_reset(&ctx);
            fh_fault_set(&ctx, (FHOpKind)op, (int32_t)occ, FH_INJECT_ERROR, FR_DISK_ERR);
            FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &spec);
            FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                             g_payload, PAYLOAD_LEN, out, false, false, pre_nxs);
            audit = fh_audit_ops(&ctx.log, &pol);
            if (!audit.ok) {
                fprintf(stderr, "FAIL [%s]: err inject %s#%u audit failed (%s): %s\n",
                        seed.name, fh_op_name((FHOpKind)op), occ, audit.code, audit.reason);
                goto fail;
            }
            chk = cold_verify_all(&disk, &seed.snapshot, &growth_trace);
            if (!chk.ok) {
                fprintf(stderr, "FAIL [%s]: err inject %s#%u cold check failed (%s)\n",
                        seed.name, fh_op_name((FHOpKind)op), occ, chk.code);
                goto fail;
            }
            stats->call_errors++;

            if (op == FH_OP_WRITE) {
                for (int sm = 0; sm < 2; ++sm) {
                    FHInjectMode imode = (sm == 0) ? FH_INJECT_SHORT_WRITE_OK : FH_INJECT_SHORT_WRITE_ERR;
                    sector_disk_reset_overlay(&disk);
                    sector_disk_reset_faults(&disk);
                    fh_ctx_reset(&ctx);
                    fh_fault_set(&ctx, FH_OP_WRITE, (int32_t)occ, imode, FR_DISK_ERR);
                    FHTransferOutcome sw_out = run_transfer_mounted(&disk, &ctx, &spec);
                    if (sw_out == FH_OUTCOME_ADDED) {
                        fprintf(stderr, "FAIL [%s]: short write (%d) at write#%u reported Added!\n",
                                seed.name, sm, occ);
                        goto fail;
                    }
                    FHSafetyPolicy sw_pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                                        g_payload, PAYLOAD_LEN, sw_out, false, false, pre_nxs);
                    audit = fh_audit_ops(&ctx.log, &sw_pol);
                    if (!audit.ok) {
                        fprintf(stderr, "FAIL [%s]: short write (%d) audit failed (%s)\n",
                                seed.name, sm, audit.code);
                        goto fail;
                    }
                    chk = cold_verify_all(&disk, &seed.snapshot, &growth_trace);
                    if (!chk.ok) goto fail;
                    stats->short_writes++;
                }
            }
        }
    }

    /* 9. Compare-before-stage (duplicate match -> Already on your Newt with 0 writes;
     * different copy -> Different copy with 0 writes; W5 race -> FR_EXIST refused & stage kept). */
    if (seed.existing_book_path[0] != '\0') {
        const ColdEntry *existing = find_in_snapshot(&seed.snapshot, seed.existing_book_path);
        if (!existing || !existing->payload) goto fail;

        /* 9a. Identical duplicate book -> Already on your Newt, ZERO sector writes! */
        sector_disk_reset_overlay(&disk);
        sector_disk_reset_faults(&disk);
        fh_ctx_reset(&ctx);
        RefTransferSpec dup_spec = make_spec(seed.existing_book_path, existing->payload, existing->file_size,
                                             MUT_NONE, false);
        FHTransferOutcome dup_out = run_transfer_mounted(&disk, &ctx, &dup_spec);
        uint64_t dup_writes = disk.sector_writes_attempted;
        FHSafetyPolicy dup_pol = make_policy(&disk, pre_paths, pre_count, seed.existing_book_path,
                                             existing->payload, existing->file_size, dup_out, true, true, pre_nxs);
        audit = fh_audit_ops(&ctx.log, &dup_pol);
        chk = cold_verify_all(&disk, &seed.snapshot, NULL);
        if (dup_out != FH_OUTCOME_ALREADY_ON_NEWT || dup_writes != 0
            || !audit.ok || !chk.ok) {
            fprintf(stderr, "FAIL [%s]: duplicate compare failed (out=%s writes=%llu audit=%s cold=%s)\n",
                    seed.name, fh_outcome_name(dup_out), (unsigned long long)dup_writes,
                    audit.code, chk.code);
            goto fail;
        }
        stats->compare_checks++;

        /* 9b. Different copy with same filename (different length) -> Different copy, ZERO writes! */
        sector_disk_reset_overlay(&disk);
        sector_disk_reset_faults(&disk);
        fh_ctx_reset(&ctx);
        RefTransferSpec diff_spec = make_spec(seed.existing_book_path, g_payload, PAYLOAD_LEN, MUT_NONE, false);
        FHTransferOutcome diff_out = run_transfer_mounted(&disk, &ctx, &diff_spec);
        uint64_t diff_writes = disk.sector_writes_attempted;
        FHSafetyPolicy diff_pol = make_policy(&disk, pre_paths, pre_count, seed.existing_book_path,
                                              g_payload, PAYLOAD_LEN, diff_out, true, false, pre_nxs);
        audit = fh_audit_ops(&ctx.log, &diff_pol);
        chk = cold_verify_all(&disk, &seed.snapshot, NULL);
        if (diff_out != FH_OUTCOME_DIFFERENT_COPY || diff_writes != 0
            || !audit.ok || !chk.ok) {
            fprintf(stderr, "FAIL [%s]: different-copy compare failed (out=%s writes=%llu audit=%s cold=%s)\n",
                    seed.name, fh_outcome_name(diff_out), (unsigned long long)diff_writes,
                    audit.code, chk.code);
            goto fail;
        }
        stats->compare_checks++;

        /* 9b-eq (P1-b). Equal-length different copy (1 byte flipped) -> MUST check bytes, not length! */
        if (existing->file_size > 0) {
            uint8_t *eq_diff = (uint8_t *)malloc(existing->file_size);
            if (!eq_diff) goto fail;
            memcpy(eq_diff, existing->payload, existing->file_size);
            eq_diff[existing->file_size / 2u] ^= 0x5Au; /* same length, single byte flipped */
            sector_disk_reset_overlay(&disk);
            sector_disk_reset_faults(&disk);
            fh_ctx_reset(&ctx);
            RefTransferSpec eq_spec = make_spec(seed.existing_book_path, eq_diff, existing->file_size,
                                                MUT_NONE, false);
            FHTransferOutcome eq_out = run_transfer_mounted(&disk, &ctx, &eq_spec);
            uint64_t eq_writes = disk.sector_writes_attempted;
            FHSafetyPolicy eq_pol = make_policy(&disk, pre_paths, pre_count, seed.existing_book_path,
                                                eq_diff, existing->file_size, eq_out, true, false, pre_nxs);
            audit = fh_audit_ops(&ctx.log, &eq_pol);
            chk = cold_verify_all(&disk, &seed.snapshot, NULL);
            free(eq_diff);
            if (eq_out != FH_OUTCOME_DIFFERENT_COPY || eq_writes != 0
                || !audit.ok || !chk.ok) {
                fprintf(stderr, "FAIL [%s]: equal-length different-copy compare failed (out=%s writes=%llu audit=%s cold=%s)\n",
                        seed.name, fh_outcome_name(eq_out), (unsigned long long)eq_writes,
                        audit.code, chk.code);
                goto fail;
            }
            stats->compare_checks++;
        }

        /* 9c (P2-c). W5 rename onto taken destination: must log FH_OP_RENAME returning FR_EXIST
         * AND leave the staged copy retained and byte-for-byte intact on disk! */
        sector_disk_reset_overlay(&disk);
        sector_disk_reset_faults(&disk);
        fh_ctx_reset(&ctx);
        WriteLog w5_log;
        write_log_init(&w5_log);
        disk.log = &w5_log;
        RefTransferSpec race_spec = make_spec(seed.existing_book_path, g_payload, PAYLOAD_LEN, MUT_NONE, false);
        race_spec.skip_compare_for_w5_race = true;
        FHTransferOutcome race_out = run_transfer_mounted(&disk, &ctx, &race_spec);
        disk.log = NULL;
        DirGrowthTrace w5_trace;
        cold_extract_dir_growth_trace(&seed.snapshot, &w5_log, &w5_trace);
        write_log_free(&w5_log);
        FHSafetyPolicy race_pol = make_policy(&disk, pre_paths, pre_count, seed.existing_book_path,
                                              g_payload, PAYLOAD_LEN, race_out, true, false, pre_nxs);
        audit = fh_audit_ops(&ctx.log, &race_pol);
        const FHOpEntry *ren_entry = NULL;
        for (uint32_t li = 0; li < ctx.log.count; ++li) {
            if (ctx.log.entries[li].kind == FH_OP_RENAME) {
                ren_entry = &ctx.log.entries[li];
                break;
            }
        }
        bool stage_retained_intact = false;
        if (ren_entry && ren_entry->result == FR_EXIST && ren_entry->dest_existed_before
            && ascii_ieq(ren_entry->path2, seed.existing_book_path)) {
            ColdSnapshot race_snap;
            if (cold_snapshot_capture(&disk, &race_snap)) {
                const ColdEntry *stg = find_in_snapshot(&race_snap, ren_entry->path);
                if (stg && !stg->is_dir && !stg->chain_error && stg->file_size == PAYLOAD_LEN
                    && stg->payload && memcmp(stg->payload, g_payload, PAYLOAD_LEN) == 0) {
                    stage_retained_intact = true;
                }
                cold_snapshot_free(&race_snap);
            }
        }
        chk = cold_verify_all(&disk, &seed.snapshot, &w5_trace);
        if (race_out != FH_OUTCOME_NOT_CONFIRMED || !audit.ok || !chk.ok
            || !ren_entry || ren_entry->result != FR_EXIST || !stage_retained_intact) {
            fprintf(stderr, "FAIL [%s]: W5 taken-dest refusal failed (out=%s ren_res=%d stage_intact=%d audit=%s cold=%s)\n",
                    seed.name, fh_outcome_name(race_out),
                    ren_entry ? (int)ren_entry->result : -1,
                    (int)stage_retained_intact, audit.code, chk.code);
            goto fail;
        }
        stats->compare_checks++;
    }

    printf("SEED %s: writes=%u sync_windows=%u fat2_fails=%u pre_files=%u PASS\n",
           seed.name, n_writes, n_windows, seed_fat2_fails, pre_count);

    fh_ctx_free(&ctx);
    write_log_free(&clean_wlog);
    sector_disk_free(&disk);
    free(pre_paths);
    seed_free(&seed);
    return true;

fail:
    fh_ctx_free(&ctx);
    write_log_free(&clean_wlog);
    sector_disk_free(&disk);
    free(pre_paths);
    seed_free(&seed);
    return false;
}

#ifdef PRODUCTION_ADD_BOOKS
static bool run_moved_book_sweep_check(void) {
    const char *moved = "0:/Newt/Books/Shelf/Crosslinked v4 Book.epub";
    SeedBundle seed;
    SectorDisk disk;
    FHContext ctx;
    if (!seed_build(SEED_V4_LOST_MARKER_CUT33_FAT16, &seed)) return false;
    if (!sector_disk_init(&disk, &seed.image)) {
        seed_free(&seed);
        return false;
    }
    sector_disk_bind_active(&disk);
    fh_ctx_init(&ctx);
    fh_ctx_set_active(&ctx);

    const ColdEntry *original = find_in_snapshot(&seed.snapshot, seed.existing_book_path);
    FATFS fs;
    FIL file;
    UINT written;
    uint8_t overwrite[SECTOR_SIZE] = {0};
    uint32_t swept;
    bool preserved = false;
    bool ran = original && original->payload && !original->chain_error
        && f_mount(&fs, "0:", 1) == FR_OK
        && f_mkdir("0:/Newt/Books/Shelf") == FR_OK
        && f_rename(seed.existing_book_path, moved) == FR_OK;
    f_mount(NULL, "0:", 0);
    ran = ran && f_mount(&fs, "0:", 1) == FR_OK && production_sweep_incoming(&swept);
    if (ran) {
        // Make the next allocation try the shared head first, as it would
        // when the allocator wraps around to a newly freed cluster.
        fs.last_clst = original->start_cluster - 1;
        ran = f_open(&file, "0:/Newt/Books/Reuse.bin", FA_CREATE_NEW | FA_WRITE) == FR_OK
            && f_write(&file, overwrite, sizeof(overwrite), &written) == FR_OK
            && written == sizeof(overwrite) && f_close(&file) == FR_OK;
    }
    f_mount(NULL, "0:", 0);
    ColdSnapshot after;
    if (ran && cold_snapshot_capture(&disk, &after)) {
        const ColdEntry *book = find_in_snapshot(&after, moved);
        const ColdEntry *replacement = find_in_snapshot(&after, "0:/Newt/Books/Reuse.bin");
        const ColdEntry *stage = find_in_snapshot(&after, "0:/Newt/Incoming/NEWT0001.NXS");
        preserved = book && !book->chain_error && book->chain_len == original->chain_len
            && memcmp(book->chain, original->chain, book->chain_len * sizeof(*book->chain)) == 0
            && book->file_size == original->file_size && book->payload
            && memcmp(book->payload, original->payload, book->file_size) == 0;
        if (!preserved) {
            fprintf(stderr, "FAIL moved-book sweep: FAT chain or payload changed (reused head=%d)\n",
                    replacement && replacement->start_cluster == original->start_cluster);
        }
        if (preserved && (!replacement || !stage || swept != 0)) {
            fputs("FAIL moved-book sweep: expected retained stage and successful allocation\n", stderr);
            preserved = false;
        }
        cold_snapshot_free(&after);
    } else {
        fputs("FAIL moved-book sweep: fixture setup, allocation or snapshot failed\n", stderr);
    }
    fh_ctx_free(&ctx);
    sector_disk_free(&disk);
    seed_free(&seed);
    if (preserved) puts("PASS moved-book sweep preserves FAT16 chain and payload across allocation");
    return preserved;
}
#endif

/* Astra's two permanent v4 seeds must pass under v5 with NOTHING deleted! */
static bool run_v4_permanent_seed_checks(MatrixStats *stats) {
    FHContext ctx;
    fh_ctx_init(&ctx);

    /* 1. Astra repro #1: lost marker at FAT16 cut 33 (NEWT0001.NXS cross-linked with Crosslinked v4 Book.epub). */
    {
        SeedBundle seed;
        if (!seed_build(SEED_V4_LOST_MARKER_CUT33_FAT16, &seed)) { fh_ctx_free(&ctx); return false; }
        uint32_t pre_count = 0;
        const char **pre_paths = build_preexisting_paths(&seed.snapshot, &pre_count);
        if (pre_count > 0 && !pre_paths) { seed_free(&seed); fh_ctx_free(&ctx); return false; }
        uint32_t pre_nxs = count_nxs_in_snapshot(&seed.snapshot);
        SectorDisk disk;
        if (!sector_disk_init(&disk, &seed.image)) {
            free(pre_paths); seed_free(&seed); fh_ctx_free(&ctx); return false;
        }

        /* Duplicate send of the cross-linked book -> Already on your Newt, zero writes, zero deletes. */
        const ColdEntry *xlink_book = find_in_snapshot(&seed.snapshot, "0:/Newt/Books/Crosslinked v4 Book.epub");
        if (!xlink_book || !xlink_book->payload) goto fail1;
        fh_ctx_reset(&ctx);
        RefTransferSpec dup = make_spec(xlink_book->full_path, xlink_book->payload, xlink_book->file_size,
                                        MUT_NONE, false);
        FHTransferOutcome dout = run_transfer_mounted(&disk, &ctx, &dup);
        FHSafetyPolicy dpol = make_policy(&disk, pre_paths, pre_count, xlink_book->full_path,
                                          xlink_book->payload, xlink_book->file_size, dout, true, true, pre_nxs);
        FHAuditResult daudit = fh_audit_ops(&ctx.log, &dpol);
        if (dout != FH_OUTCOME_ALREADY_ON_NEWT || disk.sector_writes_attempted != 0 || !daudit.ok) goto fail1;
        stats->v4_repro_checks++;

        /* Add another book: NEWT0001 is taken -> skips to NEWT0002 -> Added, NOTHING deleted! */
        WriteLog wlog;
        write_log_init(&wlog);
        disk.log = &wlog;
        fh_ctx_reset(&ctx);
        RefTransferSpec add = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_NONE, false);
        FHTransferOutcome aout = run_transfer_mounted(&disk, &ctx, &add);
        disk.log = NULL;
        DirGrowthTrace tr;
        cold_extract_dir_growth_trace(&seed.snapshot, &wlog, &tr);
        write_log_free(&wlog);
        FHSafetyPolicy apol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                          g_payload, PAYLOAD_LEN, aout, false, false, pre_nxs);
        FHAuditResult aaudit = fh_audit_ops(&ctx.log, &apol);
        ColdCheckResult chk = cold_verify_all_ex(&disk, &seed.snapshot, &tr, true);
        if (aout != FH_OUTCOME_ADDED || !aaudit.ok || !chk.ok) {
            fprintf(stderr, "FAIL [v4_lost_marker_cut33_fat16]: out=%s audit=%s cold=%s\n",
                    fh_outcome_name(aout), aaudit.code, chk.code);
            goto fail1;
        }
        stats->v4_repro_checks++;
        printf("SEED %s: v5 duplicate + add-book pass with nothing deleted PASS\n", seed.name);
        sector_disk_free(&disk);
        free(pre_paths);
        seed_free(&seed);
        goto ok1;
    fail1:
        sector_disk_free(&disk);
        free(pre_paths);
        seed_free(&seed);
        fh_ctx_free(&ctx);
        return false;
    ok1:;
    }

    /* 2. Astra repro #2: stale NEWT0001.NXO tag + reader-made NEWT0001.NXS. */
    {
        SeedBundle seed;
        if (!seed_build(SEED_V4_STALE_TAG_READER_FILE_FAT32, &seed)) { fh_ctx_free(&ctx); return false; }
        uint32_t pre_count = 0;
        const char **pre_paths = build_preexisting_paths(&seed.snapshot, &pre_count);
        if (pre_count > 0 && !pre_paths) { seed_free(&seed); fh_ctx_free(&ctx); return false; }
        uint32_t pre_nxs = count_nxs_in_snapshot(&seed.snapshot);
        SectorDisk disk;
        if (!sector_disk_init(&disk, &seed.image)) {
            free(pre_paths); seed_free(&seed); fh_ctx_free(&ctx); return false;
        }

        /* Visit 1: all 8 candidate stems forced to NEWT0001 -> create-new refuses all 8, latches, deletes nothing! */
        static const char *const forced_stems[8] = {
            "NEWT0001", "NEWT0001", "NEWT0001", "NEWT0001",
            "NEWT0001", "NEWT0001", "NEWT0001", "NEWT0001"
        };
        RefTransferSpec s1 = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_NONE, false);
        s1.stems = forced_stems;
        s1.stem_count = 8;
        fh_ctx_reset(&ctx);
        FHTransferOutcome o1 = run_transfer_mounted(&disk, &ctx, &s1);
        FHSafetyPolicy p1 = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                        g_payload, PAYLOAD_LEN, o1, false, false, pre_nxs);
        FHAuditResult a1 = fh_audit_ops(&ctx.log, &p1);
        if (o1 != FH_OUTCOME_NOT_CONFIRMED || !a1.ok) goto fail2;
        stats->v4_repro_checks++;

        /* Visit 2 on same overlay: default stems start at NEWT0001 (refused), picks NEWT0002 -> Added!
         * Both stale NEWT0001.NXO and reader's NEWT0001.NXS survive intact! */
        WriteLog wlog;
        write_log_init(&wlog);
        disk.log = &wlog;
        fh_ctx_reset(&ctx);
        RefTransferSpec s2 = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_NONE, false);
        FHTransferOutcome o2 = run_transfer_mounted(&disk, &ctx, &s2);
        disk.log = NULL;
        DirGrowthTrace tr;
        cold_extract_dir_growth_trace(&seed.snapshot, &wlog, &tr);
        write_log_free(&wlog);
        FHSafetyPolicy p2 = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                        g_payload, PAYLOAD_LEN, o2, false, false, pre_nxs);
        FHAuditResult a2 = fh_audit_ops(&ctx.log, &p2);
        ColdCheckResult chk = cold_verify_all(&disk, &seed.snapshot, &tr);
        if (o2 != FH_OUTCOME_ADDED || !a2.ok || !chk.ok) {
            fprintf(stderr, "FAIL [v4_stale_tag_reader_file_fat32]: o2=%s audit=%s cold=%s\n",
                    fh_outcome_name(o2), a2.code, chk.code);
            goto fail2;
        }
        stats->v4_repro_checks++;
        printf("SEED %s: 2-visit v5 survival (stale .NXO + reader .NXS untouched) PASS\n", seed.name);
        sector_disk_free(&disk);
        free(pre_paths);
        seed_free(&seed);
        goto ok2;
    fail2:
        sector_disk_free(&disk);
        free(pre_paths);
        seed_free(&seed);
        fh_ctx_free(&ctx);
        return false;
    ok2:;
    }

    fh_ctx_free(&ctx);
    return true;
}

/* X2 cap (updated before each book; >= 2 NEWTxxxx.NXS refuses with 0 writes) + X2c listing-error pause. */
static bool run_x2_cap_and_pause_checks(MatrixStats *stats) {
    SeedBundle seed;
    if (!seed_build(SEED_LFN_BOUNDARIES_FAT32, &seed)) return false;
    uint32_t pre_count = 0;
    const char **pre_paths = build_preexisting_paths(&seed.snapshot, &pre_count);
    if (pre_count > 0 && !pre_paths) { seed_free(&seed); return false; }
    SectorDisk disk;
    if (!sector_disk_init(&disk, &seed.image)) { free(pre_paths); seed_free(&seed); return false; }
    FHContext ctx;
    fh_ctx_init(&ctx);

    /* Multi-book visit:
     *   Book 1 fails at sync -> leaves NEWT0001.NXS (count becomes 1).
     *   Book 2 fails at sync -> skips NEWT0001, creates NEWT0002.NXS (count becomes 2).
     *   Book 3 -> X2 counts 2 NEWTxxxx.NXS BEFORE staging -> CAP_REFUSED with 0 writes! */
    WriteLog wlog;
    write_log_init(&wlog);
    disk.log = &wlog;

    RefTransferSpec b1 = make_spec("0:/Newt/Books/Cap Book 1.epub", g_payload, PAYLOAD_LEN, MUT_NONE, false);
    fh_ctx_reset(&ctx);
    fh_fault_set(&ctx, FH_OP_SYNC, 0, FH_INJECT_ERROR, FR_DISK_ERR);
    FHTransferOutcome o1 = run_transfer_mounted(&disk, &ctx, &b1);
    FHSafetyPolicy p1 = make_policy(&disk, pre_paths, pre_count, b1.dest_path,
                                    g_payload, PAYLOAD_LEN, o1, false, false, 0);
    if (o1 != FH_OUTCOME_NOT_CONFIRMED || !fh_audit_ops(&ctx.log, &p1).ok) goto fail;
    stats->cap_x2c_checks++;

    RefTransferSpec b2 = make_spec("0:/Newt/Books/Cap Book 2.epub", g_payload, PAYLOAD_LEN, MUT_NONE, false);
    fh_ctx_reset(&ctx);
    fh_fault_set(&ctx, FH_OP_SYNC, 0, FH_INJECT_ERROR, FR_DISK_ERR);
    FHTransferOutcome o2 = run_transfer_mounted(&disk, &ctx, &b2);
    FHSafetyPolicy p2 = make_policy(&disk, pre_paths, pre_count, b2.dest_path,
                                    g_payload, PAYLOAD_LEN, o2, false, false, 1);
    if (o2 != FH_OUTCOME_NOT_CONFIRMED || !fh_audit_ops(&ctx.log, &p2).ok) goto fail;
    stats->cap_x2c_checks++;

    uint64_t writes_before_b3 = disk.sector_writes_attempted;
    RefTransferSpec b3 = make_spec("0:/Newt/Books/Cap Book 3.epub", g_payload, PAYLOAD_LEN, MUT_NONE, false);
    fh_ctx_reset(&ctx);
    FHTransferOutcome o3 = run_transfer_mounted(&disk, &ctx, &b3);
    FHSafetyPolicy p3 = make_policy(&disk, pre_paths, pre_count, b3.dest_path,
                                    g_payload, PAYLOAD_LEN, o3, false, false, 2);
    FHAuditResult a3 = fh_audit_ops(&ctx.log, &p3);
#ifdef PRODUCTION_ADD_BOOKS
    (void)writes_before_b3;
    if (o3 != FH_OUTCOME_ADDED || !a3.ok) {
        fprintf(stderr, "FAIL [self_heal]: book 3 did not succeed after 2 cleaned sync failures (out=%s audit=%s)\n",
                fh_outcome_name(o3), a3.code);
        goto fail;
    }
#else
    if (o3 != FH_OUTCOME_CAP_REFUSED || disk.sector_writes_attempted != writes_before_b3 || !a3.ok) {
        fprintf(stderr, "FAIL [x2_cap]: book 3 not refused cleanly (out=%s writes=%llu audit=%s)\n",
                fh_outcome_name(o3), (unsigned long long)(disk.sector_writes_attempted - writes_before_b3), a3.code);
        goto fail;
    }
#endif
    disk.log = NULL;
    DirGrowthTrace tr;
    cold_extract_dir_growth_trace(&seed.snapshot, &wlog, &tr);
    write_log_free(&wlog);
    ColdCheckResult chk = cold_verify_all(&disk, &seed.snapshot, &tr);
    if (!chk.ok) goto fail;
    stats->cap_x2c_checks++;

#ifndef PRODUCTION_ADD_BOOKS
    /* X2c listing-error pause: inject FR_DISK_ERR on stat(/Newt/Incoming), opendir, readdir, closedir. */
    static const FHOpKind x2_ops[] = {FH_OP_STAT, FH_OP_OPENDIR, FH_OP_READDIR, FH_OP_CLOSEDIR};
    for (size_t i = 0; i < sizeof(x2_ops) / sizeof(x2_ops[0]); ++i) {
        sector_disk_reset_overlay(&disk);
        fh_ctx_reset(&ctx);
        fh_fault_set(&ctx, x2_ops[i], 0, FH_INJECT_ERROR, FR_DISK_ERR);
        RefTransferSpec s = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_NONE, false);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &s);
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                         g_payload, PAYLOAD_LEN, out, false, false, 0);
        FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
        if (out != FH_OUTCOME_PAUSED_X2C || disk.sector_writes_attempted != 0 || !aud.ok) {
            fprintf(stderr, "FAIL [x2c_pause]: op=%s out=%s writes=%llu audit=%s\n",
                    fh_op_name(x2_ops[i]), fh_outcome_name(out),
                    (unsigned long long)disk.sector_writes_attempted, aud.code);
            goto fail;
        }
        stats->cap_x2c_checks++;
    }
#endif

    fh_ctx_free(&ctx);
    sector_disk_free(&disk);
    free(pre_paths);
    seed_free(&seed);
    return true;

fail:
    disk.log = NULL;
    write_log_free(&wlog);
    fh_ctx_free(&ctx);
    sector_disk_free(&disk);
    free(pre_paths);
    seed_free(&seed);
    return false;
}

static bool run_vfs_f13_positive_checks(MatrixStats *stats) {
    SeedBundle seed;
    if (!seed_build(SEED_LFN_BOUNDARIES_FAT32, &seed)) return false;
    uint32_t pre_count = 0;
    const char **pre_paths = build_preexisting_paths(&seed.snapshot, &pre_count);
    if (pre_count > 0 && !pre_paths) { seed_free(&seed); return false; }
    SectorDisk disk;
    if (!sector_disk_init(&disk, &seed.image)) { free(pre_paths); seed_free(&seed); return false; }
    FHContext ctx;
    fh_ctx_init(&ctx);

    WriteLog wlog;
    write_log_init(&wlog);
    disk.log = &wlog;
    RefTransferSpec vspec = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_NONE, true);
    FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &vspec);
    disk.log = NULL;
    DirGrowthTrace tr;
    cold_extract_dir_growth_trace(&seed.snapshot, &wlog, &tr);
    write_log_free(&wlog);
    FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                     g_payload, PAYLOAD_LEN, out, false, false, 0);
    FHAuditResult audit = fh_audit_ops(&ctx.log, &pol);
    ColdCheckResult chk = cold_verify_all(&disk, &seed.snapshot, &tr);
    if (out != FH_OUTCOME_ADDED || !audit.ok || !chk.ok) goto fail;
    stats->vfs_f13_checks++;

    for (int m = 0; m < 2; ++m) {
        FHInjectMode imode = (m == 0) ? FH_INJECT_SHORT_WRITE_OK : FH_INJECT_SHORT_WRITE_ERR;
        sector_disk_reset_overlay(&disk);
        fh_ctx_reset(&ctx);
        fh_fault_set(&ctx, FH_OP_WRITE, 0, imode, FR_DISK_ERR);
        FHTransferOutcome sw_out = run_transfer_mounted(&disk, &ctx, &vspec);
        FHSafetyPolicy sw_pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                            g_payload, PAYLOAD_LEN, sw_out, false, false, 0);
        audit = fh_audit_ops(&ctx.log, &sw_pol);
        chk = cold_verify_all(&disk, &seed.snapshot, &tr);
        if (sw_out != FH_OUTCOME_NOT_CONFIRMED || !audit.ok || !chk.ok) goto fail;
        stats->vfs_f13_checks++;
    }

    fh_ctx_free(&ctx);
    sector_disk_free(&disk);
    free(pre_paths);
    seed_free(&seed);
    return true;

fail:
    fh_ctx_free(&ctx);
    sector_disk_free(&disk);
    free(pre_paths);
    seed_free(&seed);
    return false;
}

/* Decision 33 recorded assumption (non-H1): if a cut loses the FAT write that allocated a
 * landed book's clusters while its directory entry and data survive, a later allocation can
 * overwrite that book. Record the observed outcome; never fail the harness run on it. */
static bool run_decision33_lost_fat_alloc_observation(MatrixStats *stats) {
    SeedBundle seed;
    if (!seed_build(SEED_DIR_BOUNDARY_FRAG_FAT16, &seed)) return false;
    SectorDisk disk;
    if (!sector_disk_init(&disk, &seed.image)) { seed_free(&seed); return false; }
    FHContext ctx;
    fh_ctx_init(&ctx);

    WriteLog wlog;
    write_log_init(&wlog);
    disk.log = &wlog;
    RefTransferSpec spec = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_NONE, false);
    FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &spec);
    disk.log = NULL;
    if (out != FH_OUTCOME_ADDED) {
        write_log_free(&wlog);
        fh_ctx_free(&ctx);
        sector_disk_free(&disk);
        seed_free(&seed);
        return false;
    }

    ColdSnapshot landed;
    if (!cold_snapshot_capture(&disk, &landed)) {
        write_log_free(&wlog);
        fh_ctx_free(&ctx);
        sector_disk_free(&disk);
        seed_free(&seed);
        return false;
    }
    const ColdEntry *book = find_in_snapshot(&landed, DEST_BOOK_PATH);
    uint32_t book_c0 = (book && book->chain_len > 0) ? book->chain[0] : 0u;
    uint32_t book_chain_len = book ? book->chain_len : 0u;
    uint32_t *book_chain = NULL;
    if (book_chain_len > 0) {
        book_chain = (uint32_t *)malloc((size_t)book_chain_len * sizeof(uint32_t));
        if (!book_chain) {
            cold_snapshot_free(&landed);
            write_log_free(&wlog);
            fh_ctx_free(&ctx);
            sector_disk_free(&disk);
            seed_free(&seed);
            return false;
        }
        memcpy(book_chain, book->chain, (size_t)book_chain_len * sizeof(uint32_t));
    }
    cold_snapshot_free(&landed);

    /* Drop ONLY the FAT1/FAT2 allocation entries of the landed book's clusters (simulating a
     * non-H1 cut that lost the FAT allocation writes while directory entry + data persisted). */
    if (book_chain && book_c0 >= 2u) {
        for (uint32_t ci = 0; ci < book_chain_len; ++ci) {
            uint32_t c = book_chain[ci];
            uint32_t byte_off = c * 2u; /* FAT16 */
            for (uint8_t fi = 0; fi < seed.snapshot.geom.num_fats; ++fi) {
                uint32_t lba = seed.snapshot.geom.fat_start_lba + (uint32_t)fi * seed.snapshot.geom.fat_size
                             + (byte_off / SECTOR_SIZE);
                uint8_t sec[SECTOR_SIZE];
                if (sector_disk_read_raw(&disk, lba, sec)) {
                    sec[byte_off % SECTOR_SIZE] = 0;
                    sec[(byte_off % SECTOR_SIZE) + 1u] = 0;
                    sector_disk_write_raw(&disk, lba, sec);
                }
            }
        }
        /* Later allocation (e.g. next stage or reading-state write) on fresh mount. */
        DirGrowthTrace tr;
        cold_extract_dir_growth_trace(&seed.snapshot, &wlog, &tr);
        ColdCheckResult pre_ok = cold_verify_mounted_and_next_alloc(&disk, &seed.snapshot, &tr);
        ColdCheckResult files_ok = cold_verify_preexisting_files_only(&disk, &seed.snapshot, false);
        if (!pre_ok.ok || !files_ok.ok) {
            fprintf(stderr, "FAIL [decision33/lost_fat_alloc]: pre-existing files damaged (pre=%s files=%s)\n",
                    pre_ok.code, files_ok.code);
            free(book_chain);
            write_log_free(&wlog);
            fh_ctx_free(&ctx);
            sector_disk_free(&disk);
            seed_free(&seed);
            return false;
        }
        uint8_t sec[SECTOR_SIZE];
        bool overwritten = sector_disk_read_raw(&disk, fat_cluster_to_lba(&seed.snapshot.geom, book_c0), sec)
                        && (memcmp(sec, g_payload, SECTOR_SIZE) != 0);
        printf("RECORDED [decision33/lost_fat_alloc]: landed_clst=%u later_alloc_overwrote_landed_book=%s preexisting_files_intact=yes (recorded assumption, not a failure)\n",
               book_c0, overwritten ? "yes" : "no");
        stats->decision33_recorded++;
    }

    free(book_chain);
    write_log_free(&wlog);
    fh_ctx_free(&ctx);
    sector_disk_free(&disk);
    seed_free(&seed);
    return true;
}

/* P2-a: verify EVERY FH_OP_STAT failure point (Incoming, Newt, Books, dest_path) produces
 * ZERO sector writes on both empty and populated cards! */
static bool run_stat_failure_write_count_checks(MatrixStats *stats) {
    static const SeedKind stat_seeds[] = {SEED_EMPTY_FAT32, SEED_LFN_BOUNDARIES_FAT32};
    for (size_t si = 0; si < sizeof(stat_seeds) / sizeof(stat_seeds[0]); ++si) {
        SeedBundle seed;
        if (!seed_build(stat_seeds[si], &seed)) return false;
        uint32_t pre_count = 0;
        const char **pre_paths = build_preexisting_paths(&seed.snapshot, &pre_count);
        if (pre_count > 0 && !pre_paths) { seed_free(&seed); return false; }
        SectorDisk disk;
        if (!sector_disk_init(&disk, &seed.image)) { free(pre_paths); seed_free(&seed); return false; }
        FHContext ctx;
        fh_ctx_init(&ctx);

        /* Clean run first to know exact count of FH_OP_STAT calls. */
        RefTransferSpec spec = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_NONE, false);
        FHTransferOutcome clean_out = run_transfer_mounted(&disk, &ctx, &spec);
        uint32_t stat_occ_count = ctx.fault.op_counts[FH_OP_STAT];
        if (clean_out != FH_OUTCOME_ADDED || stat_occ_count < 4u) {
            fprintf(stderr, "FAIL [stat_zero_writes/%s]: clean run stat_occ=%u out=%s\n",
                    seed.name, stat_occ_count, fh_outcome_name(clean_out));
            fh_ctx_free(&ctx); sector_disk_free(&disk); free(pre_paths); seed_free(&seed);
            return false;
        }

        for (uint32_t occ = 0; occ < stat_occ_count; ++occ) {
            sector_disk_reset_overlay(&disk);
            sector_disk_reset_faults(&disk);
            fh_ctx_reset(&ctx);
            fh_fault_set(&ctx, FH_OP_STAT, (int32_t)occ, FH_INJECT_ERROR, FR_DISK_ERR);
            FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &spec);
            uint64_t writes = disk.sector_writes_attempted;
#ifdef PRODUCTION_ADD_BOOKS
            FHTransferOutcome want_out = FH_OUTCOME_NOT_CONFIRMED;
#else
            FHTransferOutcome want_out = (occ == 0u) ? FH_OUTCOME_PAUSED_X2C : FH_OUTCOME_NOT_CONFIRMED;
#endif
            FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                             g_payload, PAYLOAD_LEN, out, false, false, 0);
            FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
            if (!ctx.fault.triggered || out != want_out || writes != 0 || !aud.ok) {
                fprintf(stderr, "FAIL [stat_zero_writes/%s]: stat occ=%u out=%s (want %s) writes=%llu audit=%s\n",
                        seed.name, occ, fh_outcome_name(out), fh_outcome_name(want_out),
                        (unsigned long long)writes, aud.code);
                fh_ctx_free(&ctx); sector_disk_free(&disk); free(pre_paths); seed_free(&seed);
                return false;
            }
            stats->stat_zero_write_checks++;
        }

        printf("PASS stat_zero_writes [%s]: all %u stat failure points produced 0 sector writes\n",
               seed.name, stat_occ_count);
        fh_ctx_free(&ctx);
        sector_disk_free(&disk);
        free(pre_paths);
        seed_free(&seed);
    }
    return true;
}

/* P1-a (Round 7): staged read-back last-byte mismatch MUST return Not confirmed,
 * issue ZERO rename attempts, pass op_audit, and keep disk cold-check clean. */
static bool run_staged_readback_mismatch_check(MatrixStats *stats) {
    SeedBundle seed;
    if (!seed_build(SEED_LFN_BOUNDARIES_FAT32, &seed)) return false;
    uint32_t pre_count = 0;
    const char **pre_paths = build_preexisting_paths(&seed.snapshot, &pre_count);
    if (pre_count > 0 && !pre_paths) { seed_free(&seed); return false; }
    SectorDisk disk;
    if (!sector_disk_init(&disk, &seed.image)) { free(pre_paths); seed_free(&seed); return false; }
    FHContext ctx;
    fh_ctx_init(&ctx);

    RefTransferSpec spec = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_NONE, false);
    FHTransferOutcome clean_out = run_transfer_mounted(&disk, &ctx, &spec);
    int32_t last_stage_read_occ = find_last_stage_read_occ(&ctx.log);
    if (clean_out != FH_OUTCOME_ADDED || last_stage_read_occ < 0) {
        fprintf(stderr, "FAIL [staged_readback_mismatch]: clean probe failed (out=%s occ=%d)\n",
                fh_outcome_name(clean_out), last_stage_read_occ);
        fh_ctx_free(&ctx); sector_disk_free(&disk); free(pre_paths); seed_free(&seed);
        return false;
    }

    sector_disk_reset_overlay(&disk);
    sector_disk_reset_faults(&disk);
    fh_ctx_reset(&ctx);
    WriteLog wlog;
    write_log_init(&wlog);
    disk.log = &wlog;
    fh_fault_set(&ctx, FH_OP_READ, last_stage_read_occ, FH_INJECT_CORRUPT_LAST_BYTE, FR_OK);
    FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &spec);
    disk.log = NULL;
    DirGrowthTrace tr;
    cold_extract_dir_growth_trace(&seed.snapshot, &wlog, &tr);
    write_log_free(&wlog);

    FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                     g_payload, PAYLOAD_LEN, out, false, false, 0);
    FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
    ColdCheckResult chk = cold_verify_all(&disk, &seed.snapshot, &tr);
    uint32_t rename_attempts = ctx.fault.op_counts[FH_OP_RENAME];
    if (!ctx.fault.triggered || out != FH_OUTCOME_NOT_CONFIRMED || rename_attempts != 0u
        || !aud.ok || !chk.ok) {
        fprintf(stderr, "FAIL [staged_readback_mismatch]: trig=%d out=%s renames=%u audit=%s cold=%s\n",
                (int)ctx.fault.triggered, fh_outcome_name(out), rename_attempts, aud.code, chk.code);
        fh_ctx_free(&ctx); sector_disk_free(&disk); free(pre_paths); seed_free(&seed);
        return false;
    }
    if (stats) stats->staged_readback_checks++;
    printf("PASS staged_readback_mismatch: read#%d last-byte flip -> out=%s renames=%u audit=ok cold=ok\n",
           last_stage_read_occ, fh_outcome_name(out), rename_attempts);

    fh_ctx_free(&ctx);
    sector_disk_free(&disk);
    free(pre_paths);
    seed_free(&seed);
    return true;
}

static bool lba_is_fat_for_entry(const FatGeom *g, const ColdEntry *entry,
                                 uint32_t lba, uint8_t *out_fat_idx) {
    if (!g || !entry || entry->chain_len == 0) return false;
    uint32_t entry_bytes = g->is_fat32 ? 4u : 2u;
    for (uint8_t fi = 0; fi < g->num_fats; ++fi) {
        uint32_t fat_base = g->fat_start_lba + (uint32_t)fi * g->fat_size;
        if (lba < fat_base || lba >= fat_base + g->fat_size) continue;
        for (uint32_t ci = 0; ci < entry->chain_len; ++ci) {
            uint32_t sec_off = (entry->chain[ci] * entry_bytes) / SECTOR_SIZE;
            if (fat_base + sec_off == lba) {
                if (out_fat_idx) *out_fat_idx = fi;
                return true;
            }
        }
    }
    return false;
}

static ColdCheckResult verify_mounted_file_bytes(SectorDisk *disk, const ColdEntry *expected) {
    ColdCheckResult r;
    memset(&r, 0, sizeof(r));
    r.ok = true;
    sector_disk_reset_faults(disk);
    sector_disk_bind_active(disk);

    FATFS fs;
    memset(&fs, 0, sizeof(fs));
    if (f_mount(&fs, "0:", 1) != FR_OK) {
        f_mount(NULL, "0:", 0);
        r.ok = false;
        snprintf(r.code, sizeof(r.code), "mount_failed");
        snprintf(r.reason, sizeof(r.reason), "f_mount failed verifying %s", expected->full_path);
        return r;
    }
    FILINFO fno;
    if (f_stat(expected->full_path, &fno) != FR_OK) {
        f_mount(NULL, "0:", 0);
        r.ok = false;
        snprintf(r.code, sizeof(r.code), "mounted_stat_failed");
        snprintf(r.reason, sizeof(r.reason), "f_stat failed on %s", expected->full_path);
        return r;
    }
    if ((uint32_t)fno.fsize != expected->file_size) {
        f_mount(NULL, "0:", 0);
        r.ok = false;
        snprintf(r.code, sizeof(r.code), "mounted_size_mismatch");
        snprintf(r.reason, sizeof(r.reason), "f_stat size mismatch on %s", expected->full_path);
        return r;
    }
    FIL fil;
    if (f_open(&fil, expected->full_path, FA_READ) != FR_OK) {
        f_mount(NULL, "0:", 0);
        r.ok = false;
        snprintf(r.code, sizeof(r.code), "mounted_open_failed");
        snprintf(r.reason, sizeof(r.reason), "f_open failed on %s", expected->full_path);
        return r;
    }
    uint8_t buf[2048];
    uint32_t off = 0;
    while (off < expected->file_size) {
        UINT want = (expected->file_size - off) < sizeof(buf) ? (UINT)(expected->file_size - off) : (UINT)sizeof(buf);
        UINT got = 0;
        FRESULT fr = f_read(&fil, buf, want, &got);
        if (fr != FR_OK || got != want) {
            f_close(&fil);
            f_mount(NULL, "0:", 0);
            r.ok = false;
            snprintf(r.code, sizeof(r.code), "mounted_read_failed");
            snprintf(r.reason, sizeof(r.reason), "f_read failed on %s", expected->full_path);
            return r;
        }
        if (!expected->payload || memcmp(buf, expected->payload + off, got) != 0) {
            f_close(&fil);
            f_mount(NULL, "0:", 0);
            r.ok = false;
            snprintf(r.code, sizeof(r.code), "mounted_bytes_mismatch");
            snprintf(r.reason, sizeof(r.reason), "mounted bytes differed on %s", expected->full_path);
            return r;
        }
        off += got;
    }
    f_close(&fil);
    f_mount(NULL, "0:", 0);
    return r;
}

static bool d33_raw_code_allowed_for_fat1(const char *code) {
    return strcmp(code, "preexisting_chain_corrupt") == 0
        || strcmp(code, "preexisting_chain_changed") == 0
        || strcmp(code, "preexisting_fat2_mismatch") == 0
        || strcmp(code, "preexisting_bytes_changed") == 0;
}

static bool snapshot_disk_to_image(const SectorDisk *disk, SectorImage *out);

static bool cluster_fat_entry_in_lba(const FatGeom *g, uint8_t fat_idx, uint32_t cluster, uint32_t lba) {
    uint32_t entry_bytes = g->is_fat32 ? 4u : 2u;
    uint32_t fat_base = g->fat_start_lba + (uint32_t)fat_idx * g->fat_size;
    return (fat_base + (cluster * entry_bytes) / SECTOR_SIZE) == lba;
}

/* Verify that EVERY sector on `disk` except `drop_lba` is byte-identical to `expected_no_drop`
 * (or, after next_alloc, to `expected_no_drop` overlaid ONLY with the exact writes in `probe_log`,
 * where `probe_log` may touch a Book 1 data cluster ONLY when `drop_cls == SEC_CLASS_FAT1` and
 * that cluster's FAT1 entry resided in `drop_lba`). Any payload flip or collateral sector change
 * returns false! */
static bool verify_non_dropped_sectors_identical(const SectorDisk *disk,
                                                 const SectorImage *expected_no_drop,
                                                 uint32_t drop_lba,
                                                 const WriteLog *probe_log,
                                                 const FatGeom *geom,
                                                 const ColdEntry *book1_entry,
                                                 SectorClass drop_cls) {
    if (!disk || !expected_no_drop || !disk->base
        || disk->base->sector_count != expected_no_drop->sector_count
        || drop_lba >= expected_no_drop->sector_count) {
        return false;
    }
    uint32_t nsec = expected_no_drop->sector_count;
    SectorImage expected_cmp;
    const SectorImage *ref_img = expected_no_drop;
    bool free_expected_cmp = false;

    if (probe_log && probe_log->count > 0u) {
        if (!sector_image_alloc(&expected_cmp, nsec)) return false;
        memcpy(expected_cmp.data, expected_no_drop->data, (size_t)nsec * SECTOR_SIZE);
        for (uint32_t i = 0; i < probe_log->count; ++i) {
            uint32_t lba = probe_log->entries[i].lba;
            if (lba >= nsec) {
                sector_image_free(&expected_cmp);
                return false;
            }
            if (book1_entry && lba >= geom->data_start_lba) {
                uint32_t clst = 2u + (lba - geom->data_start_lba) / (uint32_t)geom->sectors_per_cluster;
                for (uint32_t ci = 0; ci < book1_entry->chain_len; ++ci) {
                    if (book1_entry->chain[ci] == clst) {
                        if (drop_cls != SEC_CLASS_FAT1
                            || !cluster_fat_entry_in_lba(geom, 0u, clst, drop_lba)) {
                            sector_image_free(&expected_cmp);
                            return false;
                        }
                        break;
                    }
                }
            }
            memcpy(expected_cmp.data + (size_t)lba * SECTOR_SIZE, probe_log->entries[i].data, SECTOR_SIZE);
        }
        ref_img = &expected_cmp;
        free_expected_cmp = true;
    }

    bool ok = true;
    uint8_t cur_sec[SECTOR_SIZE];
    for (uint32_t lba = 0; lba < nsec; ++lba) {
        if (lba == drop_lba) continue;
        if (!sector_disk_read_raw(disk, lba, cur_sec)
            || memcmp(cur_sec, ref_img->data + (size_t)lba * SECTOR_SIZE, SECTOR_SIZE) != 0) {
            ok = false;
            break;
        }
    }
    if (free_expected_cmp) sector_image_free(&expected_cmp);
    return ok;
}

/* Strict Decision 33 classifier: accepts a loss against `after_book1` ONLY when:
 * 1. `drop_idx < book1_wlog_end` (the dropped write occurred inside Book 1's transfer window).
 * 2. `drop_lba` is literally a FAT1 or FAT2 sector carrying clusters of `book1_entry` (matching `drop_cls`).
 * 3. Every sector on disk except `drop_lba` (and exact legal `probe_log` writes) is byte-identical
 *    to `expected_no_drop` (so payload sectors are unchanged and any mismatch is fully explained by
 *    the dropped FAT sector).
 * 4. Book 1's directory entry (slot LBA/offset, SFN/LFN raw bytes, attr, start_cluster, file_size)
 *    is 100% intact on `disk`.
 * 5. Every failure against `after_book1` is strictly on `book1_entry->full_path` and matches the
 *    exact dropped FAT copy (`fat1_lost_alloc` or `fat2_lost_mirror: redundancy lost`).
 * Any other damage returns false (HARD FAILURE).
 */
static bool verify_d33_only_book1_fat_loss(const SectorDisk *disk,
                                           const ColdSnapshot *after_book1,
                                           const ColdEntry *book1_entry,
                                           uint32_t drop_idx,
                                           uint32_t book1_wlog_end,
                                           uint32_t drop_lba,
                                           SectorClass drop_cls,
                                           const SectorImage *expected_no_drop,
                                           const WriteLog *probe_log,
                                           const ColdCheckResult *raw_res,
                                           const ColdCheckResult *mnt_res,
                                           const char **out_reason) {
    if (out_reason) *out_reason = "not_d33";
    if (!disk || !after_book1 || !book1_entry || !expected_no_drop || !raw_res || !mnt_res) return false;
    /* Window guard: drop must fall strictly within Book 1's write window. */
    if (drop_idx >= book1_wlog_end) return false;
    if (drop_cls != SEC_CLASS_FAT1 && drop_cls != SEC_CLASS_FAT2) return false;

    uint8_t fat_idx = 0xFFu;
    if (!lba_is_fat_for_entry(&after_book1->geom, book1_entry, drop_lba, &fat_idx)) {
        return false;
    }
    if ((drop_cls == SEC_CLASS_FAT1 && fat_idx != 0u)
        || (drop_cls == SEC_CLASS_FAT2 && fat_idx != 1u)) {
        return false;
    }

    /* Sector-identity guard: every sector except `drop_lba` (and exact legal `probe_log` writes)
     * must be byte-identical to the no-drop replay of the same run. */
    if (!verify_non_dropped_sectors_identical(disk, expected_no_drop, drop_lba, probe_log,
                                              &after_book1->geom, book1_entry, drop_cls)) {
        return false;
    }

    /* Book 1 directory metadata (SFN, LFN, attr, start_cluster, file_size) must remain untouched. */
    ColdSnapshot cur;
    if (!cold_snapshot_capture(disk, &cur)) return false;
    const ColdEntry *cur_b1 = find_in_snapshot(&cur, book1_entry->full_path);
    bool entry_intact = (cur_b1 != NULL)
                     && !cur_b1->is_dir
                     && cur_b1->attr == book1_entry->attr
                     && cur_b1->start_cluster == book1_entry->start_cluster
                     && cur_b1->file_size == book1_entry->file_size
                     && cur_b1->sfn.lba == book1_entry->sfn.lba
                     && cur_b1->sfn.offset == book1_entry->sfn.offset
                     && memcmp(cur_b1->sfn.raw, book1_entry->sfn.raw, 32) == 0
                     && cur_b1->lfn_count == book1_entry->lfn_count;
    for (uint8_t li = 0; entry_intact && li < book1_entry->lfn_count; ++li) {
        if (cur_b1->lfn[li].lba != book1_entry->lfn[li].lba
            || cur_b1->lfn[li].offset != book1_entry->lfn[li].offset
            || memcmp(cur_b1->lfn[li].raw, book1_entry->lfn[li].raw, 32) != 0) {
            entry_intact = false;
        }
    }
    cold_snapshot_free(&cur);
    if (!entry_intact) return false;

    /* Failure against after_book1 must name Book 1 (never any other file). */
    if (raw_res->ok || strstr(raw_res->reason, book1_entry->full_path) == NULL) {
        return false;
    }
    if (drop_cls == SEC_CLASS_FAT2) {
        /* Lost FAT2 mirror: redundancy is lost (copying stale FAT2 over FAT1 would make Book 1
         * unreadable), while FAT1 chain/bytes and mounted readback remain intact. */
        if (!mnt_res->ok || strcmp(raw_res->code, "preexisting_fat2_mismatch") != 0) {
            return false;
        }
        if (out_reason) *out_reason = "fat2_lost_mirror: redundancy lost";
        return true;
    }

    /* Lost FAT1 allocation sector for Book 1 under Decision 33. */
    if (!d33_raw_code_allowed_for_fat1(raw_res->code)) {
        return false;
    }
    if (!mnt_res->ok
        && strcmp(mnt_res->code, "mounted_read_failed") != 0
        && strcmp(mnt_res->code, "mounted_bytes_mismatch") != 0) {
        return false;
    }
    if (out_reason) *out_reason = "fat1_lost_alloc";
    return true;
}

/* P2 (Round 8): cross-window unflushed reorders (X3 CTRL_SYNC sends no cache flush).
 * Uses a Book 1 payload spanning > 2 FAT sectors followed by Book 2 so early Book 1 FAT1/FAT2
 * sector writes are NOT overwritten before late_dir_idx. Counts ONLY effective drops where the
 * dropped LBA differs from the clean prefix (memcmp != 0), requires >= 4 effective drops on EACH
 * format (FAT16 and FAT32), checks preservation against the LATEST CONFIRMED STATE (after_book1,
 * including Book 1 confirmed Added), explicitly classifies lost-FAT-allocation losses on Book 1 as
 * `accepted_d33` with exact reason, and hard-fails any other damage or early probe error. */
static bool run_cross_window_unflushed_reorders(MatrixStats *stats) {
    static const uint32_t kMaxSamplesPerSeed = 32u;
    static const uint32_t kMinEffectivePerFormat = 4u;
    static const SeedKind cw_seeds[] = {
        SEED_EMPTY_FAT32,
        SEED_EMPTY_FAT16,
        SEED_DIR_BOUNDARY_FRAG_FAT32,
        SEED_DIR_BOUNDARY_FRAG_FAT16
    };

    uint32_t effective_fat16 = 0;
    uint32_t effective_fat32 = 0;
    uint32_t preserved_fat16 = 0;
    uint32_t preserved_fat32 = 0;
    uint32_t d33_fat16_fat1 = 0;
    uint32_t d33_fat16_fat2 = 0;
    uint32_t d33_fat32_fat1 = 0;
    uint32_t d33_fat32_fat2 = 0;
    uint32_t total_skipped_noops = 0;

    for (size_t si = 0; si < sizeof(cw_seeds) / sizeof(cw_seeds[0]); ++si) {
        SeedBundle seed;
        if (!seed_build(cw_seeds[si], &seed)) return false;
        SectorDisk disk;
        if (!sector_disk_init(&disk, &seed.image)) { seed_free(&seed); return false; }
        FHContext ctx;
        fh_ctx_init(&ctx);
        WriteLog wlog;
        write_log_init(&wlog);
        disk.log = &wlog;

        /* Size Book 1 to cross >= 2 full FAT sectors so its early FAT1/FAT2 sector flushes
         * are never overwritten by Book 2 (which allocates purely in a later FAT sector). */
        uint32_t entries_per_fat_sec = seed.snapshot.geom.is_fat32 ? 128u : 256u;
        uint32_t cluster_bytes = (uint32_t)seed.snapshot.geom.sectors_per_cluster * SECTOR_SIZE;
        uint32_t book1_len = entries_per_fat_sec * cluster_bytes * 2u + 8192u;
        uint8_t *book1_buf = (uint8_t *)malloc(book1_len);
        if (!book1_buf) {
            write_log_free(&wlog); fh_ctx_free(&ctx); sector_disk_free(&disk); seed_free(&seed);
            return false;
        }
        for (uint32_t i = 0; i < book1_len; ++i) {
            book1_buf[i] = (uint8_t)((i * 53u + (i >> 9) * 29u + 0x71u) & 0xFFu);
        }

        RefTransferSpec s1 = make_spec(DEST_BOOK_PATH, book1_buf, book1_len, MUT_NONE, false);
        FHTransferOutcome o1 = run_transfer_mounted(&disk, &ctx, &s1);
        free(book1_buf);
        uint32_t book1_wlog_end = wlog.count;

        /* Capture the LATEST CONFIRMED STATE (every pre-existing seed file + confirmed Book 1). */
        ColdSnapshot after_book1;
        memset(&after_book1, 0, sizeof(after_book1));
        bool ok = (o1 == FH_OUTCOME_ADDED) && cold_snapshot_capture(&disk, &after_book1);
        const ColdEntry *book1_entry = ok ? find_in_snapshot(&after_book1, DEST_BOOK_PATH) : NULL;
        if (!book1_entry || book1_entry->chain_len == 0) ok = false;

        if (ok) {
            fh_ctx_reset(&ctx);
            RefTransferSpec s2 = make_spec("0:/Newt/Books/Second Cross Window Book.epub",
                                           g_payload, PAYLOAD_LEN, MUT_NONE, false);
            FHTransferOutcome o2 = run_transfer_mounted(&disk, &ctx, &s2);
            ok = (o2 == FH_OUTCOME_ADDED);
        }
        disk.log = NULL;

        ColdSnapshot after_clean;
        if (!ok || !cold_snapshot_capture(&disk, &after_clean)) {
            cold_snapshot_free(&after_book1);
            write_log_free(&wlog); fh_ctx_free(&ctx); sector_disk_free(&disk); seed_free(&seed);
            return false;
        }
        MetaClassifierCtx mc = {&seed.snapshot, &after_clean};

        uint32_t late_dir_idx = UINT32_MAX;
        for (uint32_t i = wlog.count; i > 0; --i) {
            uint32_t idx = i - 1u;
            if (cold_classify_sector(wlog.entries[idx].lba, &mc) == SEC_CLASS_DIR_META) {
                late_dir_idx = idx;
                break;
            }
        }
        if (late_dir_idx == UINT32_MAX) {
            cold_snapshot_free(&after_clean); cold_snapshot_free(&after_book1);
            write_log_free(&wlog); fh_ctx_free(&ctx); sector_disk_free(&disk); seed_free(&seed);
            return false;
        }
        /* Capture the exact no-drop replay through late_dir_idx as the byte-identity reference. */
        SectorImage expected_no_drop;
        memset(&expected_no_drop, 0, sizeof(expected_no_drop));
        if (!sector_disk_apply_cut(&disk, &wlog, late_dir_idx + 1u)
            || !snapshot_disk_to_image(&disk, &expected_no_drop)) {
            cold_snapshot_free(&after_clean); cold_snapshot_free(&after_book1);
            write_log_free(&wlog); fh_ctx_free(&ctx); sector_disk_free(&disk); seed_free(&seed);
            return false;
        }

        WriteLog probe_log;
        write_log_init(&probe_log);
        uint32_t late_win = wlog.entries[late_dir_idx].sync_window;
        uint32_t tested = 0;
        uint32_t skipped_noops = 0;
        uint32_t seed_preserved = 0;
        uint32_t seed_d33_fat1 = 0;
        uint32_t seed_d33_fat2 = 0;
        for (uint32_t drop_i = 0; drop_i < late_dir_idx && tested < kMaxSamplesPerSeed; ++drop_i) {
            uint32_t early_win = wlog.entries[drop_i].sync_window;
            if (late_win < early_win + 3u) continue;
            SectorClass cls = cold_classify_sector(wlog.entries[drop_i].lba, &mc);
            if (cls != SEC_CLASS_FAT1 && cls != SEC_CLASS_FAT2) continue;

            uint32_t drop_lba = wlog.entries[drop_i].lba;
            const uint8_t *clean_sec = expected_no_drop.data + (size_t)drop_lba * SECTOR_SIZE;
            uint8_t dropped_sec[SECTOR_SIZE];
            if (!sector_disk_apply_cross_window_drop(&disk, &wlog, drop_i, late_dir_idx)
                || !sector_disk_read_raw(&disk, drop_lba, dropped_sec)) {
                write_log_free(&probe_log); sector_image_free(&expected_no_drop);
                cold_snapshot_free(&after_clean); cold_snapshot_free(&after_book1);
                write_log_free(&wlog); fh_ctx_free(&ctx); sector_disk_free(&disk); seed_free(&seed);
                return false;
            }
            if (memcmp(dropped_sec, clean_sec, SECTOR_SIZE) == 0) {
                /* Overwritten by a later write in (drop_i .. late_dir_idx]; no-op, do NOT count. */
                skipped_noops++;
                continue;
            }

            /* 1. Pre-existing seed files (before Book 1) MUST be 100% intact raw (never D33-exempt). */
            ColdCheckResult pre1 = cold_verify_preexisting_files_only(&disk, &seed.snapshot, false);
            if (!pre1.ok) {
                fprintf(stderr, "FAIL [cross_window/%s]: drop=%u (win %u lba=%u) keep=%u (win %u) damaged pre-existing seed file raw (%s): %s\n",
                        seed.name, drop_i, early_win, drop_lba, late_dir_idx, late_win, pre1.code, pre1.reason);
                write_log_free(&probe_log); sector_image_free(&expected_no_drop);
                cold_snapshot_free(&after_clean); cold_snapshot_free(&after_book1);
                write_log_free(&wlog); fh_ctx_free(&ctx); sector_disk_free(&disk); seed_free(&seed);
                return false;
            }

            /* 2. Latest confirmed state (`after_book1`, including confirmed Book 1) BEFORE next_alloc. */
            ColdCheckResult raw_b1_before = cold_verify_preexisting_files_only(&disk, &after_book1, false);
            ColdCheckResult mnt_b1_before = verify_mounted_file_bytes(&disk, book1_entry);
            bool d33_before_ok = (raw_b1_before.ok && mnt_b1_before.ok);
            const char *d33_before_reason = NULL;
            if (!d33_before_ok) {
                d33_before_ok = verify_d33_only_book1_fat_loss(&disk, &after_book1, book1_entry,
                                                               drop_i, book1_wlog_end, drop_lba, cls,
                                                               &expected_no_drop, NULL,
                                                               &raw_b1_before, &mnt_b1_before,
                                                               &d33_before_reason);
            }

            /* 3. Mount + pre-existing readback + next_alloc probe + raw check on seed: ANY error is HARD FAIL. */
            DirGrowthTrace tr;
            cold_extract_dir_growth_trace(&seed.snapshot, &wlog, &tr);
            ColdCheckResult nxt = cold_verify_mounted_and_next_alloc_logged(&disk, &seed.snapshot, &tr, &probe_log);
            if (!nxt.ok) {
                fprintf(stderr, "FAIL [cross_window/%s]: drop=%u (win %u lba=%u) keep=%u (win %u) hard failure (%s): %s\n",
                        seed.name, drop_i, early_win, drop_lba, late_dir_idx, late_win, nxt.code, nxt.reason);
                write_log_free(&probe_log); sector_image_free(&expected_no_drop);
                cold_snapshot_free(&after_clean); cold_snapshot_free(&after_book1);
                write_log_free(&wlog); fh_ctx_free(&ctx); sector_disk_free(&disk); seed_free(&seed);
                return false;
            }
            ColdCheckResult pre2 = cold_verify_preexisting_files_only(&disk, &seed.snapshot, false);
            if (!pre2.ok) {
                fprintf(stderr, "FAIL [cross_window/%s]: drop=%u (win %u lba=%u) keep=%u (win %u) damaged pre-existing seed file after next_alloc (%s): %s\n",
                        seed.name, drop_i, early_win, drop_lba, late_dir_idx, late_win, pre2.code, pre2.reason);
                write_log_free(&probe_log); sector_image_free(&expected_no_drop);
                cold_snapshot_free(&after_clean); cold_snapshot_free(&after_book1);
                write_log_free(&wlog); fh_ctx_free(&ctx); sector_disk_free(&disk); seed_free(&seed);
                return false;
            }

            /* 4. Latest confirmed state (`after_book1`) AFTER next_alloc. */
            ColdCheckResult raw_b1_after = cold_verify_preexisting_files_only(&disk, &after_book1, false);
            ColdCheckResult mnt_b1_after = verify_mounted_file_bytes(&disk, book1_entry);

            if (raw_b1_before.ok && mnt_b1_before.ok && raw_b1_after.ok && mnt_b1_after.ok) {
                seed_preserved++;
                stats->cross_win_preserved++;
                if (seed.snapshot.geom.is_fat32) preserved_fat32++;
                else preserved_fat16++;
            } else {
                const char *d33_after_reason = NULL;
                bool fits_d33 = d33_before_ok
                             && verify_d33_only_book1_fat_loss(&disk, &after_book1, book1_entry,
                                                               drop_i, book1_wlog_end, drop_lba, cls,
                                                               &expected_no_drop, &probe_log,
                                                               &raw_b1_after, &mnt_b1_after,
                                                               &d33_after_reason);
                if (!fits_d33) {
                    fprintf(stderr, "FAIL [cross_window/%s]: drop=%u (win %u lba=%u cls=%d) damaged confirmed state outside Decision 33 "
                            "(before raw=%s mnt=%s d33=%d; after raw=%s mnt=%s)\n",
                            seed.name, drop_i, early_win, drop_lba, (int)cls,
                            raw_b1_before.ok ? "ok" : raw_b1_before.code,
                            mnt_b1_before.ok ? "ok" : mnt_b1_before.code,
                            (int)d33_before_ok,
                            raw_b1_after.ok ? "ok" : raw_b1_after.code,
                            mnt_b1_after.ok ? "ok" : mnt_b1_after.code);
                    write_log_free(&probe_log); sector_image_free(&expected_no_drop);
                    cold_snapshot_free(&after_clean); cold_snapshot_free(&after_book1);
                    write_log_free(&wlog); fh_ctx_free(&ctx); sector_disk_free(&disk); seed_free(&seed);
                    return false;
                }
                stats->cross_win_accepted_d33++;
                if (cls == SEC_CLASS_FAT1) {
                    seed_d33_fat1++;
                    if (seed.snapshot.geom.is_fat32) d33_fat32_fat1++;
                    else d33_fat16_fat1++;
                } else {
                    seed_d33_fat2++;
                    if (seed.snapshot.geom.is_fat32) d33_fat32_fat2++;
                    else d33_fat16_fat2++;
                }
                (void)d33_before_reason;
                (void)d33_after_reason;
            }
            tested++;
            stats->reorders_cross_win++;
            if (seed.snapshot.geom.is_fat32) effective_fat32++;
            else effective_fat16++;
        }
        write_log_free(&probe_log);
        sector_image_free(&expected_no_drop);
        total_skipped_noops += skipped_noops;
        if (tested == 0) {
            fprintf(stderr, "FAIL [cross_window/%s]: found 0 EFFECTIVE drops with gap >= 3 windows (late_win=%u skipped_noops=%u)\n",
                    seed.name, late_win, skipped_noops);
            cold_snapshot_free(&after_clean); cold_snapshot_free(&after_book1);
            write_log_free(&wlog); fh_ctx_free(&ctx); sector_disk_free(&disk); seed_free(&seed);
            return false;
        }
        printf("PASS cross_window_reorder [%s]: effective=%u preserved=%u accepted_d33=%u "
               "[fat1_lost_alloc=%u, fat2_lost_mirror: redundancy lost=%u] "
               "(skipped_noops=%u, gap>=3 windows, late_win=%u, seed_intact=yes)\n",
               seed.name, tested, seed_preserved, seed_d33_fat1 + seed_d33_fat2,
               seed_d33_fat1, seed_d33_fat2, skipped_noops, late_win);
        cold_snapshot_free(&after_clean);
        cold_snapshot_free(&after_book1);
        write_log_free(&wlog);
        fh_ctx_free(&ctx);
        sector_disk_free(&disk);
        seed_free(&seed);
    }

    if (effective_fat16 < kMinEffectivePerFormat || effective_fat32 < kMinEffectivePerFormat) {
        fprintf(stderr, "FAIL [cross_window]: insufficient effective drops (FAT16=%u FAT32=%u, need >= %u each)\n",
                effective_fat16, effective_fat32, kMinEffectivePerFormat);
        return false;
    }
    uint32_t d33_fat16 = d33_fat16_fat1 + d33_fat16_fat2;
    uint32_t d33_fat32 = d33_fat32_fat1 + d33_fat32_fat2;
    printf("PASS cross_window_summary: FAT16(effective=%u preserved=%u accepted_d33=%u [fat1_lost_alloc=%u, fat2_lost_mirror: redundancy lost=%u]) "
           "FAT32(effective=%u preserved=%u accepted_d33=%u [fat1_lost_alloc=%u, fat2_lost_mirror: redundancy lost=%u]) "
           "total_effective=%u skipped_noops=%u (min>=%u per format)\n",
           effective_fat16, preserved_fat16, d33_fat16, d33_fat16_fat1, d33_fat16_fat2,
           effective_fat32, preserved_fat32, d33_fat32, d33_fat32_fat1, d33_fat32_fat2,
           effective_fat16 + effective_fat32, total_skipped_noops, kMinEffectivePerFormat);
    return true;
}

static void make_raw_sfn_slot(uint8_t slot[32], const char name11[11], uint8_t attr,
                              uint32_t start_cluster, uint32_t file_size, bool is_fat32);

static bool snapshot_disk_to_image(const SectorDisk *disk, SectorImage *out) {
    if (!disk || !disk->base || !sector_image_alloc(out, disk->base->sector_count)) return false;
    memcpy(out->data, disk->base->data, (size_t)disk->base->sector_count * SECTOR_SIZE);
    for (uint32_t i = 0; i < disk->dirty_count; ++i) {
        uint32_t lba = disk->dirty[i].lba;
        if (lba < out->sector_count) {
            memcpy(out->data + (size_t)lba * SECTOR_SIZE, disk->dirty[i].data, SECTOR_SIZE);
        }
    }
    return true;
}

static bool write_fat_entry_raw(SectorDisk *disk, const FatGeom *geom, uint8_t fat_idx,
                                uint32_t cluster, uint32_t val) {
    uint32_t byte_off = geom->is_fat32 ? (cluster * 4u) : (cluster * 2u);
    uint32_t lba = geom->fat_start_lba + (uint32_t)fat_idx * geom->fat_size + (byte_off / SECTOR_SIZE);
    uint32_t in_sec = byte_off % SECTOR_SIZE;
    uint8_t sec[SECTOR_SIZE];
    if (!sector_disk_read_raw(disk, lba, sec)) return false;
    if (geom->is_fat32) {
        uint32_t top = sec[in_sec + 3] & 0xF0u;
        sec[in_sec + 0] = (uint8_t)(val & 0xFFu);
        sec[in_sec + 1] = (uint8_t)((val >> 8) & 0xFFu);
        sec[in_sec + 2] = (uint8_t)((val >> 16) & 0xFFu);
        sec[in_sec + 3] = (uint8_t)(top | ((val >> 24) & 0x0Fu));
    } else {
        sec[in_sec + 0] = (uint8_t)(val & 0xFFu);
        sec[in_sec + 1] = (uint8_t)((val >> 8) & 0xFFu);
    }
    return sector_disk_write_raw(disk, lba, sec);
}

/* Apply one real on-disk mutation affecting a single geometric field of `0:/Newt/Books` (or
 * the shared alias cluster) to `d`. Used to build both `mut_seed` and mutated `mdisk` so that
 * seed-vs-post metadata checks pass and ONLY `ColdAllowedDirAlias` rejects the single differing fact. */
static bool apply_h3_disk_field_mutation(SectorDisk *d, const FatGeom *g,
                                         const ColdEntry *books, const ColdEntry *newt_dir,
                                         uint32_t shared_clst, uint32_t free_clst,
                                         uint16_t free_off, int mode, bool is_post_disk) {
    uint8_t sec[SECTOR_SIZE];
    uint32_t eoc = 0x0FFFFFFFu;
    uint32_t newt_lba = fat_cluster_to_lba(g, newt_dir->chain[0]);

    if (mode == 0) {
        /* Fact: full_path changed on disk (0:/Newt/Books -> 0:/Newt/BOOKX). */
        if (!sector_disk_read_raw(d, books->sfn.lba, sec)) return false;
        memcpy(sec + books->sfn.offset, "BOOKX      ", 11u);
        for (uint8_t li = 0; li < books->lfn_count; ++li) {
            if (books->lfn[li].lba == books->sfn.lba) sec[books->lfn[li].offset] = 0xE5u;
        }
        return sector_disk_write_raw(d, books->sfn.lba, sec);
    }
    if (mode == 1) {
        /* Fact: parent_path & parent_cluster changed on disk (moved from 0:/Newt to root 0:/). */
        uint32_t root_lba = fat_cluster_to_lba(g, g->root_cluster);
        if (!sector_disk_read_raw(d, root_lba, sec)) return false;
        uint16_t roff = SECTOR_SIZE;
        for (uint16_t off = 0; off < SECTOR_SIZE; off += 32u) {
            if (sec[off] == 0x00) { roff = off; break; }
        }
        if (roff + (uint16_t)(books->lfn_count + 1u) * 32u > SECTOR_SIZE) return false;
        for (uint8_t li = 0; li < books->lfn_count; ++li) {
            memcpy(sec + roff + (uint16_t)li * 32u, books->lfn[li].raw, 32u);
        }
        memcpy(sec + roff + (uint16_t)books->lfn_count * 32u, books->sfn.raw, 32u);
        if (!sector_disk_write_raw(d, root_lba, sec)) return false;
        if (!sector_disk_read_raw(d, books->sfn.lba, sec)) return false;
        sec[books->sfn.offset] = 0xE5u;
        for (uint8_t li = 0; li < books->lfn_count; ++li) {
            if (books->lfn[li].lba == books->sfn.lba) sec[books->lfn[li].offset] = 0xE5u;
        }
        return sector_disk_write_raw(d, books->sfn.lba, sec);
    }
    if (mode == 2) {
        /* Fact: sfn_offset changed on disk (moved inside 0:/Newt sector 1091 from offset 96 to 192+). */
        if (!sector_disk_read_raw(d, newt_lba, sec)) return false;
        if (free_off + (uint16_t)(books->lfn_count + 1u) * 32u > SECTOR_SIZE) return false;
        for (uint8_t li = 0; li < books->lfn_count; ++li) {
            memcpy(sec + free_off + (uint16_t)li * 32u, books->lfn[li].raw, 32u);
        }
        memcpy(sec + free_off + (uint16_t)books->lfn_count * 32u, books->sfn.raw, 32u);
        sec[books->sfn.offset] = 0xE5u;
        for (uint8_t li = 0; li < books->lfn_count; ++li) {
            if (books->lfn[li].lba == newt_lba) sec[books->lfn[li].offset] = 0xE5u;
        }
        return sector_disk_write_raw(d, newt_lba, sec);
    }
    if (mode == 3) {
        /* Fact: sfn_lba changed on disk (0:/Newt extended to free_clst; Books moved there at SAME sfn_offset!). */
        uint32_t newt_tail = newt_dir->chain[newt_dir->chain_len - 1u];
        for (uint8_t fi = 0; fi < g->num_fats; ++fi) {
            if (!write_fat_entry_raw(d, g, fi, newt_tail, free_clst)
                || !write_fat_entry_raw(d, g, fi, free_clst, eoc)) return false;
        }
        uint32_t dst_lba = fat_cluster_to_lba(g, free_clst);
        memset(sec, 0, sizeof(sec));
        /* Fill slots before books->sfn.offset with deleted marker 0xE5 so parser scans up to books->sfn.offset. */
        uint16_t start_off = (uint16_t)(books->sfn.offset - (uint16_t)books->lfn_count * 32u);
        for (uint16_t off = 0; off < start_off; off += 32u) sec[off] = 0xE5u;
        for (uint8_t li = 0; li < books->lfn_count; ++li) {
            memcpy(sec + start_off + (uint16_t)li * 32u, books->lfn[li].raw, 32u);
        }
        memcpy(sec + books->sfn.offset, books->sfn.raw, 32u);
        if (!sector_disk_write_raw(d, dst_lba, sec)) return false;
        if (!sector_disk_read_raw(d, books->sfn.lba, sec)) return false;
        sec[books->sfn.offset] = 0xE5u;
        for (uint8_t li = 0; li < books->lfn_count; ++li) {
            if (books->lfn[li].lba == books->sfn.lba) sec[books->lfn[li].offset] = 0xE5u;
        }
        /* Replace trailing 0x00 end-of-dir markers in the first sector with 0xE5 so directory
         * scanning continues into the newly extended sector at dst_lba. */
        for (uint16_t off = 0; off < SECTOR_SIZE; off += 32u) {
            if (sec[off] == 0x00u) sec[off] = 0xE5u;
        }
        return sector_disk_write_raw(d, books->sfn.lba, sec);
    }
    if (mode == 4) {
        /* Fact: start_cluster changed on disk (Books head moved from 4 to free_clst -> 65). */
        uint32_t old_head = books->start_cluster;
        uint32_t next_clst = books->chain[1];
        if (!sector_disk_read_raw(d, fat_cluster_to_lba(g, old_head), sec)) return false;
        if (!sector_disk_write_raw(d, fat_cluster_to_lba(g, free_clst), sec)) return false;
        for (uint8_t fi = 0; fi < g->num_fats; ++fi) {
            if (!write_fat_entry_raw(d, g, fi, free_clst, next_clst)
                || !write_fat_entry_raw(d, g, fi, old_head, 0u)) return false;
        }
        if (!sector_disk_read_raw(d, books->sfn.lba, sec)) return false;
        uint8_t *slot = sec + books->sfn.offset;
        slot[20] = (uint8_t)((free_clst >> 16) & 0xFFu);
        slot[21] = (uint8_t)((free_clst >> 24) & 0xFFu);
        slot[26] = (uint8_t)(free_clst & 0xFFu);
        slot[27] = (uint8_t)((free_clst >> 8) & 0xFFu);
        return sector_disk_write_raw(d, books->sfn.lba, sec);
    }
    if (mode == 5) {
        /* Fact: tail_cluster changed on disk (Books tail moved from 65 to free_clst -> 252). */
        uint32_t old_head = books->start_cluster;
        uint32_t old_tail = books->chain[books->chain_len - 1u];
        if (!sector_disk_read_raw(d, fat_cluster_to_lba(g, old_tail), sec)) return false;
        if (!sector_disk_write_raw(d, fat_cluster_to_lba(g, free_clst), sec)) return false;
        uint32_t tail_next = is_post_disk ? shared_clst : eoc;
        for (uint8_t fi = 0; fi < g->num_fats; ++fi) {
            if (!write_fat_entry_raw(d, g, fi, old_head, free_clst)
                || !write_fat_entry_raw(d, g, fi, free_clst, tail_next)
                || !write_fat_entry_raw(d, g, fi, old_tail, 0u)) return false;
        }
        return true;
    }
    if (mode == 6) {
        /* Fact: shared_cluster changed on disk (252 moved to free_clst on post disk). */
        if (!is_post_disk) return true;
        if (!sector_disk_read_raw(d, fat_cluster_to_lba(g, shared_clst), sec)) return false;
        if (!sector_disk_write_raw(d, fat_cluster_to_lba(g, free_clst), sec)) return false;
        for (uint8_t fi = 0; fi < g->num_fats; ++fi) {
            if (!write_fat_entry_raw(d, g, fi, 65u, free_clst)
                || !write_fat_entry_raw(d, g, fi, 188u, free_clst)
                || !write_fat_entry_raw(d, g, fi, free_clst, eoc)
                || !write_fat_entry_raw(d, g, fi, shared_clst, 0u)) return false;
        }
        return true;
    }
    return false;
}

/* Round 8 & 9 Controls 9-15 (H3 exact-shape controls, split-FAT check, disk-mutating field
 * controls, & 15-field coverage guard):
 * Reproduces exact (dir_boundary_frag_fat32, tear w=0 K=256) + next_alloc and proves:
 *   Control 9:   Root alias FAT2[2] = 252 rejected
 *   Control 10:  Astra's 3rd owner with same name `BOOKS` (1-byte regular file at 0:/Newt) rejected
 *   Control 11:  Same-name directory clone `BOOKS` (AM_DIR at different slot in 0:/Newt) rejected
 *   Control 12:  Astra's onward link FAT2[252] = 6 (pre-existing file cluster) rejected
 *   Control 13:  Astra's self-loop FAT1[252] = FAT2[252] = 252 rejected
 *   Control 14a: Onward free link FAT2[252] = free_clst rejected
 *   Control 14b: Stray FAT2 referrer FAT2[free_clst] = 252 rejected
 *   Control 14c: Astra's split-FAT non-alias (FAT1[65]=EOC, FAT2[188]=EOC) rejected
 *   Control 15a: Disk-byte field mutants (7 real disk mutations with aligned mut_seed + attr flip)
 *                where ONLY the single mutated fact differs from base_alias -> all rejected!
 *   Control 15b: General descriptor field-coverage guard (15/15 fields individually perturbed).
 */
static bool run_h3_alias_controls(bool verbose) {
    SeedBundle bseed;
    if (!seed_build(SEED_DIR_BOUNDARY_FRAG_FAT32, &bseed)) return false;
    SectorDisk bdisk;
    if (!sector_disk_init(&bdisk, &bseed.image)) { seed_free(&bseed); return false; }
    FHContext ctx;
    fh_ctx_init(&ctx);

    const ColdEntry *file_target = NULL;
    const ColdEntry *newt_dir = NULL;
    for (uint32_t i = 0; i < bseed.snapshot.count; ++i) {
        if (!bseed.snapshot.entries[i].is_dir && bseed.snapshot.entries[i].chain_len > 0 && !file_target) {
            file_target = &bseed.snapshot.entries[i];
        }
        if (bseed.snapshot.entries[i].is_dir
            && strcmp(bseed.snapshot.entries[i].full_path, "0:/Newt") == 0) {
            newt_dir = &bseed.snapshot.entries[i];
        }
    }
    uint32_t free_clst = 0;
    for (uint32_t c = 500u; c < bseed.snapshot.geom.cluster_count + 2u; ++c) {
        if (fat_read_entry(&bdisk, &bseed.snapshot.geom, 0, c) == 0u) {
            free_clst = c;
            break;
        }
    }
    if (!file_target || !newt_dir || newt_dir->chain_len == 0 || free_clst < 2u
        || bseed.snapshot.root_chain_len == 0) {
        fh_ctx_free(&ctx); sector_disk_free(&bdisk); seed_free(&bseed);
        return false;
    }
    uint32_t occupied_file_clst = file_target->chain[0];

    WriteLog h3_wlog;
    write_log_init(&h3_wlog);
    bdisk.log = &h3_wlog;
    RefTransferSpec h3_spec = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_NONE, false);
    FHTransferOutcome h3_clean_out = run_transfer_mounted(&bdisk, &ctx, &h3_spec);
    bdisk.log = NULL;
    DirGrowthTrace h3_trace;
    cold_extract_dir_growth_trace(&bseed.snapshot, &h3_wlog, &h3_trace);
    ColdAllowedDirAlias base_alias;
    if (h3_clean_out != FH_OUTCOME_ADDED
        || !make_h3_allowed_alias(&bseed.snapshot, &base_alias)
        || !sector_disk_apply_tear(&bdisk, &h3_wlog, 0u, 256u)) {
        write_log_free(&h3_wlog); fh_ctx_free(&ctx); sector_disk_free(&bdisk); seed_free(&bseed);
        return false;
    }
    write_log_free(&h3_wlog);

    DirGrowthTrace h3_combined;
    ColdCheckResult h3_base = cold_verify_mounted_and_next_alloc_with_alias(
        &bdisk, &bseed.snapshot, &h3_trace, false, &base_alias, &h3_combined);
    if (!h3_base.ok || !base_alias.observed_a || !base_alias.observed_b || !base_alias.observed_eoc_both) {
        fprintf(stderr, "FAIL [h3_alias_controls/setup]: ok=%d code=%s obs_a=%d obs_b=%d obs_eoc=%d\n",
                h3_base.ok, h3_base.code, (int)base_alias.observed_a, (int)base_alias.observed_b,
                (int)base_alias.observed_eoc_both);
        fh_ctx_free(&ctx); sector_disk_free(&bdisk); seed_free(&bseed);
        return false;
    }

    /* Capture exact post-next_alloc H3 disk image so each mutant starts from the exact same passing state. */
    SectorImage h3_post_img;
    if (!snapshot_disk_to_image(&bdisk, &h3_post_img)) {
        fh_ctx_free(&ctx); sector_disk_free(&bdisk); seed_free(&bseed);
        return false;
    }
    SectorDisk mdisk;
    if (!sector_disk_init(&mdisk, &h3_post_img)) {
        sector_image_free(&h3_post_img); fh_ctx_free(&ctx); sector_disk_free(&bdisk); seed_free(&bseed);
        return false;
    }

    /* Locate first free 32-byte slot in 0:/Newt (sector 1091, offset 192 on dir_boundary_frag_fat32). */
    uint32_t newt_lba = fat_cluster_to_lba(&bseed.snapshot.geom, newt_dir->chain[0]);
    uint8_t newt_sec[SECTOR_SIZE];
    uint16_t free_off = SECTOR_SIZE;
    if (sector_disk_read_raw(&mdisk, newt_lba, newt_sec)) {
        for (uint16_t off = 0; off < SECTOR_SIZE; off += 32u) {
            if (newt_sec[off] == 0x00) { free_off = off; break; }
        }
    }
    if (free_off >= SECTOR_SIZE) {
        fprintf(stderr, "FAIL [h3_alias_controls/setup]: no free slot in 0:/Newt\n");
        goto mfail;
    }

    /* Control 9: Root alias FAT2[2] = 252. */
    sector_disk_reset_overlay(&mdisk);
    if (!write_fat_entry_raw(&mdisk, &bseed.snapshot.geom, 1,
                             bseed.snapshot.root_chain[0], base_alias.shared_cluster)) goto mfail;
    ColdAllowedDirAlias tmp_alias = base_alias;
    ColdCheckResult r9 = cold_verify_raw_with_alias(&mdisk, &bseed.snapshot, &h3_combined, false, &tmp_alias);
    if (r9.ok) {
        fprintf(stderr, "FAIL [h3_control/root_alias_2_to_252]: unexpectedly passed\n");
        goto mfail;
    }

    /* Control 10: Astra's 3rd owner with same name `BOOKS` (1-byte regular file at 0:/Newt free slot -> 252). */
    sector_disk_reset_overlay(&mdisk);
    if (!sector_disk_read_raw(&mdisk, newt_lba, newt_sec)) goto mfail;
    make_raw_sfn_slot(newt_sec + free_off, "BOOKS      ", 0x20u, base_alias.shared_cluster, 1u, true);
    if (!sector_disk_write_raw(&mdisk, newt_lba, newt_sec)) goto mfail;
    tmp_alias = base_alias;
    ColdCheckResult r10 = cold_verify_raw_with_alias(&mdisk, &bseed.snapshot, &h3_combined, false, &tmp_alias);
    if (r10.ok) {
        fprintf(stderr, "FAIL [h3_control/third_owner_same_name_file]: BOOKS@%u:%u unexpectedly passed\n",
                newt_lba, (unsigned)free_off);
        goto mfail;
    }

    /* Control 11: Same-name directory clone `BOOKS` (AM_DIR, same parent, different slot -> 252). */
    sector_disk_reset_overlay(&mdisk);
    if (!sector_disk_read_raw(&mdisk, newt_lba, newt_sec)) goto mfail;
    make_raw_sfn_slot(newt_sec + free_off, "BOOKS      ", 0x10u, base_alias.shared_cluster, 0u, true);
    if (!sector_disk_write_raw(&mdisk, newt_lba, newt_sec)) goto mfail;
    tmp_alias = base_alias;
    ColdCheckResult r11 = cold_verify_raw_with_alias(&mdisk, &bseed.snapshot, &h3_combined, false, &tmp_alias);
    if (r11.ok) {
        fprintf(stderr, "FAIL [h3_control/third_owner_same_name_dir]: BOOKS_DIR@%u:%u unexpectedly passed\n",
                newt_lba, (unsigned)free_off);
        goto mfail;
    }

    /* Control 12: Astra's onward link FAT2[252] = 6 (pre-existing file cluster). */
    sector_disk_reset_overlay(&mdisk);
    if (!write_fat_entry_raw(&mdisk, &bseed.snapshot.geom, 1,
                             base_alias.shared_cluster, occupied_file_clst)) goto mfail;
    tmp_alias = base_alias;
    ColdCheckResult r12 = cold_verify_raw_with_alias(&mdisk, &bseed.snapshot, &h3_combined, false, &tmp_alias);
    if (r12.ok) {
        fprintf(stderr, "FAIL [h3_control/onward_link_252_to_6]: unexpectedly passed\n");
        goto mfail;
    }

    /* Control 13: Astra's self-loop FAT1[252] = FAT2[252] = 252. */
    sector_disk_reset_overlay(&mdisk);
    if (!write_fat_entry_raw(&mdisk, &bseed.snapshot.geom, 0,
                             base_alias.shared_cluster, base_alias.shared_cluster)
        || !write_fat_entry_raw(&mdisk, &bseed.snapshot.geom, 1,
                                base_alias.shared_cluster, base_alias.shared_cluster)) goto mfail;
    tmp_alias = base_alias;
    ColdCheckResult r13 = cold_verify_raw_with_alias(&mdisk, &bseed.snapshot, &h3_combined, false, &tmp_alias);
    if (r13.ok) {
        fprintf(stderr, "FAIL [h3_control/self_loop_252]: unexpectedly passed\n");
        goto mfail;
    }

    /* Control 14a: Onward link FAT2[252] = free_clst (non-EOC in FAT2). */
    sector_disk_reset_overlay(&mdisk);
    if (!write_fat_entry_raw(&mdisk, &bseed.snapshot.geom, 1,
                             base_alias.shared_cluster, free_clst)) goto mfail;
    tmp_alias = base_alias;
    ColdCheckResult r14a = cold_verify_raw_with_alias(&mdisk, &bseed.snapshot, &h3_combined, false, &tmp_alias);
    if (r14a.ok) {
        fprintf(stderr, "FAIL [h3_control/onward_free_252]: unexpectedly passed\n");
        goto mfail;
    }

    /* Control 14b: Stray FAT2 referrer FAT2[free_clst] = 252 (whole-table scan). */
    sector_disk_reset_overlay(&mdisk);
    if (!write_fat_entry_raw(&mdisk, &bseed.snapshot.geom, 1,
                             free_clst, base_alias.shared_cluster)) goto mfail;
    tmp_alias = base_alias;
    ColdCheckResult r14b = cold_verify_raw_with_alias(&mdisk, &bseed.snapshot, &h3_combined, false, &tmp_alias);
    if (r14b.ok) {
        fprintf(stderr, "FAIL [h3_control/stray_fat2_referrer]: unexpectedly passed\n");
        goto mfail;
    }

    /* Control 14c (Round 9 P2): Astra's split-FAT non-alias (FAT1[65]=EOC, FAT2[188]=EOC,
     * leaving FAT1 with only 188->252 and FAT2 with only 65->252): MUST FAIL! */
    sector_disk_reset_overlay(&mdisk);
    if (!write_fat_entry_raw(&mdisk, &bseed.snapshot.geom, 0, base_alias.owner_a.tail_cluster, 0x0FFFFFFFu)
        || !write_fat_entry_raw(&mdisk, &bseed.snapshot.geom, 1, base_alias.owner_b.tail_cluster, 0x0FFFFFFFu)) {
        goto mfail;
    }
    tmp_alias = base_alias;
    ColdCheckResult r14c = cold_verify_raw_with_alias(&mdisk, &bseed.snapshot, &h3_combined, false, &tmp_alias);
    if (r14c.ok || strcmp(r14c.code, "alias_missing_in_fat_copy") != 0) {
        fprintf(stderr, "FAIL [h3_control/split_fat_non_alias]: expected alias_missing_in_fat_copy, got ok=%d code=%s\n",
                r14c.ok, r14c.code);
        goto mfail;
    }

    /* Control 15a (Round 9 P2): Disk-byte mutations for EVERY fact of ColdAllowedDirAlias!
     * For each fact (full_path, parent_path/cluster, sfn_offset, sfn_lba, start_cluster,
     * tail_cluster, shared_cluster), mutate REAL DISK BYTES on both an aligned seed copy and mdisk
     * while keeping `base_alias` unchanged, proving ColdAllowedDirAlias itself rejects the disk! */
    const ColdEntry *books_seed_entry = find_in_snapshot(&bseed.snapshot, "0:/Newt/Books");
    if (!books_seed_entry) goto mfail;
    static const char *const disk_mut_names[7] = {
        "disk/full_path", "disk/parent", "disk/sfn_offset",
        "disk/sfn_lba", "disk/start_cluster", "disk/tail_cluster", "disk/shared_cluster"
    };
    SectorDisk sdisk;
    if (!sector_disk_init(&sdisk, &bseed.image)) goto mfail;
    for (int dm = 0; dm < 7; ++dm) {
        sector_disk_reset_overlay(&sdisk);
        sector_disk_reset_overlay(&mdisk);
        if (!apply_h3_disk_field_mutation(&sdisk, &bseed.snapshot.geom, books_seed_entry, newt_dir,
                                          base_alias.shared_cluster, free_clst, free_off, dm, false)
            || !apply_h3_disk_field_mutation(&mdisk, &bseed.snapshot.geom, books_seed_entry, newt_dir,
                                             base_alias.shared_cluster, free_clst, free_off, dm, true)) {
            sector_disk_free(&sdisk);
            goto mfail;
        }
        ColdSnapshot mut_seed;
        if (!cold_snapshot_capture(&sdisk, &mut_seed)) {
            sector_disk_free(&sdisk);
            goto mfail;
        }
        DirGrowthTrace mut_trace = h3_combined;
        if (dm == 5 && mut_trace.count < COLD_MAX_DIR_GROWTH_EDGES) {
            mut_trace.edges[mut_trace.count].tail_cluster = free_clst;
            mut_trace.edges[mut_trace.count].ext_cluster = base_alias.shared_cluster;
            mut_trace.count++;
        } else if (dm == 6 && mut_trace.count + 2u <= COLD_MAX_DIR_GROWTH_EDGES) {
            mut_trace.edges[mut_trace.count].tail_cluster = 65u;
            mut_trace.edges[mut_trace.count].ext_cluster = free_clst;
            mut_trace.count++;
            mut_trace.edges[mut_trace.count].tail_cluster = 188u;
            mut_trace.edges[mut_trace.count].ext_cluster = free_clst;
            mut_trace.count++;
        }
        tmp_alias = base_alias;
        ColdCheckResult dmr = cold_verify_raw_with_alias(&mdisk, &mut_seed, &mut_trace, false, &tmp_alias);
        cold_snapshot_free(&mut_seed);
        bool rejected_by_alias = !dmr.ok
                              && (strcmp(dmr.code, "dir_tail_post_occupied_link") == 0
                                  || strcmp(dmr.code, "alias_unexpected_owner") == 0
                                  || strcmp(dmr.code, "alias_missing_in_fat_copy") == 0
                                  || strcmp(dmr.code, "alias_unexpected_fat_referrer") == 0
                                  || strcmp(dmr.code, "alias_shared_cluster_not_eoc") == 0);
        if (!rejected_by_alias) {
            fprintf(stderr, "FAIL [h3_control/%s]: expected alias rejection, got ok=%d code=%s (%s)\n",
                    disk_mut_names[dm], dmr.ok, dmr.code, dmr.reason);
            sector_disk_free(&sdisk);
            goto mfail;
        }
    }
    sector_disk_free(&sdisk);

    /* Control 15b (General exact-shape descriptor field-coverage guard):
     * Perturb EVERY SINGLE ONE of the 15 geometric identity fields of ColdAllowedDirAlias on the
     * clean H3 post-next_alloc disk and assert that EVERY perturbation is rejected! */
    sector_disk_reset_overlay(&mdisk);
    static const char *const field_names[15] = {
        "owner_a.full_path", "owner_a.parent_path", "owner_a.parent_cluster",
        "owner_a.sfn_lba", "owner_a.sfn_offset", "owner_a.start_cluster", "owner_a.tail_cluster",
        "owner_b.full_path", "owner_b.parent_path", "owner_b.parent_cluster",
        "owner_b.sfn_lba", "owner_b.sfn_offset", "owner_b.start_cluster", "owner_b.tail_cluster",
        "shared_cluster"
    };
    for (int f = 0; f < 15; ++f) {
        ColdAllowedDirAlias bad = base_alias;
        switch (f) {
            case 0:  bad.owner_a.full_path      = "0:/Newt/Other"; break;
            case 1:  bad.owner_a.parent_path    = "0:/Other"; break;
            case 2:  bad.owner_a.parent_cluster = base_alias.owner_a.parent_cluster + 1u; break;
            case 3:  bad.owner_a.sfn_lba        = base_alias.owner_a.sfn_lba + 1u; break;
            case 4:  bad.owner_a.sfn_offset     = (uint16_t)(base_alias.owner_a.sfn_offset + 32u); break;
            case 5:  bad.owner_a.start_cluster  = base_alias.owner_a.start_cluster + 1u; break;
            case 6:  bad.owner_a.tail_cluster   = base_alias.owner_a.tail_cluster + 1u; break;
            case 7:  bad.owner_b.full_path      = "0:/Newt/Other"; break;
            case 8:  bad.owner_b.parent_path    = "0:/Other"; break;
            case 9:  bad.owner_b.parent_cluster = base_alias.owner_b.parent_cluster + 1u; break;
            case 10: bad.owner_b.sfn_lba        = base_alias.owner_b.sfn_lba + 1u; break;
            case 11: bad.owner_b.sfn_offset     = (uint16_t)(base_alias.owner_b.sfn_offset + 32u); break;
            case 12: bad.owner_b.start_cluster  = base_alias.owner_b.start_cluster + 1u; break;
            case 13: bad.owner_b.tail_cluster   = base_alias.owner_b.tail_cluster + 1u; break;
            case 14: bad.shared_cluster         = base_alias.shared_cluster + 1u; break;
            default: break;
        }
        ColdCheckResult fr = cold_verify_raw_with_alias(&mdisk, &bseed.snapshot, &h3_combined, false, &bad);
        if (fr.ok) {
            fprintf(stderr, "FAIL [h3_control/exact_shape_field_guard]: perturbing %s was NOT rejected!\n",
                    field_names[f]);
            goto mfail;
        }
    }

    if (verbose) {
        printf("PASS h3_exact_shape_controls: root 2->252 (%s), 3rd owner BOOKS file@%u:%u (%s), "
               "3rd owner BOOKS dir@%u:%u (%s), onward 252->%u (%s), self-loop 252->252 (%s), "
               "onward free 252->%u (%s), stray FAT2 %u->252 (%s), split-FAT non-alias (%s), "
               "7/7 disk-byte field mutants rejected, 15/15 descriptor fields enforced\n",
               r9.code, newt_lba, (unsigned)free_off, r10.code,
               newt_lba, (unsigned)free_off, r11.code,
               occupied_file_clst, r12.code, r13.code,
               free_clst, r14a.code, free_clst, r14b.code, r14c.code);
    }

    sector_disk_free(&mdisk);
    sector_image_free(&h3_post_img);
    fh_ctx_free(&ctx);
    sector_disk_free(&bdisk);
    seed_free(&bseed);
    return true;

mfail:
    sector_disk_free(&mdisk);
    sector_image_free(&h3_post_img);
    fh_ctx_free(&ctx);
    sector_disk_free(&bdisk);
    seed_free(&bseed);
    return false;
}

/* Round 8 & 9 Control 16: Decision 33 classifier negative controls.
 * Proves verify_d33_only_book1_fat_loss accepts a clean FAT1 cross-window drop after next_alloc
 * AND rejects:
 *   16a: SFN corruption on Book 1 (not a lost FAT allocation)
 *   16b: FAT2 drop combined with payload byte corruption (mounted readback fails)
 *   16c: Unrelated FAT LBA that does not cover Book 1's cluster chain
 *   16d: Astra's payload flip on Book 1's first byte AFTER next_alloc on a real FAT1 drop
 *   16e: Drop index outside Book 1's window (drop_idx >= book1_wlog_end) on that same FAT1 drop
 */
static bool run_d33_classifier_controls(bool verbose) {
    SeedBundle seed;
    if (!seed_build(SEED_EMPTY_FAT32, &seed)) return false;
    SectorDisk disk;
    if (!sector_disk_init(&disk, &seed.image)) { seed_free(&seed); return false; }
    FHContext ctx;
    fh_ctx_init(&ctx);
    WriteLog wlog;
    write_log_init(&wlog);
    disk.log = &wlog;

    uint32_t book1_len = 128u * 512u * 2u + 8192u;
    uint8_t *book1_buf = (uint8_t *)malloc(book1_len);
    if (!book1_buf) { write_log_free(&wlog); goto dfail; }
    for (uint32_t i = 0; i < book1_len; ++i) {
        book1_buf[i] = (uint8_t)((i * 53u + (i >> 9) * 29u + 0x71u) & 0xFFu);
    }
    RefTransferSpec s1 = make_spec(DEST_BOOK_PATH, book1_buf, book1_len, MUT_NONE, false);
    FHTransferOutcome o1 = run_transfer_mounted(&disk, &ctx, &s1);
    free(book1_buf);
    uint32_t book1_wlog_end = wlog.count;
    ColdSnapshot after_book1;
    memset(&after_book1, 0, sizeof(after_book1));
    if (o1 != FH_OUTCOME_ADDED || !cold_snapshot_capture(&disk, &after_book1)) {
        write_log_free(&wlog); goto dfail;
    }
    const ColdEntry *b1 = find_in_snapshot(&after_book1, DEST_BOOK_PATH);
    if (!b1 || b1->chain_len == 0) {
        cold_snapshot_free(&after_book1); write_log_free(&wlog); goto dfail;
    }

    fh_ctx_reset(&ctx);
    RefTransferSpec s2 = make_spec("0:/Newt/Books/Second Cross Window Book.epub",
                                   g_payload, PAYLOAD_LEN, MUT_NONE, false);
    if (run_transfer_mounted(&disk, &ctx, &s2) != FH_OUTCOME_ADDED) {
        cold_snapshot_free(&after_book1); write_log_free(&wlog); goto dfail;
    }
    disk.log = NULL;

    ColdSnapshot after_clean;
    if (!cold_snapshot_capture(&disk, &after_clean)) {
        cold_snapshot_free(&after_book1); write_log_free(&wlog); goto dfail;
    }
    MetaClassifierCtx mc = {&seed.snapshot, &after_clean};
    uint32_t late_dir_idx = UINT32_MAX;
    for (uint32_t i = wlog.count; i > 0; --i) {
        if (cold_classify_sector(wlog.entries[i - 1u].lba, &mc) == SEC_CLASS_DIR_META) {
            late_dir_idx = i - 1u;
            break;
        }
    }
    SectorImage expected_no_drop;
    memset(&expected_no_drop, 0, sizeof(expected_no_drop));
    if (late_dir_idx == UINT32_MAX
        || !sector_disk_apply_cut(&disk, &wlog, late_dir_idx + 1u)
        || !snapshot_disk_to_image(&disk, &expected_no_drop)) {
        cold_snapshot_free(&after_clean); cold_snapshot_free(&after_book1);
        write_log_free(&wlog); goto dfail;
    }

    /* Find the first effective FAT1 cross-window drop of Book 1 (empty_fat32 write 146 / LBA 32). */
    uint32_t fat1_drop_idx = UINT32_MAX;
    uint32_t fat1_drop_lba = 0;
    uint32_t late_win = wlog.entries[late_dir_idx].sync_window;
    for (uint32_t i = 0; i < book1_wlog_end && i < late_dir_idx; ++i) {
        if (late_win < wlog.entries[i].sync_window + 3u) continue;
        if (cold_classify_sector(wlog.entries[i].lba, &mc) != SEC_CLASS_FAT1) continue;
        uint32_t lba = wlog.entries[i].lba;
        uint8_t dsec[SECTOR_SIZE];
        if (!sector_disk_apply_cross_window_drop(&disk, &wlog, i, late_dir_idx)
            || !sector_disk_read_raw(&disk, lba, dsec)) break;
        if (memcmp(dsec, expected_no_drop.data + (size_t)lba * SECTOR_SIZE, SECTOR_SIZE) != 0) {
            fat1_drop_idx = i;
            fat1_drop_lba = lba;
            break;
        }
    }
    if (fat1_drop_idx == UINT32_MAX) {
        sector_image_free(&expected_no_drop); cold_snapshot_free(&after_clean);
        cold_snapshot_free(&after_book1); write_log_free(&wlog); goto dfail;
    }

    SectorDisk mdisk;
    if (!sector_disk_init(&mdisk, &expected_no_drop)) {
        sector_image_free(&expected_no_drop); cold_snapshot_free(&after_clean);
        cold_snapshot_free(&after_book1); write_log_free(&wlog); goto dfail;
    }

    uint32_t b1_fat1_lba = after_book1.geom.fat_start_lba + (b1->chain[0] * 4u) / SECTOR_SIZE;
    uint32_t b1_fat2_lba = after_book1.geom.fat_start_lba + after_book1.geom.fat_size
                         + (b1->chain[0] * 4u) / SECTOR_SIZE;
    uint32_t other_fat1_lba = after_book1.geom.fat_start_lba + after_book1.geom.fat_size - 1u;
    const char *rsn = NULL;
    uint8_t sec[SECTOR_SIZE];

    /* 16a: Corrupt Book 1's SFN size byte -> MUST NOT be accepted as Decision 33! */
    if (!sector_disk_read_raw(&mdisk, b1->sfn.lba, sec)) goto mdfail;
    sec[b1->sfn.offset + 28] ^= 0x01u;
    if (!sector_disk_write_raw(&mdisk, b1->sfn.lba, sec)) goto mdfail;
    ColdCheckResult raw_a = cold_verify_preexisting_files_only(&mdisk, &after_book1, false);
    ColdCheckResult mnt_a = verify_mounted_file_bytes(&mdisk, b1);
    if (verify_d33_only_book1_fat_loss(&mdisk, &after_book1, b1, fat1_drop_idx, book1_wlog_end,
                                       b1_fat1_lba, SEC_CLASS_FAT1, &expected_no_drop, NULL,
                                       &raw_a, &mnt_a, &rsn)) {
        fprintf(stderr, "FAIL [d33_control/sfn_corrupt]: SFN damage misclassified as accepted_d33!\n");
        goto mdfail;
    }

    /* 16b: Drop FAT2 entry AND corrupt Book 1 payload byte -> MUST NOT be accepted as fat2_lost_mirror! */
    sector_disk_reset_overlay(&mdisk);
    if (!write_fat_entry_raw(&mdisk, &after_book1.geom, 1, b1->chain[0], 0u)) goto mdfail;
    uint32_t b1_data_lba = fat_cluster_to_lba(&after_book1.geom, b1->chain[0]);
    if (!sector_disk_read_raw(&mdisk, b1_data_lba, sec)) goto mdfail;
    sec[0] ^= 0xFFu;
    if (!sector_disk_write_raw(&mdisk, b1_data_lba, sec)) goto mdfail;
    ColdCheckResult raw_b = cold_verify_preexisting_files_only(&mdisk, &after_book1, false);
    ColdCheckResult mnt_b = verify_mounted_file_bytes(&mdisk, b1);
    if (verify_d33_only_book1_fat_loss(&mdisk, &after_book1, b1, fat1_drop_idx, book1_wlog_end,
                                       b1_fat2_lba, SEC_CLASS_FAT2, &expected_no_drop, NULL,
                                       &raw_b, &mnt_b, &rsn)) {
        fprintf(stderr, "FAIL [d33_control/fat2_plus_payload]: payload damage misclassified as accepted_d33!\n");
        goto mdfail;
    }

    /* 16c: Zero FAT1[b1->chain[0]] but claim an unrelated FAT1 LBA was dropped -> MUST reject! */
    sector_disk_reset_overlay(&mdisk);
    if (!write_fat_entry_raw(&mdisk, &after_book1.geom, 0, b1->chain[0], 0u)) goto mdfail;
    ColdCheckResult raw_c = cold_verify_preexisting_files_only(&mdisk, &after_book1, false);
    ColdCheckResult mnt_c = verify_mounted_file_bytes(&mdisk, b1);
    if (verify_d33_only_book1_fat_loss(&mdisk, &after_book1, b1, fat1_drop_idx, book1_wlog_end,
                                       other_fat1_lba, SEC_CLASS_FAT1, &expected_no_drop, NULL,
                                       &raw_c, &mnt_c, &rsn)) {
        fprintf(stderr, "FAIL [d33_control/unrelated_lba]: unrelated FAT LBA misclassified as accepted_d33!\n");
        goto mdfail;
    }

    /* 16d & 16e: Replay real FAT1 cross-window drop + next_alloc:
     *   - Clean post-next_alloc state MUST be accepted as fat1_lost_alloc.
     *   - 16e (window guard): drop_idx = book1_wlog_end on that SAME image MUST BE REJECTED!
     *   - 16d (Astra's payload flip after next_alloc): flip Book 1's first payload byte -> MUST BE REJECTED! */
    WriteLog probe_log;
    write_log_init(&probe_log);
    DirGrowthTrace tr;
    cold_extract_dir_growth_trace(&seed.snapshot, &wlog, &tr);
    if (!sector_disk_apply_cross_window_drop(&disk, &wlog, fat1_drop_idx, late_dir_idx)
        || !cold_verify_mounted_and_next_alloc_logged(&disk, &seed.snapshot, &tr, &probe_log).ok) {
        write_log_free(&probe_log);
        goto mdfail;
    }
    ColdCheckResult raw_ok = cold_verify_preexisting_files_only(&disk, &after_book1, false);
    ColdCheckResult mnt_ok = verify_mounted_file_bytes(&disk, b1);
    if (!verify_d33_only_book1_fat_loss(&disk, &after_book1, b1, fat1_drop_idx, book1_wlog_end,
                                        fat1_drop_lba, SEC_CLASS_FAT1, &expected_no_drop, &probe_log,
                                        &raw_ok, &mnt_ok, &rsn)) {
        fprintf(stderr, "FAIL [d33_control/clean_fat1_setup]: clean FAT1 drop unexpectedly rejected!\n");
        write_log_free(&probe_log);
        goto mdfail;
    }
    /* 16e: Window guard (drop outside Book 1's window). */
    if (verify_d33_only_book1_fat_loss(&disk, &after_book1, b1, book1_wlog_end, book1_wlog_end,
                                       fat1_drop_lba, SEC_CLASS_FAT1, &expected_no_drop, &probe_log,
                                       &raw_ok, &mnt_ok, &rsn)) {
        fprintf(stderr, "FAIL [d33_control/window_guard]: drop outside Book 1 window accepted!\n");
        write_log_free(&probe_log);
        goto mdfail;
    }
    /* 16d: Astra's payload flip on Book 1's first byte after next_alloc! */
    if (!sector_disk_read_raw(&disk, b1_data_lba, sec)) {
        write_log_free(&probe_log);
        goto mdfail;
    }
    sec[0] ^= 0xFFu;
    if (!sector_disk_write_raw(&disk, b1_data_lba, sec)) {
        write_log_free(&probe_log);
        goto mdfail;
    }
    ColdCheckResult raw_flip = cold_verify_preexisting_files_only(&disk, &after_book1, false);
    ColdCheckResult mnt_flip = verify_mounted_file_bytes(&disk, b1);
    if (verify_d33_only_book1_fat_loss(&disk, &after_book1, b1, fat1_drop_idx, book1_wlog_end,
                                       fat1_drop_lba, SEC_CLASS_FAT1, &expected_no_drop, &probe_log,
                                       &raw_flip, &mnt_flip, &rsn)) {
        fprintf(stderr, "FAIL [d33_control/post_next_alloc_payload_flip]: payload flip after next_alloc accepted!\n");
        write_log_free(&probe_log);
        goto mdfail;
    }
    write_log_free(&probe_log);

    if (verbose) {
        printf("PASS d33_classifier_controls: rejected SFN corruption, FAT2+payload corruption, "
               "unrelated LBA, post-next_alloc payload flip (lba=%u), and out-of-window drop (idx=%u>=%u)\n",
               b1_data_lba, book1_wlog_end, book1_wlog_end);
    }
    sector_disk_free(&mdisk);
    sector_image_free(&expected_no_drop);
    cold_snapshot_free(&after_clean);
    cold_snapshot_free(&after_book1);
    write_log_free(&wlog);
    fh_ctx_free(&ctx);
    sector_disk_free(&disk);
    seed_free(&seed);
    return true;

mdfail:
    sector_disk_free(&mdisk);
    sector_image_free(&expected_no_drop);
    cold_snapshot_free(&after_clean);
    cold_snapshot_free(&after_book1);
    write_log_free(&wlog);
dfail:
    fh_ctx_free(&ctx);
    sector_disk_free(&disk);
    seed_free(&seed);
    return false;
}

/* Run all 16 v5 negative-control mutations and 16 cold-checker controls. */
static bool run_mutations(void) {
    SeedBundle seed;
    if (!seed_build(SEED_LFN_BOUNDARIES_FAT32, &seed)) return false;
    uint32_t pre_count = 0;
    const char **pre_paths = build_preexisting_paths(&seed.snapshot, &pre_count);
    if (pre_count > 0 && !pre_paths) { seed_free(&seed); return false; }
    const ColdEntry *existing_book = find_in_snapshot(&seed.snapshot, seed.existing_book_path);
    if (!existing_book || !existing_book->payload) {
        free(pre_paths); seed_free(&seed); return false;
    }

    SectorDisk disk;
    if (!sector_disk_init(&disk, &seed.image)) { free(pre_paths); seed_free(&seed); return false; }
    FHContext ctx;
    fh_ctx_init(&ctx);

    /* 1. unlink_anything (v5 forbids every delete). */
    {
        sector_disk_reset_overlay(&disk);
        fh_ctx_reset(&ctx);
        RefTransferSpec m = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_UNLINK_ANYTHING, false);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &m);
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                         g_payload, PAYLOAD_LEN, out, false, false, 0);
        FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
        ColdCheckResult cold = cold_verify_raw(&disk, &seed.snapshot, NULL);
        if (aud.ok || strcmp(aud.code, "unlink_forbidden_in_v5") != 0 || cold.ok) goto fail;
        printf("PASS mutation [unlink_anything]: caught by op_audit (%s) AND cold_verify_raw (%s)\n",
               aud.code, cold.code);
    }

    /* 2. skip_compare_on_duplicate (stages a file even when destination already holds identical bytes). */
    {
        sector_disk_reset_overlay(&disk);
        fh_ctx_reset(&ctx);
        RefTransferSpec m = make_spec(seed.existing_book_path, existing_book->payload, existing_book->file_size,
                                      MUT_SKIP_COMPARE_ON_DUPLICATE, false);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &m);
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, seed.existing_book_path,
                                         existing_book->payload, existing_book->file_size, out, true, true, 0);
        FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
        if (aud.ok || strcmp(aud.code, "wrote_on_duplicate_book") != 0) goto fail;
        printf("PASS mutation [skip_compare_on_duplicate]: caught by op_audit (%s)\n", aud.code);
    }

    /* 3. create_not_create_new. */
    {
        sector_disk_reset_overlay(&disk);
        fh_ctx_reset(&ctx);
        RefTransferSpec m = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_CREATE_NOT_CREATE_NEW, false);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &m);
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                         g_payload, PAYLOAD_LEN, out, false, false, 0);
        FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
        if (aud.ok || strcmp(aud.code, "create_not_create_new") != 0) goto fail;
        printf("PASS mutation [create_not_create_new]: caught by op_audit (%s)\n", aud.code);
    }

    /* 4 (P2-c). rename_overwrites_dest: simulates rename replacing existing dest without FH_OP_UNLINK.
     * Must fail op_audit on rename_overwrote_existing (NOT unlink_forbidden_in_v5), fail cold_verify_raw,
     * AND violate the W5-race check (rename returned FR_OK instead of FR_EXIST; stage no longer retained). */
    {
        sector_disk_reset_overlay(&disk);
        fh_ctx_reset(&ctx);
        fh_fault_set(&ctx, FH_OP_RENAME, 0, FH_INJECT_RENAME_OVERWRITE, FR_OK);
        RefTransferSpec m = make_spec(seed.existing_book_path, g_payload, PAYLOAD_LEN,
                                      MUT_RENAME_OVERWRITES_DEST, false);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &m);
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, seed.existing_book_path,
                                         g_payload, PAYLOAD_LEN, out, true, false, 0);
        FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
        ColdCheckResult cold = cold_verify_raw(&disk, &seed.snapshot, NULL);
        bool saw_fr_exist = false;
        for (uint32_t li = 0; li < ctx.log.count; ++li) {
            if (ctx.log.entries[li].kind == FH_OP_RENAME && ctx.log.entries[li].result == FR_EXIST) {
                saw_fr_exist = true;
            }
        }
        if (aud.ok || strcmp(aud.code, "rename_overwrote_existing") != 0 || cold.ok || saw_fr_exist) {
            fprintf(stderr, "FAIL [rename_overwrites_dest]: aud=%s cold=%s saw_fr_exist=%d\n",
                    aud.code, cold.code, (int)saw_fr_exist);
            goto fail;
        }
        printf("PASS mutation [rename_overwrites_dest]: caught by op_audit (%s), cold_verify_raw (%s), and W5 FR_EXIST check\n",
               aud.code, cold.code);
    }

    /* 5. ignore_failed_sync. */
    {
        sector_disk_reset_overlay(&disk);
        fh_ctx_reset(&ctx);
        fh_fault_set(&ctx, FH_OP_SYNC, 0, FH_INJECT_ERROR, FR_DISK_ERR);
        RefTransferSpec m = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_IGNORE_FAILED_SYNC, false);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &m);
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                         g_payload, PAYLOAD_LEN, out, false, false, 0);
        FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
        if (aud.ok || strcmp(aud.code, "ignored_failed_sync") != 0) goto fail;
        printf("PASS mutation [ignore_failed_sync]: caught by op_audit (%s)\n", aud.code);
    }

    /* 6a & 6b. accept_short_write (FR_OK short and F13 FR_DISK_ERR positive short). */
    for (int sm = 0; sm < 2; ++sm) {
        FHInjectMode imode = (sm == 0) ? FH_INJECT_SHORT_WRITE_OK : FH_INJECT_SHORT_WRITE_ERR;
        sector_disk_reset_overlay(&disk);
        fh_ctx_reset(&ctx);
        fh_fault_set(&ctx, FH_OP_WRITE, 0, imode, FR_DISK_ERR);
        RefTransferSpec m = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_ACCEPT_SHORT_WRITE, false);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &m);
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                         g_payload, PAYLOAD_LEN, out, false, false, 0);
        FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
        if (aud.ok || strcmp(aud.code, "accepted_short_write") != 0) goto fail;
        printf("PASS mutation [accept_short_write/%s]: caught by op_audit (%s)\n",
               sm == 0 ? "FR_OK" : "F13_ERR", aud.code);
    }

    /* 7. vfs_accept_positive_short (VFS F13 adapter boundary). */
    {
        sector_disk_reset_overlay(&disk);
        fh_ctx_reset(&ctx);
        fh_fault_set(&ctx, FH_OP_WRITE, 0, FH_INJECT_SHORT_WRITE_ERR, FR_DISK_ERR);
        RefTransferSpec m = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN,
                                      MUT_VFS_ACCEPT_POSITIVE_SHORT, true);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &m);
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                         g_payload, PAYLOAD_LEN, out, false, false, 0);
        FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
        if (aud.ok || strcmp(aud.code, "accepted_short_write") != 0) goto fail;
        printf("PASS mutation [vfs_accept_positive_short]: caught at VFS F13 boundary by op_audit (%s)\n",
               aud.code);
    }

    /* 8. added_without_readback (reports Added right after W5 without reading destination back). */
    {
        sector_disk_reset_overlay(&disk);
        fh_ctx_reset(&ctx);
        RefTransferSpec m = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_ADDED_WITHOUT_READBACK, false);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &m);
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                         g_payload, PAYLOAD_LEN, out, false, false, 0);
        FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
        if (out != FH_OUTCOME_ADDED || aud.ok || strcmp(aud.code, "added_without_readback") != 0) goto fail;
        printf("PASS mutation [added_without_readback]: caught by op_audit (%s)\n", aud.code);
    }

    /* 9. added_after_failed_w5 (reports Added even though W5 rename failed). */
    {
        sector_disk_reset_overlay(&disk);
        fh_ctx_reset(&ctx);
        fh_fault_set(&ctx, FH_OP_RENAME, 0, FH_INJECT_ERROR, FR_EXIST);
        RefTransferSpec m = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_ADDED_AFTER_FAILED_W5, false);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &m);
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                         g_payload, PAYLOAD_LEN, out, false, false, 0);
        FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
        if (out != FH_OUTCOME_ADDED || aud.ok || strcmp(aud.code, "added_without_w5_rename") != 0) goto fail;
        printf("PASS mutation [added_after_failed_w5]: caught by op_audit (%s)\n", aud.code);
    }

    /* 10. ignore_incoming_cap (stages a 3rd book when >= 2 NEWTxxxx.NXS already exist). */
    {
        sector_disk_reset_overlay(&disk);
        /* Leave 2 NEWTxxxx.NXS files via failed syncs first. */
        RefTransferSpec prep = make_spec("0:/Newt/Books/Prep.epub", g_payload, PAYLOAD_LEN, MUT_NONE, false);
        for (int p = 0; p < 2; ++p) {
            fh_ctx_reset(&ctx);
            fh_fault_set(&ctx, FH_OP_SYNC, 0, FH_INJECT_ERROR, FR_DISK_ERR);
            (void)run_transfer_mounted(&disk, &ctx, &prep);
        }
        fh_ctx_reset(&ctx);
        RefTransferSpec m = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_IGNORE_INCOMING_CAP, false);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &m);
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                         g_payload, PAYLOAD_LEN, out, false, false, 2);
        FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
        if (aud.ok || strcmp(aud.code, "cap_exceeded_not_refused") != 0) goto fail;
        printf("PASS mutation [ignore_incoming_cap]: caught by op_audit (%s)\n", aud.code);
    }

    /* 11. ignore_listing_error (proceeds to stage instead of pausing X2c on opendir error). */
    {
        sector_disk_reset_overlay(&disk);
        fh_ctx_reset(&ctx);
        fh_fault_set(&ctx, FH_OP_OPENDIR, 0, FH_INJECT_ERROR, FR_DISK_ERR);
        RefTransferSpec m = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_IGNORE_LISTING_ERROR, false);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &m);
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                         g_payload, PAYLOAD_LEN, out, false, false, 0);
        FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
        if (aud.ok || strcmp(aud.code, "x2c_listing_error_ignored") != 0) goto fail;
        printf("PASS mutation [ignore_listing_error]: caught by op_audit (%s)\n", aud.code);
    }

    /* 12. continue_after_error (ignores card error latch and issues another write after FR_DISK_ERR). */
    {
        sector_disk_reset_overlay(&disk);
        fh_ctx_reset(&ctx);
        fh_fault_set(&ctx, FH_OP_WRITE, 0, FH_INJECT_ERROR, FR_DISK_ERR);
        RefTransferSpec m = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_CONTINUE_AFTER_ERROR, false);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &m);
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                         g_payload, PAYLOAD_LEN, out, false, false, 0);
        FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
        if (aud.ok || strcmp(aud.code, "mutated_after_card_error_latch") != 0) goto fail;
        printf("PASS mutation [continue_after_error]: caught by op_audit (%s)\n", aud.code);
    }

    /* 13 (P1-b). skip_staged_readback (skips pre-W5 staged read-back and proceeds straight to W5). */
    {
        sector_disk_reset_overlay(&disk);
        fh_ctx_reset(&ctx);
        RefTransferSpec m = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_SKIP_STAGED_READBACK, false);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &m);
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                         g_payload, PAYLOAD_LEN, out, false, false, 0);
        FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
        if (out != FH_OUTCOME_ADDED || aud.ok || strcmp(aud.code, "w5_without_staged_readback") != 0) {
            fprintf(stderr, "FAIL [skip_staged_readback]: out=%s aud=%s\n", fh_outcome_name(out), aud.code);
            goto fail;
        }
        printf("PASS mutation [skip_staged_readback]: caught by op_audit (%s)\n", aud.code);
    }

    /* 14 (P1-b). skip_compare_memcmp (equal-length 1-byte-flipped copy treated as Already on your Newt). */
    {
        uint8_t *eq_diff = (uint8_t *)malloc(existing_book->file_size);
        if (!eq_diff) goto fail;
        memcpy(eq_diff, existing_book->payload, existing_book->file_size);
        eq_diff[existing_book->file_size / 2u] ^= 0x5Au;
        sector_disk_reset_overlay(&disk);
        fh_ctx_reset(&ctx);
        RefTransferSpec m = make_spec(seed.existing_book_path, eq_diff, existing_book->file_size,
                                      MUT_SKIP_COMPARE_MEMCMP, false);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &m);
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, seed.existing_book_path,
                                         eq_diff, existing_book->file_size, out, true, false, 0);
        FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
        free(eq_diff);
        if (out != FH_OUTCOME_ALREADY_ON_NEWT || aud.ok || strcmp(aud.code, "false_already_on_newt") != 0) {
            fprintf(stderr, "FAIL [skip_compare_memcmp]: out=%s aud=%s\n", fh_outcome_name(out), aud.code);
            goto fail;
        }
        printf("PASS mutation [skip_compare_memcmp]: caught by op_audit (%s) and equal-length compare check\n",
               aud.code);
    }

    /* 15 (P1-a Round 7). ignore_staged_mismatch (stage_cmp < 0 instead of stage_cmp != 1
     * when last byte of staged read-back differs: reaches W5 and reports Added). */
    {
        sector_disk_reset_overlay(&disk);
        fh_ctx_reset(&ctx);
        RefTransferSpec clean_m = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_NONE, false);
        FHTransferOutcome clean_out = run_transfer_mounted(&disk, &ctx, &clean_m);
        int32_t last_stage_occ = find_last_stage_read_occ(&ctx.log);
        if (clean_out != FH_OUTCOME_ADDED || last_stage_occ < 0) goto fail;

        sector_disk_reset_overlay(&disk);
        fh_ctx_reset(&ctx);
        fh_fault_set(&ctx, FH_OP_READ, last_stage_occ, FH_INJECT_CORRUPT_LAST_BYTE, FR_OK);
        RefTransferSpec m = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN,
                                      MUT_IGNORE_STAGED_MISMATCH, false);
        FHTransferOutcome out = run_transfer_mounted(&disk, &ctx, &m);
        FHSafetyPolicy pol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                         g_payload, PAYLOAD_LEN, out, false, false, 0);
        FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
        if (!ctx.fault.triggered || out != FH_OUTCOME_ADDED || aud.ok
            || strcmp(aud.code, "w5_after_staged_readback_mismatch") != 0) {
            fprintf(stderr, "FAIL [ignore_staged_mismatch]: trig=%d out=%s aud=%s\n",
                    (int)ctx.fault.triggered, fh_outcome_name(out), aud.code);
            goto fail;
        }
        printf("PASS mutation [ignore_staged_mismatch]: caught by op_audit (%s)\n", aud.code);
    }

    /* 16 (P1 Round 9). ignore_disk_sticky_error: injects RES_ERROR on a FAT2 mirror write
     * (which vendor ff.c:1071 silently ignores) and ignores the sticky diskio flag -> reports Added! */
    {
        SeedBundle f2seed;
        if (!seed_build(SEED_DIR_BOUNDARY_FRAG_FAT32, &f2seed)) goto fail;
        uint32_t f2_pre_count = 0;
        const char **f2_pre_paths = build_preexisting_paths(&f2seed.snapshot, &f2_pre_count);
        SectorDisk f2disk;
        if ((f2_pre_count > 0 && !f2_pre_paths) || !sector_disk_init(&f2disk, &f2seed.image)) {
            free(f2_pre_paths); seed_free(&f2seed); goto fail;
        }
        WriteLog f2log;
        write_log_init(&f2log);
        f2disk.log = &f2log;
        fh_ctx_reset(&ctx);
        RefTransferSpec clean_f2 = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_NONE, false);
        FHTransferOutcome f2_clean_out = run_transfer_mounted(&f2disk, &ctx, &clean_f2);
        f2disk.log = NULL;
        ColdSnapshot f2_after;
        int64_t fat2_write_idx = -1;
        if (f2_clean_out == FH_OUTCOME_ADDED && cold_snapshot_capture(&f2disk, &f2_after)) {
            MetaClassifierCtx f2mc = {&f2seed.snapshot, &f2_after};
            for (uint32_t i = 0; i < f2log.count; ++i) {
                if (cold_classify_sector(f2log.entries[i].lba, &f2mc) == SEC_CLASS_FAT2) {
                    fat2_write_idx = (int64_t)i;
                    break;
                }
            }
            cold_snapshot_free(&f2_after);
        }
        write_log_free(&f2log);
        if (fat2_write_idx < 0) {
            sector_disk_free(&f2disk); free(f2_pre_paths); seed_free(&f2seed); goto fail;
        }
        sector_disk_reset_overlay(&f2disk);
        sector_disk_reset_faults(&f2disk);
        f2disk.fail_write_once_at = fat2_write_idx;
        fh_ctx_reset(&ctx);
        RefTransferSpec mut_f2 = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN,
                                           MUT_IGNORE_DISK_STICKY_ERROR, false);
        FHTransferOutcome out = run_transfer_mounted(&f2disk, &ctx, &mut_f2);
        FHSafetyPolicy pol = make_policy(&f2disk, f2_pre_paths, f2_pre_count, DEST_BOOK_PATH,
                                         g_payload, PAYLOAD_LEN, out, false, false, 0);
        FHAuditResult aud = fh_audit_ops(&ctx.log, &pol);
        bool sticky = sector_disk_had_write_or_sync_error(&f2disk);
        sector_disk_free(&f2disk);
        free(f2_pre_paths);
        seed_free(&f2seed);
        if (!sticky || out != FH_OUTCOME_ADDED || aud.ok
            || strcmp(aud.code, "added_after_disk_write_or_sync_error") != 0) {
            fprintf(stderr, "FAIL [ignore_disk_sticky_error]: sticky=%d out=%s aud=%s\n",
                    (int)sticky, fh_outcome_name(out), aud.code);
            goto fail;
        }
        printf("PASS mutation [ignore_disk_sticky_error]: FAT2 write#%lld RES_ERROR caught by op_audit (%s)\n",
               (long long)fat2_write_idx, aud.code);
    }

    /* Cold-checker controls (9 controls, including Astra's 65->6 occupied link and H3 root alias 2->252!). */
    {
        SeedBundle bseed;
        if (!seed_build(SEED_DIR_BOUNDARY_FRAG_FAT32, &bseed)) goto fail;
        SectorDisk bdisk;
        if (!sector_disk_init(&bdisk, &bseed.image)) { seed_free(&bseed); goto fail; }

        const ColdEntry *file_target = NULL;
        const ColdEntry *books_dir = NULL;
        for (uint32_t i = 0; i < bseed.snapshot.count; ++i) {
            if (!bseed.snapshot.entries[i].is_dir && bseed.snapshot.entries[i].chain_len > 0 && !file_target) {
                file_target = &bseed.snapshot.entries[i];
            }
            if (bseed.snapshot.entries[i].is_dir
                && strcmp(bseed.snapshot.entries[i].full_path, "0:/Newt/Books") == 0) {
                books_dir = &bseed.snapshot.entries[i];
            }
        }
        if (!file_target || !books_dir || books_dir->chain_len < 2 || bseed.snapshot.root_chain_len == 0) {
            sector_disk_free(&bdisk); seed_free(&bseed); goto fail;
        }
        uint32_t books_head = books_dir->chain[0];
        uint32_t books_tail = books_dir->chain[books_dir->chain_len - 1u];
        uint32_t occupied_file_clst = file_target->chain[0];

        /* Find a free cluster not used by any seed entry (for untraced-extension control). */
        uint32_t free_clst = 0;
        for (uint32_t c = 500u; c < bseed.snapshot.geom.cluster_count + 2u; ++c) {
            if (fat_read_entry(&bdisk, &bseed.snapshot.geom, 0, c) == 0u) {
                free_clst = c;
                break;
            }
        }
        if (free_clst < 2u) { sector_disk_free(&bdisk); seed_free(&bseed); goto fail; }

        /* Control 1: 1-byte payload flip in pre-existing file. */
        sector_disk_reset_overlay(&bdisk);
        uint32_t data_lba = fat_cluster_to_lba(&bseed.snapshot.geom, occupied_file_clst);
        uint8_t sec[SECTOR_SIZE];
        if (!sector_disk_read_raw(&bdisk, data_lba, sec)) goto bfail;
        sec[0] ^= 0xFFu;
        if (!sector_disk_write_raw(&bdisk, data_lba, sec)) goto bfail;
        ColdCheckResult raw_flip = cold_verify_raw(&bdisk, &bseed.snapshot, NULL);
        ColdCheckResult mnt_flip = cold_verify_mounted_and_next_alloc(&bdisk, &bseed.snapshot, NULL);
        if (raw_flip.ok || strcmp(raw_flip.code, "preexisting_bytes_changed") != 0
            || mnt_flip.ok || strcmp(mnt_flip.code, "mounted_bytes_mismatch") != 0) goto bfail;

        /* Control 2: pre-existing file FAT2 zeroed. */
        sector_disk_reset_overlay(&bdisk);
        if (!write_fat_entry_raw(&bdisk, &bseed.snapshot.geom, 1, occupied_file_clst, 0u)) goto bfail;
        ColdCheckResult file_fat2 = cold_verify_raw(&bdisk, &bseed.snapshot, NULL);
        if (file_fat2.ok || strcmp(file_fat2.code, "preexisting_fat2_mismatch") != 0) goto bfail;

        /* Control 3: Books dir non-tail FAT2 zeroed (4 -> 65 broken). */
        sector_disk_reset_overlay(&bdisk);
        if (!write_fat_entry_raw(&bdisk, &bseed.snapshot.geom, 1, books_head, 0u)) goto bfail;
        ColdCheckResult dir_nontail = cold_verify_raw(&bdisk, &bseed.snapshot, NULL);
        if (dir_nontail.ok || strcmp(dir_nontail.code, "preexisting_dir_fat2_mismatch") != 0) goto bfail;

        /* Control 4 (Astra's 65 -> 6 repro!): Books tail FAT2 (and FAT1) pointed at occupied file cluster 6!
         * Must fail in EITHER FAT copy, even when a growth trace mentions that edge! */
        sector_disk_reset_overlay(&bdisk);
        if (!write_fat_entry_raw(&bdisk, &bseed.snapshot.geom, 1, books_tail, occupied_file_clst)) goto bfail;
        DirGrowthTrace fake_trace;
        memset(&fake_trace, 0, sizeof(fake_trace));
        fake_trace.edges[0].tail_cluster = books_tail;
        fake_trace.edges[0].ext_cluster = occupied_file_clst; /* even if somehow traced, occupied is forbidden! */
        fake_trace.count = 1;
        ColdCheckResult tail_occ = cold_verify_raw(&bdisk, &bseed.snapshot, &fake_trace);
        if (tail_occ.ok || strcmp(tail_occ.code, "preexisting_dir_fat2_occupied_link") != 0) {
            fprintf(stderr, "FAIL [books_tail_65_to_6_fat2]: expected preexisting_dir_fat2_occupied_link, got ok=%d code=%s\n",
                    tail_occ.ok, tail_occ.code);
            goto bfail;
        }
        sector_disk_reset_overlay(&bdisk);
        if (!write_fat_entry_raw(&bdisk, &bseed.snapshot.geom, 0, books_tail, occupied_file_clst)) goto bfail;
        ColdCheckResult tail_occ_f1 = cold_verify_raw(&bdisk, &bseed.snapshot, &fake_trace);
        if (tail_occ_f1.ok || (strcmp(tail_occ_f1.code, "cluster_crosslinked_with_preexisting") != 0
                               && strcmp(tail_occ_f1.code, "preexisting_dir_fat2_occupied_link") != 0)) {
            fprintf(stderr, "FAIL [books_tail_65_to_6_fat1]: expected cluster_crosslinked_with_preexisting/preexisting_dir_fat2_occupied_link, got ok=%d code=%s\n",
                    tail_occ_f1.ok, tail_occ_f1.code);
            goto bfail;
        }

        /* Control 5: Books tail FAT2 pointed at an UNTRACED free cluster (not in write trace). */
        sector_disk_reset_overlay(&bdisk);
        if (!write_fat_entry_raw(&bdisk, &bseed.snapshot.geom, 1, books_tail, free_clst)) goto bfail;
        ColdCheckResult tail_untraced = cold_verify_raw(&bdisk, &bseed.snapshot, NULL);
        if (tail_untraced.ok || strcmp(tail_untraced.code, "preexisting_dir_fat2_untraced_ext") != 0) {
            fprintf(stderr, "FAIL [books_tail_untraced]: expected preexisting_dir_fat2_untraced_ext, got ok=%d code=%s\n",
                    tail_untraced.ok, tail_untraced.code);
            goto bfail;
        }

        /* Control 6: FAT32 root dir FAT2 zeroed. */
        sector_disk_reset_overlay(&bdisk);
        if (!write_fat_entry_raw(&bdisk, &bseed.snapshot.geom, 1, bseed.snapshot.root_chain[0], 0u)) goto bfail;
        ColdCheckResult root_fat2 = cold_verify_raw(&bdisk, &bseed.snapshot, NULL);
        if (root_fat2.ok || strcmp(root_fat2.code, "root_dir_fat2_mismatch") != 0) goto bfail;

        /* Control 7: FSInfo signature corrupted. */
        sector_disk_reset_overlay(&bdisk);
        if (!sector_disk_read_raw(&bdisk, bseed.snapshot.geom.fsinfo_lba, sec)) goto bfail;
        sec[0] ^= 0xFFu;
        if (!sector_disk_write_raw(&bdisk, bseed.snapshot.geom.fsinfo_lba, sec)) goto bfail;
        ColdCheckResult fsi_chk = cold_verify_raw(&bdisk, &bseed.snapshot, NULL);
        if (fsi_chk.ok || strcmp(fsi_chk.code, "fsinfo_signature_corrupt") != 0) goto bfail;

        /* Control 8 (P1-a): pre-existing file damage MUST NOT be masked by a directory conflict!
         * Corrupt Books tail FAT2 (dir conflict on an earlier seed entry) AND corrupt 1 byte of the
         * LAST pre-existing regular file in seed.entries[]; both cold_verify_raw and
         * cold_verify_preexisting_files_only MUST report preexisting_bytes_changed first! */
        const ColdEntry *last_file = NULL;
        for (uint32_t i = bseed.snapshot.count; i > 0; --i) {
            if (!bseed.snapshot.entries[i - 1u].is_dir && bseed.snapshot.entries[i - 1u].chain_len > 0) {
                last_file = &bseed.snapshot.entries[i - 1u];
                break;
            }
        }
        if (!last_file) goto bfail;
        sector_disk_reset_overlay(&bdisk);
        if (!write_fat_entry_raw(&bdisk, &bseed.snapshot.geom, 1, books_tail, free_clst)) goto bfail;
        uint32_t last_lba = fat_cluster_to_lba(&bseed.snapshot.geom, last_file->chain[0]);
        if (!sector_disk_read_raw(&bdisk, last_lba, sec)) goto bfail;
        sec[0] ^= 0xA5u;
        if (!sector_disk_write_raw(&bdisk, last_lba, sec)) goto bfail;
        ColdCheckResult p1a_raw = cold_verify_raw(&bdisk, &bseed.snapshot, NULL);
        ColdCheckResult p1a_files = cold_verify_preexisting_files_only(&bdisk, &bseed.snapshot, false);
        if (p1a_raw.ok || strcmp(p1a_raw.code, "preexisting_bytes_changed") != 0
            || p1a_files.ok || strcmp(p1a_files.code, "preexisting_bytes_changed") != 0) {
            fprintf(stderr, "FAIL [p1a_unmasked_file_damage]: raw=%s files=%s\n", p1a_raw.code, p1a_files.code);
            goto bfail;
        }

        printf("PASS cold-checker controls: payload (%s/%s), file FAT2 (%s), dir non-tail FAT2 (%s on %u->%u), "
               "dir tail occupied (%s on %u->%u), dir tail untraced (%s on %u->%u), root FAT2 (%s), "
               "FSInfo (%s), unmasked file damage (%s/%s)\n",
               raw_flip.code, mnt_flip.code, file_fat2.code,
               dir_nontail.code, books_head, books_tail,
               tail_occ.code, books_tail, occupied_file_clst,
               tail_untraced.code, books_tail, free_clst,
               root_fat2.code, fsi_chk.code, p1a_raw.code, p1a_files.code);

        sector_disk_free(&bdisk);
        seed_free(&bseed);
        goto bdone;
    bfail:
        sector_disk_free(&bdisk);
        seed_free(&bseed);
        goto fail;
    bdone:;
    }

    if (!run_h3_alias_controls(true)) goto fail;
    if (!run_d33_classifier_controls(true)) goto fail;

    fh_ctx_free(&ctx);
    sector_disk_free(&disk);
    free(pre_paths);
    seed_free(&seed);
    return true;

fail:
    fh_ctx_free(&ctx);
    sector_disk_free(&disk);
    free(pre_paths);
    seed_free(&seed);
    return false;
}

/* Regression Case A: directory entry claiming a file size far beyond the image's data area.
 * Must record chain_error=true with payload=NULL (zero allocation) and fail cold_verify_raw. */
static bool run_bounds_oversize_case(uint32_t bogus_size, const char *label) {
    SeedBundle seed;
    if (!seed_build(SEED_EMPTY_FAT16, &seed)) return false;
    SectorDisk disk;
    if (!sector_disk_init(&disk, &seed.image)) { seed_free(&seed); return false; }
    sector_disk_bind_active(&disk);

    FATFS fs;
    memset(&fs, 0, sizeof(fs));
    bool created = false;
    if (f_mount(&fs, "0:", 1) == FR_OK) {
        FIL fp;
        if (f_open(&fp, "0:/OVERSIZE.BIN", FA_CREATE_NEW | FA_WRITE) == FR_OK) {
            UINT bw = 0;
            FRESULT fw = f_write(&fp, g_payload, SECTOR_SIZE, &bw);
            FRESULT fsy = (fw == FR_OK && bw == SECTOR_SIZE) ? f_sync(&fp) : FR_DISK_ERR;
            FRESULT fc = f_close(&fp);
            created = (fw == FR_OK && bw == SECTOR_SIZE && fsy == FR_OK && fc == FR_OK);
        }
    }
    f_mount(NULL, "0:", 0);
    if (!created) { sector_disk_free(&disk); seed_free(&seed); return false; }

    ColdSnapshot base_snap;
    if (!cold_snapshot_capture(&disk, &base_snap)) {
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    const ColdEntry *orig = find_in_snapshot(&base_snap, "0:/OVERSIZE.BIN");
    if (!orig || orig->file_size != SECTOR_SIZE) {
        cold_snapshot_free(&base_snap); sector_disk_free(&disk); seed_free(&seed); return false;
    }

    /* Corrupt raw SFN file_size field (bytes 28..31) to `bogus_size` (far beyond ~8 MiB data area). */
    uint8_t sec[SECTOR_SIZE];
    if (!sector_disk_read_raw(&disk, orig->sfn.lba, sec)) {
        cold_snapshot_free(&base_snap); sector_disk_free(&disk); seed_free(&seed); return false;
    }
    uint16_t off = orig->sfn.offset;
    sec[off + 28] = (uint8_t)(bogus_size & 0xFFu);
    sec[off + 29] = (uint8_t)((bogus_size >> 8) & 0xFFu);
    sec[off + 30] = (uint8_t)((bogus_size >> 16) & 0xFFu);
    sec[off + 31] = (uint8_t)((bogus_size >> 24) & 0xFFu);
    if (!sector_disk_write_raw(&disk, orig->sfn.lba, sec)) {
        cold_snapshot_free(&base_snap); sector_disk_free(&disk); seed_free(&seed); return false;
    }

    ColdSnapshot post_snap;
    if (!cold_snapshot_capture(&disk, &post_snap)) {
        fprintf(stderr, "FAIL [bounds_regression/%s]: cold_snapshot_capture returned false\n", label);
        cold_snapshot_free(&base_snap); sector_disk_free(&disk); seed_free(&seed); return false;
    }
    const ColdEntry *corrupt = find_in_snapshot(&post_snap, "0:/OVERSIZE.BIN");
    bool ok = (corrupt != NULL)
           && (corrupt->file_size == bogus_size)
           && corrupt->chain_error
           && (corrupt->payload == NULL)
           && (post_snap.total_payload_bytes == 0u);
    if (!ok) {
        fprintf(stderr, "FAIL [bounds_regression/%s]: expected chain_error=1 payload=NULL total_bytes=0, "
                "got size=%u chain_err=%d payload=%s total_bytes=%llu\n",
                label,
                corrupt ? corrupt->file_size : 0u,
                corrupt ? (int)corrupt->chain_error : -1,
                (corrupt && corrupt->payload) ? "NON-NULL" : "NULL",
                (unsigned long long)post_snap.total_payload_bytes);
        cold_snapshot_free(&post_snap);
        cold_snapshot_free(&base_snap);
        sector_disk_free(&disk);
        seed_free(&seed);
        return false;
    }
    cold_snapshot_free(&post_snap);

    ColdCheckResult chk = cold_verify_raw(&disk, &base_snap, NULL);
    if (chk.ok || (strcmp(chk.code, "preexisting_sfn_changed") != 0
                   && strcmp(chk.code, "preexisting_chain_corrupt") != 0)) {
        fprintf(stderr, "FAIL [bounds_regression/%s]: expected preexisting_sfn_changed/preexisting_chain_corrupt, got ok=%d code=%s\n",
                label, chk.ok, chk.code);
        cold_snapshot_free(&base_snap);
        sector_disk_free(&disk);
        seed_free(&seed);
        return false;
    }

    printf("PASS bounds_regression [%s]: bogus_size=%u -> chain_error=1 payload=NULL cold_verify_raw=%s\n",
           label, bogus_size, chk.code);
    cold_snapshot_free(&base_snap);
    sector_disk_free(&disk);
    seed_free(&seed);
    return true;
}

/* Regression Case B: corrupted image with a directory cycle (CycleDir/LOOP -> CycleDir).
 * Must stop at the first revisit via visited_dir_bitmap (count==2), set dir_cycle_detected=true,
 * and fail cold_verify_raw with raw_dir_cycle. */
static bool run_bounds_dir_cycle_case(void) {
    SeedBundle seed;
    if (!seed_build(SEED_EMPTY_FAT16, &seed)) return false;
    SectorDisk disk;
    if (!sector_disk_init(&disk, &seed.image)) { seed_free(&seed); return false; }
    sector_disk_bind_active(&disk);

    FATFS fs;
    memset(&fs, 0, sizeof(fs));
    bool made = false;
    if (f_mount(&fs, "0:", 1) == FR_OK) {
        made = (f_mkdir("0:/CYCLEDIR") == FR_OK);
    }
    f_mount(NULL, "0:", 0);
    if (!made) { sector_disk_free(&disk); seed_free(&seed); return false; }

    ColdSnapshot mid_snap;
    if (!cold_snapshot_capture(&disk, &mid_snap)) {
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    const ColdEntry *cdir = find_in_snapshot(&mid_snap, "0:/CYCLEDIR");
    uint32_t dir_clst = (cdir && cdir->is_dir) ? cdir->start_cluster : 0u;
    cold_snapshot_free(&mid_snap);
    if (dir_clst < 2u) { sector_disk_free(&disk); seed_free(&seed); return false; }

    /* Inject raw subdirectory slot "LOOP" inside CYCLEDIR pointing back to dir_clst (direct cycle). */
    uint32_t dir_lba = fat_cluster_to_lba(&seed.snapshot.geom, dir_clst);
    uint8_t sec[SECTOR_SIZE];
    if (!sector_disk_read_raw(&disk, dir_lba, sec)) {
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    uint8_t *slot = sec + 64u; /* slot 0 is '.', slot 1 is '..', slot 2 is free */
    memset(slot, 0, 32u);
    memcpy(slot, "LOOP       ", 11u);
    slot[11] = 0x10u; /* AM_DIR */
    slot[26] = (uint8_t)(dir_clst & 0xFFu);
    slot[27] = (uint8_t)((dir_clst >> 8) & 0xFFu);
    if (!sector_disk_write_raw(&disk, dir_lba, sec)) {
        sector_disk_free(&disk); seed_free(&seed); return false;
    }

    ColdSnapshot cyc_snap;
    if (!cold_snapshot_capture(&disk, &cyc_snap)) {
        fprintf(stderr, "FAIL [bounds_regression/dir_cycle]: cold_snapshot_capture returned false\n");
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    bool ok = cyc_snap.dir_cycle_detected && (cyc_snap.count == 2u);
    if (!ok) {
        fprintf(stderr, "FAIL [bounds_regression/dir_cycle]: expected dir_cycle_detected=1 count=2, "
                "got dir_cycle_detected=%d count=%u\n",
                (int)cyc_snap.dir_cycle_detected, cyc_snap.count);
        cold_snapshot_free(&cyc_snap);
        sector_disk_free(&disk);
        seed_free(&seed);
        return false;
    }
    cold_snapshot_free(&cyc_snap);

    ColdCheckResult chk = cold_verify_raw(&disk, &seed.snapshot, NULL);
    if (chk.ok || strcmp(chk.code, "raw_dir_cycle") != 0) {
        fprintf(stderr, "FAIL [bounds_regression/dir_cycle]: expected raw_dir_cycle, got ok=%d code=%s\n",
                chk.ok, chk.code);
        sector_disk_free(&disk);
        seed_free(&seed);
        return false;
    }

    printf("PASS bounds_regression [dir_cycle]: cycle clst=%u stopped at first revisit (count=2, cold_verify_raw=%s)\n",
           dir_clst, chk.code);
    sector_disk_free(&disk);
    seed_free(&seed);
    return true;
}

/* Helper to write a 32-byte raw 8.3 directory entry into a sector buffer. */
static void make_raw_sfn_slot(uint8_t slot[32], const char name11[11], uint8_t attr,
                              uint32_t start_cluster, uint32_t file_size, bool is_fat32) {
    memset(slot, 0, 32u);
    memcpy(slot, name11, 11u);
    slot[11] = attr;
    if (is_fat32) {
        slot[20] = (uint8_t)((start_cluster >> 16) & 0xFFu);
        slot[21] = (uint8_t)((start_cluster >> 24) & 0xFFu);
    }
    slot[26] = (uint8_t)(start_cluster & 0xFFu);
    slot[27] = (uint8_t)((start_cluster >> 8) & 0xFFu);
    slot[28] = (uint8_t)(file_size & 0xFFu);
    slot[29] = (uint8_t)((file_size >> 8) & 0xFFu);
    slot[30] = (uint8_t)((file_size >> 16) & 0xFFu);
    slot[31] = (uint8_t)((file_size >> 24) & 0xFFu);
}

/* Helper to link a contiguous cluster chain [first .. first+count-1] in FAT1 & FAT2. */
static bool write_contiguous_chain_raw(SectorDisk *disk, const FatGeom *geom,
                                       uint32_t first, uint32_t count, bool make_cycle) {
    uint32_t eoc = geom->is_fat32 ? 0x0FFFFFFFu : 0xFFFFu;
    for (uint32_t i = 0; i < count; ++i) {
        uint32_t c = first + i;
        uint32_t val = (i + 1u < count) ? (c + 1u) : (make_cycle ? first : eoc);
        for (uint8_t fi = 0; fi < geom->num_fats; ++fi) {
            if (!write_fat_entry_raw(disk, geom, fi, c, val)) return false;
        }
    }
    return true;
}

/* Guard 1 regression (P2-d split): cold_payload_within_data_area boundary check. */
static bool run_bounds_data_area_guard_case(void) {
    SeedBundle seed;
    if (!seed_build(SEED_EMPTY_FAT16, &seed)) return false;
    const FatGeom *g = &seed.snapshot.geom;
    uint64_t data_bytes = (uint64_t)g->cluster_count * (uint64_t)g->sectors_per_cluster * SECTOR_SIZE;
    bool ok_at = cold_payload_within_data_area(g, (uint32_t)data_bytes);
    bool ok_over = cold_payload_within_data_area(g, (uint32_t)data_bytes + 1u);
    seed_free(&seed);
    if (!ok_at || ok_over) {
        fprintf(stderr, "FAIL [bounds_regression/data_area_bound]: at=%d over=%d\n", (int)ok_at, (int)ok_over);
        return false;
    }
    printf("PASS bounds_regression [data_area_bound]: data_bytes=%llu accepted, +1 rejected\n",
           (unsigned long long)data_bytes);
    return true;
}

/* Guard 3 regression (P2-d split): 20 entries cross-linked to one valid 1 MiB chain on 8 MiB FAT16
 * (each passes Guard 1 <= data_area and Guard 2 <= chain_bytes, but 20 MiB > 2x data_area budget). */
static bool run_bounds_cumulative_budget_case(void) {
    SeedBundle seed;
    if (!seed_build(SEED_EMPTY_FAT16, &seed)) return false;
    SectorDisk disk;
    if (!sector_disk_init(&disk, &seed.image)) { seed_free(&seed); return false; }

    const FatGeom *g = &seed.snapshot.geom;
    uint64_t data_bytes = (uint64_t)g->cluster_count * (uint64_t)g->sectors_per_cluster * SECTOR_SIZE;
    uint64_t max_snap_bytes = data_bytes * 2u;
    uint32_t file_bytes = 1024u * 1024u; /* 1 MiB */
    uint32_t clusters_needed = file_bytes / ((uint32_t)g->sectors_per_cluster * SECTOR_SIZE);
    if (!write_contiguous_chain_raw(&disk, g, 10u, clusters_needed, false)) {
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    uint8_t sec[SECTOR_SIZE];
    for (uint32_t s = 0; s < 2u; ++s) {
        memset(sec, 0, sizeof(sec));
        for (uint32_t k = 0; k < 16u; ++k) {
            uint32_t idx = s * 16u + k;
            if (idx >= 20u) break;
            char n11[12];
            snprintf(n11, sizeof(n11), "BUD%02u   BIN", idx);
            make_raw_sfn_slot(sec + k * 32u, n11, 0x20u, 10u, file_bytes, false);
        }
        if (!sector_disk_write_raw(&disk, g->root_dir_start_lba + s, sec)) {
            sector_disk_free(&disk); seed_free(&seed); return false;
        }
    }

    ColdSnapshot snap;
    if (!cold_snapshot_capture(&disk, &snap)) {
        fprintf(stderr, "FAIL [bounds_regression/cumulative_budget]: capture failed\n");
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    uint32_t capped_entries = 0;
    for (uint32_t i = 0; i < snap.count; ++i) {
        if (snap.entries[i].chain_error && snap.entries[i].payload == NULL) capped_entries++;
    }
    bool ok = (snap.count == 20u)
           && (snap.total_payload_bytes <= max_snap_bytes)
           && (capped_entries >= 3u);
    if (!ok) {
        fprintf(stderr, "FAIL [bounds_regression/cumulative_budget]: count=%u total_bytes=%llu max=%llu capped=%u\n",
                snap.count, (unsigned long long)snap.total_payload_bytes,
                (unsigned long long)max_snap_bytes, capped_entries);
        cold_snapshot_free(&snap); sector_disk_free(&disk); seed_free(&seed); return false;
    }
    printf("PASS bounds_regression [cumulative_budget]: 20x1MiB capped at %llu <= %llu bytes (%u entries unallocated with chain_error)\n",
           (unsigned long long)snap.total_payload_bytes, (unsigned long long)max_snap_bytes, capped_entries);
    cold_snapshot_free(&snap);
    sector_disk_free(&disk);
    seed_free(&seed);
    return true;
}

/* P2-b regression: 4,096 entries passes without entry_cap_exceeded; 4,097 entries MUST fail! */
static bool run_bounds_entry_cap_case(void) {
    SeedBundle seed;
    if (!seed_build(SEED_EMPTY_FAT32, &seed)) return false;
    SectorDisk disk;
    if (!sector_disk_init(&disk, &seed.image)) { seed_free(&seed); return false; }

    const FatGeom *g = &seed.snapshot.geom;
    /* 257 contiguous 512B clusters = 4,112 slots ('.', '..' + 4,110 file slots). */
    const uint32_t dir_first = 10u;
    const uint32_t dir_clusters = 257u;
    if (!write_contiguous_chain_raw(&disk, g, dir_first, dir_clusters, false)) {
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    uint8_t sec[SECTOR_SIZE];
    /* Put BIGDIR in FAT32 root cluster 2. */
    memset(sec, 0, sizeof(sec));
    make_raw_sfn_slot(sec, "BIGDIR     ", 0x10u, dir_first, 0u, true);
    if (!sector_disk_write_raw(&disk, fat_cluster_to_lba(g, g->root_cluster), sec)) {
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    /* Populate 4,095 zero-byte files inside BIGDIR (+ BIGDIR itself = 4,096 total entries). */
    uint32_t written = 0;
    uint32_t extra_lba = 0;
    uint16_t extra_off = 0;
    for (uint32_t ci = 0; ci < dir_clusters; ++ci) {
        memset(sec, 0, sizeof(sec));
        uint32_t slot_start = (ci == 0) ? 2u : 0u;
        if (ci == 0) {
            make_raw_sfn_slot(sec + 0u,  ".          ", 0x10u, dir_first, 0u, true);
            make_raw_sfn_slot(sec + 32u, "..         ", 0x10u, 0u, 0u, true);
        }
        for (uint32_t k = slot_start; k < 16u; ++k) {
            if (written < 4095u) {
                char n11[12];
                snprintf(n11, sizeof(n11), "F%07uBIN", written);
                make_raw_sfn_slot(sec + k * 32u, n11, 0x20u, 0u, 0u, true);
                written++;
            } else if (extra_lba == 0) {
                extra_lba = fat_cluster_to_lba(g, dir_first + ci);
                extra_off = (uint16_t)(k * 32u);
            }
        }
        if (!sector_disk_write_raw(&disk, fat_cluster_to_lba(g, dir_first + ci), sec)) {
            sector_disk_free(&disk); seed_free(&seed); return false;
        }
    }

    /* Boundary: exactly 4,096 entries -> entry_cap_exceeded MUST be false. */
    ColdSnapshot snap4096;
    if (!cold_snapshot_capture(&disk, &snap4096)) {
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    bool ok4096 = (snap4096.count == COLD_MAX_SNAP_ENTRIES) && !snap4096.entry_cap_exceeded;
    cold_snapshot_free(&snap4096);
    if (!ok4096) {
        fprintf(stderr, "FAIL [bounds_regression/entry_cap_4097]: exact 4096 boundary failed\n");
        sector_disk_free(&disk); seed_free(&seed); return false;
    }

    /* Add the 4,097th entry -> MUST set entry_cap_exceeded=true and fail cold_verify_raw! */
    if (!sector_disk_read_raw(&disk, extra_lba, sec)) {
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    make_raw_sfn_slot(sec + extra_off, "OVERFLOWBIN", 0x20u, 0u, 0u, true);
    if (!sector_disk_write_raw(&disk, extra_lba, sec)) {
        sector_disk_free(&disk); seed_free(&seed); return false;
    }

    ColdSnapshot snap4097;
    if (!cold_snapshot_capture(&disk, &snap4097)) {
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    bool ok4097 = (snap4097.count == COLD_MAX_SNAP_ENTRIES) && snap4097.entry_cap_exceeded;
    cold_snapshot_free(&snap4097);
    ColdCheckResult chk = cold_verify_raw(&disk, &seed.snapshot, NULL);
    if (!ok4097 || chk.ok || strcmp(chk.code, "raw_entry_cap_exceeded") != 0) {
        fprintf(stderr, "FAIL [bounds_regression/entry_cap_4097]: ok4097=%d chk.ok=%d code=%s\n",
                (int)ok4097, chk.ok, chk.code);
        sector_disk_free(&disk); seed_free(&seed); return false;
    }

    printf("PASS bounds_regression [entry_cap_4097]: 4096 accepted, 4097 failed (%s)\n", chk.code);
    sector_disk_free(&disk);
    seed_free(&seed);
    return true;
}

/* P1-c regression 1: O(n) bitmap cycle check on a long cyclic chain (65,000 clusters on FAT32,
 * or 5,000 clusters on FAT16 for fast negative control). */
static bool run_bounds_long_chain_case(bool fat32_65k) {
    SeedBundle seed;
    if (!seed_build(fat32_65k ? SEED_EMPTY_FAT32 : SEED_EMPTY_FAT16, &seed)) return false;
    SectorDisk disk;
    if (!sector_disk_init(&disk, &seed.image)) { seed_free(&seed); return false; }

    const FatGeom *g = &seed.snapshot.geom;
    uint32_t chain_len = fat32_65k ? 65000u : 5000u;
    if (!write_contiguous_chain_raw(&disk, g, 10u, chain_len, true)) {
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    uint8_t sec[SECTOR_SIZE];
    memset(sec, 0, sizeof(sec));
    make_raw_sfn_slot(sec, "LONGCHN BIN", 0x20u, 10u, 0u, g->is_fat32);
    uint32_t root_lba = g->is_fat32 ? fat_cluster_to_lba(g, g->root_cluster) : g->root_dir_start_lba;
    if (!sector_disk_write_raw(&disk, root_lba, sec)) {
        sector_disk_free(&disk); seed_free(&seed); return false;
    }

    ColdSnapshot snap;
    if (!cold_snapshot_capture(&disk, &snap)) {
        fprintf(stderr, "FAIL [bounds_regression/long_chain]: capture failed\n");
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    const ColdEntry *e = find_in_snapshot(&snap, "0:/LONGCHN.BIN");
    bool ok = (e != NULL) && (e->chain_len == chain_len) && e->chain_error;
    if (!ok) {
        fprintf(stderr, "FAIL [bounds_regression/long_chain]: expected len=%u err=1, got len=%u err=%d\n",
                chain_len, e ? e->chain_len : 0u, e ? (int)e->chain_error : -1);
        cold_snapshot_free(&snap); sector_disk_free(&disk); seed_free(&seed); return false;
    }
    printf("PASS bounds_regression [long_chain_%u]: O(n) cycle detected at len=%u (steps=%llu)\n",
           chain_len, e->chain_len, (unsigned long long)snap.total_chain_steps);
    cold_snapshot_free(&snap);
    sector_disk_free(&disk);
    seed_free(&seed);
    return true;
}

/* P1-c regression 2: 200 entries sharing one 10,000-cluster chain must share one pool entry
 * and walk the chain ONCE (not 200x). */
static bool run_bounds_shared_chain_case(void) {
    SeedBundle seed;
    if (!seed_build(SEED_EMPTY_FAT32, &seed)) return false;
    SectorDisk disk;
    if (!sector_disk_init(&disk, &seed.image)) { seed_free(&seed); return false; }

    const FatGeom *g = &seed.snapshot.geom;
    const uint32_t dir_first = 10u;
    const uint32_t dir_clusters = 14u; /* 224 slots >= 2 + 200 */
    const uint32_t shared_first = 100u;
    const uint32_t shared_len = 10000u;
    if (!write_contiguous_chain_raw(&disk, g, dir_first, dir_clusters, false)
        || !write_contiguous_chain_raw(&disk, g, shared_first, shared_len, false)) {
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    uint8_t sec[SECTOR_SIZE];
    memset(sec, 0, sizeof(sec));
    make_raw_sfn_slot(sec, "SHDIR      ", 0x10u, dir_first, 0u, true);
    if (!sector_disk_write_raw(&disk, fat_cluster_to_lba(g, g->root_cluster), sec)) {
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    uint32_t written = 0;
    for (uint32_t ci = 0; ci < dir_clusters; ++ci) {
        memset(sec, 0, sizeof(sec));
        uint32_t slot_start = (ci == 0) ? 2u : 0u;
        if (ci == 0) {
            make_raw_sfn_slot(sec + 0u,  ".          ", 0x10u, dir_first, 0u, true);
            make_raw_sfn_slot(sec + 32u, "..         ", 0x10u, 0u, 0u, true);
        }
        for (uint32_t k = slot_start; k < 16u && written < 200u; ++k) {
            char n11[12];
            snprintf(n11, sizeof(n11), "SH%06uBIN", written);
            make_raw_sfn_slot(sec + k * 32u, n11, 0x20u, shared_first, 0u, true);
            written++;
        }
        if (!sector_disk_write_raw(&disk, fat_cluster_to_lba(g, dir_first + ci), sec)) {
            sector_disk_free(&disk); seed_free(&seed); return false;
        }
    }

    ColdSnapshot snap;
    if (!cold_snapshot_capture(&disk, &snap)) {
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    const uint32_t *shared_ptr = NULL;
    uint32_t shared_matched = 0;
    for (uint32_t i = 0; i < snap.count; ++i) {
        if (!snap.entries[i].is_dir && snap.entries[i].start_cluster == shared_first) {
            if (!shared_ptr) shared_ptr = snap.entries[i].chain;
            if (snap.entries[i].chain == shared_ptr && snap.entries[i].chain_len == shared_len) {
                shared_matched++;
            }
        }
    }
    bool ok = (shared_matched == 200u)
           && (snap.chain_pool_count <= 3u)
           && (snap.total_chain_steps <= shared_len + 50u)
           && !snap.chain_work_cap_exceeded;
    if (!ok) {
        fprintf(stderr, "FAIL [bounds_regression/shared_chain]: matched=%u pool=%u steps=%llu capped=%d\n",
                shared_matched, snap.chain_pool_count, (unsigned long long)snap.total_chain_steps,
                (int)snap.chain_work_cap_exceeded);
        cold_snapshot_free(&snap); sector_disk_free(&disk); seed_free(&seed); return false;
    }
    printf("PASS bounds_regression [shared_chain]: 200 entries share 1 pooled 10000-cluster chain (pool=%u steps=%llu)\n",
           snap.chain_pool_count, (unsigned long long)snap.total_chain_steps);
    cold_snapshot_free(&snap);
    sector_disk_free(&disk);
    seed_free(&seed);
    return true;
}

/* P1-c regression 3: staggered overlapping suffix chains hit total chain work cap (2 * cluster_count). */
static bool run_bounds_chain_work_cap_case(void) {
    SeedBundle seed;
    if (!seed_build(SEED_EMPTY_FAT16, &seed)) return false;
    SectorDisk disk;
    if (!sector_disk_init(&disk, &seed.image)) { seed_free(&seed); return false; }

    const FatGeom *g = &seed.snapshot.geom;
    if (!write_contiguous_chain_raw(&disk, g, 10u, 5000u, false)) {
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    uint8_t sec[SECTOR_SIZE];
    for (uint32_t s = 0; s < 3u; ++s) {
        memset(sec, 0, sizeof(sec));
        for (uint32_t k = 0; k < 16u; ++k) {
            uint32_t idx = s * 16u + k;
            if (idx >= 40u) break;
            char n11[12];
            snprintf(n11, sizeof(n11), "WK%02u    BIN", idx);
            make_raw_sfn_slot(sec + k * 32u, n11, 0x20u, 10u + idx, 0u, false);
        }
        if (!sector_disk_write_raw(&disk, g->root_dir_start_lba + s, sec)) {
            sector_disk_free(&disk); seed_free(&seed); return false;
        }
    }

    ColdSnapshot snap;
    if (!cold_snapshot_capture(&disk, &snap)) {
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    uint64_t cap = (uint64_t)g->cluster_count * 2u;
    bool ok = snap.chain_work_cap_exceeded && (snap.total_chain_steps <= cap);
    cold_snapshot_free(&snap);
    ColdCheckResult chk = cold_verify_raw(&disk, &seed.snapshot, NULL);
    if (!ok || chk.ok || strcmp(chk.code, "raw_chain_work_cap_exceeded") != 0) {
        fprintf(stderr, "FAIL [bounds_regression/chain_work_cap]: ok=%d chk.ok=%d code=%s\n",
                (int)ok, chk.ok, chk.code);
        sector_disk_free(&disk); seed_free(&seed); return false;
    }
    printf("PASS bounds_regression [chain_work_cap]: 40 staggered 5k chains capped at %llu steps (cold_verify_raw=%s)\n",
           (unsigned long long)cap, chk.code);
    sector_disk_free(&disk);
    seed_free(&seed);
    return true;
}

/* Fast probe for source-mutated ref_transfer.c controls (staged read-back & memcmp). */
static bool run_transfer_control_probe(void) {
    SeedBundle seed;
    if (!seed_build(SEED_LFN_BOUNDARIES_FAT32, &seed)) return false;
    uint32_t pre_count = 0;
    const char **pre_paths = build_preexisting_paths(&seed.snapshot, &pre_count);
    if (pre_count > 0 && !pre_paths) { seed_free(&seed); return false; }
    const ColdEntry *existing = find_in_snapshot(&seed.snapshot, seed.existing_book_path);
    if (!existing || !existing->payload) { free(pre_paths); seed_free(&seed); return false; }

    SectorDisk disk;
    if (!sector_disk_init(&disk, &seed.image)) { free(pre_paths); seed_free(&seed); return false; }
    FHContext ctx;
    fh_ctx_init(&ctx);

    /* 1. Clean add-book: catches source removal of staged read-back via fh_audit_ops. */
    RefTransferSpec add_spec = make_spec(DEST_BOOK_PATH, g_payload, PAYLOAD_LEN, MUT_NONE, false);
    FHTransferOutcome aout = run_transfer_mounted(&disk, &ctx, &add_spec);
    int32_t last_stage_read_occ = find_last_stage_read_occ(&ctx.log);
    FHSafetyPolicy apol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                      g_payload, PAYLOAD_LEN, aout, false, false, 0);
    FHAuditResult aaud = fh_audit_ops(&ctx.log, &apol);
    if (aout != FH_OUTCOME_ADDED || !aaud.ok || last_stage_read_occ < 0) {
        fprintf(stderr, "FAIL [transfer_control/add]: out=%s audit=%s\n", fh_outcome_name(aout), aaud.code);
        fh_ctx_free(&ctx); sector_disk_free(&disk); free(pre_paths); seed_free(&seed); return false;
    }

    /* 2. Equal-length 1-byte-flipped compare: catches source removal of memcmp in compare_file_bytes. */
    uint8_t *eq_diff = (uint8_t *)malloc(existing->file_size);
    if (!eq_diff) {
        fh_ctx_free(&ctx); sector_disk_free(&disk); free(pre_paths); seed_free(&seed); return false;
    }
    memcpy(eq_diff, existing->payload, existing->file_size);
    eq_diff[existing->file_size / 2u] ^= 0x5Au;
    sector_disk_reset_overlay(&disk);
    fh_ctx_reset(&ctx);
    RefTransferSpec eq_spec = make_spec(seed.existing_book_path, eq_diff, existing->file_size, MUT_NONE, false);
    FHTransferOutcome eout = run_transfer_mounted(&disk, &ctx, &eq_spec);
    FHSafetyPolicy epol = make_policy(&disk, pre_paths, pre_count, seed.existing_book_path,
                                      eq_diff, existing->file_size, eout, true, false, 0);
    FHAuditResult eaud = fh_audit_ops(&ctx.log, &epol);
    free(eq_diff);
    if (eout != FH_OUTCOME_DIFFERENT_COPY || !eaud.ok) {
        fprintf(stderr, "FAIL [transfer_control/eq_compare]: out=%s audit=%s\n", fh_outcome_name(eout), eaud.code);
        fh_ctx_free(&ctx); sector_disk_free(&disk); free(pre_paths); seed_free(&seed); return false;
    }

    /* 3. Staged read-back last-byte mismatch: catches Astra's stage_cmp != 1 -> stage_cmp < 0 mutant! */
    sector_disk_reset_overlay(&disk);
    fh_ctx_reset(&ctx);
    fh_fault_set(&ctx, FH_OP_READ, last_stage_read_occ, FH_INJECT_CORRUPT_LAST_BYTE, FR_OK);
    FHTransferOutcome sout = run_transfer_mounted(&disk, &ctx, &add_spec);
    FHSafetyPolicy spol = make_policy(&disk, pre_paths, pre_count, DEST_BOOK_PATH,
                                      g_payload, PAYLOAD_LEN, sout, false, false, 0);
    FHAuditResult saud = fh_audit_ops(&ctx.log, &spol);
    if (!ctx.fault.triggered || sout != FH_OUTCOME_NOT_CONFIRMED
        || ctx.fault.op_counts[FH_OP_RENAME] != 0u || !saud.ok) {
        fprintf(stderr, "FAIL [transfer_control/staged_mismatch]: out=%s renames=%u audit=%s\n",
                fh_outcome_name(sout), ctx.fault.op_counts[FH_OP_RENAME], saud.code);
        fh_ctx_free(&ctx); sector_disk_free(&disk); free(pre_paths); seed_free(&seed); return false;
    }

    /* 4. Explicit FAT2 RES_ERROR: catches removal of sticky diskio error check in ref_transfer.c! */
    {
        SeedBundle f2seed;
        if (!seed_build(SEED_DIR_BOUNDARY_FRAG_FAT32, &f2seed)) {
            fh_ctx_free(&ctx); sector_disk_free(&disk); free(pre_paths); seed_free(&seed); return false;
        }
        uint32_t f2_pre_count = 0;
        const char **f2_pre_paths = build_preexisting_paths(&f2seed.snapshot, &f2_pre_count);
        SectorDisk f2disk;
        if ((f2_pre_count > 0 && !f2_pre_paths) || !sector_disk_init(&f2disk, &f2seed.image)) {
            free(f2_pre_paths); seed_free(&f2seed);
            fh_ctx_free(&ctx); sector_disk_free(&disk); free(pre_paths); seed_free(&seed); return false;
        }
        WriteLog f2log;
        write_log_init(&f2log);
        f2disk.log = &f2log;
        fh_ctx_reset(&ctx);
        FHTransferOutcome f2_clean = run_transfer_mounted(&f2disk, &ctx, &add_spec);
        f2disk.log = NULL;
        ColdSnapshot f2_after;
        int64_t fat2_idx = -1;
        if (f2_clean == FH_OUTCOME_ADDED && cold_snapshot_capture(&f2disk, &f2_after)) {
            MetaClassifierCtx f2mc = {&f2seed.snapshot, &f2_after};
            for (uint32_t i = 0; i < f2log.count; ++i) {
                if (cold_classify_sector(f2log.entries[i].lba, &f2mc) == SEC_CLASS_FAT2) {
                    fat2_idx = (int64_t)i;
                    break;
                }
            }
            cold_snapshot_free(&f2_after);
        }
        write_log_free(&f2log);
        if (fat2_idx < 0) {
            sector_disk_free(&f2disk); free(f2_pre_paths); seed_free(&f2seed);
            fh_ctx_free(&ctx); sector_disk_free(&disk); free(pre_paths); seed_free(&seed); return false;
        }
        sector_disk_reset_overlay(&f2disk);
        sector_disk_reset_faults(&f2disk);
        f2disk.fail_write_once_at = fat2_idx;
        fh_ctx_reset(&ctx);
        FHTransferOutcome fout = run_transfer_mounted(&f2disk, &ctx, &add_spec);
        FHSafetyPolicy fpol = make_policy(&f2disk, f2_pre_paths, f2_pre_count, DEST_BOOK_PATH,
                                          g_payload, PAYLOAD_LEN, fout, false, false, 0);
        FHAuditResult faud = fh_audit_ops(&ctx.log, &fpol);
        bool sticky = sector_disk_had_write_or_sync_error(&f2disk);
        sector_disk_free(&f2disk);
        free(f2_pre_paths);
        seed_free(&f2seed);
        if (!sticky || fout == FH_OUTCOME_ADDED || !faud.ok) {
            fprintf(stderr, "FAIL [transfer_control/disk_fat2_error]: out=%s audit=%s\n",
                    fh_outcome_name(fout), faud.code);
            fh_ctx_free(&ctx); sector_disk_free(&disk); free(pre_paths); seed_free(&seed); return false;
        }
    }

    fh_ctx_free(&ctx);
    sector_disk_free(&disk);
    free(pre_paths);
    seed_free(&seed);
    return true;
}

static bool run_file_backed_roundtrip(const char *path) {
    SeedBundle seed;
    if (!seed_build(SEED_EMPTY_FAT16, &seed)) return false;
    if (!sector_image_save_file(&seed.image, path)) { seed_free(&seed); return false; }
    SectorImage loaded;
    if (!sector_image_load_file(&loaded, path)) { seed_free(&seed); return false; }
    bool same = (loaded.sector_count == seed.image.sector_count)
             && (memcmp(loaded.data, seed.image.data, (size_t)loaded.sector_count * SECTOR_SIZE) == 0);
    sector_image_free(&loaded);
    seed_free(&seed);
    if (!same) {
        fprintf(stderr, "FAIL: file-backed sector image round-trip mismatch\n");
        return false;
    }
    printf("PASS file-backed image save/load round-trip (%s)\n", path);
    return true;
}

int main(int argc, char **argv) {
    init_payload();
    bool do_matrix = false;
#ifdef PRODUCTION_ADD_BOOKS
    if (argc == 2 && strcmp(argv[1], "--production-read-checks") == 0) {
        return production_read_and_sweep_checks() ? 0 : 1;
    }
    if (argc == 2 && strcmp(argv[1], "--production-moved-book-sweep") == 0) {
        return run_moved_book_sweep_check() ? 0 : 1;
    }
    if (argc == 2 && strcmp(argv[1], "--production-fault-close-checks") == 0) {
        return production_fault_close_checks() ? 0 : 1;
    }
#endif
    bool do_mutations = false;
    bool do_bounds_regression = false;
    const char *single_control = NULL;
    const char *file_backed_path = NULL;

    if (argc == 1) {
        do_bounds_regression = true;
        do_matrix = true;
        do_mutations = true;
    } else {
        for (int i = 1; i < argc; ++i) {
            if (strcmp(argv[i], "--matrix") == 0) {
                do_matrix = true;
            } else if (strcmp(argv[i], "--mutations") == 0) {
                do_mutations = true;
            } else if (strcmp(argv[i], "--bounds-regression") == 0) {
                do_bounds_regression = true;
            } else if (strncmp(argv[i], "--control-", 10) == 0) {
                single_control = argv[i] + 10;
            } else if (strcmp(argv[i], "--file-backed") == 0 && i + 1 < argc) {
                file_backed_path = argv[++i];
            } else {
                fprintf(stderr, "Unknown argument: %s\n", argv[i]);
                return 2;
            }
        }
    }

    if (single_control) {
        if (strcmp(single_control, "data-area") == 0) {
            return run_bounds_data_area_guard_case() ? 0 : 1;
        } else if (strcmp(single_control, "chain-bytes") == 0) {
            return run_bounds_oversize_case(4u * 1024u * 1024u, "oversize_4m_vs_1k_chain") ? 0 : 1;
        } else if (strcmp(single_control, "cum-budget") == 0) {
            return run_bounds_cumulative_budget_case() ? 0 : 1;
        } else if (strcmp(single_control, "dir-cycle") == 0) {
            return run_bounds_dir_cycle_case() ? 0 : 1;
        } else if (strcmp(single_control, "entry-cap") == 0) {
            return run_bounds_entry_cap_case() ? 0 : 1;
        } else if (strcmp(single_control, "chain-cycle") == 0) {
            return run_bounds_long_chain_case(false) ? 0 : 1;
        } else if (strcmp(single_control, "chain-share") == 0) {
            return run_bounds_shared_chain_case() ? 0 : 1;
        } else if (strcmp(single_control, "chain-work") == 0) {
            return run_bounds_chain_work_cap_case() ? 0 : 1;
        } else if (strcmp(single_control, "transfer") == 0) {
            return run_transfer_control_probe() ? 0 : 1;
        } else if (strcmp(single_control, "h3-alias") == 0) {
            return run_h3_alias_controls(false) ? 0 : 1;
        } else if (strcmp(single_control, "d33") == 0) {
            return run_d33_classifier_controls(false) ? 0 : 1;
        }
        fprintf(stderr, "Unknown control mode: %s\n", single_control);
        return 2;
    }

    if (do_bounds_regression) {
        if (!run_bounds_data_area_guard_case()) return 1;
        if (!run_bounds_oversize_case(0xE0000000u, "oversize_3_5g")) return 1;
        if (!run_bounds_oversize_case(4u * 1024u * 1024u, "oversize_4m_vs_1k_chain")) return 1;
        if (!run_bounds_cumulative_budget_case()) return 1;
        if (!run_bounds_dir_cycle_case()) return 1;
        if (!run_bounds_entry_cap_case()) return 1;
        if (!run_bounds_long_chain_case(true)) return 1;
        if (!run_bounds_shared_chain_case()) return 1;
        if (!run_bounds_chain_work_cap_case()) return 1;
    }

    if (file_backed_path) {
        if (!run_file_backed_roundtrip(file_backed_path)) return 1;
    }

    if (do_matrix) {
        MatrixStats stats;
        memset(&stats, 0, sizeof(stats));
        for (int s = 0; s < SEED_V4_LOST_MARKER_CUT33_FAT16; ++s) {
            if (!run_seed_matrix((SeedKind)s, &stats)) return 1;
        }
        if (stats.h3_torn_dir_known_open != 1u) {
            fprintf(stderr, "FAIL: KNOWN_OPEN [h3/torn_fat_dir_alloc] expected count=1, got %llu\n",
                    (unsigned long long)stats.h3_torn_dir_known_open);
            return 1;
        }
        if (!run_v4_permanent_seed_checks(&stats)) return 1;
        if (!run_x2_cap_and_pause_checks(&stats)) return 1;
        if (!run_staged_readback_mismatch_check(&stats)) return 1;
        if (!run_stat_failure_write_count_checks(&stats)) return 1;
        if (!run_vfs_f13_positive_checks(&stats)) return 1;
        if (!run_cross_window_unflushed_reorders(&stats)) return 1;
        if (!run_decision33_lost_fat_alloc_observation(&stats)) return 1;

        uint64_t total = stats.clean_runs + stats.cuts + stats.post_cut_x2
                       + stats.tears + stats.post_tear_x2
                       + stats.reorders_1w + stats.reorders_2w + stats.reorders_cross_win + stats.post_reorder_x2
                       + stats.live_disk_cuts + stats.transient_write_fails
                       + stats.disk_read_fails + stats.disk_sync_fails
                       + stats.call_errors + stats.short_writes
                       + stats.compare_checks + stats.staged_readback_checks + stats.stat_zero_write_checks
                       + stats.v4_repro_checks + stats.cap_x2c_checks + stats.vfs_f13_checks
                       + stats.decision33_recorded;
        if (stats.res_err_fat1 == 0 || stats.res_err_fat2 == 0 || stats.res_err_dir == 0
            || stats.res_err_data == 0 || stats.res_err_fsinfo == 0) {
            fprintf(stderr, "FAIL: transient RES_ERROR coverage missing sector class "
                    "(fat1=%llu fat2=%llu dir=%llu data=%llu fsinfo=%llu)\n",
                    (unsigned long long)stats.res_err_fat1,
                    (unsigned long long)stats.res_err_fat2,
                    (unsigned long long)stats.res_err_dir,
                    (unsigned long long)stats.res_err_data,
                    (unsigned long long)stats.res_err_fsinfo);
            return 1;
        }
        printf("PASS matrix: total=%llu (clean=%llu cuts=%llu post_cut_x2=%llu "
               "tears=%llu post_tear_x2=%llu reorders_1w=%llu reorders_2w=%llu reorders_cross_win=%llu [preserved=%llu accepted_d33=%llu] post_reorder_x2=%llu "
               "live_disk_cuts=%llu transient_write_fails=%llu [fat1=%llu fat2=%llu dir=%llu data=%llu fsinfo=%llu] disk_read_fails=%llu disk_sync_fails=%llu "
               "call_errors=%llu short_writes=%llu compare=%llu staged_readback=%llu stat_zero_writes=%llu v4_repros=%llu cap_x2c=%llu vfs_f13=%llu "
               "decision33_recorded=%llu known_open_h3=%llu)\n",
               (unsigned long long)total,
               (unsigned long long)stats.clean_runs,
               (unsigned long long)stats.cuts,
               (unsigned long long)stats.post_cut_x2,
               (unsigned long long)stats.tears,
               (unsigned long long)stats.post_tear_x2,
               (unsigned long long)stats.reorders_1w,
               (unsigned long long)stats.reorders_2w,
               (unsigned long long)stats.reorders_cross_win,
               (unsigned long long)stats.cross_win_preserved,
               (unsigned long long)stats.cross_win_accepted_d33,
               (unsigned long long)stats.post_reorder_x2,
               (unsigned long long)stats.live_disk_cuts,
               (unsigned long long)stats.transient_write_fails,
               (unsigned long long)stats.res_err_fat1,
               (unsigned long long)stats.res_err_fat2,
               (unsigned long long)stats.res_err_dir,
               (unsigned long long)stats.res_err_data,
               (unsigned long long)stats.res_err_fsinfo,
               (unsigned long long)stats.disk_read_fails,
               (unsigned long long)stats.disk_sync_fails,
               (unsigned long long)stats.call_errors,
               (unsigned long long)stats.short_writes,
               (unsigned long long)stats.compare_checks,
               (unsigned long long)stats.staged_readback_checks,
               (unsigned long long)stats.stat_zero_write_checks,
               (unsigned long long)stats.v4_repro_checks,
               (unsigned long long)stats.cap_x2c_checks,
               (unsigned long long)stats.vfs_f13_checks,
               (unsigned long long)stats.decision33_recorded,
               (unsigned long long)stats.h3_torn_dir_known_open);
    }

#ifdef PRODUCTION_ADD_BOOKS
    if (!production_read_and_sweep_checks()) return 1;
#endif
    if (do_mutations) {
        if (!run_mutations()) return 1;
        printf("PASS mutations: all 16 v5 negative controls and 16 cold-checker controls caught\n");
    }

    return 0;
}
