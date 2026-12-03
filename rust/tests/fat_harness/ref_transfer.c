/* Reference v5 Add Books transfer: no automatic delete in Phase 1. */
#include "ref_transfer.h"
#include "vfs_adapter.h"

#include <ctype.h>
#include <errno.h>
#include <stdio.h>
#include <string.h>

const char *ref_mutation_name(RefMutation mut) {
    switch (mut) {
        case MUT_NONE:                      return "none";
        case MUT_UNLINK_ANYTHING:           return "unlink_anything";
        case MUT_SKIP_COMPARE_ON_DUPLICATE: return "skip_compare_on_duplicate";
        case MUT_SKIP_COMPARE_MEMCMP:       return "skip_compare_memcmp";
        case MUT_CREATE_NOT_CREATE_NEW:     return "create_not_create_new";
        case MUT_RENAME_OVERWRITES_DEST:    return "rename_overwrites_dest";
        case MUT_IGNORE_FAILED_SYNC:        return "ignore_failed_sync";
        case MUT_ACCEPT_SHORT_WRITE:        return "accept_short_write";
        case MUT_VFS_ACCEPT_POSITIVE_SHORT: return "vfs_accept_positive_short";
        case MUT_SKIP_STAGED_READBACK:      return "skip_staged_readback";
        case MUT_IGNORE_STAGED_MISMATCH:    return "ignore_staged_mismatch";
        case MUT_ADDED_WITHOUT_READBACK:    return "added_without_readback";
        case MUT_ADDED_AFTER_FAILED_W5:     return "added_after_failed_w5";
        case MUT_IGNORE_INCOMING_CAP:       return "ignore_incoming_cap";
        case MUT_IGNORE_LISTING_ERROR:      return "ignore_listing_error";
        case MUT_CONTINUE_AFTER_ERROR:      return "continue_after_error";
        case MUT_IGNORE_DISK_STICKY_ERROR:  return "ignore_disk_sticky_error";
        default:                            return "unknown";
    }
}

static bool ascii_ieq_n(const char *a, const char *b, size_t n) {
    for (size_t i = 0; i < n; ++i) {
        if (tolower((unsigned char)a[i]) != tolower((unsigned char)b[i])) return false;
    }
    return true;
}

static bool is_nxs_filename(const char *name) {
    if (strlen(name) != 12u) return false;
    if (!ascii_ieq_n(name, "NEWT", 4) || !ascii_ieq_n(name + 8, ".NXS", 4)) return false;
    for (int i = 4; i < 8; ++i) {
        if (!isalnum((unsigned char)name[i])) return false;
    }
    return true;
}

/* Verify file at `path` matches `payload[0..payload_len)` byte-for-byte.
 * Returns: 1 = exact match, 0 = different content/size, -1 = I/O error. */
static int compare_file_bytes(const char *path, const uint8_t *payload, uint32_t payload_len,
                              bool skip_memcmp_mutant) {
    FHFile f;
    if (fh_open(&f, path, FA_READ) != FR_OK) return -1;
    uint8_t buf[1024];
    uint32_t off = 0;
    int verdict = 1;
    while (off < payload_len) {
        UINT want = (payload_len - off) < sizeof(buf) ? (UINT)(payload_len - off) : (UINT)sizeof(buf);
        UINT br = 0;
        FRESULT fr = fh_read(&f, buf, want, &br);
        if (fr != FR_OK) {
            verdict = -1;
            break;
        }
        if (br == 0) {
            verdict = 0; /* file shorter than incoming payload */
            break;
        }
        if (!skip_memcmp_mutant && memcmp(buf, payload + off, br) != 0) {
            verdict = 0;
            break;
        }
        off += br;
    }
    if (verdict == 1) {
        UINT extra = 0;
        uint8_t tail = 0;
        FRESULT fr = fh_read(&f, &tail, 1, &extra);
        if (fr != FR_OK) verdict = -1;
        else if (extra != 0) verdict = 0; /* file longer than incoming payload */
    }
    if (fh_close(&f) != FR_OK) return -1;
    return verdict;
}

