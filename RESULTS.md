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

## Capacity-Cliff Crossover Sweeps (`xray sweep all 9`)

Measured on `macos/aarch64` (`Apple clang version 21.0.0`, `-O2`), 9 trials/point (2 warmups, alternating A/B order).

### 1. Matrix Multiply Tiling Crossover (`matmul_naive_vs_tiled`, `3 × N² × 8 B`)

| Matrix Size (`N`) | Working Set | Bench Iters | `M2_APPROX` Sim Speedup (A / B) | M2 Silicon Speedup (Median) | Silicon Median A / B (CV%) | Verdict |
|---:|---:|---:|---:|---:|---:|---|
| `64` | `96 KiB` (< L1d) | `120` | `0.66×` (`322,823c` / `491,554c`) | **0.90×** | `9.773 ms` (1.5%) / `10.889 ms` (1.6%) | Significant (`t = -14.97`) |
| `96` | `216 KiB` (> L1d) | `50` | `0.62×` (`1,020,819c` / `1,658,914c`) | **0.85×** | `13.585 ms` (0.3%) / `16.012 ms` (0.4%) | Significant (`t = -96.71`) |
| `128` | `384 KiB` | `30` | `0.60×` (`2,342,113c` / `3,932,194c`) | *(raw `0.91×`)* | `22.192 ms` (10.7%) / `24.260 ms` (116.7%) | **Refused** (95% CI crosses zero) |
| `256` | `1.5 MiB` (1536 KiB) | `5` | *skipped (trace > budget)* | **1.60×** | `51.809 ms` (3.8%) / `32.442 ms` (5.8%) | Significant (`t = 20.47`) |
| `384` | `3.4 MiB` (3456 KiB) | `2` | *skipped (trace > budget)* | **1.63×** | `71.851 ms` (30.7%) / `44.188 ms` (10.0%) | Significant (`t = 4.04`) |
| `512` | `6.0 MiB` (6144 KiB) | `1` | *skipped (trace > budget)* | **1.97×** | `113.632 ms` (7.2%) / `57.685 ms` (2.8%) | Significant (`t = 20.31`) |
| `1024` | `24 MiB` (> L2) | `1` | *skipped (trace > budget)* | **1.93×** | `1044.505 ms` (13.0%) / `542.359 ms` (5.9%) | Significant (`t = 10.89`) |

Tiling flips from losing (`0.90×` at `N=64`, `0.85×` at `N=96`) to winning between `N=128` (`1.5 MiB` working set boundary at `N=256` -> **`1.60×`**) and peaks near **`1.97×`** at `N=512` (`6.0 MiB`, where naive column walks hit `4096 B` stride conflicts across `128 KiB` L1d).

### 2. Pointer-Chase Capacity Cliff (`pointer_chase`, fixed `2,097,152` hops/trial)

| Nodes | Working Set | `bench_iters` | `M2_APPROX` 1-Pass Sim (`iters=1`) | M2 Silicon Speedup | Random / Seq Median (CV%) | Latency / Hop (Rand vs Seq) | Verdict |
|---:|---:|---:|---:|---:|---:|---:|---|
| `1024` | `64 KiB` (< L1d) | `2048` | `3.21×` (`86,667c` / `26,964c`) | *(raw `1.01×`)* | `3.945 ms` (3.5%) / `3.899 ms` (3.3%) | `1.88 ns` / `1.86 ns` | **Refused** (95% CI crosses zero) |
| `2048` | `128 KiB` (= L1d) | `1024` | `3.19×` (`171,787c` / `53,780c`) | **1.08×** | `4.048 ms` (5.3%) / `3.762 ms` (5.5%) | `1.93 ns` / `1.79 ns` | Significant (`t = 3.28`) |
| `4096` | `256 KiB` (> L1d) | `512` | `3.18×` (`341,901c` / `107,412c`) | **2.83×** | `13.929 ms` (1.3%) / `4.923 ms` (3.8%) | **`6.64 ns`** / `2.35 ns` | Significant (`t = 102.50`) |
| `65536` | `4 MiB` (< L2) | `32` | `2.95×` (`5,064,380c` / `1,716,372c`) | **3.76×** | `15.625 ms` (2.8%) / `4.152 ms` (3.7%) | `7.45 ns` / `1.98 ns` | Significant (`t = 75.06`) |
| `262144` | `16 MiB` (= L2) | `8` | `2.94×` (`20,200,732c` / `6,865,044c`) | **31.10×** | `149.530 ms` (25.4%) / `4.808 ms` (37.4%) | **`71.30 ns`** / `2.29 ns` | Significant (`t = 11.34`) |
| `524288` | `32 MiB` (> L2) | `4` | `3.97×` (`54,463,854c` / `13,729,940c`) | **37.18×** | `199.014 ms` (8.1%) / `5.353 ms` (13.8%) | **`94.90 ns`** / `2.55 ns` | Significant (`t = 35.95`) |
| `1048576` | `64 MiB` (DRAM) | `2` | *skipped (trace > budget)* | **34.22×** | `214.159 ms` (4.2%) / `6.259 ms` (37.4%) | `102.12 ns` / `2.98 ns` | Significant (`t = 64.69`) |

Two sharp empirical boundaries match M2 geometry directly:
- **128 KiB L1d cliff (`2048 -> 4096` nodes):** Random hop latency jumps `3.44×` (`1.93 ns -> 6.64 ns/hop`), matching simulator predictions (`2.83×` vs `3.18×`). At `64 KiB` warm multi-pass execution hides cold fills (`1.01×` refused), whereas 1-pass `xray-core` still counts cold misses (`3.21×`).
- **16 MiB L2 -> DRAM cliff (`65536 -> 262144 -> 524288` nodes):** Random latency jumps `9.57×` at `16 MiB` (`7.45 ns -> 71.30 ns/hop`) and reaches `94.90–102.12 ns/hop` at `32–64 MiB`, while hardware deep L2 stream prefetching keeps sequential hops at `2.29–2.98 ns/hop` (**`37.18×`** peak speedup vs single-line `next_line` simulator's `3.97×`).

## Reproducing

```bash
cargo test --workspace
cargo clippy --workspace -- -D warnings
cargo run --release -p xray-cli -- export-bundle
cargo run --release -p xray-cli -- sweep all 9
pnpm --dir web validate
cargo run --release -p xray-cli -- serve 4173
```
