# cpu-xray

An interactive CPU microarchitecture and memory-hierarchy X-ray. Real C11 kernels compiled with `clang -O2` emit execution traces (`XRAYTR01`) and assembly; one `#![no_std]` Rust simulation core (`xray-core`) models caches, prefetchers, MESI coherence, branch prediction, and bounded-MSHR stall attribution; real hardware runners (`M2` timing + Linux `perf stat`) calibrate where the simulator agrees with silicon and where it lies.

## Architecture

- [`crates/xray-core`](crates/xray-core) — `#![no_std]` + `alloc` simulation engine (`cache`, `hierarchy`, `prefetch`, `coherence`, `branch`, `pipeline`, `trace_io`). Zero I/O, zero timers, zero randomness.
- [`crates/xray-cli`](crates/xray-cli) — compiles `kernels/*.c`, audits emitted assembly (`asm_guard`), runs statistical silicon benchmarks with Welch-t/CV refusal gates (`stats`), parses Linux `perf stat` CSV (`perf_runner`), exports `xray-bundle.json`, and serves the web instrument (`serve`).
- [`kernels`](kernels) — five real C11 benchmark pairs (`aos_vs_soa`, `matmul_naive_vs_tiled`, `false_sharing`, `branch_threshold`, `pointer_chase`).
- [`web`](web) — `pnpm` CRT/oscilloscope instrument (works statically from `web/public/data/xray-bundle.json` or live against `xray serve`).

## Quickstart

```bash
# Rust tests + lints
cargo test --workspace
cargo clippy --workspace -- -D warnings

# Audit emitted clang -O2 assembly and run simulations across all 5 C kernels
cargo run --release -p xray-cli -- kernel-audit all
cargo run --release -p xray-cli -- kernel-sim all

# Run 11-trial silicon calibration + export web bundle
cargo run --release -p xray-cli -- export-bundle

# Build and serve the CRT web instrument on http://127.0.0.1:4173
pnpm --dir web install
pnpm --dir web validate
cargo run --release -p xray-cli -- serve 4173
```

## Honest Limitations

- Trace-driven simulation captures architectural loads, stores, and branches emitted by `-DXRAY_TRACE=1`; `asm_guard` explicitly flags when trace instrumentation suppresses pure `-O2` SIMD vectorization (observed on `aos_vs_soa`: `simd=16 -> 0`).
- Apple Silicon M2 restricts raw PMU counters to privileged `kperf` APIs; full hardware PMU ground truth (`L1-dcache-load-misses`, `LLC-load-misses`, `branch-misses`) is supported on Linux via `perf stat`, while macOS calibrates via high-resolution `CLOCK_MONOTONIC_RAW` wall-clock medians and Welch-t/CV refusal gates.
- `false_sharing` simulated 1:1 interleaved stores overestimate real multi-thread contention (`62.05x` vs `3.23x` measured) because real `pthread` spawning (`~0.7–0.9 ms`) and store-buffer batching amortize cache-line ping-pong.