/* Pre-write stat check for a directory: sets *out_needs_create if absent, returns false on error/non-dir. */
static bool probe_dir_before_write(const char *path, bool *out_needs_create) {
    FILINFO fno;
    FRESULT fr = fh_stat(path, &fno);
    if (fr == FR_OK) {
        if ((fno.fattrib & AM_DIR) == 0) return false;
        *out_needs_create = false;
        return true;
    }
    if (fr == FR_NO_FILE || fr == FR_NO_PATH) {
        *out_needs_create = true;
        return true;
    }
    return false;
}

static bool ref_x2_count_incoming_ex(uint32_t *out_count, bool *out_dir_exists) {
    *out_count = 0;
    if (out_dir_exists) *out_dir_exists = false;
    FILINFO fno;
    FRESULT st = fh_stat("0:/Newt/Incoming", &fno);
    if (st == FR_NO_FILE || st == FR_NO_PATH) {
        return true; /* Missing folder counts as 0 and is NOT created by X2. */
    }
    if (st != FR_OK || (fno.fattrib & AM_DIR) == 0) {
        return false;
    }
    if (out_dir_exists) *out_dir_exists = true;
    FHDir dir;
    if (fh_opendir(&dir, "0:/Newt/Incoming") != FR_OK) return false;
    uint32_t count = 0;
    for (;;) {
        FILINFO entry;
        FRESULT fr = fh_readdir(&dir, &entry);
        if (fr != FR_OK) {
            (void)fh_closedir(&dir);
            return false;
        }
        if (entry.fname[0] == '\0') break;
        if (entry.fattrib & AM_DIR) continue;
        if (is_nxs_filename(entry.fname)) {
            count++;
        }
    }
    if (fh_closedir(&dir) != FR_OK) return false;
    *out_count = count;
    return true;
}

bool ref_x2_count_incoming(uint32_t *out_count) {
    return ref_x2_count_incoming_ex(out_count, NULL);
}

