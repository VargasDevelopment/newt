/* Sector-fault matrix for the reading-state and statistics owners
 * (reading_state_port.rs) over pinned FatFs and SectorDisk.
 *
 * Per seed and scenario: build the baseline image, record the clean
 * operation, then judge every cold image that a prefix cut, torn sector,
 * file-data write dropped from the unsynced window, or class reorder over one
 * or two sync windows can leave. Each faulted image is then recovered by the next boot,
 * and that recovery is itself cut at every write. Live CTRL_SYNC failures
 * exercise the same-boot settle path. Cross-window drops (no card flush on
 * X3, Decision 33) are outside the acknowledged-durability contract and are
 * not judged here.
 */
#include <inttypes.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "ff.h"
#include "cold_check.h"
#include "sector_disk.h"
#include "seeds.h"

#define PHASES 3
#define EVERY UINT32_MAX

typedef uint32_t Horizon[PHASES][2];

/* reading_state_port.rs */
uint32_t rs_scenarios(void);
const char *rs_name(uint32_t scenario);
bool rs_baseline(uint32_t scenario);
bool rs_record(uint32_t scenario);
void rs_forget(uint32_t phase);
bool rs_run(uint32_t scenario, uint32_t phase, bool fresh);
bool rs_check(uint32_t scenario, const Horizon *horizon, bool last);

/* state_vfs.c */
void state_vfs_reset(void);
int state_vfs_open_files(void);

uint32_t rs_position(void) {
    const SectorDisk *disk = sector_disk_active();
    return disk && disk->log ? disk->log->count : 0u;
}

uint32_t rs_window(void) {
    const SectorDisk *disk = sector_disk_active();
    return disk ? disk->current_sync_window : 0u;
}

/* FAULT_LIVE_* are FAULT_CUT and FAULT_DROP over the live run of sync failure `c`. */
typedef enum { FAULT_CUT, FAULT_TEAR, FAULT_DROP, FAULT_REORDER, FAULT_LIVE_CUT, FAULT_LIVE_DROP } FaultKind;

typedef struct {
    FaultKind kind;
    uint32_t a, b, c;
    uint32_t at, window; /* acknowledgement horizon of the operation */
} Fault;

typedef struct {
    const char *seed;
    uint32_t scenario;
    SectorDisk disk;
    WriteLog operation;
    WriteLog live; /* the operation's writes in the latest sync-failure run */
    WriteLog recovery;
    MetaClassifierCtx classes;
    uint32_t judged;
    uint32_t recoveries;
} Run;

static FATFS g_fs;

static bool mount(SectorDisk *disk) {
    sector_disk_bind_active(disk);
    return f_mount(&g_fs, "0:", 1) == FR_OK;
}

/* False when the owners left a descriptor open. */
static bool unmount(void) {
    int open = state_vfs_open_files();
    state_vfs_reset();
    f_mount(NULL, "0:", 0);
    return open == 0;
}

static bool fail(const Run *run, const char *what) {
    fprintf(stderr, "FAIL reading-state [%s/%s]: %s\n", run->seed, rs_name(run->scenario), what);
    return false;
}

/* `side` is `file`'s ".<8 hex>.tmp" temp or ".<8 hex>.bad" set-aside name. */
static bool side_name_of(const char *side, const char *file) {
    size_t n = strlen(file);
    if (strncmp(side, file, n) != 0 || strlen(side) != n + 13u || side[n] != '.' || side[n + 9u] != '.') {
        return false;
    }
    for (size_t i = n + 1u; i < n + 9u; ++i) {
        if (!strchr("0123456789abcdef", side[i])) return false;
    }
    return strcmp(side + n + 9u, ".tmp") == 0 || strcmp(side + n + 9u, ".bad") == 0;
}

/* FatFs f_rename deletes the old LFN+SFN slots after writing the new entry.
 * If a sector tear splits the LFN 0xE5 delete from the SFN 0xE5 delete, the
 * orphaned SFN survives with lfn_count == 0. Exempt ONLY the exact on-disk
 * directory slot (sfn.lba, sfn.offset, 32-byte raw SFN) that `run->operation`
 * held as a full `side_name_of(..., live->full_path)` right before deleting it. */
