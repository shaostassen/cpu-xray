mod asm_guard;
mod export;
mod kernel_runner;
mod perf_runner;
mod server;
mod stats;

use std::path::PathBuf;
use std::process::ExitCode;
use xray_core::cache::ReplacementPolicy;
use xray_core::hierarchy::simulate_hierarchy;
use xray_core::pipeline::{SimConfig, SimReport, simulate_system};
use xray_core::prefetch::PrefetchMode;
use xray_core::{EventKind, HardwareProfile, TraceEvent, summarize_trace};

use crate::asm_guard::DriftStatus;
use crate::export::export_bundle_pair;
use crate::kernel_runner::{
    KERNELS, SWEEP_POINTS, audit_kernel, calibrate_kernel_pair, find_kernel, repo_root,
    run_sweep_point, simulate_kernel_pair,
};
use crate::stats::ComparisonVerdict;

fn print_profile(profile: &HardwareProfile) {
    println!(
        "profile={} l1d={}B/{}w/{}B-line l2={}B/{}w/{}B-line dram={}c",
        profile.name,
        profile.l1d.size_bytes,
        profile.l1d.ways,
        profile.l1d.line_bytes,
        profile.l2.size_bytes,
        profile.l2.ways,
        profile.l2.line_bytes,
        profile.dram_latency_cycles
    );
}

fn build_sweep_trace(working_set_bytes: usize, passes: usize, stride_bytes: usize) -> Vec<TraceEvent> {
    let mut events = Vec::new();
    for _ in 0..passes {
        for off in (0..working_set_bytes).step_by(stride_bytes) {
            events.push(TraceEvent {
                core_id: 0,
                pc: 0x1000,
                kind: EventKind::Load {
                    addr: 0x1000_0000 + off as u64,
                    size: 8,
                },
            });
        }
    }
    events
}

fn run_cache_probe() -> ExitCode {
    let profiles = [HardwareProfile::M2_APPROX, HardwareProfile::X86_SERVER_APPROX];
    let sizes_kb = [16usize, 64, 512, 4096];
    let passes = 4;

    println!("cache-probe (policy=TreePlru, stride=64B, passes={passes})");
    for profile in profiles {
        println!("\n[{}]", profile.name);
        for kb in sizes_kb {
            let trace = build_sweep_trace(kb * 1024, passes, 64);
            match simulate_hierarchy(&profile, ReplacementPolicy::TreePlru, &trace) {
                Ok(stats) => {
                    println!(
                        "  ws={kb:>4} KiB  l1_miss={:>6.2}%  l2_miss={:>6.2}%  dram_reads={:<7}  mem_cycles={}",
                        stats.l1d.miss_rate() * 100.0,
                        stats.l2.miss_rate() * 100.0,
                        stats.dram_reads,
                        stats.unoverlapped_mem_cycles
                    );
                }
                Err(err) => {
                    eprintln!("refused: {err:?}");
                    return ExitCode::FAILURE;
                }
            }
        }
    }
    ExitCode::SUCCESS
}

fn print_report(label: &str, report: &SimReport) {
    let b = &report.breakdown;
    println!(
        "  {label:<26} cycles={:<7} ipc={:.2}  [cmp={} l1={} l2={} dram={} coh={} br={}]  fs={} br_miss={:.1}% pf_hits={}",
        report.total_cycles,
        report.ipc(),
        b.compute_cycles,
        b.l1_hit_cycles,
        b.l2_stall_cycles,
        b.dram_stall_cycles,
        b.coherence_stall_cycles,
        b.branch_flush_cycles,
        report.memory.false_sharing_events,
        report.branches.miss_rate() * 100.0,
        report.memory.prefetcher.useful_hits,
    );
}

