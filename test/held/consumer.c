#include "held.h"
#include <stdio.h>
#include <string.h>

#ifdef _WIN32
#include <windows.h>
#include <psapi.h>

static long resident_kib(void) {
    PROCESS_MEMORY_COUNTERS_EX now;
    GetProcessMemoryInfo(GetCurrentProcess(), (PROCESS_MEMORY_COUNTERS *)&now, sizeof now);
    return (long)(now.PrivateUsage / 1024);
}
#else
#include <unistd.h>

static long resident_kib(void) {
    long total = 0, resident = 0;
    FILE *file = fopen("/proc/self/statm", "r");
    if (!file) return 0;
    if (fscanf(file, "%ld %ld", &total, &resident) != 2) resident = 0;
    fclose(file);
    return resident * (sysconf(_SC_PAGESIZE) / 1024);
}
#endif

int main(void) {
    int64_t n = -1;
#ifndef _WIN32
    alarm(100);
#endif

    if (held_relay(5, &n) != FOL_STATUS_OK || n != 2) return 1;
    if (held_relay(0, &n) != FOL_STATUS_OK || n != 0) return 2;
    if (held_single(5, &n) != FOL_STATUS_OK || n != 2) return 3;
    if (held_single(0, &n) != FOL_STATUS_OK || n != 77) return 4;

    for (int i = 0; i < 200; i++)
        if (held_tally(0, &n) != FOL_STATUS_PANIC) return 5;
    if (held_tally(1, &n) != FOL_STATUS_OK || n != 302) return 6;

    if (held_refuse(0, &n) != FOL_STATUS_OK || n != 1) return 7;

    /* A fault in the first start of three leaves the start to the next. */
    if (held_begin(5, &n) != FOL_STATUS_OK || n != 3) return 14;
    if (held_begin(0, &n) != FOL_STATUS_OK || n != 2) return 15;

    static uint8_t letters[999];
    memset(letters, 'x', sizeof letters);
    fol_str_view_t text = { letters, sizeof letters };
    if (held_weigh(text, 3, &n) != FOL_STATUS_OK || n != 333) return 8;
    if (held_gather(text, 1, &n) != FOL_STATUS_OK || n != 3) return 9;
    long before = 0;
    for (int i = 0; i < 22000; i++) {
        if (i == 2000) before = resident_kib();
        if (held_weigh(text, 0, &n) != FOL_STATUS_PANIC) return 10;
        if (i % 4) continue;
        if (held_gather(text, 0, &n) != FOL_STATUS_PANIC) return 11;
        if (held_gather(text, 9, &n) != FOL_STATUS_PANIC) return 12;
    }
    long grown = resident_kib() - before;
    if (grown > 4096) {
        printf("faults leaked %ld KiB\n", grown);
        return 13;
    }
    puts("all cleanup checks passed");
    return 0;
}