static bool torn_rename_sfn(const Run *run, const ColdEntry *entry, const ColdEntry *live) {
    if (entry->lfn_count != 0 || entry->parent_cluster != live->parent_cluster
        || entry->file_size != live->file_size
        || entry->start_cluster != live->start_cluster
        || entry->chain_len != live->chain_len) {
        return false;
    }
    const WriteLog *log = &run->operation;
    for (uint32_t w = 0; w < log->count; ++w) {
        const WriteLogEntry *we = &log->entries[w];
        if (we->lba != entry->sfn.lba
            || we->data[entry->sfn.offset] != 0xE5u
            || memcmp(we->prev + entry->sfn.offset, entry->sfn.raw, 32u) != 0) {
            continue;
        }
        SectorDisk pre;
        ColdSnapshot snap;
        bool matched = false;
        if (sector_disk_init(&pre, run->disk.base)) {
            if (sector_disk_apply_cut(&pre, log, w) && cold_snapshot_capture(&pre, &snap)) {
                for (uint32_t i = 0; i < snap.count; ++i) {
                    const ColdEntry *prev = &snap.entries[i];
                    if (prev->sfn.lba == entry->sfn.lba && prev->sfn.offset == entry->sfn.offset
                        && memcmp(prev->sfn.raw, entry->sfn.raw, 32u) == 0
                        && side_name_of(prev->full_path, live->full_path)) {
                        matched = true;
                        break;
                    }
                }
                cold_snapshot_free(&snap);
            }
            sector_disk_free(&pre);
        }
        if (matched) return true;
    }
    return false;
}

/* FatFs f_rename writes the new entry before freeing the old one, so a cut
 * between them leaves both owning one chain. reading_state.rs never deletes
 * or writes a stale side name, so only that exact pair may share. */
static bool shared_by_rename(const Run *run, const ColdEntry *entry, const ColdEntry *live) {
    if (entry->start_cluster != live->start_cluster || entry->chain_len != live->chain_len) {
        return false;
    }
    return side_name_of(entry->full_path, live->full_path)
        || side_name_of(live->full_path, entry->full_path)
        || torn_rename_sfn(run, entry, live);
}

static bool live_record_file(const ColdEntry *entry) {
    size_t n = strlen(entry->full_path);
    return !entry->is_dir && n > 4u && strcmp(entry->full_path + n - 4u, ".nrs") == 0;
}

/* The owners' live record files keep whole chains that no other entry
 * claims. Other entries are FatFs's business: extending a directory links
 * the cluster before clearing it, so a cut there leaves stale bytes parsed
 * as entries, which no owner deletes or opens. */
static bool structure_ok(const Run *run, const char *label) {
    ColdSnapshot snap;
    char why[2u * COLD_PATH_MAX + 200u];
    if (!cold_snapshot_capture(&run->disk, &snap)) {
        snprintf(why, sizeof why, "%s: FAT volume unreadable", label);
        return fail(run, why);
    }
    const char *damage = snap.dir_cycle_detected ? "directory cycle"
        : snap.dir_depth_exceeded ? "directory depth" : snap.root_chain_error ? "root chain"
        : snap.entry_cap_exceeded ? "entry cap" : snap.chain_work_cap_exceeded ? "chain work" : NULL;
    const char *path = "", *other = "";
    uint32_t clusters = snap.geom.cluster_count + 2u;
    uint32_t *owner = calloc(clusters, sizeof *owner);
    if (!owner) damage = "out of memory";
    for (uint32_t i = 0; !damage && i < snap.count; ++i) {
        const ColdEntry *entry = &snap.entries[i];
        path = entry->full_path;
        if (!live_record_file(entry)) continue;
        if (entry->chain_error) damage = "broken chain";
        for (uint32_t c = 0; !damage && c < entry->chain_len; ++c) {
            uint32_t cluster = entry->chain[c];
            if (cluster >= clusters || owner[cluster]) damage = "cluster shared";
            else owner[cluster] = i + 1u;
        }
    }
    for (uint32_t i = 0; !damage && i < snap.count; ++i) {
        const ColdEntry *entry = &snap.entries[i];
        path = entry->full_path;
        if (live_record_file(entry) || entry->chain_error) continue;
        for (uint32_t c = 0; !damage && c < entry->chain_len; ++c) {
            uint32_t cluster = entry->chain[c];
            const ColdEntry *live = cluster < clusters && owner[cluster] ? &snap.entries[owner[cluster] - 1u] : NULL;
            if (live && !shared_by_rename(run, entry, live)) {
                damage = "cluster shared with ";
                other = live->full_path;
            }
        }
    }
    if (damage) snprintf(why, sizeof why, "%s: FAT structure damaged (%s: %s%s)", label, path, damage, other);
    free(owner);
    cold_snapshot_free(&snap);
    return damage ? fail(run, why) : true;
}

