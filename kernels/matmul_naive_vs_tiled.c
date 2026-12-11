#include "xray_trace.h"

#define MAT_TILE 16

__attribute__((noinline))
uint64_t kernel_variant_a(const uint64_t *a, const uint64_t *b, uint64_t *c, size_t n) {
    for (size_t i = 0; i < n; ++i) {
        for (size_t j = 0; j < n; ++j) {
            uint64_t sum = 0;
            for (size_t k = 0; k < n; ++k) {
                XRAY_LOAD(0, &a[i * n + k], 8);
                XRAY_LOAD(0, &b[k * n + j], 8);
                sum += a[i * n + k] * b[k * n + j];
                XRAY_COMPUTE(0, 1);
                XRAY_BRANCH(0, k + 1 < n);
            }
            c[i * n + j] = sum;
            XRAY_STORE(0, &c[i * n + j], 8);
        }
    }
    uint64_t acc = 0;
    for (size_t i = 0; i < n * n; ++i) {
        acc ^= c[i];
    }
    return acc;
}

__attribute__((noinline))
uint64_t kernel_variant_b(const uint64_t *a, const uint64_t *b, uint64_t *c, size_t n) {
    memset(c, 0, n * n * sizeof(uint64_t));
    for (size_t ii = 0; ii < n; ii += MAT_TILE) {
        for (size_t jj = 0; jj < n; jj += MAT_TILE) {
            for (size_t kk = 0; kk < n; kk += MAT_TILE) {
                size_t i_end = ii + MAT_TILE < n ? ii + MAT_TILE : n;
                size_t j_end = jj + MAT_TILE < n ? jj + MAT_TILE : n;
                size_t k_end = kk + MAT_TILE < n ? kk + MAT_TILE : n;
                for (size_t i = ii; i < i_end; ++i) {
                    for (size_t k = kk; k < k_end; ++k) {
                        uint64_t aik = a[i * n + k];
                        XRAY_LOAD(0, &a[i * n + k], 8);
                        for (size_t j = jj; j < j_end; ++j) {
                            XRAY_LOAD(0, &b[k * n + j], 8);
                            XRAY_LOAD(0, &c[i * n + j], 8);
                            c[i * n + j] += aik * b[k * n + j];
                            XRAY_STORE(0, &c[i * n + j], 8);
                            XRAY_COMPUTE(0, 1);
                            XRAY_BRANCH(0, j + 1 < j_end);
                        }
                    }
                }
            }
        }
    }
    uint64_t acc = 0;
    for (size_t i = 0; i < n * n; ++i) {
        acc ^= c[i];
    }
    return acc;
}

int main(int argc, char **argv) {
    char variant = 'a';
    size_t n = 64;
    size_t iters = 1;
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

    uint64_t *a = (uint64_t *)calloc(n * n, sizeof(uint64_t));
    uint64_t *b = (uint64_t *)calloc(n * n, sizeof(uint64_t));
    uint64_t *c = (uint64_t *)calloc(n * n, sizeof(uint64_t));
    if (!a || !b || !c) {
        return 1;
    }
    for (size_t i = 0; i < n * n; ++i) {
        a[i] = (uint64_t)(i * 131 + 7);
        b[i] = (uint64_t)(i * 257 + 3);
    }

    if (trace_path) {
        xray_trace_open(trace_path);
    }

    uint64_t t0 = xray_now_ns();
    uint64_t checksum = 0;
    for (size_t it = 0; it < iters; ++it) {
        checksum ^= (variant == 'b')
            ? kernel_variant_b(a, b, c, n)
            : kernel_variant_a(a, b, c, n);
    }
    xray_do_not_optimize_u64(checksum);
    uint64_t t1 = xray_now_ns();

    if (trace_path) {
        xray_trace_close();
    }

    printf("variant=%c size=%zu iters=%zu ns=%llu checksum=%016llx\n",
           variant, n, iters, (unsigned long long)(t1 - t0), (unsigned long long)checksum);

    free(a);
    free(b);
    free(c);
    return 0;
}
