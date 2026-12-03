/* Programmatic FAT16/FAT32 seed image builders (including Astra's two permanent v4 seeds). */
#include "seeds.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "ff.h"

static void wr32(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v & 0xFFu);
    p[1] = (uint8_t)((v >> 8) & 0xFFu);
    p[2] = (uint8_t)((v >> 16) & 0xFFu);
    p[3] = (uint8_t)((v >> 24) & 0xFFu);
}

static uint32_t rd32_s(const uint8_t *p) {
    return (uint32_t)p[0]
         | ((uint32_t)p[1] << 8)
         | ((uint32_t)p[2] << 16)
         | ((uint32_t)p[3] << 24);
}

const char *seed_kind_name(SeedKind kind) {
    switch (kind) {
        case SEED_EMPTY_FAT32:                    return "empty_fat32";
        case SEED_EMPTY_FAT16:                    return "empty_fat16";
        case SEED_DIR_BOUNDARY_FRAG_FAT32:        return "dir_boundary_frag_fat32";
        case SEED_DIR_BOUNDARY_FRAG_FAT16:        return "dir_boundary_frag_fat16";
        case SEED_LFN_BOUNDARIES_FAT32:           return "lfn_boundaries_fat32";
        case SEED_FSINFO_MISMATCH_FAT32:          return "fsinfo_mismatch_fat32";
        case SEED_V4_LOST_MARKER_CUT33_FAT16:     return "v4_lost_marker_cut33_fat16";
        case SEED_V4_STALE_TAG_READER_FILE_FAT32: return "v4_stale_tag_reader_file_fat32";
        default:                                  return "unknown";
    }
}

static bool write_pattern_file(const char *path, uint32_t size, uint32_t salt) {
    FIL fp;
    FRESULT fr = f_open(&fp, path, FA_CREATE_NEW | FA_WRITE);
    if (fr != FR_OK) {
        fprintf(stderr, "seed: f_open(%s) failed: %d\n", path, (int)fr);
        return false;
    }
    uint8_t buf[1024];
    uint32_t written = 0;
    while (written < size) {
        UINT chunk = (size - written) < sizeof(buf) ? (UINT)(size - written) : (UINT)sizeof(buf);
        for (UINT i = 0; i < chunk; ++i) {
            uint32_t pos = written + i;
            buf[i] = (uint8_t)((pos * 131u + salt * 17u + 0x5Au) & 0xFFu);
        }
        UINT bw = 0;
        fr = f_write(&fp, buf, chunk, &bw);
        if (fr != FR_OK || bw != chunk) {
            f_close(&fp);
            fprintf(stderr, "seed: f_write(%s) failed: fr=%d bw=%u\n", path, (int)fr, bw);
            return false;
        }
        written += chunk;
    }
    fr = f_sync(&fp);
    FRESULT fr2 = f_close(&fp);
    return fr == FR_OK && fr2 == FR_OK;
}

static bool write_raw_bytes_file(const char *path, const void *data, uint32_t len) {
    FIL fp;
    FRESULT fr = f_open(&fp, path, FA_CREATE_NEW | FA_WRITE);
    if (fr != FR_OK) return false;
    UINT bw = 0;
    fr = (len > 0) ? f_write(&fp, data, (UINT)len, &bw) : FR_OK;
    FRESULT fs = (fr == FR_OK && bw == len) ? f_sync(&fp) : FR_DISK_ERR;
    FRESULT fc = f_close(&fp);
    return fr == FR_OK && bw == len && fs == FR_OK && fc == FR_OK;
}

static bool mkfs_image(SectorImage *img, uint32_t sectors, BYTE fmt, DWORD au_bytes) {
    if (!sector_image_alloc(img, sectors)) return false;
    SectorDisk disk;
    if (!sector_disk_init_mutable(&disk, img)) {
        sector_image_free(img);
        return false;
    }
    sector_disk_bind_active(&disk);

    MKFS_PARM opt;
    memset(&opt, 0, sizeof(opt));
    opt.fmt = (BYTE)(fmt | FM_SFD);
    opt.n_fat = 2;
    opt.align = 1;
    opt.n_root = (fmt == FM_FAT) ? 512 : 0;
    opt.au_size = au_bytes;

    uint8_t work[4096];
    FRESULT fr = f_mkfs("0:", &opt, work, sizeof(work));
    sector_disk_free(&disk);
    if (fr != FR_OK) {
        fprintf(stderr, "seed: f_mkfs failed: %d\n", (int)fr);
        sector_image_free(img);
        return false;
    }
    return true;
}