/* Cold mount, judge every owner, and prove the judgement wrote nothing. */
static bool judge(Run *run, const Horizon *horizon, bool last, const char *label) {
    if (!structure_ok(run, label)) return false;
    WriteLog *log = run->disk.log;
    run->disk.log = NULL;
    uint64_t writes = run->disk.sector_writes_attempted;
    bool mounted = mount(&run->disk);
    bool ok = mounted && rs_check(run->scenario, horizon, last);
    bool closed = unmount();
    run->disk.log = log;
    run->judged++;
    if (!ok || !closed || run->disk.sector_writes_attempted != writes) {
        char why[200];
        snprintf(why, sizeof why, "%s: %s", label,
                 !mounted ? "volume does not mount" : !ok ? "owner judgement failed"
                 : !closed ? "descriptor left open" : "cold judgement wrote to the card");
        return fail(run, why);
    }
    return true;
}

static bool apply(Run *run, const Fault *fault) {
    SectorDisk *disk = &run->disk;
    const WriteLog *log = &run->operation;
    switch (fault->kind) {
        case FAULT_CUT: return sector_disk_apply_cut(disk, log, fault->a);
        case FAULT_TEAR: return sector_disk_apply_tear(disk, log, fault->a, fault->b);
        case FAULT_DROP: return sector_disk_apply_cross_window_drop(disk, log, fault->a, fault->b);
        case FAULT_LIVE_CUT: return sector_disk_apply_cut(disk, &run->live, fault->a);
        case FAULT_LIVE_DROP: return sector_disk_apply_cross_window_drop(disk, &run->live, fault->a, fault->b);
        case FAULT_REORDER:
            return sector_disk_apply_reorder_range(disk, log, fault->a, fault->a + fault->b,
                                                   (ReorderMode)fault->c, cold_classify_sector, &run->classes);
    }
    return false;
}

static void describe(const Fault *fault, char *out, size_t size) {
    switch (fault->kind) {
        case FAULT_CUT: snprintf(out, size, "cut=%" PRIu32, fault->a); break;
        case FAULT_TEAR: snprintf(out, size, "tear=%" PRIu32 "/%" PRIu32, fault->a, fault->b); break;
        case FAULT_DROP: snprintf(out, size, "drop=%" PRIu32 "/through=%" PRIu32, fault->a, fault->b); break;
        case FAULT_LIVE_CUT:
            snprintf(out, size, "sync failure=%" PRIu32 " cut=%" PRIu32, fault->c, fault->a);
            break;
        case FAULT_LIVE_DROP:
            snprintf(out, size, "sync failure=%" PRIu32 " drop=%" PRIu32 "/through=%" PRIu32, fault->c, fault->a, fault->b);
            break;
        case FAULT_REORDER:
            snprintf(out, size, "reorder=[%" PRIu32 "..%" PRIu32 "]/%s", fault->a, fault->a + fault->b,
                     reorder_mode_name((ReorderMode)fault->c));
            break;
    }
}

/* The faulted image, the next boot's full recovery, and that recovery cut at
 * every write. */
