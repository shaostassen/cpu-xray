use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use xray_core::HardwareProfile;
use xray_core::pipeline::{SimConfig, SimReport, simulate_system};
use xray_core::trace_io::decode_trace;

use crate::asm_guard::{AsmFunctionProfile, DriftExpectations, DriftStatus, analyze_asm_function, evaluate_codegen_drift};
use crate::perf_runner::PerfCounters;
use crate::stats::{ComparisonVerdict, SampleSummary, compare_variants, summarize_samples};

#[derive(Debug, Clone, Copy)]
pub struct KernelSpec {
    pub id: &'static str,
    pub src_rel: &'static str,
    pub default_size: usize,
    pub default_iters: usize,
    pub bench_size: usize,
    pub bench_iters: usize,
    pub num_cores: usize,
    pub require_equal_checksum: bool,
    pub drift: DriftExpectations,
}

pub const KERNELS: &[KernelSpec] = &[
    KernelSpec {
        id: "aos_vs_soa",
        src_rel: "kernels/aos_vs_soa.c",
        default_size: 65536,
        default_iters: 2,
        bench_size: 65536,
        bench_iters: 200,
        num_cores: 1,
        require_equal_checksum: true,
        drift: DriftExpectations {
            expect_mem_ops: true,
            expect_cond_branch: false,
            allow_simd_asymmetry: false,
        },
    },
    KernelSpec {
        id: "matmul_naive_vs_tiled",
        src_rel: "kernels/matmul_naive_vs_tiled.c",
        default_size: 128,
        default_iters: 1,
        bench_size: 128,
        bench_iters: 30,
        num_cores: 1,
        require_equal_checksum: true,
        drift: DriftExpectations {
            expect_mem_ops: true,
            expect_cond_branch: false,
            allow_simd_asymmetry: false,
        },
    },
    KernelSpec {
        id: "false_sharing",
        src_rel: "kernels/false_sharing.c",
        default_size: 2000,
        default_iters: 1,
        bench_size: 2_000_000,
        bench_iters: 1,
        num_cores: 2,
        require_equal_checksum: true,
        drift: DriftExpectations {
            expect_mem_ops: true,
            expect_cond_branch: false,
            allow_simd_asymmetry: true,
        },
    },
    KernelSpec {
        id: "branch_threshold",
        src_rel: "kernels/branch_threshold.c",
        default_size: 4096,
        default_iters: 4,
        bench_size: 4096,
        bench_iters: 800,
        num_cores: 1,
        require_equal_checksum: true,
        drift: DriftExpectations {
            expect_mem_ops: true,
            expect_cond_branch: true,
            allow_simd_asymmetry: false,
        },
    },
    KernelSpec {
        id: "pointer_chase",
        src_rel: "kernels/pointer_chase.c",
        default_size: 65536,
        default_iters: 1,
        bench_size: 65536,
        bench_iters: 25,
        num_cores: 1,
        require_equal_checksum: false,
        drift: DriftExpectations {
            expect_mem_ops: true,
            expect_cond_branch: false,
            allow_simd_asymmetry: true,
        },
    },
];

pub fn find_kernel(id: &str) -> Option<&'static KernelSpec> {
    KERNELS.iter().find(|k| k.id == id)
}

pub fn repo_root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn build_dir(root: &Path) -> Result<PathBuf, String> {
    let dir = root.join("target").join("xray-kernels");
    fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
    Ok(dir)
}