static bool ensure_newt_dirs(void) {
    if (f_mkdir("0:/Newt") != FR_OK) return false;
    if (f_mkdir("0:/Newt/Books") != FR_OK) return false;
    if (f_mkdir("0:/Newt/Incoming") != FR_OK) return false;
    return true;
}

static const ColdEntry *find_snap_entry(const ColdSnapshot *snap, const char *path) {
    for (uint32_t i = 0; i < snap->count; ++i) {
        if (strcmp(snap->entries[i].full_path, path) == 0) return &snap->entries[i];
    }
    return NULL;
}

static uint32_t lba_to_cluster(const FatGeom *g, uint32_t lba) {
    return 2u + (lba - g->data_start_lba) / g->sectors_per_cluster;
}

static bool fill_fragmented_dir_boundary(const char *dir_path, const char *prefix,
                                         const char *ext, const char *spacer_path,
                                         uint32_t slots_per_cluster,
                                         const char *special_last_name,
                                         uint32_t salt_base) {
    uint32_t first_cluster_files = slots_per_cluster - 2u;
    char path[256];
    for (uint32_t i = 0; i < first_cluster_files; ++i) {
        snprintf(path, sizeof(path), "%s/%s%02u.%s", dir_path, prefix, i + 1u, ext);
        if (!write_pattern_file(path, 1200u + (i % 4u) * 311u, salt_base + i)) return false;
    }
    if (!write_pattern_file(spacer_path, 4096u, salt_base + 500u)) return false;
    for (uint32_t i = 0; i < slots_per_cluster; ++i) {
        if (special_last_name && i + 1u == slots_per_cluster) {
            snprintf(path, sizeof(path), "%s/%s", dir_path, special_last_name);
        } else {
            snprintf(path, sizeof(path), "%s/%s%02u.%s", dir_path, prefix, first_cluster_files + i + 1u, ext);
        }
        if (!write_pattern_file(path, 1500u + (i % 3u) * 409u, salt_base + 100u + i)) return false;
    }
    return true;
}

