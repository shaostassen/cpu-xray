#include "xray_trace.h"

__attribute__((noinline))
uint64_t kernel_variant_a(const uint32_t *unsorted, size_t n, size_t iters) {
    uint64_t sum = 0;
    for (size_t it = 0; it < iters; ++it) {
        for (size_t i = 0; i < n; ++i) {
            uint32_t v = unsorted[i];
            XRAY_LOAD(0, &unsorted[i], 4);
            int taken = v >= 128U;
            XRAY_BRANCH(0, taken);
            if (taken) {
                sum += v;
                __asm__ volatile("" : "+r"(sum));
            }
            XRAY_COMPUTE(0, 1);
            XRAY_BRANCH(0, i + 1 < n);
        }
    }
    return sum;
}

__attribute__((noinline))
uint64_t kernel_variant_b(const uint32_t *sorted, size_t n, size_t iters) {
    uint64_t sum = 0;
    for (size_t it = 0; it < iters; ++it) {
        for (size_t i = 0; i < n; ++i) {
            uint32_t v = sorted[i];
            XRAY_LOAD(0, &sorted[i], 4);
            int taken = v >= 128U;
            XRAY_BRANCH(0, taken);
            if (taken) {
                sum += v;
                __asm__ volatile("" : "+r"(sum));
            }
            XRAY_COMPUTE(0, 1);
            XRAY_BRANCH(0, i + 1 < n);
        }
    }
    return sum;
}

static int cmp_u32(const void *a, const void *b) {
    uint32_t va = *(const uint32_t *)a;
    uint32_t vb = *(const uint32_t *)b;
    return (va > vb) - (va < vb);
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

    uint32_t *unsorted = (uint32_t *)malloc(n * sizeof(uint32_t));
    uint32_t *sorted = (uint32_t *)malloc(n * sizeof(uint32_t));
    if (!unsorted || !sorted) {
        return 1;
    }

    uint32_t rng = 0x12345678U;
    for (size_t i = 0; i < n; ++i) {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        unsorted[i] = rng & 0xffU;
        sorted[i] = unsorted[i];
    }
    qsort(sorted, n, sizeof(uint32_t), cmp_u32);

    if (trace_path) {
        xray_trace_open(trace_path);
    }

    uint64_t t0 = xray_now_ns();
    uint64_t checksum = (variant == 'b')
        ? kernel_variant_b(sorted, n, iters)
        : kernel_variant_a(unsorted, n, iters);
    xray_do_not_optimize_u64(checksum);
    uint64_t t1 = xray_now_ns();

    if (trace_path) {
        xray_trace_close();
    }

    printf("variant=%c size=%zu iters=%zu ns=%llu checksum=%016llx\n",
           variant, n, iters, (unsigned long long)(t1 - t0), (unsigned long long)checksum);

    free(unsorted);
    free(sorted);
    return 0;
}
