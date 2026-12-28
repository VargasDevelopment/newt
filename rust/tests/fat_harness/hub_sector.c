// SPDX-License-Identifier: MIT
/* Host Native I/O bridge and cold replay driver for the Hub record owners
 * (hub_sector_port.rs). Every cut, tear, cross-window drop and reorder of an
 * owner's write must cold-boot to a value it allows, with no write. */
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "cold_check.h"
#include "ff.h"
#include "seeds.h"

#define STATE "0:/Newt/State"
#define JOURNAL STATE "/newt-hub.nhj"

/* Same order as hub_sector_port.rs. CREATE writes the owner's OLD value
 * where there is nothing yet; UPDATE replaces OLD with NEW. RESTORE_CUT
 * allows nothing yet or OLD, RESTORE_EXISTING only OLD or NEW. OR_UNREADABLE
 * also allows a read that failed outright. */
enum { CREATE, UPDATE, RESTORE_OLD, RESTORE_NEW, RESTORE_CUT, RESTORE_EXISTING, UNREADABLE };
enum { OR_UNREADABLE = 8 };
enum { JOURNAL_CASE, ROSTER_CASE, BOOK_CASE, CUTOVER_CASE, ENROLLMENT_CASE, CASES };
bool hub_sector_owner(unsigned owner, unsigned operation);

static const char *const names[] = {".nhj", ".nhr", ".nhb", ".nhc", ".nhe"};

static FATFS fs;
static FIL file;
static SectorDisk disk;

typedef struct {
    int64_t size;
    uint64_t inode, device;
    int64_t seconds;
    uint32_t nanos, kind;
} WireStat;

/* FatFs found a cluster chain broken (FR_INT_ERR) since the last boot. */
static bool broken_chain;

static int status(FRESULT result) {
    if (result == FR_INT_ERR) broken_chain = true;
    switch (result) {
    case FR_OK: return 0;
    case FR_NO_FILE: case FR_NO_PATH: return 2;
    case FR_EXIST: return 3;
    case FR_DISK_ERR: case FR_NOT_READY: return 6;
    default: return 5;
    }
}

/* One FIL: the owners hold one file at a time. */
int newt_io_open(const char *path, uint32_t mode, int *fd) {
    const BYTE flags[] = {FA_READ, FA_READ, FA_READ | FA_WRITE,
        FA_CREATE_NEW | FA_READ | FA_WRITE, FA_READ | FA_WRITE,
        FA_CREATE_NEW | FA_WRITE, FA_CREATE_ALWAYS | FA_WRITE};
    assert(mode < sizeof(flags) && !file.obj.fs);
    int rc = status(f_open(&file, path, flags[mode]));
    if (!rc) *fd = 1;
    return rc;
}

int newt_io_close(int fd) {
    assert(fd == 1);
    int rc = status(f_close(&file));
    memset(&file, 0, sizeof(file));
    return rc;
}

/* As the pinned VFS: bytes that moved are a short count, not an error. */
int newt_io_read(int fd, uint8_t *out, size_t size, size_t *read) {
    assert(fd == 1 && size <= UINT32_MAX);
    UINT received = 0;
    int rc = status(f_read(&file, out, (UINT)size, &received));
    *read = received;
    return received ? 0 : rc;
}

int newt_io_write(int fd, const uint8_t *data, size_t size, size_t *written) {
    assert(fd == 1 && size <= UINT32_MAX);
    UINT accepted = 0;
    int rc = status(f_write(&file, data, (UINT)size, &accepted));
    *written = accepted;
    return accepted ? 0 : rc;
}

int newt_io_seek(int fd, uint32_t at, uint64_t *position) {
    assert(fd == 1);
    int rc = status(f_lseek(&file, at));
    *position = f_tell(&file);
    return rc;
}

int newt_io_truncate(int fd, uint32_t bytes) {
    assert(fd == 1);
    FRESULT result = f_lseek(&file, bytes);
    return status(result == FR_OK ? f_truncate(&file) : result);
}

int newt_io_sync(int fd) {
    assert(fd == 1);
    return status(f_sync(&file));
}

int newt_io_fstat(int fd, WireStat *out) {
    assert(fd == 1);
    *out = (WireStat){.size = f_size(&file), .kind = 1};
    return 0;
}

int newt_io_stat(const char *path, uint32_t no_follow, WireStat *out) {
    (void)no_follow;
    /* f_stat refuses the volume root; the pinned VFS answers it as a folder. */
    if (strcmp(path, "0:") == 0 || strcmp(path, "0:/") == 0) {
        *out = (WireStat){.kind = 2};
        return 0;
    }
    FILINFO info;
    FRESULT result = f_stat(path, &info);
    if (result == FR_OK)
        *out = (WireStat){.size = info.fsize, .kind = (info.fattrib & AM_DIR) ? 2u : 1u};
    return status(result);
}