bool seed_build(SeedKind kind, SeedBundle *out) {
    memset(out, 0, sizeof(*out));
    out->kind = kind;
    out->name = seed_kind_name(kind);

    bool ok = false;
    if (kind == SEED_EMPTY_FAT32) {
        out->description = "Empty freshly-formatted FAT32 volume (512B clusters)";
        ok = mkfs_image(&out->image, 67584u, FM_FAT32, 512u);
    } else if (kind == SEED_EMPTY_FAT16) {
        out->description = "Empty freshly-formatted FAT16 volume (1024B clusters)";
        ok = mkfs_image(&out->image, 16384u, FM_FAT, 1024u);
    } else if (kind == SEED_DIR_BOUNDARY_FRAG_FAT32) {
        out->description = "FAT32 with /Newt/Books & /Newt/Incoming fragmented and full to exact cluster boundaries";
        if (!mkfs_image(&out->image, 67584u, FM_FAT32, 512u)) return false;
        SectorDisk disk;
        if (!sector_disk_init_mutable(&disk, &out->image)) { sector_image_free(&out->image); return false; }
        sector_disk_bind_active(&disk);
        FATFS fs;
        ok = (f_mount(&fs, "0:", 1) == FR_OK)
          && ensure_newt_dirs()
          && fill_fragmented_dir_boundary("0:/Newt/Books", "BK", "EPB", "0:/SPACER1.BIN", 16u, "COLLIDE.EPB", 10u)
          && fill_fragmented_dir_boundary("0:/Newt/Incoming", "IN", "DAT", "0:/SPACER2.BIN", 16u, "FOREIGN.DAT", 200u);
        f_mount(NULL, "0:", 0);
        sector_disk_free(&disk);
        snprintf(out->existing_book_path, sizeof(out->existing_book_path), "0:/Newt/Books/COLLIDE.EPB");
        snprintf(out->foreign_incoming_path, sizeof(out->foreign_incoming_path), "0:/Newt/Incoming/FOREIGN.DAT");
    } else if (kind == SEED_DIR_BOUNDARY_FRAG_FAT16) {
        out->description = "FAT16 with /Newt/Books & /Newt/Incoming fragmented and full to exact cluster boundaries";
        if (!mkfs_image(&out->image, 16384u, FM_FAT, 1024u)) return false;
        SectorDisk disk;
        if (!sector_disk_init_mutable(&disk, &out->image)) { sector_image_free(&out->image); return false; }
        sector_disk_bind_active(&disk);
        FATFS fs;
        ok = (f_mount(&fs, "0:", 1) == FR_OK)
          && ensure_newt_dirs()
          && fill_fragmented_dir_boundary("0:/Newt/Books", "BK", "EPB", "0:/SPACER1.BIN", 32u, "COLLIDE.EPB", 30u)
          && fill_fragmented_dir_boundary("0:/Newt/Incoming", "IN", "DAT", "0:/SPACER2.BIN", 32u, "FOREIGN.DAT", 300u);
        f_mount(NULL, "0:", 0);
        sector_disk_free(&disk);
        snprintf(out->existing_book_path, sizeof(out->existing_book_path), "0:/Newt/Books/COLLIDE.EPB");
        snprintf(out->foreign_incoming_path, sizeof(out->foreign_incoming_path), "0:/Newt/Incoming/FOREIGN.DAT");
    } else if (kind == SEED_LFN_BOUNDARIES_FAT32) {
        out->description = "FAT32 (2 sec/cluster) with LFN crossing sector boundary, LFN crossing non-contiguous cluster boundary, and adjacent sentinels";
        if (!mkfs_image(&out->image, 135168u, FM_FAT32, 1024u)) return false;
        SectorDisk disk;
        if (!sector_disk_init_mutable(&disk, &out->image)) { sector_image_free(&out->image); return false; }
        sector_disk_bind_active(&disk);
        FATFS fs;
        ok = (f_mount(&fs, "0:", 1) == FR_OK) && ensure_newt_dirs();
        if (ok) {
            char path[256];
            for (uint32_t i = 0; i < 12u && ok; ++i) {
                snprintf(path, sizeof(path), "0:/Newt/Books/S%02u.EPB", i + 1u);
                ok = write_pattern_file(path, 2300u + i * 73u, 400u + i);
            }
            if (ok) ok = write_pattern_file("0:/Newt/Books/Sector Boundary Long Book Title.epub", 3500u, 450u);
            for (uint32_t i = 0; i < 12u && ok; ++i) {
                snprintf(path, sizeof(path), "0:/Newt/Books/T%02u.EPB", i + 1u);
                ok = write_pattern_file(path, 1800u + i * 59u, 500u + i);
            }
            if (ok) ok = write_pattern_file("0:/SPACER_LFN.BIN", 4096u, 550u);
            if (ok) ok = write_pattern_file("0:/Newt/Books/Cluster Boundary Long Book Title.epub", 4200u, 560u);
            if (ok) ok = write_pattern_file("0:/Newt/Books/Adjacent Sentinel.epub", 2777u, 570u);
            for (uint32_t i = 0; i < 12u && ok; ++i) {
                snprintf(path, sizeof(path), "0:/Newt/Incoming/P%02u.DAT", i + 1u);
                ok = write_pattern_file(path, 600u + i * 37u, 600u + i);
            }
            if (ok) ok = write_pattern_file("0:/Newt/Incoming/Incoming Sector Crossing Sentinel.txt", 1111u, 650u);
            if (ok) ok = write_pattern_file("0:/Newt/Incoming/Foreign Adjacent.txt", 777u, 660u);
        }
        f_mount(NULL, "0:", 0);
        sector_disk_free(&disk);
        snprintf(out->existing_book_path, sizeof(out->existing_book_path), "0:/Newt/Books/Adjacent Sentinel.epub");
        snprintf(out->foreign_incoming_path, sizeof(out->foreign_incoming_path), "0:/Newt/Incoming/Foreign Adjacent.txt");
    } else if (kind == SEED_FSINFO_MISMATCH_FAT32) {
        out->description = "FAT32 whose raw FSInfo free-cluster count and next-free hint disagree with the FAT";
        if (!mkfs_image(&out->image, 67584u, FM_FAT32, 512u)) return false;
        SectorDisk disk;
        if (!sector_disk_init_mutable(&disk, &out->image)) { sector_image_free(&out->image); return false; }
        sector_disk_bind_active(&disk);
        FATFS fs;
        ok = (f_mount(&fs, "0:", 1) == FR_OK)
          && ensure_newt_dirs()
          && write_pattern_file("0:/Newt/Books/Lantern One.epub", 6144u, 701u)
          && write_pattern_file("0:/Newt/Books/Lantern Two.epub", 8192u, 702u)
          && write_pattern_file("0:/Newt/Incoming/User Note.txt", 1024u, 703u);
        f_mount(NULL, "0:", 0);

        if (ok) {
            ColdSnapshot tmp;
            if (!cold_snapshot_capture(&disk, &tmp)) {
                ok = false;
            } else {
                const ColdEntry *book1 = find_snap_entry(&tmp, "0:/Newt/Books/Lantern One.epub");
                uint8_t fsi[SECTOR_SIZE];
                if (!book1 || tmp.geom.fsinfo_lba == 0
                    || !sector_disk_read_raw(&disk, tmp.geom.fsinfo_lba, fsi)
                    || rd32_s(fsi + 0) != 0x41615252u
                    || rd32_s(fsi + 484) != 0x61417272u
                    || rd32_s(fsi + 508) != 0xAA550000u) {
                    ok = false;
                } else {
                    uint32_t actual_free = 0;
                    for (uint32_t c = 2u; c < tmp.geom.cluster_count + 2u; ++c) {
                        if (fat_read_entry(&disk, &tmp.geom, 0, c) == 0u) actual_free++;
                    }
                    uint32_t bogus_free = (actual_free > 1000u) ? (actual_free - 777u) : (actual_free + 777u);
                    wr32(fsi + 488, bogus_free);
                    wr32(fsi + 492, book1->start_cluster);
                    ok = sector_disk_write_raw(&disk, tmp.geom.fsinfo_lba, fsi);
                }
                cold_snapshot_free(&tmp);
            }
        }
        sector_disk_free(&disk);
        snprintf(out->existing_book_path, sizeof(out->existing_book_path), "0:/Newt/Books/Lantern One.epub");
        snprintf(out->foreign_incoming_path, sizeof(out->foreign_incoming_path), "0:/Newt/Incoming/User Note.txt");
    } else if (kind == SEED_V4_LOST_MARKER_CUT33_FAT16) {
        /* Astra v4 reproduction #1 (permanent seed): FAT16 cut mid-f_rename with no marker,
         * leaving /Newt/Incoming/NEWT0001.NXS and /Newt/Books/Crosslinked v4 Book.epub sharing
         * the exact same cluster chain (and a stale NEWT0001.NXO tag, no .NXM marker). */
        out->description = "Astra v4 repro #1: FAT16 mid-rename cut with lost marker (NEWT0001.NXS and landed book share chain)";
        out->has_seed_internal_crosslink = true;
        SeedBundle base;
        if (!seed_build(SEED_DIR_BOUNDARY_FRAG_FAT16, &base)) return false;

        SectorDisk sim;
        if (!sector_disk_init(&sim, &base.image)) { seed_free(&base); return false; }
        WriteLog wlog;
        write_log_init(&wlog);
        sim.log = &wlog;
        sector_disk_bind_active(&sim);

        FATFS fs;
        const char *tag = "NEWT-X3-DEVICE-OWNER-0001";
        bool staged = (f_mount(&fs, "0:", 1) == FR_OK)
                   && write_raw_bytes_file("0:/Newt/Incoming/NEWT0001.NXO", tag, (uint32_t)strlen(tag))
                   && write_pattern_file("0:/Newt/Incoming/NEWT0001.NXS", 5120u, 901u)
                   && (f_rename("0:/Newt/Incoming/NEWT0001.NXS", "0:/Newt/Books/Crosslinked v4 Book.epub") == FR_OK);
        f_mount(NULL, "0:", 0);
        sim.log = NULL;

        int32_t cross_cut = -1;
        if (staged) {
            for (uint32_t cut = 0; cut <= wlog.count; ++cut) {
                if (!sector_disk_apply_cut(&sim, &wlog, cut)) break;
                if (cold_raw_path_exists(&sim, "0:/Newt/Books/Crosslinked v4 Book.epub")
                    && cold_raw_path_exists(&sim, "0:/Newt/Incoming/NEWT0001.NXS")) {
                    cross_cut = (int32_t)cut;
                    break;
                }
            }
        }
        if (cross_cut >= 0 && sector_disk_apply_cut(&sim, &wlog, (uint32_t)cross_cut)
            && sector_image_alloc(&out->image, base.image.sector_count)) {
            for (uint32_t lba = 0; lba < out->image.sector_count; ++lba) {
                sector_disk_read_raw(&sim, lba, out->image.data + (size_t)lba * SECTOR_SIZE);
            }
            ok = true;
        }
        write_log_free(&wlog);
        sector_disk_free(&sim);
        seed_free(&base);
        snprintf(out->existing_book_path, sizeof(out->existing_book_path), "0:/Newt/Books/Crosslinked v4 Book.epub");
        snprintf(out->foreign_incoming_path, sizeof(out->foreign_incoming_path), "0:/Newt/Incoming/NEWT0001.NXS");
    } else if (kind == SEED_V4_STALE_TAG_READER_FILE_FAT32) {
        /* Astra v4 reproduction #2 (permanent seed): stale .NXO tag from a previous cut plus a
         * reader-made file named NEWT0001.NXS (no marker). Under v5 neither may ever be deleted. */
        out->description = "Astra v4 repro #2: FAT32 with stale NEWT0001.NXO tag plus reader-made NEWT0001.NXS";
        if (!mkfs_image(&out->image, 67584u, FM_FAT32, 512u)) return false;
        SectorDisk disk;
        if (!sector_disk_init_mutable(&disk, &out->image)) { sector_image_free(&out->image); return false; }
        sector_disk_bind_active(&disk);
        FATFS fs;
        const char *stale_tag = "NEWT-X3-DEVICE-OWNER-0001";
        ok = (f_mount(&fs, "0:", 1) == FR_OK)
          && ensure_newt_dirs()
          && write_pattern_file("0:/Newt/Books/Reader Library Book.epub", 4096u, 801u)
          && write_raw_bytes_file("0:/Newt/Incoming/NEWT0001.NXO", stale_tag, (uint32_t)strlen(stale_tag))
          && write_pattern_file("0:/Newt/Incoming/NEWT0001.NXS", 3072u, 802u);
        f_mount(NULL, "0:", 0);
        sector_disk_free(&disk);
        snprintf(out->existing_book_path, sizeof(out->existing_book_path), "0:/Newt/Books/Reader Library Book.epub");
        snprintf(out->foreign_incoming_path, sizeof(out->foreign_incoming_path), "0:/Newt/Incoming/NEWT0001.NXS");
    }

    if (!ok) {
        seed_free(out);
        return false;
    }

    SectorDisk verify_disk;
    if (!sector_disk_init(&verify_disk, &out->image)) {
        seed_free(out);
        return false;
    }
    if (!cold_snapshot_capture(&verify_disk, &out->snapshot)) {
        sector_disk_free(&verify_disk);
        seed_free(out);
        return false;
    }

    bool valid = true;
    const FatGeom *g = &out->snapshot.geom;
    if (kind == SEED_EMPTY_FAT32) {
        valid = g->is_fat32 && out->snapshot.count == 0;
    } else if (kind == SEED_EMPTY_FAT16) {
        valid = !g->is_fat32 && out->snapshot.count == 0;
    } else if (kind == SEED_DIR_BOUNDARY_FRAG_FAT32 || kind == SEED_DIR_BOUNDARY_FRAG_FAT16) {
        bool expect32 = (kind == SEED_DIR_BOUNDARY_FRAG_FAT32);
        const ColdEntry *books = find_snap_entry(&out->snapshot, "0:/Newt/Books");
        const ColdEntry *inc = find_snap_entry(&out->snapshot, "0:/Newt/Incoming");
        const ColdEntry *last_b = find_snap_entry(&out->snapshot, "0:/Newt/Books/COLLIDE.EPB");
        const ColdEntry *last_i = find_snap_entry(&out->snapshot, "0:/Newt/Incoming/FOREIGN.DAT");
        valid = (g->is_fat32 == expect32)
             && books && books->chain_len == 2 && books->chain[1] != books->chain[0] + 1u
             && inc && inc->chain_len == 2 && inc->chain[1] != inc->chain[0] + 1u
             && last_b && last_b->sfn.offset == (SECTOR_SIZE - 32u)
             && last_i && last_i->sfn.offset == (SECTOR_SIZE - 32u);
    } else if (kind == SEED_LFN_BOUNDARIES_FAT32) {
        const ColdEntry *sec_b = find_snap_entry(&out->snapshot, "0:/Newt/Books/Sector Boundary Long Book Title.epub");
        const ColdEntry *cls_b = find_snap_entry(&out->snapshot, "0:/Newt/Books/Cluster Boundary Long Book Title.epub");
        if (!g->is_fat32 || g->sectors_per_cluster != 2 || !sec_b || !cls_b || sec_b->lfn_count == 0 || cls_b->lfn_count == 0) {
            valid = false;
        } else {
            uint32_t sb_first_lba = sec_b->lfn[0].lba;
            uint32_t sb_last_lba = sec_b->sfn.lba;
            uint32_t cb_first_clst = lba_to_cluster(g, cls_b->lfn[0].lba);
            uint32_t cb_last_clst = lba_to_cluster(g, cls_b->sfn.lba);
            bool sec_cross = (sb_first_lba != sb_last_lba)
                          && (lba_to_cluster(g, sb_first_lba) == lba_to_cluster(g, sb_last_lba));
            bool clst_cross = (cb_first_clst != cb_last_clst) && (cb_last_clst != cb_first_clst + 1u);
            valid = sec_cross && clst_cross;
        }
    } else if (kind == SEED_FSINFO_MISMATCH_FAT32) {
        uint8_t fsi[SECTOR_SIZE];
        uint32_t actual_free = 0;
        for (uint32_t c = 2u; c < g->cluster_count + 2u; ++c) {
            if (fat_read_entry(&verify_disk, g, 0, c) == 0u) actual_free++;
        }
        valid = g->is_fat32 && g->fsinfo_lba != 0
             && sector_disk_read_raw(&verify_disk, g->fsinfo_lba, fsi)
             && rd32_s(fsi + 488) != actual_free;
    } else if (kind == SEED_V4_LOST_MARKER_CUT33_FAT16) {
        const ColdEntry *book = find_snap_entry(&out->snapshot, "0:/Newt/Books/Crosslinked v4 Book.epub");
        const ColdEntry *nxs = find_snap_entry(&out->snapshot, "0:/Newt/Incoming/NEWT0001.NXS");
        const ColdEntry *nxm = find_snap_entry(&out->snapshot, "0:/Newt/Incoming/NEWT0001.NXM");
        valid = !g->is_fat32 && book && nxs && !nxm
             && book->start_cluster >= 2u && book->start_cluster == nxs->start_cluster
             && book->chain_len > 0 && book->chain_len == nxs->chain_len;
    } else if (kind == SEED_V4_STALE_TAG_READER_FILE_FAT32) {
        valid = g->is_fat32
             && find_snap_entry(&out->snapshot, "0:/Newt/Incoming/NEWT0001.NXO") != NULL
             && find_snap_entry(&out->snapshot, "0:/Newt/Incoming/NEWT0001.NXS") != NULL
             && find_snap_entry(&out->snapshot, "0:/Newt/Incoming/NEWT0001.NXM") == NULL;
    }

    sector_disk_free(&verify_disk);
    if (!valid) {
        fprintf(stderr, "seed %s failed structural assertion\n", out->name);
        seed_free(out);
        return false;
    }
    return true;
}

void seed_free(SeedBundle *bundle) {
    cold_snapshot_free(&bundle->snapshot);
    sector_image_free(&bundle->image);
    memset(bundle, 0, sizeof(*bundle));
}
