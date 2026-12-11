#include "xray_trace.h"

typedef struct {
    uint64_t x, y, z, vx, vy, vz, id, flags;
} ParticleAoS;

_Static_assert(sizeof(ParticleAoS) == 64, "ParticleAoS must match one 64B cache line");

typedef struct {
    uint64_t *x;
    uint64_t *vx;
    uint64_t *y;
    uint64_t *vy;
} ParticlesSoA;

__attribute__((noinline))
uint64_t kernel_variant_a(const ParticleAoS *aos, size_t n, size_t iters) {
    uint64_t acc = 0;
    for (size_t it = 0; it < iters; ++it) {
        for (size_t i = 0; i < n; ++i) {
            XRAY_LOAD(0, &aos[i].x, 8);
            XRAY_LOAD(0, &aos[i].vx, 8);
            acc += aos[i].x ^ aos[i].vx;
            XRAY_COMPUTE(0, 1);
            XRAY_BRANCH(0, i + 1 < n);
        }
    }
    return acc;
}

__attribute__((noinline))
uint64_t kernel_variant_b(const ParticlesSoA *soa, size_t n, size_t iters) {
    uint64_t acc = 0;
    const uint64_t *x = soa->x;
    const uint64_t *vx = soa->vx;
    for (size_t it = 0; it < iters; ++it) {
        for (size_t i = 0; i < n; ++i) {
            XRAY_LOAD(0, &x[i], 8);
            XRAY_LOAD(0, &vx[i], 8);
            acc += x[i] ^ vx[i];
            XRAY_COMPUTE(0, 1);
            XRAY_BRANCH(0, i + 1 < n);
        }
    }
    return acc;
}

int main(int argc, char **argv) {
    char variant = 'a';
    size_t n = 4096;
    size_t iters = 4;
    const char *trace_path = NULL;

    for (int i = 1; i < argc; ++i) {
        if (strcmp(argv[i], "--variant") == 0 && i + 1 < argc) {
            variant = argv[++i][0];
        } else if (strcmp(argv[i], "--size") == 0 && i + 1 < argc) {
            n = (size_t)strtoull(argv[++i], NULL, 10);
        } else if (strcmp(argv[i], "--iters") == 0 && i + 1 < argc) {
            iters = (size_t)strtoull(argv[++i], NULL, 10);
        } else if (strcmp(argv[i], "--trace") == 0 && i + 1 < argc) {
            trace_path = argv[++i];
        }
    }

    ParticleAoS *aos = (ParticleAoS *)calloc(n, sizeof(ParticleAoS));
    uint64_t *sx = (uint64_t *)calloc(n, sizeof(uint64_t));
    uint64_t *svx = (uint64_t *)calloc(n, sizeof(uint64_t));
    if (!aos || !sx || !svx) {
        return 1;
    }

    for (size_t i = 0; i < n; ++i) {
        uint64_t x = (uint64_t)i * 6364136223846793005ULL + 1ULL;
        uint64_t vx = (uint64_t)(i ^ 0x55aa) * 2685821657736338717ULL;
        aos[i].x = x;
        aos[i].vx = vx;
        aos[i].y = x ^ 1;
        aos[i].vy = vx ^ 2;
        aos[i].z = x ^ 3;
        aos[i].vz = vx ^ 4;
        aos[i].id = i;
        aos[i].flags = 1;
        sx[i] = x;
        svx[i] = vx;
    }

    ParticlesSoA soa = { .x = sx, .vx = svx, .y = NULL, .vy = NULL };
    if (trace_path) {
        xray_trace_open(trace_path);
    }

    uint64_t t0 = xray_now_ns();
    uint64_t checksum = (variant == 'b')
        ? kernel_variant_b(&soa, n, iters)
        : kernel_variant_a(aos, n, iters);
    xray_do_not_optimize_u64(checksum);
    uint64_t t1 = xray_now_ns();

    if (trace_path) {
        xray_trace_close();
    }

    printf("variant=%c size=%zu iters=%zu ns=%llu checksum=%016llx\n",
           variant, n, iters, (unsigned long long)(t1 - t0), (unsigned long long)checksum);

    free(aos);
    free(sx);
    free(svx);
    return 0;
}
