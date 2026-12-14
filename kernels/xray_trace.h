#ifndef XRAY_TRACE_H
#define XRAY_TRACE_H

#if defined(__linux__) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static inline uint64_t xray_now_ns(void) {
    struct timespec ts;
#if defined(CLOCK_MONOTONIC_RAW)
    clock_gettime(CLOCK_MONOTONIC_RAW, &ts);
#else
    clock_gettime(CLOCK_MONOTONIC, &ts);
#endif
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static inline void xray_do_not_optimize_u64(uint64_t val) {
    __asm__ volatile("" : : "r"(val) : "memory");
}

static inline void xray_clobber_memory(void) {
    __asm__ volatile("" : : : "memory");
}

#ifdef XRAY_TRACE

typedef struct {
    uint8_t core_id;
    uint8_t tag;
    uint8_t aux_u8;
    uint8_t reserved;
    uint16_t compute_cycles;
    uint16_t pad;
    uint64_t pc;
    uint64_t addr_or_target;
} XrayTraceRecord;

_Static_assert(sizeof(XrayTraceRecord) == 24, "XrayTraceRecord must be 24 bytes");

static FILE *g_xray_fp = NULL;
static uint8_t g_xray_buf[65536];

static inline void xray_trace_open(const char *path) {
    if (!path || !path[0]) {
        fprintf(stderr, "xray: empty trace output path\n");
        exit(2);
    }
    g_xray_fp = fopen(path, "wb");
    if (!g_xray_fp) {
        perror("xray fopen");
        exit(2);
    }
    setvbuf(g_xray_fp, (char *)g_xray_buf, _IOFBF, sizeof(g_xray_buf));
    const uint8_t hdr[16] = {
        'X', 'R', 'A', 'Y', 'T', 'R', '0', '1',
        1, 0, 0, 0,
        0, 0, 0, 0
    };
    if (fwrite(hdr, 1, sizeof(hdr), g_xray_fp) != sizeof(hdr)) {
        perror("xray header write");
        exit(2);
    }
}

static inline void xray_trace_emit(
    uint8_t core_id,
    uint8_t tag,
    uint8_t aux_u8,
    uint16_t compute_cycles,
    uint64_t pc,
    uint64_t addr_or_target
) {
    if (!g_xray_fp) {
        return;
    }
    XrayTraceRecord rec = {
        .core_id = core_id,
        .tag = tag,
        .aux_u8 = aux_u8,
        .reserved = 0,
        .compute_cycles = compute_cycles,
        .pad = 0,
        .pc = pc,
        .addr_or_target = addr_or_target,
    };
    fwrite(&rec, sizeof(rec), 1, g_xray_fp);
}

static inline void xray_trace_close(void) {
    if (g_xray_fp) {
        fclose(g_xray_fp);
        g_xray_fp = NULL;
    }
}

#define XRAY_SITE_PC ((uint64_t)0x10000ULL + ((uint64_t)(__LINE__) << 4))
#define XRAY_LOAD(core, ptr, sz) xray_trace_emit((core), 0, (uint8_t)(sz), 0, XRAY_SITE_PC, (uint64_t)(uintptr_t)(ptr))
#define XRAY_DEP_LOAD(core, ptr, sz) xray_trace_emit((core), 1, (uint8_t)(sz), 0, XRAY_SITE_PC, (uint64_t)(uintptr_t)(ptr))
#define XRAY_STORE(core, ptr, sz) xray_trace_emit((core), 2, (uint8_t)(sz), 0, XRAY_SITE_PC, (uint64_t)(uintptr_t)(ptr))
#define XRAY_BRANCH(core, taken) xray_trace_emit((core), 3, (uint8_t)((taken) ? 1 : 0), 0, XRAY_SITE_PC, XRAY_SITE_PC + 32ULL)
#define XRAY_COMPUTE(core, cyc) xray_trace_emit((core), 4, 0, (uint16_t)(cyc), XRAY_SITE_PC, 0)

#else

static inline void xray_trace_open(const char *path) { (void)path; }
static inline void xray_trace_close(void) {}
#define XRAY_LOAD(core, ptr, sz) ((void)0)
#define XRAY_DEP_LOAD(core, ptr, sz) ((void)0)
#define XRAY_STORE(core, ptr, sz) ((void)0)
#define XRAY_BRANCH(core, taken) ((void)0)
#define XRAY_COMPUTE(core, cyc) ((void)0)

#endif

#endif