static bool fault_case(Run *run, const Fault *fault) {
    char label[160];
    describe(fault, label, sizeof label);
    Horizon horizon = {{fault->at, fault->window}, {0, 0}, {0, 0}};
    rs_forget(1);
    if (!apply(run, fault) || !judge(run, &horizon, false, label)) return false;

    if (!apply(run, fault)) return fail(run, label);
    write_log_reset(&run->recovery);
    run->disk.log = &run->recovery;
    bool recovered = mount(&run->disk) && rs_run(run->scenario, 1, true);
    bool closed = unmount();
    run->disk.log = NULL;
    run->recoveries++;
    char step[200];
    if (!recovered || !closed) {
        snprintf(step, sizeof step, "%s: next boot did not %s", label,
                 recovered ? "close its descriptors" : "complete the operation");
        return fail(run, step);
    }
    horizon[1][0] = EVERY;
    horizon[1][1] = EVERY;
    snprintf(step, sizeof step, "%s + recovery", label);
    if (!judge(run, &horizon, true, step)) return false;

    for (uint32_t k = 0; k < run->recovery.count; ++k) {
        if (!apply(run, fault)) return fail(run, label);
        for (uint32_t i = 0; i < k; ++i) {
            const WriteLogEntry *entry = &run->recovery.entries[i];
            if (!sector_disk_write_raw(&run->disk, entry->lba, entry->data)) return fail(run, label);
        }
        horizon[1][0] = k;
        snprintf(step, sizeof step, "%s + recovery cut=%" PRIu32, label, k);
        if (!judge(run, &horizon, false, step)) return false;
    }
    return true;
}

/* A failed CTRL_SYNC inside the operation (one-shot, as the firmware's diskio
 * retry would see a persistent one): the owner may retry past it or fail; the
 * same boot then continues through the settle path, and a later boot finishes
 * whatever that continuation could not. The operation's own writes land in
 * `run->live` and the continuation's in `run->recovery`, for the cuts and
 * drops judged after this case. */
static bool sync_failure_case(Run *run, uint32_t sync) {
    char label[160], step[200];
    snprintf(label, sizeof label, "sync failure=%" PRIu32, sync);
    SectorDisk *disk = &run->disk;
    sector_disk_reset_overlay(disk);
    write_log_reset(&run->live);
    write_log_reset(&run->recovery);
    disk->log = &run->live;
    disk->fail_sync_at = sync;
    bool mounted = mount(disk);
    if (mounted) (void)rs_run(run->scenario, 0, true);
    disk->fail_sync_at = -1;
    sector_disk_clear_sticky_error(disk);
    disk->log = &run->recovery;
    bool continued = mounted && rs_run(run->scenario, 1, false);
    bool closed = unmount();
    disk->log = NULL;
    if (!mounted || !closed) return fail(run, label);
    Horizon horizon = {{EVERY, EVERY}, {EVERY, EVERY}, {0, 0}};
    rs_forget(2);
    if (!continued) {
        if (!judge(run, &horizon, false, label)) return false;
        bool recovered = mount(disk) && rs_run(run->scenario, 2, true);
        if (!unmount() || !recovered) {
            snprintf(step, sizeof step, "%s: later boot did not complete the operation", label);
            return fail(run, step);
        }
        horizon[2][0] = EVERY;
        horizon[2][1] = EVERY;
    }
    snprintf(step, sizeof step, "%s + %s", label, continued ? "same-boot continuation" : "next boot");
    return judge(run, &horizon, true, step);
}

typedef struct {
    uint32_t cuts, tears, drops, reorders, syncs;
} Counts;

/* Power lost before the window of write `through` was synced: one file data
 * write of that window, `through` itself included, is missing while the rest
 * landed. FatFs's own metadata order inside a window is covered by the class
 * reorders. */
static bool drop_cases(Run *run, const WriteLog *log, FaultKind kind, uint32_t sync, uint32_t *drops) {
    for (uint32_t through = 0; through < log->count; ++through) {
        uint32_t window = log->entries[through].sync_window;
        /* Windows before the failed sync match the clean operation; judge the
         * failed window and any in-transaction settle/retry window after it. */
        if (kind == FAULT_LIVE_DROP && window < sync) continue;
        for (uint32_t i = through + 1u; i-- > 0 && log->entries[i].sync_window == window;) {
            if (cold_classify_sector(log->entries[i].lba, &run->classes) != SEC_CLASS_DATA) continue;
            Fault fault = {kind, i, through, sync, through + 1u, window};
            if (!fault_case(run, &fault)) return false;
            (*drops)++;
        }
    }
    return true;
}

/* The complete live run of a sync failure, then its same-boot continuation
 * through write `through` without write `skip` (EVERY for none). */
