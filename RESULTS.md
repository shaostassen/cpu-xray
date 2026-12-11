# Results — `cpu-xray` (Apple Silicon M2 Calibration)

Measured on `macos/aarch64` (`Apple clang version 21.0.0`, `-O2`), 11 trials/variant (2 warmups, alternating A/B order), using fixed `M2_APPROX` (`128 KiB` 8-way L1d, `16 MiB` 16-way L2, `110c` DRAM, `16` MSHRs, `6`-wide issue, `14c` branch penalty, `GShare(1024, 10b)`, `NextLineAndStride(degree=4)`).

| Kernel | `M2_APPROX` Sim Speedup (A / B) | M2 Silicon Speedup (Median) | Silicon Median A / B (CV%) | Verdict | Sim Error vs M2 | Dominant Mechanism |
|---|---:|---:|---:|---|---:|---|
| `aos_vs_soa` (`N=65536`) | **2.97×** (`573,318c` / `192,985c`) | **3.41×** | `8.01 ms` (1.7%) / `2.35 ms` (3.4%) | Significant (`t = 116.63`) | **−12.8%** | Spatial locality; trace mode flagged SIMD suppression (`16 -> 0`) |
| `matmul_naive_vs_tiled` (`N=128`) | **0.60×** (`2,342,113c` / `3,932,194c`) | **0.89×** | `20.50 ms` (1.4%) / `23.16 ms` (0.8%) | Significant (`t = -24.26`) | **−32.7%** | Both agree `16×16` tiling loses at `N=128` on `128 KiB` L1d; `GShare` over-penalized 16-trip loop exits |
| `false_sharing` (`N=2000` trace / `2M` bench) | **62.05×** (`124,100c` / `2,000c`) | *(raw `3.17×`)* | `2.99 ms` (28.5%) / `0.94 ms` (73.6%) | **Refused** (CV 73.6% > 54.4% effect) | **Withheld** | OS thread-spawn jitter (`~0.7 ms`) & store-buffer batching vs 1:1 trace interleaving |
| `branch_threshold` (`N=4096`) | **8.00×** (`133,144c` / `16,650c`) | **4.08×** | `4.23 ms` (17.3%) / `1.04 ms` (8.9%) | Significant (`t = 13.88`) | **+96.0%** | Random branch collapse (`25.5%` vs `0.1%` miss); M2 recovery/TAGE beats fixed `14c` GShare penalty |
| `pointer_chase` (`N=65536`) | **2.95×** (`5,064,380c` / `1,716,372c`) | **3.62×** | `11.71 ms` (5.5%) / `3.24 ms` (3.3%) | Significant (`t = 43.72`) | **−18.4%** | Sattolo random cycle serializes at `MLP=1` on L2 latency vs stride-prefetched sequential cycle |

## Key Findings

1. **Inspection caught a real benchmark confound (`branch_threshold`):** An earlier `noinline` helper taking stack pointers (`&hi, &lo`) emitted a serialized `ldr -> add -> str` stack store-forwarding chain on the sorted path, masking the branch penalty (`1.10×`, refused). Inspecting `branch_threshold.pure.s` exposed the chain; replacing it with a register inline-asm barrier (`+r`) surfaced the true `4.08×` branch effect (`t = 13.88`).
2. **Textbook "tiling is always faster" fails at `N = 128` on M2:** On `M2_APPROX` (`128 KiB` L1d) and real M2 silicon (`0.89×`, `t = -24.26`), `16×16` tiling loses to naive `i-j-k` because matrix `B` (`128 KiB`) fits/streams well via stride prefetching while `16`-element loop trips add branch/loop control overhead.
3. **Refusal gates protect against false precision:** When `false_sharing` padded run jitter reached `73.6%` CV (`0.94 ms` dominated by `pthread_create` scheduling noise), the gate withheld the speedup & error calculation rather than publishing a noisy `+1857%` number.

## Reproducing

```bash
cargo test --workspace
cargo clippy --workspace -- -D warnings
cargo run --release -p xray-cli -- export-bundle
pnpm --dir web validate
cargo run --release -p xray-cli -- serve 4173
```