int newt_io_mkdir(const char *path) { return status(f_mkdir(path)); }
int newt_io_unlink(const char *path) { return status(f_unlink(path)); }

static void boot(void) {
    assert(f_mount(NULL, "0:", 0) == FR_OK);
    memset(&file, 0, sizeof(file));
    memset(&fs, 0, sizeof(fs));
    sector_disk_bind_active(&disk);
    assert(f_mount(&fs, "0:", 1) == FR_OK);
    broken_chain = false;
}

typedef enum { HELD, WRONG, WROTE, STUCK, JOURNAL_LOST, RECREATED_WRONG, MISREAD } Outcome;
static const char *const outcomes[] = {"held", "wrong record", "wrote during recovery",
                                       "creation cannot resume", "journal lost",
                                       "creating again left a wrong record",
                                       "a failed read decoded another record"};

/* Fail read `at` of a cold boot's recovery. The owner may refuse the record
 * but must not decode another one. */
static bool fail_read(unsigned owner, unsigned expected, uint64_t at) {
    disk.fail_read_at = (int64_t)at;
    const bool allowed = hub_sector_owner(owner, expected | OR_UNREADABLE);
    const bool fired = disk.read_calls > at;
    sector_disk_reset_faults(&disk);
    assert(fired);
    return allowed;
}

/* Cold boot, fail the first recovery read, then boot and read again. That
 * failure must never repair, dispose of credentials or write. The journal,
 * enrolled before any other record, must still stand. */
static Outcome verify(unsigned owner, unsigned expected, bool unlink_journal) {
    boot();
    const uint64_t writes = disk.sector_writes_attempted;
    if (unlink_journal) assert(newt_io_unlink(JOURNAL) == 0);
    const bool refused = fail_read(owner, expected, disk.read_calls);
    boot();
    const bool good = hub_sector_owner(owner, expected);
    const bool journal = owner == JOURNAL_CASE || hub_sector_owner(JOURNAL_CASE, RESTORE_OLD);
    if (disk.sector_writes_attempted != writes) return WROTE;
    if (!journal) return JOURNAL_LOST;
    if (!refused) return MISREAD;
    return good ? HELD : WRONG;
}

/* A cut creation must also stay recoverable: creating again succeeds. */
static Outcome recover(unsigned owner, unsigned expected) {
    const Outcome read = verify(owner, expected, false);
    if (read != HELD || expected != RESTORE_CUT) return read;
    boot();
    if (!hub_sector_owner(owner, CREATE)) return STUCK;
    const Outcome again = verify(owner, RESTORE_OLD, false);
    return again == WRONG ? RECREATED_WRONG : again;
}

static void require(Outcome got, unsigned owner, bool established, const char *fault, uint32_t at) {
    if (got == HELD) return;
    printf("FAIL Hub FAT %s %s: %s %u: %s\n", names[owner], established ? "update" : "create",
           fault, at, outcomes[got]);
    exit(1);
}

/* Fail each read of a clean recovery in turn, not just the first: slot and
 * barrier read failures must not write or lose the record either. */
static uint64_t sweep_reads(unsigned owner, unsigned expected, bool established) {
    boot();
    const uint64_t first = disk.read_calls;
    assert(hub_sector_owner(owner, expected));
    const uint64_t reads = disk.read_calls - first;
    for (uint64_t k = 0; k < reads; ++k) {
        boot();
        const uint64_t writes = disk.sector_writes_attempted;
        const bool refused = fail_read(owner, expected, disk.read_calls + k);
        if (disk.sector_writes_attempted != writes) require(WROTE, owner, established, "failed read", (uint32_t)k);
        if (!refused) require(MISREAD, owner, established, "failed read", (uint32_t)k);
        boot();
        if (!hub_sector_owner(owner, expected)) require(WRONG, owner, established, "after failed read", (uint32_t)k);
    }
    return reads;
}

