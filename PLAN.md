# cpu-xray — Planning & Architecture

**Claim:** Textbook cache and branch-predictor mental models systematically mispredict real kernel runtime because compiler codegen, hardware prefetchers, store-to-load forwarding, and coherence traffic reshape the true bottlenecks. `cpu-xray` makes the microarchitectural layer visible and measurable by running one deterministic simulator core against real compiled C traces (`clang -O2/-O3`) and validating every prediction against real silicon (`perf` PMU counters on Linux + high-res timing harnesses on Apple Silicon), explicitly reporting error and refusing attribution when variance or codegen drift invalidates a comparison.

---

## Process

`Ideate → Plan → Architect → Build → Validate → Evaluate → Ship`

One story at a time. Each story ends with passing automated gates and a `docs/log/S<id>.md` record before the next begins. Pause for human review at epic boundaries.

---

## Architecture — One Engine, Many Frontends

```text
kernels/*.c  ──(clang -O2/-O3 + tracer)──►  Trace Stream (loads, stores, branches, PCs)
                                                    │
         ┌──────────────────────────────────────────┴──────────────────────────────────────────┐
         ▼                                                                                     ▼
crates/xray-core (no_std-compatible / dependency-free Rust)                     Silicon Harness (M2 + Linux perf)
  • L1i / L1d / L2 / L3 set-associative caches (LRU / Tree-PLRU)                 • CV / Welch-t refusal gate
  • Stride & next-line hardware prefetcher                                        • Emitted asm/IR diff check
  • 2-bit bimodal + gshare branch predictor                                       • Linux perf stat PMU collector
  • In-order + bounded-ROB / MLP stall attribution model                          • M2 cntvct_el0 / mach_absolute_time
         │                                                                                     │
         ├──► crates/xray-cli (native runner + server + calibration diff) ◄────────────────────┘
         └──► web/ (pnpm + WASM/JSON CRT oscilloscope instrument)
```

---

## Refusal & Integrity Gates (Non-Negotiable)

1. **Variance refusal:** Refuse to crown a faster variant or attribute a speedup when the 95% confidence interval or run-to-run CV overlaps the measured delta.
2. **Codegen-drift check:** Diff emitted assembly / instruction count across variants (`AoS` vs `SoA`, `naive` vs `tiled`, `unsorted` vs `sorted`). If dead-code elimination or auto-vectorization changes the arithmetic work rather than the memory/branch pattern, flag the benchmark invalid for that hypothesis.
3. **Honest error reporting:** Never tune simulator parameters secretly per kernel. Fixed hardware profiles (`m2_approx`, `zen4_server_approx`) predict all 5 presets; per-kernel prediction error (simulated vs. measured cycles, L1 miss rate, branch miss rate) is shown explicitly.

---

## Epics & Stories

### Epic 0 — Foundation & Spec (current)
- **S0.1:** Repo scaffold, `PLAN.md`, `CLAUDE.md`, Rust workspace (`xray-core`, `xray-cli`) + CI/local `cargo test` gate.

### Epic 1 — Deterministic Microarchitecture Core (`xray-core`)
- **S1.1:** Trace event schema + deterministic set-associative cache (`L1d`, `L2`, `L3`) with LRU and Tree-PLRU, hit/miss/eviction/writeback accounting, and invariant tests (capacity cliffs, conflict misses on power-of-2 strides).
- **S1.2:** Hardware prefetcher (next-line + PC-indexed stride prefetcher) + multi-core MESI coherence invalidation model for false sharing (64 B cache-line ping-pong).
- **S1.3:** Branch predictor (`AlwaysTaken`, `Bimodal2Bit`, `GShare`) + bounded-MLP / ROB stall-attribution model producing cycle-level breakdown (`compute`, `l1_hit`, `l2_stall`, `l3_stall`, `dram_stall`, `branch_flush`, `coherence_stall`).

### Epic 2 — Real Compiled C Kernels & Trace Capture
- **S2.1:** Trace capture pipeline for real `clang -O2/-O3` C kernels + assembly/disassembly extractor + codegen-drift guard.
- **S2.2:** Five benchmark kernels with parameterized sizes crossing L1/L2/L3 boundaries:
  1. `aos_vs_soa` (spatial locality & cache-line utilization)
  2. `matmul_naive_vs_tiled` (capacity cliff & temporal reuse)
  3. `false_sharing` (64 B coherence ping-pong vs. padded structs)
  4. `branch_threshold` (sorted vs. unsorted `cmov` / predictor collapse)
  5. `pointer_chase` (strided vs. randomized cyclic list defeating prefetch + MLP)

### Epic 3 — Silicon Ground-Truth Harness & Calibration
- **S3.1:** Portable timing runner with warmup, pinned CPU/thread setup, CV/CI refusal gate, and M2 macOS baseline measurements.
- **S3.2:** Linux `perf stat` runner (`cycles`, `instructions`, `L1-dcache-load-misses`, `LLC-load-misses`, `branch-misses`) + `xray calibrate` comparing simulator predictions vs. measured silicon counters with honest error tables.

### Epic 4 — CRT Oscilloscope Web Instrument (`web/`)
- **S4.1:** `pnpm` workspace + WASM binding (or static trace bundle + live `xray-core` WASM) with CRT/oscilloscope visual grammar: dark green-tinted panels, monospace, color-as-information, 44 px controls.
- **S4.2:** Interactive views: cache-line set/way heatmap, stall-cycle waterfall, branch-history table, disassembly-to-trace cross-highlight, and **Sim vs. Silicon Error** panel.

### Epic 5 — Case Study & Ship
- **S5.1:** Reproducible benchmark report (`RESULTS.md`), documented honest limitations, and `shaostassen.com` case study integration.

---

## Honest Limitations (Tracked Up Front)
- Trace-driven simulation captures architectural loads, stores, and branches emitted by the instrumented build; micro-op fusion and speculative wrong-path memory reads are approximated rather than cycle-exact RTL.
- Apple Silicon M2 restricts raw PMU counters to privileged `kperf` APIs; full hardware PMU ground truth (`L1-dcache-load-misses`, `branch-misses`, `LLC-load-misses`) is collected on the Linux server via `perf`, while M2 runs high-resolution wall-clock + timing-variance verification.
