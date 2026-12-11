# CLAUDE.md

Project guidance for `cpu-xray`.

---

## What this is

An interactive CPU microarchitecture and memory-hierarchy X-ray. Real C kernels compiled with `clang` emit execution traces and assembly; one dependency-free Rust simulation core (`xray-core`) models caches, prefetchers, branch predictors, coherence, and stall attribution; real hardware runners (`M2` timing + Linux `perf` PMU counters) measure where the simulator agrees with silicon and where it lies.

---

## Non-negotiable design rules

1. **`xray-core` has zero runtime I/O, zero wall-clock timers, and zero randomness.** Every simulation advances strictly from caller-supplied trace events (`MemoryOp`, `BranchOp`, `FenceOp`) and explicit config. CLI and browser/WASM must agree event-for-event.
2. **Never validate a toy against itself.** Kernels must be real C compiled at `-O2`/`-O3`. Always inspect/diff emitted assembly across variants so dead-code elimination or auto-vectorization cannot impersonate a cache effect.
3. **Refuse noisy or confounded claims.** If run-to-run variance overlaps the delta, or instruction counts diverge in ways unrelated to the hypothesis, the runner must return `Refused(reason)` rather than crowning a winner.
4. **Never tune per-kernel parameters secretly.** Hardware profiles (`m2_approx`, `linux_x86_approx`) are fixed across all kernels; prediction error vs. silicon is reported verbatim.
5. **Colour is information, not decoration.** In the web UI, every hue maps to one microarchitectural state across every panel (e.g., green = L1/hit, amber = L2/L3 or speculative in-flight, red = DRAM miss / branch flush / coherence invalidation). No gradients, no card soup, no emoji.

---

## Commands & Stack

- **Rust workspace:** `cargo test --workspace`, `cargo clippy --workspace -- -D warnings`
- **C compiler:** `clang` (Xcode toolchain on macOS, clang/gcc + `perf` on Linux)
- **Web UI (Epic 4):** `pnpm` workspace (`pnpm validate` gate)

---

## Layout

```text
crates/
  xray-core/   # dependency-free simulator: cache, prefetcher, branch, coherence, stalls
  xray-cli/    # trace runner, silicon benchmark + perf parser, calibration diff
kernels/       # real C benchmark pairs (AoS/SoA, matmul, false-sharing, branch, pointer-chase)
docs/log/      # per-story ideation & validation notes (S<id>.md)
```
