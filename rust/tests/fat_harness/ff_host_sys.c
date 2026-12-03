/* Host OS/system hooks required by ESP-IDF FatFs R0.15 configuration. */
#include <stdlib.h>
#include <stdint.h>
#include "ff.h"

/* Drive 0 -> physical 0, auto partition; Drive 1 -> physical 1, auto partition. */
PARTITION VolToPart[FF_VOLUMES] = {
    {0, 0},
    {1, 0},
};

/* Simple single-threaded mutex stubs that track lock balance. */
static int g_mutex_created[FF_VOLUMES + 1];
static int g_mutex_held[FF_VOLUMES + 1];

int ff_mutex_create(int vol) {
    if (vol < 0 || vol > FF_VOLUMES) return 0;
    g_mutex_created[vol] = 1;
    g_mutex_held[vol] = 0;
    return 1;
}

void ff_mutex_delete(int vol) {
    if (vol < 0 || vol > FF_VOLUMES) return;
    g_mutex_created[vol] = 0;
    g_mutex_held[vol] = 0;
}

int ff_mutex_take(int vol) {
    if (vol < 0 || vol > FF_VOLUMES) return 0;
    g_mutex_held[vol]++;
    return 1;
}

void ff_mutex_give(int vol) {
    if (vol < 0 || vol > FF_VOLUMES) return;
    if (g_mutex_held[vol] > 0) {
        g_mutex_held[vol]--;
    }
}

void *ff_memalloc(unsigned msize) {
    return malloc((size_t)msize);
}

void ff_memfree(void *mblock) {
    free(mblock);
}

/* Deterministic FAT timestamp: 2026-12-01 12:00:00. */
DWORD get_fattime(void) {
    return ((DWORD)(2026 - 1980) << 25)
         | ((DWORD)12 << 21)
         | ((DWORD)1 << 16)
         | ((DWORD)12 << 11)
         | ((DWORD)0 << 5)
         | ((DWORD)0 >> 1);
}