FHTransferOutcome ref_transfer_run(const RefTransferSpec *spec) {
    /* Clear diskio sticky write/sync error flag at the start of every book transfer. */
    sector_disk_clear_sticky_error(sector_disk_active());

    /* Intentional v5 negative control: attempts an unlink in /Newt/Incoming. */
    if (spec->mutation == MUT_UNLINK_ANYTHING) {
        FILINFO st;
        if (fh_stat("0:/Newt/Incoming", &st) == FR_OK) {
            FHDir dir;
            if (fh_opendir(&dir, "0:/Newt/Incoming") == FR_OK) {
                FILINFO entry;
                while (fh_readdir(&dir, &entry) == FR_OK && entry.fname[0] != '\0') {
                    if (!(entry.fattrib & AM_DIR)) {
                        char victim[FH_PATH_MAX];
                        snprintf(victim, sizeof(victim), "0:/Newt/Incoming/%s", entry.fname);
                        (void)fh_closedir(&dir);
                        (void)fh_unlink(victim);
                        return FH_OUTCOME_NOT_CONFIRMED;
                    }
                }
                (void)fh_closedir(&dir);
            }
        }
        return FH_OUTCOME_NOT_CONFIRMED;
    }

    /* 1. X2 cap check: count NEWTxxxx.NXS in /Newt/Incoming/ before each book.
     * Listing error pauses (X2c); >= 2 refuses with zero writes. */
    uint32_t nxs_count = 0;
    bool incoming_exists = false;
    if (!ref_x2_count_incoming_ex(&nxs_count, &incoming_exists)) {
        if (spec->mutation != MUT_IGNORE_LISTING_ERROR) {
            return FH_OUTCOME_PAUSED_X2C;
        }
    }
    if (nxs_count >= FH_INCOMING_CAP && spec->mutation != MUT_IGNORE_INCOMING_CAP) {
        return FH_OUTCOME_CAP_REFUSED;
    }

    /* 2. All pre-write stat checks BEFORE the first write:
     * probe /Newt and /Newt/Books, then compare destination before staging.
     * Any stat failure here aborts with ZERO sector writes. */
    bool need_newt = false;
    bool need_books = false;
    bool need_incoming = !incoming_exists;
    if (!probe_dir_before_write("0:/Newt", &need_newt)) return FH_OUTCOME_NOT_CONFIRMED;
    if (!probe_dir_before_write("0:/Newt/Books", &need_books)) return FH_OUTCOME_NOT_CONFIRMED;

    if (!spec->skip_compare_for_w5_race
        && spec->mutation != MUT_SKIP_COMPARE_ON_DUPLICATE
        && spec->mutation != MUT_RENAME_OVERWRITES_DEST) {
        FILINFO dest_st;
        FRESULT st = fh_stat(spec->dest_path, &dest_st);
        if (st == FR_OK) {
            if (dest_st.fattrib & AM_DIR) return FH_OUTCOME_DIFFERENT_COPY;
            int cmp = compare_file_bytes(spec->dest_path, spec->payload, spec->payload_len,
                                         spec->mutation == MUT_SKIP_COMPARE_MEMCMP);
            if (cmp < 0) return FH_OUTCOME_NOT_CONFIRMED;
            return (cmp == 1) ? FH_OUTCOME_ALREADY_ON_NEWT : FH_OUTCOME_DIFFERENT_COPY;
        } else if (st != FR_NO_FILE && st != FR_NO_PATH) {
            return FH_OUTCOME_NOT_CONFIRMED;
        }
    }

    /* 3. W1: create /Newt, /Newt/Books, /Newt/Incoming only when confirmed absent above. */
    if (need_newt) {
        FRESULT mr = fh_mkdir("0:/Newt");
        if (mr != FR_OK && mr != FR_EXIST) return FH_OUTCOME_NOT_CONFIRMED;
    }
    if (need_books) {
        FRESULT mr = fh_mkdir("0:/Newt/Books");
        if (mr != FR_OK && mr != FR_EXIST) return FH_OUTCOME_NOT_CONFIRMED;
    }
    if (need_incoming) {
        FRESULT mr = fh_mkdir("0:/Newt/Incoming");
        if (mr != FR_OK && mr != FR_EXIST) return FH_OUTCOME_NOT_CONFIRMED;
    }

    /* 4. W2: create-new stage NEWTxxxx.NXS (retry up to 8 stems on FR_EXIST), write, sync, close. */
    char nxs[FH_PATH_MAX] = {0};
    uint32_t attempts = spec->stem_count < REF_MAX_STEM_ATTEMPTS ? spec->stem_count : REF_MAX_STEM_ATTEMPTS;
    if (attempts == 0) return FH_OUTCOME_NOT_CONFIRMED;

    if (spec->use_vfs_adapter || spec->mutation == MUT_VFS_ACCEPT_POSITIVE_SHORT) {
        VfsFile vf;
        int err = 0;
        bool opened = false;
        int oflags = (spec->mutation == MUT_CREATE_NOT_CREATE_NEW)
                   ? (VFS_O_WRONLY | VFS_O_CREAT | VFS_O_TRUNC)
                   : (VFS_O_WRONLY | VFS_O_CREAT | VFS_O_EXCL);
        for (uint32_t a = 0; a < attempts; ++a) {
            snprintf(nxs, sizeof(nxs), "0:/Newt/Incoming/%s.NXS", spec->stems[a]);
            if (vfs_open(&vf, nxs, oflags, &err) == 0) {
                opened = true;
                break;
            }
            if (err != EEXIST) return FH_OUTCOME_NOT_CONFIRMED;
        }
        if (!opened) return FH_OUTCOME_NOT_CONFIRMED;

        uint32_t off = 0;
        bool write_ok = true;
        while (off < spec->payload_len) {
            size_t chunk = (spec->payload_len - off) > 1536u ? 1536u : (size_t)(spec->payload_len - off);
            int64_t n = vfs_write(&vf, spec->payload + off, chunk, &err);
            if (spec->mutation == MUT_VFS_ACCEPT_POSITIVE_SHORT) {
                if (n < 0) { write_ok = false; break; }
                off += (uint32_t)chunk;
            } else {
                if (n < 0 || (size_t)n != chunk) { write_ok = false; break; }
                off += (uint32_t)n;
            }
        }
        int fs_rc = write_ok ? vfs_fsync(&vf, &err) : -1;
        if (spec->mutation == MUT_IGNORE_FAILED_SYNC && write_ok) fs_rc = 0;
        int fc_rc = vfs_close(&vf, &err);
        if (!write_ok || fs_rc != 0 || fc_rc != 0) return FH_OUTCOME_NOT_CONFIRMED;
    } else {
        FHFile f;
        bool opened = false;
        BYTE open_mode = (spec->mutation == MUT_CREATE_NOT_CREATE_NEW)
                       ? (BYTE)(FA_CREATE_ALWAYS | FA_WRITE)
                       : (BYTE)(FA_CREATE_NEW | FA_WRITE);
        for (uint32_t a = 0; a < attempts; ++a) {
            snprintf(nxs, sizeof(nxs), "0:/Newt/Incoming/%s.NXS", spec->stems[a]);
            FRESULT fr = fh_open(&f, nxs, open_mode);
            if (fr == FR_OK) {
                opened = true;
                break;
            }
            if (fr != FR_EXIST) return FH_OUTCOME_NOT_CONFIRMED;
        }
        if (!opened) return FH_OUTCOME_NOT_CONFIRMED;

        uint32_t off = 0;
        bool write_ok = true;
        while (off < spec->payload_len) {
            UINT chunk = (spec->payload_len - off) > 1536u ? 1536u : (UINT)(spec->payload_len - off);
            UINT bw = 0;
            FRESULT fw = fh_write(&f, spec->payload + off, chunk, &bw);
            if (spec->mutation == MUT_ACCEPT_SHORT_WRITE) {
                if (fw != FR_OK && bw == 0) { write_ok = false; break; }
                off += chunk;
            } else if (spec->mutation == MUT_CONTINUE_AFTER_ERROR) {
                /* Intentional bug: ignores write error latch and keeps issuing writes. */
                off += chunk;
            } else {
                if (fw != FR_OK || bw != chunk) { write_ok = false; break; }
                off += bw;
            }
        }

        FRESULT fs = write_ok ? fh_sync(&f) : FR_DISK_ERR;
        if (spec->mutation == MUT_IGNORE_FAILED_SYNC && write_ok) fs = FR_OK;
        FRESULT fc = fh_close(&f);
        if (!write_ok || fs != FR_OK || fc != FR_OK) return FH_OUTCOME_NOT_CONFIRMED;
    }

    /* 4b. Staged read-back check before W5 (size and content match). */
    if (spec->mutation != MUT_SKIP_STAGED_READBACK) {
        int stage_cmp = compare_file_bytes(nxs, spec->payload, spec->payload_len,
                                           spec->mutation == MUT_SKIP_COMPARE_MEMCMP);
        if (spec->mutation == MUT_IGNORE_STAGED_MISMATCH) {
            if (stage_cmp < 0) return FH_OUTCOME_NOT_CONFIRMED;
        } else {
            if (stage_cmp != 1) return FH_OUTCOME_NOT_CONFIRMED;
        }
    }

    /* 4c. Check diskio sticky write/sync error before W5 (FatFs ff.c:1071 ignores FAT2 write errors). */
    if (spec->mutation != MUT_IGNORE_DISK_STICKY_ERROR) {
        if (sector_disk_had_write_or_sync_error(sector_disk_active())) return FH_OUTCOME_NOT_CONFIRMED;
    }

    /* 5. W5: rename stage into /Newt/Books/<name> (refuses a taken destination; no unlink). */
    FRESULT rfr = fh_rename(nxs, spec->dest_path);
    if (rfr != FR_OK) {
        if (spec->mutation == MUT_ADDED_AFTER_FAILED_W5) {
            return FH_OUTCOME_ADDED;
        }
        return FH_OUTCOME_NOT_CONFIRMED;
    }

    /* 6. Destination read-back: "Added" requires successful W5, matching read-back, AND zero
     * disk-layer write/sync errors (including FAT2 mirror writes that FatFs does not propagate). */
    if (spec->mutation == MUT_ADDED_WITHOUT_READBACK) {
        return FH_OUTCOME_ADDED;
    }
    int dest_cmp = compare_file_bytes(spec->dest_path, spec->payload, spec->payload_len,
                                      spec->mutation == MUT_SKIP_COMPARE_MEMCMP);
    if (dest_cmp != 1) return FH_OUTCOME_NOT_CONFIRMED;
    if (spec->mutation != MUT_IGNORE_DISK_STICKY_ERROR) {
        if (sector_disk_had_write_or_sync_error(sector_disk_active())) return FH_OUTCOME_NOT_CONFIRMED;
    }

    return FH_OUTCOME_ADDED;
}
