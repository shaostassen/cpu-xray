#include "xray_trace.h"
#include <pthread.h>
#include <stddef.h>

typedef struct {
    volatile uint64_t a;
    volatile uint64_t b;
} UnpaddedCounters;

typedef struct {
    _Alignas(64) volatile uint64_t a;
    _Alignas(64) volatile uint64_t b;
} PaddedCounters;

_Static_assert(offsetof(UnpaddedCounters, b) == 8, "UnpaddedCounters fields must share 64B line");
_Static_assert(offsetof(PaddedCounters, b) == 64, "PaddedCounters fields must occupy distinct 64B lines");

typedef struct {
    volatile uint64_t *slot;
    size_t steps;
} WorkerArgs;

static void *worker_loop(void *arg) {
    WorkerArgs *w = (WorkerArgs *)arg;
    volatile uint64_t *slot = w->slot;
    for (size_t i = 0; i < w->steps; ++i) {
        *slot = *slot + 1;
    }
    return NULL;
}

__attribute__((noinline))
uint64_t kernel_variant_a(UnpaddedCounters *c, size_t steps, int emit_trace) {
    if (emit_trace) {
        for (size_t i = 0; i < steps; ++i) {
            c->a += 1;
            XRAY_STORE(0, (const void *)&c->a, 8);
            c->b += 1;
            XRAY_STORE(1, (const void *)&c->b, 8);
            XRAY_COMPUTE(0, 1);
            XRAY_COMPUTE(1, 1);
        }
        return c->a + c->b;
    }

    WorkerArgs w0 = { .slot = &c->a, .steps = steps };
    WorkerArgs w1 = { .slot = &c->b, .steps = steps };
    pthread_t t0, t1;
    pthread_create(&t0, NULL, worker_loop, &w0);
    pthread_create(&t1, NULL, worker_loop, &w1);
    pthread_join(t0, NULL);
    pthread_join(t1, NULL);
    return c->a + c->b;
}

__attribute__((noinline))
uint64_t kernel_variant_b(PaddedCounters *c, size_t steps, int emit_trace) {
    if (emit_trace) {
        for (size_t i = 0; i < steps; ++i) {
            c->a += 1;
            XRAY_STORE(0, (const void *)&c->a, 8);
            c->b += 1;
            XRAY_STORE(1, (const void *)&c->b, 8);
            XRAY_COMPUTE(0, 1);
            XRAY_COMPUTE(1, 1);
        }
        return c->a + c->b;
    }

    WorkerArgs w0 = { .slot = &c->a, .steps = steps };
    WorkerArgs w1 = { .slot = &c->b, .steps = steps };
    pthread_t t0, t1;
    pthread_create(&t0, NULL, worker_loop, &w0);
    pthread_create(&t1, NULL, worker_loop, &w1);
    pthread_join(t0, NULL);
    pthread_join(t1, NULL);
    return c->a + c->b;
}

int main(int argc, char **argv) {
    char variant = 'a';
    size_t n = 2000;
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

    UnpaddedCounters unpadded = { 0, 0 };
    PaddedCounters padded = { 0, 0 };

    if (trace_path) {
        xray_trace_open(trace_path);
    }

    uint64_t t0 = xray_now_ns();
    uint64_t checksum = 0;
    for (size_t it = 0; it < iters; ++it) {
        checksum = (variant == 'b')
            ? kernel_variant_b(&padded, n, trace_path != NULL)
            : kernel_variant_a(&unpadded, n, trace_path != NULL);
    }
    xray_do_not_optimize_u64(checksum);
    uint64_t t1 = xray_now_ns();

    if (trace_path) {
        xray_trace_close();
    }

    printf("variant=%c size=%zu iters=%zu ns=%llu checksum=%016llx\n",
           variant, n, iters, (unsigned long long)(t1 - t0), (unsigned long long)checksum);
    return 0;
}
