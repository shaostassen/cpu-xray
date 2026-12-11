#include "xray_trace.h"

typedef struct {
    uint32_t next;
    uint32_t pad[15];
} ChaseNode;

_Static_assert(sizeof(ChaseNode) == 64, "ChaseNode must occupy one 64B cache line");

__attribute__((noinline))
uint64_t kernel_variant_a(const ChaseNode *nodes, size_t n, size_t hops) {
    uint32_t idx = 0;
    uint64_t acc = 0;
    for (size_t i = 0; i < hops; ++i) {
        XRAY_DEP_LOAD(0, &nodes[idx].next, 4);
        idx = nodes[idx].next;
        acc += idx;
        XRAY_BRANCH(0, i + 1 < hops);
    }
    (void)n;
    return acc;
}

__attribute__((noinline))
uint64_t kernel_variant_b(const ChaseNode *nodes, size_t n, size_t hops) {
    uint32_t idx = 0;
    uint64_t acc = 0;
    for (size_t i = 0; i < hops; ++i) {
        XRAY_DEP_LOAD(0, &nodes[idx].next, 4);
        idx = nodes[idx].next;
        acc += idx;
        XRAY_BRANCH(0, i + 1 < hops);
    }
    (void)n;
    return acc;
}

int main(int argc, char **argv) {
    char variant = 'a';
    size_t n = 4096;
    size_t iters = 2;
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

    ChaseNode *nodes = (ChaseNode *)calloc(n, sizeof(ChaseNode));
    uint32_t *perm = (uint32_t *)malloc(n * sizeof(uint32_t));
    if (!nodes || !perm) {
        return 1;
    }

    if (variant == 'b') {
        for (size_t i = 0; i < n; ++i) {
            nodes[i].next = (uint32_t)((i + 1) % n);
        }
    } else {
        // Sattolo's algorithm: single Hamiltonian cycle defeating stride prefetchers.
        for (size_t i = 0; i < n; ++i) {
            perm[i] = (uint32_t)i;
        }
        uint32_t rng = 0xdeadbeefU;
        for (size_t i = n; i > 1; --i) {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            size_t j = (size_t)(rng % (i - 1));
            uint32_t tmp = perm[i - 1];
            perm[i - 1] = perm[j];
            perm[j] = tmp;
        }
        for (size_t i = 0; i < n; ++i) {
            nodes[i].next = perm[i];
        }
    }

    if (trace_path) {
        xray_trace_open(trace_path);
    }

    size_t hops = n * iters;
    uint64_t t0 = xray_now_ns();
    uint64_t checksum = (variant == 'b')
        ? kernel_variant_b(nodes, n, hops)
        : kernel_variant_a(nodes, n, hops);
    xray_do_not_optimize_u64(checksum);
    uint64_t t1 = xray_now_ns();

    if (trace_path) {
        xray_trace_close();
    }

    printf("variant=%c size=%zu iters=%zu ns=%llu checksum=%016llx\n",
           variant, n, iters, (unsigned long long)(t1 - t0), (unsigned long long)checksum);

    free(nodes);
    free(perm);
    return 0;
}