pub fn compile_asm(root: &Path, spec: &KernelSpec, trace_mode: bool) -> Result<(AsmFunctionProfile, AsmFunctionProfile), String> {
    let out_dir = build_dir(root)?;
    let suffix = if trace_mode { "trace" } else { "pure" };
    let asm_path = out_dir.join(format!("{}.{suffix}.s", spec.id));
    let src_path = root.join(spec.src_rel);

    let mut cmd = Command::new("clang");
    cmd.arg("-O2").arg("-S");
    if trace_mode {
        cmd.arg("-DXRAY_TRACE=1");
    }
    cmd.arg(&src_path).arg("-o").arg(&asm_path);

    let output = cmd.output().map_err(|e| format!("failed to invoke clang: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "clang -S failed for {}: {}",
            spec.id,
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    let asm = fs::read_to_string(&asm_path).map_err(|e| format!("read {}: {e}", asm_path.display()))?;
    let a = analyze_asm_function(&asm, "kernel_variant_a")
        .ok_or_else(|| format!("symbol kernel_variant_a not found in {}", asm_path.display()))?;
    let b = analyze_asm_function(&asm, "kernel_variant_b")
        .ok_or_else(|| format!("symbol kernel_variant_b not found in {}", asm_path.display()))?;
    Ok((a, b))
}

pub fn audit_kernel(root: &Path, spec: &KernelSpec) -> Result<DriftStatus, String> {
    let (pure_a, pure_b) = compile_asm(root, spec, false)?;
    let (trace_a, trace_b) = compile_asm(root, spec, true)?;
    let status = evaluate_codegen_drift(&pure_a, &pure_b, spec.drift);

    println!("[audit: {}]", spec.id);
    println!(
        "  pure  a: insns={:<3} mem={:<2} simd={:<2} br={:<2} csel={}",
        pure_a.total_insns, pure_a.mem_ops, pure_a.simd_ops, pure_a.cond_branches, pure_a.cmov_csel_ops
    );
    println!(
        "  pure  b: insns={:<3} mem={:<2} simd={:<2} br={:<2} csel={}",
        pure_b.total_insns, pure_b.mem_ops, pure_b.simd_ops, pure_b.cond_branches, pure_b.cmov_csel_ops
    );
    println!(
        "  trace a: insns={:<3} mem={:<2} simd={:<2}  | trace b: insns={:<3} mem={:<2} simd={:<2}",
        trace_a.total_insns, trace_a.mem_ops, trace_a.simd_ops, trace_b.total_insns, trace_b.mem_ops, trace_b.simd_ops
    );
    if (pure_a.simd_ops > 0) != (trace_a.simd_ops > 0) || (pure_b.simd_ops > 0) != (trace_b.simd_ops > 0) {
        println!("  note: trace instrumentation suppressed SIMD vectorization present in pure -O2 build");
    }
    println!("  drift_status: {status:?}");
    Ok(status)
}

pub fn compile_binary(root: &Path, spec: &KernelSpec, trace_mode: bool) -> Result<PathBuf, String> {
    let out_dir = build_dir(root)?;
    let suffix = if trace_mode { "trace" } else { "pure" };
    let bin_path = out_dir.join(format!("{}.{suffix}", spec.id));
    let src_path = root.join(spec.src_rel);

    let mut cmd = Command::new("clang");
    cmd.arg("-O2");
    if trace_mode {
        cmd.arg("-DXRAY_TRACE=1");
    }
    cmd.arg(&src_path).arg("-lpthread").arg("-o").arg(&bin_path);

    let output = cmd.output().map_err(|e| format!("failed to invoke clang: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "clang build failed for {}: {}",
            spec.id,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(bin_path)
}

#[derive(Debug, Clone)]
pub struct RunStdout {
    pub ns: u64,
    pub checksum: String,
}

pub fn run_kernel_binary(
    bin_path: &Path,
    variant: char,
    size: usize,
    iters: usize,
    trace_out: Option<&Path>,
) -> Result<RunStdout, String> {
    let mut cmd = Command::new(bin_path);
    cmd.arg("--variant")
        .arg(variant.to_string())
        .arg("--size")
        .arg(size.to_string())
        .arg("--iters")
        .arg(iters.to_string());
    if let Some(p) = trace_out {
        cmd.arg("--trace").arg(p);
    }

    let output = cmd.output().map_err(|e| format!("exec {}: {e}", bin_path.display()))?;
    if !output.status.success() {
        return Err(format!(
            "{} exited non-zero: {}",
            bin_path.display(),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let line = String::from_utf8_lossy(&output.stdout);
    let mut ns = None;
    let mut checksum = None;
    for tok in line.split_whitespace() {
        if let Some(v) = tok.strip_prefix("ns=") {
            ns = v.parse::<u64>().ok();
        } else if let Some(v) = tok.strip_prefix("checksum=") {
            checksum = Some(v.to_string());
        }
    }
    match (ns, checksum) {
        (Some(ns), Some(checksum)) => Ok(RunStdout { ns, checksum }),
        _ => Err(format!("malformed kernel output: {line}")),
    }
}

#[derive(Debug, Clone)]
pub struct SiliconBenchReport {
    pub summary_a: SampleSummary,
    pub summary_b: SampleSummary,
    pub verdict: ComparisonVerdict,
    pub perf_a: Option<PerfCounters>,
    pub perf_b: Option<PerfCounters>,
}

pub fn benchmark_kernel_pair(
    root: &Path,
    spec: &KernelSpec,
    warmup_runs: usize,
    trials: usize,
) -> Result<SiliconBenchReport, String> {
    benchmark_kernel_pair_sized(root, spec, spec.bench_size, spec.bench_iters, warmup_runs, trials)
}

pub fn benchmark_kernel_pair_sized(
    root: &Path,
    spec: &KernelSpec,
    size: usize,
    iters: usize,
    warmup_runs: usize,
    trials: usize,
) -> Result<SiliconBenchReport, String> {
    let pure_bin = compile_binary(root, spec, false)?;

    for _ in 0..warmup_runs {
        let _ = run_kernel_binary(&pure_bin, 'a', size, iters, None)?;
        let _ = run_kernel_binary(&pure_bin, 'b', size, iters, None)?;
    }

    let mut samples_a = Vec::with_capacity(trials);
    let mut samples_b = Vec::with_capacity(trials);
    for t in 0..trials {
        // Alternate A/B execution order across trials to cancel thermal/frequency drift bias.
        if t % 2 == 0 {
            let ra = run_kernel_binary(&pure_bin, 'a', size, iters, None)?;
            let rb = run_kernel_binary(&pure_bin, 'b', size, iters, None)?;
            if spec.require_equal_checksum && ra.checksum != rb.checksum {
                return Err(format!("pure checksum mismatch on {}: {} != {}", spec.id, ra.checksum, rb.checksum));
            }
            samples_a.push(ra.ns as f64);
            samples_b.push(rb.ns as f64);
        } else {
            let rb = run_kernel_binary(&pure_bin, 'b', size, iters, None)?;
            let ra = run_kernel_binary(&pure_bin, 'a', size, iters, None)?;
            if spec.require_equal_checksum && ra.checksum != rb.checksum {
                return Err(format!("pure checksum mismatch on {}: {} != {}", spec.id, ra.checksum, rb.checksum));
            }
            samples_a.push(ra.ns as f64);
            samples_b.push(rb.ns as f64);
        }
    }

    let summary_a = summarize_samples(&samples_a).ok_or("empty samples a")?;
    let summary_b = summarize_samples(&samples_b).ok_or("empty samples b")?;
    let verdict = compare_variants(&samples_a, &samples_b);

    let size_s = size.to_string();
    let iters_s = iters.to_string();
    let bin_s = pure_bin.to_string_lossy().into_owned();
    let perf_a = crate::perf_runner::run_perf_stat_if_supported(&[
        &bin_s, "--variant", "a", "--size", &size_s, "--iters", &iters_s,
    ])
    .transpose()?;
    let perf_b = crate::perf_runner::run_perf_stat_if_supported(&[
        &bin_s, "--variant", "b", "--size", &size_s, "--iters", &iters_s,
    ])
    .transpose()?;

    Ok(SiliconBenchReport {
        summary_a,
        summary_b,
        verdict,
        perf_a,
        perf_b,
    })
}

#[derive(Debug, Clone)]
pub struct CalibrationRow {
    pub kernel_id: &'static str,
    pub sim_a: SimReport,
    pub sim_b: SimReport,
    pub silicon: SiliconBenchReport,
    pub sim_speedup: f64,
    pub silicon_speedup: Option<f64>,
    pub relative_error_pct: Option<f64>,
}

pub fn calibrate_kernel_pair(
    root: &Path,
    spec: &KernelSpec,
    profile: &HardwareProfile,
    warmup: usize,
    trials: usize,
) -> Result<CalibrationRow, String> {
    let (sim_a, sim_b) = simulate_kernel_pair(root, spec, profile, spec.default_size, spec.default_iters)?;
    let silicon = benchmark_kernel_pair(root, spec, warmup, trials)?;
    let sim_speedup = sim_a.total_cycles as f64 / sim_b.total_cycles.max(1) as f64;
    let (silicon_speedup, relative_error_pct) = match &silicon.verdict {
        ComparisonVerdict::Significant { speedup_median, .. } => {
            let err = ((sim_speedup - *speedup_median) / speedup_median.max(1e-9)) * 100.0;
            (Some(*speedup_median), Some(err))
        }
        ComparisonVerdict::Refused { .. } => (None, None),
    };

    Ok(CalibrationRow {
        kernel_id: spec.id,
        sim_a,
        sim_b,
        silicon,
        sim_speedup,
        silicon_speedup,
        relative_error_pct,
    })
}

pub fn simulate_kernel_pair(
    root: &Path,
    spec: &KernelSpec,
    profile: &HardwareProfile,
    size: usize,
    iters: usize,
) -> Result<(SimReport, SimReport), String> {
    let status = audit_kernel(root, spec)?;
    if let DriftStatus::Refused(reason) = status {
        return Err(format!("refused by codegen-drift guard: {reason}"));
    }

    let trace_bin = compile_binary(root, spec, true)?;
    let out_dir = build_dir(root)?;
    let trace_a_path = out_dir.join(format!("{}.a.bin", spec.id));
    let trace_b_path = out_dir.join(format!("{}.b.bin", spec.id));

    let res_a = run_kernel_binary(&trace_bin, 'a', size, iters, Some(&trace_a_path))?;
    let res_b = run_kernel_binary(&trace_bin, 'b', size, iters, Some(&trace_b_path))?;

    if spec.require_equal_checksum && res_a.checksum != res_b.checksum {
        return Err(format!(
            "checksum mismatch between variants on {} ({} != {})",
            spec.id, res_a.checksum, res_b.checksum
        ));
    }

    let bytes_a = fs::read(&trace_a_path).map_err(|e| format!("read trace a: {e}"))?;
    let bytes_b = fs::read(&trace_b_path).map_err(|e| format!("read trace b: {e}"))?;
    let ev_a = decode_trace(&bytes_a).map_err(|e| format!("decode trace a: {e:?}"))?;
    let ev_b = decode_trace(&bytes_b).map_err(|e| format!("decode trace b: {e:?}"))?;

    let cfg = SimConfig::multi_core(spec.num_cores);
    let rep_a = simulate_system(profile, &cfg, &ev_a).map_err(|e| format!("sim a: {e:?}"))?;
    let rep_b = simulate_system(profile, &cfg, &ev_b).map_err(|e| format!("sim b: {e:?}"))?;

    Ok((rep_a, rep_b))
}

#[derive(Debug, Clone, Copy)]
pub struct SweepPoint {
    pub kernel_id: &'static str,
    pub label: &'static str,
    pub working_set_bytes: usize,
    pub size: usize,
    pub bench_iters: usize,
    pub sim_iters: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct SweepRow {
    pub point: SweepPoint,
    pub silicon: SiliconBenchReport,
    pub sim: Option<(SimReport, SimReport)>,
}

pub const SWEEP_POINTS: &[SweepPoint] = &[
    SweepPoint {
        kernel_id: "matmul_naive_vs_tiled",
        label: "N=64 (96 KiB < L1d)",
        working_set_bytes: 3 * 64 * 64 * 8,
        size: 64,
        bench_iters: 120,
        sim_iters: Some(1),
    },
    SweepPoint {
        kernel_id: "matmul_naive_vs_tiled",
        label: "N=96 (216 KiB > L1d)",
        working_set_bytes: 3 * 96 * 96 * 8,
        size: 96,
        bench_iters: 50,
        sim_iters: Some(1),
    },
    SweepPoint {
        kernel_id: "matmul_naive_vs_tiled",
        label: "N=128 (384 KiB)",
        working_set_bytes: 3 * 128 * 128 * 8,
        size: 128,
        bench_iters: 30,
        sim_iters: Some(1),
    },
    SweepPoint {
        kernel_id: "matmul_naive_vs_tiled",
        label: "N=256 (1.5 MiB)",
        working_set_bytes: 3 * 256 * 256 * 8,
        size: 256,
        bench_iters: 5,
        sim_iters: None,
    },
    SweepPoint {
        kernel_id: "matmul_naive_vs_tiled",
        label: "N=384 (3.4 MiB)",
        working_set_bytes: 3 * 384 * 384 * 8,
        size: 384,
        bench_iters: 2,
        sim_iters: None,
    },
    SweepPoint {
        kernel_id: "matmul_naive_vs_tiled",
        label: "N=512 (6.0 MiB)",
        working_set_bytes: 3 * 512 * 512 * 8,
        size: 512,
        bench_iters: 1,
        sim_iters: None,
    },
    SweepPoint {
        kernel_id: "matmul_naive_vs_tiled",
        label: "N=1024 (24 MiB > L2)",
        working_set_bytes: 3 * 1024 * 1024 * 8,
        size: 1024,
        bench_iters: 1,
        sim_iters: None,
    },
    SweepPoint {
        kernel_id: "pointer_chase",
        label: "1024 nodes (64 KiB < L1d)",
        working_set_bytes: 1024 * 64,
        size: 1024,
        bench_iters: 2048,
        sim_iters: Some(1),
    },
    SweepPoint {
        kernel_id: "pointer_chase",
        label: "2048 nodes (128 KiB = L1d)",
        working_set_bytes: 2048 * 64,
        size: 2048,
        bench_iters: 1024,
        sim_iters: Some(1),
    },
    SweepPoint {
        kernel_id: "pointer_chase",
        label: "4096 nodes (256 KiB > L1d)",
        working_set_bytes: 4096 * 64,
        size: 4096,
        bench_iters: 512,
        sim_iters: Some(1),
    },
    SweepPoint {
        kernel_id: "pointer_chase",
        label: "65536 nodes (4 MiB < L2)",
        working_set_bytes: 65536 * 64,
        size: 65536,
        bench_iters: 32,
        sim_iters: Some(1),
    },
    SweepPoint {
        kernel_id: "pointer_chase",
        label: "262144 nodes (16 MiB = L2)",
        working_set_bytes: 262144 * 64,
        size: 262144,
        bench_iters: 8,
        sim_iters: Some(1),
    },
    SweepPoint {
        kernel_id: "pointer_chase",
        label: "524288 nodes (32 MiB > L2)",
        working_set_bytes: 524288 * 64,
        size: 524288,
        bench_iters: 4,
        sim_iters: Some(1),
    },
    SweepPoint {
        kernel_id: "pointer_chase",
        label: "1048576 nodes (64 MiB DRAM)",
        working_set_bytes: 1048576 * 64,
        size: 1048576,
        bench_iters: 2,
        sim_iters: None,
    },
];

pub fn run_sweep_point(
    root: &Path,
    point: &SweepPoint,
    profile: &HardwareProfile,
    warmup: usize,
    trials: usize,
) -> Result<SweepRow, String> {
    let spec = find_kernel(point.kernel_id)
        .ok_or_else(|| format!("unknown sweep kernel '{}'", point.kernel_id))?;
    let silicon = benchmark_kernel_pair_sized(
        root,
        spec,
        point.size,
        point.bench_iters,
        warmup,
        trials,
    )?;
    let sim = match point.sim_iters {
        Some(iters) => Some(simulate_kernel_pair(root, spec, profile, point.size, iters)?),
        None => None,
    };
    Ok(SweepRow {
        point: *point,
        silicon,
        sim,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweep_points_are_valid_and_strictly_monotonic_per_kernel() {
        for kernel_id in ["matmul_naive_vs_tiled", "pointer_chase"] {
            assert!(find_kernel(kernel_id).is_some());
            let pts: Vec<_> = SWEEP_POINTS
                .iter()
                .filter(|p| p.kernel_id == kernel_id)
                .collect();
            assert!(pts.len() >= 4);
            for w in pts.windows(2) {
                assert!(
                    w[1].working_set_bytes > w[0].working_set_bytes,
                    "sweep working set must increase for {kernel_id}"
                );
            }
        }
    }
}