fn run_system_probe() -> ExitCode {
    let profile = HardwareProfile::X86_SERVER_APPROX;
    let mut cfg_no_pf = SimConfig::single_core_default();
    cfg_no_pf.prefetch = PrefetchMode::Disabled;
    let cfg_pf = SimConfig::single_core_default();
    let cfg_2c = SimConfig::multi_core(2);

    // 1. Sequential stream vs dependent pointer chase (64 x 4 KiB pages = pure DRAM + MLP separation).
    let seq_stream: Vec<TraceEvent> = (0..64u64)
        .map(|i| TraceEvent {
            core_id: 0,
            pc: 0x1000,
            kind: EventKind::Load { addr: 0x10_0000 + i * 64, size: 8 },
        })
        .collect();
    let ptr_chase: Vec<TraceEvent> = (0..64u64)
        .map(|i| TraceEvent {
            core_id: 0,
            pc: 0x1000,
            kind: EventKind::DependentLoad { addr: 0x10_0000 + i * 4096, size: 8 },
        })
        .collect();

    // 2. False sharing vs padded stores across 2 cores.
    let mut false_shared = Vec::new();
    let mut padded = Vec::new();
    for _ in 0..100 {
        false_shared.push(TraceEvent { core_id: 0, pc: 0x2000, kind: EventKind::Store { addr: 0x40_0000, size: 8 } });
        false_shared.push(TraceEvent { core_id: 1, pc: 0x2000, kind: EventKind::Store { addr: 0x40_0008, size: 8 } });
        padded.push(TraceEvent { core_id: 0, pc: 0x2000, kind: EventKind::Store { addr: 0x40_0000, size: 8 } });
        padded.push(TraceEvent { core_id: 1, pc: 0x2000, kind: EventKind::Store { addr: 0x40_0040, size: 8 } });
    }

    // 3. Sorted vs pseudo-random branch stream.
    let sorted_br: Vec<TraceEvent> = (0..500u64)
        .map(|i| TraceEvent {
            core_id: 0,
            pc: 0x3000,
            kind: EventKind::Branch { pc: 0x3000, target: 0x3020, taken: i < 250 },
        })
        .collect();
    let mut rng = 0x9e37_79b9_7f4a_7c15u64;
    let random_br: Vec<TraceEvent> = (0..500)
        .map(|_| {
            rng ^= rng >> 12;
            rng ^= rng << 25;
            rng ^= rng >> 27;
            let taken = ((rng.wrapping_mul(0x2545_f491_4f6c_dd1d)) >> 63) == 1;
            TraceEvent {
                core_id: 0,
                pc: 0x3000,
                kind: EventKind::Branch { pc: 0x3000, target: 0x3020, taken },
            }
        })
        .collect();

    println!("system-probe [{}]", profile.name);
    for (name, cfg, trace) in [
        ("seq_stream_no_pf", &cfg_no_pf, &seq_stream),
        ("seq_stream_with_pf", &cfg_pf, &seq_stream),
        ("ptr_chase_mlp1", &cfg_pf, &ptr_chase),
        ("false_sharing_2core", &cfg_2c, &false_shared),
        ("padded_2core", &cfg_2c, &padded),
        ("sorted_branches", &cfg_pf, &sorted_br),
        ("random_branches", &cfg_pf, &random_br),
    ] {
        match simulate_system(&profile, cfg, trace) {
            Ok(rep) => print_report(name, &rep),
            Err(err) => {
                eprintln!("refused {name}: {err:?}");
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}

fn print_help() {
    println!(
        "xray — deterministic CPU microarchitecture X-ray & M2/Linux calibrator\n\
         \n\
         Subcommands:\n\
           profiles                        Print built-in M2_APPROX and X86_SERVER_APPROX parameters\n\
           smoke                           Run minimal core trace-summary smoke check\n\
           cache-probe                     Sweep synthetic 64B-stride cache working sets\n\
           system-probe                    Run synthetic microbenchmark scenarios (MLP, coherence, branches)\n\
           kernel-audit [all|<id>]         Compile pure/-DXRAY_TRACE=1 clang -O2 asm and run drift checks\n\
           kernel-sim [all|<id>] [N]       Emit .bin XRAYTR01 traces and simulate under M2/x86 profiles\n\
           calibrate [all|<id>] [trials]   Compare simulator predictions vs silicon medians + Welch-t gate\n\
           sweep [all|matmul...|pointer...] Measure capacity-cliff crossovers across working sets\n\
           export-bundle [out] [trials]    Run calibration + sweep and write web/public & compact JSON bundles\n\
           serve [port]                    Serve web/dist locally with /api/probe fallback"
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("help" | "-h" | "--help") => {
            print_help();
            ExitCode::SUCCESS
        }
        Some("profiles") | None => {
            print_profile(&HardwareProfile::M2_APPROX);
            print_profile(&HardwareProfile::X86_SERVER_APPROX);
            ExitCode::SUCCESS
        }
        Some("smoke") => {
            let sample = [
                TraceEvent {
                    core_id: 0,
                    pc: 0x1000,
                    kind: EventKind::Load { addr: 0x1000, size: 8 },
                },
                TraceEvent {
                    core_id: 0,
                    pc: 0x1004,
                    kind: EventKind::Store { addr: 0x1040, size: 8 },
                },
            ];
            match summarize_trace(&HardwareProfile::M2_APPROX, &sample) {
                Ok(summary) => {
                    println!(
                        "loads={} stores={} branches={} compute={}",
                        summary.loads, summary.stores, summary.branches, summary.compute_ops
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("refused: {err:?}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("cache-probe") => run_cache_probe(),
        Some("system-probe") => run_system_probe(),
        Some("kernel-audit") => {
            let root = repo_root();
            let target = args.get(1).map(String::as_str).unwrap_or("all");
            let selected: Vec<_> = if target == "all" {
                KERNELS.iter().collect()
            } else if let Some(spec) = find_kernel(target) {
                vec![spec]
            } else {
                eprintln!("unknown kernel '{target}'");
                return ExitCode::from(2);
            };
            for spec in selected {
                match audit_kernel(&root, spec) {
                    Ok(DriftStatus::Refused(msg)) => {
                        eprintln!("REFUSED {}: {msg}", spec.id);
                        return ExitCode::FAILURE;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        eprintln!("error auditing {}: {e}", spec.id);
                        return ExitCode::FAILURE;
                    }
                }
            }
            ExitCode::SUCCESS
        }
        Some("kernel-sim") => {
            let root = repo_root();
            let target = args.get(1).map(String::as_str).unwrap_or("all");
            let selected: Vec<_> = if target == "all" {
                KERNELS.iter().collect()
            } else if let Some(spec) = find_kernel(target) {
                vec![spec]
            } else {
                eprintln!("unknown kernel '{target}'");
                return ExitCode::from(2);
            };
            let profile = HardwareProfile::M2_APPROX;
            for spec in selected {
                match simulate_kernel_pair(&root, spec, &profile, spec.default_size, spec.default_iters) {
                    Ok((ra, rb)) => {
                        println!("sim [{} | {}]:", spec.id, profile.name);
                        print_report("variant_a", &ra);
                        print_report("variant_b", &rb);
                        let speedup = ra.total_cycles as f64 / rb.total_cycles.max(1) as f64;
                        println!("  sim_speedup (a/b) = {speedup:.2}x\n");
                    }
                    Err(e) => {
                        eprintln!("error simulating {}: {e}", spec.id);
                        return ExitCode::FAILURE;
                    }
                }
            }
            ExitCode::SUCCESS
        }
        Some("calibrate") => {
            let root = repo_root();
            let target = args.get(1).map(String::as_str).unwrap_or("all");
            let trials = args
                .get(2)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(11);
            let selected: Vec<_> = if target == "all" {
                KERNELS.iter().collect()
            } else if let Some(spec) = find_kernel(target) {
                vec![spec]
            } else {
                eprintln!("unknown kernel '{target}'");
                return ExitCode::from(2);
            };
            let profile = if cfg!(target_arch = "aarch64") {
                HardwareProfile::M2_APPROX
            } else {
                HardwareProfile::X86_SERVER_APPROX
            };
            println!(
                "calibrate [profile={} | trials={trials} | host={}/{}]",
                profile.name,
                std::env::consts::OS,
                std::env::consts::ARCH
            );
            for spec in selected {
                match calibrate_kernel_pair(&root, spec, &profile, 2, trials) {
                    Ok(row) => {
                        println!(
                            "\n[{}] sim_a={}c sim_b={}c sim_speedup={:.2}x",
                            row.kernel_id,
                            row.sim_a.total_cycles,
                            row.sim_b.total_cycles,
                            row.sim_speedup
                        );
                        println!(
                            "  silicon_a: med={:.2}ms cv={:.1}% | silicon_b: med={:.2}ms cv={:.1}%",
                            row.silicon.summary_a.median / 1e6,
                            row.silicon.summary_a.cv * 100.0,
                            row.silicon.summary_b.median / 1e6,
                            row.silicon.summary_b.cv * 100.0,
                        );
                        match &row.silicon.verdict {
                            ComparisonVerdict::Significant {
                                delta_pct,
                                t_stat,
                                ..
                            } => {
                                let sil_spd = row.silicon_speedup.unwrap_or(1.0);
                                let err = row.relative_error_pct.unwrap_or(0.0);
                                println!(
                                    "  verdict=SIGNIFICANT silicon_speedup={sil_spd:.2}x delta={delta_pct:.1}% t={t_stat:.2} sim_error={err:+.1}%"
                                );
                            }
                            ComparisonVerdict::Refused { reason, speedup_median, .. } => {
                                println!(
                                    "  verdict=REFUSED ({reason}; raw_med_ratio={speedup_median:.2}x)"
                                );
                            }
                        }
                        if let (Some(pa), Some(pb)) = (&row.silicon.perf_a, &row.silicon.perf_b) {
                            println!("  perf_a={pa:?}\n  perf_b={pb:?}");
                        }
                    }
                    Err(e) => {
                        eprintln!("calibration error on {}: {e}", spec.id);
                        return ExitCode::FAILURE;
                    }
                }
            }
            ExitCode::SUCCESS
        }
        Some("export-bundle") => {
            let root = repo_root();
            let out = args
                .get(1)
                .map(PathBuf::from)
                .unwrap_or_else(|| root.join("web/public/data/xray-bundle.json"));
            let trials = args
                .get(2)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(11);
            let compact_out = root.join("web/src/data/xray-bundle.json");
            match export_bundle_pair(&root, &out, &compact_out, trials) {
                Ok(()) => {
                    println!("exported bundles to {} and {}", out.display(), compact_out.display());
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("export error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("sweep") => {
            let root = repo_root();
            let target = args.get(1).map(String::as_str).unwrap_or("all");
            let trials = args
                .get(2)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(9);
            let points: Vec<_> = SWEEP_POINTS
                .iter()
                .filter(|p| target == "all" || p.kernel_id == target)
                .copied()
                .collect();
            if points.is_empty() {
                eprintln!("unknown sweep target '{target}'; expected 'all', 'matmul_naive_vs_tiled', or 'pointer_chase'");
                return ExitCode::from(2);
            }
            let profile = if cfg!(target_arch = "aarch64") {
                HardwareProfile::M2_APPROX
            } else {
                HardwareProfile::X86_SERVER_APPROX
            };
            println!(
                "sweep [profile={} | trials={trials} | host={}/{}]",
                profile.name,
                std::env::consts::OS,
                std::env::consts::ARCH
            );
            for pt in points {
                match run_sweep_point(&root, &pt, &profile, 2, trials) {
                    Ok(row) => {
                        let med_a_ms = row.silicon.summary_a.median / 1e6;
                        let med_b_ms = row.silicon.summary_b.median / 1e6;
                        let ws_kib = row.point.working_set_bytes as f64 / 1024.0;
                        let verdict_str = match &row.silicon.verdict {
                            ComparisonVerdict::Significant {
                                speedup_median,
                                delta_pct,
                                t_stat,
                                ..
                            } => format!(
                                "SIGNIFICANT {speedup_median:.2}x (delta={delta_pct:+.1}%, t={t_stat:.2})"
                            ),
                            ComparisonVerdict::Refused {
                                reason,
                                speedup_median,
                                ..
                            } => format!("REFUSED ({reason}; raw={speedup_median:.2}x)"),
                        };
                        let sim_str = match &row.sim {
                            Some((sa, sb)) => {
                                let spd = sa.total_cycles as f64 / sb.total_cycles.max(1) as f64;
                                format!(
                                    "sim={:.2}x ({}c vs {}c)",
                                    spd, sa.total_cycles, sb.total_cycles
                                )
                            }
                            None => String::from("sim=skipped (trace>budget)"),
                        };
                        println!(
                            "[{} | {} | {:.0} KiB | size={} bench_iters={}]",
                            row.point.kernel_id,
                            row.point.label,
                            ws_kib,
                            row.point.size,
                            row.point.bench_iters
                        );
                        println!(
                            "  silicon_a={med_a_ms:.3}ms (cv={:.1}%) silicon_b={med_b_ms:.3}ms (cv={:.1}%) -> {verdict_str} | {sim_str}",
                            row.silicon.summary_a.cv * 100.0,
                            row.silicon.summary_b.cv * 100.0,
                        );
                    }
                    Err(e) => {
                        eprintln!("sweep error on {} ({}): {e}", pt.kernel_id, pt.label);
                        return ExitCode::FAILURE;
                    }
                }
            }
            ExitCode::SUCCESS
        }
        Some("serve") => {
            let root = repo_root();
            let port = args
                .get(1)
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(4173);
            let dist = root.join("web/dist");
            match server::serve(&dist, port) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("serve error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some(other) => {
            eprintln!("unknown subcommand '{other}'; run 'xray --help' for usage");
            ExitCode::from(2)
        }
    }
}