static bool replay_continuation(Run *run, uint32_t through, uint32_t skip) {
    if (!sector_disk_apply_cut(&run->disk, &run->live, run->live.count)) return false;
    for (uint32_t i = 0; i < through && i < run->recovery.count; ++i) {
        const WriteLog *log = &run->recovery;
        if (i != skip && !sector_disk_write_raw(&run->disk, log->entries[i].lba, log->entries[i].data)) return false;
    }
    return true;
}

/* The continuation after a failed sync settles and retries: cut it at every
 * write and drop each file data write of its unsynced windows, so a retry
 * that reports success without its own barrier is judged too. */
static bool continuation_cases(Run *run, uint32_t sync, Counts *counts) {
    const WriteLog *log = &run->recovery;
    char label[200];
    rs_forget(2);
    for (uint32_t k = 0; k < log->count; ++k) {
        Horizon horizon = {{EVERY, EVERY}, {k, EVERY}, {0, 0}};
        snprintf(label, sizeof label, "sync failure=%" PRIu32 " continuation cut=%" PRIu32, sync, k);
        if (!replay_continuation(run, k, EVERY)) return fail(run, label);
        if (!judge(run, &horizon, false, label)) return false;
        counts->cuts++;
    }
    for (uint32_t through = 0; through < log->count; ++through) {
        uint32_t window = log->entries[through].sync_window;
        for (uint32_t i = through + 1u; i-- > 0 && log->entries[i].sync_window == window;) {
            if (cold_classify_sector(log->entries[i].lba, &run->classes) != SEC_CLASS_DATA) continue;
            Horizon horizon = {{EVERY, EVERY}, {through + 1u, window}, {0, 0}};
            snprintf(label, sizeof label, "sync failure=%" PRIu32 " continuation drop=%" PRIu32 "/through=%" PRIu32,
                     sync, i, through);
            if (!replay_continuation(run, through + 1u, i)) return fail(run, label);
            if (!judge(run, &horizon, false, label)) return false;
            counts->drops++;
        }
    }
    return true;
}

static bool run_faults(Run *run, Counts *counts) {
    const WriteLog *log = &run->operation;
    Fault fault;
    for (uint32_t c = 0; c <= log->count; ++c) {
        fault = (Fault){FAULT_CUT, c, 0, 0, c, EVERY};
        if (!fault_case(run, &fault)) return false;
        counts->cuts++;
    }
    static const uint32_t tears[] = {1u, 256u, 511u};
    for (uint32_t i = 0; i < log->count; ++i) {
        for (size_t t = 0; t < sizeof tears / sizeof tears[0]; ++t) {
            fault = (Fault){FAULT_TEAR, i, tears[t], 0, i, EVERY};
            if (!fault_case(run, &fault)) return false;
            counts->tears++;
        }
    }
    if (!drop_cases(run, log, FAULT_DROP, 0, &counts->drops)) return false;
    for (uint32_t span = 0; span <= 1; ++span) {
        for (uint32_t w = 0; w + span <= log->sync_windows; ++w) {
            for (uint32_t mode = 0; mode < 4; ++mode) {
                fault = (Fault){FAULT_REORDER, w, span, mode, EVERY, w};
                if (!fault_case(run, &fault)) return false;
                counts->reorders++;
            }
        }
    }
    /* A failed sync leaves its window open: cut the live run anywhere after
     * it, or drop that window's unsynced data, and any success the owner
     * reported past the failure must still hold. */
    for (uint32_t sync = 0; sync < log->sync_windows; ++sync) {
        if (!sync_failure_case(run, sync) || !continuation_cases(run, sync, counts)) return false;
        const WriteLog *live = &run->live;
        for (uint32_t c = 1; c <= live->count; ++c) {
            if (live->entries[c - 1u].sync_window < sync) continue;
            fault = (Fault){FAULT_LIVE_CUT, c, 0, sync, c, EVERY};
            if (!fault_case(run, &fault)) return false;
            counts->cuts++;
        }
        if (!drop_cases(run, live, FAULT_LIVE_DROP, sync, &counts->drops)) return false;
        counts->syncs++;
    }
    return true;
}