static void matrix(unsigned owner, bool established, bool controls) {
    SeedBundle seed;
    assert(seed_build(SEED_EMPTY_FAT16, &seed));
    assert(sector_disk_init_mutable(&disk, &seed.image));
    boot();
    assert(f_mkdir("0:/Newt") == FR_OK && f_mkdir(STATE) == FR_OK);
    if (owner != JOURNAL_CASE) assert(hub_sector_owner(JOURNAL_CASE, CREATE));
    if (established) assert(hub_sector_owner(owner, CREATE));
    assert(f_mount(NULL, "0:", 0) == FR_OK);
    sector_disk_free(&disk);

    WriteLog log;
    write_log_init(&log);
    assert(sector_disk_init(&disk, &seed.image));
    ColdSnapshot before, after;
    assert(cold_snapshot_capture(&disk, &before));
    boot();
    disk.log = &log;
    assert(hub_sector_owner(owner, established ? UPDATE : CREATE));
    disk.log = NULL;
    assert(log.count > 0 && cold_snapshot_capture(&disk, &after));
    const unsigned written = established ? RESTORE_NEW : RESTORE_OLD;
    require(verify(owner, written, false), owner, established, "complete after write", log.count);
    const uint64_t failed_reads = sweep_reads(owner, written, established);

    bool saw[4] = {0};
    uint32_t lost_allocations = 0;
    MetaClassifierCtx geometry = {.before = &before, .after = &after};
    const unsigned expected = established ? RESTORE_EXISTING : RESTORE_CUT;
    for (uint32_t i = 0; i < log.count; ++i) {
        assert(sector_disk_apply_cut(&disk, &log, i));
        require(recover(owner, expected), owner, established, "cut before write", i);
        assert(sector_disk_apply_tear(&disk, &log, i, 71));
        require(recover(owner, expected), owner, established, "tear of write", i);
        SectorClass cls = cold_classify_sector(log.entries[i].lba, &geometry);
        saw[cls] = true;
        if (cls != SEC_CLASS_DATA) {
            assert(sector_disk_apply_cross_window_drop(&disk, &log, i, log.count - 1));
            const Outcome got = recover(owner, expected);
            /* Decision 33, as harness_main.c records it: losing the FAT1 sector
             * that allocated a new file leaves it unreadable. Only a read that
             * fails outright on FatFs's broken chain is excused; a decoded or
             * damaged wrong value, a lost journal or any write still fails
             * (verify ran just before). */
            boot();
            const uint64_t writes = disk.sector_writes_attempted;
            if (got == WRONG && cls == SEC_CLASS_FAT1 && !established
                    && hub_sector_owner(owner, UNREADABLE) && broken_chain
                    && disk.sector_writes_attempted == writes)
                ++lost_allocations;
            else require(got, owner, established, "cross-window drop of write", i);
        }
    }
    for (uint32_t win = 0; win <= log.entries[log.count - 1].sync_window; ++win) {
        for (ReorderMode mode = REORDER_DATA_ONLY; mode <= REORDER_FAT2_ONLY; ++mode) {
            assert(sector_disk_apply_reorder_range(&disk, &log, win, win + 1, mode,
                                                  cold_classify_sector, &geometry));
            char fault[40];
            snprintf(fault, sizeof(fault), "reorder %s of window", reorder_mode_name(mode));
            require(recover(owner, expected), owner, established, fault, win);
        }
    }
    if (!established) assert(saw[SEC_CLASS_FAT1] && saw[SEC_CLASS_FAT2] && saw[SEC_CLASS_DIR_META]);
    if (controls) {
        // The exact-value check refuses the card as it was before the write.
        assert(sector_disk_apply_cut(&disk, &log, 0));
        assert(verify(owner, written, false) == WRONG);
        printf("PASS Hub FAT control %s %s: the record before the write is refused\n",
               names[owner], established ? "update" : "create");
        if (owner == JOURNAL_CASE && established) {
            assert(sector_disk_apply_cut(&disk, &log, log.count));
            assert(verify(owner, RESTORE_EXISTING, true) == WROTE);
            puts("PASS Hub FAT control: recovery unlink detected");
        }
    }
    if (lost_allocations)
        printf("RECORDED Hub FAT %s create: %u lost FAT1 allocations unreadable, no write "
               "(Decision 33, recorded assumption, not a failure)\n", names[owner], lost_allocations);
    printf("PASS Hub FAT %s %s: %u writes, %u sync windows, %llu failed reads\n",
           names[owner], established ? "update" : "create", log.count, log.sync_windows,
           (unsigned long long)failed_reads);
    assert(f_mount(NULL, "0:", 0) == FR_OK);
    cold_snapshot_free(&after);
    cold_snapshot_free(&before);
    write_log_free(&log);
    sector_disk_free(&disk);
    seed_free(&seed);
}

int main(int argc, char **argv) {
    const bool controls = argc == 2 && strcmp(argv[1], "--negative-controls") == 0;
    if (argc > 1 && !controls) return 2;
    for (unsigned owner = 0; owner < CASES; ++owner) {
        matrix(owner, false, controls);
        matrix(owner, true, controls);
    }
    return 0;
}