static bool run_scenario(const SeedBundle *seed, uint32_t scenario, Counts *counts, uint32_t *judged) {
    Run run = {.seed = seed->name, .scenario = scenario};
    SectorImage base;
    if (!sector_image_alloc(&base, seed->image.sector_count)) return fail(&run, "image alloc");
    memcpy(base.data, seed->image.data, (size_t)base.sector_count * SECTOR_SIZE);

    /* The baseline lands directly in the base image, one boot per step. */
    SectorDisk build;
    bool ok = sector_disk_init_mutable(&build, &base) && mount(&build) && rs_baseline(scenario);
    ok = unmount() && ok;
    sector_disk_free(&build);
    if (!ok) {
        sector_image_free(&base);
        return fail(&run, "baseline steps were not confirmed");
    }

    ColdSnapshot before = {0}, after = {0};
    write_log_init(&run.operation);
    write_log_init(&run.live);
    write_log_init(&run.recovery);
    ok = sector_disk_init(&run.disk, &base) && cold_snapshot_capture(&run.disk, &before);
    if (ok) {
        run.disk.log = &run.operation;
        ok = mount(&run.disk) && rs_record(scenario);
        ok = unmount() && ok;
        run.disk.log = NULL;
        if (!ok) fail(&run, "clean operation was not confirmed");
    }
    ok = ok && run.operation.count > 0 && cold_snapshot_capture(&run.disk, &after);
    if (ok) {
        /* Negative-control invariant: an unrelated matching-prefix short-name
         * alias sharing a live record's cluster must never be exempted. */
        for (uint32_t i = 0; ok && i < after.count; ++i) {
            const ColdEntry *live = &after.entries[i];
            if (!live_record_file(live)) continue;
            ColdEntry alias = *live;
            alias.lfn_count = 0;
            snprintf(alias.full_path, sizeof alias.full_path, "%s/N~1.BAD", live->parent_path);
            memcpy(alias.sfn.raw, "N~1     BAD", 11u);
            if (shared_by_rename(&run, &alias, live)) {
                ok = fail(&run, "unrelated matching-prefix alias was exempted");
            }
            break;
        }
        run.classes = (MetaClassifierCtx){&before, &after};
        Horizon all = {{EVERY, EVERY}, {0, 0}, {0, 0}};
        ok = ok && judge(&run, &all, true, "clean") && run_faults(&run, counts);
    }
    if (ok) {
        printf("PASS reading-state [%s/%s]: %" PRIu32 " writes, %" PRIu32 " sync windows, "
               "%" PRIu32 " images judged, %" PRIu32 " recoveries\n",
               seed->name, rs_name(scenario), run.operation.count, run.operation.sync_windows,
               run.judged, run.recoveries);
        *judged += run.judged;
    }
    cold_snapshot_free(&before);
    cold_snapshot_free(&after);
    write_log_free(&run.operation);
    write_log_free(&run.live);
    write_log_free(&run.recovery);
    sector_disk_free(&run.disk);
    sector_image_free(&base);
    return ok;
}

int main(int argc, char **argv) {
    const char *only = argc > 1 ? argv[1] : NULL;
    static const SeedKind seeds[] = {SEED_EMPTY_FAT32, SEED_EMPTY_FAT16};
    Counts counts = {0};
    uint32_t judged = 0, ran = 0;
    for (size_t s = 0; s < sizeof seeds / sizeof seeds[0]; ++s) {
        SeedBundle seed;
        if (!seed_build(seeds[s], &seed)) {
            fprintf(stderr, "FAIL reading-state: seed %s\n", seed_kind_name(seeds[s]));
            return 1;
        }
        bool ok = true;
        for (uint32_t i = 0; ok && i < rs_scenarios(); ++i) {
            if (only && strcmp(only, rs_name(i)) != 0) continue;
            ok = run_scenario(&seed, i, &counts, &judged);
            ran++;
        }
        seed_free(&seed);
        if (!ok) return 1;
    }
    if (ran == 0) {
        fprintf(stderr, "FAIL reading-state: no scenario named %s\n", only);
        return 1;
    }
    printf("PASS reading-state matrix: %" PRIu32 " runs, %" PRIu32 " cuts, %" PRIu32 " tears, "
           "%" PRIu32 " unsynced drops, %" PRIu32 " reorders, %" PRIu32 " sync failures, "
           "%" PRIu32 " images judged\n",
           ran, counts.cuts, counts.tears, counts.drops, counts.reorders, counts.syncs, judged);
    return 0;
}
